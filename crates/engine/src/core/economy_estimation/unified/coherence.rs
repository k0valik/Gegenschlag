//! Deterministic band sanitization and joint team/player coherence constraints.
//!
//! This is the narrow baseline constraint layer: it enforces non-negativity,
//! ordered bands, per-player/team money caps from the versioned `RuleTable`
//! and additive team = sum(player) interval coherence, with explicit conflict
//! records rather than naive point subtraction. It is intentionally
//! conservative and does not mutate deterministic ledger facts.

use super::contract::{UnifiedConflict, UnifiedPlayerRow};
use crate::core::economy_estimation::estimates::{
    EstimateBasis, NumericEstimate, METRIC_EQUIP_VALUE, METRIC_NEXT_PRE_BUY_MONEY,
    METRIC_NEXT_ROUND_EQUIP_VALUE, METRIC_NEXT_ROUND_POST_BUY_MONEY,
    METRIC_NEXT_ROUND_PRE_BUY_MONEY, METRIC_NEXT_ROUND_SPENT, METRIC_POST_BUY_MONEY,
    METRIC_PRE_BUY_MONEY, METRIC_ROUND_END_CASH, METRIC_SPENT,
};
use crate::core::provenance::{Confidence, Source};
use crate::core::rules::RuleTable;
use std::collections::BTreeMap;

/// Whether a metric represents a summable team/player cash/equipment quantity.
pub(crate) fn is_player_additive_metric(key: &str) -> bool {
    matches!(
        key,
        METRIC_PRE_BUY_MONEY
            | METRIC_POST_BUY_MONEY
            | METRIC_SPENT
            | METRIC_EQUIP_VALUE
            | METRIC_NEXT_PRE_BUY_MONEY
            | METRIC_ROUND_END_CASH
            | METRIC_NEXT_ROUND_PRE_BUY_MONEY
            | METRIC_NEXT_ROUND_POST_BUY_MONEY
            | METRIC_NEXT_ROUND_SPENT
            | METRIC_NEXT_ROUND_EQUIP_VALUE
    )
}

fn is_capped_cash_metric(key: &str) -> bool {
    matches!(
        key,
        METRIC_PRE_BUY_MONEY
            | METRIC_POST_BUY_MONEY
            | METRIC_ROUND_END_CASH
            | METRIC_NEXT_PRE_BUY_MONEY
            | METRIC_NEXT_ROUND_PRE_BUY_MONEY
            | METRIC_NEXT_ROUND_POST_BUY_MONEY
            | METRIC_SPENT
            | METRIC_NEXT_ROUND_SPENT
    )
}

fn is_non_negative_metric(key: &str) -> bool {
    is_player_additive_metric(key)
}

fn finite_option(value: Option<f64>) -> Option<f64> {
    value.filter(|v| v.is_finite())
}

fn metric_bounds(metric: &NumericEstimate) -> Option<(f64, f64)> {
    let low = finite_option(metric.low).or_else(|| finite_option(metric.point))?;
    let high = finite_option(metric.high).or_else(|| finite_option(metric.point))?;
    Some(if low <= high {
        (low, high)
    } else {
        (high, low)
    })
}

fn downgrade_confidence(confidence: Confidence) -> Confidence {
    match confidence {
        Confidence::High => Confidence::Medium,
        Confidence::Medium => Confidence::Low,
        Confidence::Low | Confidence::Unknown => confidence,
    }
}

fn clamp_point_into_band(metric: &mut NumericEstimate, low: f64, high: f64) -> bool {
    let Some(point) = finite_option(metric.point) else {
        return false;
    };
    let clamped = point.clamp(low, high);
    if (clamped - point).abs() > f64::EPSILON {
        metric.point = Some(clamped);
        true
    } else {
        false
    }
}

