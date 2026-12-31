//! No-OCR scoreboard presence/layout pixel detector (pure Rust port).
//!
//! Ports the validated Stage 3A prototype from
//! `crates/engine/scripts/vision/scoreboard_detector.py` (`scoreboard-detector-v1`)
//! into deterministic, dependency-free Rust (std + serde only). It is a cheap
//! pre-OCR gate and coarse layout locator:
//!
//! * conservative presence score/boolean/confidence for a centered CS2
//!   scoreboard panel, with the same ramp weights, geometric+bottleneck
//!   combination, thresholds and rounding as the Python detector;
//! * coarse panel box, panel fill, main content band, row/column bands and
//!   row-peak hints from the same 436-wide analysis grid;
//! * tentative `main` vs `likely-secondary-or-unknown` layout/page hint with
//!   explicit uncertainty metadata (no invented tab labels);
//! * early other-overlay hints (`buy-menu-like`, `dark-or-black-overlay`,
//!   `bright-gamescene`) independent of presence;
//! * full-frame crop mapping with the default normalized `layout.rs`
//!   scoreboard ROI and calibration hints, plus standalone ROI mapping.
//!
//! There is no OCR, no ML model, no network, no external binary and no image
//! decoder here. Callers supply validated RGB8 or grayscale8 pixel buffers
//! (row-major); the offline corpus tooling and image loading stay in Python
//! scripts/JS or future runtime capture seams.
//!
//! The Python implementation uses Pillow for bilinear RGB downsampling,
//! luma/chroma masks, binary mask box-averaging and debug rendering. Debug
//! rendering is intentionally not ported; the pixel pipeline below mirrors
//! Pillow's triangle-filter bilinear resampling and BOX averaging so analysis
//! grid semantics and thresholds match. Grayscale input is accepted as a
//! convenience (`chroma` is treated as zero, so the dark-low-chroma mask
//! reduces to the luminance threshold).

use super::layout::{NormalizedRect, PixelRect, DEFAULT_LAYOUT_PROFILE};
use serde::{Deserialize, Serialize};

/// Detector algorithm identifier matching the Python prototype.
pub const SCOREBOARD_DETECTOR_ALGO_VERSION: &str = "scoreboard-detector-v1";
/// Default profile id (same as `layout.rs`).
pub const DEFAULT_ROI_PROFILE: &str = DEFAULT_LAYOUT_PROFILE;
/// Analysis grid width; height preserves the input ROI aspect ratio.
pub const ANALYSIS_WIDTH: u32 = 436;
/// Default presence threshold.
pub const DEFAULT_PRESENCE_THRESHOLD: f64 = 0.50;

/// Dark/low-chroma pixel heuristic constants (Stage 0 1280x720 calibrated).
pub const DARK_LUMA_MAX: f64 = 85.0;
/// Maximum RGB chroma (`max-min`) for a dark pixel.
pub const DARK_CHROMA_MAX: f64 = 40.0;
/// Shifted-difference edge threshold.
pub const EDGE_THRESHOLD: f64 = 24.0;
/// Bright glyph luminance threshold.
pub const BRIGHT_LUMA_THRESHOLD: u8 = 125;

const CORE_BOX: (f64, f64, f64, f64) = (0.18, 0.06, 0.82, 0.94);
const LEFT_MARGIN_BOX: (f64, f64, f64, f64) = (0.00, 0.06, 0.09, 0.94);
const RIGHT_MARGIN_BOX: (f64, f64, f64, f64) = (0.91, 0.06, 1.00, 0.94);

/// Panel/row detection thresholds inside the analysis grid.
pub const PANEL_COLUMN_DARK_THRESHOLD: f64 = 0.42;
/// Minimum row dark fraction to be part of the panel.
pub const PANEL_ROW_DARK_THRESHOLD: f64 = 0.32;
/// Row signal segment threshold.
pub const ROW_SIGNAL_THRESHOLD: f64 = 0.05;
/// Column signal segment threshold.
pub const COLUMN_SIGNAL_THRESHOLD: f64 = 0.04;

// Default normalized scoreboard ROI from `layout.rs`
// (profile `cs2-16x9-normalized-v1`, calibrated on 1366x768) as f64, matching
// the Python prototype's exact literals.
const DEFAULT_ROI_X: f64 = 220.0 / 1366.0;
const DEFAULT_ROI_Y: f64 = 185.0 / 768.0;
const DEFAULT_ROI_W: f64 = 930.0 / 1366.0;
const DEFAULT_ROI_H: f64 = 390.0 / 768.0;

/// Errors returned by scoreboard detector image/config APIs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScoreboardDetectorError {
    /// Invalid pixel buffer dimensions/length/format.
    InvalidImage(String),
    /// Invalid crop rectangle.
    InvalidCrop(String),
    /// Invalid detector configuration.
    InvalidConfig(String),
}

impl std::fmt::Display for ScoreboardDetectorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScoreboardDetectorError::InvalidImage(m) => {
                write!(f, "invalid scoreboard detector image: {m}")
            }
            ScoreboardDetectorError::InvalidCrop(m) => {
                write!(f, "invalid scoreboard detector crop: {m}")
            }
            ScoreboardDetectorError::InvalidConfig(m) => {
                write!(f, "invalid scoreboard detector config: {m}")
            }
        }
    }
}

impl std::error::Error for ScoreboardDetectorError {}

/// Pixel format of a scoreboard crop/frame buffer.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ScoreboardPixelFormat {
    /// 8-bit RGB, 3 bytes per pixel (row-major).
    #[serde(rename = "rgb8")]
    Rgb8,
    /// 8-bit grayscale, 1 byte per pixel (row-major).
    #[serde(rename = "gray8")]
    Gray8,
}

impl ScoreboardPixelFormat {
    /// Bytes per pixel.
    pub const fn channels(self) -> usize {
        match self {
            ScoreboardPixelFormat::Rgb8 => 3,
            ScoreboardPixelFormat::Gray8 => 1,
        }
    }
}

/// 8-bit RGB or grayscale image/crop accepted by the pixel detector.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ScoreboardImage {
    /// Width in pixels (must be > 0).
    pub width: u32,
    /// Height in pixels (must be > 0).
    pub height: u32,
    /// Pixel layout.
    pub format: ScoreboardPixelFormat,
    /// Row-major pixel bytes (`width * height * channels`).
    pub pixels: Vec<u8>,
}

impl ScoreboardImage {
    /// Construct and validate an image from raw bytes.
    pub fn new(
        width: u32,
        height: u32,
        format: ScoreboardPixelFormat,
        pixels: Vec<u8>,
    ) -> Result<Self, ScoreboardDetectorError> {
        let image = Self {
            width,
            height,
            format,
            pixels,
        };
        image.validate()?;
        Ok(image)
    }

    /// Construct and validate an RGB8 image buffer.
    pub fn rgb(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self, ScoreboardDetectorError> {
        Self::new(width, height, ScoreboardPixelFormat::Rgb8, pixels)
    }

    /// Construct and validate a grayscale8 image buffer.
    pub fn gray(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self, ScoreboardDetectorError> {
        Self::new(width, height, ScoreboardPixelFormat::Gray8, pixels)
    }

    /// Validate non-zero dimensions and exact pixel byte count.
    pub fn validate(&self) -> Result<(), ScoreboardDetectorError> {
        if self.width == 0 || self.height == 0 {
            return Err(ScoreboardDetectorError::InvalidImage(format!(
                "dimensions {}x{} must be non-zero",
                self.width, self.height
            )));
        }
        let expected = self.width as usize * self.height as usize * self.format.channels();
        if self.pixels.len() != expected {
            return Err(ScoreboardDetectorError::InvalidImage(format!(
                "dimensions {}x{} ({:?}) require {expected} bytes, got {}",
                self.width,
                self.height,
                self.format,
                self.pixels.len()
            )));
        }
        Ok(())
    }

    /// Build an RGB image from a per-pixel closure (test/fixture helper).
    pub fn rgb_from_fn<F: FnMut(u32, u32) -> (u8, u8, u8)>(
        width: u32,
        height: u32,
        mut f: F,
    ) -> Result<Self, ScoreboardDetectorError> {
        let mut pixels = Vec::with_capacity(width as usize * height as usize * 3);
        for y in 0..height {
            for x in 0..width {
                let (r, g, b) = f(x, y);
                pixels.extend_from_slice(&[r, g, b]);
            }
        }
        Self::rgb(width, height, pixels)
    }

    /// Build a grayscale image from a per-pixel closure (test/fixture helper).
    pub fn gray_from_fn<F: FnMut(u32, u32) -> u8>(
        width: u32,
        height: u32,
        mut f: F,
    ) -> Result<Self, ScoreboardDetectorError> {
        let mut pixels = Vec::with_capacity(width as usize * height as usize);
        for y in 0..height {
            for x in 0..width {
                pixels.push(f(x, y));
            }
        }
        Self::gray(width, height, pixels)
    }

    /// Crop a validated sub-region (must lie fully inside the image).
    pub fn crop(&self, rect: PixelRect) -> Result<Self, ScoreboardDetectorError> {
        self.validate()?;
        if rect.w == 0 || rect.h == 0 {
            return Err(ScoreboardDetectorError::InvalidCrop(
                "crop rectangle must be non-empty".to_string(),
            ));
        }
        let right = rect
            .x
            .checked_add(rect.w)
            .ok_or_else(|| ScoreboardDetectorError::InvalidCrop("crop x overflow".to_string()))?;
        let bottom = rect
            .y
            .checked_add(rect.h)
            .ok_or_else(|| ScoreboardDetectorError::InvalidCrop("crop y overflow".to_string()))?;
        if right > self.width || bottom > self.height {
            return Err(ScoreboardDetectorError::InvalidCrop(format!(
                "crop {}x{} at ({},{}) exceeds image {}x{}",
                rect.w, rect.h, rect.x, rect.y, self.width, self.height
            )));
        }
        let channels = self.format.channels();
        let mut pixels = Vec::with_capacity(rect.w as usize * rect.h as usize * channels);
        for y in rect.y..bottom {
            let start = ((y * self.width + rect.x) as usize) * channels;
            let end = start + rect.w as usize * channels;
            pixels.extend_from_slice(&self.pixels[start..end]);
        }
        Ok(Self {
            width: rect.w,
            height: rect.h,
            format: self.format,
            pixels,
        })
    }
}

/// Detector configuration.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScoreboardDetectorConfig {
    /// Presence score threshold (`score >= threshold` means present).
    pub presence_threshold: f64,
}

impl Default for ScoreboardDetectorConfig {
    fn default() -> Self {
        Self {
            presence_threshold: DEFAULT_PRESENCE_THRESHOLD,
        }
    }
}

impl ScoreboardDetectorConfig {
    /// Validate finite threshold.
    pub fn validate(&self) -> Result<(), ScoreboardDetectorError> {
        if !self.presence_threshold.is_finite() {
            return Err(ScoreboardDetectorError::InvalidConfig(
                "presence threshold must be finite".to_string(),
            ));
        }
        Ok(())
    }
}

/// Input-kind mode/result tag (`auto` only as input mode).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ScoreboardInputKind {
    /// Auto distinguish via frame size/aspect.
    Auto,
    /// Explicit scoreboard ROI crop coordinates.
    #[serde(rename = "roi")]
    Roi,
    /// Full captured frame (crop default normalized ROI).
    #[serde(rename = "fullframe")]
    FullFrame,
}

/// Width/height pair.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Size {
    /// Width.
    pub w: u32,
    /// Height.
    pub h: u32,
}

/// Integer origin point.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Point {
    /// X coordinate.
    pub x: i64,
    /// Y coordinate.
    pub y: i64,
}

