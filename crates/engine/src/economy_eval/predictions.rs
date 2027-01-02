//! Unified prediction record schema, baseline runner (existing expert →
//! unified assembler) and truth/prediction → metric-event preparation.

use super::metrics::{
    ClassEvent, ClassKind, CoherenceEvent, CoverageEvent, NumericEvent, RecordEvents, Scope,
    CORE_METRICS,
};
use super::model::{
    GroundTruthDoc, GroundTruthPlayer, GroundTruthRound, PovInfo, RegimeSpec, RoundFrames,
};
use crate::core::calibration::EconomyModel;
use crate::core::economy_estimation::estimates::{
    CategoricalEstimate, EconomyEstimate, ModelVersions, NumericEstimate, METRIC_EQUIP_VALUE,
    METRIC_POST_BUY_MONEY, METRIC_PRE_BUY_MONEY, METRIC_ROUND_END_CASH, METRIC_SPENT,
    TAG_PLAYER_BUY, TAG_TEAM_BUY,
};
use crate::core::economy_estimation::observations::{
    EconomyObservation, EconomyObservationBatch, RoundObservationSnapshot,
};
use crate::core::economy_estimation::strategies::{
    EconomyEstimator, EstimateOptions, EstimateRequest, StrategyContext, StrategyRegistry,
};
use crate::core::economy_estimation::subjects::{
    EconomyPerspective, EconomySubject, ResolvedSubject,
};
use crate::core::economy_estimation::unified::coherence::is_player_additive_metric;
use crate::core::economy_estimation::unified::{
    assemble_unified_baseline, assemble_unified_posterior, blend_expert_estimates,
    CapabilityThresholds, EvidenceCompiler, JointPosteriorConfig, MixtureContext, PostureBand,
    UnifiedAssembleInput, UnifiedAssemblerConfig, UnifiedBandCalibration, UnifiedEconomyEstimate,
    UNIFIED_CONTRACT_VERSION, UNIFIED_JOINT_VERSION, UNIFIED_MIXTURE_STRATEGY_ID,
};
use crate::core::enemy_economy::seed_for_session;
use crate::core::loadout::BuyTag;
use crate::core::provenance::Source;
use crate::core::rules::Side;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Prediction record schema version.
pub const PREDICTION_SCHEMA: &str = "unified-economy-eval-prediction-v1";
/// Default predictor label for the baseline runner.
pub const BASELINE_PREDICTOR_PREFIX: &str = "unified-baseline";
/// Predictor label for the expert-mixture-only runner.
pub const MIXTURE_PREDICTOR_LABEL: &str = "unified-mixture";
/// Predictor label for the joint-posterior runner.
pub const JOINT_PREDICTOR_LABEL: &str = "unified-joint";

/// Predictor pipeline used by the offline evaluation runner.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EvalPredictorKind {
    /// Single registered expert -> deterministic baseline assembler.
    #[default]
    ExpertBaseline,
    /// Context-weighted expert mixture -> deterministic baseline assembler.
    UnifiedMixture,
    /// Context-weighted expert mixture -> joint posterior + evidence/brackets.
    UnifiedJoint,
}

impl EvalPredictorKind {
    /// Parse CLI predictor name.
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "baseline" | "expert" | "unified-baseline" => Ok(Self::ExpertBaseline),
            "unified-mixture" | "mixture" => Ok(Self::UnifiedMixture),
            "unified-joint" | "joint" => Ok(Self::UnifiedJoint),
            other => Err(format!(
                "invalid predictor '{other}' (expected baseline, unified-mixture or unified-joint)"
            )),
        }
    }

    /// Stable label used in prediction/report records.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ExpertBaseline => "baseline",
            Self::UnifiedMixture => MIXTURE_PREDICTOR_LABEL,
            Self::UnifiedJoint => JOINT_PREDICTOR_LABEL,
        }
    }

    /// Unified estimator version implied by the predictor pipeline.
    pub fn estimator_version(self) -> &'static str {
        match self {
            Self::ExpertBaseline | Self::UnifiedMixture => {
                crate::core::economy_estimation::unified::UNIFIED_ESTIMATOR_VERSION
            }
            Self::UnifiedJoint => UNIFIED_JOINT_VERSION,
        }
    }
}
/// Tolerance (dollars) for point invariants in coherence checks.
pub const COHERENCE_POINT_TOLERANCE: f64 = 1.0;

/// One unified prediction record for a (demo, round, side, regime) cell.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EvalPredictionRecord {
    /// Record schema label.
    #[serde(default = "default_prediction_schema")]
    pub schema: String,
    /// Demo filename.
    pub demo: String,
    /// Demo slug (cache key).
    #[serde(default)]
    pub demo_slug: String,
    /// Map name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map: Option<String>,
    /// Session identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// Round number.
    pub round: u32,
    /// Team side evaluated.
    pub side: Side,
    /// Phase label (usually `freeze_end`).
    #[serde(default = "default_phase")]
    pub phase: String,
    /// Evidence regime label.
    pub evidence_regime: String,
    /// Predictor label (e.g. `unified-baseline:generic-rules`).
    pub predictor: String,
    /// Optional expert strategy id used as input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expert: Option<String>,
    /// Whether this is a synthetic/offline-only oracle-like regime.
    #[serde(default)]
    pub oracle_regime: bool,
    /// POV relation (`own`/`enemy`/`neutral`) when a POV exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pov_relation: Option<String>,
    /// Unified team+player estimate.
    pub unified: UnifiedEconomyEstimate,
}

fn default_prediction_schema() -> String {
    PREDICTION_SCHEMA.to_string()
}