/// Sanitize a row/team metric map in place, recording conflicts/adjustments.
pub(crate) fn sanitize_metrics(
    metrics: &mut BTreeMap<String, NumericEstimate>,
    path_prefix: &str,
    roster_scale: u32,
    rules: &RuleTable,
    conflicts: &mut Vec<UnifiedConflict>,
    constraints: &mut Vec<String>,
) {
    let scale = i64::from(roster_scale.max(1));
    let cash_cap = f64::from(rules.money_cap.max(0)) * scale as f64;
    for (key, metric) in metrics.iter_mut() {
        let mut point = finite_option(metric.point);
        let mut low = finite_option(metric.low);
        let mut high = finite_option(metric.high);

        // If only a point exists, the band is exact at the point. If only one
        // side of the interval exists, close it using the point/other side.
        if low.is_none() && high.is_none() {
            if let Some(value) = point {
                low = Some(value);
                high = Some(value);
            }
        } else if low.is_none() {
            let fallback = point.or(high);
            if let Some(value) = fallback {
                low = Some(value);
                constraints.push(format!(
                    "closed missing lower bound for {path_prefix}.{key} at {value:.0}"
                ));
            }
        } else if high.is_none() {
            let fallback = point.or(low);
            if let Some(value) = fallback {
                high = Some(value);
                constraints.push(format!(
                    "closed missing upper bound for {path_prefix}.{key} at {value:.0}"
                ));
            }
        }
        let (Some(mut band_low), Some(mut band_high)) = (low, high) else {
            continue;
        };
        if band_low > band_high {
            std::mem::swap(&mut band_low, &mut band_high);
            conflicts.push(UnifiedConflict {
                path: format!("{path_prefix}.{key}"),
                metric: Some(key.clone()),
                kind: "inverted_band_bounds".to_string(),
                message: format!(
                    "metric band had low > high ({band_low:.0} > {band_high:.0}) and was reordered"
                ),
            });
        }
        if let Some(value) = point {
            if value < band_low || value > band_high {
                band_low = band_low.min(value);
                band_high = band_high.max(value);
                conflicts.push(UnifiedConflict {
                    path: format!("{path_prefix}.{key}"),
                    metric: Some(key.clone()),
                    kind: "point_outside_band_widened".to_string(),
                    message: format!(
                        "point {value:.0} outside band [{:.0}, {:.0}] widened band to include it",
                        band_low, band_high
                    ),
                });
            }
        }
        if is_non_negative_metric(key) && band_low < 0.0 {
            band_low = 0.0;
            conflicts.push(UnifiedConflict {
                path: format!("{path_prefix}.{key}"),
                metric: Some(key.clone()),
                kind: "clamped_to_non_negative".to_string(),
                message: "negative lower bound clamped to 0".to_string(),
            });
        }
        if is_non_negative_metric(key) && band_high < 0.0 {
            band_high = 0.0;
        }
        if is_capped_cash_metric(key) && band_high > cash_cap {
            let old_high = band_high;
            band_high = cash_cap;
            band_low = band_low.min(band_high);
            conflicts.push(UnifiedConflict {
                path: format!("{path_prefix}.{key}"),
                metric: Some(key.clone()),
                kind: "clamped_to_cap".to_string(),
                message: format!(
                    "upper bound {old_high:.0} clamped to ruleset money cap {cash_cap:.0} for scale {roster_scale}"
                ),
            });
            constraints.push(format!(
                "applied ruleset money cap to {path_prefix}.{key} (scale {roster_scale})"
            ));
        }
        if is_capped_cash_metric(key) && band_low > cash_cap {
            band_low = cash_cap;
            conflicts.push(UnifiedConflict {
                path: format!("{path_prefix}.{key}"),
                metric: Some(key.clone()),
                kind: "clamped_to_cap".to_string(),
                message: format!(
                    "lower bound clamped to ruleset money cap {cash_cap:.0} for scale {roster_scale}"
                ),
            });
        }
        if let Some(value) = point.as_mut() {
            let clamped = value.clamp(band_low, band_high);
            if (clamped - *value).abs() > f64::EPSILON {
                conflicts.push(UnifiedConflict {
                    path: format!("{path_prefix}.{key}"),
                    metric: Some(key.clone()),
                    kind: "point_clamped_to_band".to_string(),
                    message: format!(
                        "point {:.0} clamped into [{:.0}, {:.0}]",
                        *value, band_low, band_high
                    ),
                });
                *value = clamped;
            }
            point = Some(*value);
        }
        metric.point = point;
        metric.low = Some(band_low);
        metric.high = Some(band_high);
        if metric.nominal_coverage.is_none() {
            metric.nominal_coverage = Some(0.8);
        }
        let _ = clamp_point_into_band(metric, band_low, band_high);
    }
}