/// Normalized rectangular box (`x,y,w,h`).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NormalizedBox {
    /// Left fraction.
    pub x: f64,
    /// Top fraction.
    pub y: f64,
    /// Width fraction.
    pub w: f64,
    /// Height fraction.
    pub h: f64,
}

/// Normalized panel box (`x0,y0,x1,y1`).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NormalizedPanelBox {
    /// Left fraction.
    pub x0: f64,
    /// Top fraction.
    pub y0: f64,
    /// Right fraction (exclusive).
    pub x1: f64,
    /// Bottom fraction (exclusive).
    pub y1: f64,
}

/// Pixel box (`x,y,w,h`).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PixelBox {
    /// Left pixel.
    pub x: u32,
    /// Top pixel.
    pub y: u32,
    /// Width in pixels.
    pub w: u32,
    /// Height in pixels.
    pub h: u32,
}

/// Source-frame pixel box (`x,y,w,h`; x/y may be signed origins).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SourcePixelBox {
    /// Left pixel.
    pub x: i64,
    /// Top pixel.
    pub y: i64,
    /// Width in pixels.
    pub w: u32,
    /// Height in pixels.
    pub h: u32,
}

/// ROI crop box in frame pixels (includes exclusive right/bottom).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FrameBoxPx {
    /// Left pixel.
    pub x: u32,
    /// Top pixel.
    pub y: u32,
    /// Width in pixels.
    pub w: u32,
    /// Height in pixels.
    pub h: u32,
    /// Exclusive right edge (`x + w`).
    pub right: u32,
    /// Exclusive bottom edge (`y + h`).
    pub bottom: u32,
}

impl FrameBoxPx {
    /// Convert to a `PixelRect`.
    pub const fn to_pixel_rect(self) -> PixelRect {
        PixelRect::new(self.x, self.y, self.w, self.h)
    }
}

/// Panel box with normalized and pixel views.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PanelBox {
    /// Normalized panel bounds.
    pub normalized: NormalizedPanelBox,
    /// Pixel panel bounds inside the ROI.
    pub px: PixelBox,
}

/// Main content vertical band.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MainContentBand {
    /// Normalized start.
    pub y0: f64,
    /// Normalized end.
    pub y1: f64,
    /// Start pixel in ROI.
    pub y0_px: u32,
    /// End pixel in ROI.
    pub y1_px: u32,
}

/// Rough horizontal row band.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RowBand {
    /// Normalized start.
    pub y0: f64,
    /// Normalized end.
    pub y1: f64,
    /// Start pixel in ROI.
    pub y0_px: u32,
    /// End pixel in ROI.
    pub y1_px: u32,
    /// Peak row signal in the band.
    pub peak: f64,
}

/// Rough vertical column band.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ColumnBand {
    /// Normalized start.
    pub x0: f64,
    /// Normalized end.
    pub x1: f64,
    /// Start pixel in ROI.
    pub x0_px: u32,
    /// End pixel in ROI.
    pub x1_px: u32,
    /// Peak column signal in the band.
    pub peak: f64,
}

/// Presence level bucket.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PresenceLevel {
    /// Score below threshold and below borderline band.
    Low,
    /// Score below threshold but within 75%+ of it.
    Borderline,
    /// Present with score below 0.75.
    Medium,
    /// Present with score >= 0.75.
    High,
}

/// Tentative layout/page hint (no secondary-tab labels in corpus).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ActiveTabPage {
    /// Panel geometry matches main scoreboard table.
    Main,
    /// Panel present but atypical table geometry; could be secondary tab.
    #[serde(rename = "likely-secondary-or-unknown")]
    LikelySecondaryOrUnknown,
    /// No scoreboard panel detected.
    Unknown,
}

/// Early other-overlay hint kind.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum OtherOverlayKind {
    /// Left-edge dark grid resembling buy menu.
    BuyMenuLike,
    /// Near-black/dark transition overlay.
    DarkOrBlackOverlay,
    /// Bright gameplay scene (not a scoreboard).
    BrightGamescene,
    /// No special overlay hint.
    None,
}

/// Active tab/page layout hint.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ActiveTabHint {
    /// Tentative page hint.
    pub page: ActiveTabPage,
    /// Layout-only confidence.
    pub confidence: f64,
    /// Basis note (constant string).
    pub basis: String,
    /// Label coverage note (constant string).
    pub label_coverage: String,
    /// Explanation note.
    pub note: String,
}

/// Other overlay early hint.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OtherOverlayHint {
    /// Whether a buy-menu-like or dark/black overlay is likely.
    pub likely: bool,
    /// Overlay kind.
    pub kind: OtherOverlayKind,
    /// Hint confidence.
    pub confidence: f64,
}

/// Raw cheap visual features (ROI pixel statistics).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScoreboardFeatures {
    /// Center dark/low-chroma fraction.
    pub center_dark_low_chroma_ratio: f64,
    /// Whole-ROI dark/low-chroma fraction.
    pub all_dark_low_chroma_ratio: f64,
    /// Left margin dark/low-chroma fraction.
    pub left_margin_dark_ratio: f64,
    /// Right margin dark/low-chroma fraction.
    pub right_margin_dark_ratio: f64,
    /// Center dark minus strongest margin dark.
    pub center_dominance: f64,
    /// Center edge density.
    pub center_edge_density: f64,
    /// Whole-ROI edge density.
    pub all_edge_density: f64,
    /// Bright pixel fraction in the center box.
    pub bright_center_ratio: f64,
    /// Mean luminance (0..255).
    pub mean_luminance: f64,
    /// Mean RGB chroma (0..255).
    pub mean_chroma: f64,
    /// Panel width as fraction of ROI.
    pub panel_width_ratio: f64,
    /// Panel height as fraction of ROI.
    pub panel_height_ratio: f64,
    /// Panel center x fraction.
    pub panel_center_x: f64,
    /// Dark fill inside the panel box.
    pub panel_dark_fill: f64,
    /// Fraction of rows with signal above threshold.
    pub row_active_fraction: f64,
    /// Fraction of columns with signal above threshold.
    pub column_active_fraction: f64,
    /// Row peak count.
    pub row_peak_count: usize,
    /// Row band count.
    pub row_band_count: usize,
    /// Column band count.
    pub column_band_count: usize,
}

/// Presence score components (all 0..=1, rounded to 3 decimals).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScoreboardComponents {
    /// Center dark fraction component.
    pub center_dark: f64,
    /// Center dominance component.
    pub dominance: f64,
    /// Edge/text density component.
    pub edge_detail: f64,
    /// Panel width component.
    pub panel_width: f64,
    /// Panel height component.
    pub panel_height: f64,
    /// Horizontal centering component.
    pub centered: f64,
    /// Panel fill component.
    pub panel_fill: f64,
    /// Left margin clear component.
    pub left_clear: f64,
    /// Right margin clear component.
    pub right_clear: f64,
    /// Geometric mean of left/right clear.
    pub side: f64,
    /// Row table component.
    pub row_table: f64,
    /// Column table component.
    pub column_table: f64,
    /// Combined table component.
    pub table: f64,
    /// Non-black frame component.
    pub not_black: f64,
    /// Weighted geometric mean of components.
    pub geometric: f64,
    /// Minimum component (bottleneck).
    pub bottleneck: f64,
}

/// Result of analyzing a scoreboard ROI crop.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScoreboardRoiDetection {
    /// Input ROI dimensions.
    pub roi_size: Size,
    /// Presence decision (`score >= threshold`).
    pub presence: bool,
    /// Rounded presence score.
    pub presence_score: f64,
    /// Threshold used.
    pub presence_threshold: f64,
    /// Presence confidence (semantics depend on presence).
    pub presence_confidence: f64,
    /// Presence level bucket.
    pub presence_level: PresenceLevel,
    /// Coarse panel box.
    pub panel_box: PanelBox,
    /// Main content vertical band.
    pub main_content_band: MainContentBand,
    /// Rough row bands.
    #[serde(default)]
    pub row_bands: Vec<RowBand>,
    /// Rough column bands.
    #[serde(default)]
    pub column_bands: Vec<ColumnBand>,
    /// Row peak count.
    pub row_peak_count: usize,
    /// Row band count.
    pub row_band_count: usize,
    /// Column band count.
    pub column_band_count: usize,
    /// Raw visual features.
    pub features: ScoreboardFeatures,
    /// Score components.
    pub components: ScoreboardComponents,
    /// Tentative active tab/page layout hint.
    pub active_tab_hint: ActiveTabHint,
    /// Early other-overlay hint.
    pub other_overlay_hint: OtherOverlayHint,
    /// Human-readable feature/score explanation lines.
    #[serde(default)]
    pub explanation: Vec<String>,
}

/// ROI calibration margins in pixels.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MarginsPx {
    /// Left margin.
    pub left: i64,
    /// Top margin.
    pub top: i64,
    /// Right margin.
    pub right: i64,
    /// Bottom margin.
    pub bottom: i64,
}

/// Panel margins in normalized ROI units.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NormalizedMargins {
    /// Left margin.
    pub left: f64,
    /// Right margin.
    pub right: f64,
    /// Top margin.
    pub top: f64,
    /// Bottom margin.
    pub bottom: f64,
}

/// Default-ROI / standalone-ROI calibration metadata.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RoiCalibration {
    /// Default layout profile identifier.
    pub default_profile: String,
    /// Default normalized scoreboard ROI (full-frame mode only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_roi_normalized: Option<NormalizedBox>,
    /// Input ROI normalized box (`0,0,1,1` standalone mode only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_roi_normalized: Option<NormalizedBox>,
    /// ROI crop box in source pixels (full-frame mode only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roi_box_px: Option<FrameBoxPx>,
    /// Panel margins relative to default ROI pixels (full-frame mode).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_roi_margins_px: Option<MarginsPx>,
    /// Panel margins in input ROI normalized units (standalone mode).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel_margins_in_roi_normalized: Option<NormalizedMargins>,
    /// Panel center offset from ROI center (normalized).
    pub panel_center_offset_from_roi_center_norm: NormalizedBoxCoordinates,
    /// Calibration hint string.
    pub hint: String,
}

/// Normalized center offset `x/y`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NormalizedBoxCoordinates {
    /// X offset.
    pub x: f64,
    /// Y offset.
    pub y: f64,
}

/// Source-frame mapping metadata for an ROI detection result.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScoreboardSourceMapping {
    /// Panel box in source frame pixels.
    pub panel_box_source_px: SourcePixelBox,
    /// Panel box normalized to the full frame (only if frame/roc box known).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel_box_frame_normalized: Option<NormalizedBox>,
    /// Calibration metadata.
    pub roi_calibration: RoiCalibration,
}

/// Result of full-frame detection.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScoreboardFullFrameDetection {
    /// Input kind (`fullframe`).
    pub input_kind: ScoreboardInputKind,
    /// Frame dimensions.
    pub frame_size: Size,
    /// Cropped default-ROI box in frame pixels.
    pub roi_crop_box_px: FrameBoxPx,
    /// ROI detection result.
    pub roi_detection: ScoreboardRoiDetection,
    /// Panel box in source frame pixels.
    pub panel_box_source_px: SourcePixelBox,
    /// Panel box normalized to the full frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel_box_frame_normalized: Option<NormalizedBox>,
    /// Calibration metadata.
    pub roi_calibration: RoiCalibration,
}

/// Result of ROI-mode `detect_image`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScoreboardRoiInputDetection {
    /// Input kind (`roi`).
    pub input_kind: ScoreboardInputKind,
    /// Source ROI origin supplied by caller.
    pub roi_origin: Point,
    /// ROI detection result.
    pub roi_detection: ScoreboardRoiDetection,
    /// Panel box in source frame pixels.
    pub panel_box_source_px: SourcePixelBox,
    /// Standalone mapping calibration metadata.
    pub roi_calibration: RoiCalibration,
}

