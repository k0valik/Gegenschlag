//! Pure, extensible metric accumulators for unified team+player evaluation.
//!
//! All accumulators are additive (or derive additive counters) so the same
//! observation events can feed the overall accumulator, slice accumulators and
//! leave-one-out folds without re-scoring or storing raw predictions.

use crate::core::economy_estimation::estimates::NumericEstimate;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Core numeric metrics evaluated for both team and player scopes.
pub const CORE_METRICS: &[&str] = &["preBuyMoney", "postBuyMoney", "spent", "equipValue"];
/// Structural buy-tag classes.
pub const BUY_TAG_CLASSES: &[&str] = &["full", "half", "force", "eco"];
/// Plain-language posture classes (including explicit unknown/abstain).
pub const POSTURE_CLASSES: &[&str] = &["could_buy", "has_to_force", "cannot_buy", "unknown"];
/// Error threshold buckets (dollars).
pub const NUMERIC_THRESHOLDS: &[f64] = &[250.0, 500.0, 1000.0, 2000.0];

const CAL_BIN_COUNT: usize = 10;

/// Evaluation scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scope {
    /// Team-level summary metrics/tags/posture.
    Team,
    /// Per-player row metrics/tags/posture.
    Player,
}

/// Classification family.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ClassKind {
    /// Team structural buy tag.
    TeamBuyTag,
    /// Team plain-language posture band.
    TeamPosture,
    /// Player structural buy tag.
    PlayerBuyTag,
    /// Player plain-language posture band.
    PlayerPosture,
}

impl ClassKind {
    /// Stable label for diagnostics.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TeamBuyTag => "teamBuyTag",
            Self::TeamPosture => "teamPosture",
            Self::PlayerBuyTag => "playerBuyTag",
            Self::PlayerPosture => "playerPosture",
        }
    }
}

/// One numeric truth/prediction pair event.
#[derive(Clone, Debug)]
pub struct NumericEvent {
    /// Team or player scope.
    pub scope: Scope,
    /// Metric key (`preBuyMoney`/`postBuyMoney`/`spent`/`equipValue`/...).
    pub metric: String,
    /// Ground-truth value.
    pub truth: f64,
    /// Unified prediction band (None when missing).
    pub pred: Option<NumericEstimate>,
    /// Ground-truth structural buy tag for breakdown slices.
    pub truth_tag: Option<String>,
}

/// One categorical truth/prediction event (buy tag or posture band).
#[derive(Clone, Debug)]
pub struct ClassEvent {
    /// Class family.
    pub kind: ClassKind,
    /// Ground-truth label (normalized).
    pub truth: String,
    /// Predicted dominant label (lowercase) when available.
    pub pred_point: Option<String>,
    /// Predicted class distribution when available.
    pub pred_distribution: BTreeMap<String, f64>,
    /// Whether the prediction explicitly abstained to unknown.
    pub abstained: bool,
}

/// Coverage / roster / conflict event for one team-side record.
#[derive(Clone, Debug, Default)]
pub struct CoverageEvent {
    /// Truth player rows for this record side.
    pub player_truth_rows: u64,
    /// Truth players matched by a predicted row.
    pub player_matched_rows: u64,
    /// Truth players not matched by any predicted row.
    pub player_missing_rows: u64,
    /// Predicted rows without resolved identity.
    pub player_unresolved_rows: u64,
    /// Predicted identified rows that did not match a truth player.
    pub player_extra_rows: u64,
    /// Duplicate predicted rows matching the same truth player.
    pub player_duplicate_rows: u64,
    /// Explicit unknown roster slots reported by the unified estimate.
    pub unknown_slots: u32,
    /// Whether the roster is considered complete (`unknown_slots == 0` and rows == roster size).
    pub roster_complete: bool,
    /// Conflicts recorded in unified diagnostics.
    pub conflicts: u64,
    /// Explicit unknowns recorded on team/rows/estimate.
    pub unknowns: u64,
    /// Whether the team posture abstained.
    pub team_posture_abstained: bool,
    /// Player posture rows evaluated.
    pub player_posture_checked: u64,
    /// Player posture rows abstained.
    pub player_posture_abstained: u64,
}

/// Coherence violation event for one team-side record.
#[derive(Clone, Debug, Default)]
pub struct CoherenceEvent {
    /// Negative bound violation count.
    pub negative_bounds: u64,
    /// Inverted band (`low > high`) count.
    pub inverted_bands: u64,
    /// Point outside band count.
    pub point_outside_band: u64,
    /// Cap exceeded count.
    pub cap_exceeded: u64,
    /// Non-finite bound/point count.
    pub non_finite: u64,
    /// `spent > pre` point violation.
    pub spent_exceeds_pre: u64,
    /// `post > pre` point violation.
    pub post_exceeds_pre: u64,
    /// `pre` compared to `post + spent` point mismatch.
    pub pre_post_spent_mismatch: u64,
    /// Duplicate player rows in a record.
    pub duplicate_player_rows: u64,
    /// Additive metric team/player checks.
    pub team_player_checked: u64,
    /// Complete-roster point mismatches.
    pub team_player_point_mismatch: u64,
    /// Complete-roster band disjointness.
    pub team_player_band_disjoint: u64,
    /// Partial-roster impossible known-sum lower bound.
    pub team_player_partial_impossible: u64,
    /// Per-metric team/player check event counts.
    pub per_metric: BTreeMap<String, TeamPlayerMetricEvent>,
    /// Whether this record has any coherence violation (record-level count).
    pub has_violation: bool,
}

/// Per-metric team/player coherence event.
#[derive(Clone, Debug, Default)]
pub struct TeamPlayerMetricEvent {
    /// Checks performed.
    pub checked: u64,
    /// Point mismatches.
    pub point_mismatch: u64,
    /// Band disjointness.
    pub band_disjoint: u64,
    /// Partial roster impossible bounds.
    pub partial_impossible: u64,
}

impl CoherenceEvent {
    /// Mark the record as having a violation if any counter is non-zero.
    pub fn finalize_record_flag(&mut self) {
        self.has_violation = self.negative_bounds > 0
            || self.inverted_bands > 0
            || self.point_outside_band > 0
            || self.cap_exceeded > 0
            || self.non_finite > 0
            || self.spent_exceeds_pre > 0
            || self.post_exceeds_pre > 0
            || self.pre_post_spent_mismatch > 0
            || self.duplicate_player_rows > 0
            || self.team_player_point_mismatch > 0
            || self.team_player_band_disjoint > 0
            || self.team_player_partial_impossible > 0;
    }
}

/// Collected scoring events for one prediction record.
#[derive(Clone, Debug, Default)]
pub struct RecordEvents {
    /// Numeric events.
    pub numeric: Vec<NumericEvent>,
    /// Classification events.
    pub class: Vec<ClassEvent>,
    /// Coverage event.
    pub coverage: CoverageEvent,
    /// Coherence event.
    pub coherence: CoherenceEvent,
}

// ---------------------------------------------------------------------------
// Numeric accumulator
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
struct RangeAcc {
    n: u64,
    covered: u64,
    width_sum: f64,
}

#[derive(Clone, Debug, Default)]
pub struct NumericAcc {
    n: u64,
    point_missing: u64,
    band_missing: u64,
    invalid_band: u64,
    point_n: u64,
    abs_sum: f64,
    sq_sum: f64,
    signed_sum: f64,
    abs_errors: Vec<f64>,
    within: [u64; 4],
    band_n: u64,
    covered: u64,
    width_sum: f64,
    nominal_sum: f64,
    band_point_n: u64,
    point_in_band: u64,
    band_mid_abs_sum: f64,
    interval_score_sum: f64,
    nominal_bins: BTreeMap<String, RangeAcc>,
    quantile_bins: BTreeMap<String, RangeAcc>,
}

