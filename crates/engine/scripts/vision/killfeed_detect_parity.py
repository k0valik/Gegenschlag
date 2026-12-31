#!/usr/bin/env python3
"""Focused Stage 1A killfeed detector Rust <-> Python parity harness.

Offline/eval-only, local-only for raw fixtures, deterministic, no network or
OCR probe. It compares the pure Rust prepass core
(`crates/engine/src/core/vision/killfeed_detector.rs`, exposed through
`gegenschlag-vision killfeed-detect`) against a fresh Python diagnostic
reference from `crates/engine/scripts/vision/killfeed_detector.py`.

What is checked on the local 460-frame corpus:
  * envelope/schema/input-echo validation and strict error rejection;
  * per-frame presence, row bands, slotScores, features, row signatures and
    `kf-sig-v2:` fingerprints (exact semantic fields; tiny numeric drift is
    classified separately from semantic mismatches);
  * labels metrics (presence TP/FP/TN/FN, high-confidence subset, row counts)
    for both implementations and exact decision equivalence;
  * temporal change / activity-anchor / representative candidate rules
    (`change*`, `changeDetected`, `trigger*`, `ocrCandidate`) computed from
    each implementation's row signatures and compared, plus selectivity /
    activity-group statistics;
  * candidate row-strip equivalence/coverage against the Python candidates
    and locally saved ignored row strips (when present);
  * repeat determinism and pure-core invariants (presence consistency,
    rectangle/source consistency, fingerprint vs signature, quality values).

Python is a diagnostic reference, not an oracle: status is gated by
semantic field equivalence, contracts/label semantics, invariant checks and
determinism. Numeric differences within `--numeric-tolerance` (default
0.002) are classified as tolerable drift; larger or structural differences
are failures.

Commands:
  python3 crates/engine/scripts/vision/killfeed_detect_parity.py --self-test
  python3 crates/engine/scripts/vision/killfeed_detect_parity.py \
      --stage killfeed-detection --corpus eval/vision/corpus \
      --detector-output eval/vision/killfeed-detector \
      --output eval/vision/killfeed-parity/detection-rust --repeat 2
"""
from __future__ import annotations

import argparse
import hashlib
import json
import math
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
import killfeed_detector as kd  # noqa: E402
import rust_parity as rp  # noqa: E402

SCHEMA_VERSION = 1
TOOL_NAME = "crates/engine/scripts/vision/killfeed_detect_parity.py"
REPO_ROOT = rp.REPO_ROOT
DEFAULT_CORPUS = REPO_ROOT / "eval" / "vision" / "corpus"
DEFAULT_DETECTOR = REPO_ROOT / "eval" / "vision" / "killfeed-detector"
DEFAULT_OUTPUT = REPO_ROOT / "eval" / "vision" / "killfeed-parity" / "detection-rust"
ALGO_VERSION = kd.ALGO_VERSION
ENVELOPE_TOOL = "crates/engine/src/bin/gegenschlag-vision.rs killfeed-detect"
DEFAULT_PRESENCE_THRESHOLD = kd.DEFAULT_PRESENCE_THRESHOLD
DEFAULT_CHANGE_THRESHOLD = kd.DEFAULT_CHANGE_THRESHOLD
DEFAULT_NUMERIC_TOLERANCE = 0.002
TEMPORAL_FIELDS = [
    "changePreviousFrame",
    "changePreviousFrameRaw",
    "changePreviousFrameChanged",
    "previousFrameId",
    "changeGroupAnchor",
    "changeGroupAnchorRaw",
    "changeGroupAnchorChanged",
    "groupAnchorFrameId",
    "changePreviousRepresentative",
    "changePreviousRepresentativeRaw",
    "changePreviousRepresentativeChanged",
    "previousRepresentativeFrameId",
    "changeDetected",
    "triggerPresence",
    "triggerChange",
    "ocrCandidate",
]
ROW_SEMANTIC_FIELDS = [
    "rowId",
    "slot",
    "rectLocal",
    "rectSource",
    "quality",
    "fingerprint",
]
ROW_NUMERIC_FIELDS = ["score", "confidence"]
SLOT_NUMERIC_FIELDS = ["score"]
FEATURE_NUMERIC_FIELDS = [
    "glyph",
    "gcol",
    "gwhite",
    "xcov",
    "span",
    "gright",
    "gcontrast",
    "delta",
    "mad",
    "rbd",
    "rbrgb",
    "edgeBoth",
    "marginRatio",
]
SLOT_FEATURE_NUMERIC_FIELDS = [
    "glyph",
    "gcol",
    "xcov",
    "span",
    "gright",
    "gcontrast",
    "delta",
    "mad",
    "rbd",
    "edgeBoth",
    "marginRatio",
]

PARITY_NOTES = [
    "Python killfeed_detector.py is a diagnostic reference, not an oracle: "
    "semantic correctness is gated by presence/row-band/fingerprint/signature "
    "equivalence, label invariants, temporal candidate equivalence, repeat "
    "determinism and pure-core invariant checks.",
    "The Rust core uses a locally implemented SHA-1 (no extra crate) and "
    "Python-compatible correctly-rounded decimal round3; synthetic and corpus "
    "tests cover the documented 0.3925/0.6125 half-boundary fix.",
    "Degenerate tiny ROIs where the Python prototype indexes out of bounds are "
    "handled without panicking in Rust and are outside the calibrated 409x184 "
    "ROI contract; they are not part of the corpus parity claim.",
    "Stage 1A is an optimization/gate: high recall and conservative skip; "
    "faded/ambiguous rows keep their low confidence/quality rather than being "
    "forced. No OCR, icons, network, files or image decoding exist in the core.",
]


def load_jsonl(path: Path) -> list[dict]:
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]


def now_utc() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def canonical_rust_request(frame: dict, crop_path: Path, presence_threshold: float, change_threshold: float) -> tuple[bytes, list[str], Image.Image]:
    with Image.open(crop_path) as opened:
        image = opened.convert("RGB")
        image.load()
    raw = image.tobytes()
    roi = (frame.get("roiBoxes") or {}).get("killfeed") or {}
    ox, oy = int(roi.get("x", 0)), int(roi.get("y", 0))
    cmd = [
        "killfeed-detect",
        "--input", "-",
        "--width", str(image.width),
        "--height", str(image.height),
        "--format", "rgb8",
        "--roi-origin", f"{ox},{oy}",
        "--presence-threshold", repr(float(presence_threshold)),
        "--change-threshold", repr(float(change_threshold)),
        "--compact",
    ]
    return raw, cmd, image


