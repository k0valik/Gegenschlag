//! Deterministic posture/band derivation from numeric capability bands.
//!
//! This is a provisional baseline policy: it derives capability levels from
//! canonical price-table buy templates, and maps them to the plain-language
//! posture keys (`could_buy`, `has_to_force`, `cannot_buy`, `unknown`). It is
//! versioned and intentionally separate from predicted buy intent/loadout tags.

use super::contract::{
    PostureBand, PostureLabel, POSTURE_CANNOT_BUY, POSTURE_COULD_BUY, POSTURE_HAS_TO_FORCE,
    POSTURE_UNKNOWN, UNIFIED_BAND_POLICY_VERSION,
};
use crate::core::economy_estimation::estimates::{
    NumericEstimate, METRIC_NEXT_PRE_BUY_MONEY, METRIC_POST_BUY_MONEY, METRIC_PRE_BUY_MONEY,
};
use crate::core::loadout::{remaining_cost_with_prices, TemplateTier};
use crate::core::rules::{PriceTable, Side};
use std::collections::{BTreeMap, BTreeSet};

/// Deterministic posture policy configuration.
#[derive(Clone, Debug, PartialEq)]
pub struct PosturePolicy {
    /// Policy version label embedded in outputs.
    pub version: String,
    /// Minimum dominant-band probability before abstaining to `unknown`.
    pub abstain_threshold: f64,
}

impl Default for PosturePolicy {
    fn default() -> Self {
        Self {
            version: UNIFIED_BAND_POLICY_VERSION.to_string(),
            abstain_threshold: 0.55,
        }
    }
}

impl PosturePolicy {
    /// Build a policy with an explicit version/abstain threshold.
    pub fn new(version: impl Into<String>, abstain_threshold: f64) -> Self {
        Self {
            version: version.into(),
            abstain_threshold: abstain_threshold.clamp(0.0, 1.0),
        }
    }
}

/// Canonical template cost thresholds for capability classification.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CapabilityThresholds {
    /// Cost of a full-buy template at this scale.
    pub full: f64,
    /// Cost of a half/gun template at this scale.
    pub half: f64,
    /// Cost of a force-buy template at this scale.
    pub force: f64,
}

impl CapabilityThresholds {
    /// Derive thresholds from the active price table for a side and scale.
    ///
    /// `roster_scale` is `1` for a player row and the roster size for a team
    /// summary; the team scaling is a provisional deterministic baseline and
    /// records its assumption in the posture band.
    pub fn from_prices(side: Side, roster_scale: u32, prices: &PriceTable) -> Self {
        let scale = roster_scale.max(1) as i32;
        let owned = BTreeSet::new();
        let force = f64::from(
            remaining_cost_with_prices(side, TemplateTier::Force, &owned, prices) * scale,
        );
        let half =
            f64::from(remaining_cost_with_prices(side, TemplateTier::Gun, &owned, prices) * scale);
        let full =
            f64::from(remaining_cost_with_prices(side, TemplateTier::Full, &owned, prices) * scale);
        let force = force.max(0.0);
        let half = half.max(force);
        let full = full.max(half);
        Self { full, half, force }
    }
}

