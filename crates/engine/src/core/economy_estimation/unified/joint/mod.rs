//! Deterministic joint team + player posterior for the unified estimator.
//!
//! This implements the core of ADR-010 / plan Wave 2 Agent D:
//!
//! * one seeded joint sample represents every active roster slot on a side,
//!   including explicit unknown/unresolved slots;
//! * team metrics are derived as the sum of the same sample's player slots
//!   (never an independent team point estimate or naive subtraction);
//! * existing expert mixture/rule outputs and deterministic observations form
//!   the prior proposal;
//! * causal kill evidence and compiled scoreboard brackets are applied once as
//!   hard constraints / confidence-scaled likelihoods to the joint belief;
//! * bands, unknown-slot residuals and posture distributions are read from the
//!   same posterior samples, with explicit fallback to the deterministic
//!   baseline assembler when inputs are too sparse.

pub mod constraints;

use super::assembler::{
    assemble_unified_baseline_with_evidence, unknown_posture_for, UnifiedAssembleInput,
};
use super::band::{derive_posture_from_samples, derive_subject_posture, PosturePolicy};
use super::coherence::{is_player_additive_metric, sanitize_metrics, summarize_metrics_provenance};
use super::contract::{
    PostureBand, UnifiedAssemblerConfig, UnifiedConflict, UnifiedCoverage, UnifiedDiagnostics,
    UnifiedEconomyEstimate, UnifiedPlayerRow, UnifiedTeamSummary, UnifiedVersions,
    UNIFIED_BAND_POLICY_VERSION, UNIFIED_CONTRACT_VERSION,
};
use super::evidence::EvidenceView;
use super::evidence_factors::{
    derive_kill_evidence_factors, KillEvidenceFactors, KillRewardStatus, PersonalSaveStatus,
};
use crate::core::economy_estimation::estimates::{
    EstimateBasis, EstimationUnknown, ModelVersions, NumericEstimate, PlayerEconomyEstimate,
    WeightedSamples, METRIC_EQUIP_VALUE, METRIC_NEXT_PRE_BUY_MONEY, METRIC_POST_BUY_MONEY,
    METRIC_PRE_BUY_MONEY, METRIC_ROUND_END_CASH, METRIC_SPENT,
};
use crate::core::economy_estimation::observations::{
    source_priority, RoundObservationSnapshot, MOMENT_FREEZE_END,
};
use crate::core::enemy_economy::behavior::{hash_seed, mix_seed};
use crate::core::provenance::{Confidence, Source};
use crate::core::rules::{PriceTable, RuleTable, Side};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Version of the deterministic joint posterior implementation.
pub const UNIFIED_JOINT_VERSION: &str = "unified-economy-joint-2026.01.4";
/// Method label emitted by the joint posterior assembler.
pub const UNIFIED_JOINT_METHOD: &str = "deterministic_joint_particle_posterior";
/// Default deterministic seed base for joint posterior sampling.
pub const UNIFIED_JOINT_SEED: u64 = 0x4747_5343_4a4f_494e;

/// Configuration for the deterministic joint ensemble.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct JointPosteriorConfig {
    /// Number of seeded posterior samples per side (clamped `32..=2048`).
    pub sample_count: usize,
    /// Deterministic base seed mixed with round/side/roster identity.
    pub seed: u64,
    /// Lower posterior quantile for numeric bands (default 0.1).
    pub band_low_quantile: f64,
    /// Upper posterior quantile for numeric bands (default 0.9).
    pub band_high_quantile: f64,
    /// Optional calibration inflation around posterior quantile bands
    /// (default 1.0; offline calibration policy version should be recorded by
    /// callers that change this).
    pub band_inflation: f64,
    /// Minimum sigma/scale (dollars) for team-prior and scoreboard likelihoods.
    pub observation_sigma_floor: f64,
    /// Apply compiled causal kill evidence to the joint belief.
    pub apply_kill_evidence: bool,
    /// Apply scoreboard bracket money/equity/KDA constraints.
    pub apply_scoreboard_brackets: bool,
    /// Version label recorded in diagnostics/output assumptions.
    pub calibration_version: Option<String>,
}

impl Default for JointPosteriorConfig {
    fn default() -> Self {
        let calibration = super::calibration::UnifiedBandCalibration::builtin();
        Self {
            sample_count: 256,
            seed: UNIFIED_JOINT_SEED,
            band_low_quantile: 0.1,
            band_high_quantile: 0.9,
            band_inflation: calibration.band_inflation_for("default"),
            observation_sigma_floor: 150.0,
            apply_kill_evidence: true,
            apply_scoreboard_brackets: true,
            calibration_version: Some(calibration.version.clone()),
        }
    }
}

/// One deterministic joint sample over a side's active + unknown slots.
#[derive(Clone, Debug)]
pub(crate) struct JointSlotState {
    metrics: BTreeMap<String, f64>,
    alive: Option<bool>,
    personal_save_possible: Option<bool>,
    weapon_use_evidence: Option<String>,
    kill_reward_applied: i32,
}

#[derive(Clone, Debug)]
pub(crate) struct JointSample {
    slots: Vec<JointSlotState>,
    log_weight: f64,
    weight: f64,
}

#[derive(Clone, Debug, Default)]
struct SlotTemplate {
    slot: u32,
    player_id: Option<String>,
    name: Option<String>,
    keys: Vec<String>,
    identified: bool,
    identity_confidence: Confidence,
    metrics: BTreeMap<String, NumericEstimate>,
    tags: BTreeMap<String, crate::core::economy_estimation::estimates::CategoricalEstimate>,
    basis: EstimateBasis,
    assumptions: Vec<String>,
    unknowns: Vec<EstimationUnknown>,
    is_unknown_slot: bool,
}

#[derive(Clone, Debug, Default)]
struct SlotEvidenceAction {
    died_in_round: bool,
    kill_reward: i32,
    weapon_use: Option<String>,
}

#[derive(Clone, Debug)]
struct MonetaryUpdate {
    slot_index: usize,
    metric_key: String,
    value: f64,
    sigma: f64,
}

#[derive(Clone, Debug, Default)]
struct BracketPlan {
    monetary_updates: Vec<MonetaryUpdate>,
    death_slots: BTreeSet<usize>,
    used_brackets: bool,
}

fn finite(value: Option<f64>) -> Option<f64> {
    value.filter(|value| value.is_finite())
}

fn metric_range(metric: &NumericEstimate) -> Option<(f64, f64)> {
    let low = finite(metric.low).or_else(|| finite(metric.point))?;
    let high = finite(metric.high).or_else(|| finite(metric.point))?;
    Some(if low <= high {
        (low, high)
    } else {
        (high, low)
    })
}

fn exact_or_band_range(metric: &NumericEstimate) -> Option<(f64, f64)> {
    if matches!(metric.source, Source::Gsi | Source::Manual) {
        if let Some(point) = finite(metric.point) {
            return Some((point, point));
        }
    }
    metric_range(metric)
}

fn push_unique(values: &mut Vec<String>, value: String) {
    if !value.is_empty() && !values.iter().any(|existing| existing == &value) {
        values.push(value);
    }
}

fn push_unknown(values: &mut Vec<EstimationUnknown>, value: EstimationUnknown) {
    if !values
        .iter()
        .any(|existing| existing.path == value.path && existing.reason == value.reason)
    {
        values.push(value);
    }
}

fn normalize_key(value: Option<&str>) -> Option<String> {
    value
        .map(|text| text.trim().to_ascii_lowercase())
        .filter(|text| !text.is_empty())
}

fn downgrade_confidence(confidence: Confidence) -> Confidence {
    match confidence {
        Confidence::High => Confidence::Medium,
        Confidence::Medium => Confidence::Low,
        Confidence::Low | Confidence::Unknown => confidence,
    }
}

/// Small deterministic SplitMix64 PRNG. No floating-point/platform randomness.
struct Rng {
    state: u64,
}

impl Rng {
    fn new(seed: u64) -> Self {
        Self {
            state: seed ^ 0x9e37_79b9_7f4a_7c15,
        }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn next_f64(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) / ((1u64 << 53) as f64)
    }

    fn uniform(&mut self, low: f64, high: f64) -> f64 {
        if !low.is_finite() || !high.is_finite() {
            return low.max(high);
        }
        let (low, high) = if low <= high {
            (low, high)
        } else {
            (high, low)
        };
        if (high - low).abs() <= f64::EPSILON {
            return low;
        }
        low + (high - low) * self.next_f64()
    }
}

fn sample_seed(base: u64, round: u32, side: Side, target_side_identity: &str) -> u64 {
    mix_seed(
        base,
        mix_seed(
            round as u64,
            mix_seed(side as u64, hash_seed(target_side_identity)),
        ),
    )
}

fn bracket_moment_is_freeze(moment: &str) -> bool {
    let normalized = moment.trim().to_ascii_lowercase();
    normalized == "freeze_end" || normalized == "freeze"
}