/// High-level detection result (ROI or full-frame variant).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum ScoreboardImageDetection {
    /// Full-frame mode.
    FullFrame(ScoreboardFullFrameDetection),
    /// ROI crop mode.
    Roi(ScoreboardRoiInputDetection),
}

impl ScoreboardImageDetection {
    /// ROI detection payload regardless of mode.
    pub fn roi_detection(&self) -> &ScoreboardRoiDetection {
        match self {
            ScoreboardImageDetection::FullFrame(d) => &d.roi_detection,
            ScoreboardImageDetection::Roi(d) => &d.roi_detection,
        }
    }

    /// Input kind tag.
    pub fn input_kind(&self) -> ScoreboardInputKind {
        match self {
            ScoreboardImageDetection::FullFrame(_) => ScoreboardInputKind::FullFrame,
            ScoreboardImageDetection::Roi(_) => ScoreboardInputKind::Roi,
        }
    }
}

/// Default normalized scoreboard ROI matching `layout.rs`.
pub fn default_roi_normalized() -> NormalizedRect {
    NormalizedRect::new(
        DEFAULT_ROI_X as f32,
        DEFAULT_ROI_Y as f32,
        DEFAULT_ROI_W as f32,
        DEFAULT_ROI_H as f32,
    )
}

fn clamp(value: f64, low: f64, high: f64) -> f64 {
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
        clamp((value - low) / (high - low), 0.0, 1.0)
    }
}

fn round_ties(value: f64, digits: i32) -> f64 {
    let factor = 10_f64.powi(digits);
    (value * factor).round_ties_even() / factor
}

fn round3(value: f64) -> f64 {
    round_ties(value, 3)
}

fn round4(value: f64) -> f64 {
    round_ties(value, 4)
}

fn py_round(value: f64) -> f64 {
    value.round_ties_even()
}

fn py_floor_round9(value: f64) -> f64 {
    round_ties(value, 9).floor()
}

fn py_ceil_round9(value: f64) -> f64 {
    round_ties(value, 9).ceil()
}

/// Mirror `layout.rs`/Python normalized-rect pixel conversion.
pub fn normalized_rect_to_pixels(norm: &NormalizedRect, frame_w: u32, frame_h: u32) -> FrameBoxPx {
    normalized_values_to_pixels(
        norm.x as f64,
        norm.y as f64,
        norm.w as f64,
        norm.h as f64,
        frame_w,
        frame_h,
    )
}

fn normalized_values_to_pixels(
    nx: f64,
    ny: f64,
    nw: f64,
    nh: f64,
    frame_w: u32,
    frame_h: u32,
) -> FrameBoxPx {
    let fw = frame_w as f64;
    let fh = frame_h as f64;
    let x0 = py_floor_round9(clamp(nx, 0.0, 1.0) * fw);
    let y0 = py_floor_round9(clamp(ny, 0.0, 1.0) * fh);
    let x1 = py_ceil_round9(clamp(nx + nw, 0.0, 1.0) * fw);
    let y1 = py_ceil_round9(clamp(ny + nh, 0.0, 1.0) * fh);
    let x = (x0 as i64).clamp(0, frame_w.saturating_sub(1) as i64);
    let y = (y0 as i64).clamp(0, frame_h.saturating_sub(1) as i64);
    let right = (x1 as i64).clamp(x + 1, frame_w as i64);
    let bottom = (y1 as i64).clamp(y + 1, frame_h as i64);
    FrameBoxPx {
        x: x as u32,
        y: y as u32,
        w: (right - x) as u32,
        h: (bottom - y) as u32,
        right: right as u32,
        bottom: bottom as u32,
    }
}

/// Best-effort auto distinction between full frame and scoreboard ROI.
pub fn infer_input_kind(image: &ScoreboardImage) -> ScoreboardInputKind {
    let w = image.width;
    let h = image.height;
    let aspect = w as f64 / h.max(1) as f64;
    if w >= 900 && h >= 500 && (aspect - 16.0 / 9.0).abs() <= 0.08 {
        ScoreboardInputKind::FullFrame
    } else {
        ScoreboardInputKind::Roi
    }
}

/// Convert RGB pixel channels to Pillow-style BT.601 luma (fixed point).
fn rgb_to_luma(r: u8, g: u8, b: u8) -> u8 {
    let value = (r as u32 * 19595 + g as u32 * 38470 + b as u32 * 7471 + 0x8000) >> 16;
    value.min(255) as u8
}

// Pillow's resampling pipeline uses a separable two-pass triangle filter with
// coefficients normalized and quantized to 22-bit fixed point
// (`PRECISION_BITS = 32 - 8 - 2`), rounding each intermediate 8-bit pass with
// `(sum + (1 << 21)) >> 22`. The Python prototype delegates downsampling to
// Pillow, so a joint float 2D filter is within ~1 LSB per channel but flips
// dark-mask pixels near thresholds; mirroring Pillow's passes keeps analysis
// grids, panel/band thresholds and presence scores deterministic across both.
const PILLOW_RESAMPLE_PRECISION_BITS: u32 = 22;
const PILLOW_RESAMPLE_ONE: i64 = 1 << PILLOW_RESAMPLE_PRECISION_BITS;
const PILLOW_RESAMPLE_HALF: i64 = 1 << (PILLOW_RESAMPLE_PRECISION_BITS - 1);

fn pillow_round_to_u8(sum: i64) -> u8 {
    ((sum + PILLOW_RESAMPLE_HALF) >> PILLOW_RESAMPLE_PRECISION_BITS).clamp(0, 255) as u8
}

/// Bilinear resampling matching Pillow's triangle-filter fixed-point pipeline
/// (support 1.0, antialiasing support scaled for downsampling) for RGB8.
fn resample_rgb_bilinear(src: &[u8], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u8> {
    if sw == dw && sh == dh {
        return src.to_vec();
    }
    let xscale = sw as f64 / dw as f64;
    let yscale = sh as f64 / dh as f64;
    let x_weights = build_bilinear_weights(sw, dw, xscale);
    let y_weights = build_bilinear_weights(sh, dh, yscale);

    // Horizontal pass: (sw, sh) -> (dw, sh), rounded to 8-bit like Pillow.
    let mut tmp = vec![0u8; dw * sh * 3];
    for sy in 0..sh {
        let row_base = sy * sw * 3;
        for (dx, xcon) in x_weights.iter().enumerate() {
            let mut sums = [0i64; 3];
            for &(sx, q) in xcon {
                let idx = row_base + sx * 3;
                sums[0] += src[idx] as i64 * q;
                sums[1] += src[idx + 1] as i64 * q;
                sums[2] += src[idx + 2] as i64 * q;
            }
            let out_idx = (sy * dw + dx) * 3;
            for c in 0..3 {
                tmp[out_idx + c] = pillow_round_to_u8(sums[c]);
            }
        }
    }

    // Vertical pass: (dw, sh) -> (dw, dh).
    let mut out = vec![0u8; dw * dh * 3];
    for (dy, ycon) in y_weights.iter().enumerate() {
        for dx in 0..dw {
            let mut sums = [0i64; 3];
            for &(sy, q) in ycon {
                let idx = (sy * dw + dx) * 3;
                sums[0] += tmp[idx] as i64 * q;
                sums[1] += tmp[idx + 1] as i64 * q;
                sums[2] += tmp[idx + 2] as i64 * q;
            }
            let out_idx = (dy * dw + dx) * 3;
            for c in 0..3 {
                out[out_idx + c] = pillow_round_to_u8(sums[c]);
            }
        }
    }
    out
}

fn build_bilinear_weights(
    src_len: usize,
    dst_len: usize,
    scale: f64,
) -> Vec<Vec<(usize, i64)>> {
    let filterscale = scale.max(1.0);
    let support = filterscale;
    let mut result = Vec::with_capacity(dst_len);
    for j in 0..dst_len {
        let center = (j as f64 + 0.5) * scale;
        let xmin = ((center - support + 0.5) as i64).clamp(0, src_len as i64) as usize;
        let xmax = ((center + support + 0.5) as i64).clamp(0, src_len as i64) as usize;
        let mut entries: Vec<(usize, f64)> = Vec::new();
        let mut sum = 0.0f64;
        for i in xmin..xmax {
            let dist = ((i as f64 + 0.5) - center).abs();
            let weight = 1.0 - dist / filterscale;
            if weight > 0.0 {
                entries.push((i, weight));
                sum += weight;
            }
        }
        let mut quantized: Vec<(usize, i64)> = Vec::new();
        if entries.is_empty() || sum <= 0.0 {
            let clamped = ((center - 0.5).floor() as i64).clamp(0, src_len as i64 - 1) as usize;
            quantized.push((clamped, PILLOW_RESAMPLE_ONE));
        } else {
            for (i, weight) in entries {
                let q = ((weight / sum) * PILLOW_RESAMPLE_ONE as f64 + 0.5) as i64;
                if q > 0 {
                    quantized.push((i, q));
                }
            }
        }
        result.push(quantized);
    }
    result
}
struct AnalysisGrid {
    luma: Vec<u8>,
    chroma: Vec<u8>,
    dark: Vec<u8>,
    edge: Vec<u8>,
    bright: Vec<u8>,
    w: usize,
    h: usize,
}

fn build_analysis_grid(image: &ScoreboardImage) -> AnalysisGrid {
    let roi_w = image.width as usize;
    let roi_h = image.height as usize;
    let w = ANALYSIS_WIDTH as usize;
    let h =
        ((w as f64 * roi_h as f64 / roi_w.max(1) as f64).round_ties_even() as i64).max(1) as usize;

    let rgb: Vec<u8> = match image.format {
        ScoreboardPixelFormat::Rgb8 => image.pixels.clone(),
        ScoreboardPixelFormat::Gray8 => {
            let mut out = Vec::with_capacity(roi_w * roi_h * 3);
            for &v in &image.pixels {
                out.extend_from_slice(&[v, v, v]);
            }
            out
        }
    };
    let sm = resample_rgb_bilinear(&rgb, roi_w, roi_h, w, h);
    let mut luma = vec![0u8; w * h];
    let mut chroma = vec![0u8; w * h];
    let mut dark = vec![0u8; w * h];
    let mut edge = vec![0u8; w * h];
    let mut bright = vec![0u8; w * h];
    for i in 0..w * h {
        let r = sm[i * 3];
        let g = sm[i * 3 + 1];
        let b = sm[i * 3 + 2];
        luma[i] = rgb_to_luma(r, g, b);
        chroma[i] = r.max(g).max(b) - r.min(g).min(b);
        if (luma[i] as f64) < DARK_LUMA_MAX && (chroma[i] as f64) < DARK_CHROMA_MAX {
            dark[i] = 255;
        }
        if luma[i] > BRIGHT_LUMA_THRESHOLD {
            bright[i] = 255;
        }
    }
    for y in 0..h {
        for x in 0..w {
            let idx = y * w + x;
            let gx = if x + 1 < w {
                (luma[idx] as i32 - luma[idx + 1] as i32).unsigned_abs()
            } else {
                0
            };
            let gy = if y + 1 < h {
                (luma[idx] as i32 - luma[idx + w] as i32).unsigned_abs()
            } else {
                0
            };
            let mag = (gx + gy).min(255);
            edge[idx] = if (mag as f64) > EDGE_THRESHOLD {
                255
            } else {
                0
            };
        }
    }
    AnalysisGrid {
        luma,
        chroma,
        dark,
        edge,
        bright,
        w,
        h,
    }
}

fn box_frac(x0: f64, y0: f64, x1: f64, y1: f64, w: usize, h: usize) -> (i64, i64, i64, i64) {
    (
        (x0 * w as f64) as i64,
        (y0 * h as f64) as i64,
        (x1 * w as f64) as i64,
        (y1 * h as f64) as i64,
    )
}

fn mean_mask(mask: &[u8], w: usize, h: usize, box_: (i64, i64, i64, i64)) -> f64 {
    let x0 = box_.0.max(0).min(w as i64) as usize;
    let y0 = box_.1.max(0).min(h as i64) as usize;
    let x1 = box_.2.max(0).min(w as i64) as usize;
    let y1 = box_.3.max(0).min(h as i64) as usize;
    if x1 <= x0 || y1 <= y0 {
        return 0.0;
    }
    let mut sum = 0u64;
    for y in y0..y1 {
        let row = y * w;
        for x in x0..x1 {
            sum += mask[row + x] as u64;
        }
    }
    let count = (x1 - x0) as u64 * (y1 - y0) as u64;
    (sum as f64 / count as f64) / 255.0
}

fn mean_u8(values: &[u8]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let sum: u64 = values.iter().map(|&v| v as u64).sum();
    sum as f64 / values.len() as f64
}

fn segments_from_profile(profile: &[f64], threshold: f64, min_len: usize) -> Vec<(usize, usize)> {
    let mut segs = Vec::new();
    let mut start: Option<usize> = None;
    for (i, &value) in profile.iter().enumerate() {
        let active = value >= threshold;
        if active && start.is_none() {
            start = Some(i);
        } else if !active {
            if let Some(s) = start {
                if i - s >= min_len {
                    segs.push((s, i - 1));
                }
                start = None;
            }
        }
    }
    if let Some(s) = start {
        if profile.len() - s >= min_len {
            segs.push((s, profile.len() - 1));
        }
    }
    segs
}

// Pillow BOX collapse to one output pixel uses the same 22-bit fixed-point
// coefficient normalization/rounding as bilinear, not a plain float average;
// e.g. 92 white pixels out of a 184-row mask collapse to 127 (not 128).
fn pillow_box_weight(count: usize) -> i64 {
    let count = count.max(1);
    (((PILLOW_RESAMPLE_ONE as f64) / count as f64) + 0.5).floor() as i64
}

/// BOX resize collapsing a horizontal span of each row to one averaged byte.
fn box_average_rows(mask: &[u8], w: usize, x0: usize, x1: usize, y0: usize, y1: usize) -> Vec<u8> {
    let span = in_clamped_range(x0, x1, w);
    let count = span.len().max(1);
    let q = pillow_box_weight(count);
    let mut out = Vec::with_capacity(y1 - y0);
    for y in y0..y1 {
        let row = y * w;
        let mut sum = 0i64;
        for x in in_clamped_range(x0, x1, w) {
            sum += mask[row + x] as i64;
        }
        out.push(pillow_round_to_u8(sum * q));
    }
    out
}

/// BOX resize collapsing a vertical span of each column to one averaged byte.
fn box_average_cols(mask: &[u8], w: usize, x0: usize, x1: usize, y0: usize, y1: usize) -> Vec<u8> {
    let count = y1.saturating_sub(y0).max(1);
    let q = pillow_box_weight(count);
    let mut out = Vec::with_capacity(x1 - x0);
    for x in x0..x1 {
        let mut sum = 0i64;
        for y in y0..y1 {
            sum += mask[y * w + x] as i64;
        }
        out.push(pillow_round_to_u8(sum * q));
    }
    out
}
fn in_clamped_range(start: usize, end: usize, len: usize) -> std::ops::Range<usize> {
    let s = start.min(len);
    let e = end.min(len).max(s);
    s..e
}

fn window_average(profile: &[f64]) -> Vec<f64> {
    let n = profile.len();
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let lo = i.saturating_sub(1);
        let hi = (i + 2).min(n);
        let slice = &profile[lo..hi];
        let sum: f64 = slice.iter().sum();
        out.push(sum / slice.len().max(1) as f64);
    }
    out
}

