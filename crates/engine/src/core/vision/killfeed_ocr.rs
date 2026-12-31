//! Pure killfeed name-strip preprocessing, name-image cache planning and
//! OCR request/cache planning.
//!
//! Runtime-relevant port of the offline Stage 2B harness
//! (`crates/engine/scripts/vision/killfeed_ocr_eval.py`), intentionally free
//! of file I/O, Pillow, image decoders, network access or probe process
//! invocation. Callers supply RGB8/Gray8 [`NameImage`] buffers and ROIs; the
//! external probe/runtime seam stays outside this module.
//!
//! Reuses the committed [`super::name_cluster`] core directly:
//! * [`NameImage`] / [`NameDescriptor`] for colour-independent glyph
//!   descriptors;
//! * [`NameClusterer`] for sequential per-session representative assignment,
//!   duplicate/near-identical ambiguity handling and cluster records;
//! * [`NameClusterConfig`] thresholds/ambiguity margins.
//!
//! Pipeline:
//! 1. `plan_row` cuts killer/assister/victim role boxes separately (assisters
//!    are never relabeled as killers; no economy/kill-reward inference),
//!    crops with padding, resizes to recognition height (default 48 px,
//!    aspect-preserving), pads to fixed width buckets with deterministic
//!    border-median fill, computes a content-addressed SHA-256 digest and
//!    luminance buffer, and extracts a [`NameDescriptor`].
//! 2. Low-quality/blank strips skip clustering/OCR; new clusters need
//!    representative OCR; matched clusters reuse cached/representative OCR;
//!    ambiguous/near-identical strips are OCRed independently without cluster
//!    assignment (and stay unresolved for later identity/temporal resolution).
//! 3. Pending OCR tasks are grouped into width-bucket batches with
//!    deterministic ordering and cache keys (`ocrKey` + normalized digest).
//!    Raw OCR results are parsed/kept separately from resolution, preserving
//!    `rawText`, every candidate and confidence unchanged.
//!
//! Python-reference differences (deliberate, see tests):
//! * Image resampling uses a pure center-aligned bilinear filter with edge
//!   clamping (no Pillow prefilter/rounding), so arbitrary-pixel normalized
//!   digests may drift from Pillow; geometry, fill, keys and digest formula
//!   match, and uniform-colour fixtures digest-match exactly.
//! * Text-preservation flags/payload construction match the Python reference
//!   semantics for valid probe/mock payload shapes; malformed result items are
//!   rejected more strictly here. Raw candidate ordering/confidence preserves
//!   zero-confidence entries above missing-confidence entries and never
//!   rewrites text.
//! * Roster identity resolution is intentionally not part of this module:
//!   [`OcrRawRecord`] carries only raw OCR evidence, never rewritten text or
//!   roster/economy fields.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

use super::layout::PixelRect;
use super::name_cluster::{
    AssignmentReason, AssignmentStatus, ClusterCandidate, ClusterRecord, ClusterSeedState,
    ClusterSnapshot, CropMetadata, DescriptorMeta, NameClusterConfig, NameClusterError,
    NameClusterer, NameDescriptor, NameImage, PixelFormat,
};
use super::ocr::OcrBbox;

/// Default recognition strip height in pixels.
pub const DEFAULT_OCR_HEIGHT: u32 = 48;
/// Default padding added around role boxes before cropping.
pub const DEFAULT_STRIP_PAD_PX: u32 = 2;
/// Default fixed width buckets for padded recognition strips.
pub const DEFAULT_WIDTH_BUCKETS: [u32; 9] = [64, 96, 128, 160, 192, 256, 320, 384, 512];
/// Version of the border-median padding/digest algorithm.
pub const PADDING_ALGORITHM_VERSION: u32 = 1;
/// Raw OCR cache wrapper schema identifier (matches Python harness).
pub const RAW_CACHE_SCHEMA: &str = "killfeed-ocr-raw-cache-v1";
/// Strip record schema identifier (metadata contract).
pub const STRIP_SCHEMA_ID: &str = "killfeed-ocr-strip-v1";
/// Raw OCR record schema identifier.
pub const RAW_RECORD_SCHEMA_ID: &str = "killfeed-ocr-raw-v1";
/// Semantic guarantee: an assister strip is never treated as the killer.
pub const ASSISTER_IS_NOT_KILLER: bool = true;
/// Semantic guarantee: killfeed name OCR does not infer economy values.
pub const ECONOMY_INFERRED: bool = false;
/// Semantic guarantee: assists pay no kill reward and get no kill credit.
pub const ASSISTS_PAY_KILL_REWARD: bool = false;
/// Semantic guarantee: kill reward is never applied by this stage.
pub const KILL_REWARD_APPLIED: bool = false;

/// Errors from pure killfeed OCR preprocessing/planning.
#[derive(Clone, Debug, PartialEq)]
pub enum KillfeedOcrError {
    /// Invalid configuration (dimensions, buckets, thresholds, keys).
    InvalidConfig(String),
    /// Invalid/malformed caller input or duplicate ids.
    InvalidInput(String),
    /// Crop/role box produces no pixels inside the source image.
    EmptyCrop(String),
    /// Malformed raw OCR response/cache payload.
    InvalidOcrResponse(String),
    /// Underlying name-cluster validation/descriptor error.
    NameCluster(NameClusterError),
}

impl std::fmt::Display for KillfeedOcrError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidConfig(m) => write!(f, "invalid killfeed OCR config: {m}"),
            Self::InvalidInput(m) => write!(f, "invalid killfeed OCR input: {m}"),
            Self::EmptyCrop(m) => write!(f, "empty killfeed name crop: {m}"),
            Self::InvalidOcrResponse(m) => write!(f, "invalid raw OCR response: {m}"),
            Self::NameCluster(e) => write!(f, "name cluster error: {e}"),
        }
    }
}

impl std::error::Error for KillfeedOcrError {}

impl From<NameClusterError> for KillfeedOcrError {
    fn from(value: NameClusterError) -> Self {
        Self::NameCluster(value)
    }
}

/// Killfeed row player role. Roles stay distinct through the whole pipeline.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum NameRole {
    /// Player credited with the kill.
    Killer,
    /// Assisting player (never the killer; no kill reward/economy inference).
    Assister,
    /// Victim of the kill.
    Victim,
}

impl NameRole {
    /// Execution order used for deterministic strip/task ordering.
    pub const ALL: [NameRole; 3] = [NameRole::Killer, NameRole::Assister, NameRole::Victim];

    /// Wire/record string (`killer`/`assister`/`victim`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Killer => "killer",
            Self::Assister => "assister",
            Self::Victim => "victim",
        }
    }

    /// Whether this role is the assisting player.
    pub const fn is_assister(self) -> bool {
        matches!(self, Self::Assister)
    }
}

/// Distinct role slot preserving multiple assisters per killfeed row.
///
/// Serialized as the canonical wire key `killer`, `assister`, `assister2`, ...
/// or `victim` so Stage 2/Python adapter role strings round-trip exactly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RoleSlot {
    role: NameRole,
    assister_index: Option<u32>,
}

impl RoleSlot {
    /// Killer slot.
    pub const fn killer() -> Self {
        Self {
            role: NameRole::Killer,
            assister_index: None,
        }
    }

    /// Zero-based assister slot (`0` -> `assister`, `1` -> `assister2`, ...).
    pub const fn assister(index: u32) -> Self {
        Self {
            role: NameRole::Assister,
            assister_index: Some(index),
        }
    }

    /// Victim slot.
    pub const fn victim() -> Self {
        Self {
            role: NameRole::Victim,
            assister_index: None,
        }
    }

    /// Legacy single-role mapping (first assister for `NameRole::Assister`).
    pub const fn for_role_group(role: NameRole) -> Self {
        match role {
            NameRole::Killer => Self::killer(),
            NameRole::Assister => Self::assister(0),
            NameRole::Victim => Self::victim(),
        }
    }

    /// Underlying broad role group.
    pub const fn role_group(self) -> NameRole {
        self.role
    }

    /// Zero-based assister index (`None` for killer/victim).
    pub const fn assister_index(self) -> Option<u32> {
        self.assister_index
    }

    /// Whether this slot is an assister.
    pub const fn is_assister(self) -> bool {
        matches!(self.role, NameRole::Assister)
    }

    /// Canonical wire key (`killer`/`assister`/`assister2`/.../`victim`).
    pub fn key(self) -> String {
        match (self.role, self.assister_index) {
            (NameRole::Killer, _) => "killer".to_string(),
            (NameRole::Victim, _) => "victim".to_string(),
            (NameRole::Assister, Some(index)) if index == 0 => "assister".to_string(),
            (NameRole::Assister, Some(index)) => format!("assister{}", index + 1),
            (NameRole::Assister, None) => "assister".to_string(),
        }
    }

    /// Parse canonical wire key (returns `None` for unknown/invalid keys).
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "killer" => Some(Self::killer()),
            "assister" => Some(Self::assister(0)),
            "victim" => Some(Self::victim()),
            _ => {
                let rest = key.strip_prefix("assister")?;
                let suffix: u32 = rest.parse().ok()?;
                if suffix >= 2 {
                    Some(Self::assister(suffix - 1))
                } else {
                    None
                }
            }
        }
    }
}

impl std::fmt::Display for RoleSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.key())
    }
}

impl Serialize for RoleSlot {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.key())
    }
}

impl<'de> Deserialize<'de> for RoleSlot {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let key = String::deserialize(deserializer)?;
        Self::from_key(&key)
            .ok_or_else(|| serde::de::Error::custom(format!("invalid killfeed role key: {key}")))
    }
}

/// Explicit role/economy semantics emitted alongside evaluation summaries.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RoleSemantics {
    /// Assister is never merged/labeled as killer.
    pub assister_is_not_killer: bool,
    /// No economy inference is performed by this stage.
    pub economy_inferred: bool,
    /// No kill reward is applied by this stage.
    pub kill_reward_applied: bool,
    /// Assists pay no kill reward.
    pub assists_pay_kill_reward: bool,
}

/// Fixed role semantics contract.
pub const ROLE_SEMANTICS: RoleSemantics = RoleSemantics {
    assister_is_not_killer: ASSISTER_IS_NOT_KILLER,
    economy_inferred: ECONOMY_INFERRED,
    kill_reward_applied: KILL_REWARD_APPLIED,
    assists_pay_kill_reward: ASSISTS_PAY_KILL_REWARD,
};

/// One role box with optional segmentation confidence/ambiguity metadata.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RoleBox {
    /// Pixel rectangle in source-image coordinates.
    pub rect: PixelRect,
    /// Optional segmentation confidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f32>,
    /// Whether segmentation marked this role box ambiguous.
    #[serde(default)]
    pub ambiguous: bool,
    /// Optional ambiguity reasons.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ambiguity_reasons: Vec<String>,
}

impl RoleBox {
    /// Construct a simple role box with no confidence/ambiguity metadata.
    pub const fn new(rect: PixelRect) -> Self {
        Self {
            rect,
            confidence: None,
            ambiguous: false,
            ambiguity_reasons: Vec::new(),
        }
    }

    fn validate(&self, label: &str) -> Result<(), KillfeedOcrError> {
        if self.rect.w == 0 || self.rect.h == 0 {
            return Err(KillfeedOcrError::InvalidInput(format!(
                "{label} role box has zero width/height"
            )));
        }
        if let Some(c) = self.confidence {
            if !c.is_finite() || !(0.0..=1.0).contains(&c) {
                return Err(KillfeedOcrError::InvalidInput(format!(
                    "{label} role confidence out of range: {c}"
                )));
            }
        }
        Ok(())
    }
}

/// Distinct killer/assister/victim role boxes for one row.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RoleBoxes {
    /// Killer name box.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub killer: Option<RoleBox>,
    /// Optional legacy single-assister box (equivalent to `assisters[0]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assister: Option<RoleBox>,
    /// Optional additional assisters (authoritative when non-empty).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assisters: Vec<RoleBox>,
    /// Victim name box.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub victim: Option<RoleBox>,
}

impl RoleBoxes {
    /// Get the role box for a legacy role group (first assister for `Assister`).
    pub fn get(&self, role: NameRole) -> Option<&RoleBox> {
        match role {
            NameRole::Killer => self.killer.as_ref(),
            NameRole::Assister => self.assisters.first().or(self.assister.as_ref()),
            NameRole::Victim => self.victim.as_ref(),
        }
    }

    /// Get the role box for a specific slot (including multiple assisters).
    pub fn get_slot(&self, slot: RoleSlot) -> Option<&RoleBox> {
        match slot.role_group() {
            NameRole::Killer => self.killer.as_ref(),
            NameRole::Victim => self.victim.as_ref(),
            NameRole::Assister => {
                let index = slot.assister_index().unwrap_or(0) as usize;
                if !self.assisters.is_empty() {
                    self.assisters.get(index)
                } else if index == 0 {
                    self.assister.as_ref()
                } else {
                    None
                }
            }
        }
    }

    /// Present role slots in deterministic killer/assister.../victim order.
    pub fn ordered_slots(&self) -> Vec<(RoleSlot, &RoleBox)> {
        let mut out = Vec::new();
        if let Some(killer) = self.killer.as_ref() {
            out.push((RoleSlot::killer(), killer));
        }
        if !self.assisters.is_empty() {
            for (index, box_) in self.assisters.iter().enumerate() {
                out.push((RoleSlot::assister(index as u32), box_));
            }
        } else if let Some(assister) = self.assister.as_ref() {
            out.push((RoleSlot::assister(0), assister));
        }
        if let Some(victim) = self.victim.as_ref() {
            out.push((RoleSlot::victim(), victim));
        }
        out
    }

    fn validate(&self) -> Result<(), KillfeedOcrError> {
        if let Some(box_) = &self.killer {
            box_.validate("killer")?;
        }
        if let Some(box_) = &self.assister {
            box_.validate("assister")?;
        }
        for (index, box_) in self.assisters.iter().enumerate() {
            let label = RoleSlot::assister(index as u32).key();
            box_.validate(&label)?;
        }
        if let (Some(legacy), Some(first)) = (self.assister.as_ref(), self.assisters.first()) {
            if legacy != first {
                return Err(KillfeedOcrError::InvalidInput(
                    "roleBoxes assister conflicts with assisters[0]".to_string(),
                ));
            }
        }
        if self.killer.is_none()
            && self.assister.is_none()
            && self.assisters.is_empty()
            && self.victim.is_none()
        {
            return Err(KillfeedOcrError::InvalidInput(
                "row has no role boxes".to_string(),
            ));
        }
        Ok(())
    }
}

/// Segmentation row metadata with role boxes in source-image pixel space.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RowStripInput {
    /// Logical match/session identifier (sessions cluster independently).
    pub session_id: String,
    /// Source frame identifier (string or numeric-formatted).
    pub frame_id: String,
    /// Unique row identifier.
    pub row_id: String,
    /// Optional frame/capture timestamp in epoch ms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp_ms: Option<u64>,
    /// Optional row band geometry in source-image pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_band: Option<PixelRect>,
    /// Optional row confidence from segmentation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_confidence: Option<f32>,
    /// Whether segmentation marked the row ambiguous.
    #[serde(default)]
    pub row_ambiguous: bool,
    /// Optional row ambiguity reasons.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub row_ambiguity_reasons: Vec<String>,
    /// Killer/assister/victim boxes.
    pub role_boxes: RoleBoxes,
    /// Optional segmentation warnings.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

impl RowStripInput {
    /// Strip identifier (`<rowId>:<role>`), keeping roles distinct.
    pub fn strip_id(&self, role: NameRole) -> String {
        self.strip_id_for_slot(RoleSlot::for_role_group(role))
    }

    /// Strip identifier for a specific role slot (`assister2`, ...).
    pub fn strip_id_for_slot(&self, slot: RoleSlot) -> String {
        format!("{}:{}", self.row_id, slot.key())
    }

    fn validate(&self) -> Result<(), KillfeedOcrError> {
        if self.session_id.trim().is_empty() {
            return Err(KillfeedOcrError::InvalidInput(
                "row sessionId must not be empty".to_string(),
            ));
        }
        if self.row_id.trim().is_empty() {
            return Err(KillfeedOcrError::InvalidInput(
                "row rowId must not be empty".to_string(),
            ));
        }
        if self.frame_id.trim().is_empty() {
            return Err(KillfeedOcrError::InvalidInput(
                "row frameId must not be empty".to_string(),
            ));
        }
        if let Some(c) = self.row_confidence {
            if !c.is_finite() || !(0.0..=1.0).contains(&c) {
                return Err(KillfeedOcrError::InvalidInput(format!(
                    "row confidence out of range: {c}"
                )));
            }
        }
        self.role_boxes.validate()?;
        Ok(())
    }
}

/// Deterministic padding mode for normalized recognition strips.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum PaddingMode {
    /// Fill padded pixels with the upper-median RGB of the resized border.
    #[default]
    #[serde(rename = "border-median-rgb")]
    BorderMedianRgb,
}

impl PaddingMode {
    /// Wire string used in metadata/keys.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BorderMedianRgb => "border-median-rgb",
        }
    }
}

/// Recognition strip normalization configuration.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct StripNormalizationConfig {
    /// Target recognition height in pixels.
    pub ocr_height: u32,
    /// Padding added around each role box before clipping/cropping.
    pub strip_pad_px: u32,
    /// Strictly increasing fixed width buckets (must be positive).
    pub width_buckets: Vec<u32>,
    /// Deterministic fill strategy for padded width/height areas.
    pub padding_mode: PaddingMode,
}

impl Default for StripNormalizationConfig {
    fn default() -> Self {
        Self {
            ocr_height: DEFAULT_OCR_HEIGHT,
            strip_pad_px: DEFAULT_STRIP_PAD_PX,
            width_buckets: DEFAULT_WIDTH_BUCKETS.to_vec(),
            padding_mode: PaddingMode::BorderMedianRgb,
        }
    }
}

impl StripNormalizationConfig {
    /// Validate dimensions/buckets.
    pub fn validate(&self) -> Result<(), KillfeedOcrError> {
        if self.ocr_height == 0 || self.ocr_height > 512 {
            return Err(KillfeedOcrError::InvalidConfig(format!(
                "ocr_height must be 1..=512, got {}",
                self.ocr_height
            )));
        }
        if self.width_buckets.is_empty() {
            return Err(KillfeedOcrError::InvalidConfig(
                "width_buckets must not be empty".to_string(),
            ));
        }
        let mut prev = 0u32;
        for &bucket in &self.width_buckets {
            if bucket == 0 {
                return Err(KillfeedOcrError::InvalidConfig(
                    "width_buckets entries must be positive".to_string(),
                ));
            }
            if bucket <= prev {
                return Err(KillfeedOcrError::InvalidConfig(
                    "width_buckets must be strictly increasing".to_string(),
                ));
            }
            prev = bucket;
        }
        Ok(())
    }
}

/// Metadata for a normalized recognition strip.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NormalizedStripInfo {
    /// Padded canvas width (bucket).
    pub width: u32,
    /// Canvas height (`ocr_height`).
    pub height: u32,
    /// Resized glyph content width before right padding.
    pub content_width: u32,
    /// Glyph content height.
    pub content_height: u32,
    /// Source crop width.
    pub source_width: u32,
    /// Source crop height.
    pub source_height: u32,
    /// Aspect-preserving resize scale (`height / source_height`), rounded.
    pub scale: f32,
    /// Selected width bucket.
    pub width_bucket: u32,
    /// Padding mode used.
    pub padding_mode: PaddingMode,
    /// Border-median fill colour used for padding.
    pub fill_rgb: [u8; 3],
    /// Content-addressed digest (`killfeed-normalized-v1:<W>x<H>:<rgb>`).
    pub digest: String,
}

/// Normalized recognition strip pixels + luminance + metadata.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NormalizedStrip {
    /// RGB8 padded recognition canvas.
    pub image: NameImage,
    /// Row-major 8-bit luminance derived from `image`.
    pub luminance: Vec<u8>,
    /// Geometry/digest metadata.
    pub info: NormalizedStripInfo,
}

impl NormalizedStrip {
    /// Glyph-only luminance view (same dimensions as the padded canvas).
    pub fn luminance_image(&self) -> Result<NameImage, KillfeedOcrError> {
        Ok(NameImage::gray(
            self.image.width,
            self.image.height,
            self.luminance.clone(),
        )?)
    }
}

/// Descriptor record stored in strip plans (no raw patch bytes).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DescriptorRecord {
    /// Descriptor extractor id.
    pub extractor: String,
    /// SHA-256 of the quantized descriptor patch.
    pub digest: String,
    /// Deterministic FNV-1a patch fingerprint from `name_cluster`.
    pub fingerprint: String,
    /// Extractor metadata.
    pub meta: DescriptorMeta,
}

/// One role strip extract (preprocessing result).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RoleStripCrop {
    /// Distinct `<rowId>:<role>` strip id.
    pub strip_id: String,
    /// Row identifier.
    pub row_id: String,
    /// Session identifier.
    pub session_id: String,
    /// Frame identifier.
    pub frame_id: String,
    /// Optional capture timestamp (epoch ms).
    pub timestamp_ms: Option<u64>,
    /// Role slot (kept distinct; multiple assisters supported).
    pub role: RoleSlot,
    /// Original role box in source pixels.
    pub role_box: PixelRect,
    /// Clipped padded crop box used for descriptor/normalization.
    pub crop_box: PixelRect,
    /// Colour-independent glyph descriptor from the raw crop.
    pub descriptor: NameDescriptor,
    /// Normalized recognition strip.
    pub normalized: NormalizedStrip,
    /// Optional role confidence metadata.
    pub role_confidence: Option<f32>,
    /// Role ambiguity flag metadata.
    pub role_ambiguous: bool,
    /// Role ambiguity reasons metadata.
    pub role_ambiguity_reasons: Vec<String>,
    /// Row confidence metadata.
    pub row_confidence: Option<f32>,
    /// Row ambiguity flag metadata.
    pub row_ambiguous: bool,
    /// Row ambiguity reasons metadata.
    pub row_ambiguity_reasons: Vec<String>,
    /// Non-fatal preprocessing warnings.
    pub warnings: Vec<String>,
}

/// Strip-level name-cache decision.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NameCacheStatus {
    /// Matched an existing name cluster.
    Hit,
    /// Created a new name cluster (representative OCR needed).
    Miss,
    /// Grey-band / near-identical ambiguity; left unresolved.
    Ambiguous,
    /// Blank/low-quality strip; skipped before clustering.
    LowQualitySkip,
}

/// OCR disposition for a strip.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OcrDisposition {
    /// OCR result assignment is still pending.
    Pending,
    /// Reused OCR from another cluster member / representative.
    ReusedNameCache,
    /// Reused a content-addressed raw OCR cache entry.
    ReusedRawCache,
    /// OCR was requested/run for this cluster representative or ambiguous fallback strip.
    OcrCalled,
    /// Low-quality strip skipped OCR.
    SkippedLowQuality,
    /// OCR task failed / error payload.
    Error,
}

/// Where reused OCR came from.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OcrSource {
    /// OCR called for this cluster representative.
    OcrCall,
    /// Raw OCR cache hit.
    RawOcrCache,
    /// Name/service cache reuse from a representative member.
    NameCacheHit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PayloadOrigin {
    PriorNameCache,
    RawOcrCache,
    OcrBackend,
}

