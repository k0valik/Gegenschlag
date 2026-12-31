//! Pure no-OCR visual name-image clustering core.
//!
//! This module ports the runtime-relevant core of the offline Python prototype
//! (`crates/engine/scripts/vision/name_cluster.py`) into deterministic,
//! dependency-free (std + serde) Rust:
//!
//! * [`NameImage`] carries RGB8 or grayscale8 pixel buffers plus optional
//!   [`CropMetadata`] (source id, session id, optional crop box, local label).
//! * [`NameDescriptor::from_image`] estimates a local per-channel median
//!   background, computes polarity-aware RGB/gray contrast (colour,
//!   background and opposite-polarity outline tolerant), applies the noise
//!   floor and centroid/second-moment anisotropic resampling onto a fixed
//!   64x16 canvas, and stores a quantized patch, a 16x4 pooled signature and a
//!   deterministic FNV-1a fingerprint.
//! * [`compare_patches`] / [`compare_descriptors`] score two descriptors with
//!   `0.45 * soft cosine + 0.35 * soft IoU + 0.20 * non-negative Pearson`
//!   over a configurable +/- shift search.
//! * [`NameClusterer`] is an in-memory per-session cluster store. It returns
//!   deterministic top candidates/scores, marks grey-band or close top-2
//!   cases as [`AssignmentStatus::Ambiguous`] instead of forcing a merge, and
//!   keeps representative/centroid/member information.
//!
//! Ported vs still Python-only:
//! * Ported here: pixel preprocessing, descriptor/signature, comparison
//!   scoring, shift search, thresholds/ambiguity margin, sequential cluster
//!   assignment, cluster centroid/representative bookkeeping, serializable
//!   records/summary, deterministic tie-breaks and synthetic test rasters.
//! * Still Python-only offline tooling: Pillow image loading/PNG saving,
//!   manifest/directory CLI, representative PNG export, Python report/eval
//!   scripts, and the Python SHA-256 patch digest/base64 JSON format.
//! * Intentional minor deviations: Rust median filtering uses clamped border
//!   sampling (Pillow's rank-filter edge policy may differ by a few border
//!   pixels); comparison operates on the quantized 8-bit patch stored in the
//!   descriptor (the Python in-memory descriptor keeps pre-quantization
//!   floats); storage fingerprint is FNV-1a, not SHA-256. No image/OCR/ML or
//!   file I/O dependency is added to the engine crate.

use super::layout::PixelRect;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Fixed descriptor canvas width in cells.
pub const CANVAS_WIDTH: usize = 64;
/// Fixed descriptor canvas height in cells.
pub const CANVAS_HEIGHT: usize = 16;
/// Fixed number of cells in a descriptor patch.
pub const CANVAS_PIXELS: usize = CANVAS_WIDTH * CANVAS_HEIGHT;
/// Foreground moment zoom factor onto the fixed canvas.
pub const ZOOM: f64 = 3.2;
/// Noise floor removed from normalized foreground values.
pub const NOISE_FLOOR: f64 = 0.05;
/// Percentile used to normalize foreground contrast.
pub const NORM_PERCENTILE: f64 = 0.95;
/// Minimum foreground standard deviation used for moment normalization.
pub const SIGMA_FLOOR: f64 = 1.2;
/// Compact perceptual signature width.
pub const SIGNATURE_WIDTH: usize = 16;
/// Compact perceptual signature height.
pub const SIGNATURE_HEIGHT: usize = 4;
/// Total cells in the compact perceptual signature.
pub const SIGNATURE_CELLS: usize = SIGNATURE_WIDTH * SIGNATURE_HEIGHT;

/// Extractor identifier recorded in descriptors (matches the Python tool).
pub const EXTRACTOR_ID: &str = "median-bg-pol-diff-moment-canvas-v1";
/// Algorithm identifier recorded in records/summaries.
pub const ALGORITHM_ID: &str = "name-cluster-ncc-iou-v1";

/// Default threshold for assigning a clear existing cluster.
pub const DEFAULT_MATCH_THRESHOLD: f32 = 0.66;
/// Default threshold below which a new cluster is created.
pub const DEFAULT_NEW_THRESHOLD: f32 = 0.58;
/// Default top-2 score margin required to avoid ambiguity.
pub const DEFAULT_AMBIGUITY_MARGIN: f32 = 0.20;
/// Default +/- shift search radius in canvas cells.
pub const DEFAULT_SHIFT_RADIUS: u32 = 1;
/// Default number of top candidates kept per item.
pub const DEFAULT_TOP_CANDIDATES: usize = 5;
/// Largest allowed shift radius in validated configs.
pub const MAX_SHIFT_RADIUS: u32 = 8;

/// Versioned name-cache false-hit/purity policy.
///
/// `LegacyV1` preserves the existing Python/Rust behavior: the top-2
/// ambiguity margin is only enforced when the second candidate itself reaches
/// `new_threshold`. `ConservativeMarginV2` requires the ambiguity margin
/// against any runner-up candidate regardless of that runner-up's threshold.
/// Defaults remain `LegacyV1` so Python/Rust behavior does not silently drift.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum PurityPolicy {
    /// Legacy threshold-gated ambiguity check.
    #[default]
    #[serde(rename = "legacy-v1")]
    LegacyV1,
    /// Conservative full runner-up ambiguity-margin guard.
    #[serde(rename = "conservative-margin-v2")]
    ConservativeMarginV2,
}

impl PurityPolicy {
    /// Wire/config string (`legacy-v1`/`conservative-margin-v2`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LegacyV1 => "legacy-v1",
            Self::ConservativeMarginV2 => "conservative-margin-v2",
        }
    }
}

/// Default purity policy (kept in lockstep with the Python prototype).
pub const DEFAULT_PURITY_POLICY: PurityPolicy = PurityPolicy::LegacyV1;

/// Pixel format of a name crop buffer.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum PixelFormat {
    /// 8-bit RGB, 3 bytes per pixel (row-major).
    #[serde(rename = "rgb8")]
    Rgb8,
    /// 8-bit grayscale, 1 byte per pixel (row-major).
    #[serde(rename = "gray8")]
    Gray8,
}

impl PixelFormat {
    /// Bytes per pixel for this format.
    pub const fn channels(self) -> usize {
        match self {
            PixelFormat::Rgb8 => 3,
            PixelFormat::Gray8 => 1,
        }
    }
}

/// Errors returned by name-image extraction/clustering APIs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NameClusterError {
    /// Invalid pixel buffer dimensions or length.
    InvalidImage(String),
    /// Invalid crop box for an image.
    InvalidCrop(String),
    /// Invalid descriptor canvas/patch/signature.
    InvalidDescriptor(String),
    /// Invalid clustering configuration.
    InvalidConfig(String),
    /// An item id was empty or reused within a session.
    InvalidItemId(String),
}

impl std::fmt::Display for NameClusterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NameClusterError::InvalidImage(m) => write!(f, "invalid name image: {m}"),
            NameClusterError::InvalidCrop(m) => write!(f, "invalid name crop: {m}"),
            NameClusterError::InvalidDescriptor(m) => write!(f, "invalid name descriptor: {m}"),
            NameClusterError::InvalidConfig(m) => write!(f, "invalid name cluster config: {m}"),
            NameClusterError::InvalidItemId(m) => write!(f, "invalid name cluster item id: {m}"),
        }
    }
}

impl std::error::Error for NameClusterError {}

/// 8-bit RGB or grayscale name-crop pixel buffer.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NameImage {
    /// Width in pixels (must be > 0).
    pub width: u32,
    /// Height in pixels (must be > 0).
    pub height: u32,
    /// Pixel layout.
    pub format: PixelFormat,
    /// Row-major pixel bytes (`width * height * channels`).
    pub pixels: Vec<u8>,
}

