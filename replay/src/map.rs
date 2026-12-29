//! Per-map descriptor: VPK paths, lightmap/skybox/radar/overview resources, cache
//! name and the overview transform used by the HUD radar.
//!
//! Map names arriving from demo headers or `--map` are normalized to a safe
//! identifier before they are ever joined into a game path. The embedded
//! overview transforms mirror `src/renderer/radar/maps.json` (the 2D radar
//! replay metadata). Maps outside the table use a generic descriptor whose
//! radar transform/bomb sites come from the installed `pak01_dir.vpk`
//! `resource/overviews/<map>.txt` when present; without it the map still loads
//! but its HUD radar markers degrade to unavailable.

use anyhow::{Context, Result, bail, ensure};
use heatel::{DirSource, Vpk};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

/// Shared CS2 package holding materials, textures, models, sounds and HUD assets.
pub const PAK01: &str = "pak01_dir.vpk";
const MAP_NAME_MAX_LEN: usize = 64;
const MAP_NAME_CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_-";

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RadarOverview {
    /// Upper-left corner in world units (`pos_x`, `pos_y` in the overview file).
    pub x: f32,
    pub y: f32,
    /// World units per overview pixel.
    pub scale: f32,
    /// Optional altitude below which the lower-level overview image is shown.
    pub lower_below: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bombsite {
    pub label: &'static str,
    /// Panel coordinates in 900p pixels, calibrated against CS2 frames.
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct MapDescriptor {
    pub name: &'static str,
    pub title: &'static str,
    /// Overview transform; `None` when the map has no readable overview metadata
    /// and is not in the embedded table (HUD radar markers are then disabled).
    pub radar: Option<RadarOverview>,
    pub bombsites: &'static [Bombsite],
}

const DUST2_BOMBSITES: &[Bombsite] = &[
    Bombsite {
        label: "B",
        x: 55.,
        y: 31.5,
    },
    Bombsite {
        label: "A",
        x: 196.8,
        y: 42.5,
    },
];

const fn radar(x: f32, y: f32, scale: f32) -> Option<RadarOverview> {
    Some(RadarOverview {
        x,
        y,
        scale,
        lower_below: None,
    })
}

const fn radar_lower(x: f32, y: f32, scale: f32, lower_below: f32) -> Option<RadarOverview> {
    Some(RadarOverview {
        x,
        y,
        scale,
        lower_below: Some(lower_below),
    })
}

static MAPS: &[MapDescriptor] = &[
    MapDescriptor {
        name: "ar_baggage",
        title: "Baggage",
        radar: radar_lower(-1316., 1288., 2.539062, -5.),
        bombsites: &[],
    },
    MapDescriptor {
        name: "ar_shoots",
        title: "Shoots",
        radar: radar(-1368., 1952., 2.6875),
        bombsites: &[],
    },
    MapDescriptor {
        name: "ar_shoots_night",
        title: "Shoots Night",
        radar: radar(-1368., 1952., 2.6875),
        bombsites: &[],
    },
    MapDescriptor {
        name: "cs_italy",
        title: "Italy",
        radar: radar(-2647., 2592., 4.6),
        bombsites: &[],
    },
    MapDescriptor {
        name: "cs_office",
        title: "Office",
        radar: radar(-1838., 1858., 4.1),
        bombsites: &[],
    },
    MapDescriptor {
        name: "de_ancient",
        title: "Ancient",
        radar: radar(-2953., 2164., 5.),
        bombsites: &[],
    },
    MapDescriptor {
        name: "de_ancient_night",
        title: "Ancient Night",
        radar: radar(-2953., 2164., 5.),
        bombsites: &[],
    },
    MapDescriptor {
        name: "de_ancient_v1",
        title: "Ancient v1",
        radar: radar(-2953., 2164., 5.),
        bombsites: &[],
    },
    MapDescriptor {
        name: "de_anubis",
        title: "Anubis",
        radar: radar(-2796., 3328., 5.22),
        bombsites: &[],
    },
    MapDescriptor {
        name: "de_cache",
        title: "Cache",
        radar: radar(-2000., 3250., 5.5),
        bombsites: &[],
    },
    MapDescriptor {
        name: "de_dust2",
        title: "Dust II",
        radar: radar(-2476., 3239., 4.4),
        bombsites: DUST2_BOMBSITES,
    },
    MapDescriptor {
        name: "de_inferno",
        title: "Inferno",
        radar: radar(-2087., 3870., 4.9),
        bombsites: &[],
    },
    MapDescriptor {
        name: "de_mirage",
        title: "Mirage",
        radar: radar(-3230., 1713., 5.),
        bombsites: &[],
    },
    MapDescriptor {
        name: "de_nuke",
        title: "Nuke",
        radar: radar_lower(-3453., 2887., 7., -495.),
        bombsites: &[],
    },
    MapDescriptor {
        name: "de_overpass",
        title: "Overpass",
        radar: radar(-4831., 1781., 5.2),
        bombsites: &[],
    },
    MapDescriptor {
        name: "de_train",
        title: "Train",
        radar: radar_lower(-2308., 2078., 4.082077, -50.),
        bombsites: &[],
    },
    MapDescriptor {
        name: "de_vertigo",
        title: "Vertigo",
        radar: radar_lower(-3168., 1762., 4., 11700.),
        bombsites: &[],
    },
    MapDescriptor {
        name: "rush_001",
        title: "Rush",
        radar: radar(-11240., 9944., 18.910156),
        bombsites: &[],
    },
];

/// All maps with a descriptor (embedded overview data + generic world/lighting rules).
pub fn descriptors() -> &'static [MapDescriptor] {
    MAPS
}

/// Normalize a demo header or `--map` map name into a safe lowercase identifier.
/// Accepts an optional path prefix and `.vpk`/`.vmap`/`.bsp` suffix, but rejects
/// traversal components and characters that could escape the game folder.
pub fn normalize_name(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("Map name is empty. Pass --map <name> (for example --map de_dust2).");
    }
    if trimmed.contains('\0') {
        bail!("Invalid map name (NUL byte).");
    }
    let unified = trimmed.replace('\\', "/");
    let components: Vec<&str> = unified.split('/').filter(|c| !c.is_empty()).collect();
    if unified.starts_with('/')
        || unified.contains(':')
        || components.is_empty()
        || components
            .iter()
            .any(|c| *c == "." || *c == ".." || c.len() > MAP_NAME_MAX_LEN)
    {
        bail!("Invalid map name \"{raw}\". Expected a map identifier such as \"de_dust2\".");
    }
    let last = components.last().copied().unwrap_or_default();
    let mut name = last.to_ascii_lowercase();
    for suffix in [".vpk", ".vmap", ".bsp", ".dem"] {
        if let Some(stripped) = name.strip_suffix(suffix) {
            name = stripped.to_owned();
            break;
        }
    }
    if name.is_empty()
        || name.len() > MAP_NAME_MAX_LEN
        || !name.bytes().all(|b| MAP_NAME_CHARS.contains(&b))
    {
        bail!(
            "Invalid map name \"{raw}\". Expected lowercase letters, digits, '_' or '-' (max {MAP_NAME_MAX_LEN} chars)."
        );
    }
    Ok(name)
}