fn default_phase() -> String {
    "freeze_end".to_string()
}

impl EvalPredictionRecord {
    /// Canonical key used for duplicate prediction detection and baseline joins.
    pub fn key(&self) -> (String, u32, Side, String, String) {
        (
            if self.demo_slug.trim().is_empty() {
                self.demo.clone()
            } else {
                self.demo_slug.clone()
            },
            self.round,
            self.side,
            self.phase.clone(),
            self.evidence_regime.clone(),
        )
    }
}

/// Normalize a structural buy tag string.
pub fn normalize_buy_tag(value: Option<&str>) -> Option<String> {
    let raw = value?.trim();
    if raw.is_empty() {
        return None;
    }
    let parsed = BuyTag::parse(raw)?;
    match parsed {
        BuyTag::Unknown => None,
        other => Some(other.as_str().to_string()),
    }
}

fn normalize_distribution(distribution: &BTreeMap<String, f64>) -> BTreeMap<String, f64> {
    let mut out = BTreeMap::new();
    for (key, value) in distribution {
        if !value.is_finite() || *value < 0.0 {
            continue;
        }
        let lower = key.trim().to_ascii_lowercase();
        if lower.is_empty() {
            continue;
        }
        *out.entry(lower).or_insert(0.0) += *value;
    }
    out
}

fn categorical_event(
    kind: ClassKind,
    truth: Option<String>,
    estimate: Option<&CategoricalEstimate>,
) -> Option<ClassEvent> {
    let truth = truth?;
    let (pred_point, pred_distribution, abstained) = match estimate {
        Some(estimate) => (
            estimate
                .point
                .as_deref()
                .map(|value| value.trim().to_ascii_lowercase()),
            normalize_distribution(&estimate.distribution),
            estimate
                .point
                .as_deref()
                .map(|value| value.eq_ignore_ascii_case("unknown"))
                .unwrap_or(false),
        ),
        None => (None, BTreeMap::new(), false),
    };
    Some(ClassEvent {
        kind,
        truth,
        pred_point,
        pred_distribution,
        abstained,
    })
}

fn posture_event(
    kind: ClassKind,
    truth: Option<String>,
    posture: &PostureBand,
) -> Option<ClassEvent> {
    let truth = truth?;
    let pred_point = Some(posture.dominant.as_str().to_string());
    let pred_distribution = normalize_distribution(&posture.distribution);
    let abstained = posture.abstained || posture.dominant.as_str() == "unknown";
    Some(ClassEvent {
        kind,
        truth,
        pred_point,
        pred_distribution,
        abstained,
    })
}

/// Provisional reference posture label derived from true pre-buy cash using
/// the same price-table capability thresholds as the baseline policy. This is
/// a rule-derived reference, not empirical ground truth.
pub fn reference_posture_label(
    money: f64,
    side: Side,
    roster_scale: u32,
    prices: &crate::core::rules::PriceTable,
) -> &'static str {
    if !money.is_finite() {
        return "unknown";
    }
    let thresholds = CapabilityThresholds::from_prices(side, roster_scale.max(1), prices);
    if money >= thresholds.half {
        "could_buy"
    } else if money >= thresholds.force {
        "has_to_force"
    } else {
        "cannot_buy"
    }
}

pub(crate) fn player_truth_metric(player: &GroundTruthPlayer, key: &str) -> Option<f64> {
    match key {
        METRIC_PRE_BUY_MONEY => player.pre_buy_money,
        METRIC_POST_BUY_MONEY => player.post_buy_money,
        METRIC_SPENT => player.spent,
        METRIC_EQUIP_VALUE => player.equip_value,
        METRIC_ROUND_END_CASH => player.end_cash_observed.or(player.end_cash),
        "nextPreBuyMoney" => player.next_pre_buy,
        _ => None,
    }
}

fn sum_player_metric(team: &super::model::GroundTruthTeam, key: &str) -> Option<f64> {
    let mut sum = 0.0;
    let mut found = false;
    for player in team.players.values() {
        if let Some(value) = player_truth_metric(player, key) {
            sum += value;
            found = true;
        }
    }
    found.then_some(sum)
}

pub(crate) fn team_truth_metric(team: &super::model::GroundTruthTeam, key: &str) -> Option<f64> {
    let totals = &team.totals;
    let direct = match key {
        METRIC_PRE_BUY_MONEY => totals.pre_buy_money,
        METRIC_POST_BUY_MONEY => totals.post_buy_money,
        METRIC_SPENT => totals.spent,
        METRIC_EQUIP_VALUE => totals.equip_value,
        METRIC_ROUND_END_CASH => totals.end_cash,
        "teamIncome" => totals.team_income,
        _ => None,
    };
    direct.or_else(|| sum_player_metric(team, key))
}

pub(crate) fn truth_player_name_index(
    players: &BTreeMap<String, GroundTruthPlayer>,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (key, player) in players {
        if let Some(name) = player.name.as_deref() {
            let lower = name.trim().to_ascii_lowercase();
            if !lower.is_empty() {
                out.entry(lower).or_insert_with(|| key.clone());
            }
        }
    }
    out
}

pub(crate) fn find_truth_player_index(
    players: &BTreeMap<String, GroundTruthPlayer>,
    name_index: &BTreeMap<String, String>,
    player_id: Option<&str>,
    name: Option<&str>,
) -> Option<String> {
    if let Some(id) = player_id
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
    {
        for (key, player) in players {
            let key_lower = key.trim().to_ascii_lowercase();
            let player_id_lower = player
                .steamid
                .as_deref()
                .map(|value| value.trim().to_ascii_lowercase());
            if key_lower == id || player_id_lower.as_deref() == Some(id.as_str()) {
                return Some(key.clone());
            }
        }
    }
    if let Some(name) = name
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
    {
        if let Some(key) = name_index.get(&name) {
            return Some(key.clone());
        }
    }
    None
}

