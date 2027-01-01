//! Deterministic context-weighted expert mixture for the unified facade.
//!
//! Existing estimators (generic rules, particle filter, rule intervals and
//! static prior) remain independent experts. This module combines their
//! outputs into one legacyshaped [`EconomyEstimate`] input for the unified
//! assembler without hard-selecting a single arm. It is deliberately
//! deterministic and conservative: direct observations are never averaged
//! away, and mixture intervals cover every contributing point estimate.

use super::calibration::UnifiedBandCalibration;
use crate::core::economy_estimation::estimates::{
    CategoricalEstimate, EconomyEstimate, EstimateBasis, EstimationUnknown, EvidenceSummary,
    ModelVersions, NumericEstimate, PlayerEconomyEstimate,
};
use crate::core::economy_estimation::observations::source_priority;
use crate::core::economy_estimation::subjects::{EconomySubject, ResolvedSubject};
use crate::core::provenance::{Confidence, Source};
use crate::core::rules::Side;
use std::collections::{BTreeMap, BTreeSet};

/// Version of the deterministic expert mixture policy.
pub const UNIFIED_MIXTURE_VERSION: &str = "unified-expert-mixture-2026.01.1";
/// Strategy id emitted for blended estimates.
pub const UNIFIED_MIXTURE_STRATEGY_ID: &str = "unified-expert-mixture";
/// Method label emitted for blended estimates.
pub const UNIFIED_MIXTURE_METHOD: &str = "deterministic_context_weighted_expert_mixture";

/// Context used by the deterministic mixture weights.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MixtureContext {
    /// Whether manual overrides are active.
    pub manual_active: bool,
    /// Whether a direct GSI/vision/manual observation is available for the frame.
    pub direct_observation: bool,
    /// Number of causal history rounds available.
    pub history_rounds: u32,
}

/// One expert contribution in the mixture, for diagnostics.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ExpertContribution {
    /// Expert strategy id.
    pub strategy_id: String,
    /// Normalized context weight applied to the expert.
    pub weight: f64,
    /// Whether the expert produced an estimate used by the mixture.
    pub applied: bool,
}

/// Fallback base weights per built-in expert used when the aggregate
/// calibration fixture does not supply a valid `base` weight table.
fn fallback_base_weights() -> BTreeMap<String, f64> {
    BTreeMap::from([
        ("generic-rules".to_string(), 0.45),
        ("enemy-economy-particle".to_string(), 0.25),
        ("enemy-economy-intervals".to_string(), 0.20),
        ("static-prior".to_string(), 0.10),
    ])
}

/// Default base weights per built-in expert, loaded from the versioned
/// aggregate calibration fixture with a conservative fallback.
pub fn base_expert_weights() -> BTreeMap<String, f64> {
    UnifiedBandCalibration::builtin().mixture_weights_or("base", &fallback_base_weights())
}

