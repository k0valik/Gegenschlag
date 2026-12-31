//! Corpus discovery, deterministic selection, fingerprinting and ground-truth
//! cache indexing.
//!
//! The harness reads local gitignored fixtures/reports only. Ground truth is
//! reused from existing cache directories (for example
//! `eval/gsi-analysis/final/ground-truth` or `eval/enemy-economy/ground-truth`)
//! when its source fingerprint/extractor version matches, and missing demos can
//! be extracted through the existing `validate-economy-corpus.js` parser/ground
//! truth builder via the thin CLI wrapper in
//! `crates/engine/scripts/economy-eval/extract_ground_truth_cli.mjs`.
//!
//! Cache index writes are explicit only (under `--cache-dir` or `<out>/cache`);
//! dry-run/validation never write.

use super::model::{GroundTruthDoc, OBSERVABLE_DERIVATION_VERSION};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// Cache index schema version.
pub const CACHE_INDEX_SCHEMA: &str = "economy-eval-cache-index-v1";
/// Ground-truth extractor compatibility version for cache reuse.
pub const CACHE_EXTRACTOR_VERSION: &str = "economy-groundtruth-extractor-v1";
/// Default ground-truth directory candidates relative to the repo root.
pub const DEFAULT_GROUND_TRUTH_DIRS: &[&str] = &[
    "eval/economy-eval-cache/ground-truth",
    "eval/gsi-analysis/final/ground-truth",
    "eval/enemy-economy/ground-truth",
    "eval/economy-foundation/ground-truth",
];

/// Source demo fingerprint used for cache validation.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DemoFingerprint {
    /// Demo file basename (never a full raw path in committed fixtures).
    #[serde(default)]
    pub file: String,
    /// Byte size when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Modification time in epoch milliseconds when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mtime_ms: Option<f64>,
    /// Optional content SHA-256 (computed only when `--hash-demos` is used).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

impl DemoFingerprint {
    /// Whether two fingerprints describe the same demo source version.
    pub fn matches(&self, other: &DemoFingerprint) -> bool {
        if let (Some(a), Some(b)) = (&self.sha256, &other.sha256) {
            if a != b {
                return false;
            }
        }
        if let (Some(a), Some(b)) = (self.size, other.size) {
            if a != b {
                return false;
            }
        } else if self.size.is_some() != other.size.is_some() {
            return false;
        }
        match (self.mtime_ms, other.mtime_ms) {
            (Some(a), Some(b)) => (a - b).abs() <= 2.0,
            (None, None) => true,
            _ => false,
        }
    }
}

