//! Canonical 1080p-equivalent evaluation-frame normalization policy.
//!
//! Evaluation frames are normalized to a 1920x1080 canvas while preserving the
//! source aspect ratio and padding the remaining canvas area with black:
//!
//! * 16:9 sources (1280x720, 1920x1080, 2560x1440, 3840x2160) fill the canvas
//!   exactly after uniform scale-up/down;
//! * wider-than-16:9 sources (e.g. 21:9 ultrawide) are width-limited and
//!   letterboxed with top/bottom black bars;
//! * narrower-than-16:9 sources (e.g. 4:3) are height-limited and pillarboxed
//!   with left/right black bars.
//!
//! This module is pure geometry (no image decoding/resampling dependency). It
//! defines the deterministic plan shared with the offline Python normalization
//! helper (`crates/engine/scripts/vision/frame_normalization.py`) and provides
//! ROI-coordinate mapping for normalized evaluation frames.

use super::layout::PixelRect;
use serde::{Deserialize, Serialize};

/// Canonical evaluation frame width (1080p-class, 16:9).
pub const CANONICAL_EVALUATION_WIDTH: u32 = 1920;
/// Canonical evaluation frame height (1080p-class, 16:9).
pub const CANONICAL_EVALUATION_HEIGHT: u32 = 1080;
/// Version identifier recorded with normalization metadata.
pub const EVALUATION_NORMALIZATION_VERSION: &str = "cs2-evaluation-1080p-v1";
/// Historical Stage 0 downscaled capture resolution (legacy, not canonical).
pub const LEGACY_STAGE0_WIDTH: u32 = 1280;
/// Historical Stage 0 downscaled capture resolution (legacy, not canonical).
pub const LEGACY_STAGE0_HEIGHT: u32 = 720;

fn round_half_up_ratio(numerator: u64, denominator: u64) -> u32 {
    ((numerator + denominator / 2) / denominator) as u32
}

/// Deterministic normalization plan for one source frame size.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EvaluationNormalizationPlan {
    /// Normalization policy version.
    pub version: String,
    /// Source frame width in pixels.
    pub source_width: u32,
    /// Source frame height in pixels.
    pub source_height: u32,
    /// Canonical output canvas width.
    pub canvas_width: u32,
    /// Canonical output canvas height.
    pub canvas_height: u32,
    /// Resized content width inside the canvas.
    pub content_width: u32,
    /// Resized content height inside the canvas.
    pub content_height: u32,
    /// Content horizontal offset inside the canvas (pillarbox left).
    pub offset_x: u32,
    /// Content vertical offset inside the canvas (letterbox top).
    pub offset_y: u32,
    /// Padding color (black).
    pub padding_color: [u8; 3],
    /// Stable policy label.
    pub policy: String,
}

impl EvaluationNormalizationPlan {
    /// Build a plan for positive source dimensions.
    pub fn for_source(source_width: u32, source_height: u32) -> Result<Self, String> {
        if source_width == 0 || source_height == 0 {
            return Err("source frame dimensions must be positive".to_string());
        }
        let sw = source_width as u64;
        let sh = source_height as u64;
        let cw = CANONICAL_EVALUATION_WIDTH as u64;
        let ch = CANONICAL_EVALUATION_HEIGHT as u64;
        // Wider than or equal to 16:9 -> width-limited; narrower -> height-limited.
        let (content_width, content_height) = if sw * ch >= sh * cw {
            let content_height =
                round_half_up_ratio(sh * cw, sw).clamp(1, CANONICAL_EVALUATION_HEIGHT);
            (CANONICAL_EVALUATION_WIDTH, content_height)
        } else {
            let content_width =
                round_half_up_ratio(sw * ch, sh).clamp(1, CANONICAL_EVALUATION_WIDTH);
            (content_width, CANONICAL_EVALUATION_HEIGHT)
        };
        let offset_x = (CANONICAL_EVALUATION_WIDTH - content_width) / 2;
        let offset_y = (CANONICAL_EVALUATION_HEIGHT - content_height) / 2;
        Ok(Self {
            version: EVALUATION_NORMALIZATION_VERSION.to_string(),
            source_width,
            source_height,
            canvas_width: CANONICAL_EVALUATION_WIDTH,
            canvas_height: CANONICAL_EVALUATION_HEIGHT,
            content_width,
            content_height,
            offset_x,
            offset_y,
            padding_color: [0, 0, 0],
            policy: "fit_contain_center_black_pad".to_string(),
        })
    }

