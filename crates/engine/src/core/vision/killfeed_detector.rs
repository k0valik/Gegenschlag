//! Pure Rust Stage 1A killfeed prepass detector (`killfeed-detector-v1`).
//!
//! Deterministic, OCR-free, IO-free port of the detection core from the
//! offline Python prototype `crates/engine/scripts/vision/killfeed_detector.py`:
//!
//! * RGB8/Gray8 ROI preprocessing: integer BT.601 luma/saturation, high-pass
//!   bright glyph mask, horizontal run filter, isolated full-width edge-row
//!   removal and per-row glyph density;
//! * fixed slot-lattice geometry at the 409x184 reference ROI, scaled to the
//!   caller's ROI size, with local vertical glyph-profile band snapping;
//! * the Python feature set (`glyph,gcol,gwhite,xcov,span,gright,gcontrast,
//!   med,delta,mad,satmed,rbd,rbrgb,etm,etf,ebm,ebf,marginRatio`) and exact
//!   `plate_path` / `localized` / `faint` presence scoring with conservative
//!   gates and quality labels;
//! * right-anchored row bounds, 32x6 bright-glyph occupancy signatures,
//!   SHA-1 `kf-sig-v2:` fingerprints, contiguous slot-block selection and
//!   overlap>6 deduplication;
//! * ROI-local rectangles plus optional source-frame mapping with a caller
//!   supplied ROI origin;
//! * pure row-set change scoring (`clamp((hamming-0.13)/0.20,0,1)`) and
//!   previous-frame / activity-anchor / previous-representative trigger and
//!   OCR-candidate rules.
//!
//! This is an optimization/gate stage: high recall, conservative misses,
//! unknown/faded rows preserved with low confidence rather than forced. There
//! is no OCR, no icon matching, no image decoder, no network and no filesystem
//! access here; callers supply validated raw pixels. The only crate
//! dependency used by the core is `serde` (SHA-1 is implemented locally so the
//! module does not need an extra crate).
//!
//! Python-reference nuances intentionally mirrored:
//! * Python `round(x)` / `int(round(x))` ties-to-even for geometry;
//! * `statistics.median` (average of the two middle values for even counts)
//!   for MAD/flank/boundary medians, while `ins_l[len//2]` and
//!   `satmed`/`b[len//2]` use the upper median;
//! * `round3` follows the existing killfeed core's `(x*1000)` ties-even
//!   rounding (matches Python on the local corpus; documented as diagnostic);
//! * only slot/row features emitted by Python `detect_frame_image` are
//!   serialized (`satmed` is computed internally to mirror the reference);
//! * degenerate tiny images where the Python prototype would index out of
//!   bounds are handled without panicking (documented Rust robustness
//!   divergence; not part of the calibrated 409x184 ROI contract).

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;

/// Schema version emitted by this module and its CLI envelope.
pub const SCHEMA_VERSION: u32 = 1;
/// Algorithm version identifier matching the Python prototype.
pub const ALGO_VERSION: &str = "killfeed-detector-v1";
/// Tool/source identifier matching the Python prototype.
pub const TOOL_NAME: &str = "crates/engine/src/core/vision/killfeed_detector.rs";

/// Reference ROI size used by the slot-lattice priors.
pub const REF_ROI_W: f64 = 409.0;
/// Reference ROI height used by the slot-lattice priors.
pub const REF_ROI_H: f64 = 184.0;
/// Reference first row top y at 1280x720.
pub const REF_FIRST_Y: f64 = 13.0;
/// Reference row height in ROI pixels.
pub const REF_ROW_H: f64 = 22.0;
/// Reference vertical row pitch (row height + 2 px gap).
pub const REF_ROW_PITCH: f64 = 24.0;
/// Maximum candidate row slots.
pub const MAX_SLOTS: i32 = 6;

/// Default presence-score threshold (conservative prepass gate).
pub const DEFAULT_PRESENCE_THRESHOLD: f64 = 0.35;
/// Default change-score threshold.
pub const DEFAULT_CHANGE_THRESHOLD: f64 = 0.25;

/// Signature grid columns.
pub const SIG_COLS: usize = 32;
/// Signature grid rows.
pub const SIG_ROWS: usize = 6;

/// Errors returned by the pure killfeed prepass detector.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DetectorError {
    /// Invalid pixel buffer dimensions/length/format.
    InvalidImage(String),
    /// Invalid detector configuration.
    InvalidConfig(String),
}

impl fmt::Display for DetectorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidImage(m) => write!(f, "invalid killfeed detector image: {m}"),
            Self::InvalidConfig(m) => write!(f, "invalid killfeed detector config: {m}"),
        }
    }
}

impl std::error::Error for DetectorError {}

/// Pixel format of the caller-supplied killfeed ROI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DetectorPixelFormat {
    /// 8-bit RGB, three bytes per pixel (row-major).
    #[serde(rename = "rgb8")]
    Rgb8,
    /// 8-bit grayscale, one byte per pixel (row-major; replicated to RGB).
    #[serde(rename = "gray8")]
    Gray8,
}

impl DetectorPixelFormat {
    /// Bytes per pixel.
    pub const fn channels(self) -> usize {
        match self {
            Self::Rgb8 => 3,
            Self::Gray8 => 1,
        }
    }
}

/// Validated raw killfeed ROI image.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectorImage {
    /// Width in pixels (must be > 0).
    pub width: u32,
    /// Height in pixels (must be > 0).
    pub height: u32,
    /// Pixel layout.
    pub format: DetectorPixelFormat,
    /// Row-major pixel bytes (`width * height * channels`).
    pub pixels: Vec<u8>,
}

impl DetectorImage {
    /// Construct and validate a raw image.
    pub fn new(
        width: u32,
        height: u32,
        format: DetectorPixelFormat,
        pixels: Vec<u8>,
    ) -> Result<Self, DetectorError> {
        let image = Self {
            width,
            height,
            format,
            pixels,
        };
        image.validate()?;
        Ok(image)
    }

    /// Construct and validate an RGB8 image.
    pub fn rgb(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self, DetectorError> {
        Self::new(width, height, DetectorPixelFormat::Rgb8, pixels)
    }

    /// Construct and validate a Gray8 image.
    pub fn gray(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self, DetectorError> {
        Self::new(width, height, DetectorPixelFormat::Gray8, pixels)
    }

    /// Validate non-zero dimensions and exact pixel byte count.
    pub fn validate(&self) -> Result<(), DetectorError> {
        if self.width == 0 || self.height == 0 {
            return Err(DetectorError::InvalidImage(format!(
                "dimensions {}x{} must be non-zero",
                self.width, self.height
            )));
        }
        let expected = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|n| n.checked_mul(self.format.channels()))
            .ok_or_else(|| DetectorError::InvalidImage("dimension overflow".to_string()))?;
        if self.pixels.len() != expected {
            return Err(DetectorError::InvalidImage(format!(
                "dimensions {}x{} ({:?}) require {expected} bytes, got {}",
                self.width,
                self.height,
                self.format,
                self.pixels.len()
            )));
        }
        Ok(())
    }
}

/// Detector configuration (defaults match the Python prototype).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectorConfig {
    /// Presence score threshold (default 0.35; false alarms cheaper than misses).
    pub presence_threshold: f64,
    /// Change score threshold (default 0.25).
    pub change_threshold: f64,
}

impl Default for DetectorConfig {
    fn default() -> Self {
        Self {
            presence_threshold: DEFAULT_PRESENCE_THRESHOLD,
            change_threshold: DEFAULT_CHANGE_THRESHOLD,
        }
    }
}

impl DetectorConfig {
    /// Validate finite thresholds in 0..=1.
    pub fn validate(&self) -> Result<(), DetectorError> {
        for (name, value) in [
            ("presence_threshold", self.presence_threshold),
            ("change_threshold", self.change_threshold),
        ] {
            if !value.is_finite() || !(0.0..=1.0).contains(&value) {
                return Err(DetectorError::InvalidConfig(format!(
                    "{name} must be finite and within 0..=1"
                )));
            }
        }
        Ok(())
    }
}

/// Axis-aligned pixel rectangle (ROI-local or source-frame coordinates).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectorRect {
    /// Left pixel.
    pub x: i32,
    /// Top pixel.
    pub y: i32,
    /// Width in pixels.
    pub w: i32,
    /// Height in pixels.
    pub h: i32,
}

impl DetectorRect {
    /// Construct a rectangle.
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    /// Map an ROI-local rectangle into source-frame coordinates.
    pub const fn to_source(self, origin_x: i32, origin_y: i32) -> Self {
        Self {
            x: self.x + origin_x,
            y: self.y + origin_y,
            w: self.w,
            h: self.h,
        }
    }
}

/// Map a row's ROI-local rectangle to source coordinates (Python
/// `round_rect_source`).
pub fn round_rect_source(rect_local: DetectorRect, roi_origin: (i32, i32)) -> DetectorRect {
    rect_local.to_source(roi_origin.0, roi_origin.1)
}