/// Ground-truth directory `index.json` entry (shared with validate-economy-corpus.js).
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GtIndexEntry {
    /// Demo slug.
    #[serde(default)]
    pub slug: String,
    /// Demo file basename (`file` alias for older enemy-economy indexes).
    #[serde(default, alias = "file")]
    pub demo: String,
    /// Original source path (local only; never serialized into reports).
    #[serde(default)]
    pub source_path: Option<String>,
    /// Map name.
    #[serde(default)]
    pub map: Option<String>,
    /// Round count.
    #[serde(default)]
    pub rounds: Option<u32>,
    /// Player count.
    #[serde(default)]
    pub players: Option<u32>,
    /// Source mtime in epoch milliseconds.
    #[serde(default)]
    pub source_mtime_ms: Option<f64>,
    /// Source byte size.
    #[serde(default)]
    pub source_size: Option<u64>,
    /// Extraction elapsed milliseconds (not used in reports).
    #[serde(default)]
    pub elapsed_ms: Option<f64>,
    /// Optional extractor version tag written by newer builders.
    #[serde(default)]
    pub extractor_version: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct GtIndexFile {
    #[serde(default)]
    schema: String,
    #[serde(default)]
    demos: Vec<GtIndexEntry>,
}

/// Minimal entry from the synthetic GSI corpus index.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct CorpusIndexFile {
    #[serde(default)]
    demos: Vec<CorpusIndexDemo>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct CorpusIndexDemo {
    #[serde(default)]
    demo: String,
    #[serde(default)]
    map: Option<String>,
    #[serde(default)]
    fixture: Option<String>,
    #[serde(default)]
    local_steam_id: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

/// Corpus-derived metadata attached to a demo candidate.
#[derive(Clone, Debug, Default)]
pub struct CorpusDemoMeta {
    /// Session identifier (e.g. `synthetic-<slug>`).
    pub session: Option<String>,
    /// Preferred local POV identity (synthetic corpus local player).
    pub local_steam_id: Option<String>,
    /// Map override when corpus index has it.
    pub map: Option<String>,
}

/// Cache entry persisted in the explicit cache index.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CacheEntry {
    /// Demo slug.
    pub slug: String,
    /// Demo basename.
    pub demo: String,
    /// Map name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map: Option<String>,
    /// Session identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// Round count from ground truth.
    #[serde(default)]
    pub rounds: u32,
    /// Player count from ground truth.
    #[serde(default)]
    pub players: u32,
    /// Source fingerprint.
    pub fingerprint: DemoFingerprint,
    /// Ground-truth JSON filename relative to the ground-truth directory.
    pub ground_truth_file: String,
    /// Ground-truth file size in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ground_truth_size: Option<u64>,
    /// Ground-truth file mtime in epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ground_truth_mtime_ms: Option<f64>,
    /// Ground-truth content SHA-256 when indexed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ground_truth_sha256: Option<String>,
    /// Extractor version used.
    pub extractor_version: String,
    /// Causal observable derivation version.
    pub observable_version: String,
}

/// Persisted cache index (keyed by slug in a BTreeMap for deterministic output).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheIndex {
    /// Schema label.
    pub schema: String,
    /// Extractor compatibility version.
    pub extractor_version: String,
    /// Observable derivation version.
    pub observable_version: String,
    /// Entries keyed by demo slug.
    #[serde(default)]
    pub entries: BTreeMap<String, CacheEntry>,
}

/// A selected demo candidate with validated ground truth.
#[derive(Clone, Debug)]
pub struct DemoCandidate {
    /// Demo slug (sanitized basename without `.dem`).
    pub slug: String,
    /// Demo file basename.
    pub demo: String,
    /// Local demo path when present.
    pub demo_path: Option<PathBuf>,
    /// Ground-truth fixture path.
    pub ground_truth_path: PathBuf,
    /// Map name.
    pub map: Option<String>,
    /// Session identifier.
    pub session: String,
    /// Preferred local POV identity.
    pub local_steam_id: Option<String>,
    /// Known round count.
    pub rounds: u32,
    /// Known player count.
    pub players: u32,
    /// Source fingerprint.
    pub fingerprint: DemoFingerprint,
    /// Whether the GT cache was reused (fingerprint/extractor match).
    pub cache_hit: bool,
}

/// Options controlling corpus discovery/caching.
#[derive(Clone, Debug)]
pub struct DiscoveryOptions {
    /// Repository root (for defaults and extraction script path).
    pub repo_root: PathBuf,
    /// Optional explicit demos directory.
    pub demos_dir: Option<PathBuf>,
    /// Optional explicit ground-truth directory.
    pub ground_truth_dir: Option<PathBuf>,
    /// Optional synthetic corpus index path.
    pub corpus_index: Option<PathBuf>,
    /// Optional explicit cache directory.
    pub cache_dir: Option<PathBuf>,
    /// Optional explicit legacy observables JSONL path (detected/reported).
    pub observables: Option<PathBuf>,
    /// Demo substring filters (`demo`/slug/map).
    pub demo_filters: Vec<String>,
    /// Maximum number of selected demos.
    pub limit: Option<usize>,
    /// Compute demo content SHA-256 during discovery.
    pub hash_demos: bool,
    /// Ignore cache index entries and rebuild from existing files.
    pub refresh_cache: bool,
    /// Extract missing/stale ground truth through the Node builder script.
    pub extract_missing: bool,
    /// Disable cache reads/writes.
    pub no_cache: bool,
    /// Dry-run: never write or invoke extraction.
    pub read_only: bool,
}

