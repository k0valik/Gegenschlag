//! Pure-Rust local CS2 killfeed icon extraction, normalization, manifest and
//! versioned local cache lifecycle (no Python/image-crate/new dependencies).
//!
//! Reads the locally installed CS2 VPK read-only (see [`super::icon_vpk`]),
//! rasterizes `.vsvg_c` DATA SVGs (see [`super::icon_svg`]), tightly crops and
//! normalizes templates to canonical height 64, writes grayscale+alpha+RGBA+
//! scale-variant PNG files (minimal deterministic stored-deflate PNG encoder)
//! and a `killfeed-icon-taxonomy-v1` manifest compatible with the
//! `gegenschlag-vision icon-check` schema.
//!
//! Valve-derived pixels/outputs are LOCAL-ONLY and must never be committed;
//! only extractor code/taxonomy/synthetic test fixtures are committed. The
//! cache key is derived from game build + VPK SHA-256 + extractor/normalizer +
//! taxonomy version and verified before reuse.

use super::icon::{validate_icon_manifest, IconManifestEntry, IconTemplateManifest};
use super::icon_svg::{rasterize_svg, RgbaImage, DEFAULT_SUPERSAMPLE};
use super::icon_vpk::{
    discover_icon_assets, read_game_build, read_vsvg_xml, GameBuildInfo, VpkArchive, VpkError,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Extractor algorithm identifier.
pub const EXTRACTOR_ID: &str = "extract-killfeed-icons-v1";
/// Normalizer identifier.
pub const NORMALIZER_ID: &str = "svg-raster-tightcrop-gray-alpha-v1";
/// Taxonomy version string.
pub const TAXONOMY_VERSION: &str = "killfeed-icon-taxonomy-v1";
/// Cache format version.
pub const CACHE_FORMAT_VERSION: u32 = 1;
/// Canonical normalized template height in pixels.
pub const CANONICAL_HEIGHT: u32 = 64;
/// RGBA scale variant heights.
pub const SCALE_VARIANTS: [u32; 5] = [16, 20, 24, 32, 48];
/// Default supersample factor (matches Python extractor).
pub const SUPERSAMPLE: u32 = DEFAULT_SUPERSAMPLE;
/// License/local-only note written to manifests.
pub const LICENSE_NOTE: &str = "Valve-derived CS2 HUD icon assets extracted from a locally installed CS2 VPK. LOCAL-ONLY / GITIGNORED: do not commit, redistribute, or bundle these derived assets without an explicit licensing policy decision. Regenerate locally from the installed game; only extractor code/taxonomy/synthetic fixtures are committed.";

/// Extraction/cache errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IconExtractError {
    /// Filesystem error.
    Io(String),
    /// VPK/resource parse error.
    Vpk(VpkError),
    /// SVG rasterization error.
    Svg(String),
    /// Manifest/cache validation error.
    Invalid(String),
}

impl fmt::Display for IconExtractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(m) => write!(f, "icon extract io error: {m}"),
            Self::Vpk(e) => write!(f, "{e}"),
            Self::Svg(m) => write!(f, "svg raster error: {m}"),
            Self::Invalid(m) => write!(f, "invalid icon manifest/cache: {m}"),
        }
    }
}

impl std::error::Error for IconExtractError {}

impl From<VpkError> for IconExtractError {
    fn from(e: VpkError) -> Self {
        Self::Vpk(e)
    }
}

impl From<super::icon_svg::SvgRasterError> for IconExtractError {
    fn from(e: super::icon_svg::SvgRasterError) -> Self {
        Self::Svg(e.to_string())
    }
}

fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    hex::encode(h.finalize())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn round6(v: f64) -> f64 {
    (v * 1_000_000.0).round_ties_even() / 1_000_000.0
}

// --- taxonomy ---------------------------------------------------------------

const SHOTGUNS: &[&str] = &["xm1014", "sawedoff", "mag7", "nova"];
const SMGS: &[&str] = &["mp9", "mac10", "mp5sd", "ump45", "p90", "bizon", "mp7"];
const PISTOLS: &[&str] = &[
    "glock",
    "usp_silencer",
    "usp_silencer_off",
    "hkp2000",
    "p2000",
    "fiveseven",
    "tec9",
    "cz75a",
    "deagle",
    "revolver",
    "p250",
    "elite",
    "taser",
];
const RIFLES: &[&str] = &[
    "ak47",
    "m4a1",
    "m4a1_silencer",
    "m4a1_silencer_off",
    "famas",
    "galilar",
    "aug",
    "sg556",
];
const SNIPERS: &[&str] = &["awp", "ssg08", "scar20", "g3sg1"];
const HEAVIES: &[&str] = &["m249", "negev"];
const GRENADES: &[&str] = &[
    "hegrenade",
    "flashbang",
    "smokegrenade",
    "incgrenade",
    "molotov",
    "decoy",
    "firebomb",
    "inferno",
];
const UTILITY: &[&str] = &[
    "c4",
    "planted_c4",
    "defuser",
    "armor",
    "helmet",
    "kevlar",
    "heavy_armor",
    "assaultsuit",
    "assaultsuit_helmet_only",
    "armor_helmet",
    "healthshot",
    "ammobox",
    "ammobox_threepack",
    "grenadepack",
    "grenadepack2",
    "customplayer",
    "pet",
    "flare0",
    "spray0",
    "clothing_hands",
    "disconnect",
    "dronegun",
    "stomp_damage",
    "movelinear",
    "knifegg",
    "melee",
];
const ENVIRONMENT: &[&str] = &["world", "worldent", "trigger_hurt", "prop_exploding_barrel"];

/// One classified icon taxonomy entry (raw visual id + semantic class/flags).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IconTaxonomy {
    /// Raw icon/template id.
    pub raw_icon_id: String,
    /// Source asset path inside the VPK.
    pub source_asset_path: String,
    /// Semantic icon class (`weapon`, `utility`, `modifier`, ...).
    pub icon_class: String,
    /// Canonical weapon class (`knife` for knife variants).
    pub canonical_weapon_id: Option<String>,
    /// Semantic group (`rifle`, `shotgun`, `pistol`, ...).
    pub semantic_group: Option<String>,
    /// Weapon family field.
    pub weapon_family: Option<String>,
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
    /// Assist-marker flag.
    pub is_assist_marker: bool,
    /// Whether this icon is used for killfeed row matching.
    pub match_in_killfeed: bool,
    /// Human-readable meaning.
    pub meaning: String,
    /// Economy class (`knife` or `unassigned`; no reward amounts).
    pub economy_class: String,
    /// Whether economy rule verified (knife grouping only).
    pub economy_rule_verified: bool,
    /// Always null: vision stage never hardcodes reward amounts.
    pub economy_reward_amount: Option<u32>,
    /// Taxonomy version.
    pub taxonomy_version: String,
}

#[derive(Clone)]
struct TaxonomyBase {
    icon_class: &'static str,
    canonical_weapon_id: Option<String>,
    semantic_group: Option<String>,
    weapon_family: Option<String>,
    modifier_flags: Vec<String>,
    is_knife: bool,
    is_weapon: bool,
    is_environment: bool,
    match_in_killfeed: Option<bool>,
    meaning: &'static str,
}

impl TaxonomyBase {
    fn minimal(icon_class: &'static str) -> Self {
        Self {
            icon_class,
            canonical_weapon_id: None,
            semantic_group: None,
            weapon_family: None,
            modifier_flags: Vec::new(),
            is_knife: false,
            is_weapon: false,
            is_environment: false,
            match_in_killfeed: None,
            meaning: "",
        }
    }
}

fn finish_taxonomy(raw_id: &str, source_path: &str, base: TaxonomyBase) -> IconTaxonomy {
    let is_modifier = base.icon_class == "modifier";
    let is_assist_marker = base.icon_class == "assist_marker";
    let match_default = !matches!(base.icon_class, "ui_symbol" | "unknown_equipment");
    IconTaxonomy {
        raw_icon_id: raw_id.to_string(),
        source_asset_path: source_path.to_string(),
        icon_class: base.icon_class.to_string(),
        canonical_weapon_id: base.canonical_weapon_id,
        semantic_group: base.semantic_group,
        weapon_family: base.weapon_family,
        modifier_flags: base.modifier_flags,
        is_knife: base.is_knife,
        is_weapon: base.is_weapon,
        is_modifier,
        is_environment: base.is_environment,
        is_assist_marker,
        match_in_killfeed: base.match_in_killfeed.unwrap_or(match_default),
        meaning: base.meaning.to_string(),
        economy_class: if base.is_knife { "knife" } else { "unassigned" }.to_string(),
        economy_rule_verified: base.is_knife,
        economy_reward_amount: None,
        taxonomy_version: TAXONOMY_VERSION.to_string(),
    }
}

