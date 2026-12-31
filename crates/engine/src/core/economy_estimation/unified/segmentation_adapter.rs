//! Pure direct ingestion bridge from killfeed segmentation rows to the unified
//! evidence compiler and kill-evidence factors.
//!
//! This module sits between the offline/runtime killfeed segmentation producer
//! (`killfeed-segmentation-v1` rows) and the causal evidence compiler in
//! [`super::evidence`]. It intentionally:
//!
//! * converts row JSON objects/structs into normalized
//!   [`EconomyObservationBatch`] / [`KillObservation`] values and retains a
//!   richer per-row conversion with role/assister/weapon ambiguity, geometry,
//!   warnings and unknown flags;
//! * keeps killer, assisters and victim strictly distinct; assisters never
//!   become killers and never receive kill reward;
//! * never invents identity, side, weapon class or causal timestamps. Rows
//!   missing round/phase/timestamp are flagged and skipped by the compiler run
//!   path rather than assigned fabricated time context;
//! * never reads files, writes files, accesses the network or loads models.
//!   Callers supply rows/JSON strings in memory; offline eval harnesses own
//!   any local file reading/reporting under ignored `eval/` paths.
//!
//! Segmentation output contains no OCR name text or team side (by design).
//! Callers may supply optional [`RoleResolutionInput`] overlays per role from
//! OCR/identity resolution; when absent, present role boxes are preserved in
//! the rich conversion but remain identity-unresolved in compiled claims.

use super::assembler::{assemble_unified_baseline_with_evidence, UnifiedAssembleInput};
use super::contract::{UnifiedAssemblerConfig, UnifiedEconomyEstimate};
use super::evidence::{
    ClaimIdentityCandidate, EvidenceCompileError, EvidenceCompiler, EvidenceView,
};
use super::evidence_factors::{derive_kill_evidence_factors, KillEvidenceFactors};
use crate::core::economy_estimation::observations::{
    EconomyObservation, EconomyObservationBatch, KillAssisterObservation, KillObservation,
    CHANNEL_KILLFEED,
};
use crate::core::provenance::Source;
use crate::core::rules::{RuleTable, Side};
use crate::core::vision::killfeed_segment::{
    AssistMarker, DebugInfo, IconEntry, LayoutInfo, QualityInfo, RoleBox, SegmentRect,
    SegmentRowOutput,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Row schema version accepted by this adapter.
pub const SEGMENTATION_ROW_SCHEMA_VERSION: u32 = 1;
/// Segmentation algorithm/version label accepted by this adapter.
pub const SEGMENTATION_ROW_ALGO_VERSION: &str = "killfeed-segmentation-v1";
/// Version of this pure adapter implementation.
pub const SEGMENTATION_ADAPTER_VERSION: &str = "killfeed-segmentation-adapter-2025.12.1";
/// Channel label attached to normalized killfeed batches.
pub const SEGMENTATION_EVIDENCE_CHANNEL: &str = CHANNEL_KILLFEED;

/// Adapter error (pure; no I/O collapse).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SegmentationAdapterError {
    /// Caller-supplied JSON text was malformed.
    Json(String),
    /// Row/conversion/input was structurally invalid.
    InvalidInput(String),
    /// Compiler rejected an ingested batch/view request.
    Compiler(String),
}

impl std::fmt::Display for SegmentationAdapterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Json(message) => write!(f, "invalid segmentation row JSON: {message}"),
            Self::InvalidInput(message) => write!(f, "invalid segmentation input: {message}"),
            Self::Compiler(message) => write!(f, "evidence compiler error: {message}"),
        }
    }
}

impl std::error::Error for SegmentationAdapterError {}

impl From<serde_json::Error> for SegmentationAdapterError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value.to_string())
    }
}

impl From<EvidenceCompileError> for SegmentationAdapterError {
    fn from(value: EvidenceCompileError) -> Self {
        Self::Compiler(value.to_string())
    }
}

/// Pixel size (source frame dimensions) from capture metadata.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SegmentationSize {
    /// Width in pixels.
    pub w: i32,
    /// Height in pixels.
    pub h: i32,
}

/// ROI origin point from capture metadata.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SegmentationOrigin {
    /// Left pixel.
    pub x: i32,
    /// Top pixel.
    pub y: i32,
}

/// Row-detector quality metadata carried alongside segmentation rows.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SegmentationRowMeta {
    /// Row detector confidence when supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f32>,
    /// Detector row fingerprint when supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    /// Detector quality label when supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<String>,
    /// Detector score when supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f32>,
}

/// Optional caller-supplied identity candidate overlay for a role.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SegmentationIdentityCandidateInput {
    /// Candidate stable identity key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_key: Option<String>,
    /// Candidate observed display text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_text: Option<String>,
    /// Candidate confidence when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f32>,
}

/// Optional caller-supplied OCR/identity resolution overlay for one role.
///
/// Segmentation itself never reads names or team side. A caller (future OCR
/// bridge or offline harness) may attach resolution data from an external
/// source; ambiguous roles are still never promoted to resolved hard facts.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RoleResolutionInput {
    /// Observed display text (raw OCR text).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_text: Option<String>,
    /// Resolved identity key when unambiguous.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_key: Option<String>,
    /// Explicit resolution flag; `Some(false)` blocks identity promotion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved: Option<bool>,
    /// Explicit ambiguity flag from OCR/identity resolution.
    #[serde(default)]
    pub ambiguous: bool,
    /// Identity/OCR confidence when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f32>,
    /// Side when supplied by external roster/GSI/scoreboard context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<Side>,
    /// Candidate identities preserved when resolution is ambiguous.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<SegmentationIdentityCandidateInput>,
}

/// One segmentation row in memory, combining the segmentation schema subset
/// with capture/round metadata and optional external identity overlays.
///
/// Deserializes `killfeed-segmentation-v1` JSONL objects directly (for example
/// locals rows produced by the segmentation CLI). Unknown extra fields are
/// ignored; file paths from offline captures are not retained by the adapter.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SegmentationRow {
    /// Segmentation output fields (`layout`, `roles`, `icons`, ...).
    #[serde(flatten)]
    pub segment: SegmentRowOutput,
    /// Capture session id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Monotonic capture frame id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_id: Option<u64>,
    /// Frame capture timestamp (epoch ms); `observedAtMs` accepted as alias.
    #[serde(
        default,
        alias = "observedAtMs",
        skip_serializing_if = "Option::is_none"
    )]
    pub captured_at_ms: Option<u64>,
    /// GSI-associated round number when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<u32>,
    /// GSI-associated phase label (`freezetime`/`live`/`over`/...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round_phase: Option<String>,
    /// Row index within the snapshot/ROI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_id: Option<u32>,
    /// Detected row slot index within the killfeed stack.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<u32>,
    /// Row-detector quality metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_meta: Option<SegmentationRowMeta>,
    /// ROI origin in source-frame coordinates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roi_origin: Option<SegmentationOrigin>,
    /// Row rectangle in row-strip coordinates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_rect_local: Option<SegmentRect>,
    /// Row rectangle in source-frame coordinates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_rect_source: Option<SegmentRect>,
    /// Source frame dimensions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_frame_size: Option<SegmentationSize>,
    /// Optional OCR/identity overlay for the killer role.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub killer_resolution: Option<RoleResolutionInput>,
    /// Optional OCR/identity overlays for assisters, aligned by index.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assister_resolutions: Vec<RoleResolutionInput>,
    /// Optional OCR/identity overlay for the victim role.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub victim_resolution: Option<RoleResolutionInput>,
    /// Optional raw OCR text for the row (audit provenance).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_text: Option<String>,
}

/// Role label preserved on role conversions.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum SegmentationRoleName {
    /// Killer role box.
    Killer,
    /// Assister role box (never merged into killer).
    Assister,
    /// Victim role box.
    Victim,
}

impl SegmentationRoleName {
    /// Stable lowercase label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Killer => "killer",
            Self::Assister => "assister",
            Self::Victim => "victim",
        }
    }
}

/// Derived row layout kind.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum SegmentationRowKind {
    /// Normal killer + victim row.
    Kill,
    /// Killer + assister(s) + victim row.
    AssistedKill,
    /// Victim-only environment/explosion row.
    VictimOnlyEnvironment,
    /// Victim-only unattributed row.
    VictimOnlyUnattributed,
    /// Killer-only incomplete row (victim absent).
    KillerOnlyIncomplete,
    /// Explicitly empty/unsegmented row.
    EmptyOrUnsegmented,
    /// Unrecognized classification label preserved raw.
    Unknown,
}

impl SegmentationRowKind {
    /// Classify a raw `layout.classification` label.
    pub fn from_classification(classification: &str) -> Self {
        match classification.trim() {
            "normal_kill" => Self::Kill,
            "assisted_kill" => Self::AssistedKill,
            "victim_only_environment" => Self::VictimOnlyEnvironment,
            "victim_only_unattributed" => Self::VictimOnlyUnattributed,
            "killer_only_incomplete" => Self::KillerOnlyIncomplete,
            "empty_or_unsegmented" => Self::EmptyOrUnsegmented,
            _ => Self::Unknown,
        }
    }

    /// Stable lowercase key used in summaries.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Kill => "normal_kill",
            Self::AssistedKill => "assisted_kill",
            Self::VictimOnlyEnvironment => "victim_only_environment",
            Self::VictimOnlyUnattributed => "victim_only_unattributed",
            Self::KillerOnlyIncomplete => "killer_only_incomplete",
            Self::EmptyOrUnsegmented => "empty_or_unsegmented",
            Self::Unknown => "unknown",
        }
    }
}

/// Why a converted row cannot be ingested into the evidence compiler.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum SegmentationSkipReason {
    /// No killer, victim or assister role box was present.
    NoActorEvidence,
    /// Round number is missing or zero.
    MissingRound,
    /// Round number exceeds compiler bounds.
    RoundOutOfRange,
    /// Phase/moment label is missing/empty.
    MissingPhase,
    /// Phase/moment label exceeds compiler bounds.
    PhaseTooLong,
    /// Capture/observation timestamp is missing or zero.
    MissingTimestamp,
    /// Batch construction rejected the row for another structural reason.
    InvalidBatch,
}

impl SegmentationSkipReason {
    /// Stable lowercase key used in summaries.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoActorEvidence => "no_actor_evidence",
            Self::MissingRound => "missing_round",
            Self::RoundOutOfRange => "round_out_of_range",
            Self::MissingPhase => "missing_phase",
            Self::PhaseTooLong => "phase_too_long",
            Self::MissingTimestamp => "missing_timestamp",
            Self::InvalidBatch => "invalid_batch",
        }
    }
}

/// Role box geometry preserved without local file paths.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SegmentationRoleGeometry {
    /// Rectangle in row-strip coordinates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rect_row: Option<SegmentRect>,
    /// Rectangle in ROI-local coordinates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rect_roi: Option<SegmentRect>,
    /// Rectangle in source-frame coordinates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rect_source: Option<SegmentRect>,
    /// Source-frame rectangle alias.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_frame: Option<SegmentRect>,
    /// Segmentation glyph component count.
    pub glyph_components: usize,
    /// Whether a name-strip crop was available for OCR (path not retained).
    pub has_name_strip: bool,
}

