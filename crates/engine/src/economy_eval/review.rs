//! Compact per-round semantic review records for the unified economy harness.
//!
//! Unlike the aggregate metric report, this view is built for local semantic
//! comparison: one JSONL record per `(demo, round, side, evidence regime)`
//! containing the consolidated team and player estimates side-by-side with
//! demo truth, per-metric deltas/band coverage, short evidence/diagnostic
//! summaries and roster/identity status. A deterministic markdown review pack
//! highlights the highest-severity discrepancies for agents/humans to inspect.
//!
//! Outputs are local-only and explicit-path only (normally under gitignored
//! `eval/`); they may contain raw player names/IDs and must never be committed.
//! This is a semantic inspection aid, not an accuracy truth/calibration claim.

use super::metrics::CORE_METRICS;
use super::model::{GroundTruthDoc, GroundTruthPlayer, GroundTruthRound, GroundTruthTeam};
use super::predictions::{
    find_truth_player_index, normalize_buy_tag, player_truth_metric, reference_posture_label,
    team_truth_metric, truth_player_name_index, EvalPredictionRecord,
};
use super::vision_prepass::VisionPrepassSummary;
use crate::core::calibration::EconomyModel;
use crate::core::economy_estimation::estimates::{
    CategoricalEstimate, EstimateBasis, EstimationUnknown, EvidenceSummary, ModelVersions,
    NumericEstimate, METRIC_EQUIP_VALUE, METRIC_POST_BUY_MONEY, METRIC_PRE_BUY_MONEY,
    METRIC_ROUND_END_CASH, METRIC_SPENT, TAG_PLAYER_BUY, TAG_TEAM_BUY,
};
use crate::core::economy_estimation::unified::contract::{
    PostureBand, UnifiedConflict, UnifiedCoverage, UnifiedEconomyEstimate, UnifiedPlayerRow,
    UnifiedTeamSummary, UnifiedVersions,
};
use crate::core::provenance::{Confidence, Source};
use crate::core::rules::{PriceTable, Side};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

/// Semantic review record schema version.
pub const REVIEW_SCHEMA: &str = "unified-economy-review-v1";
/// Streamed review-record filename inside `--review-out <dir>`.
pub const REVIEW_ROUNDS_FILE: &str = "rounds.jsonl";
/// Deterministic markdown review-pack filename inside `--review-out <dir>`.
pub const REVIEW_MARKDOWN_FILE: &str = "review.md";
/// Default number of top discrepancies detailed in `review.md`.
pub const DEFAULT_REVIEW_TOP: usize = 25;

/// Normalized numeric truth value with optional provenance basis.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReviewTruthValue {
    /// Ground-truth value.
    pub value: f64,
    /// Optional truth-basis flag (e.g. `observed`, `rule_derived`,
    /// `team_totals`, `sum_of_player_truth`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis: Option<String>,
}

/// Compact predicted numeric band/provenance.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReviewBand {
    /// Point estimate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub point: Option<f64>,
    /// Lower band bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low: Option<f64>,
    /// Upper band bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub high: Option<f64>,
    /// Median/50th percentile when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub median: Option<f64>,
    /// Standard deviation when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub std_dev: Option<f64>,
    /// Provenance source for this metric.
    pub source: Source,
    /// Confidence tier for this metric.
    pub confidence: Confidence,
    /// Estimate basis for this metric.
    pub basis: EstimateBasis,
}

/// One truth-vs-estimate numeric comparison (only computed when either side exists).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReviewMetricComparison {
    /// Prediction point minus truth (positive means over-estimated).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta: Option<f64>,
    /// Absolute point error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abs_error: Option<f64>,
    /// Whether the truth value lies inside the predicted band.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub band_covered: Option<bool>,
    /// Predicted band width when bounds exist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub band_width: Option<f64>,
}

/// Compact predicted categorical distribution.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReviewTag {
    /// Most likely class.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub point: Option<String>,
    /// Normalized class probabilities.
    #[serde(default)]
    pub distribution: BTreeMap<String, f64>,
    /// Provenance source.
    pub source: Source,
    /// Confidence tier.
    pub confidence: Confidence,
    /// Estimate basis.
    pub basis: EstimateBasis,
}

/// Compact predicted posture band.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReviewPosture {
    /// Dominant plain-language posture label.
    pub dominant: String,
    /// Highest label probability.
    pub confidence: f64,
    /// Whether the estimator explicitly abstained/unknown.
    pub abstained: bool,
    /// Posture label distribution.
    #[serde(default)]
    pub distribution: BTreeMap<String, f64>,
    /// Capability distribution when available.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub capability_distribution: BTreeMap<String, f64>,
    /// Posture policy version.
    pub policy_version: String,
    /// Basis metric when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis_metric: Option<String>,
    /// Policy assumptions/caveats.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assumptions: Vec<String>,
}

/// Consolidated predicted estimate for a team or player row.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReviewEstimate {
    /// Predicted metric bands keyed by metric id.
    #[serde(default)]
    pub metrics: BTreeMap<String, ReviewBand>,
    /// Predicted categorical tags/distributions.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tags: BTreeMap<String, ReviewTag>,
    /// Predicted posture band.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posture: Option<ReviewPosture>,
    /// Dominant per-subject provenance source.
    pub source: Source,
    /// Dominant per-subject confidence.
    pub confidence: Confidence,
    /// Dominant per-subject estimate basis.
    pub basis: EstimateBasis,
    /// Per-subject assumptions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assumptions: Vec<String>,
    /// Per-subject explicit unknowns.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknowns: Vec<EstimationUnknown>,
}

/// Demo truth for one team side in a round.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReviewTruthTeam {
    /// Normalized structural team buy tag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structure_tag: Option<String>,
    /// Rule-derived reference posture from true pre-buy cash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posture_reference: Option<String>,
    /// Truth metrics keyed by metric id.
    #[serde(default)]
    pub metrics: BTreeMap<String, ReviewTruthValue>,
}

/// Demo truth for one player in a round.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReviewTruthPlayer {
    /// Identity key/SteamID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub player_id: Option<String>,
    /// Display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Normalized structural player buy tag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_tag: Option<String>,
    /// Rule-derived reference posture from true pre-buy cash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posture_reference: Option<String>,
    /// Truth metrics keyed by metric id.
    #[serde(default)]
    pub metrics: BTreeMap<String, ReviewTruthValue>,
    /// Ground-truth inventory list when present.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inventory: Vec<String>,
    /// Alive state at round end when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alive_at_end: Option<bool>,
    /// Armor value when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub armor_value: Option<f64>,
    /// Helmet flag when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_helmet: Option<bool>,
    /// Defuser-kit flag when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_defuser: Option<bool>,
}

/// Team estimate-vs-truth comparison.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReviewTeamComparison {
    /// Consolidated team estimate.
    pub predicted: ReviewEstimate,
    /// Team demo truth.
    pub truth: ReviewTruthTeam,
    /// Per-metric deltas/band coverage.
    #[serde(default)]
    pub metric_deltas: BTreeMap<String, ReviewMetricComparison>,
    /// Team buy-tag match when truth tag exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag_match: Option<bool>,
    /// Rule-derived posture match when truth pre-buy cash exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posture_match: Option<bool>,
    /// Stable review flags for this side.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<String>,
}

/// Player row disposition relative to demo truth identity.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReviewPlayerStatus {
    /// Predicted row matched a truth player identity.
    Matched,
    /// Predicted row has no resolved identity (provisional/unresolved slot).
    Unresolved,
    /// Predicted row matched no truth player.
    Extra,
    /// Predicted row matched an already-used truth player (duplicate row).
    Duplicate,
    /// Truth player has no predicted row.
    Missing,
}

impl ReviewPlayerStatus {
    /// Stable label for markdown/flags.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Matched => "matched",
            Self::Unresolved => "unresolved",
            Self::Extra => "extra",
            Self::Duplicate => "duplicate",
            Self::Missing => "missing",
        }
    }
}