fn deathnotice_base(raw_id: &str) -> Option<TaxonomyBase> {
    let (class, flags, meaning): (&'static str, Vec<&'static str>, &'static str) = match raw_id {
        "icon_headshot" => ("modifier", vec!["headshot"], "headshot kill modifier icon"),
        "penetrate" => (
            "modifier",
            vec!["penetrated", "wallbang"],
            "bullets penetrated an object/wall kill modifier icon",
        ),
        "smoke_kill" => (
            "modifier",
            vec!["through_smoke"],
            "kill through smoke modifier icon",
        ),
        "blind_kill" => (
            "modifier",
            vec!["attacker_blind", "flashed"],
            "killer was blinded/flashed modifier icon",
        ),
        "noscope" => (
            "modifier",
            vec!["no_scope"],
            "no-scope sniper kill modifier icon",
        ),
        "inairkill" => (
            "modifier",
            vec!["in_air", "airborne"],
            "killer was airborne modifier icon",
        ),
        "icon_suicide" => (
            "death_indicator",
            vec!["suicide"],
            "suicide / no-killer death notice indicator",
        ),
        "domination" => ("honor", vec!["domination"], "domination honor callout icon"),
        "revenge" => ("honor", vec!["revenge"], "revenge honor callout icon"),
        "smokegrenade_impact" => (
            "death_indicator",
            vec!["smoke_grenade_impact"],
            "smoke grenade impact death indicator",
        ),
        "flashbang_assist" => (
            "assist_marker",
            vec!["flash_assist"],
            "flashbang assist marker icon (assister evidence, never killer)",
        ),
        _ => return None,
    };
    let mut b = TaxonomyBase::minimal(class);
    b.modifier_flags = flags.into_iter().map(str::to_string).collect();
    b.meaning = meaning;
    Some(b)
}

/// Classify a raw template id + source asset path into taxonomy v1 fields.
pub fn classify_icon(raw_id: &str, source_path: &str) -> IconTaxonomy {
    if let Some(base) = deathnotice_base(raw_id) {
        return finish_taxonomy(raw_id, source_path, base);
    }
    if raw_id == "flashbang_assist" {
        let mut b = TaxonomyBase::minimal("assist_marker");
        b.modifier_flags = vec!["flash_assist".to_string()];
        b.meaning = "flashbang assist marker icon (assister evidence, never killer)";
        return finish_taxonomy(raw_id, source_path, b);
    }
    if raw_id == "ui_plus" || raw_id == "ui_plus2" {
        let mut b = TaxonomyBase::minimal("ui_symbol");
        b.semantic_group = Some("ui_symbol".to_string());
        b.meaning = "generic UI plus SVG reference; NOT the killfeed row '+' text separator";
        b.match_in_killfeed = Some(false);
        return finish_taxonomy(raw_id, source_path, b);
    }
    if raw_id == "hud_honor" {
        let mut b = TaxonomyBase::minimal("ui_symbol");
        b.semantic_group = Some("ui_symbol".to_string());
        b.meaning =
            "generic honor SVG reference; not referenced by huddeathnotice death notice layout";
        b.match_in_killfeed = Some(false);
        return finish_taxonomy(raw_id, source_path, b);
    }
    if ENVIRONMENT.contains(&raw_id) {
        let mut b = TaxonomyBase::minimal("environment");
        b.semantic_group = Some("environment".to_string());
        b.meaning = "environmental/world death source icon";
        b.is_environment = true;
        return finish_taxonomy(raw_id, source_path, b);
    }
    if raw_id.starts_with("knife") || raw_id == "bayonet" {
        let mut b = TaxonomyBase::minimal("weapon");
        b.canonical_weapon_id = Some("knife".to_string());
        b.semantic_group = Some("knife".to_string());
        b.weapon_family = Some("knife".to_string());
        b.is_knife = true;
        b.is_weapon = true;
        b.meaning = "knife kill weapon icon (all knife visual variants share knife semantic class)";
        return finish_taxonomy(raw_id, source_path, b);
    }
    let group = if RIFLES.contains(&raw_id) {
        Some("rifle")
    } else if SNIPERS.contains(&raw_id) {
        Some("sniper")
    } else if PISTOLS.contains(&raw_id) {
        Some("pistol")
    } else if SMGS.contains(&raw_id) {
        Some("smg")
    } else if SHOTGUNS.contains(&raw_id) {
        Some("shotgun")
    } else if HEAVIES.contains(&raw_id) {
        Some("machinegun")
    } else if GRENADES.contains(&raw_id) {
        Some("grenade")
    } else if UTILITY.contains(&raw_id) {
        Some("utility")
    } else {
        None
    };
    if let Some(group) = group {
        let meaning = if group == "utility" {
            "CS2 HUD equipment/utility icon"
        } else {
            match group {
                "rifle" => "CS2 HUD equipment icon (rifle)",
                "sniper" => "CS2 HUD equipment icon (sniper)",
                "pistol" => "CS2 HUD equipment icon (pistol)",
                "smg" => "CS2 HUD equipment icon (smg)",
                "shotgun" => "CS2 HUD equipment icon (shotgun)",
                "machinegun" => "CS2 HUD equipment icon (machinegun)",
                "grenade" => "CS2 HUD equipment icon (grenade)",
                _ => "CS2 HUD equipment icon",
            }
        };
        let mut b = TaxonomyBase::minimal(if group == "utility" {
            "utility"
        } else {
            "weapon"
        });
        b.canonical_weapon_id = if group != "utility" {
            Some(raw_id.to_string())
        } else {
            None
        };
        b.semantic_group = Some(group.to_string());
        b.weapon_family = if matches!(group, "shotgun" | "rifle" | "sniper") {
            Some(raw_id.to_string())
        } else {
            Some(group.to_string())
        };
        b.is_weapon = group != "utility";
        b.meaning = meaning;
        return finish_taxonomy(raw_id, source_path, b);
    }
    let mut b = TaxonomyBase::minimal("unknown_equipment");
    b.semantic_group = Some("unknown".to_string());
    b.meaning = "unclassified equipment icon (preserve raw token)";
    finish_taxonomy(raw_id, source_path, b)
}

// --- minimal PNG encoder (stored deflate; no external crates) ---------------

fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, slot) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        *slot = c;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc = table[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65521;
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for chunk in data.chunks(5552) {
        for &b in chunk {
            s1 += b as u32;
            s2 += s1;
        }
        s1 %= MOD;
        s2 %= MOD;
    }
    (s2 << 16) | s1
}

fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

/// Encode 8-bit gray (`color_type=0`) or RGBA (`color_type=6`) pixels as a
/// valid deterministic PNG using stored (uncompressed) deflate blocks.
pub fn encode_png(width: u32, height: u32, rgba: bool, pixels: &[u8]) -> Vec<u8> {
    let channels = if rgba { 4usize } else { 1usize };
    let row_bytes = width as usize * channels;
    debug_assert_eq!(pixels.len(), row_bytes * height as usize);
    let mut raw = Vec::with_capacity((row_bytes + 1) * height as usize);
    for y in 0..height as usize {
        raw.push(0u8); // filter type None
        let start = y * row_bytes;
        raw.extend_from_slice(&pixels[start..start + row_bytes]);
    }
    // zlib stream: header + stored deflate blocks + Adler-32.
    let mut zstream = Vec::with_capacity(raw.len() + 64);
    zstream.extend_from_slice(&[0x78, 0x01]);
    let mut offset = 0usize;
    if raw.is_empty() {
        zstream.extend_from_slice(&[1, 0, 0, 0xFF, 0xFF]);
    } else {
        while offset < raw.len() {
            let chunk_len = (raw.len() - offset).min(65535);
            let is_final = offset + chunk_len == raw.len();
            zstream.push(if is_final { 1 } else { 0 });
            let len = chunk_len as u16;
            zstream.extend_from_slice(&len.to_le_bytes());
            zstream.extend_from_slice(&(!len).to_le_bytes());
            zstream.extend_from_slice(&raw[offset..offset + chunk_len]);
            offset += chunk_len;
        }
    }
    zstream.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut out = Vec::with_capacity(zstream.len() + 128);
    out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, if rgba { 6 } else { 0 }, 0, 0, 0]);
    push_chunk(&mut out, b"IHDR", &ihdr);
    push_chunk(&mut out, b"IDAT", &zstream);
    push_chunk(&mut out, b"IEND", &[]);
    out
}

/// Decoded 8-bit PNG produced by the stored-deflate encoder (gray or RGBA).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedStoredPng {
    /// Image width.
    pub width: u32,
    /// Image height.
    pub height: u32,
    /// True for RGBA (`colorType=6`), false for grayscale (`colorType=0`).
    pub rgba: bool,
    /// Row-major decoded pixels (`width*height*channels`).
    pub pixels: Vec<u8>,
}