/// Deterministic context weight policy. Weights are normalized over the
/// available candidate ids; unknown ids are excluded.
pub fn context_expert_weights(
    candidates: &[String],
    context: &MixtureContext,
) -> BTreeMap<String, f64> {
    let calibration = UnifiedBandCalibration::builtin();
    let mut raw = base_expert_weights();
    if context.manual_active {
        // Direct manual facts live in generic-rules; keep priors as weak
        // alternative hypotheses rather than letting them average facts away.
        let fallback = BTreeMap::from([
            ("generic-rules".to_string(), 0.65),
            ("enemy-economy-particle".to_string(), 0.15),
            ("enemy-economy-intervals".to_string(), 0.15),
            ("static-prior".to_string(), 0.05),
        ]);
        raw = calibration.mixture_weights_or("manualActive", &fallback);
    } else if context.direct_observation {
        let fallback = BTreeMap::from([
            ("generic-rules".to_string(), 0.60),
            ("enemy-economy-particle".to_string(), 0.18),
            ("enemy-economy-intervals".to_string(), 0.17),
            ("static-prior".to_string(), 0.05),
        ]);
        raw = calibration.mixture_weights_or("directObservation", &fallback);
    } else if context.history_rounds == 0 {
        // Without causal history, prefer transparent rules over behavior priors.
        let fallback = BTreeMap::from([
            ("generic-rules".to_string(), 0.55),
            ("enemy-economy-particle".to_string(), 0.15),
            ("enemy-economy-intervals".to_string(), 0.20),
            ("static-prior".to_string(), 0.10),
        ]);
        raw = calibration.mixture_weights_or("noHistory", &fallback);
    }
    let mut weighted: BTreeMap<String, f64> = BTreeMap::new();
    for candidate in candidates {
        if let Some(weight) = raw.get(candidate).copied().filter(|w| *w > 0.0) {
            weighted.insert(candidate.clone(), weight);
        }
    }
    let total: f64 = weighted.values().sum();
    if total <= 0.0 {
        return BTreeMap::new();
    }
    weighted.into_iter().map(|(k, w)| (k, w / total)).collect()
}

fn confidence_factor(confidence: Confidence) -> f64 {
    match confidence {
        Confidence::High => 1.0,
        Confidence::Medium => 0.8,
        Confidence::Low => 0.55,
        Confidence::Unknown => 0.25,
    }
}

fn worst_confidence(values: impl IntoIterator<Item = Confidence>) -> Confidence {
    fn rank(confidence: Confidence) -> u8 {
        match confidence {
            Confidence::High => 0,
            Confidence::Medium => 1,
            Confidence::Low => 2,
            Confidence::Unknown => 3,
        }
    }
    values
        .into_iter()
        .max_by_key(|c| rank(*c))
        .unwrap_or(Confidence::Unknown)
}

fn push_unique<T: PartialEq>(items: &mut Vec<T>, value: T) {
    if !items.iter().any(|existing| existing == &value) {
        items.push(value);
    }
}

fn weighted_mean(parts: &[(f64, f64)]) -> Option<f64> {
    let total: f64 = parts.iter().map(|(_, w)| *w).sum();
    if total <= 0.0 || !total.is_finite() {
        return None;
    }
    Some(parts.iter().map(|(v, w)| v * w).sum::<f64>() / total)
}

