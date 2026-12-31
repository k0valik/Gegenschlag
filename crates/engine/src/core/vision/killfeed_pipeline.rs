//! Pure combined Stage 1A prepass -> Stage 2 row segmentation orchestration.
//!
//! Takes caller-supplied raw ROI pixels (RGB8 or Gray8) + Stage 1 detector
//! config + validated Stage 2 [`SegmentTemplate`]s, runs the deterministic
//! Stage 1 detector (`killfeed_detector`), crops each detected row strip from
//! the ROI, feeds it to the committed Stage 2 `killfeed_segment` core, and
//! maps row-local segmentation rectangles back to ROI and source-frame
//! coordinates.
//!
//! Coordinate contract:
//! * Stage 1 rows carry ROI-local `rectLocal` (within the ROI crop) and
//!   `rectSource` (`rectLocal + roiOrigin`).
//! * The cropped strip passed to Stage 2 has origin `(0, 0)` at the Stage 1
//!   row's `rectLocal.x, rectLocal.y`.
//! * Stage 2 role/assist-marker/icon `rectRow` boxes are rotated into
//!   `rectRoi` (`rectRow + rectLocal origin`) and `rectSource`
//!   (`rectRow + rectSource origin`), with `sourceFrame` set to the same
//!   source rectangle. `quality.rowQuality` carries the Stage 1 row quality.
//!
//! Semantic invariants are inherited unchanged from Stage 2: killer,
//! assisters and victim stay distinct, helpers never become killer, unknown
//! or ambiguous icons are preserved, icons are optional/never gate role
//! acceptance, and no OCR/economy/identity inference happens here.
//!
//! No image decoder, OCR, icon loading, filesystem or network access lives in
//! this module; templates are supplied by the pure provider seam
//! (`killfeed_templates`) or callers/tests. Stage 1 is a high-recall gate:
//! an absent frame yields zero rows without invoking Stage 2.

use serde::{Deserialize, Serialize};
use std::fmt;

use super::killfeed_detector::{
    attach_roi_origin, detect_frame_image, DetectorConfig, DetectorError, DetectorImage,
    DetectorPixelFormat, DetectorRect, KillfeedFrameDetection, SlotScore,
};
use super::killfeed_segment::{
    RgbImage as SegmentRgbImage, RoleBox, SegmentConfig, SegmentError, SegmentRect,
    SegmentRowOutput, SegmentSession, SegmentTemplate, ASSISTER_IS_NOT_KILLER,
    ASSISTS_PAY_KILL_REWARD, ECONOMY_INFERRED,
};

/// Algorithm version for the combined Stage 1+2 result.
pub const ALGO_VERSION: &str = "killfeed-stage1-prepass+stage2-segmentation-v1";
/// Stage boundary declaration for combined outputs.
pub const STAGE_BOUNDARY: &str = "stage1a-prepass+stage2-row-content-split-no-ocr";
/// Reference HUD icon CSS height (matches Python Stage 2 prototype).
pub const REF_ICON_CSS_HEIGHT: f64 = 24.0;
/// Reference source frame height used for icon-height scaling.
pub const REF_FRAME_HEIGHT: f64 = 1080.0;
/// High-recall prepass semantic flag.
pub const HIGH_RECALL_PREPASS: bool = true;
/// Stage 2 accepts empty template sets (icons optional, roles still split).
pub const ICONS_OPTIONAL: bool = true;

/// Errors from the combined Stage 1 -> Stage 2 pipeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PipelineError {
    /// Stage 1 detector error.
    Detector(DetectorError),
    /// Stage 2 segmentation error.
    Segment(SegmentError),
    /// Invalid crop rectangle / image layout.
    InvalidCrop(String),
    /// Invalid pipeline configuration.
    InvalidConfig(String),
}

impl fmt::Display for PipelineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Detector(e) => write!(f, "{e}"),
            Self::Segment(e) => write!(f, "{e}"),
            Self::InvalidCrop(m) => write!(f, "invalid row-strip crop: {m}"),
            Self::InvalidConfig(m) => write!(f, "invalid killfeed pipeline config: {m}"),
        }
    }
}