/// Decode a valid 8-bit gray/RGBA PNG using stored (uncompressed) deflate
/// blocks, as emitted by [`encode_png`]. This is intentionally a narrow
/// dependency-free decoder for the local Rust icon cache, not a general PNG
/// decoder: compressed deflate (Pillow output), other color types, nonzero
/// row filters and interlacing are rejected with an explicit error.
pub fn decode_stored_png(png: &[u8]) -> Result<DecodedStoredPng, IconExtractError> {
    const SIG: &[u8; 8] = &[137, 80, 78, 71, 13, 10, 26, 10];
    if png.len() < 8 || &png[..8] != SIG {
        return Err(IconExtractError::Invalid(
            "invalid PNG signature".to_string(),
        ));
    }
    let mut pos = 8usize;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut color = 0u8;
    let mut seen_ihdr = false;
    let mut seen_iend = false;
    let mut idat = Vec::new();
    while pos < png.len() {
        if pos + 12 > png.len() {
            return Err(IconExtractError::Invalid("truncated PNG chunk".to_string()));
        }
        let len = u32::from_be_bytes(png[pos..pos + 4].try_into().unwrap()) as usize;
        if pos + 12 + len > png.len() {
            return Err(IconExtractError::Invalid(
                "truncated PNG chunk data".to_string(),
            ));
        }
        let kind = &png[pos + 4..pos + 8];
        let data = &png[pos + 8..pos + 8 + len];
        let crc = u32::from_be_bytes(png[pos + 8 + len..pos + 12 + len].try_into().unwrap());
        let mut check = Vec::with_capacity(4 + len);
        check.extend_from_slice(kind);
        check.extend_from_slice(data);
        if crc != crc32(&check) {
            return Err(IconExtractError::Invalid(
                "PNG chunk CRC mismatch".to_string(),
            ));
        }
        match kind {
            b"IHDR" => {
                if len != 13 || seen_ihdr {
                    return Err(IconExtractError::Invalid("invalid PNG IHDR".to_string()));
                }
                seen_ihdr = true;
                width = u32::from_be_bytes(data[0..4].try_into().unwrap());
                height = u32::from_be_bytes(data[4..8].try_into().unwrap());
                let depth = data[8];
                color = data[9];
                let compression = data[10];
                let filter = data[11];
                let interlace = data[12];
                if width == 0 || height == 0 {
                    return Err(IconExtractError::Invalid("zero PNG dimensions".to_string()));
                }
                if depth != 8
                    || !(color == 0 || color == 6)
                    || compression != 0
                    || filter != 0
                    || interlace != 0
                {
                    return Err(IconExtractError::Invalid(format!(
                        "unsupported PNG format (depth={depth}, color={color}, interlace={interlace})"
                    )));
                }
            }
            b"IDAT" => idat.extend_from_slice(data),
            b"IEND" => {
                seen_iend = true;
                break;
            }
            _ => {}
        }
        pos += 12 + len;
    }
    if !seen_ihdr || !seen_iend || idat.len() < 6 {
        return Err(IconExtractError::Invalid(
            "PNG missing IHDR/IDAT/IEND".to_string(),
        ));
    }
    if idat[0] != 0x78 || idat[1] != 0x01 {
        return Err(IconExtractError::Invalid(
            "unsupported zlib header (stored 0x78 0x01 expected)".to_string(),
        ));
    }
    let mut raw = Vec::new();
    let mut p = 2usize;
    let mut final_block = false;
    while !final_block {
        if p + 5 > idat.len() {
            return Err(IconExtractError::Invalid(
                "truncated deflate block".to_string(),
            ));
        }
        let hdr = idat[p];
        let btype = (hdr >> 1) & 0x03;
        if btype != 0 {
            return Err(IconExtractError::Invalid(format!(
                "unsupported deflate block type {btype} (stored only)"
            )));
        }
        let len = u16::from_le_bytes([idat[p + 1], idat[p + 2]]) as usize;
        let nlen = u16::from_le_bytes([idat[p + 3], idat[p + 4]]);
        if nlen != !(len as u16) {
            return Err(IconExtractError::Invalid(
                "invalid stored deflate length".to_string(),
            ));
        }
        p += 5;
        if p + len > idat.len() {
            return Err(IconExtractError::Invalid(
                "truncated stored deflate data".to_string(),
            ));
        }
        raw.extend_from_slice(&idat[p..p + len]);
        p += len;
        final_block = hdr & 1 == 1;
    }
    if p + 4 > idat.len() {
        return Err(IconExtractError::Invalid(
            "missing zlib adler32".to_string(),
        ));
    }
    let expected_adler = u32::from_be_bytes(idat[p..p + 4].try_into().unwrap());
    if adler32(&raw) != expected_adler {
        return Err(IconExtractError::Invalid(
            "PNG zlib adler32 mismatch".to_string(),
        ));
    }
    let channels = if color == 6 { 4usize } else { 1usize };
    let row_bytes = width as usize * channels;
    let expected_raw = height as usize * (row_bytes + 1);
    if raw.len() != expected_raw {
        return Err(IconExtractError::Invalid(format!(
            "PNG raw size {} != expected {expected_raw}",
            raw.len()
        )));
    }
    let mut pixels = Vec::with_capacity(row_bytes * height as usize);
    for y in 0..height as usize {
        let base = y * (row_bytes + 1);
        if raw[base] != 0 {
            return Err(IconExtractError::Invalid(format!(
                "unsupported PNG row filter {}",
                raw[base]
            )));
        }
        pixels.extend_from_slice(&raw[base + 1..base + 1 + row_bytes]);
    }
    Ok(DecodedStoredPng {
        width,
        height,
        rgba: color == 6,
        pixels,
    })
}

// --- manifest/cache structs ---------------------------------------------------

/// One RGBA scale variant file record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IconScaleVariant {
    /// Target height in pixels.
    pub height: u32,
    /// Target width in pixels.
    pub width: u32,
    /// Relative file path under the cache/output directory.
    pub file: String,
    /// SHA-256 of the PNG file bytes.
    pub sha256: String,
}

/// One manifest template entry.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IconManifestTemplate {
    /// Raw template id (Rust manifest compatibility alias).
    pub weapon: String,
    /// Raw icon id.
    pub raw_icon_id: String,
    /// Grayscale template PNG path (relative).
    pub file: String,
    /// SHA-256 of the grayscale PNG file.
    pub sha256: String,
    /// Template width in pixels.
    pub width: u32,
    /// Template height in pixels (canonical 64).
    pub height: u32,
    /// Human-readable source note.
    pub source: String,
    /// Semantic icon class.
    pub icon_class: String,
    /// Canonical weapon id.
    pub canonical_weapon_id: Option<String>,
    /// Semantic group.
    pub semantic_group: Option<String>,
    /// Weapon family.
    pub weapon_family: Option<String>,
    /// Modifier flags.
    pub modifier_flags: Vec<String>,
    /// Knife flag.
    pub is_knife: bool,
    /// Weapon flag.
    pub is_weapon: bool,
    /// Modifier flag.
    pub is_modifier: bool,
    /// Environment flag.
    pub is_environment: bool,
    /// Assist marker flag.
    pub is_assist_marker: bool,
    /// Whether used for killfeed matching.
    pub match_in_killfeed: bool,
    /// Meaning.
    pub meaning: String,
    /// Economy class.
    pub economy_class: String,
    /// Economy rule verified flag.
    pub economy_rule_verified: bool,
    /// Always null.
    pub economy_reward_amount: Option<u32>,
    /// Taxonomy version.
    pub taxonomy_version: String,
    /// Pre-normalization tight content height ratio.
    pub content_height_ratio: f64,
    /// Local VPK directory path (provenance; never committed output).
    pub source_vpk_path: String,
    /// Source asset path inside VPK.
    pub source_asset_path: String,
    /// Extraction method string.
    pub extraction_method: String,
    /// RGBA preview file.
    pub rgba_file: String,
    /// SHA-256 of RGBA preview PNG.
    pub rgba_sha256: String,
    /// Alpha mask PNG file.
    pub alpha_file: String,
    /// SHA-256 of alpha mask PNG.
    pub alpha_sha256: String,
    /// Scale variants.
    pub scale_variants: Vec<IconScaleVariant>,
}

/// Manifest taxonomy entry (taxonomy + pixel hashes/dimensions).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IconTaxonomyManifestEntry {
    /// Raw icon id.
    pub raw_icon_id: String,
    /// Source asset path.
    pub source_asset_path: String,
    /// Icon class.
    pub icon_class: String,
    /// Canonical weapon id.
    pub canonical_weapon_id: Option<String>,
    /// Semantic group.
    pub semantic_group: Option<String>,
    /// Weapon family.
    pub weapon_family: Option<String>,
    /// Modifier flags.
    pub modifier_flags: Vec<String>,
    /// Knife flag.
    pub is_knife: bool,
    /// Weapon flag.
    pub is_weapon: bool,
    /// Modifier flag.
    pub is_modifier: bool,
    /// Environment flag.
    pub is_environment: bool,
    /// Assist-marker flag.
    pub is_assist_marker: bool,
    /// Match-in-killfeed flag.
    pub match_in_killfeed: bool,
    /// Meaning.
    pub meaning: String,
    /// Economy class.
    pub economy_class: String,
    /// Economy rule verified.
    pub economy_rule_verified: bool,
    /// Always null.
    pub economy_reward_amount: Option<u32>,
    /// Taxonomy version.
    pub taxonomy_version: String,
    /// SHA-256 of grayscale PNG.
    pub sha256_gray: String,
    /// SHA-256 of RGBA PNG.
    pub sha256_rgba: String,
    /// Template width.
    pub width: u32,
    /// Template height.
    pub height: u32,
}