fn finite(value: Option<f64>) -> Option<f64> {
    value.filter(|value| value.is_finite())
}

pub(crate) fn metric_bounds(metric: &NumericEstimate) -> Option<(f64, f64)> {
    let low = finite(metric.low).or_else(|| finite(metric.point))?;
    let high = finite(metric.high).or_else(|| finite(metric.point))?;
    Some(if low <= high {
        (low, high)
    } else {
        (high, low)
    })
}

fn is_capped_cash_metric(key: &str) -> bool {
    matches!(
        key,
        METRIC_PRE_BUY_MONEY
            | METRIC_POST_BUY_MONEY
            | METRIC_SPENT
            | METRIC_ROUND_END_CASH
            | "nextPreBuyMoney"
            | "nextRoundPreBuyMoney"
            | "nextRoundPostBuyMoney"
            | "nextRoundSpent"
    )
}

fn check_metrics_sanity(
    metrics: &BTreeMap<String, NumericEstimate>,
    cap: f64,
    coherence: &mut CoherenceEvent,
) {
    for (key, metric) in metrics {
        if metric
            .point
            .map(|value| !value.is_finite())
            .unwrap_or(false)
            || metric.low.map(|value| !value.is_finite()).unwrap_or(false)
            || metric.high.map(|value| !value.is_finite()).unwrap_or(false)
        {
            coherence.non_finite += 1;
        }
        let Some((low, high)) = metric_bounds(metric) else {
            continue;
        };
        if low < 0.0 || high < 0.0 {
            coherence.negative_bounds += 1;
        }
        if let (Some(raw_low), Some(raw_high)) = (finite(metric.low), finite(metric.high)) {
            if raw_low > raw_high {
                coherence.inverted_bands += 1;
            }
        }
        if let Some(point) = finite(metric.point) {
            if point < low - COHERENCE_POINT_TOLERANCE || point > high + COHERENCE_POINT_TOLERANCE {
                coherence.point_outside_band += 1;
            }
        }
        if is_capped_cash_metric(key) && high > cap + COHERENCE_POINT_TOLERANCE {
            coherence.cap_exceeded += 1;
        }
    }
    // Cross-metric rules: spent <= pre, post <= pre, pre == post + spent.
    let point = |key: &str| metrics.get(key).and_then(|metric| finite(metric.point));
    if let (Some(pre), Some(post), Some(spent)) = (
        point(METRIC_PRE_BUY_MONEY),
        point(METRIC_POST_BUY_MONEY),
        point(METRIC_SPENT),
    ) {
        if spent > pre + COHERENCE_POINT_TOLERANCE {
            coherence.spent_exceeds_pre += 1;
        }
        if post > pre + COHERENCE_POINT_TOLERANCE {
            coherence.post_exceeds_pre += 1;
        }
        if (pre - (post + spent)).abs() > COHERENCE_POINT_TOLERANCE {
            coherence.pre_post_spent_mismatch += 1;
        }
    }
}

fn check_team_player_coherence(
    unified: &UnifiedEconomyEstimate,
    roster_size: u32,
    coherence: &mut CoherenceEvent,
) {
    let complete = unified.unknown_slots == 0 && unified.players.len() as u32 == roster_size.max(1);
    for (key, team_metric) in &unified.team.metrics {
        if !is_player_additive_metric(key) {
            continue;
        }
        let Some((team_low, team_high)) = metric_bounds(team_metric) else {
            continue;
        };
        let known: Vec<(f64, f64, Option<f64>)> = unified
            .players
            .iter()
            .filter_map(|row| {
                let metric = row.metrics.get(key)?;
                let (low, high) = metric_bounds(metric)?;
                Some((low, high, finite(metric.point)))
            })
            .collect();
        if known.is_empty() {
            continue;
        }
        coherence.team_player_checked += 1;
        let metric_acc = coherence.per_metric.entry(key.clone()).or_default();
        metric_acc.checked += 1;
        let sum_low: f64 = known.iter().map(|(low, _, _)| *low).sum();
        let sum_high: f64 = known.iter().map(|(_, high, _)| *high).sum();
        let all_points: Option<f64> = known
            .iter()
            .try_fold(0.0, |acc, (_, _, point)| point.map(|value| acc + value));
        if complete && known.len() == unified.players.len() {
            if let (Some(team_point), Some(sum_point)) = (finite(team_metric.point), all_points) {
                if (team_point - sum_point).abs() > COHERENCE_POINT_TOLERANCE {
                    coherence.team_player_point_mismatch += 1;
                    metric_acc.point_mismatch += 1;
                }
            }
            if team_high < sum_low - COHERENCE_POINT_TOLERANCE
                || team_low > sum_high + COHERENCE_POINT_TOLERANCE
            {
                coherence.team_player_band_disjoint += 1;
                metric_acc.band_disjoint += 1;
            }
        } else if sum_low > team_high + COHERENCE_POINT_TOLERANCE {
            coherence.team_player_partial_impossible += 1;
            metric_acc.partial_impossible += 1;
        }
    }
}