impl std::error::Error for PipelineError {}

impl From<DetectorError> for PipelineError {
    fn from(e: DetectorError) -> Self {
        Self::Detector(e)
    }
}

impl From<SegmentError> for PipelineError {
    fn from(e: SegmentError) -> Self {
        Self::Segment(e)
    }
}

/// Combined Stage 1 + Stage 2 configuration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PipelineConfig {
    /// Stage 1A prepass detector config.
    pub detector: DetectorConfig,
    /// Stage 2 row-content segmentation config (expected icon height etc.).
    pub segment: SegmentConfig,
}

impl Default for PipelineConfig {
    fn default() -> Self {
        Self {
            detector: DetectorConfig::default(),
            segment: SegmentConfig::default(),
        }
    }
}

impl PipelineConfig {
    /// Validate detector and segment configuration.
    pub fn validate(&self) -> Result<(), PipelineError> {
        self.detector
            .validate()
            .map_err(|e| PipelineError::InvalidConfig(e.to_string()))?;
        self.segment
            .validate()
            .map_err(|e| PipelineError::InvalidConfig(e.to_string()))?;
        Ok(())
    }
}

/// Compute the Stage 2 expected icon height for a source frame height/HUD
/// scale (`24 * sourceHeight / 1080 * hudScale`, matching the Python CLI
/// default). Rejects non-positive/out-of-range inputs.
pub fn expected_icon_height_for_source_height(
    source_height: u32,
    hud_scale: f64,
) -> Result<f64, PipelineError> {
    if source_height == 0 {
        return Err(PipelineError::InvalidConfig(
            "source_height must be non-zero".to_string(),
        ));
    }
    if !hud_scale.is_finite() || hud_scale <= 0.0 {
        return Err(PipelineError::InvalidConfig(
            "hud_scale must be finite and positive".to_string(),
        ));
    }
    let value = REF_ICON_CSS_HEIGHT * source_height as f64 / REF_FRAME_HEIGHT * hud_scale;
    if !value.is_finite() || value <= 0.0 {
        return Err(PipelineError::InvalidConfig(
            "derived expected icon height must be finite and positive".to_string(),
        ));
    }
    Ok(value)
}

/// Fallback Stage 2 expected icon height derived from a row rectangle height
/// (`0.727 * rowHeight`, matching `killfeed_segment.py`).
pub fn expected_icon_height_for_row_height(row_height: i32) -> Result<f64, PipelineError> {
    if row_height <= 0 {
        return Err(PipelineError::InvalidConfig(format!(
            "row_height must be positive, got {row_height}"
        )));
    }
    Ok(0.727 * row_height as f64)
}

/// 2D integer point (ROI/source origin metadata).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PipelinePoint {
    /// X coordinate.
    pub x: i32,
    /// Y coordinate.
    pub y: i32,
}

/// Cropped strip dimensions passed to Stage 2.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PipelineSize {
    /// Strip width in pixels.
    pub width: u32,
    /// Strip height in pixels.
    pub height: u32,
}

/// Combined per-row output (Stage 1 row metadata + mapped Stage 2 boxes).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CombinedRowOutput {
    /// Stage 1 row id within the frame.
    pub row_id: u32,
    /// Stage 1 slot index.
    pub slot: u32,
    /// Deterministic row key (`slot{slot}-row{rowId}`).
    pub row_key: String,
    /// Row rectangle in ROI-local coordinates.
    pub rect_roi: DetectorRect,
    /// Row rectangle in source-frame coordinates.
    pub rect_source: DetectorRect,
    /// Cropped strip size fed to Stage 2.
    pub strip_size: PipelineSize,
    /// Stage 1 content fingerprint.
    pub fingerprint: String,
    /// Stage 1 row quality (`high`/`medium`/`low`).
    pub quality: String,
    /// Stage 1 row presence score.
    pub stage1_score: f64,
    /// Stage 2 segmentation output with row-local `rectRow` and mapped
    /// ROI/source rectangles.
    pub segment: SegmentRowOutput,
}

