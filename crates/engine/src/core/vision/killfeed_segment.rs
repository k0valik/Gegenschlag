//! Pure Rust killfeed row-content segmentation (Stage 2) core.
//!
//! Runtime-free, dependency-free (serde only) port of the offline prototype
//! `crates/engine/scripts/vision/killfeed_segment.py` (`killfeed-segmentation-v1`).
//! Callers supply an RGB8 row strip and template grayscale shapes; the module
//! performs foreground masking, connected components, icon-template matching
//! (raw-luma exact + 1px padded ZNCC, pair-merge gating), `+` assist-marker
//! detection, role splitting, outlier-trimmed role boxes and emits the same
//! camelCase row JSON schema as the Python `rows.jsonl` records (minus capture
//! metadata which belongs to the caller/harness envelope).
//!
//! Semantic invariants (ADR-003/005/008/009):
//! * Killer, every assister and victim remain distinct; assisters are never
//!   merged into the killer and `+` markers are separate token boxes.
//! * Icons/modifiers/unknown blobs are separate tokens; icons never gate
//!   killer+victim acceptance; unknown/ambiguous/low-confidence results are
//!   preserved raw rather than forced.
//! * Knife visual variants share canonical class `knife` (raw variant kept,
//!   variant tie flagged separately); shotguns keep exact ids.
//! * No OCR, no team-color/side inference, no economy/reward inference, no IO
//!   or network in this module.
//!
//! Template resampling mirrors Pillow's two-pass fixed-point Lanczos3
//! pipeline via [`super::icon::GrayImage::resample_lanczos`], keeping ZNCC
//! scores/boxes aligned with the Python diagnostic reference. Template loading
//! from disk/PNG is intentionally outside this pure core; a CLI/extractor seam
//! supplies [`SegmentTemplate`] values from the local gitignored manifest.

use std::collections::{BTreeMap, HashMap};
use std::fmt;

use serde::{Deserialize, Serialize};

use super::icon::GrayImage;

/// Row schema version emitted by this module.
pub const SCHEMA_VERSION: u32 = 1;
/// Algorithm version identifier matching the Python prototype rows.
pub const ALGO_VERSION: &str = "killfeed-segmentation-v1";
/// Stage boundary declaration matching the Python prototype rows.
pub const STAGE_BOUNDARY: &str = "stage2-row-content-split-no-ocr";
/// Tool/source identifier matching the Python prototype rows.
pub const TOOL_NAME: &str = "crates/engine/src/core/vision/killfeed_segment.rs";

/// Default minimum raw-luma ZNCC score for icon anchors.
pub const DEFAULT_MIN_ICON_SCORE: f64 = 0.68;
/// Default top-2 ambiguity margin for icon identity.
pub const DEFAULT_MARGIN: f64 = 0.04;
/// Default relative aspect tolerance between patch and template.
pub const DEFAULT_ASPECT_TOLERANCE: f64 = 0.40;
/// Default minimum score for pair-merged icon candidates.
pub const DEFAULT_MERGED_MIN_SCORE: f64 = 0.78;
/// Default required gain of a pair-merged candidate over either single piece.
pub const DEFAULT_MERGED_GAIN: f64 = 0.10;
/// Semantic guarantee: an assister is never merged into the killer.
pub const ASSISTER_IS_NOT_KILLER: bool = true;
/// Semantic guarantee: this stage performs no economy inference.
pub const ECONOMY_INFERRED: bool = false;
/// Semantic guarantee: assists never receive kill-reward money/credit here.
pub const ASSISTS_PAY_KILL_REWARD: bool = false;

/// Errors from pure killfeed row segmentation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SegmentError {
    /// Invalid image dimensions/pixel buffer.
    InvalidImage(String),
    /// Invalid configuration value.
    InvalidConfig(String),
    /// Invalid template definition (empty/dimension mismatch).
    InvalidTemplate(String),
}

impl fmt::Display for SegmentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidImage(m) => write!(f, "invalid segmentation image: {m}"),
            Self::InvalidConfig(m) => write!(f, "invalid segmentation config: {m}"),
            Self::InvalidTemplate(m) => write!(f, "invalid segmentation template: {m}"),
        }
    }
}

impl std::error::Error for SegmentError {}

/// Packed RGB8 row-strip image (row-major, no alpha/IO).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RgbImage {
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Row-major RGB triplets (`width * height * 3` bytes).
    pub pixels: Vec<u8>,
}

impl RgbImage {
    /// Construct and validate an RGB8 image.
    pub fn new(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self, SegmentError> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(3))
            .ok_or_else(|| SegmentError::InvalidImage("dimension overflow".to_string()))?;
        if width == 0 || height == 0 || pixels.len() != expected {
            return Err(SegmentError::InvalidImage(format!(
                "dimensions {width}x{height} require {expected} RGB bytes, got {}",
                pixels.len()
            )));
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    fn rgb(&self, x: usize, y: usize) -> (u8, u8, u8) {
        let idx = (y * self.width as usize + x) * 3;
        (self.pixels[idx], self.pixels[idx + 1], self.pixels[idx + 2])
    }
}

/// One icon template supplied by the caller/provider seam.
#[derive(Clone, Debug, PartialEq)]
pub struct SegmentTemplate {
    /// Raw template id (e.g. `ak47`, `icon_headshot`, `bayonet`).
    pub raw_icon_id: String,
    /// Canonical weapon class id when applicable (`knife` for knives).
    pub canonical_weapon_id: Option<String>,
    /// Taxonomy icon class (`weapon`, `modifier`, `utility`, ...).
    pub icon_class: String,
    /// Taxonomy semantic group (`rifle`, `shotgun`, `knife`, ...).
    pub semantic_group: Option<String>,
    /// Modifier flags (`headshot`, `penetrated`, ...).
    pub modifier_flags: Vec<String>,
    /// Whether this is a knife visual variant.
    pub is_knife: bool,
    /// Whether this is a weapon silhouette.
    pub is_weapon: bool,
    /// Whether this is a killfeed modifier icon.
    pub is_modifier: bool,
    /// Whether this is an environment/death-indicator icon.
    pub is_environment: bool,
    /// Whether this is an assist-marker icon (`flashbang_assist`).
    pub is_assist_marker: bool,
    /// Human-readable semantic meaning.
    pub meaning: String,
    /// Canonical tight-cropped grayscale template (shape-on-black).
    pub gray: GrayImage,
}

impl SegmentTemplate {
    /// Validate template shape.
    pub fn validate(&self) -> Result<(), SegmentError> {
        if self.raw_icon_id.trim().is_empty() {
            return Err(SegmentError::InvalidTemplate(
                "template rawIconId must not be empty".to_string(),
            ));
        }
        if self.gray.width == 0 || self.gray.height == 0 {
            return Err(SegmentError::InvalidTemplate(format!(
                "template {} has zero dimensions",
                self.raw_icon_id
            )));
        }
        let expected = self.gray.width as usize * self.gray.height as usize;
        if self.gray.pixels.len() != expected {
            return Err(SegmentError::InvalidTemplate(format!(
                "template {} gray pixels {} != {expected}",
                self.raw_icon_id,
                self.gray.pixels.len()
            )));
        }
        Ok(())
    }

    fn aspect(&self) -> f64 {
        self.gray.width as f64 / self.gray.height.max(1) as f64
    }
}

/// Segmentation configuration (defaults match the Python prototype).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentConfig {
    /// Expected icon height in strip pixels (derived from resolution/HUD scale).
    pub expected_icon_height: f64,
    /// Minimum raw-luma ZNCC score for single icon anchors.
    pub min_icon_score: f64,
    /// Minimum top-2 margin before flagging ambiguity.
    pub margin: f64,
    /// Relative aspect tolerance between patch and template.
    pub aspect_tolerance: f64,
    /// Minimum score for pair-merged icon candidates.
    pub merged_min_score: f64,
    /// Required gain of pair-merged candidate over best single piece.
    pub merged_gain: f64,
}

impl Default for SegmentConfig {
    fn default() -> Self {
        Self {
            expected_icon_height: 16.0,
            min_icon_score: DEFAULT_MIN_ICON_SCORE,
            margin: DEFAULT_MARGIN,
            aspect_tolerance: DEFAULT_ASPECT_TOLERANCE,
            merged_min_score: DEFAULT_MERGED_MIN_SCORE,
            merged_gain: DEFAULT_MERGED_GAIN,
        }
    }
}

impl SegmentConfig {
    /// Validate configuration values.
    pub fn validate(&self) -> Result<(), SegmentError> {
        if !self.expected_icon_height.is_finite() || self.expected_icon_height <= 0.0 {
            return Err(SegmentError::InvalidConfig(
                "expected_icon_height must be positive".to_string(),
            ));
        }
        for (name, val) in [
            ("min_icon_score", self.min_icon_score),
            ("margin", self.margin),
            ("aspect_tolerance", self.aspect_tolerance),
            ("merged_min_score", self.merged_min_score),
            ("merged_gain", self.merged_gain),
        ] {
            if !val.is_finite() || val < 0.0 {
                return Err(SegmentError::InvalidConfig(format!(
                    "{name} must be finite and non-negative"
                )));
            }
        }
        Ok(())
    }
}

/// Axis-aligned pixel rectangle in row-strip coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentRect {
    /// Left pixel.
    pub x: i32,
    /// Top pixel.
    pub y: i32,
    /// Width in pixels.
    pub w: i32,
    /// Height in pixels.
    pub h: i32,
}

impl SegmentRect {
    /// Construct a rectangle.
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }
}

/// Semantic guarantee emitted in envelopes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentSemantics {
    /// Assister is never merged into killer.
    pub assister_is_not_killer: bool,
    /// No economy inference is performed by this stage.
    pub economy_inferred: bool,
    /// Assists pay no kill reward.
    pub assists_pay_kill_reward: bool,
}

/// One top-candidate entry for an icon match.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IconCandidate {
    /// Raw icon template id.
    pub raw_icon_id: String,
    /// Raw ZNCC score.
    pub score: f64,
    /// Taxonomy semantic group.
    pub semantic_group: Option<String>,
    /// Whether the template is a knife variant.
    pub is_knife: bool,
}

/// Segmented role box (row-strip local coordinates plus optional mapped rects).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleBox {
    /// Role name (`killer` / `assister` / `victim`).
    pub role: String,
    /// Whether the role was detected.
    pub present: bool,
    /// Row-strip local rectangle.
    pub rect_row: Option<SegmentRect>,
    /// Optional ROI-local rectangle (caller-filled from capture metadata).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rect_roi: Option<SegmentRect>,
    /// Optional source-frame rectangle (caller-filled).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rect_source: Option<SegmentRect>,
    /// Optional source-frame rectangle (alias, caller-filled).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_frame: Option<SegmentRect>,
    /// Role confidence 0..=1.
    pub confidence: f64,
    /// Whether the role box/decision is ambiguous.
    pub ambiguous: bool,
    /// Primary ambiguity string.
    pub ambiguity: String,
    /// All ambiguity flags.
    pub ambiguity_flags: Vec<String>,
    /// Number of glyph components in the box.
    pub glyph_components: usize,
    /// Optional name-strip crop path written by CLI/harness.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_strip_file: Option<String>,
}

/// Role outputs kept strictly separated.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Roles {
    /// Killer role.
    pub killer: RoleBox,
    /// Assisters (never merged into killer).
    pub assisters: Vec<RoleBox>,
    /// Victim role.
    pub victim: RoleBox,
}

/// Separate `+` assist marker token.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistMarker {
    /// Token kind.
    pub kind: String,
    /// Role marker (`plus`).
    pub role_marker: String,
    /// Token text (`+`).
    pub token: String,
    /// Synthetic template id.
    pub template_id: String,
    /// Row-strip local rectangle.
    pub rect_row: SegmentRect,
    /// Optional ROI-local rectangle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rect_roi: Option<SegmentRect>,
    /// Optional source-frame rectangle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rect_source: Option<SegmentRect>,
    /// Optional source-frame alias.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_frame: Option<SegmentRect>,
    /// Marker score.
    pub score: f64,
    /// Marker confidence.
    pub confidence: f64,
    /// Ambiguous flag (markers are currently unambiguous).
    pub ambiguous: bool,
    /// Ambiguity string.
    pub ambiguity: String,
    /// Ambiguity flags.
    pub ambiguity_flags: Vec<String>,
    /// Always true: marker is not part of a name box.
    pub separate_from_names: bool,
}