/// Blend one metric across experts. Direct observations (GSI/manual) win
/// rather than being averaged with priors. Otherwise expert weights act as a
/// deterministic mixture with conservative interval coverage.
fn blend_metric(candidates: &[(&NumericEstimate, f64)]) -> Option<NumericEstimate> {
    let valid: Vec<(&NumericEstimate, f64)> = candidates
        .iter()
        .copied()
        .filter(|(_, w)| w.is_finite() && *w > 0.0)
        .collect();
    if valid.is_empty() {
        return None;
    }
    let direct = valid
        .iter()
        .filter(|(metric, _)| matches!(metric.source, Source::Gsi | Source::Manual))
        .max_by(|(a, _), (b, _)| {
            source_priority(a.source)
                .cmp(&source_priority(b.source))
                .then_with(|| {
                    confidence_factor(b.confidence).total_cmp(&confidence_factor(a.confidence))
                })
        });
    if let Some((selected, _)) = direct {
        let mut out = (*selected).clone();
        out.assumptions.push(format!(
            "direct {:?} observation retained by unified expert mixture (not averaged with priors)",
            selected.source
        ));
        return Some(out);
    }

    let mut points = Vec::new();
    let mut lows = Vec::new();
    let mut highs = Vec::new();
    let mut nominal = Vec::new();
    let mut sources = Vec::new();
    let mut confidences = Vec::new();
    let mut basis = valid[0].0.basis;
    let mut std_parts = Vec::new();
    let mut assumptions = Vec::new();
    for (metric, weight) in &valid {
        if let Some(point) = metric.point.filter(|v| v.is_finite()) {
            points.push((point, *weight));
        }
        if let Some(low) = metric.low.filter(|v| v.is_finite()) {
            lows.push((low, *weight));
        }
        if let Some(high) = metric.high.filter(|v| v.is_finite()) {
            highs.push((high, *weight));
        }
        if let Some(coverage) = metric.nominal_coverage.filter(|v| v.is_finite()) {
            nominal.push((coverage, *weight));
        }
        if let Some(std_dev) = metric.std_dev.filter(|v| v.is_finite()) {
            std_parts.push((std_dev, *weight));
        }
        sources.push(metric.source);
        confidences.push(metric.confidence);
        basis = basis.combine(metric.basis);
        for assumption in &metric.assumptions {
            push_unique(&mut assumptions, assumption.clone());
        }
    }
    let point = weighted_mean(&points);
    let mut low = weighted_mean(&lows);
    let mut high = weighted_mean(&highs);
    if point.is_some() {
        if let Some(min_point) = valid
            .iter()
            .filter_map(|(metric, _)| metric.point)
            .filter(|v| v.is_finite())
            .reduce(f64::min)
        {
            low = Some(low.map(|value| value.min(min_point)).unwrap_or(min_point));
        }
        if let Some(max_point) = valid
            .iter()
            .filter_map(|(metric, _)| metric.point)
            .filter(|v| v.is_finite())
            .reduce(f64::max)
        {
            high = Some(high.map(|value| value.max(max_point)).unwrap_or(max_point));
        }
    }
    let source = sources
        .iter()
        .copied()
        .reduce(|a, b| if a == b { a } else { Source::Inferred })
        .unwrap_or(Source::Unknown);
    let mut out = NumericEstimate::new(
        point,
        low,
        high,
        source,
        worst_confidence(confidences),
        basis,
    );
    out.std_dev = weighted_mean(&std_parts);
    out.nominal_coverage = weighted_mean(&nominal);
    out.assumptions = assumptions;
    out.assumptions.push(format!(
        "unified expert mixture combined {} expert output(s) under {}",
        valid.len(),
        UNIFIED_MIXTURE_VERSION
    ));
    Some(out)
}

fn blend_tag(candidates: &[(&CategoricalEstimate, f64)]) -> Option<CategoricalEstimate> {
    let valid: Vec<(&CategoricalEstimate, f64)> = candidates
        .iter()
        .copied()
        .filter(|(_, w)| w.is_finite() && *w > 0.0)
        .collect();
    if valid.is_empty() {
        return None;
    }
    let direct = valid
        .iter()
        .filter(|(tag, _)| matches!(tag.source, Source::Gsi | Source::Manual))
        .max_by_key(|(tag, _)| source_priority(tag.source));
    if let Some((selected, _)) = direct {
        return Some((*selected).clone());
    }
    let mut dist: BTreeMap<String, f64> = BTreeMap::new();
    let mut sources = Vec::new();
    let mut confidences = Vec::new();
    let mut basis = valid[0].0.basis;
    let mut assumptions = Vec::new();
    for (tag, weight) in &valid {
        if tag.distribution.is_empty() {
            if let Some(point) = &tag.point {
                *dist.entry(point.clone()).or_insert(0.0) += *weight;
            }
        } else {
            for (class, prob) in &tag.distribution {
                if prob.is_finite() && *prob > 0.0 {
                    *dist.entry(class.clone()).or_insert(0.0) += prob * *weight;
                }
            }
        }
        sources.push(tag.source);
        confidences.push(tag.confidence);
        basis = basis.combine(tag.basis);
        for assumption in &tag.assumptions {
            push_unique(&mut assumptions, assumption.clone());
        }
    }
    let total: f64 = dist.values().sum();
    if total <= 0.0 {
        return None;
    }
    for value in dist.values_mut() {
        *value /= total;
    }
    let point = dist
        .iter()
        .max_by(|a, b| a.1.total_cmp(b.1).then_with(|| b.0.cmp(a.0)))
        .map(|(class, _)| class.clone());
    let source = sources
        .iter()
        .copied()
        .reduce(|a, b| if a == b { a } else { Source::Inferred })
        .unwrap_or(Source::Unknown);
    Some(CategoricalEstimate {
        point,
        distribution: dist,
        source,
        confidence: worst_confidence(confidences),
        basis,
        assumptions,
    })
}

