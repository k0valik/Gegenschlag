//! Versioned unified team + player economy estimate contract.
//!
//! This module defines the scoreboard-like output shape for the unified
//! estimator: one row per player plus a coherent team summary, with bands,
//! confidence/unknown states, provenance, coverage, conflicts and explicit
//! model versions. It is an additive contract and does not replace the legacy
//! estimator DTOs.

use crate::core::economy_estimation::estimates::{
    CategoricalEstimate, EstimateBasis, EstimationUnknown, EvidenceSummary, ModelVersions,
    NumericEstimate,
};
use crate::core::provenance::{Confidence, Source};
use crate::core::rules::Side;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Version of the unified output contract shape.
pub const UNIFIED_CONTRACT_VERSION: &str = "unified-economy-contract-v1";

/// Version of the deterministic baseline assembler/coherence implementation.
pub const UNIFIED_ESTIMATOR_VERSION: &str = "unified-economy-baseline-2025.12.1";

/// Method label emitted by the deterministic baseline assembler.
pub const UNIFIED_BASELINE_METHOD: &str = "deterministic_baseline_assembler";

/// Version of the provisional posture/band policy.
pub const UNIFIED_BAND_POLICY_VERSION: &str = "unified-band-policy-baseline-2025.12.1";

/// Posture band key for "able to buy a meaningful loadout".
pub const POSTURE_COULD_BUY: &str = "could_buy";
/// Posture band key for "can only force/partial buy".
pub const POSTURE_HAS_TO_FORCE: &str = "has_to_force";
/// Posture band key for "cannot buy / likely eco or save".
pub const POSTURE_CANNOT_BUY: &str = "cannot_buy";
/// Posture band key for insufficient/conflicting/ambiguous evidence.
pub const POSTURE_UNKNOWN: &str = "unknown";

/// Stable plain-language posture label for a team or player.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum PostureLabel {
    /// Able to buy a full or half template (provisional capability policy).
    CouldBuy,
    /// Cannot afford/preserve a full/half buy but can force/partial buy.
    HasToForce,
    /// Cannot afford a meaningful buy; eco/save likely.
    CannotBuy,
    /// Unknown, unresolved, conflicting or below confidence threshold.
    Unknown,
}

impl PostureLabel {
    /// Stable lowercase protocol key.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CouldBuy => POSTURE_COULD_BUY,
            Self::HasToForce => POSTURE_HAS_TO_FORCE,
            Self::CannotBuy => POSTURE_CANNOT_BUY,
            Self::Unknown => POSTURE_UNKNOWN,
        }
    }

    /// All labels in deterministic order.
    pub fn all() -> [PostureLabel; 4] {
        [
            Self::CouldBuy,
            Self::HasToForce,
            Self::CannotBuy,
            Self::Unknown,
        ]
    }
}

/// Distribution over plain-language posture bands plus a confidence summary.
///
/// `distribution` always contains all four keys so consumers can render
/// uncertainty; `dominant` falls back to `unknown` and `abstained` becomes
/// true when the posterior/decision is too uncertain under the versioned
/// policy.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PostureBand {
    /// Normalized probability mass per [`PostureLabel`] key.
    #[serde(default)]
    pub distribution: BTreeMap<String, f64>,
    /// Underlying capability distribution over `full`/`half`/`force`/`eco`
    /// tiers (empty when posture is unknown/missing). Kept separate from the
    /// plain-language labels so consumers/diagnostics do not lose detail.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub capability_distribution: BTreeMap<String, f64>,
    /// Dominant label (or `unknown` when abstaining).
    pub dominant: PostureLabel,
    /// Highest label probability (calibrated/interpreted for model version).
    pub confidence: f64,
    /// Whether the policy abstained because the band was too ambiguous/missing.
    pub abstained: bool,
    /// Version of the posture policy used.
    pub policy_version: String,
    /// Metric used to derive capability posture, when any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis_metric: Option<String>,
    /// Transparent policy assumptions/caveats.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assumptions: Vec<String>,
}

/// One scoreboard-like row for a player.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UnifiedPlayerRow {
    /// Optional zero-based team/scoreboard slot hint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<u32>,
    /// Stable identity key when resolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub player_id: Option<String>,
    /// Display name when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Player side.
    pub side: Side,
    /// Whether identity was resolved (not an anonymous/unresolved slot).
    pub identified: bool,
    /// Confidence in identity resolution.
    pub identity_confidence: Confidence,
    /// Numeric bands (`preBuyMoney`, `postBuyMoney`, `spent`, `equipValue`, ...).
    #[serde(default)]
    pub metrics: BTreeMap<String, NumericEstimate>,
    /// Categorical distributions (e.g. `playerBuyTag`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tags: BTreeMap<String, CategoricalEstimate>,
    /// Plain-language posture band for this row.
    pub posture: PostureBand,
    /// Dominant provenance source for the row.
    pub source: Source,
    /// Dominant confidence for the row.
    pub confidence: Confidence,
    /// Dominant estimate basis for the row.
    pub basis: EstimateBasis,
    /// Transparent assumptions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assumptions: Vec<String>,
    /// Explicit unknowns for this row.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknowns: Vec<EstimationUnknown>,
}

/// Team-level summary linked to the same joint/coherence layer as player rows.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UnifiedTeamSummary {
    /// Team side.
    pub side: Side,
    /// Team numeric bands.
    #[serde(default)]
    pub metrics: BTreeMap<String, NumericEstimate>,
    /// Team categorical distributions (e.g. `teamBuyTag`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tags: BTreeMap<String, CategoricalEstimate>,
    /// Team plain-language posture band.
    pub posture: PostureBand,
    /// Dominant provenance source for the team summary.
    pub source: Source,
    /// Dominant confidence for the team summary.
    pub confidence: Confidence,
    /// Dominant estimate basis for the team summary.
    pub basis: EstimateBasis,
    /// Transparent assumptions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assumptions: Vec<String>,
    /// Explicit unknowns for the team summary.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknowns: Vec<EstimationUnknown>,
}