/// One segmented icon/modifier/unknown token.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IconEntry {
    /// Raw matched template id (None for unknown blobs).
    pub raw_icon_id: Option<String>,
    /// Alias for rawIconId (Python schema compatibility).
    pub weapon: Option<String>,
    /// Canonical weapon class id (`knife` for knife variants).
    pub canonical_weapon_id: Option<String>,
    /// Taxonomy icon class.
    pub icon_class: String,
    /// Taxonomy semantic group.
    pub semantic_group: Option<String>,
    /// Modifier flags.
    pub modifier_flags: Vec<String>,
    /// Knife variant flag.
    pub is_knife: bool,
    /// Weapon flag.
    pub is_weapon: bool,
    /// Modifier flag.
    pub is_modifier: bool,
    /// Environment/death-indicator flag.
    pub is_environment: bool,
    /// Assist-marker icon flag.
    pub is_assist_marker: bool,
    /// Human-readable meaning.
    pub meaning: String,
    /// Raw ZNCC score.
    pub score: f64,
    /// Confidence.
    pub confidence: f64,
    /// Class-level confidence.
    pub class_confidence: f64,
    /// Threshold used for acceptance.
    pub threshold: f64,
    /// Unambiguous match flag.
    pub unambiguous: bool,
    /// Ambiguous match flag.
    pub ambiguous: bool,
    /// Templates within ambiguity margin.
    pub ambiguous_with: Vec<String>,
    /// Knife raw-variant tie flag.
    pub raw_variant_ambiguous: bool,
    /// Unknown/unmatched token flag.
    pub unknown: bool,
    /// Decision (`matched`/`ambiguous`/`unknown_icon`/`unmatched`).
    pub decision: String,
    /// Top candidates.
    pub top_candidates: Vec<IconCandidate>,
    /// Row-strip local rectangle.
    pub rect_row: SegmentRect,
    /// Optional ROI-local rectangle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rect_roi: Option<SegmentRect>,
    /// Optional source-frame rectangle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rect_source: Option<SegmentRect>,
    /// Optional source-frame alias.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_frame: Option<SegmentRect>,
    /// Role hint (`separator`/`leading`/`trailing`/`unassigned`).
    pub role_hint: String,
    /// Whether the icon sits between name regions (separator).
    pub separator: bool,
}

/// Layout classification/flags.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayoutInfo {
    /// Layout classification (`assisted_kill`/`normal_kill`/...).
    pub classification: String,
    /// Whether a killer box is present.
    pub has_killer: bool,
    /// Whether any assister box is present.
    pub has_assister: bool,
    /// Number of assister boxes.
    pub assist_count: usize,
    /// Whether a victim box is present.
    pub has_victim: bool,
    /// Whether separator icons were found.
    pub has_separator_icons: bool,
    /// Number of icon tokens.
    pub icon_count: usize,
    /// Number of `+` marker tokens.
    pub assist_marker_count: usize,
    /// Layout confidence.
    pub confidence: f64,
    /// Whether anything is ambiguous.
    pub ambiguous: bool,
    /// Ambiguity flags.
    pub ambiguity_flags: Vec<String>,
    /// Warnings (deduplicated).
    pub warnings: Vec<String>,
}

/// Quality/diagnostics info.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QualityInfo {
    /// Optional row quality string from capture metadata (caller-filled).
    pub row_quality: Option<String>,
    /// Median text contrast.
    pub median_contrast: f64,
    /// Low contrast flag.
    pub low_contrast: bool,
    /// Content left pixel.
    pub content_left: i32,
    /// Content right pixel.
    pub content_right: i32,
    /// Foreground text component count.
    pub foreground_components: usize,
    /// Expected icon height used.
    pub expected_icon_height: f64,
    /// Anchor count.
    pub icon_anchor_count: usize,
    /// Unknown icon token count.
    pub unknown_icon_count: usize,
}

/// Debug metrics.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebugInfo {
    /// Text component count.
    pub text_component_count: usize,
    /// Icon token count.
    pub icon_component_count: usize,
    /// Text components strictly between separator icons.
    pub mixed_text_between_separators: usize,
}

/// Segmented row output matching the Python `rows.jsonl` schema subset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentRowOutput {
    /// Row schema version.
    pub schema_version: u32,
    /// Algorithm version.
    pub algo_version: String,
    /// Stage boundary declaration.
    pub stage_boundary: String,
    /// Layout result.
    pub layout: LayoutInfo,
    /// Role boxes.
    pub roles: Roles,
    /// Separate `+` markers.
    pub assist_markers: Vec<AssistMarker>,
    /// Icon tokens.
    pub icons: Vec<IconEntry>,
    /// Quality diagnostics.
    pub quality: QualityInfo,
    /// Debug metrics.
    pub debug: DebugInfo,
}

/// Versioned multi-row envelope for harness/eval integration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentEnvelope {
    /// Schema version.
    pub schema_version: u32,
    /// Algorithm version.
    pub algo_version: String,
    /// Tool/source id.
    pub tool: String,
    /// Semantic guarantees emitted alongside rows.
    pub semantics: SegmentSemantics,
    /// Segmented rows (capture metadata added by caller).
    pub rows: Vec<SegmentRowOutput>,
}

/// Wrap segmented rows in the deterministic harness envelope.
pub fn to_envelope(rows: Vec<SegmentRowOutput>) -> SegmentEnvelope {
    SegmentEnvelope {
        schema_version: SCHEMA_VERSION,
        algo_version: ALGO_VERSION.to_string(),
        tool: TOOL_NAME.to_string(),
        semantics: SegmentSemantics {
            assister_is_not_killer: ASSISTER_IS_NOT_KILLER,
            economy_inferred: ECONOMY_INFERRED,
            assists_pay_kill_reward: ASSISTS_PAY_KILL_REWARD,
        },
        rows,
    }
}

#[derive(Clone, Debug)]
struct Mask {
    w: usize,
    h: usize,
    bits: Vec<bool>,
}

impl Mask {
    fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            bits: vec![false; w * h],
        }
    }

    fn get(&self, x: i32, y: i32) -> bool {
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 {
            return false;
        }
        self.bits[y as usize * self.w + x as usize]
    }

    fn set(&mut self, x: usize, y: usize, value: bool) {
        self.bits[y * self.w + x] = value;
    }
}

#[derive(Clone, Debug)]
struct Comp {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    w: i32,
    h: i32,
    area: usize,
    pts: Vec<(i32, i32)>,
    merged: bool,
    merged_best_single: f64,
}

impl Comp {
    fn rect(&self) -> SegmentRect {
        SegmentRect::new(self.x0, self.y0, self.w, self.h)
    }
}

struct RowModel {
    w: usize,
    h: usize,
    luma: Vec<i32>,
    col_bg: Vec<i32>,
    mask: Mask,
    comps: Vec<Comp>,
    icon_comps: Vec<Comp>,
}

fn components_from_mask(mask: &Mask) -> Vec<Comp> {
    let w = mask.w;
    let h = mask.h;
    let mut seen = vec![false; w * h];
    let mut comps = Vec::new();
    for x in 0..w {
        for y in 0..h {
            if !mask.get(x as i32, y as i32) || seen[y * w + x] {
                continue;
            }
            let mut stack = vec![(x as i32, y as i32)];
            seen[y * w + x] = true;
            let mut pts = Vec::new();
            while let Some((cx, cy)) = stack.pop() {
                pts.push((cx, cy));
                for dx in -1..=1 {
                    let nx = cx + dx;
                    if nx < 0 || nx >= w as i32 {
                        continue;
                    }
                    for dy in -1..=1 {
                        let ny = cy + dy;
                        if ny < 0 || ny >= h as i32 {
                            continue;
                        }
                        let idx = ny as usize * w + nx as usize;
                        if mask.get(nx, ny) && !seen[idx] {
                            seen[idx] = true;
                            stack.push((nx, ny));
                        }
                    }
                }
            }
            let x0 = pts.iter().map(|p| p.0).min().unwrap_or(0);
            let x1 = pts.iter().map(|p| p.0).max().unwrap_or(0);
            let y0 = pts.iter().map(|p| p.1).min().unwrap_or(0);
            let y1 = pts.iter().map(|p| p.1).max().unwrap_or(0);
            comps.push(Comp {
                x0,
                y0,
                x1,
                y1,
                w: x1 - x0 + 1,
                h: y1 - y0 + 1,
                area: pts.len(),
                pts,
                merged: false,
                merged_best_single: 0.0,
            });
        }
    }
    comps
}

fn build_row_model(im: &RgbImage) -> RowModel {
    let w = im.width as usize;
    let h = im.height as usize;
    let mut rgb = Vec::with_capacity(w * h);
    let mut luma = vec![0i32; w * h];
    let mut sat = vec![0i32; w * h];
    for y in 0..h {
        for x in 0..w {
            let (r, g, b) = im.rgb(x, y);
            rgb.push((r, g, b));
            let idx = y * w + x;
            let l = (r as i32 * 299 + g as i32 * 587 + b as i32 * 114) / 1000;
            luma[idx] = l;
            sat[idx] = r.max(g).max(b) as i32 - r.min(g).min(b) as i32;
        }
    }
    let mut col_bg = vec![0i32; w];
    let mut col_bg_rgb = vec![(0i32, 0i32, 0i32); w];
    let mut mask = Mask::new(w, h);
    let mut icon_mask = Mask::new(w, h);
    let y_lo = 2usize.min(h);
    let y_hi = (h.saturating_sub(2)).max(3).min(h);
    for x in 0..w {
        let mut col: Vec<i32> = if y_lo < y_hi {
            (y_lo..y_hi).map(|y| luma[y * w + x]).collect()
        } else {
            vec![0]
        };
        col.sort_unstable();
        let bg = col[((col.len() as f64) * 0.25) as usize % col.len()];
        col_bg[x] = bg;
        let rs: Vec<i32> = (y_lo..y_hi).map(|y| rgb[y * w + x].0 as i32).collect();
        let mut gs: Vec<i32> = (y_lo..y_hi).map(|y| rgb[y * w + x].1 as i32).collect();
        let mut bs: Vec<i32> = (y_lo..y_hi).map(|y| rgb[y * w + x].2 as i32).collect();
        let mut rs2 = rs;
        rs2.sort_unstable();
        gs.sort_unstable();
        bs.sort_unstable();
        let n = gs.len().max(1);
        let mid = n / 2;
        let bg_rgb = (
            *rs2.get(mid).unwrap_or(&0),
            *gs.get(mid).unwrap_or(&0),
            *bs.get(mid).unwrap_or(&0),
        );
        col_bg_rgb[x] = bg_rgb;
        if h < 3 {
            continue;
        }
        for y in 1..h - 1 {
            let idx = y * w + x;
            let l = luma[idx];
            let (r, g, b) = rgb[idx];
            let (r, g, b) = (r as i32, g as i32, b as i32);
            let bright = l - bg >= 28 && l >= 70;
            let cd = (r - bg_rgb.0)
                .abs()
                .max((g - bg_rgb.1).abs())
                .max((b - bg_rgb.2).abs());
            let colorful = sat[idx] >= 30 && l >= 70 && b > r + 20 && b > g + 5 && cd >= 28;
            if bright || colorful {
                mask.set(x, y, true);
            }
            if bright && sat[idx] <= 65 {
                icon_mask.set(x, y, true);
            }
        }
    }
    let comps = components_from_mask(&mask);
    let icon_comps = components_from_mask(&icon_mask);
    let _ = (&rgb, &sat);
    RowModel {
        w,
        h,
        luma,
        col_bg,
        mask,
        icon_comps,
        comps,
    }
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round_ties_even() / 1000.0
}

fn ramp(v: f64, lo: f64, hi: f64) -> f64 {
    if hi <= lo {
        if v >= hi {
            1.0
        } else {
            0.0
        }
    } else {
        ((v - lo) / (hi - lo)).clamp(0.0, 1.0)
    }
}

fn is_line_noise(comp: &Comp, w: usize) -> bool {
    if comp.h <= 3 && comp.w >= (24.max((0.28 * w as f64) as i32)) {
        return true;
    }
    if comp.w >= (0.45 * w as f64) as i32 && comp.h <= 7 {
        return true;
    }
    false
}

fn touches_strip_edge(comp: &Comp, h: usize) -> bool {
    let guard = (1.0_f64.max((h as f64 * 0.05).round())) as i32;
    comp.y0 <= guard || comp.y1 >= h as i32 - 1
}