/// Analyze a scoreboard ROI crop (or a crop produced from a full frame).
pub fn detect_roi_image(
    image: &ScoreboardImage,
    config: &ScoreboardDetectorConfig,
) -> Result<ScoreboardRoiDetection, ScoreboardDetectorError> {
    image.validate()?;
    config.validate()?;
    let threshold = config.presence_threshold;
    let roi_w = image.width as usize;
    let roi_h = image.height as usize;
    let grid = build_analysis_grid(image);
    let AnalysisGrid {
        luma,
        chroma,
        dark,
        edge,
        bright,
        w,
        h,
    } = grid;

    let core_box = box_frac(CORE_BOX.0, CORE_BOX.1, CORE_BOX.2, CORE_BOX.3, w, h);
    let left_box = box_frac(
        LEFT_MARGIN_BOX.0,
        LEFT_MARGIN_BOX.1,
        LEFT_MARGIN_BOX.2,
        LEFT_MARGIN_BOX.3,
        w,
        h,
    );
    let right_box = box_frac(
        RIGHT_MARGIN_BOX.0,
        RIGHT_MARGIN_BOX.1,
        RIGHT_MARGIN_BOX.2,
        RIGHT_MARGIN_BOX.3,
        w,
        h,
    );
    let center_dark = mean_mask(&dark, w, h, core_box);
    let left_dark = mean_mask(&dark, w, h, left_box);
    let right_dark = mean_mask(&dark, w, h, right_box);
    let dominance = center_dark - left_dark.max(right_dark);
    let center_edge = mean_mask(&edge, w, h, core_box);
    let all_edge = mean_mask(&edge, w, h, (0, 0, w as i64, h as i64));
    let all_dark = mean_mask(&dark, w, h, (0, 0, w as i64, h as i64));
    let mean_luma = mean_u8(&luma);
    let mean_chroma = mean_u8(&chroma);
    let bright_core = mean_mask(&bright, w, h, core_box);

    // --- Coarse panel bounds from column/row dark profiles. -----------------
    let y0c = (0.05 * h as f64) as usize;
    let y1c = (0.95 * h as f64) as usize;
    let col_end = (y0c + 1).max(y1c).min(h);
    let col_width_start = y0c.min(col_end.saturating_sub(1));
    let col_raw_u8 = box_average_cols(&dark, w, 0, w, col_width_start, col_end);
    let col_raw: Vec<f64> = col_raw_u8.iter().map(|&v| v as f64 / 255.0).collect();
    let mut col_f = vec![0.0f64; w];
    for x in 0..w {
        let lo = x.saturating_sub(2);
        let hi = (x + 3).min(w);
        let slice = &col_raw[lo..hi];
        col_f[x] = slice.iter().sum::<f64>() / slice.len().max(1) as f64;
    }

    let mut cx: Option<usize> = Some(w / 2);
    if col_f[w / 2] < PANEL_COLUMN_DARK_THRESHOLD {
        let start = (0.35 * w as f64) as usize;
        let end = ((0.65 * w as f64) as usize).min(w);
        let mut best: Option<(usize, f64)> = None;
        for x in start..end {
            if col_f[x] >= PANEL_COLUMN_DARK_THRESHOLD {
                let dist = (x as f64 - w as f64 / 2.0).abs();
                match best {
                    None => best = Some((x, dist)),
                    Some((_, best_dist)) if dist < best_dist => best = Some((x, dist)),
                    _ => {}
                }
            }
        }
        cx = best.map(|(x, _)| x);
    }
    let (x0, x1) = match cx {
        Some(center) => {
            let mut x0 = center;
            let mut x1 = center;
            while x0 > 0 && col_f[x0 - 1] >= PANEL_COLUMN_DARK_THRESHOLD {
                x0 -= 1;
            }
            while x1 + 1 < w && col_f[x1 + 1] >= PANEL_COLUMN_DARK_THRESHOLD {
                x1 += 1;
            }
            (x0, x1)
        }
        None => ((0.10 * w as f64) as usize, (0.90 * w as f64) as usize),
    };

    let px0 = x0.min(w.saturating_sub(1));
    let px1 = (x1 + 1).min(w).max(px0 + 1);
    let row_dark_u8 = box_average_rows(&dark, w, px0, px1, 0, h);
    let row_dark_profile: Vec<f64> = row_dark_u8.iter().map(|&v| v as f64 / 255.0).collect();
    let row_intervals = segments_from_profile(&row_dark_profile, PANEL_ROW_DARK_THRESHOLD, 1);
    let (ry0, ry1) = if !row_intervals.is_empty() {
        let cy = h / 2;
        let mut best = row_intervals[0];
        let mut best_key = (best.0 <= cy && cy <= best.1, best.1.saturating_sub(best.0));
        for &iv in row_intervals.iter().skip(1) {
            let key = (iv.0 <= cy && cy <= iv.1, iv.1.saturating_sub(iv.0));
            if key > best_key {
                best = iv;
                best_key = key;
            }
        }
        (best.0, best.1)
    } else {
        (0, h - 1)
    };

    let panel_x0n = x0 as f64 / w as f64;
    let panel_y0n = ry0 as f64 / h as f64;
    let panel_x1n = (x1 + 1) as f64 / w as f64;
    let panel_y1n = (ry1 + 1) as f64 / h as f64;
    let panel_w = panel_x1n - panel_x0n;
    let panel_h = panel_y1n - panel_y0n;
    let panel_center_x = (panel_x0n + panel_x1n) / 2.0;
    let panel_dark_box = (
        (panel_x0n * w as f64) as i64,
        (panel_y0n * h as f64) as i64,
        ((panel_x1n * w as f64) as i64).max(1),
        ((panel_y1n * h as f64) as i64).max(1),
    );
    let panel_dark = mean_mask(&dark, w, h, panel_dark_box);

    // --- Rough table row/column segmentation hints inside the panel. -------
    let mut inner_x0 = ((panel_x0n * w as f64) as i64).max((0.17 * w as f64) as i64);
    let mut inner_x1 = ((panel_x1n * w as f64) as i64).min((0.83 * w as f64) as i64);
    let mut inner_y0 = ((panel_y0n * h as f64) as i64).max((0.03 * h as f64) as i64);
    let mut inner_y1 = ((panel_y1n * h as f64) as i64).min((0.97 * h as f64) as i64);
    if inner_x1 <= inner_x0 + 2 {
        inner_x0 = (0.17 * w as f64) as i64;
        inner_x1 = (0.83 * w as f64) as i64;
    }
    if inner_y1 <= inner_y0 + 2 {
        inner_y0 = (0.03 * h as f64) as i64;
        inner_y1 = (0.97 * h as f64) as i64;
    }
    let ix0 = inner_x0.clamp(0, w as i64 - 1) as usize;
    let mut ix1 = inner_x1.clamp(0, w as i64) as usize;
    if ix1 <= ix0 {
        ix1 = (ix0 + 1).min(w);
    }
    let iy0 = inner_y0.clamp(0, h as i64 - 1) as usize;
    let mut iy1 = inner_y1.clamp(0, h as i64) as usize;
    if iy1 <= iy0 {
        iy1 = (iy0 + 1).min(h);
    }

    let row_edge = box_average_rows(&edge, w, ix0, ix1, iy0, iy1);
    let row_bright = box_average_rows(&bright, w, ix0, ix1, iy0, iy1);
    let raw_row_sig: Vec<f64> = row_edge
        .iter()
        .zip(row_bright.iter())
        .map(|(&re, &br)| (re as f64 / 255.0).max((br as f64 / 255.0) * 1.5))
        .collect();
    let row_sig = window_average(&raw_row_sig);
    let row_segments = segments_from_profile(&row_sig, ROW_SIGNAL_THRESHOLD, 2);
    let mut row_peaks: Vec<usize> = Vec::new();
    if row_sig.len() >= 3 {
        for i in 1..row_sig.len() - 1 {
            if row_sig[i] >= row_sig[i - 1] && row_sig[i] > row_sig[i + 1] && row_sig[i] > 0.06 {
                if row_peaks.is_empty() || i - *row_peaks.last().unwrap() >= 3 {
                    row_peaks.push(i);
                } else {
                    let last = *row_peaks.last().unwrap();
                    if row_sig[i] > row_sig[last] {
                        *row_peaks.last_mut().unwrap() = i;
                    }
                }
            }
        }
    }
    let row_active = row_sig
        .iter()
        .filter(|&&v| v > ROW_SIGNAL_THRESHOLD)
        .count() as f64
        / row_sig.len().max(1) as f64;

    let col_edge = box_average_cols(&edge, w, ix0, ix1, iy0, iy1);
    let col_bright = box_average_cols(&bright, w, ix0, ix1, iy0, iy1);
    let raw_col_sig: Vec<f64> = col_edge
        .iter()
        .zip(col_bright.iter())
        .map(|(&ce, &cb)| (ce as f64 / 255.0).max((cb as f64 / 255.0) * 1.5))
        .collect();
    let col_sig = window_average(&raw_col_sig);
    let col_segments = segments_from_profile(&col_sig, COLUMN_SIGNAL_THRESHOLD, 2);
    let col_active = col_sig
        .iter()
        .filter(|&&v| v > COLUMN_SIGNAL_THRESHOLD)
        .count() as f64
        / col_sig.len().max(1) as f64;

    // Convert segmentation hints back to ROI-normalized coordinates (+ px).
    let row_bands: Vec<RowBand> = row_segments
        .iter()
        .map(|&(s, e)| {
            let y0n = (iy0 + s) as f64 / h as f64;
            let y1n = (iy0 + e + 1) as f64 / h as f64;
            let peak = row_sig[s..=e]
                .iter()
                .copied()
                .fold(f64::NEG_INFINITY, f64::max);
            RowBand {
                y0: round4(y0n),
                y1: round4(y1n),
                y0_px: py_round(y0n * roi_h as f64).max(0.0) as u32,
                y1_px: py_round(y1n * roi_h as f64).max(0.0) as u32,
                peak: round3(peak),
            }
        })
        .collect();
    let column_bands: Vec<ColumnBand> = col_segments
        .iter()
        .map(|&(s, e)| {
            let x0n = (ix0 + s) as f64 / w as f64;
            let x1n = (ix0 + e + 1) as f64 / w as f64;
            let peak = col_sig[s..=e]
                .iter()
                .copied()
                .fold(f64::NEG_INFINITY, f64::max);
            ColumnBand {
                x0: round4(x0n),
                x1: round4(x1n),
                x0_px: py_round(x0n * roi_w as f64).max(0.0) as u32,
                x1_px: py_round(x1n * roi_w as f64).max(0.0) as u32,
                peak: round3(peak),
            }
        })
        .collect();

    // --- Presence scoring (conservative, continuous, transparent). ----------
    let c_center_dark = ramp(center_dark, 0.55, 0.90);
    let c_dominance = ramp(dominance, 0.05, 0.42);
    let c_edge = ramp(center_edge, 0.060, 0.150) * (1.0 - ramp(center_edge, 0.20, 0.28));
    let c_width = ramp(panel_w, 0.40, 0.73) * (1.0 - ramp(panel_w, 0.94, 1.00));
    let c_height = ramp(panel_h, 0.45, 0.85);
    let c_centered = 1.0 - ramp((panel_center_x - 0.5).abs(), 0.015, 0.090);
    let c_fill = ramp(panel_dark, 0.55, 0.90);
    let c_left = 1.0 - ramp(left_dark, 0.52, 0.90);
    let c_right = 1.0 - ramp(right_dark, 0.62, 0.95);
    let c_side = (0.0f64).max(c_left * c_right).sqrt();
    let c_row_table = ramp(row_active, 0.30, 0.68) * (1.0 - ramp(row_active, 0.80, 0.93));
    let c_col_table = ramp(col_active, 0.25, 0.60) * (1.0 - ramp(col_active, 0.80, 0.92));
    let c_table = 0.5 * (c_row_table + c_col_table);
    let c_not_black = 1.0 - ramp(1.0 - mean_luma / 255.0, 0.90, 0.985);

    let weighted = [
        (c_center_dark, 0.20),
        (c_dominance, 0.15),
        (c_edge, 0.15),
        (c_width, 0.10),
        (c_height, 0.08),
        (c_centered, 0.08),
        (c_fill, 0.08),
        (c_side, 0.06),
        (c_table, 0.08),
        (c_not_black, 0.02),
    ];
    let mut geometric = 1.0f64;
    for &(value, weight) in &weighted {
        if value <= 0.0 {
            geometric = 0.0;
            break;
        }
        geometric *= value.powf(weight);
    }
    let bottleneck = c_center_dark
        .min(c_dominance)
        .min(c_edge)
        .min(c_width)
        .min(c_height)
        .min(c_centered)
        .min(c_fill)
        .min(c_side)
        .min(c_table)
        .min(c_not_black);
    let score = round3(clamp(
        0.60 * geometric + 0.40 * (0.0f64).max(geometric * bottleneck).sqrt(),
        0.0,
        1.0,
    ));

    let presence = score >= threshold;
    let (confidence, level) = if presence {
        let conf = round3(clamp(
            0.55 + 0.45 * (score - threshold) / (1.0 - threshold).max(1e-6),
            0.0,
            1.0,
        ));
        let level = if score >= 0.75 {
            PresenceLevel::High
        } else {
            PresenceLevel::Medium
        };
        (conf, level)
    } else {
        let conf = round3(clamp(1.0 - score / threshold.max(1e-6), 0.0, 1.0));
        let level = if score >= threshold * 0.75 {
            PresenceLevel::Borderline
        } else {
            PresenceLevel::Low
        };
        (conf, level)
    };

    // --- Other overlay early hint (independent from scoreboard presence). ---
    let touches_left = panel_x0n < 0.06;
    let buy_menu_like = (!presence)
        && touches_left
        && left_dark >= 0.85
        && center_dark >= 0.80
        && center_edge >= 0.06
        && all_dark >= 0.65
        && panel_h >= 0.85
        && panel_y0n <= 0.05;
    let dark_overlay_like =
        (!presence) && (mean_luma < 18.0 || (all_dark >= 0.92 && center_edge < 0.04));
    let (other_kind, other_conf) = if buy_menu_like {
        (
            OtherOverlayKind::BuyMenuLike,
            round3(clamp(0.5 + 0.5 * ramp(left_dark, 0.85, 0.97), 0.0, 1.0)),
        )
    } else if dark_overlay_like {
        (
            OtherOverlayKind::DarkOrBlackOverlay,
            round3(clamp(
                (1.0 - mean_luma / 25.0).max(ramp(all_dark, 0.88, 0.97)),
                0.0,
                1.0,
            )),
        )
    } else if (!presence) && mean_luma > 130.0 && center_edge > 0.20 {
        (OtherOverlayKind::BrightGamescene, 0.3)
    } else {
        (OtherOverlayKind::None, 0.0)
    };
    let other_likely = buy_menu_like || dark_overlay_like;

    // --- Tentative active tab/page hint. ------------------------------------
    let table_like_main = presence
        && (8..=22).contains(&row_peaks.len())
        && (2..=14).contains(&row_segments.len())
        && (0.45..=0.80).contains(&row_active)
        && (0.35..=0.80).contains(&col_active)
        && (0.60..=0.95).contains(&panel_w);
    let (page, tab_conf, tab_note) = if presence {
        if table_like_main {
            (
                ActiveTabPage::Main,
                round3(confidence * 0.80),
                "Panel matches main scoreboard table geometry (multi-row/multi-column); \
                 layout-only hint, no secondary-tab labels exist in Stage 0 corpus."
                    .to_string(),
            )
        } else {
            (
                ActiveTabPage::LikelySecondaryOrUnknown,
                round3(confidence * 0.35),
                "Panel present but table geometry is atypical; could be a secondary tab \
                 or unusual HUD layout. Layout-only guess, not verified by labels."
                    .to_string(),
            )
        }
    } else {
        let note = if other_kind != OtherOverlayKind::None {
            let kind = match other_kind {
                OtherOverlayKind::BuyMenuLike => "buy-menu-like",
                OtherOverlayKind::DarkOrBlackOverlay => "dark-or-black-overlay",
                OtherOverlayKind::BrightGamescene => "bright-gamescene",
                OtherOverlayKind::None => "none",
            };
            format!("No scoreboard panel detected; other overlay hint: {kind}")
        } else {
            "No scoreboard panel detected.".to_string()
        };
        (ActiveTabPage::Unknown, 0.0, note)
    };

    let explanation = vec![
        format!("center dark/low-chroma fraction {center_dark:.2}"),
        format!("center dominance {dominance:+.2} (left {left_dark:.2}, right {right_dark:.2})"),
        format!("center edge/text density {center_edge:.3}"),
        format!(
            "panel box x[{:.2},{:.2}] y[{:.2},{:.2}] (w {:.2}, h {:.2}, cx {:.2}, fill {:.2})",
            panel_x0n,
            panel_x1n,
            panel_y0n,
            panel_y1n,
            panel_w,
            panel_h,
            panel_center_x,
            panel_dark
        ),
        format!(
            "table hints: row peaks {}, row bands {}, row active {:.2}, col active {:.2}",
            row_peaks.len(),
            row_segments.len(),
            row_active,
            col_active
        ),
        format!(
            "score {:.2} {} threshold {:.2}",
            score,
            if presence { ">=" } else { "<" },
            threshold
        ),
    ];

    let main_content_y0 = if let Some(&(s, _)) = row_segments.first() {
        (iy0 + s) as f64 / h as f64
    } else {
        panel_y0n
    };
    let main_content_y1 = if let Some(&(_, e)) = row_segments.last() {
        (iy0 + e + 1) as f64 / h as f64
    } else {
        panel_y1n
    };

    Ok(ScoreboardRoiDetection {
        roi_size: Size {
            w: roi_w as u32,
            h: roi_h as u32,
        },
        presence,
        presence_score: score,
        presence_threshold: threshold,
        presence_confidence: confidence,
        presence_level: level,
        panel_box: PanelBox {
            normalized: NormalizedPanelBox {
                x0: round4(panel_x0n),
                y0: round4(panel_y0n),
                x1: round4(panel_x1n),
                y1: round4(panel_y1n),
            },
            px: PixelBox {
                x: py_round(panel_x0n * roi_w as f64).max(0.0) as u32,
                y: py_round(panel_y0n * roi_h as f64).max(0.0) as u32,
                w: (py_round(panel_w * roi_w as f64).max(1.0)) as u32,
                h: (py_round(panel_h * roi_h as f64).max(1.0)) as u32,
            },
        },
        main_content_band: MainContentBand {
            y0: round4(main_content_y0),
            y1: round4(main_content_y1),
            y0_px: py_round(main_content_y0 * roi_h as f64).max(0.0) as u32,
            y1_px: py_round(main_content_y1 * roi_h as f64).max(0.0) as u32,
        },
        row_bands,
        column_bands,
        row_peak_count: row_peaks.len(),
        row_band_count: row_segments.len(),
        column_band_count: col_segments.len(),
        features: ScoreboardFeatures {
            center_dark_low_chroma_ratio: round4(center_dark),
            all_dark_low_chroma_ratio: round4(all_dark),
            left_margin_dark_ratio: round4(left_dark),
            right_margin_dark_ratio: round4(right_dark),
            center_dominance: round4(dominance),
            center_edge_density: round4(center_edge),
            all_edge_density: round4(all_edge),
            bright_center_ratio: round4(bright_core),
            mean_luminance: round3(mean_luma),
            mean_chroma: round3(mean_chroma),
            panel_width_ratio: round4(panel_w),
            panel_height_ratio: round4(panel_h),
            panel_center_x: round4(panel_center_x),
            panel_dark_fill: round4(panel_dark),
            row_active_fraction: round4(row_active),
            column_active_fraction: round4(col_active),
            row_peak_count: row_peaks.len(),
            row_band_count: row_segments.len(),
            column_band_count: col_segments.len(),
        },
        components: ScoreboardComponents {
            center_dark: round3(c_center_dark),
            dominance: round3(c_dominance),
            edge_detail: round3(c_edge),
            panel_width: round3(c_width),
            panel_height: round3(c_height),
            centered: round3(c_centered),
            panel_fill: round3(c_fill),
            left_clear: round3(c_left),
            right_clear: round3(c_right),
            side: round3(c_side),
            row_table: round3(c_row_table),
            column_table: round3(c_col_table),
            table: round3(c_table),
            not_black: round3(c_not_black),
            geometric: round3(geometric),
            bottleneck: round3(bottleneck),
        },
        active_tab_hint: ActiveTabHint {
            page,
            confidence: tab_conf,
            basis: "pixel-panel/table-layout-only".to_string(),
            label_coverage: "no_secondary_tab_labels_in_corpus".to_string(),
            note: tab_note,
        },
        other_overlay_hint: OtherOverlayHint {
            likely: other_likely,
            kind: other_kind,
            confidence: other_conf,
        },
        explanation,
    })
}