/// Apply additive team/player coherence and residual unknown-slot bands.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_team_player_coherence(
    team_metrics: &mut BTreeMap<String, NumericEstimate>,
    players: &mut [UnifiedPlayerRow],
    unknown_slots: u32,
    roster_size: u32,
    rules: &RuleTable,
    conflicts: &mut Vec<UnifiedConflict>,
    constraints: &mut Vec<String>,
    unknown_slot_metrics: &mut BTreeMap<String, NumericEstimate>,
) {
    let roster_size = roster_size.max(1);
    let additive_keys: Vec<String> = team_metrics
        .keys()
        .filter(|key| is_player_additive_metric(key))
        .cloned()
        .collect();

    for key in additive_keys {
        let Some(team_metric_snapshot) = team_metrics.get(&key).cloned() else {
            continue;
        };
        let Some((mut team_low, mut team_high)) = metric_bounds(&team_metric_snapshot) else {
            continue;
        };
        let known_indices: Vec<usize> = players
            .iter()
            .enumerate()
            .filter(|(_, row)| row.metrics.get(&key).and_then(metric_bounds).is_some())
            .map(|(index, _)| index)
            .collect();
        if known_indices.is_empty() {
            continue;
        }
        let complete_roster = unknown_slots == 0
            && players.len() as u32 == roster_size
            && known_indices.len() == players.len();

        let mut sum_point = Some(0.0);
        for index in &known_indices {
            let metric = players[*index]
                .metrics
                .get(&key)
                .expect("known_indices filtered to available metrics");
            if let Some(point) = finite_option(metric.point) {
                if let Some(total) = sum_point.as_mut() {
                    *total += point;
                }
            } else {
                sum_point = None;
            }
        }
        let sum_band = |players: &[UnifiedPlayerRow], indices: &[usize]| -> Option<(f64, f64)> {
            let mut low = 0.0;
            let mut high = 0.0;
            for index in indices {
                let (band_low, band_high) =
                    players[*index].metrics.get(&key).and_then(metric_bounds)?;
                low += band_low;
                high += band_high;
            }
            Some((low, high))
        };
        let Some((mut sum_low, mut sum_high)) = sum_band(players, &known_indices) else {
            continue;
        };

        if complete_roster {
            let disjoint = team_high < sum_low || team_low > sum_high;
            if disjoint {
                conflicts.push(UnifiedConflict {
                    path: format!("team.metrics.{key}"),
                    metric: Some(key.clone()),
                    kind: "team_player_sum_disjoint".to_string(),
                    message: format!(
                        "team band [{team_low:.0}, {team_high:.0}] is disjoint from player sum [{sum_low:.0}, {sum_high:.0}]; widened team band instead of forcing a number"
                    ),
                });
                team_low = team_low.min(sum_low);
                team_high = team_high.max(sum_high);
                if let Some(team_metric) = team_metrics.get_mut(&key) {
                    team_metric.low = Some(team_low);
                    team_metric.high = Some(team_high);
                    team_metric.confidence = downgrade_confidence(team_metric.confidence);
                    if let Some(point) = finite_option(team_metric.point) {
                        team_metric.point = Some(point.clamp(team_low, team_high));
                    }
                    team_metric.assumptions.push(
                        "team/player sum conflict preserved; team band widened to hull".to_string(),
                    );
                }
                constraints.push(format!(
                    "preserved disjoint team/player sum conflict for {key} by widening team band"
                ));
                continue;
            }

            // Intersect team band with the player-sum band, then propagate the
            // tightened team bounds back to each player conservatively.
            let mut low = team_low.max(sum_low);
            let mut high = team_high.min(sum_high);
            for _iteration in 0..2 {
                for (position, index) in known_indices.iter().enumerate() {
                    let (row_low, row_high) = players[*index]
                        .metrics
                        .get(&key)
                        .and_then(metric_bounds)
                        .unwrap_or((low, high));
                    let others_low = sum_low - row_low;
                    let others_high = sum_high - row_high;
                    let new_low = row_low.max(low - others_high);
                    let new_high = row_high.min(high - others_low);
                    if new_low <= new_high {
                        if let Some(metric) = players[*index].metrics.get_mut(&key) {
                            if (new_low - row_low).abs() > 1.0e-6
                                || (new_high - row_high).abs() > 1.0e-6
                            {
                                metric.low = Some(new_low);
                                metric.high = Some(new_high);
                                clamp_point_into_band(metric, new_low, new_high);
                                constraints.push(format!(
                                    "tightened players[{index}].{key} to [{new_low:.0}, {new_high:.0}] from team/player sum coherence"
                                ));
                            }
                        }
                    }
                    let _ = position;
                }
                match sum_band(players, &known_indices) {
                    Some((next_low, next_high)) => {
                        sum_low = next_low;
                        sum_high = next_high;
                        low = low.max(sum_low);
                        high = high.min(sum_high);
                        if low > high {
                            // Tightened player bands accidentally crossed; fall
                            // back to the previous valid intersection.
                            low = team_low.max(sum_low.min(team_low));
                            high = team_high.max(team_high.min(sum_high));
                            break;
                        }
                    }
                    None => break,
                }
            }
            if let Some(team_metric) = team_metrics.get_mut(&key) {
                team_metric.low = Some(low);
                team_metric.high = Some(high);
                if let Some(point) = finite_option(team_metric.point) {
                    team_metric.point = Some(point.clamp(low, high));
                } else if let Some(total_point) = sum_point {
                    team_metric.point = Some(total_point.clamp(low, high));
                }
            }
            constraints.push(format!(
                "intersected team band with complete player sum for {key}: [{low:.0}, {high:.0}]"
            ));
        } else {
            // Partial roster: do not subtract points or assign a residual to a
            // named player. Record a conservative interval residual for unknown
            // slots, and flag/downweight only rule-impossible known sums.
            if sum_low > team_high {
                conflicts.push(UnifiedConflict {
                    path: format!("team.metrics.{key}"),
                    metric: Some(key.clone()),
                    kind: "team_player_sum_disjoint".to_string(),
                    message: format!(
                        "known player sum lower bound {sum_low:.0} exceeds team upper bound {team_high:.0} with {unknown_slots} unknown slot(s)"
                    ),
                });
                team_low = team_low.min(sum_low);
                team_high = team_high.max(sum_high);
                if let Some(team_metric) = team_metrics.get_mut(&key) {
                    team_metric.low = Some(team_low);
                    team_metric.high = Some(team_high);
                    team_metric.confidence = downgrade_confidence(team_metric.confidence);
                    if let Some(point) = finite_option(team_metric.point) {
                        team_metric.point = Some(point.clamp(team_low, team_high));
                    }
                    team_metric.assumptions.push(
                        "known player lower bound conflicted with team band; widened team band"
                            .to_string(),
                    );
                }
                constraints.push(format!(
                    "preserved partial-roster sum conflict for {key} by widening team band"
                ));
            }
            let residual_low = (team_low - sum_high).max(0.0);
            let mut residual_high = (team_high - sum_low).max(0.0);
            if residual_high < residual_low {
                residual_high = residual_low;
            }
            let mut residual = NumericEstimate::new(
                None,
                Some(residual_low),
                Some(residual_high),
                Source::Inferred,
                Confidence::Low,
                EstimateBasis::CalibratedPrior,
            );
            residual.assumptions.push(format!(
                "interval residual for {unknown_slots} unknown/unresolved slot(s) across {roster_size}-slot roster; not a named player and not a naive point subtraction"
            ));
            residual.assumptions.push(format!(
                "residual uses known-player sum band [{sum_low:.0}, {sum_high:.0}] against team band [{team_low:.0}, {team_high:.0}]"
            ));
            unknown_slot_metrics.insert(key.clone(), residual);
            constraints.push(format!(
                "held interval residual for unknown slots metrics.{key}: [{residual_low:.0}, {residual_high:.0}]"
            ));
            let _ = rules;
        }
    }
}