/// Prepare scoring events for one prediction record against a ground-truth round.
///
/// Pure/in-memory: no IO, no mutation of the prediction or ground truth.
pub fn prepare_record_events(
    record: &EvalPredictionRecord,
    _doc: &GroundTruthDoc,
    round: &GroundTruthRound,
    model: &EconomyModel,
    default_roster_size: u32,
) -> Result<RecordEvents, String> {
    if record.round != round.round {
        return Err(format!(
            "prediction round {} does not match ground-truth round {}",
            record.round, round.round
        ));
    }
    let side = record.side;
    let unified = &record.unified;
    let team_truth = round.teams.get(side);
    let roster_size = if unified.coverage.roster_size > 0 {
        unified.coverage.roster_size
    } else {
        default_roster_size.max(1)
    };
    let mut numeric: Vec<NumericEvent> = Vec::new();
    let mut class: Vec<ClassEvent> = Vec::new();

    let team_truth_tag = normalize_buy_tag(team_truth.structure_tag.as_deref());
    let mut team_metric_keys: BTreeSet<String> =
        CORE_METRICS.iter().map(|k| (*k).to_string()).collect();
    team_metric_keys.extend(unified.team.metrics.keys().cloned());
    for key in team_metric_keys {
        let Some(truth) = team_truth_metric(team_truth, &key) else {
            continue;
        };
        numeric.push(NumericEvent {
            scope: Scope::Team,
            metric: key.clone(),
            truth,
            pred: unified.team.metrics.get(&key).cloned(),
            truth_tag: team_truth_tag.clone(),
        });
    }
    if let Some(event) = categorical_event(
        ClassKind::TeamBuyTag,
        team_truth_tag.clone(),
        unified.team.tags.get(TAG_TEAM_BUY),
    ) {
        class.push(event);
    }
    let team_truth_posture = team_truth
        .totals
        .pre_buy_money
        .or_else(|| team_truth_metric(team_truth, METRIC_PRE_BUY_MONEY))
        .map(|money| reference_posture_label(money, side, roster_size, &model.prices).to_string());
    if let Some(event) = posture_event(
        ClassKind::TeamPosture,
        team_truth_posture,
        &unified.team.posture,
    ) {
        class.push(event);
    }

    // Player matching and coverage accounting.
    let truth_players = &team_truth.players;
    let name_index = truth_player_name_index(truth_players);
    let mut matched_truth: BTreeMap<String, bool> = truth_players
        .keys()
        .map(|key| (key.clone(), false))
        .collect();
    let mut coverage = CoverageEvent {
        player_truth_rows: truth_players.len() as u64,
        unknown_slots: unified.unknown_slots,
        roster_complete: unified.unknown_slots == 0
            && unified.players.len() as u32 == roster_size.max(1),
        conflicts: unified.diagnostics.conflicts.len() as u64,
        unknowns: unified.unknowns.len() as u64
            + unified.team.unknowns.len() as u64
            + unified
                .players
                .iter()
                .map(|row| row.unknowns.len() as u64)
                .sum::<u64>(),
        team_posture_abstained: unified.team.posture.abstained
            || unified.team.posture.dominant.as_str() == "unknown",
        ..Default::default()
    };

    let mut duplicate_rows = 0u64;
    for row in &unified.players {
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
            coverage.player_unresolved_rows += 1;
            continue;
        }
        let Some(truth_key) = find_truth_player_index(
            truth_players,
            &name_index,
            row.player_id.as_deref(),
            row.name.as_deref(),
        ) else {
            coverage.player_extra_rows += 1;
            continue;
        };
        if *matched_truth.get(&truth_key).unwrap_or(&false) {
            coverage.player_duplicate_rows += 1;
            duplicate_rows += 1;
            continue;
        }
        matched_truth.insert(truth_key.clone(), true);
        coverage.player_matched_rows += 1;
        let Some(player_truth) = truth_players.get(&truth_key) else {
            continue;
        };
        let player_truth_tag = normalize_buy_tag(player_truth.actual_tag.as_deref());
        let mut player_metric_keys: BTreeSet<String> =
            CORE_METRICS.iter().map(|k| (*k).to_string()).collect();
        player_metric_keys.extend(row.metrics.keys().cloned());
        for key in player_metric_keys {
            let Some(truth) = player_truth_metric(player_truth, &key) else {
                continue;
            };
            numeric.push(NumericEvent {
                scope: Scope::Player,
                metric: key.clone(),
                truth,
                pred: row.metrics.get(&key).cloned(),
                truth_tag: player_truth_tag.clone(),
            });
        }
        if let Some(event) = categorical_event(
            ClassKind::PlayerBuyTag,
            player_truth_tag.clone(),
            row.tags.get(TAG_PLAYER_BUY),
        ) {
            class.push(event);
        }
        let player_truth_posture = player_truth
            .pre_buy_money
            .map(|money| reference_posture_label(money, side, 1, &model.prices).to_string());
        if let Some(event) =
            posture_event(ClassKind::PlayerPosture, player_truth_posture, &row.posture)
        {
            coverage.player_posture_checked += 1;
            if event.abstained {
                coverage.player_posture_abstained += 1;
            }
            class.push(event);
        }
    }

    // Truth players with no matched predicted row are counted as missing
    // prediction coverage; their truth values are scored as missing rather than zero.
    for (key, matched) in &matched_truth {
        if *matched {
            continue;
        }
        coverage.player_missing_rows += 1;
        let Some(player_truth) = truth_players.get(key) else {
            continue;
        };
        let player_truth_tag = normalize_buy_tag(player_truth.actual_tag.as_deref());
        for key in CORE_METRICS {
            let Some(truth) = player_truth_metric(player_truth, key) else {
                continue;
            };
            numeric.push(NumericEvent {
                scope: Scope::Player,
                metric: (*key).to_string(),
                truth,
                pred: None,
                truth_tag: player_truth_tag.clone(),
            });
        }
        if let Some(event) =
            categorical_event(ClassKind::PlayerBuyTag, player_truth_tag.clone(), None)
        {
            class.push(event);
        }
        let player_truth_posture = player_truth
            .pre_buy_money
            .map(|money| reference_posture_label(money, side, 1, &model.prices).to_string());
        if let Some(truth) = player_truth_posture {
            class.push(ClassEvent {
                kind: ClassKind::PlayerPosture,
                truth,
                pred_point: None,
                pred_distribution: BTreeMap::new(),
                abstained: false,
            });
            coverage.player_posture_checked += 1;
        }
    }

    coverage.roster_complete = coverage.roster_complete
        && coverage.player_extra_rows == 0
        && coverage.player_missing_rows == 0
        && coverage.player_unresolved_rows == 0
        && coverage.player_duplicate_rows == 0;

    // Coherence/impossibility checks are independent of truth.
    let mut coherence = CoherenceEvent::default();
    coherence.duplicate_player_rows += duplicate_rows;
    let player_cap = model.rules.money_cap.max(0) as f64;
    let team_cap = player_cap * roster_size.max(1) as f64;
    check_metrics_sanity(&unified.team.metrics, team_cap, &mut coherence);
    for row in &unified.players {
        check_metrics_sanity(&row.metrics, player_cap, &mut coherence);
    }
    check_team_player_coherence(unified, roster_size, &mut coherence);
    coherence.finalize_record_flag();

    Ok(RecordEvents {
        numeric,
        class,
        coverage,
        coherence,
    })
}