fn rects_overlap(a: &SegmentRect, b: &SegmentRect, pad: i32) -> bool {
    !(a.x + a.w - 1 + pad < b.x
        || b.x + b.w - 1 + pad < a.x
        || a.y + a.h - 1 + pad < b.y
        || b.y + b.h - 1 + pad < a.y)
}

fn is_glyph_comp(comp: &Comp, w: usize, max_w: usize, max_h: usize) -> bool {
    if comp.area < 2 || comp.h <= 2 {
        return false;
    }
    if is_line_noise(comp, w) {
        return false;
    }
    if comp.w > max_w as i32 || comp.h > max_h as i32 {
        return false;
    }
    true
}

fn comp_contrast(model: &RowModel, comp: &Comp) -> f64 {
    let mut vals = Vec::with_capacity(comp.pts.len());
    for &(x, y) in &comp.pts {
        if y < 1 || y >= model.h as i32 - 1 {
            continue;
        }
        let mut col: Vec<i32> = (1..model.h - 1)
            .map(|yy| model.luma[yy * model.w + x as usize])
            .collect();
        col.sort_unstable();
        let bg = col[(col.len() as f64 * 0.25) as usize % col.len().max(1)];
        vals.push((model.luma[y as usize * model.w + x as usize] - bg) as f64);
    }
    vals.sort_by(|a, b| a.total_cmp(b));
    vals.get(vals.len() / 2).copied().unwrap_or(0.0)
}

struct TemplateSet<'a> {
    templates: &'a [SegmentTemplate],
    by_id: HashMap<String, usize>,
    cache: HashMap<(usize, i32, i32), Vec<f64>>,
}

impl<'a> TemplateSet<'a> {
    fn new(templates: &'a [SegmentTemplate]) -> Result<Self, SegmentError> {
        let mut by_id = HashMap::new();
        for (idx, t) in templates.iter().enumerate() {
            t.validate()?;
            by_id.insert(t.raw_icon_id.clone(), idx);
        }
        Ok(Self {
            templates,
            by_id,
            cache: HashMap::new(),
        })
    }

    fn resized_gray(&mut self, idx: usize, w: i32, h: i32) -> Vec<f64> {
        let key = (idx, w, h);
        if let Some(v) = self.cache.get(&key) {
            return v.clone();
        }
        let t = &self.templates[idx];
        let img = t
            .gray
            .resample_lanczos(w.max(1) as u32, h.max(1) as u32)
            .unwrap_or_else(|_| t.gray.clone());
        let data: Vec<f64> = img.pixels.iter().map(|v| *v as f64).collect();
        self.cache.insert(key, data.clone());
        data
    }

    fn match_patch(
        &mut self,
        model: &RowModel,
        rect: SegmentRect,
        aspect_tol: f64,
    ) -> Vec<(f64, String)> {
        let (x0, y0, w, h) = (rect.x, rect.y, rect.w, rect.h);
        if w < 2 || h < 2 || x0 < 0 || y0 < 0 {
            return Vec::new();
        }
        if x0 + w > model.w as i32 || y0 + h > model.h as i32 {
            return Vec::new();
        }
        let mut ps = Vec::with_capacity((w * h) as usize);
        for yy in 0..h {
            for xx in 0..w {
                ps.push(model.luma[(y0 + yy) as usize * model.w + (x0 + xx) as usize] as f64);
            }
        }
        let mp = ps.iter().sum::<f64>() / ps.len() as f64;
        let vp: f64 = ps.iter().map(|v| (v - mp) * (v - mp)).sum();
        if vp <= 1e-6 {
            return Vec::new();
        }
        let patch_aspect = w as f64 / h as f64;
        let mut scores = Vec::new();
        for idx in 0..self.templates.len() {
            let ta = self.templates[idx].aspect();
            if (patch_aspect - ta).abs() / ta > aspect_tol {
                continue;
            }
            let tv = self.resized_gray(idx, w, h);
            let mt = tv.iter().sum::<f64>() / tv.len() as f64;
            let vt: f64 = tv.iter().map(|v| (v - mt) * (v - mt)).sum();
            if vt <= 1e-6 {
                continue;
            }
            let cov: f64 = ps
                .iter()
                .zip(tv.iter())
                .map(|(p, t)| (p - mp) * (t - mt))
                .sum();
            let z = cov / (vp * vt).sqrt();
            if z > 0.05 {
                scores.push((z, self.templates[idx].raw_icon_id.clone()));
            }
        }
        scores.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        scores.truncate(5);
        scores
    }

    fn match_patch_best(
        &mut self,
        model: &RowModel,
        comp: &Comp,
        aspect_tol: f64,
    ) -> (Vec<(f64, String)>, SegmentRect) {
        let mut best_box: Option<SegmentRect> = None;
        let mut merged: HashMap<String, f64> = HashMap::new();
        let mut best_top = -2.0_f64;
        for pad in [0, 1] {
            let x0 = (comp.x0 - pad).max(0);
            let y0 = (comp.y0 - pad).max(0);
            let x1 = (comp.x1 + pad).min(model.w as i32 - 1);
            let y1 = (comp.y1 + pad).min(model.h as i32 - 1);
            let rect = SegmentRect::new(x0, y0, x1 - x0 + 1, y1 - y0 + 1);
            let scores = self.match_patch(model, rect, aspect_tol);
            if let Some((top, _)) = scores.first() {
                if *top > best_top {
                    best_top = *top;
                    best_box = Some(rect);
                }
            }
            for (sc, tid) in &scores {
                let e = merged.entry(tid.clone()).or_insert(f64::NEG_INFINITY);
                if *sc > *e {
                    *e = *sc;
                }
            }
            if pad == 1 && best_box.is_none() {
                best_box = Some(rect);
            }
        }
        let mut combined: Vec<(f64, String)> = merged.into_iter().map(|(t, s)| (s, t)).collect();
        combined.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        combined.truncate(5);
        let box_rect =
            best_box.unwrap_or_else(|| SegmentRect::new(comp.x0, comp.y0, comp.w, comp.h));
        (combined, box_rect)
    }
}

fn classify_icon_match(
    scores: &[(f64, String)],
    templates: &TemplateSet<'_>,
    min_score: f64,
    margin: f64,
) -> Option<IconEntry> {
    let (top_score, top_id) = scores.first()?;
    let top_idx = *templates.by_id.get(top_id)?;
    let top = &templates.templates[top_idx];
    let conf = if *top_score >= min_score {
        ((*top_score - min_score) / (1.0 - min_score).max(1e-3)) * 0.5 + 0.5
    } else {
        0.0
    };
    let close: Vec<(f64, String)> = scores
        .iter()
        .filter(|(_, tid)| tid != top_id)
        .cloned()
        .collect();
    let mut ambiguous = false;
    let mut ambiguous_with = Vec::new();
    let mut raw_variant_ambiguous = false;
    let mut class_conf = conf;
    if top.is_knife {
        let knife_best = scores
            .iter()
            .filter(|(_, tid)| {
                templates
                    .by_id
                    .get(tid)
                    .map(|i| templates.templates[*i].is_knife)
                    .unwrap_or(false)
            })
            .map(|(s, _)| *s)
            .fold(top_score.min(-1.0), f64::max);
        let knife_best = knife_best.max(*top_score);
        let nonknife: Vec<(f64, String)> = scores
            .iter()
            .filter(|(_, tid)| {
                templates
                    .by_id
                    .get(tid)
                    .map(|i| !templates.templates[*i].is_knife)
                    .unwrap_or(false)
            })
            .cloned()
            .collect();
        let nonknife_score = nonknife.first().map(|(s, _)| *s).unwrap_or(0.0);
        class_conf = if knife_best >= min_score {
            ((knife_best - min_score) / (1.0 - min_score).max(1e-3)) * 0.5 + 0.5
        } else {
            0.0
        };
        let knife_variants: Vec<(f64, String)> = scores
            .iter()
            .filter(|(_, tid)| {
                tid != top_id
                    && templates
                        .by_id
                        .get(tid)
                        .map(|i| templates.templates[*i].is_knife)
                        .unwrap_or(false)
            })
            .cloned()
            .collect();
        if let Some((s_v, _)) = knife_variants.first() {
            if knife_best - *s_v < margin {
                raw_variant_ambiguous = true;
            }
        }
        if nonknife_score >= min_score && knife_best - nonknife_score < margin {
            ambiguous = true;
            ambiguous_with = nonknife
                .iter()
                .filter(|(s, _)| knife_best - *s < margin)
                .map(|(_, t)| t.clone())
                .take(3)
                .collect();
        } else if raw_variant_ambiguous {
            ambiguous_with = knife_variants
                .iter()
                .filter(|(s, _)| knife_best - *s < margin)
                .map(|(_, t)| t.clone())
                .take(3)
                .collect();
        }
    } else if let Some((s2, _)) = close.first() {
        if *top_score - *s2 < margin && *s2 >= min_score {
            ambiguous = true;
            ambiguous_with = close
                .iter()
                .filter(|(s, _)| *top_score - *s < margin)
                .map(|(_, t)| t.clone())
                .take(3)
                .collect();
        }
    }
    let accepted = *top_score >= min_score;
    let decision = if accepted && !ambiguous {
        "matched"
    } else if accepted {
        "ambiguous"
    } else {
        "unmatched"
    };
    Some(IconEntry {
        raw_icon_id: Some(top_id.clone()),
        weapon: Some(top_id.clone()),
        canonical_weapon_id: if top.is_knife {
            Some("knife".to_string())
        } else {
            top.canonical_weapon_id.clone()
        },
        icon_class: top.icon_class.clone(),
        semantic_group: top.semantic_group.clone(),
        modifier_flags: top.modifier_flags.clone(),
        is_knife: top.is_knife,
        is_weapon: top.is_weapon,
        is_modifier: top.is_modifier,
        is_environment: top.is_environment,
        is_assist_marker: top.is_assist_marker,
        meaning: top.meaning.clone(),
        score: round3(*top_score),
        confidence: round3(if accepted { conf } else { 0.0 }),
        class_confidence: round3(if accepted { class_conf } else { 0.0 }),
        threshold: min_score,
        unambiguous: accepted && !ambiguous,
        ambiguous: accepted && ambiguous,
        ambiguous_with: if accepted { ambiguous_with } else { Vec::new() },
        raw_variant_ambiguous,
        unknown: false,
        decision: decision.to_string(),
        top_candidates: scores
            .iter()
            .take(3)
            .map(|(s, tid)| {
                let idx = templates.by_id.get(tid).copied().unwrap_or(0);
                let t = &templates.templates[idx];
                IconCandidate {
                    raw_icon_id: tid.clone(),
                    score: round3(*s),
                    semantic_group: t.semantic_group.clone(),
                    is_knife: t.is_knife,
                }
            })
            .collect(),
        rect_row: SegmentRect::new(0, 0, 0, 0),
        rect_roi: None,
        rect_source: None,
        source_frame: None,
        role_hint: String::new(),
        separator: false,
    })
}

fn unknown_icon_match(
    scores: &[(f64, String)],
    templates: &TemplateSet<'_>,
    min_score: f64,
) -> IconEntry {
    IconEntry {
        raw_icon_id: None,
        weapon: None,
        canonical_weapon_id: None,
        icon_class: "unknown".to_string(),
        semantic_group: Some("unknown".to_string()),
        modifier_flags: Vec::new(),
        is_knife: false,
        is_weapon: false,
        is_modifier: false,
        is_environment: false,
        is_assist_marker: false,
        meaning: "unmatched/unknown icon-like token (raw preserved)".to_string(),
        score: round3(scores.first().map(|(s, _)| *s).unwrap_or(0.0)),
        confidence: 0.0,
        class_confidence: 0.0,
        threshold: min_score,
        unambiguous: false,
        ambiguous: true,
        ambiguous_with: scores
            .first()
            .map(|(_, t)| vec![t.clone()])
            .unwrap_or_default(),
        raw_variant_ambiguous: false,
        unknown: true,
        decision: "unknown_icon".to_string(),
        top_candidates: scores
            .iter()
            .take(3)
            .map(|(s, tid)| {
                let idx = templates.by_id.get(tid).copied().unwrap_or(0);
                let t = &templates.templates[idx];
                IconCandidate {
                    raw_icon_id: tid.clone(),
                    score: round3(*s),
                    semantic_group: t.semantic_group.clone(),
                    is_knife: t.is_knife,
                }
            })
            .collect(),
        rect_row: SegmentRect::new(0, 0, 0, 0),
        rect_roi: None,
        rect_source: None,
        source_frame: None,
        role_hint: String::new(),
        separator: false,
    }
}