/// Resolve a map name (normalized first) to an embedded descriptor or a generic
/// placeholder descriptor (no overview transform) for maps outside the table.
pub fn descriptor(raw: &str) -> Result<&'static MapDescriptor> {
    let name = normalize_name(raw)?;
    if let Some(map) = MAPS.iter().find(|m| m.name == name) {
        return Ok(map);
    }
    Ok(runtime_descriptor(
        None,
        name,
        pretty_title,
        None,
        Vec::new(),
    ))
}

/// Resolve a map descriptor for an installed game folder. Maps outside the embedded
/// table read their overview transform/bomb sites from `pak01_dir.vpk` when present;
/// missing overview metadata degrades to a descriptor without radar markers.
pub fn descriptor_for(dir: &Path, raw: &str) -> Result<&'static MapDescriptor> {
    let name = normalize_name(raw)?;
    let overview = read_overview(dir, &name);
    if let Some(map) = MAPS.iter().find(|m| m.name == name) {
        if map.bombsites.is_empty()
            && let Some(meta) = overview
            && !meta.bombsites.is_empty()
        {
            return Ok(runtime_descriptor(
                Some(dir),
                name,
                |_| map.title.to_owned(),
                map.radar,
                meta.bombsites,
            ));
        }
        return Ok(map);
    }
    let (radar, bombsites) = overview.map_or((None, Vec::new()), |meta| {
        (Some(meta.radar), meta.bombsites)
    });
    Ok(runtime_descriptor(
        Some(dir),
        name,
        pretty_title,
        radar,
        bombsites,
    ))
}