// ---------------------------------------------------------------------------
// Baseline runner: existing expert output → unified assembler
// ---------------------------------------------------------------------------

/// Build a strategy context from the built-in economy model.
pub fn strategy_context_for(model: &EconomyModel) -> StrategyContext {
    let behavior = model
        .enemy_behavior
        .clone()
        .unwrap_or_else(crate::core::enemy_economy::EnemyBehaviorCalibration::builtin);
    StrategyContext {
        rules: model.rules.clone(),
        behavior,
        calibration_version: model.calibration.version.clone(),
        ruleset_version: model.rules.ruleset_version.clone(),
        model_source: model.source.clone(),
        overlay: None,
        future_outcome_model: model.future_outcome_model.clone(),
        forecast_interval_calibration: model.forecast_interval_calibration.clone(),
    }
}

/// Runner that feeds an existing registered expert's estimate + causal
/// observations through the deterministic unified baseline assembler.
pub struct BaselineRunner<'a> {
    /// Active economy model (rules/prices/calibrations).
    pub model: &'a EconomyModel,
    /// Strategy registry (built-in arms).
    pub registry: &'a StrategyRegistry,
    /// Shared strategy context.
    pub context: &'a StrategyContext,
    /// Expert strategy id (default `generic-rules`).
    pub expert: String,
    /// Deterministic particle count for particle experts.
    pub particles: usize,
    /// Unified assembler config.
    pub assembler_config: UnifiedAssemblerConfig,
    /// Predictor pipeline mode.
    pub predictor_kind: EvalPredictorKind,
    /// Joint posterior configuration (used in `UnifiedJoint` mode).
    pub joint_config: JointPosteriorConfig,
}

impl<'a> BaselineRunner<'a> {
    /// Construct a baseline runner with default assembler config.
    pub fn new(
        model: &'a EconomyModel,
        registry: &'a StrategyRegistry,
        context: &'a StrategyContext,
        expert: impl Into<String>,
        particles: usize,
    ) -> Self {
        Self {
            model,
            registry,
            context,
            expert: expert.into(),
            particles,
            assembler_config: UnifiedAssemblerConfig::default(),
            predictor_kind: EvalPredictorKind::ExpertBaseline,
            joint_config: JointPosteriorConfig::default(),
        }
    }

    /// Select the evaluation predictor pipeline.
    pub fn with_predictor_kind(mut self, predictor_kind: EvalPredictorKind) -> Self {
        self.predictor_kind = predictor_kind;
        self
    }

    /// Override the joint posterior configuration (joint mode only).
    pub fn with_joint_config(mut self, joint_config: JointPosteriorConfig) -> Self {
        self.joint_config = joint_config;
        self
    }