/// Recompute a metric map's dominant provenance summary.
pub(crate) fn summarize_metrics_provenance(
    metrics: &BTreeMap<String, NumericEstimate>,
    tags: &BTreeMap<String, crate::core::economy_estimation::estimates::CategoricalEstimate>,
) -> (Source, Confidence, EstimateBasis) {
    if metrics.is_empty() && tags.is_empty() {
        return (Source::Unknown, Confidence::Unknown, EstimateBasis::Unknown);
    }
    let mut source = Source::Unknown;
    let mut source_rank = 0u8;
    let mut confidence = Confidence::High;
    let mut basis = EstimateBasis::DeterministicRules;
    for metric in metrics.values() {
        let rank = crate::core::economy_estimation::observations::source_priority(metric.source);
        if rank > source_rank {
            source_rank = rank;
            source = metric.source;
        }
        if confidence_rank(metric.confidence) > confidence_rank(confidence) {
            confidence = metric.confidence;
        }
        basis = basis.combine(metric.basis);
    }
    for tag in tags.values() {
        let rank = crate::core::economy_estimation::observations::source_priority(tag.source);
        if rank > source_rank {
            source_rank = rank;
            source = tag.source;
        }
        if confidence_rank(tag.confidence) > confidence_rank(confidence) {
            confidence = tag.confidence;
        }
        basis = basis.combine(tag.basis);
    }
    (source, confidence, basis)
}