/// Structured strip plan record (no raw OCR text/resolution/economy fields).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StripPlanRecord {
    /// Record schema id.
    pub schema: String,
    /// Schema version.
    pub schema_version: u32,
    /// Distinct `<rowId>:<role>` strip id.
    pub strip_id: String,
    /// Session id.
    pub session_id: String,
    /// Frame id.
    pub frame_id: String,
    /// Row id.
    pub row_id: String,
    /// Optional capture timestamp.
    pub timestamp_ms: Option<u64>,
    /// Role slot key (never rewritten; anyone assister is not killer).
    pub role: RoleSlot,
    /// Broad role group (`killer`/`assister`/`victim`).
    pub role_group: NameRole,
    /// Zero-based assister index for assister slots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assister_index: Option<u32>,
    /// Original role box.
    pub role_box: PixelRect,
    /// Clipped padded crop box (`None` for empty-crop low-quality skips).
    pub crop_box: Option<PixelRect>,
    /// Optional role confidence.
    pub role_confidence: Option<f32>,
    /// Role ambiguity flag.
    pub role_ambiguous: bool,
    /// Role ambiguity reasons.
    pub role_ambiguity_reasons: Vec<String>,
    /// Row confidence.
    pub row_confidence: Option<f32>,
    /// Row ambiguity flag.
    pub row_ambiguous: bool,
    /// Row ambiguity reasons.
    pub row_ambiguity_reasons: Vec<String>,
    /// Normalized strip metadata (None if preprocessing failed/empty crop).
    pub normalized: Option<NormalizedStripInfo>,
    /// Descriptor summary.
    pub descriptor: Option<DescriptorRecord>,
    /// Name-cache decision.
    pub name_cache_status: NameCacheStatus,
    /// Assigned cluster id (None for ambiguous/low quality).
    pub cluster_id: Option<String>,
    /// Assignment reason from `name_cluster`.
    pub cluster_reason: Option<AssignmentReason>,
    /// Best candidate score.
    pub top_score: Option<f32>,
    /// Second candidate score.
    pub second_score: Option<f32>,
    /// Ambiguity margin from clusterer.
    pub ambiguity_margin: Option<f32>,
    /// Top cluster candidates retained by clusterer.
    pub top_cluster_candidates: Vec<ClusterCandidate>,
    /// OCR disposition.
    pub ocr_disposition: OcrDisposition,
    /// OCR source if reused/called.
    pub ocr_source: Option<OcrSource>,
    /// Representative strip id whose OCR was reused, if any.
    pub reused_from_representative_strip_id: Option<String>,
    /// OCR error text if any.
    pub ocr_error: Option<String>,
    /// Whether strip was skipped as low quality.
    pub low_quality: bool,
    /// Low-quality skip reasons.
    pub low_quality_reasons: Vec<String>,
    /// Non-fatal warnings.
    pub warnings: Vec<String>,
}

/// One OCR task record for a new cluster representative (or refresh).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OcrTaskRecord {
    /// Deterministic task id (`<session>:<cluster>:<strip>`).
    pub task_id: String,
    /// Session id.
    pub session_id: String,
    /// Cluster id whose representative OCR is missing (`None` for standalone
    /// OCR fallback on a name-cache-ambiguous strip with no cluster assignment).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cluster_id: Option<String>,
    /// Representative or ambiguous-fallback strip id to OCR.
    pub strip_id: String,
    /// Role slot of the representative strip.
    pub role: RoleSlot,
    /// Broad role group (`killer`/`assister`/`victim`).
    pub role_group: NameRole,
    /// Zero-based assister index for assister slots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assister_index: Option<u32>,
    /// Normalized strip digest (raw cache payload digest).
    pub normalized_digest: String,
    /// Normalized strip metadata.
    pub normalized: NormalizedStripInfo,
    /// Fixed width bucket used for batching.
    pub width_bucket: u32,
    /// Raw OCR cache key (`ocrKey` + normalized digest).
    pub raw_cache_key: RawOcrCacheKey,
    /// Relative cache path (`raw/<ocrKey>/<digest>.json`).
    pub cache_relative_path: String,
}

/// Width-bucket group of OCR tasks.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OcrBatch {
    /// Width bucket shared by all tasks in the batch.
    pub width_bucket: u32,
    /// Tasks sorted deterministically within the bucket.
    pub tasks: Vec<OcrTaskRecord>,
}

/// OCR plan separating raw-cache hits from misses grouped for batching.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OcrBatchPlan {
    /// Tasks satisfied from raw OCR cache this call.
    pub raw_cache_hits: Vec<OcrTaskRecord>,
    /// Grouped OCR misses in deterministic order.
    pub batches: Vec<OcrBatch>,
    /// Flattened misses in batch order.
    pub tasks: Vec<OcrTaskRecord>,
}

impl OcrBatchPlan {
    /// True when there is nothing to send to an OCR backend.
    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }
}

/// Raw OCR candidate (text kept verbatim).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OcrCandidate {
    /// Raw recognized text (never normalized/rewritten here).
    pub text: String,
    /// Optional recognition confidence (`0..=1`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f32>,
    /// Optional source bbox.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bbox: Option<OcrBbox>,
}

/// Configuration/context used to build raw OCR payloads.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OcrPayloadConfig {
    /// OCR cache key.
    pub ocr_key: String,
    /// Model tier (`tiny`/`small`/`medium`/...).
    pub tier: String,
    /// Backend label.
    pub backend: String,
    /// Recognition model label.
    pub model: String,
    /// Confidence threshold for low-confidence warnings.
    pub low_conf_threshold: f32,
    /// Confidence margin for close-candidate warnings.
    pub candidate_margin: f32,
}

impl OcrPayloadConfig {
    fn validate(&self) -> Result<(), KillfeedOcrError> {
        if self.ocr_key.trim().is_empty()
            || self.tier.trim().is_empty()
            || self.backend.trim().is_empty()
            || self.model.trim().is_empty()
        {
            return Err(KillfeedOcrError::InvalidConfig(
                "OCR payload config fields must not be empty".to_string(),
            ));
        }
        if !self.low_conf_threshold.is_finite() || !(0.0..=1.0).contains(&self.low_conf_threshold) {
            return Err(KillfeedOcrError::InvalidConfig(
                "low_conf_threshold must be finite in 0..=1".to_string(),
            ));
        }
        if !self.candidate_margin.is_finite() || self.candidate_margin < 0.0 {
            return Err(KillfeedOcrError::InvalidConfig(
                "candidate_margin must be finite and >= 0".to_string(),
            ));
        }
        Ok(())
    }
}

/// Raw OCR payload preserved separately from identity resolution.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RawOcrPayload {
    /// OCR cache key used.
    pub ocr_key: String,
    /// Model tier used.
    pub tier: String,
    /// Backend label used.
    pub backend: String,
    /// Recognition model label.
    pub model: String,
    /// Reading-order raw text (single result unchanged; multi-result joined).
    pub raw_text: Option<String>,
    /// Highest confidence among results.
    pub confidence: Option<f32>,
    /// All raw OCR result candidates preserving text/confidence/bbox.
    pub results: Vec<OcrCandidate>,
    /// Candidates sorted by confidence descending (text kept verbatim).
    pub top_candidates: Vec<OcrCandidate>,
    /// Preservation flags (Cyrillic/l33t/CID/confusables/etc.).
    pub text_flags: Vec<String>,
    /// Non-fatal warnings.
    pub warnings: Vec<String>,
    /// OCR error text, if any.
    pub error: Option<String>,
    /// Selected probe metadata (selected fields only).
    pub raw_meta: BTreeMap<String, Value>,
}

/// Raw OCR cache wrapper (`raw/<ocrKey>/<digest>.json`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RawOcrCacheEntry {
    /// Wrapper schema id.
    pub schema: String,
    /// Wrapper schema version.
    pub schema_version: u32,
    /// OCR key.
    pub ocr_key: String,
    /// Model tier.
    pub tier: String,
    /// Backend label.
    pub backend: String,
    /// Normalized strip digest.
    pub normalized_digest: String,
    /// Normalized strip metadata.
    pub normalized: NormalizedStripInfo,
    /// Raw OCR payload.
    pub payload: RawOcrPayload,
}

impl RawOcrCacheEntry {
    /// Validate wrapper invariants and cache-key consistency.
    pub fn validate(&self) -> Result<(), KillfeedOcrError> {
        if self.schema != RAW_CACHE_SCHEMA {
            return Err(KillfeedOcrError::InvalidOcrResponse(format!(
                "unsupported raw OCR cache schema: {}",
                self.schema
            )));
        }
        if self.schema_version != 1 {
            return Err(KillfeedOcrError::InvalidOcrResponse(format!(
                "unsupported raw OCR cache schemaVersion: {}",
                self.schema_version
            )));
        }
        if self.ocr_key.trim().is_empty() {
            return Err(KillfeedOcrError::InvalidOcrResponse(
                "raw OCR cache missing ocrKey".to_string(),
            ));
        }
        if !is_hex_sha256(&self.normalized_digest) {
            return Err(KillfeedOcrError::InvalidOcrResponse(
                "raw OCR cache normalizedDigest is not a SHA-256 hex digest".to_string(),
            ));
        }
        if self.normalized.digest != self.normalized_digest {
            return Err(KillfeedOcrError::InvalidOcrResponse(
                "raw OCR cache normalized digest disagrees with metadata".to_string(),
            ));
        }
        if self.payload.ocr_key != self.ocr_key {
            return Err(KillfeedOcrError::InvalidOcrResponse(
                "raw OCR cache payload ocrKey mismatch".to_string(),
            ));
        }
        if self.tier.trim().is_empty() || self.backend.trim().is_empty() {
            return Err(KillfeedOcrError::InvalidOcrResponse(
                "raw OCR cache tier/backend must not be empty".to_string(),
            ));
        }
        Ok(())
    }

    /// Validate consistency with an expected cache key.
    pub fn validate_for(&self, key: &RawOcrCacheKey) -> Result<(), KillfeedOcrError> {
        self.validate()?;
        if self.ocr_key != key.ocr_key || self.normalized_digest != key.normalized_digest {
            return Err(KillfeedOcrError::InvalidOcrResponse(
                "raw OCR cache entry does not match requested cache key".to_string(),
            ));
        }
        Ok(())
    }

    /// Cache key identifying this entry.
    pub fn cache_key(&self) -> RawOcrCacheKey {
        RawOcrCacheKey {
            ocr_key: self.ocr_key.clone(),
            normalized_digest: self.normalized_digest.clone(),
        }
    }
}

/// OCR status classification for raw records.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OcrStatus {
    /// Raw text present.
    Ok,
    /// Strip skipped before OCR (low quality).
    SkippedLowQuality,
    /// OCR backend/task error.
    Error,
    /// No OCR payload/result.
    NoOcr,
    /// Raw result exists but text is empty/whitespace.
    EmptyText,
}

/// OCR metadata attached to a raw record.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OcrRecordMetadata {
    /// Backend label.
    pub backend: String,
    /// Model tier.
    pub tier: String,
    /// Recognition model label.
    pub model: String,
    /// Detection model label (probe uses det+rec even on tight strips).
    pub det_model: String,
    /// Charset file name.
    pub charset: String,
    /// Probe mode (`engine`).
    pub mode: String,
    /// Probe min confidence.
    pub min_conf: f32,
    /// Probe threads metadata.
    pub threads: Option<u32>,
    /// Probe preset.
    pub preset: String,
    /// OCR cache key.
    pub ocr_key: String,
    /// Source of OCR result.
    pub source: Option<OcrSource>,
    /// OCR disposition.
    pub disposition: OcrDisposition,
    /// Cluster assigned to this strip.
    pub cluster_id: Option<String>,
    /// Cluster representative strip id.
    pub cluster_representative_strip_id: Option<String>,
    /// Representative strip whose OCR was reused.
    pub reused_from_representative_strip_id: Option<String>,
    /// Selected probe metadata (no paths/timing noise in report).
    pub raw_meta: BTreeMap<String, Value>,
}

/// Per-strip raw OCR record (separate from resolution; raw text preserved).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OcrRawRecord {
    /// Record schema id.
    pub schema: String,
    /// Schema version.
    pub schema_version: u32,
    /// Strip id.
    pub strip_id: String,
    /// Session id.
    pub session_id: String,
    /// Frame id.
    pub frame_id: String,
    /// Row id.
    pub row_id: String,
    /// Optional capture timestamp.
    pub timestamp_ms: Option<u64>,
    /// Role slot (never rewritten here).
    pub role: RoleSlot,
    /// Broad role group (`killer`/`assister`/`victim`).
    pub role_group: NameRole,
    /// Zero-based assister index for assister slots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assister_index: Option<u32>,
    /// Original role box.
    pub role_box: PixelRect,
    /// Clipped padded crop box if available.
    pub crop_box: Option<PixelRect>,
    /// Normalized strip metadata.
    pub normalized: Option<NormalizedStripInfo>,
    /// OCR metadata.
    pub ocr: OcrRecordMetadata,
    /// OCR status.
    pub ocr_status: OcrStatus,
    /// Raw text (preserved verbatim; None when unavailable).
    pub raw_text: Option<String>,
    /// Confidence.
    pub confidence: Option<f32>,
    /// All raw results.
    pub results: Vec<OcrCandidate>,
    /// Top candidates.
    pub top_candidates: Vec<OcrCandidate>,
    /// Preservation flags.
    pub text_flags: Vec<String>,
    /// Warnings.
    pub warnings: Vec<String>,
    /// Error text.
    pub error: Option<String>,
    /// Always true: raw text is never rewritten by this stage.
    pub raw_text_preserved: bool,
}

/// OCR key configuration (model/tier/backend/normalization inputs).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OcrKeyConfig {
    /// Model tier (`tiny`/`small`/`medium`/...).
    pub tier: String,
    /// Backend label (`ocr-probe-mnn`/`mock`/...).
    pub backend: String,
    /// Probe mode (`engine`).
    pub mode: String,
    /// Probe min confidence.
    pub min_conf: f32,
    /// Probe preset (`normal`/`fast`).
    pub preset: String,
    /// Normalization key spec.
    pub normalization: NormalizationKeySpec,
    /// Model/file spec entries included in the cache key.
    pub models: Vec<ModelSpecEntry>,
}

/// One model file spec entry in the OCR cache key.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ModelSpecEntry {
    /// File name (no absolute local path).
    pub name: String,
    /// Whether the file exists when the key was built.
    pub exists: bool,
    /// File size in bytes when available.
    pub size_bytes: Option<u64>,
}

impl ModelSpecEntry {
    /// Build the three model/charset entries for a tier with unknown size.
    pub fn for_tier(tier: &str) -> Vec<Self> {
        vec![
            Self {
                name: format!("PP-OCRv6_{tier}_det.mnn"),
                exists: false,
                size_bytes: None,
            },
            Self {
                name: format!("PP-OCRv6_{tier}_rec.mnn"),
                exists: false,
                size_bytes: None,
            },
            Self {
                name: format!("ppocr_keys_v6_{tier}.txt"),
                exists: false,
                size_bytes: None,
            },
        ]
    }
}

/// Normalization portion of the OCR cache key.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NormalizationKeySpec {
    /// Recognition height.
    pub height: u32,
    /// Strip padding.
    pub strip_pad: u32,
    /// Width buckets.
    pub width_buckets: Vec<u32>,
    /// Padding mode string.
    pub padding_mode: String,
    /// Padding algorithm version.
    pub padding_algorithm_version: u32,
}

impl NormalizationKeySpec {
    fn from_strip_config(config: &StripNormalizationConfig) -> Self {
        Self {
            height: config.ocr_height,
            strip_pad: config.strip_pad_px,
            width_buckets: config.width_buckets.clone(),
            padding_mode: config.padding_mode.as_str().to_string(),
            padding_algorithm_version: PADDING_ALGORITHM_VERSION,
        }
    }
}

impl OcrKeyConfig {
    /// Default key config for a tier/backend using default strip normalization.
    pub fn default_for_tier(tier: &str, backend: &str) -> Self {
        let strip = StripNormalizationConfig::default();
        Self {
            tier: tier.to_string(),
            backend: backend.to_string(),
            mode: "engine".to_string(),
            min_conf: 0.15,
            preset: "normal".to_string(),
            normalization: NormalizationKeySpec::from_strip_config(&strip),
            models: ModelSpecEntry::for_tier(tier),
        }
    }

    /// Validate key config fields.
    pub fn validate(&self) -> Result<(), KillfeedOcrError> {
        if self.tier.trim().is_empty() || self.backend.trim().is_empty() {
            return Err(KillfeedOcrError::InvalidConfig(
                "tier/backend must not be empty".to_string(),
            ));
        }
        if self.mode.trim().is_empty() || self.preset.trim().is_empty() {
            return Err(KillfeedOcrError::InvalidConfig(
                "mode/preset must not be empty".to_string(),
            ));
        }
        if !self.min_conf.is_finite() || !(0.0..=1.0).contains(&self.min_conf) {
            return Err(KillfeedOcrError::InvalidConfig(
                "min_conf must be finite in 0..=1".to_string(),
            ));
        }
        if self.normalization.height == 0 || self.normalization.width_buckets.is_empty() {
            return Err(KillfeedOcrError::InvalidConfig(
                "normalization height/buckets invalid".to_string(),
            ));
        }
        if self.models.iter().any(|m| m.name.trim().is_empty()) {
            return Err(KillfeedOcrError::InvalidConfig(
                "model spec entries must have names".to_string(),
            ));
        }
        Ok(())
    }
}

/// Deterministic OCR cache key with canonical payload/digest.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OcrCacheKey {
    /// Key string (`<tier>-<backend>-<digest16>`).
    pub key: String,
    /// Full SHA-256 digest of canonical JSON payload.
    pub digest: String,
    /// Canonical compact sorted-key JSON payload.
    pub canonical_payload: String,
}

/// Content-addressed raw OCR cache key.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
pub struct RawOcrCacheKey {
    /// OCR key (tier/backend/normalization/model spec hash).
    pub ocr_key: String,
    /// Normalized strip digest.
    pub normalized_digest: String,
}

impl RawOcrCacheKey {
    /// Relative cache path (`raw/<ocrKey>/<digest>.json`).
    pub fn relative_path(&self) -> String {
        format!("raw/{}/{}.json", self.ocr_key, self.normalized_digest)
    }

    /// Stable id for map/log keys.
    pub fn storage_id(&self) -> String {
        format!("{}:{}", self.ocr_key, self.normalized_digest)
    }
}

/// Planner configuration.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct KillfeedOcrPlannerConfig {
    /// Strip preprocessing config.
    pub strip: StripNormalizationConfig,
    /// Name-cluster thresholds/search options (reused `name_cluster` config).
    pub cluster: NameClusterConfig,
    /// Minimum normalized foreground mass before skipping as low quality.
    pub min_foreground_mass: f32,
    /// OCR cache-key config.
    pub ocr: OcrKeyConfig,
    /// Low-confidence warning threshold.
    pub low_conf_threshold: f32,
    /// Close-candidate confidence margin warning threshold.
    pub candidate_margin: f32,
    /// Optional probe thread metadata.
    pub threads: Option<u32>,
}

impl Default for KillfeedOcrPlannerConfig {
    fn default() -> Self {
        let strip = StripNormalizationConfig::default();
        let ocr = OcrKeyConfig {
            normalization: NormalizationKeySpec::from_strip_config(&strip),
            ..OcrKeyConfig::default_for_tier("medium", "ocr-probe-mnn")
        };
        Self {
            strip,
            cluster: NameClusterConfig::default(),
            min_foreground_mass: 0.5,
            ocr,
            low_conf_threshold: 0.5,
            candidate_margin: 0.10,
            threads: Some(2),
        }
    }
}

impl KillfeedOcrPlannerConfig {
    /// Validate all config pieces.
    pub fn validate(&self) -> Result<(), KillfeedOcrError> {
        self.strip.validate()?;
        self.cluster.validate()?;
        self.ocr.validate()?;
        if !self.min_foreground_mass.is_finite() || self.min_foreground_mass < 0.0 {
            return Err(KillfeedOcrError::InvalidConfig(
                "min_foreground_mass must be finite and >= 0".to_string(),
            ));
        }
        if !self.low_conf_threshold.is_finite() || !(0.0..=1.0).contains(&self.low_conf_threshold) {
            return Err(KillfeedOcrError::InvalidConfig(
                "low_conf_threshold must be finite in 0..=1".to_string(),
            ));
        }
        if !self.candidate_margin.is_finite() || self.candidate_margin < 0.0 {
            return Err(KillfeedOcrError::InvalidConfig(
                "candidate_margin must be finite and >= 0".to_string(),
            ));
        }
        Ok(())
    }

    /// OCR payload context for this config/key.
    pub fn payload_config(&self, ocr_key: &str) -> OcrPayloadConfig {
        OcrPayloadConfig {
            ocr_key: ocr_key.to_string(),
            tier: self.ocr.tier.clone(),
            backend: self.ocr.backend.clone(),
            model: format!("PP-OCRv6_{}_rec", self.ocr.tier),
            low_conf_threshold: self.low_conf_threshold,
            candidate_margin: self.candidate_margin,
        }
    }
}

/// Input for seeding a previously cached cluster (across runs).
///
/// Pass `prior_size`, `centroid_patch`, and `member_strip_ids` from a
/// persisted [`ClusterRecord`] for exact centroid/member state replay. Per-strip
/// ambiguous decisions are not stored in this seed input: they reproduce
/// deterministically when replaying the same ordered rows, or can be preserved
/// fully through [`KillfeedOcrPlanner::cluster_snapshot`] /
/// [`NameClusterer::from_snapshot`].
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SeedClusterInput {
    /// Previous cluster id (used for deterministic item id).
    pub old_cluster_id: String,
    /// Representative descriptor from cached cluster.
    pub descriptor: NameDescriptor,
    /// Previous representative strip/item id.
    pub representative_strip_id: Option<String>,
    /// Optional cached representative raw metadata.
    pub representative_raw: Option<CropMetadata>,
    /// Roles previously observed in this cluster.
    pub roles_seen: Vec<NameRole>,
    /// Cached OCR payload for the current OCR key (if any).
    pub ocr_payload: Option<RawOcrPayload>,
    /// Prior cluster size.
    pub prior_size: Option<u32>,
    /// Exact prior centroid patch from [`ClusterRecord::centroid_patch`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub centroid_patch: Option<Vec<f32>>,
    /// Prior member strip/item ids for idempotent centroid replay.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub member_strip_ids: Vec<String>,
    /// First seen timestamp.
    pub first_seen_timestamp_ms: Option<u64>,
}

/// Summary metrics for planner output.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlannerSummary {
    /// Total strips planned.
    pub strips_total: usize,
    /// Total clusters (seeded + created).
    pub clusters_total: usize,
    /// Clusters with a successful OCR payload.
    pub clusters_with_ocr: usize,
    /// Strips matching an existing cluster.
    pub name_cache_hits: usize,
    /// Strips creating a new cluster.
    pub name_cache_misses: usize,
    /// Strips flagged ambiguous by the name cache.
    pub name_cache_ambiguous: usize,
    /// Strips skipped as low quality.
    pub low_quality_skips: usize,
    /// Cache hits that still required representative OCR refresh.
    pub name_cache_hit_ocr_refresh: usize,
    /// Strips reusing OCR without backend call.
    pub ocr_cache_hits: usize,
    /// Strips reusing name-cache OCR.
    pub ocr_reused_name_cache: usize,
    /// Strips reusing raw cache OCR.
    pub ocr_reused_raw_cache: usize,
    /// OCR backend calls attempted.
    pub ocr_calls: usize,
    /// OCR errors.
    pub ocr_errors: usize,
    /// Skipped strips (low quality only; ambiguous strips now go to OCR fallback).
    pub ocr_skips: usize,
    /// Strips eligible for OCR (total minus low quality).
    pub ocr_eligible_strips: usize,
    /// Total distinct OCR tasks (cluster representatives + ambiguous fallback strips).
    pub ocr_tasks_total: usize,
    /// Raw cache hits applied this run.
    pub raw_cache_hits_this_run: usize,
    /// Strips still pending an OCR outcome.
    pub pending_strips: usize,
    /// Representative reduction ratio (`1 - ocrCalls / eligible`).
    pub representative_reduction_ratio: Option<f64>,
    /// Whether all strip dispositions accounted for exactly.
    pub counts_sum_to_strips: bool,
    /// Fixed role/economy semantics.
    pub role_semantics: RoleSemantics,
}