impl NumericAcc {
    /// Record one truth value with an optional prediction band.
    pub fn add(&mut self, truth: f64, pred: Option<&NumericEstimate>) {
        if !truth.is_finite() {
            return;
        }
        self.n += 1;
        let Some(pred) = pred else {
            self.point_missing += 1;
            self.band_missing += 1;
            return;
        };
        let point = pred.point.filter(|value| value.is_finite());
        let low = pred.low.filter(|value| value.is_finite());
        let high = pred.high.filter(|value| value.is_finite());
        if let Some(point) = point {
            let err = point - truth;
            let abs = err.abs();
            self.point_n += 1;
            self.abs_sum += abs;
            self.sq_sum += err * err;
            self.signed_sum += err;
            self.abs_errors.push(abs);
            for (index, threshold) in NUMERIC_THRESHOLDS.iter().enumerate() {
                if abs <= *threshold {
                    self.within[index] += 1;
                }
            }
        } else {
            self.point_missing += 1;
        }
        match (low, high) {
            (Some(low), Some(high)) if low <= high => {
                self.band_n += 1;
                let width = high - low;
                self.width_sum += width;
                if truth >= low && truth <= high {
                    self.covered += 1;
                }
                if let Some(point) = point {
                    self.band_point_n += 1;
                    if point >= low && point <= high {
                        self.point_in_band += 1;
                    }
                }
                self.band_mid_abs_sum += ((low + high) * 0.5 - truth).abs();
                let nominal = pred
                    .nominal_coverage
                    .filter(|value| value.is_finite() && *value > 0.0 && *value < 1.0)
                    .unwrap_or(0.8);
                self.nominal_sum += nominal;
                let bin = self
                    .nominal_bins
                    .entry(format!("{nominal:.2}"))
                    .or_default();
                bin.n += 1;
                bin.width_sum += width;
                if truth >= low && truth <= high {
                    bin.covered += 1;
                }
                let alpha = (1.0 - nominal).max(0.01);
                let below = (low - truth).max(0.0);
                let above = (truth - high).max(0.0);
                self.interval_score_sum += width + (2.0 / alpha) * (below + above);
            }
            (Some(_), Some(_)) => {
                self.invalid_band += 1;
            }
            _ => {
                self.band_missing += 1;
            }
        }
        // Quantile interval coverage for any symmetric/upper/lower pairs present.
        let mut lows: Vec<(String, f64, f64)> = Vec::new();
        let mut highs: Vec<(String, f64, f64)> = Vec::new();
        for (key, value) in &pred.quantiles {
            if !value.is_finite() {
                continue;
            }
            let Some(q) = parse_quantile_key(key) else {
                continue;
            };
            if q < 0.5 {
                lows.push((key.clone(), q, *value));
            } else if q > 0.5 {
                highs.push((key.clone(), q, *value));
            }
        }
        for (low_key, _low_q, low_value) in &lows {
            for (high_key, _high_q, high_value) in &highs {
                let bin_key = format!("{low_key}_{high_key}");
                let bin = self.quantile_bins.entry(bin_key).or_default();
                bin.n += 1;
                let width = (high_value - low_value).max(0.0);
                bin.width_sum += width;
                if truth >= *low_value && truth <= *high_value {
                    bin.covered += 1;
                }
            }
        }
    }

    /// Record a truth value with no prediction at all.
    pub fn add_missing(&mut self) {
        self.n += 1;
        self.point_missing += 1;
        self.band_missing += 1;
    }

    fn sub(&self, other: &Self) -> Self {
        Self {
            n: self.n.saturating_sub(other.n),
            point_missing: self.point_missing.saturating_sub(other.point_missing),
            band_missing: self.band_missing.saturating_sub(other.band_missing),
            invalid_band: self.invalid_band.saturating_sub(other.invalid_band),
            point_n: self.point_n.saturating_sub(other.point_n),
            abs_sum: self.abs_sum - other.abs_sum,
            sq_sum: self.sq_sum - other.sq_sum,
            signed_sum: self.signed_sum - other.signed_sum,
            abs_errors: Vec::new(),
            within: [
                self.within[0].saturating_sub(other.within[0]),
                self.within[1].saturating_sub(other.within[1]),
                self.within[2].saturating_sub(other.within[2]),
                self.within[3].saturating_sub(other.within[3]),
            ],
            band_n: self.band_n.saturating_sub(other.band_n),
            covered: self.covered.saturating_sub(other.covered),
            width_sum: self.width_sum - other.width_sum,
            nominal_sum: self.nominal_sum - other.nominal_sum,
            band_point_n: self.band_point_n.saturating_sub(other.band_point_n),
            point_in_band: self.point_in_band.saturating_sub(other.point_in_band),
            band_mid_abs_sum: self.band_mid_abs_sum - other.band_mid_abs_sum,
            interval_score_sum: self.interval_score_sum - other.interval_score_sum,
            nominal_bins: sub_range_map(&self.nominal_bins, &other.nominal_bins),
            quantile_bins: sub_range_map(&self.quantile_bins, &other.quantile_bins),
        }
    }

    /// Summarize this accumulator.
    pub fn summary(&self) -> NumericSummary {
        let point_metric = |value: f64| {
            if self.point_n > 0 {
                Some(round4(value / self.point_n as f64))
            } else {
                None
            }
        };
        let band_metric = |value: f64| {
            if self.band_n > 0 {
                Some(round4(value / self.band_n as f64))
            } else {
                None
            }
        };
        let mut abs_errors = self.abs_errors.clone();
        abs_errors.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let median_abs_error = if abs_errors.is_empty() {
            None
        } else {
            let mid = abs_errors.len() / 2;
            let median = if abs_errors.len() % 2 == 1 {
                abs_errors[mid]
            } else {
                (abs_errors[mid - 1] + abs_errors[mid]) / 2.0
            };
            Some(round4(median))
        };
        let within = NUMERIC_THRESHOLDS
            .iter()
            .enumerate()
            .map(|(index, threshold)| {
                let key = format!("{:.0}", threshold);
                let rate = if self.point_n > 0 {
                    round4(self.within[index] as f64 / self.point_n as f64)
                } else {
                    0.0
                };
                (key, rate)
            })
            .collect();
        let band_available = if self.n > 0 {
            round4(self.band_n as f64 / self.n as f64)
        } else {
            0.0
        };
        let point_available = if self.n > 0 {
            round4(self.point_n as f64 / self.n as f64)
        } else {
            0.0
        };
        let point_inside_rate = if self.band_point_n > 0 {
            Some(round4(self.point_in_band as f64 / self.band_point_n as f64))
        } else {
            None
        };
        NumericSummary {
            n: self.n,
            point_count: self.point_n,
            point_missing: self.point_missing,
            point_available_rate: point_available,
            band_count: self.band_n,
            band_missing: self.band_missing,
            band_available_rate: band_available,
            invalid_band: self.invalid_band,
            mae: point_metric(self.abs_sum),
            rmse: if self.point_n > 0 {
                Some(round4((self.sq_sum / self.point_n as f64).sqrt()))
            } else {
                None
            },
            bias: point_metric(self.signed_sum),
            median_abs_error,
            within,
            band_point_inside_rate: point_inside_rate,
            interval_coverage: band_metric(self.covered as f64),
            mean_interval_width: band_metric(self.width_sum),
            nominal_coverage_mean: band_metric(self.nominal_sum),
            band_midpoint_mae: band_metric(self.band_mid_abs_sum),
            interval_score_mean: band_metric(self.interval_score_sum),
            calibration_by_nominal: summarize_range_map(&self.nominal_bins),
            quantile_coverage: summarize_range_map(&self.quantile_bins),
        }
    }
}

fn parse_quantile_key(key: &str) -> Option<f64> {
    let trimmed = key.trim().trim_start_matches('p').trim_start_matches('P');
    let value: f64 = trimmed.parse().ok()?;
    if !(0.0..=1.0).contains(&value) {
        return None;
    }
    Some(value)
}

fn sub_range_map(
    a: &BTreeMap<String, RangeAcc>,
    b: &BTreeMap<String, RangeAcc>,
) -> BTreeMap<String, RangeAcc> {
    let mut keys: Vec<&String> = a.keys().chain(b.keys()).collect();
    keys.sort();
    keys.dedup();
    let mut out = BTreeMap::new();
    for key in keys {
        let base = a.get(key).cloned().unwrap_or_default();
        let sub = b.get(key).cloned().unwrap_or_default();
        out.insert(
            key.clone(),
            RangeAcc {
                n: base.n.saturating_sub(sub.n),
                covered: base.covered.saturating_sub(sub.covered),
                width_sum: base.width_sum - sub.width_sum,
            },
        );
    }
    out
}

fn summarize_range_map(map: &BTreeMap<String, RangeAcc>) -> BTreeMap<String, NumericBinSummary> {
    map.iter()
        .filter(|(_, acc)| acc.n > 0)
        .map(|(key, acc)| {
            (
                key.clone(),
                NumericBinSummary {
                    n: acc.n,
                    coverage: round4(acc.covered as f64 / acc.n as f64),
                    mean_width: round4(acc.width_sum / acc.n as f64),
                },
            )
        })
        .collect()
}