def invoke_rust_detect(
    bin_path: Path,
    raw: bytes,
    width: int,
    height: int,
    *,
    fmt: str = "rgb8",
    roi_origin: tuple[int, int] = (0, 0),
    presence_threshold: float = DEFAULT_PRESENCE_THRESHOLD,
    change_threshold: float = DEFAULT_CHANGE_THRESHOLD,
) -> tuple[dict, float]:
    cmd = [
        str(bin_path),
        "killfeed-detect",
        "--input", "-",
        "--width", str(width),
        "--height", str(height),
        "--format", fmt,
        "--roi-origin", f"{roi_origin[0]},{roi_origin[1]}",
        "--presence-threshold", repr(float(presence_threshold)),
        "--change-threshold", repr(float(change_threshold)),
        "--compact",
    ]
    started = time.perf_counter()
    proc = subprocess.run(cmd, input=raw, capture_output=True, check=False)
    elapsed_ms = (time.perf_counter() - started) * 1000.0
    if proc.returncode != 0:
        raise RuntimeError(
            f"Rust killfeed-detect failed ({proc.returncode}): "
            f"{proc.stderr.decode('utf-8', errors='replace').strip()}"
        )
    try:
        envelope = json.loads(proc.stdout.decode("utf-8"))
    except Exception as exc:  # noqa: BLE001
        raise RuntimeError(f"invalid Rust killfeed-detect JSON: {exc}") from exc
    expected_input = {
        "width": width,
        "height": height,
        "format": fmt,
        "bytes": len(raw),
        "roiOrigin": {"x": roi_origin[0], "y": roi_origin[1]},
        "presenceThreshold": float(presence_threshold),
        "changeThreshold": float(change_threshold),
    }
    if envelope.get("schemaVersion") != 1:
        raise RuntimeError(f"unexpected schemaVersion {envelope.get('schemaVersion')}")
    if envelope.get("algoVersion") != ALGO_VERSION:
        raise RuntimeError(f"unexpected algoVersion {envelope.get('algoVersion')!r}")
    if envelope.get("tool") != ENVELOPE_TOOL:
        raise RuntimeError(f"unexpected tool {envelope.get('tool')!r}")
    if envelope.get("input") != expected_input:
        raise RuntimeError(f"input echo mismatch: {envelope.get('input')!r} != {expected_input!r}")
    detection = envelope.get("detection")
    if not isinstance(detection, dict):
        raise RuntimeError("Rust envelope missing detection object")
    if not isinstance(envelope.get("runtimeMs"), (int, float)):
        raise RuntimeError("Rust envelope missing numeric runtimeMs")
    return envelope, elapsed_ms


def python_detection_reference(
    frame: dict,
    crop_path: Path,
    presence_threshold: float,
) -> dict:
    """Fresh Python diagnostic detection in the same/detect_frame_image schema."""
    frame_image = kd.FrameImage(crop_path)
    det = kd.detect_frame_image(frame_image, presence_threshold=presence_threshold)
    roi = (frame.get("roiBoxes") or {}).get("killfeed") or {}
    origin = (int(roi.get("x", 0)), int(roi.get("y", 0)))
    rows = []
    for row in det["rows"]:
        rows.append({
            "rowId": row["rowId"],
            "slot": row["slot"],
            "rectLocal": row["rectLocal"],
            "rectSource": kd.round_rect_source(row["rectLocal"], origin),
            "score": row["score"],
            "quality": row["quality"],
            "confidence": row["confidence"],
            "fingerprint": row["fingerprint"],
            "features": row["features"],
        })
    return {
        "width": det["width"],
        "height": det["height"],
        "presence": det["presence"],
        "presenceScore": det["presenceScore"],
        "presenceConfidence": det["presenceConfidence"],
        "presenceLevel": det["presenceLevel"],
        "rows": rows,
        "slotScores": det["slotScores"],
        "rowSignatures": det["rowSignatures"],
    }


def _close(a: Any, b: Any, tol: float) -> bool:
    return (
        isinstance(a, (int, float))
        and isinstance(b, (int, float))
        and math.isfinite(float(a))
        and math.isfinite(float(b))
        and abs(float(a) - float(b)) <= tol
    )


def compare_detections(
    rust: dict,
    python: dict,
    numeric_tolerance: float = DEFAULT_NUMERIC_TOLERANCE,
) -> dict:
    """Classify Rust vs Python detection differences."""
    diffs: list[dict] = []
    semantic = 0
    drift = 0

    def add(path: str, r: Any, p: Any, kind: str, delta: float | None = None) -> None:
        nonlocal semantic, drift
        if kind == "semantic":
            semantic += 1
        elif kind == "numeric_drift":
            drift += 1
        entry: dict[str, Any] = {"path": path, "rust": r, "python": p, "kind": kind}
        if delta is not None:
            entry["delta"] = delta
        diffs.append(entry)

    def cmp_semantic(path: str, r: Any, p: Any) -> None:
        if r != p:
            add(path, r, p, "semantic")

    def cmp_numeric(path: str, r: Any, p: Any) -> None:
        if r == p:
            return
        if _close(r, p, numeric_tolerance):
            add(path, r, p, "numeric_drift", abs(float(r) - float(p)))
        else:
            add(path, r, p, "semantic", None)

    for key in ("width", "height", "presence", "presenceLevel"):
        cmp_semantic(f"detection.{key}", rust.get(key), python.get(key))
    cmp_numeric("detection.presenceScore", rust.get("presenceScore"), python.get("presenceScore"))
    cmp_numeric("detection.presenceConfidence", rust.get("presenceConfidence"), python.get("presenceConfidence"))
    cmp_semantic("detection.rowSignatures", rust.get("rowSignatures"), python.get("rowSignatures"))

    r_rows = rust.get("rows") or []
    p_rows = python.get("rows") or []
    if len(r_rows) != len(p_rows):
        add("detection.rows.length", len(r_rows), len(p_rows), "semantic")
    for idx, (rr, pr) in enumerate(zip(r_rows, p_rows)):
        prefix = f"detection.rows[{idx}]"
        for key in ROW_SEMANTIC_FIELDS:
            cmp_semantic(f"{prefix}.{key}", rr.get(key), pr.get(key))
        for key in ROW_NUMERIC_FIELDS:
            cmp_numeric(f"{prefix}.{key}", rr.get(key), pr.get(key))
        r_feat = rr.get("features") or {}
        p_feat = pr.get("features") or {}
        if set(r_feat) != set(p_feat):
            add(f"{prefix}.features.keys", sorted(r_feat), sorted(p_feat), "semantic")
        for key in sorted(set(r_feat) & set(p_feat)):
            cmp_numeric(f"{prefix}.features.{key}", r_feat[key], p_feat[key])

    r_slots = rust.get("slotScores") or []
    p_slots = python.get("slotScores") or []
    if len(r_slots) != len(p_slots):
        add("detection.slotScores.length", len(r_slots), len(p_slots), "semantic")
    for idx, (rs, ps) in enumerate(zip(r_slots, p_slots)):
        prefix = f"detection.slotScores[{idx}]"
        for key in ("slot", "y0", "y1"):
            cmp_semantic(f"{prefix}.{key}", rs.get(key), ps.get(key))
        for key in SLOT_NUMERIC_FIELDS:
            cmp_numeric(f"{prefix}.{key}", rs.get(key), ps.get(key))
        r_feat = rs.get("features") or {}
        p_feat = ps.get("features") or {}
        if set(r_feat) != set(p_feat):
            add(f"{prefix}.features.keys", sorted(r_feat), sorted(p_feat), "semantic")
        for key in sorted(set(r_feat) & set(p_feat)):
            cmp_numeric(f"{prefix}.features.{key}", r_feat[key], p_feat[key])

    max_delta = max((d.get("delta", 0.0) for d in diffs if d["kind"] == "numeric_drift"), default=0.0)
    return {
        "exact": not diffs,
        "semanticMismatchCount": semantic,
        "numericDriftCount": drift,
        "maxNumericDelta": max_delta,
        "diffs": diffs,
    }