/// One role box plus optional external identity resolution converted to
/// conservative evidence fields.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SegmentationRoleConversion {
    /// Role label.
    pub role: SegmentationRoleName,
    /// Whether segmentation detected this role box.
    pub present: bool,
    /// Raw role-box ambiguity flag (only meaningful when present).
    pub role_box_ambiguous: bool,
    /// Raw role-box primary ambiguity label when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_ambiguity: Option<String>,
    /// Raw role-box ambiguity flags when present.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub role_ambiguity_flags: Vec<String>,
    /// Segmentation role confidence when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_confidence: Option<f32>,
    /// Role geometry.
    pub geometry: SegmentationRoleGeometry,
    /// Observed display text from external overlay (if supplied).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_text: Option<String>,
    /// Conservative resolved identity key (only when unambiguous).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_key: Option<String>,
    /// Whether `identity_key` was resolved conservatively.
    pub identity_resolved: bool,
    /// Whether role/identity ambiguity blocks hard resolution.
    pub identity_ambiguous: bool,
    /// External identity/OCR confidence when supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_confidence: Option<f32>,
    /// Observed/context side when supplied externally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<Side>,
    /// Candidate identities preserved from external resolution.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<ClaimIdentityCandidate>,
}

impl SegmentationRoleConversion {
    fn absent(role: SegmentationRoleName) -> Self {
        Self {
            role,
            present: false,
            role_box_ambiguous: false,
            role_ambiguity: None,
            role_ambiguity_flags: Vec::new(),
            role_confidence: None,
            geometry: SegmentationRoleGeometry::default(),
            display_text: None,
            identity_key: None,
            identity_resolved: false,
            identity_ambiguous: false,
            identity_confidence: None,
            side: None,
            candidates: Vec::new(),
        }
    }
}

/// Geometry provenance shared by row/ROI/frame coordinates.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SegmentationGeometryProvenance {
    /// ROI origin in source-frame coordinates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roi_origin: Option<SegmentationOrigin>,
    /// Row rectangle in row-strip coordinates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_rect_local: Option<SegmentRect>,
    /// Row rectangle in source-frame coordinates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_rect_source: Option<SegmentRect>,
    /// Source frame dimensions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_frame_size: Option<SegmentationSize>,
}

/// Rich deterministic conversion of one segmentation row.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SegmentationRowConversion {
    /// Deterministic row key derived from capture context.
    pub row_key: String,
    /// Row schema version from segmentation.
    pub schema_version: u32,
    /// Segmentation algorithm version.
    pub algo_version: String,
    /// Segmentation stage boundary label.
    pub stage_boundary: String,
    /// Capture session id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Capture frame id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_id: Option<u64>,
    /// Row index within the snapshot/ROI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_id: Option<u32>,
    /// Detected row slot index.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<u32>,
    /// Capture timestamp when present/positive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub captured_at_ms: Option<u64>,
    /// Round number when present/positive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<u32>,
    /// Phase/moment label when present/non-empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    /// Detector metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_meta: Option<SegmentationRowMeta>,
    /// Raw segmentation layout info.
    pub layout: LayoutInfo,
    /// Raw segmentation quality info.
    pub quality: QualityInfo,
    /// Raw segmentation debug metrics.
    pub debug: DebugInfo,
    /// Row/ROI/frame geometry provenance.
    pub geometry: SegmentationGeometryProvenance,
    /// Killer role conversion (present flag distinguishes absent vs unknown).
    pub killer: SegmentationRoleConversion,
    /// Assister role conversions in segmentation order (never merged into killer).
    pub assisters: Vec<SegmentationRoleConversion>,
    /// Victim role conversion.
    pub victim: SegmentationRoleConversion,
    /// All icon tokens preserved verbatim (weapon/modifier/environment/unknown).
    pub icons: Vec<IconEntry>,
    /// Separate `+` assist marker tokens preserved verbatim.
    pub assist_markers: Vec<AssistMarker>,
    /// Selected primary/cause icon when one was identified (raw fields kept).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weapon: Option<IconEntry>,
    /// Whether the selected weapon icon was unambiguous and promoted into the
    /// normalized kill observation as a hard weapon-use class.
    pub weapon_usable: bool,
    /// Stable modifier flags (only unambiguous observed modifiers; absent=unknown).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub modifier_flags: BTreeMap<String, bool>,
    /// Explicit missing/ambiguous/unknown flags for this row.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknown_flags: Vec<String>,
    /// Reasons this row cannot be ingested into the compiler run path.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skip_reasons: Vec<SegmentationSkipReason>,
    /// Normalized kill observation (None when no actor is present).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kill: Option<KillObservation>,
}

impl SegmentationRowConversion {
    /// Derived layout kind.
    pub fn row_kind(&self) -> SegmentationRowKind {
        SegmentationRowKind::from_classification(&self.layout.classification)
    }

    /// Whether a normalized kill observation was emitted.
    pub fn has_claim(&self) -> bool {
        self.kill.is_some()
    }

    /// Whether this row can be ingested into the compiler.
    pub fn is_ingestible(&self) -> bool {
        self.kill.is_some() && self.skip_reasons.is_empty()
    }

    /// Build the normalized single-row observation batch when context is known.
    pub fn to_economy_batch(&self) -> Result<EconomyObservationBatch, SegmentationAdapterError> {
        let kill = self.kill.as_ref().ok_or_else(|| {
            SegmentationAdapterError::InvalidInput(format!(
                "row '{}' has no emitted kill observation",
                self.row_key
            ))
        })?;
        let round = self.round.ok_or_else(|| {
            SegmentationAdapterError::InvalidInput(format!(
                "row '{}' has no round context",
                self.row_key
            ))
        })?;
        if round == 0 || round > 10_000 {
            return Err(SegmentationAdapterError::InvalidInput(format!(
                "row '{}' round {round} is out of compiler bounds",
                self.row_key
            )));
        }
        let phase = self.phase.as_ref().ok_or_else(|| {
            SegmentationAdapterError::InvalidInput(format!(
                "row '{}' has no phase context",
                self.row_key
            ))
        })?;
        if phase.trim().is_empty() || phase.chars().count() > 64 {
            return Err(SegmentationAdapterError::InvalidInput(format!(
                "row '{}' phase is invalid",
                self.row_key
            )));
        }
        let observed_at_ms = self.captured_at_ms.ok_or_else(|| {
            SegmentationAdapterError::InvalidInput(format!(
                "row '{}' has no causal capture timestamp",
                self.row_key
            ))
        })?;
        Ok(EconomyObservationBatch {
            batch_id: bounded_batch_id(&self.row_key),
            round,
            moment: phase.clone(),
            observed_at_ms,
            source: Source::Vision,
            channel: SEGMENTATION_EVIDENCE_CHANNEL.to_string(),
            confidence: kill.confidence,
            observations: vec![EconomyObservation::Kill(kill.clone())],
        })
    }
}

/// One skipped row in a run.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SegmentationSkippedRow {
    /// Deterministic row key.
    pub row_key: String,
    /// Round context when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<u32>,
    /// Reasons the row was not ingested.
    pub reasons: Vec<SegmentationSkipReason>,
}

/// Compiled evidence and derived factors for one round.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SegmentationRoundEvidence {
    /// Round number.
    pub round: u32,
    /// Inclusive causal cutoff used for compilation.
    pub as_of_ms: u64,
    /// Compiled causal evidence view.
    pub evidence_view: EvidenceView,
    /// Derived deterministic kill-evidence factors.
    pub factors: KillEvidenceFactors,
}

/// Aggregate conversion/pipeline diagnostics across all ingested rows.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SegmentationEvidenceSummary {
    /// Input rows supplied to the run.
    pub input_rows: u32,
    /// Rows converted (always equals input rows in a run).
    pub converted_rows: u32,
    /// Rows successfully ingested into the evidence compiler.
    pub ingested_rows: u32,
    /// Rows skipped before compiler ingestion.
    pub skipped_rows: u32,
    /// Number of compiled rounds.
    pub rounds: u32,
    /// Total compiled claims across rounds.
    pub claims: u32,
    /// Total raw sightings collapsed into claims.
    pub sightings: u32,
    /// Correlated duplicate sightings collapsed.
    pub duplicate_sightings_collapsed: u32,
    /// Recorded evidence conflicts across rounds.
    pub conflicts: u32,
    /// Claims with at least one completely unknown actor.
    pub claims_with_unknown_actor: u32,
    /// Claims with at least one identity-unresolved actor.
    pub claims_with_unresolved_identity: u32,
    /// Claims with no observed weapon.
    pub claims_with_unknown_weapon: u32,
    /// Unique resolved victim deaths across rounds.
    pub resolved_victim_deaths: u32,
    /// Claims whose victim identity is unresolved/ambiguous.
    pub unresolved_victim_claims: u32,
    /// Resolved victim deaths with consistent side context.
    pub deaths_by_side: u32,
    /// Resolved victim deaths lacking consistent side context.
    pub unknown_side_death_victims: u32,
    /// Number of resolved-killer reward entries (per round).
    pub known_reward_killers: u32,
    /// Sum of known kill reward amounts across rounds.
    pub known_reward_total: i32,
    /// Claims with unknown/conflicted kill reward.
    pub unknown_kill_reward_claims: u32,
    /// Converted row counts by layout kind key.
    pub row_kind_counts: BTreeMap<String, u32>,
    /// Skip reason counts across converted rows.
    pub skip_reason_counts: BTreeMap<String, u32>,
    /// Per-row unknown-flag occurrence counts.
    pub unknown_flag_counts: BTreeMap<String, u32>,
    /// Selected weapon icon counts (raw icon id or `unknown`).
    pub selected_weapon_counts: BTreeMap<String, u32>,
    /// Selected weapon icon counts promoted as usable evidence.
    pub usable_weapon_counts: BTreeMap<String, u32>,
    /// Rows with a present killer role box.
    pub present_killer_rows: u32,
    /// Rows with a present victim role box.
    pub present_victim_rows: u32,
    /// Rows with at least one present assister role box.
    pub rows_with_assister: u32,
    /// Total present assister role boxes.
    pub present_assister_roles: u32,
    /// Rows with two or more present assister roles.
    pub multi_assister_rows: u32,
    /// Rows with no emitted claim (empty/unsegmented).
    pub empty_rows: u32,
    /// Compiled round numbers in ascending order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub round_numbers: Vec<u32>,
}

/// Structured output of the segmentation adapter run path.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SegmentationEvidenceOutput {
    /// Adapter version.
    pub adapter_version: String,
    /// Ruleset version used for factor derivation.
    pub ruleset_version: String,
    /// Rich converted rows in deterministic order.
    pub rows: Vec<SegmentationRowConversion>,
    /// Rows skipped before compiler ingestion.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<SegmentationSkippedRow>,
    /// Per-round compiled views and factors in deterministic round order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rounds: Vec<SegmentationRoundEvidence>,
    /// Aggregate summary/diagnostics.
    pub summary: SegmentationEvidenceSummary,
    /// Overall assumptions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assumptions: Vec<String>,
    /// Overall unknown notes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknowns: Vec<String>,
}