#[derive(Clone, Debug)]
struct ClusterState {
    #[allow(dead_code)]
    session_id: String,
    old_cluster_id: Option<String>,
    prior_representative_item_id: Option<String>,
    representative_strip_id: Option<String>,
    roles_seen: BTreeSet<NameRole>,
    member_strip_ids: Vec<String>,
    ocr_payload: Option<RawOcrPayload>,
    payload_origin: Option<PayloadOrigin>,
    ocr_task_strip_id: Option<String>,
    prior_size: u32,
    first_seen_timestamp_ms: Option<u64>,
}

#[derive(Clone, Debug)]
struct SessionState {
    #[allow(dead_code)]
    session_id: String,
    clusterer: NameClusterer,
    clusters: BTreeMap<String, ClusterState>,
    cluster_order: Vec<String>,
}

#[derive(Clone, Debug)]
struct StripState {
    record: StripPlanRecord,
    normalized: Option<NormalizedStrip>,
    /// Standalone OCR result for ambiguous fallback strips (no cluster assignment).
    standalone_ocr: Option<StandaloneOcrState>,
}

#[derive(Clone, Debug)]
struct StandaloneOcrState {
    payload: RawOcrPayload,
    origin: PayloadOrigin,
}

#[derive(Clone, Debug)]
struct DispositionInfo {
    disposition: OcrDisposition,
    source: Option<OcrSource>,
    reused_from: Option<String>,
    error: Option<String>,
}

/// Pure name-cache + OCR request planner over one or more sessions.
#[derive(Clone, Debug)]
pub struct KillfeedOcrPlanner {
    config: KillfeedOcrPlannerConfig,
    ocr_key: OcrCacheKey,
    sessions: BTreeMap<String, SessionState>,
    session_order: Vec<String>,
    strips: Vec<StripState>,
    strip_index: BTreeMap<String, usize>,
    ocr_call_attempts: usize,
    ocr_error_attempts: usize,
    raw_cache_hits_this_run: usize,
}

impl KillfeedOcrPlanner {
    /// Create a planner, validating config and computing its OCR cache key.
    pub fn new(config: KillfeedOcrPlannerConfig) -> Result<Self, KillfeedOcrError> {
        config.validate()?;
        let ocr_key = compute_ocr_cache_key(&config.ocr)?;
        Ok(Self {
            config,
            ocr_key,
            sessions: BTreeMap::new(),
            session_order: Vec::new(),
            strips: Vec::new(),
            strip_index: BTreeMap::new(),
            ocr_call_attempts: 0,
            ocr_error_attempts: 0,
            raw_cache_hits_this_run: 0,
        })
    }

    /// Active planner config.
    pub fn config(&self) -> &KillfeedOcrPlannerConfig {
        &self.config
    }

    /// Active OCR cache key.
    pub fn ocr_cache_key(&self) -> &OcrCacheKey {
        &self.ocr_key
    }

    /// Session ids in first-seen order.
    pub fn sessions(&self) -> &[String] {
        &self.session_order
    }

    /// Normalized recognition pixels (RGB canvas + luminance + metadata) for a
    /// planned strip, retained for the OCR backend seam.
    pub fn normalized_strip(&self, strip_id: &str) -> Option<&NormalizedStrip> {
        self.strip_index
            .get(strip_id)
            .and_then(|&idx| self.strips.get(idx))
            .and_then(|state| state.normalized.as_ref())
    }

    /// Prior stored size for a seeded cluster (0 for clusters created this run).
    pub fn seeded_prior_size(&self, session_id: &str, cluster_id: &str) -> Option<u32> {
        self.sessions
            .get(session_id)
            .and_then(|s| s.clusters.get(cluster_id))
            .map(|c| c.prior_size)
    }

    /// Access a session's cluster records (for persistence/diagnostics).
    pub fn cluster_records(
        &self,
        session_id: &str,
    ) -> Result<Vec<ClusterRecord>, KillfeedOcrError> {
        self.sessions
            .get(session_id)
            .map(|s| s.clusterer.clusters())
            .ok_or_else(|| KillfeedOcrError::InvalidInput(format!("unknown session: {session_id}")))
    }

    /// Exact clusterer snapshot for a session (full centroids/items/state).
    pub fn cluster_snapshot(&self, session_id: &str) -> Result<ClusterSnapshot, KillfeedOcrError> {
        self.sessions
            .get(session_id)
            .map(|s| s.clusterer.snapshot())
            .ok_or_else(|| KillfeedOcrError::InvalidInput(format!("unknown session: {session_id}")))
    }

    fn ensure_session(&mut self, session_id: &str) -> Result<(), KillfeedOcrError> {
        if session_id.trim().is_empty() {
            return Err(KillfeedOcrError::InvalidInput(
                "session id must not be empty".to_string(),
            ));
        }
        if !self.sessions.contains_key(session_id) {
            let clusterer = NameClusterer::with_session(session_id, self.config.cluster.clone())?;
            self.sessions.insert(
                session_id.to_string(),
                SessionState {
                    session_id: session_id.to_string(),
                    clusterer,
                    clusters: BTreeMap::new(),
                    cluster_order: Vec::new(),
                },
            );
            self.session_order.push(session_id.to_string());
        }
        Ok(())
    }

    /// Seed an existing cached cluster (for cross-run/name-cache reuse).
    ///
    /// Payloads are only accepted for the currently active OCR key; mismatched
    /// keys must be filtered by the caller or will be rejected. Supplying
    /// `centroid_patch`/`member_strip_ids` from `cluster_records()` restores the
    /// exact running centroid and avoids replay double-counting.
    pub fn seed_cluster(
        &mut self,
        session_id: &str,
        input: SeedClusterInput,
    ) -> Result<String, KillfeedOcrError> {
        if input.old_cluster_id.trim().is_empty() {
            return Err(KillfeedOcrError::InvalidInput(
                "seed old_cluster_id must not be empty".to_string(),
            ));
        }
        if let Some(payload) = &input.ocr_payload {
            if payload.ocr_key != self.ocr_key.key {
                return Err(KillfeedOcrError::InvalidInput(format!(
                    "seed OCR payload key {} does not match active ocr key {}",
                    payload.ocr_key, self.ocr_key.key
                )));
            }
        }
        self.ensure_session(session_id)?;
        let source_id = input
            .representative_strip_id
            .clone()
            .or_else(|| Some(format!("cache:{}", input.old_cluster_id)));
        let item_id = format!("cache:{}", input.old_cluster_id);
        let session = self
            .sessions
            .get_mut(session_id)
            .ok_or_else(|| KillfeedOcrError::InvalidInput("session missing".to_string()))?;
        let seed_member_ids = input.member_strip_ids.clone();
        let seed_state = ClusterSeedState {
            centroid_patch: input.centroid_patch.clone(),
            prior_size: input.prior_size,
            member_ids: seed_member_ids.clone(),
        };
        let record = session.clusterer.seed_cluster_with_state(
            input.descriptor,
            Some(&item_id),
            input.representative_raw,
            seed_state,
        )?;
        let cid = record.cluster_id.clone();
        let seeded_size = record.size;
        let mut roles = BTreeSet::new();
        for role in input.roles_seen {
            roles.insert(role);
        }
        let payload_origin = input
            .ocr_payload
            .as_ref()
            .map(|_| PayloadOrigin::PriorNameCache);
        let state = ClusterState {
            session_id: session_id.to_string(),
            old_cluster_id: Some(input.old_cluster_id),
            prior_representative_item_id: source_id,
            representative_strip_id: None,
            roles_seen: roles,
            member_strip_ids: seed_member_ids,
            ocr_payload: input.ocr_payload,
            payload_origin,
            ocr_task_strip_id: None,
            prior_size: seeded_size,
            first_seen_timestamp_ms: input.first_seen_timestamp_ms,
        };
        session.clusters.insert(cid.clone(), state);
        session.cluster_order.push(cid.clone());
        Ok(cid)
    }

    /// Preprocess and plan all role strips of one row.
    ///
    /// Role boxes are processed in `killer`/`assister`/`victim` order and stay
    /// distinct; an empty/out-of-bounds role box yields a low-quality skipped
    /// strip rather than aborting the row.
    pub fn plan_row(
        &mut self,
        source: &NameImage,
        row: &RowStripInput,
    ) -> Result<Vec<StripPlanRecord>, KillfeedOcrError> {
        row.validate()?;
        source.validate()?;
        self.config.strip.validate()?;
        self.ensure_session(&row.session_id)?;
        let mut out = Vec::new();
        for (slot, role_box) in row.role_boxes.ordered_slots() {
            let strip_id = row.strip_id_for_slot(slot);
            if self.strip_index.contains_key(&strip_id) {
                return Err(KillfeedOcrError::InvalidInput(format!(
                    "duplicate strip id: {strip_id}"
                )));
            }
            match extract_slot_strip(source, row, slot, &self.config.strip) {
                Ok(crop) => {
                    let record = self.add_prepared_strip(crop, role_box, row)?;
                    out.push(record);
                }
                Err(KillfeedOcrError::EmptyCrop(detail)) => {
                    let reason = "empty_crop_box".to_string();
                    let mut record = StripPlanRecord {
                        schema: STRIP_SCHEMA_ID.to_string(),
                        schema_version: 1,
                        strip_id: strip_id.clone(),
                        session_id: row.session_id.clone(),
                        frame_id: row.frame_id.clone(),
                        row_id: row.row_id.clone(),
                        timestamp_ms: row.timestamp_ms,
                        role: slot,
                        role_group: slot.role_group(),
                        assister_index: slot.assister_index(),
                        role_box: role_box.rect,
                        crop_box: None,
                        role_confidence: role_box.confidence,
                        role_ambiguous: role_box.ambiguous,
                        role_ambiguity_reasons: role_box.ambiguity_reasons.clone(),
                        row_confidence: row.row_confidence,
                        row_ambiguous: row.row_ambiguous,
                        row_ambiguity_reasons: row.row_ambiguity_reasons.clone(),
                        normalized: None,
                        descriptor: None,
                        name_cache_status: NameCacheStatus::LowQualitySkip,
                        cluster_id: None,
                        cluster_reason: None,
                        top_score: None,
                        second_score: None,
                        ambiguity_margin: None,
                        top_cluster_candidates: Vec::new(),
                        ocr_disposition: OcrDisposition::SkippedLowQuality,
                        ocr_source: None,
                        reused_from_representative_strip_id: None,
                        ocr_error: None,
                        low_quality: true,
                        low_quality_reasons: vec![reason.clone()],
                        warnings: Vec::new(),
                    };
                    record.warnings.extend(row.warnings.clone());
                    record
                        .warnings
                        .push(format!("low_quality:{reason}:{detail}"));
                    dedupe_preserving_order(&mut record.warnings);
                    let idx = self.strips.len();
                    self.strip_index.insert(strip_id, idx);
                    self.strips.push(StripState {
                        record,
                        normalized: None,
                        standalone_ocr: None,
                    });
                    let finalized = self.finalize_record(&self.strips[idx].record);
                    out.push(finalized);
                }
                Err(other) => return Err(other),
            }
        }
        Ok(out)
    }

    /// Plan an already preprocessed role strip.
    pub fn plan_role_strip(
        &mut self,
        crop: RoleStripCrop,
        role_box: &RoleBox,
        row: &RowStripInput,
    ) -> Result<StripPlanRecord, KillfeedOcrError> {
        if self.strip_index.contains_key(&crop.strip_id) {
            return Err(KillfeedOcrError::InvalidInput(format!(
                "duplicate strip id: {}",
                crop.strip_id
            )));
        }
        self.ensure_session(&crop.session_id)?;
        self.add_prepared_strip(crop, role_box, row)
    }

    fn add_prepared_strip(
        &mut self,
        crop: RoleStripCrop,
        role_box: &RoleBox,
        row: &RowStripInput,
    ) -> Result<StripPlanRecord, KillfeedOcrError> {
        let strip_id = crop.strip_id.clone();
        let descriptor = crop.descriptor.clone();
        let normalized_info = crop.normalized.info.clone();
        let descriptor_summary = DescriptorRecord {
            extractor: super::name_cluster::EXTRACTOR_ID.to_string(),
            digest: descriptor_digest(&descriptor)?,
            fingerprint: descriptor.fingerprint.clone(),
            meta: descriptor.meta.clone(),
        };
        let mut low_quality_reasons = Vec::new();
        if descriptor.meta.empty
            || !descriptor.meta.foreground_mass.is_finite()
            || descriptor.meta.foreground_mass < self.config.min_foreground_mass
        {
            low_quality_reasons.push("low_foreground_mass".to_string());
        }
        let mut record = StripPlanRecord {
            schema: STRIP_SCHEMA_ID.to_string(),
            schema_version: 1,
            strip_id: strip_id.clone(),
            session_id: crop.session_id.clone(),
            frame_id: crop.frame_id.clone(),
            row_id: crop.row_id.clone(),
            timestamp_ms: crop.timestamp_ms,
            role: crop.role,
            role_group: crop.role.role_group(),
            assister_index: crop.role.assister_index(),
            role_box: crop.role_box,
            crop_box: Some(crop.crop_box),
            role_confidence: role_box.confidence,
            role_ambiguous: role_box.ambiguous,
            role_ambiguity_reasons: role_box.ambiguity_reasons.clone(),
            row_confidence: row.row_confidence,
            row_ambiguous: row.row_ambiguous,
            row_ambiguity_reasons: row.row_ambiguity_reasons.clone(),
            normalized: Some(normalized_info.clone()),
            descriptor: Some(descriptor_summary),
            name_cache_status: NameCacheStatus::LowQualitySkip,
            cluster_id: None,
            cluster_reason: None,
            top_score: None,
            second_score: None,
            ambiguity_margin: None,
            top_cluster_candidates: Vec::new(),
            ocr_disposition: OcrDisposition::Pending,
            ocr_source: None,
            reused_from_representative_strip_id: None,
            ocr_error: None,
            low_quality: false,
            low_quality_reasons: Vec::new(),
            warnings: Vec::new(),
        };
        for warning in row
            .warnings
            .iter()
            .cloned()
            .chain(crop.warnings.iter().cloned())
        {
            if !record.warnings.contains(&warning) {
                record.warnings.push(warning);
            }
        }
        if !low_quality_reasons.is_empty() {
            record.low_quality = true;
            record.low_quality_reasons = low_quality_reasons.clone();
            record.name_cache_status = NameCacheStatus::LowQualitySkip;
            record.ocr_disposition = OcrDisposition::SkippedLowQuality;
            for reason in &low_quality_reasons {
                record.warnings.push(format!("low_quality:{reason}"));
            }
            dedupe_preserving_order(&mut record.warnings);
            let idx = self.strips.len();
            self.strip_index.insert(strip_id, idx);
            self.strips.push(StripState {
                record,
                normalized: Some(crop.normalized),
                standalone_ocr: None,
            });
            let finalized = self.finalize_record(&self.strips[idx].record);
            return Ok(finalized);
        }

        let crop_meta = CropMetadata {
            source_id: Some(strip_id.clone()),
            session_id: Some(crop.session_id.clone()),
            crop_box: Some(crop.crop_box),
            label: None,
        };
        let item = {
            let session = self.sessions.get_mut(&crop.session_id).ok_or_else(|| {
                KillfeedOcrError::InvalidInput(format!("session missing: {}", crop.session_id))
            })?;
            session
                .clusterer
                .add_descriptor(descriptor, Some(&strip_id), Some(crop_meta))?
        };
        let cache_status = match item.status {
            AssignmentStatus::New => NameCacheStatus::Miss,
            AssignmentStatus::Matched => NameCacheStatus::Hit,
            AssignmentStatus::Ambiguous => NameCacheStatus::Ambiguous,
        };
        record.name_cache_status = cache_status;
        record.cluster_id = item.cluster_id.clone();
        record.cluster_reason = Some(item.reason);
        record.top_score = item.top_score;
        record.second_score = item.second_score;
        record.ambiguity_margin = item.ambiguity_margin;
        record.top_cluster_candidates = item.top_candidates.clone();

        if matches!(
            item.status,
            AssignmentStatus::New | AssignmentStatus::Matched
        ) {
            let cid = item.cluster_id.clone().ok_or_else(|| {
                KillfeedOcrError::InvalidInput("cluster assignment missing cluster id".to_string())
            })?;
            let session = self.sessions.get_mut(&crop.session_id).ok_or_else(|| {
                KillfeedOcrError::InvalidInput(format!("session missing: {}", crop.session_id))
            })?;
            let is_new = item.status == AssignmentStatus::New;
            if !session.clusters.contains_key(&cid) {
                session.cluster_order.push(cid.clone());
                session.clusters.insert(
                    cid.clone(),
                    ClusterState {
                        session_id: crop.session_id.clone(),
                        old_cluster_id: None,
                        prior_representative_item_id: None,
                        representative_strip_id: None,
                        roles_seen: BTreeSet::new(),
                        member_strip_ids: Vec::new(),
                        ocr_payload: None,
                        payload_origin: None,
                        ocr_task_strip_id: None,
                        prior_size: 0,
                        first_seen_timestamp_ms: crop.timestamp_ms,
                    },
                );
            }
            let entry = session.clusters.get_mut(&cid).ok_or_else(|| {
                KillfeedOcrError::InvalidInput("cluster state missing".to_string())
            })?;
            entry.roles_seen.insert(crop.role.role_group());
            if !entry.member_strip_ids.contains(&strip_id) {
                entry.member_strip_ids.push(strip_id.clone());
            }
            if is_new {
                if entry.representative_strip_id.is_none() {
                    entry.representative_strip_id = Some(strip_id.clone());
                }
                if entry.first_seen_timestamp_ms.is_none() {
                    entry.first_seen_timestamp_ms = crop.timestamp_ms;
                }
                if entry.ocr_payload.is_none() && entry.ocr_task_strip_id.is_none() {
                    entry.ocr_task_strip_id = Some(strip_id.clone());
                }
            } else if entry.ocr_payload.is_none() && entry.ocr_task_strip_id.is_none() {
                // Seeded cluster without OCR for this key: first matched strip
                // becomes the representative OCR refresh task.
                entry.ocr_task_strip_id = Some(strip_id.clone());
                if entry.representative_strip_id.is_none() {
                    entry.representative_strip_id = Some(strip_id.clone());
                }
            }
        }
        let idx = self.strips.len();
        self.strip_index.insert(strip_id, idx);
        self.strips.push(StripState {
            record,
            normalized: Some(crop.normalized),
            standalone_ocr: None,
        });
        let finalized = self.finalize_record(&self.strips[idx].record);
        Ok(finalized)
    }

    fn disposition_for_single(&self, record: &StripPlanRecord) -> DispositionInfo {
        if record.low_quality || record.name_cache_status == NameCacheStatus::LowQualitySkip {
            return DispositionInfo {
                disposition: OcrDisposition::SkippedLowQuality,
                source: None,
                reused_from: None,
                error: None,
            };
        }
        if record.name_cache_status == NameCacheStatus::Ambiguous {
            let standalone = self
                .strip_index
                .get(&record.strip_id)
                .and_then(|&idx| self.strips.get(idx))
                .and_then(|state| state.standalone_ocr.as_ref());
            let Some(so) = standalone else {
                return DispositionInfo {
                    disposition: OcrDisposition::Pending,
                    source: None,
                    reused_from: None,
                    error: None,
                };
            };
            if let Some(err) = so.payload.error.as_ref() {
                return DispositionInfo {
                    disposition: OcrDisposition::Error,
                    source: None,
                    reused_from: None,
                    error: Some(err.clone()),
                };
            }
            return match so.origin {
                PayloadOrigin::RawOcrCache => DispositionInfo {
                    disposition: OcrDisposition::ReusedRawCache,
                    source: Some(OcrSource::RawOcrCache),
                    reused_from: None,
                    error: None,
                },
                PayloadOrigin::OcrBackend => DispositionInfo {
                    disposition: OcrDisposition::OcrCalled,
                    source: Some(OcrSource::OcrCall),
                    reused_from: None,
                    error: None,
                },
                PayloadOrigin::PriorNameCache => DispositionInfo {
                    disposition: OcrDisposition::ReusedNameCache,
                    source: Some(OcrSource::NameCacheHit),
                    reused_from: None,
                    error: None,
                },
            };
        }
        let Some(cid) = record.cluster_id.as_deref() else {
            return DispositionInfo {
                disposition: OcrDisposition::Error,
                source: None,
                reused_from: None,
                error: Some("missing_cluster_metadata".to_string()),
            };
        };
        let Some(session) = self.sessions.get(&record.session_id) else {
            return DispositionInfo {
                disposition: OcrDisposition::Error,
                source: None,
                reused_from: None,
                error: Some("missing_session_metadata".to_string()),
            };
        };
        let Some(cs) = session.clusters.get(cid) else {
            return DispositionInfo {
                disposition: OcrDisposition::Error,
                source: None,
                reused_from: None,
                error: Some("missing_cluster_metadata".to_string()),
            };
        };
        let Some(payload) = cs.ocr_payload.as_ref() else {
            return DispositionInfo {
                disposition: OcrDisposition::Pending,
                source: None,
                reused_from: None,
                error: None,
            };
        };
        if let Some(err) = payload.error.as_ref() {
            return DispositionInfo {
                disposition: OcrDisposition::Error,
                source: None,
                reused_from: None,
                error: Some(err.clone()),
            };
        }
        let is_task_strip = cs.ocr_task_strip_id.as_deref() == Some(record.strip_id.as_str());
        if is_task_strip {
            match cs.payload_origin {
                Some(PayloadOrigin::RawOcrCache) => DispositionInfo {
                    disposition: OcrDisposition::ReusedRawCache,
                    source: Some(OcrSource::RawOcrCache),
                    reused_from: None,
                    error: None,
                },
                Some(PayloadOrigin::OcrBackend) => DispositionInfo {
                    disposition: OcrDisposition::OcrCalled,
                    source: Some(OcrSource::OcrCall),
                    reused_from: None,
                    error: None,
                },
                Some(PayloadOrigin::PriorNameCache) | None => DispositionInfo {
                    disposition: OcrDisposition::ReusedNameCache,
                    source: Some(OcrSource::NameCacheHit),
                    reused_from: cs.prior_representative_item_id.clone(),
                    error: None,
                },
            }
        } else {
            let reused = cs
                .ocr_task_strip_id
                .clone()
                .or_else(|| cs.prior_representative_item_id.clone())
                .or_else(|| cs.old_cluster_id.clone());
            DispositionInfo {
                disposition: OcrDisposition::ReusedNameCache,
                source: Some(OcrSource::NameCacheHit),
                reused_from: reused,
                error: None,
            }
        }
    }

    fn finalize_record(&self, base: &StripPlanRecord) -> StripPlanRecord {
        let info = self.disposition_for_single(base);
        let mut out = base.clone();
        out.ocr_disposition = info.disposition;
        out.ocr_source = info.source;
        out.reused_from_representative_strip_id = info.reused_from;
        out.ocr_error = info.error;
        out
    }

