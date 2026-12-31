//! Read-only VPK v2 directory/chunk reader and compiled `.vsvg_c` DATA XML
//! reader for local CS2 killfeed icon extraction.
//!
//! Pure/local-only: no network, no game-process access, no Valve-derived pixel
//! fixtures in tests. The game install is opened read-only; only static VPK
//! files and `steam.inf` are read. Synthetic VPK/SVG fixtures are used in unit
//! tests; local extracted outputs stay under gitignored evaluation/cache dirs.

use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// VPK file signature (`0x55AA1234` little-endian).
pub const VPK_SIGNATURE: u32 = 0x55AA1234;
/// Archive id for embedded/unsupported VPK entries.
pub const VPK_EMBEDDED_ARCHIVE: u16 = 0x7FFF;
/// Equipment panorama icon prefix.
pub const EQUIPMENT_PREFIX: &str = "panorama/images/icons/equipment/";
/// Death-notice panorama icon prefix.
pub const DEATHNOTICE_PREFIX: &str = "panorama/images/hud/deathnotice/";
/// Extra UI/honor reference SVGs (not killfeed matchers, but taxonomy refs).
pub const EXTRA_ASSET_PATHS: &[(&str, &str)] = &[
    ("ui_plus", "panorama/images/icons/ui/plus.vsvg_c"),
    ("ui_plus2", "panorama/images/icons/ui/plus2.vsvg_c"),
    ("hud_honor", "panorama/images/icons/honor.vsvg_c"),
];

/// Errors raised by VPK/resource parsing and reading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VpkError {
    /// Filesystem failure.
    Io(String),
    /// Malformed/unsupported VPK or resource header/tree.
    Invalid(String),
    /// Requested entry/chunk was not found.
    NotFound(String),
    /// Embedded VPK entries are not supported.
    Unsupported(String),
}

impl fmt::Display for VpkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(m) => write!(f, "vpk io error: {m}"),
            Self::Invalid(m) => write!(f, "invalid vpk/resource: {m}"),
            Self::NotFound(m) => write!(f, "vpk entry not found: {m}"),
            Self::Unsupported(m) => write!(f, "unsupported vpk feature: {m}"),
        }
    }
}

impl std::error::Error for VpkError {}

/// One entry in a VPK directory tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VpkEntry {
    /// Original-case full path inside the game VPK (`dir/name.ext`).
    pub path: String,
    /// CRC32 stored in the directory entry.
    pub crc32: u32,
    /// Small inline preload bytes (when `length == 0`).
    pub preload: Vec<u8>,
    /// Chunk archive index (`pak01_NNN.vpk`).
    pub archive: u16,
    /// Byte offset in the chunk archive.
    pub offset: u32,
    /// Byte length in the chunk archive.
    pub length: u32,
}

/// Read-only VPK v2 directory index + chunk archive reader.
#[derive(Clone, Debug)]
pub struct VpkArchive {
    /// Game root directory (contains `csgo/`).
    pub game_dir: PathBuf,
    /// `csgo` directory inside the game root.
    pub csgo_dir: PathBuf,
    /// Path to `csgo/pak01_dir.vpk`.
    pub dir_vpk: PathBuf,
    /// SHA-256 of the directory VPK file.
    pub dir_sha256: String,
    /// Entries keyed by lowercase full path (matches Python dict ordering).
    pub entries: BTreeMap<String, VpkEntry>,
}