impl SegmentationEvidenceOutput {
    /// Find compiled evidence for a specific round.
    pub fn round(&self, round: u32) -> Option<&SegmentationRoundEvidence> {
        self.rounds.iter().find(|item| item.round == round)
    }
}

/// Output of the adapter run path that also attaches evidence to the baseline
/// unified assembler for the requested round.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SegmentationAssembledEvidenceOutput {
    /// Full adapter/compiler/factor output.
    pub evidence: SegmentationEvidenceOutput,
    /// Assembled unified estimate when the input round had compiled evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assembled: Option<UnifiedEconomyEstimate>,
}

/// Parse one segmentation row JSON object in memory.
pub fn parse_row_json(json: &str) -> Result<SegmentationRow, SegmentationAdapterError> {
    serde_json::from_str(json).map_err(|err| SegmentationAdapterError::Json(err.to_string()))
}

/// Parse newline-delimited segmentation row JSON objects in memory.
///
/// Blank lines are ignored. No file or network access is performed.
pub fn parse_rows_jsonl(jsonl: &str) -> Result<Vec<SegmentationRow>, SegmentationAdapterError> {
    let mut rows = Vec::new();
    for (line_index, line) in jsonl.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let row: SegmentationRow = serde_json::from_str(trimmed).map_err(|err| {
            SegmentationAdapterError::Json(format!("line {}: {err}", line_index + 1))
        })?;
        rows.push(row);
    }
    Ok(rows)
}

/// Convert one segmentation row into a rich deterministic conversion.
///
/// This function is pure and infallible: malformed/missing metadata is
/// preserved as unknown flags/skip reasons rather than fabricated.
pub fn convert_row(row: &SegmentationRow) -> SegmentationRowConversion {
    let segment = &row.segment;
    let layout = segment.layout.clone();
    let quality = segment.quality.clone();
    let debug = segment.debug.clone();

    let session_id = clean_opt(row.session_id.as_deref());
    let round_phase = clean_opt(row.round_phase.as_deref());
    let round = row.round;
    let captured_at_ms = row.captured_at_ms.filter(|value| *value > 0);

    let killer = convert_role(
        SegmentationRoleName::Killer,
        &segment.roles.killer,
        row.killer_resolution.as_ref(),
    );
    let victim = convert_role(
        SegmentationRoleName::Victim,
        &segment.roles.victim,
        row.victim_resolution.as_ref(),
    );
    let assisters: Vec<SegmentationRoleConversion> = segment
        .roles
        .assisters
        .iter()
        .enumerate()
        .map(|(index, role_box)| {
            convert_role(
                SegmentationRoleName::Assister,
                role_box,
                row.assister_resolutions.get(index),
            )
        })
        .collect();

    let icons = segment.icons.clone();
    let assist_markers = segment.assist_markers.clone();

    let weapon_selection = select_weapon_icon(&icons);
    let weapon_icon = weapon_selection
        .as_ref()
        .map(|selection| icons[selection.index].clone());
    let weapon_conflicting = weapon_selection
        .as_ref()
        .map(|selection| selection.conflicting)
        .unwrap_or(false);

    let mut modifier_flags: BTreeMap<String, bool> = BTreeMap::new();
    let mut modifier_ambiguous = false;
    let mut modifier_unknown = false;
    for icon in &icons {
        if !is_modifier_icon(icon) {
            continue;
        }
        if icon.ambiguous || icon.decision == "ambiguous" {
            modifier_ambiguous = true;
        }
        if icon.unknown || is_unknown_icon(icon) {
            modifier_unknown = true;
        }
        if !icon.ambiguous
            && !icon.unknown
            && icon.decision != "ambiguous"
            && !is_unknown_icon(icon)
        {
            for flag in stable_modifier_flags(icon) {
                if !flag.is_empty() {
                    modifier_flags.insert(flag, true);
                }
            }
        }
    }

    let row_key = build_row_key(row);
    let mut unknown_flags: Vec<String> = Vec::new();
    if segment.schema_version != SEGMENTATION_ROW_SCHEMA_VERSION {
        push_flag(&mut unknown_flags, "schema_version_mismatch");
    }
    if segment.algo_version.trim() != SEGMENTATION_ROW_ALGO_VERSION {
        push_flag(&mut unknown_flags, "algo_version_mismatch");
    }
    if captured_at_ms.is_none() {
        push_flag(&mut unknown_flags, "observed_time_unknown");
    }
    if round.filter(|value| *value > 0).is_none() {
        push_flag(&mut unknown_flags, "round_unknown");
    }
    if round.is_some_and(|value| value > 10_000) {
        push_flag(&mut unknown_flags, "round_out_of_range");
    }
    if round_phase.is_none() {
        push_flag(&mut unknown_flags, "phase_unknown");
    } else if round_phase
        .as_ref()
        .is_some_and(|phase| phase.chars().count() > 64)
    {
        push_flag(&mut unknown_flags, "phase_too_long");
    }
    if !matches!(
        SegmentationRowKind::from_classification(&layout.classification),
        SegmentationRowKind::Kill
            | SegmentationRowKind::AssistedKill
            | SegmentationRowKind::VictimOnlyEnvironment
            | SegmentationRowKind::VictimOnlyUnattributed
            | SegmentationRowKind::KillerOnlyIncomplete
            | SegmentationRowKind::EmptyOrUnsegmented
    ) {
        push_flag(&mut unknown_flags, "unknown_layout_classification");
    }
    if row.killer_resolution.is_some() && !killer.present {
        push_flag(&mut unknown_flags, "killer_resolution_ignored_absent_role");
    }
    if row.victim_resolution.is_some() && !victim.present {
        push_flag(&mut unknown_flags, "victim_resolution_ignored_absent_role");
    }
    if row.assister_resolutions.len() > assisters.len() {
        push_flag(&mut unknown_flags, "extra_assister_resolution_ignored");
    }

    append_role_unknown_flags(&mut unknown_flags, "killer", &killer);
    for (index, assister) in assisters.iter().enumerate() {
        append_role_unknown_flags(&mut unknown_flags, &format!("assister{index}"), assister);
    }
    append_role_unknown_flags(&mut unknown_flags, "victim", &victim);

    let mut weapon_usable = false;
    if let Some(icon) = weapon_icon.as_ref() {
        if weapon_conflicting {
            push_flag(&mut unknown_flags, "multiple_weapon_icons");
        }
        if icon.ambiguous || icon.decision == "ambiguous" {
            push_flag(&mut unknown_flags, "weapon_ambiguous");
        }
        if is_unknown_icon(icon) {
            push_flag(&mut unknown_flags, "weapon_unknown_token");
        }
        weapon_usable = !weapon_conflicting
            && !icon.ambiguous
            && !icon.unknown
            && icon.decision != "ambiguous"
            && icon.decision != "unknown_icon"
            && icon.decision != "unmatched"
            && !is_unknown_icon(icon)
            && weapon_evidence_string(icon).is_some();
        if !weapon_usable
            && !unknown_flags
                .iter()
                .any(|flag| flag == "weapon_ambiguous" || flag == "weapon_unknown_token")
        {
            push_flag(&mut unknown_flags, "weapon_unknown");
        }
    } else {
        push_flag(&mut unknown_flags, "weapon_unknown");
    }
    if icons.iter().any(is_unknown_icon) {
        push_flag(&mut unknown_flags, "unknown_icon_token");
    }
    if modifier_ambiguous {
        push_flag(&mut unknown_flags, "modifier_ambiguous");
    }
    if modifier_unknown {
        push_flag(&mut unknown_flags, "modifier_unknown");
    }
    let has_any_actor =
        killer.present || victim.present || assisters.iter().any(|assister| assister.present);

    let kill = if has_any_actor {
        Some(build_kill_observation(
            row,
            &layout,
            &killer,
            &assisters,
            &victim,
            weapon_icon.as_ref(),
            weapon_usable,
            &modifier_flags,
            round_phase.as_deref(),
            captured_at_ms,
        ))
    } else {
        None
    };

    let mut skip_reasons = Vec::new();
    if kill.is_none() {
        push_unique(&mut skip_reasons, SegmentationSkipReason::NoActorEvidence);
    }
    match round {
        None | Some(0) => push_unique(&mut skip_reasons, SegmentationSkipReason::MissingRound),
        Some(value) if value > 10_000 => {
            push_unique(&mut skip_reasons, SegmentationSkipReason::RoundOutOfRange)
        }
        Some(_) => {}
    }
    match round_phase.as_ref() {
        None => push_unique(&mut skip_reasons, SegmentationSkipReason::MissingPhase),
        Some(phase) if phase.chars().count() > 64 => {
            push_unique(&mut skip_reasons, SegmentationSkipReason::PhaseTooLong)
        }
        Some(_) => {}
    }
    if captured_at_ms.is_none() {
        push_unique(&mut skip_reasons, SegmentationSkipReason::MissingTimestamp);
    }

    if kill.is_none() && !skip_reasons.contains(&SegmentationSkipReason::NoActorEvidence) {
        push_unique(&mut skip_reasons, SegmentationSkipReason::NoActorEvidence);
    }
    unknown_flags.sort();
    unknown_flags.dedup();
    skip_reasons.sort();
    skip_reasons.dedup();

    SegmentationRowConversion {
        row_key,
        schema_version: segment.schema_version,
        algo_version: segment.algo_version.clone(),
        stage_boundary: segment.stage_boundary.clone(),
        session_id,
        frame_id: row.frame_id,
        row_id: row.row_id,
        slot: row.slot,
        captured_at_ms,
        round,
        phase: round_phase,
        row_meta: row.row_meta.clone(),
        layout,
        quality,
        debug,
        geometry: SegmentationGeometryProvenance {
            roi_origin: row.roi_origin,
            row_rect_local: row.row_rect_local,
            row_rect_source: row.row_rect_source,
            source_frame_size: row.source_frame_size,
        },
        killer,
        assisters,
        victim,
        icons,
        assist_markers,
        weapon: weapon_icon,
        weapon_usable,
        modifier_flags,
        unknown_flags,
        skip_reasons,
        kill,
    }
}

/// Convert rows in deterministic row order independent of input ordering.
pub fn convert_rows(rows: &[SegmentationRow]) -> Vec<SegmentationRowConversion> {
    let mut conversions: Vec<SegmentationRowConversion> = rows.iter().map(convert_row).collect();
    conversions.sort_by(|left, right| row_sort_key(left).cmp(&row_sort_key(right)));
    conversions
}

fn row_sort_key(row: &SegmentationRowConversion) -> (u32, u64, u64, u32, u32, String) {
    (
        row.round.unwrap_or(u32::MAX),
        row.captured_at_ms.unwrap_or(u64::MAX),
        row.frame_id.unwrap_or(u64::MAX),
        row.row_id.unwrap_or(u32::MAX),
        row.slot.unwrap_or(u32::MAX),
        row.row_key.clone(),
    )
}