/// Compact feature diagnostics emitted in `slotScores`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotScoreFeatures {
    /// Filtered glyph pixel fraction.
    pub glyph: f64,
    /// Colored/very bright glyph pixel fraction.
    pub gcol: f64,
    /// Horizontal column coverage in `[0.30W..0.978W]`.
    pub xcov: f64,
    /// 5th..95th percentile glyph-column span.
    pub span: f64,
    /// Right-anchored (`x >= 0.72W`) glyph fraction.
    pub gright: f64,
    /// Glyph density contrast vs bands above/below.
    pub gcontrast: f64,
    /// Vertical flank luminance minus band median.
    pub delta: f64,
    /// Median absolute deviation of anchor-strip luma.
    pub mad: f64,
    /// Signed right-boundary luminance contrast.
    pub rbd: f64,
    /// Combined top/bottom horizontal edge strength.
    pub edge_both: f64,
    /// Outer-margin vs core glyph ratio.
    pub margin_ratio: f64,
}

/// Row feature diagnostics (superset of `slotScores.features`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RowFeatures {
    /// Filtered glyph pixel fraction.
    pub glyph: f64,
    /// Colored/very bright glyph pixel fraction.
    pub gcol: f64,
    /// White (`l>175,s<60`) glyph fraction.
    pub gwhite: f64,
    /// Horizontal column coverage.
    pub xcov: f64,
    /// Glyph-column span.
    pub span: f64,
    /// Right-anchored glyph fraction.
    pub gright: f64,
    /// Glyph density contrast.
    pub gcontrast: f64,
    /// Vertical flank contrast.
    pub delta: f64,
    /// Anchor-strip MAD.
    pub mad: f64,
    /// Right-boundary luminance contrast.
    pub rbd: f64,
    /// Right-boundary RGB contrast.
    pub rbrgb: f64,
    /// Combined top/bottom edge strength.
    pub edge_both: f64,
    /// Margin/core glyph ratio.
    pub margin_ratio: f64,
}

/// One candidate slot band with score and features.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotScore {
    /// Slot index 0..5.
    pub slot: u32,
    /// Snapped band top y (ROI-local).
    pub y0: i32,
    /// Band bottom y (ROI-local, exclusive).
    pub y1: i32,
    /// Presence score rounded to 3 decimals.
    pub score: f64,
    /// Compact feature diagnostics.
    pub features: SlotScoreFeatures,
}

/// One detected killfeed row band.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedRow {
    /// Row id after contiguous-block/overlap filtering.
    pub row_id: u32,
    /// Slot index 0..5.
    pub slot: u32,
    /// Snapped band top offset relative to nominal slot y0.
    pub y_offset: i32,
    /// ROI-local row rectangle.
    pub rect_local: DetectorRect,
    /// Optional source-frame rectangle (filled by CLI/caller with ROI origin).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rect_source: Option<DetectorRect>,
    /// Row presence score rounded to 3 decimals.
    pub score: f64,
    /// Quality label (`high`/`medium`/`low`).
    pub quality: String,
    /// Confidence (same value as score in the Python prototype).
    pub confidence: f64,
    /// Fingerprint `sha1("kf-sig-v2:" + signature)[:20]`.
    pub fingerprint: String,
    /// Row feature diagnostics.
    pub features: RowFeatures,
}

/// Per-frame Stage 1A detection result (matches Python `detect_frame_image`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KillfeedFrameDetection {
    /// ROI width.
    pub width: u32,
    /// ROI height.
    pub height: u32,
    /// Whether any row passed the conservative presence gates.
    pub presence: bool,
    /// Presence score (max row score or best slot score when absent).
    pub presence_score: f64,
    /// Presence confidence (1 - best slot score clamped when absent).
    pub presence_confidence: f64,
    /// Presence confidence label (`high`/`medium`/`low`).
    pub presence_level: String,
    /// Accepted rows sorted top-to-bottom.
    pub rows: Vec<DetectedRow>,
    /// All candidate slot scores.
    pub slot_scores: Vec<SlotScore>,
    /// Row signatures aligned with `rows`.
    pub row_signatures: Vec<Vec<u8>>,
}

/// Fill optional source rectangles on detected rows from an ROI origin.
pub fn attach_roi_origin(detection: &mut KillfeedFrameDetection, roi_origin: (i32, i32)) {
    for row in &mut detection.rows {
        row.rect_source = Some(row.rect_local.to_source(roi_origin.0, roi_origin.1));
    }
}

/// Row-set comparison result (raw, unrounded values; matches Python tuple).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RowSetComparison {
    /// Normalized change score 0..=1.
    pub change: f64,
    /// Raw max cell Hamming fraction.
    pub max_hamming: f64,
}

/// Change field against a previous frame/anchor/representative (rounded3).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeField {
    /// Rounded change score (`None` when no target exists).
    pub change: Option<f64>,
    /// Rounded raw max-Hamming value.
    pub raw: Option<f64>,
    /// Whether the unrounded change met the change threshold.
    pub changed: bool,
}

/// Trigger flags derived from presence and change fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerFlags {
    /// Previous-frame OR activity-anchor change triggered.
    pub change_detected: bool,
    /// Presence trigger.
    pub trigger_presence: bool,
    /// Change trigger.
    pub trigger_change: bool,
    /// OCR candidate decision (representative vs non-representative rules).
    pub ocr_candidate: bool,
}

/// Inputs for [`evaluate_temporal_frame`].
#[derive(Clone, Debug)]
pub struct TemporalFrameInput<'a> {
    /// Current frame presence boolean.
    pub presence: bool,
    /// Whether the current frame is its group's representative.
    pub is_representative: bool,
    /// Whether a previous representative exists in the session.
    pub has_previous_representative: bool,
    /// Current frame's row signatures.
    pub current_signatures: &'a [Vec<u8>],
    /// Previous frame's row signatures (None for the first frame in a session).
    pub previous_frame_signatures: Option<&'a [Vec<u8>]>,
    /// Group representative anchor signatures. `None` means the frame is the
    /// anchor itself or the anchor is unavailable (Python emits 0.0/0.0/false).
    pub group_anchor_signatures: Option<&'a [Vec<u8>]>,
    /// Previous representative's row signatures in the session.
    pub previous_representative_signatures: Option<&'a [Vec<u8>]>,
}

/// Complete temporal change/trigger evaluation for one frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemporalFrameEvaluation {
    /// Change vs previous frame in session.
    pub change_previous_frame: ChangeField,
    /// Change vs group activity-anchor representative.
    pub change_group_anchor: ChangeField,
    /// Change vs previous representative in session.
    pub change_previous_representative: ChangeField,
    /// Derived triggers/OCR-candidate flags.
    pub flags: TriggerFlags,
}

/// Candidate slot band prior.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotBand {
    /// Slot index.
    pub slot: u32,
    /// Nominal top y.
    pub y0: i32,
    /// Nominal bottom y.
    pub y1: i32,
}

/// Return nominal vertical row-slot bands scaled to the crop size.
pub fn slot_geometry(width: u32, height: u32) -> Vec<SlotBand> {
    let _ = width;
    let sy = height as f64 / REF_ROI_H;
    let row_h = (REF_ROW_H * sy).round_ties_even().max(6.0) as i32;
    let pitch = (REF_ROW_PITCH * sy)
        .round_ties_even()
        .max((row_h + 1) as f64) as i32;
    let first_y = (REF_FIRST_Y * sy).round_ties_even().max(1.0) as i32;
    let mut slots = Vec::new();
    for k in 0..MAX_SLOTS {
        let y0 = first_y + k * pitch;
        let y1 = y0 + row_h;
        if y1 >= height as i32 - 1 {
            break;
        }
        slots.push(SlotBand {
            slot: k as u32,
            y0,
            y1,
        });
    }
    slots
}

fn clamp_f64(value: f64, low: f64, high: f64) -> f64 {
    if value < low {
        low
    } else if value > high {
        high
    } else {
        value
    }
}

fn ramp(value: f64, low: f64, high: f64) -> f64 {
    if high <= low {
        if value >= high {
            1.0
        } else {
            0.0
        }
    } else {
        clamp_f64((value - low) / (high - low), 0.0, 1.0)
    }
}

fn round3(value: f64) -> f64 {
    // Python `round(float, 3)` performs correctly-rounded decimal rounding of
    // the exact binary value (ties-to-even), which differs from
    // `(value * 1000).round() / 1000` on decimal half boundaries such as
    // 0.3925/0.6125. Rust's fixed-precision formatter uses the same
    // correctly-rounded decimal conversion, so round-trip through 3 decimals.
    if !value.is_finite() {
        return value;
    }
    format!("{value:.3}").parse::<f64>().unwrap_or(value)
}

fn py_round_i32(value: f64) -> i32 {
    value.round_ties_even() as i32
}