fn blend_player(
    key: &str,
    candidates: &[(&PlayerEconomyEstimate, f64)],
) -> Option<PlayerEconomyEstimate> {
    let valid: Vec<(&PlayerEconomyEstimate, f64)> = candidates
        .iter()
        .copied()
        .filter(|(_, w)| w.is_finite() && *w > 0.0)
        .collect();
    if valid.is_empty() {
        return None;
    }
    let first = valid[0].0;
    let mut metric_keys = BTreeSet::new();
    let mut tag_keys = BTreeSet::new();
    let mut assumptions = Vec::new();
    let mut unknowns = Vec::new();
    for (player, _) in &valid {
        metric_keys.extend(player.metrics.keys().cloned());
        tag_keys.extend(player.tags.keys().cloned());
        for assumption in &player.assumptions {
            push_unique(&mut assumptions, assumption.clone());
        }
        for unknown in &player.unknowns {
            push_unique(&mut unknowns, unknown.clone());
        }
    }
    let mut metrics = BTreeMap::new();
    for metric_key in metric_keys {
        let parts: Vec<(&NumericEstimate, f64)> = valid
            .iter()
            .filter_map(|(player, weight)| {
                player
                    .metrics
                    .get(&metric_key)
                    .map(|metric| (metric, *weight))
            })
            .collect();
        if let Some(metric) = blend_metric(&parts) {
            metrics.insert(metric_key, metric);
        }
    }
    let mut tags = BTreeMap::new();
    for tag_key in tag_keys {
        let parts: Vec<(&CategoricalEstimate, f64)> = valid
            .iter()
            .filter_map(|(player, weight)| player.tags.get(&tag_key).map(|tag| (tag, *weight)))
            .collect();
        if let Some(tag) = blend_tag(&parts) {
            tags.insert(tag_key, tag);
        }
    }
    let point = first.player_id.clone();
    let name = first.name.clone();
    let side = first.side;
    let slot = first.slot;
    let identified = valid.iter().any(|(p, _)| p.identified);
    let source = metrics
        .values()
        .map(|m| m.source)
        .max_by_key(|source| source_priority(*source))
        .unwrap_or(Source::Inferred);
    let confidence = worst_confidence(valid.iter().map(|(p, _)| p.confidence));
    let basis = valid.iter().map(|(p, _)| p.basis).fold(
        metrics
            .values()
            .next()
            .map(|m| m.basis)
            .unwrap_or(first.basis),
        |a, b| a.combine(b),
    );
    assumptions.push(format!(
        "player row '{}' blended from {} expert row(s) under {}",
        key,
        valid.len(),
        UNIFIED_MIXTURE_VERSION
    ));
    Some(PlayerEconomyEstimate {
        player_id: point,
        name,
        side,
        slot,
        identified,
        metrics,
        tags,
        source,
        confidence,
        basis,
        assumptions,
        unknowns,
    })
}

fn player_key(player: &PlayerEconomyEstimate) -> String {
    player
        .player_id
        .as_deref()
        .or(player.name.as_deref())
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| format!("__slot_{:?}", player.slot))
}