fn accept_merged_match(score: f64, best_single: f64, merged_min_score: f64) -> bool {
    score >= merged_min_score && score >= best_single + DEFAULT_MERGED_GAIN
}

fn plus_runs_at(model: &RowModel, cx: i32, cy: i32) -> (i32, i32, i32, i32, i32, i32) {
    let w = model.w as i32;
    let h = model.h as i32;
    let contrast = |px: i32, py: i32| -> i32 {
        if px < 0 || px >= w || py < 0 || py >= h {
            return -999;
        }
        model.luma[py as usize * model.w + px as usize] - model.col_bg[px as usize]
    };
    if contrast(cx, cy) < 8 || model.luma[cy as usize * model.w + cx as usize] < 65 {
        return (0, 0, 0, 0, 0, 0);
    }
    let mut xl = cx;
    while xl > 0
        && contrast(xl - 1, cy) >= 8
        && model.luma[cy as usize * model.w + (xl - 1) as usize] >= 65
    {
        xl -= 1;
    }
    let mut xr = cx;
    while xr + 1 < w
        && contrast(xr + 1, cy) >= 8
        && model.luma[cy as usize * model.w + (xr + 1) as usize] >= 65
    {
        xr += 1;
    }
    let mut yt = cy;
    while yt > 0
        && contrast(cx, yt - 1) >= 8
        && model.luma[(yt - 1) as usize * model.w + cx as usize] >= 65
    {
        yt -= 1;
    }
    let mut yb = cy;
    while yb + 1 < h
        && contrast(cx, yb + 1) >= 8
        && model.luma[(yb + 1) as usize * model.w + cx as usize] >= 65
    {
        yb += 1;
    }
    (xr - xl + 1, yb - yt + 1, cx - xl, xr - cx, cy - yt, yb - cy)
}

fn plus_run_ok(r: (i32, i32, i32, i32, i32, i32)) -> bool {
    let (hs, vs, la, ra, ua, da) = r;
    if hs < 4 || vs < 4 || hs > 10 || vs > 9 {
        return false;
    }
    if la.min(ra).min(ua).min(da) < 1 {
        return false;
    }
    if la.max(ra) * 3 > (hs - 1) * 2 + 1 {
        return false;
    }
    if ua.max(da) * 3 > (vs - 1) * 2 + 1 {
        return false;
    }
    true
}

fn detect_plus_marker(comp: &Comp, model: &RowModel) -> (bool, f64) {
    let w = comp.w;
    let h = comp.h;
    if w < 3 || w > 9 || h < 3 || h > 8 {
        return (false, 0.0);
    }
    let aspect = w as f64 / h as f64;
    if !(0.65..=1.9).contains(&aspect) {
        return (false, 0.0);
    }
    let fill = comp.area as f64 / (w * h) as f64;
    if fill > 0.68 {
        return (false, 0.0);
    }
    let x0 = comp.x0;
    let y0 = comp.y0;
    let mut grid = vec![vec![false; w as usize]; h as usize];
    for &(x, y) in &comp.pts {
        grid[(y - y0) as usize][(x - x0) as usize] = true;
    }
    let row_cov: Vec<i32> = grid
        .iter()
        .map(|row| row.iter().filter(|v| **v).count() as i32)
        .collect();
    let col_cov: Vec<i32> = (0..w as usize)
        .map(|x| (0..h as usize).filter(|y| grid[*y][x]).count() as i32)
        .collect();
    let mut candidates: Vec<(i32, i32)> = Vec::new();
    if h >= 4 && w >= 4 {
        let full_rows: Vec<i32> = (0..h)
            .filter(|r| row_cov[*r as usize] >= 3.max((0.9 * w as f64).ceil() as i32))
            .collect();
        let full_cols: Vec<i32> = (0..w)
            .filter(|c| col_cov[*c as usize] >= 3.max((0.9 * h as f64).ceil() as i32))
            .collect();
        for &r in &full_rows {
            for &c in &full_cols {
                let r_lo = 0.3 * (h - 1) as f64;
                let r_hi = 0.7 * (h - 1) as f64;
                let c_lo = 0.3 * (w - 1) as f64;
                let c_hi = 0.7 * (w - 1) as f64;
                if !(r_lo <= r as f64 && r as f64 <= r_hi && c_lo <= c as f64 && c as f64 <= c_hi) {
                    continue;
                }
                if grid[r as usize][0]
                    && grid[r as usize][(w - 1) as usize]
                    && grid[0][c as usize]
                    && grid[(h - 1) as usize][c as usize]
                {
                    candidates.push((x0 + c, y0 + r));
                }
            }
        }
    }
    if candidates.is_empty() && h <= 3 && w >= 3 && w as f64 / h as f64 >= 1.2 {
        let r = row_cov
            .iter()
            .enumerate()
            .max_by_key(|(idx, cov)| (**cov, std::cmp::Reverse(*idx)))
            .map(|(idx, _)| idx)
            .unwrap_or(0) as i32;
        if row_cov[r as usize] >= 3.max((0.75 * w as f64).ceil() as i32) {
            let xs: Vec<i32> = (0..w).filter(|x| grid[r as usize][*x as usize]).collect();
            if let (Some(min_x), Some(max_x)) = (xs.iter().min(), xs.iter().max()) {
                candidates.push((x0 + (min_x + max_x) / 2, y0 + r));
            }
        }
    }
    if candidates.is_empty()
        && (8..=9).contains(&w)
        && (6..=7).contains(&h)
        && (0.5..=0.68).contains(&fill)
    {
        let mut found = None;
        let y_start = y0 + (h as f64 * 0.35) as i32;
        let y_end = y0 + (h as f64 * 0.65) as i32;
        let x_start = x0 + (w as f64 * 0.25) as i32;
        let x_end = x0 + (w as f64 * 0.75) as i32;
        'outer: for yy in y_start..=y_end {
            for xx in x_start..=x_end {
                let (hs, vs, la, ra, ua, da) = plus_runs_at(model, xx, yy);
                if !(8..=10).contains(&hs)
                    || !(4..=6).contains(&vs)
                    || la < 3
                    || ra < 3
                    || ua < 2
                    || da < 2
                {
                    continue;
                }
                if la.max(ra) * 3 > (hs - 1) * 2 + 1 || ua.max(da) * 3 > (vs - 1) * 2 + 1 {
                    continue;
                }
                found = Some((xx, yy));
                break 'outer;
            }
        }
        if let Some(pos) = found {
            candidates.push(pos);
        }
    }
    let mut best = 0.0_f64;
    for (cx, cy) in candidates {
        let s1 = plus_runs_at(model, cx, cy);
        let mut best_r = if plus_run_ok(s1) { Some(s1) } else { None };
        for dx in [-1, 1] {
            let s2 = plus_runs_at(model, cx + dx, cy);
            if plus_run_ok(s2) && best_r.map(|b| s2.1 > b.1).unwrap_or(true) {
                best_r = Some(s2);
            }
        }
        if let Some(r) = best_r {
            let score = 0.5 * ramp(r.0 as f64, 4.0, 6.0) + 0.5 * ramp(r.1 as f64, 4.0, 6.0);
            best = best.max(score.min(1.0));
        }
    }
    if best <= 0.0 {
        (false, 0.0)
    } else {
        (true, best)
    }
}

fn push_unique(v: &mut Vec<String>, value: &str) {
    if !v.iter().any(|x| x == value) {
        v.push(value.to_string());
    }
}

fn role_bbox(comps: &[Comp], max_glyph_h: i32, h: usize) -> Option<SegmentRect> {
    if comps.is_empty() {
        return None;
    }
    let mut line_comps: Vec<&Comp> = comps
        .iter()
        .filter(|c| c.h <= max_glyph_h - 1 && !touches_strip_edge(c, h) && c.area >= 3)
        .collect();
    if line_comps.is_empty() {
        line_comps = comps
            .iter()
            .filter(|c| c.h <= max_glyph_h && !touches_strip_edge(c, h) && c.area >= 3)
            .collect();
    }
    let mut boxes: Vec<(i32, i32, i32, i32)> = Vec::new();
    if !line_comps.is_empty() {
        let ly0 = line_comps.iter().map(|c| c.y0).min().unwrap_or(0);
        let ly1 = line_comps.iter().map(|c| c.y1).max().unwrap_or(0);
        for c in comps {
            if c.y1 < ly0 || c.y0 > ly1 {
                continue;
            }
            let cy0 = c.y0.max(ly0);
            let cy1 = c.y1.min(ly1);
            if cy1 >= cy0 {
                boxes.push((c.x0, cy0, c.x1, cy1));
            }
        }
    }
    if boxes.is_empty() {
        boxes = comps.iter().map(|c| (c.x0, c.y0, c.x1, c.y1)).collect();
    }
    let x0 = boxes.iter().map(|b| b.0).min().unwrap_or(0);
    let y0 = boxes.iter().map(|b| b.1).min().unwrap_or(0);
    let x1 = boxes.iter().map(|b| b.2).max().unwrap_or(0);
    let y1 = boxes.iter().map(|b| b.3).max().unwrap_or(0);
    Some(SegmentRect::new(x0, y0, x1 - x0 + 1, y1 - y0 + 1))
}

fn best_piece_score(
    model: &RowModel,
    tset: &mut TemplateSet<'_>,
    comp: &Comp,
    aspect_tol: f64,
    cache: &mut HashMap<(i32, i32, i32, i32), f64>,
) -> f64 {
    let key = (comp.x0, comp.y0, comp.x1, comp.y1);
    if let Some(v) = cache.get(&key) {
        return *v;
    }
    let (scores, _) = tset.match_patch_best(model, comp, aspect_tol);
    let v = scores.first().map(|(s, _)| *s).unwrap_or(0.0);
    cache.insert(key, v);
    v
}

#[derive(Clone, Debug)]
struct Anchor {
    entry: IconEntry,
    rect: SegmentRect,
    score: f64,
}

#[derive(Clone, Debug)]
struct IconToken {
    entry: IconEntry,
    rect: SegmentRect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UnitKind {
    Text(usize),
    Icon(usize),
    Unknown(usize),
}

#[derive(Clone, Debug)]
struct Unit {
    kind: UnitKind,
    id: usize,
    x0: i32,
    x1: i32,
    y0: i32,
    y1: i32,
}

fn is_glyph_ok(
    c: &Comp,
    model: &RowModel,
    unk_icon_comps: &[Comp],
    max_content_comp_w: i32,
    max_glyph_h: i32,
    tall_narrow_h: i32,
) -> bool {
    let crect = c.rect();
    if unk_icon_comps
        .iter()
        .any(|u| rects_overlap(&crect, &u.rect(), 0))
    {
        return false;
    }
    if is_glyph_comp(
        c,
        model.w,
        max_content_comp_w as usize,
        max_glyph_h as usize,
    ) {
        return true;
    }
    c.area >= 3
        && !is_line_noise(c, model.w)
        && c.w <= 10
        && c.h <= tall_narrow_h
        && !(c.h >= 8 && c.area as f64 / (c.w * c.h) as f64 > 0.68)
}

/// Reusable template-matching session across multiple rows.
///
/// Keeps the resized-template cache alive between rows (same output as calling
/// [`segment_row`] per row), which is the intended seam for runtime/CLI batch
/// segmentation. Templates are validated once on construction.
pub struct SegmentSession<'a> {
    tset: TemplateSet<'a>,
}

impl<'a> SegmentSession<'a> {
    /// Construct a session from validated caller-provided templates.
    pub fn new(templates: &'a [SegmentTemplate]) -> Result<Self, SegmentError> {
        Ok(Self {
            tset: TemplateSet::new(templates)?,
        })
    }

    /// Segment one row strip using this session's template cache.
    pub fn segment_row(
        &mut self,
        im: &RgbImage,
        config: &SegmentConfig,
    ) -> Result<SegmentRowOutput, SegmentError> {
        segment_row_with_tset(im, &mut self.tset, config)
    }

    /// Segment a sequence of row strips into a versioned envelope.
    pub fn segment_rows(
        &mut self,
        rows: &[RgbImage],
        config: &SegmentConfig,
    ) -> Result<SegmentEnvelope, SegmentError> {
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push(self.segment_row(row, config)?);
        }
        Ok(to_envelope(out))
    }
}