    /// Finalized strip plan records in insertion order.
    pub fn strip_records(&self) -> Vec<StripPlanRecord> {
        self.strips
            .iter()
            .map(|state| self.finalize_record(&state.record))
            .collect()
    }

    /// Pending OCR tasks in deterministic session/cluster order.
    pub fn pending_ocr_tasks(&self) -> Vec<OcrTaskRecord> {
        let mut tasks = Vec::new();
        for sid in &self.session_order {
            let Some(session) = self.sessions.get(sid) else {
                continue;
            };
            for cid in &session.cluster_order {
                let Some(cs) = session.clusters.get(cid) else {
                    continue;
                };
                if cs.ocr_payload.is_some() {
                    continue;
                }
                let Some(strip_id) = cs.ocr_task_strip_id.as_deref() else {
                    continue;
                };
                let Some(&idx) = self.strip_index.get(strip_id) else {
                    continue;
                };
                let state = &self.strips[idx];
                let Some(normalized_strip) = state.normalized.as_ref() else {
                    continue;
                };
                let normalized = &normalized_strip.info;
                let raw_cache_key = RawOcrCacheKey {
                    ocr_key: self.ocr_key.key.clone(),
                    normalized_digest: normalized.digest.clone(),
                };
                tasks.push(OcrTaskRecord {
                    task_id: format!("{}:{}:{}", sid, cid, strip_id),
                    session_id: sid.clone(),
                    cluster_id: Some(cid.clone()),
                    strip_id: strip_id.to_string(),
                    role: state.record.role,
                    role_group: state.record.role.role_group(),
                    assister_index: state.record.role.assister_index(),
                    normalized_digest: normalized.digest.clone(),
                    normalized: normalized.clone(),
                    width_bucket: normalized.width_bucket,
                    cache_relative_path: raw_cache_key.relative_path(),
                    raw_cache_key,
                });
            }
        }
        // Ambiguous name-cache strips are OCRed independently as standalone
        // fallback tasks, without assigning them to any cluster.
        for state in &self.strips {
            let record = &state.record;
            if record.name_cache_status != NameCacheStatus::Ambiguous
                || state.standalone_ocr.is_some()
            {
                continue;
            }
            let Some(normalized_strip) = state.normalized.as_ref() else {
                continue;
            };
            let normalized = &normalized_strip.info;
            let raw_cache_key = RawOcrCacheKey {
                ocr_key: self.ocr_key.key.clone(),
                normalized_digest: normalized.digest.clone(),
            };
            tasks.push(OcrTaskRecord {
                task_id: format!("{}:ambiguous:{}", record.session_id, record.strip_id),
                session_id: record.session_id.clone(),
                cluster_id: None,
                strip_id: record.strip_id.clone(),
                role: record.role,
                role_group: record.role.role_group(),
                assister_index: record.role.assister_index(),
                normalized_digest: normalized.digest.clone(),
                normalized: normalized.clone(),
                width_bucket: normalized.width_bucket,
                cache_relative_path: raw_cache_key.relative_path(),
                raw_cache_key,
            });
        }
        tasks
    }

    /// Apply raw-cache hits to pending tasks and return misses grouped into
    /// deterministic width-bucket batches.
    pub fn resolve_pending_with_raw_cache(
        &mut self,
        cache: &BTreeMap<RawOcrCacheKey, RawOcrPayload>,
    ) -> Result<OcrBatchPlan, KillfeedOcrError> {
        let tasks = self.pending_ocr_tasks();
        let mut hits = Vec::new();
        let mut misses = Vec::new();
        for task in tasks {
            if let Some(payload) = cache.get(&task.raw_cache_key) {
                if payload.ocr_key != self.ocr_key.key {
                    return Err(KillfeedOcrError::InvalidOcrResponse(
                        "raw cache payload ocrKey does not match active key".to_string(),
                    ));
                }
                if let Some(cid) = task.cluster_id.as_deref() {
                    let session = self.sessions.get_mut(&task.session_id).ok_or_else(|| {
                        KillfeedOcrError::InvalidInput(format!(
                            "unknown session in task: {}",
                            task.session_id
                        ))
                    })?;
                    let cs = session.clusters.get_mut(cid).ok_or_else(|| {
                        KillfeedOcrError::InvalidInput(format!("unknown cluster in task: {cid}"))
                    })?;
                    if cs.ocr_payload.is_some() {
                        return Err(KillfeedOcrError::InvalidInput(format!(
                            "cluster {cid} already has OCR payload"
                        )));
                    }
                    cs.ocr_payload = Some(payload.clone());
                    cs.payload_origin = Some(PayloadOrigin::RawOcrCache);
                } else {
                    let Some(&idx) = self.strip_index.get(&task.strip_id) else {
                        return Err(KillfeedOcrError::InvalidInput(format!(
                            "unknown strip in standalone OCR task: {}",
                            task.strip_id
                        )));
                    };
                    let state = self.strips.get_mut(idx).ok_or_else(|| {
                        KillfeedOcrError::InvalidInput(format!(
                            "unknown strip in standalone OCR task: {}",
                            task.strip_id
                        ))
                    })?;
                    if state.standalone_ocr.is_some() {
                        return Err(KillfeedOcrError::InvalidInput(format!(
                            "strip {} already has standalone OCR payload",
                            task.strip_id
                        )));
                    }
                    let planned = state.normalized.as_ref().ok_or_else(|| {
                        KillfeedOcrError::InvalidInput(format!(
                            "standalone OCR strip {} has no normalized strip",
                            task.strip_id
                        ))
                    })?;
                    if planned.info.digest != task.normalized_digest {
                        return Err(KillfeedOcrError::InvalidInput(format!(
                            "task strip {} normalized digest disagrees with planned strip",
                            task.strip_id
                        )));
                    }
                    state.standalone_ocr = Some(StandaloneOcrState {
                        payload: payload.clone(),
                        origin: PayloadOrigin::RawOcrCache,
                    });
                }
                self.raw_cache_hits_this_run += 1;
                hits.push(task);
            } else {
                misses.push(task);
            }
        }
        let batches = batch_ocr_tasks(&misses);
        let flattened: Vec<OcrTaskRecord> = batches
            .iter()
            .flat_map(|batch| batch.tasks.iter().cloned())
            .collect();
        Ok(OcrBatchPlan {
            raw_cache_hits: hits,
            batches,
            tasks: flattened,
        })
    }

    /// Apply an OCR backend result to a pending task.
    ///
    /// Returns the cache entry on success (`error == None`) ready for the
    /// caller/runtime to write under `raw/<ocrKey>/<digest>.json`. On error the
    /// error payload is stored for diagnostics and `None` is returned.
    pub fn apply_ocr_result(
        &mut self,
        task: &OcrTaskRecord,
        results: &[OcrCandidate],
        error: Option<&str>,
        raw_meta: &BTreeMap<String, Value>,
    ) -> Result<Option<RawOcrCacheEntry>, KillfeedOcrError> {
        if task.raw_cache_key.ocr_key != self.ocr_key.key {
            return Err(KillfeedOcrError::InvalidInput(
                "OCR task ocr key does not match planner key".to_string(),
            ));
        }
        let payload_config = self.config.payload_config(&self.ocr_key.key);
        let payload = build_ocr_payload(results, error, raw_meta, &payload_config)?;
        let state_idx = *self.strip_index.get(&task.strip_id).ok_or_else(|| {
            KillfeedOcrError::InvalidInput(format!("unknown strip in OCR task: {}", task.strip_id))
        })?;
        let planned_digest = self
            .strips
            .get(state_idx)
            .and_then(|state| state.normalized.as_ref())
            .map(|n| n.info.digest.clone());
        if planned_digest.as_deref() != Some(task.normalized_digest.as_str()) {
            return Err(KillfeedOcrError::InvalidInput(format!(
                "task strip {} normalized digest disagrees with planned strip",
                task.strip_id
            )));
        }
        if let Some(cid) = task.cluster_id.as_deref() {
            let session = self.sessions.get_mut(&task.session_id).ok_or_else(|| {
                KillfeedOcrError::InvalidInput(format!("unknown session: {}", task.session_id))
            })?;
            let cs = session
                .clusters
                .get_mut(cid)
                .ok_or_else(|| KillfeedOcrError::InvalidInput(format!("unknown cluster: {cid}")))?;
            if cs.ocr_payload.is_some() {
                return Err(KillfeedOcrError::InvalidInput(format!(
                    "cluster {cid} already has OCR payload"
                )));
            }
            if cs.ocr_task_strip_id.as_deref() != Some(task.strip_id.as_str()) {
                return Err(KillfeedOcrError::InvalidInput(format!(
                    "task strip {} is not cluster {cid} OCR representative",
                    task.strip_id
                )));
            }
            cs.ocr_payload = Some(payload.clone());
            cs.payload_origin = Some(PayloadOrigin::OcrBackend);
        } else {
            let state = self.strips.get_mut(state_idx).ok_or_else(|| {
                KillfeedOcrError::InvalidInput(format!(
                    "unknown strip in OCR task: {}",
                    task.strip_id
                ))
            })?;
            if state.record.name_cache_status != NameCacheStatus::Ambiguous {
                return Err(KillfeedOcrError::InvalidInput(format!(
                    "standalone OCR task strip {} is not name-cache ambiguous",
                    task.strip_id
                )));
            }
            if state.standalone_ocr.is_some() {
                return Err(KillfeedOcrError::InvalidInput(format!(
                    "strip {} already has standalone OCR payload",
                    task.strip_id
                )));
            }
            state.standalone_ocr = Some(StandaloneOcrState {
                payload: payload.clone(),
                origin: PayloadOrigin::OcrBackend,
            });
        }
        self.ocr_call_attempts += 1;
        if payload.error.is_some() {
            self.ocr_error_attempts += 1;
            Ok(None)
        } else {
            Ok(Some(RawOcrCacheEntry {
                schema: RAW_CACHE_SCHEMA.to_string(),
                schema_version: 1,
                ocr_key: self.ocr_key.key.clone(),
                tier: self.config.ocr.tier.clone(),
                backend: self.config.ocr.backend.clone(),
                normalized_digest: task.normalized_digest.clone(),
                normalized: task.normalized.clone(),
                payload,
            }))
        }
    }

    /// Parse a probe-style JSON value and apply it as an OCR result.
    pub fn apply_probe_ocr_json(
        &mut self,
        task: &OcrTaskRecord,
        raw: &Value,
    ) -> Result<Option<RawOcrCacheEntry>, KillfeedOcrError> {
        let results = parse_probe_ocr_results(raw)?;
        let raw_meta = extract_probe_meta(raw);
        self.apply_ocr_result(task, &results, None, &raw_meta)
    }

    /// Emit per-strip raw OCR records (separate from resolution/economy).
    pub fn raw_records(&self) -> Result<Vec<OcrRawRecord>, KillfeedOcrError> {
        let mut out = Vec::with_capacity(self.strips.len());
        for state in &self.strips {
            let record = &state.record;
            let info = self.disposition_for_single(record);
            let (cluster_rep_id, payload_opt) = if let Some(cid) = record.cluster_id.as_deref() {
                if let Some(session) = self.sessions.get(&record.session_id) {
                    if let Some(cs) = session.clusters.get(cid) {
                        let rep = cs
                            .ocr_task_strip_id
                            .clone()
                            .or_else(|| cs.prior_representative_item_id.clone());
                        (rep, cs.ocr_payload.clone())
                    } else {
                        (None, None)
                    }
                } else {
                    (None, None)
                }
            } else if record.name_cache_status == NameCacheStatus::Ambiguous {
                (
                    None,
                    state.standalone_ocr.as_ref().map(|so| so.payload.clone()),
                )
            } else {
                (None, None)
            };
            let mut warnings: Vec<String> = Vec::new();
            let mut raw_text = None;
            let mut confidence = None;
            let mut results = Vec::new();
            let mut top_candidates = Vec::new();
            let mut text_flags = Vec::new();
            let mut raw_meta = BTreeMap::new();
            let mut error = info.error.clone();
            if let Some(payload) = payload_opt.as_ref() {
                raw_text = payload.raw_text.clone();
                confidence = payload.confidence;
                results = payload.results.clone();
                top_candidates = payload.top_candidates.clone();
                text_flags = payload.text_flags.clone();
                raw_meta = payload.raw_meta.clone();
                warnings.extend(payload.warnings.iter().cloned());
                if error.is_none() {
                    error = payload.error.clone();
                }
            }
            let ocr_status = if info.disposition == OcrDisposition::SkippedLowQuality {
                OcrStatus::SkippedLowQuality
            } else if info.disposition == OcrDisposition::Error {
                OcrStatus::Error
            } else if raw_text.is_none() {
                OcrStatus::NoOcr
            } else if raw_text
                .as_deref()
                .map(|t| t.trim().is_empty())
                .unwrap_or(true)
            {
                OcrStatus::EmptyText
            } else {
                OcrStatus::Ok
            };
            if matches!(
                ocr_status,
                OcrStatus::SkippedLowQuality | OcrStatus::NoOcr | OcrStatus::Error
            ) {
                warnings.push(format!("ocr_status:{}", ocr_status_str(ocr_status)));
            }
            let mut unique_warnings = Vec::with_capacity(warnings.len());
            for warning in warnings {
                if !unique_warnings.contains(&warning) {
                    unique_warnings.push(warning);
                }
            }
            let warnings = unique_warnings;
            let ocr = OcrRecordMetadata {
                backend: self.config.ocr.backend.clone(),
                tier: self.config.ocr.tier.clone(),
                model: format!("PP-OCRv6_{}_rec", self.config.ocr.tier),
                det_model: format!("PP-OCRv6_{}_det", self.config.ocr.tier),
                charset: format!("ppocr_keys_v6_{}.txt", self.config.ocr.tier),
                mode: self.config.ocr.mode.clone(),
                min_conf: self.config.ocr.min_conf,
                threads: self.config.threads,
                preset: self.config.ocr.preset.clone(),
                ocr_key: self.ocr_key.key.clone(),
                source: info.source,
                disposition: info.disposition,
                cluster_id: record.cluster_id.clone(),
                cluster_representative_strip_id: cluster_rep_id,
                reused_from_representative_strip_id: if info.source == Some(OcrSource::NameCacheHit)
                {
                    info.reused_from.clone()
                } else {
                    None
                },
                raw_meta,
            };
            out.push(OcrRawRecord {
                schema: RAW_RECORD_SCHEMA_ID.to_string(),
                schema_version: 1,
                strip_id: record.strip_id.clone(),
                session_id: record.session_id.clone(),
                frame_id: record.frame_id.clone(),
                row_id: record.row_id.clone(),
                timestamp_ms: record.timestamp_ms,
                role: record.role,
                role_group: record.role.role_group(),
                assister_index: record.role.assister_index(),
                role_box: record.role_box,
                crop_box: record.crop_box,
                normalized: state.normalized.as_ref().map(|n| n.info.clone()),
                ocr,
                ocr_status,
                raw_text,
                confidence,
                results,
                top_candidates,
                text_flags,
                warnings,
                error,
                raw_text_preserved: true,
            });
        }
        Ok(out)
    }

    /// Planner summary metrics derived from records/state.
    pub fn summary(&self) -> Result<PlannerSummary, KillfeedOcrError> {
        let strip_records = self.strip_records();
        let mut name_cache_hits = 0;
        let mut name_cache_misses = 0;
        let mut name_cache_ambiguous = 0;
        let mut low_quality_skips = 0;
        let mut name_cache_hit_ocr_refresh = 0;
        let mut ocr_reused_name_cache = 0;
        let mut ocr_reused_raw_cache = 0;
        let mut ocr_called = 0;
        let mut skipped_low = 0;
        let mut errors = 0;
        let mut pending = 0;
        for rec in &strip_records {
            match rec.name_cache_status {
                NameCacheStatus::Hit => name_cache_hits += 1,
                NameCacheStatus::Miss => name_cache_misses += 1,
                NameCacheStatus::Ambiguous => name_cache_ambiguous += 1,
                NameCacheStatus::LowQualitySkip => low_quality_skips += 1,
            }
            match rec.ocr_disposition {
                OcrDisposition::ReusedNameCache => ocr_reused_name_cache += 1,
                OcrDisposition::ReusedRawCache => ocr_reused_raw_cache += 1,
                OcrDisposition::OcrCalled => ocr_called += 1,
                OcrDisposition::SkippedLowQuality => skipped_low += 1,
                OcrDisposition::Error => errors += 1,
                OcrDisposition::Pending => pending += 1,
            }
            if rec.name_cache_status == NameCacheStatus::Hit
                && matches!(
                    rec.ocr_disposition,
                    OcrDisposition::OcrCalled | OcrDisposition::ReusedRawCache
                )
            {
                name_cache_hit_ocr_refresh += 1;
            }
        }
        let clusters_total: usize = self.sessions.values().map(|s| s.clusters.len()).sum();
        let clusters_with_ocr: usize = self
            .sessions
            .values()
            .flat_map(|s| s.clusters.values())
            .filter(|c| {
                c.ocr_payload
                    .as_ref()
                    .map(|p| p.error.is_none())
                    .unwrap_or(false)
            })
            .count();
        let cluster_ocr_tasks: usize = self
            .sessions
            .values()
            .flat_map(|s| s.clusters.values())
            .filter(|c| c.ocr_task_strip_id.is_some())
            .count();
        let ambiguous_ocr_tasks = strip_records
            .iter()
            .filter(|record| record.name_cache_status == NameCacheStatus::Ambiguous)
            .count();
        let ocr_tasks_total = cluster_ocr_tasks + ambiguous_ocr_tasks;
        let total = strip_records.len();
        let eligible = total.saturating_sub(low_quality_skips);
        let ocr_calls = self.ocr_call_attempts;
        let reduction = if eligible > 0 {
            Some((1.0 - (ocr_calls as f64) / (eligible as f64)).max(0.0))
        } else {
            None
        };
        let dispositions_sum = ocr_reused_name_cache
            + ocr_reused_raw_cache
            + ocr_called
            + skipped_low
            + errors
            + pending;
        Ok(PlannerSummary {
            strips_total: total,
            clusters_total,
            clusters_with_ocr,
            name_cache_hits,
            name_cache_misses,
            name_cache_ambiguous,
            low_quality_skips,
            name_cache_hit_ocr_refresh,
            ocr_cache_hits: ocr_reused_name_cache + ocr_reused_raw_cache,
            ocr_reused_name_cache,
            ocr_reused_raw_cache,
            ocr_calls,
            ocr_errors: self.ocr_error_attempts,
            ocr_skips: skipped_low,
            ocr_eligible_strips: eligible,
            ocr_tasks_total,
            raw_cache_hits_this_run: self.raw_cache_hits_this_run,
            pending_strips: pending,
            representative_reduction_ratio: reduction,
            counts_sum_to_strips: dispositions_sum == total,
            role_semantics: ROLE_SEMANTICS,
        })
    }
}

fn dedupe_preserving_order(values: &mut Vec<String>) {
    let mut seen: Vec<String> = Vec::with_capacity(values.len());
    for value in values.drain(..) {
        if !seen.contains(&value) {
            seen.push(value);
        }
    }
    *values = seen;
}

fn ocr_status_str(status: OcrStatus) -> &'static str {
    match status {
        OcrStatus::Ok => "ok",
        OcrStatus::SkippedLowQuality => "skipped_low_quality",
        OcrStatus::Error => "error",
        OcrStatus::NoOcr => "no_ocr",
        OcrStatus::EmptyText => "empty_text",
    }
}

/// Group OCR tasks into deterministic width-bucket batches.
pub fn batch_ocr_tasks(tasks: &[OcrTaskRecord]) -> Vec<OcrBatch> {
    let mut groups: BTreeMap<u32, Vec<OcrTaskRecord>> = BTreeMap::new();
    for task in tasks {
        groups
            .entry(task.width_bucket)
            .or_default()
            .push(task.clone());
    }
    let mut batches = Vec::new();
    for (width_bucket, mut group) in groups {
        group.sort_by(|a, b| {
            a.normalized_digest
                .cmp(&b.normalized_digest)
                .then_with(|| a.session_id.cmp(&b.session_id))
                .then_with(|| a.strip_id.cmp(&b.strip_id))
        });
        batches.push(OcrBatch {
            width_bucket,
            tasks: group,
        });
    }
    batches
}

// ---------------------------------------------------------------------------
// OCR cache key construction
// ---------------------------------------------------------------------------

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn is_hex_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// SHA-256 digest of a descriptor's quantized patch (matches Python harness).
pub fn descriptor_digest(descriptor: &NameDescriptor) -> Result<String, KillfeedOcrError> {
    descriptor.validate()?;
    Ok(sha256_hex(&descriptor.patch))
}