fn template_from_row(row: &UnifiedPlayerRow, index: u32) -> SlotTemplate {
    let mut keys = Vec::new();
    if let Some(id) = normalize_key(row.player_id.as_deref()) {
        keys.push(id);
    }
    if let Some(name) = normalize_key(row.name.as_deref()) {
        if !keys.contains(&name) {
            keys.push(name);
        }
    }
    SlotTemplate {
        slot: row.slot.unwrap_or(index),
        player_id: row.player_id.clone(),
        name: row.name.clone(),
        keys,
        identified: row.identified,
        identity_confidence: row.identity_confidence,
        metrics: row.metrics.clone(),
        tags: row.tags.clone(),
        basis: row.basis,
        assumptions: row.assumptions.clone(),
        unknowns: row.unknowns.clone(),
        is_unknown_slot: false,
    }
}

fn find_slot_by_keys(templates: &[SlotTemplate], keys: &[String]) -> Option<usize> {
    for key in keys {
        if let Some(index) = templates
            .iter()
            .position(|template| !template.is_unknown_slot && template.keys.contains(key))
        {
            return Some(index);
        }
    }
    None
}

fn initial_direct_alive(
    template: &SlotTemplate,
    observations: Option<&RoundObservationSnapshot>,
    target_side: Side,
) -> Option<bool> {
    let observations = observations?;
    let mut found: Option<(u8, bool)> = None;
    let consider = |found: &mut Option<(u8, bool)>,
                    player_id: Option<&str>,
                    name: Option<&str>,
                    side: Option<Side>,
                    moment: Option<&str>,
                    source: Source,
                    alive: Option<bool>| {
        if !matches!(source, Source::Gsi | Source::Manual)
            || !side.map(|side| side == target_side).unwrap_or(true)
            || !moment
                .map(|moment| {
                    let m = moment.trim().to_ascii_lowercase();
                    m == MOMENT_FREEZE_END || m == "freeze"
                })
                .unwrap_or(true)
        {
            return;
        }
        let Some(alive) = alive else {
            return;
        };
        let matches = normalize_key(player_id)
            .map(|key| template.keys.contains(&key))
            .unwrap_or(false)
            || normalize_key(name)
                .map(|key| template.keys.contains(&key))
                .unwrap_or(false);
        if !matches {
            return;
        }
        let rank = source_priority(source);
        if found.map(|(existing, _)| rank > existing).unwrap_or(true) {
            *found = Some((rank, alive));
        }
    };
    for player in &observations.players {
        consider(
            &mut found,
            player.player_id.as_deref(),
            player.name.as_deref(),
            player.side,
            player.moment.as_deref(),
            player.source,
            player.alive,
        );
    }
    for row in &observations.scoreboard {
        consider(
            &mut found,
            row.player_id.as_deref(),
            row.name.as_deref(),
            row.side,
            row.moment.as_deref(),
            row.source,
            row.alive,
        );
    }
    found.map(|(_, alive)| alive)
}

fn precompute_evidence_actions(
    factors: Option<&KillEvidenceFactors>,
    target_side: Side,
    templates: &[SlotTemplate],
    unknowns: &mut Vec<String>,
    notes: &mut Vec<String>,
) -> Vec<SlotEvidenceAction> {
    let mut actions = vec![SlotEvidenceAction::default(); templates.len()];
    let Some(factors) = factors else {
        return actions;
    };
    let mut matched_deaths = 0u32;
    let mut matched_rewards = 0u32;
    let mut matched_weapon_use = 0u32;
    if factors.claims.is_empty() {
        // Support manually constructed factors maps in tests/adapters.
        for victim_key in factors.resolved_victim_deaths.keys() {
            let key = victim_key.trim().to_ascii_lowercase();
            if let Some(index) = find_slot_by_keys(templates, &[key]) {
                actions[index].died_in_round = true;
                matched_deaths += 1;
            }
        }
        for (killer_key, amount) in &factors.kill_reward_by_killer {
            let key = killer_key.trim().to_ascii_lowercase();
            if let Some(index) = find_slot_by_keys(templates, &[key]) {
                actions[index].kill_reward = actions[index].kill_reward.saturating_add(*amount);
                matched_rewards += 1;
            }
        }
    } else {
        for claim in &factors.claims {
            if claim.victim_death.personal_save_status == PersonalSaveStatus::Impossible
                && claim
                    .victim_side
                    .map(|side| side == target_side)
                    .unwrap_or(true)
            {
                if let Some(victim_key) = claim.victim_identity_key.as_deref() {
                    let key = victim_key.trim().to_ascii_lowercase();
                    if let Some(index) = find_slot_by_keys(templates, std::slice::from_ref(&key)) {
                        actions[index].died_in_round = true;
                        matched_deaths += 1;
                    } else if claim.victim_side == Some(target_side) {
                        unknowns.push(format!(
                            "kill claim {} resolved victim '{key}' on target side but no matching roster slot; death constraint withheld",
                            claim.claim_id
                        ));
                    }
                }
            }
            if claim
                .killer_side
                .map(|side| side == target_side)
                .unwrap_or(true)
            {
                if let Some(weapon) = claim
                    .killer_weapon_use
                    .as_ref()
                    .filter(|weapon| weapon.weapon_known)
                {
                    if let Some(killer_key) = claim.killer_identity_key.as_deref() {
                        let key = killer_key.trim().to_ascii_lowercase();
                        if let Some(index) =
                            find_slot_by_keys(templates, std::slice::from_ref(&key))
                        {
                            if actions[index].weapon_use.is_none() {
                                actions[index].weapon_use = Some(
                                    weapon
                                        .weapon_canonical
                                        .clone()
                                        .or_else(|| weapon.weapon_raw.clone())
                                        .unwrap_or_else(|| "unknown".to_string()),
                                );
                            }
                            matched_weapon_use += 1;
                        }
                    }
                }
                if claim.kill_reward.status == KillRewardStatus::Known {
                    if let (Some(killer_key), Some(amount)) = (
                        claim.killer_identity_key.as_deref(),
                        claim.kill_reward.amount,
                    ) {
                        let key = killer_key.trim().to_ascii_lowercase();
                        if let Some(index) =
                            find_slot_by_keys(templates, std::slice::from_ref(&key))
                        {
                            actions[index].kill_reward =
                                actions[index].kill_reward.saturating_add(amount);
                            matched_rewards += 1;
                        } else if claim.killer_side == Some(target_side) {
                            unknowns.push(format!(
                                "kill claim {} resolved killer '{key}' on target side but no matching roster slot; kill reward withheld",
                                claim.claim_id
                            ));
                        }
                    }
                }
            }
        }
    }
    if matched_deaths > 0
        || matched_rewards > 0
        || matched_weapon_use > 0
        || !factors.unknown_kill_reward_claim_ids.is_empty()
    {
        notes.push(format!(
            "joint kill evidence update: {} resolved death constraint(s), {} kill reward attribution(s), {} weapon-use observation(s), {} unknown/conflicted reward claim(s); assists receive no reward and death does not zero team equipment",
            matched_deaths,
            matched_rewards,
            matched_weapon_use,
            factors.unknown_kill_reward_claim_ids.len()
        ));
    }
    actions
}