impl IconTaxonomyManifestEntry {
    fn from_taxonomy(
        tax: &IconTaxonomy,
        sha256_gray: String,
        sha256_rgba: String,
        width: u32,
        height: u32,
    ) -> Self {
        Self {
            raw_icon_id: tax.raw_icon_id.clone(),
            source_asset_path: tax.source_asset_path.clone(),
            icon_class: tax.icon_class.clone(),
            canonical_weapon_id: tax.canonical_weapon_id.clone(),
            semantic_group: tax.semantic_group.clone(),
            weapon_family: tax.weapon_family.clone(),
            modifier_flags: tax.modifier_flags.clone(),
            is_knife: tax.is_knife,
            is_weapon: tax.is_weapon,
            is_modifier: tax.is_modifier,
            is_environment: tax.is_environment,
            is_assist_marker: tax.is_assist_marker,
            match_in_killfeed: tax.match_in_killfeed,
            meaning: tax.meaning.clone(),
            economy_class: tax.economy_class.clone(),
            economy_rule_verified: tax.economy_rule_verified,
            economy_reward_amount: tax.economy_reward_amount,
            taxonomy_version: tax.taxonomy_version.clone(),
            sha256_gray,
            sha256_rgba,
            width,
            height,
        }
    }
}

/// Per-asset failure record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IconAssetFailure {
    /// Raw icon id.
    pub raw_icon_id: String,
    /// Source asset path.
    pub source_asset_path: String,
    /// Error string.
    pub error: String,
}

/// Skipped empty SVG placeholder record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IconSkippedAsset {
    /// Raw icon id.
    pub raw_icon_id: String,
    /// Source asset path.
    pub source_asset_path: String,
    /// Reason string.
    pub reason: String,
}

/// Knife grouping summary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IconKnifeGrouping {
    /// Canonical class id.
    pub canonical_weapon_id: String,
    /// Raw knife variant ids.
    pub raw_ids: Vec<String>,
    /// Note string.
    pub note: String,
}

/// Shotgun distinction summary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IconShotgunDistinction {
    /// Raw shotgun ids.
    pub raw_ids: Vec<String>,
    /// Note string.
    pub note: String,
}

/// Versioned cache key for local icon template cache directories.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IconCacheKey {
    /// Cache format version.
    pub cache_format: u32,
    /// Game build label (`cs2-local-build-<ClientVersion>`).
    pub game_build: String,
    /// SHA-256 of `pak01_dir.vpk`.
    pub source_vpk_hash: String,
    /// Extractor id (`EXTRACTOR_ID+NORMALIZER_ID`).
    pub extractor: String,
    /// Normalizer id.
    pub normalizer: String,
    /// Taxonomy version.
    pub taxonomy_version: String,
    /// Canonical template height.
    pub canonical_height: u32,
}

impl IconCacheKey {
    /// Construct from an opened VPK archive and parsed game build metadata.
    pub fn from_archive_build(vpk: &VpkArchive, build: &GameBuildInfo) -> Self {
        let client = build.client_version.as_deref().unwrap_or("unknown");
        Self {
            cache_format: CACHE_FORMAT_VERSION,
            game_build: format!("cs2-local-build-{client}"),
            source_vpk_hash: vpk.dir_sha256.clone(),
            extractor: format!("{EXTRACTOR_ID}+{NORMALIZER_ID}"),
            normalizer: NORMALIZER_ID.to_string(),
            taxonomy_version: TAXONOMY_VERSION.to_string(),
            canonical_height: CANONICAL_HEIGHT,
        }
    }

    /// Compute the cache key for an installed game directory.
    pub fn for_game_dir(game_dir: &Path) -> Result<Self, IconExtractError> {
        let vpk = VpkArchive::open(game_dir)?;
        let build = read_game_build(game_dir);
        Ok(Self::from_archive_build(&vpk, &build))
    }

    /// Deterministic digest over all key fields.
    pub fn digest(&self) -> String {
        let bytes = serde_json::to_vec(self).unwrap_or_default();
        sha256_hex(&bytes)
    }

    /// Safe cache directory name under a cache root.
    pub fn directory_name(&self) -> String {
        let sanitized: String = self
            .game_build
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        format!("killfeed-icons-{}-{}", sanitized, &self.digest()[..16])
    }

    /// Whether a manifest was produced for this key (also accepts older
    /// Python-generated manifests without an explicit `cacheKey` field when
    /// provenance/core fields match).
    pub fn manifest_matches(&self, manifest: &IconManifest) -> bool {
        if let Some(k) = &manifest.cache_key {
            return k == self;
        }
        manifest.game == self.game_build
            && manifest.source_vpk_hash == self.source_vpk_hash
            && manifest.extractor == self.extractor
            && manifest.normalizer == self.normalizer
            && manifest.taxonomy_version == self.taxonomy_version
            && manifest.canonical_height == self.canonical_height
    }
}

/// Full icon extraction/cache manifest.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IconManifest {
    /// Manifest format tag.
    pub format: u32,
    /// Game/build label.
    pub game: String,
    /// Extractor id + normalizer id.
    pub extractor: String,
    /// SHA-256 of source `pak01_dir.vpk`.
    pub source_vpk_hash: String,
    /// Local path of source VPK (provenance).
    pub source_vpk_path: String,
    /// Number of `pak01_NNN.vpk` chunk files present.
    pub source_vpk_chunk_count: usize,
    /// Parsed game build metadata.
    pub game_build: GameBuildInfo,
    /// Extraction timestamp (epoch ms).
    pub extracted_at_ms: u64,
    /// Local-only license note.
    pub license_note: String,
    /// Normalizer id.
    pub normalizer: String,
    /// Canonical height.
    pub canonical_height: u32,
    /// Scale variant heights.
    pub scale_variant_heights: Vec<u32>,
    /// Taxonomy version.
    pub taxonomy_version: String,
    /// Taxonomy entries keyed by raw id.
    pub taxonomy: BTreeMap<String, IconTaxonomyManifestEntry>,
    /// Counts by icon class.
    pub class_counts: BTreeMap<String, usize>,
    /// Knife grouping metadata.
    pub knife_grouping: IconKnifeGrouping,
    /// Shotgun distinction metadata.
    pub shotgun_distinction: IconShotgunDistinction,
    /// Extracted templates.
    pub templates: Vec<IconManifestTemplate>,
    /// Per-asset failures.
    pub failures: Vec<IconAssetFailure>,
    /// Skipped empty SVG placeholders.
    pub skipped_empty_assets: Vec<IconSkippedAsset>,
    /// Manifest notes.
    pub notes: Vec<String>,
    /// Optional cache key (Rust cache lifecycle; ignored by `icon-check`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_key: Option<IconCacheKey>,
}

impl IconManifest {
    /// Project into the generic `icon-check` manifest schema for validation.
    pub fn to_template_manifest(&self) -> IconTemplateManifest {
        IconTemplateManifest {
            format: self.format,
            game: self.game.clone(),
            extractor: self.extractor.clone(),
            source_vpk_hash: Some(self.source_vpk_hash.clone()),
            extracted_at_ms: Some(self.extracted_at_ms),
            license_note: self.license_note.clone(),
            templates: self
                .templates
                .iter()
                .map(|t| IconManifestEntry {
                    weapon: t.weapon.clone(),
                    file: t.file.clone(),
                    sha256: t.sha256.clone(),
                    width: t.width,
                    height: t.height,
                    source: Some(t.source.clone()),
                })
                .collect(),
            notes: self.notes.clone(),
        }
    }
}

struct SavedFiles {
    rgba_file: String,
    rgba_sha256: String,
    gray_file: String,
    gray_sha256: String,
    alpha_file: String,
    alpha_sha256: String,
    scale_variants: Vec<IconScaleVariant>,
}