/// Sanitize a token similarly to Python `safe_token` (`[^A-Za-z0-9_.-]+` -> `_`,
/// strip leading/trailing `.`/`_`, fallback `x`).
pub fn safe_token(value: &str) -> String {
    let mut out = String::new();
    let mut in_replacement = false;
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-') {
            out.push(ch);
            in_replacement = false;
        } else if !in_replacement {
            out.push('_');
            in_replacement = true;
        }
    }
    let trimmed = out.trim_matches(|c| c == '.' || c == '_');
    if trimmed.is_empty() {
        "x".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Compute the deterministic OCR cache key (`<tier>-<backend>-<digest16>`).
///
/// Canonical payload matches the Python harness's sorted-key compact JSON
/// (`schemaVersion`, tier, backend, mode, minConf, preset, normalization,
/// models).
pub fn compute_ocr_cache_key(config: &OcrKeyConfig) -> Result<OcrCacheKey, KillfeedOcrError> {
    config.validate()?;
    let mut normalization = BTreeMap::new();
    normalization.insert(
        "height".to_string(),
        Value::from(config.normalization.height),
    );
    normalization.insert(
        "paddingAlgorithmVersion".to_string(),
        Value::from(config.normalization.padding_algorithm_version),
    );
    normalization.insert(
        "paddingMode".to_string(),
        Value::String(config.normalization.padding_mode.clone()),
    );
    normalization.insert(
        "stripPad".to_string(),
        Value::from(config.normalization.strip_pad),
    );
    normalization.insert(
        "widthBuckets".to_string(),
        Value::Array(
            config
                .normalization
                .width_buckets
                .iter()
                .map(|&b| Value::from(b))
                .collect(),
        ),
    );
    let mut models = Vec::with_capacity(config.models.len());
    for model in &config.models {
        let mut item = BTreeMap::new();
        item.insert("exists".to_string(), Value::Bool(model.exists));
        item.insert("name".to_string(), Value::String(model.name.clone()));
        item.insert(
            "sizeBytes".to_string(),
            match model.size_bytes {
                Some(v) => Value::from(v),
                None => Value::Null,
            },
        );
        models.push(Value::Object(item.into_iter().collect()));
    }
    let mut payload = BTreeMap::new();
    payload.insert("schemaVersion".to_string(), Value::from(1u32));
    payload.insert("tier".to_string(), Value::String(config.tier.clone()));
    payload.insert("backend".to_string(), Value::String(config.backend.clone()));
    payload.insert("mode".to_string(), Value::String(config.mode.clone()));
    let min_conf_text = serde_json::to_string(&config.min_conf)
        .map_err(|e| KillfeedOcrError::InvalidConfig(format!("cannot serialize min_conf: {e}")))?;
    let min_conf: Value = serde_json::from_str(&min_conf_text).map_err(|e| {
        KillfeedOcrError::InvalidConfig(format!("cannot parse min_conf number: {e}"))
    })?;
    payload.insert("minConf".to_string(), min_conf);
    payload.insert("preset".to_string(), Value::String(config.preset.clone()));
    payload.insert(
        "normalization".to_string(),
        Value::Object(normalization.into_iter().collect()),
    );
    payload.insert("models".to_string(), Value::Array(models));
    let value = Value::Object(payload.into_iter().collect());
    let canonical_payload = serde_json::to_string(&value).map_err(|e| {
        KillfeedOcrError::InvalidConfig(format!("cannot serialize OCR key payload: {e}"))
    })?;
    let digest = sha256_hex(canonical_payload.as_bytes());
    let key = format!(
        "{}-{}-{}",
        safe_token(&config.tier),
        safe_token(&config.backend),
        &digest[..16]
    );
    Ok(OcrCacheKey {
        key,
        digest,
        canonical_payload,
    })
}

// ---------------------------------------------------------------------------
// Strip preprocessing
// ---------------------------------------------------------------------------

fn round_ties_even(value: f64) -> f64 {
    value.round_ties_even()
}

fn round6(value: f64) -> f32 {
    (round_ties_even(value * 1_000_000.0) / 1_000_000.0) as f32
}

fn round_channel(value: f64) -> u8 {
    value.round().clamp(0.0, 255.0) as u8
}

fn image_to_rgb_bytes(image: &NameImage) -> Result<Vec<u8>, KillfeedOcrError> {
    image.validate()?;
    match image.format {
        PixelFormat::Rgb8 => Ok(image.pixels.clone()),
        PixelFormat::Gray8 => {
            let mut rgb = Vec::with_capacity(image.pixels.len() * 3);
            for &v in &image.pixels {
                rgb.extend_from_slice(&[v, v, v]);
            }
            Ok(rgb)
        }
    }
}

fn resize_rgb_bilinear(src_w: u32, src_h: u32, src: &[u8], dst_w: u32, dst_h: u32) -> Vec<u8> {
    if src_w == dst_w && src_h == dst_h {
        return src[..(src_w as usize * src_h as usize * 3)].to_vec();
    }
    let src_wf = src_w as f64;
    let src_hf = src_h as f64;
    let scale_x = src_wf / dst_w as f64;
    let scale_y = src_hf / dst_h as f64;
    let mut out = Vec::with_capacity(dst_w as usize * dst_h as usize * 3);
    let sample = |x: i64, y: i64, channel: usize| -> f64 {
        let cx = x.clamp(0, src_w as i64 - 1) as usize;
        let cy = y.clamp(0, src_h as i64 - 1) as usize;
        src[(cy * src_w as usize + cx) * 3 + channel] as f64
    };
    for y in 0..dst_h {
        let fy = (y as f64 + 0.5) * scale_y - 0.5;
        let y0 = fy.floor();
        let ty = fy - y0;
        let y0i = y0 as i64;
        let y1i = y0i + 1;
        for x in 0..dst_w {
            let fx = (x as f64 + 0.5) * scale_x - 0.5;
            let x0 = fx.floor();
            let tx = fx - x0;
            let x0i = x0 as i64;
            let x1i = x0i + 1;
            for c in 0..3 {
                let p00 = sample(x0i, y0i, c);
                let p10 = sample(x1i, y0i, c);
                let p01 = sample(x0i, y1i, c);
                let p11 = sample(x1i, y1i, c);
                let top = p00 * (1.0 - tx) + p10 * tx;
                let bottom = p01 * (1.0 - tx) + p11 * tx;
                let value = top * (1.0 - ty) + bottom * ty;
                out.push(round_channel(value));
            }
        }
    }
    out
}

fn border_median_rgb(width: u32, height: u32, rgb: &[u8]) -> [u8; 3] {
    if width == 0 || height == 0 {
        return [0, 0, 0];
    }
    let mut channels: [Vec<u8>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    let push_pixel = |channels: &mut [Vec<u8>; 3], x: u32, y: u32| {
        let base = ((y * width + x) * 3) as usize;
        for c in 0..3 {
            channels[c].push(rgb[base + c]);
        }
    };
    for x in 0..width {
        for y in [0u32, height - 1] {
            push_pixel(&mut channels, x, y);
        }
    }
    if height > 1 {
        for y in 1..height.saturating_sub(1) {
            for x in [0u32, width - 1] {
                push_pixel(&mut channels, x, y);
            }
        }
    }
    let mut fill = [0u8; 3];
    for c in 0..3 {
        channels[c].sort_unstable();
        fill[c] = channels[c][channels[c].len() / 2];
    }
    fill
}

fn luminance_from_rgb(rgb: &[u8]) -> Vec<u8> {
    let (chunks, _) = rgb.as_chunks::<3>();
    chunks
        .iter()
        .map(|p| ((p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114 + 500) / 1000) as u8)
        .collect()
}

fn select_width_bucket(target_w: u32, buckets: &[u32]) -> u32 {
    match buckets.iter().copied().find(|&b| b >= target_w) {
        Some(b) => b,
        None => target_w.div_ceil(64) * 64,
    }
}

/// Normalize a cropped name strip for PP-OCRv6 recognition input.
///
/// Aspect-preserving bilinear resize to `ocr_height`, padded to the smallest
/// configured width bucket (or a 64 px multiple for very long names) using the
/// upper-median border RGB as fill. Returns RGB pixels, luminance and a
/// content-addressed digest.
pub fn normalize_name_strip(
    crop: &NameImage,
    config: &StripNormalizationConfig,
) -> Result<NormalizedStrip, KillfeedOcrError> {
    config.validate()?;
    let source_width = crop.width;
    let source_height = crop.height;
    let rgb = image_to_rgb_bytes(crop)?;
    if source_width == 0 || source_height == 0 {
        return Err(KillfeedOcrError::EmptyCrop("empty source crop".to_string()));
    }
    let target_w_f =
        round_ties_even(source_width as f64 * config.ocr_height as f64 / source_height as f64);
    let target_w = (target_w_f as i64).max(1) as u32;
    let bucket = select_width_bucket(target_w, &config.width_buckets);
    let resized = resize_rgb_bilinear(
        source_width,
        source_height,
        &rgb,
        target_w,
        config.ocr_height,
    );
    let fill = border_median_rgb(target_w, config.ocr_height, &resized);
    let mut canvas = Vec::with_capacity(bucket as usize * config.ocr_height as usize * 3);
    for _ in 0..(bucket as usize * config.ocr_height as usize) {
        canvas.extend_from_slice(&fill);
    }
    for y in 0..config.ocr_height {
        let src_row = (y * target_w * 3) as usize;
        let dst_row = (y * bucket * 3) as usize;
        canvas[dst_row..dst_row + target_w as usize * 3]
            .copy_from_slice(&resized[src_row..src_row + target_w as usize * 3]);
    }
    let mut digest_hasher = Sha256::new();
    digest_hasher.update(b"killfeed-normalized-v1:");
    digest_hasher.update(format!("{}x{}:", bucket, config.ocr_height).as_bytes());
    digest_hasher.update(&canvas);
    let digest = hex::encode(digest_hasher.finalize());
    let luminance = luminance_from_rgb(&canvas);
    let image = NameImage::rgb(bucket, config.ocr_height, canvas)?;
    let info = NormalizedStripInfo {
        width: bucket,
        height: config.ocr_height,
        content_width: target_w,
        content_height: config.ocr_height,
        source_width,
        source_height,
        scale: round6(config.ocr_height as f64 / source_height as f64),
        width_bucket: bucket,
        padding_mode: config.padding_mode,
        fill_rgb: fill,
        digest,
    };
    Ok(NormalizedStrip {
        image,
        luminance,
        info,
    })
}

/// Compute the padded/clipped crop box for a role box inside `source`.
pub fn padded_role_crop_box(
    source: &NameImage,
    role_box: PixelRect,
    pad_px: u32,
) -> Result<PixelRect, KillfeedOcrError> {
    source.validate()?;
    if role_box.w == 0 || role_box.h == 0 {
        return Err(KillfeedOcrError::InvalidInput(
            "role box has zero width/height".to_string(),
        ));
    }
    let img_w = source.width as i64;
    let img_h = source.height as i64;
    let x0 = (role_box.x as i64 - pad_px as i64).clamp(0, img_w);
    let y0 = (role_box.y as i64 - pad_px as i64).clamp(0, img_h);
    let x1 = (role_box.x as i64 + role_box.w as i64 + pad_px as i64).clamp(0, img_w);
    let y1 = (role_box.y as i64 + role_box.h as i64 + pad_px as i64).clamp(0, img_h);
    if x1 <= x0 || y1 <= y0 {
        return Err(KillfeedOcrError::EmptyCrop(format!(
            "role box {:?} has no overlap with image {}x{}",
            role_box, source.width, source.height
        )));
    }
    Ok(PixelRect::new(
        x0 as u32,
        y0 as u32,
        (x1 - x0) as u32,
        (y1 - y0) as u32,
    ))
}

/// Preprocess one legacy role group strip from a source image and row.
pub fn extract_role_strip(
    source: &NameImage,
    row: &RowStripInput,
    role: NameRole,
    config: &StripNormalizationConfig,
) -> Result<RoleStripCrop, KillfeedOcrError> {
    extract_slot_strip(source, row, RoleSlot::for_role_group(role), config)
}

/// Preprocess one specific role-slot strip (supports multiple assisters).
pub fn extract_slot_strip(
    source: &NameImage,
    row: &RowStripInput,
    slot: RoleSlot,
    config: &StripNormalizationConfig,
) -> Result<RoleStripCrop, KillfeedOcrError> {
    row.validate()?;
    config.validate()?;
    let role_box = row.role_boxes.get_slot(slot).ok_or_else(|| {
        KillfeedOcrError::InvalidInput(format!("row has no {} role box", slot.key()))
    })?;
    let crop_box = padded_role_crop_box(source, role_box.rect, config.strip_pad_px)?;
    let crop = source.crop(crop_box)?;
    let descriptor = NameDescriptor::from_image(&crop)?;
    let normalized = normalize_name_strip(&crop, config)?;
    Ok(RoleStripCrop {
        strip_id: row.strip_id_for_slot(slot),
        row_id: row.row_id.clone(),
        session_id: row.session_id.clone(),
        frame_id: row.frame_id.clone(),
        timestamp_ms: row.timestamp_ms,
        role: slot,
        role_box: role_box.rect,
        crop_box,
        descriptor,
        normalized,
        role_confidence: role_box.confidence,
        role_ambiguous: role_box.ambiguous,
        role_ambiguity_reasons: role_box.ambiguity_reasons.clone(),
        row_confidence: row.row_confidence,
        row_ambiguous: row.row_ambiguous,
        row_ambiguity_reasons: row.row_ambiguity_reasons.clone(),
        warnings: row.warnings.clone(),
    })
}

/// Extract all present role-slot strips for a row in
/// `killer`/`assister`/`assister2`.../`victim` order. Empty/invalid-crop role
/// boxes are returned as errors per slot so the caller can keep the remaining
/// roles.
pub fn extract_row_role_strips(
    source: &NameImage,
    row: &RowStripInput,
    config: &StripNormalizationConfig,
) -> Vec<Result<RoleStripCrop, KillfeedOcrError>> {
    let slots: Vec<RoleSlot> = row
        .role_boxes
        .ordered_slots()
        .into_iter()
        .map(|(slot, _)| slot)
        .collect();
    let mut out = Vec::new();
    for slot in slots {
        out.push(extract_slot_strip(source, row, slot, config));
    }
    out
}

// ---------------------------------------------------------------------------
// OCR candidate response parsing / payload construction
// ---------------------------------------------------------------------------

/// Parse a probe-style raw OCR JSON value into candidates.
///
/// Accepts an object with `results` (or `tokens`) array; each item needs a
/// string `text`, optional numeric `confidence`, optional numeric bbox object
/// `{x,y,w,h}` (or `width`/`height` aliases). Malformed shapes are rejected.
pub fn parse_probe_ocr_results(raw: &Value) -> Result<Vec<OcrCandidate>, KillfeedOcrError> {
    let obj = raw.as_object().ok_or_else(|| {
        KillfeedOcrError::InvalidOcrResponse("raw OCR JSON must be an object".to_string())
    })?;
    let results_val = match obj.get("results") {
        Some(Value::Array(items)) if !items.is_empty() => Some(items),
        Some(Value::Array(items)) => {
            // Empty results array: honor `tokens` fallback like Python probe.
            match obj.get("tokens") {
                Some(Value::Array(tokens)) => Some(tokens),
                _ => Some(items),
            }
        }
        Some(_) => {
            return Err(KillfeedOcrError::InvalidOcrResponse(
                "raw OCR results field must be an array".to_string(),
            ))
        }
        None => match obj.get("tokens") {
            Some(Value::Array(tokens)) => Some(tokens),
            Some(_) => {
                return Err(KillfeedOcrError::InvalidOcrResponse(
                    "raw OCR tokens field must be an array".to_string(),
                ))
            }
            None => None,
        },
    };
    let Some(items) = results_val else {
        return Err(KillfeedOcrError::InvalidOcrResponse(
            "raw OCR JSON missing results array".to_string(),
        ));
    };
    let mut out = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let item_obj = item.as_object().ok_or_else(|| {
            KillfeedOcrError::InvalidOcrResponse(format!("result[{idx}] must be an object"))
        })?;
        let text = item_obj
            .get("text")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                KillfeedOcrError::InvalidOcrResponse(format!("result[{idx}] missing string text"))
            })?
            .to_string();
        let confidence = match item_obj.get("confidence") {
            None | Some(Value::Null) => None,
            Some(Value::Number(n)) => {
                let v = n.as_f64().ok_or_else(|| {
                    KillfeedOcrError::InvalidOcrResponse(format!(
                        "result[{idx}] confidence not finite"
                    ))
                })?;
                Some(v as f32)
            }
            Some(_) => {
                return Err(KillfeedOcrError::InvalidOcrResponse(format!(
                    "result[{idx}] confidence must be numeric"
                )))
            }
        };
        let bbox = match item_obj.get("bbox") {
            None | Some(Value::Null) => None,
            Some(Value::Object(box_obj)) => {
                let num = |key: &str| -> Result<f32, KillfeedOcrError> {
                    box_obj
                        .get(key)
                        .and_then(Value::as_f64)
                        .map(|v| v as f32)
                        .ok_or_else(|| {
                            KillfeedOcrError::InvalidOcrResponse(format!(
                                "result[{idx}] bbox missing numeric {key}"
                            ))
                        })
                };
                let x = num("x")?;
                let y = num("y")?;
                let w = match (box_obj.get("w"), box_obj.get("width")) {
                    (Some(Value::Number(n)), _) => n.as_f64().unwrap_or(0.0) as f32,
                    (_, Some(Value::Number(n))) => n.as_f64().unwrap_or(0.0) as f32,
                    _ => {
                        return Err(KillfeedOcrError::InvalidOcrResponse(format!(
                            "result[{idx}] bbox missing numeric w"
                        )))
                    }
                };
                let h = match (box_obj.get("h"), box_obj.get("height")) {
                    (Some(Value::Number(n)), _) => n.as_f64().unwrap_or(0.0) as f32,
                    (_, Some(Value::Number(n))) => n.as_f64().unwrap_or(0.0) as f32,
                    _ => {
                        return Err(KillfeedOcrError::InvalidOcrResponse(format!(
                            "result[{idx}] bbox missing numeric h"
                        )))
                    }
                };
                Some(OcrBbox::new(x, y, w, h))
            }
            Some(_) => {
                return Err(KillfeedOcrError::InvalidOcrResponse(format!(
                    "result[{idx}] bbox must be an object"
                )))
            }
        };
        out.push(OcrCandidate {
            text,
            confidence,
            bbox,
        });
    }
    Ok(out)
}

/// Extract selected probe metadata fields from raw probe JSON.
pub fn extract_probe_meta(raw: &Value) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    let Some(obj) = raw.as_object() else {
        return out;
    };
    const KEYS: [&str; 14] = [
        "impl",
        "version",
        "mnn_version",
        "mode",
        "preset",
        "threads_requested",
        "min_conf",
        "total_elapsed_ms",
        "load_ms",
        "cold_run_ms",
        "image_width",
        "image_height",
        "input_width",
        "input_height",
    ];
    for key in KEYS {
        if let Some(value) = obj.get(key) {
            out.insert(key.to_string(), value.clone());
        }
    }
    out
}

/// Text-preservation flags (Cyrillic/Greek/CJK/l33t/CID/confusables).
pub fn text_preservation_flags(text: Option<&str>) -> Vec<String> {
    let Some(text) = text else {
        return Vec::new();
    };
    if text.is_empty() {
        return Vec::new();
    }
    let mut flags: Vec<String> = Vec::new();
    let mut push = |flag: &str| {
        if !flags.iter().any(|f| f == flag) {
            flags.push(flag.to_string());
        }
    };
    if text.contains('\u{FFFD}') {
        push("cid_or_replacement_char");
    }
    let has_cyrillic = text
        .chars()
        .any(|c| (0x0400..=0x052F).contains(&(c as u32)));
    let has_greek = text
        .chars()
        .any(|c| (0x0370..=0x03FF).contains(&(c as u32)));
    let has_cjk = text.chars().any(|c| {
        let cp = c as u32;
        (0x3040..=0x30FF).contains(&cp)
            || (0x3400..=0x9FFF).contains(&cp)
            || (0xAC00..=0xD7AF).contains(&cp)
    });
    let has_latin = text
        .chars()
        .any(|c| c.is_ascii_uppercase() || c.is_ascii_lowercase());
    if has_cyrillic {
        push("cyrillic");
    }
    if has_greek {
        push("greek");
    }
    if has_cjk {
        push("cjk_or_kana_hangul");
    }
    if text.chars().any(|c| (c as u32) > 127) {
        push("non_ascii_unicode");
    }
    if text.chars().any(|c| (c as u32) > 0xFFFF) {
        push("astral_or_emoji");
    }
    if (has_cyrillic || has_greek) && has_latin {
        push("mixed_script");
    }
    if text
        .chars()
        .any(|c| c.is_ascii_digit() && "013456789".contains(c))
        && text.chars().any(|c| c.is_alphabetic())
    {
        push("l33t_digits");
    }
    if text.chars().any(|c| "[](){}【】".contains(c)) {
        push("clan_tag_brackets");
    }
    if ["Il", "lI", "0O", "O0", "rn", "vv"]
        .iter()
        .any(|pair| text.contains(pair))
    {
        push("visual_confusable_sequence");
    }
    flags
}

fn result_order_indices(results: &[OcrCandidate]) -> Vec<usize> {
    let mut indices: Vec<usize> = (0..results.len()).collect();
    if !results.is_empty()
        && results.iter().all(|r| {
            r.bbox
                .map(|b| b.x.is_finite() && b.y.is_finite())
                .unwrap_or(false)
        })
    {
        indices.sort_by(|&a, &b| {
            let ba = results[a].bbox.unwrap();
            let bb = results[b].bbox.unwrap();
            let ya = round_ties_even(ba.y as f64 / 8.0) as i64;
            let yb = round_ties_even(bb.y as f64 / 8.0) as i64;
            ya.cmp(&yb)
                .then_with(|| ba.x.total_cmp(&bb.x))
                .then_with(|| a.cmp(&b))
        });
    }
    indices
}

/// Build a raw OCR payload preserving all raw text/candidates.
pub fn build_ocr_payload(
    results: &[OcrCandidate],
    error: Option<&str>,
    raw_meta: &BTreeMap<String, Value>,
    config: &OcrPayloadConfig,
) -> Result<RawOcrPayload, KillfeedOcrError> {
    config.validate()?;
    let clean_results: Vec<OcrCandidate> = results.to_vec();
    let ordered = result_order_indices(&clean_results);
    let raw_text = if clean_results.is_empty() {
        None
    } else if clean_results.len() == 1 {
        Some(clean_results[0].text.clone())
    } else {
        let parts: Vec<&str> = ordered
            .iter()
            .map(|&i| clean_results[i].text.as_str())
            .filter(|t| !t.is_empty())
            .collect();
        if parts.is_empty() {
            None
        } else {
            Some(parts.join(" "))
        }
    };
    let confidences: Vec<f32> = clean_results.iter().filter_map(|r| r.confidence).collect();
    let confidence = confidences
        .iter()
        .copied()
        .fold(None::<f32>, |acc, v| match acc {
            Some(prev) => Some(prev.max(v)),
            None => Some(v),
        })
        .map(|c| round6(c as f64));
    let mut top_indices: Vec<usize> = (0..clean_results.len()).collect();
    top_indices.sort_by(|&a, &b| {
        let ca = clean_results[a].confidence.unwrap_or(-1.0);
        let cb = clean_results[b].confidence.unwrap_or(-1.0);
        cb.total_cmp(&ca)
            .then_with(|| clean_results[a].text.cmp(&clean_results[b].text))
            .then_with(|| a.cmp(&b))
    });
    let top_candidates: Vec<OcrCandidate> = top_indices
        .iter()
        .map(|&i| clean_results[i].clone())
        .collect();

    let mut warnings: Vec<String> = Vec::new();
    if let Some(err) = error {
        warnings.push(format!("ocr_error:{err}"));
    }
    if clean_results.is_empty() {
        warnings.push("no_ocr_results".to_string());
    }
    if let Some(text) = raw_text.as_deref() {
        if text.trim().is_empty() {
            warnings.push("empty_raw_text".to_string());
        }
    }
    if let Some(c) = confidence {
        if c < config.low_conf_threshold {
            warnings.push("low_confidence".to_string());
        }
    }
    let mut distinct_texts: Vec<&str> = Vec::new();
    for r in &clean_results {
        if !r.text.is_empty() && !distinct_texts.contains(&r.text.as_str()) {
            distinct_texts.push(r.text.as_str());
        }
    }
    if distinct_texts.len() > 1 {
        warnings.push("multiple_candidate_texts".to_string());
        let mut ranked: Vec<&OcrCandidate> = clean_results
            .iter()
            .filter(|r| !r.text.is_empty())
            .collect();
        ranked.sort_by(|a, b| {
            let ca = a.confidence.unwrap_or(-1.0);
            let cb = b.confidence.unwrap_or(-1.0);
            cb.total_cmp(&ca).then_with(|| a.text.cmp(&b.text))
        });
        if ranked.len() >= 2 && ranked[0].text != ranked[1].text {
            let c1 = ranked[0].confidence.unwrap_or(0.0);
            let c2 = ranked[1].confidence.unwrap_or(0.0);
            if (c1 - c2).abs() < config.candidate_margin {
                warnings.push("close_candidate_confidences".to_string());
            }
        }
    }
    let mut text_flags: Vec<String> = Vec::new();
    let mut add_flags = |text: Option<&str>| {
        for flag in text_preservation_flags(text) {
            if !text_flags.contains(&flag) {
                text_flags.push(flag);
            }
        }
    };
    add_flags(raw_text.as_deref());
    for r in &clean_results {
        add_flags(Some(r.text.as_str()));
    }
    Ok(RawOcrPayload {
        ocr_key: config.ocr_key.clone(),
        tier: config.tier.clone(),
        backend: config.backend.clone(),
        model: config.model.clone(),
        raw_text,
        confidence,
        results: clean_results,
        top_candidates,
        text_flags,
        warnings,
        error: error.map(ToString::to_string),
        raw_meta: raw_meta.clone(),
    })
}

