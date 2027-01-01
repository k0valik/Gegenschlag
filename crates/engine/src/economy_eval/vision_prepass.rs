//! OCR-free deterministic vision prepass for the economy review harness.
//!
//! This is an in-memory seam around the existing pure vision cores:
//! killfeed Stage 1 detection + Stage 2 row segmentation
//! (`killfeed_pipeline`/`killfeed_segment`) and scoreboard Stage 3 pixel
//! presence/layout detection (`scoreboard_detector`). It performs **no OCR**,
//! does not load models, does not decode images and does not read/write files.
//! Callers (future OCR runtime/eval capture adapters or tests) supply validated
//! raw RGB/gray pixel buffers and optional icon templates. The compact summary
//! is safe to attach to local semantic-review records; identity/text fields
//! remain unresolved/absent by design until the OCR stage is wired.

use crate::core::vision::killfeed_detector::{
    DetectorImage, ALGO_VERSION as KILLFEED_DETECTOR_VERSION,
};
use crate::core::vision::killfeed_pipeline::{
    process_frame as process_killfeed_frame, PipelineConfig as KillfeedPipelineConfig,
};
use crate::core::vision::killfeed_segment::{
    SegmentTemplate, ALGO_VERSION as KILLFEED_SEGMENT_VERSION, ASSISTER_IS_NOT_KILLER,
    ASSISTS_PAY_KILL_REWARD, ECONOMY_INFERRED, STAGE_BOUNDARY as KILLFEED_SEGMENT_STAGE_BOUNDARY,
};
use crate::core::vision::scoreboard_detector::{
    detect_image as detect_scoreboard_image, ActiveTabPage, OtherOverlayKind, PresenceLevel,
    ScoreboardDetectorConfig, ScoreboardImage, ScoreboardInputKind,
    SCOREBOARD_DETECTOR_ALGO_VERSION,
};
use serde::{Deserialize, Serialize};

/// Schema label for model-free deterministic prepass summaries.
pub const VISION_PREPASS_SCHEMA: &str = "economy-eval-vision-prepass-v1";
/// Explicit stage boundary note carried in summaries.
pub const VISION_PREPASS_NOTE: &str =
    "deterministic detection/segmentation only; no OCR, identity resolution or economy inference";

/// OCR-free deterministic prepass summary for one reviewed round/selection.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct VisionPrepassSummary {
    /// Summary schema label.
    pub schema: String,
    /// Explicit no-OCR stage boundary note.
    pub note: String,
    /// Killfeed detection + segmentation summary when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub killfeed: Option<VisionPrepassKillfeed>,
    /// Scoreboard pixel detection summary when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scoreboard: Option<VisionPrepassScoreboard>,
    /// Non-fatal warnings from the prepass caller.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Killfeed prepass summary: Stage 1 detection plus optional Stage 2 row segmentation.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct VisionPrepassKillfeed {
    /// Stage 1 detector version.
    pub detector_version: String,
    /// Stage 2 segmentation version.
    pub segmentation_version: String,
    /// Stage 2 boundary declaration.
    pub stage_boundary: String,
    /// Whether any killfeed row passed Stage 1 presence gates.
    pub presence: bool,
    /// Stage 1 presence score.
    pub presence_score: f64,
    /// Stage 1 presence confidence.
    pub presence_confidence: f64,
    /// Stage 1 presence quality label.
    pub presence_level: String,
    /// Number of detected/segmented rows.
    pub row_count: usize,
    /// Compact row summaries (no OCR names, no invented identity/economy).
    #[serde(default)]
    pub rows: Vec<VisionPrepassKillfeedRow>,
    /// Deterministic semantic guarantees carried by this stage.
    pub semantics: VisionPrepassSemantics,
}

/// Semantic guarantees enforced by the deterministic segmentation stage.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VisionPrepassSemantics {
    /// Assisters are always distinct from killers.
    pub assister_is_not_killer: bool,
    /// No economy inference is performed in this stage.
    pub economy_inferred: bool,
    /// Assisters never receive kill reward credit.
    pub assists_pay_kill_reward: bool,
}