def check_detection_invariants(
    detection: dict,
    roi_origin: tuple[int, int],
) -> list[str]:
    issues: list[str] = []
    width = int(detection.get("width", 0))
    height = int(detection.get("height", 0))
    rows = detection.get("rows") or []
    sigs = detection.get("rowSignatures") or []
    slots = detection.get("slotScores") or []
    if detection.get("presence") != bool(rows):
        issues.append("presence does not match non-empty rows")
    if len(rows) != len(sigs):
        issues.append(f"rows {len(rows)} != rowSignatures {len(sigs)}")
    if detection.get("presence") and not (0.0 <= float(detection.get("presenceScore", -1)) <= 1.0):
        issues.append("presenceScore out of range")
    if not (0.0 <= float(detection.get("presenceConfidence", -1)) <= 1.0):
        issues.append("presenceConfidence out of range")
    if detection.get("presenceLevel") not in ("high", "medium", "low"):
        issues.append("invalid presenceLevel")
    last_key: tuple[int, int] | None = None
    for idx, (row, sig) in enumerate(zip(rows, sigs)):
        if row.get("rowId") != idx:
            issues.append(f"row {idx} rowId {row.get('rowId')!r}")
        if row.get("quality") not in ("high", "medium", "low"):
            issues.append(f"row {idx} invalid quality {row.get('quality')!r}")
        if row.get("score") != row.get("confidence"):
            issues.append(f"row {idx} score != confidence")
        score = row.get("score")
        if not isinstance(score, (int, float)) or not (0.0 <= float(score) <= 1.0):
            issues.append(f"row {idx} score out of range")
        rect = row.get("rectLocal") or {}
        if not (
            isinstance(rect, dict)
            and all(isinstance(rect.get(k), int) for k in ("x", "y", "w", "h"))
            and rect["x"] >= 0
            and rect["y"] >= 0
            and rect["w"] > 0
            and rect["h"] > 0
            and rect["x"] + rect["w"] <= width
            and rect["y"] + rect["h"] <= height
        ):
            issues.append(f"row {idx} rectLocal invalid/out of bounds: {rect!r}")
        source = row.get("rectSource")
        expected_source = kd.round_rect_source(rect, roi_origin) if isinstance(rect, dict) else None
        if source != expected_source:
            issues.append(f"row {idx} rectSource {source!r} != {expected_source!r}")
        key = (int(rect.get("y", 0)), int(row.get("slot", 0)))
        if last_key is not None and key < last_key:
            issues.append(f"row {idx} out of sort order")
        last_key = key
        fp = row.get("fingerprint")
        if not isinstance(fp, str) or len(fp) != 20:
            issues.append(f"row {idx} invalid fingerprint")
        elif kd.signature_fingerprint(list(sig)) != fp:
            issues.append(f"row {idx} fingerprint does not match signature")
        if len(sig) != kd.SIG_COLS * kd.SIG_ROWS:
            issues.append(f"row {idx} signature length {len(sig)}")
        if row.get("features", {}).get("edgeBoth") != row.get("features", {}).get("edgeBoth"):
            issues.append(f"row {idx} non-finite feature")
    for sidx, slot in enumerate(slots):
        if slot.get("slot") != sidx:
            issues.append(f"slot {sidx} id {slot.get('slot')!r}")
        if not (0.0 <= float(slot.get("score", -1)) <= 1.0):
            issues.append(f"slot {sidx} score out of range")
        if slot.get("y1", 0) <= slot.get("y0", 0):
            issues.append(f"slot {sidx} invalid band")
    return issues


def evaluate_temporal_records(
    frames: list[dict],
    reps: list[dict],
    detections: dict[tuple[str, int], dict],
    change_threshold: float,
) -> dict[tuple[str, int], dict]:
    """Port of killfeed_detector.process_corpus temporal state, driven by
    caller-supplied detection rows/signatures (Python or Rust)."""
    reps_by_key = {(r["sessionId"], r["frameId"]): r for r in reps}
    rep_by_group = {r["groupId"]: r["frameId"] for r in reps}
    records: dict[tuple[str, int], dict] = {}
    for frame in frames:
        key = (frame["sessionId"], frame["frameId"])
        det = detections[key]
        records[key] = {
            "sessionId": frame["sessionId"],
            "frameId": frame["frameId"],
            "sessionFrameIndex": frame.get("sessionFrameIndex"),
            "groupId": frame.get("groupId"),
            "isRepresentative": key in reps_by_key,
            "presence": bool(det["presence"]),
            "rowCount": len(det["rows"]),
            "rows": det["rows"],
            "slotScores": det["slotScores"],
            "presenceScore": det["presenceScore"],
            "presenceConfidence": det["presenceConfidence"],
            "presenceLevel": det["presenceLevel"],
            "_signatures": det["rowSignatures"],
        }

    def set_change(rec: dict, field: str, target: dict | None, target_key_field: str | None = None) -> None:
        if target is None:
            rec[field] = None
            rec[field + "Raw"] = None
            rec[field + "Changed"] = False
            if target_key_field:
                rec[target_key_field] = None
            return
        change, raw = kd.compare_row_sets(rec["_signatures"], target["_signatures"])
        rec[field] = kd.round3(change)
        rec[field + "Raw"] = kd.round3(raw)
        rec[field + "Changed"] = bool(change >= change_threshold)
        if target_key_field:
            rec[target_key_field] = target["frameId"]

    by_session: dict[str, list[dict]] = {}
    for frame in frames:
        by_session.setdefault(frame["sessionId"], []).append(frame)
    for sid in by_session:
        by_session[sid].sort(
            key=lambda x: (x.get("sessionFrameIndex", x.get("frameId", 0)), x.get("frameId", 0))
        )
    reps_by_session: dict[str, list[dict]] = {}
    for r in reps:
        reps_by_session.setdefault(r["sessionId"], []).append(r)
    for sid in reps_by_session:
        reps_by_session[sid].sort(
            key=lambda x: (x.get("sessionFrameIndex", x.get("frameId", 0)), x.get("frameId", 0))
        )

    for sid, flist in by_session.items():
        prev_rec = None
        for frame in flist:
            rec = records[(frame["sessionId"], frame["frameId"])]
            set_change(rec, "changePreviousFrame", prev_rec, "previousFrameId")
            prev_rec = rec

    for frame in frames:
        key = (frame["sessionId"], frame["frameId"])
        rec = records[key]
        group_id = frame.get("groupId")
        anchor_fid = rep_by_group.get(group_id)
        anchor_key = (frame["sessionId"], anchor_fid) if anchor_fid is not None else key
        anchor = records.get(anchor_key)
        if anchor is None or anchor_key == key:
            rec["changeGroupAnchor"] = 0.0
            rec["changeGroupAnchorRaw"] = 0.0
            rec["changeGroupAnchorChanged"] = False
            rec["groupAnchorFrameId"] = rec["frameId"]
        else:
            set_change(rec, "changeGroupAnchor", anchor, "groupAnchorFrameId")

    for sid, rlist in reps_by_session.items():
        prev_rep_rec = None
        for r in rlist:
            rec = records[(sid, r["frameId"])]
            set_change(rec, "changePreviousRepresentative", prev_rep_rec, "previousRepresentativeFrameId")
            prev_rep_rec = rec

    for frame in frames:
        rec = records[(frame["sessionId"], frame["frameId"])]
        prev_changed = bool(rec.get("changePreviousFrameChanged"))
        anchor_changed = bool(rec.get("changeGroupAnchorChanged"))
        rec["changeDetected"] = bool(prev_changed or anchor_changed)
        rec["triggerPresence"] = bool(rec["presence"])
        rec["triggerChange"] = rec["changeDetected"]
        if rec["isRepresentative"]:
            if rec.get("previousRepresentativeFrameId") is None:
                rec["ocrCandidate"] = bool(rec["presence"])
            else:
                rec["ocrCandidate"] = bool(rec["presence"] and rec.get("changePreviousRepresentativeChanged"))
        else:
            rec["ocrCandidate"] = bool(rec["presence"] and rec["changeDetected"])
    return records