/// Parse a raw OCR cache wrapper JSON value and validate invariants.
pub fn parse_raw_ocr_cache_entry(value: &Value) -> Result<RawOcrCacheEntry, KillfeedOcrError> {
    let entry: RawOcrCacheEntry = serde_json::from_value(value.clone()).map_err(|e| {
        KillfeedOcrError::InvalidOcrResponse(format!("invalid raw OCR cache JSON: {e}"))
    })?;
    entry.validate()?;
    Ok(entry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pattern_image(pattern: &[&str], fg: (u8, u8, u8), bg: (u8, u8, u8)) -> NameImage {
        let h = pattern.len() as u32;
        let w = pattern.iter().map(|r| r.len()).max().unwrap_or(0) as u32;
        NameImage::rgb_from_fn(w, h, |x, y| {
            let row = pattern[y as usize].as_bytes();
            let on = row.get(x as usize).copied() == Some(b'1');
            if on {
                fg
            } else {
                bg
            }
        })
        .unwrap()
    }

    fn strip_row_builder(
        session: &str,
        row_id: &str,
        frame: &str,
        ts: u64,
        boxes: RoleBoxes,
    ) -> RowStripInput {
        RowStripInput {
            session_id: session.to_string(),
            frame_id: frame.to_string(),
            row_id: row_id.to_string(),
            timestamp_ms: Some(ts),
            row_band: None,
            row_confidence: Some(0.9),
            row_ambiguous: false,
            row_ambiguity_reasons: Vec::new(),
            role_boxes: boxes,
            warnings: Vec::new(),
        }
    }

    fn row_with_three(
        session: &str,
        row_id: &str,
        frame: &str,
        ts: u64,
    ) -> (NameImage, RowStripInput) {
        // Synthetic row image: three distinct glyph blocks separated by gaps.
        // Canvas 120x32, background (20,24,30).
        let bg = (20, 24, 30);
        let img = NameImage::rgb_from_fn(120, 32, |x, y| {
            let in_box1 = (8..32).contains(&x) && (6..26).contains(&y);
            let in_box2 = (48..72).contains(&x) && (6..26).contains(&y);
            let in_box3 = (88..112).contains(&x) && (6..26).contains(&y);
            let on1 = |gx: u32, gy: u32| -> bool {
                (gx / 2 + gy / 2).is_multiple_of(2) || gx == gy || gx + gy == 20
            };
            let on2 = |gx: u32, gy: u32| -> bool {
                ((gy / 3).is_multiple_of(2) && !gx.is_multiple_of(4))
                    || (gx == gy / 2)
                    || (gx == 23 - gy)
            };
            let on3 =
                |gx: u32, gy: u32| -> bool { gx % 4 == 1 || gy % 5 == 2 || (gx * 3 + gy) % 11 < 3 };
            if in_box1 && on1(x - 8, y - 6) {
                (240, 240, 240)
            } else if in_box2 && on2(x - 48, y - 6) {
                (240, 120, 100)
            } else if in_box3 && on3(x - 88, y - 6) {
                (100, 160, 240)
            } else {
                bg
            }
        })
        .unwrap();
        let boxes = RoleBoxes {
            killer: Some(RoleBox::new(PixelRect::new(8, 6, 24, 20))),
            assister: Some(RoleBox::new(PixelRect::new(48, 6, 24, 20))),
            assisters: Vec::new(),
            victim: Some(RoleBox::new(PixelRect::new(88, 6, 24, 20))),
        };
        (img, strip_row_builder(session, row_id, frame, ts, boxes))
    }

    fn planner_config() -> KillfeedOcrPlannerConfig {
        let strip = StripNormalizationConfig::default();
        let ocr = OcrKeyConfig {
            normalization: NormalizationKeySpec::from_strip_config(&strip),
            ..OcrKeyConfig::default_for_tier("medium", "mock")
        };
        KillfeedOcrPlannerConfig {
            strip,
            cluster: NameClusterConfig::default(),
            min_foreground_mass: 0.5,
            ocr,
            low_conf_threshold: 0.5,
            candidate_margin: 0.10,
            threads: Some(2),
        }
    }

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn role_semantics_constants_are_explicit() {
        assert!(ASSISTER_IS_NOT_KILLER);
        assert!(!ECONOMY_INFERRED);
        assert!(!ASSISTS_PAY_KILL_REWARD);
        assert!(!KILL_REWARD_APPLIED);
        assert!(ROLE_SEMANTICS.assister_is_not_killer);
        assert!(!ROLE_SEMANTICS.economy_inferred);
        assert!(!ROLE_SEMANTICS.assists_pay_kill_reward);
        assert_eq!(NameRole::Killer.as_str(), "killer");
        assert_eq!(NameRole::Assister.as_str(), "assister");
        assert_eq!(NameRole::Victim.as_str(), "victim");
        assert!(NameRole::Assister.is_assister());
        assert!(!NameRole::Killer.is_assister());
    }

    #[test]
    fn normalize_uniform_strip_matches_python_geometry_and_digest() {
        // Python reference constants for uniform RGB (12,34,56) crop 10x5:
        // target_w=96, bucket=96, fill=(12,34,56), digest=77d48937...
        let pixels: Vec<u8> = (0..50).flat_map(|_| [12u8, 34, 56]).collect();
        let img = NameImage::rgb(10, 5, pixels).unwrap();
        let cfg = StripNormalizationConfig::default();
        let norm = normalize_name_strip(&img, &cfg).unwrap();
        assert_eq!(norm.info.width, 96);
        assert_eq!(norm.info.height, 48);
        assert_eq!(norm.info.content_width, 96);
        assert_eq!(norm.info.content_height, 48);
        assert_eq!(norm.info.source_width, 10);
        assert_eq!(norm.info.source_height, 5);
        assert_eq!(norm.info.width_bucket, 96);
        assert!((norm.info.scale - 9.6).abs() < 1e-5);
        assert_eq!(norm.info.fill_rgb, [12, 34, 56]);
        assert_eq!(
            norm.info.digest,
            "77d48937c94b73401e0251a8b74aee0237c82f0f9b8088c23360067b5ed2da3f"
        );
        assert_eq!(norm.image.width, 96);
        assert_eq!(norm.image.height, 48);
        assert_eq!(norm.image.pixels.len(), 96 * 48 * 3);
        assert_eq!(norm.luminance.len(), 96 * 48);
        let lum = norm.luminance_image().unwrap();
        assert_eq!(lum.format, PixelFormat::Gray8);
        // Determinism.
        let norm2 = normalize_name_strip(&img, &cfg).unwrap();
        assert_eq!(norm, norm2);
    }

    #[test]
    fn normalize_pads_to_width_buckets_and_long_names_round_to_64() {
        let cfg = StripNormalizationConfig::default();
        // 20x15 -> target_w = round(20*48/15)=64 exactly -> bucket 64.
        let img = NameImage::rgb(20, 15, vec![200u8; 20 * 15 * 3]).unwrap();
        let norm = normalize_name_strip(&img, &cfg).unwrap();
        assert_eq!(norm.info.content_width, 64);
        assert_eq!(norm.info.width_bucket, 64);
        assert_eq!(norm.image.width, 64);
        // 30x15 -> target_w = 96 -> bucket 96.
        let img = NameImage::rgb(30, 15, vec![200u8; 30 * 15 * 3]).unwrap();
        let norm = normalize_name_strip(&img, &cfg).unwrap();
        assert_eq!(norm.info.content_width, 96);
        assert_eq!(norm.info.width_bucket, 96);
        // Very long 500x10 -> target_w=2400, beyond last bucket 512 -> 2432 (64 multiple).
        let img = NameImage::rgb(500, 10, vec![200u8; 500 * 10 * 3]).unwrap();
        let norm = normalize_name_strip(&img, &cfg).unwrap();
        assert_eq!(norm.info.content_width, 2400);
        assert_eq!(norm.info.width_bucket, 2432);
        assert_eq!(norm.image.width, 2432);
        // Right padding uses border-median fill.
        let palette_rows: Vec<u8> = (0..4)
            .flat_map(|y| {
                (0..10).flat_map(move |x| {
                    if x < 5 {
                        [10u8, 20, 30]
                    } else {
                        let _ = y;
                        [40u8, 50, 60]
                    }
                })
            })
            .collect();
        // Crop 20x20? Use 10x4 (target 120, bucket 128): left half one color,
        // right half another; border median channel values median of borders.
        let src = NameImage::rgb(10, 4, palette_rows).unwrap();
        let norm = normalize_name_strip(&src, &cfg).unwrap();
        assert_eq!(norm.info.width_bucket, 128);
        assert_eq!(norm.info.content_width, 120);
        // Last 8 pixels on row 0 are fill, not glyph content; check row all fill.
        let fill = norm.info.fill_rgb;
        for x in 120..128 {
            let idx = (x as usize) * 3;
            assert_eq!(&norm.image.pixels[idx..idx + 3], &fill);
        }
    }

    #[test]
    fn extract_role_strip_crops_with_padding_clipping_and_geometry() {
        let src = NameImage::rgb_from_fn(100, 50, |x, y| {
            if (10..30).contains(&x) && (10..30).contains(&y) {
                (240, 240, 240)
            } else {
                (20, 24, 30)
            }
        })
        .unwrap();
        let cfg = StripNormalizationConfig {
            strip_pad_px: 2,
            ocr_height: 48,
            width_buckets: DEFAULT_WIDTH_BUCKETS.to_vec(),
            padding_mode: PaddingMode::BorderMedianRgb,
        };
        let row = strip_row_builder(
            "s1",
            "r1",
            "1",
            1000,
            RoleBoxes {
                killer: Some(RoleBox::new(PixelRect::new(10, 10, 20, 20))),
                assister: None,
                assisters: Vec::new(),
                victim: None,
            },
        );
        let crop = extract_role_strip(&src, &row, NameRole::Killer, &cfg).unwrap();
        assert_eq!(crop.strip_id, "r1:killer");
        assert_eq!(crop.role, RoleSlot::killer());
        assert_eq!(crop.role_box, PixelRect::new(10, 10, 20, 20));
        // padded 24x24 clipped to 8..32, 8..32
        assert_eq!(crop.crop_box, PixelRect::new(8, 8, 24, 24));
        // target_w = round(24*48/24) = 48 -> bucket 64.
        assert_eq!(crop.normalized.info.source_width, 24);
        assert_eq!(crop.normalized.info.source_height, 24);
        assert_eq!(crop.normalized.info.content_width, 48);
        assert_eq!(crop.normalized.info.width_bucket, 64);
        assert_eq!(crop.normalized.image.width, 64);
        assert_eq!(crop.normalized.image.height, 48);
        assert_eq!(crop.timestamp_ms, Some(1000));
        // Clipped at top-left edge: box [0,0,10,10] pad 2 -> [0,0,12,12].
        let row_edge = strip_row_builder(
            "s1",
            "r-edge",
            "2",
            1001,
            RoleBoxes {
                killer: Some(RoleBox::new(PixelRect::new(0, 0, 10, 10))),
                assister: None,
                assisters: Vec::new(),
                victim: None,
            },
        );
        let crop_edge = extract_role_strip(&src, &row_edge, NameRole::Killer, &cfg).unwrap();
        assert_eq!(crop_edge.crop_box, PixelRect::new(0, 0, 12, 12));
        // Box fully outside image -> EmptyCrop error.
        let row_out = strip_row_builder(
            "s1",
            "r-out",
            "3",
            1002,
            RoleBoxes {
                killer: Some(RoleBox::new(PixelRect::new(150, 150, 10, 10))),
                assister: None,
                assisters: Vec::new(),
                victim: None,
            },
        );
        let err = extract_role_strip(&src, &row_out, NameRole::Killer, &cfg).unwrap_err();
        assert!(matches!(err, KillfeedOcrError::EmptyCrop(_)));
    }

    #[test]
    fn extract_row_role_strips_keeps_roles_distinct_and_assister_separate() {
        let (img, row) = row_with_three("sess", "row1", "f1", 1234);
        let cfg = StripNormalizationConfig::default();
        let results = extract_row_role_strips(&img, &row, &cfg);
        assert_eq!(results.len(), 3);
        let crops: Vec<RoleStripCrop> = results.into_iter().map(|r| r.unwrap()).collect();
        assert_eq!(
            crops.iter().map(|c| c.role).collect::<Vec<_>>(),
            vec![
                RoleSlot::killer(),
                RoleSlot::assister(0),
                RoleSlot::victim()
            ]
        );
        assert_eq!(
            crops
                .iter()
                .map(|c| c.strip_id.as_str())
                .collect::<Vec<_>>(),
            vec!["row1:killer", "row1:assister", "row1:victim"]
        );
        assert_ne!(
            crops[0].descriptor.fingerprint,
            crops[1].descriptor.fingerprint
        );
        assert_ne!(
            crops[1].descriptor.fingerprint,
            crops[2].descriptor.fingerprint
        );
        // Assister crop is around assister box, never killer's.
        assert_eq!(
            crops[1].role_box,
            row.role_boxes.assister.as_ref().unwrap().rect
        );
        assert_eq!(crops[1].role, RoleSlot::assister(0));
        assert_ne!(crops[1].role, RoleSlot::killer());
    }

    #[test]
    fn ocr_cache_key_matches_python_reference_fixture() {
        let cfg = OcrKeyConfig::default_for_tier("medium", "mock");
        let key = compute_ocr_cache_key(&cfg).unwrap();
        assert_eq!(key.key, "medium-mock-2f418c5940f8f6c7");
        assert_eq!(
            key.canonical_payload,
            "{\"backend\":\"mock\",\"minConf\":0.15,\"mode\":\"engine\",\"models\":[{\"exists\":false,\"name\":\"PP-OCRv6_medium_det.mnn\",\"sizeBytes\":null},{\"exists\":false,\"name\":\"PP-OCRv6_medium_rec.mnn\",\"sizeBytes\":null},{\"exists\":false,\"name\":\"ppocr_keys_v6_medium.txt\",\"sizeBytes\":null}],\"normalization\":{\"height\":48,\"paddingAlgorithmVersion\":1,\"paddingMode\":\"border-median-rgb\",\"stripPad\":2,\"widthBuckets\":[64,96,128,160,192,256,320,384,512]},\"preset\":\"normal\",\"schemaVersion\":1,\"tier\":\"medium\"}"
        );
        assert_eq!(key.digest.len(), 64);
        // Determinism and change sensitivity.
        assert_eq!(compute_ocr_cache_key(&cfg).unwrap(), key);
        let mut changed = cfg.clone();
        changed.tier = "small".to_string();
        assert_ne!(compute_ocr_cache_key(&changed).unwrap().key, key.key);
        let mut changed_backend = cfg.clone();
        changed_backend.backend = "ocr-probe-mnn".to_string();
        assert_ne!(
            compute_ocr_cache_key(&changed_backend).unwrap().key,
            key.key
        );
        let mut changed_norm = cfg.clone();
        changed_norm.normalization.strip_pad = 3;
        assert_ne!(compute_ocr_cache_key(&changed_norm).unwrap().key, key.key);
        let mut changed_models = cfg.clone();
        changed_models.models[0].exists = true;
        changed_models.models[0].size_bytes = Some(123);
        assert_ne!(compute_ocr_cache_key(&changed_models).unwrap().key, key.key);
        // safe_token semantics.
        assert_eq!(safe_token("small"), "small");
        assert_eq!(safe_token("weird backend!"), "weird_backend");
        assert_eq!(safe_token("..."), "x");
    }

    #[test]
    fn planner_plans_roles_cache_hits_misses_and_separate_raw_records() {
        let mut planner = KillfeedOcrPlanner::new(planner_config()).unwrap();
        let (img, row1) = row_with_three("sess-a", "r1", "f1", 1001);
        let recs1 = planner.plan_row(&img, &row1).unwrap();
        assert_eq!(recs1.len(), 3);
        assert_eq!(
            recs1.iter().map(|r| r.role).collect::<Vec<_>>(),
            vec![
                RoleSlot::killer(),
                RoleSlot::assister(0),
                RoleSlot::victim()
            ]
        );
        assert_eq!(
            recs1
                .iter()
                .map(|r| r.strip_id.as_str())
                .collect::<Vec<_>>(),
            vec!["r1:killer", "r1:assister", "r1:victim"]
        );
        // Distinct glyph shapes => three new clusters, three tasks.
        assert!(recs1
            .iter()
            .all(|r| r.name_cache_status == NameCacheStatus::Miss));
        assert!(recs1
            .iter()
            .all(|r| r.ocr_disposition == OcrDisposition::Pending));
        let tasks = planner.pending_ocr_tasks();
        assert_eq!(tasks.len(), 3);
        assert_eq!(
            tasks.iter().map(|t| t.role).collect::<Vec<_>>(),
            vec![
                RoleSlot::killer(),
                RoleSlot::assister(0),
                RoleSlot::victim()
            ]
        );
        assert!(tasks
            .iter()
            .all(|t| t.raw_cache_key.ocr_key == planner.ocr_cache_key().key));
        assert!(tasks
            .iter()
            .all(|t| t.cache_relative_path.starts_with("raw/medium-mock-")));

        // Row 2: same binary glyph mask as row1 assister, recoloured with a
        // polarity flip => colour-independent name-cache hit.
        let row2 = strip_row_builder(
            "sess-a",
            "r2",
            "f2",
            1002,
            RoleBoxes {
                killer: Some(RoleBox::new(PixelRect::new(48, 6, 24, 20))),
                assister: None,
                assisters: Vec::new(),
                victim: None,
            },
        );
        // Recolor row1 image: swap fg/bg and polarity inside the padded
        // assister box region, then plan the same glyph as killer in row2.
        let recolored = NameImage::rgb_from_fn(120, 32, |x, y| {
            if (46..74).contains(&x) && (4..28).contains(&y) {
                let idx = ((y * 120 + x) * 3) as usize;
                let orig = [img.pixels[idx], img.pixels[idx + 1], img.pixels[idx + 2]];
                if orig == [20, 24, 30] {
                    (235, 210, 80)
                } else {
                    (30, 30, 40)
                }
            } else {
                (20, 24, 30)
            }
        })
        .unwrap();
        let recs2 = planner.plan_row(&recolored, &row2).unwrap();
        assert_eq!(recs2.len(), 1);
        // Row2 box covers row1's assister glyph region, so it matches that
        // cluster (same glyph mask, different colours/polarity).
        assert_eq!(recs2[0].name_cache_status, NameCacheStatus::Hit);
        assert_eq!(recs2[0].cluster_id, recs1[1].cluster_id);
        assert_eq!(recs2[0].ocr_disposition, OcrDisposition::Pending); // cluster OCR still pending

        // Apply OCR to all pending tasks with raw text per role.
        let tasks = planner.pending_ocr_tasks();
        assert_eq!(tasks.len(), 3);
        let mut seen_roles = Vec::new();
        for task in &tasks {
            let text = match task.role.role_group() {
                NameRole::Killer => "Alder7",
                NameRole::Assister => "Brisk",
                NameRole::Victim => "Cinder42",
            };
            let raw = json!({
                "results": [{"text": text, "confidence": 0.9, "bbox": {"x": 0, "y": 0, "w": 10, "h": 10}}],
                "total_elapsed_ms": 12.5,
                "impl": "fake",
            });
            let entry = planner.apply_probe_ocr_json(task, &raw).unwrap().unwrap();
            assert_eq!(entry.schema, RAW_CACHE_SCHEMA);
            assert_eq!(entry.payload.raw_text.as_deref(), Some(text));
            assert_eq!(entry.tier, "medium");
            assert_eq!(entry.backend, "mock");
            seen_roles.push(task.role);
        }
        assert_eq!(
            seen_roles,
            vec![
                RoleSlot::killer(),
                RoleSlot::assister(0),
                RoleSlot::victim()
            ]
        );
        let final_strips = planner.strip_records();
        assert_eq!(final_strips[0].ocr_disposition, OcrDisposition::OcrCalled);
        assert_eq!(final_strips[1].ocr_disposition, OcrDisposition::OcrCalled);
        assert_eq!(final_strips[2].ocr_disposition, OcrDisposition::OcrCalled);
        assert_eq!(
            final_strips[3].ocr_disposition,
            OcrDisposition::ReusedNameCache
        );
        assert_eq!(
            final_strips[3]
                .reused_from_representative_strip_id
                .as_deref(),
            Some("r1:assister")
        );
        // Raw records preserve text/candidates separately, role intact.
        let raw_records = planner.raw_records().unwrap();
        assert_eq!(raw_records.len(), 4);
        assert_eq!(raw_records[0].role, RoleSlot::killer());
        assert_eq!(raw_records[0].raw_text.as_deref(), Some("Alder7"));
        assert_eq!(raw_records[1].role, RoleSlot::assister(0));
        assert_eq!(raw_records[1].raw_text.as_deref(), Some("Brisk"));
        assert_eq!(raw_records[2].role, RoleSlot::victim());
        assert_eq!(raw_records[2].raw_text.as_deref(), Some("Cinder42"));
        assert_eq!(raw_records[3].role, RoleSlot::killer());
        assert_eq!(raw_records[3].raw_text.as_deref(), Some("Brisk"));
        assert_eq!(raw_records[3].ocr.source, Some(OcrSource::NameCacheHit));
        assert_eq!(
            raw_records[3]
                .ocr
                .reused_from_representative_strip_id
                .as_deref(),
            Some("r1:assister")
        );
        assert!(raw_records.iter().all(|r| r.raw_text_preserved));
        assert!(raw_records
            .iter()
            .all(|r| r.ocr.tier == "medium" && r.ocr.backend == "mock"));
        assert!(raw_records
            .iter()
            .all(|r| r.ocr.min_conf == 0.15 && r.ocr.threads == Some(2)));
        let summary = planner.summary().unwrap();
        assert_eq!(summary.strips_total, 4);
        assert_eq!(summary.name_cache_misses, 3);
        assert_eq!(summary.name_cache_hits, 1);
        assert_eq!(summary.ocr_calls, 3);
        assert_eq!(summary.ocr_tasks_total, 3);
        assert_eq!(summary.clusters_total, 3);
        assert_eq!(summary.clusters_with_ocr, 3);
        assert!(summary.counts_sum_to_strips);
        assert_eq!(summary.role_semantics, ROLE_SEMANTICS);
    }

    #[test]
    fn planner_sessions_are_isolated_and_duplicate_strip_ids_rejected() {
        let mut planner = KillfeedOcrPlanner::new(planner_config()).unwrap();
        let (img, row_a) = row_with_three("sess-a", "r1", "f1", 1);
        let recs_a = planner.plan_row(&img, &row_a).unwrap();
        assert_eq!(recs_a.len(), 3);
        // Same glyphs in a different session create new independent clusters.
        let (_img_b, row_b) = row_with_three("sess-b", "b-r1", "f1", 2);
        let recs_b = planner.plan_row(&img, &row_b).unwrap();
        assert_eq!(recs_b.len(), 3);
        assert!(recs_b
            .iter()
            .all(|r| r.name_cache_status == NameCacheStatus::Miss));
        assert!(recs_b
            .iter()
            .all(|r| r.cluster_id.as_deref() == Some("c001")
                || r.cluster_id.as_deref() == Some("c002")
                || r.cluster_id.as_deref() == Some("c003")));
        assert_eq!(planner.pending_ocr_tasks().len(), 6);
        // Duplicate strip id in same session rejected.
        let err = planner.plan_row(&img, &row_a).unwrap_err();
        assert!(matches!(err, KillfeedOcrError::InvalidInput(_)));
        assert_eq!(
            planner.sessions(),
            &["sess-a".to_string(), "sess-b".to_string()]
        );
    }

    #[test]
    fn planner_ambiguous_near_identical_duplicates_use_ocr_fallback() {
        let glyph = pattern_image(
            &[
                "111011101111111",
                "111011101111111",
                "111011101111111",
                "000000000000000",
                "111011101111111",
                "111011101111111",
                "111011101111111",
                "000000000000000",
                "111011101111111",
                "111011101111111",
                "111011101111111",
                "000000000000000",
                "111011101111111",
                "111011101111111",
                "111011101111111",
            ],
            (240, 240, 240),
            (20, 24, 30),
        );
        let desc = NameDescriptor::from_image(&glyph).unwrap();
        let make_planner = || {
            let mut planner = KillfeedOcrPlanner::new(planner_config()).unwrap();
            for (idx, id) in ["c001", "c002"].iter().enumerate() {
                planner
                    .seed_cluster(
                        "sess",
                        SeedClusterInput {
                            old_cluster_id: id.to_string(),
                            descriptor: desc.clone(),
                            representative_strip_id: Some(format!("prior-{id}")),
                            representative_raw: None,
                            roles_seen: vec![NameRole::Killer],
                            ocr_payload: None,
                            prior_size: Some(1),
                            centroid_patch: None,
                            member_strip_ids: Vec::new(),
                            first_seen_timestamp_ms: Some(idx as u64 + 1),
                        },
                    )
                    .unwrap();
            }
            planner
        };
        let row = strip_row_builder(
            "sess",
            "q1",
            "f1",
            10,
            RoleBoxes {
                killer: Some(RoleBox::new(PixelRect::new(0, 0, 15, 15))),
                assister: None,
                assisters: Vec::new(),
                victim: None,
            },
        );
        let mut planner = make_planner();
        let records = planner.plan_row(&glyph, &row).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].name_cache_status, NameCacheStatus::Ambiguous);
        assert_eq!(records[0].cluster_id, None);
        assert_eq!(records[0].ocr_disposition, OcrDisposition::Pending);
        assert!(records[0].top_cluster_candidates.len() >= 2);

        // Ambiguous strip is folded into the normal OCR pending batch as a
        // standalone task (no cluster assignment, no cache merging).
        let tasks = planner.pending_ocr_tasks();
        assert_eq!(tasks.len(), 1);
        let task = tasks[0].clone();
        assert_eq!(task.cluster_id, None);
        assert_eq!(task.strip_id, "q1:killer");
        assert_eq!(task.task_id, "sess:ambiguous:q1:killer");
        let raw = planner.raw_records().unwrap();
        assert_eq!(raw[0].ocr_status, OcrStatus::NoOcr);
        assert_eq!(raw[0].raw_text, None);
        assert_eq!(raw[0].ocr.cluster_id, None);
        assert!(raw[0].warnings.contains(&"ocr_status:no_ocr".to_string()));
        let summary = planner.summary().unwrap();
        assert_eq!(summary.name_cache_ambiguous, 1);
        assert_eq!(summary.ocr_skips, 0);
        assert_eq!(summary.ocr_calls, 0);
        assert_eq!(summary.pending_strips, 1);
        assert_eq!(summary.ocr_tasks_total, 1);
        assert!(summary.counts_sum_to_strips);

        // OCR result is stored on the strip, not attached to either cluster.
        let entry = planner
            .apply_ocr_result(
                &task,
                &[OcrCandidate {
                    text: "SimilarName".to_string(),
                    confidence: Some(0.9),
                    bbox: None,
                }],
                None,
                &BTreeMap::new(),
            )
            .unwrap()
            .unwrap();
        let strips = planner.strip_records();
        assert_eq!(strips[0].ocr_disposition, OcrDisposition::OcrCalled);
        assert_eq!(strips[0].ocr_source, Some(OcrSource::OcrCall));
        assert_eq!(strips[0].cluster_id, None);
        let raw = planner.raw_records().unwrap();
        assert_eq!(raw[0].ocr_status, OcrStatus::Ok);
        assert_eq!(raw[0].raw_text.as_deref(), Some("SimilarName"));
        assert_eq!(raw[0].ocr.cluster_id, None);
        assert_eq!(raw[0].ocr.disposition, OcrDisposition::OcrCalled);
        let summary = planner.summary().unwrap();
        assert_eq!(summary.ocr_calls, 1);
        assert_eq!(summary.pending_strips, 0);
        assert!(summary.counts_sum_to_strips);
        let clusters = planner.cluster_records("sess").unwrap();
        assert_eq!(clusters.len(), 2);
        assert!(clusters.iter().all(|c| c.size == 1));

        // Replay with the same content-addressed raw cache payload reuses OCR
        // for the standalone ambiguous strip (still no cluster assignment).
        let mut replay = make_planner();
        replay.plan_row(&glyph, &row).unwrap();
        let task2 = replay.pending_ocr_tasks().pop().unwrap();
        assert_eq!(task2.cluster_id, None);
        let mut cache = BTreeMap::new();
        cache.insert(entry.cache_key(), entry.payload.clone());
        let batch_plan = replay.resolve_pending_with_raw_cache(&cache).unwrap();
        assert_eq!(batch_plan.raw_cache_hits.len(), 1);
        assert!(batch_plan.tasks.is_empty());
        let strips2 = replay.strip_records();
        assert_eq!(strips2[0].ocr_disposition, OcrDisposition::ReusedRawCache);
        assert_eq!(strips2[0].ocr_source, Some(OcrSource::RawOcrCache));
        assert_eq!(strips2[0].cluster_id, None);
        let raw2 = replay.raw_records().unwrap();
        assert_eq!(raw2[0].ocr_status, OcrStatus::Ok);
        assert_eq!(raw2[0].raw_text.as_deref(), Some("SimilarName"));
        assert_eq!(raw2[0].ocr.cluster_id, None);
        let summary2 = replay.summary().unwrap();
        assert_eq!(summary2.raw_cache_hits_this_run, 1);
        assert_eq!(summary2.ocr_calls, 0);
        assert_eq!(summary2.pending_strips, 0);
        assert!(summary2.counts_sum_to_strips);
        assert_eq!(replay.cluster_records("sess").unwrap().len(), 2);
    }

    #[test]
    fn planner_low_quality_blank_and_empty_crop_skip_ocr() {
        let mut planner = KillfeedOcrPlanner::new(planner_config()).unwrap();
        // Uniform blank image -> descriptor empty/zero mass.
        let blank = NameImage::rgb(30, 20, vec![20u8; 30 * 20 * 3]).unwrap();
        let row = strip_row_builder(
            "sess",
            "blank",
            "f1",
            1,
            RoleBoxes {
                killer: Some(RoleBox::new(PixelRect::new(2, 2, 20, 14))),
                assister: None,
                assisters: Vec::new(),
                victim: None,
            },
        );
        let recs = planner.plan_row(&blank, &row).unwrap();
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].name_cache_status, NameCacheStatus::LowQualitySkip);
        assert_eq!(recs[0].ocr_disposition, OcrDisposition::SkippedLowQuality);
        assert!(recs[0].low_quality);
        assert!(recs[0]
            .low_quality_reasons
            .contains(&"low_foreground_mass".to_string()));
        assert_eq!(planner.pending_ocr_tasks().len(), 0);

        // Out-of-bounds role box -> low-quality empty-crop record, row survives.
        let row_oob = strip_row_builder(
            "sess",
            "oob",
            "f2",
            2,
            RoleBoxes {
                killer: Some(RoleBox::new(PixelRect::new(100, 100, 10, 10))),
                assister: None,
                assisters: Vec::new(),
                victim: None,
            },
        );
        let recs_oob = planner.plan_row(&blank, &row_oob).unwrap();
        assert_eq!(recs_oob.len(), 1);
        assert_eq!(
            recs_oob[0].name_cache_status,
            NameCacheStatus::LowQualitySkip
        );
        assert_eq!(recs_oob[0].low_quality_reasons, vec!["empty_crop_box"]);
        assert_eq!(recs_oob[0].crop_box, None);
        let raw = planner.raw_records().unwrap();
        assert_eq!(raw.len(), 2);
        assert!(raw
            .iter()
            .all(|r| r.ocr_status == OcrStatus::SkippedLowQuality));
        let summary = planner.summary().unwrap();
        assert_eq!(summary.low_quality_skips, 2);
        assert_eq!(summary.ocr_skips, 2);
        assert_eq!(summary.ocr_eligible_strips, 0);
        assert_eq!(summary.representative_reduction_ratio, None);
    }

    #[test]
    fn planner_raw_cache_hits_batching_order_and_seeding_refresh() {
        let mut planner = KillfeedOcrPlanner::new(planner_config()).unwrap();
        let (img, row) = row_with_three("sess", "r1", "f1", 1);
        planner.plan_row(&img, &row).unwrap();
        let tasks = planner.pending_ocr_tasks();
        assert_eq!(tasks.len(), 3);
        // Build cache hit for killer only, from a valid entry.
        let raw = json!({"results": [{"text": "Alder7", "confidence": 0.95}], "impl": "fake"});
        let task0 = &tasks[0];
        let payload0 = build_ocr_payload(
            &parse_probe_ocr_results(&raw).unwrap(),
            None,
            &extract_probe_meta(&raw),
            &planner
                .config()
                .payload_config(&planner.ocr_cache_key().key),
        )
        .unwrap();
        let mut cache = BTreeMap::new();
        cache.insert(task0.raw_cache_key.clone(), payload0);
        let plan = planner.resolve_pending_with_raw_cache(&cache).unwrap();
        assert_eq!(plan.raw_cache_hits.len(), 1);
        assert_eq!(plan.raw_cache_hits[0].strip_id, "r1:killer");
        // Remaining 2 misses grouped by bucket and deterministic order.
        let flattened: Vec<&OcrTaskRecord> =
            plan.batches.iter().flat_map(|b| b.tasks.iter()).collect();
        assert_eq!(plan.tasks.len(), 2);
        assert_eq!(flattened.len(), 2);
        assert!(plan
            .batches
            .windows(2)
            .all(|w| w[0].width_bucket < w[1].width_bucket));
        assert!(plan.batches.iter().all(|b| b.tasks.windows(2).all(|w| {
            (
                w[0].normalized_digest.as_str(),
                w[0].session_id.as_str(),
                w[0].strip_id.as_str(),
            ) <= (
                w[1].normalized_digest.as_str(),
                w[1].session_id.as_str(),
                w[1].strip_id.as_str(),
            )
        })));
        // Hit strip disposition is reused raw cache.
        let strips = planner.strip_records();
        assert_eq!(strips[0].ocr_disposition, OcrDisposition::ReusedRawCache);
        assert_eq!(strips[0].ocr_source, Some(OcrSource::RawOcrCache));
        assert_eq!(strips[1].ocr_disposition, OcrDisposition::Pending);
        // Apply backend result for first miss; cache entry returned.
        let miss_task = &plan.tasks[0];
        let results = vec![OcrCandidate {
            text: "Brisk".to_string(),
            confidence: Some(0.9),
            bbox: None,
        }];
        let entry = planner
            .apply_ocr_result(miss_task, &results, None, &BTreeMap::new())
            .unwrap()
            .unwrap();
        assert_eq!(entry.payload.raw_text.as_deref(), Some("Brisk"));
        // Sealed entry parses/validates and rejects wrong key.
        let value = serde_json::to_value(&entry).unwrap();
        let parsed = parse_raw_ocr_cache_entry(&value).unwrap();
        assert_eq!(parsed, entry);
        let wrong_key = RawOcrCacheKey {
            ocr_key: "wrong".to_string(),
            normalized_digest: entry.normalized_digest.clone(),
        };
        assert!(parsed.validate_for(&wrong_key).is_err());
        // Error result returns None and marks payload error.
        let remaining = planner.pending_ocr_tasks();
        assert_eq!(remaining.len(), 1);
        let none = planner
            .apply_ocr_result(&remaining[0], &[], Some("probe_timeout"), &BTreeMap::new())
            .unwrap();
        assert!(none.is_none());
        let summary = planner.summary().unwrap();
        assert_eq!(summary.ocr_calls, 2);
        assert_eq!(summary.ocr_errors, 1);
        assert_eq!(summary.raw_cache_hits_this_run, 1);
        assert_eq!(summary.ocr_reused_raw_cache, 1);
        assert_eq!(summary.pending_strips, 0);
        assert!(summary.counts_sum_to_strips);
        let raw_records = planner.raw_records().unwrap();
        let error_rec = raw_records
            .iter()
            .find(|r| r.strip_id == remaining[0].strip_id)
            .unwrap();
        assert_eq!(error_rec.ocr_status, OcrStatus::Error);
        assert_eq!(error_rec.error.as_deref(), Some("probe_timeout"));
    }

    #[test]
    fn seeded_prior_name_cache_reuses_ocr_and_missing_ocr_refreshes() {
        let mut planner = KillfeedOcrPlanner::new(planner_config()).unwrap();
        // Build descriptor from a real strip image.
        let img = pattern_image(
            &[
                "111110000111111",
                "100010000100001",
                "100010000100001",
                "111110000111111",
                "100000000100000",
                "100000000100000",
                "100000000100000",
            ],
            (240, 240, 240),
            (20, 24, 30),
        );
        let desc = NameDescriptor::from_image(&img).unwrap();
        let payload = build_ocr_payload(
            &[OcrCandidate {
                text: "Seeded".to_string(),
                confidence: Some(0.9),
                bbox: None,
            }],
            None,
            &BTreeMap::new(),
            &planner
                .config()
                .payload_config(&planner.ocr_cache_key().key),
        )
        .unwrap();
        planner
            .seed_cluster(
                "sess",
                SeedClusterInput {
                    old_cluster_id: "c001".to_string(),
                    descriptor: desc,
                    representative_strip_id: Some("prior-rep".to_string()),
                    representative_raw: None,
                    roles_seen: vec![NameRole::Killer],
                    ocr_payload: Some(payload),
                    prior_size: Some(2),
                    centroid_patch: None,
                    member_strip_ids: Vec::new(),
                    first_seen_timestamp_ms: Some(1),
                },
            )
            .unwrap();
        let row = strip_row_builder(
            "sess",
            "r1",
            "f1",
            5,
            RoleBoxes {
                killer: Some(RoleBox::new(PixelRect::new(0, 0, 15, 7))),
                assister: None,
                assisters: Vec::new(),
                victim: None,
            },
        );
        // Crop matches descriptor region? The source image is exactly 15x7,
        // role box pads to whole image (clipped), so descriptor matches seed.
        let recs = planner.plan_row(&img, &row).unwrap();
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].name_cache_status, NameCacheStatus::Hit);
        assert_eq!(recs[0].ocr_disposition, OcrDisposition::ReusedNameCache);
        assert_eq!(
            recs[0].reused_from_representative_strip_id.as_deref(),
            Some("prior-rep")
        );
        assert_eq!(planner.pending_ocr_tasks().len(), 0);
        let raw = planner.raw_records().unwrap();
        assert_eq!(raw[0].raw_text.as_deref(), Some("Seeded"));
        assert_eq!(raw[0].ocr.source, Some(OcrSource::NameCacheHit));
        assert_eq!(planner.summary().unwrap().ocr_calls, 0);
    }

    #[test]
    fn ocr_payload_parser_preserves_candidates_and_malformed_errors() {
        let raw = json!({
            "results": [
                {"text": "Alder7", "confidence": 0.91, "bbox": {"x": 10, "y": 17, "w": 30, "h": 10}},
                {"text": "Brisk", "confidence": 0.86, "bbox": {"x": 2, "y": 1, "w": 30, "h": 10}},
                {"text": "K3str\u{0435}l7", "confidence": 0.20, "bbox": {"x": 50, "y": 0, "w": 30, "h": 10}}
            ]
        });
        let results = parse_probe_ocr_results(&raw).unwrap();
        assert_eq!(results.len(), 3);
        assert_eq!(results[2].text, "K3str\u{0435}l7");
        let cfg = OcrPayloadConfig {
            ocr_key: "medium-mock-test".to_string(),
            tier: "medium".to_string(),
            backend: "mock".to_string(),
            model: "PP-OCRv6_medium_rec".to_string(),
            low_conf_threshold: 0.5,
            candidate_margin: 0.10,
        };
        let payload = build_ocr_payload(&results, None, &extract_probe_meta(&raw), &cfg).unwrap();
        // Reading order by y bucket (1/8 -> same bucket 0 for y=0/1? y=1 ->0,
        // y=17 -> round(17/8)=2; so Brisk first then Alder7 etc).
        assert_eq!(
            payload.raw_text.as_deref(),
            Some("Brisk K3str\u{0435}l7 Alder7")
        );
        assert_eq!(payload.confidence, Some(0.91));
        assert_eq!(payload.results, results);
        // Top candidates sorted confidence descending, verbatim text.
        assert_eq!(payload.top_candidates[0].text, "Alder7");
        assert_eq!(payload.top_candidates[1].text, "Brisk");
        assert_eq!(payload.top_candidates[2].text, "K3str\u{0435}l7");
        assert!(payload.text_flags.contains(&"cyrillic".to_string()));
        assert!(payload.text_flags.contains(&"l33t_digits".to_string()));
        assert!(payload
            .warnings
            .contains(&"multiple_candidate_texts".to_string()));
        assert!(payload
            .warnings
            .contains(&"close_candidate_confidences".to_string()));
        // Low-confidence warning uses the max confidence (0.91 here, so none).
        assert!(!payload.warnings.contains(&"low_confidence".to_string()));
        let low_payload = build_ocr_payload(
            &[OcrCandidate {
                text: "Low".to_string(),
                confidence: Some(0.2),
                bbox: None,
            }],
            None,
            &BTreeMap::new(),
            &cfg,
        )
        .unwrap();
        assert!(low_payload.warnings.contains(&"low_confidence".to_string()));

        // Flags direct checks.
        assert_eq!(
            text_preservation_flags(Some("Alder\u{FFFD}7")),
            vec![
                "cid_or_replacement_char".to_string(),
                "non_ascii_unicode".to_string(),
                "l33t_digits".to_string()
            ]
        );
        assert_eq!(
            text_preservation_flags(Some("Il0O")),
            vec![
                "l33t_digits".to_string(),
                "visual_confusable_sequence".to_string()
            ]
        );
        assert!(text_preservation_flags(None).is_empty());

        // Empty results -> raw_text None, warnings.
        let empty = build_ocr_payload(&[], None, &BTreeMap::new(), &cfg).unwrap();
        assert_eq!(empty.raw_text, None);
        assert!(empty.warnings.contains(&"no_ocr_results".to_string()));
        // Error payload.
        let err = build_ocr_payload(&[], Some("boom"), &BTreeMap::new(), &cfg).unwrap();
        assert_eq!(err.error.as_deref(), Some("boom"));
        assert!(err.warnings.contains(&"ocr_error:boom".to_string()));
        // Malformed shapes rejected.
        assert!(parse_probe_ocr_results(&json!({})).is_err());
        assert!(parse_probe_ocr_results(&json!({"results": "nope"})).is_err());
        assert!(parse_probe_ocr_results(&json!({"results": [{"confidence": 0.5}]})).is_err());
        assert!(parse_probe_ocr_results(&json!({"results": ["x"]})).is_err());
        assert!(parse_probe_ocr_results(&json!({
            "results": [{"text": "x", "bbox": {"x": 1}}]
        }))
        .is_err());
        // Text field exact preservation, including empty string.
        let single_empty = build_ocr_payload(
            &[OcrCandidate {
                text: "".to_string(),
                confidence: None,
                bbox: None,
            }],
            None,
            &BTreeMap::new(),
            &cfg,
        )
        .unwrap();
        assert_eq!(single_empty.raw_text.as_deref(), Some(""));
        assert!(single_empty
            .warnings
            .contains(&"empty_raw_text".to_string()));
    }

    #[test]
    fn raw_cache_entry_parser_validates_schema_and_digest() {
        let mut cfg = planner_config();
        cfg.ocr = OcrKeyConfig {
            normalization: NormalizationKeySpec::from_strip_config(&cfg.strip),
            ..OcrKeyConfig::default_for_tier("medium", "mock")
        };
        let mut planner = KillfeedOcrPlanner::new(cfg).unwrap();
        let img = pattern_image(
            &[
                "1110111", "1110111", "0000000", "1110111", "1110111", "0000000", "1110111",
            ],
            (240, 240, 240),
            (20, 24, 30),
        );
        let row = strip_row_builder(
            "s",
            "r",
            "f",
            1,
            RoleBoxes {
                killer: Some(RoleBox::new(PixelRect::new(0, 0, 7, 7))),
                assister: None,
                assisters: Vec::new(),
                victim: None,
            },
        );
        planner.plan_row(&img, &row).unwrap();
        let task = planner.pending_ocr_tasks().pop().unwrap();
        let entry = planner
            .apply_ocr_result(
                &task,
                &[OcrCandidate {
                    text: "ok".to_string(),
                    confidence: Some(0.9),
                    bbox: None,
                }],
                None,
                &BTreeMap::new(),
            )
            .unwrap()
            .unwrap();
        let mut value = serde_json::to_value(&entry).unwrap();
        assert_eq!(parse_raw_ocr_cache_entry(&value).unwrap(), entry);
        // Wrong schema rejected.
        value["schema"] = json!("wrong");
        assert!(parse_raw_ocr_cache_entry(&value).is_err());
        let mut value = serde_json::to_value(&entry).unwrap();
        value["normalizedDigest"] = json!("0".repeat(64));
        assert!(parse_raw_ocr_cache_entry(&value).is_err());
        let mut value = serde_json::to_value(&entry).unwrap();
        value["payload"]["ocrKey"] = json!("other");
        assert!(parse_raw_ocr_cache_entry(&value).is_err());
    }

    #[test]
    fn malformed_inputs_and_config_validation() {
        assert!(StripNormalizationConfig {
            ocr_height: 0,
            ..StripNormalizationConfig::default()
        }
        .validate()
        .is_err());
        assert!(StripNormalizationConfig {
            width_buckets: vec![],
            ..StripNormalizationConfig::default()
        }
        .validate()
        .is_err());
        assert!(StripNormalizationConfig {
            width_buckets: vec![64, 32],
            ..StripNormalizationConfig::default()
        }
        .validate()
        .is_err());
        let mut cfg = planner_config();
        cfg.min_foreground_mass = -1.0;
        assert!(KillfeedOcrPlanner::new(cfg).is_err());
        let mut cfg = planner_config();
        cfg.low_conf_threshold = 2.0;
        assert!(KillfeedOcrPlanner::new(cfg).is_err());
        // Invalid source image pixel count.
        assert!(NameImage::rgb(2, 2, vec![0; 5]).is_err());
        // Row validation: empty session/row/no boxes.
        let mut row = strip_row_builder(
            "s",
            "r",
            "f",
            1,
            RoleBoxes {
                killer: Some(RoleBox::new(PixelRect::new(0, 0, 4, 4))),
                assister: None,
                assisters: Vec::new(),
                victim: None,
            },
        );
        row.session_id = String::new();
        assert!(row.validate().is_err());
        let mut row2 = strip_row_builder("s", "r", "f", 1, RoleBoxes::default());
        assert!(row2.validate().is_err());
        row2.role_boxes.killer = Some(RoleBox::new(PixelRect::new(0, 0, 0, 4)));
        assert!(row2.validate().is_err());
        // Name cluster config invalid thresholds propagates.
        let mut invalid = planner_config();
        invalid.cluster.new_threshold = 0.9;
        invalid.cluster.match_threshold = 0.5;
        assert!(KillfeedOcrPlanner::new(invalid).is_err());
        // Wrong seeded OCR key rejected.
        let mut planner = KillfeedOcrPlanner::new(planner_config()).unwrap();
        let glyph = pattern_image(&["111", "010", "111"], (240, 240, 240), (20, 24, 30));
        let desc = NameDescriptor::from_image(&glyph).unwrap();
        let bad_payload = RawOcrPayload {
            ocr_key: "wrong-key".to_string(),
            tier: "medium".to_string(),
            backend: "mock".to_string(),
            model: "m".to_string(),
            raw_text: None,
            confidence: None,
            results: vec![],
            top_candidates: vec![],
            text_flags: vec![],
            warnings: vec![],
            error: None,
            raw_meta: BTreeMap::new(),
        };
        let err = planner
            .seed_cluster(
                "s",
                SeedClusterInput {
                    old_cluster_id: "c1".to_string(),
                    descriptor: desc,
                    representative_strip_id: None,
                    representative_raw: None,
                    roles_seen: vec![],
                    ocr_payload: Some(bad_payload),
                    prior_size: None,
                    centroid_patch: None,
                    member_strip_ids: Vec::new(),
                    first_seen_timestamp_ms: None,
                },
            )
            .unwrap_err();
        assert!(matches!(err, KillfeedOcrError::InvalidInput(_)));
    }

    #[test]
    fn batch_plan_task_ordering_is_deterministic_and_bucket_grouped() {
        let mut planner = KillfeedOcrPlanner::new(planner_config()).unwrap();
        // Row with two roles of different glyph widths -> likely different buckets.
        let bg = (20, 24, 30);
        let img = NameImage::rgb_from_fn(200, 32, |x, y| {
            let in_a = (4..16).contains(&x) && (4..24).contains(&y);
            let in_b = (40..160).contains(&x) && (4..24).contains(&y);
            if in_a && (x + y) % 3 != 0 {
                (240, 240, 240)
            } else if in_b && x % 5 != 0 && y % 3 != 0 {
                (220, 120, 120)
            } else {
                bg
            }
        })
        .unwrap();
        let row = strip_row_builder(
            "sess",
            "r",
            "f",
            1,
            RoleBoxes {
                killer: Some(RoleBox::new(PixelRect::new(4, 4, 12, 20))),
                assister: None,
                assisters: Vec::new(),
                victim: Some(RoleBox::new(PixelRect::new(40, 4, 120, 20))),
            },
        );
        let recs = planner.plan_row(&img, &row).unwrap();
        assert_eq!(recs.len(), 2);
        let tasks = planner.pending_ocr_tasks();
        assert_eq!(tasks.len(), 2);
        let buckets = batch_ocr_tasks(&tasks);
        assert!(!buckets.is_empty());
        // Flattening order equals bounded deterministic comparator.
        let a = planner
            .resolve_pending_with_raw_cache(&BTreeMap::new())
            .unwrap();
        let b = planner
            .resolve_pending_with_raw_cache(&BTreeMap::new())
            .unwrap();
        assert_eq!(a, b);
        assert!(a.tasks.windows(2).all(|w| {
            (w[0].width_bucket, w[0].normalized_digest.as_str())
                <= (w[1].width_bucket, w[1].normalized_digest.as_str())
        }));
    }
    #[test]
    fn seeded_cluster_missing_ocr_refreshes_via_first_matched_strip() {
        let mut planner = KillfeedOcrPlanner::new(planner_config()).unwrap();
        let img = pattern_image(
            &[
                "111101111011110",
                "100001000010000",
                "111101111011110",
                "000001000010000",
                "111101111011110",
            ],
            (240, 240, 240),
            (20, 24, 30),
        );
        let desc = NameDescriptor::from_image(&img).unwrap();
        // Seed with descriptor but NO OCR payload for this key (e.g. tier switch).
        let cid = planner
            .seed_cluster(
                "sess",
                SeedClusterInput {
                    old_cluster_id: "c001".to_string(),
                    descriptor: desc,
                    representative_strip_id: Some("prior-rep".to_string()),
                    representative_raw: None,
                    roles_seen: vec![NameRole::Victim],
                    ocr_payload: None,
                    prior_size: Some(3),
                    centroid_patch: None,
                    member_strip_ids: Vec::new(),
                    first_seen_timestamp_ms: Some(1),
                },
            )
            .unwrap();
        assert_eq!(planner.seeded_prior_size("sess", &cid), Some(3));
        let row = strip_row_builder(
            "sess",
            "r1",
            "f1",
            10,
            RoleBoxes {
                killer: None,
                assister: None,
                assisters: Vec::new(),
                victim: Some(RoleBox::new(PixelRect::new(0, 0, 15, 5))),
            },
        );
        let recs = planner.plan_row(&img, &row).unwrap();
        assert_eq!(recs[0].name_cache_status, NameCacheStatus::Hit);
        assert_eq!(recs[0].cluster_id.as_deref(), Some(cid.as_str()));
        assert_eq!(recs[0].ocr_disposition, OcrDisposition::Pending);
        let tasks = planner.pending_ocr_tasks();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].strip_id, "r1:victim");
        let entry = planner
            .apply_ocr_result(
                &tasks[0],
                &[OcrCandidate {
                    text: "Refreshed".to_string(),
                    confidence: Some(0.88),
                    bbox: None,
                }],
                None,
                &BTreeMap::new(),
            )
            .unwrap()
            .unwrap();
        assert_eq!(entry.payload.raw_text.as_deref(), Some("Refreshed"));
        let strips = planner.strip_records();
        // Geometry name-cache hit, but representative OCR refresh was called.
        assert_eq!(strips[0].name_cache_status, NameCacheStatus::Hit);
        assert_eq!(strips[0].ocr_disposition, OcrDisposition::OcrCalled);
        let summary = planner.summary().unwrap();
        assert_eq!(summary.name_cache_hit_ocr_refresh, 1);
        assert_eq!(summary.ocr_calls, 1);
        let raw = planner.raw_records().unwrap();
        assert_eq!(raw[0].ocr_status, OcrStatus::Ok);
        assert_eq!(raw[0].raw_text.as_deref(), Some("Refreshed"));
        assert_eq!(raw[0].ocr.source, Some(OcrSource::OcrCall));
    }

    #[test]
    fn gray_source_normalizes_to_rgb_and_luminance() {
        let gray =
            NameImage::gray_from_fn(8, 4, |x, y| if (x + y) % 2 == 0 { 220 } else { 20 }).unwrap();
        let cfg = StripNormalizationConfig::default();
        let norm = normalize_name_strip(&gray, &cfg).unwrap();
        assert_eq!(norm.info.source_width, 8);
        assert_eq!(norm.info.source_height, 4);
        // target_w = round(8*48/4) = 96 -> bucket 96.
        assert_eq!(norm.info.content_width, 96);
        assert_eq!(norm.info.width_bucket, 96);
        assert_eq!(norm.image.format, PixelFormat::Rgb8);
        assert_eq!(norm.luminance.len(), 96 * 48);
        // R=G=B for grayscale-origin expansion (at least inside content area).
        let left = norm.image.pixels[0];
        assert_eq!(left, norm.image.pixels[1]);
        assert_eq!(left, norm.image.pixels[2]);
        let lum_img = norm.luminance_image().unwrap();
        assert_eq!(lum_img.format, PixelFormat::Gray8);
        assert_eq!(lum_img.width, 96);
        assert_eq!(lum_img.height, 48);
    }

    #[test]
    fn payload_zero_confidence_sorts_above_missing_confidence() {
        let cfg = OcrPayloadConfig {
            ocr_key: "k".to_string(),
            tier: "medium".to_string(),
            backend: "mock".to_string(),
            model: "m".to_string(),
            low_conf_threshold: 0.5,
            candidate_margin: 0.1,
        };
        let results = vec![
            OcrCandidate {
                text: "NoConf".to_string(),
                confidence: None,
                bbox: None,
            },
            OcrCandidate {
                text: "Zero".to_string(),
                confidence: Some(0.0),
                bbox: None,
            },
            OcrCandidate {
                text: "High".to_string(),
                confidence: Some(0.9),
                bbox: None,
            },
        ];
        let payload = build_ocr_payload(&results, None, &BTreeMap::new(), &cfg).unwrap();
        assert_eq!(
            payload
                .top_candidates
                .iter()
                .map(|c| c.text.as_str())
                .collect::<Vec<_>>(),
            vec!["High", "Zero", "NoConf"]
        );
        // Results order preserved exactly; raw text joins in original order.
        assert_eq!(
            payload
                .results
                .iter()
                .map(|c| c.text.as_str())
                .collect::<Vec<_>>(),
            vec!["NoConf", "Zero", "High"]
        );
        assert_eq!(payload.raw_text.as_deref(), Some("NoConf Zero High"));
    }

    #[test]
    fn probe_tokens_fallback_and_meta_selection() {
        let raw = json!({
            "tokens": [{"text": "Alder7", "confidence": 0.9}],
            "impl": "fake",
            "total_elapsed_ms": 12.0,
            "proc_stats_after": {"peak_rss_kb": 123, "threads": 2},
            "unknown_extra": 99
        });
        let results = parse_probe_ocr_results(&raw).unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].text, "Alder7");
        let meta = extract_probe_meta(&raw);
        assert_eq!(meta.get("impl"), Some(&json!("fake")));
        assert_eq!(meta.get("total_elapsed_ms"), Some(&json!(12.0)));
        assert!(!meta.contains_key("proc_stats_after"));
        assert!(!meta.contains_key("unknown_extra"));
    }

    #[test]
    fn raw_cache_wrong_key_payload_rejected_and_normalized_accessor_available() {
        let mut planner = KillfeedOcrPlanner::new(planner_config()).unwrap();
        let img = pattern_image(
            &[
                "1110111", "1110111", "0000000", "1110111", "1110111", "0000000", "1110111",
            ],
            (240, 240, 240),
            (20, 24, 30),
        );
        let row = strip_row_builder(
            "s",
            "r",
            "f",
            1,
            RoleBoxes {
                killer: Some(RoleBox::new(PixelRect::new(0, 0, 7, 7))),
                assister: None,
                assisters: Vec::new(),
                victim: None,
            },
        );
        planner.plan_row(&img, &row).unwrap();
        let normalized = planner
            .normalized_strip("r:killer")
            .expect("normalized strip");
        assert_eq!(normalized.image.width, normalized.info.width);
        assert_eq!(
            normalized.luminance.len(),
            normalized.info.width as usize * normalized.info.height as usize
        );
        let task = planner.pending_ocr_tasks().pop().unwrap();
        let mut cache = BTreeMap::new();
        let bad_payload = RawOcrPayload {
            ocr_key: "other-key".to_string(),
            tier: "medium".to_string(),
            backend: "mock".to_string(),
            model: "m".to_string(),
            raw_text: Some("Nope".to_string()),
            confidence: Some(0.9),
            results: vec![],
            top_candidates: vec![],
            text_flags: vec![],
            warnings: vec![],
            error: None,
            raw_meta: BTreeMap::new(),
        };
        cache.insert(task.raw_cache_key.clone(), bad_payload);
        let err = planner.resolve_pending_with_raw_cache(&cache).unwrap_err();
        assert!(matches!(err, KillfeedOcrError::InvalidOcrResponse(_)));
        // Stale/wrong task digest rejected by apply_ocr_result.
        let mut bad_task = task.clone();
        bad_task.normalized_digest = "0".repeat(64);
        let err = planner
            .apply_ocr_result(
                &bad_task,
                &[OcrCandidate {
                    text: "x".to_string(),
                    confidence: Some(0.9),
                    bbox: None,
                }],
                None,
                &BTreeMap::new(),
            )
            .unwrap_err();
        assert!(matches!(err, KillfeedOcrError::InvalidInput(_)));
    }
    #[test]
    fn descriptor_digest_matches_python_empty_patch_fixture() {
        let img = NameImage::rgb(10, 5, [12u8, 34, 56].repeat(50)).unwrap();
        let desc = NameDescriptor::from_image(&img).unwrap();
        assert!(desc.meta.empty);
        assert_eq!(
            descriptor_digest(&desc).unwrap(),
            "5f70bf18a086007016e948b04aed3b82103a36bea41755b6cddfaf10ace3c6ef"
        );
    }

    #[test]
    fn raw_cache_entry_accepts_python_wrapper_extra_fields() {
        let mut cfg = planner_config();
        cfg.ocr = OcrKeyConfig {
            normalization: NormalizationKeySpec::from_strip_config(&cfg.strip),
            ..OcrKeyConfig::default_for_tier("medium", "mock")
        };
        let mut planner = KillfeedOcrPlanner::new(cfg).unwrap();
        let img = pattern_image(
            &[
                "1110111", "1110111", "0000000", "1110111", "1110111", "0000000", "1110111",
            ],
            (240, 240, 240),
            (20, 24, 30),
        );
        let row = strip_row_builder(
            "s",
            "r",
            "f",
            1,
            RoleBoxes {
                killer: Some(RoleBox::new(PixelRect::new(0, 0, 7, 7))),
                assister: None,
                assisters: Vec::new(),
                victim: Some(RoleBox::new(PixelRect::new(0, 0, 7, 7))),
            },
        );
        // Duplicate same glyph per role -> second strip hits cluster; one task.
        planner.plan_row(&img, &row).unwrap();
        let task = planner.pending_ocr_tasks().pop().unwrap();
        let entry = planner
            .apply_ocr_result(
                &task,
                &[OcrCandidate {
                    text: "ok".to_string(),
                    confidence: Some(0.9),
                    bbox: None,
                }],
                None,
                &BTreeMap::new(),
            )
            .unwrap()
            .unwrap();
        let mut value = serde_json::to_value(&entry).unwrap();
        value["tool"] = json!("crates/engine/scripts/vision/killfeed_ocr_eval.py");
        value["backendRaw"] = json!({"results": []});
        value["backendRawPath"] = json!("raw/medium-mock-x/y.probe.json");
        value["normalized"]["path"] = json!("normalized/abc.png");
        let parsed = parse_raw_ocr_cache_entry(&value).unwrap();
        assert_eq!(parsed, entry);
    }

    #[test]
    fn planner_supports_multiple_assisters_with_distinct_slots_and_keys() {
        let bg = (20, 24, 30);
        let img = NameImage::rgb_from_fn(160, 32, |x, y| {
            let in_box = |x0: u32, x1: u32| (x0..x1).contains(&x) && (6..26).contains(&y);
            let on1 = |gx: u32, gy: u32| (gx / 2 + gy / 2).is_multiple_of(2) || gx == gy;
            let on2 = |gx: u32, gy: u32| {
                ((gy / 3).is_multiple_of(2) && !gx.is_multiple_of(4)) || gx == gy / 2
            };
            let on3 = |gx: u32, gy: u32| gx % 4 == 1 || gy % 5 == 2 || (gx * 3 + gy) % 11 < 3;
            let on4 = |gx: u32, gy: u32| (gx / 3 + gy / 3).is_multiple_of(2) || gx == 23 - gy;
            let glyph = (in_box(8, 32) && on1(x - 8, y - 6))
                || (in_box(48, 72) && on2(x - 48, y - 6))
                || (in_box(88, 112) && on3(x - 88, y - 6))
                || (in_box(128, 152) && on4(x - 128, y - 6));
            if glyph {
                (240, 240, 240)
            } else {
                bg
            }
        })
        .unwrap();
        let box1 = RoleBox::new(PixelRect::new(48, 6, 24, 20));
        let box2 = RoleBox::new(PixelRect::new(88, 6, 24, 20));
        let boxes = RoleBoxes {
            killer: Some(RoleBox::new(PixelRect::new(8, 6, 24, 20))),
            assister: Some(box1.clone()),
            assisters: vec![box1, box2],
            victim: Some(RoleBox::new(PixelRect::new(128, 6, 24, 20))),
        };
        let row = strip_row_builder("sess", "r1", "f1", 1234, boxes);
        row.validate().unwrap();
        assert_eq!(row.strip_id_for_slot(RoleSlot::assister(1)), "r1:assister2");

        // Legacy `assister` conflicting with `assisters[0]` is rejected.
        let mut bad = row.clone();
        bad.role_boxes.assister = Some(RoleBox::new(PixelRect::new(0, 0, 4, 4)));
        assert!(bad.validate().is_err());

        // Slot serialization/key contract.
        assert_eq!(RoleSlot::killer().key(), "killer");
        assert_eq!(RoleSlot::assister(0).key(), "assister");
        assert_eq!(RoleSlot::assister(1).key(), "assister2");
        assert_eq!(RoleSlot::victim().key(), "victim");
        assert_eq!(RoleSlot::from_key("assister3"), Some(RoleSlot::assister(2)));
        assert_eq!(RoleSlot::from_key("assister1"), None);
        assert_eq!(RoleSlot::from_key("bogus"), None);
        assert_eq!(
            serde_json::to_string(&RoleSlot::assister(1)).unwrap(),
            "\"assister2\""
        );
        assert_eq!(
            serde_json::from_str::<RoleSlot>("\"assister2\"").unwrap(),
            RoleSlot::assister(1)
        );
        assert!(RoleSlot::assister(1).is_assister());
        assert!(!RoleSlot::killer().is_assister());

        let mut planner = KillfeedOcrPlanner::new(planner_config()).unwrap();
        let recs = planner.plan_row(&img, &row).unwrap();
        assert_eq!(recs.len(), 4);
        assert_eq!(
            recs.iter().map(|r| r.role).collect::<Vec<_>>(),
            vec![
                RoleSlot::killer(),
                RoleSlot::assister(0),
                RoleSlot::assister(1),
                RoleSlot::victim()
            ]
        );
        assert_eq!(
            recs.iter().map(|r| r.role_group).collect::<Vec<_>>(),
            vec![
                NameRole::Killer,
                NameRole::Assister,
                NameRole::Assister,
                NameRole::Victim
            ]
        );
        assert_eq!(
            recs.iter().map(|r| r.assister_index).collect::<Vec<_>>(),
            vec![None, Some(0), Some(1), None]
        );
        assert_eq!(
            recs.iter().map(|r| r.strip_id.as_str()).collect::<Vec<_>>(),
            vec!["r1:killer", "r1:assister", "r1:assister2", "r1:victim"]
        );
        assert!(
            recs.iter()
                .all(|r| r.name_cache_status == NameCacheStatus::Miss),
            "{:?}",
            recs.iter()
                .map(|r| (
                    r.role.key(),
                    r.name_cache_status,
                    r.top_score,
                    r.second_score,
                    r.low_quality,
                    r.cluster_id.clone()
                ))
                .collect::<Vec<_>>()
        );
        let cluster_ids: BTreeSet<String> = recs
            .iter()
            .map(|r| r.cluster_id.clone().expect("cluster id"))
            .collect();
        assert_eq!(cluster_ids.len(), 4);
        // Assisters remain distinct from killer and from each other.
        assert_ne!(recs[1].role, recs[0].role);
        assert_ne!(recs[2].role, recs[0].role);
        assert_ne!(recs[1].role, recs[2].role);
        assert_ne!(recs[1].cluster_id, recs[0].cluster_id);
        assert_ne!(recs[2].cluster_id, recs[1].cluster_id);

        let tasks = planner.pending_ocr_tasks();
        assert_eq!(tasks.len(), 4);
        assert_eq!(
            tasks.iter().map(|t| t.role).collect::<Vec<_>>(),
            vec![
                RoleSlot::killer(),
                RoleSlot::assister(0),
                RoleSlot::assister(1),
                RoleSlot::victim()
            ]
        );
        assert_eq!(
            tasks.iter().map(|t| t.role_group).collect::<Vec<_>>(),
            vec![
                NameRole::Killer,
                NameRole::Assister,
                NameRole::Assister,
                NameRole::Victim
            ]
        );
        assert_eq!(
            tasks.iter().map(|t| t.assister_index).collect::<Vec<_>>(),
            vec![None, Some(0), Some(1), None]
        );
        assert_eq!(
            tasks
                .iter()
                .map(|t| t.strip_id.as_str())
                .collect::<Vec<_>>(),
            vec!["r1:killer", "r1:assister", "r1:assister2", "r1:victim"]
        );
        let raw = planner.raw_records().unwrap();
        assert_eq!(raw.len(), 4);
        assert_eq!(
            raw.iter().map(|r| r.role).collect::<Vec<_>>(),
            vec![
                RoleSlot::killer(),
                RoleSlot::assister(0),
                RoleSlot::assister(1),
                RoleSlot::victim()
            ]
        );
    }

    #[test]
    fn planner_seed_exact_centroid_and_member_ids_replays_without_drift() {
        let mut first = KillfeedOcrPlanner::new(planner_config()).unwrap();
        let (img, row1) = row_with_three("sess", "r1", "f1", 1001);
        let (_img2, row2) = row_with_three("sess", "r2", "f2", 2002);
        let (_img3, row3) = row_with_three("sess", "r3", "f3", 3003);
        first.plan_row(&img, &row1).unwrap();
        first.plan_row(&img, &row2).unwrap();
        first.plan_row(&img, &row3).unwrap();
        let first_snapshot = first.cluster_snapshot("sess").unwrap();
        let records = first.cluster_records("sess").unwrap();
        assert_eq!(records.len(), 3);
        assert!(records
            .iter()
            .all(|r| r.size == 3 && r.member_ids.len() == 3));
        assert!(records
            .iter()
            .all(|r| r.centroid_patch.len() == super::super::name_cluster::CANVAS_PIXELS));

        let payload = build_ocr_payload(
            &[OcrCandidate {
                text: "Seeded".to_string(),
                confidence: Some(0.9),
                bbox: None,
            }],
            None,
            &BTreeMap::new(),
            &first.config().payload_config(&first.ocr_cache_key().key),
        )
        .unwrap();
        let mut second = KillfeedOcrPlanner::new(planner_config()).unwrap();
        for record in &records {
            second
                .seed_cluster(
                    "sess",
                    SeedClusterInput {
                        old_cluster_id: record.cluster_id.clone(),
                        descriptor: record.representative_descriptor.clone(),
                        representative_strip_id: Some(record.representative_item_id.clone()),
                        representative_raw: record.representative_raw.clone(),
                        roles_seen: vec![NameRole::Killer],
                        ocr_payload: Some(payload.clone()),
                        prior_size: Some(record.size),
                        centroid_patch: Some(record.centroid_patch.clone()),
                        member_strip_ids: record.member_ids.clone(),
                        first_seen_timestamp_ms: Some(1),
                    },
                )
                .unwrap();
        }
        // Re-plan the exact same rows: no new clusters, no OCR tasks, no
        // double-counted centroids/sizes/members.
        second.plan_row(&img, &row1).unwrap();
        second.plan_row(&img, &row2).unwrap();
        second.plan_row(&img, &row3).unwrap();
        let replayed_records = second.cluster_records("sess").unwrap();
        assert_eq!(replayed_records.len(), records.len());
        for (before, after) in records.iter().zip(replayed_records.iter()) {
            assert_eq!(after.size, before.size);
            assert_eq!(after.member_ids, before.member_ids);
            assert_eq!(after.centroid_patch, before.centroid_patch);
            assert_eq!(after.centroid_signature, before.centroid_signature);
        }
        let summary = second.summary().unwrap();
        assert_eq!(summary.name_cache_misses, 0);
        assert_eq!(summary.ocr_calls, 0);
        assert_eq!(summary.ocr_tasks_total, 0);
        assert_eq!(summary.ocr_reused_name_cache, 9);
        assert_eq!(second.pending_ocr_tasks().len(), 0);
        assert!(summary.counts_sum_to_strips);
        // Snapshot restore preserves the exact first-run state too.
        let restored = NameClusterer::from_snapshot(first_snapshot.clone()).unwrap();
        assert_eq!(restored.snapshot(), first_snapshot);
    }
}
