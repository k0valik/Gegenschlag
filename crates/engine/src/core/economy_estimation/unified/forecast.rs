//! Convert exposed joint-posterior samples into deterministic current-round
//! estimates suitable for the forecast sample-propagation path.
//!
//! Each sample estimate carries point values from one weighted joint posterior
//! sample so the scenario forecaster can apply rules to every sample and
//! aggregate team/player forecast bands from the same propagated sample set.
//! Unknown roster slots remain in the team total, while player rows only cover
//! resolved/known slots (matching the unified scoreboard contract).

use super::contract::UnifiedEconomyEstimate;
use super::joint::JointPosteriorSample;
use crate::core::economy_estimation::estimates::{
    EconomyEstimate, ModelVersions, NumericEstimate, PlayerEconomyEstimate,
};
use crate::core::economy_estimation::forecast::JointForecastSample;
use crate::core::economy_estimation::subjects::{EconomySubject, ResolvedSubject};
use crate::core::provenance::{Confidence, Source};
use std::collections::BTreeMap;

fn exact_metric(value: f64, prior: Option<&NumericEstimate>) -> NumericEstimate {
    let source = prior
        .map(|metric| metric.source)
        .unwrap_or(Source::Inferred);
    let confidence = prior
        .map(|metric| metric.confidence)
        .unwrap_or(Confidence::Low);
    let basis = prior
        .map(|metric| metric.basis)
        .unwrap_or(crate::core::economy_estimation::estimates::EstimateBasis::CalibratedPrior);
    let mut estimate = NumericEstimate::new(
        Some(value),
        Some(value),
        Some(value),
        source,
        confidence,
        basis,
    );
    estimate.median = Some(value);
    estimate.std_dev = Some(0.0);
    estimate.nominal_coverage = Some(1.0);
    estimate.quantiles.insert("p10".to_string(), value);
    estimate.quantiles.insert("p50".to_string(), value);
    estimate.quantiles.insert("p90".to_string(), value);
    estimate
}

fn sample_versions(unified: &UnifiedEconomyEstimate) -> ModelVersions {
    ModelVersions {
        strategy_id: format!("{}:forecast-sample", unified.versions.estimator_version),
        estimator_version: unified.versions.estimator_version.clone(),
        calibration_version: unified.versions.band_policy_version.clone(),
        ruleset_version: unified.versions.ruleset_version.clone(),
    }
}

fn sum_slot_metric(sample: &JointPosteriorSample, key: &str) -> Option<f64> {
    let mut total = 0.0;
    for slot in &sample.slots {
        total += *slot.metrics.get(key)?;
    }
    Some(total)
}

fn build_team_sample_estimate(
    subject: EconomySubject,
    resolved: ResolvedSubject,
    unified: &UnifiedEconomyEstimate,
    sample: &JointPosteriorSample,
) -> Option<EconomyEstimate> {
    let Some(first_slot) = sample.slots.first() else {
        return None;
    };
    let metric_keys: Vec<String> = first_slot
        .metrics
        .keys()
        .filter(|key| {
            sample
                .slots
                .iter()
                .all(|slot| slot.metrics.contains_key(*key))
        })
        .cloned()
        .collect();
    let mut metrics = BTreeMap::new();
    for key in &metric_keys {
        let value = sum_slot_metric(sample, key)?;
        let prior = unified.team.metrics.get(key);
        metrics.insert(key.clone(), exact_metric(value, prior));
    }
    let mut players = Vec::new();
    for row in &unified.players {
        let Some(slot) = sample.slots.iter().find(|slot| {
            !slot.is_unknown_slot
                && (row
                    .slot
                    .map(|slot_index| slot.slot == slot_index)
                    .unwrap_or(false)
                    || (row
                        .player_id
                        .as_deref()
                        .is_some_and(|id| slot.player_id.as_deref() == Some(id)))
                    || (row
                        .name
                        .as_deref()
                        .is_some_and(|name| slot.name.as_deref() == Some(name))))
        }) else {
            continue;
        };
        let mut player_metrics = BTreeMap::new();
        for (key, prior) in &row.metrics {
            if let Some(value) = slot.metrics.get(key) {
                player_metrics.insert(key.clone(), exact_metric(*value, Some(prior)));
            }
        }
        players.push(PlayerEconomyEstimate {
            player_id: row.player_id.clone(),
            name: row.name.clone(),
            side: row.side,
            slot: row.slot,
            identified: row.identified,
            metrics: player_metrics,
            tags: row.tags.clone(),
            source: row.source,
            confidence: row.confidence,
            basis: row.basis,
            assumptions: row.assumptions.clone(),
            unknowns: row.unknowns.clone(),
        });
    }
    Some(EconomyEstimate {
        subject,
        resolved,
        round: unified.round,
        phase: unified.phase.clone(),
        metrics,
        tags: unified.team.tags.clone(),
        players,
        source: unified.team.source,
        confidence: unified.team.confidence,
        basis: unified.team.basis,
        assumptions: unified.assumptions.clone(),
        unknowns: unified.unknowns.clone(),
        evidence: unified.evidence.clone(),
        versions: sample_versions(unified),
        method: format!("{}:forecast-sample", unified.method),
        interval_nominal_coverage: unified
            .team
            .metrics
            .values()
            .filter_map(|metric| metric.nominal_coverage)
            .fold(0.0_f64, f64::max),
    })
}