fn plan_brackets(
    compilation: &constraints::ScoreboardCompilation,
    observations: Option<&RoundObservationSnapshot>,
    target_side: Side,
    templates: &[SlotTemplate],
    round: u32,
    config: &JointPosteriorConfig,
    conflicts: &mut Vec<UnifiedConflict>,
    constraints: &mut Vec<String>,
    notes: &mut Vec<String>,
) -> BracketPlan {
    let mut plan = BracketPlan::default();
    if let Some(observations) = observations {
        if observations.round != round {
            conflicts.push(UnifiedConflict {
                path: "scoreboard.brackets.round".to_string(),
                metric: None,
                kind: "scoreboard_round_mismatch".to_string(),
                message: format!(
                    "scoreboard brackets for round {} do not match requested round {}; brackets ignored",
                    observations.round, round
                ),
            });
            return plan;
        }
    }
    for conflict in &compilation.conflicts {
        conflicts.push(conflict.clone());
    }
    for note in &compilation.notes {
        push_unique(notes, note.clone());
    }
    let mut brackets: Vec<&constraints::ScoreboardBracket> = compilation.brackets.iter().collect();
    brackets.sort_by(|a, b| {
        a.observed_at_ms
            .unwrap_or(0)
            .cmp(&b.observed_at_ms.unwrap_or(0))
            .then_with(|| a.moment.cmp(&b.moment))
    });
    let mut previous_kda: BTreeMap<usize, (Option<i32>, Option<i32>, Option<i32>)> =
        BTreeMap::new();
    let mut monetary: BTreeMap<(usize, String, String), MonetaryUpdate> = BTreeMap::new();
    let mut mid_round_note_emitted = false;
    for bracket in brackets {
        if bracket.round != round {
            continue;
        }
        plan.used_brackets = true;
        let freeze = bracket_moment_is_freeze(&bracket.moment);
        for row in &bracket.rows {
            let keys = row.match_keys();
            let Some(slot_index) = find_slot_by_keys(templates, &keys) else {
                continue;
            };
            let previous = previous_kda.entry(slot_index).or_insert((None, None, None));
            for (label, current, slot) in [
                ("kills", row.kills, &mut previous.0),
                ("deaths", row.deaths, &mut previous.1),
                ("assists", row.assists, &mut previous.2),
            ] {
                let Some(current) = current else {
                    continue;
                };
                if let Some(previous_value) = *slot {
                    if current < previous_value {
                        conflicts.push(UnifiedConflict {
                            path: format!(
                                "players[{slot_index}].scoreboardKda.{label}.{}",
                                bracket.moment
                            ),
                            metric: None,
                            kind: "scoreboard_kda_bracket_non_monotonic".to_string(),
                            message: format!(
                                "cumulative scoreboard {label} decreased from {previous_value} to {current} at {}; stale/out-of-order bracket row ignored",
                                bracket.moment
                            ),
                        });
                        continue;
                    }
                    if current > previous_value && label == "deaths" && !freeze {
                        plan.death_slots.insert(slot_index);
                        constraints.push(format!(
                            "scoreboard cumulative deaths bracket for players[{slot_index}] increased {previous_value}->{current} during {}; applied death constraint without weapon-loss inference",
                            bracket.moment
                        ));
                    }
                    if current > previous_value && (label == "kills" || label == "assists") {
                        constraints.push(format!(
                            "scoreboard cumulative {label} bracket for players[{slot_index}] corroborated activity {previous_value}->{current} (no reward fabricated)",
                        ));
                    }
                }
                *slot = Some(current);
            }
            let monetary_fields = [
                (row.money, METRIC_POST_BUY_MONEY, "money"),
                (row.equipment_value, METRIC_EQUIP_VALUE, "equipmentValue"),
                (row.pre_buy_money, METRIC_PRE_BUY_MONEY, "preBuyMoney"),
                (row.spent, METRIC_SPENT, "spent"),
            ];
            let has_monetary = monetary_fields.iter().any(|(value, _, _)| value.is_some());
            if !has_monetary {
                continue;
            }
            if !freeze {
                if !mid_round_note_emitted {
                    push_unique(
                        notes,
                        format!(
                            "mid-round scoreboard money/equipment column observed at '{}'; not treated as freeze-end post-buy fact or exact purchase evidence",
                            bracket.moment
                        ),
                    );
                    mid_round_note_emitted = true;
                }
                continue;
            }
            if matches!(row.source, Source::Gsi | Source::Manual) {
                constraints.push(format!(
                    "scoreboard row for players[{slot_index}] came from {:?}; direct baseline fact already applied and not double-counted by bracket likelihood",
                    row.source
                ));
                continue;
            }
            let confidence = if row.confidence.is_finite() {
                row.confidence.clamp(0.0, 1.0)
            } else {
                0.35
            };
            let sigma =
                config.observation_sigma_floor.max(25.0) + (1.0 - f64::from(confidence)) * 2000.0;
            for (value, metric_key, label) in monetary_fields {
                let Some(value) = value else {
                    continue;
                };
                let key = (slot_index, bracket.moment.clone(), metric_key.to_string());
                let candidate = MonetaryUpdate {
                    slot_index,
                    metric_key: metric_key.to_string(),
                    value: f64::from(value),
                    sigma,
                };
                if let Some(existing) = monetary.get_mut(&key) {
                    if (existing.value - candidate.value).abs() > 1.0 {
                        conflicts.push(UnifiedConflict {
                            path: format!(
                                "players[{slot_index}].scoreboardBracket.{metric_key}@{}.{}",
                                bracket.moment,
                                label
                            ),
                            metric: Some(metric_key.to_string()),
                            kind: "scoreboard_bracket_conflicting_values".to_string(),
                            message: format!(
                                "conflicting scoreboard {label} values {:.0} vs {:.0} for the same slot/moment; latest snapshot retained with tempered confidence",
                                existing.value, candidate.value
                            ),
                        });
                        existing.sigma = candidate.sigma.max(existing.sigma) * 1.5;
                        existing.value = candidate.value;
                    } else {
                        existing.sigma = existing.sigma.min(candidate.sigma);
                    }
                } else {
                    monetary.insert(key, candidate);
                }
            }
            let _ = target_side;
        }
    }
    if !monetary.is_empty() {
        constraints.push(format!(
            "applied {} scoreboard monetary bracket likelihood update(s) (confidence-scaled, correlated snapshots collapsed)",
            monetary.len()
        ));
    }
    if !plan.death_slots.is_empty() {
        constraints.push(format!(
            "scoreboard cumulative bracket marked {} player slot(s) as died in round",
            plan.death_slots.len()
        ));
    }
    plan.monetary_updates = monetary.into_values().collect();
    plan.monetary_updates.sort_by(|a, b| {
        a.slot_index
            .cmp(&b.slot_index)
            .then_with(|| a.metric_key.cmp(&b.metric_key))
    });
    plan
}

/// Re-apply the exact half/OT start-money rule after generic metric
/// projection so a random prior post-buy value above the rule start cannot
/// lift pre-buy cash off the rule value; clamp post to the start and derive
/// spent coherently.
fn enforce_half_start_slot_pre(
    metrics: &mut BTreeMap<String, f64>,
    half_start: Option<i32>,
    cap: f64,
) {
    let Some(start) = half_start else {
        return;
    };
    let start = f64::from(start).clamp(0.0, cap);
    if !metrics.contains_key(METRIC_PRE_BUY_MONEY) {
        return;
    }
    metrics.insert(METRIC_PRE_BUY_MONEY.to_string(), start);
    if let Some(post) = metrics.get_mut(METRIC_POST_BUY_MONEY) {
        *post = (*post).clamp(0.0, start);
        let spent = (start - *post).clamp(0.0, cap);
        metrics.insert(METRIC_SPENT.to_string(), spent);
    } else if metrics.contains_key(METRIC_SPENT) {
        let spent = metrics[METRIC_SPENT].clamp(0.0, start);
        metrics.insert(METRIC_SPENT.to_string(), spent);
        metrics.insert(METRIC_POST_BUY_MONEY.to_string(), (start - spent).max(0.0));
    }
}

/// Sample one slot metric inside its prior band while preserving the expert
/// point as the distribution mean and keeping the conservative envelope's
/// tail support. Sampling uniformly over the full envelope inflates asymmetric
/// bands toward their midpoint; concentrating mass around the point fixes the
/// mean but collapses the posterior quantile band (coverage loss). Instead use
/// endpoint-weighted power tails on each side of the point and solve the side
/// mixture probability so the expected value equals the prior point exactly.
fn sample_metric_within_band(metric: &NumericEstimate, cap: f64, rng: &mut Rng) -> Option<f64> {
    let (low, high) = metric_range(metric)?;
    let low = low.clamp(0.0, cap);
    let high = high.clamp(low, cap);
    if high - low <= 1.0e-9 {
        return Some(low);
    }
    let center = finite(metric.point)
        .or_else(|| finite(metric.median))
        .unwrap_or((low + high) * 0.5)
        .clamp(low, high);
    let left = center - low;
    let right = high - center;
    if left <= 1.0e-9 {
        // A point pinned at the lower bound cannot put mass above it without
        // shifting the mean away from the prior point.
        return Some(low);
    }
    if right <= 1.0e-9 {
        return Some(high);
    }
    // Left-sampled values are `low + left * u^3` (mean `low + left / 4`),
    // right-sampled values are `high - right * u^3` (mean `high - right / 4`).
    // The power tails keep support near both envelope edges instead of
    // shrinking the posterior 80% band toward the point.
    let mean_left = low + left * 0.25;
    let mean_right = high - right * 0.25;
    let p_left = ((mean_right - center) / (mean_right - mean_left)).clamp(0.0, 1.0);
    let value = if rng.next_f64() < p_left {
        low + left * rng.next_f64().powi(3)
    } else {
        high - right * rng.next_f64().powi(3)
    };
    Some(value.clamp(low, high))
}