fn save_template_variants(
    icon_id: &str,
    rgba: &RgbaImage,
    out_dir: &Path,
) -> Result<SavedFiles, IconExtractError> {
    for sub in ["rgba", "gray", "alpha", "scales"] {
        fs::create_dir_all(out_dir.join(sub)).map_err(|e| IconExtractError::Io(e.to_string()))?;
    }
    let rgba_bytes = encode_png(rgba.width, rgba.height, true, rgba.as_rgba_bytes());
    let rgba_file = format!("rgba/{icon_id}.png");
    fs::write(out_dir.join(&rgba_file), &rgba_bytes)
        .map_err(|e| IconExtractError::Io(e.to_string()))?;
    let rgba_sha256 = sha256_hex(&rgba_bytes);

    let gray = rgba.gray_on_black();
    let gray_bytes = encode_png(rgba.width, rgba.height, false, &gray);
    let gray_file = format!("gray/{icon_id}.png");
    fs::write(out_dir.join(&gray_file), &gray_bytes)
        .map_err(|e| IconExtractError::Io(e.to_string()))?;
    let gray_sha256 = sha256_hex(&gray_bytes);

    let alpha = rgba.alpha_bytes();
    let alpha_bytes = encode_png(rgba.width, rgba.height, false, &alpha);
    let alpha_file = format!("alpha/{icon_id}.png");
    fs::write(out_dir.join(&alpha_file), &alpha_bytes)
        .map_err(|e| IconExtractError::Io(e.to_string()))?;
    let alpha_sha256 = sha256_hex(&alpha_bytes);

    let mut variants = Vec::new();
    for h in SCALE_VARIANTS {
        let w = ((rgba.width as f64 * h as f64) / rgba.height as f64)
            .round_ties_even()
            .max(1.0) as u32;
        let scaled = rgba.resize_lanczos(w, h)?;
        let png = encode_png(w, h, true, scaled.as_rgba_bytes());
        let rel = format!("scales/{icon_id}_h{h}.png");
        fs::write(out_dir.join(&rel), &png).map_err(|e| IconExtractError::Io(e.to_string()))?;
        variants.push(IconScaleVariant {
            height: h,
            width: w,
            file: rel,
            sha256: sha256_hex(&png),
        });
    }
    Ok(SavedFiles {
        rgba_file,
        rgba_sha256,
        gray_file,
        gray_sha256,
        alpha_file,
        alpha_sha256,
        scale_variants: variants,
    })
}

fn count_vpk_chunks(csgo_dir: &Path) -> usize {
    let Ok(read_dir) = fs::read_dir(csgo_dir) else {
        return 0;
    };
    read_dir
        .filter_map(|e| e.ok())
        .filter(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(rest) = name.strip_prefix("pak01_") else {
                return false;
            };
            let Some(mid) = rest.strip_suffix(".vpk") else {
                return false;
            };
            mid.len() == 3 && mid.chars().all(|c| c.is_ascii_digit())
        })
        .count()
}

fn extract_all_from_archive(
    vpk: &VpkArchive,
    build: &GameBuildInfo,
    output: &Path,
    max_icons: Option<usize>,
) -> Result<IconManifest, IconExtractError> {
    let mut assets = discover_icon_assets(vpk);
    if let Some(limit) = max_icons {
        if limit > 0 && limit < assets.len() {
            assets.truncate(limit);
        }
    }
    fs::create_dir_all(output).map_err(|e| IconExtractError::Io(e.to_string()))?;
    let mut templates: Vec<IconManifestTemplate> = Vec::new();
    let mut taxonomy: BTreeMap<String, IconTaxonomyManifestEntry> = BTreeMap::new();
    let mut class_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut failures: Vec<IconAssetFailure> = Vec::new();
    let mut empty_assets: Vec<IconSkippedAsset> = Vec::new();
    let source_vpk_path = vpk.dir_vpk.to_string_lossy().to_string();
    for (icon_id, source_path) in assets {
        let result = (|| -> Result<Option<IconManifestTemplate>, IconExtractError> {
            let raw = vpk.read(&source_path)?;
            let xml = read_vsvg_xml(&raw)?;
            if !xml.contains("<path") && !xml.contains("<rect") && !xml.contains("<polygon") {
                empty_assets.push(IconSkippedAsset {
                    raw_icon_id: icon_id.clone(),
                    source_asset_path: source_path.clone(),
                    reason: "empty_svg_placeholder".to_string(),
                });
                return Ok(None);
            }
            let mut rgba = rasterize_svg(&xml, CANONICAL_HEIGHT, SUPERSAMPLE)?;
            let content_height_ratio = rgba.height as f64 / CANONICAL_HEIGHT as f64;
            if rgba.height != CANONICAL_HEIGHT {
                let norm_w = ((rgba.width as f64 * CANONICAL_HEIGHT as f64) / rgba.height as f64)
                    .round_ties_even()
                    .max(1.0) as u32;
                rgba = rgba.resize_lanczos(norm_w, CANONICAL_HEIGHT)?;
            }
            let files = save_template_variants(&icon_id, &rgba, output)?;
            let tax = classify_icon(&icon_id, &source_path);
            let entry = IconManifestTemplate {
                weapon: icon_id.clone(),
                raw_icon_id: icon_id.clone(),
                file: files.gray_file.clone(),
                sha256: files.gray_sha256.clone(),
                width: rgba.width,
                height: rgba.height,
                source: format!("{source_path} (vsvg_c DATA SVG; {NORMALIZER_ID})"),
                icon_class: tax.icon_class.clone(),
                canonical_weapon_id: tax.canonical_weapon_id.clone(),
                semantic_group: tax.semantic_group.clone(),
                weapon_family: tax.weapon_family.clone(),
                modifier_flags: tax.modifier_flags.clone(),
                is_knife: tax.is_knife,
                is_weapon: tax.is_weapon,
                is_modifier: tax.is_modifier,
                is_environment: tax.is_environment,
                is_assist_marker: tax.is_assist_marker,
                match_in_killfeed: tax.match_in_killfeed,
                meaning: tax.meaning.clone(),
                economy_class: tax.economy_class.clone(),
                economy_rule_verified: tax.economy_rule_verified,
                economy_reward_amount: tax.economy_reward_amount,
                taxonomy_version: tax.taxonomy_version.clone(),
                content_height_ratio: round6(content_height_ratio),
                source_vpk_path: source_vpk_path.clone(),
                source_asset_path: source_path.clone(),
                extraction_method: format!("vpk-dir+resource-DATA-svg-xml+{NORMALIZER_ID}"),
                rgba_file: files.rgba_file.clone(),
                rgba_sha256: files.rgba_sha256.clone(),
                alpha_file: files.alpha_file.clone(),
                alpha_sha256: files.alpha_sha256.clone(),
                scale_variants: files.scale_variants.clone(),
            };
            let tax_entry = IconTaxonomyManifestEntry::from_taxonomy(
                &tax,
                files.gray_sha256.clone(),
                files.rgba_sha256.clone(),
                rgba.width,
                rgba.height,
            );
            taxonomy.insert(icon_id.clone(), tax_entry);
            *class_counts.entry(tax.icon_class.clone()).or_insert(0) += 1;
            Ok(Some(entry))
        })();
        match result {
            Ok(Some(entry)) => templates.push(entry),
            Ok(None) => {}
            Err(err) => failures.push(IconAssetFailure {
                raw_icon_id: icon_id,
                source_asset_path: source_path,
                error: err.to_string(),
            }),
        }
    }
    let key = IconCacheKey::from_archive_build(vpk, build);
    let client = build.client_version.as_deref().unwrap_or("unknown");
    let manifest = IconManifest {
        format: 1,
        game: format!("cs2-local-build-{client}"),
        extractor: format!("{EXTRACTOR_ID}+{NORMALIZER_ID}"),
        source_vpk_hash: vpk.dir_sha256.clone(),
        source_vpk_path: source_vpk_path.clone(),
        source_vpk_chunk_count: count_vpk_chunks(&vpk.csgo_dir),
        game_build: build.clone(),
        extracted_at_ms: now_ms(),
        license_note: LICENSE_NOTE.to_string(),
        normalizer: NORMALIZER_ID.to_string(),
        canonical_height: CANONICAL_HEIGHT,
        scale_variant_heights: SCALE_VARIANTS.to_vec(),
        taxonomy_version: TAXONOMY_VERSION.to_string(),
        taxonomy,
        class_counts,
        knife_grouping: IconKnifeGrouping {
            canonical_weapon_id: "knife".to_string(),
            raw_ids: {
                let mut ids: Vec<String> = templates
                    .iter()
                    .filter(|t| t.is_knife)
                    .map(|t| t.raw_icon_id.clone())
                    .collect();
                ids.sort();
                ids
            },
            note: "All knife visual variants map to canonical 'knife' class; raw variant preserved, variant ambiguity is not a weapon conflict.".to_string(),
        },
        shotgun_distinction: IconShotgunDistinction {
            raw_ids: {
                let mut ids: Vec<String> = templates
                    .iter()
                    .filter(|t| t.semantic_group.as_deref() == Some("shotgun"))
                    .map(|t| t.raw_icon_id.clone())
                    .collect();
                ids.sort();
                ids
            },
            note: "Shotguns are kept as distinct raw weapon ids (no blind collapse); economy grouping lives outside the matcher/taxonomy-v1.".to_string(),
        },
        templates,
        failures,
        skipped_empty_assets: empty_assets,
        notes: vec![
            "Manifest is a superset of `gegenschlag-vision icon-check` schema; `weapon` carries rawIconId.".to_string(),
            "No dedicated '+' assist SVG is referenced by huddeathnotice.vxml; the row '+' separator is a font glyph, handled as a separate assist_marker role token by killfeed_segment.py.".to_string(),
            "flashbang_assist.vsvg_c exists in equipment/deathnotice refs and is classified as assist_marker, never a weapon/killer.".to_string(),
            "Compiled .vsvg_c DATA blocks contain raw SVG XML after a 6-byte header; no VRF/Source2Viewer/dotnet is required for this asset class.".to_string(),
        ],
        cache_key: Some(key),
    };
    // Validate generic manifest semantics before writing.
    let generic = manifest.to_template_manifest();
    validate_icon_manifest(&generic).map_err(|e| IconExtractError::Invalid(e.to_string()))?;
    let manifest_path = output.join("manifest.json");
    let mut json = serde_json::to_string_pretty(&manifest)
        .map_err(|e| IconExtractError::Invalid(e.to_string()))?;
    json.push('\n');
    fs::write(&manifest_path, json).map_err(|e| IconExtractError::Io(e.to_string()))?;
    Ok(manifest)
}