/// Summary of a numeric band metric.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NumericSummary {
    /// Truth records observed (including missing predictions).
    pub n: u64,
    /// Point predictions present.
    pub point_count: u64,
    /// Point predictions missing.
    pub point_missing: u64,
    /// Point availability rate (`point_count / n`).
    pub point_available_rate: f64,
    /// Valid ordered bands present.
    pub band_count: u64,
    /// Bands missing.
    pub band_missing: u64,
    /// Band availability rate (`band_count / n`).
    pub band_available_rate: f64,
    /// Inverted/invalid bands.
    pub invalid_band: u64,
    /// Mean absolute point error.
    pub mae: Option<f64>,
    /// Root mean squared point error.
    pub rmse: Option<f64>,
    /// Mean signed point error (prediction - truth).
    pub bias: Option<f64>,
    /// Median absolute error (not available in leave-out subtraction folds).
    pub median_abs_error: Option<f64>,
    /// Within-$ threshold accuracy rates keyed `250`/`500`/`1000`/`2000`.
    pub within: BTreeMap<String, f64>,
    /// Fraction of banded predictions whose point lies inside the band.
    pub band_point_inside_rate: Option<f64>,
    /// Empirical interval coverage.
    pub interval_coverage: Option<f64>,
    /// Mean interval width in dollars.
    pub mean_interval_width: Option<f64>,
    /// Mean nominal coverage declared by predictions.
    pub nominal_coverage_mean: Option<f64>,
    /// Mean absolute error of band midpoints.
    pub band_midpoint_mae: Option<f64>,
    /// Mean interval score (proper scoring; lower is better).
    pub interval_score_mean: Option<f64>,
    /// Coverage grouped by nominal coverage bin.
    pub calibration_by_nominal: BTreeMap<String, NumericBinSummary>,
    /// Quantile interval coverage (e.g. `p10_p90`).
    pub quantile_coverage: BTreeMap<String, NumericBinSummary>,
}

/// Coverage/width for a calibration or quantile interval bin.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NumericBinSummary {
    /// Observations in bin.
    pub n: u64,
    /// Empirical coverage.
    pub coverage: f64,
    /// Mean interval width.
    pub mean_width: f64,
}

// ---------------------------------------------------------------------------
// Classification accumulator
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
struct CalBinary {
    n: u64,
    conf_sum: f64,
    correct_sum: f64,
}

#[derive(Clone, Debug)]
pub struct ClassAcc {
    labels: Vec<String>,
    n: u64,
    missing: u64,
    evaluated: u64,
    abstained: u64,
    unknown_pred: u64,
    correct: u64,
    selective_n: u64,
    selective_correct: u64,
    brier_sum: f64,
    logloss_sum: f64,
    dist_scored: u64,
    confusion: BTreeMap<String, BTreeMap<String, u64>>,
    tp: BTreeMap<String, u64>,
    fp: BTreeMap<String, u64>,
    fn_count: BTreeMap<String, u64>,
    calibration_bins: Vec<CalBinary>,
}

impl ClassAcc {
    /// Initialize an accumulator with a fixed class label order.
    pub fn new(labels: &[&str]) -> Self {
        let mut tp = BTreeMap::new();
        let mut fp = BTreeMap::new();
        let mut fn_count = BTreeMap::new();
        for label in labels {
            tp.insert((*label).to_string(), 0);
            fp.insert((*label).to_string(), 0);
            fn_count.insert((*label).to_string(), 0);
        }
        Self {
            labels: labels.iter().map(|label| (*label).to_string()).collect(),
            n: 0,
            missing: 0,
            evaluated: 0,
            abstained: 0,
            unknown_pred: 0,
            correct: 0,
            selective_n: 0,
            selective_correct: 0,
            brier_sum: 0.0,
            logloss_sum: 0.0,
            dist_scored: 0,
            confusion: BTreeMap::new(),
            tp,
            fp,
            fn_count,
            calibration_bins: vec![CalBinary::default(); CAL_BIN_COUNT],
        }
    }

    fn pick_point(
        &self,
        point: Option<&str>,
        distribution: &BTreeMap<String, f64>,
    ) -> Option<String> {
        if let Some(point) = point
            .map(|value| value.trim().to_ascii_lowercase())
            .filter(|value| !value.is_empty())
        {
            return Some(point);
        }
        let mut best: Option<(String, f64)> = None;
        for (label, prob) in distribution {
            if !prob.is_finite() {
                continue;
            }
            let label = label.trim().to_ascii_lowercase();
            match &best {
                Some((best_label, best_prob)) => {
                    if *prob > *best_prob
                        || ((*prob - *best_prob).abs() <= 1.0e-12 && label < *best_label)
                    {
                        best = Some((label, *prob));
                    }
                }
                None => best = Some((label, *prob)),
            }
        }
        best.map(|(label, _)| label)
    }

    /// Add one truth/prediction classification event.
    pub fn add(
        &mut self,
        truth: &str,
        pred_point: Option<&str>,
        pred_distribution: &BTreeMap<String, f64>,
        abstained_flag: bool,
    ) {
        let truth = truth.trim().to_ascii_lowercase();
        if truth.is_empty() {
            return;
        }
        self.n += 1;
        let pred_label = self.pick_point(pred_point, pred_distribution);
        let Some(pred_label) = pred_label else {
            self.missing += 1;
            if self.labels.iter().any(|label| label == &truth) {
                if let Some(fn_count) = self.fn_count.get_mut(&truth) {
                    *fn_count += 1;
                }
            }
            return;
        };
        self.evaluated += 1;
        let abstained = abstained_flag || pred_label == "unknown" || pred_label == "abstain";
        if abstained {
            self.abstained += 1;
        }
        if pred_label == "unknown" || pred_label == "abstain" {
            self.unknown_pred += 1;
        }
        let is_correct = pred_label == truth;
        if is_correct {
            self.correct += 1;
            if !abstained {
                self.selective_correct += 1;
            }
        }
        if !abstained {
            self.selective_n += 1;
        }
        self.confusion
            .entry(truth.clone())
            .or_default()
            .entry(pred_label.clone())
            .and_modify(|count| *count += 1)
            .or_insert(1);
        if self.labels.iter().any(|label| label == &truth) {
            if pred_label == truth {
                if let Some(tp) = self.tp.get_mut(&truth) {
                    *tp += 1;
                }
            } else {
                if let Some(fn_count) = self.fn_count.get_mut(&truth) {
                    *fn_count += 1;
                }
                if let Some(fp) = self.fp.get_mut(&pred_label) {
                    *fp += 1;
                }
            }
        } else if let Some(fp) = self.fp.get_mut(&pred_label) {
            *fp += 1;
        }

        // Proper scoring and confidence calibration require a distribution.
        let mut probs: Vec<(String, f64)> = self
            .labels
            .iter()
            .map(|label| {
                let value = pred_distribution
                    .get(label)
                    .copied()
                    .filter(|value| value.is_finite() && *value >= 0.0)
                    .unwrap_or(0.0);
                (label.clone(), value)
            })
            .collect();
        let total: f64 = probs.iter().map(|(_, value)| *value).sum();
        if total > 0.0 && self.labels.iter().any(|label| label == &truth) {
            for (_, value) in probs.iter_mut() {
                *value /= total;
            }
            let p_truth = probs
                .iter()
                .find(|(label, _)| label == &truth)
                .map(|(_, value)| *value)
                .unwrap_or(0.0);
            let brier: f64 = probs
                .iter()
                .map(|(label, value)| {
                    let target = if label == &truth { 1.0 } else { 0.0 };
                    let diff = value - target;
                    diff * diff
                })
                .sum();
            self.brier_sum += brier;
            self.logloss_sum += -p_truth.max(1.0e-6).ln();
            self.dist_scored += 1;

            let confidence = probs
                .iter()
                .map(|(_, value)| *value)
                .fold(0.0_f64, f64::max);
            let bin_index = ((confidence.clamp(0.0, 1.0) * CAL_BIN_COUNT as f64).floor() as usize)
                .min(CAL_BIN_COUNT - 1);
            let bin = &mut self.calibration_bins[bin_index];
            bin.n += 1;
            bin.conf_sum += confidence;
            if is_correct {
                bin.correct_sum += 1.0;
            }
        } else {
            // Distribution present but missing truth class; still record a
            // confidence/accuracy calibration point using the argmax probability.
            let confidence = self
                .labels
                .iter()
                .map(|label| {
                    pred_distribution
                        .get(label)
                        .copied()
                        .filter(|value| value.is_finite() && *value >= 0.0)
                        .unwrap_or(0.0)
                })
                .fold(0.0_f64, f64::max);
            if confidence > 0.0 {
                let bin_index = ((confidence.clamp(0.0, 1.0) * CAL_BIN_COUNT as f64).floor()
                    as usize)
                    .min(CAL_BIN_COUNT - 1);
                let bin = &mut self.calibration_bins[bin_index];
                bin.n += 1;
                bin.conf_sum += confidence;
                if is_correct {
                    bin.correct_sum += 1.0;
                }
            }
        }
    }