    /// Build one unified prediction record for a (demo, round, side, regime) cell.
    #[allow(clippy::too_many_arguments)]
    pub fn predict_round(
        &self,
        demo_slug: &str,
        demo_file: &str,
        map: Option<&str>,
        session: Option<&str>,
        doc: &GroundTruthDoc,
        round: &GroundTruthRound,
        side: Side,
        regime: &RegimeSpec,
        frames: &BTreeMap<u32, RoundFrames>,
        pov: Option<&PovInfo>,
    ) -> Result<EvalPredictionRecord, String> {
        let Some(round_frames) = frames.get(&round.round) else {
            return Err(format!("no observation frame for round {}", round.round));
        };
        let current = round_frames.freeze.clone();
        let mut history: Vec<RoundObservationSnapshot> = Vec::new();
        for (number, frame) in frames {
            if *number < round.round {
                history.push(frame.completed.clone());
            }
        }
        let pov_side = pov.and_then(|p| doc.pov_side(round, p));
        let perspective = EconomyPerspective {
            local_side: pov_side,
            local_player_id: pov.map(|p| p.id.clone()),
            local_player_name: pov.and_then(|p| p.name.clone()),
            enemy_side: pov_side.map(Side::opposite),
        };
        let subject = EconomySubject::Team { side };
        let resolved = ResolvedSubject::Team { side };
        let direct_observation = current.players.iter().any(|row| {
            matches!(row.source, Source::Gsi | Source::Manual)
                && row.side.map(|s| s == side).unwrap_or(true)
                && (row.money.is_some() || row.equipment_value.is_some())
        }) || current.scoreboard.iter().any(|row| {
            matches!(row.source, Source::Gsi | Source::Manual)
                && row.side.map(|s| s == side).unwrap_or(true)
                && (row.money.is_some() || row.equipment_value.is_some())
        });
        let base_request = |strategy: &str, seed: u64| EstimateRequest {
            round: round.round,
            perspective: perspective.clone(),
            subjects: vec![subject.clone()],
            history: history.clone(),
            observations: current.clone(),
            manual: Default::default(),
            options: EstimateOptions {
                strategy: Some(strategy.to_string()),
                particles: self.particles,
                seed,
                ..Default::default()
            },
        };
        let team_estimate_owned: EconomyEstimate = match self.predictor_kind {
            EvalPredictorKind::ExpertBaseline => {
                let mut estimator: Box<dyn EconomyEstimator> = self
                    .registry
                    .create_estimator(Some(&self.expert), self.context)
                    .map_err(|err| format!("create expert '{}': {err}", self.expert))?;
                let seed = seed_for_session(
                    &format!("{demo_slug}:{}", regime.name),
                    pov.map(|p| p.id.as_str()).unwrap_or("unknown"),
                    &self.expert,
                );
                let response = estimator
                    .estimate(&base_request(&self.expert, seed))
                    .map_err(|err| format!("expert '{}' estimate failed: {err}", self.expert))?;
                response
                    .estimates
                    .into_iter()
                    .find(|estimate| estimate.resolved == resolved)
                    .ok_or_else(|| {
                        format!(
                            "expert '{}' returned no team estimate for side {} round {}",
                            self.expert,
                            side.as_str(),
                            round.round
                        )
                    })?
            }
            EvalPredictorKind::UnifiedMixture | EvalPredictorKind::UnifiedJoint => {
                let active_roster_count = if current.roster_complete == Some(true) {
                    let mut keys = BTreeSet::new();
                    for entry in &current.roster {
                        if entry.side.is_some() && entry.side != Some(side) {
                            continue;
                        }
                        if let Some(key) = entry
                            .player_id
                            .as_deref()
                            .or(entry.name.as_deref())
                            .map(|value| value.trim().to_ascii_lowercase())
                            .filter(|value| !value.is_empty())
                        {
                            keys.insert(key);
                        }
                    }
                    (!keys.is_empty()).then_some(keys.len())
                } else {
                    None
                };
                let short_handed_complete =
                    active_roster_count.map(|count| count < 5).unwrap_or(false);
                let candidate_ids: Vec<String> = self
                    .registry
                    .estimator_descriptors()
                    .into_iter()
                    .filter_map(|descriptor| {
                        self.registry
                            .create_estimator(Some(&descriptor.id), self.context)
                            .ok()
                            .filter(|estimator| estimator.supports(&subject))
                            .map(|_| descriptor.id)
                    })
                    .filter(|id| !short_handed_complete || id == "generic-rules")
                    .collect();
                let mut proposals = Vec::new();
                for id in &candidate_ids {
                    let mut estimator = self
                        .registry
                        .create_estimator(Some(id), self.context)
                        .map_err(|err| format!("create expert '{id}': {err}"))?;
                    let seed = seed_for_session(
                        &format!("{demo_slug}:{}", regime.name),
                        pov.map(|p| p.id.as_str()).unwrap_or("unknown"),
                        id,
                    );
                    if let Ok(response) = estimator.estimate(&base_request(id, seed)) {
                        if let Some(estimate) = response
                            .estimates
                            .into_iter()
                            .find(|estimate| estimate.resolved == resolved)
                        {
                            proposals.push(estimate);
                        }
                    }
                }
                if proposals.is_empty() {
                    return Err(format!(
                        "expert mixture returned no team estimate for side {} round {}",
                        side.as_str(),
                        round.round
                    ));
                }
                let mixture_context = MixtureContext {
                    manual_active: false,
                    direct_observation,
                    history_rounds: frames
                        .keys()
                        .filter(|number| **number < round.round)
                        .count() as u32,
                };
                blend_expert_estimates(
                    subject.clone(),
                    resolved.clone(),
                    round.round,
                    "freeze_end",
                    &proposals,
                    &mixture_context,
                )
                .unwrap_or_else(|| proposals[0].clone())
            }
        };
        let input = UnifiedAssembleInput {
            round: round.round,
            side,
            phase: "freeze_end",
            team_estimate: Some(&team_estimate_owned),
            player_estimates: &[],
            observations: Some(&current),
            rules: &self.model.rules,
            prices: &self.model.prices,
        };
        let unified = match self.predictor_kind {
            EvalPredictorKind::ExpertBaseline | EvalPredictorKind::UnifiedMixture => {
                assemble_unified_baseline(&input, &self.assembler_config)
            }
            EvalPredictorKind::UnifiedJoint => {
                let calibration = UnifiedBandCalibration::builtin();
                let mut joint_config = self.joint_config.clone();
                let default_factor = calibration.band_inflation_for("default").max(1.0e-6);
                let regime_factor = calibration.band_inflation_for(&regime.name);
                joint_config.band_inflation *= regime_factor / default_factor;
                let evidence_view = compile_causal_snapshot_evidence(&current, round.round);
                assemble_unified_posterior(
                    &input,
                    &self.assembler_config,
                    evidence_view.as_ref(),
                    &joint_config,
                )
            }
        };
        let predictor_label = match self.predictor_kind {
            EvalPredictorKind::ExpertBaseline => {
                format!("{BASELINE_PREDICTOR_PREFIX}:{}", self.expert)
            }
            EvalPredictorKind::UnifiedMixture => MIXTURE_PREDICTOR_LABEL.to_string(),
            EvalPredictorKind::UnifiedJoint => JOINT_PREDICTOR_LABEL.to_string(),
        };
        let expert_label = match self.predictor_kind {
            EvalPredictorKind::ExpertBaseline => self.expert.clone(),
            EvalPredictorKind::UnifiedMixture => UNIFIED_MIXTURE_STRATEGY_ID.to_string(),
            EvalPredictorKind::UnifiedJoint => UNIFIED_JOINT_VERSION.to_string(),
        };
        let pov_relation = pov_side.map(|local_side| {
            if local_side == side {
                "own".to_string()
            } else {
                "enemy".to_string()
            }
        });
        Ok(EvalPredictionRecord {
            schema: PREDICTION_SCHEMA.to_string(),
            demo: demo_file.to_string(),
            demo_slug: demo_slug.to_string(),
            map: map.map(str::to_string),
            session: session.map(str::to_string),
            round: round.round,
            side,
            phase: "freeze_end".to_string(),
            evidence_regime: regime.name.clone(),
            predictor: predictor_label,
            expert: Some(expert_label),
            oracle_regime: regime.is_oracle(),
            pov_relation,
            unified,
        })
    }
}