/// One predicted player row (or a truth player missing from predictions).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReviewPlayerComparison {
    /// Row disposition.
    pub status: ReviewPlayerStatus,
    /// Predicted identity key when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub predicted_player_id: Option<String>,
    /// Predicted display name when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub predicted_name: Option<String>,
    /// Predicted identity confidence when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub predicted_identity_confidence: Option<Confidence>,
    /// Truth identity key when matched/missing/duplicate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truth_player_id: Option<String>,
    /// Truth display name when matched/missing/duplicate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truth_name: Option<String>,
    /// Consolidated predicted estimate when a row exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub predicted: Option<ReviewEstimate>,
    /// Demo truth when a truth player exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truth: Option<ReviewTruthPlayer>,
    /// Per-metric deltas/band coverage for matched rows.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub metric_deltas: BTreeMap<String, ReviewMetricComparison>,
    /// Player buy-tag match when truth tag exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag_match: Option<bool>,
    /// Rule-derived player posture match when truth pre-buy cash exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posture_match: Option<bool>,
    /// Stable review flags for this row.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<String>,
}

/// Short round context to help interpret the numbers.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReviewRoundContext {
    /// Half-start reset flag.
    pub half_start: bool,
    /// Overtime flag.
    pub overtime: bool,
    /// Round winner side.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub winner: Option<Side>,
    /// Round end reason label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Round-win label when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round_win: Option<String>,
    /// Score before the round (CT).
    pub score_ct_before: i32,
    /// Score before the round (T).
    pub score_t_before: i32,
    /// Score after the round (CT).
    pub score_ct_after: i32,
    /// Score after the round (T).
    pub score_t_after: i32,
    /// Expected start money when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_start_money: Option<i32>,
    /// Bomb planted flag.
    pub planted: bool,
    /// Bomb defused flag.
    pub defused: bool,
    /// Bomb exploded flag.
    pub exploded: bool,
    /// Number of recorded kills in the round.
    pub kill_count: usize,
}

/// Compact evidence/diagnostic/provenance summary for semantic review.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReviewEvidence {
    /// Union of evidence/coverage source labels.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<String>,
    /// Submitted observations summary.
    pub observations: EvidenceSummary,
    /// Direct deterministic observations applied.
    pub direct_fact_count: u32,
    /// Roster/identity coverage counts.
    pub coverage: UnifiedCoverage,
    /// Method label.
    pub method: String,
    /// Model/contract versions.
    pub versions: UnifiedVersions,
    /// Coherence/constraint operations applied.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub constraints_applied: Vec<String>,
    /// Diagnostic notes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostic_notes: Vec<String>,
    /// Conflicts recorded by the estimator.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<UnifiedConflict>,
    /// Explicit unknowns across team/player/estimate.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknowns: Vec<EstimationUnknown>,
    /// Consolidated assumptions across team/player/estimate.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assumptions: Vec<String>,
    /// Input legacy strategy versions/methods.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input_versions: Vec<ModelVersions>,
    /// Optional OCR-free deterministic vision prepass summary (reserved for
    /// future OBS/vision lanes; populated only when supplied by caller).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision_prepass: Option<VisionPrepassSummary>,
}

/// One complete semantic review record for a `(demo, round, side, regime)` cell.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RoundReviewRecord {
    /// Review schema label.
    pub schema: String,
    /// Demo filename.
    pub demo: String,
    /// Demo slug.
    pub demo_slug: String,
    /// Map name when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map: Option<String>,
    /// Session id when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// Round number.
    pub round: u32,
    /// Side being reviewed.
    pub side: Side,
    /// Phase/moment label.
    pub phase: String,
    /// Evidence regime label.
    pub evidence_regime: String,
    /// Predictor label.
    pub predictor: String,
    /// Expert strategy id when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expert: Option<String>,
    /// Whether the evidence regime is an offline oracle-like lane.
    pub oracle_regime: bool,
    /// POV relation when a POV exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pov_relation: Option<String>,
    /// Short round context.
    pub context: ReviewRoundContext,
    /// Team estimate-vs-truth comparison.
    pub team: ReviewTeamComparison,
    /// Player rows and missing truth players.
    #[serde(default)]
    pub players: Vec<ReviewPlayerComparison>,
    /// Explicit unknown roster slots.
    pub unknown_slots: u32,
    /// Whether the predicted roster is complete at the configured size.
    pub roster_complete: bool,
    /// Consolidated evidence/diagnostic summary.
    pub evidence: ReviewEvidence,
    /// All review flags for this record (team + players + roster/evidence).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub review_flags: Vec<String>,
    /// Heuristic ordering score for the markdown review pack (not an accuracy
    /// metric; only sorts discrepancies for inspection).
    pub severity_score: f64,
    /// Short explanations contributing to `severity_score`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub severity_reasons: Vec<String>,
}

fn finite(value: Option<f64>) -> Option<f64> {
    value.filter(|value| value.is_finite())
}

fn push_unique<T: PartialEq>(list: &mut Vec<T>, value: T) {
    if !list.contains(&value) {
        list.push(value);
    }
}

fn review_band(metric: &NumericEstimate) -> ReviewBand {
    ReviewBand {
        point: finite(metric.point),
        low: finite(metric.low),
        high: finite(metric.high),
        median: finite(metric.median),
        std_dev: finite(metric.std_dev),
        source: metric.source,
        confidence: metric.confidence,
        basis: metric.basis,
    }
}

fn review_tag(tag: &CategoricalEstimate) -> ReviewTag {
    ReviewTag {
        point: tag.point.clone(),
        distribution: tag.distribution.clone(),
        source: tag.source,
        confidence: tag.confidence,
        basis: tag.basis,
    }
}

fn review_posture(posture: &PostureBand) -> ReviewPosture {
    ReviewPosture {
        dominant: posture.dominant.as_str().to_string(),
        confidence: finite(Some(posture.confidence)).unwrap_or(0.0),
        abstained: posture.abstained,
        distribution: posture.distribution.clone(),
        capability_distribution: posture.capability_distribution.clone(),
        policy_version: posture.policy_version.clone(),
        basis_metric: posture.basis_metric.clone(),
        assumptions: posture.assumptions.clone(),
    }
}

fn review_estimate_from_parts(
    metrics: &BTreeMap<String, NumericEstimate>,
    tags: &BTreeMap<String, CategoricalEstimate>,
    posture: Option<&PostureBand>,
    provenance: (Source, Confidence, EstimateBasis),
    assumptions: &[String],
    unknowns: &[EstimationUnknown],
) -> ReviewEstimate {
    let (source, confidence, basis) = provenance;
    ReviewEstimate {
        metrics: metrics
            .iter()
            .map(|(key, metric)| (key.clone(), review_band(metric)))
            .collect(),
        tags: tags
            .iter()
            .map(|(key, tag)| (key.clone(), review_tag(tag)))
            .collect(),
        posture: posture.map(review_posture),
        source,
        confidence,
        basis,
        assumptions: assumptions.to_vec(),
        unknowns: unknowns.to_vec(),
    }
}

fn review_team_estimate(team: &UnifiedTeamSummary) -> ReviewEstimate {
    review_estimate_from_parts(
        &team.metrics,
        &team.tags,
        Some(&team.posture),
        (team.source, team.confidence, team.basis),
        &team.assumptions,
        &team.unknowns,
    )
}

fn review_player_estimate(row: &UnifiedPlayerRow) -> ReviewEstimate {
    review_estimate_from_parts(
        &row.metrics,
        &row.tags,
        Some(&row.posture),
        (row.source, row.confidence, row.basis),
        &row.assumptions,
        &row.unknowns,
    )
}

fn player_truth_metric_with_basis(
    player: &GroundTruthPlayer,
    key: &str,
) -> Option<(f64, Option<String>)> {
    if key == METRIC_ROUND_END_CASH {
        if let Some(value) = finite(player.end_cash_observed) {
            return Some((value, Some("observed".to_string())));
        }
        if let Some(value) = finite(player.end_cash) {
            return Some((value, Some("rule_derived".to_string())));
        }
        return None;
    }
    finite(player_truth_metric(player, key)).map(|value| (value, None))
}