fn read_u16_le(buf: &[u8], off: usize) -> Result<u16, VpkError> {
    let slice = buf
        .get(off..off + 2)
        .ok_or_else(|| VpkError::Invalid("truncated u16".to_string()))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(buf: &[u8], off: usize) -> Result<u32, VpkError> {
    let slice = buf
        .get(off..off + 4)
        .ok_or_else(|| VpkError::Invalid("truncated u32".to_string()))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

/// Parse the VPK header and directory tree from raw `pak01_dir.vpk` bytes.
pub fn parse_vpk_dir_bytes(data: &[u8]) -> Result<BTreeMap<String, VpkEntry>, VpkError> {
    if data.len() < 28 {
        return Err(VpkError::Invalid("truncated VPK header".to_string()));
    }
    let sig = read_u32_le(data, 0)?;
    let ver = read_u32_le(data, 4)?;
    if sig != VPK_SIGNATURE {
        return Err(VpkError::Invalid(format!(
            "not a VPK file (sig=0x{sig:08x})"
        )));
    }
    if ver != 1 && ver != 2 {
        return Err(VpkError::Invalid(format!("unsupported VPK version {ver}")));
    }
    let tree_size = if ver == 1 {
        read_u32_le(data, 12)? as usize
    } else {
        read_u32_le(data, 8)? as usize
    };
    let tree_start = 28usize;
    let tree_end = tree_start
        .checked_add(tree_size)
        .ok_or_else(|| VpkError::Invalid("VPK tree size overflow".to_string()))?;
    let tree = data
        .get(tree_start..tree_end)
        .ok_or_else(|| VpkError::Invalid("truncated VPK directory tree".to_string()))?;

    let mut pos = 0usize;
    let mut entries: BTreeMap<String, VpkEntry> = BTreeMap::new();
    let cstr = |tree: &[u8], pos: &mut usize| -> String {
        if *pos >= tree.len() {
            return String::new();
        }
        let end = tree[*pos..]
            .iter()
            .position(|&b| b == 0)
            .map(|rel| *pos + rel)
            .unwrap_or(tree.len());
        let s = String::from_utf8_lossy(&tree[*pos..end]).into_owned();
        *pos = end.saturating_add(1);
        s
    };
    loop {
        let ext = cstr(tree, &mut pos);
        if ext.is_empty() {
            break;
        }
        loop {
            let path = cstr(tree, &mut pos);
            if path.is_empty() {
                break;
            }
            loop {
                let name = cstr(tree, &mut pos);
                if name.is_empty() {
                    break;
                }
                if pos + 18 > tree.len() {
                    return Err(VpkError::Invalid("truncated VPK tree entry".to_string()));
                }
                let crc32 = read_u32_le(tree, pos)?;
                let preload_len = read_u16_le(tree, pos + 4)? as usize;
                let archive = read_u16_le(tree, pos + 6)?;
                let offset = read_u32_le(tree, pos + 8)?;
                let length = read_u32_le(tree, pos + 12)?;
                let term = read_u16_le(tree, pos + 16)?;
                pos += 18;
                if term != 0xFFFF {
                    return Err(VpkError::Invalid(format!(
                        "bad VPK entry terminator 0x{term:04x}"
                    )));
                }
                if pos + preload_len > tree.len() {
                    return Err(VpkError::Invalid("truncated VPK preload data".to_string()));
                }
                let preload = tree[pos..pos + preload_len].to_vec();
                pos += preload_len;
                let full = if path.is_empty() {
                    format!("{name}.{ext}")
                } else {
                    format!("{path}/{name}.{ext}")
                };
                entries.insert(
                    full.to_ascii_lowercase(),
                    VpkEntry {
                        path: full,
                        crc32,
                        preload,
                        archive,
                        offset,
                        length,
                    },
                );
            }
        }
    }
    Ok(entries)
}

impl VpkArchive {
    /// Open `game_dir/csgo/pak01_dir.vpk` read-only and parse its index.
    pub fn open(game_dir: &Path) -> Result<Self, VpkError> {
        let game_dir = game_dir.to_path_buf();
        let csgo_dir = game_dir.join("csgo");
        let dir_vpk = csgo_dir.join("pak01_dir.vpk");
        if !dir_vpk.is_file() {
            return Err(VpkError::NotFound(format!(
                "missing CS2 pak01_dir.vpk: {}",
                dir_vpk.display()
            )));
        }
        let data = fs::read(&dir_vpk).map_err(|e| VpkError::Io(e.to_string()))?;
        let dir_sha256 = sha256_hex(&data);
        let entries = parse_vpk_dir_bytes(&data)?;
        Ok(Self {
            game_dir,
            csgo_dir,
            dir_vpk,
            dir_sha256,
            entries,
        })
    }

    /// Read one entry's decompressed bytes from its chunk archive (or preload).
    pub fn read(&self, entry_path: &str) -> Result<Vec<u8>, VpkError> {
        let entry = self
            .entries
            .get(&entry_path.to_ascii_lowercase())
            .ok_or_else(|| VpkError::NotFound(format!("VPK entry not found: {entry_path}")))?;
        if entry.archive == VPK_EMBEDDED_ARCHIVE {
            return Err(VpkError::Unsupported(format!(
                "embedded VPK entries unsupported: {entry_path}"
            )));
        }
        if entry.length == 0 {
            return Ok(entry.preload.clone());
        }
        let chunk_path = self
            .csgo_dir
            .join(format!("pak01_{:03}.vpk", entry.archive));
        if !chunk_path.is_file() {
            return Err(VpkError::NotFound(format!(
                "missing VPK chunk archive: {}",
                chunk_path.display()
            )));
        }
        let mut file = fs::File::open(&chunk_path).map_err(|e| VpkError::Io(e.to_string()))?;
        file.seek(SeekFrom::Start(entry.offset as u64))
            .map_err(|e| VpkError::Io(e.to_string()))?;
        let mut data = vec![0u8; entry.length as usize];
        file.read_exact(&mut data)
            .map_err(|_| VpkError::Invalid(format!("short VPK read for {entry_path}")))?;
        Ok(data)
    }
}

/// Discover equipment/death-notice `.vsvg_c` assets plus extra UI/honor refs.
///
/// Ordering matches the Python extractor: sorted lower-case directory paths,
/// then extra assets in fixed order when present.
pub fn discover_icon_assets(vpk: &VpkArchive) -> Vec<(String, String)> {
    let mut assets: Vec<(String, String)> = Vec::new();
    for entry in vpk.entries.values() {
        let orig = &entry.path;
        if !orig.ends_with(".vsvg_c") {
            continue;
        }
        let low = orig.to_ascii_lowercase();
        if low.starts_with(EQUIPMENT_PREFIX) || low.starts_with(DEATHNOTICE_PREFIX) {
            let basename = orig.rsplit('/').next().unwrap_or(orig.as_str());
            let stem = &basename[..basename.len() - ".vsvg_c".len()];
            assets.push((stem.to_string(), orig.clone()));
        }
    }
    for (icon_id, path) in EXTRA_ASSET_PATHS {
        if let Some(entry) = vpk.entries.get(&path.to_ascii_lowercase()) {
            assets.push(((*icon_id).to_string(), entry.path.clone()));
        }
    }
    assets
}

/// Read raw SVG XML from a compiled `.vsvg_c` resource buffer.
///
/// Header: `<IHHII>` = total size, header version (12), version, block offset,
/// block count. Blocks start at byte 16; each 12-byte entry is
/// `{4CC, relOffset u32, size u32}` with data at `entry_pos + 4 + relOffset`.
pub fn read_vsvg_xml(resource_bytes: &[u8]) -> Result<String, VpkError> {
    if resource_bytes.len() < 16 {
        return Err(VpkError::Invalid("resource too small".to_string()));
    }
    let header_ver = read_u16_le(resource_bytes, 4)?;
    if header_ver != 12 {
        return Err(VpkError::Invalid(format!(
            "unexpected resource header version {header_ver}"
        )));
    }
    let block_count = read_u32_le(resource_bytes, 12)? as usize;
    let mut block_pos = 16usize;
    for _ in 0..block_count {
        if block_pos + 12 > resource_bytes.len() {
            return Err(VpkError::Invalid(
                "truncated resource block table".to_string(),
            ));
        }
        let typ = &resource_bytes[block_pos..block_pos + 4];
        let rel_off = read_u32_le(resource_bytes, block_pos + 4)? as usize;
        let size = read_u32_le(resource_bytes, block_pos + 8)? as usize;
        let off = block_pos
            .checked_add(4)
            .and_then(|v| v.checked_add(rel_off))
            .ok_or_else(|| VpkError::Invalid("resource block offset overflow".to_string()))?;
        if typ == b"DATA" {
            let end = off
                .checked_add(size)
                .ok_or_else(|| VpkError::Invalid("DATA block size overflow".to_string()))?;
            let data = resource_bytes
                .get(off..end)
                .ok_or_else(|| VpkError::Invalid("DATA block out of range".to_string()))?;
            let xml_at = data.windows(5).position(|w| w == b"<?xml");
            let svg_at = data.windows(4).position(|w| w == b"<svg");
            let start = xml_at
                .or(svg_at)
                .ok_or_else(|| VpkError::Invalid("DATA block contains no SVG XML".to_string()))?;
            return Ok(String::from_utf8_lossy(&data[start..]).into_owned());
        }
        block_pos += 12;
    }
    Err(VpkError::Invalid("resource has no DATA block".to_string()))
}

/// Steam client/build metadata parsed from `csgo/steam.inf`.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameBuildInfo {
    /// ClientVersion (e.g. `2000955`).
    pub client_version: Option<String>,
    /// PatchVersion.
    pub patch_version: Option<String>,
    /// SourceRevision.
    pub source_revision: Option<String>,
    /// VersionDate.
    pub version_date: Option<String>,
    /// Whether any steam.inf keys were present.
    pub steam_inf_present: bool,
}

/// Read optional `csgo/steam.inf` build metadata (local-only, read-only).
pub fn read_game_build(game_dir: &Path) -> GameBuildInfo {
    let path = game_dir.join("csgo").join("steam.inf");
    let mut info = BTreeMap::<String, String>::new();
    if let Ok(text) = fs::read_to_string(&path) {
        for line in text.lines() {
            if let Some((k, v)) = line.split_once('=') {
                info.insert(k.trim().to_string(), v.trim().to_string());
            }
        }
    }
    GameBuildInfo {
        client_version: info.get("ClientVersion").cloned(),
        patch_version: info.get("PatchVersion").cloned(),
        source_revision: info.get("SourceRevision").cloned(),
        version_date: info.get("VersionDate").cloned(),
        steam_inf_present: !info.is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn cstr(out: &mut Vec<u8>, s: &str) {
        out.extend_from_slice(s.as_bytes());
        out.push(0);
    }

    fn write_dir_vpk(entries: &[(&str, &str, &[u8], u16, u32, u32)]) -> Vec<u8> {
        // entries: (full_path_with_vsvg_ext, unused, preload, archive, offset, length)
        let mut tree = Vec::new();
        cstr(&mut tree, "vsvg_c");
        let mut paths: Vec<(&str, Vec<&str>)> = Vec::new();
        for (full, _, _, _, _, _) in entries {
            let (path, base) = if let Some((p, n)) = full.rsplit_once('/') {
                (p, n)
            } else {
                ("", *full)
            };
            let name = base.strip_suffix(".vsvg_c").unwrap_or(base);
            if let Some((_, names)) = paths.iter_mut().find(|(p, _)| *p == path) {
                names.push(name);
            } else {
                paths.push((path, vec![name]));
            }
        }
        for (path, _) in &paths {
            cstr(&mut tree, path);
            for (full, _, preload, archive, offset, length) in entries {
                let p = full.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
                if p != *path {
                    continue;
                }
                let base = full.rsplit('/').next().unwrap_or(full);
                let name = base.strip_suffix(".vsvg_c").unwrap_or(base);
                cstr(&mut tree, name);
                tree.extend_from_slice(&0x1234_5678u32.to_le_bytes());
                tree.extend_from_slice(&(preload.len() as u16).to_le_bytes());
                tree.extend_from_slice(&archive.to_le_bytes());
                tree.extend_from_slice(&offset.to_le_bytes());
                tree.extend_from_slice(&length.to_le_bytes());
                tree.extend_from_slice(&0xFFFFu16.to_le_bytes());
                tree.extend_from_slice(preload);
            }
            cstr(&mut tree, "");
        }
        tree.push(0);
        let mut out = Vec::new();
        out.extend_from_slice(&VPK_SIGNATURE.to_le_bytes());
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(tree.len() as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&tree);
        out
    }

    #[test]
    fn parses_synthetic_vpk_tree_chunks_preload_and_discovery() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path().join("game");
        let csgo = game.join("csgo");
        fs::create_dir_all(&csgo).unwrap();
        let chunk_payload = b"DATA in chunk";
        let dir_bytes = write_dir_vpk(&[
            (
                "panorama/images/icons/equipment/ak47.vsvg_c",
                "",
                &[],
                0,
                7,
                chunk_payload.len() as u32,
            ),
            (
                "panorama/images/hud/deathnotice/icon_headshot.vsvg_c",
                "",
                b"preload-svg",
                0,
                0,
                0,
            ),
            ("panorama/images/icons/ui/plus.vsvg_c", "", b"ui", 0, 0, 0),
        ]);
        fs::write(csgo.join("pak01_dir.vpk"), &dir_bytes).unwrap();
        let mut chunk = vec![0u8; 7];
        chunk.extend_from_slice(chunk_payload);
        fs::write(csgo.join("pak01_000.vpk"), &chunk).unwrap();
        let mut steam_inf = fs::File::create(csgo.join("steam.inf")).unwrap();
        writeln!(steam_inf, "ClientVersion=2000955").unwrap();
        writeln!(steam_inf, "PatchVersion=1.42.0.2").unwrap();

        let vpk = VpkArchive::open(&game).unwrap();
        assert_eq!(vpk.dir_sha256.len(), 64);
        assert_eq!(vpk.entries.len(), 3);
        assert_eq!(
            vpk.read("panorama/images/icons/equipment/ak47.vsvg_c")
                .unwrap(),
            chunk_payload.to_vec()
        );
        assert_eq!(
            vpk.read("panorama/images/icons/equipment/AK47.vsvg_c")
                .unwrap(),
            chunk_payload.to_vec()
        );
        // Preload entry (archive embedded, length 0) returns preload bytes.
        assert_eq!(
            vpk.read("panorama/images/hud/deathnotice/icon_headshot.vsvg_c")
                .unwrap(),
            b"preload-svg".to_vec()
        );
        // Embedded entry with length > 0 is unsupported.
        let mut entries = parse_vpk_dir_bytes(&dir_bytes).unwrap();
        let embedded = entries
            .get_mut("panorama/images/hud/deathnotice/icon_headshot.vsvg_c")
            .unwrap();
        embedded.length = 10;
        embedded.archive = VPK_EMBEDDED_ARCHIVE;
        let mut mutated = vpk.clone();
        mutated.entries = entries;
        assert!(matches!(
            mutated.read("panorama/images/hud/deathnotice/icon_headshot.vsvg_c"),
            Err(VpkError::Unsupported(_))
        ));
        assert!(matches!(
            vpk.read("missing.vsvg_c"),
            Err(VpkError::NotFound(_))
        ));

        let assets = discover_icon_assets(&vpk);
        assert_eq!(
            assets,
            vec![
                (
                    "icon_headshot".to_string(),
                    "panorama/images/hud/deathnotice/icon_headshot.vsvg_c".to_string()
                ),
                (
                    "ak47".to_string(),
                    "panorama/images/icons/equipment/ak47.vsvg_c".to_string()
                ),
                (
                    "ui_plus".to_string(),
                    "panorama/images/icons/ui/plus.vsvg_c".to_string()
                ),
            ]
        );
        let build = read_game_build(&game);
        assert_eq!(build.client_version.as_deref(), Some("2000955"));
        assert_eq!(build.patch_version.as_deref(), Some("1.42.0.2"));
        assert!(build.steam_inf_present);
    }

    #[test]
    fn parses_vpk_v1_header_and_rejects_bad_or_truncated_inputs() {
        let mut tree = Vec::new();
        cstr(&mut tree, "txt");
        cstr(&mut tree, "dir");
        cstr(&mut tree, "file");
        tree.extend_from_slice(&0u32.to_le_bytes());
        tree.extend_from_slice(&0u16.to_le_bytes());
        tree.extend_from_slice(&0x7FFFu16.to_le_bytes());
        tree.extend_from_slice(&0u32.to_le_bytes());
        tree.extend_from_slice(&0u32.to_le_bytes());
        tree.extend_from_slice(&0xFFFFu16.to_le_bytes());
        cstr(&mut tree, "");
        cstr(&mut tree, "");
        tree.push(0);
        let mut v1 = Vec::new();
        v1.extend_from_slice(&VPK_SIGNATURE.to_le_bytes());
        v1.extend_from_slice(&1u32.to_le_bytes());
        v1.extend_from_slice(&[0u8; 4]); // placeholder tree_size at offset 8 in v1
        v1.extend_from_slice(&(tree.len() as u32).to_le_bytes()); // offset 12
        v1.extend_from_slice(&0u32.to_le_bytes());
        v1.extend_from_slice(&0u32.to_le_bytes());
        v1.extend_from_slice(&0u32.to_le_bytes());
        v1.extend_from_slice(&tree);
        let entries = parse_vpk_dir_bytes(&v1).unwrap();
        assert!(entries.contains_key("dir/file.txt"));
        assert!(parse_vpk_dir_bytes(&[0u8; 10]).is_err());
        let mut bad_sig = v1.clone();
        bad_sig[0] = 0;
        assert!(parse_vpk_dir_bytes(&bad_sig).is_err());
        // Build tree with a bad terminator.
        let mut bad_tree = Vec::new();
        cstr(&mut bad_tree, "ext");
        cstr(&mut bad_tree, "p");
        cstr(&mut bad_tree, "n");
        bad_tree.extend_from_slice(&[0u8; 14]);
        bad_tree.extend_from_slice(&0x0001u16.to_le_bytes());
        let mut bad_dir = Vec::new();
        bad_dir.extend_from_slice(&VPK_SIGNATURE.to_le_bytes());
        bad_dir.extend_from_slice(&2u32.to_le_bytes());
        bad_dir.extend_from_slice(&(bad_tree.len() as u32).to_le_bytes());
        bad_dir.extend_from_slice(&[0u8; 16]);
        bad_dir.extend_from_slice(&bad_tree);
        assert!(parse_vpk_dir_bytes(&bad_dir).is_err());
    }

    #[test]
    fn reads_synthetic_vsvg_data_block_xml() {
        let xml = b"<?xml version=\"1.0\"?><svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"4\"><rect width=\"4\" height=\"4\" fill=\"#fff\"/></svg>";
        let mut data = vec![0x11, 0x22, 0x33, 0x44, 0x00, 0x00];
        data.extend_from_slice(xml);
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
        let got = read_vsvg_xml(&resource).unwrap();
        assert!(got.contains("<svg"));
        assert!(got.contains("rect"));
        assert!(read_vsvg_xml(&resource[..10]).is_err());
        let mut bad_ver = resource.clone();
        bad_ver[4] = 11;
        assert!(read_vsvg_xml(&bad_ver).is_err());
        let no_data = resource.clone();
        // Zero block count -> no DATA block.
        let mut zero_blocks = no_data.clone();
        zero_blocks[12..16].copy_from_slice(&0u32.to_le_bytes());
        assert!(read_vsvg_xml(&zero_blocks).is_err());
    }
}