def evaluate_labels_metrics(
    labels: list[dict],
    records_by_key: dict[tuple[str, int], dict],
    frames: list[dict],
    reps: list[dict],
) -> dict:
    reps_keys = {(r["sessionId"], r["frameId"]) for r in reps}
    all_records = []
    for frame in frames:
        key = (frame["sessionId"], frame["frameId"])
        rec = records_by_key[key]
        all_records.append(
            {
                "sessionId": frame["sessionId"],
                "frameId": frame["frameId"],
                "groupId": frame.get("groupId"),
                "isRepresentative": key in reps_keys,
                "presence": rec["presence"],
                "presenceScore": rec["presenceScore"],
                "rowCount": rec["rowCount"],
                "rows": rec["rows"],
                "slotScores": rec["slotScores"],
                "changeDetected": rec["changeDetected"],
                "ocrCandidate": rec["ocrCandidate"],
            }
        )
    rep_records = [r for r in all_records if r["isRepresentative"]]
    summary = kd.evaluate_records(rep_records, labels, timing=None, frames_records=all_records)
    # Trim potentially large failure/evaluated lists for report parity but keep counts.
    return summary


def collect_row_strip_coverage(
    detector_output: Path,
    frames: list[dict],
    candidate_records: dict[tuple[str, int], dict],
) -> dict:
    rows_dir = detector_output / "rows"
    expected = 0
    found = 0
    cand_expected = 0
    cand_found = 0
    missing: list[str] = []
    for frame in frames:
        key = (frame["sessionId"], frame["frameId"])
        rec = candidate_records.get(key)
        if not rec or not rec.get("isRepresentative") or not rec.get("rows"):
            continue
        is_candidate = bool(rec.get("ocrCandidate"))
        for row in rec["rows"]:
            rid = row["rowId"]
            path = rows_dir / frame["sessionId"] / f"frame-{frame['frameId']:08d}-slot{row['slot']}-row{rid}.png"
            exists = path.is_file()
            expected += 1
            if is_candidate:
                cand_expected += 1
                if exists:
                    cand_found += 1
            if exists:
                found += 1
            elif len(missing) < 20:
                missing.append(str(path.relative_to(REPO_ROOT)) if path.is_relative_to(REPO_ROOT) else str(path))
    stored_candidates_path = detector_output / "candidates.jsonl"
    stored_keys: set[tuple[str, int]] | None = None
    stored_match: bool | None = None
    if stored_candidates_path.is_file():
        stored_rows = load_jsonl(stored_candidates_path)
        stored_keys = {(r["sessionId"], int(r["frameId"])) for r in stored_rows}
        fresh_keys = {k for k, r in candidate_records.items() if r.get("isRepresentative") and r.get("ocrCandidate")}
        stored_match = stored_keys == fresh_keys
    return {
        "rowsDir": str(rows_dir),
        "expectedRowStripFiles": expected,
        "foundRowStripFiles": found,
        "coverage": (found / expected) if expected else 1.0,
        "candidateExpectedRowStripFiles": cand_expected,
        "candidateFoundRowStripFiles": cand_found,
        "candidateCoverage": (cand_found / cand_expected) if cand_expected else 1.0,
        "missingSamples": missing,
        "storedCandidatesPresent": stored_keys is not None,
        "storedCandidateSetMatchesFresh": stored_match,
    }


