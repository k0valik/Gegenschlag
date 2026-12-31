//! Icon-cache -> Stage 2 `SegmentTemplate` provider seam.
//!
//! This module is the clean, dependency-free bridge between the local
//! versioned icon cache ([`super::icon_extract`]) and the pure Stage 2
//! segmentation core ([`super::killfeed_segment::SegmentTemplate`]).
//!
//! It exposes two levels:
//! * [`templates_from_manifest_with_loader`] is a pure/injectable mapping from
//!   an `IconManifest` + caller-supplied gray-pixel loader to validated
//!   `SegmentTemplate`s (useful for runtime providers or custom decoders);
//! * [`load_cached_segment_templates`] reads a local cache directory's
//!   `manifest.json`, verifies the manifest schema and each referenced gray
//!   PNG's SHA-256, decodes the PNG using the narrow stored-deflate decoder
//!   from [`super::icon_extract::decode_stored_png`], and returns aligned
//!   `SegmentTemplate`s.
//!
//! Local-only invariant: no Valve pixels/assets are embedded or committed by
//! this module; tests use only synthetic gray buffers/PNG bytes. A
//! Python-generated icon cache whose PNGs use compressed deflate is explicitly
//! rejected by the stored-deflate decoder; use a Rust-extracted local cache
//! (`gegenschlag-vision icon-cache-ensure`/`icon-extract`) or supply decoded
//! gray pixels via the loader seam.
//!
//! Mapping rules mirror `killfeed_parity.py::build_segment_rust_request`:
//! templates with `matchInKillfeed == false` are skipped; knife templates get
//! canonical weapon id `knife`; taxonomy fields (`iconClass`, `semanticGroup`,
//! `modifierFlags`, flags and `meaning`) are preserved verbatim.

use std::fmt;
use std::fs;
use std::path::Path;

use sha2::{Digest, Sha256};

use super::icon::{validate_icon_manifest, GrayImage};
use super::icon_extract::{
    decode_stored_png, IconExtractError, IconManifest, IconManifestTemplate,
};
use super::killfeed_segment::SegmentTemplate;

/// Errors from loading cached templates into Stage 2 segmentation templates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TemplateProviderError {
    /// Filesystem error.
    Io(String),
    /// Manifest parse/validation error.
    Manifest(String),
    /// PNG decode error.
    Png(String),
    /// SHA-256 or dimension mismatch against the manifest.
    Integrity(String),
    /// Invalid template metadata for Stage 2.
    Template(String),
}

impl fmt::Display for TemplateProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(m) => write!(f, "template provider io error: {m}"),
            Self::Manifest(m) => write!(f, "template provider manifest error: {m}"),
            Self::Png(m) => write!(f, "template provider PNG error: {m}"),
            Self::Integrity(m) => write!(f, "template provider integrity error: {m}"),
            Self::Template(m) => write!(f, "template provider template error: {m}"),
        }
    }
}

impl std::error::Error for TemplateProviderError {}

impl From<IconExtractError> for TemplateProviderError {
    fn from(e: IconExtractError) -> Self {
        match e {
            IconExtractError::Io(m) => Self::Io(m),
            IconExtractError::Vpk(e) => Self::Manifest(e.to_string()),
            IconExtractError::Svg(m) => Self::Png(m),
            IconExtractError::Invalid(m) => Self::Manifest(m),
        }
    }
}

fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    hex::encode(h.finalize())
}

/// Parse a cache directory's `manifest.json` without decoding any template.
pub fn load_manifest(cache_dir: &Path) -> Result<IconManifest, TemplateProviderError> {
    let manifest_path = cache_dir.join("manifest.json");
    let text = fs::read_to_string(&manifest_path).map_err(|e| {
        TemplateProviderError::Io(format!(
            "failed to read manifest {}: {e}",
            manifest_path.display()
        ))
    })?;
    let manifest: IconManifest = serde_json::from_str(&text)
        .map_err(|e| TemplateProviderError::Manifest(format!("invalid manifest JSON: {e}")))?;
    validate_icon_manifest(&manifest.to_template_manifest())
        .map_err(|e| TemplateProviderError::Manifest(format!("invalid icon manifest: {e}")))?;
    Ok(manifest)
}