/// Add source-frame panel box + default-ROI calibration metadata.
pub fn map_roi_result_to_source(
    det: &ScoreboardRoiDetection,
    roi_origin: (i64, i64),
    roi_box_px: Option<&PixelRect>,
    frame_size: Option<(u32, u32)>,
) -> ScoreboardSourceMapping {
    let (ox, oy) = roi_origin;
    let panel_local = det.panel_box.px;
    let panel_src = SourcePixelBox {
        x: ox + panel_local.x as i64,
        y: oy + panel_local.y as i64,
        w: panel_local.w,
        h: panel_local.h,
    };
    let mut normalized = None;
    let roi_calibration = if let (Some((fw, fh)), Some(roi_box)) = (frame_size, roi_box_px) {
        let fw_f = fw as f64;
        let fh_f = fh as f64;
        let norm = NormalizedBox {
            x: panel_src.x as f64 / fw_f,
            y: panel_src.y as f64 / fh_f,
            w: panel_src.w as f64 / fw_f,
            h: panel_src.h as f64 / fh_f,
        };
        let normalized_out = Some(NormalizedBox {
            x: round4(norm.x),
            y: round4(norm.y),
            w: round4(norm.w),
            h: round4(norm.h),
        });
        normalized = normalized_out;
        let (margins, hint) = if det.presence {
            let left = panel_src.x - roi_box.x as i64;
            let top = panel_src.y - roi_box.y as i64;
            let right = (roi_box.x as i64 + roi_box.w as i64) - (panel_src.x + panel_src.w as i64);
            let bottom = (roi_box.y as i64 + roi_box.h as i64) - (panel_src.y + panel_src.h as i64);
            let hint = if left >= 2 && right >= 2 {
                if top >= 2 && bottom >= 2 {
                    "panel_inside_default_roi_with_margin"
                } else {
                    "panel_centered_with_vertical_fill"
                }
            } else {
                "panel_touches_roi_left_or_right_edge"
            };
            (
                Some(MarginsPx {
                    left,
                    top,
                    right,
                    bottom,
                }),
                hint.to_string(),
            )
        } else {
            (None, "unavailable_no_panel".to_string())
        };
        RoiCalibration {
            default_profile: DEFAULT_ROI_PROFILE.to_string(),
            default_roi_normalized: Some(NormalizedBox {
                x: round4(DEFAULT_ROI_X),
                y: round4(DEFAULT_ROI_Y),
                w: round4(DEFAULT_ROI_W),
                h: round4(DEFAULT_ROI_H),
            }),
            input_roi_normalized: None,
            roi_box_px: Some(FrameBoxPx {
                x: roi_box.x,
                y: roi_box.y,
                w: roi_box.w,
                h: roi_box.h,
                right: roi_box.x + roi_box.w,
                bottom: roi_box.y + roi_box.h,
            }),
            default_roi_margins_px: margins,
            panel_margins_in_roi_normalized: None,
            panel_center_offset_from_roi_center_norm: NormalizedBoxCoordinates {
                x: round4(
                    (norm.x + norm.w / 2.0)
                        - (roi_box.x as f64 / fw_f + roi_box.w as f64 / fw_f / 2.0),
                ),
                y: round4(
                    (norm.y + norm.h / 2.0)
                        - (roi_box.y as f64 / fh_f + roi_box.h as f64 / fh_f / 2.0),
                ),
            },
            hint,
        }
    } else {
        let norm_panel = det.panel_box.normalized;
        let margins_norm = NormalizedMargins {
            left: round4(norm_panel.x0),
            right: round4(1.0 - norm_panel.x1),
            top: round4(norm_panel.y0),
            bottom: round4(1.0 - norm_panel.y1),
        };
        let local_hint = if !det.presence {
            "unavailable_no_panel"
        } else if margins_norm.left >= 0.02 && margins_norm.right >= 0.02 {
            "panel_centered_horizontally_in_roi"
        } else {
            "panel_touches_roi_left_or_right_edge"
        };
        RoiCalibration {
            default_profile: DEFAULT_ROI_PROFILE.to_string(),
            default_roi_normalized: None,
            input_roi_normalized: Some(NormalizedBox {
                x: 0.0,
                y: 0.0,
                w: 1.0,
                h: 1.0,
            }),
            roi_box_px: None,
            default_roi_margins_px: None,
            panel_margins_in_roi_normalized: Some(margins_norm),
            panel_center_offset_from_roi_center_norm: NormalizedBoxCoordinates {
                x: round4((norm_panel.x0 + norm_panel.x1 - 1.0) / 2.0),
                y: round4((norm_panel.y0 + norm_panel.y1 - 1.0) / 2.0),
            },
            hint: local_hint.to_string(),
        }
    };
    ScoreboardSourceMapping {
        panel_box_source_px: panel_src,
        panel_box_frame_normalized: normalized,
        roi_calibration,
    }
}