    fn sub(&self, other: &Self) -> Self {
        let mut out = Self::new(&self.labels.iter().map(String::as_str).collect::<Vec<_>>());
        out.n = self.n.saturating_sub(other.n);
        out.missing = self.missing.saturating_sub(other.missing);
        out.evaluated = self.evaluated.saturating_sub(other.evaluated);
        out.abstained = self.abstained.saturating_sub(other.abstained);
        out.unknown_pred = self.unknown_pred.saturating_sub(other.unknown_pred);
        out.correct = self.correct.saturating_sub(other.correct);
        out.selective_n = self.selective_n.saturating_sub(other.selective_n);
        out.selective_correct = self
            .selective_correct
            .saturating_sub(other.selective_correct);
        out.brier_sum = self.brier_sum - other.brier_sum;
        out.logloss_sum = self.logloss_sum - other.logloss_sum;
        out.dist_scored = self.dist_scored.saturating_sub(other.dist_scored);
        out.confusion = sub_confusion(&self.confusion, &other.confusion);
        for label in &self.labels {
            out.tp.insert(
                label.clone(),
                self.tp
                    .get(label)
                    .copied()
                    .unwrap_or(0)
                    .saturating_sub(other.tp.get(label).copied().unwrap_or(0)),
            );
            out.fp.insert(
                label.clone(),
                self.fp
                    .get(label)
                    .copied()
                    .unwrap_or(0)
                    .saturating_sub(other.fp.get(label).copied().unwrap_or(0)),
            );
            out.fn_count.insert(
                label.clone(),
                self.fn_count
                    .get(label)
                    .copied()
                    .unwrap_or(0)
                    .saturating_sub(other.fn_count.get(label).copied().unwrap_or(0)),
            );
        }
        for index in 0..CAL_BIN_COUNT {
            let base = &self.calibration_bins[index];
            let sub = &other.calibration_bins[index];
            out.calibration_bins[index] = CalBinary {
                n: base.n.saturating_sub(sub.n),
                conf_sum: base.conf_sum - sub.conf_sum,
                correct_sum: base.correct_sum - sub.correct_sum,
            };
        }
        out
    }

    /// Summarize accuracy/confusion/calibration.
    pub fn summary(&self) -> ClassSummary {
        let evaluated = self.evaluated;
        let accuracy = if evaluated > 0 {
            Some(round4(self.correct as f64 / evaluated as f64))
        } else {
            None
        };
        let mut per_class = BTreeMap::new();
        let mut f1_values: Vec<f64> = Vec::new();
        for label in &self.labels {
            let tp = self.tp.get(label).copied().unwrap_or(0);
            let fp = self.fp.get(label).copied().unwrap_or(0);
            let fn_count = self.fn_count.get(label).copied().unwrap_or(0);
            let support = tp + fn_count;
            let predicted = tp + fp;
            let precision = if predicted > 0 {
                Some(round4(tp as f64 / predicted as f64))
            } else {
                None
            };
            let recall = if support > 0 {
                Some(round4(tp as f64 / support as f64))
            } else {
                None
            };
            let (f1_raw, f1) = if tp == 0 && fp == 0 && fn_count == 0 {
                (None, None)
            } else {
                let denom = 2.0 * tp as f64 + fp as f64 + fn_count as f64;
                let value = if denom > 0.0 {
                    2.0 * tp as f64 / denom
                } else {
                    0.0
                };
                (Some(value), Some(round4(value)))
            };
            if support > 0 {
                f1_values.push(f1_raw.unwrap_or(0.0));
            }
            per_class.insert(
                label.clone(),
                ClassMetricSummary {
                    support,
                    predicted,
                    tp,
                    fp,
                    fn_count,
                    precision,
                    recall,
                    f1,
                },
            );
        }
        let macro_f1 = if f1_values.is_empty() {
            None
        } else {
            Some(round4(
                f1_values.iter().sum::<f64>() / f1_values.len() as f64,
            ))
        };
        let mut ece_sum = 0.0;
        let mut calibration_bins = Vec::with_capacity(CAL_BIN_COUNT);
        for (index, bin) in self.calibration_bins.iter().enumerate() {
            let lower = index as f64 / CAL_BIN_COUNT as f64;
            let upper = (index + 1) as f64 / CAL_BIN_COUNT as f64;
            let (mean_confidence, bin_accuracy) = if bin.n > 0 {
                let conf = bin.conf_sum / bin.n as f64;
                let acc = bin.correct_sum / bin.n as f64;
                ece_sum += (bin.n as f64 / self.dist_scored.max(1) as f64) * (conf - acc).abs();
                (Some(round4(conf)), Some(round4(acc)))
            } else {
                (None, None)
            };
            calibration_bins.push(CalibrationBinSummary {
                lower,
                upper,
                n: bin.n,
                mean_confidence,
                accuracy: bin_accuracy,
            });
        }
        let ece = if self.dist_scored > 0 {
            Some(round4(ece_sum))
        } else {
            None
        };
        let abstain_rate = if evaluated > 0 {
            Some(round4(self.abstained as f64 / evaluated as f64))
        } else {
            None
        };
        let unknown_pred_rate = if evaluated > 0 {
            Some(round4(self.unknown_pred as f64 / evaluated as f64))
        } else {
            None
        };
        let selective_accuracy = if self.selective_n > 0 {
            Some(round4(
                self.selective_correct as f64 / self.selective_n as f64,
            ))
        } else {
            None
        };
        ClassSummary {
            n: self.n,
            evaluated,
            missing: self.missing,
            missing_rate: if self.n > 0 {
                Some(round4(self.missing as f64 / self.n as f64))
            } else {
                None
            },
            accuracy,
            macro_f1,
            brier: if self.dist_scored > 0 {
                Some(round4(self.brier_sum / self.dist_scored as f64))
            } else {
                None
            },
            log_loss: if self.dist_scored > 0 {
                Some(round4(self.logloss_sum / self.dist_scored as f64))
            } else {
                None
            },
            dist_scored: self.dist_scored,
            abstain_rate,
            unknown_pred_rate,
            selective_n: self.selective_n,
            selective_accuracy,
            ece,
            confusion: self.confusion.clone(),
            per_class,
            calibration_bins,
        }
    }
}

fn sub_confusion(
    a: &BTreeMap<String, BTreeMap<String, u64>>,
    b: &BTreeMap<String, BTreeMap<String, u64>>,
) -> BTreeMap<String, BTreeMap<String, u64>> {
    let mut out = BTreeMap::new();
    let mut truth_keys: Vec<&String> = a.keys().chain(b.keys()).collect();
    truth_keys.sort();
    truth_keys.dedup();
    for truth in truth_keys {
        let mut pred_keys: Vec<&String> = a
            .get(truth)
            .into_iter()
            .flat_map(|map| map.keys())
            .chain(b.get(truth).into_iter().flat_map(|map| map.keys()))
            .collect();
        pred_keys.sort();
        pred_keys.dedup();
        let mut map = BTreeMap::new();
        for pred in pred_keys {
            let base = a
                .get(truth)
                .and_then(|inner| inner.get(pred))
                .copied()
                .unwrap_or(0);
            let sub = b
                .get(truth)
                .and_then(|inner| inner.get(pred))
                .copied()
                .unwrap_or(0);
            let value = base.saturating_sub(sub);
            if value > 0 {
                map.insert(pred.clone(), value);
            }
        }
        if !map.is_empty() {
            out.insert(truth.clone(), map);
        }
    }
    out
}

/// Summary of a classification metric.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ClassSummary {
    /// Truth labels observed.
    pub n: u64,
    /// Predictions with a usable point/distribution.
    pub evaluated: u64,
    /// Predictions with no usable point/distribution.
    pub missing: u64,
    /// Missing rate (`missing / n`).
    pub missing_rate: Option<f64>,
    /// Accuracy over evaluated predictions.
    pub accuracy: Option<f64>,
    /// Macro-F1 over classes with truth support.
    pub macro_f1: Option<f64>,
    /// Multi-class Brier score over distribution-scored predictions.
    pub brier: Option<f64>,
    /// Multi-class log-loss (clipped at 1e-6) over distribution-scored predictions.
    pub log_loss: Option<f64>,
    /// Predictions with class distributions scored.
    pub dist_scored: u64,
    /// Abstain/unknown prediction rate over evaluated predictions.
    pub abstain_rate: Option<f64>,
    /// Explicit `unknown` predicted-label rate over evaluated predictions.
    pub unknown_pred_rate: Option<f64>,
    /// Non-abstained prediction count.
    pub selective_n: u64,
    /// Accuracy on non-abstained predictions.
    pub selective_accuracy: Option<f64>,
    /// Expected calibration error over confidence bins (distribution-scored).
    pub ece: Option<f64>,
    /// Confusion matrix keyed by truth then predicted label.
    pub confusion: BTreeMap<String, BTreeMap<String, u64>>,
    /// Per-class precision/recall/F1/support.
    pub per_class: BTreeMap<String, ClassMetricSummary>,
    /// Confidence calibration bins.
    pub calibration_bins: Vec<CalibrationBinSummary>,
}