def write_report(output: Path, summary: dict) -> None:
    m = summary["metrics"]
    lines = [
        "# Killfeed detector Stage 1A Rust parity report",
        "",
        f"- Generated: {summary['generatedAtUtc']}",
        f"- Binary: `{summary.get('binary')}`",
        f"- Corpus: `{summary['selection']['corpus']}`",
        f"- Status: **{'PASS' if summary['status']['ok'] else 'FAIL'}**",
        "",
        "## Metrics",
        "",
        f"- Frames: {m['frames']} (exact={m['exactFrames']}, numericDrift={m['numericDriftFrames']}, semanticMismatch={m['semanticMismatchFrames']})",
        f"- Rows: {m['rows']} (exact={m['exactRows']}, numericDrift={m['numericDriftRows']}, semanticMismatch={m['semanticMismatchRows']})",
        f"- Max numeric delta: {m['maxNumericDelta']}",
        f"- Repeat deterministic: {summary['rust']['deterministic']}",
        f"- Invariant issues: {m['invariantIssueCount']}",
        f"- Temporal field mismatches: {m['temporalMismatchFrames']}",
        f"- Candidate frame sets equal: {summary['candidates']['rustEqualsPython']}",
        f"- Representative row-strip coverage: {summary['candidates']['rowStripCoverage']['foundRowStripFiles']}/{summary['candidates']['rowStripCoverage']['expectedRowStripFiles']} "
        f"(candidate subset {summary['candidates']['rowStripCoverage']['candidateFoundRowStripFiles']}/{summary['candidates']['rowStripCoverage']['candidateExpectedRowStripFiles']})",
        "",
        "## Labels / selectivity (Rust vs Python)",
        "",
        f"- Rust presence: TP={summary['labelsRust']['presence']['tp']} FP={summary['labelsRust']['presence']['fp']} "
        f"TN={summary['labelsRust']['presence']['tn']} FN={summary['labelsRust']['presence']['fn']} "
        f"P={summary['labelsRust']['presence']['precision']:.3f} R={summary['labelsRust']['presence']['recall']:.3f} "
        f"F1={summary['labelsRust']['presence']['f1']:.3f} Acc={summary['labelsRust']['presence']['accuracy']:.3f}",
        f"- Python presence: TP={summary['labelsPython']['presence']['tp']} FP={summary['labelsPython']['presence']['fp']} "
        f"TN={summary['labelsPython']['presence']['tn']} FN={summary['labelsPython']['presence']['fn']} "
        f"P={summary['labelsPython']['presence']['precision']:.3f} R={summary['labelsPython']['presence']['recall']:.3f} "
        f"F1={summary['labelsPython']['presence']['f1']:.3f} Acc={summary['labelsPython']['presence']['accuracy']:.3f}",
        f"- Row counts (Rust): exact={summary['labelsRust']['rowCount']['exact']}/{summary['labelsRust']['rowCount']['totalLabeled']} "
        f"within1={summary['labelsRust']['rowCount']['withinOne']}/{summary['labelsRust']['rowCount']['totalLabeled']}",
        f"- Labels decisions equal: {summary['labelsDecisionEqual']}",
        f"- Selectivity Rust frames: presence={summary['labelsRust']['selectivity']['frames']['presence']} "
        f"change={summary['labelsRust']['selectivity']['frames']['change']} "
        f"presenceAndChange={summary['labelsRust']['selectivity']['frames']['presenceAndChange']} "
        f"ocrCandidates={summary['labelsRust']['selectivity']['frames']['ocrCandidates']}",
        f"- Selectivity Rust reps: presence={summary['labelsRust']['selectivity']['representativesPresence']} "
        f"ocrCandidates={summary['labelsRust']['selectivity']['representativeOcrCandidates']} "
        f"groupsPresence={summary['labelsRust']['selectivity']['groupsPresence']} "
        f"groupsOcrCandidates={summary['labelsRust']['selectivity']['groupsOcrCandidates']}",
        f"- Activity groups (corpus file): {summary['activityGroups']['total']}",
        "",
        "## Differences / classification",
        "",
        f"- Semantic mismatches: {m['semanticMismatchCount']}",
        f"- Tolerable numeric drift entries: {m['numericDriftCount']}",
    ]
    for item in summary["issues"][:50]:
        lines.append(f"- ISSUE: {item}")
    if not summary["issues"]:
        lines.append("- None; Rust matches the Python diagnostic semantics on the local corpus.")
    lines.append("")
    lines.append("## Reproduction")
    lines.append("")
    lines.append("```bash")
    lines.append("python3 crates/engine/scripts/vision/killfeed_detect_parity.py --self-test")
    lines.append(
        "python3 crates/engine/scripts/vision/killfeed_detect_parity.py --stage killfeed-detection "
        "--corpus eval/vision/corpus --detector-output eval/vision/killfeed-detector "
        "--output eval/vision/killfeed-parity/detection-rust --repeat 2"
    )
    lines.append("```")
    (output / "REPORT.md").write_text("\n".join(lines) + "\n", encoding="utf-8")


def write_debug_overlay(frame: dict, crop_path: Path, rust: dict, python: dict, diffs: list[dict], out_path: Path) -> None:
    with Image.open(crop_path) as opened:
        image = opened.convert("RGB")
    from PIL import ImageDraw

    draw = ImageDraw.Draw(image)
    for row in python.get("rows") or []:
        r = row["rectLocal"]
        draw.rectangle([r["x"], r["y"], r["x"] + r["w"] - 1, r["y"] + r["h"] - 1], outline=(0, 220, 0), width=1)
    for row in rust.get("rows") or []:
        r = row["rectLocal"]
        draw.rectangle([r["x"], r["y"] + 1, r["x"] + r["w"] - 1, r["y"] + r["h"] - 1], outline=(255, 70, 70), width=1)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    image.save(out_path)