fn team_truth_metric_with_basis(
    team: &GroundTruthTeam,
    key: &str,
) -> Option<(f64, Option<String>)> {
    let direct = match key {
        METRIC_PRE_BUY_MONEY => team.totals.pre_buy_money,
        METRIC_POST_BUY_MONEY => team.totals.post_buy_money,
        METRIC_SPENT => team.totals.spent,
        METRIC_EQUIP_VALUE => team.totals.equip_value,
        METRIC_ROUND_END_CASH => team.totals.end_cash,
        "teamIncome" => team.totals.team_income,
        _ => None,
    };
    if let Some(value) = finite(direct) {
        return Some((value, Some("team_totals".to_string())));
    }
    let direct_value = finite(team_truth_metric(team, key))?;
    Some((direct_value, Some("sum_of_player_truth".to_string())))
}

fn build_truth_metrics(
    keys: BTreeSet<String>,
    lookup: impl Fn(&str) -> Option<(f64, Option<String>)>,
) -> BTreeMap<String, ReviewTruthValue> {
    let mut out = BTreeMap::new();
    for key in keys {
        if let Some((value, basis)) = lookup(&key) {
            out.insert(key, ReviewTruthValue { value, basis });
        }
    }
    out
}

fn normalized_bounds(metric: &NumericEstimate) -> Option<(f64, f64)> {
    let low = finite(metric.low).or_else(|| finite(metric.point))?;
    let high = finite(metric.high).or_else(|| finite(metric.point))?;
    Some(if low <= high {
        (low, high)
    } else {
        (high, low)
    })
}

fn compare_metric(
    predicted: Option<&NumericEstimate>,
    truth: Option<&ReviewTruthValue>,
) -> ReviewMetricComparison {
    let point = predicted.and_then(|metric| finite(metric.point));
    let bounds = predicted.and_then(normalized_bounds);
    let truth_value = truth.map(|value| value.value);
    let delta = match (point, truth_value) {
        (Some(point), Some(truth_value)) => Some(point - truth_value),
        _ => None,
    };
    let abs_error = delta.map(f64::abs);
    let band_covered = match (bounds, truth_value) {
        (Some((low, high)), Some(truth_value)) => {
            Some(truth_value >= low - 1e-9 && truth_value <= high + 1e-9)
        }
        _ => None,
    };
    let band_width = bounds.map(|(low, high)| high - low);
    ReviewMetricComparison {
        delta,
        abs_error,
        band_covered,
        band_width,
    }
}

fn build_metric_deltas(
    predicted: &BTreeMap<String, NumericEstimate>,
    truth: &BTreeMap<String, ReviewTruthValue>,
) -> BTreeMap<String, ReviewMetricComparison> {
    let mut keys: BTreeSet<String> = predicted.keys().cloned().collect();
    keys.extend(truth.keys().cloned());
    let mut out = BTreeMap::new();
    for key in keys {
        let pred = predicted.get(&key);
        let truth_value = truth.get(&key);
        if pred.is_none() && truth_value.is_none() {
            continue;
        }
        out.insert(key.clone(), compare_metric(pred, truth_value));
    }
    out
}

fn tag_match(
    predicted: &BTreeMap<String, ReviewTag>,
    tag_key: &str,
    truth_tag: Option<&str>,
) -> Option<bool> {
    let truth_tag = truth_tag?;
    let predicted = predicted
        .get(tag_key)
        .and_then(|tag| tag.point.as_deref())
        .map(|value| value.trim().to_ascii_lowercase());
    Some(predicted.as_deref() == Some(truth_tag))
}

fn posture_match(
    predicted: Option<&ReviewPosture>,
    truth_pre_buy_money: Option<f64>,
    side: Side,
    roster_scale: u32,
    prices: &PriceTable,
) -> Option<bool> {
    let money = finite(truth_pre_buy_money)?;
    let truth_label = reference_posture_label(money, side, roster_scale, prices);
    let predicted_label = predicted
        .map(|posture| posture.dominant.as_str())
        .unwrap_or("unknown");
    Some(predicted_label == truth_label)
}

fn player_truth_review(
    truth_key: &str,
    player: &GroundTruthPlayer,
    pred_metric_keys: &BTreeSet<String>,
    side: Side,
    prices: &PriceTable,
) -> ReviewTruthPlayer {
    let mut keys: BTreeSet<String> = CORE_METRICS.iter().map(|key| (*key).to_string()).collect();
    keys.extend(pred_metric_keys.iter().cloned());
    keys.insert(METRIC_ROUND_END_CASH.to_string());
    keys.insert("nextPreBuyMoney".to_string());
    let metrics = build_truth_metrics(keys, |key| player_truth_metric_with_basis(player, key));
    let posture_reference = finite(player.pre_buy_money)
        .map(|money| reference_posture_label(money, side, 1, prices).to_string());
    ReviewTruthPlayer {
        player_id: player
            .steamid
            .clone()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| Some(truth_key.to_string())),
        name: player.name.clone(),
        actual_tag: normalize_buy_tag(player.actual_tag.as_deref()),
        posture_reference,
        metrics,
        inventory: player.inventory.clone(),
        alive_at_end: player.alive_at_end,
        armor_value: finite(player.armor_value),
        has_helmet: player.has_helmet,
        has_defuser: player.has_defuser,
    }
}

fn team_truth_review(
    team: &GroundTruthTeam,
    pred_metric_keys: &BTreeSet<String>,
    side: Side,
    roster_size: u32,
    prices: &PriceTable,
) -> ReviewTruthTeam {
    let mut keys: BTreeSet<String> = CORE_METRICS.iter().map(|key| (*key).to_string()).collect();
    keys.extend(pred_metric_keys.iter().cloned());
    keys.insert(METRIC_ROUND_END_CASH.to_string());
    keys.insert("teamIncome".to_string());
    let metrics = build_truth_metrics(keys, |key| team_truth_metric_with_basis(team, key));
    let truth_pre_buy = finite(team.totals.pre_buy_money)
        .or_else(|| metrics.get(METRIC_PRE_BUY_MONEY).map(|value| value.value));
    let posture_reference = truth_pre_buy
        .map(|money| reference_posture_label(money, side, roster_size.max(1), prices).to_string());
    ReviewTruthTeam {
        structure_tag: normalize_buy_tag(team.structure_tag.as_deref()),
        posture_reference,
        metrics,
    }
}

fn collect_evidence(
    unified: &UnifiedEconomyEstimate,
    vision_prepass: Option<VisionPrepassSummary>,
) -> ReviewEvidence {
    let mut sources = unified.evidence.sources.clone();
    for source in &unified.coverage.evidence_sources {
        push_unique(&mut sources, source.clone());
    }
    let mut assumptions = unified.assumptions.clone();
    for assumption in &unified.team.assumptions {
        push_unique(&mut assumptions, assumption.clone());
    }
    let mut unknowns = unified.unknowns.clone();
    for unknown in &unified.team.unknowns {
        push_unique(&mut unknowns, unknown.clone());
    }
    for row in &unified.players {
        for assumption in &row.assumptions {
            push_unique(&mut assumptions, assumption.clone());
        }
        for unknown in &row.unknowns {
            push_unique(&mut unknowns, unknown.clone());
        }
    }
    let mut evidence = unified.evidence.clone();
    for source in &unified.coverage.evidence_sources {
        evidence.record_source(source.clone());
    }
    ReviewEvidence {
        sources,
        observations: evidence,
        direct_fact_count: unified.coverage.direct_fact_count,
        coverage: unified.coverage.clone(),
        method: unified.method.clone(),
        versions: unified.versions.clone(),
        constraints_applied: unified.diagnostics.constraints_applied.clone(),
        diagnostic_notes: unified.diagnostics.notes.clone(),
        conflicts: unified.diagnostics.conflicts.clone(),
        unknowns,
        assumptions,
        input_versions: unified.diagnostics.input_versions.clone(),
        vision_prepass,
    }
}