/// Crop the default normalized scoreboard ROI from a full frame and detect.
pub fn detect_full_frame(
    image: &ScoreboardImage,
    config: &ScoreboardDetectorConfig,
    roi_normalized: Option<&NormalizedRect>,
) -> Result<ScoreboardFullFrameDetection, ScoreboardDetectorError> {
    image.validate()?;
    config.validate()?;
    let fw = image.width;
    let fh = image.height;
    let roi_box = match roi_normalized {
        Some(norm) => normalized_rect_to_pixels(norm, fw, fh),
        None => normalized_values_to_pixels(
            DEFAULT_ROI_X,
            DEFAULT_ROI_Y,
            DEFAULT_ROI_W,
            DEFAULT_ROI_H,
            fw,
            fh,
        ),
    };
    let crop = image.crop(roi_box.to_pixel_rect())?;
    let det = detect_roi_image(&crop, config)?;
    let box_rect = roi_box.to_pixel_rect();
    let mapped = map_roi_result_to_source(
        &det,
        (roi_box.x as i64, roi_box.y as i64),
        Some(&box_rect),
        Some((fw, fh)),
    );
    Ok(ScoreboardFullFrameDetection {
        input_kind: ScoreboardInputKind::FullFrame,
        frame_size: Size { w: fw, h: fh },
        roi_crop_box_px: roi_box,
        roi_detection: det,
        panel_box_source_px: mapped.panel_box_source_px,
        panel_box_frame_normalized: mapped.panel_box_frame_normalized,
        roi_calibration: mapped.roi_calibration,
    })
}