/// Map a validated manifest + caller-supplied gray-pixel loader into Stage 2
/// templates. Templates not used for killfeed matching are skipped.
pub fn templates_from_manifest_with_loader<F>(
    manifest: &IconManifest,
    mut load_gray: F,
) -> Result<Vec<SegmentTemplate>, TemplateProviderError>
where
    F: FnMut(&IconManifestTemplate) -> Result<GrayImage, TemplateProviderError>,
{
    let mut out = Vec::new();
    for entry in &manifest.templates {
        if !entry.match_in_killfeed {
            continue;
        }
        let gray = load_gray(entry)?;
        if entry.width > 0 && gray.width != entry.width {
            return Err(TemplateProviderError::Integrity(format!(
                "template {} width {} != manifest {}",
                entry.raw_icon_id, gray.width, entry.width
            )));
        }
        if entry.height > 0 && gray.height != entry.height {
            return Err(TemplateProviderError::Integrity(format!(
                "template {} height {} != manifest {}",
                entry.raw_icon_id, gray.height, entry.height
            )));
        }
        let canonical_weapon_id = if entry.is_knife {
            Some("knife".to_string())
        } else {
            entry.canonical_weapon_id.clone()
        };
        let template = SegmentTemplate {
            raw_icon_id: entry.raw_icon_id.clone(),
            canonical_weapon_id,
            icon_class: entry.icon_class.clone(),
            semantic_group: entry.semantic_group.clone(),
            modifier_flags: entry.modifier_flags.clone(),
            is_knife: entry.is_knife,
            is_weapon: entry.is_weapon,
            is_modifier: entry.is_modifier,
            is_environment: entry.is_environment,
            is_assist_marker: entry.is_assist_marker,
            meaning: entry.meaning.clone(),
            gray,
        };
        template
            .validate()
            .map_err(|e| TemplateProviderError::Template(e.to_string()))?;
        out.push(template);
    }
    Ok(out)
}