fn severity_update(
    score: &mut f64,
    reasons: &mut Vec<String>,
    label: &str,
    comparison: &ReviewMetricComparison,
) {
    if let Some(abs_error) = comparison.abs_error {
        *score += abs_error;
        if abs_error > 0.0 {
            push_unique(reasons, format!("{label} absErr={abs_error:.0}"));
        }
    }
    if comparison.band_covered == Some(false) {
        *score += 150.0;
    }
}

/// Build one compact semantic review record from a prediction, truth doc/round
/// and (optionally) an OCR-free vision prepass summary.
pub fn build_round_review_with_vision_prepass(
    record: &EvalPredictionRecord,
    doc: &GroundTruthDoc,
    round: &GroundTruthRound,
    model: &EconomyModel,
    default_roster_size: u32,
    vision_prepass: Option<VisionPrepassSummary>,
) -> Result<RoundReviewRecord, String> {
    if record.round != round.round {
        return Err(format!(
            "review prediction round {} does not match ground-truth round {}",
            record.round, round.round
        ));
    }
    let unified = &record.unified;
    let side = record.side;
    let team_truth = round.teams.get(side);
    let roster_size = if unified.coverage.roster_size > 0 {
        unified.coverage.roster_size
    } else {
        default_roster_size.max(1)
    };

    // Team side.
    let team_predicted = unified
        .team
        .metrics
        .keys()
        .cloned()
        .collect::<BTreeSet<_>>();
    let team_truth = team_truth_review(
        team_truth,
        &team_predicted,
        side,
        roster_size,
        &model.prices,
    );
    let team_predicted_estimate = review_team_estimate(&unified.team);
    let team_metric_deltas = build_metric_deltas(&unified.team.metrics, &team_truth.metrics);
    let team_tag_match = tag_match(
        &team_predicted_estimate.tags,
        TAG_TEAM_BUY,
        team_truth.structure_tag.as_deref(),
    );
    let team_truth_pre_buy = team_truth
        .metrics
        .get(METRIC_PRE_BUY_MONEY)
        .map(|value| value.value);
    let team_posture_match = posture_match(
        team_predicted_estimate.posture.as_ref(),
        team_truth_pre_buy,
        side,
        roster_size.max(1),
        &model.prices,
    );
    let mut team_flags = Vec::new();
    for (metric, comparison) in &team_metric_deltas {
        let expected_metric =
            CORE_METRICS.contains(&metric.as_str()) || unified.team.metrics.contains_key(metric);
        if expected_metric && !unified.team.metrics.contains_key(metric) {
            team_flags.push(format!("team.{metric}.missing_prediction"));
        } else if expected_metric
            && comparison.delta.is_none()
            && team_truth.metrics.contains_key(metric)
        {
            team_flags.push(format!("team.{metric}.point_missing"));
        }
        if comparison.band_covered == Some(false) {
            team_flags.push(format!("team.{metric}.out_of_band"));
        }
    }
    if team_tag_match == Some(false) {
        team_flags.push("team.buy_tag_mismatch".to_string());
    }
    if team_posture_match == Some(false) {
        team_flags.push("team.posture_mismatch".to_string());
    }

    // Player rows + missing truth players.
    let truth_players = &team_truth_players(round, side);
    let name_index = truth_player_name_index(truth_players);
    let mut matched_truth: BTreeMap<String, bool> = truth_players
        .keys()
        .map(|key| (key.clone(), false))
        .collect();
    let mut players: Vec<ReviewPlayerComparison> = Vec::new();
    let mut player_flags_all: Vec<String> = Vec::new();
    for row in &unified.players {
        let row_predicted = review_player_estimate(row);
        let mut pred_keys: BTreeSet<String> = row.metrics.keys().cloned().collect();
        let normalized_id = row
            .player_id
            .as_deref()
            .map(|value| value.trim().to_ascii_lowercase())
            .filter(|value| !value.is_empty());
        let normalized_name = row
            .name
            .as_deref()
            .map(|value| value.trim().to_ascii_lowercase())
            .filter(|value| !value.is_empty());
        if !row.identified || (normalized_id.is_none() && normalized_name.is_none()) {
            let label = row
                .player_id
                .clone()
                .or_else(|| row.name.clone())
                .unwrap_or_else(|| format!("slot{}", row.slot.unwrap_or(0)));
            let flags = vec![format!("player.{label}.unresolved_identity")];
            player_flags_all.extend(flags.clone());
            players.push(ReviewPlayerComparison {
                status: ReviewPlayerStatus::Unresolved,
                predicted_player_id: row.player_id.clone(),
                predicted_name: row.name.clone(),
                predicted_identity_confidence: Some(row.identity_confidence),
                truth_player_id: None,
                truth_name: None,
                predicted: Some(row_predicted),
                truth: None,
                metric_deltas: BTreeMap::new(),
                tag_match: None,
                posture_match: None,
                flags,
            });
            continue;
        }
        let Some(truth_key) = find_truth_player_index(
            truth_players,
            &name_index,
            row.player_id.as_deref(),
            row.name.as_deref(),
        ) else {
            let label = row
                .name
                .clone()
                .or_else(|| row.player_id.clone())
                .unwrap_or_else(|| "extra".to_string());
            let flags = vec![format!("player.{label}.extra_prediction")];
            player_flags_all.extend(flags.clone());
            players.push(ReviewPlayerComparison {
                status: ReviewPlayerStatus::Extra,
                predicted_player_id: row.player_id.clone(),
                predicted_name: row.name.clone(),
                predicted_identity_confidence: Some(row.identity_confidence),
                truth_player_id: None,
                truth_name: None,
                predicted: Some(row_predicted),
                truth: None,
                metric_deltas: BTreeMap::new(),
                tag_match: None,
                posture_match: None,
                flags,
            });
            continue;
        };
        let duplicate = *matched_truth.get(&truth_key).unwrap_or(&false);
        matched_truth.insert(truth_key.clone(), true);
        let player_truth = truth_players.get(&truth_key).expect("truth player exists");
        pred_keys.extend(row.metrics.keys().cloned());
        let truth_review =
            player_truth_review(&truth_key, player_truth, &pred_keys, side, &model.prices);
        let metric_deltas = build_metric_deltas(&row.metrics, &truth_review.metrics);
        let tag_match_value = tag_match(
            &row_predicted.tags,
            TAG_PLAYER_BUY,
            truth_review.actual_tag.as_deref(),
        );
        let posture_match_value = posture_match(
            row_predicted.posture.as_ref(),
            player_truth.pre_buy_money,
            side,
            1,
            &model.prices,
        );
        let label = player_truth
            .name
            .clone()
            .or_else(|| player_truth.steamid.clone())
            .unwrap_or_else(|| truth_key.clone());
        let mut flags = Vec::new();
        if duplicate {
            flags.push(format!("player.{label}.duplicate_prediction"));
        }
        for (metric, comparison) in &metric_deltas {
            let expected_metric =
                CORE_METRICS.contains(&metric.as_str()) || row.metrics.contains_key(metric);
            if expected_metric
                && player_truth_metric(player_truth, metric).is_some()
                && comparison.delta.is_none()
            {
                flags.push(format!("player.{label}.{metric}.point_missing"));
            }
            if comparison.band_covered == Some(false) {
                flags.push(format!("player.{label}.{metric}.out_of_band"));
            }
        }
        if tag_match_value == Some(false) {
            flags.push(format!("player.{label}.tag_mismatch"));
        }
        if posture_match_value == Some(false) {
            flags.push(format!("player.{label}.posture_mismatch"));
        }
        player_flags_all.extend(flags.clone());
        players.push(ReviewPlayerComparison {
            status: if duplicate {
                ReviewPlayerStatus::Duplicate
            } else {
                ReviewPlayerStatus::Matched
            },
            predicted_player_id: row.player_id.clone(),
            predicted_name: row.name.clone(),
            predicted_identity_confidence: Some(row.identity_confidence),
            truth_player_id: truth_review.player_id.clone(),
            truth_name: truth_review.name.clone(),
            predicted: Some(row_predicted),
            truth: Some(truth_review),
            metric_deltas,
            tag_match: tag_match_value,
            posture_match: posture_match_value,
            flags,
        });
    }
    for (truth_key, matched) in &matched_truth {
        if *matched {
            continue;
        }
        let Some(player_truth) = truth_players.get(truth_key) else {
            continue;
        };
        let truth_review = player_truth_review(
            truth_key,
            player_truth,
            &BTreeSet::new(),
            side,
            &model.prices,
        );
        let label = truth_review
            .name
            .clone()
            .or_else(|| truth_review.player_id.clone())
            .unwrap_or_else(|| truth_key.clone());
        let flags = vec![format!("player.{label}.missing_prediction")];
        player_flags_all.extend(flags.clone());
        players.push(ReviewPlayerComparison {
            status: ReviewPlayerStatus::Missing,
            predicted_player_id: None,
            predicted_name: None,
            predicted_identity_confidence: None,
            truth_player_id: truth_review.player_id.clone(),
            truth_name: truth_review.name.clone(),
            predicted: None,
            truth: Some(truth_review),
            metric_deltas: BTreeMap::new(),
            tag_match: None,
            posture_match: None,
            flags,
        });
    }

    let roster_complete = unified.unknown_slots == 0
        && unified.players.len() as u32 == roster_size.max(1)
        && players
            .iter()
            .all(|player| player.status == ReviewPlayerStatus::Matched);
    let evidence = collect_evidence(unified, vision_prepass);

    let mut review_flags = team_flags.clone();
    review_flags.extend(player_flags_all.iter().cloned());
    if unified.unknown_slots > 0 {
        review_flags.push(format!("unknown_slots={}", unified.unknown_slots));
    }
    if !evidence.conflicts.is_empty() {
        review_flags.push(format!("evidence.conflicts={}", evidence.conflicts.len()));
    }

    // Deterministic heuristic severity for review.md ordering only.
    let mut severity_score = 0.0;
    let mut severity_reasons = Vec::new();
    for (metric, comparison) in &team_metric_deltas {
        severity_update(
            &mut severity_score,
            &mut severity_reasons,
            &format!("team.{metric}"),
            comparison,
        );
    }
    if team_tag_match == Some(false) {
        severity_score += 250.0;
        push_unique(&mut severity_reasons, "team buy tag mismatch".to_string());
    }
    if team_posture_match == Some(false) {
        severity_score += 250.0;
        push_unique(&mut severity_reasons, "team posture mismatch".to_string());
    }
    for player in &players {
        match player.status {
            ReviewPlayerStatus::Matched => {}
            ReviewPlayerStatus::Duplicate => {
                severity_score += 1000.0;
                push_unique(&mut severity_reasons, "duplicate player row".to_string());
            }
            ReviewPlayerStatus::Unresolved => {
                severity_score += 1000.0;
                push_unique(&mut severity_reasons, "unresolved player row".to_string());
            }
            ReviewPlayerStatus::Extra => {
                severity_score += 1000.0;
                push_unique(&mut severity_reasons, "extra player row".to_string());
            }
            ReviewPlayerStatus::Missing => {
                severity_score += 1000.0;
                push_unique(&mut severity_reasons, "missing player row".to_string());
            }
        }
        let mut player_abs_sum = 0.0;
        for (metric, comparison) in &player.metric_deltas {
            if let Some(abs_error) = comparison.abs_error {
                player_abs_sum += abs_error;
            }
            if comparison.band_covered == Some(false) {
                severity_score += 100.0;
            }
            let _ = metric;
        }
        if player_abs_sum > 0.0 {
            severity_score += player_abs_sum * 0.25;
            push_unique(
                &mut severity_reasons,
                format!("player metric absErr sum={player_abs_sum:.0}"),
            );
        }
        if player.tag_match == Some(false) {
            severity_score += 200.0;
        }
        if player.posture_match == Some(false) {
            severity_score += 200.0;
        }
    }

    Ok(RoundReviewRecord {
        schema: REVIEW_SCHEMA.to_string(),
        demo: record.demo.clone(),
        demo_slug: if record.demo_slug.trim().is_empty() {
            record.demo.clone()
        } else {
            record.demo_slug.clone()
        },
        map: record.map.clone().or_else(|| doc.demo.map.clone()),
        session: record.session.clone(),
        round: record.round,
        side,
        phase: record.phase.clone(),
        evidence_regime: record.evidence_regime.clone(),
        predictor: record.predictor.clone(),
        expert: record.expert.clone(),
        oracle_regime: record.oracle_regime,
        pov_relation: record.pov_relation.clone(),
        context: ReviewRoundContext {
            half_start: round.half_start,
            overtime: round.overtime,
            winner: round.winner,
            reason: round.reason.clone(),
            round_win: round.round_win.clone(),
            score_ct_before: round.score_before.ct,
            score_t_before: round.score_before.t,
            score_ct_after: round.score_after.ct,
            score_t_after: round.score_after.t,
            expected_start_money: round.expected_start_money,
            planted: round.planted,
            defused: round.defused,
            exploded: round.exploded,
            kill_count: round.kills.len(),
        },
        team: ReviewTeamComparison {
            predicted: team_predicted_estimate,
            truth: team_truth,
            metric_deltas: team_metric_deltas,
            tag_match: team_tag_match,
            posture_match: team_posture_match,
            flags: team_flags,
        },
        players,
        unknown_slots: unified.unknown_slots,
        roster_complete,
        evidence,
        review_flags,
        severity_score,
        severity_reasons,
    })
}