/// Derive a posture band from a single numeric metric estimate.
///
/// The capability distribution is computed as the overlap of a uniform band
/// `[low, high]` with the capability ranges implied by `thresholds`. Exact
/// zero-width bands therefore give deterministic mass; wide bands produce
/// mixed probabilities and can abstain to `unknown`.
pub fn derive_posture_from_metric(
    metric: Option<&NumericEstimate>,
    metric_key: Option<&str>,
    side: Side,
    roster_scale: u32,
    prices: &PriceTable,
    policy: &PosturePolicy,
) -> PostureBand {
    let mut assumptions = vec![
        "posture policy is a provisional deterministic capability baseline, not ground truth"
            .to_string(),
    ];
    if roster_scale > 1 {
        assumptions.push(format!(
            "team thresholds scaled by roster size {roster_scale} (standard roster assumption)"
        ));
    }
    let Some(metric) = metric else {
        return unknown_posture(policy, metric_key, assumptions);
    };
    if !metric.is_known() && metric.low.is_none() && metric.high.is_none() {
        return unknown_posture(policy, metric_key, assumptions);
    }
    let point = metric.point.filter(|value| value.is_finite());
    let low = metric.low.or(point).filter(|value| value.is_finite());
    let high = metric.high.or(point).filter(|value| value.is_finite());
    let (Some(mut low), Some(mut high)) = (low, high) else {
        return unknown_posture(policy, metric_key, assumptions);
    };
    if low > high {
        std::mem::swap(&mut low, &mut high);
        assumptions.push("swapped inverted band bounds before posture derivation".to_string());
    }
    low = low.max(0.0);
    high = high.max(low);

    let thresholds = CapabilityThresholds::from_prices(side, roster_scale, prices);
    let (p_eco, p_force, p_half, p_full) = capability_probabilities(low, high, thresholds);
    let mut capability = BTreeMap::new();
    capability.insert("full".to_string(), p_full);
    capability.insert("half".to_string(), p_half);
    capability.insert("force".to_string(), p_force);
    capability.insert("eco".to_string(), p_eco);

    let mut distribution = zero_distribution();
    distribution.insert(
        POSTURE_COULD_BUY.to_string(),
        (p_full + p_half).clamp(0.0, 1.0),
    );
    distribution.insert(POSTURE_HAS_TO_FORCE.to_string(), p_force.clamp(0.0, 1.0));
    distribution.insert(POSTURE_CANNOT_BUY.to_string(), p_eco.clamp(0.0, 1.0));
    distribution.insert(POSTURE_UNKNOWN.to_string(), 0.0);
    normalize_distribution(&mut distribution);

    let (dominant_label, confidence) = select_dominant(&distribution);
    let abstained = confidence < policy.abstain_threshold;
    let dominant = if abstained {
        PostureLabel::Unknown
    } else {
        dominant_label
    };
    PostureBand {
        distribution,
        capability_distribution: capability,
        dominant,
        confidence,
        abstained,
        policy_version: policy.version.clone(),
        basis_metric: metric_key.map(str::to_string),
        assumptions,
    }
}

/// Derive posture from the most suitable money metric in a subject's map.
///
/// Preference order: pre-buy cash (buying capacity), then post-buy cash, then
/// next-round pre-buy. The chosen metric key is recorded in the posture band.
pub fn derive_subject_posture(
    metrics: &BTreeMap<String, NumericEstimate>,
    side: Side,
    roster_scale: u32,
    prices: &PriceTable,
    policy: &PosturePolicy,
) -> PostureBand {
    for key in [
        METRIC_PRE_BUY_MONEY,
        METRIC_POST_BUY_MONEY,
        METRIC_NEXT_PRE_BUY_MONEY,
    ] {
        if let Some(metric) = metrics.get(key) {
            if metric.is_known() || metric.low.is_some() || metric.high.is_some() {
                return derive_posture_from_metric(
                    Some(metric),
                    Some(key),
                    side,
                    roster_scale,
                    prices,
                    policy,
                );
            }
        }
    }
    let metric_key = metrics
        .iter()
        .find(|(_, metric)| metric.is_known() || metric.low.is_some() || metric.high.is_some())
        .map(|(key, _)| key.as_str());
    derive_posture_from_metric(
        metric_key.and_then(|key| metrics.get(key)),
        metric_key,
        side,
        roster_scale,
        prices,
        policy,
    )
}

fn unknown_posture(
    policy: &PosturePolicy,
    metric_key: Option<&str>,
    mut assumptions: Vec<String>,
) -> PostureBand {
    assumptions.push("no usable numeric money band for posture derivation".to_string());
    let mut distribution = zero_distribution();
    distribution.insert(POSTURE_UNKNOWN.to_string(), 1.0);
    PostureBand {
        distribution,
        capability_distribution: BTreeMap::new(),
        dominant: PostureLabel::Unknown,
        confidence: 0.0,
        abstained: true,
        policy_version: policy.version.clone(),
        basis_metric: metric_key.map(str::to_string),
        assumptions,
    }
}

fn zero_distribution() -> BTreeMap<String, f64> {
    PostureLabel::all()
        .into_iter()
        .map(|label| (label.as_str().to_string(), 0.0))
        .collect()
}

fn normalize_distribution(distribution: &mut BTreeMap<String, f64>) {
    let total: f64 = distribution.values().map(|value| value.max(0.0)).sum();
    if total > 0.0 && total.is_finite() {
        for value in distribution.values_mut() {
            *value = value.max(0.0) / total;
        }
    } else {
        for (key, value) in distribution.iter_mut() {
            *value = if key == POSTURE_UNKNOWN { 1.0 } else { 0.0 };
        }
    }
}