fn build_row_key(row: &SegmentationRow) -> String {
    let session =
        clean_opt(row.session_id.as_deref()).unwrap_or_else(|| "unknown-session".to_string());
    let frame = row
        .frame_id
        .map(|value| value.to_string())
        .unwrap_or_else(|| "unknown-frame".to_string());
    let row_id = row
        .row_id
        .map(|value| value.to_string())
        .unwrap_or_else(|| "unknown-row".to_string());
    let slot = row
        .slot
        .map(|value| value.to_string())
        .unwrap_or_else(|| "unknown-slot".to_string());
    format!("{session}:f{frame}:r{row_id}:s{slot}")
}

fn bounded_batch_id(row_key: &str) -> String {
    let raw = format!("seg:{row_key}");
    if raw.chars().count() <= 128 {
        return raw;
    }
    let hash = fnv1a64(row_key.as_bytes());
    let prefix: String = raw.chars().take(110).collect();
    format!("{prefix}:#{hash:016x}")
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn convert_role(
    role: SegmentationRoleName,
    role_box: &RoleBox,
    overlay: Option<&RoleResolutionInput>,
) -> SegmentationRoleConversion {
    if !role_box.present {
        return SegmentationRoleConversion::absent(role);
    }
    let role_confidence = optional_confidence_f64(role_box.confidence);
    let role_box_ambiguous = role_box.ambiguous;
    let role_ambiguity = clean_opt(Some(role_box.ambiguity.as_str()))
        .filter(|value| value != "none" || role_box_ambiguous);
    let role_ambiguity_flags = role_box.ambiguity_flags.clone();
    let geometry = SegmentationRoleGeometry {
        rect_row: role_box.rect_row,
        rect_roi: role_box.rect_roi,
        rect_source: role_box.rect_source,
        source_frame: role_box.source_frame,
        glyph_components: role_box.glyph_components,
        has_name_strip: role_box.name_strip_file.is_some(),
    };

    let Some(overlay) = overlay else {
        return SegmentationRoleConversion {
            role,
            present: true,
            role_box_ambiguous,
            role_ambiguity,
            role_ambiguity_flags,
            role_confidence,
            geometry,
            display_text: None,
            identity_key: None,
            identity_resolved: false,
            identity_ambiguous: role_box_ambiguous,
            identity_confidence: None,
            side: None,
            candidates: Vec::new(),
        };
    };

    let display_text = clean_opt(overlay.display_text.as_deref());
    let overlay_key = clean_opt(overlay.identity_key.as_deref());
    let overlay_ambiguous = overlay.ambiguous;
    let identity_confidence = optional_confidence_f32(overlay.confidence);
    let candidates = convert_candidates(&overlay.candidates);
    let identity_ambiguous = role_box_ambiguous || overlay_ambiguous;
    let identity_key = if identity_ambiguous || overlay.resolved == Some(false) {
        None
    } else {
        overlay_key
    };
    let identity_resolved = identity_key.is_some();
    SegmentationRoleConversion {
        role,
        present: true,
        role_box_ambiguous,
        role_ambiguity,
        role_ambiguity_flags,
        role_confidence,
        geometry,
        display_text,
        identity_key,
        identity_resolved,
        identity_ambiguous,
        identity_confidence,
        side: overlay.side,
        candidates,
    }
}

fn convert_candidates(
    candidates: &[SegmentationIdentityCandidateInput],
) -> Vec<ClaimIdentityCandidate> {
    let mut converted: Vec<ClaimIdentityCandidate> = Vec::new();
    for candidate in candidates {
        let identity_key = clean_opt(candidate.identity_key.as_deref());
        let display_text = clean_opt(candidate.display_text.as_deref());
        let confidence = optional_confidence_f32(candidate.confidence);
        if identity_key.is_none() && display_text.is_none() && confidence.is_none() {
            continue;
        }
        if converted.iter().any(|existing| {
            existing.identity_key == identity_key
                && existing.display_text == display_text
                && existing.confidence == confidence
        }) {
            continue;
        }
        converted.push(ClaimIdentityCandidate {
            identity_key,
            display_text,
            confidence,
        });
    }
    converted
}

fn append_role_unknown_flags(
    flags: &mut Vec<String>,
    label: &str,
    role: &SegmentationRoleConversion,
) {
    if !role.present {
        push_flag(flags, format!("{label}_absent"));
        return;
    }
    if role.role_box_ambiguous {
        push_flag(flags, format!("{label}_role_ambiguous"));
    }
    if role.display_text.is_none() {
        push_flag(flags, format!("{label}_text_unknown"));
    }
    if !role.identity_resolved {
        if role.identity_ambiguous {
            push_flag(flags, format!("{label}_identity_ambiguous"));
        } else {
            push_flag(flags, format!("{label}_identity_unresolved"));
        }
        if !role.candidates.is_empty() {
            push_flag(flags, format!("{label}_identity_candidates_unresolved"));
        }
    }
    if role.side.is_none() {
        push_flag(flags, format!("{label}_side_unknown"));
    }
}

struct WeaponSelection {
    index: usize,
    conflicting: bool,
}

fn select_weapon_icon(icons: &[IconEntry]) -> Option<WeaponSelection> {
    let mut primary: Vec<usize> = icons
        .iter()
        .enumerate()
        .filter(|(_, icon)| is_weapon_candidate(icon))
        .map(|(index, _)| index)
        .collect();
    let mut candidates = if !primary.is_empty() {
        std::mem::take(&mut primary)
    } else {
        icons
            .iter()
            .enumerate()
            .filter(|(_, icon)| is_fallback_cause_candidate(icon))
            .map(|(index, _)| index)
            .collect()
    };
    if candidates.is_empty() {
        return None;
    }
    candidates.sort_by(|left, right| {
        let left_icon = &icons[*left];
        let right_icon = &icons[*right];
        (
            if left_icon.is_weapon { 0u8 } else { 1u8 },
            left_icon.rect_row.x,
            left_icon.rect_row.y,
            left_icon.raw_icon_id.clone().unwrap_or_default(),
            left_icon.canonical_weapon_id.clone().unwrap_or_default(),
            *left,
        )
            .cmp(&(
                if right_icon.is_weapon { 0u8 } else { 1u8 },
                right_icon.rect_row.x,
                right_icon.rect_row.y,
                right_icon.raw_icon_id.clone().unwrap_or_default(),
                right_icon.canonical_weapon_id.clone().unwrap_or_default(),
                *right,
            ))
    });
    let selected = candidates[0];
    let selected_key = weapon_identity_key(&icons[selected]);
    let conflicting = candidates.iter().skip(1).any(|index| {
        weapon_identity_key(&icons[*index]) != selected_key && !selected_key.is_empty()
    });
    Some(WeaponSelection {
        index: selected,
        conflicting,
    })
}

fn is_weapon_candidate(icon: &IconEntry) -> bool {
    if icon.is_modifier || icon.is_assist_marker || is_unknown_icon(icon) {
        return false;
    }
    icon.is_weapon || icon.icon_class == "weapon"
}

fn is_fallback_cause_candidate(icon: &IconEntry) -> bool {
    if icon.is_modifier || icon.is_assist_marker || is_unknown_icon(icon) {
        return false;
    }
    matches!(icon.icon_class.as_str(), "utility" | "environment")
}

fn weapon_identity_key(icon: &IconEntry) -> String {
    weapon_evidence_string(icon)
        .map(|value| value.to_ascii_lowercase())
        .unwrap_or_default()
}

fn weapon_evidence_string(icon: &IconEntry) -> Option<String> {
    clean_opt(icon.canonical_weapon_id.as_deref())
        .or_else(|| clean_opt(icon.raw_icon_id.as_deref()))
        .or_else(|| clean_opt(icon.weapon.as_deref()))
}

fn is_unknown_icon(icon: &IconEntry) -> bool {
    icon.unknown
        || matches!(icon.decision.as_str(), "unknown_icon" | "unmatched")
        || (icon.raw_icon_id.is_none()
            && icon.weapon.is_none()
            && icon.canonical_weapon_id.is_none()
            && icon.icon_class == "unknown")
}

fn is_modifier_icon(icon: &IconEntry) -> bool {
    icon.is_modifier || icon.icon_class == "modifier" || !icon.modifier_flags.is_empty()
}

fn stable_modifier_flags(icon: &IconEntry) -> Vec<String> {
    let mut flags: Vec<String> = icon
        .modifier_flags
        .iter()
        .map(|flag| flag.trim().to_ascii_lowercase())
        .filter(|flag| !flag.is_empty())
        .collect();
    if flags.is_empty() {
        let mapped = match icon.raw_icon_id.as_deref() {
            Some("icon_headshot") => Some("headshot"),
            Some("smoke_kill") => Some("through_smoke"),
            Some("blind_kill") => Some("blinded"),
            Some("penetrate") => Some("penetration"),
            Some("noscope") => Some("noscope"),
            Some("inairkill") => Some("airborne"),
            _ => None,
        };
        if let Some(flag) = mapped {
            flags.push(flag.to_string());
        }
    }
    flags.sort();
    flags.dedup();
    flags
}

#[allow(clippy::too_many_arguments)]
fn build_kill_observation(
    row: &SegmentationRow,
    layout: &LayoutInfo,
    killer: &SegmentationRoleConversion,
    assisters: &[SegmentationRoleConversion],
    victim: &SegmentationRoleConversion,
    weapon_icon: Option<&IconEntry>,
    weapon_usable: bool,
    modifier_flags: &BTreeMap<String, bool>,
    phase: Option<&str>,
    observed_at_ms: Option<u64>,
) -> KillObservation {
    let present_roles: Vec<&SegmentationRoleConversion> = std::iter::once(killer)
        .chain(assisters.iter())
        .chain(std::iter::once(victim))
        .filter(|role| role.present)
        .collect();
    let confidence = compute_claim_confidence(layout, &present_roles);

    let mut field_confidence: BTreeMap<String, f32> = BTreeMap::new();
    field_confidence.insert(
        "layout".to_string(),
        sanitize_confidence_f64(layout.confidence),
    );
    if killer.present {
        if let Some(value) = killer.role_confidence {
            field_confidence.insert("killer".to_string(), value);
        }
        if let Some(value) = killer.identity_confidence {
            field_confidence.insert("killer_identity".to_string(), value);
        }
    }
    if victim.present {
        if let Some(value) = victim.role_confidence {
            field_confidence.insert("victim".to_string(), value);
        }
        if let Some(value) = victim.identity_confidence {
            field_confidence.insert("victim_identity".to_string(), value);
        }
    }
    for (index, assister) in assisters.iter().enumerate() {
        if !assister.present {
            continue;
        }
        if let Some(value) = assister.role_confidence {
            field_confidence.insert(format!("assister{index}"), value);
        }
        if let Some(value) = assister.identity_confidence {
            field_confidence.insert(format!("assister{index}_identity"), value);
        }
    }

    let (weapon, weapon_icon_confidence) = if weapon_usable {
        if let Some(icon) = weapon_icon {
            let weapon_string = weapon_evidence_string(icon);
            let confidence_value = optional_confidence_f64(icon.confidence);
            if let Some(value) = confidence_value {
                field_confidence.insert("weapon".to_string(), value);
            }
            (weapon_string, confidence_value)
        } else {
            (None, None)
        }
    } else {
        (None, None)
    };

    let assists: Vec<KillAssisterObservation> = assisters
        .iter()
        .filter(|assister| assister.present)
        .map(|assister| KillAssisterObservation {
            player_id: assister.identity_key.clone(),
            name: assister.display_text.clone(),
        })
        .collect();
    let first_assister = assists.first();

    let attacker_id = if killer.present {
        killer.identity_key.clone()
    } else {
        None
    };
    let attacker_name = if killer.present {
        killer.display_text.clone()
    } else {
        None
    };
    let attacker_side = if killer.present { killer.side } else { None };
    let victim_id = if victim.present {
        victim.identity_key.clone()
    } else {
        None
    };
    let victim_name = if victim.present {
        victim.display_text.clone()
    } else {
        None
    };
    let victim_side = if victim.present { victim.side } else { None };

    let headshot = modifier_flags.get("headshot").copied();
    let raw_text = clean_opt(row.raw_text.as_deref());
    KillObservation {
        attacker_id,
        attacker_name,
        attacker_side,
        victim_id,
        victim_name,
        victim_side,
        assister_id: first_assister.and_then(|item| item.player_id.clone()),
        assister_name: first_assister.and_then(|item| item.name.clone()),
        weapon,
        headshot,
        teamkill: None,
        suicide: None,
        observed_at_ms,
        observed_frame_id: row.frame_id,
        moment: phase.map(str::to_string),
        assists,
        modifier_flags: modifier_flags.clone(),
        weapon_icon_confidence,
        raw_text,
        field_confidence,
        source: Source::Vision,
        confidence,
    }
}

fn compute_claim_confidence(
    layout: &LayoutInfo,
    present_roles: &[&SegmentationRoleConversion],
) -> f32 {
    let mut confidence = sanitize_confidence_f64(layout.confidence);
    for role in present_roles {
        if let Some(value) = role.role_confidence {
            confidence = confidence.min(value);
        }
        if let Some(value) = role.identity_confidence {
            confidence = confidence.min(value);
        }
    }
    sanitize_confidence_f32(confidence)
}

fn sanitize_confidence_f32(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn sanitize_confidence_f64(value: f64) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0) as f32
    } else {
        0.0
    }
}