/// Per-class metrics.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ClassMetricSummary {
    /// Truth support.
    pub support: u64,
    /// Predicted count.
    pub predicted: u64,
    /// True positives.
    pub tp: u64,
    /// False positives.
    pub fp: u64,
    /// False negatives (`fnCount` to avoid serialized keyword ambiguity).
    #[serde(rename = "fn")]
    pub fn_count: u64,
    /// Precision.
    pub precision: Option<f64>,
    /// Recall.
    pub recall: Option<f64>,
    /// F1 score.
    pub f1: Option<f64>,
}

/// One calibration bin.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CalibrationBinSummary {
    /// Lower bound (inclusive).
    pub lower: f64,
    /// Upper bound (exclusive except last bin).
    pub upper: f64,
    /// Observations in bin.
    pub n: u64,
    /// Mean max-class confidence.
    pub mean_confidence: Option<f64>,
    /// Empirical accuracy.
    pub accuracy: Option<f64>,
}

// ---------------------------------------------------------------------------
// Coverage & coherence accumulators
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
struct CoverageAcc {
    records: u64,
    player_truth_rows: u64,
    player_matched_rows: u64,
    player_missing_rows: u64,
    player_unresolved_rows: u64,
    player_extra_rows: u64,
    player_duplicate_rows: u64,
    unknown_slots_total: u64,
    records_with_unknown_slots: u64,
    records_complete_roster: u64,
    records_partial_roster: u64,
    unknown_slot_hist: BTreeMap<u32, u64>,
    records_with_conflicts: u64,
    total_conflicts: u64,
    records_with_unknowns: u64,
    total_unknowns: u64,
    team_abstained_records: u64,
    player_posture_checked: u64,
    player_posture_abstained: u64,
}

impl CoverageAcc {
    fn add(&mut self, event: &CoverageEvent) {
        self.records += 1;
        self.player_truth_rows += event.player_truth_rows;
        self.player_matched_rows += event.player_matched_rows;
        self.player_missing_rows += event.player_missing_rows;
        self.player_unresolved_rows += event.player_unresolved_rows;
        self.player_extra_rows += event.player_extra_rows;
        self.player_duplicate_rows += event.player_duplicate_rows;
        self.unknown_slots_total += u64::from(event.unknown_slots);
        if event.unknown_slots > 0 {
            self.records_with_unknown_slots += 1;
        }
        if event.roster_complete {
            self.records_complete_roster += 1;
        } else {
            self.records_partial_roster += 1;
        }
        *self
            .unknown_slot_hist
            .entry(event.unknown_slots)
            .or_insert(0) += 1;
        if event.conflicts > 0 {
            self.records_with_conflicts += 1;
            self.total_conflicts += event.conflicts;
        }
        if event.unknowns > 0 {
            self.records_with_unknowns += 1;
            self.total_unknowns += event.unknowns;
        }
        if event.team_posture_abstained {
            self.team_abstained_records += 1;
        }
        self.player_posture_checked += event.player_posture_checked;
        self.player_posture_abstained += event.player_posture_abstained;
    }

    fn sub(&self, other: &Self) -> Self {
        let mut hist = BTreeMap::new();
        let mut keys: Vec<&u32> = self
            .unknown_slot_hist
            .keys()
            .chain(other.unknown_slot_hist.keys())
            .collect();
        keys.sort();
        keys.dedup();
        for key in keys {
            let base = self.unknown_slot_hist.get(key).copied().unwrap_or(0);
            let sub = other.unknown_slot_hist.get(key).copied().unwrap_or(0);
            hist.insert(*key, base.saturating_sub(sub));
        }
        Self {
            records: self.records.saturating_sub(other.records),
            player_truth_rows: self
                .player_truth_rows
                .saturating_sub(other.player_truth_rows),
            player_matched_rows: self
                .player_matched_rows
                .saturating_sub(other.player_matched_rows),
            player_missing_rows: self
                .player_missing_rows
                .saturating_sub(other.player_missing_rows),
            player_unresolved_rows: self
                .player_unresolved_rows
                .saturating_sub(other.player_unresolved_rows),
            player_extra_rows: self
                .player_extra_rows
                .saturating_sub(other.player_extra_rows),
            player_duplicate_rows: self
                .player_duplicate_rows
                .saturating_sub(other.player_duplicate_rows),
            unknown_slots_total: self
                .unknown_slots_total
                .saturating_sub(other.unknown_slots_total),
            records_with_unknown_slots: self
                .records_with_unknown_slots
                .saturating_sub(other.records_with_unknown_slots),
            records_complete_roster: self
                .records_complete_roster
                .saturating_sub(other.records_complete_roster),
            records_partial_roster: self
                .records_partial_roster
                .saturating_sub(other.records_partial_roster),
            unknown_slot_hist: hist,
            records_with_conflicts: self
                .records_with_conflicts
                .saturating_sub(other.records_with_conflicts),
            total_conflicts: self.total_conflicts.saturating_sub(other.total_conflicts),
            records_with_unknowns: self
                .records_with_unknowns
                .saturating_sub(other.records_with_unknowns),
            total_unknowns: self.total_unknowns.saturating_sub(other.total_unknowns),
            team_abstained_records: self
                .team_abstained_records
                .saturating_sub(other.team_abstained_records),
            player_posture_checked: self
                .player_posture_checked
                .saturating_sub(other.player_posture_checked),
            player_posture_abstained: self
                .player_posture_abstained
                .saturating_sub(other.player_posture_abstained),
        }
    }

    fn summary(&self) -> CoverageSummary {
        let rate = |num: u64, den: u64| {
            if den > 0 {
                Some(round4(num as f64 / den as f64))
            } else {
                None
            }
        };
        CoverageSummary {
            records: self.records,
            player_truth_rows: self.player_truth_rows,
            player_matched_rows: self.player_matched_rows,
            player_missing_rows: self.player_missing_rows,
            player_unresolved_rows: self.player_unresolved_rows,
            player_extra_rows: self.player_extra_rows,
            player_duplicate_rows: self.player_duplicate_rows,
            player_identity_match_rate: rate(self.player_matched_rows, self.player_truth_rows),
            player_missing_rate: rate(self.player_missing_rows, self.player_truth_rows),
            unknown_slots_total: self.unknown_slots_total,
            records_with_unknown_slots: self.records_with_unknown_slots,
            records_complete_roster: self.records_complete_roster,
            records_partial_roster: self.records_partial_roster,
            unknown_slot_histogram: self
                .unknown_slot_hist
                .iter()
                .map(|(slot, count)| (slot.to_string(), *count))
                .collect(),
            records_with_conflicts: self.records_with_conflicts,
            total_conflicts: self.total_conflicts,
            conflict_record_rate: rate(self.records_with_conflicts, self.records),
            records_with_unknowns: self.records_with_unknowns,
            total_unknowns: self.total_unknowns,
            unknown_record_rate: rate(self.records_with_unknowns, self.records),
            team_abstained_records: self.team_abstained_records,
            team_abstain_rate: rate(self.team_abstained_records, self.records),
            player_posture_rows: self.player_posture_checked,
            player_abstained_rows: self.player_posture_abstained,
            player_abstain_rate: rate(self.player_posture_abstained, self.player_posture_checked),
        }
    }
}

/// Coverage/roster/conflict summary.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CoverageSummary {
    /// Team-side records evaluated.
    pub records: u64,
    /// Truth player rows across evaluated records.
    pub player_truth_rows: u64,
    /// Truth players matched by a predicted row.
    pub player_matched_rows: u64,
    /// Truth players without a predicted row.
    pub player_missing_rows: u64,
    /// Predicted rows without resolved identity.
    pub player_unresolved_rows: u64,
    /// Predicted identified rows not matching a truth player.
    pub player_extra_rows: u64,
    /// Duplicate predicted rows matching the same truth player.
    pub player_duplicate_rows: u64,
    /// Matched rate over truth player rows.
    pub player_identity_match_rate: Option<f64>,
    /// Missing predicted-row rate over truth player rows.
    pub player_missing_rate: Option<f64>,
    /// Sum of explicit unknown roster slots.
    pub unknown_slots_total: u64,
    /// Records with at least one unknown slot.
    pub records_with_unknown_slots: u64,
    /// Records with a complete roster (no unknown slots and rows == roster size).
    pub records_complete_roster: u64,
    /// Records with a partial roster.
    pub records_partial_roster: u64,
    /// Histogram of unknown-slot counts keyed as decimal strings.
    pub unknown_slot_histogram: BTreeMap<String, u64>,
    /// Records with recorded diagnostics conflicts.
    pub records_with_conflicts: u64,
    /// Total recorded diagnostics conflicts.
    pub total_conflicts: u64,
    /// Conflict record rate.
    pub conflict_record_rate: Option<f64>,
    /// Records with explicit unknowns.
    pub records_with_unknowns: u64,
    /// Total explicit unknowns.
    pub total_unknowns: u64,
    /// Unknown record rate.
    pub unknown_record_rate: Option<f64>,
    /// Records whose team posture abstained.
    pub team_abstained_records: u64,
    /// Team posture abstain rate.
    pub team_abstain_rate: Option<f64>,
    /// Player posture rows checked.
    pub player_posture_rows: u64,
    /// Player posture rows abstained.
    pub player_abstained_rows: u64,
    /// Player posture abstain rate.
    pub player_abstain_rate: Option<f64>,
}