fn median_f64(values: &mut [f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = values.len();
    if n % 2 == 1 {
        values[n / 2]
    } else {
        (values[n / 2 - 1] + values[n / 2]) * 0.5
    }
}

fn median_i32_as_f64(values: &mut [i32]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_unstable();
    let n = values.len();
    if n % 2 == 1 {
        values[n / 2] as f64
    } else {
        (values[n / 2 - 1] + values[n / 2]) as f64 * 0.5
    }
}

fn sum_f64_slice(values: &[f64], start: i32, end: i32) -> f64 {
    let len = values.len() as i32;
    let s = start.max(0).min(len);
    let e = end.max(0).min(len);
    if s >= e {
        return 0.0;
    }
    let mut total = 0.0;
    for v in &values[s as usize..e as usize] {
        total += *v;
    }
    total
}

fn sum_i32_slice(values: &[i32], start: i32, end: i32) -> i32 {
    let len = values.len() as i32;
    let s = start.max(0).min(len);
    let e = end.max(0).min(len);
    if s >= e {
        return 0;
    }
    values[s as usize..e as usize].iter().sum()
}

struct PreprocessedFrame {
    width: usize,
    height: usize,
    rgb: Vec<[u8; 3]>,
    luma: Vec<i32>,
    sat: Vec<i32>,
    glyph: Vec<u8>,
    row_density: Vec<f64>,
}

impl PreprocessedFrame {
    fn from_image(image: &DetectorImage) -> Self {
        let w = image.width as usize;
        let h = image.height as usize;
        let total = w * h;
        let mut rgb = Vec::with_capacity(total);
        let mut luma = Vec::with_capacity(total);
        let mut sat = Vec::with_capacity(total);
        match image.format {
            DetectorPixelFormat::Rgb8 => {
                for chunk in image.pixels.chunks_exact(3) {
                    let (r, g, b) = (chunk[0], chunk[1], chunk[2]);
                    rgb.push([r, g, b]);
                    luma.push(((r as i64 * 299 + g as i64 * 587 + b as i64 * 114) / 1000) as i32);
                    let mx = r.max(g).max(b);
                    let mn = r.min(g).min(b);
                    sat.push((mx - mn) as i32);
                }
            }
            DetectorPixelFormat::Gray8 => {
                for &p in &image.pixels {
                    rgb.push([p, p, p]);
                    luma.push(p as i32);
                    sat.push(0);
                }
            }
        }

        // High-pass bright glyph mask.
        let mut raw = vec![0u8; total];
        if w >= 5 && h >= 5 {
            for y in 2..h - 2 {
                let base = y * w;
                let up = (y - 2) * w;
                let down = (y + 2) * w;
                for x in 2..w - 2 {
                    let l = luma[base + x];
                    if l < 85 {
                        continue;
                    }
                    let n =
                        (luma[base + x - 2] + luma[base + x + 2] + luma[up + x] + luma[down + x])
                            as f64
                            * 0.25;
                    if (l as f64) - n >= 30.0 {
                        raw[base + x] = 1;
                    }
                }
            }
        }
        let mut glyph = vec![0u8; total];
        let max_run = 12.max(py_round_i32(0.18 * w as f64)) as usize;
        if w >= 4 && h >= 4 {
            for y in 2..h - 2 {
                let base = y * w;
                let mut x = 2usize;
                while x < w - 2 {
                    if raw[base + x] != 0 {
                        let start = x;
                        x += 1;
                        while x < w - 2 && raw[base + x] != 0 {
                            x += 1;
                        }
                        if x - start <= max_run {
                            glyph[base + start..base + x]
                                .copy_from_slice(&raw[base + start..base + x]);
                        }
                    } else {
                        x += 1;
                    }
                }
            }
        }

        // Remove isolated full-width horizontal edge rows.
        let mut line_counts = vec![0i32; h];
        if w >= 4 && h >= 4 {
            for y in 2..h - 2 {
                let base = y * w;
                line_counts[y] = glyph[base + 2..base + w - 2]
                    .iter()
                    .map(|&v| v as i32)
                    .sum();
            }
            let line_threshold = 24.max(py_round_i32(0.15 * (w as i32 - 4) as f64)) as i32;
            for y in 2..h - 2 {
                let c = line_counts[y];
                if c < line_threshold {
                    continue;
                }
                let mut neigh = 0i32;
                for yy in [y as i32 - 2, y as i32 - 1, y as i32 + 1, y as i32 + 2] {
                    if yy >= 2 && yy < (h as i32 - 2) {
                        neigh += line_counts[yy as usize];
                    }
                }
                if (neigh as f64) < 0.4 * (c as f64) {
                    for x in 0..w {
                        glyph[y * w + x] = 0;
                    }
                }
            }
        }

        // Row glyph density over the right-ish scoring window.
        let x0 = py_round_i32(0.30 * w as f64).max(0) as i32;
        let x1 = py_round_i32(0.978 * w as f64).max(0) as i32;
        let span = (x1 - x0).max(1) as f64;
        let rstart = x0.max(2) as usize;
        let rend = (x1.min(w as i32 - 2)).max(0) as usize;
        let mut row_density = vec![0.0; h];
        for y in 0..h {
            let base = y * w;
            let mut cnt = 0usize;
            if rstart < rend && rend <= w {
                for x in rstart..rend {
                    cnt += glyph[base + x] as usize;
                }
            }
            row_density[y] = cnt as f64 / span;
        }

        Self {
            width: w,
            height: h,
            rgb,
            luma,
            sat,
            glyph,
            row_density,
        }
    }

    fn choose_band_top(&self, nominal_y0: i32, row_h: i32) -> i32 {
        let h = self.height as i32;
        let dens = &self.row_density;
        let core0 = 3.max(py_round_i32(row_h as f64 * 0.18));
        let core1 = row_h - core0;
        let best_t = nominal_y0.clamp(1, 1.max(h - row_h - 1));
        let mut best = best_t;
        let mut best_score = -1e9;
        for t in (nominal_y0 - 4)..(nominal_y0 + 3) {
            if t < 1 || t + row_h >= h - 1 {
                continue;
            }
            let inside = sum_f64_slice(dens, t + core0, t + core1);
            let margin = sum_f64_slice(dens, t + 1, t + core0)
                + sum_f64_slice(dens, t + core1, t + row_h - 1);
            let score = inside - 0.8 * margin - 0.001 * (t - nominal_y0).abs() as f64;
            if score > best_score {
                best_score = score;
                best = t;
            }
        }
        best
    }

    fn boundary_edges(&self, yt: i32, yb: i32) -> (f64, f64, f64, f64) {
        let w = self.width;
        let h = self.height as i32;
        let x0 = py_round_i32(0.42 * w as f64).max(0) as usize;
        let x1 = py_round_i32(0.98 * w as f64).max(0) as usize;
        let edge = |y: i32| -> (f64, f64) {
            if y <= 0 || y >= h {
                return (0.0, 0.0);
            }
            let row_base = y as usize * w;
            let prev_base = (y as usize - 1) * w;
            let end = x1.min(w);
            let mut vals: Vec<i32> = Vec::new();
            if x0 < end {
                for x in x0..end {
                    vals.push((self.luma[row_base + x] - self.luma[prev_base + x]).abs());
                }
            }
            if vals.is_empty() {
                return (0.0, 0.0);
            }
            vals.sort_unstable();
            let med = vals[vals.len() / 2] as f64;
            let frac = vals.iter().filter(|&&v| v > 12).count() as f64 / vals.len() as f64;
            (med, frac)
        };
        let (etm, etf) = edge(yt);
        let (ebm, ebf) = edge(yb);
        (etm, etf, ebm, ebf)
    }

    fn glyph_density_in_rows(&self, y0: i32, y1: i32, x_start: i32, x_end: i32) -> f64 {
        let w = self.width;
        let h = self.height as i32;
        let y0 = y0.max(2);
        let y1 = y1.min(h - 3);
        if y1 <= y0 {
            return 0.0;
        }
        let xs = x_start.max(2).min(w as i32) as usize;
        let xe = x_end.min(w as i32 - 2).max(0) as usize;
        let mut glyph = 0usize;
        let mut tot = 0usize;
        if xs < xe {
            for y in y0..y1 {
                let base = y as usize * w;
                for x in xs..xe {
                    if self.luma[base + x] >= 85 {
                        tot += 1;
                        if self.glyph[base + x] != 0 {
                            glyph += 1;
                        }
                    }
                }
            }
        }
        if tot == 0 {
            0.0
        } else {
            glyph as f64 / tot as f64
        }
    }

    fn slot_features(&self, yt: i32, yb: i32) -> (Features, FeatureMeta) {
        let w = self.width;
        let h = self.height as i32;
        let luma = &self.luma;
        let sat = &self.sat;
        let rgb = &self.rgb;
        let mask = &self.glyph;
        let x_start = py_round_i32(0.30 * w as f64).max(0);
        let x_end = py_round_i32(0.978 * w as f64).max(0);
        let x_right_anchor = py_round_i32(0.72 * w as f64).max(0);

        let mut glyph = 0i32;
        let mut gcol = 0i32;
        let mut gwhite = 0i32;
        let mut gright = 0i32;
        let mut tot = 0i32;
        let mut gcols: BTreeSet<i32> = BTreeSet::new();
        let row_h = (yb - yt).max(1) as usize;
        let mut row_glyph_counts = vec![0i32; row_h];
        let y_begin = (yt + 1).max(2);
        let y_end = (yb - 1).min(h - 3);
        let wx0 = x_start.max(2);
        let wx1 = x_end.min(w as i32 - 2);
        if wx0 < wx1 {
            for y in y_begin..y_end {
                let base = y as usize * w;
                let mut row_count = 0i32;
                for x in wx0..wx1 {
                    let xi = x as usize;
                    let l = luma[base + xi];
                    if l < 85 {
                        continue;
                    }
                    if mask[base + xi] != 0 {
                        glyph += 1;
                        row_count += 1;
                        let s = sat[base + xi];
                        if s > 45 || l > 175 {
                            gcol += 1;
                        }
                        if l > 175 && s < 60 {
                            gwhite += 1;
                        }
                        if x >= x_right_anchor {
                            gright += 1;
                        }
                        gcols.insert(x);
                    }
                    tot += 1;
                }
                let idx = (y - yt) as usize;
                if idx < row_glyph_counts.len() {
                    row_glyph_counts[idx] = row_count;
                }
            }
        }
        let area = tot.max(1) as f64;
        let glyph_f = glyph as f64 / area;
        let gcol_f = gcol as f64 / area;
        let gwhite_f = gwhite as f64 / area;
        let gright_f = gright as f64 / glyph.max(1) as f64;
        let xcov = gcols.len() as f64 / (x_end - x_start).max(1) as f64;
        let mut span = 0.0;
        if !gcols.is_empty() {
            let cols: Vec<i32> = gcols.iter().copied().collect();
            let i95 = (cols.len() as f64 * 0.95) as usize;
            let i05 = (cols.len() as f64 * 0.05) as usize;
            span = (cols[i95.min(cols.len() - 1)] - cols[i05.min(cols.len() - 1)]) as f64
                / (x_end - x_start).max(1) as f64;
        }
        let core0 = 2.max(py_round_i32(row_h as f64 * 0.18));
        let core1 = row_h as i32 - core0;
        let core_cnt = sum_i32_slice(&row_glyph_counts, core0, core1);
        let margin_cnt = sum_i32_slice(&row_glyph_counts, 1, core0)
            + sum_i32_slice(&row_glyph_counts, core1, row_h as i32 - 1);
        let margin_ratio = if core_cnt > 0 {
            margin_cnt as f64 / core_cnt as f64
        } else {
            9.0
        };

        // Right anchor strip: plate background stats + vertical flank contrast.
        let ax0 = py_round_i32(0.87 * w as f64).max(0);
        let ax1 = py_round_i32(0.982 * w as f64).max(0);
        let ay0 = yt.max(0).min(h);
        let ay1 = yb.min(h).max(0);
        let ax_end = ax1.min(w as i32).max(0);
        let mut ins_l: Vec<i32> = Vec::new();
        let mut ins_s: Vec<i32> = Vec::new();
        if ax0 < ax_end && ay0 < ay1 {
            for y in ay0..ay1 {
                let base = y as usize * w;
                for x in ax0..ax_end {
                    ins_l.push(luma[base + x as usize]);
                    ins_s.push(sat[base + x as usize]);
                }
            }
        }
        let mut ins_l_sorted = ins_l.clone();
        ins_l_sorted.sort_unstable();
        let mut ins_s_sorted = ins_s.clone();
        ins_s_sorted.sort_unstable();
        let med = if ins_l_sorted.is_empty() {
            0.0
        } else {
            ins_l_sorted[ins_l_sorted.len() / 2] as f64
        };
        let mut mad_values: Vec<f64> = ins_l.iter().map(|&v| (v as f64 - med).abs()).collect();
        let mad = if ins_l.is_empty() {
            0.0
        } else {
            median_f64(&mut mad_values)
        };
        let satmed = if ins_s_sorted.is_empty() {
            0.0
        } else {
            ins_s_sorted[ins_s_sorted.len() / 2] as f64
        };

        let mut flank_rows: Vec<i32> = Vec::new();
        let yt_a = (yt - 5).max(0);
        let yt_b = (yt - 1).max(0);
        if yt_b > yt_a {
            for y in yt_a..yt_b {
                flank_rows.push(y);
            }
        }
        let yb_a = (yb + 1).min(h);
        let yb_b = (yb + 5).min(h);
        if yb_b > yb_a {
            for y in yb_a..yb_b {
                flank_rows.push(y);
            }
        }
        let mut fl_l: Vec<i32> = Vec::new();
        if ax0 < ax_end {
            for y in flank_rows {
                let base = y as usize * w;
                for x in ax0..ax_end {
                    fl_l.push(luma[base + x as usize]);
                }
            }
        }
        let ref_l = if fl_l.is_empty() {
            med
        } else {
            let mut fl_sorted = fl_l;
            fl_sorted.sort_unstable();
            median_i32_as_f64(&mut fl_sorted)
        };
        let delta = ref_l - med;

        // Signed luminance + RGB contrast across the plate's right boundary.
        let r_in0 = py_round_i32(0.955 * w as f64).max(0);
        let r_in1 = py_round_i32(0.981 * w as f64).max(0);
        let r_out0 = py_round_i32(0.988 * w as f64).max(0);
        let mut rb_l: Vec<f64> = Vec::new();
        let mut rb_rgb: Vec<f64> = Vec::new();
        for y in ay0..ay1 {
            let base = y as usize * w;
            let a_start = r_in0.min(w as i32).max(0) as usize;
            let a_end = r_in1.min(w as i32).max(0) as usize;
            let b_start = r_out0.min(w as i32).max(0) as usize;
            let mut a: Vec<i32> = Vec::new();
            if a_start < a_end && a_end <= w {
                for x in a_start..a_end {
                    a.push(luma[base + x]);
                }
                a.sort_unstable();
            }
            let mut b: Vec<i32> = Vec::new();
            if b_start < w {
                for x in b_start..w {
                    b.push(luma[base + x]);
                }
                b.sort_unstable();
            }
            if !a.is_empty() && !b.is_empty() {
                rb_l.push((b[b.len() / 2] - a[a.len() / 2]) as f64);
            }
            let xin = r_in0;
            let xout = (r_out0 + 1).min(w as i32 - 1);
            if xin >= 0 && xin < w as i32 && xout >= 0 && xout < w as i32 {
                let p = rgb[base + xin as usize];
                let q = rgb[base + xout as usize];
                let dr = (p[0] as f64) - (q[0] as f64);
                let dg = (p[1] as f64) - (q[1] as f64);
                let db = (p[2] as f64) - (q[2] as f64);
                rb_rgb.push((dr * dr + dg * dg + db * db).sqrt());
            }
        }
        let rbd = if rb_l.is_empty() {
            0.0
        } else {
            median_f64(&mut rb_l)
        };
        let rbrgb = if rb_rgb.is_empty() {
            0.0
        } else {
            median_f64(&mut rb_rgb)
        };

        let (etm, etf, ebm, ebf) = self.boundary_edges(yt, yb);

        let gh = self.glyph_density_in_rows(yt - 20, yt - 4, x_start, x_end);
        let gh2 = self.glyph_density_in_rows(yb + 4, yb + 20, x_start, x_end);
        let gcontrast = glyph_f - gh.max(gh2);

        let features = Features {
            glyph: glyph_f,
            gcol: gcol_f,
            gwhite: gwhite_f,
            xcov,
            span,
            gright: gright_f,
            gcontrast,
            med,
            delta,
            mad,
            satmed,
            rbd,
            rbrgb,
            etm,
            etf,
            ebm,
            ebf,
            margin_ratio,
        };
        let meta = FeatureMeta {
            yt,
            yb,
            glyph_columns: gcols.into_iter().collect(),
        };
        (features, meta)
    }

    fn compute_row_bounds(&self, yt: i32, yb: i32, glyph_cols: &[i32]) -> (i32, i32) {
        let w = self.width as i32;
        let plate_right = py_round_i32(0.982 * w as f64);
        let x0;
        if !glyph_cols.is_empty() {
            let min_col = *glyph_cols.iter().min().unwrap();
            let mut left = min_col - 8;
            if min_col <= py_round_i32(0.30 * w as f64) + 2 {
                let mask = &self.glyph;
                let x_start = py_round_i32(0.08 * w as f64).max(2);
                let x_end = py_round_i32(0.978 * w as f64).min(w - 2);
                let mut min_x = w;
                let y0 = (yt + 1).max(2);
                let y1 = (yb - 1).min(self.height as i32 - 3);
                if x_start < x_end {
                    for y in y0..y1 {
                        let base = y as usize * self.width;
                        for x in x_start..x_end {
                            if mask[base + x as usize] != 0 && x < min_x {
                                min_x = x;
                            }
                        }
                    }
                }
                if min_x < w {
                    left = min_x - 8;
                }
            }
            x0 = left.max(0);
        } else {
            x0 = py_round_i32(0.30 * w as f64);
        }
        let x1 = w.min((x0 + 1).max(plate_right));
        (x0, x1)
    }

    fn compute_row_signature(&self, yt: i32, yb: i32) -> Vec<u8> {
        let w = self.width;
        let h = self.height as i32;
        let mask = &self.glyph;
        let luma = &self.luma;
        let sat = &self.sat;
        let x0 = py_round_i32(0.62 * w as f64);
        let x1 = py_round_i32(0.982 * w as f64);
        let n_cells = SIG_COLS * SIG_ROWS;
        let mut cells = vec![0.0f64; n_cells];
        let mut counts = vec![0usize; n_cells];
        let span_x = (x1 - x0).max(1);
        let span_y = (yb - yt).max(1);
        let sy0 = yt.max(2).min(h);
        let sy1 = yb.min(h - 3).max(0);
        let sx0 = x0.max(2).min(w as i32);
        let sx1 = x1.min(w as i32 - 2).max(0);
        if sx0 < sx1 && sy0 < sy1 {
            for y in sy0..sy1 {
                let cy = (((y - yt) as f64 * SIG_ROWS as f64) / span_y as f64) as usize;
                let cy = cy.min(SIG_ROWS - 1);
                let base = y as usize * w;
                for x in sx0..sx1 {
                    let cx = (((x - x0) as f64 * SIG_COLS as f64) / span_x as f64) as usize;
                    let cx = cx.min(SIG_COLS - 1);
                    let idx = cy * SIG_COLS + cx;
                    counts[idx] += 1;
                    let xi = x as usize;
                    if mask[base + xi] != 0 {
                        let l = luma[base + xi];
                        let s = sat[base + xi];
                        if l >= 160 || (s >= 60 && l >= 120) {
                            cells[idx] += 1.0;
                        }
                    }
                }
            }
        }
        let mut out = vec![0u8; n_cells];
        for i in 0..n_cells {
            if counts[i] != 0 {
                let density = cells[i] / counts[i] as f64;
                out[i] = if density >= 0.004 { 1 } else { 0 };
            }
        }
        out
    }
}

struct FeatureMeta {
    #[allow(dead_code)]
    yt: i32,
    #[allow(dead_code)]
    yb: i32,
    glyph_columns: Vec<i32>,
}

#[allow(dead_code)]
struct Features {
    glyph: f64,
    gcol: f64,
    gwhite: f64,
    xcov: f64,
    span: f64,
    gright: f64,
    gcontrast: f64,
    med: f64,
    delta: f64,
    mad: f64,
    satmed: f64,
    rbd: f64,
    rbrgb: f64,
    etm: f64,
    etf: f64,
    ebm: f64,
    ebf: f64,
    margin_ratio: f64,
}

struct ScoreComponents {
    edge_both: f64,
    #[allow(dead_code)]
    edge_any: f64,
    #[allow(dead_code)]
    shape: f64,
    #[allow(dead_code)]
    mad_base: f64,
    #[allow(dead_code)]
    mad_text: f64,
    #[allow(dead_code)]
    margin_ok: f64,
    #[allow(dead_code)]
    text: f64,
    #[allow(dead_code)]
    plate_dark: f64,
    #[allow(dead_code)]
    plate_main: f64,
    #[allow(dead_code)]
    plate_path: f64,
    #[allow(dead_code)]
    localized: f64,
    #[allow(dead_code)]
    faint: f64,
}

fn score_slot_features(f: &Features) -> (f64, ScoreComponents) {
    let edge_both = (f.etm * f.etf).min(f.ebm * f.ebf);
    let edge_any = (f.etm * f.etf).max(f.ebm * f.ebf);

    let shape = ramp(f.xcov, 0.055, 0.16)
        .min(ramp(f.span, 0.08, 0.24))
        .min(ramp(f.gright, 0.06, 0.38).max(ramp(f.gcol, 0.08, 0.22)));
    let mad_base = 1.0 - ramp(f.mad, 20.0, 34.0);
    let mad_text = 1.0 - ramp(f.mad, 12.0, 25.0);
    let margin_ratio = f.margin_ratio;
    let margin_ok = 1.0 - ramp(margin_ratio, 0.26, 0.34);
    let text_plate = ramp(f.gcol, 0.005, 0.025).max(ramp(f.glyph, 0.012, 0.045));
    let delta_s = ramp(f.delta, 20.0, 45.0);
    let edge_s = ramp(edge_both, 7.0, 16.0);
    let rbd_s = ramp(f.rbd, 12.0, 35.0);
    let plate_dark = delta_s.max(edge_s);
    let plate_main = plate_dark.max(0.75 * rbd_s);
    let low_text = f.gcol < 0.026 && f.glyph < 0.026;
    let mut plate_path = 0.0;
    if plate_main >= 0.20 && !(low_text && f.rbd < 15.0 && edge_both < 7.0) {
        plate_path = shape * mad_base * text_plate * (0.18 + 0.82 * plate_main);
    }
    let text_only = ramp(f.gcol, 0.06, 0.14)
        * ramp(f.xcov, 0.22, 0.35)
        * ramp(f.span, 0.28, 0.42)
        * ramp(f.gright, 0.48, 0.62);
    let localized = shape * mad_text * text_only;
    let plate_any = plate_dark
        .max(0.35 * ramp(f.rbd, 12.0, 35.0))
        .max(0.35 * ramp(edge_any, 3.0, 12.0));
    let faint = shape
        * mad_text
        * ramp(f.gcontrast, 0.020, 0.050)
        * ramp(f.glyph, 0.015, 0.040)
        * ramp(f.gcol, 0.005, 0.018)
        * ramp(f.xcov, 0.22, 0.32)
        * ramp(f.span, 0.35, 0.55)
        * (0.55 + 0.45 * (plate_any * 2.0).min(1.0));
    let mut score = plate_path.max(localized).max(faint) * margin_ok;
    if shape < 0.32 || mad_base < 0.35 || margin_ratio > 0.33 {
        score = 0.0;
    }
    let comp = ScoreComponents {
        edge_both,
        edge_any,
        shape,
        mad_base,
        mad_text,
        margin_ok,
        text: text_plate,
        plate_dark,
        plate_main,
        plate_path,
        localized,
        faint,
    };
    (clamp_f64(score, 0.0, 1.0), comp)
}

/// SHA-1 over arbitrary bytes (deterministic; avoids extra crate dependency).
fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for i in 0..80 {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDCu32),
                _ => (b ^ c ^ d, 0xCA62C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(w[i]);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

/// Compute the 20-hex-char row-content fingerprint for a 32x6 signature.
pub fn signature_fingerprint(signature: &[u8]) -> String {
    let mut data = Vec::with_capacity(10 + signature.len());
    data.extend_from_slice(b"kf-sig-v2:");
    for &v in signature {
        data.push(if v != 0 { 1 } else { 0 });
    }
    let digest = sha1_digest(&data);
    let mut hex = hex_lower(&digest);
    hex.truncate(20);
    hex
}

/// Detect killfeed presence and row bands for one ROI image (no temporal state).
pub fn detect_frame_image(
    image: &DetectorImage,
    config: &DetectorConfig,
) -> Result<KillfeedFrameDetection, DetectorError> {
    config.validate()?;
    image.validate()?;
    let frame = PreprocessedFrame::from_image(image);
    let w = image.width;
    let h = image.height;
    let slots = slot_geometry(w, h);
    if slots.is_empty() {
        return Ok(KillfeedFrameDetection {
            width: w,
            height: h,
            presence: false,
            presence_score: 0.0,
            presence_confidence: 1.0,
            presence_level: "high".to_string(),
            rows: Vec::new(),
            slot_scores: Vec::new(),
            row_signatures: Vec::new(),
        });
    }
    let row_h = slots[0].y1 - slots[0].y0;

    struct PendingRow {
        row: DetectedRow,
        signature: Vec<u8>,
    }

    let mut slot_scores: Vec<SlotScore> = Vec::new();
    let mut pending_rows: Vec<PendingRow> = Vec::new();
    for slot in &slots {
        let yt = frame.choose_band_top(slot.y0, row_h);
        let off = yt - slot.y0;
        let yb = yt + row_h;
        if yt < 1 || yb >= h as i32 - 1 {
            continue;
        }
        let (features, meta) = frame.slot_features(yt, yb);
        let (score, comp) = score_slot_features(&features);
        slot_scores.push(SlotScore {
            slot: slot.slot,
            y0: yt,
            y1: yb,
            score: round3(score),
            features: SlotScoreFeatures {
                glyph: round3(features.glyph),
                gcol: round3(features.gcol),
                xcov: round3(features.xcov),
                span: round3(features.span),
                gright: round3(features.gright),
                gcontrast: round3(features.gcontrast),
                delta: round3(features.delta),
                mad: round3(features.mad),
                rbd: round3(features.rbd),
                edge_both: round3(comp.edge_both),
                margin_ratio: round3(features.margin_ratio),
            },
        });
        if score < config.presence_threshold {
            continue;
        }
        let (x0, x1) = frame.compute_row_bounds(yt, yb, &meta.glyph_columns);
        let sig = frame.compute_row_signature(yt, yb);
        let fp = signature_fingerprint(&sig);
        let quality_label = if score >= 0.65 {
            "high"
        } else if score >= 0.45 {
            "medium"
        } else {
            "low"
        };
        pending_rows.push(PendingRow {
            row: DetectedRow {
                row_id: 0,
                slot: slot.slot,
                y_offset: off,
                rect_local: DetectorRect::new(x0, yt, x1 - x0, yb - yt),
                rect_source: None,
                score: round3(score),
                quality: quality_label.to_string(),
                confidence: round3(score),
                fingerprint: fp,
                features: RowFeatures {
                    glyph: round3(features.glyph),
                    gcol: round3(features.gcol),
                    gwhite: round3(features.gwhite),
                    xcov: round3(features.xcov),
                    span: round3(features.span),
                    gright: round3(features.gright),
                    gcontrast: round3(features.gcontrast),
                    delta: round3(features.delta),
                    mad: round3(features.mad),
                    rbd: round3(features.rbd),
                    rbrgb: round3(features.rbrgb),
                    edge_both: round3(comp.edge_both),
                    margin_ratio: round3(features.margin_ratio),
                },
            },
            signature: sig,
        });
    }

    pending_rows.sort_by_key(|p| (p.row.rect_local.y, p.row.slot));

    // Real killfeed entries occupy a contiguous block of vertical slots.
    if pending_rows.len() > 1 {
        let mut blocks: Vec<Vec<usize>> = Vec::new();
        for (idx, pending) in pending_rows.iter().enumerate() {
            let contiguous = if let Some(last_block) = blocks.last() {
                let last_idx = *last_block.last().unwrap();
                pending.row.slot <= pending_rows[last_idx].row.slot + 1
            } else {
                false
            };
            if contiguous {
                blocks.last_mut().unwrap().push(idx);
            } else {
                blocks.push(vec![idx]);
            }
        }
        if blocks.len() > 1 {
            let mut best_block = 0usize;
            let mut best_key: Option<(f64, f64, f64)> = None;
            for (bi, block) in blocks.iter().enumerate() {
                let max_score = block
                    .iter()
                    .map(|&i| pending_rows[i].row.score)
                    .fold(f64::NEG_INFINITY, f64::max);
                let sum_score: f64 = block.iter().map(|&i| pending_rows[i].row.score).sum();
                let min_slot = block
                    .iter()
                    .map(|&i| pending_rows[i].row.slot)
                    .min()
                    .unwrap() as f64;
                let key = (max_score, sum_score, -min_slot);
                if best_key.map_or(true, |bk| key > bk) {
                    best_key = Some(key);
                    best_block = bi;
                }
            }
            let keep = blocks[best_block].clone();
            let mut new_pending = Vec::with_capacity(keep.len());
            for (idx, pending) in pending_rows.into_iter().enumerate() {
                if keep.contains(&idx) {
                    new_pending.push(pending);
                }
            }
            pending_rows = new_pending;
        }
    }

    // Drop near-duplicate overlapping detections (keep higher score).
    pending_rows.sort_by_key(|p| (p.row.rect_local.y, p.row.slot));
    let mut filtered: Vec<PendingRow> = Vec::new();
    for pending in pending_rows {
        if let Some(prev) = filtered.last() {
            let overlap = prev.row.rect_local.y + prev.row.rect_local.h - pending.row.rect_local.y;
            if overlap > 6 {
                if pending.row.score > prev.row.score {
                    let last = filtered.len() - 1;
                    filtered[last] = pending;
                }
                continue;
            }
        }
        filtered.push(pending);
    }

    let mut rows: Vec<DetectedRow> = Vec::with_capacity(filtered.len());
    let mut row_signatures: Vec<Vec<u8>> = Vec::with_capacity(filtered.len());
    for (i, mut pending) in filtered.into_iter().enumerate() {
        pending.row.row_id = i as u32;
        rows.push(pending.row);
        row_signatures.push(pending.signature);
    }

    let max_score = rows
        .iter()
        .map(|r| r.score)
        .fold(f64::NEG_INFINITY, f64::max);
    let max_score = if rows.is_empty() { 0.0 } else { max_score };
    let best_slot = slot_scores
        .iter()
        .map(|s| s.score)
        .fold(f64::NEG_INFINITY, f64::max);
    let best_slot = if slot_scores.is_empty() {
        0.0
    } else {
        best_slot
    };
    let presence_score = if rows.is_empty() {
        best_slot
    } else {
        max_score
    };
    let presence = !rows.is_empty();
    let (conf, level) = if presence {
        let level = if max_score >= 0.65 {
            "high"
        } else if max_score >= 0.45 {
            "medium"
        } else {
            "low"
        };
        (max_score, level)
    } else {
        let conf = clamp_f64(1.0 - best_slot, 0.0, 1.0);
        let level = if best_slot < 0.20 {
            "high"
        } else if best_slot < 0.30 {
            "medium"
        } else {
            "low"
        };
        (conf, level)
    };

    Ok(KillfeedFrameDetection {
        width: w,
        height: h,
        presence,
        presence_score: round3(presence_score),
        presence_confidence: round3(conf),
        presence_level: level.to_string(),
        rows,
        slot_scores,
        row_signatures,
    })
}

/// Compare two row sets. Returns normalized change 0..1 and raw max Hamming.
pub fn compare_row_sets(sig_a: &[Vec<u8>], sig_b: &[Vec<u8>]) -> RowSetComparison {
    if sig_a.is_empty() && sig_b.is_empty() {
        return RowSetComparison {
            change: 0.0,
            max_hamming: 0.0,
        };
    }
    if sig_a.is_empty() || sig_b.is_empty() {
        return RowSetComparison {
            change: 1.0,
            max_hamming: 1.0,
        };
    }
    if sig_a.len() != sig_b.len() {
        return RowSetComparison {
            change: 1.0,
            max_hamming: 1.0,
        };
    }
    let mut max_hamming = 0.0f64;
    for (a, b) in sig_a.iter().zip(sig_b.iter()) {
        if a.len() != b.len() {
            return RowSetComparison {
                change: 1.0,
                max_hamming: 1.0,
            };
        }
        if a.is_empty() {
            return RowSetComparison {
                change: 1.0,
                max_hamming: 1.0,
            };
        }
        let hamming = a
            .iter()
            .zip(b.iter())
            .filter(|(x, y)| (**x != 0) != (**y != 0))
            .count() as f64
            / a.len() as f64;
        if hamming > max_hamming {
            max_hamming = hamming;
        }
    }
    let change = clamp_f64((max_hamming - 0.13) / 0.20, 0.0, 1.0);
    RowSetComparison {
        change,
        max_hamming,
    }
}

/// Evaluate a change field against an optional target using the Python
/// `set_change` semantics (rounded change/raw, changed on unrounded change).
pub fn evaluate_change_field(
    current_signatures: &[Vec<u8>],
    target_signatures: Option<&[Vec<u8>]>,
    change_threshold: f64,
) -> ChangeField {
    match target_signatures {
        None => ChangeField {
            change: None,
            raw: None,
            changed: false,
        },
        Some(target) => {
            let cmp = compare_row_sets(current_signatures, target);
            ChangeField {
                change: Some(round3(cmp.change)),
                raw: Some(round3(cmp.max_hamming)),
                changed: cmp.change >= change_threshold,
            }
        }
    }
}

/// Evaluate temporal change fields and trigger/candidate flags for one frame
/// (mirrors Python `process_corpus`: previous frame, group anchor rep,
/// previous representative, and representative vs non-representative rules).
pub fn evaluate_temporal_frame(
    input: &TemporalFrameInput<'_>,
    change_threshold: f64,
) -> TemporalFrameEvaluation {
    let previous_frame = evaluate_change_field(
        input.current_signatures,
        input.previous_frame_signatures,
        change_threshold,
    );
    let group_anchor = match input.group_anchor_signatures {
        None => ChangeField {
            change: Some(0.0),
            raw: Some(0.0),
            changed: false,
        },
        Some(anchor) => {
            evaluate_change_field(input.current_signatures, Some(anchor), change_threshold)
        }
    };
    let previous_representative = evaluate_change_field(
        input.current_signatures,
        input.previous_representative_signatures,
        change_threshold,
    );
    let change_detected = previous_frame.changed || group_anchor.changed;
    let ocr_candidate = if input.is_representative {
        if !input.has_previous_representative {
            input.presence
        } else {
            input.presence && previous_representative.changed
        }
    } else {
        input.presence && change_detected
    };
    let flags = TriggerFlags {
        change_detected,
        trigger_presence: input.presence,
        trigger_change: change_detected,
        ocr_candidate,
    };
    TemporalFrameEvaluation {
        change_previous_frame: previous_frame,
        change_group_anchor: group_anchor,
        change_previous_representative: previous_representative,
        flags,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_rgb(w: u32, h: u32, rgb: (u8, u8, u8)) -> DetectorImage {
        let mut pixels = Vec::with_capacity((w * h * 3) as usize);
        for _ in 0..w * h {
            pixels.extend_from_slice(&[rgb.0, rgb.1, rgb.2]);
        }
        DetectorImage::rgb(w, h, pixels).unwrap()
    }

    fn set_px(img: &mut DetectorImage, x: i32, y: i32, rgb: (u8, u8, u8)) {
        if x < 0 || y < 0 || x >= img.width as i32 || y >= img.height as i32 {
            return;
        }
        let idx = ((y as u32 * img.width + x as u32) * 3) as usize;
        img.pixels[idx] = rgb.0;
        img.pixels[idx + 1] = rgb.1;
        img.pixels[idx + 2] = rgb.2;
    }

    /// Deterministic synthetic neutral/busy/dark background mirroring the
    /// Python prototype's `_synthetic_background` (no Pillow).
    fn synthetic_background(w: u32, h: u32, kind: &str) -> DetectorImage {
        let mut pixels = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                let (r, g, b) = match kind {
                    "neutral" => {
                        let c = 120 + ((x / 23) % 7) as i32 + ((y / 31) % 5) as i32;
                        (
                            c.clamp(0, 255) as u8,
                            (c - 4).clamp(0, 255) as u8,
                            (c - 8).clamp(0, 255) as u8,
                        )
                    }
                    "busy" => {
                        let base =
                            155.0 + 20.0 * (x as f64 / 23.0).sin() + 10.0 * (y as f64 / 17.0).sin();
                        let c = base.clamp(0.0, 255.0) as i32;
                        let mut out = (
                            c as u8,
                            (c - 3).clamp(0, 255) as u8,
                            (c - 6).clamp(0, 255) as u8,
                        );
                        if matches!(y, 20 | 45 | 70 | 96 | 120 | 150) {
                            out = (225, 225, 220);
                        } else if matches!(y, 21 | 46 | 71 | 97 | 121 | 151) {
                            out = (185, 185, 180);
                        } else if (30..55).contains(&x) {
                            out = (80, 80, 85);
                        } else if x >= w - 35 {
                            out = if (y / 18) % 2 == 0 {
                                (180, 70, 50)
                            } else {
                                (75, 75, 80)
                            };
                        }
                        out
                    }
                    "dark" => {
                        let c = 8 + ((x / 47) % 9) as i32 + ((y / 53) % 7) as i32;
                        (c as u8, c as u8, (c + 3) as u8)
                    }
                    _ => panic!("unknown background"),
                };
                pixels.extend_from_slice(&[r, g, b]);
            }
        }
        DetectorImage::rgb(w, h, pixels).unwrap()
    }

    /// Draw a synthetic row in the same style as the Python prototype
    /// (translucent plate, attacker/victim glyphs, bright white icon block).
    fn draw_synthetic_row(
        img: &mut DetectorImage,
        slot: i32,
        seed: u32,
        opacity: f64,
        plate_present: bool,
    ) {
        let w = img.width as i32;
        let h = img.height as i32;
        let sy = h as f64 / REF_ROI_H;
        let sx = w as f64 / REF_ROI_W;
        let y0 = py_round_i32(REF_FIRST_Y * sy) + slot * py_round_i32(REF_ROW_PITCH * sy);
        let row_h = py_round_i32(REF_ROW_H * sy);
        let names = ["k0valik", "Wini420", "dartkaider", "S2tTy", "Steven"];
        let left_name = names[(seed as usize) % names.len()];
        let right_name = names[(seed as usize + 2) % names.len()];
        let rnd_val = (seed.wrapping_mul(1103515245).wrapping_add(12345) >> 16) % 66;
        let plate_w = py_round_i32((185.0 + rnd_val as f64) * sx);
        let x1 = py_round_i32(0.982 * w as f64);
        let x0 = (x1 - plate_w).max(0);
        if plate_present {
            for y in y0..(y0 + row_h).min(h) {
                for x in x0..x1.min(w) {
                    let idx = ((y as u32 * img.width + x as u32) * 3) as usize;
                    let r = img.pixels[idx] as f64;
                    let g = img.pixels[idx + 1] as f64;
                    let b = img.pixels[idx + 2] as f64;
                    img.pixels[idx] = (r * (1.0 - 0.56 * opacity)) as u8;
                    img.pixels[idx + 1] = (g * (1.0 - 0.56 * opacity)) as u8;
                    img.pixels[idx + 2] = (b * (1.0 - 0.56 * opacity) + 8.0 * opacity) as u8;
                }
            }
            for x in x0..x1.min(w) {
                let idx = ((y0 as u32 * img.width + x as u32) * 3) as usize;
                img.pixels[idx] = (img.pixels[idx] as u32 + 25).min(255) as u8;
                img.pixels[idx + 1] = (img.pixels[idx + 1] as u32 + 25).min(255) as u8;
                img.pixels[idx + 2] = (img.pixels[idx + 2] as u32 + 25).min(255) as u8;
                let yb = y0 + row_h - 1;
                if yb < h {
                    let idx = ((yb as u32 * img.width + x as u32) * 3) as usize;
                    img.pixels[idx] = (img.pixels[idx] as u32 + 20).min(255) as u8;
                    img.pixels[idx + 1] = (img.pixels[idx + 1] as u32 + 20).min(255) as u8;
                    img.pixels[idx + 2] = (img.pixels[idx + 2] as u32 + 20).min(255) as u8;
                }
            }
        }
        let col_attacker = if seed % 2 == 0 {
            (240, 198, 60)
        } else {
            (95, 158, 235)
        };
        let col_victim = if seed % 2 == 0 {
            (95, 158, 235)
        } else {
            (240, 198, 60)
        };
        let yy0 = y0 + 2.max(py_round_i32(5.0 * sy));
        let yy1 = y0 + row_h - 2.max(py_round_i32(5.0 * sy));
        let mut xcur = x0 + py_round_i32(10.0 * sx);
        for ch in left_name.chars().take(10) {
            if xcur + 4 >= x1 - py_round_i32(50.0 * sx) {
                break;
            }
            for gy in yy0..yy1 {
                let gx = xcur + (ch as i32 % 4);
                if gx >= 0 && gx < w {
                    set_px(img, gx, gy, col_attacker);
                }
            }
            for gx in xcur..(xcur + 4).min(w) {
                if gx >= 0 {
                    set_px(img, gx, yy0 + 1, col_attacker);
                }
            }
            xcur += 7;
        }
        xcur += 8;
        let icon_x = (xcur + 4).max(x1 - py_round_i32(115.0 * sx));
        for gy in yy0..yy1 {
            for gx in icon_x..(x1 - 4).min(icon_x + py_round_i32(34.0 * sx)) {
                if (gx - icon_x) % 5 != 4 && (2..=7).contains(&(gy - yy0)) {
                    set_px(img, gx, gy, (255, 255, 255));
                }
            }
        }
        let mut vx = (icon_x + py_round_i32(40.0 * sx)).max(x1 - py_round_i32(66.0 * sx));
        for ch in right_name.chars().take(10) {
            if vx + 4 >= x1 {
                break;
            }
            for gy in yy0..yy1 {
                let gx = vx + (ch as i32 % 4);
                if gx >= 0 && gx < w {
                    set_px(img, gx, gy, col_victim);
                }
            }
            for gx in vx..(vx + 4).min(w) {
                if gx >= 0 {
                    set_px(img, gx, yy0 + 1, col_victim);
                }
            }
            vx += 7;
        }
    }

    fn detect(img: &DetectorImage) -> KillfeedFrameDetection {
        detect_frame_image(img, &DetectorConfig::default()).unwrap()
    }

    #[test]
    fn blank_neutral_and_busy_backgrounds_absent() {
        let neutral = synthetic_background(409, 184, "neutral");
        let det = detect(&neutral);
        assert!(
            !det.presence,
            "neutral should be absent: {:?}",
            det.slot_scores
        );
        assert!(det.rows.is_empty());
        assert_eq!(det.presence_score, 0.0);
        assert_eq!(det.presence_level, "high");

        let busy = synthetic_background(409, 184, "busy");
        let det = detect(&busy);
        assert!(
            !det.presence,
            "busy should be absent: {:?}",
            det.slot_scores
        );
        assert!(det.rows.is_empty());
    }

    #[test]
    fn single_row_detected_and_right_anchored() {
        let mut img = synthetic_background(409, 184, "neutral");
        draw_synthetic_row(&mut img, 0, 1, 0.78, true);
        let det = detect(&img);
        assert!(det.presence, "score={}", det.presence_score);
        assert_eq!(det.rows.len(), 1);
        let row = &det.rows[0];
        assert_eq!(row.slot, 0);
        assert_eq!(row.row_id, 0);
        assert!(row.rect_local.y + row.rect_local.h > 13 + 14);
        assert!(row.rect_local.x + row.rect_local.w >= 395);
        assert!(row.rect_local.x <= 250);
        assert_eq!(row.fingerprint.len(), 20);
        assert_eq!(
            row.fingerprint,
            signature_fingerprint(&det.row_signatures[0])
        );
        assert_eq!(det.row_signatures[0].len(), SIG_COLS * SIG_ROWS);
    }

    #[test]
    fn stacked_and_displaced_rows() {
        let mut img = synthetic_background(409, 184, "busy");
        draw_synthetic_row(&mut img, 0, 1, 0.78, true);
        draw_synthetic_row(&mut img, 1, 2, 0.78, true);
        let det = detect(&img);
        assert!(det.presence);
        assert_eq!(det.rows.len(), 2, "rows={:?}", det.rows);
        let slots: Vec<u32> = det.rows.iter().map(|r| r.slot).collect();
        assert_eq!(slots, vec![0, 1]);
        assert!(det.rows[1].rect_local.y > det.rows[0].rect_local.y);

        let mut img3 = synthetic_background(409, 184, "neutral");
        for slot in 0..3 {
            draw_synthetic_row(&mut img3, slot, slot as u32, 0.78, true);
        }
        let det3 = detect(&img3);
        assert!(det3.presence);
        assert_eq!(det3.rows.len(), 3);

        let mut img_disp = synthetic_background(409, 184, "neutral");
        draw_synthetic_row(&mut img_disp, 1, 3, 0.78, true);
        draw_synthetic_row(&mut img_disp, 2, 4, 0.78, true);
        let det_disp = detect(&img_disp);
        assert!(det_disp.presence);
        assert_eq!(
            det_disp.rows.iter().map(|r| r.slot).collect::<Vec<_>>(),
            vec![1, 2]
        );
    }

    #[test]
    fn dark_background_row_detected() {
        let mut img = synthetic_background(409, 184, "dark");
        draw_synthetic_row(&mut img, 0, 2, 0.78, false);
        let det = detect(&img);
        assert!(
            det.presence,
            "score={} slots={:?}",
            det.presence_score, det.slot_scores
        );
        assert_eq!(det.rows.len(), 1);
    }

    #[test]
    fn partially_faded_row_detected_low_confidence_preserved() {
        let mut img = synthetic_background(409, 184, "neutral");
        draw_synthetic_row(&mut img, 0, 1, 0.55, true);
        let det = detect(&img);
        assert!(
            det.presence,
            "score={} slots={:?}",
            det.presence_score, det.slot_scores
        );
        assert_eq!(det.rows.len(), 1);
        assert!(det.rows[0].confidence >= 0.35);
    }

    #[test]
    fn slots_scale_with_roi_size() {
        let slots = slot_geometry(818, 368);
        assert_eq!(slots.len(), MAX_SLOTS as usize);
        assert_eq!((slots[0].y0, slots[0].y1), (26, 70));
        let small = slot_geometry(204, 92);
        assert!(!small.is_empty());
        assert!(small[0].y0 >= 1);
    }

    #[test]
    fn fingerprints_and_change_scores() {
        let mut img_a = synthetic_background(409, 184, "neutral");
        draw_synthetic_row(&mut img_a, 0, 0, 0.78, true);
        let mut img_b = synthetic_background(409, 184, "busy");
        draw_synthetic_row(&mut img_b, 0, 0, 0.78, true);
        let mut img_c = synthetic_background(409, 184, "neutral");
        draw_synthetic_row(&mut img_c, 0, 2, 0.78, true);

        let a = detect(&img_a);
        let a2 = detect(&img_a);
        let b = detect(&img_b);
        let c = detect(&img_c);
        assert_eq!(a.rows[0].fingerprint, a2.rows[0].fingerprint);
        assert_ne!(a.rows[0].fingerprint, c.rows[0].fingerprint);
        assert_eq!(a.row_signatures, a2.row_signatures);

        let same = compare_row_sets(&a.row_signatures, &b.row_signatures);
        assert!(same.change < 0.25, "change={}", same.change);
        let diff = compare_row_sets(&a.row_signatures, &c.row_signatures);
        assert!(diff.change >= 0.25, "change={}", diff.change);

        let empty = synthetic_background(409, 184, "neutral");
        let det_empty = detect(&empty);
        assert!(!det_empty.presence);
        let removed = compare_row_sets(&a.row_signatures, &det_empty.row_signatures);
        assert!(removed.change >= 0.9);

        let mut img_more = synthetic_background(409, 184, "neutral");
        draw_synthetic_row(&mut img_more, 0, 0, 0.78, true);
        draw_synthetic_row(&mut img_more, 1, 1, 0.78, true);
        let more = detect(&img_more);
        let count_change = compare_row_sets(&a.row_signatures, &more.row_signatures);
        assert!(count_change.change >= 0.9);
    }

    #[test]
    fn sha1_and_fingerprint_known_vectors() {
        let digest = sha1_digest(b"abc");
        assert_eq!(
            hex_lower(&digest),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        let digest = sha1_digest(b"");
        assert_eq!(
            hex_lower(&digest),
            "da39a3ee5e6b4b0d3255bfef95601890afd80709"
        );
        let fp = signature_fingerprint(&[1, 0, 1, 1]);
        assert_eq!(fp.len(), 20);
        assert!(fp.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn round3_matches_python_decimal_half_boundaries() {
        // Python round(0.3925, 3) == 0.393 and round(0.6125, 3) == 0.613
        // because the exact binary values sit just above the decimal tie;
        // naive multiply/round_ties_even would return 0.392/0.612.
        assert_eq!(round3(0.3925), 0.393);
        assert_eq!(round3(0.6125), 0.613);
        assert_eq!(round3(2.675), 2.675);
        assert_eq!(round3(-0.0), 0.0);
        assert_eq!(round3(1.2344), 1.234);
        assert_eq!(round3(1.2345), 1.234);
    }

    #[test]
    fn source_coordinate_mapping() {
        let mut img = synthetic_background(409, 184, "neutral");
        draw_synthetic_row(&mut img, 0, 1, 0.78, true);
        let mut det = detect(&img);
        let local = det.rows[0].rect_local;
        attach_roi_origin(&mut det, (871, 37));
        let source = det.rows[0].rect_source.unwrap();
        assert_eq!(source, round_rect_source(local, (871, 37)));
        assert_eq!(source.x, local.x + 871);
        assert_eq!(source.y, local.y + 37);
        assert_eq!((source.w, source.h), (local.w, local.h));
    }

    #[test]
    fn gray8_matches_rgb_conversion_semantics() {
        // Gray8 uses replicated RGB channels (sat=0, luma=gray value).
        let mut rgb = synthetic_background(409, 184, "neutral");
        draw_synthetic_row(&mut rgb, 0, 0, 0.78, true);
        let mut gray_pixels = Vec::with_capacity(409 * 184);
        for p in rgb.pixels.chunks_exact(3) {
            let l = (p[0] as i64 * 299 + p[1] as i64 * 587 + p[2] as i64 * 114) / 1000;
            gray_pixels.push(l as u8);
        }
        let gray = DetectorImage::gray(409, 184, gray_pixels).unwrap();
        let det_gray = detect(&gray);
        let det_rgb = detect(
            &DetectorImage::rgb(409, 184, {
                let mut v = Vec::with_capacity(409 * 184 * 3);
                for &p in &gray.pixels {
                    v.extend_from_slice(&[p, p, p]);
                }
                v
            })
            .unwrap(),
        );
        assert_eq!(det_gray, det_rgb);
        assert!(det_gray.presence);
    }

    #[test]
    fn temporal_change_and_candidate_rules() {
        let sig_a = vec![vec![1u8; SIG_COLS * SIG_ROWS]];
        let mut other = vec![0u8; SIG_COLS * SIG_ROWS];
        other[0] = 1;
        let sig_b = vec![other];

        // No target => null fields.
        let field = evaluate_change_field(&sig_a, None, 0.25);
        assert_eq!(field.change, None);
        assert_eq!(field.raw, None);
        assert!(!field.changed);

        let same = evaluate_change_field(&sig_a, Some(&sig_a), 0.25);
        assert_eq!(same.change, Some(0.0));
        assert_eq!(same.raw, Some(0.0));
        assert!(!same.changed);

        let changed = evaluate_change_field(&sig_a, Some(&sig_b), 0.25);
        assert_eq!(changed.change, Some(1.0));
        assert!(changed.changed);

        // Representative: first representative uses presence only; later reps
        // require previous-representative change.
        let first_rep = evaluate_temporal_frame(
            &TemporalFrameInput {
                presence: true,
                is_representative: true,
                has_previous_representative: false,
                current_signatures: &sig_a,
                previous_frame_signatures: None,
                group_anchor_signatures: None,
                previous_representative_signatures: None,
            },
            0.25,
        );
        assert_eq!(
            first_rep.change_group_anchor,
            ChangeField {
                change: Some(0.0),
                raw: Some(0.0),
                changed: false
            }
        );
        assert!(first_rep.flags.ocr_candidate);
        assert!(!first_rep.flags.change_detected);

        let later_rep_same = evaluate_temporal_frame(
            &TemporalFrameInput {
                presence: true,
                is_representative: true,
                has_previous_representative: true,
                current_signatures: &sig_a,
                previous_frame_signatures: Some(&sig_a),
                group_anchor_signatures: Some(&sig_a),
                previous_representative_signatures: Some(&sig_a),
            },
            0.25,
        );
        assert!(!later_rep_same.flags.ocr_candidate);
        assert!(!later_rep_same.flags.change_detected);

        // Non-representative: presence && (prev frame || anchor changed).
        let non_rep = evaluate_temporal_frame(
            &TemporalFrameInput {
                presence: true,
                is_representative: false,
                has_previous_representative: false,
                current_signatures: &sig_a,
                previous_frame_signatures: Some(&sig_b),
                group_anchor_signatures: None,
                previous_representative_signatures: None,
            },
            0.25,
        );
        assert!(non_rep.flags.change_detected);
        assert!(non_rep.flags.trigger_presence);
        assert!(non_rep.flags.trigger_change);
        assert!(non_rep.flags.ocr_candidate);

        // Non-representative unchanged => no candidate.
        let non_rep_same = evaluate_temporal_frame(
            &TemporalFrameInput {
                presence: true,
                is_representative: false,
                has_previous_representative: false,
                current_signatures: &sig_a,
                previous_frame_signatures: Some(&sig_a),
                group_anchor_signatures: None,
                previous_representative_signatures: None,
            },
            0.25,
        );
        assert!(!non_rep_same.flags.ocr_candidate);
        assert!(!non_rep_same.flags.trigger_change);
    }

    #[test]
    fn rejects_invalid_image_and_config() {
        assert!(DetectorImage::rgb(2, 2, vec![0; 4]).is_err());
        assert!(DetectorImage::gray(0, 2, vec![]).is_err());
        let img = solid_rgb(16, 16, (0, 0, 0));
        let bad = DetectorConfig {
            presence_threshold: f64::NAN,
            change_threshold: 0.25,
        };
        assert!(detect_frame_image(&img, &bad).is_err());
        let bad = DetectorConfig {
            presence_threshold: 1.5,
            change_threshold: 0.25,
        };
        assert!(detect_frame_image(&img, &bad).is_err());
    }
}