/// Combined semantic guarantees emitted in envelopes/results.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PipelineSemantics {
    /// Assister is never merged into killer.
    pub assister_is_not_killer: bool,
    /// No economy inference performed.
    pub economy_inferred: bool,
    /// Assists pay no kill reward.
    pub assists_pay_kill_reward: bool,
    /// Stage 1 is a high-recall conservative prepass gate.
    pub high_recall_prepass: bool,
    /// Icons are optional (empty templates still split roles).
    pub icons_optional: bool,
}

/// Combined per-frame output.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CombinedFrameOutput {
    /// ROI width.
    pub width: u32,
    /// ROI height.
    pub height: u32,
    /// Source-frame ROI origin used for coordinate mapping.
    pub roi_origin: PipelinePoint,
    /// Stage 1 detection (rows already carry `rectSource`).
    pub detection: KillfeedFrameDetection,
    /// Stage 1 slot scores (convenience alias of `detection.slotScores`).
    pub slot_scores: Vec<SlotScore>,
    /// Stage 2 results aligned with `detection.rows`.
    pub rows: Vec<CombinedRowOutput>,
    /// Semantic guarantees.
    pub semantics: PipelineSemantics,
}

fn pipeline_semantics() -> PipelineSemantics {
    PipelineSemantics {
        assister_is_not_killer: ASSISTER_IS_NOT_KILLER,
        economy_inferred: ECONOMY_INFERRED,
        assists_pay_kill_reward: ASSISTS_PAY_KILL_REWARD,
        high_recall_prepass: HIGH_RECALL_PREPASS,
        icons_optional: ICONS_OPTIONAL,
    }
}

/// Crop an ROI-local rectangle into an RGB8 row strip for Stage 2. Gray8
/// input is expanded by replicating each value to RGB (matching the Stage 1
/// detector's Gray8 convention).
pub fn crop_rgb_strip(
    image: &DetectorImage,
    rect: DetectorRect,
) -> Result<SegmentRgbImage, PipelineError> {
    image.validate()?;
    if rect.w <= 0 || rect.h <= 0 {
        return Err(PipelineError::InvalidCrop(format!(
            "non-positive crop size {}x{}",
            rect.w, rect.h
        )));
    }
    if rect.x < 0 || rect.y < 0 {
        return Err(PipelineError::InvalidCrop(format!(
            "negative crop origin ({}, {})",
            rect.x, rect.y
        )));
    }
    let x = rect.x as u32;
    let y = rect.y as u32;
    let w = rect.w as u32;
    let h = rect.h as u32;
    if x + w > image.width || y + h > image.height {
        return Err(PipelineError::InvalidCrop(format!(
            "crop ({},{},{},{}) exceeds {}x{} image",
            rect.x, rect.y, rect.w, rect.h, image.width, image.height
        )));
    }
    let mut pixels = Vec::with_capacity((w as usize) * (h as usize) * 3);
    match image.format {
        DetectorPixelFormat::Rgb8 => {
            let stride = image.width as usize * 3;
            for yy in 0..h {
                let start = (y + yy) as usize * stride + x as usize * 3;
                let len = w as usize * 3;
                pixels.extend_from_slice(&image.pixels[start..start + len]);
            }
        }
        DetectorPixelFormat::Gray8 => {
            let stride = image.width as usize;
            for yy in 0..h {
                let row_start = (y + yy) as usize * stride + x as usize;
                for xx in 0..w {
                    let v = image.pixels[row_start + xx as usize];
                    pixels.extend_from_slice(&[v, v, v]);
                }
            }
        }
    }
    SegmentRgbImage::new(w, h, pixels).map_err(PipelineError::Segment)
}

fn shift_segment_rect(rect: SegmentRect, origin: DetectorRect) -> SegmentRect {
    SegmentRect::new(rect.x + origin.x, rect.y + origin.y, rect.w, rect.h)
}

fn map_role_box(role: &mut RoleBox, row_roi: DetectorRect, row_source: DetectorRect) {
    if !role.present {
        return;
    }
    let Some(rect_row) = role.rect_row else {
        return;
    };
    let rect_roi = shift_segment_rect(rect_row, row_roi);
    let rect_source = shift_segment_rect(rect_row, row_source);
    role.rect_roi = Some(rect_roi);
    role.rect_source = Some(rect_source);
    role.source_frame = Some(rect_source);
}