fn build_slot_states(
    templates: &[SlotTemplate],
    baseline: &UnifiedEconomyEstimate,
    metric_keys: &BTreeSet<String>,
    unknown_ranges: &BTreeMap<String, (f64, f64)>,
    half_start: Option<i32>,
    rules: &RuleTable,
    rng: &mut Rng,
) -> Vec<JointSlotState> {
    let cap = f64::from(rules.money_cap.max(0));
    let unknown_slots = templates
        .iter()
        .filter(|template| template.is_unknown_slot)
        .count();
    let mut states: Vec<JointSlotState> = Vec::with_capacity(templates.len());
    for template in templates {
        let mut metrics = BTreeMap::new();
        if !template.is_unknown_slot {
            for key in metric_keys {
                if half_start.is_some() && key == METRIC_PRE_BUY_MONEY {
                    metrics.insert(key.clone(), f64::from(half_start.unwrap_or(0)));
                    continue;
                }
                if let Some(metric) = template.metrics.get(key) {
                    if let Some(value) = sample_metric_within_band(metric, cap, rng) {
                        metrics.insert(key.clone(), value);
                    }
                }
            }
        } else if half_start.is_some() {
            metrics.insert(
                METRIC_PRE_BUY_MONEY.to_string(),
                f64::from(half_start.unwrap_or(0)),
            );
        }
        constraints::project_player_metrics(&mut metrics, cap);
        states.push(JointSlotState {
            metrics,
            alive: None,
            personal_save_possible: None,
            weapon_use_evidence: None,
            kill_reward_applied: 0,
        });
    }
    if unknown_slots == 0 {
        return states;
    }
    let unknown_indices: Vec<usize> = templates
        .iter()
        .enumerate()
        .filter(|(_, template)| template.is_unknown_slot)
        .map(|(index, _)| index)
        .collect();
    for key in metric_keys {
        if key == METRIC_PRE_BUY_MONEY && half_start.is_some() {
            for index in &unknown_indices {
                states[*index]
                    .metrics
                    .insert(key.clone(), f64::from(half_start.unwrap_or(0)));
            }
            continue;
        }
        let Some((low, high)) = unknown_ranges.get(key).copied() else {
            continue;
        };
        let max_total = cap * unknown_indices.len() as f64;
        let low = low.clamp(0.0, max_total);
        let high = high.clamp(low, max_total);
        let total = rng.uniform(low, high);
        let weights: Vec<f64> = (0..unknown_indices.len())
            .map(|_| rng.next_f64() + 0.05)
            .collect();
        let split = constraints::split_unknown_total(total, unknown_indices.len(), cap, &weights);
        for (offset, index) in unknown_indices.iter().enumerate() {
            states[*index]
                .metrics
                .insert(key.clone(), split.get(offset).copied().unwrap_or(0.0));
        }
    }
    // Unknown-slot metric totals are split independently per key above;
    // restore per-slot cash/spend coherence after all keys exist.
    for state in states.iter_mut() {
        constraints::project_player_metrics(&mut state.metrics, cap);
        enforce_half_start_slot_pre(&mut state.metrics, half_start, cap);
    }
    let _ = (baseline, cap);
    states
}

fn bounds_for_template_metric(template: &SlotTemplate, key: &str, cap: f64) -> Option<(f64, f64)> {
    template
        .metrics
        .get(key)
        .and_then(exact_or_band_range)
        .map(|(low, high)| (low.clamp(0.0, cap), high.clamp(low, cap)))
}

/// Enforce exact zero-width team priors/rules as hard sum constraints on each
/// joint sample. Only non-pinned slots are adjusted within their prior/rules
/// bounds, so direct facts are preserved; feasible exact totals keep a
/// non-degenerate conditional distribution instead of collapsing under a
/// narrow Gaussian importance weight.
fn project_exact_team_totals(
    states: &mut [JointSlotState],
    templates: &[SlotTemplate],
    baseline: &UnifiedEconomyEstimate,
    metric_keys: &BTreeSet<String>,
    half_start: Option<i32>,
    cap: f64,
) {
    for key in metric_keys {
        let Some(metric) = baseline.team.metrics.get(key) else {
            continue;
        };
        let Some((target_low, target_high)) = metric_range(metric) else {
            continue;
        };
        if (target_high - target_low).abs() > 1.0e-9 {
            continue;
        }
        let target = target_low.clamp(0.0, cap * states.len() as f64);
        if states.iter().any(|state| !state.metrics.contains_key(key)) {
            continue;
        }
        let current: f64 = states
            .iter()
            .filter_map(|state| state.metrics.get(key).copied())
            .sum();
        let mut delta = target - current;
        if delta.abs() <= 1.0e-9 {
            continue;
        }
        let mut adjustable: Vec<(usize, f64, f64)> = Vec::new();
        for (index, template) in templates.iter().enumerate() {
            if half_start.is_some() && key == METRIC_PRE_BUY_MONEY {
                continue;
            }
            if template.is_unknown_slot {
                adjustable.push((index, 0.0, cap));
                continue;
            }
            let Some((low, high)) = bounds_for_template_metric(template, key, cap) else {
                continue;
            };
            if (high - low).abs() <= 1.0e-9 {
                continue;
            }
            adjustable.push((index, low, high));
        }
        if adjustable.is_empty() {
            continue;
        }
        let sign = delta.signum();
        let adjustable: Vec<(usize, f64, f64)> = adjustable
            .into_iter()
            .filter(|(index, low, high)| {
                let value = states[*index].metrics.get(key).copied().unwrap_or(0.0);
                if sign > 0.0 {
                    *high > value + 1.0e-9
                } else {
                    value > *low + 1.0e-9
                }
            })
            .collect();
        if adjustable.is_empty() {
            continue;
        }
        let mut iterations = 0usize;
        while delta.abs() > 1.0e-7 && iterations < states.len() * 8 + 8 {
            iterations += 1;
            let active: Vec<(usize, f64, f64)> = adjustable
                .iter()
                .copied()
                .filter(|(index, low, high)| {
                    let value = states[*index].metrics.get(key).copied().unwrap_or(0.0);
                    if delta > 0.0 {
                        *high - value > 1.0e-9
                    } else {
                        value - *low > 1.0e-9
                    }
                })
                .collect();
            if active.is_empty() {
                break;
            }
            let share = delta / active.len() as f64;
            let mut moved = 0.0;
            for (index, low, high) in active {
                let value = states[index].metrics.get(key).copied().unwrap_or(0.0);
                let new_value = if delta > 0.0 {
                    (value + share).min(high)
                } else {
                    (value + share).max(low)
                };
                let applied = new_value - value;
                moved += applied;
                states[index]
                    .metrics
                    .insert(key.clone(), new_value.max(0.0));
            }
            if moved.abs() <= 1.0e-12 {
                break;
            }
            delta -= moved;
            if delta.abs() <= 1.0e-9 {
                break;
            }
        }
    }
}

fn team_sum(sample: &JointSample, key: &str) -> Option<f64> {
    let mut sum = 0.0;
    for slot in &sample.slots {
        let value = slot.metrics.get(key)?;
        sum += *value;
    }
    Some(sum)
}

fn apply_sample_actions(
    sample: &mut JointSample,
    templates: &[SlotTemplate],
    initial_alive: &[Option<bool>],
    actions: &[SlotEvidenceAction],
    bracket_plan: &BracketPlan,
    config: &JointPosteriorConfig,
    cap: f64,
) {
    for (index, slot) in sample.slots.iter_mut().enumerate() {
        let template = &templates[index];
        if template.is_unknown_slot {
            continue;
        }
        slot.alive = initial_alive[index];
        if slot.alive == Some(false) {
            slot.personal_save_possible = Some(false);
        }
        let action = &actions[index];
        if action.died_in_round {
            slot.alive = Some(false);
            slot.personal_save_possible = Some(false);
        }
        if let Some(weapon) = action.weapon_use.as_ref() {
            slot.weapon_use_evidence = Some(weapon.clone());
        }
        if action.kill_reward != 0 {
            slot.kill_reward_applied = action.kill_reward;
            let reward = f64::from(action.kill_reward);
            for key in [METRIC_ROUND_END_CASH, METRIC_NEXT_PRE_BUY_MONEY] {
                if let Some(value) = slot.metrics.get_mut(key) {
                    *value = (*value + reward).clamp(0.0, cap);
                }
            }
            constraints::project_player_metrics(&mut slot.metrics, cap);
        }
    }
    for death_slot in &bracket_plan.death_slots {
        if let Some(slot) = sample.slots.get_mut(*death_slot) {
            if !templates[*death_slot].is_unknown_slot {
                slot.alive = Some(false);
                slot.personal_save_possible = Some(false);
            }
        }
    }
    // Scoreboard monetary likelihood is confidence-scaled; multiple columns
    // in the same bracket are averaged per row so one OCR frame cannot become
    // overconfident merely by showing correlated columns.
    let mut penalty = 0.0_f64;
    let mut fields = 0u32;
    for update in &bracket_plan.monetary_updates {
        let Some(slot) = sample.slots.get(update.slot_index) else {
            continue;
        };
        let Some(value) = slot.metrics.get(&update.metric_key) else {
            continue;
        };
        let sigma = update.sigma.max(config.observation_sigma_floor.max(25.0));
        let diff = (*value - update.value) / sigma;
        penalty += diff * diff;
        fields += 1;
    }
    if fields > 0 {
        let average = penalty / f64::from(fields);
        sample.log_weight += -0.5 * average;
    }
}