/// Coverage summary for roster, identity and evidence inputs.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UnifiedCoverage {
    /// Configured/assumed team roster size used for unknown-slot accounting.
    pub roster_size: u32,
    /// Number of explicit player rows.
    pub known_players: u32,
    /// Explicit unresolved/unknown roster slots (never merged into a named row).
    pub unknown_slots: u32,
    /// Player rows with resolved identity.
    pub resolved_identity_players: u32,
    /// Player rows with provisional/unresolved identity.
    pub unresolved_identity_players: u32,
    /// Whether a team-level estimate was supplied by an expert.
    pub has_team_estimate: bool,
    /// Whether player-level estimates were supplied by experts.
    pub has_player_estimates: bool,
    /// Evidence source labels observed in the input snapshot/estimates.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence_sources: Vec<String>,
    /// Direct deterministic observation fields applied.
    pub direct_fact_count: u32,
}

/// One recorded coherence/constraint conflict or adjustment.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UnifiedConflict {
    /// Field path (e.g. `team.metrics.postBuyMoney`, `players[0].metrics.spent`).
    pub path: String,
    /// Metric/tag key when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metric: Option<String>,
    /// Stable conflict kind (e.g. `team_player_sum_disjoint`, `clamped_to_cap`).
    pub kind: String,
    /// Human-readable explanation.
    pub message: String,
}

/// Diagnostics, constraints and residual-unknown-slot bands.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UnifiedDiagnostics {
    /// Conflicts/adjustments recorded by the coherence layer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<UnifiedConflict>,
    /// Constraint/coherence operations applied (deterministic descriptions).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub constraints_applied: Vec<String>,
    /// Interval bands held for explicit unknown roster slots (never assigned to a
    /// named player and never computed as a naive point subtraction).
    #[serde(default)]
    pub unknown_slot_metrics: BTreeMap<String, NumericEstimate>,
    /// Legacy expert versions/methods consumed by this assembly.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input_versions: Vec<ModelVersions>,
    /// Free-form diagnostic notes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Model/contract versions attached to a unified estimate.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UnifiedVersions {
    /// Unified output contract version.
    pub contract_version: String,
    /// Unified assembler/estimator implementation version.
    pub estimator_version: String,
    /// Posture/band policy version.
    pub band_policy_version: String,
    /// Active economy ruleset version.
    pub ruleset_version: String,
    /// Active price table version.
    pub price_table_version: String,
    /// Input legacy strategy ids/methods (deduplicated in encounter order).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input_strategy_ids: Vec<String>,
}

/// One unified scoreboard-like team + player economy estimate.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UnifiedEconomyEstimate {
    /// Round number.
    pub round: u32,
    /// Team side estimated.
    pub side: Side,
    /// Phase/moment label (e.g. `freeze_end`).
    pub phase: String,
    /// Team summary.
    pub team: UnifiedTeamSummary,
    /// Scoreboard-like player rows (identified/provisional only; unknown slots
    /// are counted separately, never fabricated as named players).
    #[serde(default)]
    pub players: Vec<UnifiedPlayerRow>,
    /// Explicit unknown/unresolved roster slots.
    pub unknown_slots: u32,
    /// Evidence summary.
    #[serde(default)]
    pub evidence: EvidenceSummary,
    /// Overall assumptions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assumptions: Vec<String>,
    /// Overall explicit unknowns.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknowns: Vec<EstimationUnknown>,
    /// Overall confidence summary.
    pub confidence: Confidence,
    /// Roster/evidence coverage summary.
    pub coverage: UnifiedCoverage,
    /// Model/contract versions.
    pub versions: UnifiedVersions,
    /// Method label.
    pub method: String,
    /// Diagnostics/conflicts/residual unknown-slot bands.
    #[serde(default)]
    pub diagnostics: UnifiedDiagnostics,
}

impl UnifiedEconomyEstimate {
    /// Find a player row by player id or name (case-insensitive).
    pub fn player_row(&self, key_or_name: &str) -> Option<&UnifiedPlayerRow> {
        let normalized = key_or_name.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            return None;
        }
        self.players.iter().find(|row| {
            row.player_id
                .as_deref()
                .map(|value| value.trim().to_ascii_lowercase() == normalized)
                .unwrap_or(false)
                || row
                    .name
                    .as_deref()
                    .map(|value| value.trim().to_ascii_lowercase() == normalized)
                    .unwrap_or(false)
        })
    }
}

/// Configuration for the deterministic baseline assembler.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UnifiedAssemblerConfig {
    /// Assumed standard team roster size for unknown-slot accounting. This is
    /// an explicit assumption (default 5 for competitive 5v5), not ground truth;
    /// short-handed/unsupported rosters remain an open follow-up.
    pub roster_size: u32,
    /// Apply direct GSI/manual freeze-end observations as exact facts.
    pub apply_observation_facts: bool,
    /// Apply the deterministic half-start pre-buy rule to player rows.
    pub apply_half_start_rule: bool,
    /// Include roster/observation rows not covered by expert outputs.
    pub include_observed_roster_rows: bool,
    /// Minimum dominant-band probability before posture abstains to `unknown`.
    pub abstain_threshold: f64,
}

impl Default for UnifiedAssemblerConfig {
    fn default() -> Self {
        Self {
            roster_size: 5,
            apply_observation_facts: true,
            apply_half_start_rule: true,
            include_observed_roster_rows: true,
            abstain_threshold: 0.55,
        }
    }
}