fn optional_confidence_f32(value: Option<f32>) -> Option<f32> {
    value
        .filter(|value| value.is_finite())
        .map(|value| value.clamp(0.0, 1.0))
}

fn optional_confidence_f64(value: f64) -> Option<f32> {
    if value.is_finite() {
        Some(value.clamp(0.0, 1.0) as f32)
    } else {
        None
    }
}

fn clean_opt(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn push_unique<T: PartialEq>(list: &mut Vec<T>, value: T) {
    if !list.iter().any(|existing| existing == &value) {
        list.push(value);
    }
}

fn push_flag(flags: &mut Vec<String>, value: impl Into<String>) {
    let value = value.into();
    if !flags.iter().any(|existing| existing == &value) {
        flags.push(value);
    }
}

/// Run the pure adapter → evidence compiler → kill-evidence factor path.
///
/// `as_of_ms`, when `Some`, is the global inclusive causal cutoff applied to
/// every compiled round. When `None`, each round uses its latest ingested
/// capture timestamp as the cutoff so all known rows in that round are visible.
/// Rows lacking round, phase or capture timestamp are never ingested and are
/// reported in `skipped` instead.
pub fn run_segmentation_evidence(
    rows: &[SegmentationRow],
    as_of_ms: Option<u64>,
    rules: &RuleTable,
) -> Result<SegmentationEvidenceOutput, SegmentationAdapterError> {
    let conversions = convert_rows(rows);
    let mut compiler = EvidenceCompiler::new();
    let mut skipped = Vec::new();
    let mut ingested_rows = 0u32;
    let mut round_max_time: BTreeMap<u32, u64> = BTreeMap::new();

    for conversion in &conversions {
        match conversion.to_economy_batch() {
            Ok(batch) => {
                let round = batch.round;
                let observed_at_ms = batch.observed_at_ms;
                compiler.ingest_economy_batch(&batch, &[])?;
                ingested_rows += 1;
                round_max_time
                    .entry(round)
                    .and_modify(|current| *current = (*current).max(observed_at_ms))
                    .or_insert(observed_at_ms);
            }
            Err(_) => {
                let mut reasons = conversion.skip_reasons.clone();
                if reasons.is_empty() {
                    reasons.push(SegmentationSkipReason::InvalidBatch);
                }
                skipped.push(SegmentationSkippedRow {
                    row_key: conversion.row_key.clone(),
                    round: conversion.round,
                    reasons,
                });
            }
        }
    }

    let mut rounds = Vec::with_capacity(round_max_time.len());
    for (round, max_time) in &round_max_time {
        let cutoff = as_of_ms.unwrap_or(*max_time);
        let evidence_view = compiler.compile_round(*round, cutoff);
        let factors = derive_kill_evidence_factors(&evidence_view, rules);
        rounds.push(SegmentationRoundEvidence {
            round: *round,
            as_of_ms: cutoff,
            evidence_view,
            factors,
        });
    }

    let mut summary = summarize(&conversions, &rounds, rows.len() as u32, ingested_rows);
    summary.skipped_rows = skipped.len() as u32;

    let mut unknowns: BTreeSet<String> = BTreeSet::new();
    for round in &rounds {
        for note in &round.factors.unknowns {
            unknowns.insert(note.clone());
        }
    }
    let mut unknowns: Vec<String> = unknowns.into_iter().collect();
    if !skipped.is_empty() {
        unknowns.insert(0, format!(
            "{} segmentation row(s) were skipped before compiler ingestion due to missing actor/round/phase/timestamp context",
            skipped.len()
        ));
    }

    Ok(SegmentationEvidenceOutput {
        adapter_version: SEGMENTATION_ADAPTER_VERSION.to_string(),
        ruleset_version: rules.ruleset_version.clone(),
        rows: conversions,
        skipped,
        rounds,
        summary,
        assumptions: vec![
            "segmentation rows are vision evidence, not ground truth or resolved player identity"
                .to_string(),
            "team side is never inferred from killfeed colors/icons; missing side remains unknown"
                .to_string(),
            "ambiguous weapon/identity/role boxes are preserved but not promoted to hard facts"
                .to_string(),
            "capture timestamps are observation times, not exact server event times".to_string(),
            "assisters are preserved separately from killers and never receive kill reward"
                .to_string(),
            "missing evidence is never converted into survival, a saved weapon or a kill"
                .to_string(),
        ],
        unknowns,
    })
}

/// Parse JSONL rows in memory and run the full evidence/factor pipeline.
pub fn run_segmentation_evidence_from_jsonl(
    jsonl: &str,
    as_of_ms: Option<u64>,
    rules: &RuleTable,
) -> Result<SegmentationEvidenceOutput, SegmentationAdapterError> {
    let rows = parse_rows_jsonl(jsonl)?;
    run_segmentation_evidence(&rows, as_of_ms, rules)
}

/// Run the adapter/compiler/factor path and attach the matching round's
/// compiled evidence to the baseline unified assembler (evidence diagnostics
/// only; bands are not mutated in this slice).
pub fn run_segmentation_evidence_and_assemble(
    rows: &[SegmentationRow],
    as_of_ms: Option<u64>,
    assemble_input: &UnifiedAssembleInput<'_>,
    config: &UnifiedAssemblerConfig,
) -> Result<SegmentationAssembledEvidenceOutput, SegmentationAdapterError> {
    let evidence = run_segmentation_evidence(rows, as_of_ms, assemble_input.rules)?;
    let assembled = evidence.round(assemble_input.round).map(|round| {
        assemble_unified_baseline_with_evidence(assemble_input, config, Some(&round.evidence_view))
    });
    Ok(SegmentationAssembledEvidenceOutput {
        evidence,
        assembled,
    })
}

fn summarize(
    conversions: &[SegmentationRowConversion],
    rounds: &[SegmentationRoundEvidence],
    input_rows: u32,
    ingested_rows: u32,
) -> SegmentationEvidenceSummary {
    let mut summary = SegmentationEvidenceSummary {
        input_rows,
        converted_rows: conversions.len() as u32,
        ingested_rows,
        skipped_rows: 0,
        rounds: rounds.len() as u32,
        ..Default::default()
    };
    for conversion in conversions {
        *summary
            .row_kind_counts
            .entry(conversion.row_kind().as_str().to_string())
            .or_insert(0) += 1;
        for flag in &conversion.unknown_flags {
            *summary.unknown_flag_counts.entry(flag.clone()).or_insert(0) += 1;
        }
        for reason in &conversion.skip_reasons {
            *summary
                .skip_reason_counts
                .entry(reason.as_str().to_string())
                .or_insert(0) += 1;
        }
        if let Some(weapon) = conversion.weapon.as_ref() {
            let key = weapon
                .raw_icon_id
                .clone()
                .or_else(|| weapon.canonical_weapon_id.clone())
                .or_else(|| weapon.weapon.clone())
                .unwrap_or_else(|| "unknown".to_string());
            *summary
                .selected_weapon_counts
                .entry(key.clone())
                .or_insert(0) += 1;
            if conversion.weapon_usable {
                *summary.usable_weapon_counts.entry(key).or_insert(0) += 1;
            }
        }
        if conversion.killer.present {
            summary.present_killer_rows += 1;
        }
        if conversion.victim.present {
            summary.present_victim_rows += 1;
        }
        let present_assisters = conversion
            .assisters
            .iter()
            .filter(|role| role.present)
            .count();
        if present_assisters > 0 {
            summary.rows_with_assister += 1;
        }
        summary.present_assister_roles += present_assisters as u32;
        if present_assisters >= 2 {
            summary.multi_assister_rows += 1;
        }
        if conversion.kill.is_none() {
            summary.empty_rows += 1;
        }
    }
    for round in rounds {
        let view = &round.evidence_view;
        summary.claims += view.coverage.claims;
        summary.sightings += view.coverage.sightings;
        summary.duplicate_sightings_collapsed += view.coverage.duplicate_sightings_collapsed;
        summary.conflicts += view.coverage.conflicts;
        summary.claims_with_unknown_actor += view.coverage.claims_with_unknown_actor;
        summary.claims_with_unresolved_identity += view.coverage.claims_with_unresolved_identity;
        summary.claims_with_unknown_weapon += view.coverage.claims_with_unknown_weapon;
        let factors = &round.factors;
        summary.resolved_victim_deaths += factors.resolved_victim_deaths.len() as u32;
        summary.unresolved_victim_claims += factors.unresolved_victim_claim_ids.len() as u32;
        summary.deaths_by_side += factors.deaths_by_side.values().copied().sum::<u32>();
        summary.unknown_side_death_victims += factors.unknown_side_death_victim_keys.len() as u32;
        summary.known_reward_killers += factors.kill_reward_by_killer.len() as u32;
        for amount in factors.kill_reward_by_killer.values() {
            summary.known_reward_total = summary.known_reward_total.saturating_add(*amount);
        }
        summary.unknown_kill_reward_claims += factors.unknown_kill_reward_claim_ids.len() as u32;
        summary.round_numbers.push(round.round);
    }
    summary
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::economy_estimation::observations::MOMENT_LIVE;
    use crate::core::economy_estimation::unified::assembler::UnifiedAssembleInput as AssemblerInput;
    use crate::core::economy_estimation::unified::contract::UnifiedAssemblerConfig;
    use crate::core::economy_estimation::unified::evidence_factors::{
        KillRewardStatus, PersonalSaveStatus,
    };
    use crate::core::rules::{PriceTable, Side};
    use crate::core::vision::killfeed_segment::{
        DebugInfo, IconCandidate, LayoutInfo, QualityInfo, RoleBox, Roles, SegmentRect,
        SegmentRowOutput,
    };

    fn rect(x: i32, y: i32, w: i32, h: i32) -> SegmentRect {
        SegmentRect::new(x, y, w, h)
    }

    fn role_box(
        role: &str,
        present: bool,
        confidence: f64,
        ambiguous: bool,
        ambiguity: &str,
    ) -> RoleBox {
        RoleBox {
            role: role.to_string(),
            present,
            rect_row: present.then(|| rect(1, 2, 10, 4)),
            rect_roi: present.then(|| rect(11, 12, 10, 4)),
            rect_source: present.then(|| rect(21, 22, 10, 4)),
            source_frame: present.then(|| rect(21, 22, 10, 4)),
            confidence,
            ambiguous,
            ambiguity: ambiguity.to_string(),
            ambiguity_flags: if ambiguous {
                vec![ambiguity.to_string()]
            } else {
                Vec::new()
            },
            glyph_components: if present { 5 } else { 0 },
            name_strip_file: present.then(|| "local/should/not/be/retained.png".to_string()),
        }
    }

    fn empty_roles() -> Roles {
        Roles {
            killer: role_box("killer", false, 0.0, true, "absent"),
            assisters: Vec::new(),
            victim: role_box("victim", false, 0.0, true, "absent"),
        }
    }

    fn layout(classification: &str, confidence: f64, warnings: &[&str]) -> LayoutInfo {
        LayoutInfo {
            classification: classification.to_string(),
            has_killer: false,
            has_assister: false,
            assist_count: 0,
            has_victim: false,
            has_separator_icons: false,
            icon_count: 0,
            assist_marker_count: 0,
            confidence,
            ambiguous: false,
            ambiguity_flags: Vec::new(),
            warnings: warnings.iter().map(|item| item.to_string()).collect(),
        }
    }

    fn quality() -> QualityInfo {
        QualityInfo {
            row_quality: Some("high".to_string()),
            median_contrast: 50.0,
            low_contrast: false,
            content_left: 1,
            content_right: 100,
            foreground_components: 10,
            expected_icon_height: 16.0,
            icon_anchor_count: 1,
            unknown_icon_count: 0,
        }
    }

    fn debug() -> DebugInfo {
        DebugInfo {
            text_component_count: 8,
            icon_component_count: 1,
            mixed_text_between_separators: 0,
        }
    }

    fn icon(
        raw: Option<&str>,
        canonical: Option<&str>,
        icon_class: &str,
        is_weapon: bool,
        ambiguous: bool,
        decision: &str,
        modifier_flags: &[&str],
    ) -> IconEntry {
        IconEntry {
            raw_icon_id: raw.map(str::to_string),
            weapon: raw.map(str::to_string),
            canonical_weapon_id: canonical.map(str::to_string),
            icon_class: icon_class.to_string(),
            semantic_group: (icon_class == "weapon").then(|| "rifle".to_string()),
            modifier_flags: modifier_flags.iter().map(|item| item.to_string()).collect(),
            is_knife: false,
            is_weapon,
            is_modifier: icon_class == "modifier",
            is_environment: false,
            is_assist_marker: false,
            meaning: format!("{icon_class} icon"),
            score: 0.95,
            confidence: 0.9,
            class_confidence: 0.9,
            threshold: 0.68,
            unambiguous: !ambiguous,
            ambiguous,
            ambiguous_with: if ambiguous {
                vec!["alt_icon".to_string()]
            } else {
                Vec::new()
            },
            raw_variant_ambiguous: false,
            unknown: icon_class == "unknown",
            decision: decision.to_string(),
            top_candidates: vec![IconCandidate {
                raw_icon_id: raw.unwrap_or("unknown").to_string(),
                score: 0.95,
                semantic_group: None,
                is_knife: false,
            }],
            rect_row: rect(50, 3, 20, 14),
            rect_roi: Some(rect(60, 13, 20, 14)),
            rect_source: Some(rect(70, 23, 20, 14)),
            source_frame: Some(rect(70, 23, 20, 14)),
            role_hint: "separator".to_string(),
            separator: true,
        }
    }

    fn row(
        round: Option<u32>,
        phase: Option<&str>,
        captured_at_ms: Option<u64>,
        classification: &str,
        roles: Roles,
        icons: Vec<IconEntry>,
    ) -> SegmentationRow {
        SegmentationRow {
            segment: SegmentRowOutput {
                schema_version: SEGMENTATION_ROW_SCHEMA_VERSION,
                algo_version: SEGMENTATION_ROW_ALGO_VERSION.to_string(),
                stage_boundary: "stage2-row-content-split-no-ocr".to_string(),
                layout: layout(classification, 0.95, &[]),
                roles,
                assist_markers: Vec::new(),
                icons,
                quality: quality(),
                debug: debug(),
            },
            session_id: Some("session-redacted".to_string()),
            frame_id: Some(25),
            captured_at_ms,
            round,
            round_phase: phase.map(str::to_string),
            row_id: Some(0),
            slot: Some(0),
            row_meta: Some(SegmentationRowMeta {
                confidence: Some(0.9),
                fingerprint: Some("fp-redacted".to_string()),
                quality: Some("high".to_string()),
                score: Some(0.9),
            }),
            roi_origin: Some(SegmentationOrigin { x: 10, y: 20 }),
            row_rect_local: Some(rect(0, 0, 200, 20)),
            row_rect_source: Some(rect(100, 50, 200, 20)),
            source_frame_size: Some(SegmentationSize { w: 1280, h: 720 }),
            killer_resolution: None,
            assister_resolutions: Vec::new(),
            victim_resolution: None,
            raw_text: None,
        }
    }

    fn resolution(
        text: &str,
        identity_key: Option<&str>,
        side: Option<Side>,
        confidence: f32,
        ambiguous: bool,
    ) -> RoleResolutionInput {
        RoleResolutionInput {
            display_text: Some(text.to_string()),
            identity_key: identity_key.map(str::to_string),
            resolved: identity_key.map(|_| true),
            ambiguous,
            confidence: Some(confidence),
            side,
            candidates: Vec::new(),
        }
    }

    fn regular_roles() -> Roles {
        Roles {
            killer: role_box("killer", true, 0.9, false, "none"),
            assisters: Vec::new(),
            victim: role_box("victim", true, 0.85, false, "none"),
        }
    }

    fn ak_icon() -> IconEntry {
        icon(
            Some("ak47"),
            Some("ak47"),
            "weapon",
            true,
            false,
            "matched",
            &[],
        )
    }

    #[test]
    fn parses_segmentation_json_object_and_drops_file_paths() {
        let row = row(
            Some(7),
            Some("live"),
            Some(123_456),
            "normal_kill",
            regular_roles(),
            vec![ak_icon()],
        );
        let json = serde_json::to_string(&row).unwrap();
        let parsed: SegmentationRow = parse_row_json(&json).unwrap();
        assert_eq!(parsed, row);
        let conversion = convert_row(&parsed);
        assert_eq!(conversion.round, Some(7));
        assert_eq!(conversion.phase.as_deref(), Some("live"));
        assert_eq!(conversion.captured_at_ms, Some(123_456));
        assert_eq!(conversion.frame_id, Some(25));
        assert_eq!(
            conversion.geometry.roi_origin,
            Some(SegmentationOrigin { x: 10, y: 20 })
        );
        assert!(conversion.killer.geometry.has_name_strip);
        // Paths from RoleBox are intentionally not retained in conversion JSON.
        let serialized = serde_json::to_string(&conversion).unwrap();
        assert!(!serialized.contains("should/not/be/retained"));
    }

    #[test]
    fn assisted_kill_preserves_multi_assisters_and_never_rewards_assister() {
        let roles = Roles {
            killer: role_box("killer", true, 0.95, false, "none"),
            assisters: vec![
                role_box("assister", true, 0.9, false, "none"),
                role_box("assister", true, 0.88, false, "none"),
            ],
            victim: role_box("victim", true, 0.9, false, "none"),
        };
        let mut row = row(
            Some(5),
            Some("live"),
            Some(2_000),
            "assisted_kill",
            roles,
            vec![ak_icon()],
        );
        row.killer_resolution = Some(resolution(
            "killer-a",
            Some("id-killer"),
            Some(Side::CT),
            0.92,
            false,
        ));
        row.assister_resolutions = vec![
            resolution(
                "assister-one",
                Some("id-assist-1"),
                Some(Side::CT),
                0.9,
                false,
            ),
            resolution(
                "assister-two",
                Some("id-assist-2"),
                Some(Side::CT),
                0.85,
                false,
            ),
        ];
        row.victim_resolution = Some(resolution(
            "victim-b",
            Some("id-victim"),
            Some(Side::T),
            0.91,
            false,
        ));

        let conversion = convert_row(&row);
        assert_eq!(conversion.assisters.len(), 2);
        assert!(conversion.kill.is_some());
        let output = run_segmentation_evidence(&[row], Some(3_000), &RuleTable::default()).unwrap();
        let round = output.round(5).unwrap();
        assert_eq!(round.evidence_view.claims.len(), 1);
        let claim = &round.evidence_view.claims[0];
        assert_eq!(claim.killer.identity_key.as_deref(), Some("id-killer"));
        assert_eq!(claim.victim.identity_key.as_deref(), Some("id-victim"));
        assert_eq!(claim.assisters.len(), 2);
        assert_eq!(
            claim.assisters[0].identity_key.as_deref(),
            Some("id-assist-1")
        );
        assert_eq!(
            claim.assisters[1].identity_key.as_deref(),
            Some("id-assist-2")
        );
        assert_eq!(
            claim.assisters[0].display_text.as_deref(),
            Some("assister-one")
        );
        for assister in &claim.assisters {
            assert_ne!(assister.match_key(), claim.killer.match_key());
        }
        let factor = &round.factors.claims[0];
        assert_eq!(factor.kill_reward.status, KillRewardStatus::Known);
        assert_eq!(factor.kill_reward.amount, Some(300));
        assert_eq!(
            factor.victim_death.personal_save_status,
            PersonalSaveStatus::Impossible
        );
        let rewards = &round.factors.kill_reward_by_killer;
        assert_eq!(rewards.get("id-killer"), Some(&300));
        assert!(!rewards.contains_key("id-assist-1"));
        assert!(!rewards.contains_key("id-assist-2"));
        assert_eq!(output.summary.known_reward_total, 300);
        assert_eq!(output.summary.multi_assister_rows, 1);
    }

    #[test]
    fn ambiguous_identity_weapon_and_missing_side_stay_unknown() {
        let mut killer_box = role_box("killer", true, 0.7, true, "low_layout_confidence");
        killer_box.ambiguity_flags = vec!["low_layout_confidence".to_string()];
        let mut victim_box = role_box("victim", true, 0.8, false, "none");
        victim_box.confidence = 0.8;
        let roles = Roles {
            killer: killer_box,
            assisters: Vec::new(),
            victim: victim_box,
        };
        let ambiguous_glock = icon(
            Some("glock"),
            Some("glock"),
            "weapon",
            true,
            true,
            "ambiguous",
            &[],
        );
        let mut row = row(
            Some(9),
            Some("live"),
            Some(4_000),
            "normal_kill",
            roles,
            vec![ambiguous_glock],
        );
        row.killer_resolution = Some(RoleResolutionInput {
            display_text: Some("maybe-killer".to_string()),
            identity_key: Some("id-should-not-resolve".to_string()),
            resolved: Some(true),
            ambiguous: false,
            confidence: Some(0.5),
            side: None,
            candidates: vec![
                SegmentationIdentityCandidateInput {
                    identity_key: Some("id-cand-1".to_string()),
                    display_text: Some("maybe-killer".to_string()),
                    confidence: Some(0.5),
                },
                SegmentationIdentityCandidateInput {
                    identity_key: Some("id-cand-2".to_string()),
                    display_text: Some("other-killer".to_string()),
                    confidence: Some(0.45),
                },
            ],
        });
        row.victim_resolution = Some(resolution("victim", Some("id-victim"), None, 0.8, false));

        let conversion = convert_row(&row);
        assert!(conversion.killer.role_box_ambiguous);
        assert!(!conversion.killer.identity_resolved);
        assert_eq!(conversion.killer.identity_key, None);
        assert_eq!(
            conversion.killer.display_text.as_deref(),
            Some("maybe-killer")
        );
        assert_eq!(conversion.killer.candidates.len(), 2);
        assert!(conversion
            .unknown_flags
            .contains(&"weapon_ambiguous".to_string()));
        assert!(conversion
            .unknown_flags
            .contains(&"killer_identity_ambiguous".to_string()));
        assert!(conversion
            .unknown_flags
            .contains(&"killer_side_unknown".to_string()));
        assert_eq!(
            conversion.weapon.as_ref().unwrap().raw_icon_id.as_deref(),
            Some("glock")
        );
        let kill = conversion.kill.as_ref().unwrap();
        assert_eq!(kill.attacker_id, None);
        assert_eq!(kill.attacker_name.as_deref(), Some("maybe-killer"));
        assert_eq!(kill.weapon, None);
        assert_eq!(kill.raw_text, None);

        let output = run_segmentation_evidence(&[row], Some(5_000), &RuleTable::default()).unwrap();
        let round = output.round(9).unwrap();
        let claim = &round.evidence_view.claims[0];
        assert_eq!(claim.killer.identity_key, None);
        assert_eq!(claim.killer.display_text.as_deref(), Some("maybe-killer"));
        assert!(!claim.killer.resolved);
        assert_eq!(claim.victim.identity_key.as_deref(), Some("id-victim"));
        assert_eq!(claim.victim.side, None);
        assert!(claim.weapon.is_none());
        let factor = &round.factors.claims[0];
        assert_eq!(
            factor.victim_death.personal_save_status,
            PersonalSaveStatus::Impossible
        );
        assert_eq!(factor.kill_reward.status, KillRewardStatus::Unknown);
        assert!(factor.killer_weapon_use.is_none());
        assert_eq!(round.factors.kill_reward_by_killer.len(), 0);
        assert_eq!(round.factors.unknown_kill_reward_claim_ids.len(), 1);
        assert!(round.factors.deaths_by_side.is_empty());
        assert_eq!(
            round.factors.unknown_side_death_victim_keys,
            vec!["id-victim".to_string()]
        );
        assert_eq!(output.summary.known_reward_total, 0);
    }

    #[test]
    fn weapon_canonical_unknown_and_modifier_handling() {
        let canonical_icon = icon(
            Some("weapon_ak47"),
            Some("ak47"),
            "weapon",
            true,
            false,
            "matched",
            &[],
        );
        let modifier_icon = icon(
            Some("icon_headshot"),
            None,
            "modifier",
            false,
            false,
            "matched",
            &["headshot"],
        );
        let unknown_icon = icon(None, None, "unknown", false, true, "unknown_icon", &[]);
        let mut row = row(
            Some(3),
            Some("live"),
            Some(1_000),
            "normal_kill",
            regular_roles(),
            vec![canonical_icon, modifier_icon, unknown_icon],
        );
        row.killer_resolution = Some(resolution(
            "alice",
            Some("id-a"),
            Some(Side::CT),
            0.9,
            false,
        ));
        row.victim_resolution = Some(resolution("bob", Some("id-b"), Some(Side::T), 0.9, false));
        let conversion = convert_row(&row);
        assert_eq!(
            conversion.weapon.as_ref().unwrap().raw_icon_id.as_deref(),
            Some("weapon_ak47")
        );
        assert_eq!(
            conversion
                .weapon
                .as_ref()
                .unwrap()
                .canonical_weapon_id
                .as_deref(),
            Some("ak47")
        );
        assert_eq!(conversion.modifier_flags.get("headshot"), Some(&true));
        assert!(conversion
            .unknown_flags
            .contains(&"unknown_icon_token".to_string()));
        let kill = conversion.kill.as_ref().unwrap();
        assert_eq!(kill.weapon.as_deref(), Some("ak47"));
        assert_eq!(kill.weapon_icon_confidence, Some(0.9));
        assert_eq!(kill.headshot, Some(true));
        assert_eq!(kill.modifier_flags.get("headshot"), Some(&true));
        assert_eq!(kill.field_confidence.get("weapon"), Some(&0.9));
        assert_eq!(kill.confidence, 0.85);

        let output = run_segmentation_evidence(&[row], Some(2_000), &RuleTable::default()).unwrap();
        let claim = &output.round(3).unwrap().evidence_view.claims[0];
        assert_eq!(
            claim.weapon.as_ref().unwrap().canonical.as_deref(),
            Some("ak47")
        );
        assert_eq!(claim.weapon.as_ref().unwrap().raw.as_deref(), Some("ak47"));
        assert_eq!(claim.modifier_flags.get("headshot"), Some(&true));
        let factor = &output.round(3).unwrap().factors.claims[0];
        assert_eq!(factor.kill_reward.status, KillRewardStatus::Known);
        assert_eq!(factor.kill_reward.amount, Some(300));
    }

    #[test]
    fn victim_only_and_incomplete_rows_do_not_invent_actors() {
        // Victim-only environment row: killer role absent, ambiguous planted_c4.
        let env_roles = Roles {
            killer: role_box("killer", false, 0.0, true, "absent"),
            assisters: Vec::new(),
            victim: role_box("victim", true, 0.6, false, "none"),
        };
        let planted = icon(
            Some("planted_c4"),
            None,
            "utility",
            false,
            true,
            "ambiguous",
            &[],
        );
        let mut env_row = row(
            Some(4),
            Some("over"),
            Some(2_000),
            "victim_only_environment",
            env_roles,
            vec![planted],
        );
        env_row.victim_resolution = Some(resolution("victim-env", Some("id-ve"), None, 0.6, false));
        let env_conv = convert_row(&env_row);
        assert!(!env_conv.killer.present);
        assert_eq!(env_conv.killer.identity_key, None);
        assert_eq!(
            env_conv.weapon.as_ref().unwrap().raw_icon_id.as_deref(),
            Some("planted_c4")
        );
        let env_kill = env_conv.kill.as_ref().unwrap();
        assert_eq!(env_kill.attacker_id, None);
        assert_eq!(env_kill.attacker_name, None);
        assert_eq!(env_kill.victim_id.as_deref(), Some("id-ve"));
        let output =
            run_segmentation_evidence(&[env_row], Some(3_000), &RuleTable::default()).unwrap();
        let claim = &output.round(4).unwrap().evidence_view.claims[0];
        assert!(claim.killer.is_unknown());
        assert_eq!(claim.victim.identity_key.as_deref(), Some("id-ve"));
        let factor = &output.round(4).unwrap().factors.claims[0];
        assert_eq!(
            factor.victim_death.personal_save_status,
            PersonalSaveStatus::Impossible
        );
        // Ambiguous environment icon is not promoted to a hard world weapon class.
        assert_eq!(factor.kill_reward.status, KillRewardStatus::Unknown);
        assert!(factor.killer_weapon_use.is_none());

        // Victim-only unattributed: role ambiguous blocks identity resolution.
        let unattributed_roles = Roles {
            killer: role_box("killer", false, 0.0, true, "absent"),
            assisters: Vec::new(),
            victim: role_box("victim", true, 0.2, true, "low_contrast"),
        };
        let mut unattributed_row = row(
            Some(4),
            Some("over"),
            Some(2_500),
            "victim_only_unattributed",
            unattributed_roles,
            vec![icon(
                Some("glock"),
                Some("glock"),
                "weapon",
                true,
                true,
                "ambiguous",
                &[],
            )],
        );
        unattributed_row.victim_resolution =
            Some(resolution("tiny", Some("id-claimed"), None, 0.2, false));
        let unattributed_output =
            run_segmentation_evidence(&[unattributed_row], Some(3_000), &RuleTable::default())
                .unwrap();
        let factor = &unattributed_output.round(4).unwrap().factors.claims[0];
        assert_eq!(
            factor.victim_death.personal_save_status,
            PersonalSaveStatus::Unknown
        );
        assert_eq!(factor.victim_death.victim_match_key, "tiny");
        assert_eq!(factor.victim_identity_key, None);
        assert_eq!(unattributed_output.summary.claims, 1);

        // Killer-only incomplete: no victim actor invented.
        let incomplete_roles = Roles {
            killer: role_box("killer", true, 0.5, false, "none"),
            assisters: Vec::new(),
            victim: role_box("victim", false, 0.0, true, "absent"),
        };
        let mut incomplete_row = row(
            Some(4),
            Some("live"),
            Some(3_000),
            "killer_only_incomplete",
            incomplete_roles,
            vec![ak_icon()],
        );
        incomplete_row.killer_resolution = Some(resolution(
            "partial-killer",
            Some("id-pk"),
            Some(Side::CT),
            0.5,
            false,
        ));
        let incomplete_output =
            run_segmentation_evidence(&[incomplete_row], Some(4_000), &RuleTable::default())
                .unwrap();
        let view = &incomplete_output.round(4).unwrap().evidence_view;
        assert_eq!(view.claims.len(), 1);
        let incomplete_claim = view
            .claims
            .iter()
            .find(|claim| claim.killer.identity_key.as_deref() == Some("id-pk"))
            .unwrap();
        assert!(incomplete_claim.victim.is_unknown());
        let factors = &incomplete_output.round(4).unwrap().factors;
        let incomplete_factor = factors
            .claims
            .iter()
            .find(|claim| claim.killer_identity_key.as_deref() == Some("id-pk"))
            .unwrap();
        assert_eq!(
            incomplete_factor.victim_death.personal_save_status,
            PersonalSaveStatus::Unknown
        );
        // Missing victim side prevents teamkill-vs-normal distinction, so reward stays unknown.
        assert_eq!(
            incomplete_factor.kill_reward.status,
            KillRewardStatus::Unknown
        );
        assert!(factors
            .unresolved_victim_claim_ids
            .contains(&incomplete_factor.claim_id));

        // Empty row: no claim and skip reason preserved.
        let empty_row = row(
            Some(4),
            Some("live"),
            Some(3_500),
            "empty_or_unsegmented",
            empty_roles(),
            Vec::new(),
        );
        let empty_conv = convert_row(&empty_row);
        assert!(empty_conv.kill.is_none());
        assert!(empty_conv
            .skip_reasons
            .contains(&SegmentationSkipReason::NoActorEvidence));
        let empty_output =
            run_segmentation_evidence(&[empty_row], Some(4_000), &RuleTable::default()).unwrap();
        assert_eq!(empty_output.summary.ingested_rows, 0);
        assert_eq!(empty_output.summary.skipped_rows, 1);
        assert!(empty_output.round(4).is_none());
    }

    #[test]
    fn unambiguous_environment_death_has_no_kill_reward_and_keeps_victim_death() {
        let roles = Roles {
            killer: role_box("killer", false, 0.0, true, "absent"),
            assisters: Vec::new(),
            victim: role_box("victim", true, 0.8, false, "none"),
        };
        let mut env_row = row(
            Some(6),
            Some("over"),
            Some(5_000),
            "victim_only_environment",
            roles,
            vec![icon(
                Some("planted_c4"),
                Some("planted_c4"),
                "utility",
                false,
                false,
                "matched",
                &[],
            )],
        );
        env_row.victim_resolution = Some(resolution(
            "victim",
            Some("id-v"),
            Some(Side::T),
            0.8,
            false,
        ));
        let conversion = convert_row(&env_row);
        assert!(conversion.weapon_usable);
        assert_eq!(
            conversion.kill.as_ref().unwrap().weapon.as_deref(),
            Some("planted_c4")
        );
        let output =
            run_segmentation_evidence(&[env_row], Some(6_000), &RuleTable::default()).unwrap();
        let round = output.round(6).unwrap();
        let factor = &round.factors.claims[0];
        assert_eq!(factor.kill_reward.status, KillRewardStatus::NotApplicable);
        assert_eq!(factor.kill_reward.amount, None);
        assert_eq!(
            factor.victim_death.personal_save_status,
            PersonalSaveStatus::Impossible
        );
        assert_eq!(factor.victim_side, Some(Side::T));
        assert_eq!(round.factors.deaths_by_side.get(&Side::T), Some(&1));
        assert!(round.factors.kill_reward_by_killer.is_empty());
        assert!(round.factors.unknown_kill_reward_claim_ids.is_empty());
        assert_eq!(
            output.summary.usable_weapon_counts.get("planted_c4"),
            Some(&1)
        );
    }

    #[test]
    fn missing_round_phase_timestamp_flagged_and_skipped_without_fabrication() {
        let row = row(
            None,
            None,
            Some(0),
            "normal_kill",
            regular_roles(),
            vec![ak_icon()],
        );
        let conversion = convert_row(&row);
        assert_eq!(conversion.round, None);
        assert_eq!(conversion.phase, None);
        assert_eq!(conversion.captured_at_ms, None);
        assert_eq!(conversion.kill.as_ref().unwrap().observed_at_ms, None);
        assert!(conversion
            .unknown_flags
            .contains(&"observed_time_unknown".to_string()));
        assert!(conversion
            .unknown_flags
            .contains(&"round_unknown".to_string()));
        assert!(conversion
            .unknown_flags
            .contains(&"phase_unknown".to_string()));
        assert!(conversion
            .skip_reasons
            .contains(&SegmentationSkipReason::MissingRound));
        assert!(conversion
            .skip_reasons
            .contains(&SegmentationSkipReason::MissingPhase));
        assert!(conversion
            .skip_reasons
            .contains(&SegmentationSkipReason::MissingTimestamp));
        assert!(conversion.to_economy_batch().is_err());

        let output = run_segmentation_evidence(&[row], None, &RuleTable::default()).unwrap();
        assert_eq!(output.summary.input_rows, 1);
        assert_eq!(output.summary.ingested_rows, 0);
        assert_eq!(output.summary.skipped_rows, 1);
        assert!(output.rounds.is_empty());
        assert_eq!(output.skipped[0].reasons.len(), 3);
    }

    #[test]
    fn duplicate_sightings_dedup_with_max_confidence_and_window() {
        let mut first = row(
            Some(8),
            Some("live"),
            Some(1_000),
            "normal_kill",
            regular_roles(),
            vec![ak_icon()],
        );
        first.frame_id = Some(10);
        first.killer_resolution = Some(resolution(
            "alice",
            Some("id-a"),
            Some(Side::CT),
            0.9,
            false,
        ));
        first.victim_resolution = Some(resolution("bob", Some("id-b"), Some(Side::T), 0.85, false));
        let mut second = first.clone();
        second.frame_id = Some(11);
        second.captured_at_ms = Some(1_500);
        second.killer_resolution = Some(resolution(
            "alice",
            Some("id-a"),
            Some(Side::CT),
            0.6,
            false,
        ));
        second.victim_resolution = Some(resolution("bob", Some("id-b"), Some(Side::T), 0.6, false));

        let output =
            run_segmentation_evidence(&[second, first], Some(2_000), &RuleTable::default())
                .unwrap();
        let round = output.round(8).unwrap();
        assert_eq!(round.evidence_view.claims.len(), 1);
        let claim = &round.evidence_view.claims[0];
        assert_eq!(claim.sightings, 2);
        assert_eq!(claim.observation_window_ms.earliest_ms, 1_000);
        assert_eq!(claim.observation_window_ms.latest_ms, 1_500);
        // max of correlated sightings, never product.
        assert!((claim.confidence - 0.85).abs() < 1e-5);
        assert_eq!(
            round.evidence_view.coverage.duplicate_sightings_collapsed,
            1
        );
        assert_eq!(round.evidence_view.coverage.claims, 1);
        assert_eq!(round.factors.kill_reward_by_killer.get("id-a"), Some(&300));
        // Input order did not matter.
        let output_reversed = run_segmentation_evidence(
            &[claim_input_second(), claim_input_first()],
            Some(2_000),
            &RuleTable::default(),
        )
        .unwrap();
        assert_eq!(output_reversed.rounds, output.rounds);
    }

    fn claim_input_first() -> SegmentationRow {
        let mut first = row(
            Some(8),
            Some("live"),
            Some(1_000),
            "normal_kill",
            regular_roles(),
            vec![ak_icon()],
        );
        first.frame_id = Some(10);
        first.killer_resolution = Some(resolution(
            "alice",
            Some("id-a"),
            Some(Side::CT),
            0.9,
            false,
        ));
        first.victim_resolution = Some(resolution("bob", Some("id-b"), Some(Side::T), 0.85, false));
        first
    }

    fn claim_input_second() -> SegmentationRow {
        let mut second = claim_input_first();
        second.frame_id = Some(11);
        second.captured_at_ms = Some(1_500);
        second.killer_resolution = Some(resolution(
            "alice",
            Some("id-a"),
            Some(Side::CT),
            0.6,
            false,
        ));
        second.victim_resolution = Some(resolution("bob", Some("id-b"), Some(Side::T), 0.6, false));
        second
    }

    #[test]
    fn deterministic_ordering_and_causal_cutoff() {
        let rows = vec![claim_input_second(), claim_input_first()];
        let first = run_segmentation_evidence(&rows, None, &RuleTable::default()).unwrap();
        let second = run_segmentation_evidence(&rows, None, &RuleTable::default()).unwrap();
        assert_eq!(first, second);
        assert_eq!(first.rows.len(), 2);
        assert!(first.rows[0].captured_at_ms <= first.rows[1].captured_at_ms);
        assert_eq!(first.round(8).unwrap().as_of_ms, 1_500);
        assert_eq!(first.rows[0].row_key, "session-redacted:f10:r0:s0");
        assert_eq!(first.rows[1].row_key, "session-redacted:f11:r0:s0");

        let cutoff = run_segmentation_evidence(&rows, Some(1_200), &RuleTable::default()).unwrap();
        let round = cutoff.round(8).unwrap();
        assert_eq!(round.as_of_ms, 1_200);
        assert_eq!(round.evidence_view.claims.len(), 1);
        assert_eq!(round.evidence_view.coverage.excluded_future_claims, 1);
        assert_eq!(
            round.evidence_view.claims[0]
                .observation_window_ms
                .earliest_ms,
            1_000
        );
    }

    #[test]
    fn assembler_receives_segmentation_evidence_diagnostics() {
        let mut row = row(
            Some(3),
            Some("live"),
            Some(1_000),
            "normal_kill",
            regular_roles(),
            vec![ak_icon()],
        );
        row.killer_resolution = Some(resolution(
            "alice",
            Some("id-a"),
            Some(Side::CT),
            0.9,
            false,
        ));
        row.victim_resolution = Some(resolution("bob", Some("id-b"), Some(Side::T), 0.9, false));
        let rules = RuleTable::default();
        let prices = PriceTable::default();
        let input = AssemblerInput {
            round: 3,
            side: Side::CT,
            phase: MOMENT_LIVE,
            team_estimate: None,
            player_estimates: &[],
            observations: None,
            rules: &rules,
            prices: &prices,
        };
        let config = UnifiedAssemblerConfig::default();
        let output =
            run_segmentation_evidence_and_assemble(&[row], Some(2_000), &input, &config).unwrap();
        assert_eq!(output.evidence.summary.claims, 1);
        let assembled = output.assembled.expect("assembled estimate");
        assert!(assembled
            .coverage
            .evidence_sources
            .iter()
            .any(|source| source == "kill_evidence"));
        assert!(assembled
            .diagnostics
            .notes
            .iter()
            .any(|note| note.contains("kill evidence factors:")));
        assert!(assembled
            .team
            .assumptions
            .iter()
            .any(|assumption| assumption.contains("kill evidence factors are derived")));
    }
}
