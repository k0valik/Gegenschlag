//! Versioned aggregate-only calibration policy for the unified estimator.
//!
//! The fixture stores only aggregate context weights and optional interval
//! band inflation factors. It never contains raw names/IDs/rows. The initial
//! policy is provisional: offline evaluation/refit is a separate validation
//! step, and existing expert/legacy calibration fixtures remain untouched.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::OnceLock;

/// Calibration fixture schema version.
pub const UNIFIED_BAND_CALIBRATION_SCHEMA: &str = "unified-band-calibration-v1";
/// Initial version label of the aggregate calibration policy.
pub const UNIFIED_BAND_CALIBRATION_VERSION: &str = "unified-band-calibration-2026.01.1";

/// Aggregate-only sample counts recorded with a calibration fixture.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CalibrationSampleCounts {
    /// Team numeric observations used in the calibration report.
    pub team_numeric_observations: u64,
    /// Player numeric observations used in the calibration report.
    pub player_numeric_observations: u64,
}

/// Versioned aggregate band/mixture calibration policy.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UnifiedBandCalibration {
    /// Fixture schema label.
    pub schema: String,
    /// Policy version label.
    pub version: String,
    /// Always true: fixture contains only aggregate values, no raw rows.
    pub aggregate_only: bool,
    /// Nominal interval coverage targeted by the band policy.
    pub nominal_coverage: f64,
    /// Deterministic hash of the calibration configuration/values.
    pub config_hash: String,
    /// Aggregate provenance note.
    pub provenance: String,
    /// Aggregate sample counts associated with the calibration.
    #[serde(default)]
    pub sample_counts: CalibrationSampleCounts,
    /// Band inflation factors keyed by evidence regime or `default`.
    /// Values are clamped to a bounded safety range when consumed.
    #[serde(default)]
    pub band_inflation: BTreeMap<String, f64>,
    /// Frozen context mixture weights used by the offline-evaluated policy.
    /// Keys: `base`, `manualActive`, `directObservation`, `noHistory`.
    #[serde(default)]
    pub mixture_weights: BTreeMap<String, BTreeMap<String, f64>>,
}

impl Default for UnifiedBandCalibration {
    fn default() -> Self {
        Self {
            schema: UNIFIED_BAND_CALIBRATION_SCHEMA.to_string(),
            version: UNIFIED_BAND_CALIBRATION_VERSION.to_string(),
            aggregate_only: true,
            nominal_coverage: 0.8,
            config_hash: String::new(),
            provenance:
                "initial provisional aggregate-only unified calibration; not universal ground truth"
                    .to_string(),
            sample_counts: CalibrationSampleCounts::default(),
            band_inflation: BTreeMap::from([("default".to_string(), 1.0)]),
            mixture_weights: BTreeMap::new(),
        }
    }
}

impl UnifiedBandCalibration {
    /// Parse the embedded aggregate fixture. If the fixture is missing or
    /// invalid (should not happen in a built release), return the neutral
    /// conservative default instead of panicking.
    pub fn builtin() -> &'static Self {
        static BUILTIN: OnceLock<UnifiedBandCalibration> = OnceLock::new();
        BUILTIN.get_or_init(|| {
            serde_json::from_str(include_str!(
                "../../../../fixtures/economy-foundation/unified-band-calibration-2026.01.json"
            ))
            .ok()
            .filter(|calibration: &UnifiedBandCalibration| {
                calibration.schema == UNIFIED_BAND_CALIBRATION_SCHEMA
                    && calibration.aggregate_only
                    && calibration.version == UNIFIED_BAND_CALIBRATION_VERSION
            })
            .unwrap_or_else(Self::neutral)
        })
    }

    /// Neutral no-op calibration (inflation 1.0).
    pub fn neutral() -> Self {
        Self::default()
    }

    /// Bounded inflation factor for one evidence regime (falls back to
    /// `default`/1.0). The clamp prevents runaway band widening/narrowing.
    pub fn band_inflation_for(&self, regime: &str) -> f64 {
        let value = self
            .band_inflation
            .get(regime.trim().to_ascii_lowercase().as_str())
            .or_else(|| self.band_inflation.get("default"))
            .copied()
            .filter(|value| value.is_finite())
            .unwrap_or(1.0);
        value.clamp(0.75, 2.5)
    }

    /// Mixture base weights from the fixture, falling back to the provided
    /// built-in defaults when absent/invalid.
    pub fn mixture_weights_or(
        &self,
        key: &str,
        fallback: &BTreeMap<String, f64>,
    ) -> BTreeMap<String, f64> {
        let candidate = self
            .mixture_weights
            .get(key)
            .filter(|weights| {
                !weights.is_empty()
                    && weights
                        .values()
                        .all(|value| value.is_finite() && *value > 0.0)
            })
            .cloned();
        candidate.unwrap_or_else(|| fallback.clone())
    }

    /// Deterministic FNV-1a hash used for aggregate config fingerprints.
    pub fn config_hash(parts: &[String]) -> String {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for part in parts {
            for byte in part.as_bytes() {
                hash ^= u64::from(*byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
            hash ^= 0xff;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        format!("{hash:016x}")
    }
}