#[derive(Clone, Debug, Default)]
struct CoherenceAcc {
    records: u64,
    records_with_violation: u64,
    negative_bounds: u64,
    inverted_bands: u64,
    point_outside_band: u64,
    cap_exceeded: u64,
    non_finite: u64,
    spent_exceeds_pre: u64,
    post_exceeds_pre: u64,
    pre_post_spent_mismatch: u64,
    duplicate_player_rows: u64,
    team_player_checked: u64,
    team_player_point_mismatch: u64,
    team_player_band_disjoint: u64,
    team_player_partial_impossible: u64,
    per_metric: BTreeMap<String, TeamPlayerMetricAcc>,
}

#[derive(Clone, Debug, Default)]
struct TeamPlayerMetricAcc {
    checked: u64,
    point_mismatch: u64,
    band_disjoint: u64,
    partial_impossible: u64,
}

impl CoherenceAcc {
    fn add(&mut self, event: &CoherenceEvent) {
        self.records += 1;
        if event.has_violation {
            self.records_with_violation += 1;
        }
        self.negative_bounds += event.negative_bounds;
        self.inverted_bands += event.inverted_bands;
        self.point_outside_band += event.point_outside_band;
        self.cap_exceeded += event.cap_exceeded;
        self.non_finite += event.non_finite;
        self.spent_exceeds_pre += event.spent_exceeds_pre;
        self.post_exceeds_pre += event.post_exceeds_pre;
        self.pre_post_spent_mismatch += event.pre_post_spent_mismatch;
        self.duplicate_player_rows += event.duplicate_player_rows;
        self.team_player_checked += event.team_player_checked;
        self.team_player_point_mismatch += event.team_player_point_mismatch;
        self.team_player_band_disjoint += event.team_player_band_disjoint;
        self.team_player_partial_impossible += event.team_player_partial_impossible;
        for (key, metric) in &event.per_metric {
            let acc = self.per_metric.entry(key.clone()).or_default();
            acc.checked += metric.checked;
            acc.point_mismatch += metric.point_mismatch;
            acc.band_disjoint += metric.band_disjoint;
            acc.partial_impossible += metric.partial_impossible;
        }
    }

    fn sub(&self, other: &Self) -> Self {
        let mut per_metric = BTreeMap::new();
        let mut keys: Vec<&String> = self
            .per_metric
            .keys()
            .chain(other.per_metric.keys())
            .collect();
        keys.sort();
        keys.dedup();
        for key in keys {
            let base = self.per_metric.get(key).cloned().unwrap_or_default();
            let sub = other.per_metric.get(key).cloned().unwrap_or_default();
            per_metric.insert(
                key.clone(),
                TeamPlayerMetricAcc {
                    checked: base.checked.saturating_sub(sub.checked),
                    point_mismatch: base.point_mismatch.saturating_sub(sub.point_mismatch),
                    band_disjoint: base.band_disjoint.saturating_sub(sub.band_disjoint),
                    partial_impossible: base
                        .partial_impossible
                        .saturating_sub(sub.partial_impossible),
                },
            );
        }
        Self {
            records: self.records.saturating_sub(other.records),
            records_with_violation: self
                .records_with_violation
                .saturating_sub(other.records_with_violation),
            negative_bounds: self.negative_bounds.saturating_sub(other.negative_bounds),
            inverted_bands: self.inverted_bands.saturating_sub(other.inverted_bands),
            point_outside_band: self
                .point_outside_band
                .saturating_sub(other.point_outside_band),
            cap_exceeded: self.cap_exceeded.saturating_sub(other.cap_exceeded),
            non_finite: self.non_finite.saturating_sub(other.non_finite),
            spent_exceeds_pre: self
                .spent_exceeds_pre
                .saturating_sub(other.spent_exceeds_pre),
            post_exceeds_pre: self.post_exceeds_pre.saturating_sub(other.post_exceeds_pre),
            pre_post_spent_mismatch: self
                .pre_post_spent_mismatch
                .saturating_sub(other.pre_post_spent_mismatch),
            duplicate_player_rows: self
                .duplicate_player_rows
                .saturating_sub(other.duplicate_player_rows),
            team_player_checked: self
                .team_player_checked
                .saturating_sub(other.team_player_checked),
            team_player_point_mismatch: self
                .team_player_point_mismatch
                .saturating_sub(other.team_player_point_mismatch),
            team_player_band_disjoint: self
                .team_player_band_disjoint
                .saturating_sub(other.team_player_band_disjoint),
            team_player_partial_impossible: self
                .team_player_partial_impossible
                .saturating_sub(other.team_player_partial_impossible),
            per_metric,
        }
    }

    fn summary(&self, duplicate_record_keys: u64) -> CoherenceSummary {
        let rate = |num: u64, den: u64| {
            if den > 0 {
                Some(round4(num as f64 / den as f64))
            } else {
                None
            }
        };
        let mut violations = BTreeMap::new();
        for (kind, value) in [
            ("negative_bound", self.negative_bounds),
            ("inverted_band", self.inverted_bands),
            ("point_outside_band", self.point_outside_band),
            ("cap_exceeded", self.cap_exceeded),
            ("non_finite", self.non_finite),
            ("spent_exceeds_pre", self.spent_exceeds_pre),
            ("post_exceeds_pre", self.post_exceeds_pre),
            ("pre_post_spent_mismatch", self.pre_post_spent_mismatch),
            ("duplicate_player_rows", self.duplicate_player_rows),
            (
                "team_player_point_mismatch",
                self.team_player_point_mismatch,
            ),
            ("team_player_band_disjoint", self.team_player_band_disjoint),
            (
                "partial_roster_band_impossible",
                self.team_player_partial_impossible,
            ),
            ("duplicate_record_key", duplicate_record_keys),
        ] {
            if value > 0 {
                violations.insert(kind.to_string(), value);
            }
        }
        let total_violation_events: u64 = self.negative_bounds
            + self.inverted_bands
            + self.point_outside_band
            + self.cap_exceeded
            + self.non_finite
            + self.spent_exceeds_pre
            + self.post_exceeds_pre
            + self.pre_post_spent_mismatch
            + self.duplicate_player_rows
            + self.team_player_point_mismatch
            + self.team_player_band_disjoint
            + self.team_player_partial_impossible
            + duplicate_record_keys;
        CoherenceSummary {
            records: self.records,
            records_with_violations: self.records_with_violation,
            violation_record_rate: rate(self.records_with_violation, self.records),
            total_violation_events,
            violations,
            team_player: TeamPlayerCoherenceSummary {
                checked: self.team_player_checked,
                point_mismatch: self.team_player_point_mismatch,
                point_mismatch_rate: rate(
                    self.team_player_point_mismatch,
                    self.team_player_checked,
                ),
                band_disjoint: self.team_player_band_disjoint,
                band_disjoint_rate: rate(self.team_player_band_disjoint, self.team_player_checked),
                partial_impossible: self.team_player_partial_impossible,
                partial_impossible_rate: rate(
                    self.team_player_partial_impossible,
                    self.team_player_checked,
                ),
            },
            per_metric: self
                .per_metric
                .iter()
                .map(|(key, acc)| {
                    (
                        key.clone(),
                        TeamPlayerMetricSummary {
                            checked: acc.checked,
                            point_mismatch: acc.point_mismatch,
                            band_disjoint: acc.band_disjoint,
                            partial_impossible: acc.partial_impossible,
                        },
                    )
                })
                .collect(),
            duplicate_record_keys,
        }
    }
}