fn team_truth_players(
    round: &GroundTruthRound,
    side: Side,
) -> &BTreeMap<String, GroundTruthPlayer> {
    &round.teams.get(side).players
}

/// Build one compact semantic review record (without a vision prepass).
pub fn build_round_review(
    record: &EvalPredictionRecord,
    doc: &GroundTruthDoc,
    round: &GroundTruthRound,
    model: &EconomyModel,
    default_roster_size: u32,
) -> Result<RoundReviewRecord, String> {
    build_round_review_with_vision_prepass(record, doc, round, model, default_roster_size, None)
}

fn fmt_number(value: Option<f64>) -> String {
    value
        .map(|value| {
            if (value - value.round()).abs() < 1e-6 {
                format!("{value:.0}")
            } else {
                format!("{value:.1}")
            }
        })
        .unwrap_or_else(|| "—".to_string())
}

fn fmt_pred_band(band: Option<&ReviewBand>) -> String {
    let Some(band) = band else {
        return "—".to_string();
    };
    let point = fmt_number(band.point);
    match (band.low, band.high) {
        (Some(low), Some(high)) => format!(
            "{point} [{}, {}]",
            fmt_number(Some(low)),
            fmt_number(Some(high))
        ),
        _ => point,
    }
}

fn fmt_truth(value: Option<&ReviewTruthValue>) -> String {
    match value {
        Some(value) => match value.basis.as_deref() {
            Some(basis) => format!("{} ({basis})", fmt_number(Some(value.value))),
            None => fmt_number(Some(value.value)),
        },
        None => "—".to_string(),
    }
}

fn fmt_metric_line(
    metric: &str,
    band: Option<&ReviewBand>,
    truth: Option<&ReviewTruthValue>,
    comparison: Option<&ReviewMetricComparison>,
) -> String {
    let mut out = format!(
        "{metric}: pred {} vs truth {}",
        fmt_pred_band(band),
        fmt_truth(truth)
    );
    if let Some(comparison) = comparison {
        if let Some(delta) = comparison.delta {
            out.push_str(&format!(", Δ {}", fmt_number(Some(delta))));
        }
        if comparison.band_covered == Some(false) {
            out.push_str(", band miss");
        } else if comparison.band_covered == Some(true) {
            out.push_str(", band hit");
        }
    }
    out
}

fn escape_md(value: &str) -> String {
    value.replace('|', "\\|").replace('\n', " ")
}