fn confidence_rank(confidence: Confidence) -> u8 {
    match confidence {
        Confidence::High => 0,
        Confidence::Medium => 1,
        Confidence::Low => 2,
        Confidence::Unknown => 3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::economy_estimation::unified::contract::PostureBand;
    use crate::core::economy_estimation::unified::contract::PostureLabel;
    use std::collections::BTreeMap;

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

    fn row_with_metric(key: &str, band: Option<(f64, f64)>) -> UnifiedPlayerRow {
        let mut metrics = BTreeMap::new();
        if let Some((low, high)) = band {
            metrics.insert(key.to_string(), metric(low, high));
        }
        UnifiedPlayerRow {
            slot: None,
            player_id: Some("p".to_string()),
            name: None,
            side: crate::core::rules::Side::T,
            identified: true,
            identity_confidence: Confidence::Medium,
            metrics,
            tags: BTreeMap::new(),
            posture: PostureBand {
                distribution: BTreeMap::new(),
                capability_distribution: BTreeMap::new(),
                dominant: PostureLabel::Unknown,
                confidence: 0.0,
                abstained: true,
                policy_version: "test".to_string(),
                basis_metric: None,
                assumptions: Vec::new(),
            },
            source: Source::Inferred,
            confidence: Confidence::Low,
            basis: EstimateBasis::CalibratedPrior,
            assumptions: Vec::new(),
            unknowns: Vec::new(),
        }
    }

    #[test]
    fn caps_and_non_negative_are_enforced_and_recorded() {
        let rules = RuleTable::default();
        let mut metrics = BTreeMap::new();
        metrics.insert(
            METRIC_POST_BUY_MONEY.to_string(),
            NumericEstimate::new(
                Some(-100.0),
                Some(-500.0),
                Some(20_000.0),
                Source::Inferred,
                Confidence::Low,
                EstimateBasis::CalibratedPrior,
            ),
        );
        let mut conflicts = Vec::new();
        let mut constraints = Vec::new();
        sanitize_metrics(
            &mut metrics,
            "players[0]",
            1,
            &rules,
            &mut conflicts,
            &mut constraints,
        );
        let band = metrics.get(METRIC_POST_BUY_MONEY).unwrap();
        assert_eq!(band.low, Some(0.0));
        assert_eq!(band.high, Some(f64::from(rules.money_cap)));
        assert!(band.point.unwrap() >= 0.0 && band.point.unwrap() <= f64::from(rules.money_cap));
        assert!(conflicts.iter().any(|c| c.kind == "clamped_to_cap"));
        assert!(conflicts
            .iter()
            .any(|c| c.kind == "clamped_to_non_negative"));
        assert!(!constraints.is_empty());
    }

    #[test]
    fn complete_roster_bounds_are_tightened_both_ways() {
        let rules = RuleTable::default();
        let mut team_metrics = BTreeMap::new();
        team_metrics.insert(
            METRIC_POST_BUY_MONEY.to_string(),
            metric(10_000.0, 14_000.0),
        );
        let mut rows = vec![
            row_with_metric(METRIC_POST_BUY_MONEY, Some((2_000.0, 8_000.0))),
            row_with_metric(METRIC_POST_BUY_MONEY, Some((2_000.0, 8_000.0))),
        ];
        let mut conflicts = Vec::new();
        let mut constraints = Vec::new();
        let mut residual = BTreeMap::new();
        apply_team_player_coherence(
            &mut team_metrics,
            &mut rows,
            0,
            2,
            &rules,
            &mut conflicts,
            &mut constraints,
            &mut residual,
        );
        assert!(conflicts.is_empty());
        assert!(residual.is_empty());
        let team = team_metrics.get(METRIC_POST_BUY_MONEY).unwrap();
        assert_eq!((team.low, team.high), (Some(10_000.0), Some(14_000.0)));
        // Each player is constrained by team - other player's max/min.
        for row in &rows {
            let band = row.metrics.get(METRIC_POST_BUY_MONEY).unwrap();
            assert_eq!(band.low, Some(2_000.0));
            assert_eq!(band.high, Some(8_000.0));
            assert!(band.point.unwrap() >= 2_000.0 && band.point.unwrap() <= 8_000.0);
        }
        assert!(!constraints.is_empty());
        assert!(constraints.iter().any(|c| c.contains("intersected")));
    }

    #[test]
    fn disjoint_team_player_bands_widen_instead_of_forcing() {
        let rules = RuleTable::default();
        let mut team_metrics = BTreeMap::new();
        team_metrics.insert(
            METRIC_POST_BUY_MONEY.to_string(),
            metric(10_000.0, 12_000.0),
        );
        let mut rows = vec![
            row_with_metric(METRIC_POST_BUY_MONEY, Some((7_000.0, 8_000.0))),
            row_with_metric(METRIC_POST_BUY_MONEY, Some((7_000.0, 8_000.0))),
        ];
        let mut conflicts = Vec::new();
        let mut constraints = Vec::new();
        let mut residual = BTreeMap::new();
        apply_team_player_coherence(
            &mut team_metrics,
            &mut rows,
            0,
            2,
            &rules,
            &mut conflicts,
            &mut constraints,
            &mut residual,
        );
        assert!(conflicts
            .iter()
            .any(|c| c.kind == "team_player_sum_disjoint"));
        let team = team_metrics.get(METRIC_POST_BUY_MONEY).unwrap();
        assert_eq!(team.low, Some(10_000.0));
        assert_eq!(team.high, Some(16_000.0));
        assert_eq!(team.confidence, Confidence::Low);
    }

    #[test]
    fn partial_roster_holds_residual_band_without_touching_named_rows() {
        let rules = RuleTable::default();
        let mut team_metrics = BTreeMap::new();
        team_metrics.insert(
            METRIC_POST_BUY_MONEY.to_string(),
            metric(20_000.0, 30_000.0),
        );
        let mut rows = vec![
            row_with_metric(METRIC_POST_BUY_MONEY, Some((2_000.0, 4_000.0))),
            row_with_metric(METRIC_POST_BUY_MONEY, Some((2_000.0, 4_000.0))),
        ];
        let original_bounds: Vec<_> = rows
            .iter()
            .map(|row| metric_bounds(row.metrics.get(METRIC_POST_BUY_MONEY).unwrap()).unwrap())
            .collect();
        let mut conflicts = Vec::new();
        let mut constraints = Vec::new();
        let mut residual = BTreeMap::new();
        apply_team_player_coherence(
            &mut team_metrics,
            &mut rows,
            3,
            5,
            &rules,
            &mut conflicts,
            &mut constraints,
            &mut residual,
        );
        assert!(conflicts.is_empty());
        let residual_band = residual.get(METRIC_POST_BUY_MONEY).unwrap();
        assert_eq!(residual_band.point, None);
        assert_eq!(residual_band.low, Some(12_000.0));
        assert_eq!(residual_band.high, Some(26_000.0));
        for (row, (low, high)) in rows.iter().zip(original_bounds) {
            let band = metric_bounds(row.metrics.get(METRIC_POST_BUY_MONEY).unwrap()).unwrap();
            assert_eq!(band, (low, high));
        }
    }
}