/// Coherence summary.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CoherenceSummary {
    /// Team-side records evaluated.
    pub records: u64,
    /// Records with at least one coherence/impossibility violation.
    pub records_with_violations: u64,
    /// Violation record rate.
    pub violation_record_rate: Option<f64>,
    /// Total violation events.
    pub total_violation_events: u64,
    /// Non-zero violation counts keyed by stable kind.
    pub violations: BTreeMap<String, u64>,
    /// Team↔player additive coherence checks.
    pub team_player: TeamPlayerCoherenceSummary,
    /// Per-metric team↔player coherence checks.
    pub per_metric: BTreeMap<String, TeamPlayerMetricSummary>,
    /// Duplicate prediction record keys detected (harness-level).
    pub duplicate_record_keys: u64,
}

/// Team↔player additive coherence summary.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TeamPlayerCoherenceSummary {
    /// Metric checks performed.
    pub checked: u64,
    /// Complete-roster point mismatches.
    pub point_mismatch: u64,
    /// Point mismatch rate.
    pub point_mismatch_rate: Option<f64>,
    /// Complete-roster band disjointness.
    pub band_disjoint: u64,
    /// Band disjointness rate.
    pub band_disjoint_rate: Option<f64>,
    /// Partial-roster impossible known-sum lower bound.
    pub partial_impossible: u64,
    /// Partial-roster impossible rate.
    pub partial_impossible_rate: Option<f64>,
}

/// Per-metric team↔player coherence summary.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TeamPlayerMetricSummary {
    /// Checks performed.
    pub checked: u64,
    /// Point mismatches.
    pub point_mismatch: u64,
    /// Band disjointness.
    pub band_disjoint: u64,
    /// Partial roster impossible lower bound.
    pub partial_impossible: u64,
}

// ---------------------------------------------------------------------------
// Combined slice accumulator & report shapes
// ---------------------------------------------------------------------------

/// One scope's metrics.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScopeMetrics {
    /// Numeric metrics keyed by metric name.
    pub numeric: BTreeMap<String, NumericSummary>,
    /// Numeric metrics broken down by truth buy tag (overall only).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub numeric_by_actual_tag: BTreeMap<String, BTreeMap<String, NumericSummary>>,
    /// Structural buy-tag classification metrics.
    pub buy_tag: ClassSummary,
    /// Plain-language posture classification metrics.
    pub posture: ClassSummary,
}

/// Metrics/coverage/coherence for one slice (or overall).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SliceReport {
    /// Coverage/roster/conflict summary.
    pub coverage: CoverageSummary,
    /// Team metrics.
    pub team: ScopeMetrics,
    /// Player metrics.
    pub player: ScopeMetrics,
    /// Coherence/impossibility summary.
    pub coherence: CoherenceSummary,
}

/// Complete additive metric accumulator.
#[derive(Clone, Debug)]
pub struct MetricsAcc {
    track_actual_tag: bool,
    team_numeric: BTreeMap<String, NumericAcc>,
    player_numeric: BTreeMap<String, NumericAcc>,
    team_numeric_by_tag: BTreeMap<String, BTreeMap<String, NumericAcc>>,
    player_numeric_by_tag: BTreeMap<String, BTreeMap<String, NumericAcc>>,
    team_tag: ClassAcc,
    player_tag: ClassAcc,
    team_posture: ClassAcc,
    player_posture: ClassAcc,
    coverage: CoverageAcc,
    coherence: CoherenceAcc,
}

impl Default for MetricsAcc {
    fn default() -> Self {
        Self::new(false)
    }
}

impl MetricsAcc {
    /// Create an accumulator; `track_actual_tag` enables numeric-by-truth-tag breakdown.
    pub fn new(track_actual_tag: bool) -> Self {
        let mut team_numeric = BTreeMap::new();
        let mut player_numeric = BTreeMap::new();
        for metric in CORE_METRICS {
            team_numeric.insert((*metric).to_string(), NumericAcc::default());
            player_numeric.insert((*metric).to_string(), NumericAcc::default());
        }
        Self {
            track_actual_tag,
            team_numeric,
            player_numeric,
            team_numeric_by_tag: BTreeMap::new(),
            player_numeric_by_tag: BTreeMap::new(),
            team_tag: ClassAcc::new(BUY_TAG_CLASSES),
            player_tag: ClassAcc::new(BUY_TAG_CLASSES),
            team_posture: ClassAcc::new(POSTURE_CLASSES),
            player_posture: ClassAcc::new(POSTURE_CLASSES),
            coverage: CoverageAcc::default(),
            coherence: CoherenceAcc::default(),
        }
    }

    /// Apply a numeric event.
    pub fn add_numeric(&mut self, event: &NumericEvent) {
        if !event.truth.is_finite() || event.metric.trim().is_empty() {
            return;
        }
        let map = match event.scope {
            Scope::Team => &mut self.team_numeric,
            Scope::Player => &mut self.player_numeric,
        };
        map.entry(event.metric.clone())
            .or_default()
            .add(event.truth, event.pred.as_ref());
        if self.track_actual_tag {
            if let Some(tag) = event
                .truth_tag
                .as_deref()
                .map(|value| value.trim().to_ascii_lowercase())
                .filter(|value| !value.is_empty())
            {
                let by_scope = match event.scope {
                    Scope::Team => &mut self.team_numeric_by_tag,
                    Scope::Player => &mut self.player_numeric_by_tag,
                };
                by_scope
                    .entry(tag)
                    .or_default()
                    .entry(event.metric.clone())
                    .or_default()
                    .add(event.truth, event.pred.as_ref());
            }
        }
    }

    /// Apply a classification event.
    pub fn add_class(&mut self, event: &ClassEvent) {
        let acc = match event.kind {
            ClassKind::TeamBuyTag => &mut self.team_tag,
            ClassKind::TeamPosture => &mut self.team_posture,
            ClassKind::PlayerBuyTag => &mut self.player_tag,
            ClassKind::PlayerPosture => &mut self.player_posture,
        };
        acc.add(
            &event.truth,
            event.pred_point.as_deref(),
            &event.pred_distribution,
            event.abstained,
        );
    }

    /// Apply a record's coverage event.
    pub fn add_coverage(&mut self, event: &CoverageEvent) {
        self.coverage.add(event);
    }

    /// Apply a record's coherence event.
    pub fn add_coherence(&mut self, event: &CoherenceEvent) {
        self.coherence.add(event);
    }

    /// Apply all events for one record.
    pub fn apply_record(&mut self, events: &RecordEvents) {
        for event in &events.numeric {
            self.add_numeric(event);
        }
        for event in &events.class {
            self.add_class(event);
        }
        self.add_coverage(&events.coverage);
        self.add_coherence(&events.coherence);
    }

    fn sub_numeric_map(
        a: &BTreeMap<String, NumericAcc>,
        b: &BTreeMap<String, NumericAcc>,
    ) -> BTreeMap<String, NumericAcc> {
        let mut keys: Vec<&String> = a.keys().chain(b.keys()).collect();
        keys.sort();
        keys.dedup();
        let mut out = BTreeMap::new();
        for key in keys {
            let base = a.get(key).cloned().unwrap_or_default();
            let sub = b.get(key).cloned().unwrap_or_default();
            out.insert(key.clone(), base.sub(&sub));
        }
        out
    }

    fn sub_tag_map(
        a: &BTreeMap<String, BTreeMap<String, NumericAcc>>,
        b: &BTreeMap<String, BTreeMap<String, NumericAcc>>,
    ) -> BTreeMap<String, BTreeMap<String, NumericAcc>> {
        let mut keys: Vec<&String> = a.keys().chain(b.keys()).collect();
        keys.sort();
        keys.dedup();
        let mut out = BTreeMap::new();
        for key in keys {
            let base = a.get(key).cloned().unwrap_or_default();
            let sub = b.get(key).cloned().unwrap_or_default();
            out.insert(key.clone(), Self::sub_numeric_map(&base, &sub));
        }
        out
    }

    /// Additive subtraction used for leave-one-out fold summaries.
    ///
    /// Non-additive fields (median absolute error) are not available on the
    /// resulting accumulator and are reported as `null` for leave-out folds.
    pub fn subtract(&self, other: &Self) -> Self {
        Self {
            track_actual_tag: self.track_actual_tag,
            team_numeric: Self::sub_numeric_map(&self.team_numeric, &other.team_numeric),
            player_numeric: Self::sub_numeric_map(&self.player_numeric, &other.player_numeric),
            team_numeric_by_tag: Self::sub_tag_map(
                &self.team_numeric_by_tag,
                &other.team_numeric_by_tag,
            ),
            player_numeric_by_tag: Self::sub_tag_map(
                &self.player_numeric_by_tag,
                &other.player_numeric_by_tag,
            ),
            team_tag: self.team_tag.sub(&other.team_tag),
            player_tag: self.player_tag.sub(&other.player_tag),
            team_posture: self.team_posture.sub(&other.team_posture),
            player_posture: self.player_posture.sub(&other.player_posture),
            coverage: self.coverage.sub(&other.coverage),
            coherence: self.coherence.sub(&other.coherence),
        }
    }