fn normalize_weights(samples: &mut [JointSample]) {
    let max_log = samples
        .iter()
        .map(|sample| sample.log_weight)
        .filter(|value| value.is_finite())
        .fold(f64::NEG_INFINITY, f64::max);
    let mut total = 0.0;
    for sample in samples.iter_mut() {
        let weight = if max_log.is_finite() {
            (sample.log_weight - max_log).exp().max(f64::MIN_POSITIVE)
        } else {
            1.0
        };
        sample.weight = if weight.is_finite() { weight } else { 1.0 };
        total += sample.weight;
    }
    if total <= 0.0 || !total.is_finite() {
        let uniform = 1.0 / samples.len().max(1) as f64;
        for sample in samples.iter_mut() {
            sample.weight = uniform;
        }
    } else {
        for sample in samples.iter_mut() {
            sample.weight /= total;
        }
    }
}

fn effective_sample_size(samples: &[JointSample]) -> f64 {
    let sum_sq: f64 = samples
        .iter()
        .map(|sample| sample.weight * sample.weight)
        .sum();
    if sum_sq <= 0.0 {
        0.0
    } else {
        1.0 / sum_sq
    }
}

fn resample_if_degenerate(samples: &mut Vec<JointSample>, rng: &mut Rng, threshold_ratio: f64) {
    let count = samples.len();
    if count == 0 {
        return;
    }
    let ess = effective_sample_size(samples);
    if ess >= (count as f64) * threshold_ratio {
        return;
    }
    let mut cumulative = Vec::with_capacity(count);
    let mut total = 0.0;
    for sample in samples.iter() {
        total += sample.weight;
        cumulative.push(total);
    }
    if total <= 0.0 {
        return;
    }
    let step = total / count as f64;
    let mut start = rng.next_f64() * step;
    let mut cursor = 0usize;
    let mut output = Vec::with_capacity(count);
    for _ in 0..count {
        while cursor + 1 < count && cumulative[cursor] < start {
            cursor += 1;
        }
        let mut clone = samples[cursor].clone();
        clone.weight = 1.0 / count as f64;
        clone.log_weight = 0.0;
        output.push(clone);
        start += step;
    }
    *samples = output;
}

fn samples_to_numeric(
    values: &[(f64, f64)],
    low_q: f64,
    high_q: f64,
    inflation: f64,
    source: Source,
    confidence: Confidence,
    basis: EstimateBasis,
    upper_cap: Option<f64>,
) -> NumericEstimate {
    let mut samples = WeightedSamples::new();
    for (value, weight) in values {
        samples.push(*value, *weight);
    }
    if samples.is_empty() {
        return NumericEstimate::unknown();
    }
    let mut estimate = samples.to_numeric_estimate(
        low_q.clamp(0.0, 1.0),
        high_q.clamp(0.0, 1.0),
        inflation.max(0.05),
        source,
        confidence,
        basis,
    );
    let min = values
        .iter()
        .map(|(value, _)| *value)
        .fold(f64::INFINITY, f64::min);
    let max = values
        .iter()
        .map(|(value, _)| *value)
        .fold(f64::NEG_INFINITY, f64::max);
    if max.is_finite() && min.is_finite() && (max - min).abs() <= 1.0e-9 {
        estimate.point = Some(min);
        estimate.low = Some(min);
        estimate.high = Some(min);
        estimate.median = Some(min);
        estimate.std_dev = Some(0.0);
        estimate.quantiles.insert("p10".to_string(), min);
        estimate.quantiles.insert("p50".to_string(), min);
        estimate.quantiles.insert("p90".to_string(), min);
    }
    if let Some(cap) = upper_cap
        .filter(|cap| cap.is_finite())
        .map(|cap| cap.max(0.0))
    {
        let clamp_value = |value: f64| value.clamp(0.0, cap);
        if let Some(value) = estimate.point.as_mut() {
            *value = clamp_value(*value);
        }
        if let Some(value) = estimate.low.as_mut() {
            *value = clamp_value(*value);
        }
        if let Some(value) = estimate.high.as_mut() {
            *value = clamp_value(*value);
        }
        if let Some(value) = estimate.median.as_mut() {
            *value = clamp_value(*value);
        }
        for value in estimate.quantiles.values_mut() {
            *value = clamp_value(*value);
        }
        if let (Some(low), Some(high)) = (estimate.low, estimate.high) {
            if low > high {
                estimate.low = Some(high);
                estimate.high = Some(low);
            }
        }
        if let Some(point) = estimate.point {
            estimate.low = Some(estimate.low.unwrap_or(point).min(point));
            estimate.high = Some(estimate.high.unwrap_or(point).max(point));
        }
    }
    estimate
}

fn posture_from_slot_samples(
    samples: &[JointSample],
    slot_index: Option<usize>,
    metrics: &BTreeMap<String, NumericEstimate>,
    side: Side,
    roster_scale: u32,
    prices: &PriceTable,
    policy: &PosturePolicy,
) -> PostureBand {
    for key in [
        METRIC_PRE_BUY_MONEY,
        METRIC_POST_BUY_MONEY,
        crate::core::economy_estimation::estimates::METRIC_NEXT_PRE_BUY_MONEY,
    ] {
        let values: Vec<(f64, f64)> = samples
            .iter()
            .filter_map(|sample| {
                let value = match slot_index {
                    Some(index) => sample.slots.get(index)?.metrics.get(key).copied(),
                    None => team_sum(sample, key),
                }?;
                Some((value, sample.weight))
            })
            .collect();
        if !values.is_empty() {
            return derive_posture_from_samples(
                &values,
                Some(key),
                side,
                roster_scale,
                prices,
                policy,
            );
        }
    }
    if metrics
        .values()
        .any(|metric| metric.is_known() || metric.low.is_some() || metric.high.is_some())
    {
        derive_subject_posture(metrics, side, roster_scale, prices, policy)
    } else {
        unknown_posture_for(side, prices, policy)
    }
}

#[allow(clippy::too_many_arguments)]
fn build_player_row(
    template: &SlotTemplate,
    slot_index: usize,
    samples: &[JointSample],
    config: &JointPosteriorConfig,
    policy: &PosturePolicy,
    prices: &PriceTable,
    cap: f64,
    baseline_row: &UnifiedPlayerRow,
    conflicts: &[UnifiedConflict],
    side: Side,
    evidence_action: Option<&SlotEvidenceAction>,
    bracket_death: bool,
) -> UnifiedPlayerRow {
    let mut metrics = BTreeMap::new();
    let mut keys = BTreeSet::new();
    for sample in samples {
        if let Some(slot) = sample.slots.get(slot_index) {
            keys.extend(slot.metrics.keys().cloned());
        }
    }
    for key in keys {
        let values: Vec<(f64, f64)> = samples
            .iter()
            .filter_map(|sample| {
                let value = sample.slots.get(slot_index)?.metrics.get(&key).copied()?;
                Some((value, sample.weight))
            })
            .collect();
        if values.is_empty() {
            continue;
        }
        let prior_metric = template.metrics.get(&key);
        let source = prior_metric
            .map(|metric| metric.source)
            .unwrap_or(Source::Inferred);
        let confidence = prior_metric
            .map(|metric| metric.confidence)
            .unwrap_or(Confidence::Low);
        let basis = prior_metric
            .map(|metric| metric.basis)
            .unwrap_or(template.basis);
        let mut metric = samples_to_numeric(
            &values,
            config.band_low_quantile,
            config.band_high_quantile,
            config.band_inflation,
            source,
            confidence,
            basis,
            Some(cap),
        );
        metric.assumptions.push(format!(
            "joint posterior marginal over {} seeded sample(s) under {} (team metrics derive from the same samples)",
            samples.len(),
            UNIFIED_JOINT_VERSION
        ));
        metrics.insert(key, metric);
    }
    let tags = template.tags.clone();
    let posture =
        posture_from_slot_samples(samples, Some(slot_index), &metrics, side, 1, prices, policy);
    let (mut source, confidence, basis) = summarize_metrics_provenance(&metrics, &tags);
    if source == Source::Unknown {
        source = baseline_row.source;
    }
    let row_conflict = conflicts.iter().any(|conflict| {
        conflict.path.starts_with(&format!("players[{slot_index}]"))
            || conflict.path.contains(&format!(".players[{slot_index}]"))
    });
    let confidence = if row_conflict {
        downgrade_confidence(confidence)
    } else {
        confidence
    };
    let mut assumptions = template.assumptions.clone();
    push_unique(
        &mut assumptions,
        "row metrics/bands are joint-posterior marginals; team totals come from the same joint samples"
            .to_string(),
    );
    if let Some(action) = evidence_action {
        if action.died_in_round {
            push_unique(
                &mut assumptions,
                "causal kill evidence: victim died in round; personal save impossible while dropped-weapon recovery/team weapon loss remains uncertain"
                    .to_string(),
            );
        }
        if let Some(weapon) = action.weapon_use.as_deref() {
            push_unique(
                &mut assumptions,
                format!(
                    "causal kill evidence: weapon '{weapon}' observed at kill time is use evidence only, not purchase/possession/survival proof"
                ),
            );
        }
        if action.kill_reward != 0 {
            push_unique(
                &mut assumptions,
                format!(
                    "causal kill evidence: known kill reward {} attributed only to this resolved killer; assists pay no kill reward",
                    action.kill_reward
                ),
            );
        }
    }
    if bracket_death {
        push_unique(
            &mut assumptions,
            "cumulative scoreboard deaths bracket increased during the round; applied personal death constraint without inferring team weapon loss"
                .to_string(),
        );
    }
    assumptions.push(format!(
        "joint posterior method version {} with {} sample(s)",
        UNIFIED_JOINT_VERSION,
        samples.len()
    ));
    let mut unknowns = template.unknowns.clone();
    if template.identified && template.identity_confidence == Confidence::Unknown {
        unknowns.push(EstimationUnknown {
            path: format!("players[{slot_index}].identity"),
            reason: "player identity confidence is unknown; row remains provisional".to_string(),
            hint: Some("Resolve identity from GSI/scoreboard/killfeed evidence".to_string()),
        });
    }
    UnifiedPlayerRow {
        slot: Some(template.slot),
        player_id: template.player_id.clone(),
        name: template.name.clone(),
        side,
        identified: template.identified,
        identity_confidence: template.identity_confidence,
        metrics,
        tags,
        posture,
        source,
        confidence,
        basis,
        assumptions,
        unknowns,
    }
}

