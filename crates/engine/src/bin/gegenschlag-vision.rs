//! Headless OCR-token segmentation/extraction CLI (`gegenschlag-vision`).
//!
//! Pure, local-only and model-free: consumes raw OCR JSON produced by the
//! external validation probe (`scripts/ocr/probe`) or synthetic fixtures and
//! emits structured killfeed/scoreboard extraction with provenance/warnings.
//! No image decoding, OCR/model runtime or network dependencies exist in the
//! default workspace/engine binary.

use gegenschlag_engine::core::identity::{
    IdentityResolution, IdentityResolver, IdentitySide, MAX_CANDIDATES,
};
use gegenschlag_engine::core::vision::icon::{
    validate_icon_manifest, GrayImage, IconTemplateManifest,
};
use gegenschlag_engine::core::vision::icon_extract::{
    ensure_icon_cache, extract_all as extract_killfeed_icons, IconManifest,
};
use gegenschlag_engine::core::vision::killfeed::{
    extract_killfeed, KillfeedConfig, KillfeedExtraction,
};
use gegenschlag_engine::core::vision::killfeed_detector::{
    attach_roi_origin, detect_frame_image as detect_killfeed_frame, DetectorConfig, DetectorImage,
    DetectorPixelFormat, ALGO_VERSION as DETECTOR_ALGO_VERSION,
    DEFAULT_CHANGE_THRESHOLD as KILLFEED_DEFAULT_CHANGE_THRESHOLD,
    DEFAULT_PRESENCE_THRESHOLD as KILLFEED_DEFAULT_PRESENCE_THRESHOLD,
};
use gegenschlag_engine::core::vision::killfeed_ocr::{
    parse_raw_ocr_cache_entry, KillfeedOcrPlanner, KillfeedOcrPlannerConfig, RawOcrCacheEntry,
    RawOcrCacheKey, RowStripInput, SeedClusterInput, ROLE_SEMANTICS,
};
use gegenschlag_engine::core::vision::killfeed_pipeline::{
    process_frame as process_killfeed_stage1_2, PipelineConfig as KillfeedPipelineConfig,
    ALGO_VERSION as PIPELINE_ALGO_VERSION, STAGE_BOUNDARY as PIPELINE_STAGE_BOUNDARY,
};
use gegenschlag_engine::core::vision::killfeed_segment::{
    RgbImage as SegmentRgbImage, SegmentConfig, SegmentRect, SegmentRowOutput, SegmentSession,
    SegmentTemplate, ALGO_VERSION as SEGMENT_ALGO_VERSION, ASSISTER_IS_NOT_KILLER,
    ASSISTS_PAY_KILL_REWARD, ECONOMY_INFERRED, SCHEMA_VERSION as SEGMENT_SCHEMA_VERSION,
    STAGE_BOUNDARY as SEGMENT_STAGE_BOUNDARY,
};
use gegenschlag_engine::core::vision::layout::RoiProfile;
use gegenschlag_engine::core::vision::name_cluster::NameImage;
use gegenschlag_engine::core::vision::ocr::{OcrBbox, OcrToken};
use gegenschlag_engine::core::vision::scoreboard::{
    extract_scoreboard_with_resolver, ScoreboardConfig, ScoreboardExtraction,
};
use gegenschlag_engine::core::vision::scoreboard_detector::{
    detect_image as detect_scoreboard_image, ScoreboardDetectorConfig, ScoreboardImage,
    ScoreboardInputKind, ScoreboardPixelFormat, DEFAULT_PRESENCE_THRESHOLD,
    SCOREBOARD_DETECTOR_ALGO_VERSION,
};
use gegenschlag_engine::core::vision::{
    Frame, ObservationBatch, VisionObservation, VisionValidationLimits,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{self, Read};

fn usage() -> ! {
    eprintln!(
        "usage: gegenschlag-vision <command> [options]\n\
commands:\n\
  segment --kind killfeed|scoreboard|auto --ocr <path|-> [options]\n\
  bridge --kind killfeed|scoreboard|auto --ocr <path|-> --observed-at-ms N [options]\n\
  identity --roster <path> --text <text> [--side CT|T]\n\
  roi --width N --height N [--layout <profile>]\n\
  icon-check --manifest <path>\n\
  scoreboard-detect --input <path|-> --width N --height N [options]\n\
  killfeed-detect --input <path|-> --width N --height N [options]\n\
  killfeed-ocr-plan --input <path|-> --width N --height N --plan <path|-> [options]\n\
  killfeed-segment --input <path|-> --plan <path|-> [options]\n\
  killfeed-stage1-2 --input <path|-> --plan <path|-> [options]\n\
  icon-extract --game-dir <path> --cache-dir <path> [--max-icons N]\n\
  icon-cache-ensure --game-dir <path> --cache-root <path> [--force]\n\
segment options:\n\
  --width N --height N            override frame dimensions\n\
  --ocr-offset X,Y                translate OCR boxes (crop-local OCR input)\n\
  --layout <profile>              default|cs2-16x9-normalized-v1 or JSON file\n\
  --roster <path>                 JSON roster/allplayers for identity resolution\n\
  --min-token-conf F --min-row-conf F\n\
  --no-roi-filter                 keep tokens outside the profile ROI (killfeed)\n\
  --pretty | --compact            output formatting (pretty default)\n\
  --output <path>                 write JSON to file instead of stdout\n\
bridge additional options (pure core; no model/network/engine required):\n\
  --seq N                         ObservationBatch seq (default 1)\n\
  --observed-at-ms N              epoch-ms observation timestamp (required)\n\
  --source <name>                 batch source (default local-ocr, max 64 chars)\n\
  --frame-id N --captured-at-ms N optional frame metadata (must be paired)\n\
  --round N [--moment <label>]    include economy.observe-compatible visionBatches payload\n\
  --model-version <label>         optional OCR model/version metadata label\n\
scoreboard-detect options (offline raw-pixel eval/dev seam; no image decoder):\n\
  --input <path|->                raw row-major pixel bytes (file or stdin)\n\
  --width N --height N            exact image dimensions (both > 0)\n\
  --format rgb8|gray8             raw pixel layout (default rgb8; rgb8=3 B/px, gray8=1 B/px)\n\
  --input-kind auto|roi|fullframe input mode (default auto; same as Python detector)\n\
  --roi-origin X,Y                source-frame ROI origin for roi mode (default 0,0)\n\
  --presence-threshold F          presence score threshold (default 0.50)\n\
  --pretty | --compact            output formatting (pretty default)\n\
  --output <path>                 write JSON to file instead of stdout\n\
scoreboard-detect output schemaVersion=1:\n\
  {{schemaVersion, algoVersion, tool, input:{{width,height,format,bytes,inputKind,\n\
   roiOrigin:{{x,y}},presenceThreshold}}, detection:<ScoreboardImageDetection>, runtimeMs}}\n\
  Raw bytes are width*height*channels, row-major, origin top-left, no padding.\n\
  Expected byte length is validated; mismatches exit non-zero with an error.\n\
killfeed-detect options (offline raw-pixel Stage 1A prepass eval seam; no image decoder):\n\
  --input <path|->                raw row-major pixel bytes (file or stdin)\n\
  --width N --height N            exact ROI dimensions (both > 0)\n\
  --format rgb8|gray8             raw pixel layout (default rgb8; rgb8=3 B/px, gray8=1 B/px)\n\
  --roi-origin X,Y                source-frame ROI origin for rectSource mapping (default 0,0)\n\
  --presence-threshold F          presence score threshold 0..1 (default 0.35)\n\
  --change-threshold F            change score threshold 0..1 (default 0.25)\n\
  --pretty | --compact            output formatting (pretty default)\n\
  --output <path>                 write JSON to file instead of stdout\n\
killfeed-detect output schemaVersion=1:\n\
  {{schemaVersion, algoVersion, tool, input:{{width,height,format,bytes,roiOrigin,\n\
   presenceThreshold,changeThreshold}}, detection:<KillfeedFrameDetection>, runtimeMs}}\n\
  Rows carry ROI-local rectLocal and source-frame rectSource; signatures/fingerprints,\n\
  slotScores, features, quality, presence score/confidence/level. Pure prepass only\n\
  (no OCR/icons/network/files): high-recall gate with conservative low-confidence rows.\n\
killfeed-ocr-plan options (offline raw-pixel + JSON eval seam; no image decoder):\n\
  --input <path|->                raw row-major pixel bytes (file or stdin)\n\
  --width N --height N            exact source image dimensions (both > 0)\n\
  --format rgb8|gray8             raw pixel layout (default rgb8)\n\
  --plan <path|->                 JSON plan (input schema killfeed-ocr-plan-input-v1)\n\
  --pretty | --compact            output formatting (pretty default)\n\
  --output <path>                 write JSON to file instead of stdout\n\
  Plan JSON: {{schema,schemaVersion,config?,rows:[RowStripInput],seedClusters?:\n\
    [{{sessionId,seed}}],rawCache?:[RawOcrCacheEntry],ocrResults?:\n\
    [{{taskId?|stripId?|normalizedDigest?,raw?:probeJSON,error?:string}}]}}\n\
  config is recursively merged over KillfeedOcrPlannerConfig defaults.\n\
  Rows accept legacy roleBoxes.assister or roleBoxes.assisters[]; distinct role\n\
  keys are killer/assister/assister2/.../victim (assisters never become killer).\n\
  Output schemaVersion=1 envelope: {{schemaVersion,algoVersion,input,ocrCacheKey,\n\
    roleSemantics,plan:{{stripRecords,rawRecords,batchPlan,rawCacheEntries,\n\
    pendingTasks,summary}},normalizedStrips:[{{stripId,digest,info,luminanceSha256}}],\n\
    runtimeMs}}. Raw OCR text/evidence stays separate from strips; no resolution or\n\
  economy fields are produced by this pure planning stage.\n\
killfeed-segment options (offline raw-pixel + JSON eval seam; no image decoder):\n\
  --input <path|->                raw concatenated buffers (rows RGB8 + template gray8)\n\
  --plan <path|->                 JSON plan (input schema killfeed-segment-input-v1)\n\
  --pretty | --compact            output formatting (pretty default)\n\
  --output <path>                 write JSON to file instead of stdout\n\
  Plan JSON: {{schema,schemaVersion,config?,templates:[{{rawIconId,iconClass?,...:\n\
    canonicalWeaponId,semanticGroup,modifierFlags,isKnife,isWeapon,isModifier,\n\
    isEnvironment,isAssistMarker,meaning?,width,height,offset,length?}}],rows:[{{key?,\n\
    width,height,offset,length?,expectedIconHeight?,rectLocal?,rectSource?,quality?}}]}}\n\
  Raw byte ranges are offsets into --input; row buffers are width*height*3 RGB8,\n\
  template buffers width*height gray8. Output schemaVersion=1 envelope:\n\
  {{schemaVersion,algoVersion,stageBoundary,tool,input,rowKeys,semantics,rows,runtimeMs}}\n\
  with row-local rectRow plus mapped rectRoi/rectSource when plan row rect metadata\n\
  is supplied; roles/icons/assistMarkers stay separate, unknown/ambiguous preserved.\n\
killfeed-stage1-2 options (combined Stage 1A prepass -> Stage 2 row segmentation):\n\
  --input <path|->                raw concatenated buffers (templates gray8 + ROI pixels)\n\
  --plan <path|->                 JSON plan (input schema killfeed-stage1-2-input-v1)\n\
  --pretty | --compact            output formatting (pretty default)\n\
  --output <path>                 write JSON to file instead of stdout\n\
  Plan JSON: {{schema,schemaVersion,roiOrigin:{{x,y}},config?{{detector?,segment?}},\n\
    templates:[same SegmentTemplate fields + width/height/offset/length],\n\
    roi:{{width,height,format:rgb8|gray8,offset,length?}}}}\n\
  Raw offsets index --input; ROI bytes are width*height*channels at roi.offset.\n\
  Output schemaVersion=1 envelope: {{schemaVersion,algoVersion,stageBoundary,tool,input,\n\
    semantics,detection,slotScores,rows,runtimeMs}}. Stage 1 row bands are cropped and\n\
  passed to Stage 2 with row-local rectRow mapped to rectRoi/rectSource; semantics\n\
  match killfeed-segment (assister != killer, no economy/reward inference, icons optional).\n\
icon-extract options (local-only VPK -> gitignored icon cache/output; no network):\n\
  --game-dir <path>               CS2 game directory containing csgo/pak01_dir.vpk\n\
  --cache-dir <path>              output cache directory (manifest.json + PNGs)\n\
  --max-icons N                   optional asset cap (eval only)\n\
  --output <path>                 optional JSON summary output path instead of stdout\n\
  --pretty | --compact            output formatting (pretty default)\n\
icon-cache-ensure options (versioned local cache keyed by build/VPK/taxonomy):\n\
  --game-dir <path>               CS2 game directory\n\
  --cache-root <path>             cache root; keyed subdir is reused if valid\n\
  --force                         re-extract even when cache validates\n\
  --pretty | --compact            output formatting (pretty default)"
    );
    std::process::exit(2);
}

#[derive(Default)]
struct Args {
    kind: Option<String>,
    ocr: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    offset: (f32, f32),
    layout: Option<String>,
    roster: Option<String>,
    min_token_conf: Option<f32>,
    min_row_conf: Option<f32>,
    no_roi_filter: bool,
    pretty: bool,
    output: Option<String>,
    text: Option<String>,
    side: Option<String>,
    manifest: Option<String>,
    seq: Option<u64>,
    observed_at_ms: Option<u64>,
    source: Option<String>,
    frame_id: Option<u64>,
    captured_at_ms: Option<u64>,
    round: Option<u32>,
    moment: Option<String>,
    model_version: Option<String>,
    input: Option<String>,
    format: Option<String>,
    input_kind: Option<String>,
    roi_origin: Option<(i64, i64)>,
    presence_threshold: Option<f64>,
    change_threshold: Option<f64>,
    plan: Option<String>,
    game_dir: Option<String>,
    max_icons: Option<usize>,
    cache_root: Option<String>,
    cache_dir: Option<String>,
    force: bool,
}
fn parse_args(argv: &[String]) -> Args {
    let mut a = Args {
        pretty: true,
        ..Args::default()
    };
    let mut i = 0;
    while i < argv.len() {
        let arg = argv[i].as_str();
        let next = |i: usize| -> String {
            argv.get(i + 1).cloned().unwrap_or_else(|| {
                eprintln!("missing value for {arg}");
                usage();
            })
        };
        match arg {
            "--kind" => {
                a.kind = Some(next(i));
                i += 2;
            }
            "--ocr" => {
                a.ocr = Some(next(i));
                i += 2;
            }
            "--width" => {
                a.width = Some(parse_u32(&next(i)));
                i += 2;
            }
            "--height" => {
                a.height = Some(parse_u32(&next(i)));
                i += 2;
            }
            "--ocr-offset" => {
                let v = next(i);
                let parts: Vec<&str> = v.split(',').collect();
                if parts.len() != 2 {
                    eprintln!("--ocr-offset expects X,Y");
                    usage();
                }
                a.offset = (parse_f32(parts[0]), parse_f32(parts[1]));
                i += 2;
            }
            "--layout" => {
                a.layout = Some(next(i));
                i += 2;
            }
            "--roster" => {
                a.roster = Some(next(i));
                i += 2;
            }
            "--min-token-conf" => {
                a.min_token_conf = Some(parse_f32(&next(i)));
                i += 2;
            }
            "--min-row-conf" => {
                a.min_row_conf = Some(parse_f32(&next(i)));
                i += 2;
            }
            "--no-roi-filter" => {
                a.no_roi_filter = true;
                i += 1;
            }
            "--pretty" => {
                a.pretty = true;
                i += 1;
            }
            "--compact" => {
                a.pretty = false;
                i += 1;
            }
            "--output" => {
                a.output = Some(next(i));
                i += 2;
            }
            "--text" => {
                a.text = Some(next(i));
                i += 2;
            }
            "--side" => {
                a.side = Some(next(i));
                i += 2;
            }
            "--manifest" => {
                a.manifest = Some(next(i));
                i += 2;
            }
            "--seq" => {
                a.seq = Some(parse_u64(&next(i)));
                i += 2;
            }
            "--observed-at-ms" => {
                a.observed_at_ms = Some(parse_u64(&next(i)));
                i += 2;
            }
            "--source" => {
                a.source = Some(next(i));
                i += 2;
            }
            "--frame-id" => {
                a.frame_id = Some(parse_u64(&next(i)));
                i += 2;
            }
            "--captured-at-ms" => {
                a.captured_at_ms = Some(parse_u64(&next(i)));
                i += 2;
            }
            "--round" => {
                a.round = Some(parse_u32(&next(i)));
                i += 2;
            }
            "--moment" => {
                a.moment = Some(next(i));
                i += 2;
            }
            "--model-version" => {
                a.model_version = Some(next(i));
                i += 2;
            }
            "--input" => {
                a.input = Some(next(i));
                i += 2;
            }
            "--format" => {
                a.format = Some(next(i));
                i += 2;
            }
            "--input-kind" => {
                a.input_kind = Some(next(i));
                i += 2;
            }
            "--roi-origin" => {
                let v = next(i);
                let parts: Vec<&str> = v.split(',').collect();
                if parts.len() != 2 {
                    eprintln!("--roi-origin expects X,Y");
                    usage();
                }
                a.roi_origin = Some((parse_i64(parts[0]), parse_i64(parts[1])));
                i += 2;
            }
            "--presence-threshold" => {
                a.presence_threshold = Some(parse_f64(&next(i)));
                i += 2;
            }
            "--change-threshold" => {
                a.change_threshold = Some(parse_f64(&next(i)));
                i += 2;
            }
            "--plan" => {
                a.plan = Some(next(i));
                i += 2;
            }
            "--game-dir" => {
                a.game_dir = Some(next(i));
                i += 2;
            }
            "--max-icons" => {
                a.max_icons = Some(parse_u64(&next(i)) as usize);
                i += 2;
            }
            "--cache-root" => {
                a.cache_root = Some(next(i));
                i += 2;
            }
            "--cache-dir" => {
                a.cache_dir = Some(next(i));
                i += 2;
            }
            "--force" => {
                a.force = true;
                i += 1;
            }
            "--help" | "-h" => usage(),
            other => {
                eprintln!("unknown option: {other}");
                usage();
            }
        }
    }
    a
}

fn parse_u32(s: &str) -> u32 {
    s.parse().unwrap_or_else(|_| {
        eprintln!("invalid integer: {s}");
        usage();
    })
}

fn parse_f32(s: &str) -> f32 {
    s.parse().unwrap_or_else(|_| {
        eprintln!("invalid number: {s}");
        usage();
    })
}

fn parse_u64(s: &str) -> u64 {
    s.parse().unwrap_or_else(|_| {
        eprintln!("invalid unsigned integer: {s}");
        usage();
    })
}

fn parse_i64(s: &str) -> i64 {
    s.parse().unwrap_or_else(|_| {
        eprintln!("invalid signed integer: {s}");
        usage();
    })
}

fn parse_f64(s: &str) -> f64 {
    s.parse().unwrap_or_else(|_| {
        eprintln!("invalid number: {s}");
        usage();
    })
}

struct OcrInput {
    tokens: Vec<OcrToken>,
    frame_width: u32,
    frame_height: u32,
    source: String,
}

fn read_bytes(path: &str) -> Result<Vec<u8>, String> {
    if path == "-" {
        let mut bytes = Vec::new();
        io::stdin()
            .read_to_end(&mut bytes)
            .map_err(|e| format!("stdin read failed: {e}"))?;
        Ok(bytes)
    } else {
        fs::read(path).map_err(|e| format!("failed to read {path}: {e}"))
    }
}

fn read_text(path: &str) -> Result<String, String> {
    if path == "-" {
        let mut s = String::new();
        io::stdin()
            .read_to_string(&mut s)
            .map_err(|e| format!("stdin read failed: {e}"))?;
        Ok(s)
    } else {
        fs::read_to_string(path).map_err(|e| format!("failed to read {path}: {e}"))
    }
}

fn parse_ocr_json(text: &str, offset: (f32, f32)) -> Result<OcrInput, String> {
    let value: Value = serde_json::from_str(text).map_err(|e| format!("invalid OCR JSON: {e}"))?;
    let results = if let Some(arr) = value.as_array() {
        arr.as_slice()
    } else if let Some(arr) = value.get("results").and_then(Value::as_array) {
        arr.as_slice()
    } else if let Some(arr) = value.get("tokens").and_then(Value::as_array) {
        arr.as_slice()
    } else if let Some(obj) = value.get("observations").and_then(Value::as_array) {
        obj.as_slice()
    } else {
        return Err("OCR JSON must have `results` array (probe output) or be an array".to_string());
    };
    let mut tokens = Vec::new();
    for (idx, item) in results.iter().enumerate() {
        let text = item
            .get("text")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("result[{idx}] missing text"))?
            .to_string();
        let confidence = item
            .get("confidence")
            .or_else(|| item.get("score"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0) as f32;
        let bbox_val = item
            .get("bbox")
            .or_else(|| item.get("box"))
            .ok_or_else(|| format!("result[{idx}] missing bbox"))?;
        let bbox = if let Some(obj) = bbox_val.as_object() {
            let x = obj.get("x").and_then(Value::as_f64).unwrap_or(0.0) as f32;
            let y = obj.get("y").and_then(Value::as_f64).unwrap_or(0.0) as f32;
            let w = obj
                .get("w")
                .or_else(|| obj.get("width"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0) as f32;
            let h = obj
                .get("h")
                .or_else(|| obj.get("height"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0) as f32;
            OcrBbox::new(x + offset.0, y + offset.1, w, h)
        } else if let Some(arr) = bbox_val.as_array() {
            if arr.len() == 4 {
                OcrBbox::new(
                    arr[0].as_f64().unwrap_or(0.0) as f32 + offset.0,
                    arr[1].as_f64().unwrap_or(0.0) as f32 + offset.1,
                    arr[2].as_f64().unwrap_or(0.0) as f32,
                    arr[3].as_f64().unwrap_or(0.0) as f32,
                )
            } else {
                return Err(format!("result[{idx}] bbox array must be [x,y,w,h]"));
            }
        } else {
            return Err(format!("result[{idx}] bbox must be object/array"));
        };
        if !confidence.is_finite() || confidence < 0.0 || confidence > 1.0001 {
            return Err(format!(
                "result[{idx}] confidence out of range: {confidence}"
            ));
        }
        tokens.push(OcrToken::new(text, confidence.clamp(0.0, 1.0), bbox));
    }
    // Metadata may be at top-level or nested under `image`/`frame`.
    let get_u32 = |names: &[&str]| -> Option<u32> {
        for container in [
            &value,
            value.get("image").unwrap_or(&Value::Null),
            value.get("frame").unwrap_or(&Value::Null),
        ] {
            for name in names {
                if let Some(n) = container.get(*name).and_then(Value::as_u64) {
                    return Some(n as u32);
                }
            }
        }
        None
    };
    let frame_width = get_u32(&[
        "frame_width",
        "frameWidth",
        "image_width",
        "imageWidth",
        "width",
    ])
    .unwrap_or(0);
    let frame_height = get_u32(&[
        "frame_height",
        "frameHeight",
        "image_height",
        "imageHeight",
        "height",
    ])
    .unwrap_or(0);
    let source = value
        .get("source")
        .and_then(Value::as_str)
        .unwrap_or("ocr-json")
        .to_string();
    Ok(OcrInput {
        tokens,
        frame_width,
        frame_height,
        source,
    })
}

fn parse_side(raw: &str) -> Option<IdentitySide> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "CT" | "COUNTER-TERRORIST" | "COUNTERTERRORIST" | "COUNTER_TERRORIST" => {
            Some(IdentitySide::CT)
        }
        "T" | "TERRORIST" | "TERRORISTS" => Some(IdentitySide::T),
        _ => None,
    }
}

fn load_roster(path: &str) -> Result<IdentityResolver, String> {
    let text = read_text(path)?;
    let value: Value =
        serde_json::from_str(&text).map_err(|e| format!("invalid roster JSON: {e}"))?;
    let mut resolver = IdentityResolver::new();
    let add_entry = |resolver: &mut IdentityResolver,
                     key: &str,
                     name: &str,
                     side: Option<IdentitySide>,
                     aliases: &[String]| {
        if name.trim().is_empty() {
            return;
        }
        let mut profile = if key.trim().is_empty() {
            gegenschlag_engine::core::identity::PlayerProfile::new(name, name)
        } else {
            gegenschlag_engine::core::identity::PlayerProfile::gsi(key, name)
        };
        profile.side_hint = side;
        for alias in aliases {
            profile.add_alias(alias);
        }
        resolver.add_profile(profile);
    };
    if let Some(arr) = value.as_array() {
        for item in arr {
            let key = item
                .get("steamId")
                .or_else(|| item.get("steam_id"))
                .or_else(|| item.get("key"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let name = item
                .get("name")
                .or_else(|| item.get("displayName"))
                .or_else(|| item.get("canonicalName"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let side = item
                .get("side")
                .and_then(Value::as_str)
                .and_then(parse_side);
            let aliases: Vec<String> = item
                .get("aliases")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            add_entry(&mut resolver, key, name, side, &aliases);
        }
    } else if let Some(players) = value.get("players").and_then(Value::as_array) {
        for item in players {
            let key = item
                .get("steamId")
                .or_else(|| item.get("steam_id"))
                .or_else(|| item.get("key"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let name = item
                .get("name")
                .or_else(|| item.get("displayName"))
                .or_else(|| item.get("canonicalName"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let side = item
                .get("side")
                .and_then(Value::as_str)
                .and_then(parse_side);
            let aliases: Vec<String> = item
                .get("aliases")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            add_entry(&mut resolver, key, name, side, &aliases);
        }
    } else if let Some(allplayers) = value.get("allplayers").and_then(Value::as_object) {
        for (steam_id, player) in allplayers {
            let name = player.get("name").and_then(Value::as_str).unwrap_or("");
            let side = player
                .get("team")
                .and_then(Value::as_str)
                .and_then(parse_side);
            add_entry(&mut resolver, steam_id, name, side, &[]);
        }
    } else {
        return Err(
            "roster JSON must be array, `{players:[...]}` or GSI `{allplayers:{...}}`".to_string(),
        );
    }
    if resolver.profiles.is_empty() {
        return Err("roster contained no usable players".to_string());
    }
    Ok(resolver)
}

fn load_profile(layout: Option<&str>) -> Result<RoiProfile, String> {
    match layout {
        None | Some("default") | Some("cs2-16x9-normalized-v1") => Ok(RoiProfile::cs2_default()),
        Some(path) => {
            let text = read_text(path)?;
            let profile: RoiProfile = serde_json::from_str(&text)
                .map_err(|e| format!("invalid layout profile JSON: {e}"))?;
            profile.validate()?;
            Ok(profile)
        }
    }
}

fn frame_dims(input: &OcrInput, args: &Args) -> Result<(u32, u32), String> {
    let width = args.width.unwrap_or(input.frame_width);
    let height = args.height.unwrap_or(input.frame_height);
    if width == 0 || height == 0 {
        return Err(
            "frame width/height must be provided via OCR metadata or --width/--height".to_string(),
        );
    }
    Ok((width, height))
}

struct ExtractionBundle {
    input: OcrInput,
    frame_width: u32,
    frame_height: u32,
    profile: RoiProfile,
    killfeed: Option<KillfeedExtraction>,
    killfeed_tokens: Option<usize>,
    scoreboard: Option<ScoreboardExtraction>,
}

impl ExtractionBundle {
    fn all_observations(&self) -> Vec<VisionObservation> {
        let mut observations = Vec::new();
        if let Some(killfeed) = &self.killfeed {
            observations.extend(killfeed.to_observations());
        }
        if let Some(scoreboard) = &self.scoreboard {
            observations.extend(scoreboard.to_observations());
        }
        observations
    }

    fn warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        if let Some(killfeed) = &self.killfeed {
            warnings.extend(killfeed.warnings.iter().cloned());
            for row in &killfeed.rows {
                for warning in &row.warnings {
                    warnings.push(format!("killfeed row {}: {warning}", row.row_index + 1));
                }
            }
        }
        if let Some(scoreboard) = &self.scoreboard {
            warnings.extend(scoreboard.warnings.iter().cloned());
            for (team_idx, team) in scoreboard.teams.iter().enumerate() {
                for warning in &team.warnings {
                    warnings.push(format!("scoreboard team {}: {warning}", team_idx + 1));
                }
                for (row_idx, row) in team.players.iter().enumerate() {
                    for warning in &row.warnings {
                        warnings.push(format!(
                            "scoreboard team {} row {}: {warning}",
                            team_idx + 1,
                            row_idx + 1
                        ));
                    }
                }
            }
        }
        warnings
    }

    fn assumptions(&self) -> Vec<String> {
        self.scoreboard
            .as_ref()
            .map(|scoreboard| scoreboard.assumptions.clone())
            .unwrap_or_default()
    }
}

fn run_extraction(args: &Args, kind: &str) -> Result<ExtractionBundle, String> {
    let ocr_path = args
        .ocr
        .as_deref()
        .ok_or_else(|| "extraction requires --ocr <path|->".to_string())?;
    let text = read_text(ocr_path)?;
    let input = parse_ocr_json(&text, args.offset)?;
    let (frame_width, frame_height) = frame_dims(&input, args)?;
    let profile = load_profile(args.layout.as_deref())?;
    let resolver = match args.roster.as_deref() {
        Some(path) => Some(load_roster(path)?),
        None => None,
    };
    let (killfeed, killfeed_tokens) = if kind == "killfeed" || kind == "auto" {
        let mut config = KillfeedConfig::default();
        if let Some(v) = args.min_token_conf {
            config.min_token_confidence = v;
        }
        if let Some(v) = args.min_row_conf {
            config.min_row_confidence = v;
        }
        let roi = profile.killfeed.expanded(1.02);
        let tokens: Vec<OcrToken> = if args.no_roi_filter {
            input.tokens.clone()
        } else {
            let pixel = roi.to_pixels(frame_width, frame_height);
            input
                .tokens
                .iter()
                .filter(|t| pixel.contains(t.bbox.center_x(), t.bbox.center_y()))
                .cloned()
                .collect()
        };
        let count = tokens.len();
        let extraction = extract_killfeed(
            &tokens,
            frame_width,
            frame_height,
            &config,
            &[],
            resolver.as_ref(),
            Some(&profile),
        );
        (Some(extraction), Some(count))
    } else {
        (None, None)
    };
    let scoreboard = if kind == "scoreboard" || kind == "auto" {
        let mut config = ScoreboardConfig::default();
        if let Some(v) = args.min_token_conf {
            config.min_token_confidence = v;
        }
        let _ = args.min_row_conf;
        Some(extract_scoreboard_with_resolver(
            &input.tokens,
            frame_width,
            frame_height,
            &profile,
            &config,
            resolver.as_ref(),
        ))
    } else {
        None
    };
    Ok(ExtractionBundle {
        input,
        frame_width,
        frame_height,
        profile,
        killfeed,
        killfeed_tokens,
        scoreboard,
    })
}

fn handle_segment(args: &Args) -> Result<Value, String> {
    let kind = args.kind.as_deref().unwrap_or("auto");
    let bundle = run_extraction(args, kind)?;
    let mut out = json!({
        "frameWidth": bundle.frame_width,
        "frameHeight": bundle.frame_height,
        "layoutProfile": bundle.profile.id,
        "source": bundle.input.source,
        "inputTokens": bundle.input.tokens.len(),
    });
    if let Some(killfeed) = &bundle.killfeed {
        let observations = killfeed.to_observations();
        out["killfeed"] = serde_json::to_value(killfeed).map_err(|e| e.to_string())?;
        if kind != "auto" {
            out["observations"] = serde_json::to_value(&observations).map_err(|e| e.to_string())?;
        }
        out["killfeedTokens"] = json!(bundle.killfeed_tokens.unwrap_or(0));
    }
    if let Some(scoreboard) = &bundle.scoreboard {
        let observations = scoreboard.to_observations();
        out["scoreboard"] = serde_json::to_value(scoreboard).map_err(|e| e.to_string())?;
        if kind != "auto" {
            out["observations"] = serde_json::to_value(&observations).map_err(|e| e.to_string())?;
        }
    }
    if kind == "auto" {
        out["observations"] =
            serde_json::to_value(bundle.all_observations()).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

fn handle_bridge(args: &Args) -> Result<Value, String> {
    let kind = args.kind.as_deref().unwrap_or("auto");
    let observed_at_ms = args
        .observed_at_ms
        .ok_or_else(|| "bridge requires --observed-at-ms <epoch-ms>".to_string())?;
    if args.frame_id.is_some() != args.captured_at_ms.is_some() {
        return Err("--frame-id and --captured-at-ms must be provided together".to_string());
    }
    if args.moment.is_some() && args.round.is_none() {
        return Err("--moment requires --round to emit economyObserve payload".to_string());
    }
    let bundle = run_extraction(args, kind)?;
    let observations = bundle.all_observations();
    let confidences: Vec<f32> = observations
        .iter()
        .map(|obs| match obs {
            VisionObservation::KillfeedKill { confidence, .. }
            | VisionObservation::ScoreboardRow { confidence, .. }
            | VisionObservation::BombEvent { confidence, .. }
            | VisionObservation::PlayerNameSeen { confidence, .. } => *confidence,
        })
        .collect();
    let (min_conf, max_conf, mean_conf) = if confidences.is_empty() {
        (0.0, 0.0, 0.0)
    } else {
        let min = confidences.iter().copied().fold(f32::INFINITY, f32::min);
        let max = confidences
            .iter()
            .copied()
            .fold(f32::NEG_INFINITY, f32::max);
        let mean = confidences.iter().sum::<f32>() / confidences.len() as f32;
        (min, max, mean)
    };
    let batch_confidence = if confidences.is_empty() {
        0.0
    } else {
        mean_conf.clamp(0.0, 1.0)
    };
    let source = args
        .source
        .clone()
        .unwrap_or_else(|| "local-ocr".to_string());
    let frame = match (args.frame_id, args.captured_at_ms) {
        (Some(id), Some(captured_at_ms)) => Some(Frame {
            id,
            captured_at_ms,
            width: bundle.frame_width,
            height: bundle.frame_height,
        }),
        _ => None,
    };
    let batch = ObservationBatch {
        seq: args.seq.unwrap_or(1),
        observed_at_ms,
        source: source.clone(),
        confidence: batch_confidence,
        frame: frame.clone(),
        observations: observations.clone(),
    };
    batch
        .validate(&VisionValidationLimits::default())
        .map_err(|err| format!("invalid ObservationBatch: {err}"))?;
    let round = args.round;
    let moment = args.moment.clone();
    // Always prove the batch adapts through the same pure core adapter the
    // engine uses for `economy.observe` visionBatches.
    let adapted = gegenschlag_engine::core::economy_estimation::adapt_vision_batch(
        &batch,
        round.unwrap_or(0),
        moment.as_deref().unwrap_or("freeze_end"),
    )
    .map_err(|err| format!("vision batch is not economy-compatible: {err}"))?;
    let batch_value = serde_json::to_value(&batch).map_err(|e| e.to_string())?;
    let warnings = bundle.warnings();
    let assumptions = bundle.assumptions();
    let killfeed_rows = bundle.killfeed.as_ref().map(|k| k.rows.len()).unwrap_or(0);
    let scoreboard_rows = bundle
        .scoreboard
        .as_ref()
        .map(|s| s.player_row_count())
        .unwrap_or(0);
    let scoreboard_detected = bundle
        .scoreboard
        .as_ref()
        .map(|s| s.detection.detected)
        .unwrap_or(false);
    let killfeed_observations = bundle
        .killfeed
        .as_ref()
        .map(|k| k.to_observations().len())
        .unwrap_or(0);
    let scoreboard_observations = bundle
        .scoreboard
        .as_ref()
        .map(|s| s.to_observations().len())
        .unwrap_or(0);
    let mut metadata = json!({
        "bridgeVersion": 1,
        "layoutProfile": bundle.profile.id,
        "frameWidth": bundle.frame_width,
        "frameHeight": bundle.frame_height,
        "sourceOcr": bundle.input.source,
        "inputTokens": bundle.input.tokens.len(),
        "warnings": warnings,
        "assumptions": assumptions,
        "observationCounts": {
            "total": observations.len(),
            "killfeedRows": killfeed_rows,
            "killfeedKills": killfeed_observations,
            "scoreboardRows": scoreboard_rows,
            "scoreboardDetected": scoreboard_detected,
            "scoreboardRowsObservations": scoreboard_observations
        },
        "confidence": {
            "batch": batch_confidence,
            "observationsMean": mean_conf,
            "observationsMin": min_conf,
            "observationsMax": max_conf
        },
        "validation": {
            "valid": true,
            "maxObservations": VisionValidationLimits::default().max_observations,
            "maxTextChars": VisionValidationLimits::default().max_text_chars
        },
        "economyBatchId": adapted.batch_id,
        "economyObservationCount": adapted.observations.len(),
        "economyChannel": adapted.channel
    });
    if let Some(tokens) = bundle.killfeed_tokens {
        metadata["killfeedTokens"] = json!(tokens);
    }
    if let Some(model_version) = &args.model_version {
        metadata["modelVersion"] = json!(model_version);
    }
    if let Some(frame) = &frame {
        metadata["frame"] = serde_json::to_value(frame).map_err(|e| e.to_string())?;
    }
    let mut out = json!({
        "kind": "vision-observation-bridge",
        "schemaVersion": 1,
        "batch": batch_value,
        "metadata": metadata
    });
    if let Some(round) = round {
        let mut item = json!({
            "round": round,
            "batch": batch_value
        });
        if let Some(moment) = &moment {
            item["moment"] = json!(moment);
        }
        out["economyObserve"] = json!({
            "visionBatches": [item]
        });
    }
    Ok(out)
}

fn handle_identity(args: &Args) -> Result<Value, String> {
    let roster = args
        .roster
        .as_deref()
        .ok_or_else(|| "identity requires --roster <path>".to_string())?;
    let text = args
        .text
        .as_deref()
        .ok_or_else(|| "identity requires --text <text>".to_string())?;
    let resolver = load_roster(roster)?;
    let side = args.side.as_deref().and_then(parse_side);
    if text.contains('+') {
        let names = gegenschlag_engine::core::identity::split_assisted_names(text);
        let resolutions: Vec<IdentityResolution> = names
            .iter()
            .map(|name| resolver.resolve_with_tag_fallback(name, side))
            .collect();
        return Ok(json!({
            "kind": "assisted-split",
            "text": text,
            "names": names,
            "resolutions": resolutions,
        }));
    }
    let resolution = resolver.resolve_with_tag_fallback(text, side);
    let mut value = serde_json::to_value(&resolution).map_err(|e| e.to_string())?;
    value["maxCandidates"] = json!(MAX_CANDIDATES);
    Ok(value)
}

fn handle_roi(args: &Args) -> Result<Value, String> {
    let width = args
        .width
        .ok_or_else(|| "roi requires --width".to_string())?;
    let height = args
        .height
        .ok_or_else(|| "roi requires --height".to_string())?;
    if width == 0 || height == 0 {
        return Err("roi width/height must be positive".to_string());
    }
    let profile = load_profile(args.layout.as_deref())?;
    let killfeed = profile.killfeed.to_pixels(width, height);
    let scoreboard = profile.scoreboard.to_pixels(width, height);
    Ok(json!({
        "layoutProfile": profile.id,
        "frameWidth": width,
        "frameHeight": height,
        "killfeed": {"x": killfeed.x, "y": killfeed.y, "w": killfeed.w, "h": killfeed.h},
        "scoreboard": {"x": scoreboard.x, "y": scoreboard.y, "w": scoreboard.w, "h": scoreboard.h},
        "normalized": {
            "killfeed": profile.killfeed,
            "scoreboard": profile.scoreboard
        }
    }))
}

fn handle_icon_check(args: &Args) -> Result<Value, String> {
    let path = args
        .manifest
        .as_deref()
        .ok_or_else(|| "icon-check requires --manifest <path>".to_string())?;
    let text = read_text(path)?;
    let manifest: IconTemplateManifest =
        serde_json::from_str(&text).map_err(|e| format!("invalid icon manifest JSON: {e}"))?;
    validate_icon_manifest(&manifest).map_err(|e| e.to_string())?;
    Ok(json!({
        "format": manifest.format,
        "game": manifest.game,
        "templates": manifest.templates.len(),
        "weapons": manifest.templates.iter().map(|t| t.weapon.clone()).collect::<Vec<_>>(),
        "licenseNote": manifest.license_note,
        "valid": true
    }))
}

fn handle_scoreboard_detect(args: &Args) -> Result<Value, String> {
    let input = args
        .input
        .as_deref()
        .ok_or_else(|| "scoreboard-detect requires --input <path|->".to_string())?;
    let width = args
        .width
        .ok_or_else(|| "scoreboard-detect requires --width N".to_string())?;
    let height = args
        .height
        .ok_or_else(|| "scoreboard-detect requires --height N".to_string())?;
    if width == 0 || height == 0 {
        return Err(format!(
            "invalid image dimensions {width}x{height}: width and height must be non-zero"
        ));
    }
    let format_name = args.format.as_deref().unwrap_or("rgb8");
    let format = match format_name {
        "rgb8" => ScoreboardPixelFormat::Rgb8,
        "gray8" => ScoreboardPixelFormat::Gray8,
        other => {
            return Err(format!(
                "invalid pixel format {other:?}: expected rgb8 or gray8"
            ))
        }
    };
    let kind_name = args.input_kind.as_deref().unwrap_or("auto");
    let input_kind = match kind_name {
        "auto" => ScoreboardInputKind::Auto,
        "roi" => ScoreboardInputKind::Roi,
        "fullframe" => ScoreboardInputKind::FullFrame,
        other => {
            return Err(format!(
                "invalid --input-kind {other:?}: expected auto, roi or fullframe"
            ))
        }
    };
    let origin = args.roi_origin.unwrap_or((0, 0));
    let threshold = args
        .presence_threshold
        .unwrap_or(DEFAULT_PRESENCE_THRESHOLD);
    let config = ScoreboardDetectorConfig {
        presence_threshold: threshold,
    };
    let pixels = read_bytes(input)?;
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(format.channels()))
        .ok_or_else(|| format!("invalid image dimensions {width}x{height}: byte size overflow"))?;
    if pixels.len() != expected {
        return Err(format!(
            "invalid image bytes for {width}x{height} {format_name}: require {expected} bytes, got {}",
            pixels.len()
        ));
    }
    let image = ScoreboardImage::new(width, height, format, pixels).map_err(|e| e.to_string())?;
    let started = std::time::Instant::now();
    let detection =
        detect_scoreboard_image(&image, input_kind, origin, &config).map_err(|e| e.to_string())?;
    let runtime_ms = (started.elapsed().as_secs_f64() * 10_000.0).round_ties_even() / 10.0;
    let detection_value = serde_json::to_value(&detection).map_err(|e| e.to_string())?;
    Ok(json!({
        "schemaVersion": 1,
        "algoVersion": SCOREBOARD_DETECTOR_ALGO_VERSION,
        "tool": "crates/engine/src/bin/gegenschlag-vision.rs scoreboard-detect",
        "input": {
            "width": width,
            "height": height,
            "format": format_name,
            "bytes": image.pixels.len(),
            "inputKind": kind_name,
            "roiOrigin": {"x": origin.0, "y": origin.1},
            "presenceThreshold": threshold
        },
        "detection": detection_value,
        "runtimeMs": runtime_ms
    }))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn merge_json(base: &mut Value, overlay: &Value) {
    match (base, overlay) {
        (Value::Object(base_map), Value::Object(overlay_map)) => {
            for (key, value) in overlay_map {
                match base_map.get_mut(key) {
                    Some(existing) if existing.is_object() && value.is_object() => {
                        merge_json(existing, value);
                    }
                    _ => {
                        base_map.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        (base_value, overlay_value) => {
            *base_value = overlay_value.clone();
        }
    }
}

fn killfeed_plan_schema_check(plan: &Value) -> Result<(), String> {
    let obj = plan
        .as_object()
        .ok_or_else(|| "killfeed plan must be a JSON object".to_string())?;
    if let Some(schema) = obj.get("schema") {
        if schema.as_str() != Some("killfeed-ocr-plan-input-v1") {
            return Err(format!(
                "unsupported killfeed plan schema: {schema} (expected killfeed-ocr-plan-input-v1)"
            ));
        }
    }
    if let Some(version) = obj.get("schemaVersion") {
        if version.as_u64() != Some(1) {
            return Err(format!(
                "unsupported killfeed plan schemaVersion: {version} (expected 1)"
            ));
        }
    }
    Ok(())
}

fn handle_killfeed_detect(args: &Args) -> Result<Value, String> {
    let input = args
        .input
        .as_deref()
        .ok_or_else(|| "killfeed-detect requires --input <path|->".to_string())?;
    let width = args
        .width
        .ok_or_else(|| "killfeed-detect requires --width N".to_string())?;
    let height = args
        .height
        .ok_or_else(|| "killfeed-detect requires --height N".to_string())?;
    if width == 0 || height == 0 {
        return Err(format!(
            "invalid image dimensions {width}x{height}: width and height must be non-zero"
        ));
    }
    let format_name = args.format.as_deref().unwrap_or("rgb8");
    let format = match format_name {
        "rgb8" => DetectorPixelFormat::Rgb8,
        "gray8" => DetectorPixelFormat::Gray8,
        other => {
            return Err(format!(
                "invalid pixel format {other:?}: expected rgb8 or gray8"
            ))
        }
    };
    let config = DetectorConfig {
        presence_threshold: args
            .presence_threshold
            .unwrap_or(KILLFEED_DEFAULT_PRESENCE_THRESHOLD),
        change_threshold: args
            .change_threshold
            .unwrap_or(KILLFEED_DEFAULT_CHANGE_THRESHOLD),
    };
    config.validate().map_err(|e| e.to_string())?;
    let raw_origin = args.roi_origin.unwrap_or((0, 0));
    let origin_x = i32::try_from(raw_origin.0)
        .map_err(|_| format!("invalid --roi-origin x {}: out of i32 range", raw_origin.0))?;
    let origin_y = i32::try_from(raw_origin.1)
        .map_err(|_| format!("invalid --roi-origin y {}: out of i32 range", raw_origin.1))?;
    let pixels = read_bytes(input)?;
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(format.channels()))
        .ok_or_else(|| format!("invalid image dimensions {width}x{height}: byte size overflow"))?;
    if pixels.len() != expected {
        return Err(format!(
            "invalid image bytes for {width}x{height} {format_name}: require {expected} bytes, got {}",
            pixels.len()
        ));
    }
    let image =
        DetectorImage::new(width, height, format, pixels.clone()).map_err(|e| e.to_string())?;
    let started = std::time::Instant::now();
    let mut detection = detect_killfeed_frame(&image, &config).map_err(|e| e.to_string())?;
    attach_roi_origin(&mut detection, (origin_x, origin_y));
    let runtime_ms = (started.elapsed().as_secs_f64() * 10_000.0).round_ties_even() / 10.0;
    let detection_value = serde_json::to_value(&detection).map_err(|e| e.to_string())?;
    Ok(json!({
        "schemaVersion": 1,
        "algoVersion": DETECTOR_ALGO_VERSION,
        "tool": "crates/engine/src/bin/gegenschlag-vision.rs killfeed-detect",
        "input": {
            "width": width,
            "height": height,
            "format": format_name,
            "bytes": pixels.len(),
            "roiOrigin": {"x": origin_x, "y": origin_y},
            "presenceThreshold": config.presence_threshold,
            "changeThreshold": config.change_threshold
        },
        "detection": detection_value,
        "runtimeMs": runtime_ms
    }))
}

fn handle_killfeed_ocr_plan(args: &Args) -> Result<Value, String> {
    let started = std::time::Instant::now();
    let input = args
        .input
        .as_deref()
        .ok_or_else(|| "killfeed-ocr-plan requires --input <path|->".to_string())?;
    let plan_path = args
        .plan
        .as_deref()
        .ok_or_else(|| "killfeed-ocr-plan requires --plan <path|->".to_string())?;
    if input == "-" && plan_path == "-" {
        return Err("--input and --plan cannot both read from stdin".to_string());
    }
    let width = args
        .width
        .ok_or_else(|| "killfeed-ocr-plan requires --width N".to_string())?;
    let height = args
        .height
        .ok_or_else(|| "killfeed-ocr-plan requires --height N".to_string())?;
    if width == 0 || height == 0 {
        return Err(format!(
            "invalid image dimensions {width}x{height}: width and height must be non-zero"
        ));
    }
    let format_name = args.format.as_deref().unwrap_or("rgb8");
    let (format, channels) = match format_name {
        "rgb8" => (
            gegenschlag_engine::core::vision::name_cluster::PixelFormat::Rgb8,
            3usize,
        ),
        "gray8" => (
            gegenschlag_engine::core::vision::name_cluster::PixelFormat::Gray8,
            1usize,
        ),
        other => {
            return Err(format!(
                "invalid pixel format {other:?}: expected rgb8 or gray8"
            ))
        }
    };
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(channels))
        .ok_or_else(|| format!("invalid image dimensions {width}x{height}: byte size overflow"))?;
    let pixels = read_bytes(input)?;
    if pixels.len() != expected {
        return Err(format!(
            "invalid image bytes for {width}x{height} {format_name}: require {expected} bytes, got {}",
            pixels.len()
        ));
    }
    let image = match format {
        gegenschlag_engine::core::vision::name_cluster::PixelFormat::Rgb8 => {
            NameImage::rgb(width, height, pixels.clone()).map_err(|e| e.to_string())?
        }
        gegenschlag_engine::core::vision::name_cluster::PixelFormat::Gray8 => {
            NameImage::gray(width, height, pixels.clone()).map_err(|e| e.to_string())?
        }
    };

    let plan_text = read_text(plan_path)?;
    let plan: Value =
        serde_json::from_str(&plan_text).map_err(|e| format!("invalid killfeed plan JSON: {e}"))?;
    killfeed_plan_schema_check(&plan)?;
    let obj = plan.as_object().expect("validated plan object");
    let mut config_value =
        serde_json::to_value(KillfeedOcrPlannerConfig::default()).map_err(|e| e.to_string())?;
    if let Some(config) = obj.get("config") {
        if !config.is_object() {
            return Err("plan config must be a JSON object".to_string());
        }
        merge_json(&mut config_value, config);
    }
    let config: KillfeedOcrPlannerConfig = serde_json::from_value(config_value)
        .map_err(|e| format!("invalid killfeed OCR planner config: {e}"))?;
    let mut planner = KillfeedOcrPlanner::new(config).map_err(|e| e.to_string())?;

    if let Some(seed_value) = obj.get("seedClusters") {
        let seeds = seed_value
            .as_array()
            .ok_or_else(|| "plan seedClusters must be an array".to_string())?;
        for (idx, seed_item) in seeds.iter().enumerate() {
            let seed_obj = seed_item.as_object().ok_or_else(|| {
                format!("plan seedClusters[{idx}] must be an object with sessionId and seed")
            })?;
            let session_id = seed_obj
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("plan seedClusters[{idx}] missing sessionId"))?;
            let seed_val = seed_obj
                .get("seed")
                .ok_or_else(|| format!("plan seedClusters[{idx}] missing seed"))?;
            let seed: SeedClusterInput = serde_json::from_value(seed_val.clone())
                .map_err(|e| format!("invalid seedClusters[{idx}].seed: {e}"))?;
            planner
                .seed_cluster(session_id, seed)
                .map_err(|e| e.to_string())?;
        }
    }

    let rows_value = obj
        .get("rows")
        .ok_or_else(|| "plan requires a rows array".to_string())?;
    let rows = rows_value
        .as_array()
        .ok_or_else(|| "plan rows must be an array".to_string())?;
    for (idx, row_value) in rows.iter().enumerate() {
        let row: RowStripInput = serde_json::from_value(row_value.clone())
            .map_err(|e| format!("invalid plan rows[{idx}]: {e}"))?;
        planner
            .plan_row(&image, &row)
            .map_err(|e| format!("plan rows[{idx}]: {e}"))?;
    }

    let mut raw_cache: BTreeMap<RawOcrCacheKey, _> = BTreeMap::new();
    if let Some(cache_value) = obj.get("rawCache") {
        let entries = cache_value
            .as_array()
            .ok_or_else(|| "plan rawCache must be an array".to_string())?;
        for (idx, entry_value) in entries.iter().enumerate() {
            let entry = parse_raw_ocr_cache_entry(entry_value)
                .map_err(|e| format!("plan rawCache[{idx}]: {e}"))?;
            let key = entry.cache_key();
            if raw_cache.insert(key.clone(), entry.payload).is_some() {
                return Err(format!(
                    "plan rawCache[{idx}] duplicates cache key {}",
                    key.storage_id()
                ));
            }
        }
    }
    let batch_plan = planner
        .resolve_pending_with_raw_cache(&raw_cache)
        .map_err(|e| e.to_string())?;

    let mut cache_entries: Vec<RawOcrCacheEntry> = Vec::new();
    let mut applied_results: Vec<Value> = Vec::new();
    if let Some(results_value) = obj.get("ocrResults") {
        let entries = results_value
            .as_array()
            .ok_or_else(|| "plan ocrResults must be an array".to_string())?;
        let misses = &batch_plan.tasks;
        let mut matched: BTreeMap<usize, &Value> = BTreeMap::new();
        for (idx, entry) in entries.iter().enumerate() {
            let entry_obj = entry
                .as_object()
                .ok_or_else(|| format!("plan ocrResults[{idx}] must be an object"))?;
            let has_raw = entry_obj.contains_key("raw");
            let has_error = entry_obj.contains_key("error");
            if has_raw == has_error {
                return Err(format!(
                    "plan ocrResults[{idx}] requires exactly one of raw or error"
                ));
            }
            let mut matches: Vec<usize> = Vec::new();
            if let Some(task_id) = entry_obj.get("taskId").and_then(Value::as_str) {
                for (i, task) in misses.iter().enumerate() {
                    if task.task_id == task_id && !matches.contains(&i) {
                        matches.push(i);
                    }
                }
            }
            if let Some(strip_id) = entry_obj.get("stripId").and_then(Value::as_str) {
                for (i, task) in misses.iter().enumerate() {
                    if task.strip_id == strip_id && !matches.contains(&i) {
                        matches.push(i);
                    }
                }
            }
            if let Some(digest) = entry_obj.get("normalizedDigest").and_then(Value::as_str) {
                for (i, task) in misses.iter().enumerate() {
                    if task.normalized_digest == digest && !matches.contains(&i) {
                        matches.push(i);
                    }
                }
            }
            if matches.len() != 1 {
                return Err(format!(
                    "plan ocrResults[{idx}] must match exactly one pending OCR task (matched {})",
                    matches.len()
                ));
            }
            let miss_idx = matches[0];
            if matched.insert(miss_idx, entry).is_some() {
                return Err(format!(
                    "plan ocrResults[{idx}] targets a task already matched by another entry"
                ));
            }
        }
        for (miss_idx, task) in misses.iter().enumerate() {
            let Some(entry) = matched.get(&miss_idx) else {
                continue;
            };
            let entry_obj = entry.as_object().expect("validated object");
            if let Some(raw_value) = entry_obj.get("raw") {
                let cache_entry = planner
                    .apply_probe_ocr_json(task, raw_value)
                    .map_err(|e| format!("plan ocrResults for {}: {e}", task.strip_id))?;
                if let Some(cache_entry) = cache_entry {
                    cache_entries.push(cache_entry);
                    applied_results.push(json!({
                        "taskId": task.task_id,
                        "stripId": task.strip_id,
                        "role": task.role,
                        "mode": "probeJson",
                        "rawCacheEntryProduced": true
                    }));
                } else {
                    applied_results.push(json!({
                        "taskId": task.task_id,
                        "stripId": task.strip_id,
                        "role": task.role,
                        "mode": "probeJson",
                        "rawCacheEntryProduced": false
                    }));
                }
            } else {
                let error_text = entry_obj
                    .get("error")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "ocrResults error must be a string".to_string())?;
                planner
                    .apply_ocr_result(task, &[], Some(error_text), &BTreeMap::new())
                    .map_err(|e| format!("plan ocrResults for {}: {e}", task.strip_id))?;
                applied_results.push(json!({
                    "taskId": task.task_id,
                    "stripId": task.strip_id,
                    "role": task.role,
                    "mode": "error",
                    "rawCacheEntryProduced": false
                }));
            }
        }
    }

    let strip_records = planner.strip_records();
    let raw_records = planner.raw_records().map_err(|e| e.to_string())?;
    let pending_tasks = planner.pending_ocr_tasks();
    let summary = planner.summary().map_err(|e| e.to_string())?;
    let mut normalized_strips: Vec<Value> = Vec::new();
    for record in &strip_records {
        if let Some(normalized) = planner.normalized_strip(&record.strip_id) {
            let mut hasher = Sha256::new();
            hasher.update(&normalized.luminance);
            normalized_strips.push(json!({
                "stripId": record.strip_id,
                "digest": normalized.info.digest,
                "info": normalized.info,
                "luminanceSha256": hex::encode(hasher.finalize())
            }));
        }
    }
    let runtime_ms = (started.elapsed().as_secs_f64() * 10_000.0).round_ties_even() / 10.0;
    Ok(json!({
        "schemaVersion": 1,
        "algoVersion": "killfeed-ocr-plan-v1",
        "tool": "crates/engine/src/bin/gegenschlag-vision.rs killfeed-ocr-plan",
        "input": {
            "width": width,
            "height": height,
            "format": format_name,
            "bytes": image.pixels.len(),
            "rows": rows.len(),
            "planSha256": sha256_hex(plan_text.as_bytes()),
            "pixelsSha256": sha256_hex(&pixels)
        },
        "ocrCacheKey": planner.ocr_cache_key(),
        "roleSemantics": ROLE_SEMANTICS,
        "plan": {
            "stripRecords": strip_records,
            "rawRecords": raw_records,
            "batchPlan": batch_plan,
            "rawCacheEntries": cache_entries,
            "appliedOcrResults": applied_results,
            "pendingTasks": pending_tasks,
            "summary": summary
        },
        "normalizedStrips": normalized_strips,
        "runtimeMs": runtime_ms
    }))
}

fn icon_manifest_summary(manifest: &IconManifest) -> Result<Value, String> {
    Ok(json!({
        "game": manifest.game,
        "extractor": manifest.extractor,
        "sourceVpkHash": manifest.source_vpk_hash,
        "templates": manifest.templates.len(),
        "failures": manifest.failures.len(),
        "skippedEmptyAssets": manifest.skipped_empty_assets.len(),
        "classCounts": manifest.class_counts,
        "knifeRawIds": manifest.knife_grouping.raw_ids.len(),
        "shotgunRawIds": manifest.shotgun_distinction.raw_ids,
        "cacheKey": manifest.cache_key,
    }))
}

fn handle_icon_extract(args: &Args) -> Result<Value, String> {
    let game_dir = args
        .game_dir
        .as_deref()
        .ok_or_else(|| "icon-extract requires --game-dir <path>".to_string())?;
    let output = args
        .cache_dir
        .as_deref()
        .ok_or_else(|| "icon-extract requires --cache-dir <path>".to_string())?;
    let started = std::time::Instant::now();
    let manifest = extract_killfeed_icons(
        std::path::Path::new(game_dir),
        std::path::Path::new(output),
        args.max_icons,
    )
    .map_err(|e| e.to_string())?;
    let runtime_ms = (started.elapsed().as_secs_f64() * 10_000.0).round_ties_even() / 10.0;
    let summary = icon_manifest_summary(&manifest)?;
    let mut out = summary;
    out["schemaVersion"] = json!(1);
    out["tool"] = json!("crates/engine/src/bin/gegenschlag-vision.rs icon-extract");
    out["output"] = json!(std::path::Path::new(output).join("manifest.json"));
    out["runtimeMs"] = json!(runtime_ms);
    if !manifest.failures.is_empty() {
        out["failureDetails"] =
            serde_json::to_value(&manifest.failures).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

fn handle_icon_cache_ensure(args: &Args) -> Result<Value, String> {
    let game_dir = args
        .game_dir
        .as_deref()
        .ok_or_else(|| "icon-cache-ensure requires --game-dir <path>".to_string())?;
    let cache_root = args
        .cache_root
        .as_deref()
        .ok_or_else(|| "icon-cache-ensure requires --cache-root <path>".to_string())?;
    let started = std::time::Instant::now();
    let outcome = ensure_icon_cache(
        std::path::Path::new(game_dir),
        std::path::Path::new(cache_root),
        args.force,
    )
    .map_err(|e| e.to_string())?;
    let runtime_ms = (started.elapsed().as_secs_f64() * 10_000.0).round_ties_even() / 10.0;
    let summary = icon_manifest_summary(&outcome.manifest)?;
    Ok(json!({
        "schemaVersion": 1,
        "tool": "crates/engine/src/bin/gegenschlag-vision.rs icon-cache-ensure",
        "cacheDir": outcome.cache_dir,
        "reused": outcome.reused,
        "key": outcome.key,
        "manifest": summary,
        "runtimeMs": runtime_ms,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SegmentPlan {
    #[serde(default)]
    config: Option<Value>,
    templates: Vec<SegmentPlanTemplate>,
    rows: Vec<SegmentPlanRow>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SegmentPlanTemplate {
    raw_icon_id: String,
    #[serde(default)]
    canonical_weapon_id: Option<String>,
    #[serde(default = "default_segment_icon_class")]
    icon_class: String,
    #[serde(default)]
    semantic_group: Option<String>,
    #[serde(default)]
    modifier_flags: Vec<String>,
    #[serde(default)]
    is_knife: bool,
    #[serde(default)]
    is_weapon: bool,
    #[serde(default)]
    is_modifier: bool,
    #[serde(default)]
    is_environment: bool,
    #[serde(default)]
    is_assist_marker: bool,
    #[serde(default)]
    meaning: String,
    width: u32,
    height: u32,
    offset: usize,
    #[serde(default)]
    length: Option<usize>,
}

fn default_segment_icon_class() -> String {
    "unknown".to_string()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SegmentPlanRow {
    #[serde(default)]
    key: Option<String>,
    width: u32,
    height: u32,
    offset: usize,
    #[serde(default)]
    length: Option<usize>,
    #[serde(default)]
    expected_icon_height: Option<f64>,
    #[serde(default)]
    rect_local: Option<SegmentRect>,
    #[serde(default)]
    rect_source: Option<SegmentRect>,
    #[serde(default)]
    quality: Option<String>,
}

fn segment_slice<'a>(
    pixels: &'a [u8],
    offset: usize,
    length: usize,
    label: &str,
) -> Result<&'a [u8], String> {
    let end = offset
        .checked_add(length)
        .ok_or_else(|| format!("{label}: range overflow"))?;
    if end > pixels.len() {
        return Err(format!(
            "{label}: range {offset}..{end} exceeds raw input size {}",
            pixels.len()
        ));
    }
    Ok(&pixels[offset..end])
}

fn shift_segment_rect(rect: SegmentRect, origin: SegmentRect) -> SegmentRect {
    SegmentRect::new(rect.x + origin.x, rect.y + origin.y, rect.w, rect.h)
}

fn fill_segment_rects(
    rect_row: Option<SegmentRect>,
    row: &SegmentPlanRow,
) -> (
    Option<SegmentRect>,
    Option<SegmentRect>,
    Option<SegmentRect>,
) {
    let Some(rect_row) = rect_row else {
        return (None, None, None);
    };
    let rect_roi = row
        .rect_local
        .map(|origin| shift_segment_rect(rect_row, origin));
    let rect_source = row
        .rect_source
        .map(|origin| shift_segment_rect(rect_row, origin));
    (rect_roi, rect_source.clone(), rect_source)
}

fn apply_segment_row_metadata(out: &mut SegmentRowOutput, row: &SegmentPlanRow) {
    let fill_role = |role: &mut gegenschlag_engine::core::vision::killfeed_segment::RoleBox| {
        if role.present {
            let (roi, src, alias) = fill_segment_rects(role.rect_row, row);
            role.rect_roi = roi;
            role.rect_source = src;
            role.source_frame = alias;
        }
    };
    fill_role(&mut out.roles.killer);
    for assister in &mut out.roles.assisters {
        fill_role(assister);
    }
    fill_role(&mut out.roles.victim);
    for marker in &mut out.assist_markers {
        let (roi, src, alias) = fill_segment_rects(Some(marker.rect_row), row);
        marker.rect_roi = roi;
        marker.rect_source = src;
        marker.source_frame = alias;
    }
    for icon in &mut out.icons {
        let (roi, src, alias) = fill_segment_rects(Some(icon.rect_row), row);
        icon.rect_roi = roi;
        icon.rect_source = src;
        icon.source_frame = alias;
    }
    out.quality.row_quality = row.quality.clone();
}

fn build_segment_templates(
    raw: &[u8],
    plan_templates: &[SegmentPlanTemplate],
) -> Result<Vec<SegmentTemplate>, String> {
    let mut templates = Vec::with_capacity(plan_templates.len());
    for (idx, pt) in plan_templates.iter().enumerate() {
        let expected_len = (pt.width as usize)
            .checked_mul(pt.height as usize)
            .ok_or_else(|| format!("plan templates[{idx}]: dimension overflow"))?;
        if pt.width == 0 || pt.height == 0 {
            return Err(format!(
                "plan templates[{idx}]: width and height must be non-zero"
            ));
        }
        let length = pt.length.unwrap_or(expected_len);
        if length != expected_len {
            return Err(format!(
                "plan templates[{idx}]: length {length} != {expected_len} for {}x{} gray8",
                pt.width, pt.height
            ));
        }
        let bytes = segment_slice(raw, pt.offset, length, &format!("plan templates[{idx}]"))?;
        let gray = GrayImage::new(pt.width, pt.height, bytes.to_vec())
            .map_err(|e| format!("plan templates[{idx}]: {e}"))?;
        let template = SegmentTemplate {
            raw_icon_id: pt.raw_icon_id.clone(),
            canonical_weapon_id: pt.canonical_weapon_id.clone(),
            icon_class: pt.icon_class.clone(),
            semantic_group: pt.semantic_group.clone(),
            modifier_flags: pt.modifier_flags.clone(),
            is_knife: pt.is_knife,
            is_weapon: pt.is_weapon,
            is_modifier: pt.is_modifier,
            is_environment: pt.is_environment,
            is_assist_marker: pt.is_assist_marker,
            meaning: pt.meaning.clone(),
            gray,
        };
        template
            .validate()
            .map_err(|e| format!("plan templates[{idx}]: {e}"))?;
        templates.push(template);
    }
    Ok(templates)
}

fn handle_killfeed_segment(args: &Args) -> Result<Value, String> {
    let started = std::time::Instant::now();
    let input = args
        .input
        .as_deref()
        .ok_or_else(|| "killfeed-segment requires --input <path|->".to_string())?;
    let plan_path = args
        .plan
        .as_deref()
        .ok_or_else(|| "killfeed-segment requires --plan <path|->".to_string())?;
    if input == "-" && plan_path == "-" {
        return Err("--input and --plan cannot both read from stdin".to_string());
    }
    let plan_text = read_text(plan_path)?;
    let plan: Value = serde_json::from_str(&plan_text)
        .map_err(|e| format!("invalid killfeed segment plan JSON: {e}"))?;
    let obj = plan
        .as_object()
        .ok_or_else(|| "killfeed segment plan must be a JSON object".to_string())?;
    if let Some(schema) = obj.get("schema") {
        if schema.as_str() != Some("killfeed-segment-input-v1") {
            return Err(format!(
                "unsupported killfeed segment plan schema: {schema} (expected killfeed-segment-input-v1)"
            ));
        }
    }
    if let Some(version) = obj.get("schemaVersion") {
        if version.as_u64() != Some(1) {
            return Err(format!(
                "unsupported killfeed segment plan schemaVersion: {version} (expected 1)"
            ));
        }
    }
    let plan: SegmentPlan =
        serde_json::from_value(plan).map_err(|e| format!("invalid killfeed segment plan: {e}"))?;
    let mut config_value =
        serde_json::to_value(SegmentConfig::default()).map_err(|e| e.to_string())?;
    if let Some(cfg) = &plan.config {
        if !cfg.is_object() {
            return Err("plan config must be a JSON object".to_string());
        }
        merge_json(&mut config_value, cfg);
    }
    let base_config: SegmentConfig = serde_json::from_value(config_value)
        .map_err(|e| format!("invalid killfeed segment config: {e}"))?;
    base_config.validate().map_err(|e| e.to_string())?;

    let raw = read_bytes(input)?;
    let templates = build_segment_templates(&raw, &plan.templates)?;

    let mut images = Vec::with_capacity(plan.rows.len());
    let mut row_keys = Vec::with_capacity(plan.rows.len());
    for (idx, row) in plan.rows.iter().enumerate() {
        let expected_len = (row.width as usize)
            .checked_mul(row.height as usize)
            .and_then(|n| n.checked_mul(3))
            .ok_or_else(|| format!("plan rows[{idx}]: dimension overflow"))?;
        if row.width == 0 || row.height == 0 {
            return Err(format!(
                "plan rows[{idx}]: width and height must be non-zero"
            ));
        }
        let length = row.length.unwrap_or(expected_len);
        if length != expected_len {
            return Err(format!(
                "plan rows[{idx}]: length {length} != {expected_len} for {}x{} rgb8",
                row.width, row.height
            ));
        }
        let bytes = segment_slice(&raw, row.offset, length, &format!("plan rows[{idx}]"))?;
        let image = SegmentRgbImage::new(row.width, row.height, bytes.to_vec())
            .map_err(|e| format!("plan rows[{idx}]: {e}"))?;
        images.push(image);
        row_keys.push(row.key.clone().unwrap_or_else(|| format!("row-{idx}")));
    }

    let mut session = SegmentSession::new(&templates).map_err(|e| e.to_string())?;
    let mut row_outputs = Vec::with_capacity(images.len());
    for (image, row) in images.iter().zip(plan.rows.iter()) {
        let mut row_config = base_config.clone();
        if let Some(height) = row.expected_icon_height {
            row_config.expected_icon_height = height;
        }
        let mut out = session
            .segment_row(image, &row_config)
            .map_err(|e| e.to_string())?;
        apply_segment_row_metadata(&mut out, row);
        row_outputs.push(out);
    }
    let runtime_ms = (started.elapsed().as_secs_f64() * 10_000.0).round_ties_even() / 10.0;
    Ok(json!({
        "schemaVersion": SEGMENT_SCHEMA_VERSION,
        "algoVersion": SEGMENT_ALGO_VERSION,
        "stageBoundary": SEGMENT_STAGE_BOUNDARY,
        "tool": "crates/engine/src/bin/gegenschlag-vision.rs killfeed-segment",
        "input": {
            "schema": "killfeed-segment-input-v1",
            "format": "rgb8",
            "bytes": raw.len(),
            "templates": templates.len(),
            "rows": images.len(),
            "planSha256": sha256_hex(plan_text.as_bytes()),
            "pixelsSha256": sha256_hex(&raw)
        },
        "rowKeys": row_keys,
        "semantics": {
            "assisterIsNotKiller": ASSISTER_IS_NOT_KILLER,
            "economyInferred": ECONOMY_INFERRED,
            "assistsPayKillReward": ASSISTS_PAY_KILL_REWARD
        },
        "rows": row_outputs,
        "runtimeMs": runtime_ms
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CombinedPlan {
    #[serde(default)]
    config: Option<CombinedPlanConfig>,
    #[serde(default)]
    roi_origin: Option<CombinedPlanPoint>,
    templates: Vec<SegmentPlanTemplate>,
    roi: CombinedPlanRoi,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CombinedPlanConfig {
    #[serde(default)]
    detector: Option<Value>,
    #[serde(default)]
    segment: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CombinedPlanPoint {
    x: i32,
    y: i32,
}

fn default_combined_rgb8() -> String {
    "rgb8".to_string()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CombinedPlanRoi {
    width: u32,
    height: u32,
    #[serde(default = "default_combined_rgb8")]
    format: String,
    offset: usize,
    #[serde(default)]
    length: Option<usize>,
}

fn handle_killfeed_stage1_2(args: &Args) -> Result<Value, String> {
    let started = std::time::Instant::now();
    let input = args
        .input
        .as_deref()
        .ok_or_else(|| "killfeed-stage1-2 requires --input <path|->".to_string())?;
    let plan_path = args
        .plan
        .as_deref()
        .ok_or_else(|| "killfeed-stage1-2 requires --plan <path|->".to_string())?;
    if input == "-" && plan_path == "-" {
        return Err("--input and --plan cannot both read from stdin".to_string());
    }
    let plan_text = read_text(plan_path)?;
    let plan: Value = serde_json::from_str(&plan_text)
        .map_err(|e| format!("invalid killfeed stage1-2 plan JSON: {e}"))?;
    let obj = plan
        .as_object()
        .ok_or_else(|| "killfeed stage1-2 plan must be a JSON object".to_string())?;
    if let Some(schema) = obj.get("schema") {
        if schema.as_str() != Some("killfeed-stage1-2-input-v1") {
            return Err(format!(
                "unsupported killfeed stage1-2 plan schema: {schema} (expected killfeed-stage1-2-input-v1)"
            ));
        }
    }
    if let Some(version) = obj.get("schemaVersion") {
        if version.as_u64() != Some(1) {
            return Err(format!(
                "unsupported killfeed stage1-2 plan schemaVersion: {version} (expected 1)"
            ));
        }
    }
    let plan: CombinedPlan =
        serde_json::from_value(plan).map_err(|e| format!("invalid killfeed stage1-2 plan: {e}"))?;

    let mut config = KillfeedPipelineConfig::default();
    if let Some(cfg) = &plan.config {
        if let Some(detector_cfg) = &cfg.detector {
            if !detector_cfg.is_object() {
                return Err("plan config.detector must be a JSON object".to_string());
            }
            let mut merged =
                serde_json::to_value(DetectorConfig::default()).map_err(|e| e.to_string())?;
            merge_json(&mut merged, detector_cfg);
            config.detector = serde_json::from_value(merged)
                .map_err(|e| format!("invalid detector config: {e}"))?;
        }
        if let Some(segment_cfg) = &cfg.segment {
            if !segment_cfg.is_object() {
                return Err("plan config.segment must be a JSON object".to_string());
            }
            let mut merged =
                serde_json::to_value(SegmentConfig::default()).map_err(|e| e.to_string())?;
            merge_json(&mut merged, segment_cfg);
            config.segment = serde_json::from_value(merged)
                .map_err(|e| format!("invalid segment config: {e}"))?;
        }
    }
    config.validate().map_err(|e| e.to_string())?;

    let raw = read_bytes(input)?;
    let templates = build_segment_templates(&raw, &plan.templates)?;

    let format_name = plan.roi.format.as_str();
    let (format, channels) = match format_name {
        "rgb8" => (DetectorPixelFormat::Rgb8, 3usize),
        "gray8" => (DetectorPixelFormat::Gray8, 1usize),
        other => {
            return Err(format!(
                "invalid ROI pixel format {other:?}: expected rgb8 or gray8"
            ))
        }
    };
    if plan.roi.width == 0 || plan.roi.height == 0 {
        return Err(format!(
            "invalid ROI dimensions {}x{}: width and height must be non-zero",
            plan.roi.width, plan.roi.height
        ));
    }
    let expected_len = (plan.roi.width as usize)
        .checked_mul(plan.roi.height as usize)
        .and_then(|n| n.checked_mul(channels))
        .ok_or_else(|| {
            format!(
                "invalid ROI dimensions {}x{}: byte size overflow",
                plan.roi.width, plan.roi.height
            )
        })?;
    let length = plan.roi.length.unwrap_or(expected_len);
    if length != expected_len {
        return Err(format!(
            "plan roi: length {length} != {expected_len} for {}x{} {format_name}",
            plan.roi.width, plan.roi.height
        ));
    }
    let roi_bytes = segment_slice(&raw, plan.roi.offset, length, "plan roi")?;
    let image = DetectorImage::new(plan.roi.width, plan.roi.height, format, roi_bytes.to_vec())
        .map_err(|e| format!("plan roi: {e}"))?;
    let origin = plan.roi_origin.unwrap_or(CombinedPlanPoint { x: 0, y: 0 });
    let frame = process_killfeed_stage1_2(&image, &templates, (origin.x, origin.y), &config)
        .map_err(|e| e.to_string())?;
    let runtime_ms = (started.elapsed().as_secs_f64() * 10_000.0).round_ties_even() / 10.0;
    Ok(json!({
        "schemaVersion": 1,
        "algoVersion": PIPELINE_ALGO_VERSION,
        "stageBoundary": PIPELINE_STAGE_BOUNDARY,
        "tool": "crates/engine/src/bin/gegenschlag-vision.rs killfeed-stage1-2",
        "input": {
            "schema": "killfeed-stage1-2-input-v1",
            "format": format_name,
            "bytes": raw.len(),
            "roiBytes": roi_bytes.len(),
            "width": plan.roi.width,
            "height": plan.roi.height,
            "roiOrigin": {"x": origin.x, "y": origin.y},
            "templates": templates.len(),
            "planSha256": sha256_hex(plan_text.as_bytes()),
            "pixelsSha256": sha256_hex(&raw)
        },
        "semantics": frame.semantics,
        "detection": frame.detection,
        "slotScores": frame.slot_scores,
        "rows": frame.rows,
        "runtimeMs": runtime_ms
    }))
}

fn main() {
    let argv: Vec<String> = env::args().skip(1).collect();
    if argv.is_empty() {
        usage();
    }
    let command = argv[0].clone();
    if matches!(command.as_str(), "--help" | "-h" | "help") {
        usage();
    }
    let args = parse_args(&argv[1..]);
    let result = match command.as_str() {
        "segment" => handle_segment(&args),
        "bridge" => handle_bridge(&args),
        "identity" => handle_identity(&args),
        "roi" => handle_roi(&args),
        "icon-check" => handle_icon_check(&args),
        "scoreboard-detect" => handle_scoreboard_detect(&args),
        "killfeed-detect" => handle_killfeed_detect(&args),
        "killfeed-ocr-plan" => handle_killfeed_ocr_plan(&args),
        "killfeed-segment" => handle_killfeed_segment(&args),
        "killfeed-stage1-2" => handle_killfeed_stage1_2(&args),
        "icon-extract" => handle_icon_extract(&args),
        "icon-cache-ensure" => handle_icon_cache_ensure(&args),
        other => Err(format!("unknown command: {other}")),
    };
    match result {
        Ok(value) => {
            let text = if args.pretty {
                serde_json::to_string_pretty(&value)
            } else {
                serde_json::to_string(&value)
            }
            .expect("serialize JSON");
            if let Some(path) = args.output.as_deref() {
                if let Some(parent) = std::path::Path::new(path).parent() {
                    let _ = fs::create_dir_all(parent);
                }
                if let Err(e) = fs::write(path, format!("{text}\n")) {
                    eprintln!("failed to write {path}: {e}");
                    std::process::exit(1);
                }
            } else {
                println!("{text}");
            }
        }
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
}
