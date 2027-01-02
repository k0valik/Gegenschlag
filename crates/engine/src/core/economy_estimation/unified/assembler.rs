//! Deterministic baseline assembler for the unified team + player contract.
//!
//! The assembler converts existing expert estimates, deterministic rule facts
//! and normalized observations into one scoreboard-like team/player estimate:
//! per-player rows with bands/posture/confidence/unknowns plus a team summary.
//! It is deliberately narrow and deterministic: it does not run a new learned
//! model, does not change protocol/runtime behavior and does not mutate
//! deterministic ledger state.

use super::band::{derive_subject_posture, PosturePolicy};
use super::coherence::{
    apply_team_player_coherence, is_player_additive_metric, sanitize_metrics,
    summarize_metrics_provenance,
};
use super::contract::{
    PostureBand, UnifiedAssemblerConfig, UnifiedConflict, UnifiedCoverage, UnifiedDiagnostics,
    UnifiedEconomyEstimate, UnifiedPlayerRow, UnifiedTeamSummary, UnifiedVersions,
    UNIFIED_BAND_POLICY_VERSION, UNIFIED_BASELINE_METHOD, UNIFIED_CONTRACT_VERSION,
    UNIFIED_ESTIMATOR_VERSION,
};
use super::evidence::EvidenceView;
use super::evidence_factors::derive_kill_evidence_factors;
use crate::core::economy_estimation::estimates::{
    EconomyEstimate, EstimateBasis, EstimationUnknown, EvidenceSummary, ModelVersions,
    NumericEstimate, PlayerEconomyEstimate, METRIC_EQUIP_VALUE, METRIC_POST_BUY_MONEY,
    METRIC_PRE_BUY_MONEY, METRIC_SPENT,
};
use crate::core::economy_estimation::observations::{source_priority, RoundObservationSnapshot};
use crate::core::economy_estimation::subjects::ResolvedSubject;
use crate::core::provenance::{Confidence, Source};
use crate::core::rules::{PriceTable, RuleTable, Side};
use std::collections::{BTreeMap, BTreeSet};

/// Borrowed inputs for the deterministic baseline assembler.
pub struct UnifiedAssembleInput<'a> {
    /// Round number.
    pub round: u32,
    /// Team side being assembled.
    pub side: Side,
    /// Phase/moment label (e.g. `freeze_end`).
    pub phase: &'a str,
    /// Optional team-level expert estimate.
    pub team_estimate: Option<&'a EconomyEstimate>,
    /// Optional per-player expert estimates (used instead of
    /// `team_estimate.players` when non-empty).
    pub player_estimates: &'a [EconomyEstimate],
    /// Optional normalized observations for roster/direct deterministic facts.
    pub observations: Option<&'a RoundObservationSnapshot>,
    /// Active versioned rules table.
    pub rules: &'a RuleTable,
    /// Active versioned price table.
    pub prices: &'a PriceTable,
}

/// Normalize an identity key for deterministic matching.
fn normalize_key(value: Option<&str>) -> Option<String> {
    value
        .map(|text| text.trim().to_ascii_lowercase())
        .filter(|text| !text.is_empty())
}

fn row_matches(row: &UnifiedPlayerRow, player_id: Option<&str>, name: Option<&str>) -> bool {
    let id_key = normalize_key(player_id);
    let name_key = normalize_key(name);
    (id_key.is_some()
        && normalize_key(row.player_id.as_deref())
            .map(|row_key| row_key == id_key.clone().unwrap_or_default())
            .unwrap_or(false))
        || (name_key.is_some()
            && normalize_key(row.name.as_deref())
                .map(|row_key| row_key == name_key.clone().unwrap_or_default())
                .unwrap_or(false))
}

fn find_row_index(
    rows: &[UnifiedPlayerRow],
    player_id: Option<&str>,
    name: Option<&str>,
) -> Option<usize> {
    rows.iter()
        .position(|row| row_matches(row, player_id, name))
}

fn confidence_rank(confidence: Confidence) -> u8 {
    match confidence {
        Confidence::High => 0,
        Confidence::Medium => 1,
        Confidence::Low => 2,
        Confidence::Unknown => 3,
    }
}

fn worst_confidence(a: Confidence, b: Confidence) -> Confidence {
    if confidence_rank(a) >= confidence_rank(b) {
        a
    } else {
        b
    }
}

fn higher_confidence(a: Confidence, b: Confidence) -> Confidence {
    if confidence_rank(a) <= confidence_rank(b) {
        a
    } else {
        b
    }
}

fn identity_confidence_for(
    player_id: Option<&str>,
    name: Option<&str>,
    source: Source,
    raw_confidence: f32,
) -> (bool, Confidence) {
    let identified = player_id.is_some() || name.is_some();
    if !identified {
        return (false, Confidence::Unknown);
    }
    let confidence = match source {
        Source::Gsi | Source::Manual => {
            if player_id.is_some() {
                Confidence::High
            } else {
                Confidence::Medium
            }
        }
        Source::Vision => {
            if player_id.is_some() || (raw_confidence.is_finite() && raw_confidence >= 0.75) {
                Confidence::Medium
            } else {
                Confidence::Low
            }
        }
        Source::Rules | Source::Inferred => Confidence::Low,
        Source::Unknown => Confidence::Low,
    };
    (identified, confidence)
}

#[allow(clippy::too_many_arguments)]
fn new_row(
    side: Side,
    player_id: Option<String>,
    name: Option<String>,
    identified: bool,
    identity_confidence: Confidence,
    source: Source,
    policy: &PosturePolicy,
    prices: &PriceTable,
) -> UnifiedPlayerRow {
    let empty_metrics = BTreeMap::new();
    let posture = derive_subject_posture(&empty_metrics, side, 1, prices, policy);
    UnifiedPlayerRow {
        slot: None,
        player_id,
        name,
        side,
        identified,
        identity_confidence,
        metrics: empty_metrics,
        tags: BTreeMap::new(),
        posture,
        source,
        confidence: if identified {
            Confidence::Low
        } else {
            Confidence::Unknown
        },
        basis: EstimateBasis::Unknown,
        assumptions: Vec::new(),
        unknowns: Vec::new(),
    }
}

fn row_from_player_estimate(
    player: &PlayerEconomyEstimate,
    fallback_side: Side,
    policy: &PosturePolicy,
    prices: &PriceTable,
) -> UnifiedPlayerRow {
    let side = player.side;
    let _ = fallback_side;
    let mut assumptions = player.assumptions.clone();
    if !player.identified {
        assumptions.push("player identity is provisional/unresolved".to_string());
    }
    let posture = derive_subject_posture(&player.metrics, side, 1, prices, policy);
    UnifiedPlayerRow {
        slot: player.slot,
        player_id: player.player_id.clone(),
        name: player.name.clone(),
        side,
        identified: player.identified,
        identity_confidence: if player.identified {
            if player.player_id.is_some() {
                Confidence::Medium
            } else {
                Confidence::Low
            }
        } else {
            Confidence::Unknown
        },
        metrics: player.metrics.clone(),
        tags: player.tags.clone(),
        posture,
        source: player.source,
        confidence: player.confidence,
        basis: player.basis,
        assumptions,
        unknowns: player.unknowns.clone(),
    }
}

fn row_from_economy_estimate(
    estimate: &EconomyEstimate,
    fallback_side: Side,
    policy: &PosturePolicy,
    prices: &PriceTable,
) -> Option<UnifiedPlayerRow> {
    let (side, player_id, name, slot) = match &estimate.resolved {
        ResolvedSubject::Player {
            side,
            player_id,
            name,
            slot,
        } => (*side, player_id.clone(), name.clone(), slot.map(u32::from)),
        ResolvedSubject::Team { .. } => {
            // A team estimate passed as a player input is not a player row;
            // ignore it rather than pretending it is one player.
            let _ = fallback_side;
            return None;
        }
    };
    let identified = player_id.is_some() || name.is_some();
    let posture = derive_subject_posture(&estimate.metrics, side, 1, prices, policy);
    Some(UnifiedPlayerRow {
        slot,
        player_id: player_id.clone(),
        name: name.clone(),
        side,
        identified,
        identity_confidence: if identified {
            match estimate.source {
                Source::Gsi | Source::Manual => Confidence::High,
                Source::Vision => Confidence::Medium,
                _ => Confidence::Low,
            }
        } else {
            Confidence::Unknown
        },
        metrics: estimate.metrics.clone(),
        tags: estimate.tags.clone(),
        posture,
        source: estimate.source,
        confidence: estimate.confidence,
        basis: estimate.basis,
        assumptions: estimate.assumptions.clone(),
        unknowns: estimate.unknowns.clone(),
    })
}