impl NameImage {
    /// Construct and validate an RGB8 image buffer.
    pub fn rgb(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self, NameClusterError> {
        let image = Self {
            width,
            height,
            format: PixelFormat::Rgb8,
            pixels,
        };
        image.validate()?;
        Ok(image)
    }

    /// Construct and validate a grayscale8 image buffer.
    pub fn gray(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self, NameClusterError> {
        let image = Self {
            width,
            height,
            format: PixelFormat::Gray8,
            pixels,
        };
        image.validate()?;
        Ok(image)
    }

    /// Validate dimensions and pixel count.
    pub fn validate(&self) -> Result<(), NameClusterError> {
        if self.width == 0 || self.height == 0 {
            return Err(NameClusterError::InvalidImage(format!(
                "dimensions {}x{} must be non-zero",
                self.width, self.height
            )));
        }
        let expected = self.width as usize * self.height as usize * self.format.channels();
        if self.pixels.len() != expected {
            return Err(NameClusterError::InvalidImage(format!(
                "dimensions {}x{} ({:?}) require {} bytes, got {}",
                self.width,
                self.height,
                self.format,
                expected,
                self.pixels.len()
            )));
        }
        Ok(())
    }

    /// Crop a validated sub-region (must lie fully inside the image).
    pub fn crop(&self, rect: PixelRect) -> Result<Self, NameClusterError> {
        self.validate()?;
        if rect.w == 0 || rect.h == 0 {
            return Err(NameClusterError::InvalidCrop(
                "crop rectangle must be non-empty".to_string(),
            ));
        }
        let right = rect
            .x
            .checked_add(rect.w)
            .ok_or_else(|| NameClusterError::InvalidCrop("crop x overflow".to_string()))?;
        let bottom = rect
            .y
            .checked_add(rect.h)
            .ok_or_else(|| NameClusterError::InvalidCrop("crop y overflow".to_string()))?;
        if right > self.width || bottom > self.height {
            return Err(NameClusterError::InvalidCrop(format!(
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

    /// Build an RGB image from a per-pixel closure (test/fixture helper).
    pub fn rgb_from_fn<F: FnMut(u32, u32) -> (u8, u8, u8)>(
        width: u32,
        height: u32,
        mut f: F,
    ) -> Result<Self, NameClusterError> {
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
    ) -> Result<Self, NameClusterError> {
        let mut pixels = Vec::with_capacity(width as usize * height as usize);
        for y in 0..height {
            for x in 0..width {
                pixels.push(f(x, y));
            }
        }
        Self::gray(width, height, pixels)
    }
}

/// Optional source/crop metadata preserved with a clustered item.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CropMetadata {
    /// Caller-provided source/crop identifier (no file I/O in core).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    /// Logical session/match identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Optional crop box in the source frame/row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop_box: Option<PixelRect>,
    /// Optional local evaluation label (not committed raw data).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// Foreground contrast polarity chosen for a crop.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ContrastPolarity {
    /// Bright text/glyph on darker background.
    Positive,
    /// Dark text/glyph on lighter background.
    Negative,
}

/// Descriptor extraction metadata.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DescriptorMeta {
    /// Source crop width in pixels.
    pub source_width: u32,
    /// Source crop height in pixels.
    pub source_height: u32,
    /// Source pixel format.
    pub format: PixelFormat,
    /// Chosen foreground polarity.
    pub polarity: ContrastPolarity,
    /// Foreground centroid in source pixel coordinates.
    pub centroid: [f32; 2],
    /// Foreground second-moment sigmas (clamped to `SIGMA_FLOOR`).
    pub sigma: [f32; 2],
    /// Sum of normalized foreground weights before moment normalization.
    pub foreground_mass: f32,
    /// Median-filter background kernel size used.
    pub background_kernel: u32,
    /// Whether the foreground field was empty.
    pub empty: bool,
}

/// Normalized name-glyph descriptor (quantized patch + pooled signature).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NameDescriptor {
    /// Fixed canvas size `[width, height]`.
    pub canvas: [u32; 2],
    /// Quantized normalized patch (`CANVAS_PIXELS` bytes, 0..=255).
    pub patch: Vec<u8>,
    /// Compact 16x4 pooled signature.
    pub signature: Vec<f32>,
    /// Extraction metadata.
    pub meta: DescriptorMeta,
    /// Deterministic FNV-1a fingerprint of the quantized patch.
    pub fingerprint: String,
}

impl NameDescriptor {
    /// Extract a descriptor from an RGB8 or grayscale8 name crop.
    pub fn from_image(image: &NameImage) -> Result<Self, NameClusterError> {
        image.validate()?;
        let width = image.width as usize;
        let height = image.height as usize;
        let min_dim = image.width.min(image.height);

        // Match the Python prototype's adaptive odd median kernel.
        let mut kernel = if min_dim >= 12 { 9u32 } else { 5u32 };
        if kernel >= min_dim {
            let odd = if min_dim % 2 == 1 {
                min_dim
            } else {
                min_dim.saturating_sub(1)
            };
            kernel = odd.max(3);
        }
        if kernel % 2 == 0 {
            kernel += 1;
        }

        let bg = median_background(image, kernel);
        let channels = image.format.channels();
        let pixel_count = width * height;
        let mut mags: Vec<f64> = Vec::with_capacity(pixel_count);
        let mut signs: Vec<i8> = Vec::with_capacity(pixel_count);
        let mut pos_sum = 0.0f64;
        let mut neg_sum = 0.0f64;

        for p in 0..pixel_count {
            let base = p * channels;
            let (signed, mag) = match image.format {
                PixelFormat::Gray8 => {
                    let diff = image.pixels[base] as i32 - bg[base] as i32;
                    (diff, diff.abs() as f64)
                }
                PixelFormat::Rgb8 => {
                    let dr = image.pixels[base] as i32 - bg[base] as i32;
                    let dg = image.pixels[base + 1] as i32 - bg[base + 1] as i32;
                    let db = image.pixels[base + 2] as i32 - bg[base + 2] as i32;
                    let (ar, ag, ab) = (dr.abs(), dg.abs(), db.abs());
                    if ar >= ag && ar >= ab {
                        (dr, ar as f64)
                    } else if ag >= ab {
                        (dg, ag as f64)
                    } else {
                        (db, ab as f64)
                    }
                }
            };
            mags.push(mag);
            let sign = if signed >= 0 { 1 } else { -1 };
            signs.push(sign);
            if sign >= 0 {
                pos_sum += mag;
            } else {
                neg_sum += mag;
            }
        }

        let polarity_sign = if pos_sum >= neg_sum { 1 } else { -1 };
        let polarity = if polarity_sign > 0 {
            ContrastPolarity::Positive
        } else {
            ContrastPolarity::Negative
        };

        let mut nonzero: Vec<f64> = Vec::new();
        let mut fg: Vec<f64> = Vec::with_capacity(pixel_count);
        for (&mag, &sign) in mags.iter().zip(signs.iter()) {
            let value = if sign == polarity_sign { mag } else { 0.0 };
            if value > 0.0 {
                nonzero.push(value);
            }
            fg.push(value);
        }
        nonzero.sort_by(|a, b| a.total_cmp(b));
        let scale = percentile_sorted(&nonzero, NORM_PERCENTILE).max(1.0);
        let mut norm: Vec<f64> = Vec::with_capacity(pixel_count);
        for value in fg {
            let clipped = (value / scale).min(1.0);
            let floored = if clipped < NOISE_FLOOR {
                0.0
            } else {
                (clipped - NOISE_FLOOR) / (1.0 - NOISE_FLOOR)
            };
            norm.push(floored);
        }

        let mass: f64 = norm.iter().sum();
        if mass <= 1e-9 {
            let patch = vec![0u8; CANVAS_PIXELS];
            let meta = DescriptorMeta {
                source_width: image.width,
                source_height: image.height,
                format: image.format,
                polarity,
                centroid: [0.0, 0.0],
                sigma: [0.0, 0.0],
                foreground_mass: 0.0,
                background_kernel: kernel,
                empty: true,
            };
            let fingerprint = patch_fingerprint(&patch);
            return Ok(NameDescriptor {
                canvas: [CANVAS_WIDTH as u32, CANVAS_HEIGHT as u32],
                signature: signature_from_f64(&patch_f64_from_norm(&patch)),
                patch,
                meta,
                fingerprint,
            });
        }

        let mut cx = 0.0f64;
        let mut cy = 0.0f64;
        for y in 0..height {
            for x in 0..width {
                let v = norm[y * width + x];
                cx += x as f64 * v;
                cy += y as f64 * v;
            }
        }
        cx /= mass;
        cy /= mass;
        let mut var_x = 0.0f64;
        let mut var_y = 0.0f64;
        for y in 0..height {
            for x in 0..width {
                let v = norm[y * width + x];
                let dx = x as f64 - cx;
                let dy = y as f64 - cy;
                var_x += dx * dx * v;
                var_y += dy * dy * v;
            }
        }
        let sx = (var_x / mass).sqrt().max(SIGMA_FLOOR);
        let sy = (var_y / mass).sqrt().max(SIGMA_FLOOR);
        let half_x = ZOOM * sx;
        let half_y = ZOOM * sy;

        let mut patch_f64 = vec![0.0f64; CANVAS_PIXELS];
        for j in 0..CANVAS_HEIGHT {
            let src_y =
                cy + ((((j as f64 + 0.5) / CANVAS_HEIGHT as f64) * 2.0 - 1.0) * half_y) - 0.5;
            let y0 = src_y.floor() as i32;
            let ty = src_y - y0 as f64;
            for i in 0..CANVAS_WIDTH {
                let src_x =
                    cx + ((((i as f64 + 0.5) / CANVAS_WIDTH as f64) * 2.0 - 1.0) * half_x) - 0.5;
                let x0 = src_x.floor() as i32;
                let tx = src_x - x0 as f64;
                let sample = |xx: i32, yy: i32| -> f64 {
                    if xx < 0 || yy < 0 || xx >= width as i32 || yy >= height as i32 {
                        0.0
                    } else {
                        norm[yy as usize * width + xx as usize]
                    }
                };
                let v00 = sample(x0, y0);
                let v10 = sample(x0 + 1, y0);
                let v01 = sample(x0, y0 + 1);
                let v11 = sample(x0 + 1, y0 + 1);
                let top = v00 * (1.0 - tx) + v10 * tx;
                let bottom = v01 * (1.0 - tx) + v11 * tx;
                patch_f64[j * CANVAS_WIDTH + i] = (top * (1.0 - ty) + bottom * ty).clamp(0.0, 1.0);
            }
        }

        let patch: Vec<u8> = patch_f64
            .iter()
            .map(|&v| (v * 255.0).round().clamp(0.0, 255.0) as u8)
            .collect();
        let signature = signature_from_f64(&patch_f64);
        let fingerprint = patch_fingerprint(&patch);
        let meta = DescriptorMeta {
            source_width: image.width,
            source_height: image.height,
            format: image.format,
            polarity,
            centroid: [round2(cx), round2(cy)],
            sigma: [round2(sx), round2(sy)],
            foreground_mass: round2(mass),
            background_kernel: kernel,
            empty: false,
        };
        Ok(NameDescriptor {
            canvas: [CANVAS_WIDTH as u32, CANVAS_HEIGHT as u32],
            patch,
            signature,
            meta,
            fingerprint,
        })
    }

    /// Validate canvas/patch/signature lengths.
    pub fn validate(&self) -> Result<(), NameClusterError> {
        if self.canvas != [CANVAS_WIDTH as u32, CANVAS_HEIGHT as u32] {
            return Err(NameClusterError::InvalidDescriptor(format!(
                "unsupported canvas {:?}, expected [{}, {}]",
                self.canvas, CANVAS_WIDTH, CANVAS_HEIGHT
            )));
        }
        if self.patch.len() != CANVAS_PIXELS {
            return Err(NameClusterError::InvalidDescriptor(format!(
                "patch length {} != {}",
                self.patch.len(),
                CANVAS_PIXELS
            )));
        }
        if self.signature.len() != SIGNATURE_CELLS {
            return Err(NameClusterError::InvalidDescriptor(format!(
                "signature length {} != {}",
                self.signature.len(),
                SIGNATURE_CELLS
            )));
        }
        Ok(())
    }

    /// Convert the quantized patch to normalized f32 values (`0.0..=1.0`).
    pub fn patch_f32(&self) -> Vec<f32> {
        self.patch.iter().map(|&b| b as f32 / 255.0).collect()
    }
}

fn round2(value: f64) -> f32 {
    (value * 100.0).round() as f32 / 100.0
}

fn round4(value: f64) -> f32 {
    (value * 10_000.0).round() as f32 / 10_000.0
}

fn round6(value: f64) -> f32 {
    (value * 1_000_000.0).round() as f32 / 1_000_000.0
}

fn percentile_sorted(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    if sorted.len() == 1 {
        return sorted[0];
    }
    let idx = (sorted.len() - 1) as f64 * q;
    let lo = idx.floor() as usize;
    let hi = (lo + 1).min(sorted.len() - 1);
    let frac = idx - lo as f64;
    sorted[lo] * (1.0 - frac) + sorted[hi] * frac
}

fn median_background(image: &NameImage, kernel: u32) -> Vec<u8> {
    let channels = image.format.channels();
    let width = image.width as i32;
    let height = image.height as i32;
    let half = (kernel / 2) as i32;
    let mut out = vec![0u8; image.pixels.len()];
    let mut window: Vec<u8> = Vec::with_capacity((kernel * kernel) as usize);
    for channel in 0..channels {
        for y in 0..height {
            for x in 0..width {
                window.clear();
                for dy in -half..=half {
                    let yy = (y + dy).clamp(0, height - 1);
                    for dx in -half..=half {
                        let xx = (x + dx).clamp(0, width - 1);
                        let idx = ((yy as usize * image.width as usize) + xx as usize) * channels
                            + channel;
                        window.push(image.pixels[idx]);
                    }
                }
                window.sort_unstable();
                let median = window[window.len() / 2];
                let out_idx =
                    ((y as usize * image.width as usize) + x as usize) * channels + channel;
                out[out_idx] = median;
            }
        }
    }
    out
}

fn patch_f64_from_norm(patch: &[u8]) -> Vec<f64> {
    patch.iter().map(|&b| b as f64 / 255.0).collect()
}

fn signature_from_f64(patch: &[f64]) -> Vec<f32> {
    let mut out = Vec::with_capacity(SIGNATURE_CELLS);
    for sy in 0..SIGNATURE_HEIGHT {
        let y0 = sy as f64 * CANVAS_HEIGHT as f64 / SIGNATURE_HEIGHT as f64;
        let y1 = (sy + 1) as f64 * CANVAS_HEIGHT as f64 / SIGNATURE_HEIGHT as f64;
        for sx in 0..SIGNATURE_WIDTH {
            let x0 = sx as f64 * CANVAS_WIDTH as f64 / SIGNATURE_WIDTH as f64;
            let x1 = (sx + 1) as f64 * CANVAS_WIDTH as f64 / SIGNATURE_WIDTH as f64;
            let mut total = 0.0f64;
            let mut count = 0usize;
            for y in (y0.floor() as usize)..(y1.ceil() as usize) {
                for x in (x0.floor() as usize)..(x1.ceil() as usize) {
                    total += patch[y * CANVAS_WIDTH + x];
                    count += 1;
                }
            }
            out.push(if count > 0 {
                round4(total / count as f64)
            } else {
                0.0
            });
        }
    }
    out
}

fn signature_from_f32(patch: &[f32]) -> Vec<f32> {
    let mut out = Vec::with_capacity(SIGNATURE_CELLS);
    for sy in 0..SIGNATURE_HEIGHT {
        let y0 = sy * CANVAS_HEIGHT / SIGNATURE_HEIGHT;
        let y1 = (sy + 1) * CANVAS_HEIGHT / SIGNATURE_HEIGHT;
        for sx in 0..SIGNATURE_WIDTH {
            let x0 = sx * CANVAS_WIDTH / SIGNATURE_WIDTH;
            let x1 = (sx + 1) * CANVAS_WIDTH / SIGNATURE_WIDTH;
            let mut total = 0.0f64;
            let mut count = 0usize;
            for y in y0..y1 {
                for x in x0..x1 {
                    total += patch[y * CANVAS_WIDTH + x] as f64;
                    count += 1;
                }
            }
            out.push(if count > 0 {
                round4(total / count as f64)
            } else {
                0.0
            });
        }
    }
    out
}

fn patch_fingerprint(patch: &[u8]) -> String {
    // Deterministic non-cryptographic FNV-1a 64-bit fingerprint.
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &byte in patch {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Comparison metric breakdown for two normalized patches.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScoreBreakdown {
    /// Blended score `0.45*cosine + 0.35*soft_iou + 0.20*pearson`.
    pub score: f32,
    /// Soft cosine similarity.
    pub cosine: f32,
    /// Soft IoU (`sum(min)/sum(max)`).
    pub soft_iou: f32,
    /// Non-negative Pearson correlation over the canvas.
    pub pearson: f32,
    /// Best translation `[dx, dy]` in canvas cells.
    pub shift: [i32; 2],
}

/// Compare two normalized canvas patches with a +/- shift search.
///
/// Patches must have [`CANVAS_PIXELS`] finite values. The score matches the
/// Python prototype formula and searches shifts deterministically in
/// `dy` then `dx` order from `-shift_radius..=shift_radius`; strict `>` keeps
/// the first shift on score ties.
pub fn compare_patches(
    pa: &[f32],
    pb: &[f32],
    shift_radius: u32,
) -> Result<ScoreBreakdown, NameClusterError> {
    if shift_radius > MAX_SHIFT_RADIUS {
        return Err(NameClusterError::InvalidConfig(format!(
            "shift radius {shift_radius} exceeds max {MAX_SHIFT_RADIUS}"
        )));
    }
    if pa.len() != CANVAS_PIXELS || pb.len() != CANVAS_PIXELS {
        return Err(NameClusterError::InvalidDescriptor(format!(
            "patches must have {CANVAS_PIXELS} cells, got {} and {}",
            pa.len(),
            pb.len()
        )));
    }
    let n = CANVAS_PIXELS as f64;
    let a: Vec<f64> = pa.iter().map(|&v| v as f64).collect();
    let b: Vec<f64> = pb.iter().map(|&v| v as f64).collect();
    let sum_a: f64 = a.iter().sum();
    let mean_a = sum_a / n;
    let var_a: f64 = a.iter().map(|&v| (v - mean_a) * (v - mean_a)).sum();
    let norm_a: f64 = a.iter().map(|&v| v * v).sum();

    let radius = shift_radius as i32;
    let mut best_score = -1.0f64;
    let mut best = ScoreBreakdown::default();
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            let mut sum_b = 0.0f64;
            let mut sum_b2 = 0.0f64;
            let mut dot = 0.0f64;
            let mut smin = 0.0f64;
            let mut smax = 0.0f64;
            for y in 0..CANVAS_HEIGHT {
                for x in 0..CANVAS_WIDTH {
                    let av = a[y * CANVAS_WIDTH + x];
                    let by = y as i32 - dy;
                    let bx = x as i32 - dx;
                    let bv = if by < 0
                        || bx < 0
                        || by >= CANVAS_HEIGHT as i32
                        || bx >= CANVAS_WIDTH as i32
                    {
                        0.0
                    } else {
                        b[(by as usize) * CANVAS_WIDTH + bx as usize]
                    };
                    sum_b += bv;
                    sum_b2 += bv * bv;
                    dot += av * bv;
                    smin += av.min(bv);
                    smax += av.max(bv);
                }
            }
            let norm_b = sum_b2;
            let cosine = if norm_a > 1e-9 && norm_b > 1e-9 {
                dot / (norm_a * norm_b).sqrt()
            } else {
                0.0
            };
            let soft_iou = if smax > 1e-9 { smin / smax } else { 0.0 };
            let mean_b = sum_b / n;
            let var_b = (sum_b2 - n * mean_b * mean_b).max(0.0);
            let pearson = if var_a > 1e-9 && var_b > 1e-9 {
                ((dot - n * mean_a * mean_b) / (var_a * var_b).sqrt()).max(0.0)
            } else {
                0.0
            };
            let score = 0.45 * cosine + 0.35 * soft_iou + 0.20 * pearson;
            if score > best_score {
                best_score = score;
                best = ScoreBreakdown {
                    score: round6(score),
                    cosine: round6(cosine),
                    soft_iou: round6(soft_iou),
                    pearson: round6(pearson),
                    shift: [dx, dy],
                };
            }
        }
    }
    Ok(best)
}

/// Compare two descriptors using their stored quantized patches.
pub fn compare_descriptors(
    a: &NameDescriptor,
    b: &NameDescriptor,
    shift_radius: u32,
) -> Result<ScoreBreakdown, NameClusterError> {
    a.validate()?;
    b.validate()?;
    compare_patches(&a.patch_f32(), &b.patch_f32(), shift_radius)
}

/// Clustering thresholds and search options.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NameClusterConfig {
    /// Minimum score (with clear top candidate) to assign an existing cluster.
    pub match_threshold: f32,
    /// Scores below this create a new cluster.
    pub new_threshold: f32,
    /// Top-2 margin required to avoid marking an assignment ambiguous.
    pub ambiguity_margin: f32,
    /// Shift search radius in canvas cells.
    pub shift_radius: u32,
    /// Number of candidates retained on each item record.
    pub top_candidates: usize,
    /// Versioned false-hit/purity policy.
    #[serde(default)]
    pub purity_policy: PurityPolicy,
}

impl Default for NameClusterConfig {
    fn default() -> Self {
        Self {
            match_threshold: DEFAULT_MATCH_THRESHOLD,
            new_threshold: DEFAULT_NEW_THRESHOLD,
            ambiguity_margin: DEFAULT_AMBIGUITY_MARGIN,
            shift_radius: DEFAULT_SHIFT_RADIUS,
            top_candidates: DEFAULT_TOP_CANDIDATES,
            purity_policy: DEFAULT_PURITY_POLICY,
        }
    }
}

impl NameClusterConfig {
    /// Validate thresholds/margins/search options.
    pub fn validate(&self) -> Result<(), NameClusterError> {
        for (name, value) in [
            ("match_threshold", self.match_threshold),
            ("new_threshold", self.new_threshold),
            ("ambiguity_margin", self.ambiguity_margin),
        ] {
            if !value.is_finite() {
                return Err(NameClusterError::InvalidConfig(format!(
                    "{name} must be finite"
                )));
            }
        }
        if self.match_threshold < 0.0 || self.match_threshold > 1.0 {
            return Err(NameClusterError::InvalidConfig(
                "match_threshold must be in 0..=1".to_string(),
            ));
        }
        if self.new_threshold < 0.0 || self.new_threshold > 1.0 {
            return Err(NameClusterError::InvalidConfig(
                "new_threshold must be in 0..=1".to_string(),
            ));
        }
        if self.new_threshold > self.match_threshold {
            return Err(NameClusterError::InvalidConfig(
                "new_threshold must be <= match_threshold".to_string(),
            ));
        }
        if self.ambiguity_margin < 0.0 || self.ambiguity_margin > 1.0 {
            return Err(NameClusterError::InvalidConfig(
                "ambiguity_margin must be in 0..=1".to_string(),
            ));
        }
        if self.shift_radius > MAX_SHIFT_RADIUS {
            return Err(NameClusterError::InvalidConfig(format!(
                "shift_radius must be <= {MAX_SHIFT_RADIUS}"
            )));
        }
        if self.top_candidates == 0 {
            return Err(NameClusterError::InvalidConfig(
                "top_candidates must be >= 1".to_string(),
            ));
        }
        Ok(())
    }
}

/// Cluster assignment outcome.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AssignmentStatus {
    /// Created a new cluster.
    New,
    /// Matched an existing cluster clearly.
    Matched,
    /// Left unresolved (grey band or top-2 margin too close).
    Ambiguous,
}

/// Why an item received its status.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AssignmentReason {
    /// No existing clusters in this session.
    FirstCluster,
    /// Best score was below `new_threshold`.
    BelowNewThreshold,
    /// Best score was between `new_threshold` and `match_threshold`.
    GreyBandBetweenNewAndMatchThreshold,
    /// Top two relevant candidate scores were within `ambiguity_margin`.
    TopCandidatesWithinAmbiguityMargin,
    /// Best candidate cleared match threshold and margin.
    MatchedClearTopCandidate,
}

/// Which cluster representation produced the chosen candidate score.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ComparedTo {
    /// First/representative descriptor of the cluster.
    Representative,
    /// Running mean descriptor of assigned cluster members.
    Centroid,
}