def evaluate_stage(args: argparse.Namespace, bin_path: Path) -> dict:
    corpus = args.corpus
    frames = load_jsonl(corpus / "frames.jsonl")
    reps = load_jsonl(corpus / "representatives.jsonl")
    labels_path = args.labels or (args.detector_output / "labels.jsonl")
    labels = load_jsonl(labels_path) if labels_path.is_file() else []
    activity_groups_path = corpus / "activity_groups.json"
    activity_groups_total = None
    if activity_groups_path.is_file():
        try:
            activity_groups_total = len(json.loads(activity_groups_path.read_text(encoding="utf-8")).get("groups") or [])
        except Exception:  # noqa: BLE001
            activity_groups_total = None

    sessions = [p.strip() for token in args.session for p in token.split(",") if p.strip()]
    frame_ids = {p.strip() for token in args.frames for p in token.split(",") if p.strip()}
    filtered_frames = []
    for frame in frames:
        sid = str(frame.get("sessionId", ""))
        fid = str(frame.get("frameId", ""))
        if sessions and not any(rp._session_matches(sid, tok) for tok in sessions):
            continue
        if frame_ids and fid not in frame_ids:
            continue
        filtered_frames.append(frame)
    if args.offset:
        filtered_frames = filtered_frames[args.offset:]
    if args.limit is not None:
        filtered_frames = filtered_frames[: args.limit]
    partial = bool(sessions or frame_ids or args.offset or args.limit is not None)

    selection = {
        "corpus": str(corpus),
        "detectorOutput": str(args.detector_output),
        "labels": str(labels_path),
        "framesSelected": len(filtered_frames),
        "framesTotal": len(frames),
        "sessions": sessions,
        "frames": sorted(frame_ids),
        "limit": args.limit,
        "offset": args.offset,
        "repeat": args.repeat,
        "presenceThreshold": args.presence_threshold,
        "changeThreshold": args.change_threshold,
        "numericTolerance": args.numeric_tolerance,
        "partial": partial,
    }

    python_dets: dict[tuple[str, int], dict] = {}
    rust_dets: dict[tuple[str, int], dict] = {}
    rust_repeat_hashes: list[str] = []
    frame_records: list[dict] = []
    numeric_diffs_total = 0
    semantic_diffs_total = 0
    exact_frames = 0
    drift_frames = 0
    semantic_mismatch_frames = 0
    exact_rows = 0
    drift_rows = 0
    semantic_mismatch_rows = 0
    total_rows = 0
    max_numeric_delta = 0.0
    invariant_issues: list[str] = []
    issues: list[str] = []
    py_ms = 0.0
    rs_ms = 0.0
    debug_overlays = 0

    debug_dir = args.output / "debug"
    if args.write_debug and debug_dir.exists():
        for child in sorted(debug_dir.rglob("*"), reverse=True):
            if child.is_file() or child.is_symlink():
                child.unlink()
            elif child.is_dir():
                child.rmdir()

    for frame in filtered_frames:
        key = (frame["sessionId"], int(frame["frameId"]))
        crop_rel = ((frame.get("roiCrops") or {}).get("killfeed"))
        crop_path = corpus / crop_rel if crop_rel else corpus / "rois" / "killfeed" / frame["sessionId"] / f"frame-{frame['frameId']:08d}.png"
        if not crop_path.is_file():
            issues.append(f"{key}: missing ROI crop {crop_path}")
            continue
        t0 = time.perf_counter()
        py_det = python_detection_reference(frame, crop_path, args.presence_threshold)
        py_ms += (time.perf_counter() - t0) * 1000.0
        raw, _cmd, image = canonical_rust_request(
            frame, crop_path, args.presence_threshold, args.change_threshold
        )
        roi = (frame.get("roiBoxes") or {}).get("killfeed") or {}
        origin = (int(roi.get("x", 0)), int(roi.get("y", 0)))
        repeat_hashes: list[str] = []
        first_envelope = None
        for _ in range(max(1, args.repeat)):
            envelope, elapsed = invoke_rust_detect(
                bin_path,
                raw,
                image.width,
                image.height,
                fmt="rgb8",
                roi_origin=origin,
                presence_threshold=args.presence_threshold,
                change_threshold=args.change_threshold,
            )
            rs_ms += elapsed
            detection = envelope["detection"]
            canon = json.dumps(detection, sort_keys=True, separators=(",", ":"))
            repeat_hashes.append(hashlib.sha256(canon.encode("utf-8")).hexdigest())
            if first_envelope is None:
                first_envelope = envelope
            elif detection != first_envelope["detection"]:
                issues.append(f"{key}: non-deterministic detection output across repeats")
        assert first_envelope is not None
        rs_det = first_envelope["detection"]
        rust_repeat_hashes.append(repeat_hashes[0])
        if len(set(repeat_hashes)) != 1:
            issues.append(f"{key}: repeat detection hashes differ")
        python_dets[key] = py_det
        rust_dets[key] = rs_det

        comparison = compare_detections(rs_det, py_det, args.numeric_tolerance)
        numeric_diffs_total += comparison["numericDriftCount"]
        semantic_diffs_total += comparison["semanticMismatchCount"]
        max_numeric_delta = max(max_numeric_delta, comparison["maxNumericDelta"])
        if comparison["semanticMismatchCount"]:
            semantic_mismatch_frames += 1
            semantic_mismatch_rows += comparison["semanticMismatchCount"]
            issues.append(
                f"{key}: {comparison['semanticMismatchCount']} semantic mismatches; first={comparison['diffs'][0]}"
            )
        elif comparison["numericDriftCount"]:
            drift_frames += 1
            drift_rows += comparison["numericDriftCount"]
        else:
            exact_frames += 1
        total_rows += len(rs_det["rows"])
        exact_rows += min(len(rs_det["rows"]), len(py_det["rows"]))
        frame_inv = check_detection_invariants(rs_det, origin)
        for issue in frame_inv:
            invariant_issues.append(f"{key}: {issue}")
            issues.append(f"{key}: invariant: {issue}")

        if args.write_debug and comparison["diffs"]:
            overlay_path = debug_dir / f"overlay-{frame['sessionId']}-{frame['frameId']:08d}.png"
            write_debug_overlay(frame, crop_path, rs_det, py_det, comparison["diffs"], overlay_path)
            debug_overlays += 1
        frame_records.append(
            {
                "sessionId": frame["sessionId"],
                "frameId": frame["frameId"],
                "presence": rs_det["presence"],
                "presenceScore": rs_det["presenceScore"],
                "rowCount": len(rs_det["rows"]),
                "rowSlots": [r["slot"] for r in rs_det["rows"]],
                "rowFingerprints": [r["fingerprint"] for r in rs_det["rows"]],
                "exact": comparison["exact"],
                "semanticMismatchCount": comparison["semanticMismatchCount"],
                "numericDriftCount": comparison["numericDriftCount"],
                "maxNumericDelta": comparison["maxNumericDelta"],
                "diffs": comparison["diffs"],
                "invariantIssues": frame_inv,
            }
        )

    # Temporal evaluation requires the full corpus sequence; for partial debug
    # runs compute over selected frames only and flag partial in the summary.
    temporal_frames = filtered_frames if partial else frames
    temporal_reps = reps
    if partial:
        selected_keys = {(f["sessionId"], int(f["frameId"])) for f in filtered_frames}
        temporal_reps = [r for r in reps if (r["sessionId"], int(r["frameId"])) in selected_keys]
        for frame in temporal_frames:
            key = (frame["sessionId"], int(frame["frameId"]))
            if key not in python_dets:
                # Ensure temporal maps contain every selected frame.
                crop_rel = ((frame.get("roiCrops") or {}).get("killfeed"))
                crop_path = corpus / crop_rel
                py_det = python_detection_reference(frame, crop_path, args.presence_threshold)
                python_dets[key] = py_det
                raw, _cmd, image = canonical_rust_request(
                    frame, crop_path, args.presence_threshold, args.change_threshold
                )
                roi = (frame.get("roiBoxes") or {}).get("killfeed") or {}
                envelope, _ = invoke_rust_detect(
                    bin_path,
                    raw,
                    image.width,
                    image.height,
                    roi_origin=(int(roi.get("x", 0)), int(roi.get("y", 0))),
                    presence_threshold=args.presence_threshold,
                    change_threshold=args.change_threshold,
                )
                rust_dets[key] = envelope["detection"]

    py_temporal = evaluate_temporal_records(
        temporal_frames, temporal_reps, python_dets, args.change_threshold
    )
    rs_temporal = evaluate_temporal_records(
        temporal_frames, temporal_reps, rust_dets, args.change_threshold
    )
    temporal_mismatch_frames = 0
    for frame in temporal_frames:
        key = (frame["sessionId"], int(frame["frameId"]))
        if key not in py_temporal or key not in rs_temporal:
            continue
        p_rec = py_temporal[key]
        r_rec = rs_temporal[key]
        for field in TEMPORAL_FIELDS:
            if p_rec.get(field) != r_rec.get(field):
                temporal_mismatch_frames += 1
                issues.append(
                    f"{key}: temporal {field} mismatch rust={r_rec.get(field)!r} python={p_rec.get(field)!r}"
                )
                break

    candidate_keys_py = {
        k for k, r in py_temporal.items() if r.get("isRepresentative") and r.get("ocrCandidate")
    }
    candidate_keys_rs = {
        k for k, r in rs_temporal.items() if r.get("isRepresentative") and r.get("ocrCandidate")
    }
    if candidate_keys_py != candidate_keys_rs:
        issues.append(
            f"candidate representative frame sets differ: rust={len(candidate_keys_rs)} python={len(candidate_keys_py)}"
        )
    candidate_rows_equal = True
    candidate_rows_compared = 0
    for key in sorted(candidate_keys_rs & candidate_keys_py):
        pr = python_dets[key]["rows"]
        rr = rust_dets[key]["rows"]
        candidate_rows_compared += len(pr)
        for a, b in zip(rr, pr):
            if a["rectLocal"] != b["rectLocal"] or a["fingerprint"] != b["fingerprint"]:
                candidate_rows_equal = False
                issues.append(f"{key}: candidate row mismatch")
                break
    row_strip_coverage = collect_row_strip_coverage(
        args.detector_output, [f for f in frames if not partial or f in filtered_frames], rs_temporal
    )

    # Labels metrics for full corpus only; partial selection metrics are not comparable.
    labels_rust = None
    labels_python = None
    labels_decision_equal = None
    if labels and not partial:
        labels_rust = evaluate_labels_metrics(labels, rs_temporal, frames, reps)
        labels_python = evaluate_labels_metrics(labels, py_temporal, frames, reps)
        labels_decision_equal = (
            labels_rust["presence"] == labels_python["presence"]
            and labels_rust["rowCount"] == labels_python["rowCount"]
            and labels_rust["selectivity"] == labels_python["selectivity"]
        )
        if not labels_decision_equal:
            issues.append("label/selectivity metrics differ between Rust and Python")
        if labels_rust["presence"]["recall"] < 0.9:
            issues.append(
                f"Rust label recall {labels_rust['presence']['recall']} below high-recall floor 0.90"
            )
        if labels_rust["presence"]["fp"] > 0:
            issues.append(f"Rust label false positives: {labels_rust['presence']['fp']}")
    else:
        if not labels and not partial:
            issues.append(f"labels file missing: {labels_path}")

    deterministic = (
        len(rust_repeat_hashes) == len(filtered_frames)
        and not any("non-deterministic" in issue or "repeat detection hashes differ" in issue for issue in issues)
    )

    metrics = {
        "frames": len(filtered_frames),
        "exactFrames": exact_frames,
        "numericDriftFrames": drift_frames,
        "semanticMismatchFrames": semantic_mismatch_frames,
        "rows": total_rows,
        "exactRows": exact_rows,
        "numericDriftRows": drift_rows,
        "semanticMismatchRows": semantic_mismatch_rows,
        "semanticMismatchCount": semantic_diffs_total,
        "numericDriftCount": numeric_diffs_total,
        "maxNumericDelta": round(max_numeric_delta, 6),
        "invariantIssueCount": len(invariant_issues),
        "temporalMismatchFrames": temporal_mismatch_frames,
        "candidateFramesPython": len(candidate_keys_py),
        "candidateFramesRust": len(candidate_keys_rs),
        "candidateRowStripRowsCompared": candidate_rows_compared,
    }
    status_ok = (
        not issues
        and semantic_diffs_total == 0
        and temporal_mismatch_frames == 0
        and not invariant_issues
        and candidate_keys_py == candidate_keys_rs
        and candidate_rows_equal
        and deterministic
        and (labels_decision_equal is not False)
    )
    summary = {
        "schemaVersion": SCHEMA_VERSION,
        "tool": TOOL_NAME,
        "stage": "killfeed-detection",
        "generatedAtUtc": now_utc(),
        "binary": str(bin_path),
        "selection": selection,
        "metrics": metrics,
        "rust": {
            "deterministic": deterministic,
            "repeat": args.repeat,
            "runtimeTotalMs": round(rs_ms, 3),
            "runtimePerFrameMs": round(rs_ms / max(1, len(filtered_frames) * max(1, args.repeat)), 3),
        },
        "pythonReference": {
            "algoVersion": ALGO_VERSION,
            "runtimeTotalMs": round(py_ms, 3),
            "runtimePerFrameMs": round(py_ms / max(1, len(filtered_frames)), 3),
            "freshFromCrops": True,
        },
        "labelsRust": labels_rust,
        "labelsPython": labels_python,
        "labelsDecisionEqual": labels_decision_equal,
        "activityGroups": {
            "file": str(activity_groups_path),
            "total": activity_groups_total,
            "evaluatedRepresentativeGroups": len(
                {(r["sessionId"], r["groupId"]) for r in reps}
            ),
        },
        "candidates": {
            "pythonFrames": len(candidate_keys_py),
            "rustFrames": len(candidate_keys_rs),
            "rustEqualsPython": candidate_keys_py == candidate_keys_rs,
            "rowsEqual": candidate_rows_equal,
            "rowsCompared": candidate_rows_compared,
            "rowStripCoverage": row_strip_coverage,
        },
        "invariants": {
            "issues": invariant_issues,
        },
        "issues": issues,
        "parityNotes": PARITY_NOTES,
        "debugOverlays": debug_overlays,
        "status": {"ok": status_ok, "failures": list(issues)},
    }
    return {"summary": summary, "records": frame_records}