/// Segment one killfeed row strip into killer/assisters/victim, separate `+`
/// markers and icon tokens using the supplied templates and config.
pub fn segment_row(
    im: &RgbImage,
    templates: &[SegmentTemplate],
    config: &SegmentConfig,
) -> Result<SegmentRowOutput, SegmentError> {
    let mut tset = TemplateSet::new(templates)?;
    segment_row_with_tset(im, &mut tset, config)
}

fn segment_row_with_tset(
    im: &RgbImage,
    tset: &mut TemplateSet<'_>,
    config: &SegmentConfig,
) -> Result<SegmentRowOutput, SegmentError> {
    config.validate()?;
    let model = build_row_model(im);
    let w = model.w;
    let h = model.h;
    let exp = config.expected_icon_height;
    let icon_min_h = 4.max((0.55 * exp).round() as i32);
    let icon_min_area = 12.max((0.08 * exp * exp).round() as usize);
    let unknown_icon_h = 9.max((0.68 * exp).round() as i32);
    let max_icon_w = 24.max((exp * 6.0).round() as i32);
    let max_content_comp_w = 72.max((exp * 4.5).round() as i32);
    let max_glyph_h = 9.max((exp * 0.68).round() as i32);
    let gap_thresh = 5.max((0.55 * exp).round() as i32);
    let mut warnings: Vec<String> = Vec::new();
    let mut ambiguities: Vec<String> = Vec::new();

    let piece_min_h = 4.max((0.30 * exp).round() as i32);
    let mut pieces: Vec<Comp> = model
        .icon_comps
        .iter()
        .filter(|c| {
            c.h >= piece_min_h
                && c.w >= 3
                && c.w <= max_icon_w
                && c.area >= 8.max((0.03 * exp * exp).round() as usize)
                && !is_line_noise(c, w)
                && !touches_strip_edge(c, h)
        })
        .cloned()
        .collect();
    pieces.sort_by_key(|c| c.x0);
    let merge_gap = 4.max((0.30 * exp).round() as i32);
    let mut piece_best_cache: HashMap<(i32, i32, i32, i32), f64> = HashMap::new();
    let mut cand_boxes: Vec<Comp> = Vec::new();
    let mut seen_boxes: std::collections::HashSet<(i32, i32, i32, i32)> =
        std::collections::HashSet::new();
    for c in &pieces {
        let key = (c.x0, c.y0, c.x1, c.y1);
        if seen_boxes.insert(key) {
            cand_boxes.push(c.clone());
        }
        for m in &model.comps {
            if !(m.x0 <= c.x0 && m.x1 >= c.x1 && m.y0 <= c.y0 && m.y1 >= c.y1) {
                continue;
            }
            if (m.x0, m.y0, m.x1, m.y1) == key {
                continue;
            }
            if touches_strip_edge(m, h) || is_line_noise(m, w) {
                continue;
            }
            if m.w > max_icon_w || m.h > (icon_min_h + 4).max((exp * 1.4).round() as i32) {
                continue;
            }
            if m.area < c.area || m.area > 4 * c.area {
                continue;
            }
            let mkey = (m.x0, m.y0, m.x1, m.y1);
            if !seen_boxes.insert(mkey) {
                continue;
            }
            let mut derived = m.clone();
            derived.merged = false;
            derived.merged_best_single = 0.0;
            cand_boxes.push(derived);
        }
    }
    for i in 0..pieces.len() {
        let a = &pieces[i];
        for j in (i + 1)..pieces.len() {
            let b = &pieces[j];
            let gap = b.x0 - a.x1 - 1;
            if gap > merge_gap {
                break;
            }
            if gap < -2 {
                continue;
            }
            if !(a.y0 <= b.y1 && b.y0 <= a.y1) {
                continue;
            }
            let x0 = a.x0.min(b.x0);
            let y0 = a.y0.min(b.y0);
            let x1 = a.x1.max(b.x1);
            let y1 = a.y1.max(b.y1);
            if (x1 - x0 + 1) > max_icon_w
                || (y1 - y0 + 1) > (icon_min_h + 4).max((exp * 1.4).round() as i32)
            {
                continue;
            }
            let guard = (1.0_f64.max((h as f64 * 0.05).round())) as i32;
            if y0 <= guard || y1 >= h as i32 - 1 {
                continue;
            }
            let key = (x0, y0, x1, y1);
            if !seen_boxes.insert(key) {
                continue;
            }
            let mut pts = a.pts.clone();
            pts.extend_from_slice(&b.pts);
            let single_a = best_piece_score(
                &model,
                tset,
                a,
                config.aspect_tolerance,
                &mut piece_best_cache,
            );
            let single_b = best_piece_score(
                &model,
                tset,
                b,
                config.aspect_tolerance,
                &mut piece_best_cache,
            );
            cand_boxes.push(Comp {
                x0,
                y0,
                x1,
                y1,
                w: x1 - x0 + 1,
                h: y1 - y0 + 1,
                area: pts.len(),
                pts,
                merged: true,
                merged_best_single: single_a.max(single_b),
            });
        }
    }
    let merged_min_score = config
        .merged_min_score
        .max(config.min_icon_score + config.merged_gain);
    let mut anchor_cands: Vec<Anchor> = Vec::new();
    for comp in &cand_boxes {
        if comp.h < icon_min_h || comp.w < 4 || comp.w > max_icon_w || comp.area < icon_min_area {
            continue;
        }
        let (scores, box_rect) = tset.match_patch_best(&model, comp, config.aspect_tolerance);
        let Some(m) = classify_icon_match(&scores, tset, config.min_icon_score, config.margin)
        else {
            continue;
        };
        if !matches!(m.decision.as_str(), "matched" | "ambiguous") {
            continue;
        }
        if comp.merged && !accept_merged_match(m.score, comp.merged_best_single, merged_min_score) {
            continue;
        }
        anchor_cands.push(Anchor {
            entry: m.clone(),
            rect: box_rect,
            score: m.score,
        });
    }
    anchor_cands.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.rect.x.cmp(&b.rect.x))
    });
    let mut anchors: Vec<Anchor> = Vec::new();
    for cand in anchor_cands {
        if anchors
            .iter()
            .any(|kept| rects_overlap(&cand.rect, &kept.rect, 0))
        {
            continue;
        }
        anchors.push(cand);
    }
    let anchor_rects: Vec<SegmentRect> = anchors.iter().map(|a| a.rect).collect();
    let mut unk_icon_comps: Vec<Comp> = Vec::new();
    for c in &model.icon_comps {
        if c.h < unknown_icon_h || c.w < 5 || c.w > max_icon_w {
            continue;
        }
        if touches_strip_edge(c, h) {
            continue;
        }
        if c.area < 30.max((0.12 * exp * exp).round() as usize) {
            continue;
        }
        let mut include = !is_glyph_comp(c, w, max_content_comp_w as usize, max_glyph_h as usize);
        if !include && c.h >= max_glyph_h && c.w >= 15 {
            let tight_gap = 2.max((0.2 * exp).round() as i32);
            let mut tight_neighbors = 0;
            for o in &model.comps {
                if (o.x0, o.y0, o.x1, o.y1) == (c.x0, c.y0, c.x1, c.y1) {
                    continue;
                }
                if o.area < 4 || o.h > max_glyph_h - 2 {
                    continue;
                }
                if o.y1 < c.y0 || o.y0 > c.y1 {
                    continue;
                }
                let gap = if o.x1 < c.x0 {
                    c.x0 - o.x1 - 1
                } else {
                    o.x0 - c.x1 - 1
                };
                if gap <= tight_gap {
                    tight_neighbors += 1;
                }
            }
            if tight_neighbors == 0 {
                include = true;
            }
        }
        if !include {
            continue;
        }
        let crect = c.rect();
        if anchor_rects.iter().any(|r| rects_overlap(&crect, r, 1)) {
            continue;
        }
        unk_icon_comps.push(c.clone());
    }

    let mut text_comps: Vec<Comp> = Vec::new();
    let mut anchor_icons: Vec<Anchor> = Vec::new();
    let mut unknown_boxes: Vec<IconToken> = Vec::new();
    let mut content_left = 0_i32;
    let mut content_right = w as i32 - 1;
    let middle_text_count: usize;

    if !anchors.is_empty() {
        let strong: Vec<usize> = anchors
            .iter()
            .enumerate()
            .filter(|(_, a)| a.score >= 0.70_f64.max(config.min_icon_score + 0.05))
            .map(|(i, _)| i)
            .collect();
        let pool: Vec<usize> = if !strong.is_empty() {
            strong
        } else {
            (0..anchors.len()).collect()
        };
        let seed_idx = *pool
            .iter()
            .min_by(|&&i, &&j| {
                anchors[i]
                    .rect
                    .x
                    .cmp(&anchors[j].rect.x)
                    .then_with(|| anchors[j].score.total_cmp(&anchors[i].score))
            })
            .unwrap_or(&0);
        let mut text_mask = model.mask.clone();
        for a in &anchors {
            let r = a.rect;
            for x in (r.x - 1).max(0)..=(r.x + r.w).min(w as i32 - 1) {
                for y in (r.y - 1).max(0)..=(r.y + r.h).min(h as i32 - 1) {
                    text_mask.set(x as usize, y as usize, false);
                }
            }
        }
        let raw_text_comps = components_from_mask(&text_mask);
        let tall_narrow_h = 14.max((exp * 0.9).round() as i32);
        let glyphs: Vec<Comp> = raw_text_comps
            .into_iter()
            .filter(|c| {
                is_glyph_ok(
                    c,
                    &model,
                    &unk_icon_comps,
                    max_content_comp_w,
                    max_glyph_h,
                    tall_narrow_h,
                )
            })
            .collect();
        let mut units: Vec<Unit> = Vec::new();
        for (idx, c) in glyphs.iter().enumerate() {
            units.push(Unit {
                kind: UnitKind::Text(idx),
                id: idx,
                x0: c.x0,
                x1: c.x1,
                y0: c.y0,
                y1: c.y1,
            });
        }
        for (idx, a) in anchors.iter().enumerate() {
            let r = a.rect;
            units.push(Unit {
                kind: UnitKind::Icon(idx),
                id: 1_000_000 + idx,
                x0: r.x,
                x1: r.x + r.w - 1,
                y0: r.y,
                y1: r.y + r.h - 1,
            });
        }
        for (idx, c) in unk_icon_comps.iter().enumerate() {
            units.push(Unit {
                kind: UnitKind::Unknown(idx),
                id: 2_000_000 + idx,
                x0: c.x0,
                x1: c.x1,
                y0: c.y0,
                y1: c.y1,
            });
        }
        let seed_unit = units
            .iter()
            .find(|u| u.id == 1_000_000 + seed_idx)
            .cloned()
            .expect("seed icon unit exists");
        let seed = &anchors[seed_idx];
        let seed_cy = seed.rect.y as f64 + (seed.rect.h - 1) as f64 / 2.0;
        let band_half = 4.0_f64.max(exp * 0.38);
        let band_y0 = seed_cy - band_half;
        let band_y1 = seed_cy + band_half;
        let mut included: std::collections::HashSet<usize> = std::collections::HashSet::new();
        included.insert(seed_unit.id);
        let mut left = seed_unit.x0;
        let mut right = seed_unit.x1;
        let v_overlap = |u: &Unit| {
            let cy = (u.y0 + u.y1) as f64 / 2.0;
            band_y0 <= cy && cy <= band_y1
        };
        loop {
            let mut changed = false;
            let left_cand = units
                .iter()
                .filter(|u| {
                    !included.contains(&u.id)
                        && !matches!(u.kind, UnitKind::Unknown(_))
                        && v_overlap(u)
                        && u.x0 < left
                        && left - u.x1 <= gap_thresh
                        && u.x1 <= left + gap_thresh
                })
                .max_by(|a, b| a.x1.cmp(&b.x1).then_with(|| b.x0.cmp(&a.x0)))
                .cloned();
            if let Some(u) = left_cand {
                included.insert(u.id);
                left = left.min(u.x0);
                changed = true;
            }
            let right_cand = units
                .iter()
                .filter(|u| {
                    !included.contains(&u.id)
                        && v_overlap(u)
                        && u.x1 > right
                        && u.x0 - right <= gap_thresh
                        && u.x0 >= right - gap_thresh
                })
                .min_by(|a, b| a.x0.cmp(&b.x0).then_with(|| b.x1.cmp(&a.x1)))
                .cloned();
            if let Some(u) = right_cand {
                included.insert(u.id);
                right = right.max(u.x1);
                changed = true;
            }
            if !changed {
                break;
            }
        }
        content_left = left;
        content_right = right;
        let mut text_by_id: BTreeMap<usize, Comp> = BTreeMap::new();
        for u in &units {
            if !included.contains(&u.id) {
                continue;
            }
            match u.kind {
                UnitKind::Text(idx) => {
                    text_by_id.insert(idx, glyphs[idx].clone());
                }
                UnitKind::Icon(idx) => {
                    anchor_icons.push(anchors[idx].clone());
                }
                UnitKind::Unknown(_) => {}
            }
        }
        for (idx, c) in glyphs.iter().enumerate() {
            let cy = (c.y0 + c.y1) as f64 / 2.0;
            if c.x0 >= content_left && c.x1 <= content_right && band_y0 <= cy && cy <= band_y1 {
                text_by_id.insert(idx, c.clone());
            }
        }
        for u in &units {
            let UnitKind::Unknown(idx) = u.kind else {
                continue;
            };
            let c = &unk_icon_comps[idx];
            if c.x0 < content_left || c.x1 > content_right {
                continue;
            }
            let cy = (c.y0 + c.y1) as f64 / 2.0;
            if !(band_y0 <= cy && cy <= band_y1) {
                continue;
            }
            let (scores, box_rect) = tset.match_patch_best(&model, c, config.aspect_tolerance);
            let entry = unknown_icon_match(&scores, tset, config.min_icon_score);
            unknown_boxes.push(IconToken {
                entry,
                rect: box_rect,
            });
        }
        let all_icon_rects: Vec<SegmentRect> = anchor_icons
            .iter()
            .map(|a| a.rect)
            .chain(unknown_boxes.iter().map(|b| b.rect))
            .collect();
        text_comps = text_by_id
            .into_values()
            .filter(|c| {
                let crect = c.rect();
                !all_icon_rects.iter().any(|r| rects_overlap(&crect, r, 0))
            })
            .collect();
    } else {
        warnings.push("no_icon_anchor".to_string());
        ambiguities.push("no_icon_anchor".to_string());
        let tall_narrow_h = 14.max((exp * 0.9).round() as i32);
        let glyphs: Vec<Comp> = model
            .comps
            .iter()
            .filter(|c| {
                is_glyph_ok(
                    c,
                    &model,
                    &unk_icon_comps,
                    max_content_comp_w,
                    max_glyph_h,
                    tall_narrow_h,
                )
            })
            .cloned()
            .collect();
        let mut units: Vec<Unit> = Vec::new();
        for (idx, c) in glyphs.iter().enumerate() {
            units.push(Unit {
                kind: UnitKind::Text(idx),
                id: idx,
                x0: c.x0,
                x1: c.x1,
                y0: c.y0,
                y1: c.y1,
            });
        }
        for (idx, c) in unk_icon_comps.iter().enumerate() {
            units.push(Unit {
                kind: UnitKind::Unknown(idx),
                id: 2_000_000 + idx,
                x0: c.x0,
                x1: c.x1,
                y0: c.y0,
                y1: c.y1,
            });
        }
        if !units.is_empty() {
            let mut seed_ref = &units[0];
            for u in &units[1..] {
                let u_key = (u.x1, u.y1 - u.y0);
                let best_key = (seed_ref.x1, seed_ref.y1 - seed_ref.y0);
                if u_key > best_key {
                    seed_ref = u;
                }
            }
            let seed_unit = seed_ref.clone();
            let seed_cy = (seed_unit.y0 + seed_unit.y1) as f64 / 2.0;
            let band_half = 4.0_f64.max(exp * 0.38);
            let band_y0 = seed_cy - band_half;
            let band_y1 = seed_cy + band_half;
            let mut included: std::collections::HashSet<usize> = std::collections::HashSet::new();
            included.insert(seed_unit.id);
            let mut left = seed_unit.x0;
            let mut right = seed_unit.x1;
            let v_overlap = |u: &Unit| {
                let cy = (u.y0 + u.y1) as f64 / 2.0;
                band_y0 <= cy && cy <= band_y1
            };
            loop {
                let mut changed = false;
                let left_cand = units
                    .iter()
                    .filter(|u| {
                        !included.contains(&u.id)
                            && v_overlap(u)
                            && u.x0 < left
                            && left - u.x1 <= gap_thresh
                            && u.x1 <= left + gap_thresh
                    })
                    .max_by(|a, b| a.x1.cmp(&b.x1).then_with(|| b.x0.cmp(&a.x0)))
                    .cloned();
                if let Some(u) = left_cand {
                    included.insert(u.id);
                    left = left.min(u.x0);
                    changed = true;
                }
                let right_cand = units
                    .iter()
                    .filter(|u| {
                        !included.contains(&u.id)
                            && v_overlap(u)
                            && u.x1 > right
                            && u.x0 - right <= gap_thresh
                            && u.x0 >= right - gap_thresh
                    })
                    .min_by(|a, b| a.x0.cmp(&b.x0).then_with(|| b.x1.cmp(&a.x1)))
                    .cloned();
                if let Some(u) = right_cand {
                    included.insert(u.id);
                    right = right.max(u.x1);
                    changed = true;
                }
                if !changed {
                    break;
                }
            }
            content_left = left;
            content_right = right;
            text_comps = units
                .iter()
                .filter_map(|u| match u.kind {
                    UnitKind::Text(idx) if included.contains(&u.id) => Some(glyphs[idx].clone()),
                    _ => None,
                })
                .collect();
            for u in &units {
                if !included.contains(&u.id) {
                    continue;
                }
                if let UnitKind::Unknown(idx) = u.kind {
                    let c = &unk_icon_comps[idx];
                    let (scores, box_rect) =
                        tset.match_patch_best(&model, c, config.aspect_tolerance);
                    let entry = unknown_icon_match(&scores, tset, config.min_icon_score);
                    unknown_boxes.push(IconToken {
                        entry,
                        rect: box_rect,
                    });
                }
            }
        }
    }

    let mut icon_boxes: Vec<IconToken> = anchor_icons
        .iter()
        .map(|a| IconToken {
            entry: a.entry.clone(),
            rect: a.rect,
        })
        .chain(unknown_boxes.into_iter())
        .collect();
    icon_boxes.sort_by_key(|b| b.rect.x);
    text_comps.sort_by_key(|c| c.x0);

    let separator_idx: Vec<usize> = icon_boxes
        .iter()
        .enumerate()
        .filter(|(_, b)| {
            let has_left = text_comps.iter().any(|c| c.x1 < b.rect.x);
            let has_right = text_comps.iter().any(|c| c.x0 > b.rect.x + b.rect.w - 1);
            has_left && has_right
        })
        .map(|(i, _)| i)
        .collect();
    let is_separator = |i: usize| separator_idx.contains(&i);
    let (left_text_idx, right_text_idx, middle_text_idx): (Vec<usize>, Vec<usize>, Vec<usize>) =
        if !separator_idx.is_empty() {
            let sep_left = separator_idx
                .iter()
                .map(|&i| icon_boxes[i].rect.x)
                .min()
                .unwrap_or(0);
            let sep_right = separator_idx
                .iter()
                .map(|&i| icon_boxes[i].rect.x + icon_boxes[i].rect.w - 1)
                .max()
                .unwrap_or(0);
            let left: Vec<usize> = (0..text_comps.len())
                .filter(|&i| text_comps[i].x1 < sep_left)
                .collect();
            let right: Vec<usize> = (0..text_comps.len())
                .filter(|&i| text_comps[i].x0 > sep_right)
                .collect();
            let mid: Vec<usize> = (0..text_comps.len())
                .filter(|i| !left.contains(i) && !right.contains(i))
                .collect();
            (left, right, mid)
        } else {
            (Vec::new(), Vec::new(), Vec::new())
        };

    let mut plus_markers: Vec<(usize, f64)> = Vec::new();
    for &idx in &left_text_idx {
        let (ok, score) = detect_plus_marker(&text_comps[idx], &model);
        if ok {
            plus_markers.push((idx, score));
        }
    }
    plus_markers.sort_by_key(|(idx, _)| text_comps[*idx].x0);
    let plus_ids: std::collections::HashSet<usize> =
        plus_markers.iter().map(|(idx, _)| *idx).collect();
    let left_nonplus: Vec<usize> = left_text_idx
        .iter()
        .copied()
        .filter(|idx| !plus_ids.contains(idx))
        .collect();
    let left_segments_idx: Vec<Vec<usize>> = if !plus_markers.is_empty() {
        let mut segs: Vec<Vec<usize>> = Vec::new();
        let mut cur: Vec<usize> = Vec::new();
        let mut left_sorted = left_text_idx.clone();
        left_sorted.sort_by_key(|&idx| text_comps[idx].x0);
        for idx in left_sorted {
            if plus_ids.contains(&idx) {
                segs.push(std::mem::take(&mut cur));
            } else {
                cur.push(idx);
            }
        }
        segs.push(cur);
        segs
    } else if !left_nonplus.is_empty() {
        vec![left_nonplus.clone()]
    } else {
        Vec::new()
    };
    let mut killer_idx: Vec<usize> = left_segments_idx.first().cloned().unwrap_or_default();
    let mut assist_groups_idx: Vec<Vec<usize>> = left_segments_idx
        .iter()
        .skip(1)
        .filter(|g| !g.is_empty())
        .cloned()
        .collect();
    let mut victim_idx: Vec<usize> = right_text_idx.clone();
    victim_idx.sort_by_key(|&idx| text_comps[idx].x0);

    if separator_idx.is_empty() {
        if icon_boxes.is_empty() && !text_comps.is_empty() {
            for target in [&mut warnings, &mut ambiguities] {
                push_unique(target, "no_separator_icon");
            }
        } else if !icon_boxes.is_empty() && !text_comps.is_empty() {
            let min_text_x = text_comps.iter().map(|c| c.x0).min().unwrap_or(w as i32);
            let left_icons = icon_boxes.iter().any(|b| b.rect.x < min_text_x);
            if left_icons {
                victim_idx = (0..text_comps.len()).collect();
                victim_idx.sort_by_key(|&idx| text_comps[idx].x0);
                killer_idx.clear();
                assist_groups_idx.clear();
                push_unique(&mut warnings, "leading_icon_victim_only_layout");
            } else {
                killer_idx = (0..text_comps.len()).collect();
                killer_idx.sort_by_key(|&idx| text_comps[idx].x0);
                victim_idx.clear();
                push_unique(&mut warnings, "trailing_icon_layout");
            }
        }
    } else if !middle_text_idx.is_empty() {
        for target in [&mut warnings, &mut ambiguities] {
            push_unique(target, "text_between_separator_icons");
        }
    }
    middle_text_count = middle_text_idx.len();

    let has_killer = !killer_idx.is_empty();
    let has_assister = !assist_groups_idx.is_empty();
    let has_victim = !victim_idx.is_empty();
    let min_text_x = text_comps.iter().map(|c| c.x0).min().unwrap_or(w as i32);
    let leading_icons: Vec<&IconToken> = if separator_idx.is_empty() {
        icon_boxes
            .iter()
            .filter(|b| b.rect.x < min_text_x)
            .collect()
    } else {
        Vec::new()
    };
    let leading_classes: std::collections::HashSet<String> = leading_icons
        .iter()
        .filter_map(|b| b.entry.raw_icon_id.clone())
        .collect();
    let leading_flags: std::collections::HashSet<String> = leading_icons
        .iter()
        .flat_map(|b| b.entry.modifier_flags.iter().cloned())
        .collect();
    let layout_class = if has_killer && has_victim && has_assister {
        "assisted_kill"
    } else if has_killer && has_victim {
        "normal_kill"
    } else if has_victim && !has_killer {
        if leading_classes.contains("icon_suicide") || leading_flags.contains("suicide") {
            "victim_only_suicide"
        } else if leading_icons.iter().any(|b| {
            b.entry.is_environment
                || matches!(
                    b.entry.raw_icon_id.as_deref(),
                    Some("planted_c4") | Some("prop_exploding_barrel")
                )
        }) || leading_classes.contains("world")
        {
            "victim_only_environment"
        } else {
            "victim_only_unattributed"
        }
    } else if has_killer && !has_victim {
        "killer_only_incomplete"
    } else {
        "empty_or_unsegmented"
    };

    let sep_entries: Vec<&IconEntry> = separator_idx
        .iter()
        .map(|&i| &icon_boxes[i].entry)
        .collect();
    let sep_scores: Vec<f64> = {
        let v: Vec<f64> = sep_entries
            .iter()
            .filter(|m| !m.unknown)
            .map(|m| m.score)
            .collect();
        if v.is_empty() {
            vec![0.0]
        } else {
            v
        }
    };
    let sep_unknown = sep_entries.iter().any(|m| m.unknown);
    let best_sep = sep_scores.iter().copied().fold(0.0_f64, f64::max);
    let sep_amb = sep_entries.iter().any(|m| m.ambiguous);
    let mut layout_conf = if !separator_idx.is_empty() {
        let mut c = 0.55 + 0.45 * ramp(best_sep, 0.45, 0.90);
        if sep_unknown {
            c = c.min(0.62);
            for target in [&mut warnings, &mut ambiguities] {
                push_unique(target, "unknown_separator_icon");
            }
        }
        if sep_amb {
            c *= 0.88;
            for target in [&mut warnings, &mut ambiguities] {
                push_unique(target, "ambiguous_separator_icon");
            }
        }
        c
    } else if !icon_boxes.is_empty() {
        0.55
    } else if layout_class == "empty_or_unsegmented" {
        0.25
    } else {
        0.35
    };

    let mut contrasts: Vec<f64> = text_comps
        .iter()
        .map(|c| comp_contrast(&model, c))
        .collect();
    contrasts.sort_by(|a, b| a.total_cmp(b));
    let med_contrast = if contrasts.is_empty() {
        0.0
    } else {
        contrasts[contrasts.len() / 2]
    };
    let contrast_factor = 0.55 + 0.45 * ramp(med_contrast, 12.0, 55.0);
    let low_contrast = !text_comps.is_empty() && med_contrast < 22.0;
    if low_contrast {
        for target in [&mut warnings, &mut ambiguities] {
            push_unique(target, "low_contrast");
        }
    }
    layout_conf = (layout_conf * contrast_factor).clamp(0.0, 1.0);
    if layout_class == "empty_or_unsegmented" {
        layout_conf = 0.0;
    }

    let role_obj = |role: &str, idxs: &[usize]| -> RoleBox {
        let comps: Vec<Comp> = idxs.iter().map(|&i| text_comps[i].clone()).collect();
        let Some(bbox) = role_bbox(&comps, max_glyph_h, h) else {
            return RoleBox {
                role: role.to_string(),
                present: false,
                rect_row: None,
                rect_roi: None,
                rect_source: None,
                source_frame: None,
                confidence: 0.0,
                ambiguous: true,
                ambiguity: "absent".to_string(),
                ambiguity_flags: vec!["absent".to_string()],
                glyph_components: 0,
                name_strip_file: None,
            };
        };
        let mut c_confs: Vec<f64> = comps.iter().map(|c| comp_contrast(&model, c)).collect();
        c_confs.sort_by(|a, b| a.total_cmp(b));
        let c_med = if c_confs.is_empty() {
            0.0
        } else {
            c_confs[c_confs.len() / 2]
        };
        let mut conf = layout_conf * (0.65 + 0.35 * ramp(c_med, 12.0, 55.0));
        let mut flags: Vec<String> = Vec::new();
        if low_contrast {
            flags.push("low_contrast".to_string());
        }
        if comps.len() == 1 && bbox.w <= 6 {
            flags.push("single_narrow_glyph".to_string());
        }
        conf = round3(conf.clamp(0.0, 1.0));
        RoleBox {
            role: role.to_string(),
            present: true,
            rect_row: Some(bbox),
            rect_roi: None,
            rect_source: None,
            source_frame: None,
            confidence: conf,
            ambiguous: !flags.is_empty(),
            ambiguity: flags.first().cloned().unwrap_or_else(|| "none".to_string()),
            ambiguity_flags: flags,
            glyph_components: comps.len(),
            name_strip_file: None,
        }
    };
    let mut killer_obj = role_obj("killer", &killer_idx);
    let assist_objs: Vec<RoleBox> = assist_groups_idx
        .iter()
        .map(|g| role_obj("assister", g))
        .collect();
    if !assist_groups_idx.is_empty() && !has_killer {
        for target in [&mut ambiguities, &mut warnings] {
            push_unique(target, "missing_killer_before_assist_marker");
        }
        killer_obj.ambiguous = true;
        killer_obj.ambiguity = "missing_killer_before_assist_marker".to_string();
        killer_obj.ambiguity_flags = vec!["missing_killer_before_assist_marker".to_string()];
    }
    let victim_obj = role_obj("victim", &victim_idx);

    let marker_objs: Vec<AssistMarker> = plus_markers
        .iter()
        .map(|(idx, pscore)| {
            let c = &text_comps[*idx];
            let bbox = SegmentRect::new(c.x0, c.y0, c.w, c.h);
            AssistMarker {
                kind: "assist_marker".to_string(),
                role_marker: "plus".to_string(),
                token: "+".to_string(),
                template_id: "assist_plus_text_glyph".to_string(),
                rect_row: bbox,
                rect_roi: None,
                rect_source: None,
                source_frame: None,
                score: round3(*pscore),
                confidence: round3(*pscore * contrast_factor),
                ambiguous: false,
                ambiguity: "none".to_string(),
                ambiguity_flags: Vec::new(),
                separate_from_names: true,
            }
        })
        .collect();
    let assist_marker_count = marker_objs.len();

    let mut icon_entries: Vec<IconEntry> = Vec::new();
    for (i, b) in icon_boxes.iter().enumerate() {
        let mut m = b.entry.clone();
        let in_sep = is_separator(i);
        if !in_sep {
            if !text_comps.is_empty() && b.rect.x < min_text_x {
                m.role_hint = "leading".to_string();
            } else if !text_comps.is_empty()
                && b.rect.x > text_comps.iter().map(|c| c.x1).max().unwrap_or(w as i32)
            {
                m.role_hint = "trailing".to_string();
            } else {
                m.role_hint = "unassigned".to_string();
            }
        } else {
            m.role_hint = "separator".to_string();
        }
        if m.ambiguous {
            for target in [&mut ambiguities, &mut warnings] {
                push_unique(target, "icon_identity_ambiguous");
            }
        }
        if m.raw_variant_ambiguous {
            push_unique(&mut warnings, "knife_raw_variant_ambiguous");
        }
        if m.unknown {
            push_unique(&mut warnings, "unmatched_icon_blob");
            push_unique(&mut ambiguities, "unknown_icon_token");
        }
        m.rect_row = b.rect;
        m.separator = in_sep;
        icon_entries.push(m);
    }
    if text_comps.is_empty() && icon_boxes.is_empty() {
        push_unique(&mut warnings, "no_foreground_detected");
    }
    if layout_conf < 0.5 && layout_class != "empty_or_unsegmented" {
        push_unique(&mut warnings, "low_layout_confidence");
    }
    let warnings_dedup = {
        let mut out = Vec::new();
        for wv in &warnings {
            if !out.contains(wv) {
                out.push(wv.clone());
            }
        }
        out
    };
    let ambiguities_dedup = {
        let mut out = Vec::new();
        for av in &ambiguities {
            if !out.contains(av) {
                out.push(av.clone());
            }
        }
        out
    };
    Ok(SegmentRowOutput {
        schema_version: SCHEMA_VERSION,
        algo_version: ALGO_VERSION.to_string(),
        stage_boundary: STAGE_BOUNDARY.to_string(),
        layout: LayoutInfo {
            classification: layout_class.to_string(),
            has_killer,
            has_assister,
            assist_count: assist_objs.len(),
            has_victim,
            has_separator_icons: !separator_idx.is_empty(),
            icon_count: icon_entries.len(),
            assist_marker_count,
            confidence: round3(layout_conf),
            ambiguous: !ambiguities_dedup.is_empty(),
            ambiguity_flags: ambiguities_dedup,
            warnings: warnings_dedup,
        },
        roles: Roles {
            killer: killer_obj,
            assisters: assist_objs,
            victim: victim_obj,
        },
        assist_markers: marker_objs,
        icons: icon_entries,
        quality: QualityInfo {
            row_quality: None,
            median_contrast: round3(med_contrast),
            low_contrast,
            content_left,
            content_right,
            foreground_components: text_comps.len(),
            expected_icon_height: round3(exp),
            icon_anchor_count: anchors.len(),
            unknown_icon_count: icon_boxes.iter().filter(|b| b.entry.unknown).count(),
        },
        debug: DebugInfo {
            text_component_count: text_comps.len(),
            icon_component_count: icon_boxes.len(),
            mixed_text_between_separators: middle_text_count,
        },
    })
}