/// Extract all local killfeed icons from an installed CS2 `game` directory to
/// `output` (matching the Python extractor's direct-output CLI behavior).
pub fn extract_all(
    game_dir: &Path,
    output: &Path,
    max_icons: Option<usize>,
) -> Result<IconManifest, IconExtractError> {
    let vpk = VpkArchive::open(game_dir)?;
    let build = read_game_build(game_dir);
    extract_all_from_archive(&vpk, &build, output, max_icons)
}

fn sha256_file(path: &Path) -> Result<String, IconExtractError> {
    let data = fs::read(path).map_err(|e| IconExtractError::Io(e.to_string()))?;
    Ok(sha256_hex(&data))
}

/// Verify a cache directory's manifest key and all referenced template files.
pub fn verify_cache_dir(
    cache_dir: &Path,
    expected_key: &IconCacheKey,
) -> Result<IconManifest, IconExtractError> {
    let manifest_path = cache_dir.join("manifest.json");
    let text = fs::read_to_string(&manifest_path).map_err(|e| {
        IconExtractError::Invalid(format!("cache manifest missing/unreadable: {e}"))
    })?;
    let manifest: IconManifest = serde_json::from_str(&text)
        .map_err(|e| IconExtractError::Invalid(format!("invalid cache manifest JSON: {e}")))?;
    if !expected_key.manifest_matches(&manifest) {
        return Err(IconExtractError::Invalid(
            "cache manifest does not match expected build/VPK/extractor/taxonomy key".to_string(),
        ));
    }
    validate_icon_manifest(&manifest.to_template_manifest())
        .map_err(|e| IconExtractError::Invalid(e.to_string()))?;
    for t in &manifest.templates {
        let gray_path = cache_dir.join(&t.file);
        if sha256_file(&gray_path)? != t.sha256 {
            return Err(IconExtractError::Invalid(format!(
                "gray template hash mismatch: {}",
                t.file
            )));
        }
        for (label, rel, expected) in [
            ("rgba", &t.rgba_file, &t.rgba_sha256),
            ("alpha", &t.alpha_file, &t.alpha_sha256),
        ] {
            if sha256_file(&cache_dir.join(rel))? != *expected {
                return Err(IconExtractError::Invalid(format!(
                    "{label} template hash mismatch: {rel}"
                )));
            }
        }
        for v in &t.scale_variants {
            if sha256_file(&cache_dir.join(&v.file))? != v.sha256 {
                return Err(IconExtractError::Invalid(format!(
                    "scale template hash mismatch: {}",
                    v.file
                )));
            }
        }
    }
    Ok(manifest)
}

/// Result of ensuring a versioned local icon cache directory.
#[derive(Clone, Debug, PartialEq)]
pub struct CacheOutcome {
    /// Directory containing `manifest.json` + template PNGs.
    pub cache_dir: PathBuf,
    /// Cache key used.
    pub key: IconCacheKey,
    /// True when an existing valid cache directory was reused.
    pub reused: bool,
    /// Parsed/current manifest.
    pub manifest: IconManifest,
}