/// Compact one-row killfeed prepass summary.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct VisionPrepassKillfeedRow {
    /// Row id within the frame.
    pub row_id: u32,
    /// Slot index in the killfeed stack.
    pub slot: u32,
    /// Stage 1 quality label.
    pub quality: String,
    /// Stage 1 row score.
    pub stage1_score: f64,
    /// Stage 1 row fingerprint.
    pub fingerprint: String,
    /// Stage 2 layout classification (e.g. `normal_kill`/`assisted_kill`).
    pub layout_classification: String,
    /// Whether a killer role box was segmented.
    pub has_killer: bool,
    /// Whether an assister role box was segmented.
    pub has_assister: bool,
    /// Whether a victim role box was segmented.
    pub has_victim: bool,
    /// Number of assister role boxes.
    pub assist_count: usize,
    /// Whether segmentation flagged any ambiguity.
    pub ambiguous: bool,
    /// Segmentation warnings (no raw OCR text).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// Number of segmented icon tokens.
    pub icon_count: usize,
    /// Number of unknown icon tokens.
    pub unknown_icon_count: usize,
    /// Compact icon-token summaries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub icons: Vec<VisionPrepassIcon>,
}

/// Compact segmented icon/modifier token summary.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct VisionPrepassIcon {
    /// Raw matched template id when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_icon_id: Option<String>,
    /// Canonical weapon class id when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_weapon_id: Option<String>,
    /// Icon taxonomy class.
    pub icon_class: String,
    /// Match decision (`matched`/`ambiguous`/`unknown_icon`/`unmatched`).
    pub decision: String,
    /// Raw match score.
    pub score: f64,
    /// Match confidence.
    pub confidence: f64,
    /// Whether the icon identity is ambiguous.
    pub ambiguous: bool,
    /// Whether the icon is unknown/unmatched.
    pub unknown: bool,
    /// Role hint (`separator`/`leading`/`trailing`/`unassigned`).
    pub role_hint: String,
}

/// Scoreboard pixel detector summary (presence/layout only; no OCR).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct VisionPrepassScoreboard {
    /// Scoreboard detector algorithm version.
    pub detector_version: String,
    /// Resolved input kind (`roi` or `fullframe`).
    pub input_kind: String,
    /// Whether a scoreboard panel is likely present.
    pub presence: bool,
    /// Presence score.
    pub presence_score: f64,
    /// Presence level bucket.
    pub presence_level: PresenceLevel,
    /// Tentative active page/layout hint (no invented tab labels).
    pub active_page: ActiveTabPage,
    /// Layout hint confidence.
    pub active_page_confidence: f64,
    /// Early other-overlay hint kind.
    pub other_overlay_hint: OtherOverlayKind,
    /// Whether another overlay is likely instead of a scoreboard.
    pub other_overlay_likely: bool,
    /// Rough scoreboard row-band count.
    pub row_band_count: usize,
    /// Rough scoreboard column-band count.
    pub column_band_count: usize,
}