fn render_band_and_truth(record: &RoundReviewRecord) -> String {
    let mut out = String::new();
    let team = &record.team;
    out.push_str("Team:\n");
    let mut team_keys: BTreeSet<String> = team.predicted.metrics.keys().cloned().collect();
    team_keys.extend(team.truth.metrics.keys().cloned());
    for key in team_keys {
        let line = fmt_metric_line(
            &key,
            team.predicted.metrics.get(&key),
            team.truth.metrics.get(&key),
            team.metric_deltas.get(&key),
        );
        out.push_str(&format!("- {line}\n"));
    }
    let pred_team_tag = team
        .predicted
        .tags
        .get(TAG_TEAM_BUY)
        .and_then(|tag| tag.point.clone())
        .unwrap_or_else(|| "unknown".to_string());
    let truth_team_tag = team
        .truth
        .structure_tag
        .clone()
        .unwrap_or_else(|| "unknown".to_string());
    let pred_posture = team
        .predicted
        .posture
        .as_ref()
        .map(|posture| posture.dominant.clone())
        .unwrap_or_else(|| "unknown".to_string());
    let truth_posture = team
        .truth
        .posture_reference
        .clone()
        .unwrap_or_else(|| "unknown".to_string());
    out.push_str(&format!(
        "- Buy tag: pred {pred_team_tag} vs truth {truth_team_tag}; posture: pred {pred_posture} vs truth {truth_posture}\n"
    ));
    if !team.flags.is_empty() {
        out.push_str(&format!("- Flags: {}\n", team.flags.join(", ")));
    }

    out.push_str("\nPlayers:\n");
    for player in &record.players {
        let identity = match (&player.truth_name, &player.predicted_name) {
            (Some(truth), Some(pred)) if truth == pred => format!("`{}`", escape_md(truth)),
            (Some(truth), Some(pred)) if truth != pred => {
                format!("truth `{}` / pred `{}`", escape_md(truth), escape_md(pred))
            }
            (Some(truth), None) => format!("truth `{}`", escape_md(truth)),
            (None, Some(pred)) => format!("pred `{}`", escape_md(pred)),
            _ => format!(
                "id `{}`",
                escape_md(
                    player
                        .truth_player_id
                        .as_deref()
                        .or(player.predicted_player_id.as_deref())
                        .unwrap_or("unknown")
                )
            ),
        };
        out.push_str(&format!("- **{}** — {identity}\n", player.status.as_str()));
        if let Some(predicted) = &player.predicted {
            let pred_tag = predicted
                .tags
                .get(TAG_PLAYER_BUY)
                .and_then(|tag| tag.point.clone())
                .unwrap_or_else(|| "unknown".to_string());
            let pred_posture = predicted
                .posture
                .as_ref()
                .map(|posture| posture.dominant.clone())
                .unwrap_or_else(|| "unknown".to_string());
            out.push_str(&format!(
                "  - pred tag={pred_tag}, posture={pred_posture}\n"
            ));
        }
        if let Some(truth) = &player.truth {
            let truth_tag = truth
                .actual_tag
                .clone()
                .unwrap_or_else(|| "unknown".to_string());
            let truth_posture = truth
                .posture_reference
                .clone()
                .unwrap_or_else(|| "unknown".to_string());
            out.push_str(&format!(
                "  - truth tag={truth_tag}, posture={truth_posture}, aliveAtEnd={}, inventory={}\n",
                truth
                    .alive_at_end
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "unknown".to_string()),
                if truth.inventory.is_empty() {
                    "—".to_string()
                } else {
                    truth.inventory.join(",")
                }
            ));
        }
        let mut keys: BTreeSet<String> = player.metric_deltas.keys().cloned().collect();
        if let Some(truth) = &player.truth {
            keys.extend(truth.metrics.keys().cloned());
        }
        if let Some(predicted) = &player.predicted {
            keys.extend(predicted.metrics.keys().cloned());
        }
        for key in keys {
            let line = fmt_metric_line(
                &key,
                player
                    .predicted
                    .as_ref()
                    .and_then(|predicted| predicted.metrics.get(&key)),
                player
                    .truth
                    .as_ref()
                    .and_then(|truth| truth.metrics.get(&key)),
                player.metric_deltas.get(&key),
            );
            out.push_str(&format!("  - {line}\n"));
        }
        if !player.flags.is_empty() {
            out.push_str(&format!("  - Flags: {}\n", player.flags.join(", ")));
        }
    }
    out
}

fn render_evidence_line(evidence: &ReviewEvidence) -> String {
    let obs = &evidence.observations;
    let mut parts = vec![
        format!(
            "sources={}",
            if evidence.sources.is_empty() {
                "—".to_string()
            } else {
                evidence.sources.join("/")
            }
        ),
        format!(
            "obs ingested={} accepted={} rejected={} dup={} conflicts={}",
            obs.observations_ingested,
            obs.observations_accepted,
            obs.observations_rejected,
            obs.duplicates_rejected,
            obs.conflicts_recorded,
        ),
        format!(
            "kills={} scoreboardRows={} directRows={} directFacts={}",
            obs.kills_observed,
            obs.scoreboard_rows_observed,
            obs.direct_rows_observed,
            evidence.direct_fact_count,
        ),
        format!(
            "roster size={} known={} unknownSlots={} resolved={} unresolved={}",
            evidence.coverage.roster_size,
            evidence.coverage.known_players,
            evidence.coverage.unknown_slots,
            evidence.coverage.resolved_identity_players,
            evidence.coverage.unresolved_identity_players,
        ),
        format!(
            "method={} estimator={}",
            evidence.method, evidence.versions.estimator_version
        ),
    ];
    if !evidence.conflicts.is_empty() {
        parts.push(format!("diagnosticConflicts={}", evidence.conflicts.len()));
    }
    if !evidence.unknowns.is_empty() {
        parts.push(format!("unknowns={}", evidence.unknowns.len()));
    }
    if let Some(prepass) = &evidence.vision_prepass {
        let kf = prepass.killfeed.as_ref();
        let sb = prepass.scoreboard.as_ref();
        parts.push(format!(
            "visionPrepass schema={} killfeed={} scoreboard={}",
            prepass.schema,
            kf.map(|k| format!("{} rows/{} rowCount", k.presence, k.row_count))
                .unwrap_or_else(|| "—".to_string()),
            sb.map(|s| format!("{} score {}", s.presence, s.presence_score))
                .unwrap_or_else(|| "—".to_string()),
        ));
    }
    parts.join("; ")
}

/// Streamed semantic-review writer (`rounds.jsonl` + deterministic `review.md`).
pub struct ReviewWriter {
    markdown_path: PathBuf,
    jsonl: BufWriter<File>,
    top_n: usize,
    records: u64,
    demo_stats: BTreeMap<String, DemoReviewStats>,
    top_records: Vec<RoundReviewRecord>,
}

#[derive(Default)]
struct DemoReviewStats {
    records: u64,
    flagged_records: u64,
    max_team_abs_error: f64,
    max_player_abs_error: f64,
}

impl ReviewWriter {
    /// Create explicit review output directory and stream file.
    pub fn create(out_dir: &Path, top_n: usize) -> Result<Self, String> {
        std::fs::create_dir_all(out_dir)
            .map_err(|err| format!("create {}: {err}", out_dir.display()))?;
        let jsonl_path = out_dir.join(REVIEW_ROUNDS_FILE);
        let file = File::create(&jsonl_path)
            .map_err(|err| format!("create {}: {err}", jsonl_path.display()))?;
        Ok(Self {
            markdown_path: out_dir.join(REVIEW_MARKDOWN_FILE),
            jsonl: BufWriter::new(file),
            top_n,
            records: 0,
            demo_stats: BTreeMap::new(),
            top_records: Vec::new(),
        })
    }

    /// Stream one review record and update summary/top-discrepancy accumulators.
    pub fn write_record(&mut self, record: &RoundReviewRecord) -> Result<(), String> {
        let line = serde_json::to_string(record)
            .map_err(|err| format!("serialize review record: {err}"))?;
        writeln!(self.jsonl, "{line}").map_err(|err| format!("write review record: {err}"))?;
        self.records += 1;
        let max_team_abs_error = record
            .team
            .metric_deltas
            .values()
            .filter_map(|comparison| comparison.abs_error)
            .fold(0.0_f64, f64::max);
        let max_player_abs_error = record
            .players
            .iter()
            .flat_map(|player| player.metric_deltas.values())
            .filter_map(|comparison| comparison.abs_error)
            .fold(0.0_f64, f64::max);
        let stats = self.demo_stats.entry(record.demo_slug.clone()).or_default();
        stats.records += 1;
        if !record.review_flags.is_empty() {
            stats.flagged_records += 1;
        }
        stats.max_team_abs_error = stats.max_team_abs_error.max(max_team_abs_error);
        stats.max_player_abs_error = stats.max_player_abs_error.max(max_player_abs_error);

        if self.top_n == 0 {
            self.top_records.push(record.clone());
        } else {
            self.top_records.push(record.clone());
            self.top_records.sort_by(compare_review_severity);
            self.top_records.truncate(self.top_n);
        }
        Ok(())
    }