/// One public joint-posterior slot state exposed for downstream sample
/// propagation (for example deterministic next-round forecasting).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct JointPosteriorSlotSample {
    /// Slot index in the side's active/unknown roster ordering.
    pub slot: u32,
    /// Resolved stable player identity key when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub player_id: Option<String>,
    /// Display name when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Whether the slot resolved to an observed/identified player.
    pub identified: bool,
    /// Whether this is an explicit latent unknown roster slot.
    pub is_unknown_slot: bool,
    /// Sampled additive metric values for this slot.
    #[serde(default)]
    pub metrics: BTreeMap<String, f64>,
}

/// One weighted joint-posterior sample over all active/unknown slots.
///
/// Team totals for any metric are the sum over the slots in the same sample;
/// exposing the samples lets forecast rules propagate correlated team/player
/// uncertainty without collapsing to independent marginal bands first.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct JointPosteriorSample {
    /// Normalized posterior sample weight.
    pub weight: f64,
    /// Active/unknown slots for the sampled side.
    #[serde(default)]
    pub slots: Vec<JointPosteriorSlotSample>,
}

/// Assemble one deterministic joint posterior unified estimate.
///
/// The deterministic baseline assembler runs first to validate/canonicalize
/// expert mixture priors, roster rows, direct facts, half-start rules and
/// unknown-slot residuals. The joint sampler then draws seeded samples,
/// applies kill evidence and scoreboard brackets once, and derives all
/// team/player bands and postures from the same weighted samples.
pub fn assemble_unified_posterior(
    input: &UnifiedAssembleInput<'_>,
    assembler_config: &UnifiedAssemblerConfig,
    evidence_view: Option<&EvidenceView>,
    joint_config: &JointPosteriorConfig,
) -> UnifiedEconomyEstimate {
    assemble_unified_posterior_with_samples(input, assembler_config, evidence_view, joint_config).0
}