fn observation_moment_is_freeze(moment: Option<&str>) -> bool {
    match moment {
        None => true,
        Some(value) => {
            value.trim().eq_ignore_ascii_case("freeze_end")
                || value.trim().eq_ignore_ascii_case("freeze")
        }
    }
}

fn side_matches_target(side: Option<Side>, target: Side) -> bool {
    side.is_none() || side == Some(target)
}

fn ensure_observation_rows(
    rows: &mut Vec<UnifiedPlayerRow>,
    observations: &RoundObservationSnapshot,
    target_side: Side,
    policy: &PosturePolicy,
    prices: &PriceTable,
    assumptions: &mut Vec<String>,
) {
    let add_identity = |player_id: Option<String>,
                        name: Option<String>,
                        side: Option<Side>,
                        source: Source,
                        raw_confidence: f32,
                        rows: &mut Vec<UnifiedPlayerRow>,
                        assumptions: &mut Vec<String>| {
        if player_id.is_none() && name.is_none() {
            return;
        }
        if !side_matches_target(side, target_side) {
            return;
        }
        let (identified, identity_confidence) = identity_confidence_for(
            player_id.as_deref(),
            name.as_deref(),
            source,
            raw_confidence,
        );
        if side.is_none() {
            push_unique(
                assumptions,
                "an observation row had no side; assigned to the target side for roster visibility"
                    .to_string(),
            );
        }
        if let Some(index) = find_row_index(rows, player_id.as_deref(), name.as_deref()) {
            let row = &mut rows[index];
            if row.player_id.is_none() && player_id.is_some() {
                row.player_id = player_id.clone();
            }
            if row.name.is_none() && name.is_some() {
                row.name = name.clone();
            }
            row.identified = identified || row.identified;
            row.identity_confidence =
                higher_confidence(row.identity_confidence, identity_confidence);
        } else {
            rows.push(new_row(
                target_side,
                player_id,
                name,
                identified,
                identity_confidence,
                source,
                policy,
                prices,
            ));
        }
    };
    for entry in &observations.roster {
        add_identity(
            entry.player_id.clone(),
            entry.name.clone(),
            entry.side,
            entry.source,
            entry.confidence,
            rows,
            assumptions,
        );
    }
    for entry in &observations.players {
        add_identity(
            entry.player_id.clone(),
            entry.name.clone(),
            entry.side,
            entry.source,
            entry.confidence,
            rows,
            assumptions,
        );
    }
    for entry in &observations.scoreboard {
        add_identity(
            entry.player_id.clone(),
            entry.name.clone(),
            entry.side,
            entry.source,
            entry.confidence,
            rows,
            assumptions,
        );
    }
}

struct DirectFactCandidate {
    row_index: usize,
    metric_key: &'static str,
    value: f64,
    source: Source,
    confidence: Confidence,
    priority: u8,
}

fn direct_metric_for_field(field: &str) -> Option<&'static str> {
    match field {
        "money" => Some(METRIC_POST_BUY_MONEY),
        "equipment_value" => Some(METRIC_EQUIP_VALUE),
        "pre_buy_money" => Some(METRIC_PRE_BUY_MONEY),
        "spent" => Some(METRIC_SPENT),
        _ => None,
    }
}

fn push_unique(list: &mut Vec<String>, value: String) {
    if !value.is_empty() && !list.iter().any(|existing| existing == &value) {
        list.push(value);
    }
}

fn push_unknown(list: &mut Vec<EstimationUnknown>, unknown: EstimationUnknown) {
    if !list
        .iter()
        .any(|existing| existing.path == unknown.path && existing.reason == unknown.reason)
    {
        list.push(unknown);
    }
}