    /// Summarize into a slice report.
    pub fn summarize(&self, duplicate_record_keys: u64) -> SliceReport {
        let summarize_scope = |numeric: &BTreeMap<String, NumericAcc>,
                               by_tag: &BTreeMap<String, BTreeMap<String, NumericAcc>>,
                               tag: &ClassAcc,
                               posture: &ClassAcc| {
            let mut numeric_map: BTreeMap<String, NumericSummary> = numeric
                .iter()
                .map(|(key, acc)| (key.clone(), acc.summary()))
                .collect();
            for metric in CORE_METRICS {
                numeric_map
                    .entry((*metric).to_string())
                    .or_insert_with(|| NumericAcc::default().summary());
            }
            let numeric_by_actual_tag = by_tag
                .iter()
                .map(|(tag_key, metric_map)| {
                    (
                        tag_key.clone(),
                        metric_map
                            .iter()
                            .map(|(metric, acc)| (metric.clone(), acc.summary()))
                            .collect(),
                    )
                })
                .collect();
            ScopeMetrics {
                numeric: numeric_map,
                numeric_by_actual_tag,
                buy_tag: tag.summary(),
                posture: posture.summary(),
            }
        };
        SliceReport {
            coverage: self.coverage.summary(),
            team: summarize_scope(
                &self.team_numeric,
                &self.team_numeric_by_tag,
                &self.team_tag,
                &self.team_posture,
            ),
            player: summarize_scope(
                &self.player_numeric,
                &self.player_numeric_by_tag,
                &self.player_tag,
                &self.player_posture,
            ),
            coherence: self.coherence.summary(duplicate_record_keys),
        }
    }
}

/// Round a float to 4 decimal places for deterministic reports.
pub fn round4(value: f64) -> f64 {
    if !value.is_finite() {
        return value;
    }
    (value * 10_000.0).round() / 10_000.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::economy_estimation::estimates::NumericEstimate;
    use crate::core::provenance::{Confidence, Source};

    fn band(point: f64, low: f64, high: f64) -> NumericEstimate {
        NumericEstimate::new(
            Some(point),
            Some(low),
            Some(high),
            Source::Inferred,
            Confidence::Low,
            crate::core::economy_estimation::estimates::EstimateBasis::CalibratedPrior,
        )
    }

    #[test]
    fn numeric_summary_computes_error_bias_coverage_and_interval_score() {
        let mut acc = NumericAcc::default();
        acc.add(1000.0, Some(&band(900.0, 800.0, 1200.0)));
        acc.add(1000.0, Some(&band(1300.0, 1100.0, 1400.0)));
        acc.add_missing();
        let summary = acc.summary();
        assert_eq!(summary.n, 3);
        assert_eq!(summary.point_count, 2);
        assert_eq!(summary.point_missing, 1);
        assert_eq!(summary.band_count, 2);
        assert_eq!(summary.band_missing, 1);
        assert_eq!(summary.mae, Some(200.0));
        assert_eq!(summary.bias, Some(100.0));
        assert_eq!(summary.interval_coverage, Some(0.5));
        assert_eq!(summary.mean_interval_width, Some(350.0));
        assert_eq!(summary.band_point_inside_rate, Some(1.0));
        assert_eq!(summary.band_midpoint_mae.unwrap(), 125.0);
        assert!(summary.interval_score_mean.unwrap() > 350.0);
        assert_eq!(summary.within.get("500"), Some(&1.0));
    }

    #[test]
    fn class_summary_accuracies_brier_logloss_macro_f1_and_ece() {
        let mut acc = ClassAcc::new(BUY_TAG_CLASSES);
        let mut full = BTreeMap::new();
        full.insert("full".into(), 0.9);
        full.insert("half".into(), 0.1);
        acc.add("full", Some("full"), &full, false);
        let mut eco = BTreeMap::new();
        eco.insert("full".into(), 0.1);
        eco.insert("eco".into(), 0.9);
        acc.add("eco", Some("eco"), &eco, false);
        let mut misses = BTreeMap::new();
        misses.insert("full".into(), 0.8);
        misses.insert("eco".into(), 0.2);
        acc.add("eco", Some("full"), &misses, false);
        // Missing prediction is counted separately.
        acc.add("half", None, &BTreeMap::new(), false);
        let summary = acc.summary();
        assert_eq!(summary.n, 4);
        assert_eq!(summary.evaluated, 3);
        assert_eq!(summary.missing, 1);
        assert_eq!(summary.accuracy, Some(round4(2.0 / 3.0)));
        assert_eq!(
            summary.macro_f1.unwrap(),
            round4((2.0 / 3.0 + 2.0 / 3.0 + 0.0) / 3.0)
        );
        assert!(summary.brier.unwrap() > 0.0);
        assert!(summary.log_loss.unwrap() > 0.0);
        assert!(summary.ece.unwrap() >= 0.0);
        assert_eq!(summary.confusion["eco"]["full"], 1);
        assert_eq!(summary.per_class["full"].tp, 1);
        assert_eq!(summary.per_class["full"].fp, 1);
        assert_eq!(summary.per_class["eco"].fn_count, 1);
        assert_eq!(summary.per_class["half"].support, 1);
        assert_eq!(summary.per_class["half"].fn_count, 1);
    }

    #[test]
    fn class_abstain_selective_accuracy_and_unknown_rates() {
        let mut acc = ClassAcc::new(POSTURE_CLASSES);
        let mut dist = BTreeMap::new();
        dist.insert("could_buy".into(), 0.8);
        dist.insert("unknown".into(), 0.2);
        acc.add("could_buy", Some("could_buy"), &dist, false);
        let mut unknown = BTreeMap::new();
        unknown.insert("unknown".into(), 0.9);
        unknown.insert("could_buy".into(), 0.1);
        acc.add("could_buy", Some("unknown"), &unknown, true);
        let summary = acc.summary();
        assert_eq!(summary.abstain_rate, Some(0.5));
        assert_eq!(summary.unknown_pred_rate, Some(0.5));
        assert_eq!(summary.selective_n, 1);
        assert_eq!(summary.selective_accuracy, Some(1.0));
    }

    #[test]
    fn slice_accumulator_events_and_leave_out_subtraction_are_exact() {
        let mut overall = MetricsAcc::new(true);
        let mut demo_a = MetricsAcc::new(false);
        let mut demo_b = MetricsAcc::new(false);
        let ev_a = RecordEvents {
            numeric: vec![NumericEvent {
                scope: Scope::Team,
                metric: "spent".into(),
                truth: 1000.0,
                pred: Some(band(1200.0, 1100.0, 1300.0)),
                truth_tag: Some("full".into()),
            }],
            class: vec![ClassEvent {
                kind: ClassKind::TeamBuyTag,
                truth: "full".into(),
                pred_point: Some("full".into()),
                pred_distribution: BTreeMap::from([("full".into(), 0.9)]),
                abstained: false,
            }],
            coverage: CoverageEvent {
                player_truth_rows: 5,
                player_matched_rows: 5,
                roster_complete: true,
                unknown_slots: 0,
                ..Default::default()
            },
            coherence: CoherenceEvent {
                has_violation: false,
                ..Default::default()
            },
        };
        let ev_b = RecordEvents {
            numeric: vec![NumericEvent {
                scope: Scope::Team,
                metric: "spent".into(),
                truth: 500.0,
                pred: Some(band(400.0, 350.0, 450.0)),
                truth_tag: Some("eco".into()),
            }],
            ..Default::default()
        };
        for acc in [&mut overall, &mut demo_a] {
            acc.apply_record(&ev_a);
        }
        for acc in [&mut overall, &mut demo_b] {
            acc.apply_record(&ev_b);
        }
        let fold_without_a = overall.subtract(&demo_a);
        let fold_b = fold_without_a.summarize(0);
        let direct_b = demo_b.summarize(0);
        assert_eq!(
            fold_b.team.numeric["spent"].mae,
            direct_b.team.numeric["spent"].mae
        );
        assert_eq!(
            fold_b.team.numeric["spent"].interval_coverage,
            direct_b.team.numeric["spent"].interval_coverage
        );
        assert_eq!(
            fold_b.coverage.player_truth_rows,
            direct_b.coverage.player_truth_rows
        );
        // Median is intentionally unavailable on subtracted accumulators.
        assert_eq!(fold_b.team.numeric["spent"].median_abs_error, None);
    }
}