/// One scored cluster candidate.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ClusterCandidate {
    /// Candidate cluster id.
    pub cluster_id: String,
    /// Chosen (max of representative/centroid) score.
    pub score: f32,
    /// Which representation produced `score`.
    pub compared_to: ComparedTo,
    /// Score against the cluster representative.
    pub representative_score: f32,
    /// Score against the cluster centroid.
    pub centroid_score: f32,
    /// Soft cosine for the chosen comparison.
    pub cosine: f32,
    /// Soft IoU for the chosen comparison.
    pub soft_iou: f32,
    /// Pearson correlation for the chosen comparison.
    pub pearson: f32,
    /// Best shift for the chosen comparison.
    pub shift: [i32; 2],
}

/// Result record for one clustered crop.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ClusterItemRecord {
    /// Item identifier supplied by caller or generated (`item-0001`).
    pub item_id: String,
    /// Logical session id.
    pub session_id: String,
    /// Assignment outcome.
    pub status: AssignmentStatus,
    /// Decision reason.
    pub reason: AssignmentReason,
    /// Assigned cluster id (`Some` for new/matched, `None` for ambiguous).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cluster_id: Option<String>,
    /// Best candidate cluster id even when unresolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_cluster_id: Option<String>,
    /// Best candidate score.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_score: Option<f32>,
    /// Second candidate score.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub second_score: Option<f32>,
    /// Top-1 minus top-2 (or top-1 when only one cluster exists).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ambiguity_margin: Option<f32>,
    /// Top candidates retained in deterministic order.
    #[serde(default)]
    pub top_candidates: Vec<ClusterCandidate>,
    /// Optional raw crop/source metadata supplied by caller.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<CropMetadata>,
    /// Extracted normalized descriptor.
    pub descriptor: NameDescriptor,
}

/// Serializable cluster record (representative + derived centroid signature).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ClusterRecord {
    /// Sequential cluster id (`c001`, ...).
    pub cluster_id: String,
    /// Logical session id.
    pub session_id: String,
    /// Number of assigned members.
    pub size: u32,
    /// Member item ids in assignment order.
    pub member_ids: Vec<String>,
    /// First item id that created the cluster.
    pub representative_item_id: String,
    /// Raw crop/source metadata of the representative when supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub representative_raw: Option<CropMetadata>,
    /// Representative descriptor.
    pub representative_descriptor: NameDescriptor,
    /// Exact running cluster centroid patch (`0..=1` per cell).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub centroid_patch: Vec<f32>,
    /// Compact signature of the running cluster centroid.
    pub centroid_signature: Vec<f32>,
}

