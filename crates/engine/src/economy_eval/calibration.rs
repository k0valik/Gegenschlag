//! Offline aggregate-only calibration derivation from unified evaluation
//! reports. No raw names/IDs/rows are emitted; only metrics/sample counts and
//! versioned band inflation factors. Existing expert calibration fixtures are
//! never modified.

use super::metrics::{ScopeMetrics, SliceReport, CORE_METRICS};
use super::report::EvalReport;
use crate::core::economy_estimation::unified::{
    CalibrationSampleCounts, UnifiedBandCalibration, UNIFIED_BAND_CALIBRATION_SCHEMA,
    UNIFIED_BAND_CALIBRATION_VERSION,
};
use std::collections::BTreeMap;

const MIN_CALIBRATION_BAND_SAMPLES: u64 = 20;

fn aggregate_scope(team: &ScopeMetrics, player: &ScopeMetrics) -> (u64, Option<f64>, u64, u64) {
    let mut band_weight = 0u64;
    let mut covered_mass = 0.0_f64;
    let mut team_n = 0u64;
    let mut player_n = 0u64;
    for metric in CORE_METRICS {
        if let Some(summary) = team.numeric.get(*metric) {
            team_n = team_n.saturating_add(summary.n);
            if let Some(coverage) = summary
                .interval_coverage
                .filter(|value| value.is_finite())
                .filter(|_| summary.band_count > 0)
            {
                let weight = summary.band_count;
                band_weight = band_weight.saturating_add(weight);
                covered_mass += coverage.clamp(0.0, 1.0) * weight as f64;
            }
        }
        if let Some(summary) = player.numeric.get(*metric) {
            player_n = player_n.saturating_add(summary.n);
            if let Some(coverage) = summary
                .interval_coverage
                .filter(|value| value.is_finite())
                .filter(|_| summary.band_count > 0)
            {
                let weight = summary.band_count;
                band_weight = band_weight.saturating_add(weight);
                covered_mass += coverage.clamp(0.0, 1.0) * weight as f64;
            }
        }
    }
    let coverage = if band_weight > 0 {
        Some(covered_mass / band_weight as f64)
    } else {
        None
    };
    (team_n, coverage, player_n, band_weight)
}

fn scale_from_coverage(coverage: Option<f64>, band_weight: u64, nominal: f64) -> f64 {
    let Some(coverage) = coverage.filter(|value| value.is_finite()) else {
        return 1.0;
    };
    if band_weight < MIN_CALIBRATION_BAND_SAMPLES {
        return 1.0;
    }
    let scale = if coverage < nominal - 0.02 {
        ((nominal + 0.02) / coverage.clamp(0.05, 1.0)).clamp(1.0, 2.0)
    } else if coverage > nominal + 0.08 {
        ((nominal + 0.04) / coverage.clamp(0.05, 1.0)).clamp(0.85, 1.0)
    } else {
        1.0
    };
    (scale * 10_000.0).round() / 10_000.0
}

fn slice_quality(slice: &SliceReport) -> (Option<f64>, u64) {
    let (_, coverage, _, weight) = aggregate_scope(&slice.team, &slice.player);
    (coverage, weight)
}