def run_self_test(bin_path: Path) -> int:
    checks: list[tuple[str, bool, str]] = []

    def check(name: str, ok: bool, detail: str = "") -> None:
        checks.append((name, bool(ok), detail))

    with tempfile.TemporaryDirectory(prefix="ggsc-kf-detect-") as td_str:
        td = Path(td_str)

        def make_frame(name: str, bg_kind: str, slots: list[int], *, opacity: float = 0.78, plate: bool = True, size: tuple[int, int] = (409, 184)) -> Path:
            im = kd._synthetic_background(size[0], size[1], bg_kind, rng_seed=3)
            for slot in slots:
                kd._draw_synthetic_row(im, slot, seed=slot + 1, opacity=opacity, plate_present=plate)
            path = td / name
            im.save(path)
            return path

        def compare_fixture(name: str, path: Path, origin=(871, 37), fmt="rgb8") -> tuple[dict, dict, dict]:
            with Image.open(path) as opened:
                image = opened.convert("RGB")
                image.load()
            raw = image.tobytes()
            if fmt == "gray8":
                rgb_bytes = image.tobytes()
                gray = bytes(
                    (rgb_bytes[i] * 299 + rgb_bytes[i + 1] * 587 + rgb_bytes[i + 2] * 114) // 1000
                    for i in range(0, len(rgb_bytes), 3)
                )
                # Python reference on replicated RGB matches Gray8 semantics.
                ref_image = Image.frombytes("RGB", image.size, b"".join(bytes([g, g, g]) for g in gray))
                ref_path = td / (path.stem + "-grayrgb.png")
                ref_image.save(ref_path)
                py = python_detection_reference(
                    {"roiBoxes": {"killfeed": {"x": origin[0], "y": origin[1]}}},
                    ref_path,
                    DEFAULT_PRESENCE_THRESHOLD,
                )
                env, _ = invoke_rust_detect(
                    bin_path, gray, image.width, image.height, fmt="gray8", roi_origin=origin
                )
                return py, env["detection"], {"raw": raw, "fmt": fmt}

            py = python_detection_reference(
                {"roiBoxes": {"killfeed": {"x": origin[0], "y": origin[1]}}},
                path,
                DEFAULT_PRESENCE_THRESHOLD,
            )
            env, _ = invoke_rust_detect(
                bin_path, raw, image.width, image.height, fmt="rgb8", roi_origin=origin
            )
            return py, env["detection"], {"raw": raw, "fmt": "rgb8"}

        neutral = make_frame("neutral.png", "neutral", [])
        py, rs, _ = compare_fixture("neutral", neutral)
        comp = compare_detections(rs, py)
        check(
            "blank neutral absent and exact",
            not rs["presence"] and not py["presence"] and comp["semanticMismatchCount"] == 0,
            f"{comp}",
        )

        busy = make_frame("busy.png", "busy", [])
        py, rs, _ = compare_fixture("busy", busy)
        comp = compare_detections(rs, py)
        check(
            "busy background absent and exact",
            not rs["presence"] and not py["presence"] and comp["semanticMismatchCount"] == 0,
            f"{comp}",
        )

        single = make_frame("single.png", "neutral", [0])
        py, rs, info = compare_fixture("single", single)
        comp = compare_detections(rs, py)
        check(
            "single row semantic parity + fingerprint/signature",
            rs["presence"] and len(rs["rows"]) == 1 and comp["exact"],
            f"{comp}",
        )
        check(
            "pure-core invariants (single row)",
            not check_detection_invariants(rs, (871, 37)),
            str(check_detection_invariants(rs, (871, 37))),
        )
        env1, _ = invoke_rust_detect(bin_path, info["raw"], 409, 184, roi_origin=(871, 37))
        env2, _ = invoke_rust_detect(bin_path, info["raw"], 409, 184, roi_origin=(871, 37))
        check("repeat determinism", env1["detection"] == env2["detection"])
        check(
            "envelope input echo and tool/version",
            env1["schemaVersion"] == 1
            and env1["algoVersion"] == ALGO_VERSION
            and env1["tool"] == ENVELOPE_TOOL
            and env1["input"]["bytes"] == len(info["raw"])
            and env1["input"]["roiOrigin"] == {"x": 871, "y": 37},
            str(env1.get("input")),
        )

        stacked = make_frame("stacked.png", "busy", [0, 1])
        py, rs, _ = compare_fixture("stacked", stacked)
        comp = compare_detections(rs, py)
        check(
            "stacked two rows parity",
            len(rs["rows"]) == 2 and comp["exact"],
            f"rows={len(rs['rows'])} {comp}",
        )

        displaced = make_frame("displaced.png", "neutral", [1, 2])
        py, rs, _ = compare_fixture("displaced", displaced)
        comp = compare_detections(rs, py)
        check(
            "displaced slots parity",
            [r["slot"] for r in rs["rows"]] == [1, 2] and comp["exact"],
            f"slots={[r['slot'] for r in rs['rows']]} {comp}",
        )

        dark_im = kd._synthetic_background(409, 184, "dark", rng_seed=15)
        kd._draw_synthetic_row(dark_im, 0, seed=2, plate_present=False)
        dark = td / "dark.png"
        dark_im.save(dark)
        py, rs, _ = compare_fixture("dark", dark)
        comp = compare_detections(rs, py)
        check(
            "dark background row parity",
            rs["presence"] and comp["exact"],
            f"{comp}",
        )

        faded = make_frame("faded.png", "neutral", [0], opacity=0.55)
        py, rs, _ = compare_fixture("faded", faded)
        comp = compare_detections(rs, py)
        check(
            "partially faded row parity/preserved confidence",
            rs["presence"] and rs["rows"][0]["quality"] in ("high", "medium", "low") and comp["exact"],
            f"{comp}",
        )

        scaled = make_frame("scaled.png", "neutral", [0], size=(818, 368))
        py, rs, _ = compare_fixture("scaled", scaled)
        comp = compare_detections(rs, py)
        check(
            "scaled ROI geometry parity",
            rs["width"] == 818 and rs["presence"] and comp["exact"],
            f"{comp}",
        )

        gray = make_frame("gray.png", "neutral", [0])
        py, rs, _ = compare_fixture("gray", gray, fmt="gray8")
        comp = compare_detections(rs, py)
        check(
            "gray8 acceptance/parity vs replicated RGB reference",
            comp["semanticMismatchCount"] == 0 and len(rs["slotScores"]) == len(py["slotScores"]),
            f"{comp}",
        )

        # Invalid input rejection paths.
        raw = info["raw"]
        bad_cases = [
            (["--width", "409", "--height", "184", "--format", "rgb8"], raw[:-1], "require"),
            (["--width", "409", "--height", "184", "--format", "rgba8"], raw, "invalid pixel format"),
            (["--width", "0", "--height", "184", "--format", "rgb8"], b"", "non-zero"),
            (["--width", "409", "--height", "184", "--format", "rgb8", "--presence-threshold", "1.5"], raw, "presence_threshold"),
            (["--width", "409", "--height", "184", "--format", "rgb8", "--change-threshold", "NaN"], raw, "change_threshold"),
        ]
        bad_ok = True
        bad_detail = ""
        for extra, blob, needle in bad_cases:
            proc = subprocess.run(
                [str(bin_path), "killfeed-detect", "--input", "-", *extra, "--compact"],
                input=blob,
                capture_output=True,
                check=False,
            )
            stderr = proc.stderr.decode("utf-8", errors="replace")
            if proc.returncode == 0 or needle not in stderr:
                bad_ok = False
                bad_detail = f"args={extra} rc={proc.returncode} stderr={stderr.strip()}"
                break
        check("strict validation errors", bad_ok, bad_detail)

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
    ap.add_argument(
        "--stage",
        choices=["killfeed-detection"],
        default="killfeed-detection",
    )
    ap.add_argument("--corpus", type=Path, default=DEFAULT_CORPUS)
    ap.add_argument("--detector-output", type=Path, default=DEFAULT_DETECTOR)
    ap.add_argument("--labels", type=Path, default=None)
    ap.add_argument("--output", type=Path, default=DEFAULT_OUTPUT)
    ap.add_argument("--bin", type=str, default=None)
    ap.add_argument("--presence-threshold", type=float, default=DEFAULT_PRESENCE_THRESHOLD)
    ap.add_argument("--change-threshold", type=float, default=DEFAULT_CHANGE_THRESHOLD)
    ap.add_argument("--numeric-tolerance", type=float, default=DEFAULT_NUMERIC_TOLERANCE)
    ap.add_argument("--session", action="append", default=[])
    ap.add_argument("--frames", action="append", default=[])
    ap.add_argument("--limit", type=int, default=None)
    ap.add_argument("--offset", type=int, default=0)
    ap.add_argument("--repeat", type=int, default=1)
    ap.add_argument("--write-debug", action="store_true")
    return ap.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    bin_path = rp.resolve_bin(args.bin)
    if args.self_test:
        return run_self_test(bin_path)
    if args.repeat < 1:
        print("--repeat must be >= 1", file=sys.stderr)
        return 2
    if not args.corpus.is_dir():
        print(f"corpus dir not found: {args.corpus}", file=sys.stderr)
        return 2
    result = evaluate_stage(args, bin_path)
    summary = result["summary"]
    args.output.mkdir(parents=True, exist_ok=True)
    (args.output / "summary.json").write_text(
        json.dumps(summary, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    with (args.output / "records.jsonl").open("w", encoding="utf-8") as fh:
        for record in result["records"]:
            fh.write(json.dumps(record, sort_keys=True, separators=(",", ":")) + "\n")
    write_report(args.output, summary)
    m = summary["metrics"]
    print(
        f"killfeed-detection: frames={m['frames']} exact={m['exactFrames']} "
        f"drift={m['numericDriftFrames']} semanticMismatch={m['semanticMismatchFrames']} "
        f"rows={m['rows']} temporalMismatch={m['temporalMismatchFrames']} "
        f"invariants={m['invariantIssueCount']} "
        f"candidates={m['candidateFramesRust']}/{m['candidateFramesPython']} "
        f"repeat={'PASS' if summary['rust']['deterministic'] else 'FAIL'} "
        f"status={'PASS' if summary['status']['ok'] else 'FAIL'}"
    )
    for issue in summary["status"]["failures"]:
        print(f"  FAIL: {issue}", file=sys.stderr)
    return 0 if summary["status"]["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
