#!/usr/bin/env python3
"""Minimal versioned stage-bundle trace writer/reader/replay skeleton.

Opt-in local debug/eval tooling only (never hot-path logging). It records
versioned stage envelopes with content hashes and explicit local-only /
retention flags for the stages implemented now:

  - `scoreboard_detect`     (gegenschlag-vision scoreboard-detect)
  - `killfeed_frame_detect` (gegenschlag-vision killfeed-detect, Stage 1A)
  - `killfeed_stage1_2`     (gegenschlag-vision killfeed-stage1-2, combined)
  - `killfeed_segmentation` (gegenschlag-vision killfeed-segment, Stage 2)
  - `killfeed_ocr_preprocess` (gegenschlag-vision killfeed-ocr-plan)

Future stages are registered as explicit extension points so captured trace
bundles can describe a full match pipeline later:
  killfeed_segmentation (30), killfeed_ocr_preprocess (40),
  killfeed_ocr_raw (50, cached-OCR hook now), normalize_identity (60),
  economy_projection (70).

Bundle layout (all local-only, under ignored eval/debug paths):
  manifest.json                 schema gegenschlag-pipeline-trace-v1
  stages/10-scoreboard_detect.json
  stages/20-killfeed_frame_detect.json
  stages/25-killfeed_stage1_2.json
  stages/30-killfeed_segmentation.json
  stages/40-killfeed_ocr_preprocess.json
  inputs/10-scoreboard_detect.rgb   (only when raw storage is opted in)
  inputs/20-killfeed_frame_detect.rgb
  inputs/25-killfeed_stage1_2.bin (concatenated gray templates + ROI pixels)
  inputs/30-killfeed_segmentation.bin (concatenated gray templates + RGB strips)
  inputs/40-killfeed_ocr_preprocess.rgb

Manifest/stage invariants:
  * `localOnly: true`, `retention: "debug-opt-in-local"`, `containsRawPixels`;
  * each stage envelope has schemaVersion, stage, order, branch, algoVersion,
    tool, input metadata, result, inputSha256, outputSha256, envelope path;
  * canonical result hash excludes runtimeMs so deterministic replay compares
    semantic payloads, not timing;
  * raw pixel/plan inputs are only stored when explicitly requested and are
    referenced by SHA-256 (never committed).

Replay CLI:
  parity_trace.py --self-test
  parity_trace.py --write-demo <ignored-dir>
  parity_trace.py --validate <bundle-dir>
  parity_trace.py --replay <bundle-dir> [--replay-from-stage STAGE] [--cached-ocr]

Cached OCR hook: `--cached-ocr` on a killfeed OCR-plan trace replaces recorded
`ocrResults` with stored `rawCacheEntries` and re-runs only local planning, then
requires raw OCR evidence (rawText/results/topCandidates/textFlags), normalized
digests, strip geometry and role labels to match the recorded trace, proving
raw-vs-resolved separation without invoking an OCR backend.
"""
from __future__ import annotations

import argparse
import copy
import json
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

from PIL import Image

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))
import killfeed_detect_parity as kdp  # noqa: E402
import killfeed_detector as kd  # noqa: E402
import killfeed_parity as kp  # noqa: E402
import rust_parity as rp  # noqa: E402

TOOL_NAME = "crates/engine/scripts/vision/parity_trace.py"
TRACE_SCHEMA = "gegenschlag-pipeline-trace-v1"
TRACE_SCHEMA_VERSION = 1
STAGE_SCHEMA = "gegenschlag-trace-stage-v1"
LOCAL_RETENTION = "debug-opt-in-local"

STAGE_REGISTRY: dict[str, dict[str, Any]] = {
    "scoreboard_detect": {
        "order": 10,
        "branch": "scoreboard",
        "implemented": True,
        "algoVersion": "scoreboard-detector-v1",
        "extension": "scoreboard presence/layout pixel detector",
    },
    "killfeed_frame_detect": {
        "order": 20,
        "branch": "killfeed",
        "implemented": True,
        "algoVersion": "killfeed-detector-v1",
        "extension": "Stage 1A killfeed ROI presence/row-band detection",
    },
    "killfeed_stage1_2": {
        "order": 25,
        "branch": "killfeed",
        "implemented": True,
        "algoVersion": "killfeed-stage1-prepass+stage2-segmentation-v1",
        "extension": "Combined Stage 1A prepass -> Stage 2 row segmentation",
    },
    "killfeed_segmentation": {
        "order": 30,
        "branch": "killfeed",
        "implemented": True,
        "algoVersion": "killfeed-segmentation-v1",
        "extension": "Stage 2 role/icon segmentation (killer/assister/victim distinct)",
    },
    "killfeed_ocr_preprocess": {
        "order": 40,
        "branch": "killfeed",
        "implemented": True,
        "algoVersion": "killfeed-ocr-plan-v1",
        "extension": "name-strip preprocessing/cache/batching planner",
    },
    "killfeed_ocr_raw": {
        "order": 50,
        "branch": "killfeed",
        "implemented": "cached_hook",
        "extension": "external OCR probe raw results; replay via --cached-ocr",
    },
    "normalize_identity": {
        "order": 60,
        "branch": "killfeed",
        "implemented": False,
        "extension": "parser/identity resolution/evidence store (keep unknowns)",
    },
    "economy_projection": {
        "order": 70,
        "branch": "shared",
        "implemented": False,
        "extension": "round facts + economy ledger projection (versioned rules)",
    },
}


def canonical_sha256(value: Any) -> str:
    return rp.canonical_sha256(value)


def _now() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def extension_points() -> list[dict[str, Any]]:
    return [
        {
            "stage": name,
            "order": meta["order"],
            "branch": meta["branch"],
            "implemented": meta["implemented"],
            "extension": meta["extension"],
        }
        for name, meta in sorted(STAGE_REGISTRY.items(), key=lambda kv: kv[1]["order"])
        if meta["implemented"] is not True
    ]