fn select_dominant(distribution: &BTreeMap<String, f64>) -> (PostureLabel, f64) {
    let mut best = PostureLabel::Unknown;
    let mut best_prob = -1.0_f64;
    for label in PostureLabel::all() {
        let prob = distribution
            .get(label.as_str())
            .copied()
            .unwrap_or(0.0)
            .max(0.0);
        if prob > best_prob {
            best_prob = prob;
            best = label;
        }
    }
    (best, best_prob.clamp(0.0, 1.0))
}

fn overlap(low: f64, high: f64, range_low: f64, range_high: f64) -> f64 {
    let lo = low.max(range_low);
    let hi = high.min(range_high);
    (hi - lo).max(0.0)
}

/// Returns `(eco, force, half, full)` probability masses for a uniform band.
fn capability_probabilities(
    low: f64,
    high: f64,
    thresholds: CapabilityThresholds,
) -> (f64, f64, f64, f64) {
    if (high - low).abs() <= f64::EPSILON {
        let value = (low + high) / 2.0;
        if value >= thresholds.full {
            return (0.0, 0.0, 0.0, 1.0);
        }
        if value >= thresholds.half {
            return (0.0, 0.0, 1.0, 0.0);
        }
        if value >= thresholds.force {
            return (0.0, 1.0, 0.0, 0.0);
        }
        return (1.0, 0.0, 0.0, 0.0);
    }
    let eco = overlap(low, high, 0.0, thresholds.force);
    let force = overlap(low, high, thresholds.force, thresholds.half);
    let half = overlap(low, high, thresholds.half, thresholds.full);
    let full = overlap(low, high, thresholds.full, high.max(thresholds.full));
    let total = eco + force + half + full;
    if total <= 0.0 || !total.is_finite() {
        return (0.0, 0.0, 0.0, 0.0);
    }
    (
        (eco / total).clamp(0.0, 1.0),
        (force / total).clamp(0.0, 1.0),
        (half / total).clamp(0.0, 1.0),
        (full / total).clamp(0.0, 1.0),
    )
}