    /// Whether this source resolution is the old downscaled Stage 0 corpus
    /// resolution (metrics from such frames remain legacy even after policy
    /// normalization).
    pub fn is_legacy_stage0_source(&self) -> bool {
        self.source_width == LEGACY_STAGE0_WIDTH && self.source_height == LEGACY_STAGE0_HEIGHT
    }

    /// Map a source pixel rectangle into the canonical evaluation canvas.
    pub fn map_rect_to_canvas(&self, rect: PixelRect) -> PixelRect {
        let map_x = |x: u32| -> u32 {
            let scaled = round_half_up_ratio(
                u64::from(x.min(self.source_width)) * u64::from(self.content_width),
                u64::from(self.source_width),
            );
            (self.offset_x + scaled).min(self.canvas_width)
        };
        let map_y = |y: u32| -> u32 {
            let scaled = round_half_up_ratio(
                u64::from(y.min(self.source_height)) * u64::from(self.content_height),
                u64::from(self.source_height),
            );
            (self.offset_y + scaled).min(self.canvas_height)
        };
        let x0 = map_x(rect.x).min(self.canvas_width.saturating_sub(1));
        let y0 = map_y(rect.y).min(self.canvas_height.saturating_sub(1));
        let x1 = map_x(rect.x.saturating_add(rect.w))
            .max(x0 + 1)
            .min(self.canvas_width);
        let y1 = map_y(rect.y.saturating_add(rect.h))
            .max(y0 + 1)
            .min(self.canvas_height);
        PixelRect::new(x0, y0, x1 - x0, y1 - y0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(w: u32, h: u32) -> EvaluationNormalizationPlan {
        EvaluationNormalizationPlan::for_source(w, h).unwrap()
    }

    #[test]
    fn standard_16_9_resolutions_fill_canonical_canvas() {
        for (w, h) in [(1280, 720), (1920, 1080), (2560, 1440), (3840, 2160)] {
            let p = plan(w, h);
            assert_eq!((p.canvas_width, p.canvas_height), (1920, 1080));
            assert_eq!((p.content_width, p.content_height), (1920, 1080));
            assert_eq!((p.offset_x, p.offset_y), (0, 0));
            assert_eq!(p.padding_color, [0, 0, 0]);
        }
        assert!(plan(1280, 720).is_legacy_stage0_source());
        assert!(!plan(2560, 1440).is_legacy_stage0_source());
    }

    #[test]
    fn ultrawide_is_letterboxed_with_aspect_preserved() {
        let p = plan(3440, 1440);
        assert_eq!((p.content_width, p.content_height), (1920, 804));
        assert_eq!((p.offset_x, p.offset_y), (0, 138));
        let p2 = plan(2560, 1080);
        assert_eq!((p2.content_width, p2.content_height), (1920, 810));
        assert_eq!((p2.offset_x, p2.offset_y), (0, 135));
    }

    #[test]
    fn narrow_four_three_is_pillarboxed_with_aspect_preserved() {
        let p = plan(1024, 768);
        assert_eq!((p.content_width, p.content_height), (1440, 1080));
        assert_eq!((p.offset_x, p.offset_y), (240, 0));
    }

    #[test]
    fn invalid_dimensions_rejected() {
        assert!(EvaluationNormalizationPlan::for_source(0, 720).is_err());
        assert!(EvaluationNormalizationPlan::for_source(1280, 0).is_err());
    }

    #[test]
    fn source_roi_box_maps_into_canonical_content_area() {
        let p = plan(1280, 720);
        let box_720 = PixelRect::new(871, 37, 409, 184);
        let mapped = p.map_rect_to_canvas(box_720);
        assert_eq!(mapped, PixelRect::new(1307, 56, 613, 276));
        let p_ultra = plan(3440, 1440);
        let full = p_ultra.map_rect_to_canvas(PixelRect::new(0, 0, 3440, 1440));
        assert_eq!(full, PixelRect::new(0, 138, 1920, 804));
    }
}