/// Run OCR-free killfeed detection + segmentation on one raw ROI image.
///
/// Empty icon templates are allowed: roles are still segmented and icon tokens
/// remain unknown/explicit. No OCR or identity resolution is performed.
pub fn killfeed_prepass(
    image: &DetectorImage,
    templates: &[SegmentTemplate],
    roi_origin: (i32, i32),
    config: &KillfeedPipelineConfig,
) -> Result<VisionPrepassKillfeed, String> {
    let out = process_killfeed_frame(image, templates, roi_origin, config)
        .map_err(|err| format!("killfeed prepass: {err}"))?;
    let rows = out
        .rows
        .iter()
        .map(|row| {
            let icons = row
                .segment
                .icons
                .iter()
                .map(|icon| VisionPrepassIcon {
                    raw_icon_id: icon.raw_icon_id.clone(),
                    canonical_weapon_id: icon.canonical_weapon_id.clone(),
                    icon_class: icon.icon_class.clone(),
                    decision: icon.decision.clone(),
                    score: icon.score,
                    confidence: icon.confidence,
                    ambiguous: icon.ambiguous,
                    unknown: icon.unknown,
                    role_hint: icon.role_hint.clone(),
                })
                .collect::<Vec<_>>();
            VisionPrepassKillfeedRow {
                row_id: row.row_id,
                slot: row.slot,
                quality: row.quality.clone(),
                stage1_score: row.stage1_score,
                fingerprint: row.fingerprint.clone(),
                layout_classification: row.segment.layout.classification.clone(),
                has_killer: row.segment.layout.has_killer,
                has_assister: row.segment.layout.has_assister,
                has_victim: row.segment.layout.has_victim,
                assist_count: row.segment.layout.assist_count,
                ambiguous: row.segment.layout.ambiguous,
                warnings: row.segment.layout.warnings.clone(),
                icon_count: row.segment.layout.icon_count,
                unknown_icon_count: row.segment.quality.unknown_icon_count,
                icons,
            }
        })
        .collect::<Vec<_>>();
    let semantics = VisionPrepassSemantics {
        assister_is_not_killer: ASSISTER_IS_NOT_KILLER,
        economy_inferred: ECONOMY_INFERRED,
        assists_pay_kill_reward: ASSISTS_PAY_KILL_REWARD,
    };
    Ok(VisionPrepassKillfeed {
        detector_version: KILLFEED_DETECTOR_VERSION.to_string(),
        segmentation_version: KILLFEED_SEGMENT_VERSION.to_string(),
        stage_boundary: KILLFEED_SEGMENT_STAGE_BOUNDARY.to_string(),
        presence: out.detection.presence,
        presence_score: out.detection.presence_score,
        presence_confidence: out.detection.presence_confidence,
        presence_level: out.detection.presence_level,
        row_count: rows.len(),
        rows,
        semantics,
    })
}

/// Run OCR-free scoreboard pixel presence/layout detection on a raw image.
pub fn scoreboard_prepass(
    image: &ScoreboardImage,
    input_kind: ScoreboardInputKind,
    roi_origin: (i64, i64),
    config: &ScoreboardDetectorConfig,
) -> Result<VisionPrepassScoreboard, String> {
    let detection = detect_scoreboard_image(image, input_kind, roi_origin, config)
        .map_err(|err| format!("scoreboard prepass: {err}"))?;
    let roi = detection.roi_detection();
    Ok(VisionPrepassScoreboard {
        detector_version: SCOREBOARD_DETECTOR_ALGO_VERSION.to_string(),
        input_kind: match detection.input_kind() {
            ScoreboardInputKind::Roi => "roi".to_string(),
            ScoreboardInputKind::FullFrame => "fullframe".to_string(),
            ScoreboardInputKind::Auto => "auto".to_string(),
        },
        presence: roi.presence,
        presence_score: roi.presence_score,
        presence_level: roi.presence_level,
        active_page: roi.active_tab_hint.page,
        active_page_confidence: roi.active_tab_hint.confidence,
        other_overlay_hint: roi.other_overlay_hint.kind,
        other_overlay_likely: roi.other_overlay_hint.likely,
        row_band_count: roi.row_band_count,
        column_band_count: roi.column_band_count,
    })
}