    /// Flush JSONL and write deterministic markdown review pack.
    pub fn finish(mut self) -> Result<(), String> {
        self.jsonl
            .flush()
            .map_err(|err| format!("flush review records: {err}"))?;
        if self.top_n == 0 {
            self.top_records.sort_by(compare_review_severity);
        }
        let markdown = render_review_markdown(
            self.records,
            self.top_n,
            &self.demo_stats,
            &self.top_records,
        );
        std::fs::write(&self.markdown_path, markdown).map_err(|err| {
            format!(
                "write review markdown {}: {err}",
                self.markdown_path.display()
            )
        })?;
        Ok(())
    }
}

fn compare_review_severity(a: &RoundReviewRecord, b: &RoundReviewRecord) -> std::cmp::Ordering {
    b.severity_score
        .partial_cmp(&a.severity_score)
        .unwrap_or(std::cmp::Ordering::Equal)
        .then_with(|| a.demo_slug.cmp(&b.demo_slug))
        .then_with(|| a.round.cmp(&b.round))
        .then_with(|| a.side.as_str().cmp(b.side.as_str()))
        .then_with(|| a.evidence_regime.cmp(&b.evidence_regime))
}

fn render_review_markdown(
    records: u64,
    top_n: usize,
    demo_stats: &BTreeMap<String, DemoReviewStats>,
    top_records: &[RoundReviewRecord],
) -> String {
    let mut out = String::new();
    out.push_str("# Unified economy semantic review\n\n");
    out.push_str(&format!("- Schema: `{REVIEW_SCHEMA}`\n"));
    out.push_str(&format!(
        "- Review records: {records} (one per demo/round/side/evidence regime)\n"
    ));
    out.push_str(&format!(
        "- Top detailed records: {} (limit {}; 0 = all)\n",
        top_records.len(),
        top_n
    ));
    out.push_str(
        "- Local-only review artifact; player names/IDs and demo truth may appear. Never commit.\n",
    );
    out.push_str("- Severity ordering is a deterministic heuristic for inspection, not an accuracy metric or calibrated score.\n\n");
    out.push_str("## By demo\n\n");
    out.push_str("| demo | records | flagged | max team abs err | max player abs err |\n");
    out.push_str("| --- | ---: | ---: | ---: | ---: |\n");
    for (demo, stats) in demo_stats {
        out.push_str(&format!(
            "| `{}` | {} | {} | {} | {} |\n",
            escape_md(demo),
            stats.records,
            stats.flagged_records,
            fmt_number(Some(stats.max_team_abs_error)),
            fmt_number(Some(stats.max_player_abs_error)),
        ));
    }
    out.push_str("\n## Top discrepancies\n\n");
    if top_records.is_empty() {
        out.push_str("No review records were produced.\n");
        return out;
    }
    out.push_str("| # | severity | demo | round | side | regime | team abs err max | flags |\n");
    out.push_str("| ---: | ---: | --- | ---: | --- | --- | ---: | --- |\n");
    for (index, record) in top_records.iter().enumerate() {
        let team_max = record
            .team
            .metric_deltas
            .values()
            .filter_map(|comparison| comparison.abs_error)
            .fold(0.0_f64, f64::max);
        let flags = if record.review_flags.is_empty() {
            "—".to_string()
        } else if record.review_flags.len() <= 4 {
            escape_md(&record.review_flags.join(", "))
        } else {
            escape_md(&format!(
                "{} … (+{})",
                record.review_flags[..4].join(", "),
                record.review_flags.len() - 4
            ))
        };
        out.push_str(&format!(
            "| {} | {} | `{}` | {} | {} | `{}` | {} | {} |\n",
            index + 1,
            fmt_number(Some(record.severity_score)),
            escape_md(&record.demo_slug),
            record.round,
            record.side.as_str(),
            escape_md(&record.evidence_regime),
            fmt_number(Some(team_max)),
            flags,
        ));
    }
    for (index, record) in top_records.iter().enumerate() {
        out.push_str(&format!(
            "\n### {}. `{}` — round {} {} — `{}` — `{}` — severity {}\n\n",
            index + 1,
            escape_md(&record.demo_slug),
            record.round,
            record.side.as_str(),
            escape_md(&record.evidence_regime),
            escape_md(&record.predictor),
            fmt_number(Some(record.severity_score)),
        ));
        out.push_str(&format!(
            "- Context: halfStart={}, overtime={}, winner={}, reason={}, score {}–{} → {}–{}, planted={}, defused={}, exploded={}, kills={}\n",
            record.context.half_start,
            record.context.overtime,
            record.context.winner.map(|side| side.as_str()).unwrap_or("unknown"),
            record.context.reason.as_deref().unwrap_or("—"),
            record.context.score_ct_before,
            record.context.score_t_before,
            record.context.score_ct_after,
            record.context.score_t_after,
            record.context.planted,
            record.context.defused,
            record.context.exploded,
            record.context.kill_count,
        ));
        if let Some(expert) = &record.expert {
            out.push_str(&format!(
                "- Expert: `{}`; oracleRegime={}; povRelation={}\n",
                escape_md(expert),
                record.oracle_regime,
                record.pov_relation.as_deref().unwrap_or("—")
            ));
        }
        if !record.severity_reasons.is_empty() {
            out.push_str(&format!(
                "- Severity reasons: {}\n",
                escape_md(&record.severity_reasons.join("; "))
            ));
        }
        if !record.review_flags.is_empty() {
            out.push_str(&format!(
                "- Flags: {}\n",
                escape_md(&record.review_flags.join(", "))
            ));
        }
        out.push('\n');
        out.push_str(&render_band_and_truth(record));
        out.push('\n');
        out.push_str(&format!(
            "Evidence: {}\n",
            render_evidence_line(&record.evidence)
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::calibration::EconomyModel;
    use crate::core::economy_estimation::estimates::{
        CategoricalEstimate, EstimateBasis, NumericEstimate,
    };
    use crate::core::economy_estimation::estimates::{
        METRIC_EQUIP_VALUE, METRIC_POST_BUY_MONEY, METRIC_PRE_BUY_MONEY, METRIC_SPENT,
        TAG_PLAYER_BUY, TAG_TEAM_BUY,
    };
    use crate::core::economy_estimation::unified::contract::{
        PostureBand, PostureLabel, UnifiedCoverage, UnifiedDiagnostics, UnifiedEconomyEstimate,
        UnifiedPlayerRow, UnifiedTeamSummary, UnifiedVersions, UNIFIED_CONTRACT_VERSION,
    };

    fn metric(point: f64, low: f64, high: f64) -> NumericEstimate {
        NumericEstimate::new(
            Some(point),
            Some(low),
            Some(high),
            Source::Inferred,
            Confidence::Low,
            EstimateBasis::CalibratedPrior,
        )
    }

    fn tag(point: &str) -> CategoricalEstimate {
        CategoricalEstimate {
            point: Some(point.to_string()),
            distribution: BTreeMap::from([(point.to_string(), 0.8)]),
            source: Source::Inferred,
            confidence: Confidence::Low,
            basis: EstimateBasis::CalibratedPrior,
            assumptions: vec![],
        }
    }

    fn posture(label: PostureLabel) -> PostureBand {
        PostureBand {
            distribution: BTreeMap::from([(label.as_str().to_string(), 0.8)]),
            capability_distribution: BTreeMap::new(),
            dominant: label,
            confidence: 0.8,
            abstained: label == PostureLabel::Unknown,
            policy_version: "test".into(),
            basis_metric: None,
            assumptions: vec![],
        }
    }

    fn synthetic_record() -> EvalPredictionRecord {
        let metrics = BTreeMap::from([
            (
                METRIC_PRE_BUY_MONEY.to_string(),
                metric(2000.0, 1800.0, 2200.0),
            ),
            (
                METRIC_POST_BUY_MONEY.to_string(),
                metric(400.0, 300.0, 600.0),
            ),
            (METRIC_SPENT.to_string(), metric(1600.0, 1500.0, 1700.0)),
            (
                METRIC_EQUIP_VALUE.to_string(),
                metric(1500.0, 1400.0, 1600.0),
            ),
        ]);
        let row = UnifiedPlayerRow {
            slot: Some(0),
            player_id: Some("p1".into()),
            name: Some("redacted".into()),
            side: Side::CT,
            identified: true,
            identity_confidence: Confidence::High,
            metrics: metrics.clone(),
            tags: BTreeMap::from([(TAG_PLAYER_BUY.to_string(), tag("half"))]),
            posture: posture(PostureLabel::CouldBuy),
            source: Source::Inferred,
            confidence: Confidence::Low,
            basis: EstimateBasis::CalibratedPrior,
            assumptions: vec![],
            unknowns: vec![],
        };
        let unified = UnifiedEconomyEstimate {
            round: 1,
            side: Side::CT,
            phase: "freeze_end".into(),
            team: UnifiedTeamSummary {
                side: Side::CT,
                metrics,
                tags: BTreeMap::from([(TAG_TEAM_BUY.to_string(), tag("half"))]),
                posture: posture(PostureLabel::CouldBuy),
                source: Source::Inferred,
                confidence: Confidence::Low,
                basis: EstimateBasis::CalibratedPrior,
                assumptions: vec![],
                unknowns: vec![],
            },
            players: vec![row],
            unknown_slots: 0,
            evidence: EvidenceSummary::default(),
            assumptions: vec![],
            unknowns: vec![],
            confidence: Confidence::Low,
            coverage: UnifiedCoverage {
                roster_size: 1,
                known_players: 1,
                resolved_identity_players: 1,
                ..Default::default()
            },
            versions: UnifiedVersions {
                contract_version: UNIFIED_CONTRACT_VERSION.into(),
                estimator_version: "test".into(),
                band_policy_version: "test".into(),
                ruleset_version: "cs2-2025.12".into(),
                price_table_version: "test".into(),
                input_strategy_ids: vec![],
            },
            method: "test".into(),
            diagnostics: UnifiedDiagnostics::default(),
        };
        EvalPredictionRecord {
            schema: super::super::predictions::PREDICTION_SCHEMA.into(),
            demo: "synthetic.dem".into(),
            demo_slug: "synthetic".into(),
            map: Some("de_test".into()),
            session: Some("synthetic".into()),
            round: 1,
            side: Side::CT,
            phase: "freeze_end".into(),
            evidence_regime: "roster_kda".into(),
            predictor: "test".into(),
            expert: None,
            oracle_regime: false,
            pov_relation: None,
            unified,
        }
    }

    fn synthetic_doc() -> GroundTruthDoc {
        use super::super::model::{
            GroundTruthDemo, GroundTruthPlayer, GroundTruthRound, GroundTruthTeam, GroundTruthTeams,
        };
        let player = GroundTruthPlayer {
            steamid: Some("p1".into()),
            name: Some("redacted".into()),
            side: Some(Side::CT),
            pre_buy_money: Some(2000.0),
            post_buy_money: Some(500.0),
            spent: Some(1500.0),
            equip_value: Some(1400.0),
            actual_tag: Some("half".into()),
            alive_at_end: Some(true),
            inventory: vec!["pistol".into()],
            end_cash_observed: Some(650.0),
            end_cash: Some(650.0),
            next_pre_buy: Some(1500.0),
            ..Default::default()
        };
        let team = GroundTruthTeam {
            side: Some(Side::CT),
            structure_tag: Some("half".into()),
            totals: super::super::model::GroundTruthTeamTotals {
                pre_buy_money: Some(2000.0),
                post_buy_money: Some(500.0),
                spent: Some(1500.0),
                equip_value: Some(1400.0),
                end_cash: Some(650.0),
                ..Default::default()
            },
            players: BTreeMap::from([("p1".to_string(), player)]),
            ..Default::default()
        };
        let round = GroundTruthRound {
            round: 1,
            half_start: false,
            winner: Some(Side::CT),
            teams: GroundTruthTeams {
                ct: team,
                ..Default::default()
            },
            ..Default::default()
        };
        GroundTruthDoc {
            demo: GroundTruthDemo {
                file: Some("synthetic.dem".into()),
                map: Some("de_test".into()),
                ..Default::default()
            },
            rounds: vec![round],
            ..Default::default()
        }
    }

    #[test]
    fn builds_metric_truth_and_player_deltas_for_review() {
        let record = synthetic_record();
        let doc = synthetic_doc();
        let model = EconomyModel::builtin();
        let review = build_round_review(&record, &doc, &doc.rounds[0], &model, 1).unwrap();
        assert_eq!(review.schema, REVIEW_SCHEMA);
        assert_eq!(
            review.team.metric_deltas[METRIC_PRE_BUY_MONEY].delta,
            Some(0.0)
        );
        assert_eq!(
            review.team.metric_deltas[METRIC_POST_BUY_MONEY].delta,
            Some(-100.0)
        );
        assert_eq!(
            review.team.metric_deltas[METRIC_POST_BUY_MONEY].band_covered,
            Some(true)
        );
        assert_eq!(review.team.tag_match, Some(true));
        assert_eq!(review.players.len(), 1);
        assert_eq!(review.players[0].status, ReviewPlayerStatus::Matched);
        assert_eq!(
            review.players[0].truth.as_ref().unwrap().metrics[METRIC_POST_BUY_MONEY].value,
            500.0
        );
        assert_eq!(
            review.players[0].truth.as_ref().unwrap().metrics[METRIC_ROUND_END_CASH]
                .basis
                .as_deref(),
            Some("observed")
        );
        assert!(review.severity_score > 0.0);
    }

    #[test]
    fn flags_missing_extra_and_unresolved_player_rows() {
        let mut record = synthetic_record();
        let doc = synthetic_doc();
        let model = EconomyModel::builtin();
        record.unified.players.clear();
        let review = build_round_review(&record, &doc, &doc.rounds[0], &model, 1).unwrap();
        assert_eq!(review.players.len(), 1);
        assert_eq!(review.players[0].status, ReviewPlayerStatus::Missing);
        assert!(review
            .review_flags
            .iter()
            .any(|flag| flag.contains("missing_prediction")));

        let mut record = synthetic_record();
        record.unified.players[0].identified = false;
        record.unified.players[0].player_id = None;
        record.unified.players[0].name = None;
        let review = build_round_review(&record, &doc, &doc.rounds[0], &model, 1).unwrap();
        let statuses: Vec<_> = review.players.iter().map(|row| row.status).collect();
        assert!(statuses.contains(&ReviewPlayerStatus::Unresolved));
        assert!(statuses.contains(&ReviewPlayerStatus::Missing));
    }

    #[test]
    fn review_writer_writes_deterministic_jsonl_and_markdown() {
        let record = synthetic_record();
        let doc = synthetic_doc();
        let model = EconomyModel::builtin();
        let review = build_round_review(&record, &doc, &doc.rounds[0], &model, 1).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "gegenschlag-review-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut writer = ReviewWriter::create(&dir, 10).unwrap();
        writer.write_record(&review).unwrap();
        writer.finish().unwrap();
        let jsonl = std::fs::read_to_string(dir.join(REVIEW_ROUNDS_FILE)).unwrap();
        let parsed: RoundReviewRecord =
            serde_json::from_str(jsonl.lines().next().unwrap()).unwrap();
        assert_eq!(parsed, review);
        let markdown = std::fs::read_to_string(dir.join(REVIEW_MARKDOWN_FILE)).unwrap();
        assert!(markdown.contains("## Top discrepancies"));
        assert!(markdown.contains("postBuyMoney"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