fn map_segment_coordinates(
    out: &mut SegmentRowOutput,
    row_roi: DetectorRect,
    row_source: DetectorRect,
    row_quality: &str,
) {
    map_role_box(&mut out.roles.killer, row_roi, row_source);
    for assister in &mut out.roles.assisters {
        map_role_box(assister, row_roi, row_source);
    }
    map_role_box(&mut out.roles.victim, row_roi, row_source);
    for marker in &mut out.assist_markers {
        let rect_row = marker.rect_row;
        let rect_roi = shift_segment_rect(rect_row, row_roi);
        let rect_source = shift_segment_rect(rect_row, row_source);
        marker.rect_roi = Some(rect_roi);
        marker.rect_source = Some(rect_source);
        marker.source_frame = Some(rect_source);
    }
    for icon in &mut out.icons {
        let rect_row = icon.rect_row;
        let rect_roi = shift_segment_rect(rect_row, row_roi);
        let rect_source = shift_segment_rect(rect_row, row_source);
        icon.rect_roi = Some(rect_roi);
        icon.rect_source = Some(rect_source);
        icon.source_frame = Some(rect_source);
    }
    out.quality.row_quality = Some(row_quality.to_string());
}

/// Reusable combined pipeline holding a Stage 2 template session cache.
pub struct KillfeedPipeline<'a> {
    session: SegmentSession<'a>,
}

impl<'a> KillfeedPipeline<'a> {
    /// Construct a pipeline over validated Stage 2 templates (empty templates
    /// are allowed: icons stay optional and roles are still segmented).
    pub fn new(templates: &'a [SegmentTemplate]) -> Result<Self, PipelineError> {
        let session = SegmentSession::new(templates)?;
        Ok(Self { session })
    }

    /// Run Stage 1 detection and Stage 2 segmentation for one ROI.
    pub fn process_frame(
        &mut self,
        image: &DetectorImage,
        roi_origin: (i32, i32),
        config: &PipelineConfig,
    ) -> Result<CombinedFrameOutput, PipelineError> {
        config.validate()?;
        let mut detection = detect_frame_image(image, &config.detector)?;
        attach_roi_origin(&mut detection, roi_origin);
        let mut rows = Vec::with_capacity(detection.rows.len());
        for row in &detection.rows {
            let strip = crop_rgb_strip(image, row.rect_local)?;
            let mut segment = self.session.segment_row(&strip, &config.segment)?;
            let row_source = row
                .rect_source
                .unwrap_or_else(|| row.rect_local.to_source(roi_origin.0, roi_origin.1));
            map_segment_coordinates(&mut segment, row.rect_local, row_source, &row.quality);
            rows.push(CombinedRowOutput {
                row_id: row.row_id,
                slot: row.slot,
                row_key: format!("slot{}-row{}", row.slot, row.row_id),
                rect_roi: row.rect_local,
                rect_source: row_source,
                strip_size: PipelineSize {
                    width: strip.width,
                    height: strip.height,
                },
                fingerprint: row.fingerprint.clone(),
                quality: row.quality.clone(),
                stage1_score: row.score,
                segment,
            });
        }
        let slot_scores = detection.slot_scores.clone();
        Ok(CombinedFrameOutput {
            width: image.width,
            height: image.height,
            roi_origin: PipelinePoint {
                x: roi_origin.0,
                y: roi_origin.1,
            },
            detection,
            slot_scores,
            rows,
            semantics: pipeline_semantics(),
        })
    }
}