/// Blend multiple expert estimates for one subject into one deterministic
/// [`EconomyEstimate`]. Returns `None` when there are no estimates or the
/// experts disagree on the subject identity/side.
pub fn blend_expert_estimates(
    subject: EconomySubject,
    resolved: ResolvedSubject,
    round: u32,
    phase: &str,
    experts: &[EconomyEstimate],
    context: &MixtureContext,
) -> Option<EconomyEstimate> {
    let target_side: Side = resolved.side();
    let target_team = resolved.is_team();
    let usable: Vec<&EconomyEstimate> = experts
        .iter()
        .filter(|estimate| {
            estimate.resolved.side() == target_side
                && estimate.resolved.is_team() == target_team
                && match (&resolved, &estimate.resolved) {
                    (
                        ResolvedSubject::Player {
                            player_id: want_id,
                            name: want_name,
                            ..
                        },
                        ResolvedSubject::Player {
                            player_id: got_id,
                            name: got_name,
                            ..
                        },
                    ) => {
                        let want = want_id
                            .as_deref()
                            .or(want_name.as_deref())
                            .map(|v| v.trim().to_ascii_lowercase());
                        let got = got_id
                            .as_deref()
                            .or(got_name.as_deref())
                            .map(|v| v.trim().to_ascii_lowercase());
                        want.is_none() || want == got
                    }
                    _ => true,
                }
        })
        .collect();
    if usable.is_empty() {
        return None;
    }
    let candidate_ids: Vec<String> = usable
        .iter()
        .map(|estimate| estimate.versions.strategy_id.clone())
        .collect();
    let weights = context_expert_weights(&candidate_ids, context);
    let mut weighted: Vec<(&EconomyEstimate, f64)> = Vec::new();
    for estimate in &usable {
        let base = weights
            .get(&estimate.versions.strategy_id)
            .copied()
            .unwrap_or_else(|| 1.0 / usable.len().max(1) as f64);
        let weight = base * confidence_factor(estimate.confidence);
        weighted.push((estimate, weight.max(f64::EPSILON)));
    }

    let mut metric_keys = BTreeSet::new();
    let mut tag_keys = BTreeSet::new();
    let mut all_players: BTreeMap<String, Vec<(&PlayerEconomyEstimate, f64)>> = BTreeMap::new();
    let mut assumptions = Vec::new();
    let mut unknowns: Vec<EstimationUnknown> = Vec::new();
    let mut evidence = EvidenceSummary::default();
    let mut input_versions = Vec::new();
    for (estimate, weight) in &weighted {
        metric_keys.extend(estimate.metrics.keys().cloned());
        tag_keys.extend(estimate.tags.keys().cloned());
        for player in &estimate.players {
            all_players
                .entry(player_key(player))
                .or_default()
                .push((player, *weight));
        }
        for assumption in &estimate.assumptions {
            push_unique(&mut assumptions, assumption.clone());
        }
        for unknown in &estimate.unknowns {
            push_unique(&mut unknowns, unknown.clone());
        }
        evidence.merge_from(&estimate.evidence);
        push_unique(&mut input_versions, estimate.versions.clone());
    }

    let mut metrics = BTreeMap::new();
    for metric_key in metric_keys {
        let parts: Vec<(&NumericEstimate, f64)> = weighted
            .iter()
            .filter_map(|(estimate, weight)| {
                estimate
                    .metrics
                    .get(&metric_key)
                    .map(|metric| (metric, *weight))
            })
            .collect();
        if let Some(metric) = blend_metric(&parts) {
            metrics.insert(metric_key, metric);
        }
    }
    let mut tags = BTreeMap::new();
    for tag_key in tag_keys {
        let parts: Vec<(&CategoricalEstimate, f64)> = weighted
            .iter()
            .filter_map(|(estimate, weight)| estimate.tags.get(&tag_key).map(|tag| (tag, *weight)))
            .collect();
        if let Some(tag) = blend_tag(&parts) {
            tags.insert(tag_key, tag);
        }
    }
    let mut players = Vec::new();
    for (key, parts) in &all_players {
        if let Some(player) = blend_player(key, parts) {
            players.push(player);
        }
    }
    players.sort_by(|a, b| {
        a.slot
            .unwrap_or(u32::MAX)
            .cmp(&b.slot.unwrap_or(u32::MAX))
            .then_with(|| player_key(a).cmp(&player_key(b)))
    });

    let source = metrics
        .values()
        .map(|m| m.source)
        .reduce(|a, b| if a == b { a } else { Source::Inferred })
        .unwrap_or(Source::Inferred);
    let confidence = worst_confidence(weighted.iter().map(|(e, _)| e.confidence));
    let basis = weighted
        .iter()
        .map(|(e, _)| e.basis)
        .fold(EstimateBasis::Unknown, |a, b| a.combine(b));
    let coverage = weighted
        .iter()
        .filter_map(|(e, _)| Some((e.interval_nominal_coverage, 1.0)))
        .collect::<Vec<(f64, f64)>>();
    let interval_nominal_coverage = weighted_mean(&coverage)
        .filter(|v| v.is_finite())
        .unwrap_or(0.0);
    let mut assumption_ids = Vec::new();
    for (estimate, _) in &weighted {
        push_unique(
            &mut assumption_ids,
            format!(
                "expert '{}' (method {})",
                estimate.versions.strategy_id, estimate.method
            ),
        );
    }
    assumptions.push(format!(
        "unified facade blended {} expert estimate(s) with deterministic context weights [{}] under {}",
        weighted.len(),
        assumption_ids.join(", "),
        UNIFIED_MIXTURE_VERSION
    ));
    let versions = ModelVersions {
        strategy_id: UNIFIED_MIXTURE_STRATEGY_ID.to_string(),
        estimator_version: UNIFIED_MIXTURE_VERSION.to_string(),
        calibration_version: usable[0].versions.calibration_version.clone(),
        ruleset_version: usable[0].versions.ruleset_version.clone(),
    };
    Some(EconomyEstimate {
        subject,
        resolved,
        round,
        phase: phase.to_string(),
        metrics,
        tags,
        players,
        source,
        confidence,
        basis,
        assumptions,
        unknowns,
        evidence,
        versions,
        method: UNIFIED_MIXTURE_METHOD.to_string(),
        interval_nominal_coverage,
    })
}