def _stage_envelope(
    stage: str,
    algo_version: str,
    tool: str,
    input_meta: dict,
    result: dict,
    runtime_ms: float = 0.0,
) -> dict:
    if stage not in STAGE_REGISTRY:
        raise ValueError(f"unregistered trace stage: {stage}")
    meta = STAGE_REGISTRY[stage]
    return {
        "schema": STAGE_SCHEMA,
        "schemaVersion": TRACE_SCHEMA_VERSION,
        "stage": stage,
        "order": meta["order"],
        "branch": meta["branch"],
        "algoVersion": algo_version,
        "tool": tool,
        "input": input_meta,
        "result": result,
        "runtimeMs": round(float(runtime_ms), 4),
        "localOnly": True,
        "retention": LOCAL_RETENTION,
        "inputSha256": canonical_sha256(input_meta),
        "outputSha256": canonical_sha256(result),
    }


def write_trace_stage(
    bundle_dir: Path,
    stage: str,
    *,
    algo_version: str,
    tool: str,
    input_meta: dict,
    result: dict,
    runtime_ms: float = 0.0,
    raw_input: bytes | None = None,
    raw_extension: str = ".bin",
) -> dict:
    """Write/replace one stage envelope + manifest entry (local-only)."""
    bundle_dir = Path(bundle_dir)
    bundle_dir.mkdir(parents=True, exist_ok=True)
    meta = STAGE_REGISTRY[stage]
    envelope = _stage_envelope(stage, algo_version, tool, input_meta, result, runtime_ms)
    stage_rel = f"stages/{meta['order']:02d}-{stage}.json"
    stage_path = bundle_dir / stage_rel
    stage_path.parent.mkdir(parents=True, exist_ok=True)
    stage_path.write_text(
        json.dumps(envelope, ensure_ascii=False, indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
    )
    raw_rel = None
    raw_sha = None
    if raw_input is not None:
        ext = raw_extension if raw_extension.startswith(".") else f".{raw_extension}"
        raw_rel = f"inputs/{meta['order']:02d}-{stage}{ext}"
        raw_path = bundle_dir / raw_rel
        raw_path.parent.mkdir(parents=True, exist_ok=True)
        raw_path.write_bytes(raw_input)
        raw_sha = __import__("hashlib").sha256(raw_input).hexdigest()

    manifest_path = bundle_dir / "manifest.json"
    manifest = None
    if manifest_path.is_file():
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    if not isinstance(manifest, dict) or manifest.get("schema") != TRACE_SCHEMA:
        manifest = {
            "schema": TRACE_SCHEMA,
            "schemaVersion": TRACE_SCHEMA_VERSION,
            "tool": TOOL_NAME,
            "createdAtUtc": _now(),
            "localOnly": True,
            "retention": LOCAL_RETENTION,
            "containsRawPixels": False,
            "note": "Local-only eval/debug trace; raw inputs/captures must not be committed.",
            "extensionPoints": extension_points(),
            "stages": [],
        }
    manifest["updatedAtUtc"] = _now()
    manifest["localOnly"] = True
    manifest["retention"] = LOCAL_RETENTION
    manifest["extensionPoints"] = extension_points()
    stages = [s for s in manifest.get("stages", []) if s.get("stage") != stage]
    entry = {
        "stage": stage,
        "order": meta["order"],
        "branch": meta["branch"],
        "schemaVersion": TRACE_SCHEMA_VERSION,
        "algoVersion": algo_version,
        "tool": tool,
        "status": "complete",
        "envelopePath": stage_rel,
        "inputSha256": envelope["inputSha256"],
        "outputSha256": envelope["outputSha256"],
        "rawInputPath": raw_rel,
        "rawInputSha256": raw_sha,
        "retention": LOCAL_RETENTION,
    }
    stages.append(entry)
    stages.sort(key=lambda s: (int(s["order"]), str(s["stage"])))
    manifest["stages"] = stages
    manifest["stageCount"] = len(stages)
    manifest["containsRawPixels"] = any(s.get("rawInputPath") for s in stages)
    manifest_path.write_text(
        json.dumps(manifest, ensure_ascii=False, indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
    )
    return manifest


def load_trace_bundle(bundle_dir: Path) -> tuple[dict, dict[str, dict], list[str]]:
    """Read + validate a bundle; returns (manifest, envelopes_by_stage, issues)."""
    bundle_dir = Path(bundle_dir)
    issues: list[str] = []
    manifest_path = bundle_dir / "manifest.json"
    if not manifest_path.is_file():
        return {}, {}, [f"manifest not found: {manifest_path}"]
    try:
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    except Exception as exc:  # noqa: BLE001
        return {}, {}, [f"invalid manifest JSON: {exc}"]
    if manifest.get("schema") != TRACE_SCHEMA:
        issues.append(f"unsupported trace schema: {manifest.get('schema')!r}")
    if manifest.get("schemaVersion") != TRACE_SCHEMA_VERSION:
        issues.append(f"unsupported trace schemaVersion: {manifest.get('schemaVersion')!r}")
    if manifest.get("localOnly") is not True:
        issues.append("manifest.localOnly must be true")
    if manifest.get("retention") != LOCAL_RETENTION:
        issues.append(f"manifest.retention unexpected: {manifest.get('retention')!r}")
    envelopes: dict[str, dict] = {}
    seen_orders: set[tuple[int, str]] = set()
    for entry in manifest.get("stages") or []:
        stage = entry.get("stage")
        if stage not in STAGE_REGISTRY:
            issues.append(f"unknown stage in manifest: {stage!r}")
            continue
        if stage in envelopes:
            issues.append(f"duplicate stage in manifest: {stage}")
            continue
        if entry.get("order") != STAGE_REGISTRY[stage]["order"]:
            issues.append(f"{stage}: manifest order mismatch")
        key = (int(entry.get("order", -1)), stage)
        if key in seen_orders:
            issues.append(f"duplicate stage order/branch key: {key}")
        seen_orders.add(key)
        env_path = bundle_dir / str(entry.get("envelopePath"))
        if not env_path.is_file():
            issues.append(f"{stage}: envelope missing: {entry.get('envelopePath')}")
            continue
        try:
            envelope = json.loads(env_path.read_text(encoding="utf-8"))
        except Exception as exc:  # noqa: BLE001
            issues.append(f"{stage}: invalid envelope JSON: {exc}")
            continue
        if envelope.get("schema") != STAGE_SCHEMA:
            issues.append(f"{stage}: unexpected envelope schema")
        if envelope.get("stage") != stage:
            issues.append(f"{stage}: envelope stage mismatch")
        if envelope.get("localOnly") is not True:
            issues.append(f"{stage}: envelope.localOnly must be true")
        calc_input_sha = canonical_sha256(envelope.get("input"))
        calc_output_sha = canonical_sha256(envelope.get("result"))
        if calc_input_sha != envelope.get("inputSha256") or calc_input_sha != entry.get("inputSha256"):
            issues.append(f"{stage}: input hash mismatch")
        if calc_output_sha != envelope.get("outputSha256") or calc_output_sha != entry.get("outputSha256"):
            issues.append(f"{stage}: output hash mismatch")
        raw_rel = entry.get("rawInputPath")
        if raw_rel:
            raw_path = bundle_dir / str(raw_rel)
            if not raw_path.is_file():
                issues.append(f"{stage}: raw input missing: {raw_rel}")
            else:
                import hashlib

                got = hashlib.sha256(raw_path.read_bytes()).hexdigest()
                if got != entry.get("rawInputSha256"):
                    issues.append(f"{stage}: raw input hash mismatch")
        envelopes[stage] = envelope
    expected_orders = sorted(
        (e["order"], e["stage"]) for e in manifest.get("stages") or [] if "order" in e
    )
    if expected_orders != sorted(seen_orders):
        issues.append("manifest stage ordering invalid")
    return manifest, envelopes, issues


def _scoreboard_result_from_envelope(env: dict) -> dict:
    return {
        "algoVersion": env.get("algoVersion"),
        "input": env.get("input"),
        "detection": env.get("detection"),
    }


def _killfeed_result_from_envelope(env: dict) -> dict:
    return {
        "ocrCacheKey": env.get("ocrCacheKey"),
        "roleSemantics": env.get("roleSemantics"),
        "input": env.get("input"),
        "plan": env.get("plan"),
        "normalizedStrips": env.get("normalizedStrips"),
    }


def _segment_result_from_envelope(env: dict) -> dict:
    return {
        "algoVersion": env.get("algoVersion"),
        "stageBoundary": env.get("stageBoundary"),
        "semantics": env.get("semantics"),
        "input": env.get("input"),
        "rowKeys": env.get("rowKeys"),
        "rows": env.get("rows"),
    }


def _frame_detect_result_from_envelope(env: dict) -> dict:
    return {
        "algoVersion": env.get("algoVersion"),
        "input": env.get("input"),
        "detection": env.get("detection"),
    }


def _combined_result_from_envelope(env: dict) -> dict:
    return {
        "algoVersion": env.get("algoVersion"),
        "stageBoundary": env.get("stageBoundary"),
        "semantics": env.get("semantics"),
        "input": env.get("input"),
        "detection": env.get("detection"),
        "slotScores": env.get("slotScores"),
        "rows": env.get("rows"),
    }


def _compare_cached_ocr_evidence(recorded_result: dict, replay_result: dict) -> list[str]:
    issues: list[str] = []
    rec_raw = (recorded_result.get("plan") or {}).get("rawRecords") or []
    rep_raw = (replay_result.get("plan") or {}).get("rawRecords") or []
    if len(rec_raw) != len(rep_raw):
        return [f"raw record count mismatch {len(rec_raw)} != {len(rep_raw)}"]
    evidence_fields = (
        "stripId",
        "role",
        "roleBox",
        "cropBox",
        "normalized",
        "ocrStatus",
        "rawText",
        "confidence",
        "results",
        "topCandidates",
        "textFlags",
        "error",
        "rawTextPreserved",
    )
    for a, b in zip(rec_raw, rep_raw):
        for field in evidence_fields:
            if a.get(field) != b.get(field):
                issues.append(
                    f"{a.get('stripId')}: cached OCR evidence mismatch on {field}: "
                    f"{a.get(field)!r} != {b.get(field)!r}"
                )
    rep_strips = {s.get("stripId"): s for s in (replay_result.get("plan") or {}).get("stripRecords") or []}
    rec_strips = {s.get("stripId"): s for s in (recorded_result.get("plan") or {}).get("stripRecords") or []}
    for sid, recorded in rec_strips.items():
        replayed = rep_strips.get(sid)
        if replayed is None:
            issues.append(f"{sid}: missing in cached replay")
            continue
        for field in (
            "role",
            "roleBox",
            "cropBox",
            "normalized",
            "nameCacheStatus",
            "clusterId",
            "clusterReason",
            "lowQuality",
            "roleAmbiguous",
        ):
            if recorded.get(field) != replayed.get(field):
                issues.append(f"{sid}: cached replay strip mismatch on {field}")
    if recorded_result.get("normalizedStrips") != replay_result.get("normalizedStrips"):
        issues.append("normalizedStrips changed in cached OCR replay")
    return issues


def replay_trace_bundle(
    bundle_dir: Path,
    bin_path: Path,
    *,
    from_stage: str | None = None,
    cached_ocr: bool = False,
) -> dict:
    bundle_dir = Path(bundle_dir)
    manifest, envelopes, issues = load_trace_bundle(bundle_dir)
    entries: list[dict] = []
    if issues:
        return {
            "bundle": str(bundle_dir),
            "status": "invalid_trace_bundle",
            "issues": issues,
            "stages": [],
            "ok": False,
        }
    target_meta = None
    if from_stage:
        if from_stage not in STAGE_REGISTRY:
            return {
                "bundle": str(bundle_dir),
                "status": "unknown_stage",
                "issues": [f"unknown --replay-from-stage: {from_stage}"],
                "stages": [],
                "ok": False,
            }
        target_meta = STAGE_REGISTRY[from_stage]

    def selected(stage: str) -> bool:
        if target_meta is None:
            return True
        return STAGE_REGISTRY[stage]["order"] >= target_meta["order"]

    # Cached OCR replay from the raw OCR stage targets the recorded planning
    # stage without executing the external probe.
    extension_target_served = False
    if cached_ocr and from_stage == "killfeed_ocr_raw" and "killfeed_ocr_preprocess" in envelopes:
        entries.append(
            _replay_killfeed_stage(
                bundle_dir, envelopes["killfeed_ocr_preprocess"], bin_path, cached_ocr=True,
                label="killfeed_ocr_raw",
            )
        )
        extension_target_served = True
        # Keep the order filter at the requested stage so earlier stages are
        # skipped; the cached hook already satisfied the raw OCR stage.
        target_meta = STAGE_REGISTRY[from_stage]

    for stage in sorted(envelopes, key=lambda s: STAGE_REGISTRY[s]["order"]):
        if not selected(stage):
            continue
        if stage == "scoreboard_detect":
            entries.append(_replay_scoreboard_stage(bundle_dir, envelopes[stage], bin_path))
        elif stage == "killfeed_frame_detect":
            entries.append(_replay_frame_detect_stage(bundle_dir, envelopes[stage], bin_path))
        elif stage == "killfeed_stage1_2":
            entries.append(_replay_combined_stage(bundle_dir, envelopes[stage], bin_path))
        elif stage == "killfeed_segmentation":
            entries.append(_replay_segmentation_stage(bundle_dir, envelopes[stage], bin_path))
        elif stage == "killfeed_ocr_preprocess":
            entries.append(
                _replay_killfeed_stage(
                    bundle_dir, envelopes[stage], bin_path, cached_ocr=cached_ocr
                )
            )
        else:
            entries.append(
                {
                    "stage": stage,
                    "status": "pending_extension",
                    "note": STAGE_REGISTRY[stage].get("extension", "not implemented"),
                }
            )
    # Explicitly report a requested future extension point even if later
    # recorded stages also ran (e.g. cached OCR preprocess stage).
    if from_stage and target_meta is not None and not extension_target_served:
        if STAGE_REGISTRY[from_stage]["implemented"] is not True and not any(
            e.get("stage") == from_stage for e in entries
        ):
            entries.append(
                {
                    "stage": from_stage,
                    "status": "pending_extension",
                    "note": STAGE_REGISTRY[from_stage].get("extension", "not implemented"),
                }
            )
    ok = all(e.get("status") in ("pass", "pending_extension") for e in entries)
    return {
        "bundle": str(bundle_dir),
        "status": "ok" if ok else "replay_mismatch",
        "fromStage": from_stage,
        "cachedOcr": cached_ocr,
        "stages": entries,
        "issues": [e for e in entries if e.get("status") not in ("pass", "pending_extension")],
        "ok": ok,
    }


def _raw_path_for(bundle_dir: Path, manifest: dict, stage: str) -> Path | None:
    for entry in manifest.get("stages") or []:
        if entry.get("stage") == stage and entry.get("rawInputPath"):
            return bundle_dir / str(entry["rawInputPath"])
    return None


def _replay_scoreboard_stage(bundle_dir: Path, envelope: dict, bin_path: Path) -> dict:
    stage = "scoreboard_detect"
    manifest, _, _ = load_trace_bundle(bundle_dir)
    raw_path = _raw_path_for(bundle_dir, manifest, stage)
    if raw_path is None or not raw_path.is_file():
        return {
            "stage": stage,
            "status": "missing_raw_input",
            "note": "trace bundle did not store raw pixels; cannot re-run detector",
        }
    input_meta = envelope.get("input") or {}
    raw = raw_path.read_bytes()
    fmt = input_meta.get("format", "rgb8")
    try:
        env, elapsed = rp.invoke_rust(
            bin_path,
            raw,
            int(input_meta["width"]),
            int(input_meta["height"]),
            fmt,
            input_meta.get("inputKind", "roi"),
            (int(input_meta["roiOrigin"]["x"]), int(input_meta["roiOrigin"]["y"])),
            float(input_meta.get("presenceThreshold", 0.5)),
        )
    except Exception as exc:  # noqa: BLE001
        return {"stage": stage, "status": "error", "note": str(exc)}
    result = _scoreboard_result_from_envelope(env)
    recorded = envelope.get("result") or {}
    got_sha = canonical_sha256(result)
    rec_sha = canonical_sha256(recorded)
    ok = got_sha == rec_sha
    return {
        "stage": stage,
        "status": "pass" if ok else "mismatch",
        "mode": "rerun",
        "recordedOutputSha256": rec_sha,
        "replayedOutputSha256": got_sha,
        "runtimeMs": round(elapsed, 4),
    }


def _replay_segmentation_stage(bundle_dir: Path, envelope: dict, bin_path: Path) -> dict:
    stage = "killfeed_segmentation"
    manifest, _, _ = load_trace_bundle(bundle_dir)
    raw_path = _raw_path_for(bundle_dir, manifest, stage)
    if raw_path is None or not raw_path.is_file():
        return {
            "stage": stage,
            "status": "missing_raw_input",
            "note": "trace bundle did not store raw template/strip buffers; cannot re-run segmentation",
        }
    raw = raw_path.read_bytes()
    input_meta = envelope.get("input") or {}
    plan = input_meta.get("plan")
    if not isinstance(plan, dict):
        return {"stage": stage, "status": "error", "note": "trace stage missing stored plan"}
    try:
        envelopes, elapsed_list = kp.invoke_segment_rust(bin_path, raw, plan, repeat=1)
    except Exception as exc:  # noqa: BLE001
        return {"stage": stage, "status": "error", "note": str(exc)}
    replay_result = _segment_result_from_envelope(envelopes[0])
    recorded = envelope.get("result") or {}
    got_sha = canonical_sha256(replay_result)
    rec_sha = canonical_sha256(recorded)
    ok = got_sha == rec_sha
    return {
        "stage": stage,
        "status": "pass" if ok else "mismatch",
        "mode": "rerun",
        "recordedOutputSha256": rec_sha,
        "replayedOutputSha256": got_sha,
        "runtimeMs": round(elapsed_list[0] if elapsed_list else 0.0, 4),
    }


def _replay_frame_detect_stage(bundle_dir: Path, envelope: dict, bin_path: Path) -> dict:
    stage = "killfeed_frame_detect"
    manifest, _, _ = load_trace_bundle(bundle_dir)
    raw_path = _raw_path_for(bundle_dir, manifest, stage)
    if raw_path is None or not raw_path.is_file():
        return {
            "stage": stage,
            "status": "missing_raw_input",
            "note": "trace bundle did not store raw ROI pixels; cannot re-run detector",
        }
    input_meta = envelope.get("input") or {}
    raw = raw_path.read_bytes()
    fmt = input_meta.get("format", "rgb8")
    origin_meta = input_meta.get("roiOrigin") or {}
    try:
        env, elapsed = kdp.invoke_rust_detect(
            bin_path,
            raw,
            int(input_meta["width"]),
            int(input_meta["height"]),
            fmt=fmt,
            roi_origin=(int(origin_meta.get("x", 0)), int(origin_meta.get("y", 0))),
            presence_threshold=float(input_meta.get("presenceThreshold", kd.DEFAULT_PRESENCE_THRESHOLD)),
            change_threshold=float(input_meta.get("changeThreshold", kd.DEFAULT_CHANGE_THRESHOLD)),
        )
    except Exception as exc:  # noqa: BLE001
        return {"stage": stage, "status": "error", "note": str(exc)}
    result = _frame_detect_result_from_envelope(env)
    recorded = envelope.get("result") or {}
    got_sha = canonical_sha256(result)
    rec_sha = canonical_sha256(recorded)
    ok = got_sha == rec_sha
    return {
        "stage": stage,
        "status": "pass" if ok else "mismatch",
        "mode": "rerun",
        "recordedOutputSha256": rec_sha,
        "replayedOutputSha256": got_sha,
        "runtimeMs": round(elapsed, 4),
    }


def _invoke_combined_cli(bin_path: Path, raw: bytes, plan: dict) -> tuple[dict, float]:
    plan_text = json.dumps(plan, sort_keys=True, separators=(",", ":"))
    with tempfile.TemporaryDirectory(prefix="ggsc-trace-comb-") as td:
        plan_path = Path(td) / "plan.json"
        plan_path.write_text(plan_text, encoding="utf-8")
        cmd = [
            str(bin_path),
            "killfeed-stage1-2",
            "--input", "-",
            "--plan", str(plan_path),
            "--compact",
        ]
        started = time.perf_counter()
        proc = subprocess.run(cmd, input=raw, capture_output=True, check=False)
        elapsed = (time.perf_counter() - started) * 1000.0
        if proc.returncode != 0:
            raise RuntimeError(
                f"Rust killfeed-stage1-2 failed ({proc.returncode}): "
                f"{proc.stderr.decode('utf-8', errors='replace').strip()}"
            )
        return json.loads(proc.stdout.decode("utf-8")), elapsed


def _replay_combined_stage(bundle_dir: Path, envelope: dict, bin_path: Path) -> dict:
    stage = "killfeed_stage1_2"
    manifest, _, _ = load_trace_bundle(bundle_dir)
    raw_path = _raw_path_for(bundle_dir, manifest, stage)
    if raw_path is None or not raw_path.is_file():
        return {
            "stage": stage,
            "status": "missing_raw_input",
            "note": "trace bundle did not store raw template/ROI buffers; cannot re-run combined stage",
        }
    input_meta = envelope.get("input") or {}
    plan = input_meta.get("plan")
    if not isinstance(plan, dict):
        return {"stage": stage, "status": "error", "note": "trace stage missing stored plan"}
    raw = raw_path.read_bytes()
    try:
        env, elapsed = _invoke_combined_cli(bin_path, raw, plan)
    except Exception as exc:  # noqa: BLE001
        return {"stage": stage, "status": "error", "note": str(exc)}
    result = _combined_result_from_envelope(env)
    recorded = envelope.get("result") or {}
    got_sha = canonical_sha256(result)
    rec_sha = canonical_sha256(recorded)
    ok = got_sha == rec_sha
    return {
        "stage": stage,
        "status": "pass" if ok else "mismatch",
        "mode": "rerun",
        "recordedOutputSha256": rec_sha,
        "replayedOutputSha256": got_sha,
        "runtimeMs": round(elapsed, 4),
    }


def _replay_killfeed_stage(
    bundle_dir: Path,
    envelope: dict,
    bin_path: Path,
    *,
    cached_ocr: bool,
    label: str = "killfeed_ocr_preprocess",
) -> dict:
    stage = label
    manifest, _, _ = load_trace_bundle(bundle_dir)
    raw_stage = envelope.get("stage")
    raw_path = _raw_path_for(bundle_dir, manifest, raw_stage)
    if raw_path is None or not raw_path.is_file():
        return {
            "stage": stage,
            "status": "missing_raw_input",
            "note": "trace bundle did not store raw pixels; cannot re-run planner",
        }
    raw = raw_path.read_bytes()
    input_meta = envelope.get("input") or {}
    plan = copy.deepcopy(input_meta.get("plan"))
    if not isinstance(plan, dict):
        return {"stage": stage, "status": "error", "note": "trace stage missing stored plan"}
    recorded = envelope.get("result") or {}
    if cached_ocr:
        # Replace live OCR results with stored raw-cache entries (cached-OCR hook).
        plan.pop("ocrResults", None)
        raw_cache_entries = (recorded.get("plan") or {}).get("rawCacheEntries") or []
        existing = plan.get("rawCache") or []
        plan["rawCache"] = list(existing) + list(raw_cache_entries)
        if not plan["rawCache"]:
            return {
                "stage": stage,
                "status": "error",
                "note": "cached-OCR replay requested but trace has no rawCacheEntries",
            }
    try:
        env, elapsed = kp.invoke_killfeed_plan(
            bin_path,
            raw,
            int(input_meta["width"]),
            int(input_meta["height"]),
            input_meta.get("format", "rgb8"),
            plan,
        )
    except Exception as exc:  # noqa: BLE001
        return {"stage": stage, "status": "error", "note": str(exc)}
    replay_result = _killfeed_result_from_envelope(env)
    if cached_ocr:
        issues = _compare_cached_ocr_evidence(recorded, replay_result)
        return {
            "stage": stage,
            "status": "pass" if not issues else "mismatch",
            "mode": "cached_ocr_raw_cache_replay",
            "rawEvidenceRecords": len((replay_result.get("plan") or {}).get("rawRecords") or []),
            "issues": issues,
            "runtimeMs": round(elapsed, 4),
        }
    got_sha = canonical_sha256(replay_result)
    rec_sha = canonical_sha256(recorded)
    ok = got_sha == rec_sha
    return {
        "stage": stage,
        "status": "pass" if ok else "mismatch",
        "mode": "rerun",
        "recordedOutputSha256": rec_sha,
        "replayedOutputSha256": got_sha,
        "runtimeMs": round(elapsed, 4),
    }


def write_demo_bundle(bundle_dir: Path, bin_path: Path) -> dict:
    """Create a synthetic local trace bundle exercising both implemented stages."""
    import scoreboard_detector as sb_ref

    bundle_dir = Path(bundle_dir)
    if bundle_dir.exists():
        for child in sorted(bundle_dir.rglob("*"), reverse=True):
            if child.is_file() or child.is_symlink():
                child.unlink()
            elif child.is_dir():
                child.rmdir()
    # Stage 1: synthetic scoreboard ROI.
    sb_img = sb_ref._synthetic_game_background(872, 367, seed=11)
    sb_ref._draw_synthetic_scoreboard(sb_img)
    sb_raw = sb_img.convert("RGB").tobytes()
    scoreboard_input = {
        "width": 872,
        "height": 367,
        "format": "rgb8",
        "inputKind": "roi",
        "roiOrigin": {"x": 206, "y": 173},
        "presenceThreshold": 0.5,
    }
    sb_env, sb_ms = rp.invoke_rust(
        bin_path, sb_raw, 872, 367, "rgb8", "roi", (206, 173), 0.5
    )
    sb_result = _scoreboard_result_from_envelope(sb_env)
    write_trace_stage(
        bundle_dir,
        "scoreboard_detect",
        algo_version=sb_env.get("algoVersion", "scoreboard-detector-v1"),
        tool=sb_env.get("tool", "gegenschlag-vision scoreboard-detect"),
        input_meta=scoreboard_input,
        result=sb_result,
        runtime_ms=sb_ms,
        raw_input=sb_raw,
        raw_extension=".rgb",
    )

    # Stage 1A: synthetic killfeed ROI presence/row-band detection.
    kf_im = kd._synthetic_background(409, 184, "neutral", rng_seed=7)
    kd._draw_synthetic_row(kf_im, 0, seed=1)
    kf_raw = kf_im.convert("RGB").tobytes()
    kf_origin = (871, 37)
    kf_env, kf_detect_ms = kdp.invoke_rust_detect(
        bin_path, kf_raw, 409, 184, fmt="rgb8", roi_origin=kf_origin
    )
    kf_result = _frame_detect_result_from_envelope(kf_env)
    kf_input = {
        "width": 409,
        "height": 184,
        "format": "rgb8",
        "roiOrigin": {"x": kf_origin[0], "y": kf_origin[1]},
        "presenceThreshold": kd.DEFAULT_PRESENCE_THRESHOLD,
        "changeThreshold": kd.DEFAULT_CHANGE_THRESHOLD,
    }
    write_trace_stage(
        bundle_dir,
        "killfeed_frame_detect",
        algo_version=kf_env.get("algoVersion", "killfeed-detector-v1"),
        tool=kf_env.get("tool", "gegenschlag-vision killfeed-detect"),
        input_meta=kf_input,
        result=kf_result,
        runtime_ms=kf_detect_ms,
        raw_input=kf_raw,
        raw_extension=".rgb",
    )

    # Combined Stage 1A -> Stage 2 on synthetic ROI + synthetic gray template.
    comb_tpl_w, comb_tpl_h = 10, 8
    comb_tpl = bytes((110 + (i % comb_tpl_w) * 10 + (i // comb_tpl_w) * 4) for i in range(comb_tpl_w * comb_tpl_h))
    comb_raw = comb_tpl + kf_raw
    comb_plan = {
        "schema": "killfeed-stage1-2-input-v1",
        "schemaVersion": 1,
        "roiOrigin": {"x": kf_origin[0], "y": kf_origin[1]},
        "config": {
            "detector": {
                "presenceThreshold": kd.DEFAULT_PRESENCE_THRESHOLD,
                "changeThreshold": kd.DEFAULT_CHANGE_THRESHOLD,
            },
            "segment": {"expectedIconHeight": 10.0},
        },
        "templates": [{
            "rawIconId": "trace_synthetic_icon",
            "canonicalWeaponId": "trace_synthetic_icon",
            "iconClass": "weapon",
            "semanticGroup": "rifle",
            "modifierFlags": [],
            "isKnife": False,
            "isWeapon": True,
            "isModifier": False,
            "isEnvironment": False,
            "isAssistMarker": False,
            "meaning": "synthetic trace icon",
            "width": comb_tpl_w,
            "height": comb_tpl_h,
            "offset": 0,
            "length": len(comb_tpl),
        }],
        "roi": {
            "width": 409,
            "height": 184,
            "format": "rgb8",
            "offset": len(comb_tpl),
            "length": len(kf_raw),
        },
    }
    comb_env, comb_ms = _invoke_combined_cli(bin_path, comb_raw, comb_plan)
    comb_result = _combined_result_from_envelope(comb_env)
    comb_input = {
        "schema": "killfeed-stage1-2-input-v1",
        "plan": comb_plan,
    }
    write_trace_stage(
        bundle_dir,
        "killfeed_stage1_2",
        algo_version=comb_env.get(
            "algoVersion", "killfeed-stage1-prepass+stage2-segmentation-v1"
        ),
        tool=comb_env.get("tool", "gegenschlag-vision killfeed-stage1-2"),
        input_meta=comb_input,
        result=comb_result,
        runtime_ms=comb_ms,
        raw_input=comb_raw,
        raw_extension=".bin",
    )

    # Stage 2: synthetic killfeed row segmentation (raw template + strip blob).
    with tempfile.TemporaryDirectory(prefix="ggsc-trace-seg-") as td_str:
        seg_manifest, seg_rows = kp.synthetic_segment_rust_fixture(Path(td_str) / "seg")
        seg_raw, seg_plan, _seg_decoded = kp.build_segment_rust_request(
            seg_rows, seg_manifest
        )
        seg_envs, seg_ms = kp.invoke_segment_rust(
            bin_path, seg_raw, seg_plan, repeat=1
        )
        seg_env = seg_envs[0]
        seg_result = _segment_result_from_envelope(seg_env)
        seg_input = {
            "schema": kp.SEGMENT_PLAN_SCHEMA,
            "plan": seg_plan,
        }
        write_trace_stage(
            bundle_dir,
            "killfeed_segmentation",
            algo_version=seg_env.get("algoVersion", "killfeed-segmentation-v1"),
            tool=seg_env.get("tool", "gegenschlag-vision killfeed-segment"),
            input_meta=seg_input,
            result=seg_result,
            runtime_ms=seg_ms[0],
            raw_input=seg_raw,
            raw_extension=".bin",
        )

    # Stage 3: synthetic killfeed OCR planning with one OCR result then a
    # cached raw-cache replay trace.
    with tempfile.TemporaryDirectory(prefix="ggsc-trace-kf-") as td_str:
        td = Path(td_str)
        rows, _contracts = kp.synthetic_segmentation_fixture(td)
        groups, adapt_issues = kp.build_plan_groups(rows)
        if adapt_issues or not groups:
            raise RuntimeError(f"demo adapter failed: {adapt_issues}")
        group = groups[0]
        image = Image.open(group["imagePath"]).convert("RGB")
        width, height = image.size
        raw = image.tobytes()
        plan_base = {
            "schema": kp.PLAN_INPUT_SCHEMA,
            "schemaVersion": 1,
            "rows": group["rows"],
        }
        env1, _ = kp.invoke_killfeed_plan(bin_path, raw, width, height, "rgb8", plan_base)
        tasks = (env1.get("plan") or {}).get("batchPlan", {}).get("tasks") or []
        plan_with_ocr = copy.deepcopy(plan_base)
        plan_with_ocr["ocrResults"] = [
            {
                "stripId": t["stripId"],
                "raw": {
                    "results": [
                        {"text": f"Trace{idx}{t['role']}", "confidence": 0.9},
                        {"text": f"Trace{idx}{t['role']}Alt", "confidence": 0.8},
                    ],
                    "meta": {"mode": "engine"},
                },
            }
            for idx, t in enumerate(tasks)
        ]
        env2, kf_ms = kp.invoke_killfeed_plan(
            bin_path, raw, width, height, "rgb8", plan_with_ocr
        )
        kf_result = _killfeed_result_from_envelope(env2)
        kf_input = {
            "width": width,
            "height": height,
            "format": "rgb8",
            "plan": plan_with_ocr,
        }
        write_trace_stage(
            bundle_dir,
            "killfeed_ocr_preprocess",
            algo_version=env2.get("algoVersion", "killfeed-ocr-plan-v1"),
            tool=env2.get("tool", "gegenschlag-vision killfeed-ocr-plan"),
            input_meta=kf_input,
            result=kf_result,
            runtime_ms=kf_ms,
            raw_input=raw,
            raw_extension=".rgb",
        )
    manifest, _, issues = load_trace_bundle(bundle_dir)
    return {"manifest": manifest, "issues": issues}


def run_self_test(bin_path: Path) -> int:
    checks: list[tuple[str, bool, str]] = []

    def check(name: str, ok: bool, detail: str = "") -> None:
        checks.append((name, bool(ok), detail))

    with tempfile.TemporaryDirectory(prefix="ggsc-trace-") as td_str:
        bundle = Path(td_str) / "bundle"
        written = write_demo_bundle(bundle, bin_path)
        manifest, envelopes, issues = load_trace_bundle(bundle)
        check("demo trace bundle validates", not issues and written["issues"] == [], str(issues))
        check(
            "manifest local-only/retention flags explicit",
            manifest.get("localOnly") is True
            and manifest.get("retention") == LOCAL_RETENTION
            and manifest.get("containsRawPixels") is True,
            str({k: manifest.get(k) for k in ("localOnly", "retention", "containsRawPixels")}),
        )
        check(
            "implemented stages recorded",
            set(envelopes)
            == {
                "scoreboard_detect",
                "killfeed_frame_detect",
                "killfeed_stage1_2",
                "killfeed_segmentation",
                "killfeed_ocr_preprocess",
            },
            str(list(envelopes)),
        )
        check(
            "extension points include future killfeed/parser/economy stages",
            {p["stage"] for p in manifest.get("extensionPoints", [])}
            >= {
                "killfeed_ocr_raw",
                "normalize_identity",
                "economy_projection",
            }
            and "killfeed_frame_detect" not in {p["stage"] for p in manifest.get("extensionPoints", [])},
            str(manifest.get("extensionPoints")),
        )
        check(
            "Stage 1A + combined trace results carry detection/rows semantics",
            (envelopes["killfeed_frame_detect"].get("result") or {}).get("detection", {}).get("presence") is True
            and isinstance((envelopes["killfeed_stage1_2"].get("result") or {}).get("rows"), list)
            and ((envelopes["killfeed_stage1_2"].get("result") or {}).get("semantics") or {}).get("assisterIsNotKiller") is True,
            "stage1/combined result check",
        )
        replay = replay_trace_bundle(bundle, bin_path)
        check(
            "full replay reruns scoreboard + frame detect + combined + segmentation + planning",
            replay["ok"]
            and all(e["status"] == "pass" for e in replay["stages"])
            and {e["stage"] for e in replay["stages"]}
            == {
                "scoreboard_detect",
                "killfeed_frame_detect",
                "killfeed_stage1_2",
                "killfeed_segmentation",
                "killfeed_ocr_preprocess",
            },
            str(replay),
        )
        replay_seg = replay_trace_bundle(
            bundle, bin_path, from_stage="killfeed_segmentation"
        )
        check(
            "--replay-from-stage killfeed_segmentation skips earlier scoreboard stage",
            replay_seg["ok"]
            and [e["stage"] for e in replay_seg["stages"]]
            == ["killfeed_segmentation", "killfeed_ocr_preprocess"],
            str(replay_seg),
        )
        replay_kf = replay_trace_bundle(
            bundle, bin_path, from_stage="killfeed_ocr_preprocess"
        )
        check(
            "--replay-from-stage killfeed_ocr_preprocess skips scoreboard stage",
            replay_kf["ok"]
            and [e["stage"] for e in replay_kf["stages"]] == ["killfeed_ocr_preprocess"],
            str(replay_kf),
        )
        cached = replay_trace_bundle(
            bundle, bin_path, from_stage="killfeed_ocr_raw", cached_ocr=True
        )
        check(
            "cached OCR replay from killfeed_ocr_raw uses stored raw cache",
            cached["ok"]
            and cached["stages"]
            and cached["stages"][0]["mode"] == "cached_ocr_raw_cache_replay"
            and cached["stages"][0]["rawEvidenceRecords"] >= 1,
            str(cached),
        )
        cached_kf = replay_trace_bundle(
            bundle, bin_path, from_stage="killfeed_ocr_preprocess", cached_ocr=True
        )
        check(
            "cached OCR replay matches recorded raw evidence",
            cached_kf["ok"] and cached_kf["stages"][0]["status"] == "pass",
            str(cached_kf),
        )
        replay_stage1 = replay_trace_bundle(
            bundle, bin_path, from_stage="killfeed_frame_detect"
        )
        check(
            "--replay-from-stage killfeed_frame_detect reruns Stage 1A through OCR planning",
            replay_stage1["ok"]
            and [e["stage"] for e in replay_stage1["stages"]]
            == [
                "killfeed_frame_detect",
                "killfeed_stage1_2",
                "killfeed_segmentation",
                "killfeed_ocr_preprocess",
            ],
            str(replay_stage1),
        )
        ext = replay_trace_bundle(
            bundle, bin_path, from_stage="normalize_identity"
        )
        check(
            "future extension stage reports pending_extension",
            ext["ok"]
            and any(e["status"] == "pending_extension" for e in ext["stages"]),
            str(ext),
        )
        # Tamper detection: change result in a stage envelope.
        stage_file = bundle / "stages" / "10-scoreboard_detect.json"
        tampered = json.loads(stage_file.read_text(encoding="utf-8"))
        tampered["result"]["detection"]["roiDetection"]["presenceScore"] = 0.123
        stage_file.write_text(json.dumps(tampered), encoding="utf-8")
        _, _, tamper_issues = load_trace_bundle(bundle)
        check(
            "trace validation detects tampered output hash",
            any("output hash mismatch" in i for i in tamper_issues),
            str(tamper_issues),
        )
    failures = [c for c in checks if not c[1]]
    for name, ok, detail in checks:
        print(f"  [{'PASS' if ok else 'FAIL'}] {name}" + (f" ({detail})" if not ok and detail else ""))
    if failures:
        print(f"self-test FAILED: {len(failures)}/{len(checks)}", file=sys.stderr)
        return 1
    print(f"self-test OK: {len(checks)} checks")
    return 0


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    ap = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    ap.add_argument("--self-test", action="store_true")
    ap.add_argument("--write-demo", type=Path, default=None)
    ap.add_argument("--validate", type=Path, default=None)
    ap.add_argument("--replay", type=Path, default=None)
    ap.add_argument("--replay-from-stage", type=str, default=None)
    ap.add_argument("--cached-ocr", action="store_true")
    ap.add_argument("--bin", type=str, default=None)
    ap.add_argument("--output", type=Path, default=None)
    ap.add_argument("--compact", action="store_true")
    return ap.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    bin_path = rp.resolve_bin(args.bin)
    if args.self_test:
        return run_self_test(bin_path)
    if args.write_demo is not None:
        bundle = args.write_demo
        result = write_demo_bundle(bundle, bin_path)
        text = json.dumps(result, indent=None if args.compact else 2, sort_keys=True)
        if args.output is not None:
            args.output.parent.mkdir(parents=True, exist_ok=True)
            args.output.write_text(text + "\n", encoding="utf-8")
        else:
            print(text)
        return 0 if not result["issues"] else 1
    if args.validate is not None:
        manifest, envelopes, issues = load_trace_bundle(args.validate)
        out = {
            "bundle": str(args.validate),
            "valid": not issues,
            "issues": issues,
            "stages": sorted(envelopes),
            "manifest": manifest if not args.compact else {"stageCount": manifest.get("stageCount")},
        }
        print(json.dumps(out, indent=None if args.compact else 2, sort_keys=True))
        return 0 if not issues else 1
    if args.replay is not None:
        result = replay_trace_bundle(
            args.replay,
            bin_path,
            from_stage=args.replay_from_stage,
            cached_ocr=args.cached_ocr,
        )
        print(json.dumps(result, indent=None if args.compact else 2, sort_keys=True))
        return 0 if result["ok"] else 1
    print("nothing to do (use --self-test/--write-demo/--validate/--replay)", file=sys.stderr)
    return 2


if __name__ == "__main__":
    raise SystemExit(main())