/// Discovery statistics for reports/summaries (deterministic, no timings).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryStats {
    /// Whether an explicit cache directory was enabled.
    pub cache_enabled: bool,
    /// Cache/index hits among selected candidates.
    pub cache_hits: u64,
    /// Cache misses among selected candidates.
    pub cache_misses: u64,
    /// Extraction runs invoked in this process.
    pub extractions_invoked: u64,
    /// Demo files found in the demos directory.
    pub demo_files_found: u64,
    /// Ground-truth fixtures found in the ground-truth directory.
    pub ground_truth_fixtures_found: u64,
    /// Selected demos with validated ground truth.
    pub selected_demos: u64,
    /// Selected demo files skipped because ground truth was missing/stale.
    pub skipped_missing_ground_truth: u64,
    /// Whether the cache index was written.
    pub cache_index_written: bool,
    /// Number of cache index entries written/known.
    pub cache_entries: u64,
    /// Number of selected oracle-like regime runs? filled by harness rather than discovery.
    pub notes: Vec<String>,
}

/// Result of corpus discovery.
#[derive(Clone, Debug)]
pub struct DiscoveryResult {
    /// Validated selected demo candidates ordered deterministically by slug.
    pub candidates: Vec<DemoCandidate>,
    /// Resolved ground-truth directory.
    pub ground_truth_dir: PathBuf,
    /// Resolved demos directory.
    pub demos_dir: PathBuf,
    /// Optional legacy observables JSONL candidate path (present but unused by default).
    pub legacy_observables_path: Option<PathBuf>,
    /// Discovery/cache stats.
    pub stats: DiscoveryStats,
    /// Non-fatal warnings.
    pub warnings: Vec<String>,
    /// Validation errors (non-empty only for `--validate` or hard failures).
    pub errors: Vec<String>,
    /// Demo paths that would/did need extraction.
    pub extraction_needed: Vec<String>,
}

/// Sanitize a demo filename into the cache slug convention used by JS scripts.
pub fn sanitize_slug(text: &str) -> String {
    let stripped = text
        .strip_suffix(".dem")
        .or_else(|| text.strip_suffix(".DEM"))
        .unwrap_or(text);
    let mut out = String::new();
    let mut in_invalid_run = false;
    for ch in stripped.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
            in_invalid_run = false;
        } else if !in_invalid_run {
            out.push('_');
            in_invalid_run = true;
        }
    }
    out.truncate(100);
    out
}