fn build_player_sample_estimate(
    subject: EconomySubject,
    resolved: ResolvedSubject,
    unified: &UnifiedEconomyEstimate,
    sample: &JointPosteriorSample,
) -> Option<EconomyEstimate> {
    let ResolvedSubject::Player {
        player_id,
        name,
        slot,
        ..
    } = &resolved
    else {
        return None;
    };
    let key = player_id
        .as_deref()
        .or(name.as_deref())
        .map(|text| text.trim().to_ascii_lowercase());
    let slot_sample = sample.slots.iter().find(|candidate| {
        !candidate.is_unknown_slot
            && (slot.is_some_and(|index| candidate.slot == u32::from(index))
                || key.as_deref().is_some_and(|key| {
                    candidate
                        .player_id
                        .as_deref()
                        .map(|value| value.trim().to_ascii_lowercase())
                        .as_deref()
                        == Some(key)
                        || candidate
                            .name
                            .as_deref()
                            .map(|value| value.trim().to_ascii_lowercase())
                            .as_deref()
                            == Some(key)
                }))
    })?;
    let row = unified.players.iter().find(|row| {
        slot.is_some_and(|index| row.slot == Some(u32::from(index)))
            || row.player_id.as_deref() == player_id.as_deref()
            || row.name.as_deref() == name.as_deref()
    });
    let mut metrics = BTreeMap::new();
    for (metric_key, value) in &slot_sample.metrics {
        let prior = row.and_then(|row| row.metrics.get(metric_key));
        metrics.insert(metric_key.clone(), exact_metric(*value, prior));
    }
    Some(EconomyEstimate {
        subject,
        resolved: resolved.clone(),
        round: unified.round,
        phase: unified.phase.clone(),
        metrics,
        tags: row.map(|row| row.tags.clone()).unwrap_or_default(),
        players: Vec::new(),
        source: row.map(|row| row.source).unwrap_or(Source::Inferred),
        confidence: row.map(|row| row.confidence).unwrap_or(Confidence::Low),
        basis: row.map(|row| row.basis).unwrap_or(unified.team.basis),
        assumptions: unified.assumptions.clone(),
        unknowns: unified.unknowns.clone(),
        evidence: unified.evidence.clone(),
        versions: sample_versions(unified),
        method: format!("{}:forecast-sample", unified.method),
        interval_nominal_coverage: unified
            .team
            .metrics
            .values()
            .filter_map(|metric| metric.nominal_coverage)
            .fold(0.0_f64, f64::max),
    })
}

/// Convert weighted joint samples for one subject into deterministic forecast
/// inputs. Opponent team samples are paired by index when available so the
/// outcome-model context uses the same sample index; missing opponent samples
/// leave the opponent features absent (calibrated model fallback behavior).
pub fn build_joint_forecast_samples(
    subject: &EconomySubject,
    resolved: &ResolvedSubject,
    unified: &UnifiedEconomyEstimate,
    samples: &[JointPosteriorSample],
    opponent_unified: Option<&UnifiedEconomyEstimate>,
    opponent_samples: Option<&[JointPosteriorSample]>,
) -> Vec<JointForecastSample> {
    let opponent_resolved = ResolvedSubject::Team {
        side: resolved.side().opposite(),
    };
    let mut output = Vec::with_capacity(samples.len());
    for (index, sample) in samples.iter().enumerate() {
        if !sample.weight.is_finite() || sample.weight < 0.0 {
            continue;
        }
        let estimate = if resolved.is_team() {
            build_team_sample_estimate(subject.clone(), resolved.clone(), unified, sample)
        } else {
            build_player_sample_estimate(subject.clone(), resolved.clone(), unified, sample)
        };
        let Some(estimate) = estimate else {
            continue;
        };
        let opponent_estimate = opponent_unified.zip(opponent_samples).and_then(
            |(opponent_unified, opponent_samples)| {
                let opponent_sample = opponent_samples.get(index)?;
                build_team_sample_estimate(
                    EconomySubject::Team {
                        side: resolved.side().opposite(),
                    },
                    opponent_resolved.clone(),
                    opponent_unified,
                    opponent_sample,
                )
            },
        );
        output.push(JointForecastSample {
            weight: sample.weight,
            estimate,
            opponent_estimate,
        });
    }
    output
}