/// A generic map's display title derived from its identifier (`de_cbble` -> `Cbble`).
fn pretty_title(name: &str) -> String {
    let stem = ["de_", "cs_", "ar_"]
        .iter()
        .find_map(|prefix| name.strip_prefix(prefix))
        .unwrap_or(name);
    stem.split(['_', '-'])
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            chars
                .next()
                .map(|first| first.to_ascii_uppercase().to_string() + chars.as_str())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Debug)]
struct OverviewMeta {
    radar: RadarOverview,
    bombsites: Vec<Bombsite>,
}

enum KvValue {
    Leaf(String),
    Block(Vec<(String, KvValue)>),
}

impl KvValue {
    fn leaf(&self, key: &str) -> Option<&str> {
        match self {
            Self::Leaf(value) => Some(value),
            Self::Block(items) => {
                items
                    .iter()
                    .find(|(k, _)| k == key)
                    .and_then(|(_, value)| match value {
                        Self::Leaf(value) => Some(value.as_str()),
                        Self::Block(_) => None,
                    })
            }
        }
    }

    fn block(&self, key: &str) -> Option<&Self> {
        match self {
            Self::Leaf(_) => None,
            Self::Block(items) => items
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, value)| value)
                .filter(|value| matches!(value, Self::Block(_))),
        }
    }
}

fn overview_tokens(text: &str) -> Option<Vec<&str>> {
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' | b'\r' | b'\n' => i += 1,
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'{' => {
                tokens.push("{");
                i += 1;
            }
            b'}' => {
                tokens.push("}");
                i += 1;
            }
            b'"' => {
                let start = i + 1;
                let end = text[start..].find('"')? + start;
                tokens.push(&text[start..end]);
                i = end + 1;
            }
            _ => {
                let start = i;
                while i < bytes.len()
                    && !matches!(bytes[i], b' ' | b'\t' | b'\r' | b'\n' | b'{' | b'}' | b'"')
                    && !(bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/'))
                {
                    i += 1;
                }
                if i == start {
                    return None;
                }
                tokens.push(&text[start..i]);
            }
        }
    }
    Some(tokens)
}

fn parse_overview_block(tokens: &[&str], at: &mut usize, nested: bool) -> Option<KvValue> {
    let mut items = Vec::new();
    while *at < tokens.len() {
        match tokens[*at] {
            "}" if nested => {
                *at += 1;
                return Some(KvValue::Block(items));
            }
            "{" | "}" => return None,
            key => {
                *at += 1;
                match tokens.get(*at)? {
                    &"{" => {
                        *at += 1;
                        let block = parse_overview_block(tokens, at, true)?;
                        items.push((key.to_owned(), block));
                    }
                    &"}" => return None,
                    value => {
                        *at += 1;
                        items.push((key.to_owned(), KvValue::Leaf((*value).to_owned())));
                    }
                }
            }
        }
    }
    (!nested).then_some(KvValue::Block(items))
}

/// Parse a CS2 `resource/overviews/<map>.txt` file into the radar transform,
/// optional lower-level threshold and bombsite panel positions.
fn parse_overview(text: &str) -> Option<OverviewMeta> {
    let tokens = overview_tokens(text)?;
    let mut at = 0;
    let root = parse_overview_block(&tokens, &mut at, false)?;
    let KvValue::Block(entries) = root else {
        return None;
    };
    let map = entries.iter().find_map(|(_, value)| match value {
        KvValue::Block(_) => Some(value),
        KvValue::Leaf(_) => None,
    })?;
    let number = |key: &str| -> Option<f32> {
        map.leaf(key)?
            .trim()
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())
    };
    let (x, y, scale) = (number("pos_x")?, number("pos_y")?, number("scale")?);
    if scale <= 0. {
        return None;
    }
    let lower_below = map
        .block("verticalsections")
        .and_then(|sections| sections.block("lower"))
        .and_then(|lower| lower.leaf("AltitudeMax"))
        .and_then(|value| value.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite());
    let site = |label: &'static str, key: &str| -> Option<Bombsite> {
        let x = map
            .leaf(&format!("bomb{key}_x"))?
            .trim()
            .parse::<f32>()
            .ok()?;
        let y = map
            .leaf(&format!("bomb{key}_y"))?
            .trim()
            .parse::<f32>()
            .ok()?;
        (x.is_finite() && y.is_finite()).then(|| Bombsite {
            label,
            x: 4. + x.clamp(0., 1.) * 245.,
            y: 4. + y.clamp(0., 1.) * 245.,
        })
    };
    let mut bombsites = Vec::new();
    if let Some(site) = site("A", "A") {
        bombsites.push(site);
    }
    if let Some(site) = site("B", "B") {
        bombsites.push(site);
    }
    Some(OverviewMeta {
        radar: RadarOverview {
            x,
            y,
            scale,
            lower_below,
        },
        bombsites,
    })
}