/// Wrap available Stage-1/Stage-3 deterministic prepass summaries.
pub fn combine_prepass(
    killfeed: Option<VisionPrepassKillfeed>,
    scoreboard: Option<VisionPrepassScoreboard>,
    warnings: Vec<String>,
) -> VisionPrepassSummary {
    VisionPrepassSummary {
        schema: VISION_PREPASS_SCHEMA.to_string(),
        note: VISION_PREPASS_NOTE.to_string(),
        killfeed,
        scoreboard,
        warnings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::vision::killfeed_pipeline::PipelineConfig;
    use crate::core::vision::scoreboard_detector::ScoreboardImage;

    #[test]
    fn empty_killfeed_roi_runs_detector_and_reports_no_rows() {
        let image = DetectorImage::rgb(409, 184, vec![100; 409 * 184 * 3]).unwrap();
        let summary = killfeed_prepass(&image, &[], (0, 0), &PipelineConfig::default()).unwrap();
        assert_eq!(summary.detector_version, KILLFEED_DETECTOR_VERSION);
        assert_eq!(summary.segmentation_version, KILLFEED_SEGMENT_VERSION);
        assert!(summary.semantics.assister_is_not_killer);
        assert!(!summary.semantics.economy_inferred);
        assert!(!summary.semantics.assists_pay_kill_reward);
        assert_eq!(summary.rows.len(), summary.row_count);
    }

    #[test]
    fn scoreboard_prepass_reports_detector_version_and_layout() {
        let image = ScoreboardImage::rgb_from_fn(640, 360, |_, _| (18, 18, 20)).unwrap();
        let summary = scoreboard_prepass(
            &image,
            ScoreboardInputKind::FullFrame,
            (0, 0),
            &ScoreboardDetectorConfig::default(),
        )
        .unwrap();
        assert_eq!(summary.detector_version, SCOREBOARD_DETECTOR_ALGO_VERSION);
        assert!(summary.presence_score.is_finite());
        assert!(summary.presence_score >= 0.0 && summary.presence_score <= 1.0);
    }

    #[test]
    fn killfeed_prepass_runs_stage1_detection_and_stage2_segmentation_without_ocr() {
        use crate::core::vision::icon::GrayImage;
        use crate::core::vision::killfeed_segment::SegmentTemplate;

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
        let template = SegmentTemplate {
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
            gray: GrayImage::from_fn(10, 8, |x, y| (110 + x * 10 + y * 4) as u8),
        };
        let mut img = neutral_background();
        let (y0, row_h, plate_x0, x1) = (13i32, 22i32, 230i32, 402i32);
        for y in y0..y0 + row_h {
            for x in plate_x0..x1 {
                let idx = ((y as u32 * W + x as u32) * 3) as usize;
                img.pixels[idx] = (img.pixels[idx] as f64 * 0.56) as u8;
                img.pixels[idx + 1] = (img.pixels[idx + 1] as f64 * 0.56) as u8;
                img.pixels[idx + 2] = (img.pixels[idx + 2] as f64 * 0.56 + 6.0) as u8;
            }
        }
        for x in plate_x0..x1 {
            let idx = ((y0 as u32 * W + x as u32) * 3) as usize;
            for channel in 0..3 {
                img.pixels[idx + channel] = (img.pixels[idx + channel] as u32 + 25).min(255) as u8;
            }
            let yb = y0 + row_h - 1;
            let idx = ((yb as u32 * W + x as u32) * 3) as usize;
            for channel in 0..3 {
                img.pixels[idx + channel] = (img.pixels[idx + channel] as u32 + 20).min(255) as u8;
            }
        }
        let white = (230, 230, 230);
        for gx in [250, 257, 264, 271] {
            fill(&mut img, gx, 22, 5, 6, white);
        }
        for gx in [295, 302, 309, 316] {
            fill(&mut img, gx, 22, 5, 6, white);
        }
        for yy in 0..8u32 {
            for xx in 0..10u32 {
                let v = template.gray.pixels[(yy * 10 + xx) as usize];
                set_px(&mut img, 280 + xx as i32, 20 + yy as i32, (v, v, v));
            }
        }
        let mut config = PipelineConfig::default();
        config.segment.expected_icon_height = 10.0;
        let summary = killfeed_prepass(&img, &[template], (871, 37), &config).unwrap();
        assert!(summary.presence, "synthetic row should trigger Stage 1");
        assert!(!summary.rows.is_empty(), "Stage 2 rows should be emitted");
        let row = &summary.rows[0];
        assert!(
            row.has_killer && row.has_victim,
            "Stage 2 roles expected: {row:?}"
        );
        assert!(row
            .icons
            .iter()
            .any(|icon| icon.raw_icon_id.as_deref() == Some("synthetic_icon")));
        assert!(summary.semantics.assister_is_not_killer);
        assert!(!summary.semantics.economy_inferred);
        assert!(!summary.semantics.assists_pay_kill_reward);
    }

    #[test]
    fn combine_prepass_sets_schema_and_explicit_no_ocr_note() {
        let summary = combine_prepass(None, None, vec![]);
        assert_eq!(summary.schema, VISION_PREPASS_SCHEMA);
        assert!(summary.note.contains("no OCR"));
    }
}