/// Assemble one deterministic joint posterior estimate together with the
/// public weighted roster samples used to derive it. Fallback to the
/// deterministic baseline returns an empty sample vector.
pub fn assemble_unified_posterior_with_samples(
    input: &UnifiedAssembleInput<'_>,
    assembler_config: &UnifiedAssemblerConfig,
    evidence_view: Option<&EvidenceView>,
    joint_config: &JointPosteriorConfig,
) -> (UnifiedEconomyEstimate, Vec<JointPosteriorSample>) {
    let mut baseline =
        assemble_unified_baseline_with_evidence(input, assembler_config, evidence_view);

    let metric_keys_from_baseline = |baseline: &UnifiedEconomyEstimate| -> BTreeSet<String> {
        let mut keys = BTreeSet::new();
        for key in baseline.team.metrics.keys() {
            if is_player_additive_metric(key) {
                keys.insert(key.clone());
            }
        }
        for row in &baseline.players {
            for key in row.metrics.keys() {
                if is_player_additive_metric(key) {
                    keys.insert(key.clone());
                }
            }
        }
        for key in baseline.diagnostics.unknown_slot_metrics.keys() {
            if is_player_additive_metric(key) {
                keys.insert(key.clone());
            }
        }
        keys
    };
    let mut metric_keys = metric_keys_from_baseline(&baseline);
    let half_start = input.rules.start_money_for_round(input.round);
    if half_start.is_some() {
        metric_keys.insert(METRIC_PRE_BUY_MONEY.to_string());
    }
    let has_explicit_input = input.team_estimate.is_some()
        || !input.player_estimates.is_empty()
        || input.observations.is_some();
    let fallback_reason = if baseline.players.is_empty() && !has_explicit_input {
        Some("no expert/player/team estimates or deterministic observations were available")
    } else if baseline.players.is_empty() && baseline.team.metrics.is_empty() {
        Some("no player rows or team metrics were available for joint sampling")
    } else if metric_keys.is_empty() {
        Some("no additive numeric metrics were available for joint sampling")
    } else if baseline.team.metrics.is_empty() && baseline.unknown_slots > 0 {
        Some("partial roster without a team-level prior cannot derive a coherent team total")
    } else {
        None
    };
    if let Some(reason) = fallback_reason {
        push_unique(
            &mut baseline.diagnostics.notes,
            format!("joint posterior fallback to deterministic baseline: {reason}"),
        );
        return (baseline, Vec::new());
    }

    let roster_size = baseline
        .coverage
        .roster_size
        .max(1)
        .max(baseline.players.len() as u32);
    if baseline.players.len() as u32 > assembler_config.roster_size.max(1) {
        baseline.diagnostics.conflicts.push(UnifiedConflict {
            path: "coverage.rosterSize".to_string(),
            metric: None,
            kind: "roster_exceeds_assumed_size".to_string(),
            message: format!(
                "{} known player rows exceed configured roster size {}; joint team sum includes all differentiated rows while recording the roster-size conflict",
                baseline.players.len(),
                assembler_config.roster_size.max(1)
            ),
        });
    }
    let known_count = baseline.players.len();
    let unknown_slots = roster_size.saturating_sub(known_count as u32);
    let mut templates: Vec<SlotTemplate> = baseline
        .players
        .iter()
        .enumerate()
        .map(|(index, row)| template_from_row(row, index as u32))
        .collect();
    for index in 0..unknown_slots {
        templates.push(SlotTemplate {
            slot: (known_count as u32) + index,
            player_id: None,
            name: None,
            keys: Vec::new(),
            identified: false,
            identity_confidence: Confidence::Unknown,
            metrics: BTreeMap::new(),
            tags: BTreeMap::new(),
            basis: EstimateBasis::CalibratedPrior,
            assumptions: vec![format!(
                "explicit unknown roster slot {index} (never merged into a named player or assumed zero)"
            )],
            unknowns: vec![EstimationUnknown {
                path: format!("players[{}].identity", known_count + index as usize),
                reason: "roster slot identity unresolved; latent slot sampled jointly".to_string(),
                hint: Some("Capture scoreboard/killfeed roster identity".to_string()),
            }],
            is_unknown_slot: true,
        });
    }

    // Determine unknown-slot aggregate ranges for each metric key from the
    // baseline residual bands or team priors (never naive point subtraction).
    let cap = f64::from(input.rules.money_cap.max(0));
    let mut unknown_ranges = BTreeMap::new();
    if unknown_slots > 0 {
        for key in &metric_keys {
            if key == METRIC_PRE_BUY_MONEY && half_start.is_some() {
                continue;
            }
            if let Some((low, high)) = baseline
                .diagnostics
                .unknown_slot_metrics
                .get(key)
                .and_then(metric_range)
            {
                unknown_ranges.insert(key.clone(), (low, high));
                continue;
            }
            if let Some((team_low, team_high)) =
                baseline.team.metrics.get(key).and_then(metric_range)
            {
                let all_known_have_key = templates
                    .iter()
                    .filter(|template| !template.is_unknown_slot)
                    .all(|template| template.metrics.contains_key(key));
                if all_known_have_key {
                    let max_total = cap * unknown_slots as f64;
                    let residual_low = (team_low - known_count as f64 * cap)
                        .max(0.0)
                        .min(max_total);
                    let residual_high = team_high.clamp(residual_low, max_total);
                    unknown_ranges.insert(key.clone(), (residual_low, residual_high));
                }
            }
        }
    }

    let bracket_compilation = split_bracket_compilation(input, joint_config);
    let mut bracket_conflicts = Vec::new();
    let mut bracket_constraints = Vec::new();
    let mut bracket_notes = Vec::new();
    let bracket_plan = if joint_config.apply_scoreboard_brackets {
        if let Some(compilation) = bracket_compilation.as_ref() {
            plan_brackets(
                compilation,
                input.observations,
                input.side,
                &templates,
                input.round,
                joint_config,
                &mut bracket_conflicts,
                &mut bracket_constraints,
                &mut bracket_notes,
            )
        } else {
            BracketPlan::default()
        }
    } else {
        BracketPlan::default()
    };

    let factors = evidence_view
        .filter(|view| view.round == input.round)
        .map(|view| derive_kill_evidence_factors(view, input.rules));
    let mut evidence_unknowns = Vec::new();
    let mut evidence_notes = Vec::new();
    let evidence_actions = if joint_config.apply_kill_evidence {
        precompute_evidence_actions(
            factors.as_ref(),
            input.side,
            &templates,
            &mut evidence_unknowns,
            &mut evidence_notes,
        )
    } else {
        Vec::new()
    };
    let initial_alive: Vec<Option<bool>> = templates
        .iter()
        .map(|template| {
            if template.is_unknown_slot {
                None
            } else {
                initial_direct_alive(template, input.observations, input.side)
            }
        })
        .collect();

    let sample_count = joint_config.sample_count.clamp(32, 2048);
    let mut rng = Rng::new(sample_seed(
        joint_config.seed,
        input.round,
        input.side,
        &format!(
            "{}|{}|{}",
            input.side.as_str(),
            roster_size,
            templates
                .iter()
                .map(|template| template.keys.join(","))
                .collect::<Vec<_>>()
                .join(";")
        ),
    ));
    let mut samples: Vec<JointSample> = Vec::with_capacity(sample_count);
    for _ in 0..sample_count {
        let mut slots = build_slot_states(
            &templates,
            &baseline,
            &metric_keys,
            &unknown_ranges,
            half_start,
            input.rules,
            &mut rng,
        );
        project_exact_team_totals(
            &mut slots,
            &templates,
            &baseline,
            &metric_keys,
            half_start,
            cap,
        );
        // Exact team-prior projections can adjust one metric independently;
        // re-establish per-slot `pre = post + spent`/cap coherence before
        // weighting and deriving team sums.
        for slot in slots.iter_mut() {
            constraints::project_player_metrics(&mut slot.metrics, cap);
            enforce_half_start_slot_pre(&mut slot.metrics, half_start, cap);
        }
        let mut sample = JointSample {
            slots,
            log_weight: 0.0,
            weight: 1.0,
        };
        // Team-prior likelihood on the derived sample sum (never an
        // independent team point estimate). Average across metrics to avoid
        // over-counting the same shared expert uncertainty.
        let mut squared = 0.0;
        let mut constrained = 0u32;
        for (key, metric) in &baseline.team.metrics {
            if !is_player_additive_metric(key) {
                continue;
            }
            let Some((team_low, team_high)) = metric_range(metric) else {
                continue;
            };
            let Some(sum) = team_sum(&sample, key) else {
                continue;
            };
            let scale =
                ((team_high - team_low) * 0.5).max(joint_config.observation_sigma_floor.max(25.0));
            let distance = if sum < team_low {
                team_low - sum
            } else if sum > team_high {
                sum - team_high
            } else {
                0.0
            };
            squared += (distance / scale) * (distance / scale);
            constrained += 1;
        }
        if constrained > 0 {
            sample.log_weight += -0.5 * (squared / f64::from(constrained));
        }
        apply_sample_actions(
            &mut sample,
            &templates,
            &initial_alive,
            &evidence_actions,
            &bracket_plan,
            joint_config,
            cap,
        );
        samples.push(sample);
    }
    normalize_weights(&mut samples);
    let ess_before_resample = effective_sample_size(&samples);
    resample_if_degenerate(&mut samples, &mut rng, 0.20);
    let ess_after_resample = effective_sample_size(&samples);

    let policy = PosturePolicy::new(
        UNIFIED_BAND_POLICY_VERSION,
        assembler_config.abstain_threshold.clamp(0.0, 1.0),
    );
    // The joint posterior re-derives and cap-clamps every band itself; cap
    // clamps already recorded on the baseline prior rows are not final-output
    // conflicts (the final sanitize below still records genuine ones).
    let mut conflicts: Vec<UnifiedConflict> = baseline
        .diagnostics
        .conflicts
        .iter()
        .filter(|conflict| conflict.kind != "clamped_to_cap")
        .cloned()
        .collect();
    for conflict in &bracket_conflicts {
        conflicts.push(conflict.clone());
    }
    let mut constraints_applied = baseline.diagnostics.constraints_applied.clone();
    constraints_applied.push(format!(
        "joint posterior sampled {sample_count} seeded candidate(s) with team metrics derived as the sum of the same sample's player slots"
    ));
    for constraint in &bracket_constraints {
        push_unique(&mut constraints_applied, constraint.clone());
    }
    constraints_applied.push(format!(
        "joint posterior effective sample size {:.1} (before resample {:.1})",
        ess_after_resample, ess_before_resample
    ));

    let mut rows = Vec::with_capacity(known_count);
    for (index, template) in templates.iter().enumerate().take(known_count) {
        let baseline_row = &baseline.players[index];
        let side = baseline_row.side;
        let row = build_player_row(
            template,
            index,
            &samples,
            joint_config,
            &policy,
            input.prices,
            cap,
            baseline_row,
            &conflicts,
            side,
            evidence_actions.get(index),
            bracket_plan.death_slots.contains(&index),
        );
        rows.push(row);
    }
    for (index, row) in rows.iter_mut().enumerate() {
        sanitize_metrics(
            &mut row.metrics,
            &format!("players[{index}]"),
            1,
            input.rules,
            &mut conflicts,
            &mut constraints_applied,
        );
    }

    // Team posterior metrics: only keys defined for every slot in every sample
    // satisfy the strict team = sum(player/unknown) invariant.
    let mut team_metrics = BTreeMap::new();
    for key in &metric_keys {
        let complete = samples.iter().all(|sample| {
            sample
                .slots
                .iter()
                .all(|slot| slot.metrics.contains_key(key))
        });
        if !complete {
            push_unique(
                &mut bracket_notes,
                format!(
                    "team metric '{key}' omitted from joint posterior because not every active/unknown slot had a sampled value; no partial-sum team truth fabricated"
                ),
            );
            continue;
        }
        let values: Vec<(f64, f64)> = samples
            .iter()
            .filter_map(|sample| Some((team_sum(sample, key)?, sample.weight)))
            .collect();
        if values.is_empty() {
            continue;
        }
        let prior_metric = baseline.team.metrics.get(key);
        let source = prior_metric
            .map(|metric| metric.source)
            .unwrap_or(Source::Inferred);
        let confidence = prior_metric
            .map(|metric| metric.confidence)
            .unwrap_or(Confidence::Low);
        let basis = prior_metric
            .map(|metric| metric.basis)
            .unwrap_or(EstimateBasis::CalibratedPrior);
        let mut metric = samples_to_numeric(
            &values,
            joint_config.band_low_quantile,
            joint_config.band_high_quantile,
            joint_config.band_inflation,
            source,
            confidence,
            basis,
            Some(cap * roster_size as f64),
        );
        metric.assumptions.push(format!(
            "team metric is the derived sum over the same {} joint sample(s) for all {} active/unknown slots",
            samples.len(),
            templates.len()
        ));
        team_metrics.insert(key.clone(), metric);
    }

    // Unknown-slot residual bands from the same samples (never subtracted
    // from a team point estimate and never assigned to named rows).
    let mut unknown_slot_metrics = BTreeMap::new();
    if unknown_slots > 0 {
        for key in &metric_keys {
            let values: Vec<(f64, f64)> = samples
                .iter()
                .filter_map(|sample| {
                    let mut sum = 0.0;
                    for (index, template) in templates.iter().enumerate() {
                        if !template.is_unknown_slot {
                            continue;
                        }
                        let value = sample.slots.get(index)?.metrics.get(key)?;
                        sum += *value;
                    }
                    Some((sum, sample.weight))
                })
                .collect();
            if values.is_empty() {
                continue;
            }
            let mut metric = samples_to_numeric(
                &values,
                joint_config.band_low_quantile,
                joint_config.band_high_quantile,
                joint_config.band_inflation,
                Source::Inferred,
                Confidence::Low,
                EstimateBasis::CalibratedPrior,
                Some(cap * unknown_slots as f64),
            );
            metric.assumptions.push(format!(
                "latent aggregate for {unknown_slots} explicit unknown roster slot(s) from joint posterior samples; not a named player and not naive subtraction"
            ));
            unknown_slot_metrics.insert(key.clone(), metric);
        }
    }
    sanitize_metrics(
        &mut team_metrics,
        "team",
        roster_size,
        input.rules,
        &mut conflicts,
        &mut constraints_applied,
    );

    let tags = baseline.team.tags.clone();
    let team_posture = posture_from_slot_samples(
        &samples,
        None,
        &team_metrics,
        input.side,
        roster_size,
        input.prices,
        &policy,
    );
    let (team_source, team_confidence, team_basis) =
        summarize_metrics_provenance(&team_metrics, &tags);
    let team_source = if team_source == Source::Unknown {
        baseline.team.source
    } else {
        team_source
    };
    let team_confidence = if conflicts
        .iter()
        .any(|conflict| conflict.path.starts_with("team.") || conflict.path == "team")
    {
        downgrade_confidence(team_confidence)
    } else {
        team_confidence
    };

    let mut assumptions = baseline.assumptions.clone();
    assumptions.retain(|assumption| {
        !assumption.contains("not auto-applied to deterministic bands in this baseline")
    });
    push_unique(
        &mut assumptions,
        format!(
            "joint posterior ({UNIFIED_JOINT_VERSION}) samples {} deterministic candidate(s), applies causal evidence/scoreboard brackets once, and derives team metrics from the sum of the same sample's player/unknown slots",
            sample_count
        ),
    );
    push_unique(
        &mut assumptions,
        "evidence update never changes deterministic ledger facts; death constraints do not imply team weapon loss, weapon-at-kill is use evidence only, and assisters receive no kill reward".to_string(),
    );
    if let Some(version) = joint_config.calibration_version.as_deref() {
        push_unique(
            &mut assumptions,
            format!("joint posterior band calibration policy version '{version}'"),
        );
    }
    let mut unknowns = baseline.unknowns.clone();
    for unknown in &baseline.unknowns {
        let _ = unknown;
    }
    if unknown_slots > 0 {
        push_unknown(
            &mut unknowns,
            EstimationUnknown {
                path: "team.unknownSlots".to_string(),
                reason: format!(
                    "{unknown_slots} explicit unknown roster slot(s) are sampled latently in the joint posterior and reported as residual bands, never as named players or zero"
                ),
                hint: Some("Resolve roster identities from scoreboard/killfeed/GSI".to_string()),
            },
        );
    }
    for note in &evidence_unknowns {
        push_unknown(
            &mut unknowns,
            EstimationUnknown {
                path: "evidence.identityAlignment".to_string(),
                reason: note.clone(),
                hint: Some("Resolve roster/kill identity alignment".to_string()),
            },
        );
    }
    if !bracket_plan.monetary_updates.is_empty() {
        // Bracket likelihood was applied; any unresolved slots were skipped
        // rather than attributed to a fabricated player.
        push_unique(
            &mut bracket_notes,
            format!(
                "applied {} scoreboard bracket monetary likelihood update(s) without mutating deterministic facts",
                bracket_plan.monetary_updates.len()
            ),
        );
    }

    let mut evidence = baseline.evidence.clone();
    evidence.record_source("joint_posterior".to_string());
    if bracket_plan.used_brackets {
        evidence.record_source("scoreboard_bracket".to_string());
    }
    if factors.is_some() {
        evidence.record_source("kill_evidence".to_string());
    }

    let mut notes = baseline.diagnostics.notes.clone();
    push_unique(
        &mut notes,
        format!(
            "joint posterior: {sample_count} seeded samples, method {UNIFIED_JOINT_METHOD}, version {UNIFIED_JOINT_VERSION}, effective sample size {:.1}, seed {:#x}",
            ess_after_resample, joint_config.seed
        ),
    );
    for note in bracket_notes {
        push_unique(&mut notes, note);
    }
    for note in evidence_notes {
        push_unique(&mut notes, note);
    }
    let input_versions = baseline.diagnostics.input_versions.clone();
    let coverage = UnifiedCoverage {
        roster_size,
        known_players: rows.len() as u32,
        unknown_slots,
        resolved_identity_players: rows.iter().filter(|row| row.identified).count() as u32,
        unresolved_identity_players: rows.iter().filter(|row| !row.identified).count() as u32,
        has_team_estimate: baseline.coverage.has_team_estimate,
        has_player_estimates: baseline.coverage.has_player_estimates,
        evidence_sources: evidence.sources.clone(),
        direct_fact_count: baseline.coverage.direct_fact_count,
    };
    let versions = UnifiedVersions {
        contract_version: UNIFIED_CONTRACT_VERSION.to_string(),
        estimator_version: UNIFIED_JOINT_VERSION.to_string(),
        band_policy_version: policy.version.clone(),
        ruleset_version: input.rules.ruleset_version.clone(),
        price_table_version: input.prices.version.clone(),
        input_strategy_ids: baseline.versions.input_strategy_ids.clone(),
    };
    let team_summary = UnifiedTeamSummary {
        side: input.side,
        metrics: team_metrics,
        tags: tags.clone(),
        posture: team_posture,
        source: team_source,
        confidence: team_confidence,
        basis: team_basis,
        assumptions: assumptions.clone(),
        unknowns: unknowns.clone(),
    };
    let diagnostics = UnifiedDiagnostics {
        conflicts,
        constraints_applied,
        unknown_slot_metrics,
        input_versions,
        notes,
    };
    let estimate = UnifiedEconomyEstimate {
        round: input.round,
        side: input.side,
        phase: input.phase.to_string(),
        team: team_summary,
        players: rows,
        unknown_slots,
        evidence,
        assumptions,
        unknowns,
        confidence: team_confidence,
        coverage,
        versions,
        method: UNIFIED_JOINT_METHOD.to_string(),
        diagnostics,
    };
    let public_samples = samples
        .iter()
        .map(|sample| JointPosteriorSample {
            weight: sample.weight,
            slots: sample
                .slots
                .iter()
                .enumerate()
                .map(|(index, slot)| {
                    let template = &templates[index];
                    JointPosteriorSlotSample {
                        slot: template.slot,
                        player_id: template.player_id.clone(),
                        name: template.name.clone(),
                        identified: template.identified,
                        is_unknown_slot: template.is_unknown_slot,
                        metrics: slot.metrics.clone(),
                    }
                })
                .collect(),
        })
        .collect();
    (estimate, public_samples)
}