fn read_overview(dir: &Path, name: &str) -> Option<OverviewMeta> {
    let src = DirSource::new(dir);
    let pak = Vpk::open(&src, PAK01).ok()?;
    let path = format!("resource/overviews/{name}.txt");
    let bytes = pak.read_file(&src, &path).ok()?;
    let text = std::str::from_utf8(&bytes).ok()?;
    parse_overview(text)
}

static RUNTIME_DESCRIPTORS: OnceLock<Mutex<HashMap<String, &'static MapDescriptor>>> =
    OnceLock::new();

fn runtime_descriptor(
    dir: Option<&Path>,
    name: String,
    title: impl FnOnce(&str) -> String,
    radar: Option<RadarOverview>,
    bombsites: Vec<Bombsite>,
) -> &'static MapDescriptor {
    let key = match dir {
        Some(dir) => format!(
            "{}|{name}",
            dir.canonicalize()
                .unwrap_or_else(|_| dir.to_path_buf())
                .display()
        ),
        None => format!("|{name}"),
    };
    let cache = RUNTIME_DESCRIPTORS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(map) = cache.get(&key) {
        return map;
    }
    let title = title(&name);
    let map: &'static MapDescriptor = Box::leak(Box::new(MapDescriptor {
        name: Box::leak(name.into_boxed_str()),
        title: Box::leak(title.into_boxed_str()),
        radar,
        bombsites: Box::leak(bombsites.into_boxed_slice()),
    }));
    cache.insert(key, map);
    map
}

/// A skybox prefab referenced by `skybox_reference.targetMapName` (`.vmap`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrefabRef {
    /// Package path, e.g. `maps/prefabs/de_dust2/de_dust2_skybox.vpk`.
    pub vpk: String,
    /// Resource root inside the package, e.g. `maps/prefabs/de_dust2/de_dust2_skybox`.
    pub root: String,
}

impl PrefabRef {
    pub fn world_resource(&self) -> String {
        format!("{}/world.vwrld", self.root)
    }
    pub fn entities_resource(&self) -> String {
        format!("{}/entities/default_ents.vents", self.root)
    }
    pub fn default_node_prefix(&self) -> String {
        format!("{}/worldnodes/node000", self.root)
    }
}

/// Parse `skybox_reference.targetMapName` into a safe prefab VPK path and root.
pub fn parse_prefab_ref(target_map: &str) -> Result<PrefabRef> {
    let normalized = target_map.trim().replace('\\', "/");
    ensure!(
        normalized.starts_with("maps/prefabs/"),
        "Unsupported skybox prefab \"{target_map}\": expected a path under maps/prefabs/"
    );
    let stem = normalized
        .strip_suffix(".vmap")
        .with_context(|| format!("Skybox prefab \"{target_map}\" is not a .vmap path"))?;
    let components: Vec<&str> = stem.split('/').collect();
    ensure!(
        components.len() >= 4
            && components.iter().all(|c| !c.is_empty()
                && *c != "."
                && *c != ".."
                && c.len() <= MAP_NAME_MAX_LEN
                && c.bytes().all(|b| MAP_NAME_CHARS.contains(&b) || b == b'/')),
        "Unsafe skybox prefab path \"{target_map}\""
    );
    ensure!(
        stem.len() <= 512,
        "Skybox prefab path is too long: \"{target_map}\""
    );
    Ok(PrefabRef {
        vpk: format!("{stem}.vpk"),
        root: stem.to_owned(),
    })
}