/// Build deterministic diagnostics describing which experts contributed.
pub fn expert_contributions(
    experts: &[EconomyEstimate],
    context: &MixtureContext,
) -> Vec<ExpertContribution> {
    let ids: Vec<String> = experts
        .iter()
        .map(|e| e.versions.strategy_id.clone())
        .collect();
    let weights = context_expert_weights(&ids, context);
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for id in ids {
        if !seen.insert(id.clone()) {
            continue;
        }
        let applied = experts.iter().any(|e| e.versions.strategy_id == id);
        out.push(ExpertContribution {
            weight: weights.get(&id).copied().unwrap_or(0.0),
            strategy_id: id,
            applied,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::economy_estimation::estimates::{
        EstimateBasis, METRIC_POST_BUY_MONEY, METRIC_PRE_BUY_MONEY,
    };
    use crate::core::economy_estimation::subjects::ResolvedSubject;

    fn team_estimate(
        strategy_id: &str,
        post: f64,
        low: f64,
        high: f64,
        source: Source,
    ) -> EconomyEstimate {
        let mut metrics = BTreeMap::new();
        metrics.insert(
            METRIC_POST_BUY_MONEY.to_string(),
            NumericEstimate::new(
                Some(post),
                Some(low),
                Some(high),
                source,
                Confidence::Medium,
                EstimateBasis::CalibratedPrior,
            ),
        );
        metrics.insert(
            METRIC_PRE_BUY_MONEY.to_string(),
            NumericEstimate::rules(post + 1000.0),
        );
        let mut players = Vec::new();
        players.push(PlayerEconomyEstimate {
            player_id: Some("p1".to_string()),
            name: Some("Alice".to_string()),
            side: Side::T,
            slot: Some(0),
            identified: true,
            metrics: metrics.clone(),
            tags: BTreeMap::new(),
            source,
            confidence: Confidence::Medium,
            basis: EstimateBasis::CalibratedPrior,
            assumptions: Vec::new(),
            unknowns: Vec::new(),
        });
        EconomyEstimate {
            subject: EconomySubject::EnemyTeam,
            resolved: ResolvedSubject::Team { side: Side::T },
            round: 5,
            phase: "freeze_end".to_string(),
            metrics,
            tags: BTreeMap::new(),
            players,
            source,
            confidence: Confidence::Medium,
            basis: EstimateBasis::CalibratedPrior,
            assumptions: Vec::new(),
            unknowns: Vec::new(),
            evidence: EvidenceSummary::default(),
            versions: ModelVersions {
                strategy_id: strategy_id.to_string(),
                estimator_version: "test-1".to_string(),
                calibration_version: "test-cal".to_string(),
                ruleset_version: "test-rules".to_string(),
            },
            method: "test".to_string(),
            interval_nominal_coverage: 0.8,
        }
    }

    #[test]
    fn weights_are_deterministic_and_normalized() {
        let context = MixtureContext {
            history_rounds: 5,
            ..Default::default()
        };
        let ids = vec![
            "generic-rules".to_string(),
            "enemy-economy-particle".to_string(),
            "enemy-economy-intervals".to_string(),
            "static-prior".to_string(),
        ];
        let weights = context_expert_weights(&ids, &context);
        assert!((weights.values().sum::<f64>() - 1.0).abs() < 1e-9);
        assert!(weights["generic-rules"] > weights["static-prior"]);
        assert_eq!(
            context_expert_weights(&ids, &context),
            weights,
            "weights must be deterministic"
        );
    }

    #[test]
    fn mixture_blends_prior_experts_and_widens_support() {
        let context = MixtureContext {
            history_rounds: 4,
            ..Default::default()
        };
        let experts = vec![
            team_estimate(
                "enemy-economy-particle",
                4000.0,
                3000.0,
                5000.0,
                Source::Inferred,
            ),
            team_estimate(
                "enemy-economy-intervals",
                6000.0,
                5000.0,
                7000.0,
                Source::Inferred,
            ),
        ];
        let blended = blend_expert_estimates(
            EconomySubject::EnemyTeam,
            ResolvedSubject::Team { side: Side::T },
            5,
            "freeze_end",
            &experts,
            &context,
        )
        .expect("blended estimate");
        let metric = blended.metric(METRIC_POST_BUY_MONEY).unwrap();
        let point = metric.point.unwrap();
        assert!(point > 4000.0 && point < 6000.0);
        assert!(metric.low.unwrap() <= 4000.0);
        assert!(metric.high.unwrap() >= 6000.0);
        assert_eq!(blended.versions.strategy_id, UNIFIED_MIXTURE_STRATEGY_ID);
        assert_eq!(blended.players.len(), 1);
        assert!(blended.players[0]
            .metrics
            .get(METRIC_POST_BUY_MONEY)
            .and_then(|m| m.point)
            .is_some());
    }

    #[test]
    fn direct_observation_is_retained_verbatim() {
        let context = MixtureContext {
            direct_observation: true,
            ..Default::default()
        };
        let experts = vec![
            team_estimate(
                "enemy-economy-particle",
                4000.0,
                3000.0,
                5000.0,
                Source::Inferred,
            ),
            team_estimate("generic-rules", 2500.0, 2500.0, 2500.0, Source::Gsi),
        ];
        let blended = blend_expert_estimates(
            EconomySubject::EnemyTeam,
            ResolvedSubject::Team { side: Side::T },
            5,
            "freeze_end",
            &experts,
            &context,
        )
        .expect("blended estimate");
        let metric = blended.metric(METRIC_POST_BUY_MONEY).unwrap();
        assert_eq!(metric.point, Some(2500.0));
        assert_eq!(metric.source, Source::Gsi);
    }
}