/// Detect from a single image using auto/ROI/full-frame input mode.
pub fn detect_image(
    image: &ScoreboardImage,
    input_kind: ScoreboardInputKind,
    roi_origin: (i64, i64),
    config: &ScoreboardDetectorConfig,
) -> Result<ScoreboardImageDetection, ScoreboardDetectorError> {
    image.validate()?;
    config.validate()?;
    let kind = if input_kind == ScoreboardInputKind::Auto {
        infer_input_kind(image)
    } else {
        input_kind
    };
    if kind == ScoreboardInputKind::FullFrame {
        let det = detect_full_frame(image, config, None)?;
        Ok(ScoreboardImageDetection::FullFrame(det))
    } else {
        let det = detect_roi_image(image, config)?;
        let mapped = map_roi_result_to_source(&det, roi_origin, None, None);
        Ok(ScoreboardImageDetection::Roi(ScoreboardRoiInputDetection {
            input_kind: ScoreboardInputKind::Roi,
            roi_origin: Point {
                x: roi_origin.0,
                y: roi_origin.1,
            },
            roi_detection: det,
            panel_box_source_px: mapped.panel_box_source_px,
            roi_calibration: mapped.roi_calibration,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestRng(u64);

    impl TestRng {
        fn new(seed: u64) -> Self {
            let s = seed.wrapping_mul(0x9E3779B97F4A7C15).wrapping_add(1);
            Self(if s == 0 { 1 } else { s })
        }

        fn next_u32(&mut self) -> u32 {
            // xorshift64*
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            (x.wrapping_mul(0x2545F4914F6CDD1D) >> 32) as u32
        }

        fn range(&mut self, low: i32, high: i32) -> i32 {
            if high <= low {
                low
            } else {
                low + (self.next_u32() % (high - low) as u32) as i32
            }
        }
    }

    struct Canvas {
        w: i32,
        h: i32,
        pixels: Vec<u8>,
    }

    impl Canvas {
        fn new(w: u32, h: u32, rgb: (u8, u8, u8)) -> Self {
            let mut pixels = Vec::with_capacity(w as usize * h as usize * 3);
            for _ in 0..w * h {
                pixels.extend_from_slice(&[rgb.0, rgb.1, rgb.2]);
            }
            Self {
                w: w as i32,
                h: h as i32,
                pixels,
            }
        }

        fn set_pixel(&mut self, x: i32, y: i32, rgb: (u8, u8, u8)) {
            if x < 0 || y < 0 || x >= self.w || y >= self.h {
                return;
            }
            let idx = ((y * self.w + x) as usize) * 3;
            self.pixels[idx] = rgb.0;
            self.pixels[idx + 1] = rgb.1;
            self.pixels[idx + 2] = rgb.2;
        }

        fn fill_rect(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, rgb: (u8, u8, u8)) {
            let xa = x0.min(x1).max(0);
            let xb = x0.max(x1).min(self.w - 1);
            let ya = y0.min(y1).max(0);
            let yb = y0.max(y1).min(self.h - 1);
            for y in ya..=yb {
                for x in xa..=xb {
                    self.set_pixel(x, y, rgb);
                }
            }
        }

        fn outline_rect(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, rgb: (u8, u8, u8)) {
            let xa = x0.min(x1).max(0);
            let xb = x0.max(x1).min(self.w - 1);
            let ya = y0.min(y1).max(0);
            let yb = y0.max(y1).min(self.h - 1);
            for x in xa..=xb {
                self.set_pixel(x, ya, rgb);
                self.set_pixel(x, yb, rgb);
            }
            for y in ya..=yb {
                self.set_pixel(xa, y, rgb);
                self.set_pixel(xb, y, rgb);
            }
        }

        fn into_image(self) -> ScoreboardImage {
            ScoreboardImage::rgb(self.w as u32, self.h as u32, self.pixels).unwrap()
        }
    }

    fn synthetic_game_background(w: u32, h: u32, seed: u64) -> Canvas {
        let mut rng = TestRng::new(seed);
        let mut canvas = Canvas::new(w, h, (120, 110, 95));
        for _ in 0..36 {
            let x0 = rng.range(0, w as i32);
            let y0 = rng.range(0, h as i32);
            let dx_lo = ((w / 12) as i32).max(1);
            let dx_hi = ((w / 3) as i32).max(dx_lo + 1);
            let x1 = (x0 + rng.range(dx_lo, dx_hi)).min(w as i32);
            let dy_lo = ((h / 12) as i32).max(1);
            let dy_hi = ((h / 3) as i32).max(dy_lo + 1);
            let y1 = (y0 + rng.range(dy_lo, dy_hi)).min(h as i32);
            let color = (
                rng.range(60, 210) as u8,
                rng.range(60, 200) as u8,
                rng.range(50, 190) as u8,
            );
            canvas.fill_rect(x0, y0, x1, y1, color);
        }
        for _ in 0..(w as usize * h as usize / 40) {
            let x = rng.range(0, w as i32);
            let y = rng.range(0, h as i32);
            let color = (
                rng.range(0, 220) as u8,
                rng.range(0, 220) as u8,
                rng.range(0, 220) as u8,
            );
            canvas.set_pixel(x, y, color);
        }
        canvas
    }

    fn draw_synthetic_scoreboard(canvas: &mut Canvas, panel_norm: (f64, f64, f64, f64), rows: u32) {
        let w = canvas.w;
        let h = canvas.h;
        let x0 = (panel_norm.0 * w as f64) as i32;
        let y0 = (panel_norm.1 * h as f64) as i32;
        let x1 = (panel_norm.2 * w as f64) as i32;
        let y1 = (panel_norm.3 * h as f64) as i32;
        canvas.fill_rect(x0, y0, x1, y1, (38, 38, 40));
        canvas.fill_rect(x0, y0, x1, y0 + (h / 40).max(2), (70, 70, 72));
        let inner_x0 = x0 + (0.06 * (x1 - x0) as f64) as i32;
        let top = y0 + (0.10 * (y1 - y0) as f64) as i32;
        let span = (y1 - y0) as f64 * 0.78;
        let pitch = span / (rows + 2).max(1) as f64;
        for r in 0..rows + 2 {
            if r == rows / 2 {
                continue;
            }
            let y = top + (r as f64 * pitch) as i32;
            let hbar = ((pitch * 0.35) as i32).max(2);
            canvas.fill_rect(
                inner_x0,
                y,
                inner_x0 + (0.20 * (x1 - x0) as f64) as i32,
                y + hbar,
                (205, 205, 205),
            );
            for c in 0..6 {
                let cx = inner_x0 + ((0.48 + c as f64 * 0.085) * (x1 - x0) as f64) as i32;
                canvas.fill_rect(
                    cx,
                    y,
                    cx + ((0.045 * (x1 - x0) as f64) as i32).max(2),
                    y + hbar,
                    (190, 190, 190),
                );
            }
            canvas.fill_rect(
                inner_x0 + (0.23 * (x1 - x0) as f64) as i32,
                y,
                inner_x0 + (0.28 * (x1 - x0) as f64) as i32,
                y + hbar,
                (220, 170, 60),
            );
        }
    }

    fn draw_synthetic_buy_menu(canvas: &mut Canvas) {
        let w = canvas.w;
        let h = canvas.h;
        canvas.fill_rect(0, 0, (0.78 * w as f64) as i32, h - 1, (36, 36, 38));
        for row in 0..5 {
            for col in 0..4 {
                let x0 = (0.03 * w as f64 + col as f64 * 0.18 * w as f64) as i32;
                let y0 = (0.05 * h as f64 + row as f64 * 0.18 * h as f64) as i32;
                let x1 = x0 + (0.15 * w as f64) as i32;
                let y1 = y0 + (0.14 * h as f64) as i32;
                canvas.fill_rect(x0, y0, x1, y1, (52, 52, 54));
                canvas.outline_rect(x0, y0, x1, y1, (110, 110, 110));
                canvas.fill_rect(
                    x0 + 4,
                    y0 + 4,
                    x0 + (0.11 * w as f64) as i32,
                    y0 + 12,
                    (200, 200, 200),
                );
            }
        }
    }

    fn synthetic_scoreboard_image(w: u32, h: u32, seed: u64) -> ScoreboardImage {
        let mut canvas = synthetic_game_background(w, h, seed);
        draw_synthetic_scoreboard(&mut canvas, (0.12, 0.03, 0.88, 0.98), 10);
        canvas.into_image()
    }

    fn cfg() -> ScoreboardDetectorConfig {
        ScoreboardDetectorConfig::default()
    }

    #[test]
    fn rgb_luma_matches_pillow_reference() {
        assert_eq!(rgb_to_luma(255, 0, 0), 76);
        assert_eq!(rgb_to_luma(0, 255, 0), 150);
        assert_eq!(rgb_to_luma(0, 0, 255), 29);
        assert_eq!(rgb_to_luma(123, 45, 67), 71);
        assert_eq!(rgb_to_luma(200, 100, 50), 124);
        assert_eq!(rgb_to_luma(1, 1, 1), 1);
    }

    #[test]
    fn synthetic_game_background_rejected() {
        let img = synthetic_game_background(872, 367, 7).into_image();
        let det = detect_roi_image(&img, &cfg()).unwrap();
        assert!(
            !det.presence,
            "score={} components={:?}",
            det.presence_score, det.components
        );
        assert!(det.presence_score < DEFAULT_PRESENCE_THRESHOLD);
        assert_ne!(det.other_overlay_hint.kind, OtherOverlayKind::BuyMenuLike);
        assert_ne!(
            det.other_overlay_hint.kind,
            OtherOverlayKind::DarkOrBlackOverlay
        );
        assert_eq!(det.explanation.len(), 6);
        assert!(det.explanation.last().unwrap().contains("threshold 0.50"));
    }

    #[test]
    fn synthetic_scoreboard_accepted_with_panel_and_band_anchors() {
        let img = synthetic_scoreboard_image(872, 367, 11);
        let det = detect_roi_image(&img, &cfg()).unwrap();
        assert!(
            det.presence && det.presence_score >= DEFAULT_PRESENCE_THRESHOLD,
            "score={} comps={:?} feats={:?}",
            det.presence_score,
            det.components,
            det.features
        );
        let panel = det.panel_box.normalized;
        assert!((panel.x0 - 0.12).abs() < 0.08, "panel={panel:?}");
        assert!((panel.x1 - 0.88).abs() < 0.08, "panel={panel:?}");
        assert!(panel.y1 - panel.y0 > 0.70, "panel={panel:?}");
        assert!(det.row_band_count >= 1, "row bands={:?}", det.row_bands);
        assert!(
            det.column_band_count >= 1,
            "col bands={:?}",
            det.column_bands
        );
        assert_eq!(det.active_tab_hint.page, ActiveTabPage::Main);
        assert_eq!(det.active_tab_hint.basis, "pixel-panel/table-layout-only");
        assert_eq!(
            det.active_tab_hint.label_coverage,
            "no_secondary_tab_labels_in_corpus"
        );
        assert!(det.active_tab_hint.confidence > 0.0);
        assert!(matches!(
            det.presence_level,
            PresenceLevel::Medium | PresenceLevel::High
        ));

        // Band anchors stay ordered and inside coherent bounds.
        for band in &det.row_bands {
            assert!(band.y0 < band.y1);
            assert!(band.y0_px <= band.y1_px);
            assert!(band.peak >= ROW_SIGNAL_THRESHOLD - 1e-3);
            assert!(band.y1_px <= det.roi_size.h);
        }
        for pair in det.row_bands.windows(2) {
            assert!(pair[0].y1 <= pair[1].y0 + 1e-4);
        }
        for band in &det.column_bands {
            assert!(band.x0 < band.x1);
            assert!(band.x0_px <= band.x1_px);
            assert!(band.peak >= COLUMN_SIGNAL_THRESHOLD - 1e-3);
            assert!(band.x1_px <= det.roi_size.w);
        }
        assert!(det.main_content_band.y0 >= panel.y0 - 0.05);
        assert!(det.main_content_band.y1 <= panel.y1 + 0.05);
        assert!(det.main_content_band.y0_px <= det.main_content_band.y1_px);
        assert!(det.panel_box.px.x + det.panel_box.px.w <= det.roi_size.w);
        assert!(det.panel_box.px.y + det.panel_box.px.h <= det.roi_size.h);
        assert!(det.components.geometric > 0.0);
        assert!(det.components.bottleneck > 0.0);
        assert!(det.other_overlay_hint.kind == OtherOverlayKind::None);
    }

    #[test]
    fn synthetic_dark_frame_rejected_with_dark_overlay_hint() {
        let img = ScoreboardImage::rgb(872, 367, vec![4, 4, 6].repeat(872 * 367)).unwrap();
        let det = detect_roi_image(&img, &cfg()).unwrap();
        assert!(!det.presence);
        assert_eq!(
            det.other_overlay_hint.kind,
            OtherOverlayKind::DarkOrBlackOverlay
        );
        assert!(det.other_overlay_hint.likely);
        assert!(det.other_overlay_hint.confidence > 0.8);
        assert_eq!(det.active_tab_hint.page, ActiveTabPage::Unknown);
        assert!(det.active_tab_hint.note.contains("dark-or-black-overlay"));
        assert_eq!(det.presence_level, PresenceLevel::Low);
    }

    #[test]
    fn synthetic_buy_menu_rejected_and_flagged() {
        let mut canvas = synthetic_game_background(872, 367, 23);
        draw_synthetic_buy_menu(&mut canvas);
        let img = canvas.into_image();
        let det = detect_roi_image(&img, &cfg()).unwrap();
        assert!(
            !det.presence,
            "score={} feats={:?}",
            det.presence_score, det.features
        );
        assert_eq!(det.other_overlay_hint.kind, OtherOverlayKind::BuyMenuLike);
        assert!(det.other_overlay_hint.likely);
        assert!(det.other_overlay_hint.confidence > 0.5);
        assert_eq!(det.active_tab_hint.page, ActiveTabPage::Unknown);
    }

    #[test]
    fn full_frame_synthetic_scoreboard_accepts_and_maps_calibration() {
        let mut canvas = synthetic_game_background(1280, 720, 31);
        let roi = normalized_values_to_pixels(
            DEFAULT_ROI_X,
            DEFAULT_ROI_Y,
            DEFAULT_ROI_W,
            DEFAULT_ROI_H,
            1280,
            720,
        );
        assert_eq!((roi.x, roi.y, roi.w, roi.h), (206, 173, 872, 367));
        let px0 = roi.x as f64 + 0.12 * roi.w as f64;
        let px1 = roi.x as f64 + 0.88 * roi.w as f64;
        let py0 = roi.y as f64 + 0.05 * roi.h as f64;
        let py1 = roi.y as f64 + 0.97 * roi.h as f64;
        draw_synthetic_scoreboard(
            &mut canvas,
            (px0 / 1280.0, py0 / 720.0, px1 / 1280.0, py1 / 720.0),
            10,
        );
        let img = canvas.into_image();
        let det = detect_full_frame(&img, &cfg(), None).unwrap();
        assert!(det.roi_detection.presence);
        assert_eq!(det.input_kind, ScoreboardInputKind::FullFrame);
        assert_eq!(det.frame_size, Size { w: 1280, h: 720 });
        assert_eq!(det.roi_crop_box_px.x, 206);
        assert_eq!(
            det.roi_calibration.hint,
            "panel_inside_default_roi_with_margin"
        );
        let norm = det.panel_box_frame_normalized.unwrap();
        assert!((norm.x - px0 / 1280.0).abs() < 0.06, "norm={norm:?}");
        assert!(det.roi_calibration.default_roi_normalized.is_some());
        let margins = det.roi_calibration.default_roi_margins_px.unwrap();
        assert!(margins.left >= 2 && margins.right >= 2);
        assert!(margins.top >= 2 && margins.bottom >= 2);
        assert!(det.panel_box_source_px.x >= roi.x as i64);
    }

    #[test]
    fn full_frame_synthetic_game_rejected() {
        let img = synthetic_game_background(1280, 720, 37).into_image();
        let det = detect_full_frame(&img, &cfg(), None).unwrap();
        assert!(!det.roi_detection.presence);
        assert!(!det.roi_detection.other_overlay_hint.likely);
        assert_eq!(det.roi_calibration.hint, "unavailable_no_panel");
        assert!(det.roi_calibration.default_roi_margins_px.is_none());
        assert!(!det.roi_calibration.hint.is_empty());
    }

    #[test]
    fn pillow_fixed_point_resample_and_box_regression() {
        // Expected bytes generated with Pillow 12.1.1 Image.Resampling.BILINEAR.
        let mut src = Vec::with_capacity(5 * 3 * 3);
        for y in 0..3u32 {
            for x in 0..5u32 {
                for c in 0..3u32 {
                    src.push(((x * 37 + y * 53 + c * 17) % 256) as u8);
                }
            }
        }
        let out = resample_rgb_bilinear(&src, 5, 3, 3, 2);
        assert_eq!(
            out,
            vec![
                36, 53, 70, 94, 111, 128, 152, 169, 186, 102, 119, 136, 160, 177, 194, 218,
                144, 161
            ]
        );

        // 7x4 -> 4x2 with non-integer scale factors (Pillow BILINEAR reference).
        let mut src2 = Vec::with_capacity(7 * 4 * 3);
        for y in 0..4u32 {
            for x in 0..7u32 {
                for c in 0..3u32 {
                    src2.push(((x * 37 + y * 53 + c * 17) % 256) as u8);
                }
            }
        }
        let out2 = resample_rgb_bilinear(&src2, 7, 4, 4, 2);
        assert_eq!(
            out2,
            vec![
                57, 74, 91, 115, 132, 149, 176, 174, 169, 149, 164, 76, 140, 157, 169, 167,
                184, 144, 135, 95, 104, 91, 103, 104
            ]
        );

        // Pillow BOX collapse of 184 mask bytes with 92 ones -> 127.
        // A plain float average rounds this to 128, which flipped panel/row
        // thresholds on Stage 0 negative frames.
        let mut mask = vec![0u8; 184];
        for v in mask.iter_mut().take(92) {
            *v = 255;
        }
        assert_eq!(box_average_rows(&mask, 184, 0, 184, 0, 1), vec![127]);
        assert_eq!(box_average_cols(&mask, 1, 0, 1, 0, 184), vec![127]);
    }

    #[test]
    fn deterministic_repeat_detection() {
        let img = synthetic_scoreboard_image(872, 367, 11);
        let a = detect_roi_image(&img, &cfg()).unwrap();
        let b = detect_roi_image(&img, &cfg()).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.presence_score, b.presence_score);
    }

    #[test]
    fn scaled_roi_score_stable() {
        let img = synthetic_scoreboard_image(872, 367, 11);
        let base = detect_roi_image(&img, &cfg()).unwrap();
        let up = resample_rgb_bilinear(&img.pixels, 872, 367, 1744, 734);
        let img2 = ScoreboardImage::rgb(1744, 734, up).unwrap();
        let scaled = detect_roi_image(&img2, &cfg()).unwrap();
        assert!(scaled.presence);
        assert!(
            (scaled.presence_score - base.presence_score).abs() <= 0.08,
            "base={} scaled={}",
            base.presence_score,
            scaled.presence_score
        );
    }

    #[test]
    fn grayscale_input_detects_panel_and_has_zero_chroma() {
        let img = synthetic_scoreboard_image(872, 367, 11);
        let mut gray_pixels = Vec::with_capacity(872 * 367);
        for px in img.pixels.chunks_exact(3) {
            gray_pixels.push(rgb_to_luma(px[0], px[1], px[2]));
        }
        let gray = ScoreboardImage::gray(872, 367, gray_pixels).unwrap();
        let det = detect_roi_image(&gray, &cfg()).unwrap();
        assert!(
            det.presence,
            "gray score={} feats={:?}",
            det.presence_score, det.features
        );
        assert_eq!(det.features.mean_chroma, 0.0);
        assert!(det.row_band_count >= 1 && det.column_band_count >= 1);
    }

    #[test]
    fn auto_input_kind_and_roi_mapping() {
        let roi_img = synthetic_scoreboard_image(872, 367, 11);
        let full_img = synthetic_game_background(1280, 720, 37).into_image();
        assert_eq!(infer_input_kind(&roi_img), ScoreboardInputKind::Roi);
        assert_eq!(infer_input_kind(&full_img), ScoreboardInputKind::FullFrame);

        let det = detect_image(&roi_img, ScoreboardInputKind::Auto, (206, 173), &cfg()).unwrap();
        assert_eq!(det.input_kind(), ScoreboardInputKind::Roi);
        let roi = det.roi_detection();
        assert!(roi.presence);
        match &det {
            ScoreboardImageDetection::Roi(r) => {
                assert_eq!(r.input_kind, ScoreboardInputKind::Roi);
                assert_eq!(r.roi_origin, Point { x: 206, y: 173 });
                assert_eq!(r.panel_box_source_px.x, 206 + roi.panel_box.px.x as i64);
                assert_eq!(r.roi_calibration.hint, "panel_centered_horizontally_in_roi");
                let margins = r.roi_calibration.panel_margins_in_roi_normalized.unwrap();
                assert!(margins.left > 0.02 && margins.right > 0.02);
                let offset = r.roi_calibration.panel_center_offset_from_roi_center_norm;
                assert!(offset.x.abs() < 0.05 && offset.y.abs() < 0.2);
                assert!(r.roi_calibration.input_roi_normalized.is_some());
            }
            ScoreboardImageDetection::FullFrame(_) => panic!("expected ROI variant"),
        }
    }

    #[test]
    fn uniform_mid_gray_and_bright_checkerboard_rejections() {
        let mid = ScoreboardImage::rgb(872, 367, vec![128, 128, 128].repeat(872 * 367)).unwrap();
        let det = detect_roi_image(&mid, &cfg()).unwrap();
        assert!(!det.presence);
        assert_eq!(det.presence_score, 0.0);
        assert_eq!(det.other_overlay_hint.kind, OtherOverlayKind::None);
        assert!(!det.other_overlay_hint.likely);
        assert_eq!(det.active_tab_hint.page, ActiveTabPage::Unknown);

        let bright = ScoreboardImage::rgb_from_fn(872, 367, |x, y| {
            if ((x / 4) + (y / 4)) % 2 == 0 {
                (235, 235, 235)
            } else {
                (150, 150, 150)
            }
        })
        .unwrap();
        let det_bright = detect_roi_image(&bright, &cfg()).unwrap();
        assert!(!det_bright.presence);
        assert_eq!(
            det_bright.other_overlay_hint.kind,
            OtherOverlayKind::BrightGamescene
        );
        assert!(!det_bright.other_overlay_hint.likely);
        assert_eq!(det_bright.other_overlay_hint.confidence, 0.3);
    }

    #[test]
    fn threshold_config_changes_presence_and_levels() {
        let img = synthetic_scoreboard_image(872, 367, 11);
        let base = detect_roi_image(&img, &cfg()).unwrap();
        let score = base.presence_score;
        assert!(score > 0.1 && score < 0.99, "score={score}");

        let mut strict = cfg();
        strict.presence_threshold = (score + 0.01).min(1.0);
        let rejected = detect_roi_image(&img, &strict).unwrap();
        assert!(!rejected.presence);
        assert_eq!(rejected.active_tab_hint.page, ActiveTabPage::Unknown);
        assert_eq!(rejected.active_tab_hint.confidence, 0.0);
        assert_eq!(rejected.panel_box.normalized, base.panel_box.normalized);

        let mut loose = cfg();
        loose.presence_threshold = (score - 0.01).max(0.0);
        let accepted = detect_roi_image(&img, &loose).unwrap();
        assert!(accepted.presence);
        assert!(accepted.presence_confidence >= 0.55);
        assert_eq!(accepted.presence_threshold, loose.presence_threshold);
    }

    #[test]
    fn normalized_rect_and_layout_profile_round_trip() {
        let default = default_roi_normalized();
        let p1280 = normalized_rect_to_pixels(&default, 1280, 720);
        assert_eq!((p1280.x, p1280.y, p1280.w, p1280.h), (206, 173, 872, 367));
        assert_eq!((p1280.right, p1280.bottom), (1078, 540));
        // Layout's f32 NormalizedRect round-trips to the same 720p crop; raw
        // f64 default literals avoid f32 rounding at exact integer edges.
        let profile = super::super::layout::RoiProfile::cs2_default();
        let layout_720 = normalized_rect_to_pixels(&profile.scoreboard, 1280, 720);
        assert_eq!(layout_720, p1280);
    }

    #[test]
    fn image_config_and_crop_validation() {
        assert!(ScoreboardImage::rgb(0, 10, vec![]).is_err());
        assert!(ScoreboardImage::rgb(10, 10, vec![0; 10]).is_err());
        assert!(ScoreboardImage::gray(2, 2, vec![0; 3]).is_err());
        let img = ScoreboardImage::gray(4, 4, vec![64; 16]).unwrap();
        assert!(img.crop(PixelRect::new(0, 0, 5, 2)).is_err());
        assert!(img.crop(PixelRect::new(0, 0, 0, 2)).is_err());
        let crop = img.crop(PixelRect::new(1, 1, 2, 2)).unwrap();
        assert_eq!((crop.width, crop.height), (2, 2));
        assert_eq!(crop.pixels.len(), 4);
        let mut bad_cfg = cfg();
        bad_cfg.presence_threshold = f64::NAN;
        assert!(detect_roi_image(&img, &bad_cfg).is_err());
        assert!(detect_full_frame(&img, &cfg(), None).is_ok());
    }

    #[test]
    fn degenerate_and_extreme_aspect_images_do_not_panic() {
        let one = ScoreboardImage::rgb(1, 1, vec![10, 10, 10]).unwrap();
        let det = detect_roi_image(&one, &cfg()).unwrap();
        assert!(!det.presence);
        assert!(det.row_band_count <= det.roi_size.h as usize);
        let white = ScoreboardImage::gray(1, 1, vec![250]).unwrap();
        assert!(detect_roi_image(&white, &cfg()).is_ok());
        // Extreme aspect ratio drives the internal analysis height to 1.
        let wide = ScoreboardImage::gray(2000, 1, vec![80; 2000]).unwrap();
        let det_wide = detect_roi_image(&wide, &cfg()).unwrap();
        assert!(!det_wide.presence);
        assert!(det_wide.explanation.len() == 6);
    }

    #[test]
    fn serialized_detection_uses_camel_case_schema() {
        let img = synthetic_scoreboard_image(872, 367, 11);
        let det = detect_roi_image(&img, &cfg()).unwrap();
        let value = serde_json::to_value(&det).unwrap();
        for key in [
            "roiSize",
            "presence",
            "presenceScore",
            "presenceThreshold",
            "presenceConfidence",
            "presenceLevel",
            "panelBox",
            "mainContentBand",
            "rowBands",
            "columnBands",
            "rowPeakCount",
            "rowBandCount",
            "columnBandCount",
            "features",
            "components",
            "activeTabHint",
            "otherOverlayHint",
            "explanation",
        ] {
            assert!(value.get(key).is_some(), "missing key {key}");
        }
        assert_eq!(
            value["panelBox"]["normalized"]["x0"]
                .as_f64()
                .unwrap()
                .is_finite(),
            true
        );
        assert_eq!(
            value["features"]["centerDarkLowChromaRatio"].is_number(),
            true
        );
        assert_eq!(value["components"]["geometric"].is_number(), true);
        assert_eq!(value["activeTabHint"]["page"], "main");
        assert!(
            value["presenceLevel"] == "medium" || value["presenceLevel"] == "high",
            "level={}",
            value["presenceLevel"]
        );
        assert_eq!(value["otherOverlayHint"]["kind"], "none");
    }
}