/// Compute file SHA-256 streaming (bounded buffer, deterministic).
pub fn sha256_file(path: &Path) -> Result<String, String> {
    let file = File::open(path).map_err(|err| format!("open {}: {err}", path.display()))?;
    let mut reader = BufReader::new(file);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|err| format!("read {}: {err}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn mtime_ms(meta: &fs::Metadata) -> Option<f64> {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs_f64() * 1000.0)
}

/// Build a fingerprint from local file metadata (and optional content hash).
pub fn fingerprint_path(path: &Path, hash: bool) -> Result<DemoFingerprint, String> {
    let meta = fs::metadata(path).map_err(|err| format!("stat {}: {err}", path.display()))?;
    let file = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_string();
    Ok(DemoFingerprint {
        file,
        size: Some(meta.len()),
        mtime_ms: mtime_ms(&meta),
        sha256: if hash { Some(sha256_file(path)?) } else { None },
    })
}

/// Load and parse a ground-truth fixture file.
pub fn load_ground_truth(path: &Path) -> Result<GroundTruthDoc, String> {
    let text = fs::read_to_string(path).map_err(|err| format!("read {}: {err}", path.display()))?;
    let doc: GroundTruthDoc =
        serde_json::from_str(&text).map_err(|err| format!("parse {}: {err}", path.display()))?;
    if doc.rounds.is_empty() {
        return Err(format!("{} has no rounds", path.display()));
    }
    Ok(doc)
}

fn load_legacy_gt_index(gt_dir: &Path) -> BTreeMap<String, GtIndexEntry> {
    let mut out = BTreeMap::new();
    let path = gt_dir.join("index.json");
    let Ok(text) = fs::read_to_string(&path) else {
        return out;
    };
    let Ok(index) = serde_json::from_str::<GtIndexFile>(&text) else {
        return out;
    };
    for entry in index.demos {
        let slug = if entry.slug.trim().is_empty() {
            sanitize_slug(&entry.demo)
        } else {
            entry.slug.clone()
        };
        out.insert(slug, entry);
    }
    out
}

fn load_corpus_meta(repo_root: &Path, explicit: Option<&Path>) -> BTreeMap<String, CorpusDemoMeta> {
    let path = explicit
        .map(Path::to_path_buf)
        .unwrap_or_else(|| repo_root.join("eval/gsi-corpus/index.json"));
    let Ok(text) = fs::read_to_string(&path) else {
        return BTreeMap::new();
    };
    let Ok(index) = serde_json::from_str::<CorpusIndexFile>(&text) else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for demo in index.demos {
        let slug = sanitize_slug(&demo.demo);
        let session = demo
            .fixture
            .as_deref()
            .and_then(|fixture| Path::new(fixture).file_name())
            .and_then(|name| name.to_str())
            .map(str::to_string)
            .or_else(|| Some(format!("synthetic-{slug}")));
        out.insert(
            slug,
            CorpusDemoMeta {
                session,
                local_steam_id: demo.local_steam_id,
                map: demo.map,
            },
        );
    }
    out
}

fn load_cache_index(cache_dir: &Path) -> Option<CacheIndex> {
    let path = cache_dir.join("cache-index.json");
    let text = fs::read_to_string(&path).ok()?;
    serde_json::from_str::<CacheIndex>(&text).ok()
}

fn write_cache_index(cache_dir: &Path, index: &CacheIndex) -> Result<(), String> {
    fs::create_dir_all(cache_dir)
        .map_err(|err| format!("create cache dir {}: {err}", cache_dir.display()))?;
    let path = cache_dir.join("cache-index.json");
    let text = serde_json::to_string_pretty(index)
        .map_err(|err| format!("serialize cache index: {err}"))?;
    fs::write(&path, format!("{text}\n")).map_err(|err| format!("write {}: {err}", path.display()))
}

/// Invoke the Node ground-truth extractor wrapper (batch, reuses existing JS builder).
fn run_extractor(repo_root: &Path, out_dir: &Path, demo_paths: &[PathBuf]) -> Result<(), String> {
    if demo_paths.is_empty() {
        return Ok(());
    }
    let script = repo_root.join("crates/engine/scripts/economy-eval/extract_ground_truth_cli.mjs");
    if !script.is_file() {
        return Err(format!(
            "ground-truth extractor wrapper not found at {}",
            script.display()
        ));
    }
    fs::create_dir_all(out_dir)
        .map_err(|err| format!("create ground-truth dir {}: {err}", out_dir.display()))?;
    let mut command = std::process::Command::new("node");
    command.arg(&script).arg("--out-dir").arg(out_dir);
    for path in demo_paths {
        command.arg("--demo").arg(path);
    }
    let output = command
        .output()
        .map_err(|err| format!("spawn node extractor: {err}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "ground-truth extractor failed (status {:?}): {}",
            output.status.code(),
            stderr.trim()
        ));
    }
    Ok(())
}

fn resolve_ground_truth_dir(repo_root: &Path, explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = explicit {
        return Some(path.to_path_buf());
    }
    for rel in DEFAULT_GROUND_TRUTH_DIRS {
        let candidate = repo_root.join(rel);
        if candidate.is_dir() {
            let has_fixtures = fs::read_dir(&candidate)
                .map(|entries| {
                    entries.flatten().any(|entry| {
                        let name = entry.file_name();
                        let name = name.to_string_lossy();
                        name.ends_with(".json") && name != "index.json"
                    })
                })
                .unwrap_or(false);
            if has_fixtures {
                return Some(candidate);
            }
        }
    }
    None
}

fn resolve_demos_dir(repo_root: &Path, explicit: Option<&Path>) -> PathBuf {
    explicit
        .map(Path::to_path_buf)
        .unwrap_or_else(|| repo_root.join("demos"))
}