/// Derive a posture band directly from weighted joint-posterior samples.
///
/// Unlike [`derive_posture_from_metric`], which assumes a uniform interval,
/// this preserves the posterior shape: each sampled value contributes its
/// weight to the capability class implied by the versioned price-table
/// thresholds. The resulting posture label is still a provisional capability
/// policy, not evidence of purchase intent.
pub fn derive_posture_from_samples(
    samples: &[(f64, f64)],
    metric_key: Option<&str>,
    side: Side,
    roster_scale: u32,
    prices: &PriceTable,
    policy: &PosturePolicy,
) -> PostureBand {
    let mut assumptions = vec![
        "posture policy is a provisional deterministic capability baseline, not ground truth"
            .to_string(),
        "posture distribution derived from weighted joint-posterior samples".to_string(),
    ];
    if roster_scale > 1 {
        assumptions.push(format!(
            "team thresholds scaled by roster size {roster_scale} (standard roster assumption)"
        ));
    }
    let thresholds = CapabilityThresholds::from_prices(side, roster_scale, prices);
    let mut capability = BTreeMap::from([
        ("eco".to_string(), 0.0),
        ("force".to_string(), 0.0),
        ("half".to_string(), 0.0),
        ("full".to_string(), 0.0),
    ]);
    let mut total = 0.0;
    for (value, weight) in samples {
        if !value.is_finite() || !weight.is_finite() || *weight <= 0.0 {
            continue;
        }
        let value = value.max(0.0);
        let class = if value >= thresholds.full {
            "full"
        } else if value >= thresholds.half {
            "half"
        } else if value >= thresholds.force {
            "force"
        } else {
            "eco"
        };
        *capability.entry(class.to_string()).or_insert(0.0) += *weight;
        total += *weight;
    }
    if total <= 0.0 || !total.is_finite() {
        return unknown_posture(policy, metric_key, assumptions);
    }
    for value in capability.values_mut() {
        *value /= total;
    }
    let mut distribution = zero_distribution();
    distribution.insert(
        POSTURE_COULD_BUY.to_string(),
        (capability["full"] + capability["half"]).clamp(0.0, 1.0),
    );
    distribution.insert(
        POSTURE_HAS_TO_FORCE.to_string(),
        capability["force"].clamp(0.0, 1.0),
    );
    distribution.insert(
        POSTURE_CANNOT_BUY.to_string(),
        capability["eco"].clamp(0.0, 1.0),
    );
    distribution.insert(POSTURE_UNKNOWN.to_string(), 0.0);
    normalize_distribution(&mut distribution);
    let (dominant_label, confidence) = select_dominant(&distribution);
    let abstained = confidence < policy.abstain_threshold;
    let dominant = if abstained {
        PostureLabel::Unknown
    } else {
        dominant_label
    };
    PostureBand {
        distribution,
        capability_distribution: capability,
        dominant,
        confidence,
        abstained,
        policy_version: policy.version.clone(),
        basis_metric: metric_key.map(str::to_string),
        assumptions,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::economy_estimation::estimates::{EstimateBasis, NumericEstimate};
    use crate::core::provenance::{Confidence, Source};

    fn exact(value: f64) -> NumericEstimate {
        NumericEstimate::new(
            Some(value),
            Some(value),
            Some(value),
            Source::Inferred,
            Confidence::Medium,
            EstimateBasis::CalibratedPrior,
        )
    }

    fn band(low: f64, high: f64) -> NumericEstimate {
        NumericEstimate::new(
            Some((low + high) / 2.0),
            Some(low),
            Some(high),
            Source::Inferred,
            Confidence::Low,
            EstimateBasis::CalibratedPrior,
        )
    }

    #[test]
    fn exact_amounts_map_to_expected_posture_labels() {
        let prices = PriceTable::default();
        let thresholds = CapabilityThresholds::from_prices(Side::T, 1, &prices);
        let policy = PosturePolicy::default();

        let full = derive_posture_from_metric(
            Some(&exact(thresholds.full)),
            Some("preBuyMoney"),
            Side::T,
            1,
            &prices,
            &policy,
        );
        assert_eq!(full.dominant, PostureLabel::CouldBuy);
        assert!(!full.abstained);
        assert_eq!(
            full.distribution
                .get(POSTURE_COULD_BUY)
                .copied()
                .unwrap_or(0.0),
            1.0
        );

        let half = derive_posture_from_metric(
            Some(&exact(thresholds.half)),
            Some("preBuyMoney"),
            Side::T,
            1,
            &prices,
            &policy,
        );
        assert_eq!(half.dominant, PostureLabel::CouldBuy);

        let force = derive_posture_from_metric(
            Some(&exact(thresholds.force)),
            Some("preBuyMoney"),
            Side::T,
            1,
            &prices,
            &policy,
        );
        assert_eq!(force.dominant, PostureLabel::HasToForce);

        let eco = derive_posture_from_metric(
            Some(&exact((thresholds.force - 1.0).max(0.0))),
            Some("preBuyMoney"),
            Side::T,
            1,
            &prices,
            &policy,
        );
        assert_eq!(eco.dominant, PostureLabel::CannotBuy);
    }

    #[test]
    fn wide_band_mixes_posture_and_abstains_when_uncertain() {
        let prices = PriceTable::default();
        let thresholds = CapabilityThresholds::from_prices(Side::CT, 1, &prices);
        let policy = PosturePolicy::new("test-strict", 0.8);
        let mixed = derive_posture_from_metric(
            Some(&band(0.0, thresholds.full * 2.0)),
            Some("preBuyMoney"),
            Side::CT,
            1,
            &prices,
            &policy,
        );
        assert!(mixed.abstained);
        assert_eq!(mixed.dominant, PostureLabel::Unknown);
        assert!(mixed.confidence > 0.5 && mixed.confidence < 0.8);
        let sum: f64 = mixed.distribution.values().sum();
        assert!((sum - 1.0).abs() < 1e-9);
        let cap_sum: f64 = mixed.capability_distribution.values().sum();
        assert!((cap_sum - 1.0).abs() < 1e-9);
    }

    #[test]
    fn missing_metric_yields_unknown_posture() {
        let prices = PriceTable::default();
        let policy = PosturePolicy::default();
        let posture = derive_posture_from_metric(None, None, Side::T, 1, &prices, &policy);
        assert_eq!(posture.dominant, PostureLabel::Unknown);
        assert!(posture.abstained);
        assert_eq!(posture.confidence, 0.0);
        assert_eq!(
            posture
                .distribution
                .get(POSTURE_UNKNOWN)
                .copied()
                .unwrap_or(0.0),
            1.0
        );
    }

    #[test]
    fn team_scale_uses_roster_size_thresholds() {
        let prices = PriceTable::default();
        let thresholds = CapabilityThresholds::from_prices(Side::T, 5, &prices);
        let single = CapabilityThresholds::from_prices(Side::T, 1, &prices);
        assert!((thresholds.full - single.full * 5.0).abs() < 1e-9);
        assert!((thresholds.half - single.half * 5.0).abs() < 1e-9);
        assert!((thresholds.force - single.force * 5.0).abs() < 1e-9);
    }
}