fn compile_causal_snapshot_evidence(
    current: &RoundObservationSnapshot,
    round: u32,
) -> Option<crate::core::economy_estimation::unified::EvidenceView> {
    if current.kills.is_empty() {
        return None;
    }
    let mut compiler = EvidenceCompiler::new();
    let mut as_of_ms = 0u64;
    for (index, kill) in current.kills.iter().enumerate() {
        let observed_at_ms = kill.observed_at_ms.unwrap_or(0);
        as_of_ms = as_of_ms.max(observed_at_ms);
        let moment = kill
            .moment
            .clone()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "live".to_string());
        let confidence = if kill.confidence.is_finite() && (0.0..=1.0).contains(&kill.confidence) {
            kill.confidence
        } else {
            0.5
        };
        let batch = EconomyObservationBatch {
            batch_id: format!("eval-round-{round}-kill-{index}"),
            round,
            moment,
            observed_at_ms,
            source: kill.source,
            channel: "eval_causal_killfeed".to_string(),
            confidence,
            observations: vec![EconomyObservation::Kill(kill.clone())],
        };
        let _ = compiler.ingest_economy_batch(&batch, &[]);
    }
    Some(compiler.compile_round(round, as_of_ms))
}

/// Build a minimal prediction record from a serialized unified estimate (for
/// external/shadow adapters that already emit the unified contract).
pub fn wrap_unified_estimate(
    unified: UnifiedEconomyEstimate,
    demo: &str,
    demo_slug: &str,
    map: Option<&str>,
    session: Option<&str>,
    evidence_regime: &str,
    predictor: &str,
) -> EvalPredictionRecord {
    EvalPredictionRecord {
        schema: PREDICTION_SCHEMA.to_string(),
        demo: demo.to_string(),
        demo_slug: demo_slug.to_string(),
        map: map.map(str::to_string),
        session: session.map(str::to_string),
        round: unified.round,
        side: unified.side,
        phase: unified.phase.clone(),
        evidence_regime: evidence_regime.to_string(),
        predictor: predictor.to_string(),
        expert: None,
        oracle_regime: false,
        pov_relation: None,
        unified,
    }
}

/// Contract metadata for a prediction record (for validation/diagnostics).
pub fn record_contract_version(record: &EvalPredictionRecord) -> &str {
    if record.unified.versions.contract_version.trim().is_empty() {
        UNIFIED_CONTRACT_VERSION
    } else {
        record.unified.versions.contract_version.as_str()
    }
}