/// Derive a deterministic aggregate-only calibration fixture from an
/// evaluation report. The result is provisional: it is meant to be reviewed,
/// versioned and applied through the explicit calibration fixture, never as
/// hidden live learning.
pub fn derive_calibration_from_report(report: &EvalReport) -> UnifiedBandCalibration {
    let nominal = 0.8;
    let (team_n, overall_coverage, player_n, overall_weight) =
        aggregate_scope(&report.metrics.team, &report.metrics.player);
    let default_scale = scale_from_coverage(overall_coverage, overall_weight, nominal);
    let mut band_inflation = BTreeMap::new();
    band_inflation.insert("default".to_string(), default_scale);
    if let Some(regimes) = report.slices.get("evidenceRegime") {
        for (regime, slice) in regimes {
            let (coverage, weight) = slice_quality(slice);
            let scale = scale_from_coverage(coverage, weight, nominal);
            if regime.trim().is_empty() {
                continue;
            }
            band_inflation.insert(regime.trim().to_ascii_lowercase(), scale);
        }
    }
    let frozen_weights = UnifiedBandCalibration::builtin().mixture_weights.clone();
    let mut hash_parts = vec![UNIFIED_BAND_CALIBRATION_VERSION.to_string()];
    for (key, value) in &band_inflation {
        hash_parts.push(format!("inflation:{key}:{value:.6}"));
    }
    for (context, weights) in &frozen_weights {
        for (expert, weight) in weights {
            hash_parts.push(format!("weight:{context}:{expert}:{weight:.6}"));
        }
    }
    UnifiedBandCalibration {
        schema: UNIFIED_BAND_CALIBRATION_SCHEMA.to_string(),
        version: UNIFIED_BAND_CALIBRATION_VERSION.to_string(),
        aggregate_only: true,
        nominal_coverage: nominal,
        config_hash: UnifiedBandCalibration::config_hash(&hash_parts),
        provenance: format!(
            "Aggregate-only offline derivation from unified-economy-eval report predictor='{}' (demos={}, regimes={}); provisional, no raw rows/identities, not universal ground truth.",
            report.selection.predictor,
            report.selection.demo_count,
            report.selection.evidence_regimes.join(",")
        ),
        sample_counts: CalibrationSampleCounts {
            team_numeric_observations: team_n,
            player_numeric_observations: player_n,
        },
        band_inflation,
        mixture_weights: frozen_weights,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::economy_eval::metrics::{NumericSummary, ScopeMetrics, SliceReport};
    use crate::economy_eval::report::{EvalReport, SelectionSummary};

    fn scope_with_coverage(coverage: f64, band_count: u64) -> ScopeMetrics {
        let mut numeric = BTreeMap::new();
        numeric.insert(
            "postBuyMoney".to_string(),
            NumericSummary {
                n: band_count,
                band_count,
                interval_coverage: Some(coverage),
                ..Default::default()
            },
        );
        ScopeMetrics {
            numeric,
            ..Default::default()
        }
    }

    #[test]
    fn builtin_fixture_is_aggregate_only_and_has_bounded_inflation() {
        let calibration = UnifiedBandCalibration::builtin();
        assert_eq!(calibration.schema, UNIFIED_BAND_CALIBRATION_SCHEMA);
        assert!(calibration.aggregate_only);
        assert!(calibration.band_inflation_for("default") >= 0.75);
        assert!(calibration.band_inflation_for("unknown-regime") >= 0.75);
        assert!(!calibration.mixture_weights.is_empty());
        assert!(calibration.mixture_weights.values().all(|weights| {
            weights
                .values()
                .all(|value| value.is_finite() && *value > 0.0)
        }));
    }

    #[test]
    fn derivation_records_undercoverage_inflation_and_never_emits_raw_rows() {
        let mut report = EvalReport {
            selection: SelectionSummary {
                predictor: "unified-joint".to_string(),
                demo_count: 3,
                evidence_regimes: vec!["roster_kda".to_string()],
                ..Default::default()
            },
            ..Default::default()
        };
        report.metrics.team = scope_with_coverage(0.50, 100);
        report.metrics.player = scope_with_coverage(0.50, 100);
        let slice = SliceReport {
            team: scope_with_coverage(0.50, 100),
            player: scope_with_coverage(0.50, 100),
            ..Default::default()
        };
        report.slices.insert(
            "evidenceRegime".to_string(),
            BTreeMap::from([("roster_kda".to_string(), slice)]),
        );
        let calibration = derive_calibration_from_report(&report);
        assert!(calibration.aggregate_only);
        assert!(calibration.band_inflation_for("default") > 1.0);
        assert!(calibration.band_inflation_for("roster_kda") > 1.0);
        assert_eq!(calibration.sample_counts.team_numeric_observations, 100);
        assert_eq!(calibration.sample_counts.player_numeric_observations, 100);
        let text = serde_json::to_string(&calibration).unwrap();
        assert!(!text.contains("alice"));
        assert!(!text.contains("7656"));
        assert!(text.contains("aggregateOnly"));
    }

    #[test]
    fn insufficient_samples_stay_neutral_instead_of_overfitting() {
        let mut report = EvalReport::default();
        report.metrics.team = scope_with_coverage(0.25, 3);
        report.metrics.player = scope_with_coverage(0.25, 3);
        let calibration = derive_calibration_from_report(&report);
        assert_eq!(calibration.band_inflation_for("default"), 1.0);
    }
}