impl MapDescriptor {
    /// Map package path relative to the game `csgo` folder.
    pub fn vpk_path(&self) -> String {
        format!("maps/{}.vpk", self.name)
    }
    pub fn world_resource(&self) -> String {
        format!("maps/{}/world.vwrld", self.name)
    }
    pub fn default_node_prefix(&self) -> String {
        format!("maps/{}/worldnodes/n0", self.name)
    }
    pub fn entities_resource(&self) -> String {
        format!("maps/{}/entities/default_ents.vents", self.name)
    }
    pub fn lightmap_root(&self) -> String {
        format!("maps/{}", self.name)
    }
    /// Overview metadata path inside `pak01_dir.vpk` (the transform is embedded
    /// for the standard maps, or parsed from this file for generic descriptors).
    pub fn overview_resource(&self) -> String {
        format!("resource/overviews/{}.txt", self.name)
    }
    /// Radar image candidates inside `pak01_dir.vpk`, in preference order.
    pub fn radar_texture_paths(&self) -> [String; 2] {
        [
            format!(
                "panorama/images/overheadmaps/{}_radar_psd.vtex_c",
                self.name
            ),
            format!(
                "panorama/images/overheadmaps/{}_radar_tga.vtex_c",
                self.name
            ),
        ]
    }
    pub fn lower_radar_texture_paths(&self) -> [String; 2] {
        [
            format!(
                "panorama/images/overheadmaps/{}_lower_radar_psd.vtex_c",
                self.name
            ),
            format!(
                "panorama/images/overheadmaps/{}_lower_radar_tga.vtex_c",
                self.name
            ),
        ]
    }
    /// Per-map mesh cache file name under the replay cache directory.
    pub fn cache_file_name(&self) -> String {
        format!("{}-mesh.lz4", self.name)
    }
}