/// One-shot combined Stage 1 -> Stage 2 helper (creates a fresh template
/// session for each call; use [`KillfeedPipeline`] when caching templates
/// across frames).
pub fn process_frame(
    image: &DetectorImage,
    templates: &[SegmentTemplate],
    roi_origin: (i32, i32),
    config: &PipelineConfig,
) -> Result<CombinedFrameOutput, PipelineError> {
    let mut pipeline = KillfeedPipeline::new(templates)?;
    pipeline.process_frame(image, roi_origin, config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::vision::icon::GrayImage;
    use crate::core::vision::killfeed_detector::round_rect_source;

    const W: u32 = 409;
    const H: u32 = 184;

    fn neutral_background() -> DetectorImage {
        let mut pixels = Vec::with_capacity((W * H * 3) as usize);
        for y in 0..H {
            for x in 0..W {
                let c = 120 + ((x / 23) % 7) as i32 + ((y / 31) % 5) as i32;
                pixels.extend_from_slice(&[
                    c.clamp(0, 255) as u8,
                    (c - 4).clamp(0, 255) as u8,
                    (c - 8).clamp(0, 255) as u8,
                ]);
            }
        }
        DetectorImage::rgb(W, H, pixels).unwrap()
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

    fn fill(img: &mut DetectorImage, x: i32, y: i32, w: i32, h: i32, rgb: (u8, u8, u8)) {
        for yy in y..y + h {
            for xx in x..x + w {
                set_px(img, xx, yy, rgb);
            }
        }
    }

    /// Build a 409x184 ROI with one strong right-anchored plate row at slot 0.
    /// The row contains killer glyph blocks, a bright icon block and victim
    /// glyph blocks positioned to satisfy both Stage 1 presence gates and
    /// Stage 2 content-chain segmentation.
    fn icon_template() -> SegmentTemplate {
        let gray = GrayImage::from_fn(10, 8, |x, y| (110 + x * 10 + y * 4) as u8);
        SegmentTemplate {
            raw_icon_id: "synthetic_icon".to_string(),
            canonical_weapon_id: Some("synthetic_icon".to_string()),
            icon_class: "weapon".to_string(),
            semantic_group: Some("rifle".to_string()),
            modifier_flags: Vec::new(),
            is_knife: false,
            is_weapon: true,
            is_modifier: false,
            is_environment: false,
            is_assist_marker: false,
            meaning: "synthetic icon".to_string(),
            gray,
        }
    }

    fn synthetic_combined_roi() -> (DetectorImage, (i32, i32, i32, i32)) {
        const TW: i32 = 10;
        const TH: i32 = 8;
        let mut img = neutral_background();
        let y0 = 13i32;
        let row_h = 22i32;
        let plate_x0 = 230i32;
        let x1 = 402i32;
        // Translucent dark plate like the Python synthetic row fixture.
        for y in y0..y0 + row_h {
            for x in plate_x0..x1 {
                let idx = ((y as u32 * W + x as u32) * 3) as usize;
                let r = img.pixels[idx] as f64 * 0.56;
                let g = img.pixels[idx + 1] as f64 * 0.56;
                let b = img.pixels[idx + 2] as f64 * 0.56 + 6.0;
                img.pixels[idx] = r as u8;
                img.pixels[idx + 1] = g as u8;
                img.pixels[idx + 2] = b as u8;
            }
        }
        for x in plate_x0..x1 {
            let idx = ((y0 as u32 * W + x as u32) * 3) as usize;
            img.pixels[idx] = (img.pixels[idx] as u32 + 25).min(255) as u8;
            img.pixels[idx + 1] = (img.pixels[idx + 1] as u32 + 25).min(255) as u8;
            img.pixels[idx + 2] = (img.pixels[idx + 2] as u32 + 25).min(255) as u8;
            let yb = y0 + row_h - 1;
            let idx = ((yb as u32 * W + x as u32) * 3) as usize;
            img.pixels[idx] = (img.pixels[idx] as u32 + 20).min(255) as u8;
            img.pixels[idx + 1] = (img.pixels[idx + 1] as u32 + 20).min(255) as u8;
            img.pixels[idx + 2] = (img.pixels[idx + 2] as u32 + 20).min(255) as u8;
        }
        // Killer glyph blocks at local x=8,15,22,29 (ROI x=250..276) and
        // victim glyph blocks at local x=53,60,67,74 (ROI x=295..321).
        let white = (230, 230, 230);
        for gx in [250, 257, 264, 271] {
            fill(&mut img, gx, 22, 5, 6, white);
        }
        for gx in [295, 302, 309, 316] {
            fill(&mut img, gx, 22, 5, 6, white);
        }
        // Exact template patch at local x=38..48, y=7..15 (ROI x=280..290,
        // y=20..28); row crop x0=242 gives row-local origin.
        let tpl = icon_template().gray;
        for yy in 0..TH {
            for xx in 0..TW {
                let v = tpl.pixels[(yy as u32 * TW as u32 + xx as u32) as usize];
                set_px(&mut img, 280 + xx, 20 + yy, (v, v, v));
            }
        }
        (img, (280, 20, TW, TH))
    }

    #[test]
    fn crops_rgb_and_gray_strips_and_rejects_bad_rects() {
        let mut rgb = DetectorImage::rgb(
            4,
            3,
            (0..12)
                .flat_map(|i| [i as u8, i as u8 + 10, i as u8 + 20])
                .collect(),
        )
        .unwrap();
        let strip = crop_rgb_strip(&rgb, DetectorRect::new(1, 1, 2, 2)).unwrap();
        assert_eq!((strip.width, strip.height), (2, 2));
        assert_eq!(
            strip.pixels,
            vec![5, 15, 25, 6, 16, 26, 9, 19, 29, 10, 20, 30]
        );
        let _ = &mut rgb;
        let gray = DetectorImage::gray(3, 2, vec![1, 2, 3, 4, 5, 6]).unwrap();
        let gstrip = crop_rgb_strip(&gray, DetectorRect::new(1, 0, 2, 2)).unwrap();
        assert_eq!((gstrip.width, gstrip.height), (2, 2));
        assert_eq!(gstrip.pixels, vec![2, 2, 2, 3, 3, 3, 5, 5, 5, 6, 6, 6]);
        assert!(matches!(
            crop_rgb_strip(&gray, DetectorRect::new(2, 0, 2, 1)),
            Err(PipelineError::InvalidCrop(_))
        ));
        assert!(matches!(
            crop_rgb_strip(&gray, DetectorRect::new(0, 0, 0, 1)),
            Err(PipelineError::InvalidCrop(_))
        ));
    }

    #[test]
    fn expected_icon_height_helpers_match_python_defaults() {
        assert!((expected_icon_height_for_source_height(720, 1.0).unwrap() - 16.0).abs() < 1e-12);
        assert!((expected_icon_height_for_source_height(1080, 1.0).unwrap() - 24.0).abs() < 1e-12);
        assert!((expected_icon_height_for_source_height(720, 1.5).unwrap() - 24.0).abs() < 1e-12);
        assert!(expected_icon_height_for_source_height(0, 1.0).is_err());
        assert!(expected_icon_height_for_source_height(720, 0.0).is_err());
        assert!((expected_icon_height_for_row_height(22).unwrap() - 0.727 * 22.0).abs() < 1e-12);
        assert!(expected_icon_height_for_row_height(0).is_err());
    }

    #[test]
    fn combined_pipeline_empty_frame_yields_no_rows() {
        let image = neutral_background();
        let templates: Vec<SegmentTemplate> = Vec::new();
        let out = process_frame(&image, &templates, (871, 37), &PipelineConfig::default()).unwrap();
        assert!(!out.detection.presence);
        assert!(out.rows.is_empty());
        assert_eq!(out.width, W);
        assert_eq!(out.height, H);
        assert_eq!(out.roi_origin, PipelinePoint { x: 871, y: 37 });
        assert!(out.semantics.assister_is_not_killer);
        assert!(!out.semantics.economy_inferred);
        assert!(!out.semantics.assists_pay_kill_reward);
        assert!(out.semantics.high_recall_prepass);
        assert!(out.semantics.icons_optional);
    }

    #[test]
    fn combined_pipeline_maps_rows_and_coordinates_with_templates() {
        let (image, _icon_rect) = synthetic_combined_roi();
        let templates = vec![icon_template()];
        let mut pipeline = KillfeedPipeline::new(&templates).unwrap();
        let mut config = PipelineConfig::default();
        config.segment.expected_icon_height = 10.0;
        let out = pipeline.process_frame(&image, (871, 37), &config).unwrap();
        assert!(out.detection.presence, "{:?}", out.slot_scores);
        assert_eq!(out.rows.len(), out.detection.rows.len());
        assert!(!out.rows.is_empty());
        for row in &out.rows {
            let det = out
                .detection
                .rows
                .iter()
                .find(|r| r.row_id == row.row_id && r.slot == row.slot)
                .expect("stage1 row exists");
            assert_eq!(row.rect_roi, det.rect_local);
            assert_eq!(
                row.rect_source,
                round_rect_source(det.rect_local, (871, 37))
            );
            assert_eq!(row.strip_size.width as i32, row.rect_roi.w);
            assert_eq!(row.strip_size.height as i32, row.rect_roi.h);
            assert_eq!(
                row.segment.quality.row_quality.as_deref(),
                Some(row.quality.as_str())
            );
            // Stage 2 role/icon boxes in strip coordinates map to ROI/source.
            let check_role = |role: &RoleBox| {
                if role.present {
                    if let Some(rr) = role.rect_row {
                        let roi = role.rect_roi.unwrap();
                        let src = role.rect_source.unwrap();
                        assert_eq!(roi.x, rr.x + row.rect_roi.x);
                        assert_eq!(roi.y, rr.y + row.rect_roi.y);
                        assert_eq!(src.x, rr.x + row.rect_source.x);
                        assert_eq!(src.y, rr.y + row.rect_source.y);
                        assert_eq!(role.source_frame, Some(src));
                    }
                }
            };
            check_role(&row.segment.roles.killer);
            for assister in &row.segment.roles.assisters {
                check_role(assister);
            }
            check_role(&row.segment.roles.victim);
            for icon in &row.segment.icons {
                let roi = icon.rect_roi.unwrap();
                let src = icon.rect_source.unwrap();
                assert_eq!(roi.x, icon.rect_row.x + row.rect_roi.x);
                assert_eq!(src.x, icon.rect_row.x + row.rect_source.x);
            }
        }
        // Template matching on the synthetic icon block should preserve the
        // separable role/token semantics (at least one role present, icons
        // separate from role boxes).
        let seg = &out.rows[0].segment;
        assert!(
            seg.roles.killer.present && seg.roles.victim.present,
            "expected Stage 2 killer+victim boxes on synthetic row: {seg:#?}"
        );
        assert!(
            seg.icons
                .iter()
                .any(|i| i.raw_icon_id.as_deref() == Some("synthetic_icon")),
            "expected synthetic icon template match: {seg:#?}"
        );
    }

    #[test]
    fn combined_pipeline_supports_empty_templates_and_gray8() {
        let (image, _icon_rect) = synthetic_combined_roi();
        let mut gray_pixels = Vec::with_capacity((W * H) as usize);
        for p in image.pixels.chunks_exact(3) {
            gray_pixels
                .push(((p[0] as i64 * 299 + p[1] as i64 * 587 + p[2] as i64 * 114) / 1000) as u8);
        }
        let gray = DetectorImage::gray(W, H, gray_pixels).unwrap();
        let templates: Vec<SegmentTemplate> = Vec::new();
        let mut config = PipelineConfig::default();
        config.segment.expected_icon_height = 10.0;
        let out = process_frame(&gray, &templates, (0, 0), &config).unwrap();
        assert!(out.detection.presence, "{:?}", out.slot_scores);
        assert!(!out.rows.is_empty());
        for row in &out.rows {
            assert_eq!(row.rect_source, row.rect_roi);
            // Empty template set still yields a valid Stage 2 output envelope.
            assert_eq!(row.segment.layout.icon_count, row.segment.icons.len());
        }
    }

    #[test]
    fn combined_pipeline_rejects_invalid_config_and_crop() {
        let image = neutral_background();
        let templates: Vec<SegmentTemplate> = Vec::new();
        let mut config = PipelineConfig::default();
        config.segment.expected_icon_height = 0.0;
        assert!(matches!(
            process_frame(&image, &templates, (0, 0), &config),
            Err(PipelineError::InvalidConfig(_))
        ));
        let bad_image = DetectorImage::rgb(4, 4, vec![0; 4]);
        assert!(bad_image.is_err());
    }
}