fn gt_file_valid_mtime(
    cache_entry: &CacheEntry,
    gt_meta: &fs::Metadata,
    source_fp: &DemoFingerprint,
) -> bool {
    if cache_entry.extractor_version != CACHE_EXTRACTOR_VERSION {
        return false;
    }
    if cache_entry.observable_version != OBSERVABLE_DERIVATION_VERSION {
        return false;
    }
    if cache_entry.fingerprint.file != source_fp.file {
        return false;
    }
    if !cache_entry.fingerprint.matches(source_fp) {
        return false;
    }
    match cache_entry.ground_truth_size {
        Some(expected) => expected == gt_meta.len(),
        None => false,
    }
}

/// Discover demos, validate/reuse cached ground truth and apply deterministic
/// selection/filtering/limit. If `extract_missing` and not read-only, missing
/// or stale fixtures are extracted in one batched Node invocation before
/// re-validation.
pub fn discover_corpus(options: &DiscoveryOptions) -> Result<DiscoveryResult, String> {
    let repo_root = options.repo_root.as_path();
    let demos_dir = resolve_demos_dir(repo_root, options.demos_dir.as_deref());
    let Some(ground_truth_dir) =
        resolve_ground_truth_dir(repo_root, options.ground_truth_dir.as_deref())
    else {
        return Err(format!(
            "no ground-truth directory found (tried --ground-truth-dir and: {}); pass --ground-truth-dir explicitly",
            DEFAULT_GROUND_TRUTH_DIRS.join(", ")
        ));
    };
    let cache_dir = options.cache_dir.clone();
    let cache_enabled = cache_dir.is_some() && !options.no_cache;
    let mut warnings = Vec::new();
    let mut errors = Vec::new();
    let cache_index = if cache_enabled && !options.refresh_cache {
        cache_dir.as_deref().and_then(load_cache_index)
    } else {
        None
    };
    let legacy_gt_index = load_legacy_gt_index(&ground_truth_dir);
    let corpus_meta = load_corpus_meta(repo_root, options.corpus_index.as_deref());

    // Enumerate demo files in the demos directory.
    let mut demo_files: Vec<PathBuf> = Vec::new();
    if demos_dir.is_dir() {
        let entries = fs::read_dir(&demos_dir)
            .map_err(|err| format!("read demos dir {}: {err}", demos_dir.display()))?;
        for entry in entries.flatten() {
            let path = entry.path();
            if path
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| ext.eq_ignore_ascii_case("dem"))
                .unwrap_or(false)
            {
                demo_files.push(path);
            }
        }
    }
    demo_files.sort();
    let demo_files_found = demo_files.len() as u64;

    // Enumerate ground-truth fixtures in the ground-truth directory.
    let mut gt_files: BTreeMap<String, PathBuf> = BTreeMap::new();
    if ground_truth_dir.is_dir() {
        let entries = fs::read_dir(&ground_truth_dir).map_err(|err| {
            format!(
                "read ground truth dir {}: {err}",
                ground_truth_dir.display()
            )
        })?;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if name == "index.json" {
                continue;
            }
            let slug = sanitize_slug(name.trim_end_matches(".json"));
            gt_files.insert(slug, path);
        }
    }
    let ground_truth_fixtures_found = gt_files.len() as u64;

    struct CandidateBase {
        slug: String,
        demo: String,
        demo_path: Option<PathBuf>,
        map: Option<String>,
        session: String,
        local_steam_id: Option<String>,
        fingerprint: DemoFingerprint,
    }

    let mut bases: Vec<CandidateBase> = Vec::new();
    if !demo_files.is_empty() {
        for path in demo_files {
            let file = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default()
                .to_string();
            let slug = sanitize_slug(&file);
            let meta = corpus_meta.get(&slug).cloned().unwrap_or_default();
            let legacy = legacy_gt_index.get(&slug);
            let map = meta
                .map
                .or_else(|| legacy.and_then(|entry| entry.map.clone()));
            let session = meta
                .session
                .or_else(|| legacy_gt_index.contains_key(&slug).then(|| slug.clone()))
                .unwrap_or_else(|| slug.clone());
            let fingerprint = fingerprint_path(&path, options.hash_demos)?;
            bases.push(CandidateBase {
                slug,
                demo: file,
                demo_path: Some(path),
                map,
                session,
                local_steam_id: meta.local_steam_id,
                fingerprint,
            });
        }
    } else {
        // Fallback: use cached ground-truth fixtures directly when no raw demos are present.
        for (slug, path) in &gt_files {
            let legacy = legacy_gt_index.get(slug);
            let meta = corpus_meta.get(slug).cloned().unwrap_or_default();
            let demo = legacy
                .map(|entry| entry.demo.clone())
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| format!("{slug}.dem"));
            let fingerprint = DemoFingerprint {
                file: demo.clone(),
                size: legacy.and_then(|entry| entry.source_size),
                mtime_ms: legacy.and_then(|entry| entry.source_mtime_ms),
                sha256: None,
            };
            let map = meta
                .map
                .or_else(|| legacy.and_then(|entry| entry.map.clone()));
            let session = meta.session.unwrap_or_else(|| slug.clone());
            let _ = path;
            bases.push(CandidateBase {
                slug: slug.clone(),
                demo,
                demo_path: None,
                map,
                session,
                local_steam_id: meta.local_steam_id,
                fingerprint,
            });
        }
    }
    bases.sort_by(|a, b| a.slug.cmp(&b.slug));

    // Deterministic substring filters and limit.
    let filters: Vec<String> = options
        .demo_filters
        .iter()
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
        .collect();
    if !filters.is_empty() {
        bases.retain(|base| {
            let haystack = format!(
                "{} {} {}",
                base.demo,
                base.slug,
                base.map.clone().unwrap_or_default()
            )
            .to_ascii_lowercase();
            filters.iter().any(|filter| haystack.contains(filter))
        });
    }
    if let Some(limit) = options.limit {
        bases.truncate(limit);
    }

    // Validate/reuse ground truth; collect misses.
    struct Validated {
        candidate: DemoCandidate,
        gt_size: Option<u64>,
        gt_mtime_ms: Option<f64>,
    }
    let mut validated: Vec<Validated> = Vec::new();
    let mut cache_hits = 0u64;
    let mut cache_misses = 0u64;
    let mut missing: Vec<CandidateBase> = Vec::new();
    let mut skipped_count = 0u64;
    let mut extraction_needed: Vec<String> = Vec::new();

    for base in bases {
        let gt_path = ground_truth_dir.join(format!("{}.json", base.slug));
        let gt_meta = fs::metadata(&gt_path).ok();
        let mut hit = false;
        let mut reason = String::new();
        if let Some(meta) = gt_meta.as_ref() {
            if let Some(cache_entry) = cache_index
                .as_ref()
                .and_then(|index| index.entries.get(&base.slug))
            {
                if gt_file_valid_mtime(cache_entry, meta, &base.fingerprint) {
                    hit = true;
                } else {
                    reason = "cache index entry stale/version mismatch".to_string();
                }
            } else if let Some(legacy) = legacy_gt_index.get(&base.slug) {
                let version_ok = legacy
                    .extractor_version
                    .as_deref()
                    .map(|version| version == CACHE_EXTRACTOR_VERSION)
                    .unwrap_or(true);
                let size_ok = match (legacy.source_size, base.fingerprint.size) {
                    (Some(a), Some(b)) => a == b,
                    (None, _) | (_, None) => true,
                };
                let mtime_ok = match (legacy.source_mtime_ms, base.fingerprint.mtime_ms) {
                    (Some(a), Some(b)) => (a - b).abs() <= 2.0,
                    (None, _) | (_, None) => true,
                };
                if version_ok && size_ok && mtime_ok {
                    hit = true;
                } else {
                    reason = "legacy ground-truth index fingerprint mismatch".to_string();
                }
            } else {
                // Existing fixture without index metadata: accept when no demo source
                // staleness can be established.
                if base.demo_path.is_none() {
                    hit = true;
                } else {
                    reason = "ground-truth fixture has no matching index entry".to_string();
                }
            }
        } else {
            reason = "ground-truth fixture missing".to_string();
        }
        if hit {
            cache_hits += 1;
            let meta = gt_meta.expect("hit implies existing gt metadata");
            let gt_mtime = mtime_ms(&meta);
            let legacy = legacy_gt_index.get(&base.slug);
            let candidate = DemoCandidate {
                slug: base.slug.clone(),
                demo: base.demo.clone(),
                demo_path: base.demo_path.clone(),
                ground_truth_path: gt_path,
                map: base.map.clone(),
                session: base.session.clone(),
                local_steam_id: base.local_steam_id.clone(),
                rounds: legacy.and_then(|entry| entry.rounds).unwrap_or(0),
                players: legacy.and_then(|entry| entry.players).unwrap_or(0),
                fingerprint: base.fingerprint.clone(),
                cache_hit: true,
            };
            validated.push(Validated {
                candidate,
                gt_size: Some(meta.len()),
                gt_mtime_ms: gt_mtime,
            });
        } else {
            cache_misses += 1;
            if base.demo_path.is_none() {
                warnings.push(format!(
                    "skipping cached fixture {} without ground truth ({reason})",
                    base.slug
                ));
                skipped_count += 1;
            } else {
                extraction_needed.push(base.demo.clone());
                missing.push(base);
            }
        }
    }

    let mut extractions_invoked = 0u64;
    if !missing.is_empty() {
        if options.extract_missing && !options.read_only {
            let paths: Vec<PathBuf> = missing
                .iter()
                .filter_map(|base| base.demo_path.clone())
                .collect();
            run_extractor(repo_root, &ground_truth_dir, &paths)?;
            extractions_invoked = paths.len() as u64;
            // Re-validate after extraction.
            let refreshed_legacy = load_legacy_gt_index(&ground_truth_dir);
            for base in missing {
                let gt_path = ground_truth_dir.join(format!("{}.json", base.slug));
                let Ok(meta) = fs::metadata(&gt_path) else {
                    warnings.push(format!(
                        "extractor did not produce ground truth for {}",
                        base.demo
                    ));
                    skipped_count += 1;
                    continue;
                };
                let legacy = refreshed_legacy.get(&base.slug);
                let candidate = DemoCandidate {
                    slug: base.slug.clone(),
                    demo: base.demo.clone(),
                    demo_path: base.demo_path.clone(),
                    ground_truth_path: gt_path,
                    map: base
                        .map
                        .clone()
                        .or_else(|| legacy.and_then(|entry| entry.map.clone())),
                    session: base.session.clone(),
                    local_steam_id: base.local_steam_id.clone(),
                    rounds: legacy.and_then(|entry| entry.rounds).unwrap_or(0),
                    players: legacy.and_then(|entry| entry.players).unwrap_or(0),
                    fingerprint: base.fingerprint.clone(),
                    cache_hit: false,
                };
                validated.push(Validated {
                    candidate,
                    gt_size: Some(meta.len()),
                    gt_mtime_ms: mtime_ms(&meta),
                });
            }
        } else {
            for base in &missing {
                let msg = format!(
                    "missing/stale ground truth for {} (pass --extract-missing to build it)",
                    base.demo
                );
                if options.read_only {
                    warnings.push(msg);
                } else {
                    warnings.push(format!("skipping {msg}"));
                }
                skipped_count += 1;
            }
            let _ = &mut errors;
        }
    }
    validated.sort_by(|a, b| a.candidate.slug.cmp(&b.candidate.slug));
    let candidates: Vec<DemoCandidate> = validated.iter().map(|v| v.candidate.clone()).collect();

    let mut stats = DiscoveryStats {
        cache_enabled,
        cache_hits,
        cache_misses,
        extractions_invoked,
        demo_files_found,
        ground_truth_fixtures_found,
        selected_demos: candidates.len() as u64,
        skipped_missing_ground_truth: skipped_count,
        cache_index_written: false,
        cache_entries: 0,
        notes: Vec::new(),
    };

    // Write explicit cache index when enabled and not read-only.
    if cache_enabled && !options.read_only {
        let cache_dir = cache_dir.as_ref().expect("cache_enabled implies cache_dir");
        let mut index = CacheIndex {
            schema: CACHE_INDEX_SCHEMA.to_string(),
            extractor_version: CACHE_EXTRACTOR_VERSION.to_string(),
            observable_version: OBSERVABLE_DERIVATION_VERSION.to_string(),
            entries: BTreeMap::new(),
        };
        if !options.refresh_cache {
            if let Some(existing) = cache_index.as_ref() {
                index.entries = existing.entries.clone();
            }
        }
        for entry in &validated {
            let candidate = &entry.candidate;
            let gt_sha = sha256_file(&candidate.ground_truth_path).ok();
            index.entries.insert(
                candidate.slug.clone(),
                CacheEntry {
                    slug: candidate.slug.clone(),
                    demo: candidate.demo.clone(),
                    map: candidate.map.clone(),
                    session: Some(candidate.session.clone()),
                    rounds: candidate.rounds,
                    players: candidate.players,
                    fingerprint: candidate.fingerprint.clone(),
                    ground_truth_file: format!("{}.json", candidate.slug),
                    ground_truth_size: entry.gt_size,
                    ground_truth_mtime_ms: entry.gt_mtime_ms,
                    ground_truth_sha256: gt_sha,
                    extractor_version: CACHE_EXTRACTOR_VERSION.to_string(),
                    observable_version: OBSERVABLE_DERIVATION_VERSION.to_string(),
                },
            );
        }
        write_cache_index(cache_dir, &index)?;
        stats.cache_index_written = true;
        stats.cache_entries = index.entries.len() as u64;
    }

    let legacy_observables_path = if let Some(explicit) = options.observables.as_ref() {
        Some(explicit.clone())
    } else {
        let candidates = [
            repo_root.join("eval/enemy-economy/observables.jsonl"),
            repo_root.join("eval/economy-eval-cache/observables.jsonl"),
        ];
        candidates.into_iter().find(|path| path.is_file())
    };

    Ok(DiscoveryResult {
        candidates,
        ground_truth_dir,
        demos_dir,
        legacy_observables_path,
        stats,
        warnings,
        errors,
        extraction_needed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_matches_js_sanitizer_rules() {
        assert_eq!(
            sanitize_slug("match730_003860374435231957270_0434476988_272.dem"),
            "match730_003860374435231957270_0434476988_272"
        );
        assert_eq!(sanitize_slug("g2 vs ninjas (m1).dem"), "g2_vs_ninjas_m1_");
        assert_eq!(sanitize_slug("Šablóna.dem"), "_abl_na");
    }

    #[test]
    fn fingerprint_matches_tolerance_and_size() {
        let a = DemoFingerprint {
            file: "x.dem".into(),
            size: Some(100),
            mtime_ms: Some(1000.0),
            sha256: None,
        };
        let b = DemoFingerprint {
            mtime_ms: Some(1001.0),
            ..a.clone()
        };
        assert!(a.matches(&b));
        let c = DemoFingerprint {
            size: Some(101),
            ..a.clone()
        };
        assert!(!a.matches(&c));
        let d = DemoFingerprint {
            sha256: Some("aa".into()),
            ..a.clone()
        };
        let e = DemoFingerprint {
            sha256: Some("bb".into()),
            ..a.clone()
        };
        assert!(!d.matches(&e));
    }

    #[test]
    fn legacy_ground_truth_index_parses_current_fixture_dir() {
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .map(Path::to_path_buf)
            .expect("repo root");
        let dir = repo.join("eval/gsi-analysis/final/ground-truth");
        if !dir.is_dir() || !repo.join("demos").is_dir() {
            return;
        }
        let options = DiscoveryOptions {
            repo_root: repo,
            demos_dir: None,
            ground_truth_dir: Some(dir),
            corpus_index: None,
            cache_dir: None,
            observables: None,
            demo_filters: vec![],
            limit: Some(1),
            hash_demos: false,
            refresh_cache: false,
            extract_missing: false,
            no_cache: true,
            read_only: true,
        };
        let result = discover_corpus(&options).expect("discover current corpus");
        assert_eq!(result.candidates.len(), 1);
        assert!(result.candidates[0].cache_hit);
        assert!(result.candidates[0].ground_truth_path.is_file());
        assert!(!result.stats.cache_index_written);
    }
}