/// Optional exact state used when seeding a persisted cluster.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ClusterSeedState {
    /// Exact centroid patch from the previous run, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub centroid_patch: Option<Vec<f32>>,
    /// Prior member count used for centroid weighting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prior_size: Option<u32>,
    /// Prior member item ids (enables idempotent replay without double-counting).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub member_ids: Vec<String>,
}

/// Counts by assignment status.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StatusCounts {
    /// New clusters created.
    pub new: usize,
    /// Matched existing clusters.
    pub matched: usize,
    /// Unresolved/ambiguous items.
    pub ambiguous: usize,
}

/// Serializable summary of one clusterer/store session.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NameClusterSummary {
    /// Session id.
    pub session_id: String,
    /// Number of processed items.
    pub item_count: usize,
    /// Number of clusters in the store.
    pub cluster_count: usize,
    /// Counts by status.
    pub status_counts: StatusCounts,
    /// Item ids that remained ambiguous/unresolved, in input order.
    pub ambiguous_item_ids: Vec<String>,
    /// Algorithm/config used.
    pub config: NameClusterConfig,
    /// Extractor identifier.
    pub extractor: String,
    /// Comparison algorithm identifier.
    pub algorithm: String,
    /// Canvas dimensions.
    pub canvas: [u32; 2],
}

/// Serializable snapshot of a clusterer/store.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ClusterSnapshot {
    /// Session summary.
    pub summary: NameClusterSummary,
    /// Clusters in creation order.
    pub clusters: Vec<ClusterRecord>,
    /// Item records in processing order.
    pub items: Vec<ClusterItemRecord>,
}

fn validate_centroid_patch(patch: &[f32]) -> Result<(), NameClusterError> {
    if patch.len() != CANVAS_PIXELS || patch.iter().any(|value| !value.is_finite()) {
        return Err(NameClusterError::InvalidDescriptor(format!(
            "centroid patch must contain {CANVAS_PIXELS} finite values"
        )));
    }
    Ok(())
}

#[derive(Clone, Debug)]
struct Cluster {
    cluster_id: String,
    session_id: String,
    representative_item_id: String,
    representative_descriptor: NameDescriptor,
    representative_raw: Option<CropMetadata>,
    centroid: Vec<f32>,
    size: u32,
    member_ids: Vec<String>,
}

impl Cluster {
    fn to_record(&self) -> ClusterRecord {
        ClusterRecord {
            cluster_id: self.cluster_id.clone(),
            session_id: self.session_id.clone(),
            size: self.size,
            member_ids: self.member_ids.clone(),
            representative_item_id: self.representative_item_id.clone(),
            representative_raw: self.representative_raw.clone(),
            representative_descriptor: self.representative_descriptor.clone(),
            centroid_patch: self.centroid.clone(),
            centroid_signature: signature_from_f32(&self.centroid),
        }
    }

    fn from_record(record: &ClusterRecord, session_id: &str) -> Result<Self, NameClusterError> {
        if record.session_id != session_id {
            return Err(NameClusterError::InvalidConfig(format!(
                "cluster {} session {} does not match snapshot session {}",
                record.cluster_id, record.session_id, session_id
            )));
        }
        if record.size == 0 || record.size < record.member_ids.len() as u32 {
            return Err(NameClusterError::InvalidConfig(format!(
                "cluster {} has invalid size {} for {} member ids",
                record.cluster_id,
                record.size,
                record.member_ids.len()
            )));
        }
        if record.member_ids.is_empty() || record.member_ids.iter().any(|id| id.trim().is_empty()) {
            return Err(NameClusterError::InvalidConfig(format!(
                "cluster {} must have non-empty member ids",
                record.cluster_id
            )));
        }
        record.representative_descriptor.validate()?;
        let centroid = if record.centroid_patch.is_empty() {
            // Older snapshots only stored the signature; fall back deterministically.
            record.representative_descriptor.patch_f32()
        } else {
            validate_centroid_patch(&record.centroid_patch)?;
            record.centroid_patch.clone()
        };
        Ok(Self {
            cluster_id: record.cluster_id.clone(),
            session_id: record.session_id.clone(),
            representative_item_id: record.representative_item_id.clone(),
            representative_descriptor: record.representative_descriptor.clone(),
            representative_raw: record.representative_raw.clone(),
            centroid,
            size: record.size,
            member_ids: record.member_ids.clone(),
        })
    }

    /// Add a member once; replaying a known member id is a no-op so centroids
    /// and counts do not drift on exact-state replay.
    fn add_member(
        &mut self,
        item_id: String,
        descriptor: &NameDescriptor,
        raw: Option<CropMetadata>,
    ) -> bool {
        if self.member_ids.iter().any(|existing| existing == &item_id) {
            return false;
        }
        let dp = descriptor.patch_f32();
        let n = self.size as f32;
        self.size += 1;
        let inv = 1.0 / self.size as f32;
        for (slot, value) in self.centroid.iter_mut().zip(dp.iter()) {
            *slot = (*slot * n + *value) * inv;
        }
        self.member_ids.push(item_id);
        if self.representative_raw.is_none() && raw.is_some() {
            self.representative_raw = raw;
        }
        true
    }
}

/// Sequential within-session name cluster store (pure, no OCR/IO).
#[derive(Clone, Debug)]
pub struct NameClusterer {
    session_id: String,
    config: NameClusterConfig,
    clusters: Vec<Cluster>,
    items: Vec<ClusterItemRecord>,
    used_item_ids: BTreeSet<String>,
    next_cluster: usize,
    next_item: usize,
}

impl NameClusterer {
    /// Create an empty clusterer for the default session.
    pub fn new(config: NameClusterConfig) -> Result<Self, NameClusterError> {
        Self::with_session("default", config)
    }

    /// Create an empty clusterer for an explicit session id.
    pub fn with_session(
        session_id: impl Into<String>,
        config: NameClusterConfig,
    ) -> Result<Self, NameClusterError> {
        config.validate()?;
        let session_id = session_id.into();
        Ok(Self {
            session_id,
            config,
            clusters: Vec::new(),
            items: Vec::new(),
            used_item_ids: BTreeSet::new(),
            next_cluster: 1,
            next_item: 1,
        })
    }

    /// Current session id.
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Current configuration.
    pub fn config(&self) -> &NameClusterConfig {
        &self.config
    }

    /// Clusters in creation order.
    pub fn cluster_count(&self) -> usize {
        self.clusters.len()
    }

    /// Item records in processing order.
    pub fn items(&self) -> &[ClusterItemRecord] {
        &self.items
    }

    /// Cluster records in creation order.
    pub fn clusters(&self) -> Vec<ClusterRecord> {
        self.clusters.iter().map(Cluster::to_record).collect()
    }

    /// Serializable snapshot of the store.
    pub fn snapshot(&self) -> ClusterSnapshot {
        ClusterSnapshot {
            summary: self.summary(),
            clusters: self.clusters(),
            items: self.items.clone(),
        }
    }

    /// Restore a clusterer from a persisted snapshot so subsequent items replay
    /// against the exact centroid/size/member/id state.
    ///
    /// New snapshots carry `centroidPatch`; older snapshots without it fall
    /// back to the representative descriptor patch (documented legacy limit).
    pub fn from_snapshot(snapshot: ClusterSnapshot) -> Result<Self, NameClusterError> {
        let ClusterSnapshot {
            summary,
            clusters: cluster_records,
            items,
        } = snapshot;
        summary.config.validate()?;
        let config = summary.config.clone();
        let session_id = summary.session_id.clone();
        if session_id.trim().is_empty() {
            return Err(NameClusterError::InvalidConfig(
                "snapshot session id must not be empty".to_string(),
            ));
        }
        let mut used_item_ids = BTreeSet::new();
        for item in &items {
            if item.item_id.trim().is_empty() {
                return Err(NameClusterError::InvalidItemId(
                    "item id must not be empty".to_string(),
                ));
            }
            if item.session_id != session_id {
                return Err(NameClusterError::InvalidConfig(format!(
                    "item {} session {} does not match snapshot session {}",
                    item.item_id, item.session_id, session_id
                )));
            }
            if !used_item_ids.insert(item.item_id.clone()) {
                return Err(NameClusterError::InvalidItemId(format!(
                    "duplicate item id in snapshot: {}",
                    item.item_id
                )));
            }
            item.descriptor.validate()?;
        }
        let mut clusters = Vec::with_capacity(cluster_records.len());
        let mut cluster_ids = BTreeSet::new();
        let mut next_cluster = 1usize;
        for record in &cluster_records {
            if record.cluster_id.trim().is_empty() {
                return Err(NameClusterError::InvalidConfig(
                    "cluster id must not be empty".to_string(),
                ));
            }
            if !cluster_ids.insert(record.cluster_id.clone()) {
                return Err(NameClusterError::InvalidConfig(format!(
                    "duplicate cluster id in snapshot: {}",
                    record.cluster_id
                )));
            }
            let numeric = record
                .cluster_id
                .strip_prefix('c')
                .and_then(|rest| rest.parse::<usize>().ok())
                .ok_or_else(|| {
                    NameClusterError::InvalidConfig(format!(
                        "invalid cluster id in snapshot: {}",
                        record.cluster_id
                    ))
                })?;
            next_cluster = next_cluster.max(numeric.saturating_add(1));
            let cluster = Cluster::from_record(record, &session_id)?;
            // Only item records and the seeded representative id consume
            // item-id namespace; prior member ids stay replayable and are
            // deduplicated by `Cluster::add_member`.
            used_item_ids.insert(cluster.representative_item_id.clone());
            clusters.push(cluster);
        }
        let mut next_item = 1usize;
        for id in &used_item_ids {
            if let Some(rest) = id.strip_prefix("item-") {
                if let Ok(numeric) = rest.parse::<usize>() {
                    next_item = next_item.max(numeric.saturating_add(1));
                }
            }
        }
        let clusterer = Self {
            session_id,
            config,
            clusters,
            items,
            used_item_ids,
            next_cluster,
            next_item,
        };
        if clusterer.summary() != summary {
            return Err(NameClusterError::InvalidConfig(
                "snapshot summary does not match clusters/items".to_string(),
            ));
        }
        Ok(clusterer)
    }

    /// Summary of the current store state.
    pub fn summary(&self) -> NameClusterSummary {
        let mut counts = StatusCounts::default();
        let mut ambiguous = Vec::new();
        for item in &self.items {
            match item.status {
                AssignmentStatus::New => counts.new += 1,
                AssignmentStatus::Matched => counts.matched += 1,
                AssignmentStatus::Ambiguous => {
                    counts.ambiguous += 1;
                    ambiguous.push(item.item_id.clone());
                }
            }
        }
        NameClusterSummary {
            session_id: self.session_id.clone(),
            item_count: self.items.len(),
            cluster_count: self.clusters.len(),
            status_counts: counts,
            ambiguous_item_ids: ambiguous,
            config: self.config.clone(),
            extractor: EXTRACTOR_ID.to_string(),
            algorithm: ALGORITHM_ID.to_string(),
            canvas: [CANVAS_WIDTH as u32, CANVAS_HEIGHT as u32],
        }
    }

    fn resolve_item_id(&mut self, item_id: Option<&str>) -> Result<String, NameClusterError> {
        if let Some(id) = item_id {
            if id.is_empty() {
                return Err(NameClusterError::InvalidItemId(
                    "item id must not be empty".to_string(),
                ));
            }
            if self.used_item_ids.contains(id) {
                return Err(NameClusterError::InvalidItemId(format!(
                    "duplicate item id: {id}"
                )));
            }
            self.used_item_ids.insert(id.to_string());
            return Ok(id.to_string());
        }
        loop {
            let candidate = format!("item-{:04}", self.next_item);
            self.next_item += 1;
            if self.used_item_ids.insert(candidate.clone()) {
                return Ok(candidate);
            }
        }
    }