/// Ensure a local versioned icon cache under `cache_root` keyed by game
/// build/VPK hash/extractor/taxonomy version. Reuses a valid cache; otherwise
/// extracts into a staging dir and atomically swaps it into place.
pub fn ensure_icon_cache(
    game_dir: &Path,
    cache_root: &Path,
    force: bool,
) -> Result<CacheOutcome, IconExtractError> {
    let vpk = VpkArchive::open(game_dir)?;
    let build = read_game_build(game_dir);
    let key = IconCacheKey::from_archive_build(&vpk, &build);
    let cache_dir = cache_root.join(key.directory_name());
    if !force {
        if let Ok(manifest) = verify_cache_dir(&cache_dir, &key) {
            return Ok(CacheOutcome {
                cache_dir,
                key,
                reused: true,
                manifest,
            });
        }
    }
    fs::create_dir_all(cache_root).map_err(|e| IconExtractError::Io(e.to_string()))?;
    let staging = cache_root.join(format!(
        ".{}.tmp-{}-{}",
        key.directory_name(),
        std::process::id(),
        now_ms()
    ));
    if staging.exists() {
        fs::remove_dir_all(&staging).map_err(|e| IconExtractError::Io(e.to_string()))?;
    }
    fs::create_dir_all(&staging).map_err(|e| IconExtractError::Io(e.to_string()))?;
    let manifest_result = extract_all_from_archive(&vpk, &build, &staging, None);
    let manifest = match manifest_result {
        Ok(m) => m,
        Err(err) => {
            let _ = fs::remove_dir_all(&staging);
            return Err(err);
        }
    };
    if let Err(err) = verify_cache_dir(&staging, &key) {
        let _ = fs::remove_dir_all(&staging);
        return Err(err);
    }
    if cache_dir.exists() {
        fs::remove_dir_all(&cache_dir).map_err(|e| IconExtractError::Io(e.to_string()))?;
    }
    fs::rename(&staging, &cache_dir).map_err(|e| IconExtractError::Io(e.to_string()))?;
    Ok(CacheOutcome {
        cache_dir,
        key,
        reused: false,
        manifest,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::vision::icon_vpk::VPK_SIGNATURE;
    use std::io::Write;

    fn cstr(out: &mut Vec<u8>, s: &str) {
        out.extend_from_slice(s.as_bytes());
        out.push(0);
    }

    fn build_vsvg_resource(xml_body: &str) -> Vec<u8> {
        let mut xml = b"<?xml version=\"1.0\"?>".to_vec();
        xml.extend_from_slice(xml_body.as_bytes());
        let mut data = vec![0x11, 0x22, 0x33, 0x44, 0x00, 0x00];
        data.extend_from_slice(&xml);
        let head_len = 16 + 12;
        let rel = (head_len - 20) as u32;
        let mut resource = Vec::new();
        resource.extend_from_slice(&((head_len + data.len()) as u32).to_le_bytes());
        resource.extend_from_slice(&12u16.to_le_bytes());
        resource.extend_from_slice(&2u16.to_le_bytes());
        resource.extend_from_slice(&8u32.to_le_bytes());
        resource.extend_from_slice(&1u32.to_le_bytes());
        resource.extend_from_slice(b"DATA");
        resource.extend_from_slice(&rel.to_le_bytes());
        resource.extend_from_slice(&(data.len() as u32).to_le_bytes());
        resource.extend_from_slice(&data);
        resource
    }

    fn write_synthetic_game(
        root: &Path,
        files: &[(&str, Vec<u8>)],
        client_version: &str,
    ) -> Vec<u8> {
        let game = root.join("game");
        let csgo = game.join("csgo");
        fs::create_dir_all(&csgo).unwrap();
        let mut tree = Vec::new();
        cstr(&mut tree, "vsvg_c");
        let mut chunk = Vec::new();
        let mut by_path: BTreeMap<&str, Vec<(&str, Vec<u8>, u32, u32)>> = BTreeMap::new();
        for (full, data) in files {
            let (path, base) = full.rsplit_once('/').unwrap();
            let name = base.strip_suffix(".vsvg_c").unwrap();
            let offset = chunk.len() as u32;
            let len = data.len() as u32;
            chunk.extend_from_slice(data);
            by_path
                .entry(path)
                .or_default()
                .push((name, data.clone(), offset, len));
        }
        for (path, entries) in &by_path {
            cstr(&mut tree, path);
            for (name, data, offset, len) in entries {
                cstr(&mut tree, name);
                tree.extend_from_slice(&0u32.to_le_bytes());
                tree.extend_from_slice(&0u16.to_le_bytes());
                tree.extend_from_slice(&0u16.to_le_bytes());
                tree.extend_from_slice(&offset.to_le_bytes());
                tree.extend_from_slice(&len.to_le_bytes());
                tree.extend_from_slice(&0xFFFFu16.to_le_bytes());
                let _ = data;
            }
            cstr(&mut tree, "");
        }
        tree.push(0);
        let mut dir = Vec::new();
        dir.extend_from_slice(&VPK_SIGNATURE.to_le_bytes());
        dir.extend_from_slice(&2u32.to_le_bytes());
        dir.extend_from_slice(&(tree.len() as u32).to_le_bytes());
        dir.extend_from_slice(&[0u8; 16]);
        dir.extend_from_slice(&tree);
        fs::write(csgo.join("pak01_dir.vpk"), &dir).unwrap();
        fs::write(csgo.join("pak01_000.vpk"), &chunk).unwrap();
        let mut info = fs::File::create(csgo.join("steam.inf")).unwrap();
        writeln!(info, "ClientVersion={client_version}").unwrap();
        writeln!(info, "PatchVersion=1.42.0.2").unwrap();
        dir
    }

    fn simple_svg(shape: &str) -> String {
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"32\" height=\"32\" viewBox=\"0 0 32 32\">{shape}</svg>"
        )
    }

    // Minimal decoder for our own stored-deflate PNG output (test-only).
    fn decode_stored_png_test(png: &[u8]) -> (u32, u32, u8, Vec<u8>) {
        assert_eq!(&png[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        let mut pos = 8;
        let mut width = 0u32;
        let mut height = 0u32;
        let mut color = 0u8;
        let mut idat = Vec::new();
        while pos < png.len() {
            let len = u32::from_be_bytes(png[pos..pos + 4].try_into().unwrap()) as usize;
            let kind = &png[pos + 4..pos + 8];
            let data = &png[pos + 8..pos + 8 + len];
            let crc = u32::from_be_bytes(png[pos + 8 + len..pos + 12 + len].try_into().unwrap());
            let mut check = Vec::new();
            check.extend_from_slice(kind);
            check.extend_from_slice(data);
            assert_eq!(crc, crc32(&check));
            if kind == b"IHDR" {
                width = u32::from_be_bytes(data[0..4].try_into().unwrap());
                height = u32::from_be_bytes(data[4..8].try_into().unwrap());
                color = data[9];
            } else if kind == b"IDAT" {
                idat.extend_from_slice(data);
            }
            pos += 12 + len;
        }
        assert_eq!(&idat[..2], &[0x78, 0x01]);
        let mut raw = Vec::new();
        let mut p = 2usize;
        loop {
            let hdr = idat[p];
            let len = u16::from_le_bytes([idat[p + 1], idat[p + 2]]) as usize;
            let nlen = u16::from_le_bytes([idat[p + 3], idat[p + 4]]);
            assert_eq!(!nlen, len as u16);
            raw.extend_from_slice(&idat[p + 5..p + 5 + len]);
            p += 5 + len;
            if hdr & 1 == 1 {
                break;
            }
        }
        let channels = if color == 6 { 4 } else { 1 };
        let row_bytes = width as usize * channels;
        let mut pixels = Vec::new();
        for y in 0..height as usize {
            let base = y * (row_bytes + 1);
            assert_eq!(raw[base], 0);
            pixels.extend_from_slice(&raw[base + 1..base + 1 + row_bytes]);
        }
        (width, height, color, pixels)
    }

    #[test]
    fn taxonomy_invariants_match_v1() {
        let k1 = classify_icon(
            "knife_karambit",
            "panorama/images/icons/equipment/knife_karambit.vsvg_c",
        );
        let k2 = classify_icon(
            "knife_m9_bayonet",
            "panorama/images/icons/equipment/knife_m9_bayonet.vsvg_c",
        );
        assert!(k1.is_knife && k2.is_knife);
        assert_eq!(k1.canonical_weapon_id.as_deref(), Some("knife"));
        assert_eq!(k2.canonical_weapon_id.as_deref(), Some("knife"));
        assert_ne!(k1.raw_icon_id, k2.raw_icon_id);
        assert_eq!(k1.economy_class, "knife");
        assert!(k1.economy_reward_amount.is_none() && k2.economy_reward_amount.is_none());
        let sg1 = classify_icon(
            "sawedoff",
            "panorama/images/icons/equipment/sawedoff.vsvg_c",
        );
        let sg2 = classify_icon("xm1014", "panorama/images/icons/equipment/xm1014.vsvg_c");
        assert_eq!(sg1.semantic_group.as_deref(), Some("shotgun"));
        assert_eq!(sg2.semantic_group.as_deref(), Some("shotgun"));
        assert_eq!(sg1.canonical_weapon_id.as_deref(), Some("sawedoff"));
        assert_eq!(sg2.canonical_weapon_id.as_deref(), Some("xm1014"));
        let hs = classify_icon(
            "icon_headshot",
            "panorama/images/hud/deathnotice/icon_headshot.vsvg_c",
        );
        assert!(hs.is_modifier && hs.modifier_flags.contains(&"headshot".to_string()));
        assert!(!hs.is_weapon);
        let fa = classify_icon(
            "flashbang_assist",
            "panorama/images/hud/deathnotice/flashbang_assist.vsvg_c",
        );
        assert!(fa.is_assist_marker && !fa.is_weapon);
        let env = classify_icon("world", "panorama/images/icons/equipment/world.vsvg_c");
        assert!(env.is_environment && !env.is_weapon);
        let ui = classify_icon("ui_plus", "panorama/images/icons/ui/plus.vsvg_c");
        assert_eq!(ui.icon_class, "ui_symbol");
        assert!(!ui.match_in_killfeed);
        let unknown = classify_icon("flair0", "panorama/images/icons/equipment/flair0.vsvg_c");
        assert_eq!(unknown.icon_class, "unknown_equipment");
        assert!(!unknown.match_in_killfeed);
    }

    #[test]
    fn public_stored_png_decoder_roundtrips_and_rejects_bad_inputs() {
        let gray = vec![0u8, 1, 2, 250, 251, 252];
        let png = encode_png(3, 2, false, &gray);
        let decoded = decode_stored_png(&png).unwrap();
        assert_eq!((decoded.width, decoded.height, decoded.rgba), (3, 2, false));
        assert_eq!(decoded.pixels, gray);
        let rgba = vec![1u8, 2, 3, 4, 5, 6, 7, 8];
        let png_rgba = encode_png(2, 1, true, &rgba);
        let decoded_rgba = decode_stored_png(&png_rgba).unwrap();
        assert!(decoded_rgba.rgba);
        assert_eq!(decoded_rgba.pixels, rgba);
        assert!(decode_stored_png(b"not-png").is_err());
        let mut bad_crc = png.clone();
        let last = bad_crc.len() - 1;
        bad_crc[last] ^= 1;
        assert!(decode_stored_png(&bad_crc).is_err());
        assert!(decode_stored_png(&png[..20]).is_err());
        assert!(decode_stored_png(&[]).is_err());
    }

    #[test]
    fn png_encoder_roundtrips_gray_and_rgba() {
        for rgba in [false, true] {
            let (w, h) = (3u32, 2u32);
            let pixels: Vec<u8> = if rgba {
                vec![
                    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22,
                    23, 24,
                ]
            } else {
                vec![10, 20, 30, 40, 50, 60]
            };
            let png = encode_png(w, h, rgba, &pixels);
            let (dw, dh, color, decoded) = decode_stored_png_test(&png);
            assert_eq!((dw, dh), (w, h));
            assert_eq!(color, if rgba { 6 } else { 0 });
            assert_eq!(decoded, pixels);
        }
    }

    #[test]
    fn extracts_synthetic_vpk_manifest_and_skips_empty_assets() {
        let tmp = tempfile::tempdir().unwrap();
        let svg_rifle =
            simple_svg("<rect x=\"4\" y=\"8\" width=\"24\" height=\"12\" fill=\"#FFFFFF\"/>");
        let svg_skull = simple_svg("<path fill=\"#FFFFFF\" d=\"M8 8 H24 V24 H8 Z\"/>");
        let svg_empty =
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"32\" height=\"32\"></svg>";
        let files = vec![
            (
                "panorama/images/hud/deathnotice/icon_headshot.vsvg_c",
                build_vsvg_resource(&svg_skull),
            ),
            (
                "panorama/images/icons/equipment/ak47.vsvg_c",
                build_vsvg_resource(&svg_rifle),
            ),
            (
                "panorama/images/icons/equipment/world.vsvg_c",
                build_vsvg_resource(svg_empty),
            ),
            (
                "panorama/images/icons/equipment/knife_karambit.vsvg_c",
                build_vsvg_resource(&svg_rifle),
            ),
            (
                "panorama/images/icons/equipment/sawedoff.vsvg_c",
                build_vsvg_resource(&svg_rifle),
            ),
            (
                "panorama/images/icons/ui/plus.vsvg_c",
                build_vsvg_resource(&svg_rifle),
            ),
        ];
        let game = tmp.path().join("game");
        write_synthetic_game(tmp.path(), &files, "2000955");
        let output = tmp.path().join("out");
        let manifest = extract_all(&game, &output, None).unwrap();
        assert_eq!(manifest.game, "cs2-local-build-2000955");
        assert_eq!(
            manifest.extractor,
            format!("{EXTRACTOR_ID}+{NORMALIZER_ID}")
        );
        assert_eq!(manifest.source_vpk_hash.len(), 64);
        assert_eq!(manifest.source_vpk_chunk_count, 1);
        assert_eq!(manifest.templates.len(), 5);
        assert_eq!(manifest.skipped_empty_assets.len(), 1);
        assert_eq!(manifest.skipped_empty_assets[0].raw_icon_id, "world");
        assert!(manifest.failures.is_empty());
        assert_eq!(manifest.class_counts.get("weapon"), Some(&3));
        assert_eq!(manifest.class_counts.get("modifier"), Some(&1));
        assert_eq!(manifest.class_counts.get("ui_symbol"), Some(&1));
        assert_eq!(
            manifest.knife_grouping.raw_ids,
            vec!["knife_karambit".to_string()]
        );
        assert_eq!(
            manifest.shotgun_distinction.raw_ids,
            vec!["sawedoff".to_string()]
        );
        let ui = manifest
            .templates
            .iter()
            .find(|t| t.raw_icon_id == "ui_plus")
            .unwrap();
        assert!(!ui.match_in_killfeed);
        let ak = manifest
            .templates
            .iter()
            .find(|t| t.raw_icon_id == "ak47")
            .unwrap();
        assert_eq!(ak.height, CANONICAL_HEIGHT);
        assert_eq!(ak.canonical_weapon_id.as_deref(), Some("ak47"));
        assert_eq!(ak.scale_variants.len(), SCALE_VARIANTS.len());
        assert_eq!(ak.economy_reward_amount, None);
        for rel in std::iter::once(&ak.file)
            .chain(std::iter::once(&ak.rgba_file))
            .chain(std::iter::once(&ak.alpha_file))
            .chain(ak.scale_variants.iter().map(|v| &v.file))
        {
            assert!(output.join(rel).is_file(), "missing {rel}");
            assert_eq!(sha256_hex(&fs::read(output.join(rel)).unwrap()), {
                if rel == &ak.file {
                    ak.sha256.clone()
                } else if rel == &ak.rgba_file {
                    ak.rgba_sha256.clone()
                } else if rel == &ak.alpha_file {
                    ak.alpha_sha256.clone()
                } else {
                    ak.scale_variants
                        .iter()
                        .find(|v| &v.file == rel)
                        .unwrap()
                        .sha256
                        .clone()
                }
            });
        }
        // PNG files decode back to expected RGBA/gray dimensions.
        let (w, h, color, _px) =
            decode_stored_png_test(&fs::read(output.join(&ak.rgba_file)).unwrap());
        assert_eq!((w, h, color), (ak.width, ak.height, 6));
        let (gw, gh, gcolor, gray) =
            decode_stored_png_test(&fs::read(output.join(&ak.file)).unwrap());
        assert_eq!((gw, gh, gcolor), (ak.width, ak.height, 0));
        assert_eq!(gray.len(), (ak.width * ak.height) as usize);
        let (aw, ah, acolor, _alpha) =
            decode_stored_png_test(&fs::read(output.join(&ak.alpha_file)).unwrap());
        assert_eq!((aw, ah, acolor), (ak.width, ak.height, 0));
        let scale = &ak.scale_variants[0];
        let (sw, sh, scolor, _) =
            decode_stored_png_test(&fs::read(output.join(&scale.file)).unwrap());
        assert_eq!((sw, sh, scolor), (scale.width, scale.height, 6));
        // Manifest is valid for `icon-check` schema too.
        validate_icon_manifest(&manifest.to_template_manifest()).unwrap();
        let parsed: IconManifest =
            serde_json::from_str(&fs::read_to_string(output.join("manifest.json")).unwrap())
                .unwrap();
        assert_eq!(parsed.templates.len(), 5);
        assert_eq!(parsed.taxonomy["ak47"].icon_class, "weapon");
    }

    #[test]
    fn records_per_asset_failures_without_aborting_extraction() {
        let tmp = tempfile::tempdir().unwrap();
        let svg_ok = simple_svg("<rect width=\"10\" height=\"10\" fill=\"#FFFFFF\"/>");
        let mut broken_resource = build_vsvg_resource("not svg"); // resource DATA lacks <svg
        broken_resource.truncate(broken_resource.len() - 4);
        let files = vec![
            (
                "panorama/images/icons/equipment/ak47.vsvg_c",
                build_vsvg_resource(&svg_ok),
            ),
            (
                "panorama/images/icons/equipment/broken.vsvg_c",
                broken_resource,
            ),
        ];
        let game = tmp.path().join("game");
        write_synthetic_game(tmp.path(), &files, "2000955");
        let manifest = extract_all(&game, &tmp.path().join("out"), None).unwrap();
        assert_eq!(manifest.templates.len(), 1);
        assert_eq!(manifest.failures.len(), 1);
        assert_eq!(manifest.failures[0].raw_icon_id, "broken");
        assert!(
            manifest.failures[0].error.contains("DATA")
                || manifest.failures[0].error.contains("XML")
        );
    }

    #[test]
    fn cache_lifecycle_keys_reuse_and_invalidation() {
        let tmp = tempfile::tempdir().unwrap();
        let svg_ok = simple_svg("<rect width=\"10\" height=\"10\" fill=\"#FFFFFF\"/>");
        let files = vec![(
            "panorama/images/icons/equipment/ak47.vsvg_c",
            build_vsvg_resource(&svg_ok),
        )];
        let game = tmp.path().join("game");
        let dir_bytes = write_synthetic_game(tmp.path(), &files, "2000955");
        let cache_root = tmp.path().join("cache");
        let key = IconCacheKey::for_game_dir(&game).unwrap();
        assert_eq!(key.digest().len(), 64);
        assert!(key.game_build.contains("2000955"));
        assert!(key
            .directory_name()
            .starts_with("killfeed-icons-cs2-local-build-2000955-"));
        let first = ensure_icon_cache(&game, &cache_root, false).unwrap();
        assert!(!first.reused);
        assert_eq!(first.key, key);
        assert_eq!(first.cache_dir, cache_root.join(key.directory_name()));
        assert!(first.cache_dir.join("manifest.json").is_file());
        let second = ensure_icon_cache(&game, &cache_root, false).unwrap();
        assert!(second.reused);
        assert_eq!(second.cache_dir, first.cache_dir);
        // Corrupting a template file causes regeneration (reused=false).
        let bad = first.cache_dir.join("gray/ak47.png");
        fs::write(&bad, b"corrupt").unwrap();
        assert!(verify_cache_dir(&first.cache_dir, &key).is_err());
        let third = ensure_icon_cache(&game, &cache_root, false).unwrap();
        assert!(!third.reused);
        assert!(verify_cache_dir(&third.cache_dir, &key).is_ok());
        // Force re-extracts even when valid.
        let fourth = ensure_icon_cache(&game, &cache_root, true).unwrap();
        assert!(!fourth.reused);
        // VPK hash/build/extractor/taxonomy changes produce a different key/dir.
        let mut other_key = key.clone();
        other_key.taxonomy_version = "other-taxonomy".to_string();
        assert_ne!(other_key.digest(), key.digest());
        assert_ne!(other_key.directory_name(), key.directory_name());
        let mut changed_build = key.clone();
        changed_build.game_build = "cs2-local-build-9999999".to_string();
        assert_ne!(changed_build.digest(), key.digest());
        let mut changed_extractor = key.clone();
        changed_extractor.extractor = "other-extractor".to_string();
        assert_ne!(changed_extractor.digest(), key.digest());
        // Different VPK bytes / steam.inf version -> different cache directory.
        let files2 = vec![(
            "panorama/images/icons/equipment/ak47.vsvg_c",
            build_vsvg_resource(&simple_svg(
                "<rect width=\"12\" height=\"12\" fill=\"#FFFFFF\"/>",
            )),
        )];
        write_synthetic_game(&tmp.path().join("other"), &files2, "2000956");
        let key2 = IconCacheKey::for_game_dir(&tmp.path().join("other").join("game")).unwrap();
        assert_ne!(key2.digest(), key.digest());
        assert_ne!(key2.directory_name(), key.directory_name());
        let _ = dir_bytes;
        // Python-style manifest without explicit cacheKey still matches key.
        let mut manifest = third.manifest.clone();
        manifest.cache_key = None;
        assert!(key.manifest_matches(&manifest));
        let mut wrong = manifest.clone();
        wrong.source_vpk_hash = "0".repeat(64);
        assert!(!key.manifest_matches(&wrong));
    }
}