fn collect_direct_facts(
    rows: &[UnifiedPlayerRow],
    observations: &RoundObservationSnapshot,
    target_side: Side,
) -> Vec<DirectFactCandidate> {
    let mut candidates = Vec::new();
    let push_row_facts = |player_id: Option<&str>,
                          name: Option<&str>,
                          side: Option<Side>,
                          moment: Option<&str>,
                          source: Source,
                          raw_confidence: f32,
                          fields: [(&'static str, Option<i32>); 4],
                          candidates: &mut Vec<DirectFactCandidate>| {
        if !matches!(source, Source::Gsi | Source::Manual)
            || !observation_moment_is_freeze(moment)
            || !side_matches_target(side, target_side)
        {
            return;
        }
        let Some(row_index) = find_row_index(rows, player_id, name) else {
            return;
        };
        let priority = source_priority(source);
        let confidence = if source == Source::Gsi || source == Source::Manual {
            Confidence::High
        } else if raw_confidence >= 0.75 {
            Confidence::Medium
        } else {
            Confidence::Low
        };
        for (field, value) in fields {
            let Some(value) = value else {
                continue;
            };
            let Some(metric_key) = direct_metric_for_field(field) else {
                continue;
            };
            candidates.push(DirectFactCandidate {
                row_index,
                metric_key,
                value: f64::from(value),
                source,
                confidence,
                priority,
            });
        }
    };

    for player in &observations.players {
        push_row_facts(
            player.player_id.as_deref(),
            player.name.as_deref(),
            player.side,
            player.moment.as_deref(),
            player.source,
            player.confidence,
            [
                ("money", player.money),
                ("equipment_value", player.equipment_value),
                ("pre_buy_money", player.pre_buy_money),
                ("spent", player.spent),
            ],
            &mut candidates,
        );
    }
    for row in &observations.scoreboard {
        push_row_facts(
            row.player_id.as_deref(),
            row.name.as_deref(),
            row.side,
            row.moment.as_deref(),
            row.source,
            row.confidence,
            [
                ("money", row.money),
                ("equipment_value", row.equipment_value),
                ("pre_buy_money", row.pre_buy_money),
                ("spent", row.spent),
            ],
            &mut candidates,
        );
    }
    candidates.sort_by(|a, b| {
        b.priority
            .cmp(&a.priority)
            .then_with(|| confidence_rank(a.confidence).cmp(&confidence_rank(b.confidence)))
            .then_with(|| a.row_index.cmp(&b.row_index))
            .then_with(|| a.metric_key.cmp(b.metric_key))
    });
    candidates
}

fn apply_direct_facts(
    candidates: &[DirectFactCandidate],
    rows: &mut [UnifiedPlayerRow],
    conflicts: &mut Vec<UnifiedConflict>,
    constraints: &mut Vec<String>,
) -> u32 {
    let mut applied = BTreeSet::new();
    let mut count = 0u32;
    for candidate in candidates {
        let key = (candidate.row_index, candidate.metric_key.to_string());
        if !applied.insert(key) {
            continue;
        }
        let row = &mut rows[candidate.row_index];
        let outside_prior = row
            .metrics
            .get(candidate.metric_key)
            .and_then(|metric| {
                let low = metric.low?;
                let high = metric.high?;
                Some(candidate.value < low || candidate.value > high)
            })
            .unwrap_or(false);
        if outside_prior {
            let prior = row
                .metrics
                .get(candidate.metric_key)
                .map(|metric| {
                    format!(
                        "[{:.0}, {:.0}]",
                        metric.low.unwrap_or(f64::NAN),
                        metric.high.unwrap_or(f64::NAN)
                    )
                })
                .unwrap_or_else(|| "unknown".to_string());
            conflicts.push(UnifiedConflict {
                path: format!(
                    "players[{}].metrics.{}",
                    candidate.row_index, candidate.metric_key
                ),
                metric: Some(candidate.metric_key.to_string()),
                kind: "direct_observation_outside_prior_band".to_string(),
                message: format!(
                    "direct {:?} observation {:.0} outside prior band {prior}; direct fact kept",
                    candidate.source, candidate.value
                ),
            });
        }
        let mut metric =
            NumericEstimate::observed(candidate.value, candidate.source, candidate.confidence);
        metric.assumptions.push(format!(
            "exact direct observation applied by deterministic baseline assembler ({:?})",
            candidate.source
        ));
        row.metrics.insert(candidate.metric_key.to_string(), metric);
        push_unique(
            &mut row.assumptions,
            format!(
                "direct {} observation from {:?} applied as exact fact",
                candidate.metric_key, candidate.source
            ),
        );
        constraints.push(format!(
            "applied direct observation to players[{}].{} = {:.0}",
            candidate.row_index, candidate.metric_key, candidate.value
        ));
        count += 1;
    }
    count
}

fn apply_half_start_rule(
    rows: &mut [UnifiedPlayerRow],
    team_metrics: &mut BTreeMap<String, NumericEstimate>,
    round: u32,
    roster_size: u32,
    rules: &RuleTable,
    conflicts: &mut Vec<UnifiedConflict>,
    constraints: &mut Vec<String>,
) {
    let Some(start) = rules.start_money_for_round(round) else {
        return;
    };
    let start_f = f64::from(start);
    for (index, row) in rows.iter_mut().enumerate() {
        // An inferred prior band differing from the deterministic half-start
        // rule is expected uncertainty, not a conflict. Only a direct
        // observation that contradicts the exact reset money is a real
        // conflict worth surfacing.
        let differs = row
            .metrics
            .get(METRIC_PRE_BUY_MONEY)
            .filter(|metric| matches!(metric.source, Source::Gsi | Source::Manual | Source::Vision))
            .and_then(|metric| metric.low.zip(metric.high))
            .map(|(low, high)| {
                (low - start_f).abs() > f64::EPSILON || (high - start_f).abs() > f64::EPSILON
            })
            .unwrap_or(false);
        if differs {
            conflicts.push(UnifiedConflict {
                path: format!("players[{index}].metrics.{METRIC_PRE_BUY_MONEY}"),
                metric: Some(METRIC_PRE_BUY_MONEY.to_string()),
                kind: "half_start_prebuy_rule_override".to_string(),
                message: format!(
                    "half-start ruleset pre-buy ${start} overrides differing direct player pre-buy observation"
                ),
            });
        }
        let mut metric = NumericEstimate::rules(start_f);
        metric
            .assumptions
            .push("half/OT start resets pre-buy cash exactly per versioned RuleTable".to_string());
        row.metrics.insert(METRIC_PRE_BUY_MONEY.to_string(), metric);
        push_unique(
            &mut row.assumptions,
            "half-start pre-buy cash enforced from versioned ruleset".to_string(),
        );
        constraints.push(format!(
            "applied half-start pre-buy rule ${start} to players[{index}]"
        ));
    }
    if !team_metrics.contains_key(METRIC_PRE_BUY_MONEY) {
        let value = start_f * f64::from(roster_size.max(1));
        let mut metric = NumericEstimate::rules(value);
        metric.assumptions.push(format!(
            "team half-start pre-buy = ${start} x assumed roster size {roster_size}"
        ));
        team_metrics.insert(METRIC_PRE_BUY_MONEY.to_string(), metric);
    }
}

fn synthesize_team_metrics_from_rows(
    team_metrics: &mut BTreeMap<String, NumericEstimate>,
    rows: &[UnifiedPlayerRow],
    unknown_slots: u32,
    roster_size: u32,
    constraints: &mut Vec<String>,
) {
    if unknown_slots > 0 || rows.len() as u32 != roster_size.max(1) || rows.is_empty() {
        return;
    }
    let mut keys = BTreeSet::new();
    for row in rows {
        for key in row.metrics.keys() {
            if is_player_additive_metric(key) {
                keys.insert(key.clone());
            }
        }
    }
    for key in keys {
        if team_metrics.contains_key(&key) {
            continue;
        }
        if rows.iter().any(|row| !row.metrics.contains_key(&key)) {
            continue;
        }
        let mut low = 0.0;
        let mut high = 0.0;
        let mut point = Some(0.0);
        let mut basis = EstimateBasis::DeterministicRules;
        let mut confidence = Confidence::High;
        let mut sources: Vec<Source> = Vec::new();
        let mut valid = true;
        for row in rows {
            let Some(metric) = row.metrics.get(&key) else {
                valid = false;
                break;
            };
            let Some(metric_low) = metric.low else {
                valid = false;
                break;
            };
            let Some(metric_high) = metric.high else {
                valid = false;
                break;
            };
            low += metric_low;
            high += metric_high;
            match (point, metric.point) {
                (Some(total), Some(value)) => point = Some(total + value),
                _ => point = None,
            }
            basis = basis.combine(metric.basis);
            confidence = worst_confidence(confidence, metric.confidence);
            if !sources.contains(&metric.source) {
                sources.push(metric.source);
            }
        }
        if !valid {
            continue;
        }
        let source = if sources.len() == 1 {
            sources[0]
        } else {
            Source::Inferred
        };
        let mut metric =
            NumericEstimate::new(point, Some(low), Some(high), source, confidence, basis);
        metric
            .assumptions
            .push("team metric synthesized as sum of complete player row bands".to_string());
        team_metrics.insert(key.clone(), metric);
        constraints.push(format!(
            "synthesized team.{key} as sum of complete player rows"
        ));
    }
}

fn observed_roster_identity_keys(
    observations: &RoundObservationSnapshot,
    target_side: Side,
) -> Vec<String> {
    let mut keys = Vec::new();
    for entry in &observations.roster {
        if entry.side.is_some() && entry.side != Some(target_side) {
            continue;
        }
        if let Some(key) = normalize_key(entry.player_id.as_deref()) {
            push_unique(&mut keys, key);
        } else if let Some(key) = normalize_key(entry.name.as_deref()) {
            push_unique(&mut keys, key);
        }
    }
    keys
}

fn observed_active_roster_size(
    observations: Option<&RoundObservationSnapshot>,
    target_side: Side,
) -> Option<u32> {
    let observations = observations?;
    if observations.roster_complete != Some(true) {
        return None;
    }
    let count = observed_roster_identity_keys(observations, target_side).len() as u32;
    (count > 0).then_some(count)
}

fn row_matches_observed_roster(row: &UnifiedPlayerRow, observed_keys: &[String]) -> bool {
    let id = normalize_key(row.player_id.as_deref());
    let name = normalize_key(row.name.as_deref());
    id.as_deref()
        .is_some_and(|key| observed_keys.iter().any(|k| k == key))
        || name
            .as_deref()
            .is_some_and(|key| observed_keys.iter().any(|k| k == key))
}

/// Assemble one deterministic unified team+player estimate from existing
/// expert outputs, rule facts and normalized observations.
pub fn assemble_unified_baseline(
    input: &UnifiedAssembleInput<'_>,
    config: &UnifiedAssemblerConfig,
) -> UnifiedEconomyEstimate {
    assemble_unified_baseline_with_evidence(input, config, None)
}

/// Assemble one deterministic unified team+player estimate and optionally attach
/// derived causal kill-evidence factors from a compiled [`EvidenceView`].
///
/// Evidence factors are recorded as assumptions, conflicts, unknowns,
/// coverage sources and diagnostics notes; they do not mutate bands or the
/// deterministic ledger in this baseline slice. Passing `None` yields exactly
/// the behavior of [`assemble_unified_baseline`].
pub fn assemble_unified_baseline_with_evidence(
    input: &UnifiedAssembleInput<'_>,
    config: &UnifiedAssemblerConfig,
    evidence_view: Option<&EvidenceView>,
) -> UnifiedEconomyEstimate {
    let active_roster_size = observed_active_roster_size(input.observations, input.side);
    let roster_size = active_roster_size.unwrap_or_else(|| config.roster_size.max(1));
    let policy = PosturePolicy::new(
        UNIFIED_BAND_POLICY_VERSION,
        config.abstain_threshold.clamp(0.0, 1.0),
    );
    let mut conflicts = Vec::new();
    let mut constraints = Vec::new();
    let mut assumptions = Vec::new();
    let mut unknowns = Vec::new();
    let mut diagnostics_notes = Vec::new();

    let mut evidence = EvidenceSummary::default();
    let mut input_versions: Vec<ModelVersions> = Vec::new();
    let mut input_strategy_ids: Vec<String> = Vec::new();
    let push_versions = |versions: &ModelVersions,
                         input_versions: &mut Vec<ModelVersions>,
                         input_strategy_ids: &mut Vec<String>| {
        if !input_versions.iter().any(|existing| existing == versions) {
            input_versions.push(versions.clone());
        }
        if !versions.strategy_id.trim().is_empty() {
            push_unique(input_strategy_ids, versions.strategy_id.clone());
        }
    };

    let mut team_metrics = input
        .team_estimate
        .map(|estimate| estimate.metrics.clone())
        .unwrap_or_default();
    let team_tags = input
        .team_estimate
        .map(|estimate| estimate.tags.clone())
        .unwrap_or_default();
    if let Some(team) = input.team_estimate {
        evidence.merge_from(&team.evidence);
        for assumption in &team.assumptions {
            push_unique(&mut assumptions, assumption.clone());
        }
        for unknown in &team.unknowns {
            push_unknown(&mut unknowns, unknown.clone());
        }
        push_versions(&team.versions, &mut input_versions, &mut input_strategy_ids);
        if !team.method.trim().is_empty() {
            push_unique(
                &mut diagnostics_notes,
                format!("input team method: {}", team.method),
            );
        }
    }
    for estimate in input.player_estimates {
        evidence.merge_from(&estimate.evidence);
        for assumption in &estimate.assumptions {
            push_unique(&mut assumptions, assumption.clone());
        }
        for unknown in &estimate.unknowns {
            push_unknown(&mut unknowns, unknown.clone());
        }
        push_versions(
            &estimate.versions,
            &mut input_versions,
            &mut input_strategy_ids,
        );
        if !estimate.method.trim().is_empty() {
            push_unique(
                &mut diagnostics_notes,
                format!("input player method: {}", estimate.method),
            );
        }
    }
    if let Some(observations) = input.observations {
        evidence.merge_from(&observations.evidence);
        for entry in &observations.roster {
            if entry.source != Source::Unknown {
                evidence.record_source(format!("{:?}", entry.source).to_ascii_lowercase());
            }
        }
        for entry in &observations.players {
            if entry.source != Source::Unknown {
                evidence.record_source(format!("{:?}", entry.source).to_ascii_lowercase());
            }
        }
        for entry in &observations.scoreboard {
            if entry.source != Source::Unknown {
                evidence.record_source(format!("{:?}", entry.source).to_ascii_lowercase());
            }
        }
        if observations.public.is_some() {
            evidence.record_source("public".to_string());
        }
    }

    let mut rows: Vec<UnifiedPlayerRow> = if !input.player_estimates.is_empty() {
        input
            .player_estimates
            .iter()
            .filter_map(|estimate| {
                row_from_economy_estimate(estimate, input.side, &policy, input.prices)
            })
            .collect()
    } else if let Some(team) = input.team_estimate {
        team.players
            .iter()
            .map(|player| row_from_player_estimate(player, input.side, &policy, input.prices))
            .collect()
    } else {
        Vec::new()
    };

    if active_roster_size.is_some() {
        if let Some(observations) = input.observations {
            let observed_keys = observed_roster_identity_keys(observations, input.side);
            rows.retain(|row| row_matches_observed_roster(row, &observed_keys));
        }
    }

    if let Some(observations) = input.observations {
        if config.include_observed_roster_rows || config.apply_observation_facts {
            ensure_observation_rows(
                &mut rows,
                observations,
                input.side,
                &policy,
                input.prices,
                &mut assumptions,
            );
        }
        if config.apply_observation_facts {
            let candidates = collect_direct_facts(&rows, observations, input.side);
            let direct_count =
                apply_direct_facts(&candidates, &mut rows, &mut conflicts, &mut constraints);
            evidence.direct_rows_observed = evidence.direct_rows_observed.max(direct_count);
            if direct_count > 0 {
                diagnostics_notes.push(format!(
                    "applied {direct_count} direct deterministic observation fact(s)"
                ));
            }
        }
    }

    if let Some(view) = evidence_view {
        if view.round != input.round {
            conflicts.push(UnifiedConflict {
                path: "evidence.round".to_string(),
                metric: None,
                kind: "evidence_round_mismatch".to_string(),
                message: format!(
                    "evidence view round {} does not match requested round {}; kill evidence ignored",
                    view.round, input.round
                ),
            });
            diagnostics_notes.push(format!(
                "ignored kill evidence view for round {} while assembling round {}",
                view.round, input.round
            ));
        } else {
            let factors = derive_kill_evidence_factors(view, input.rules);
            evidence.record_source("kill_evidence".to_string());
            let known_reward_total = factors
                .kill_reward_by_killer
                .values()
                .copied()
                .fold(0i32, |acc, value| acc.saturating_add(value));
            diagnostics_notes.push(format!(
                "kill evidence factors: {} claim(s), {} resolved victim death(s), {} resolved death(s) with known side, {} known-reward killer(s) totaling {}, {} unknown/conflicted reward claim(s), {} conflict(s)",
                factors.claims.len(),
                factors.resolved_victim_deaths.len(),
                factors.deaths_by_side.values().copied().sum::<u32>(),
                factors.kill_reward_by_killer.len(),
                known_reward_total,
                factors.unknown_kill_reward_claim_ids.len(),
                factors.conflicts.len(),
            ));
            push_unique(
                &mut assumptions,
                "kill evidence factors are derived constraints/annotations; kill reward totals are not auto-applied to deterministic bands in this baseline".to_string(),
            );
            for conflict in &view.conflicts {
                let path = if conflict.claim_ids.is_empty() {
                    "evidence.conflicts".to_string()
                } else {
                    format!("evidence.claims[{}]", conflict.claim_ids.join(","))
                };
                conflicts.push(UnifiedConflict {
                    path,
                    metric: None,
                    kind: format!("evidence_{}", conflict.kind),
                    message: conflict.message.clone(),
                });
            }
            if !factors.unresolved_victim_claim_ids.is_empty() {
                push_unknown(
                    &mut unknowns,
                    EstimationUnknown {
                        path: "evidence.personalSave".to_string(),
                        reason: format!(
                            "{} kill claim(s) have unresolved/unknown victim identity; personal-save constraint is not attributed to a named player",
                            factors.unresolved_victim_claim_ids.len()
                        ),
                        hint: Some(
                            "Resolve victim identity from scoreboard/roster/OCR evidence before attributing death/save constraints".to_string(),
                        ),
                    },
                );
            }
            if !factors.unknown_kill_reward_claim_ids.is_empty() {
                push_unknown(
                    &mut unknowns,
                    EstimationUnknown {
                        path: "evidence.killReward".to_string(),
                        reason: format!(
                            "{} kill claim(s) have unknown/conflicted killer or weapon class; excluded from known kill reward totals",
                            factors.unknown_kill_reward_claim_ids.len()
                        ),
                        hint: Some(
                            "Resolve killer identity and weapon class / evidence conflicts before applying kill awards".to_string(),
                        ),
                    },
                );
            }
            if !factors.unknown_side_death_victim_keys.is_empty() {
                push_unknown(
                    &mut unknowns,
                    EstimationUnknown {
                        path: "evidence.deathSides".to_string(),
                        reason: format!(
                            "{} resolved victim death(s) lack consistent side context; team death counts remain incomplete",
                            factors.unknown_side_death_victim_keys.len()
                        ),
                        hint: Some(
                            "Provide side context from scoreboard/GSI/round roster".to_string(),
                        ),
                    },
                );
            }
            for note in &factors.unknowns {
                push_unique(&mut diagnostics_notes, format!("kill evidence: {note}"));
            }
            for assumption in &factors.assumptions {
                push_unique(&mut assumptions, assumption.clone());
            }
        }
    }

    // Stable scoreboard-like ordering by slot then identity key.
    rows.sort_by(|a, b| {
        let a_slot = a.slot.unwrap_or(u32::MAX);
        let b_slot = b.slot.unwrap_or(u32::MAX);
        let a_key = normalize_key(a.player_id.as_deref())
            .or_else(|| normalize_key(a.name.as_deref()))
            .unwrap_or_default();
        let b_key = normalize_key(b.player_id.as_deref())
            .or_else(|| normalize_key(b.name.as_deref()))
            .unwrap_or_default();
        a_slot.cmp(&b_slot).then_with(|| a_key.cmp(&b_key))
    });

    if config.apply_half_start_rule {
        apply_half_start_rule(
            &mut rows,
            &mut team_metrics,
            input.round,
            roster_size,
            input.rules,
            &mut conflicts,
            &mut constraints,
        );
    }

    for (index, row) in rows.iter_mut().enumerate() {
        sanitize_metrics(
            &mut row.metrics,
            &format!("players[{index}]"),
            1,
            input.rules,
            &mut conflicts,
            &mut constraints,
        );
    }
    let unknown_slots = roster_size.saturating_sub(rows.len() as u32);
    synthesize_team_metrics_from_rows(
        &mut team_metrics,
        &rows,
        unknown_slots,
        roster_size,
        &mut constraints,
    );
    sanitize_metrics(
        &mut team_metrics,
        "team",
        roster_size,
        input.rules,
        &mut conflicts,
        &mut constraints,
    );

    let mut unknown_slot_metrics = BTreeMap::new();
    apply_team_player_coherence(
        &mut team_metrics,
        &mut rows,
        unknown_slots,
        roster_size,
        input.rules,
        &mut conflicts,
        &mut constraints,
        &mut unknown_slot_metrics,
    );

    // Final posture/provenance after coherence.
    for row in &mut rows {
        row.posture = derive_subject_posture(&row.metrics, row.side, 1, input.prices, &policy);
        let (source, confidence, basis) = summarize_metrics_provenance(&row.metrics, &row.tags);
        row.source = source;
        row.confidence = confidence;
        row.basis = basis;
    }
    let team_posture = derive_subject_posture(
        &team_metrics,
        input.side,
        roster_size,
        input.prices,
        &policy,
    );
    let (team_source, team_confidence, team_basis) =
        summarize_metrics_provenance(&team_metrics, &team_tags);
    if team_metrics.is_empty() {
        push_unknown(
            &mut unknowns,
            EstimationUnknown {
                path: "team.metrics".to_string(),
                reason: "no team estimate or complete player rows available".to_string(),
                hint: Some("Provide an expert estimate or deterministic observations".to_string()),
            },
        );
    }
    if unknown_slots > 0 {
        push_unknown(
            &mut unknowns,
            EstimationUnknown {
                path: "team.unknownSlots".to_string(),
                reason: format!(
                    "{unknown_slots} of {roster_size} roster slots are unresolved/unknown; they are not merged into named players or treated as zero"
                ),
                hint: Some("Capture scoreboard/killfeed roster or manual identities".to_string()),
            },
        );
    }
    push_unique(
        &mut assumptions,
        "unified baseline assembler combines existing estimator outputs/rules/observations deterministically; existing estimators are provisional experts, not ground truth".to_string(),
    );
    if let Some(active) = active_roster_size {
        push_unique(
            &mut assumptions,
            format!("observed complete active roster size {active} overrides the default standard-roster assumption; no stale named rows are retained"),
        );
    } else {
        push_unique(
            &mut assumptions,
            format!("roster size {roster_size} is an explicit standard-roster assumption; unknown slots remain explicit"),
        );
    }
    push_unique(
        &mut assumptions,
        "posture bands are derived by a provisional versioned capability policy from money bands, not from confirmed purchase intent".to_string(),
    );

    let coverage = UnifiedCoverage {
        roster_size,
        known_players: rows.len() as u32,
        unknown_slots,
        resolved_identity_players: rows.iter().filter(|row| row.identified).count() as u32,
        unresolved_identity_players: rows.iter().filter(|row| !row.identified).count() as u32,
        has_team_estimate: input.team_estimate.is_some(),
        has_player_estimates: !input.player_estimates.is_empty(),
        evidence_sources: evidence.sources.clone(),
        direct_fact_count: input
            .observations
            .map(|_| evidence.direct_rows_observed)
            .unwrap_or(0),
    };

    let team_summary = UnifiedTeamSummary {
        side: input.side,
        metrics: team_metrics,
        tags: team_tags,
        posture: team_posture,
        source: team_source,
        confidence: team_confidence,
        basis: team_basis,
        assumptions: assumptions.clone(),
        unknowns: unknowns.clone(),
    };

    let versions = UnifiedVersions {
        contract_version: UNIFIED_CONTRACT_VERSION.to_string(),
        estimator_version: UNIFIED_ESTIMATOR_VERSION.to_string(),
        band_policy_version: policy.version.clone(),
        ruleset_version: input.rules.ruleset_version.clone(),
        price_table_version: input.prices.version.clone(),
        input_strategy_ids,
    };

    UnifiedEconomyEstimate {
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
        method: UNIFIED_BASELINE_METHOD.to_string(),
        diagnostics: UnifiedDiagnostics {
            conflicts,
            constraints_applied: constraints,
            unknown_slot_metrics,
            input_versions,
            notes: diagnostics_notes,
        },
    }
}

/// Convenience helper returning an unknown placeholder posture for an empty
/// band map (useful for callers/tests that need the baseline shape).
pub fn unknown_posture_for(side: Side, prices: &PriceTable, policy: &PosturePolicy) -> PostureBand {
    derive_subject_posture(&BTreeMap::new(), side, 1, prices, policy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::economy_estimation::estimates::{
        EstimateBasis, EvidenceSummary, ModelVersions, NumericEstimate, PlayerEconomyEstimate,
    };
    use crate::core::economy_estimation::observations::{
        PlayerStateObservation, RosterObservation, RoundObservationSnapshot, MOMENT_FREEZE_END,
    };
    use crate::core::economy_estimation::subjects::EconomySubject;
    use crate::core::rules::Side;
    use std::collections::BTreeMap;

    fn team_estimate_for_test(
        round: u32,
        side: Side,
        metrics: BTreeMap<String, NumericEstimate>,
        players: Vec<PlayerEconomyEstimate>,
    ) -> EconomyEstimate {
        EconomyEstimate {
            subject: EconomySubject::Team { side },
            resolved: ResolvedSubject::Team { side },
            round,
            phase: MOMENT_FREEZE_END.to_string(),
            metrics,
            tags: BTreeMap::new(),
            players,
            source: Source::Inferred,
            confidence: Confidence::Low,
            basis: EstimateBasis::CalibratedPrior,
            assumptions: vec!["synthetic expert output".to_string()],
            unknowns: Vec::new(),
            evidence: EvidenceSummary::default(),
            versions: ModelVersions {
                strategy_id: "synthetic-expert".to_string(),
                estimator_version: "test-1".to_string(),
                calibration_version: "test".to_string(),
                ruleset_version: "cs2-2025.12".to_string(),
            },
            method: "synthetic_expert".to_string(),
            interval_nominal_coverage: 0.8,
        }
    }

    fn player_estimate_for_test(
        round: u32,
        side: Side,
        player_id: &str,
        name: &str,
        metrics: BTreeMap<String, NumericEstimate>,
    ) -> EconomyEstimate {
        EconomyEstimate {
            subject: EconomySubject::Player {
                side,
                player_id: Some(player_id.to_string()),
                name: Some(name.to_string()),
                slot: None,
            },
            resolved: ResolvedSubject::Player {
                side,
                player_id: Some(player_id.to_string()),
                name: Some(name.to_string()),
                slot: None,
            },
            round,
            phase: MOMENT_FREEZE_END.to_string(),
            metrics,
            tags: BTreeMap::new(),
            players: Vec::new(),
            source: Source::Inferred,
            confidence: Confidence::Low,
            basis: EstimateBasis::CalibratedPrior,
            assumptions: Vec::new(),
            unknowns: Vec::new(),
            evidence: EvidenceSummary::default(),
            versions: ModelVersions {
                strategy_id: "synthetic-expert".to_string(),
                estimator_version: "test-1".to_string(),
                calibration_version: "test".to_string(),
                ruleset_version: "cs2-2025.12".to_string(),
            },
            method: "synthetic_expert".to_string(),
            interval_nominal_coverage: 0.8,
        }
    }

    fn metric(low: f64, high: f64) -> NumericEstimate {
        NumericEstimate::new(
            Some((low + high) / 2.0),
            Some(low),
            Some(high),
            Source::Inferred,
            Confidence::Low,
            EstimateBasis::CalibratedPrior,
        )
    }

    fn default_input<'a>(
        round: u32,
        side: Side,
        team: Option<&'a EconomyEstimate>,
        official: Option<&'a RoundObservationSnapshot>,
        rules: &'a RuleTable,
        prices: &'a PriceTable,
    ) -> UnifiedAssembleInput<'a> {
        UnifiedAssembleInput {
            round,
            side,
            phase: MOMENT_FREEZE_END,
            team_estimate: team,
            player_estimates: &[],
            observations: official,
            rules,
            prices,
        }
    }

    #[test]
    fn baseline_is_deterministic_serializable_and_scoreboard_like() {
        let rules = RuleTable::default();
        let prices = PriceTable::default();
        let mut team_metrics = BTreeMap::new();
        team_metrics.insert(METRIC_POST_BUY_MONEY.to_string(), metric(8_000.0, 12_000.0));
        let mut p1_metrics = BTreeMap::new();
        p1_metrics.insert(METRIC_POST_BUY_MONEY.to_string(), metric(3_000.0, 5_000.0));
        let p2_metrics = p1_metrics.clone();
        let team = team_estimate_for_test(
            4,
            Side::T,
            team_metrics,
            vec![
                PlayerEconomyEstimate {
                    player_id: Some("p1".to_string()),
                    name: Some("alice".to_string()),
                    side: Side::T,
                    slot: Some(0),
                    identified: true,
                    metrics: p1_metrics.clone(),
                    tags: BTreeMap::new(),
                    source: Source::Inferred,
                    confidence: Confidence::Low,
                    basis: EstimateBasis::CalibratedPrior,
                    assumptions: Vec::new(),
                    unknowns: Vec::new(),
                },
                PlayerEconomyEstimate {
                    player_id: Some("p2".to_string()),
                    name: Some("bob".to_string()),
                    side: Side::T,
                    slot: Some(1),
                    identified: true,
                    metrics: p2_metrics,
                    tags: BTreeMap::new(),
                    source: Source::Inferred,
                    confidence: Confidence::Low,
                    basis: EstimateBasis::CalibratedPrior,
                    assumptions: Vec::new(),
                    unknowns: Vec::new(),
                },
            ],
        );
        let input = default_input(4, Side::T, Some(&team), None, &rules, &prices);
        let config = UnifiedAssemblerConfig {
            roster_size: 2,
            ..Default::default()
        };
        let first = assemble_unified_baseline(&input, &config);
        let second = assemble_unified_baseline(&input, &config);
        assert_eq!(first, second);
        assert_eq!(first.players.len(), 2);
        assert_eq!(first.players[0].name.as_deref(), Some("alice"));
        assert_eq!(first.players[1].name.as_deref(), Some("bob"));
        assert_eq!(first.unknown_slots, 0);
        assert!(first.team.metrics.contains_key(METRIC_POST_BUY_MONEY));
        assert_eq!(first.method, UNIFIED_BASELINE_METHOD);
        assert_eq!(first.versions.contract_version, UNIFIED_CONTRACT_VERSION);
        let json = serde_json::to_string(&first).expect("serialize");
        let roundtrip: UnifiedEconomyEstimate = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(roundtrip, first);
        let row = first.player_row("alice").expect("player row");
        assert_eq!(row.side, Side::T);
    }

    #[test]
    fn complete_roster_constraints_tighten_team_and_player_bands() {
        let rules = RuleTable::default();
        let prices = PriceTable::default();
        let mut team_metrics = BTreeMap::new();
        team_metrics.insert(
            METRIC_POST_BUY_MONEY.to_string(),
            metric(10_000.0, 14_000.0),
        );
        let mut p1 = BTreeMap::new();
        p1.insert(METRIC_POST_BUY_MONEY.to_string(), metric(2_000.0, 8_000.0));
        let mut p2 = BTreeMap::new();
        p2.insert(METRIC_POST_BUY_MONEY.to_string(), metric(2_000.0, 8_000.0));
        let team = team_estimate_for_test(
            4,
            Side::T,
            team_metrics,
            vec![
                PlayerEconomyEstimate {
                    player_id: Some("p1".to_string()),
                    name: Some("alice".to_string()),
                    side: Side::T,
                    slot: Some(0),
                    identified: true,
                    metrics: p1,
                    tags: BTreeMap::new(),
                    source: Source::Inferred,
                    confidence: Confidence::Low,
                    basis: EstimateBasis::CalibratedPrior,
                    assumptions: Vec::new(),
                    unknowns: Vec::new(),
                },
                PlayerEconomyEstimate {
                    player_id: Some("p2".to_string()),
                    name: Some("bob".to_string()),
                    side: Side::T,
                    slot: Some(1),
                    identified: true,
                    metrics: p2,
                    tags: BTreeMap::new(),
                    source: Source::Inferred,
                    confidence: Confidence::Low,
                    basis: EstimateBasis::CalibratedPrior,
                    assumptions: Vec::new(),
                    unknowns: Vec::new(),
                },
            ],
        );
        let input = default_input(4, Side::T, Some(&team), None, &rules, &prices);
        let config = UnifiedAssemblerConfig {
            roster_size: 2,
            ..Default::default()
        };
        let out = assemble_unified_baseline(&input, &config);
        let team_band = out.team.metrics.get(METRIC_POST_BUY_MONEY).unwrap();
        assert_eq!(team_band.low, Some(10_000.0));
        assert_eq!(team_band.high, Some(14_000.0));
        for row in &out.players {
            let band = row.metrics.get(METRIC_POST_BUY_MONEY).unwrap();
            assert_eq!(band.low, Some(2_000.0));
            assert_eq!(band.high, Some(8_000.0));
        }
        assert!(out
            .diagnostics
            .constraints_applied
            .iter()
            .any(|c| c.contains("intersected")));
    }

    #[test]
    fn complete_active_roster_snapshot_shrinks_roster_and_drops_stale_named_rows() {
        let rules = RuleTable::default();
        let prices = PriceTable::default();
        let metrics = || {
            BTreeMap::from([
                (METRIC_PRE_BUY_MONEY.to_string(), metric(800.0, 800.0)),
                (METRIC_POST_BUY_MONEY.to_string(), metric(0.0, 2000.0)),
                (METRIC_SPENT.to_string(), metric(0.0, 2000.0)),
                (METRIC_EQUIP_VALUE.to_string(), metric(0.0, 4000.0)),
            ])
        };
        let row = |id: &str, name: &str, slot: u32| {
            let est = player_estimate_for_test(1, Side::T, id, name, metrics());
            PlayerEconomyEstimate {
                player_id: Some(id.to_string()),
                name: Some(name.to_string()),
                side: Side::T,
                slot: Some(slot),
                identified: true,
                metrics: est.metrics,
                tags: est.tags,
                source: est.source,
                confidence: est.confidence,
                basis: est.basis,
                assumptions: est.assumptions,
                unknowns: est.unknowns,
            }
        };
        let mut team_metrics = metrics();
        team_metrics.remove(METRIC_PRE_BUY_MONEY);
        let team = team_estimate_for_test(
            1,
            Side::T,
            team_metrics,
            vec![
                row("p1", "alice", 0),
                row("p2", "bob", 1),
                row("p3", "stale_one", 2),
                row("p4", "stale_two", 3),
                row("p5", "stale_three", 4),
            ],
        );
        let observations = RoundObservationSnapshot {
            round: 1,
            roster_complete: Some(true),
            roster: vec![
                RosterObservation {
                    player_id: Some("p1".to_string()),
                    name: Some("alice".to_string()),
                    side: Some(Side::T),
                    observer_slot: Some(0),
                    source: Source::Gsi,
                    confidence: 1.0,
                },
                RosterObservation {
                    player_id: Some("p2".to_string()),
                    name: Some("bob".to_string()),
                    side: Some(Side::T),
                    observer_slot: Some(1),
                    source: Source::Gsi,
                    confidence: 1.0,
                },
            ],
            ..Default::default()
        };
        let input = default_input(
            1,
            Side::T,
            Some(&team),
            Some(&observations),
            &rules,
            &prices,
        );
        let out = assemble_unified_baseline(
            &input,
            &UnifiedAssemblerConfig {
                roster_size: 5,
                ..Default::default()
            },
        );
        assert_eq!(out.coverage.roster_size, 2);
        assert_eq!(out.players.len(), 2);
        assert_eq!(out.unknown_slots, 0);
        assert!(out
            .players
            .iter()
            .all(|row| { matches!(row.name.as_deref(), Some("alice") | Some("bob")) }));
        assert!(!out.players.iter().any(|row| row
            .name
            .as_deref()
            .is_some_and(|name| name.starts_with("stale"))));
        assert_eq!(
            out.team.metrics.get(METRIC_PRE_BUY_MONEY).unwrap().point,
            Some(1600.0)
        );
    }

    #[test]
    fn partial_roster_keeps_unknown_slots_and_residual_band_without_named_fakes() {
        let rules = RuleTable::default();
        let prices = PriceTable::default();
        let mut team_metrics = BTreeMap::new();
        team_metrics.insert(
            METRIC_POST_BUY_MONEY.to_string(),
            metric(20_000.0, 30_000.0),
        );
        for (id, name) in [("p1", "alice"), ("p2", "bob")] {
            let mut metrics = BTreeMap::new();
            metrics.insert(METRIC_POST_BUY_MONEY.to_string(), metric(2_000.0, 4_000.0));
            // Use player_estimates path to exercise that adapter.
            let est = player_estimate_for_test(4, Side::T, id, name, metrics);
            let input = UnifiedAssembleInput {
                round: 4,
                side: Side::T,
                phase: MOMENT_FREEZE_END,
                team_estimate: Some(&team_estimate_for_test(
                    4,
                    Side::T,
                    team_metrics.clone(),
                    Vec::new(),
                )),
                player_estimates: std::slice::from_ref(&est),
                observations: None,
                rules: &rules,
                prices: &prices,
            };
            let out = assemble_unified_baseline(
                &input,
                &UnifiedAssemblerConfig {
                    roster_size: 5,
                    ..Default::default()
                },
            );
            assert_eq!(out.players.len(), 1);
            assert_eq!(out.unknown_slots, 4);
            assert!(!out
                .players
                .iter()
                .any(|row| row.name.as_deref() == Some("unknown")));
            let residual = out
                .diagnostics
                .unknown_slot_metrics
                .get(METRIC_POST_BUY_MONEY)
                .expect("residual band");
            assert_eq!(residual.point, None);
            assert_eq!(residual.low, Some(16_000.0));
            assert_eq!(residual.high, Some(28_000.0));
        }
        // Full partial-roster check with both known rows.
        let est1 = player_estimate_for_test(
            4,
            Side::T,
            "p1",
            "alice",
            BTreeMap::from([(METRIC_POST_BUY_MONEY.to_string(), metric(2_000.0, 4_000.0))]),
        );
        let est2 = player_estimate_for_test(
            4,
            Side::T,
            "p2",
            "bob",
            BTreeMap::from([(METRIC_POST_BUY_MONEY.to_string(), metric(2_000.0, 4_000.0))]),
        );
        let team = team_estimate_for_test(4, Side::T, team_metrics, Vec::new());
        let input = UnifiedAssembleInput {
            round: 4,
            side: Side::T,
            phase: MOMENT_FREEZE_END,
            team_estimate: Some(&team),
            player_estimates: &[est1, est2],
            observations: None,
            rules: &rules,
            prices: &prices,
        };
        let out = assemble_unified_baseline(
            &input,
            &UnifiedAssemblerConfig {
                roster_size: 5,
                ..Default::default()
            },
        );
        assert_eq!(out.players.len(), 2);
        assert_eq!(out.unknown_slots, 3);
        let residual = out
            .diagnostics
            .unknown_slot_metrics
            .get(METRIC_POST_BUY_MONEY)
            .unwrap();
        assert_eq!(residual.point, None);
        assert_eq!(residual.low, Some(12_000.0));
        assert_eq!(residual.high, Some(26_000.0));
        assert!(out
            .unknowns
            .iter()
            .any(|unknown| unknown.path == "team.unknownSlots"));
    }

    #[test]
    fn observations_create_rows_exact_direct_facts_and_half_start_rules() {
        let rules = RuleTable::default();
        let prices = PriceTable::default();
        let mut observations = RoundObservationSnapshot {
            round: 1,
            ..Default::default()
        };
        observations.roster.push(RosterObservation {
            player_id: Some("p1".to_string()),
            name: Some("alice".to_string()),
            side: Some(Side::T),
            observer_slot: Some(0),
            source: Source::Gsi,
            confidence: 1.0,
        });
        observations.roster.push(RosterObservation {
            player_id: None,
            name: Some("bob".to_string()),
            side: Some(Side::T),
            observer_slot: Some(1),
            source: Source::Vision,
            confidence: 0.7,
        });
        observations.players.push(PlayerStateObservation {
            moment: Some(MOMENT_FREEZE_END.to_string()),
            player_id: Some("p1".to_string()),
            name: Some("alice".to_string()),
            side: Some(Side::T),
            money: Some(650),
            equipment_value: Some(300),
            source: Source::Gsi,
            confidence: 1.0,
            ..Default::default()
        });
        // A vision row should not become an exact fact in this baseline slice.
        observations.players.push(PlayerStateObservation {
            moment: Some(MOMENT_FREEZE_END.to_string()),
            player_id: None,
            name: Some("bob".to_string()),
            side: Some(Side::T),
            money: Some(650),
            source: Source::Vision,
            confidence: 0.7,
            ..Default::default()
        });
        let input = UnifiedAssembleInput {
            round: 1,
            side: Side::T,
            phase: MOMENT_FREEZE_END,
            team_estimate: None,
            player_estimates: &[],
            observations: Some(&observations),
            rules: &rules,
            prices: &prices,
        };
        let config = UnifiedAssemblerConfig {
            roster_size: 5,
            ..Default::default()
        };
        let out = assemble_unified_baseline(&input, &config);
        assert_eq!(out.players.len(), 2);
        assert_eq!(out.unknown_slots, 3);
        let alice = out.player_row("alice").expect("alice row");
        assert!(alice.identified);
        assert_eq!(alice.identity_confidence, Confidence::High);
        let pre = alice.metrics.get(METRIC_PRE_BUY_MONEY).unwrap();
        assert_eq!(pre.point, Some(800.0));
        assert_eq!(pre.source, Source::Rules);
        assert_eq!(pre.basis, EstimateBasis::DeterministicRules);
        let post = alice.metrics.get(METRIC_POST_BUY_MONEY).unwrap();
        assert_eq!(post.point, Some(650.0));
        assert_eq!(post.source, Source::Gsi);
        let equip = alice.metrics.get(METRIC_EQUIP_VALUE).unwrap();
        assert_eq!(equip.point, Some(300.0));
        let bob = out.player_row("bob").expect("bob row");
        assert!(!bob.metrics.contains_key(METRIC_POST_BUY_MONEY));
        assert_eq!(
            bob.metrics.get(METRIC_PRE_BUY_MONEY).and_then(|m| m.point),
            Some(800.0)
        );
        assert_eq!(
            bob.posture.basis_metric.as_deref(),
            Some(METRIC_PRE_BUY_MONEY)
        );
        assert_eq!(bob.identity_confidence, Confidence::Low);
        // Half-start team pre-buy is exact under the explicit roster-size assumption.
        let team_pre = out.team.metrics.get(METRIC_PRE_BUY_MONEY).unwrap();
        assert_eq!(team_pre.point, Some(4_000.0));
        assert!(out.diagnostics.conflicts.is_empty());
        assert!(out.coverage.direct_fact_count >= 2);
    }

    #[test]
    fn direct_observation_conflict_and_caps_are_reported() {
        let rules = RuleTable::default();
        let prices = PriceTable::default();
        let mut team_metrics = BTreeMap::new();
        team_metrics.insert(METRIC_POST_BUY_MONEY.to_string(), metric(1_000.0, 2_000.0));
        let prior_metrics =
            BTreeMap::from([(METRIC_POST_BUY_MONEY.to_string(), metric(1_000.0, 2_000.0))]);
        let team = team_estimate_for_test(
            4,
            Side::CT,
            team_metrics,
            vec![PlayerEconomyEstimate {
                player_id: Some("p1".to_string()),
                name: Some("alice".to_string()),
                side: Side::CT,
                slot: Some(0),
                identified: true,
                metrics: prior_metrics,
                tags: BTreeMap::new(),
                source: Source::Inferred,
                confidence: Confidence::Low,
                basis: EstimateBasis::CalibratedPrior,
                assumptions: Vec::new(),
                unknowns: Vec::new(),
            }],
        );
        let mut observations = RoundObservationSnapshot {
            round: 4,
            ..Default::default()
        };
        observations.roster.push(RosterObservation {
            player_id: Some("p1".to_string()),
            name: Some("alice".to_string()),
            side: Some(Side::CT),
            observer_slot: Some(0),
            source: Source::Gsi,
            confidence: 1.0,
        });
        observations.players.push(PlayerStateObservation {
            moment: Some(MOMENT_FREEZE_END.to_string()),
            player_id: Some("p1".to_string()),
            name: Some("alice".to_string()),
            side: Some(Side::CT),
            money: Some(50_000),
            source: Source::Gsi,
            confidence: 1.0,
            ..Default::default()
        });
        let input = default_input(
            4,
            Side::CT,
            Some(&team),
            Some(&observations),
            &rules,
            &prices,
        );
        let out = assemble_unified_baseline(
            &input,
            &UnifiedAssemblerConfig {
                roster_size: 1,
                ..Default::default()
            },
        );
        let alice = out.player_row("alice").unwrap();
        let post = alice.metrics.get(METRIC_POST_BUY_MONEY).unwrap();
        assert_eq!(post.point, Some(f64::from(rules.money_cap)));
        assert!(out
            .diagnostics
            .conflicts
            .iter()
            .any(|conflict| conflict.kind == "clamped_to_cap"));
        assert!(out
            .diagnostics
            .conflicts
            .iter()
            .any(|conflict| conflict.kind == "direct_observation_outside_prior_band"));
    }

    #[test]
    fn posture_policy_abstains_on_ambiguous_player_band_and_team_scale() {
        let rules = RuleTable::default();
        let prices = PriceTable::default();
        let est = player_estimate_for_test(
            4,
            Side::T,
            "p1",
            "alice",
            BTreeMap::from([(METRIC_PRE_BUY_MONEY.to_string(), metric(0.0, 12_000.0))]),
        );
        let input = UnifiedAssembleInput {
            round: 4,
            side: Side::T,
            phase: MOMENT_FREEZE_END,
            team_estimate: None,
            player_estimates: std::slice::from_ref(&est),
            observations: None,
            rules: &rules,
            prices: &prices,
        };
        let out = assemble_unified_baseline(
            &input,
            &UnifiedAssemblerConfig {
                roster_size: 5,
                abstain_threshold: 0.9,
                ..Default::default()
            },
        );
        let row = &out.players[0];
        assert!(row.posture.abstained);
        assert_eq!(
            row.posture.dominant,
            crate::core::economy_estimation::unified::contract::PostureLabel::Unknown
        );
        assert!(row.posture.confidence > 0.5 && row.posture.confidence < 0.9);
        let sum: f64 = row.posture.distribution.values().sum();
        assert!((sum - 1.0).abs() < 1e-9);
        // Partial team cannot synthesize team metrics from one row, so team posture is unknown.
        assert!(out.team.posture.abstained);
        assert!(out.unknown_slots == 4);
    }

    #[test]
    fn empty_inputs_produce_unknown_team_without_fake_player_rows() {
        let rules = RuleTable::default();
        let prices = PriceTable::default();
        let input = UnifiedAssembleInput {
            round: 7,
            side: Side::CT,
            phase: MOMENT_FREEZE_END,
            team_estimate: None,
            player_estimates: &[],
            observations: None,
            rules: &rules,
            prices: &prices,
        };
        let out = assemble_unified_baseline(&input, &UnifiedAssemblerConfig::default());
        assert!(out.players.is_empty());
        assert_eq!(out.unknown_slots, 5);
        assert!(out.team.metrics.is_empty());
        assert_eq!(out.team.source, Source::Unknown);
        assert!(out
            .unknowns
            .iter()
            .any(|unknown| unknown.path == "team.metrics"));
        let posture_unknown = unknown_posture_for(Side::CT, &prices, &PosturePolicy::default());
        assert!(posture_unknown.abstained);
    }

    #[test]
    fn evidence_view_is_attached_as_diagnostics_without_changing_bands() {
        use crate::core::economy_estimation::observations::{
            EconomyObservation, EconomyObservationBatch, KillObservation,
        };
        use crate::core::economy_estimation::unified::evidence::EvidenceCompiler;

        let rules = RuleTable::default();
        let prices = PriceTable::default();
        let batch = EconomyObservationBatch {
            batch_id: "kf-assembler-1".to_string(),
            round: 3,
            moment: "live".to_string(),
            observed_at_ms: 1000,
            source: Source::Vision,
            channel: "killfeed".to_string(),
            confidence: 0.9,
            observations: vec![
                EconomyObservation::Kill(KillObservation {
                    attacker_id: Some("id-k1".to_string()),
                    attacker_side: Some(Side::CT),
                    victim_id: Some("id-v".to_string()),
                    victim_side: Some(Side::T),
                    weapon: Some("ak47".to_string()),
                    observed_at_ms: Some(1000),
                    source: Source::Vision,
                    confidence: 0.9,
                    ..Default::default()
                }),
                EconomyObservation::Kill(KillObservation {
                    attacker_id: Some("id-k2".to_string()),
                    attacker_side: Some(Side::CT),
                    victim_id: Some("id-v".to_string()),
                    victim_side: Some(Side::T),
                    weapon: Some("ak47".to_string()),
                    observed_at_ms: Some(1000),
                    source: Source::Vision,
                    confidence: 0.85,
                    ..Default::default()
                }),
            ],
        };
        let mut compiler = EvidenceCompiler::new();
        compiler.ingest_economy_batch(&batch, &[]).unwrap();
        let view = compiler.compile_round(3, 2000);

        let input = UnifiedAssembleInput {
            round: 3,
            side: Side::T,
            phase: MOMENT_FREEZE_END,
            team_estimate: None,
            player_estimates: &[],
            observations: None,
            rules: &rules,
            prices: &prices,
        };
        let config = UnifiedAssemblerConfig::default();
        let plain = assemble_unified_baseline(&input, &config);
        let with_evidence = assemble_unified_baseline_with_evidence(&input, &config, Some(&view));
        assert_eq!(plain.team.metrics, with_evidence.team.metrics);
        assert_eq!(plain.players, with_evidence.players);
        assert_eq!(plain.team.posture, with_evidence.team.posture);
        assert!(with_evidence
            .coverage
            .evidence_sources
            .iter()
            .any(|source| source == "kill_evidence"));
        assert!(with_evidence
            .diagnostics
            .notes
            .iter()
            .any(|note| note.contains("kill evidence factors:")));
        assert!(with_evidence
            .diagnostics
            .conflicts
            .iter()
            .any(|conflict| conflict.kind == "evidence_victim_multiple_kill_claims"));
        assert!(with_evidence
            .unknowns
            .iter()
            .any(|unknown| unknown.path == "evidence.killReward"));
        assert!(with_evidence
            .team
            .assumptions
            .iter()
            .any(|assumption| assumption.contains("kill evidence factors are derived")));

        let mismatch_input = UnifiedAssembleInput {
            round: 4,
            side: Side::T,
            phase: MOMENT_FREEZE_END,
            team_estimate: None,
            player_estimates: &[],
            observations: None,
            rules: &rules,
            prices: &prices,
        };
        let mismatch =
            assemble_unified_baseline_with_evidence(&mismatch_input, &config, Some(&view));
        assert!(mismatch
            .diagnostics
            .conflicts
            .iter()
            .any(|conflict| conflict.kind == "evidence_round_mismatch"));
        assert!(!mismatch
            .coverage
            .evidence_sources
            .iter()
            .any(|source| source == "kill_evidence"));
    }
}