    fn new_cluster_id(&mut self) -> String {
        let id = format!("c{:03}", self.next_cluster);
        self.next_cluster += 1;
        id
    }

    fn cluster_index(&self, cluster_id: &str) -> Option<usize> {
        self.clusters
            .iter()
            .position(|cluster| cluster.cluster_id == cluster_id)
    }

    fn score_clusters(
        &self,
        descriptor: &NameDescriptor,
    ) -> Result<Vec<ClusterCandidate>, NameClusterError> {
        let query = descriptor.patch_f32();
        let mut candidates = Vec::with_capacity(self.clusters.len());
        for cluster in &self.clusters {
            let rep = compare_patches(
                &query,
                &cluster.representative_descriptor.patch_f32(),
                self.config.shift_radius,
            )?;
            let cen = compare_patches(&query, &cluster.centroid, self.config.shift_radius)?;
            let use_rep = rep.score >= cen.score;
            let chosen = if use_rep { rep } else { cen };
            candidates.push(ClusterCandidate {
                cluster_id: cluster.cluster_id.clone(),
                score: chosen.score,
                compared_to: if use_rep {
                    ComparedTo::Representative
                } else {
                    ComparedTo::Centroid
                },
                representative_score: rep.score,
                centroid_score: cen.score,
                cosine: chosen.cosine,
                soft_iou: chosen.soft_iou,
                pearson: chosen.pearson,
                shift: chosen.shift,
            });
        }
        candidates.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.cluster_id.cmp(&b.cluster_id))
        });
        Ok(candidates)
    }

    /// Seed a cluster directly without an assignment decision.
    ///
    /// Useful for pre-existing visual representatives/roster constraints or
    /// synthetic tests. Returns the created cluster record.
    pub fn seed_cluster(
        &mut self,
        descriptor: NameDescriptor,
        item_id: Option<&str>,
        raw: Option<CropMetadata>,
    ) -> Result<ClusterRecord, NameClusterError> {
        self.seed_cluster_with_state(descriptor, item_id, raw, ClusterSeedState::default())
    }

    /// Seed a cluster with exact persisted centroid/size/member state.
    ///
    /// Missing state falls back to the descriptor patch with size 1 (legacy
    /// behavior); supplied centroids/member ids enable exact cache replay.
    pub fn seed_cluster_with_state(
        &mut self,
        descriptor: NameDescriptor,
        item_id: Option<&str>,
        raw: Option<CropMetadata>,
        state: ClusterSeedState,
    ) -> Result<ClusterRecord, NameClusterError> {
        descriptor.validate()?;
        let centroid = match state.centroid_patch.as_ref() {
            Some(patch) => {
                validate_centroid_patch(patch)?;
                patch.clone()
            }
            None => descriptor.patch_f32(),
        };
        let member_ids = if state.member_ids.is_empty() {
            Vec::new()
        } else {
            let mut seen = BTreeSet::new();
            for id in &state.member_ids {
                if id.trim().is_empty() {
                    return Err(NameClusterError::InvalidItemId(
                        "cluster seed member id must not be empty".to_string(),
                    ));
                }
                if !seen.insert(id.clone()) {
                    return Err(NameClusterError::InvalidItemId(format!(
                        "duplicate cluster seed member id: {id}"
                    )));
                }
            }
            state.member_ids
        };
        let prior_size = state.prior_size.unwrap_or(1).max(1);
        let iid = self.resolve_item_id(item_id)?;
        let cid = self.new_cluster_id();
        let member_ids = if member_ids.is_empty() {
            vec![iid.clone()]
        } else {
            member_ids
        };
        let size = prior_size.max(member_ids.len() as u32);
        let cluster = Cluster {
            cluster_id: cid,
            session_id: self.session_id.clone(),
            representative_item_id: iid,
            centroid,
            representative_descriptor: descriptor,
            representative_raw: raw,
            size,
            member_ids,
        };
        let record = cluster.to_record();
        self.clusters.push(cluster);
        Ok(record)
    }

    /// Extract a descriptor from `image` and assign/seed it.
    pub fn add_image(
        &mut self,
        image: &NameImage,
        item_id: Option<&str>,
        raw: Option<CropMetadata>,
    ) -> Result<ClusterItemRecord, NameClusterError> {
        let descriptor = NameDescriptor::from_image(image)?;
        self.add_descriptor(descriptor, item_id, raw)
    }

    /// Assign a descriptor to an existing cluster, create a new cluster, or
    /// leave it ambiguous/unresolved.
    pub fn add_descriptor(
        &mut self,
        descriptor: NameDescriptor,
        item_id: Option<&str>,
        raw: Option<CropMetadata>,
    ) -> Result<ClusterItemRecord, NameClusterError> {
        descriptor.validate()?;
        let iid = self.resolve_item_id(item_id)?;
        let candidates = self.score_clusters(&descriptor)?;
        let top_candidates: Vec<ClusterCandidate> = candidates
            .iter()
            .take(self.config.top_candidates)
            .cloned()
            .collect();
        let top1 = candidates.first().cloned();
        let top2 = candidates.get(1).cloned();
        let top2_relevant = top2
            .as_ref()
            .filter(|candidate| candidate.score >= self.config.new_threshold);
        let margin = top1.as_ref().map(|first| match &top2 {
            Some(second) => round6((first.score - second.score) as f64),
            None => first.score,
        });

        let mut status = AssignmentStatus::New;
        let mut reason = AssignmentReason::FirstCluster;
        let mut assigned_cluster_id: Option<String> = None;

        if let Some(first) = &top1 {
            if first.score < self.config.new_threshold {
                status = AssignmentStatus::New;
                reason = AssignmentReason::BelowNewThreshold;
            } else if first.score < self.config.match_threshold {
                status = AssignmentStatus::Ambiguous;
                reason = AssignmentReason::GreyBandBetweenNewAndMatchThreshold;
            } else {
                let second_for_margin = match self.config.purity_policy {
                    PurityPolicy::LegacyV1 => top2_relevant,
                    PurityPolicy::ConservativeMarginV2 => top2.as_ref(),
                };
                if let Some(second) = second_for_margin {
                    if first.score - second.score < self.config.ambiguity_margin {
                        status = AssignmentStatus::Ambiguous;
                        reason = AssignmentReason::TopCandidatesWithinAmbiguityMargin;
                    } else {
                        status = AssignmentStatus::Matched;
                        reason = AssignmentReason::MatchedClearTopCandidate;
                        assigned_cluster_id = Some(first.cluster_id.clone());
                    }
                } else {
                    status = AssignmentStatus::Matched;
                    reason = AssignmentReason::MatchedClearTopCandidate;
                    assigned_cluster_id = Some(first.cluster_id.clone());
                }
            }
        }

        if status == AssignmentStatus::Matched {
            if let Some(cid) = assigned_cluster_id.as_deref() {
                if let Some(idx) = self.cluster_index(cid) {
                    self.clusters[idx].add_member(iid.clone(), &descriptor, raw.clone());
                }
            }
        } else if status == AssignmentStatus::New {
            let cid = self.new_cluster_id();
            let cluster = Cluster {
                cluster_id: cid.clone(),
                session_id: self.session_id.clone(),
                representative_item_id: iid.clone(),
                representative_descriptor: descriptor.clone(),
                representative_raw: raw.clone(),
                centroid: descriptor.patch_f32(),
                size: 1,
                member_ids: vec![iid.clone()],
            };
            self.clusters.push(cluster);
            assigned_cluster_id = Some(cid);
        }

        let item = ClusterItemRecord {
            item_id: iid,
            session_id: self.session_id.clone(),
            status,
            reason,
            cluster_id: if status == AssignmentStatus::Ambiguous {
                None
            } else {
                assigned_cluster_id
            },
            top_cluster_id: top1.as_ref().map(|c| c.cluster_id.clone()),
            top_score: top1.as_ref().map(|c| c.score),
            second_score: top2.as_ref().map(|c| c.score),
            ambiguity_margin: margin,
            top_candidates,
            raw,
            descriptor,
        };
        self.items.push(item.clone());
        Ok(item)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Minimal deterministic 5x7 bitmap font for synthetic test rasters.
    fn glyph(ch: char) -> [&'static str; 7] {
        match ch {
            'A' => [
                "01110", "10001", "10001", "11111", "10001", "10001", "10001",
            ],
            'B' => [
                "11110", "10001", "10001", "11110", "10001", "10001", "11110",
            ],
            'C' => [
                "01111", "10000", "10000", "10000", "10000", "10000", "01111",
            ],
            'D' => [
                "11110", "10001", "10001", "10001", "10001", "10001", "11110",
            ],
            'E' => [
                "11111", "10000", "10000", "11110", "10000", "10000", "11111",
            ],
            'F' => [
                "11111", "10000", "10000", "11110", "10000", "10000", "10000",
            ],
            'H' => [
                "10001", "10001", "10001", "11111", "10001", "10001", "10001",
            ],
            'I' => [
                "11111", "00100", "00100", "00100", "00100", "00100", "11111",
            ],
            'K' => [
                "10001", "10010", "10100", "11000", "10100", "10010", "10001",
            ],
            'L' => [
                "10000", "10000", "10000", "10000", "10000", "10000", "11111",
            ],
            'M' => [
                "10001", "11011", "10101", "10101", "10001", "10001", "10001",
            ],
            'N' => [
                "10001", "11001", "10101", "10011", "10001", "10001", "10001",
            ],
            'O' => [
                "01110", "10001", "10001", "10001", "10001", "10001", "01110",
            ],
            'P' => [
                "11110", "10001", "10001", "11110", "10000", "10000", "10000",
            ],
            'Q' => [
                "01110", "10001", "10001", "10001", "10101", "10010", "01101",
            ],
            'R' => [
                "11110", "10001", "10001", "11110", "10100", "10010", "10001",
            ],
            'S' => [
                "01111", "10000", "10000", "01110", "00001", "00001", "11110",
            ],
            'T' => [
                "11111", "00100", "00100", "00100", "00100", "00100", "00100",
            ],
            'U' => [
                "10001", "10001", "10001", "10001", "10001", "10001", "01110",
            ],
            'W' => [
                "10001", "10001", "10001", "10101", "10101", "11011", "10001",
            ],
            '0' => [
                "01110", "10001", "10011", "10101", "11001", "10001", "01110",
            ],
            '2' => [
                "01110", "10001", "00001", "00010", "00100", "01000", "11111",
            ],
            '3' => [
                "11110", "00001", "00001", "01110", "00001", "00001", "11110",
            ],
            '4' => [
                "00010", "00110", "01010", "10010", "11111", "00010", "00010",
            ],
            '5' => [
                "11111", "10000", "11110", "00001", "00001", "10001", "01110",
            ],
            '7' => [
                "11111", "00001", "00010", "00100", "01000", "01000", "01000",
            ],
            '9' => [
                "01110", "10001", "10001", "01111", "00001", "00001", "01110",
            ],
            _ => [
                "00000", "00000", "00000", "00000", "00000", "00000", "00000",
            ],
        }
    }

    #[derive(Clone, Copy, PartialEq)]
    enum RowStyle {
        None,
        Border,
        SideAccent,
        Plate,
    }

    #[derive(Clone)]
    struct RenderStyle {
        fg: (u8, u8, u8),
        bg: (u8, u8, u8),
        stroke: Option<(u8, u8, u8)>,
        pad: (u32, u32, u32, u32),
        scale: f32,
        hscale: f32,
        shift: (i32, i32),
        row: RowStyle,
        noise_seed: Option<u32>,
    }

    impl Default for RenderStyle {
        fn default() -> Self {
            Self {
                fg: (245, 245, 245),
                bg: (20, 24, 30),
                stroke: None,
                pad: (12, 8, 16, 8),
                scale: 1.0,
                hscale: 1.0,
                shift: (0, 0),
                row: RowStyle::None,
                noise_seed: None,
            }
        }
    }

    impl RenderStyle {
        fn fg(mut self, rgb: (u8, u8, u8)) -> Self {
            self.fg = rgb;
            self
        }
        fn bg(mut self, rgb: (u8, u8, u8)) -> Self {
            self.bg = rgb;
            self
        }
        fn stroke(mut self) -> Self {
            self.stroke = Some((0, 0, 0));
            self
        }
        fn pad(mut self, pad: (u32, u32, u32, u32)) -> Self {
            self.pad = pad;
            self
        }
        fn scale(mut self, scale: f32, hscale: f32) -> Self {
            self.scale = scale;
            self.hscale = hscale;
            self
        }
        fn shift(mut self, dx: i32, dy: i32) -> Self {
            self.shift = (dx, dy);
            self
        }
        fn row(mut self, row: RowStyle) -> Self {
            self.row = row;
            self
        }
        fn noise(mut self, seed: u32) -> Self {
            self.noise_seed = Some(seed);
            self
        }
    }

    fn resize_rgb(image: &NameImage, new_w: u32, new_h: u32) -> NameImage {
        let channels = 3usize;
        let mut pixels = vec![0u8; new_w as usize * new_h as usize * channels];
        let sx = (image.width as f32 - 1.0) / (new_w as f32 - 1.0).max(1.0);
        let sy = (image.height as f32 - 1.0) / (new_h as f32 - 1.0).max(1.0);
        let pixel = |x: u32, y: u32, c: usize| -> f32 {
            image.pixels[((y * image.width + x) as usize) * 3 + c] as f32
        };
        for y in 0..new_h {
            let fy = y as f32 * sy;
            let y0 = (fy.floor() as u32).min(image.height - 1);
            let y1 = (y0 + 1).min(image.height - 1);
            let wy = fy - y0 as f32;
            for x in 0..new_w {
                let fx = x as f32 * sx;
                let x0 = (fx.floor() as u32).min(image.width - 1);
                let x1 = (x0 + 1).min(image.width - 1);
                let wx = fx - x0 as f32;
                for c in 0..3 {
                    let p00 = pixel(x0, y0, c);
                    let p10 = pixel(x1, y0, c);
                    let p01 = pixel(x0, y1, c);
                    let p11 = pixel(x1, y1, c);
                    let top = p00 * (1.0 - wx) + p10 * wx;
                    let bottom = p01 * (1.0 - wx) + p11 * wx;
                    let value = (top * (1.0 - wy) + bottom * wy).round().clamp(0.0, 255.0) as u8;
                    pixels[((y * new_w + x) as usize) * 3 + c] = value;
                }
            }
        }
        NameImage::rgb(new_w, new_h, pixels).unwrap()
    }

    fn render_text(text: &str, style: &RenderStyle) -> NameImage {
        const G: u32 = 2; // pixels per font cell
        let chars: Vec<char> = text.chars().collect();
        let glyph_w = 5 * G;
        let gap = G;
        let text_w = chars.len() as u32 * glyph_w + (chars.len().saturating_sub(1) as u32) * gap;
        let text_h = 7 * G;
        let base_w = style.pad.0 + text_w + style.pad.2;
        let base_h = style.pad.1 + text_h + style.pad.3;
        let effective_bg = if style.row == RowStyle::Plate {
            (34, 38, 44)
        } else {
            style.bg
        };
        let mut pixels = vec![0u8; base_w as usize * base_h as usize * 3];
        let set_pixel = |pixels: &mut Vec<u8>, x: u32, y: u32, rgb: (u8, u8, u8)| {
            if x < base_w && y < base_h {
                let idx = ((y * base_w + x) as usize) * 3;
                pixels[idx] = rgb.0;
                pixels[idx + 1] = rgb.1;
                pixels[idx + 2] = rgb.2;
            }
        };
        for y in 0..base_h {
            for x in 0..base_w {
                set_pixel(&mut pixels, x, y, effective_bg);
            }
        }
        // Row decorations outside the glyph area.
        match style.row {
            RowStyle::Border | RowStyle::Plate => {
                let color = if style.row == RowStyle::Plate {
                    (70, 74, 82)
                } else {
                    (110, 115, 125)
                };
                for x in 0..base_w {
                    set_pixel(&mut pixels, x, 0, color);
                    set_pixel(&mut pixels, x, base_h - 1, color);
                }
                for y in 0..base_h {
                    set_pixel(&mut pixels, 0, y, color);
                    set_pixel(&mut pixels, base_w - 1, y, color);
                }
            }
            RowStyle::SideAccent => {
                let bar_w = 4u32.min(base_w);
                for y in 0..base_h {
                    for x in 0..bar_w {
                        set_pixel(&mut pixels, x, y, (210, 60, 50));
                        set_pixel(&mut pixels, base_w - 1 - x, y, (70, 130, 230));
                    }
                }
            }
            RowStyle::None => {}
        }
        struct MaskLayout {
            mask: Vec<bool>,
            positions: Vec<(u32, u32)>,
        }
        let mut layout = MaskLayout {
            mask: vec![false; (base_w * base_h) as usize],
            positions: Vec::new(),
        };
        for (ci, ch) in chars.iter().enumerate() {
            let rows = glyph(*ch);
            let gx = style.pad.0 + ci as u32 * (glyph_w + gap);
            let gy = style.pad.1;
            for (ry, row) in rows.iter().enumerate() {
                for (cx, bit) in row.chars().enumerate() {
                    if bit == '1' {
                        for py in 0..G {
                            for px in 0..G {
                                let x = gx + cx as u32 * G + px;
                                let y = gy + ry as u32 * G + py;
                                if x < base_w && y < base_h {
                                    layout.mask[(y * base_w + x) as usize] = true;
                                    layout.positions.push((x, y));
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Some(stroke_color) = style.stroke {
            for &(x, y) in &layout.positions {
                for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        if dx == 0 && dy == 0 {
                            continue;
                        }
                        let nx = x as i32 + dx;
                        let ny = y as i32 + dy;
                        if nx >= 0
                            && ny >= 0
                            && nx < base_w as i32
                            && ny < base_h as i32
                            && !layout.mask[(ny as u32 * base_w + nx as u32) as usize]
                        {
                            set_pixel(&mut pixels, nx as u32, ny as u32, stroke_color);
                        }
                    }
                }
            }
        }
        for &(x, y) in &layout.positions {
            set_pixel(&mut pixels, x, y, style.fg);
        }
        let mut image = NameImage::rgb(base_w, base_h, pixels).unwrap();
        if (style.scale - 1.0).abs() > f32::EPSILON || (style.hscale - 1.0).abs() > f32::EPSILON {
            let new_w = ((base_w as f32) * style.scale * style.hscale)
                .round()
                .max(1.0) as u32;
            let new_h = ((base_h as f32) * style.scale).round().max(1.0) as u32;
            image = resize_rgb(&image, new_w, new_h);
        }
        if style.shift != (0, 0) {
            let (dx, dy) = style.shift;
            let new_w = image.width + dx.unsigned_abs();
            let new_h = image.height + dy.unsigned_abs();
            let mut canvas = vec![0u8; new_w as usize * new_h as usize * 3];
            for y in 0..new_h {
                for x in 0..new_w {
                    let idx = ((y * new_w + x) as usize) * 3;
                    canvas[idx] = effective_bg.0;
                    canvas[idx + 1] = effective_bg.1;
                    canvas[idx + 2] = effective_bg.2;
                }
            }
            let off_x = dx.max(0) as u32;
            let off_y = dy.max(0) as u32;
            for y in 0..image.height {
                for x in 0..image.width {
                    let src = ((y * image.width + x) as usize) * 3;
                    let dst = (((y + off_y) * new_w + (x + off_x)) as usize) * 3;
                    canvas[dst..dst + 3].copy_from_slice(&image.pixels[src..src + 3]);
                }
            }
            image = NameImage::rgb(new_w, new_h, canvas).unwrap();
        }
        if let Some(seed0) = style.noise_seed {
            let mut seed = seed0;
            for i in 0..image.pixels.len() {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let delta = ((seed >> 24) % 5) as i32 - 2;
                image.pixels[i] = (image.pixels[i] as i32 + delta).clamp(0, 255) as u8;
            }
        }
        image
    }

    fn default_image(name: &str) -> NameImage {
        render_text(name, &RenderStyle::default())
    }

    fn descriptor(name: &str) -> NameDescriptor {
        NameDescriptor::from_image(&default_image(name)).unwrap()
    }

    #[test]
    fn descriptor_metadata_and_gray_input() {
        let rgb_img = default_image("KESTREL7");
        let desc = NameDescriptor::from_image(&rgb_img).unwrap();
        desc.validate().unwrap();
        assert_eq!(desc.canvas, [64, 16]);
        assert_eq!(desc.patch.len(), CANVAS_PIXELS);
        assert_eq!(desc.signature.len(), SIGNATURE_CELLS);
        assert_eq!(desc.meta.format, PixelFormat::Rgb8);
        assert_eq!(desc.meta.polarity, ContrastPolarity::Positive);
        assert!(!desc.meta.empty);
        assert_eq!(desc.meta.background_kernel, 9);
        assert_eq!(desc.fingerprint.len(), 16);

        // Grayscale conversion of the same glyph image extracts a close descriptor.
        let mut gray_pixels = Vec::with_capacity((rgb_img.width * rgb_img.height) as usize);
        for idx in (0..rgb_img.pixels.len()).step_by(3) {
            let chunk = &rgb_img.pixels[idx..idx + 3];
            let luma = ((chunk[0] as u32 * 299 + chunk[1] as u32 * 587 + chunk[2] as u32 * 114)
                / 1000) as u8;
            gray_pixels.push(luma);
        }
        let gray_img = NameImage::gray(rgb_img.width, rgb_img.height, gray_pixels).unwrap();
        let gray_desc = NameDescriptor::from_image(&gray_img).unwrap();
        assert_eq!(gray_desc.meta.format, PixelFormat::Gray8);
        let score = compare_descriptors(&desc, &gray_desc, DEFAULT_SHIFT_RADIUS).unwrap();
        assert!(score.score > 0.95, "{score:?}");
    }

    #[test]
    fn color_background_and_style_variations_cluster_together() {
        let mut clusterer = NameClusterer::new(NameClusterConfig::default()).unwrap();
        let base = render_text("KESTREL7", &RenderStyle::default());
        let base_item = clusterer.add_image(&base, Some("base"), None).unwrap();
        assert_eq!(base_item.status, AssignmentStatus::New);
        let variations = [
            ("color_red", RenderStyle::default().fg((230, 55, 45))),
            ("color_blue", RenderStyle::default().fg((70, 145, 240))),
            ("color_teal", RenderStyle::default().fg((40, 200, 170))),
            (
                "light_bg_dark_text",
                RenderStyle::default().fg((25, 25, 25)).bg((225, 225, 215)),
            ),
            (
                "gray_bg",
                RenderStyle::default()
                    .fg((240, 240, 240))
                    .bg((95, 100, 105)),
            ),
            ("outline", RenderStyle::default().stroke()),
            ("padding", RenderStyle::default().pad((3, 2, 30, 10))),
            ("row_border", RenderStyle::default().row(RowStyle::Border)),
            ("row_side", RenderStyle::default().row(RowStyle::SideAccent)),
            ("row_plate", RenderStyle::default().row(RowStyle::Plate)),
            ("shifted", RenderStyle::default().shift(3, 2)),
            ("scale_down", RenderStyle::default().scale(0.94, 0.94)),
            ("scale_up", RenderStyle::default().scale(1.06, 1.06)),
            ("hcompress", RenderStyle::default().scale(1.0, 0.95)),
            ("hexpand", RenderStyle::default().scale(1.0, 1.05)),
            ("noise", RenderStyle::default().noise(12345)),
        ];
        let mut scores = Vec::new();
        for (label, style) in variations {
            let img = render_text("KESTREL7", &style);
            let item = clusterer.add_image(&img, Some(label), None).unwrap();
            assert_eq!(item.status, AssignmentStatus::Matched, "{label}: {item:?}");
            assert_eq!(item.cluster_id.as_deref(), Some("c001"), "{label}");
            scores.push((label, item.top_score.unwrap()));
        }
        assert_eq!(clusterer.cluster_count(), 1);
        let min_score = scores
            .iter()
            .map(|(_, score)| *score)
            .fold(f32::INFINITY, f32::min);
        assert!(
            min_score >= DEFAULT_MATCH_THRESHOLD,
            "min score {min_score}, all={scores:?}"
        );
    }

    #[test]
    fn distinct_names_create_separate_clusters() {
        let names = [
            "KESTREL7", "MARROW23", "SHALE", "BRISK99", "QUILL42", "TANNIC",
        ];
        let descs: Vec<(String, NameDescriptor)> = names
            .iter()
            .map(|name| (name.to_string(), descriptor(name)))
            .collect();
        let mut max_cross = 0.0f32;
        for i in 0..descs.len() {
            for j in (i + 1)..descs.len() {
                let score = compare_descriptors(&descs[i].1, &descs[j].1, DEFAULT_SHIFT_RADIUS)
                    .unwrap()
                    .score;
                max_cross = max_cross.max(score);
                assert!(
                    score < DEFAULT_NEW_THRESHOLD,
                    "{} vs {} scored {}",
                    descs[i].0,
                    descs[j].0,
                    score
                );
            }
        }
        let mut clusterer = NameClusterer::new(NameClusterConfig::default()).unwrap();
        for (name, desc) in descs {
            let item = clusterer.add_descriptor(desc, Some(&name), None).unwrap();
            assert_eq!(item.status, AssignmentStatus::New, "{name}: {item:?}");
        }
        assert_eq!(clusterer.cluster_count(), names.len());
        assert!(max_cross < DEFAULT_NEW_THRESHOLD);
    }

    #[test]
    fn shift_scale_compression_and_noise_tolerances_match() {
        let mut clusterer = NameClusterer::new(NameClusterConfig::default()).unwrap();
        clusterer
            .add_image(&default_image("KESTREL7"), Some("base"), None)
            .unwrap();
        let variants = [
            ("tol-shift", RenderStyle::default().shift(2, 1)),
            ("tol-scale-down", RenderStyle::default().scale(0.94, 0.94)),
            ("tol-scale-up", RenderStyle::default().scale(1.06, 1.06)),
            ("tol-hcompress", RenderStyle::default().scale(1.0, 0.95)),
            ("tol-expand", RenderStyle::default().scale(1.0, 1.05)),
            ("tol-noise", RenderStyle::default().noise(777)),
            ("tol-outline", RenderStyle::default().stroke()),
        ];
        for (label, style) in variants {
            let item = clusterer
                .add_image(&render_text("KESTREL7", &style), Some(label), None)
                .unwrap();
            assert_eq!(item.status, AssignmentStatus::Matched, "{label}: {item:?}");
            assert_eq!(item.cluster_id.as_deref(), Some("c001"), "{label}");
        }
        assert_eq!(clusterer.cluster_count(), 1);
        let dup = clusterer
            .add_image(&default_image("KESTREL7"), Some("tol-dup"), None)
            .unwrap();
        assert_eq!(dup.status, AssignmentStatus::Matched);
        assert_eq!(dup.cluster_id.as_deref(), Some("c001"));
        assert!(dup.top_score.unwrap() > 0.99);
    }

    #[test]
    fn near_identical_and_copied_names_are_ambiguous() {
        let mut clusterer = NameClusterer::new(NameClusterConfig::default()).unwrap();
        let near_a = descriptor("SHALE");
        let near_b =
            NameDescriptor::from_image(&render_text("SHALE", &RenderStyle::default().noise(12345)))
                .unwrap();
        clusterer
            .seed_cluster(near_a, Some("seed-a"), None)
            .unwrap();
        clusterer
            .seed_cluster(near_b, Some("seed-b"), None)
            .unwrap();
        let query = clusterer
            .add_image(&default_image("SHALE"), Some("query-near"), None)
            .unwrap();
        assert_eq!(query.status, AssignmentStatus::Ambiguous, "{query:?}");
        assert_eq!(
            query.reason,
            AssignmentReason::TopCandidatesWithinAmbiguityMargin
        );
        assert_eq!(query.cluster_id, None);
        assert!(query.top_candidates.len() >= 2);
        assert!(query.ambiguity_margin.unwrap() < DEFAULT_AMBIGUITY_MARGIN);
        assert!(query.top_score.unwrap() >= DEFAULT_MATCH_THRESHOLD);
        let clusters = clusterer.clusters();
        assert!(clusters.iter().all(|c| c.size == 1));

        let cloned = descriptor("COPIED");
        let mut copy_clusterer = NameClusterer::new(NameClusterConfig::default()).unwrap();
        copy_clusterer
            .seed_cluster(cloned.clone(), Some("copy-a"), None)
            .unwrap();
        copy_clusterer
            .seed_cluster(cloned, Some("copy-b"), None)
            .unwrap();
        let copy_query = copy_clusterer
            .add_image(
                &render_text("COPIED", &RenderStyle::default().fg((230, 55, 45))),
                Some("copy-query"),
                None,
            )
            .unwrap();
        assert_eq!(copy_query.status, AssignmentStatus::Ambiguous);
        assert_eq!(copy_query.cluster_id, None);
        assert_eq!(copy_query.ambiguity_margin, Some(0.0));
        assert_eq!(copy_query.top_candidates[0].cluster_id, "c001");
        assert_eq!(copy_query.top_candidates[1].cluster_id, "c002");
        assert!(copy_clusterer.clusters().iter().all(|c| c.size == 1));

        // Grey band forces unresolved instead of merge/new.
        let mut grey = NameClusterer::new(NameClusterConfig {
            new_threshold: 0.05,
            match_threshold: 0.99,
            ..NameClusterConfig::default()
        })
        .unwrap();
        grey.add_image(&default_image("KESTREL7"), Some("grey-a"), None)
            .unwrap();
        let grey_item = grey
            .add_image(&default_image("MARROW23"), Some("grey-b"), None)
            .unwrap();
        assert_eq!(grey_item.status, AssignmentStatus::Ambiguous);
        assert_eq!(
            grey_item.reason,
            AssignmentReason::GreyBandBetweenNewAndMatchThreshold
        );
        assert!(grey_item.top_score.unwrap() > 0.05);
        assert!(grey_item.top_score.unwrap() < 0.99);
    }

    #[test]
    fn deterministic_clustering_and_item_validation() {
        let seq = [
            "KESTREL7", "KESTREL7", "MARROW23", "SHALE", "MARROW23", "BRISK99", "KESTREL7",
        ];
        let run = || {
            let mut clusterer =
                NameClusterer::with_session("match-a", NameClusterConfig::default()).unwrap();
            for (idx, name) in seq.iter().enumerate() {
                clusterer
                    .add_image(
                        &default_image(name),
                        Some(&format!("item-{idx}")),
                        Some(CropMetadata {
                            source_id: Some(format!("synthetic://{name}")),
                            session_id: Some("match-a".to_string()),
                            crop_box: Some(PixelRect::new(0, idx as u32, 40, 16)),
                            label: Some(name.to_string()),
                        }),
                    )
                    .unwrap();
            }
            clusterer.snapshot()
        };
        let a = run();
        let b = run();
        assert_eq!(a, b);
        assert_eq!(a.summary.item_count, seq.len());
        assert_eq!(a.summary.cluster_count, 4);
        assert_eq!(a.summary.status_counts.new, 4);
        assert_eq!(a.summary.status_counts.matched, 3);
        assert_eq!(a.summary.status_counts.ambiguous, 0);

        // Explicit/duplicate item ids are rejected deterministically.
        let mut clusterer = NameClusterer::new(NameClusterConfig::default()).unwrap();
        clusterer
            .add_image(&default_image("SHALE"), Some("same-id"), None)
            .unwrap();
        let err = clusterer
            .add_image(&default_image("SHALE"), Some("same-id"), None)
            .unwrap_err();
        assert!(matches!(err, NameClusterError::InvalidItemId(_)));
        let generated = clusterer
            .add_image(&default_image("SHALE"), None, None)
            .unwrap();
        assert_eq!(generated.item_id, "item-0001");
    }

    #[test]
    fn config_validation_and_crop_helper() {
        assert!(NameClusterer::new(NameClusterConfig {
            new_threshold: 0.8,
            match_threshold: 0.6,
            ..NameClusterConfig::default()
        })
        .is_err());
        assert!(NameClusterer::new(NameClusterConfig {
            shift_radius: MAX_SHIFT_RADIUS + 1,
            ..NameClusterConfig::default()
        })
        .is_err());
        assert!(NameClusterer::new(NameClusterConfig {
            top_candidates: 0,
            ..NameClusterConfig::default()
        })
        .is_err());

        let full = render_text("KESTREL7", &RenderStyle::default().pad((24, 12, 28, 12)));
        let crop = full
            .crop(PixelRect::new(8, 4, full.width - 16, full.height - 8))
            .unwrap();
        let full_desc = NameDescriptor::from_image(&full).unwrap();
        let crop_desc = NameDescriptor::from_image(&crop).unwrap();
        let score = compare_descriptors(&full_desc, &crop_desc, DEFAULT_SHIFT_RADIUS).unwrap();
        assert!(score.score >= 0.9, "{score:?}");
        assert!(matches!(
            full.crop(PixelRect::new(full.width - 2, 0, 4, 4)),
            Err(NameClusterError::InvalidCrop(_))
        ));
        assert!(matches!(
            NameImage::rgb(2, 2, vec![0; 5]),
            Err(NameClusterError::InvalidImage(_))
        ));
    }

    #[test]
    fn serialization_roundtrip_preserves_snapshot() {
        let mut clusterer = NameClusterer::new(NameClusterConfig::default()).unwrap();
        let meta = CropMetadata {
            source_id: Some("synthetic://row1".to_string()),
            session_id: Some("default".to_string()),
            crop_box: Some(PixelRect::new(2, 3, 40, 14)),
            label: Some("synthetic-label".to_string()),
        };
        clusterer
            .add_image(&default_image("KESTREL7"), Some("row-1"), Some(meta))
            .unwrap();
        clusterer
            .add_image(&default_image("KESTREL7"), Some("row-2"), None)
            .unwrap();
        clusterer
            .add_image(&default_image("MARROW23"), Some("row-3"), None)
            .unwrap();
        let snapshot = clusterer.snapshot();
        let json = serde_json::to_string(&snapshot).unwrap();
        let restored: ClusterSnapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(snapshot, restored);
        assert_eq!(restored.clusters.len(), 2);
        assert_eq!(restored.items.len(), 3);
        assert_eq!(restored.summary.status_counts.matched, 1);
        assert_eq!(restored.clusters[0].size, 2);
        assert_eq!(
            restored.clusters[0]
                .representative_raw
                .as_ref()
                .unwrap()
                .source_id
                .as_deref(),
            Some("synthetic://row1")
        );
        assert_eq!(
            restored.clusters[0].centroid_signature.len(),
            SIGNATURE_CELLS
        );

        let config = NameClusterConfig::default();
        let cjson = serde_json::to_string(&config).unwrap();
        assert_eq!(
            serde_json::from_str::<NameClusterConfig>(&cjson).unwrap(),
            config
        );
        let dimg = default_image("KESTREL7");
        let img_json = serde_json::to_string(&dimg).unwrap();
        assert_eq!(serde_json::from_str::<NameImage>(&img_json).unwrap(), dimg);
    }
    /// Offline parity reference: expected scores were generated by running the
    /// Python prototype (`name_cluster.py`) over the same deterministic 5x7
    /// synthetic rasters (same glyph table/style options). No Python is
    /// required at Rust test time; tolerances cover the documented median
    /// border/quantization differences.
    #[test]
    fn python_reference_parity_on_deterministic_rasters() {
        let base = descriptor("KESTREL7");
        let score = |a: &NameDescriptor, b: &NameDescriptor| {
            compare_descriptors(a, b, DEFAULT_SHIFT_RADIUS)
                .unwrap()
                .score
        };
        let color_red = NameDescriptor::from_image(&render_text(
            "KESTREL7",
            &RenderStyle::default().fg((230, 55, 45)),
        ))
        .unwrap();
        let light_bg = NameDescriptor::from_image(&render_text(
            "KESTREL7",
            &RenderStyle::default().fg((25, 25, 25)).bg((225, 225, 215)),
        ))
        .unwrap();
        let shift = NameDescriptor::from_image(&render_text(
            "KESTREL7",
            &RenderStyle::default().shift(3, 2),
        ))
        .unwrap();
        let noise = NameDescriptor::from_image(&render_text(
            "KESTREL7",
            &RenderStyle::default().noise(12345),
        ))
        .unwrap();
        let marrow = descriptor("MARROW23");
        let shale = descriptor("SHALE");
        let shale_noise =
            NameDescriptor::from_image(&render_text("SHALE", &RenderStyle::default().noise(12345)))
                .unwrap();

        let checks = [
            ("color_red", score(&base, &color_red), 1.0),
            ("light_bg", score(&base, &light_bg), 1.0),
            ("shift", score(&base, &shift), 1.0),
            ("noise", score(&base, &noise), 0.995218),
            ("marrow", score(&base, &marrow), 0.409417),
            ("shale", score(&base, &shale), 0.345387),
            ("shale_noise", score(&shale, &shale_noise), 0.996003),
        ];
        for (label, actual, expected) in checks {
            assert!(
                (actual - expected).abs() <= 0.03,
                "parity {label}: rust={actual} python={expected}"
            );
        }
    }

    fn bar_descriptor(x0: usize, x1: usize, y0: usize, y1: usize) -> NameDescriptor {
        let mut patch = vec![0u8; CANVAS_PIXELS];
        for y in y0..y1 {
            for x in x0..x1 {
                patch[y * CANVAS_WIDTH + x] = 255;
            }
        }
        let patch_f64: Vec<f64> = patch.iter().map(|&b| b as f64 / 255.0).collect();
        let signature = signature_from_f64(&patch_f64);
        let fingerprint = patch_fingerprint(&patch);
        NameDescriptor {
            canvas: [CANVAS_WIDTH as u32, CANVAS_HEIGHT as u32],
            patch,
            signature,
            meta: DescriptorMeta {
                source_width: CANVAS_WIDTH as u32,
                source_height: CANVAS_HEIGHT as u32,
                format: PixelFormat::Gray8,
                polarity: ContrastPolarity::Positive,
                centroid: [0.5, 0.5],
                sigma: [SIGMA_FLOOR as f32, SIGMA_FLOOR as f32],
                foreground_mass: 1.0,
                background_kernel: 1,
                empty: false,
            },
            fingerprint,
        }
    }

    #[test]
    fn conservative_purity_policy_flags_low_runner_up_false_hit() {
        let query = bar_descriptor(10, 40, 5, 11);
        let near = bar_descriptor(6, 28, 5, 11);
        let distant = bar_descriptor(5, 23, 5, 11);

        let run = |policy: PurityPolicy| {
            let mut clusterer = NameClusterer::new(NameClusterConfig {
                purity_policy: policy,
                ..NameClusterConfig::default()
            })
            .unwrap();
            clusterer
                .seed_cluster(near.clone(), Some("seed-near"), None)
                .unwrap();
            clusterer
                .seed_cluster(distant.clone(), Some("seed-distant"), None)
                .unwrap();
            clusterer
                .add_descriptor(query.clone(), Some("query"), None)
                .unwrap()
        };

        let legacy = run(PurityPolicy::LegacyV1);
        assert_eq!(legacy.status, AssignmentStatus::Matched, "{legacy:?}");
        assert_eq!(legacy.cluster_id.as_deref(), Some("c001"));
        let top1 = legacy.top_score.unwrap();
        let top2 = legacy.second_score.unwrap();
        assert!((0.66..0.70).contains(&top1), "top1={top1}");
        assert!((0.50..0.55).contains(&top2), "top2={top2}");
        assert!(top2 < DEFAULT_NEW_THRESHOLD, "top2={top2}");
        assert!(legacy.ambiguity_margin.unwrap() < DEFAULT_AMBIGUITY_MARGIN);
        assert!(legacy.ambiguity_margin.unwrap() > 0.10);

        let conservative = run(PurityPolicy::ConservativeMarginV2);
        assert_eq!(
            conservative.status,
            AssignmentStatus::Ambiguous,
            "{conservative:?}"
        );
        assert_eq!(
            conservative.reason,
            AssignmentReason::TopCandidatesWithinAmbiguityMargin
        );
        assert_eq!(conservative.cluster_id, None);
        assert_eq!(conservative.top_cluster_id.as_deref(), Some("c001"));
        assert_eq!(conservative.top_score, legacy.top_score);
        assert_eq!(conservative.second_score, legacy.second_score);

        // Versioned policy/config defaults stay explicit and backwards compatible.
        assert_eq!(DEFAULT_PURITY_POLICY, PurityPolicy::LegacyV1);
        assert_eq!(PurityPolicy::LegacyV1.as_str(), "legacy-v1");
        assert_eq!(
            PurityPolicy::ConservativeMarginV2.as_str(),
            "conservative-margin-v2"
        );
        let default_config = NameClusterConfig::default();
        assert_eq!(default_config.purity_policy, PurityPolicy::LegacyV1);
        let default_json = serde_json::to_string(&default_config).unwrap();
        assert!(default_json.contains(r#""purityPolicy":"legacy-v1""#));
        let old_config: NameClusterConfig = serde_json::from_str(
            r#"{"matchThreshold":0.66,"newThreshold":0.58,"ambiguityMargin":0.2,"shiftRadius":1,"topCandidates":5}"#,
        )
        .unwrap();
        assert_eq!(old_config, default_config);
        let conservative_config = NameClusterConfig {
            purity_policy: PurityPolicy::ConservativeMarginV2,
            ..NameClusterConfig::default()
        };
        let conservative_json = serde_json::to_string(&conservative_config).unwrap();
        assert!(conservative_json.contains(r#""purityPolicy":"conservative-margin-v2""#));
        assert_eq!(
            serde_json::from_str::<NameClusterConfig>(&conservative_json).unwrap(),
            conservative_config
        );
    }

    #[test]
    fn snapshot_restore_and_exact_seed_replay_are_stable() {
        let config = NameClusterConfig::default();
        let mut original = NameClusterer::with_session("sess", config.clone()).unwrap();
        original
            .add_image(&default_image("KESTREL7"), Some("row-1"), None)
            .unwrap();
        original
            .add_image(&default_image("SHALE"), Some("row-2"), None)
            .unwrap();
        original
            .add_image(&default_image("KESTREL7"), Some("row-3"), None)
            .unwrap();
        let snapshot = original.snapshot();
        assert!(snapshot
            .clusters
            .iter()
            .all(|c| c.centroid_patch.len() == CANVAS_PIXELS));
        let json = serde_json::to_string(&snapshot).unwrap();
        assert!(json.contains("centroidPatch"));
        let roundtrip: ClusterSnapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(roundtrip, snapshot);
        let mut restored = NameClusterer::from_snapshot(snapshot.clone()).unwrap();
        assert_eq!(restored.snapshot(), snapshot);

        // Continuing original and restored with identical inputs must stay identical.
        for (idx, name) in ["MARROW23", "KESTREL7", "SHALE"].iter().enumerate() {
            let item_id = format!("resume-{idx}");
            original
                .add_image(&default_image(name), Some(&item_id), None)
                .unwrap();
            restored
                .add_image(&default_image(name), Some(&item_id), None)
                .unwrap();
        }
        assert_eq!(restored.snapshot(), original.snapshot());

        // Exact seeded centroid/member state + idempotent member replay.
        let descriptor = descriptor("KESTREL7");
        let exact_centroid: Vec<f32> = descriptor
            .patch_f32()
            .into_iter()
            .map(|value| (value * 0.75 + 0.125).min(1.0))
            .collect();
        let seed_state = ClusterSeedState {
            centroid_patch: Some(exact_centroid.clone()),
            prior_size: Some(2),
            member_ids: vec!["m1".to_string(), "m2".to_string()],
        };
        let mut seeded = NameClusterer::with_session("seed-sess", config).unwrap();
        let before = seeded
            .seed_cluster_with_state(
                descriptor.clone(),
                Some("cache-c001"),
                None,
                seed_state.clone(),
            )
            .unwrap();
        assert_eq!(before.size, 2);
        assert_eq!(before.member_ids, vec!["m1", "m2"]);
        assert_eq!(before.centroid_patch, exact_centroid);
        // A snapshot of the seeded state also restores exact state and allows
        // replaying a prior member id idempotently.
        let mut restored_before_replay = NameClusterer::from_snapshot(seeded.snapshot()).unwrap();
        let restored_replay = restored_before_replay
            .add_descriptor(descriptor.clone(), Some("m1"), None)
            .unwrap();
        assert_eq!(restored_replay.status, AssignmentStatus::Matched);
        assert_eq!(restored_replay.cluster_id.as_deref(), Some("c001"));
        assert_eq!(restored_before_replay.clusters()[0].size, before.size);
        assert_eq!(
            restored_before_replay.clusters()[0].centroid_patch,
            before.centroid_patch
        );
        let replay = seeded
            .add_descriptor(descriptor.clone(), Some("m1"), None)
            .unwrap();
        assert_eq!(replay.status, AssignmentStatus::Matched);
        assert_eq!(replay.cluster_id.as_deref(), Some("c001"));
        let after = seeded.clusters();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].size, before.size);
        assert_eq!(after[0].member_ids, before.member_ids);
        assert_eq!(after[0].centroid_patch, before.centroid_patch);

        // Seeded snapshot restore preserves exact state and ids.
        let seeded_snapshot = seeded.snapshot();
        let mut restored_seeded = NameClusterer::from_snapshot(seeded_snapshot.clone()).unwrap();
        assert_eq!(restored_seeded.snapshot(), seeded_snapshot);
        let next = restored_seeded
            .add_image(&default_image("KESTREL7"), Some("post-restore"), None)
            .unwrap();
        assert_eq!(next.cluster_id.as_deref(), Some("c001"));

        // Legacy snapshot without centroidPatch falls back to representative patch.
        let legacy_snapshot_val: serde_json::Value = serde_json::to_value(&snapshot).unwrap();
        let mut legacy_snapshot_val = legacy_snapshot_val;
        for cluster in legacy_snapshot_val["clusters"].as_array_mut().unwrap() {
            cluster.as_object_mut().unwrap().remove("centroidPatch");
        }
        let legacy_snapshot: ClusterSnapshot = serde_json::from_value(legacy_snapshot_val).unwrap();
        assert!(legacy_snapshot
            .clusters
            .iter()
            .all(|c| c.centroid_patch.is_empty()));
        let legacy_restored = NameClusterer::from_snapshot(legacy_snapshot).unwrap();
        for cluster in legacy_restored.clusters() {
            assert_eq!(
                cluster.centroid_patch,
                cluster.representative_descriptor.patch_f32()
            );
        }
    }
}