/// Segment multiple row strips and wrap them in the versioned harness envelope.
pub fn segment_rows(
    rows: &[RgbImage],
    templates: &[SegmentTemplate],
    config: &SegmentConfig,
) -> Result<SegmentEnvelope, SegmentError> {
    let mut session = SegmentSession::new(templates)?;
    session.segment_rows(rows, config)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_rgb(w: u32, h: u32, rgb: (u8, u8, u8)) -> RgbImage {
        let mut pixels = Vec::with_capacity((w * h * 3) as usize);
        for _ in 0..w * h {
            pixels.extend_from_slice(&[rgb.0, rgb.1, rgb.2]);
        }
        RgbImage::new(w, h, pixels).unwrap()
    }

    fn set_px(img: &mut RgbImage, x: i32, y: i32, rgb: (u8, u8, u8)) {
        if x < 0 || y < 0 || x >= img.width as i32 || y >= img.height as i32 {
            return;
        }
        let idx = ((y as u32 * img.width + x as u32) * 3) as usize;
        img.pixels[idx] = rgb.0;
        img.pixels[idx + 1] = rgb.1;
        img.pixels[idx + 2] = rgb.2;
    }

    fn fill_rect(img: &mut RgbImage, x: i32, y: i32, w: i32, h: i32, rgb: (u8, u8, u8)) {
        for yy in y..y + h {
            for xx in x..x + w {
                set_px(img, xx, yy, rgb);
            }
        }
    }

    fn template(
        id: &str,
        canonical: Option<&str>,
        gray: GrayImage,
        is_weapon: bool,
        is_environment: bool,
    ) -> SegmentTemplate {
        SegmentTemplate {
            raw_icon_id: id.to_string(),
            canonical_weapon_id: canonical.map(str::to_string),
            icon_class: if is_environment {
                "environment".to_string()
            } else {
                "weapon".to_string()
            },
            semantic_group: Some(if is_weapon {
                "rifle".to_string()
            } else {
                "environment".to_string()
            }),
            modifier_flags: Vec::new(),
            is_knife: false,
            is_weapon,
            is_modifier: false,
            is_environment,
            is_assist_marker: false,
            meaning: String::new(),
            gray,
        }
    }

    fn rifle_gray() -> GrayImage {
        GrayImage::from_fn(48, 32, |x, y| {
            if y >= 4 && y < 28 && x >= 2 && x < 46 && !(x > 32 && y < 10) {
                255
            } else {
                0
            }
        })
    }

    fn splitgun_gray() -> GrayImage {
        GrayImage::from_fn(60, 16, |x, y| {
            if (2..26).contains(&x) || (30..62).contains(&x) {
                if y >= 2 && y < 14 {
                    return 255;
                }
            }
            0
        })
    }

    fn blast_gray() -> GrayImage {
        GrayImage::from_fn(24, 24, |x, y| {
            let dx = x as i32 - 12;
            let dy = y as i32 - 12;
            if dx * dx + dy * dy <= 100 {
                255
            } else {
                0
            }
        })
    }

    fn draw_template(img: &mut RgbImage, x: i32, y: i32, h: u32, gray: &GrayImage) -> i32 {
        let w = ((gray.width as f64 * h as f64) / gray.height as f64).round() as u32;
        let scaled = gray.resample(w.max(2), h.max(2)).unwrap();
        for yy in 0..scaled.height {
            for xx in 0..scaled.width {
                let a = scaled.pixels[(yy * scaled.width + xx) as usize] as f64 / 255.0;
                if a > 0.0 {
                    let idx = (((y as u32 + yy) * img.width + (x as u32 + xx)) * 3) as usize;
                    let bg = (
                        img.pixels[idx] as f64,
                        img.pixels[idx + 1] as f64,
                        img.pixels[idx + 2] as f64,
                    );
                    let c = (
                        (bg.0 * (1.0 - a) + 235.0 * a) as u8,
                        (bg.1 * (1.0 - a) + 235.0 * a) as u8,
                        (bg.2 * (1.0 - a) + 235.0 * a) as u8,
                    );
                    set_px(img, x + xx as i32, y + yy as i32, c);
                }
            }
        }
        x + w as i32
    }

    fn draw_fake_name(
        img: &mut RgbImage,
        x0: i32,
        y: i32,
        n_chars: i32,
        color: (u8, u8, u8),
    ) -> i32 {
        let mut x = x0;
        for i in 0..n_chars {
            fill_rect(img, x, y + 4, 5, 6, color);
            if i % 3 == 1 {
                fill_rect(img, x + 1, y + 6, 3, 2, (20, 20, 20));
            }
            x += 7;
        }
        x - 2
    }

    fn draw_plus(img: &mut RgbImage, x: i32, y: i32) {
        fill_rect(img, x + 2, y, 1, 5, (235, 235, 235));
        fill_rect(img, x, y + 2, 5, 1, (235, 235, 235));
    }

    fn rifle_row_templates() -> Vec<SegmentTemplate> {
        vec![template("ak47", Some("ak47"), rifle_gray(), true, false)]
    }

    #[test]
    fn assisted_multi_assister_roles_split_and_markers_separate() {
        let templates = rifle_row_templates();
        let mut img = solid_rgb(340, 22, (45, 48, 55));
        let k_end = draw_fake_name(&mut img, 8, 8, 4, (210, 170, 80));
        draw_plus(&mut img, k_end + 5, 8);
        let a1_start = k_end + 13;
        let a1_end = draw_fake_name(&mut img, a1_start, 8, 4, (110, 155, 230));
        draw_plus(&mut img, a1_end + 5, 8);
        let a2_start = a1_end + 13;
        let a2_end = draw_fake_name(&mut img, a2_start, 8, 4, (210, 170, 80));
        let w_end = draw_template(&mut img, a2_end + 5, 5, 12, &rifle_gray());
        draw_fake_name(&mut img, w_end + 4, 8, 5, (110, 155, 230));
        let out = segment_row(
            &img,
            &templates,
            &SegmentConfig {
                expected_icon_height: 12.0,
                ..SegmentConfig::default()
            },
        )
        .unwrap();
        assert_eq!(
            out.layout.classification, "assisted_kill",
            "{:?}",
            out.layout
        );
        assert_eq!(out.layout.assist_count, 2);
        assert_eq!(out.roles.assisters.len(), 2);
        assert_eq!(out.assist_markers.len(), 2);
        let k = out.roles.killer.rect_row.unwrap();
        let a1 = out.roles.assisters[0].rect_row.unwrap();
        let a2 = out.roles.assisters[1].rect_row.unwrap();
        let v = out.roles.victim.rect_row.unwrap();
        assert!(k.x + k.w <= a1.x && a1.x + a1.w <= a2.x && a2.x + a2.w <= v.x);
        assert!(out
            .assist_markers
            .iter()
            .all(|m| m.token == "+" && m.separate_from_names));
        assert!(out
            .icons
            .iter()
            .any(|i| i.raw_icon_id.as_deref() == Some("ak47")));
        assert!(ASSISTER_IS_NOT_KILLER && !ECONOMY_INFERRED && !ASSISTS_PAY_KILL_REWARD);
    }

    #[test]
    fn unknown_icon_blob_is_preserved_between_names() {
        let templates = rifle_row_templates();
        let mut img = solid_rgb(220, 22, (45, 48, 55));
        let _ = draw_fake_name(&mut img, 8, 8, 4, (210, 170, 80));
        let w_end = draw_template(&mut img, 38, 5, 12, &rifle_gray());
        // Detached diamond-ish blob (unknown icon-like token) between weapon and victim.
        for y in 5i32..17 {
            let half = 4 - ((y - 10).abs() / 2).min(3);
            for x in (w_end + 8 - half)..=(w_end + 8 + half) {
                set_px(&mut img, x, y, (185, 185, 185));
            }
        }
        let _ = draw_fake_name(&mut img, w_end + 18, 8, 4, (110, 155, 230));
        let out = segment_row(
            &img,
            &templates,
            &SegmentConfig {
                expected_icon_height: 12.0,
                min_icon_score: 0.80,
                ..SegmentConfig::default()
            },
        )
        .unwrap();
        assert_eq!(out.layout.classification, "normal_kill", "{:?}", out.layout);
        assert!(out.roles.killer.present && out.roles.victim.present);
        assert!(
            out.icons
                .iter()
                .any(|i| i.unknown && i.decision == "unknown_icon"),
            "{:?}",
            out.icons
        );
    }

    #[test]
    fn false_letter_plus_rejected_and_thick_plus_accepted() {
        let mut img = solid_rgb(60, 22, (55, 48, 40));
        let pat = ["....#.", "...##.", "######", "#...#.", "#...#.", "#...##"];
        for (dy, row) in pat.iter().enumerate() {
            for (dx, ch) in row.chars().enumerate() {
                if ch == '#' {
                    set_px(&mut img, 5 + dx as i32, 8 + dy as i32, (230, 225, 210));
                }
            }
        }
        for (dy, row) in ["..#..", "..#..", "#####", "..#..", "..#.."]
            .iter()
            .enumerate()
        {
            for (dx, ch) in row.chars().enumerate() {
                if ch == '#' {
                    set_px(&mut img, 30 + dx as i32, 9 + dy as i32, (235, 235, 235));
                }
            }
        }
        let model = build_row_model(&img);
        let mut comps: Vec<&Comp> = model.comps.iter().filter(|c| c.area >= 5).collect();
        comps.sort_by_key(|c| c.x0);
        assert!(comps.len() >= 2, "{comps:?}");
        assert!(!detect_plus_marker(comps[0], &model).0);
        assert!(detect_plus_marker(comps[comps.len() - 1], &model).0);
        // Thick 5x5 plus (fill > 0.55) still accepted.
        let mut thick = solid_rgb(30, 22, (50, 45, 40));
        for (dy, row) in ["..#+.", "..##.", "#####", "#####", "..##."]
            .iter()
            .enumerate()
        {
            for (dx, ch) in row.chars().enumerate() {
                if ch == '#' || ch == '+' {
                    set_px(&mut thick, 6 + dx as i32, 8 + dy as i32, (235, 235, 235));
                }
            }
        }
        let model_t = build_row_model(&thick);
        let comp_t = model_t
            .comps
            .iter()
            .max_by_key(|c| c.area)
            .expect("thick plus comp");
        assert!(detect_plus_marker(comp_t, &model_t).0);
    }

    #[test]
    fn merged_gate_and_split_silhouette_accepted() {
        assert!(!accept_merged_match(0.65, 0.55, 0.78));
        assert!(!accept_merged_match(0.72, 0.65, 0.78));
        assert!(accept_merged_match(0.95, 0.75, 0.78));

        let templates = vec![template(
            "splitgun",
            Some("splitgun"),
            splitgun_gray(),
            true,
            false,
        )];
        let mut img = solid_rgb(200, 22, (45, 48, 55));
        let _ = draw_fake_name(&mut img, 8, 8, 4, (210, 170, 80));
        let w_end = draw_template(&mut img, 45, 5, 12, &splitgun_gray());
        let _ = draw_fake_name(&mut img, w_end + 4, 8, 4, (110, 155, 230));
        let out = segment_row(
            &img,
            &templates,
            &SegmentConfig {
                expected_icon_height: 12.0,
                ..SegmentConfig::default()
            },
        )
        .unwrap();
        let sg: Vec<&IconEntry> = out
            .icons
            .iter()
            .filter(|i| i.raw_icon_id.as_deref() == Some("splitgun"))
            .collect();
        assert_eq!(sg.len(), 1, "{:?}", out.icons);
        assert!(sg[0].score >= 0.78, "{:?}", sg[0]);
    }

    #[test]
    fn stray_top_glyph_is_trimmed_from_role_bbox() {
        let templates = rifle_row_templates();
        let mut img = solid_rgb(190, 22, (50, 48, 45));
        let _ = draw_fake_name(&mut img, 8, 8, 4, (210, 170, 80));
        let w_end = draw_template(&mut img, 45, 5, 12, &rifle_gray());
        let v_start = w_end + 4;
        let _ = draw_fake_name(&mut img, v_start, 8, 5, (110, 155, 230));
        for yy in 1..7 {
            set_px(&mut img, v_start + 8, yy, (190, 190, 190));
            set_px(&mut img, v_start + 9, yy, (190, 190, 190));
        }
        let out = segment_row(
            &img,
            &templates,
            &SegmentConfig {
                expected_icon_height: 12.0,
                ..SegmentConfig::default()
            },
        )
        .unwrap();
        let vr = out.roles.victim.rect_row.expect("victim box");
        assert!(vr.y >= 6 && vr.h <= 10, "{vr:?}");
    }

    #[test]
    fn victim_only_environment_and_determinism_envelope() {
        let templates = vec![
            template("ak47", Some("ak47"), rifle_gray(), true, false),
            template("blast", None, blast_gray(), false, true),
        ];
        let mut img = solid_rgb(140, 22, (45, 45, 45));
        let i_end = draw_template(&mut img, 8, 5, 12, &blast_gray());
        let _ = draw_fake_name(&mut img, i_end + 4, 8, 5, (210, 170, 80));
        let cfg = SegmentConfig {
            expected_icon_height: 12.0,
            ..SegmentConfig::default()
        };
        let a = segment_row(&img, &templates, &cfg).unwrap();
        let b = segment_row(&img, &templates, &cfg).unwrap();
        assert_eq!(a, b);
        assert_eq!(
            a.layout.classification, "victim_only_environment",
            "{:?}",
            a.layout
        );
        assert!(!a.roles.killer.present && a.roles.victim.present);
        let ja = serde_json::to_string(&a).unwrap();
        assert!(ja.contains("\"schemaVersion\":1"));
        assert!(ja.contains("\"algoVersion\":\"killfeed-segmentation-v1\""));
        let env = segment_rows(&[img], &templates, &cfg).unwrap();
        assert_eq!(env.schema_version, SCHEMA_VERSION);
        assert_eq!(env.rows.len(), 1);
        assert!(env.semantics.assister_is_not_killer);
        assert!(!env.semantics.economy_inferred);
        assert!(!env.semantics.assists_pay_kill_reward);
    }

    #[test]
    fn empty_row_layout_confidence_is_zero_without_low_layout_flag() {
        let templates = rifle_row_templates();
        let img = solid_rgb(120, 22, (46, 48, 52));
        let out = segment_row(&img, &templates, &SegmentConfig::default()).unwrap();
        assert_eq!(out.layout.classification, "empty_or_unsegmented");
        assert_eq!(out.layout.confidence, 0.0);
        assert!(!out.layout.has_killer && !out.layout.has_victim);
        assert!(out
            .layout
            .warnings
            .iter()
            .any(|w| w == "no_foreground_detected"));
        assert!(!out
            .layout
            .warnings
            .iter()
            .any(|w| w == "low_layout_confidence"));
    }

    #[test]
    fn session_reuses_templates_and_matches_row_api() {
        let templates = rifle_row_templates();
        let mut img = solid_rgb(220, 22, (45, 48, 55));
        let _ = draw_fake_name(&mut img, 8, 8, 4, (210, 170, 80));
        let w_end = draw_template(&mut img, 45, 5, 12, &rifle_gray());
        let _ = draw_fake_name(&mut img, w_end + 4, 8, 4, (110, 155, 230));
        let cfg = SegmentConfig {
            expected_icon_height: 12.0,
            ..SegmentConfig::default()
        };
        let single = segment_row(&img, &templates, &cfg).unwrap();
        let batch = segment_rows(&[img.clone(), img.clone()], &templates, &cfg).unwrap();
        let mut session = SegmentSession::new(&templates).unwrap();
        let first = session.segment_row(&img, &cfg).unwrap();
        let second = session.segment_row(&img, &cfg).unwrap();
        assert_eq!(single, first);
        assert_eq!(single, second);
        assert_eq!(batch.rows, vec![first, second]);
    }

    #[test]
    fn invalid_inputs_are_rejected() {
        assert!(RgbImage::new(2, 2, vec![0; 5]).is_err());
        let cfg = SegmentConfig {
            expected_icon_height: 0.0,
            ..SegmentConfig::default()
        };
        assert!(cfg.validate().is_err());
    }
}