/// Replay cache root (`DUST_REPLAY_CACHE_DIR`, else OS cache directory for DustReplay).
pub fn cache_dir() -> Option<PathBuf> {
    static CACHE_DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    CACHE_DIR
        .get_or_init(|| {
            if let Some(dir) = std::env::var_os("DUST_REPLAY_CACHE_DIR").filter(|v| !v.is_empty()) {
                return Some(PathBuf::from(dir));
            }
            directories::ProjectDirs::from("", "", "DustReplay")
                .map(|dirs| dirs.cache_dir().to_path_buf())
        })
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_normalized_and_traversal_is_rejected() {
        for (raw, want) in [
            ("de_dust2", "de_dust2"),
            ("  DE_DUST2  ", "de_dust2"),
            ("de_inferno.vpk", "de_inferno"),
            ("maps\\de_cache.vpk", "de_cache"),
            ("maps/de_ancient.bsp", "de_ancient"),
            ("cs_italy.VMAP", "cs_italy"),
            ("maps/de_dust2", "de_dust2"),
        ] {
            assert_eq!(normalize_name(raw).unwrap(), want, "{raw}");
        }
        // Path prefixes are reduced to their last component (still validated as a safe id).
        assert_eq!(normalize_name("de/dust2").unwrap(), "dust2");
        for bad in [
            "",
            " ",
            "../de_dust2",
            "maps/../de_dust2.vpk",
            "/etc/passwd",
            "de dust2",
            "de.dust2",
            "de_dust2!",
            "a_de_dust2_name_that_is_far_longer_than_sixty_four_characters_total_limit",
        ] {
            assert!(normalize_name(bad).is_err(), "accept {bad:?}");
        }
    }

    #[test]
    fn descriptors_expose_per_map_paths_and_overview_data() {
        let dust2 = descriptor("maps/de_dust2.vpk").unwrap();
        assert_eq!(dust2.name, "de_dust2");
        assert_eq!(dust2.vpk_path(), "maps/de_dust2.vpk");
        assert_eq!(dust2.world_resource(), "maps/de_dust2/world.vwrld");
        assert_eq!(
            dust2.entities_resource(),
            "maps/de_dust2/entities/default_ents.vents"
        );
        assert_eq!(dust2.lightmap_root(), "maps/de_dust2");
        assert_eq!(dust2.cache_file_name(), "de_dust2-mesh.lz4");
        assert_eq!(dust2.overview_resource(), "resource/overviews/de_dust2.txt");
        assert_eq!(
            dust2.radar_texture_paths(),
            [
                "panorama/images/overheadmaps/de_dust2_radar_psd.vtex_c",
                "panorama/images/overheadmaps/de_dust2_radar_tga.vtex_c"
            ]
        );
        assert_eq!(
            dust2.radar,
            Some(RadarOverview {
                x: -2476.,
                y: 3239.,
                scale: 4.4,
                lower_below: None
            })
        );
        assert_eq!(dust2.bombsites.len(), 2);

        let inferno = descriptor("DE_INFERNO").unwrap();
        assert_eq!(inferno.title, "Inferno");
        assert_eq!(inferno.vpk_path(), "maps/de_inferno.vpk");
        assert_eq!(inferno.cache_file_name(), "de_inferno-mesh.lz4");
        assert_eq!(
            inferno.radar,
            Some(RadarOverview {
                x: -2087.,
                y: 3870.,
                scale: 4.9,
                lower_below: None
            })
        );
        assert!(inferno.bombsites.is_empty());

        let nuke = descriptor("de_nuke").unwrap();
        assert_eq!(nuke.radar.unwrap().lower_below, Some(-495.));
        assert_eq!(
            nuke.lower_radar_texture_paths()[0],
            "panorama/images/overheadmaps/de_nuke_lower_radar_psd.vtex_c"
        );
        assert_ne!(dust2.cache_file_name(), inferno.cache_file_name());
        assert_ne!(dust2.radar, inferno.radar);
    }

    #[test]
    fn unknown_valid_maps_get_a_generic_descriptor() {
        let map = descriptor("de_custom_map").unwrap();
        assert_eq!(map.name, "de_custom_map");
        assert_eq!(map.title, "Custom Map");
        assert_eq!(map.vpk_path(), "maps/de_custom_map.vpk");
        assert_eq!(map.radar, None);
        assert!(map.bombsites.is_empty());
        assert!(descriptor("de_dust2").unwrap().radar.is_some());
        assert!(descriptor("../de_custom_map").is_err());
    }

    #[test]
    fn all_descriptors_are_safe_and_unique() {
        let mut names = std::collections::HashSet::new();
        for map in descriptors() {
            assert_eq!(normalize_name(map.name).unwrap(), map.name);
            assert!(names.insert(map.name), "duplicate {}", map.name);
            assert!(!map.title.is_empty());
            let radar = map
                .radar
                .expect("embedded descriptors carry overview transforms");
            assert!(radar.scale.is_finite() && radar.scale > 0.);
            assert!(radar.x.is_finite() && radar.y.is_finite());
            if let Some(lower) = radar.lower_below {
                assert!(lower.is_finite());
            }
            assert_eq!(map.vpk_path(), format!("maps/{}.vpk", map.name));
        }
        assert!(descriptors().len() >= 5);
    }

    #[test]
    fn overview_metadata_is_parsed_for_generic_maps() {
        let text = r#"
            // HLTV overview description file for de_cbble.bsp
            "de_cbble"
            {
                "material" "overviews/de_cbble"
                "pos_x" "-3615"
                "pos_y" "2712"
                "scale" "4.724792"
                "verticalsections"
                {
                    "default" { "AltitudeMax" "10000" "AltitudeMin" "-495" }
                    "lower" { "AltitudeMax" "-495" "AltitudeMin" "-10000" }
                }
                "bombA_x" "0.25"
                "bombA_y" "0.67"
                "bombB_x" "0.66"
                "bombB_y" "0.65"
            }
        "#;
        let meta = parse_overview(text).expect("valid overview");
        assert_eq!(
            meta.radar,
            RadarOverview {
                x: -3615.,
                y: 2712.,
                scale: 4.724792,
                lower_below: Some(-495.)
            }
        );
        assert_eq!(meta.bombsites.len(), 2);
        assert_eq!(meta.bombsites[0].label, "A");
        assert!((meta.bombsites[0].x - (4. + 0.25 * 245.)).abs() < 1e-4);
        assert!((meta.bombsites[0].y - (4. + 0.67 * 245.)).abs() < 1e-4);
        assert_eq!(meta.bombsites[1].label, "B");
        assert!(parse_overview(r#""de_bad" { "pos_x" "1" "pos_y" "2" }"#).is_none());
        assert!(parse_overview(r#""de_bad" { "pos_x" "1" "pos_y" "2" "scale" "0" }"#).is_none());
    }

    #[test]
    fn descriptor_for_reads_overview_from_pak01_and_degrades_without_it() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("dust-replay-map-{}-{nonce}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let overview = br#""de_cbble" {
            "pos_x" "-3615" "pos_y" "2712" "scale" "4.724792"
            "bombA_x" "0.25" "bombA_y" "0.67"
            "bombB_x" "0.66" "bombB_y" "0.65"
        }"#;
        std::fs::write(
            dir.join(PAK01),
            vpk(&[("resource/overviews/de_cbble.txt", overview)]),
        )
        .unwrap();

        let cbble = descriptor_for(&dir, "maps/de_cbble.vpk").unwrap();
        assert_eq!(cbble.name, "de_cbble");
        assert_eq!(cbble.title, "Cbble");
        assert_eq!(cbble.radar.unwrap().scale, 4.724792);
        assert_eq!(cbble.bombsites.len(), 2);
        assert_eq!(cbble.vpk_path(), "maps/de_cbble.vpk");

        let missing = descriptor_for(&dir, "de_no_overview").unwrap();
        assert_eq!(missing.name, "de_no_overview");
        assert_eq!(missing.title, "No Overview");
        assert_eq!(missing.radar, None);
        assert!(missing.bombsites.is_empty());

        // Embedded maps keep their embedded transform but pick up overview
        // bomb sites when the static table had none.
        let inferno = descriptor_for(&dir, "de_inferno").unwrap();
        assert_eq!(inferno.radar.unwrap().x, -2087.);
        assert!(inferno.bombsites.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &byte in data {
            crc ^= byte as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    fn vpk(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut rows: Vec<(&str, &str, &str, &[u8])> = files
            .iter()
            .map(|(path, data)| {
                let (dir, file) = path.rsplit_once('/').unwrap_or(("", path));
                let (name, ext) = file.rsplit_once('.').unwrap_or((file, ""));
                (ext, dir, name, *data)
            })
            .collect();
        rows.sort_by_key(|(ext, dir, name, _)| (*ext, *dir, *name));
        let cstr = |out: &mut Vec<u8>, s: &str| {
            out.extend_from_slice(s.as_bytes());
            out.push(0);
        };
        let mut tree = Vec::new();
        let mut data = Vec::new();
        let mut i = 0;
        while i < rows.len() {
            let ext = rows[i].0;
            cstr(&mut tree, ext);
            while i < rows.len() && rows[i].0 == ext {
                let dir = rows[i].1;
                cstr(&mut tree, dir);
                while i < rows.len() && rows[i].0 == ext && rows[i].1 == dir {
                    let (_, _, name, bytes) = rows[i];
                    cstr(&mut tree, name);
                    tree.extend_from_slice(&crc32(bytes).to_le_bytes());
                    tree.extend_from_slice(&0u16.to_le_bytes());
                    tree.extend_from_slice(&0x7FFFu16.to_le_bytes());
                    tree.extend_from_slice(&(data.len() as u32).to_le_bytes());
                    tree.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
                    tree.extend_from_slice(&0xFFFFu16.to_le_bytes());
                    data.extend_from_slice(bytes);
                    i += 1;
                }
                tree.push(0);
            }
            tree.push(0);
        }
        tree.push(0);
        let mut out = Vec::new();
        out.extend_from_slice(&0x55AA_1234u32.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&(tree.len() as u32).to_le_bytes());
        out.extend_from_slice(&tree);
        out.extend_from_slice(&data);
        out
    }

    #[test]
    fn skybox_prefab_references_are_parsed_and_confined() {
        let prefab = parse_prefab_ref("maps/prefabs/de_inferno/inferno_skybox.vmap").unwrap();
        assert_eq!(prefab.vpk, "maps/prefabs/de_inferno/inferno_skybox.vpk");
        assert_eq!(prefab.root, "maps/prefabs/de_inferno/inferno_skybox");
        assert_eq!(
            prefab.world_resource(),
            "maps/prefabs/de_inferno/inferno_skybox/world.vwrld"
        );
        assert_eq!(
            prefab.default_node_prefix(),
            "maps/prefabs/de_inferno/inferno_skybox/worldnodes/node000"
        );
        for bad in [
            "",
            "maps/de_dust2/de_dust2_skybox.vmap",
            "maps/prefabs/../de_dust2/de_dust2_skybox.vmap",
            "/maps/prefabs/de_dust2/de_dust2_skybox.vmap",
            "maps/prefabs/de_dust2/de_dust2_skybox.bsp",
            "maps/prefabs/De_Dust2/de_dust2_skybox.vmap",
            "maps/prefabs/de_dust2/.vmap",
        ] {
            assert!(parse_prefab_ref(bad).is_err(), "accept {bad:?}");
        }
    }
}