/// Build a default `ModelVersions` value for external adapters (helper).
pub fn baseline_versions(model: &EconomyModel) -> ModelVersions {
    ModelVersions {
        strategy_id: "generic-rules".to_string(),
        estimator_version: crate::core::economy_estimation::unified::UNIFIED_ESTIMATOR_VERSION
            .to_string(),
        calibration_version: model.calibration.version.clone(),
        ruleset_version: model.rules.ruleset_version.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::economy_estimation::unified::{
        PostureBand, PostureLabel, UnifiedCoverage, UnifiedDiagnostics, UnifiedPlayerRow,
        UnifiedTeamSummary, UnifiedVersions,
    };
    use crate::core::provenance::{Confidence, Source};
    use std::collections::BTreeMap;

    fn metric(point: f64, low: f64, high: f64) -> NumericEstimate {
        NumericEstimate::new(
            Some(point),
            Some(low),
            Some(high),
            Source::Inferred,
            Confidence::Low,
            crate::core::economy_estimation::estimates::EstimateBasis::CalibratedPrior,
        )
    }

    fn empty_posture(label: &str) -> PostureBand {
        PostureBand {
            distribution: BTreeMap::from([("could_buy".into(), 0.5), (label.into(), 0.5)]),
            capability_distribution: BTreeMap::new(),
            dominant: if label == "has_to_force" {
                PostureLabel::HasToForce
            } else {
                PostureLabel::Unknown
            },
            confidence: 0.5,
            abstained: label == "unknown",
            policy_version: "test".into(),
            basis_metric: None,
            assumptions: vec![],
        }
    }

    fn record_with(
        team: UnifiedTeamSummary,
        players: Vec<UnifiedPlayerRow>,
    ) -> EvalPredictionRecord {
        let unified = UnifiedEconomyEstimate {
            round: 1,
            side: Side::CT,
            phase: "freeze_end".into(),
            team,
            players,
            unknown_slots: 0,
            evidence: Default::default(),
            assumptions: vec![],
            unknowns: vec![],
            confidence: Confidence::Low,
            coverage: UnifiedCoverage {
                roster_size: 1,
                known_players: 1,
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
            schema: PREDICTION_SCHEMA.into(),
            demo: "synthetic.dem".into(),
            demo_slug: "synthetic".into(),
            map: Some("de_test".into()),
            session: Some("synthetic-synthetic".into()),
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

    #[test]
    fn coherence_detects_team_player_mismatch_and_impossible_bands() {
        let mut player_metrics = BTreeMap::new();
        player_metrics.insert("postBuyMoney".to_string(), metric(100.0, 50.0, 150.0));
        let player = UnifiedPlayerRow {
            slot: None,
            player_id: Some("p1".into()),
            name: None,
            side: Side::CT,
            identified: true,
            identity_confidence: Confidence::High,
            metrics: player_metrics,
            tags: BTreeMap::new(),
            posture: empty_posture("could_buy"),
            source: Source::Inferred,
            confidence: Confidence::Low,
            basis: crate::core::economy_estimation::estimates::EstimateBasis::CalibratedPrior,
            assumptions: vec![],
            unknowns: vec![],
        };
        let mut team_metrics = BTreeMap::new();
        team_metrics.insert("postBuyMoney".to_string(), metric(500.0, 400.0, 600.0));
        let mut inverted = metric(-10.0, 0.0, 20.0);
        inverted.low = Some(10.0);
        inverted.high = Some(5.0);
        team_metrics.insert("spent".to_string(), inverted);
        let mut negative = metric(0.0, -5.0, 10.0);
        negative.low = Some(-5.0);
        negative.high = Some(10.0);
        team_metrics.insert("equipValue".to_string(), negative);
        let team = UnifiedTeamSummary {
            side: Side::CT,
            metrics: team_metrics,
            tags: BTreeMap::new(),
            posture: empty_posture("unknown"),
            source: Source::Inferred,
            confidence: Confidence::Low,
            basis: crate::core::economy_estimation::estimates::EstimateBasis::CalibratedPrior,
            assumptions: vec![],
            unknowns: vec![],
        };
        let record = record_with(team, vec![player]);
        let mut coherence = CoherenceEvent::default();
        check_metrics_sanity(&record.unified.team.metrics, 80_000.0, &mut coherence);
        for row in &record.unified.players {
            check_metrics_sanity(&row.metrics, 16_000.0, &mut coherence);
        }
        check_team_player_coherence(&record.unified, 1, &mut coherence);
        coherence.finalize_record_flag();
        assert!(coherence.team_player_band_disjoint >= 1);
        assert!(coherence.negative_bounds >= 1);
        assert!(coherence.inverted_bands >= 1);
        assert!(coherence.has_violation);
    }

    #[test]
    fn partial_roster_arbitrary_subtraction_is_not_flagged_but_impossible_lower_bound_is() {
        let mut player_metrics = BTreeMap::new();
        player_metrics.insert("postBuyMoney".to_string(), metric(400.0, 400.0, 400.0));
        let player = UnifiedPlayerRow {
            slot: None,
            player_id: Some("p1".into()),
            name: None,
            side: Side::CT,
            identified: true,
            identity_confidence: Confidence::High,
            metrics: player_metrics,
            tags: BTreeMap::new(),
            posture: empty_posture("could_buy"),
            source: Source::Inferred,
            confidence: Confidence::Low,
            basis: crate::core::economy_estimation::estimates::EstimateBasis::CalibratedPrior,
            assumptions: vec![],
            unknowns: vec![],
        };
        let mut team_metrics = BTreeMap::new();
        team_metrics.insert("postBuyMoney".to_string(), metric(500.0, 500.0, 600.0));
        let mut team = UnifiedTeamSummary {
            side: Side::CT,
            metrics: team_metrics,
            tags: BTreeMap::new(),
            posture: empty_posture("could_buy"),
            source: Source::Inferred,
            confidence: Confidence::Low,
            basis: crate::core::economy_estimation::estimates::EstimateBasis::CalibratedPrior,
            assumptions: vec![],
            unknowns: vec![],
        };
        let mut record = record_with(team.clone(), vec![player.clone()]);
        record.unified.unknown_slots = 0;
        record.unified.coverage.roster_size = 2;
        let mut coherence = CoherenceEvent::default();
        check_team_player_coherence(&record.unified, 2, &mut coherence);
        assert_eq!(coherence.team_player_partial_impossible, 0);
        // Contradictory team band below known player lower bound.
        team.metrics
            .insert("postBuyMoney".to_string(), metric(300.0, 200.0, 350.0));
        let record = record_with(team, vec![player]);
        let mut record = record;
        record.unified.coverage.roster_size = 2;
        let mut coherence = CoherenceEvent::default();
        check_team_player_coherence(&record.unified, 2, &mut coherence);
        assert_eq!(coherence.team_player_partial_impossible, 1);
    }

    #[test]
    fn reference_posture_uses_price_table_thresholds() {
        let prices = crate::core::rules::PriceTable::default();
        let thresholds = CapabilityThresholds::from_prices(Side::CT, 1, &prices);
        assert_eq!(
            reference_posture_label(thresholds.half, Side::CT, 1, &prices),
            "could_buy"
        );
        assert_eq!(
            reference_posture_label(thresholds.force, Side::CT, 1, &prices),
            "has_to_force"
        );
        assert_eq!(
            reference_posture_label(0.0, Side::CT, 1, &prices),
            "cannot_buy"
        );
    }
}