/// Load validated Stage 2 templates from a local Rust icon cache directory.
///
/// The manifest schema is validated, each referenced gray template file is
/// read and SHA-256-verified, decoded with the stored-deflate PNG decoder, and
/// dimensions are checked against the manifest before mapping.
pub fn load_cached_segment_templates(
    cache_dir: &Path,
) -> Result<Vec<SegmentTemplate>, TemplateProviderError> {
    let manifest = load_manifest(cache_dir)?;
    templates_from_manifest_with_loader(&manifest, |entry| {
        let path = cache_dir.join(&entry.file);
        let bytes = fs::read(&path).map_err(|e| {
            TemplateProviderError::Io(format!(
                "failed to read gray template {}: {e}",
                path.display()
            ))
        })?;
        let actual = sha256_hex(&bytes);
        if actual != entry.sha256 {
            return Err(TemplateProviderError::Integrity(format!(
                "gray template {} SHA-256 mismatch: {} != {}",
                entry.raw_icon_id, actual, entry.sha256
            )));
        }
        let decoded = decode_stored_png(&bytes)
            .map_err(|e| TemplateProviderError::Png(format!("{}: {e}", entry.raw_icon_id)))?;
        if decoded.rgba {
            return Err(TemplateProviderError::Png(format!(
                "{}: expected grayscale PNG, got RGBA",
                entry.raw_icon_id
            )));
        }
        GrayImage::new(decoded.width, decoded.height, decoded.pixels)
            .map_err(|e| TemplateProviderError::Template(format!("{}: {e}", entry.raw_icon_id)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::vision::icon_extract::{
        encode_png, IconAssetFailure, IconKnifeGrouping, IconShotgunDistinction,
    };
    use crate::core::vision::icon_vpk::GameBuildInfo;
    use std::collections::BTreeMap;

    fn manifest_template(
        id: &str,
        width: u32,
        height: u32,
        file: &str,
        gray: &[u8],
        match_in_killfeed: bool,
    ) -> IconManifestTemplate {
        IconManifestTemplate {
            weapon: id.to_string(),
            raw_icon_id: id.to_string(),
            file: file.to_string(),
            sha256: sha256_hex(gray),
            width,
            height,
            source: "synthetic fixture".to_string(),
            icon_class: if id == "knife_variant" {
                "weapon".to_string()
            } else {
                "weapon".to_string()
            },
            canonical_weapon_id: Some(if id == "knife_variant" {
                "knife_variant".to_string()
            } else {
                "ak47".to_string()
            }),
            semantic_group: Some("rifle".to_string()),
            weapon_family: Some("rifle".to_string()),
            modifier_flags: vec!["headshot".to_string()],
            is_knife: id == "knife_variant",
            is_weapon: true,
            is_modifier: false,
            is_environment: false,
            is_assist_marker: false,
            match_in_killfeed,
            meaning: "synthetic".to_string(),
            economy_class: "weapon".to_string(),
            economy_rule_verified: true,
            economy_reward_amount: None,
            taxonomy_version: "killfeed-icon-taxonomy-v1".to_string(),
            content_height_ratio: 1.0,
            source_vpk_path: "local-only".to_string(),
            source_asset_path: "synthetic".to_string(),
            extraction_method: "synthetic".to_string(),
            rgba_file: "rgba/missing.png".to_string(),
            rgba_sha256: "0".repeat(64),
            alpha_file: "alpha/missing.png".to_string(),
            alpha_sha256: "0".repeat(64),
            scale_variants: Vec::new(),
        }
    }

    fn synthetic_manifest(templates: Vec<IconManifestTemplate>) -> IconManifest {
        IconManifest {
            format: 1,
            game: "cs2-local-build-1".to_string(),
            extractor: "synthetic".to_string(),
            source_vpk_hash: "a".repeat(64),
            source_vpk_path: "local-only".to_string(),
            source_vpk_chunk_count: 1,
            game_build: GameBuildInfo {
                client_version: Some("1".to_string()),
                patch_version: None,
                source_revision: None,
                version_date: None,
                steam_inf_present: true,
            },
            extracted_at_ms: 1,
            license_note: "synthetic local-only test".to_string(),
            normalizer: "synthetic".to_string(),
            canonical_height: 8,
            scale_variant_heights: Vec::new(),
            taxonomy_version: "killfeed-icon-taxonomy-v1".to_string(),
            taxonomy: BTreeMap::new(),
            class_counts: BTreeMap::new(),
            knife_grouping: IconKnifeGrouping {
                canonical_weapon_id: "knife".to_string(),
                raw_ids: vec!["knife_variant".to_string()],
                note: "synthetic".to_string(),
            },
            shotgun_distinction: IconShotgunDistinction {
                raw_ids: Vec::new(),
                note: "synthetic".to_string(),
            },
            templates,
            failures: Vec::<IconAssetFailure>::new(),
            skipped_empty_assets: Vec::new(),
            notes: vec!["synthetic".to_string()],
            cache_key: None,
        }
    }

    #[test]
    fn maps_manifest_taxonomy_and_skips_non_killfeed_templates() {
        let gray = GrayImage::new(4, 2, vec![0, 50, 100, 150, 200, 220, 240, 255]).unwrap();
        let manifest = synthetic_manifest(vec![
            manifest_template("ak47", 4, 2, "gray/ak47.png", &[0; 8], true),
            manifest_template("ui_only", 4, 2, "gray/ui_only.png", &[1; 8], false),
            manifest_template(
                "knife_variant",
                4,
                2,
                "gray/knife_variant.png",
                &[2; 8],
                true,
            ),
        ]);
        let templates = templates_from_manifest_with_loader(&manifest, |entry| {
            if entry.raw_icon_id == "ui_only" {
                panic!("non-killfeed template should not be loaded");
            }
            Ok(gray.clone())
        })
        .unwrap();
        assert_eq!(templates.len(), 2);
        let ak = &templates[0];
        assert_eq!(ak.raw_icon_id, "ak47");
        assert_eq!(ak.canonical_weapon_id.as_deref(), Some("ak47"));
        assert_eq!(ak.semantic_group.as_deref(), Some("rifle"));
        assert_eq!(ak.modifier_flags, vec!["headshot"]);
        assert_eq!(ak.gray, gray);
        let knife = &templates[1];
        assert_eq!(knife.raw_icon_id, "knife_variant");
        assert_eq!(knife.canonical_weapon_id.as_deref(), Some("knife"));
        assert!(knife.is_knife);
    }

    #[test]
    fn loads_synthetic_rust_cache_with_integrity_and_png_checks() {
        let dir = tempfile::tempdir().unwrap();
        let gray_pixels = vec![10u8, 20, 30, 40, 50, 60, 70, 80];
        let png = encode_png(4, 2, false, &gray_pixels);
        fs::create_dir_all(dir.path().join("gray")).unwrap();
        fs::write(dir.path().join("gray/synthetic.png"), &png).unwrap();
        let mut manifest = synthetic_manifest(vec![manifest_template(
            "synthetic",
            4,
            2,
            "gray/synthetic.png",
            &gray_pixels,
            true,
        )]);
        manifest.templates[0].sha256 = sha256_hex(&png);
        fs::write(
            dir.path().join("manifest.json"),
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();
        let templates = load_cached_segment_templates(dir.path()).unwrap();
        assert_eq!(templates.len(), 1);
        assert_eq!(templates[0].raw_icon_id, "synthetic");
        assert_eq!(templates[0].gray.width, 4);
        assert_eq!(templates[0].gray.height, 2);
        assert_eq!(templates[0].gray.pixels, gray_pixels);

        // Tampered pixel bytes fail SHA-256 integrity validation.
        let mut altered = png.clone();
        // Flip a pixel byte inside the stored-deflate block while keeping PNG
        // parseable; hash mismatch is checked before decoding.
        let pos = altered.windows(4).position(|w| w == b"IDAT").expect("IDAT") + 8;
        altered[pos + 12] ^= 0x01;
        fs::write(dir.path().join("gray/synthetic.png"), &altered).unwrap();
        let err = load_cached_segment_templates(dir.path()).unwrap_err();
        assert!(matches!(err, TemplateProviderError::Integrity(_)), "{err}");
    }

    #[test]
    fn rejects_compressed_or_invalid_png_and_manifest_errors() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("gray")).unwrap();
        // Valid PNG header/signature but unsupported zlib header.
        let mut bad_png = encode_png(2, 1, false, &[1, 2]);
        let idat = bad_png.windows(4).position(|w| w == b"IDAT").unwrap();
        bad_png[idat + 4] = 0x78;
        bad_png[idat + 5] = 0x9c;
        let pixels = vec![1u8, 2];
        let manifest = synthetic_manifest(vec![manifest_template(
            "compressed",
            2,
            1,
            "gray/compressed.png",
            &pixels,
            true,
        )]);
        // Recompute the entry hash to bypass integrity and exercise PNG decode.
        let mut manifest = manifest;
        manifest.templates[0].sha256 = sha256_hex(&bad_png);
        fs::write(dir.path().join("gray/compressed.png"), &bad_png).unwrap();
        fs::write(
            dir.path().join("manifest.json"),
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();
        let err = load_cached_segment_templates(dir.path()).unwrap_err();
        assert!(matches!(err, TemplateProviderError::Png(_)), "{err}");

        fs::write(dir.path().join("manifest.json"), "{").unwrap();
        let err = load_cached_segment_templates(dir.path()).unwrap_err();
        assert!(matches!(err, TemplateProviderError::Manifest(_)), "{err}");

        let missing = tempfile::tempdir().unwrap();
        let err = load_cached_segment_templates(missing.path()).unwrap_err();
        assert!(matches!(err, TemplateProviderError::Io(_)), "{err}");
    }
}