fn split_bracket_compilation(
    input: &UnifiedAssembleInput<'_>,
    joint_config: &JointPosteriorConfig,
) -> Option<constraints::ScoreboardCompilation> {
    if !joint_config.apply_scoreboard_brackets {
        return None;
    }
    input
        .observations
        .map(|snapshot| compile_scoreboard_brackets(snapshot, input.side))
}

/// Assemble one joint-posterior estimate with default configuration.
pub fn assemble_unified_posterior_with_evidence(
    input: &UnifiedAssembleInput<'_>,
    assembler_config: &UnifiedAssemblerConfig,
    evidence_view: Option<&EvidenceView>,
) -> UnifiedEconomyEstimate {
    assemble_unified_posterior(
        input,
        assembler_config,
        evidence_view,
        &JointPosteriorConfig::default(),
    )
}

/// Convert a unified estimate into a legacy-shaped [`EconomyEstimate`] for
/// forecast consumers. The forecast scenario layer then propagates the
/// unified team + player bands through its scenario branches; deterministic
/// rules/outcome models remain versioned experts/priors.
pub fn economy_estimate_from_unified(
    unified: &UnifiedEconomyEstimate,
    subject: crate::core::economy_estimation::subjects::EconomySubject,
    resolved: crate::core::economy_estimation::subjects::ResolvedSubject,
) -> crate::core::economy_estimation::estimates::EconomyEstimate {
    use crate::core::economy_estimation::estimates::EconomyEstimate;
    let players = unified
        .players
        .iter()
        .map(|row| PlayerEconomyEstimate {
            player_id: row.player_id.clone(),
            name: row.name.clone(),
            side: row.side,
            slot: row.slot,
            identified: row.identified,
            metrics: row.metrics.clone(),
            tags: row.tags.clone(),
            source: row.source,
            confidence: row.confidence,
            basis: row.basis,
            assumptions: row.assumptions.clone(),
            unknowns: row.unknowns.clone(),
        })
        .collect();
    EconomyEstimate {
        subject,
        resolved,
        round: unified.round,
        phase: unified.phase.clone(),
        metrics: unified.team.metrics.clone(),
        tags: unified.team.tags.clone(),
        players,
        source: unified.team.source,
        confidence: unified.team.confidence,
        basis: unified.team.basis,
        assumptions: unified.assumptions.clone(),
        unknowns: unified.unknowns.clone(),
        evidence: unified.evidence.clone(),
        versions: ModelVersions {
            strategy_id: unified.versions.estimator_version.clone(),
            estimator_version: unified.versions.estimator_version.clone(),
            calibration_version: unified.versions.band_policy_version.clone(),
            ruleset_version: unified.versions.ruleset_version.clone(),
        },
        method: unified.method.clone(),
        interval_nominal_coverage: unified
            .team
            .metrics
            .values()
            .filter_map(|metric| metric.nominal_coverage)
            .fold(0.0_f64, f64::max),
    }
}

/// Re-export key types/functions for the unified module.
pub use constraints::{
    compile_scoreboard_brackets, project_player_metrics, split_unknown_total, ScoreboardBracket,
    ScoreboardBracketRow, ScoreboardCompilation, SCOREBOARD_BRACKET_VERSION,
};

#[cfg(test)]
mod tests;
