#!/usr/bin/env python3
"""Rust <-> Python parity harness for the no-OCR scoreboard detector.

This is a permanent, reproducible evaluation/development seam.  It is *not*
production code and it never reads raw fixtures implicitly: callers pass
explicit local (gitignored) fixture paths or synthetic self-test fixtures.

Python is a *reference signal*, not an oracle: structured semantic checks
(seed labels, positive/negative presence, panel/row/column geometry, mapping
and calibration/overlay hint invariants, determinism) define correctness.
When Rust and Python disagree, the harness classifies the divergence as a
tolerable numeric/quantization difference, a Python-reference divergence
proven by labels/invariants, or an unresolved/rust-bug semantic divergence
that should be investigated and fixed with a regression test.
What it does:
  * loads local ignored scoreboard ROI PNG crops (and optionally source
    frames) with Pillow;
  * converts them to raw row-major RGB8/Gray8 buffers;
  * invokes the Rust eval seam
        gegenschlag-vision scoreboard-detect --input - --width W --height H
            --format rgb8|gray8 --input-kind auto|roi|fullframe
            --roi-origin X,Y --presence-threshold F --compact
    over stdin;
  * computes the Python reference detection in-process via
    `scoreboard_detector.py` on the exact same pixels;
  * compares semantic decisions, scores, geometry and band hints, checks
    deterministic repeatability and records CLI wall runtime;
  * writes local ignored reports under `eval/vision/rust-parity/` (default):
        summary.json     machine-readable aggregate metrics + status
        records.jsonl    one compact record per fixture/mode
        REPORT.md        human summary
        debug/*.png      optional mismatch/geometry overlays (--write-debug)

Local-only fixtures/outputs:
  Raw screenshots/crops and expected outputs are local evaluation data only
  and stay under the gitignored `eval/` tree.  Never commit derived pixels,
  expected outputs or reports.  The harness itself contains only synthetic
  generators for `--self-test`, which runs without any raw assets.

Default-input layout (`--corpus eval/vision/corpus`):
  * `frames.jsonl`              per-frame metadata (roiBoxes.scoreboard, path)
  * `scoreboard_labels.jsonl`   seed visual labels (optional metadata)
  * `rois/scoreboard/<session>/frame-XXXXXXXX.png`  ROI crops (required)
  * source full frames at each metadata `path` (required for `--mode fullframe`)

CLI examples (run from repo root after building the binary):
  cargo build --locked -p gegenschlag-engine --bin gegenschlag-vision
  python3 crates/engine/scripts/vision/rust_parity.py --self-test
  python3 crates/engine/scripts/vision/rust_parity.py \
      --corpus eval/vision/corpus --output eval/vision/rust-parity \
      --repeat 2 --write-debug
  python3 crates/engine/scripts/vision/rust_parity.py \
      --corpus eval/vision/corpus --session b04244 --limit 20 \
      --mode both
  python3 crates/engine/scripts/vision/rust_parity.py \
      --corpus eval/vision/corpus --frames 136,139,140

Output schema (schemaVersion = 1), reusable for future Rust ports:

  records.jsonl item:
    schemaVersion, id, sessionId, frameId, mode ("roi"|"fullframe"),
    inputKind, format, width, height, roiOrigin {x,y}, threshold,
    label (optional local seed label), runtime,
    python: {score, presence, presenceLevel, page, overlayKind,
             panelBoxNorm, panelBoxPx, calibrationHint, sha256},
    rust:   {same keys},
    metrics: {presenceMismatch, presenceLevelMismatch, activeTabPageMismatch,
              otherOverlayKindMismatch, otherOverlayLikelyMismatch,
              inputKindMismatch, calibrationHintMismatch, roiOriginMismatch,
              presenceThresholdDelta, scoreDelta, confidenceDelta,
              featureMaxDelta, componentMaxDelta,
              panelNormMaxDelta, panelPxMaxIntDelta,
              mainBandNormMaxDelta, mainBandPxMaxIntDelta,
              panelSourceMaxIntDelta, panelFrameNormMaxDelta,
              roiCropBoxMaxIntDelta, roiMarginsMaxIntDelta,
              roiCenterOffsetMaxDelta,
              rowPeakCountMismatch, rowBandCountMismatch,
              columnBandCountMismatch, rowBandCountDelta, columnBandCountDelta,
              rowBandFieldMaxDelta, columnBandFieldMaxDelta,
              explanationExactMismatch}

  summary.json:
    schemaVersion, tool, algoVersion, generatedAtUtc, binary, referenceTool,
    note ("local-only fixtures/reports"), selection, tolerances, counts,
    semantic {presenceMismatches, presenceLevelMismatches, pageMismatches,
              overlayKindMismatches, overlayLikelyMismatches,
              inputKindMismatches, calibrationHintMismatches, roiOriginMismatches},
    semanticEvaluation {labels {rust, pythonReference}, invariants {checksRun,
              failures, failureSamples}, calibrationHints, overlayHints,
              pageHints},
    divergences {classification counts + affected IDs, semanticReferenceParity},
    parityNotes (documented Rust fixes / known reference differences),
    score {maxAbsDelta, meanAbsDelta, overToleranceCount, deltasByBucket},
    confidence, features, components,
    geometry {panelNormMaxDelta, panelPxMaxIntDelta, mainBandNormMaxDelta,
              mainBandPxMaxIntDelta, panelSourceMaxIntDelta,
              panelFrameNormMaxDelta, roiCropBoxMaxIntDelta,
              roiMarginsMaxIntDelta, roiCenterOffsetMaxDelta,
              maxNormalizedDelta, maxPxDelta, overToleranceCount},
    bands {rowPeakCountMismatches, rowBandCountMismatches,
           columnBandCountMismatches, rowBandCountDeltaMax,
           columnBandCountDeltaMax, rowBandFieldMaxDelta,
           columnBandFieldMaxDelta, fixturesWithRowBandCountMismatch,
           fixturesWithColumnBandCountMismatch, overFieldToleranceCount},
    repeatability {requestedRuns, fixturesChecked, digestMismatches,
                    comparisons},
    runtime {pythonMs, rustCliMs, rustReportedMs} (mean/median/p95/max/total),
    status {ok, failures, warnings}

  The pattern for a future killfeed segmentation/OCR Rust port is the same:
  a narrow raw-input eval subcommand returning a versioned JSON envelope
  (`schemaVersion`, `algoVersion`, `input`, `detection`/`result`, `runtimeMs`)
  plus a harness that computes the Python reference in-process, compares
  semantic fields exactly and numeric/geometry fields with explicit
  tolerances, and checks repeatability on identical raw bytes.
"""
from __future__ import annotations

import argparse
import hashlib
import collections
import json
import math
import os
import platform
import statistics
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

from PIL import Image, ImageDraw, __version__ as PILLOW_VERSION
SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = Path(__file__).resolve().parents[4]
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))
import scoreboard_detector as py_ref  # noqa: E402

SCHEMA_VERSION = 1
TOOL_NAME = "crates/engine/scripts/vision/rust_parity.py"
ALGO_VERSION = py_ref.ALGO_VERSION
DEFAULT_CORPUS = REPO_ROOT / "eval" / "vision" / "corpus"
DEFAULT_OUTPUT = REPO_ROOT / "eval" / "vision" / "rust-parity"
DEFAULT_BIN_CANDIDATES = (
    REPO_ROOT / "target" / "debug" / "gegenschlag-vision",
    REPO_ROOT / "target" / "release" / "gegenschlag-vision",
)

HARD_SEMANTIC_KEYS = (
    "presenceMismatch",
    "presenceLevelMismatch",
    "activeTabPageMismatch",
    "otherOverlayKindMismatch",
)
EXTRA_SEMANTIC_KEYS = (
    "otherOverlayLikelyMismatch",
    "inputKindMismatch",
    "calibrationHintMismatch",
    "roiOriginMismatch",
)

# Documented fixes / reference differences kept with the harness so future
# maintainers can reproduce the rationale without committing raw fixtures.
PARITY_NOTES = [
    "Rust resampling fix: scoreboard_detector.rs now mirrors Pillow's separable "
    "two-pass 22-bit fixed-point BILINEAR filter and fixed-point BOX collapse "
    "(previously a joint float 2D filter + plain float average differed by "
    "1 LSB on ~12% of channels and flipped dark-mask/panel thresholds on "
    "Stage 0 negative frames). Regression: pillow_fixed_point_resample_and_box_regression.",
    "Known harmless reference difference: Python 3.12+ sum() uses compensated "
    "float summation, while Rust uses standard f64 accumulation; on flat-topped "
    "row signals this can add one extra local row-peak hint (17/460 negative "
    "fixtures) without changing presence, score, bands, or page decisions.",
    "Python prototype rounding quirk preserved as a documented divergence: in "
    "standalone ROI mapping, scoreboard_detector.py rounds the center-offset "
    "numerator to 4 decimals *before* dividing by 2 (producing occasional 5th "
    "decimal half-steps), while Rust rounds the final offset to 4 decimals "
    "consistently. Rust's value is preserved; the semantic difference is <=1e-4.",
]
def canonical_json(value: Any) -> str:
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def canonical_sha256(value: Any) -> str:
    return hashlib.sha256(canonical_json(value).encode("utf-8")).hexdigest()


def round4(value: float) -> float:
    return round(float(value), 4)


def resolve_bin(cli_bin: str | None) -> Path:
    candidates: list[Path] = []
    if cli_bin:
        candidates.append(Path(cli_bin))
    env_bin = os.environ.get("GEGENSCHLAG_VISION_BIN")
    if env_bin:
        candidates.append(Path(env_bin))
    candidates.extend(DEFAULT_BIN_CANDIDATES)
    for candidate in candidates:
        if candidate.exists() and candidate.is_file():
            return candidate.resolve()
    raise SystemExit(
        "gegenschlag-vision binary not found; build it with "
        "`cargo build --locked -p gegenschlag-engine --bin gegenschlag-vision` "
        "or pass --bin <path>"
    )


def get_path(obj: Any, path: str) -> Any:
    cur = obj
    for part in path.split("."):
        if not isinstance(cur, dict) or part not in cur:
            return None
        cur = cur[part]
    return cur


def is_number(value: Any) -> bool:
    return isinstance(value, (int, float)) and not isinstance(value, bool)


def abs_delta(a: Any, b: Any) -> float | None:
    if is_number(a) and is_number(b):
        return abs(float(a) - float(b))
    return None


def max_delta_for_paths(a: Any, b: Any, paths: list[str]) -> float:
    best = 0.0
    for path in paths:
        delta = abs_delta(get_path(a, path), get_path(b, path))
        if delta is not None and delta > best:
            best = delta
    return best


COUNT_FEATURE_KEYS = ("rowPeakCount", "rowBandCount", "columnBandCount")


def max_numeric_field_delta(a: Any, b: Any, exclude: tuple[str, ...] = ()) -> float:
    if not isinstance(a, dict) or not isinstance(b, dict):
        return 0.0
    best = 0.0
    for key in sorted(set(a) & set(b)):
        if key in exclude:
            continue
        delta = abs_delta(a.get(key), b.get(key))
        if delta is not None and delta > best:
            best = delta
    return best


def band_field_max_delta(
    a_bands: list[dict], b_bands: list[dict], keys: tuple[str, ...]
) -> float:
    if len(a_bands) != len(b_bands):
        # Count/segmentation mismatch is tracked separately; zipping shifted
        # bands would report a misleading large geometry delta.
        return 0.0
    best = 0.0
    for a_band, b_band in zip(a_bands, b_bands):
        for key in keys:
            delta = abs_delta(a_band.get(key), b_band.get(key))
            if delta is not None and delta > best:
                best = delta
    return best

def compare_detections(py_det: dict, rs_det: dict) -> dict:
    """Compute per-record parity metrics from Python/Rust detection payloads."""
    p_roi = py_det.get("roiDetection") or {}
    r_roi = rs_det.get("roiDetection") or {}
    p_tab = p_roi.get("activeTabHint") or {}
    r_tab = r_roi.get("activeTabHint") or {}
    p_other = p_roi.get("otherOverlayHint") or {}
    r_other = r_roi.get("otherOverlayHint") or {}
    p_cal = py_det.get("roiCalibration") or {}
    r_cal = rs_det.get("roiCalibration") or {}

    def exact(a: Any, b: Any) -> int:
        return 0 if a == b else 1

    m: dict[str, Any] = {}
    m["presenceMismatch"] = bool(exact(p_roi.get("presence"), r_roi.get("presence")))
    m["presenceLevelMismatch"] = exact(
        p_roi.get("presenceLevel"), r_roi.get("presenceLevel")
    )
    m["activeTabPageMismatch"] = exact(p_tab.get("page"), r_tab.get("page"))
    m["otherOverlayKindMismatch"] = exact(p_other.get("kind"), r_other.get("kind"))
    m["otherOverlayLikelyMismatch"] = bool(
        exact(p_other.get("likely"), r_other.get("likely"))
    )
    m["inputKindMismatch"] = exact(py_det.get("inputKind"), rs_det.get("inputKind"))
    m["calibrationHintMismatch"] = exact(p_cal.get("hint"), r_cal.get("hint"))
    p_origin = py_det.get("roiOrigin")
    r_origin = rs_det.get("roiOrigin")
    m["roiOriginMismatch"] = bool(exact(p_origin, r_origin))

    m["presenceThresholdDelta"] = max_delta_for_paths(
        py_det, rs_det, ["roiDetection.presenceThreshold"]
    )
    m["scoreDelta"] = max_delta_for_paths(
        py_det, rs_det, ["roiDetection.presenceScore"]
    )
    m["confidenceDelta"] = max_delta_for_paths(
        py_det, rs_det, ["roiDetection.presenceConfidence"]
    )
    m["featureMaxDelta"] = max_numeric_field_delta(
        p_roi.get("features") or {},
        r_roi.get("features") or {},
        exclude=COUNT_FEATURE_KEYS,
    )
    m["componentMaxDelta"] = max_numeric_field_delta(
        p_roi.get("components") or {}, r_roi.get("components") or {}
    )

    m["panelNormMaxDelta"] = max_delta_for_paths(
        py_det,
        rs_det,
        [
            "roiDetection.panelBox.normalized.x0",
            "roiDetection.panelBox.normalized.y0",
            "roiDetection.panelBox.normalized.x1",
            "roiDetection.panelBox.normalized.y1",
        ],
    )
    m["panelPxMaxIntDelta"] = max_delta_for_paths(
        py_det,
        rs_det,
        [
            "roiDetection.panelBox.px.x",
            "roiDetection.panelBox.px.y",
            "roiDetection.panelBox.px.w",
            "roiDetection.panelBox.px.h",
        ],
    )
    m["mainBandNormMaxDelta"] = max_delta_for_paths(
        py_det,
        rs_det,
        ["roiDetection.mainContentBand.y0", "roiDetection.mainContentBand.y1"],
    )
    m["mainBandPxMaxIntDelta"] = max_delta_for_paths(
        py_det,
        rs_det,
        ["roiDetection.mainContentBand.y0Px", "roiDetection.mainContentBand.y1Px"],
    )
    m["panelSourceMaxIntDelta"] = max_delta_for_paths(
        py_det,
        rs_det,
        [
            "panelBoxSourcePx.x",
            "panelBoxSourcePx.y",
            "panelBoxSourcePx.w",
            "panelBoxSourcePx.h",
        ],
    )
    m["panelFrameNormMaxDelta"] = max_delta_for_paths(
        py_det,
        rs_det,
        [
            "panelBoxFrameNormalized.x",
            "panelBoxFrameNormalized.y",
            "panelBoxFrameNormalized.w",
            "panelBoxFrameNormalized.h",
        ],
    )
    m["roiCropBoxMaxIntDelta"] = max_delta_for_paths(
        py_det,
        rs_det,
        [
            "roiCropBoxPx.x",
            "roiCropBoxPx.y",
            "roiCropBoxPx.w",
            "roiCropBoxPx.h",
            "roiCropBoxPx.right",
            "roiCropBoxPx.bottom",
        ],
    )
    m["roiMarginsMaxIntDelta"] = max_delta_for_paths(
        py_det,
        rs_det,
        [
            "roiCalibration.defaultRoiMarginsPx.left",
            "roiCalibration.defaultRoiMarginsPx.top",
            "roiCalibration.defaultRoiMarginsPx.right",
            "roiCalibration.defaultRoiMarginsPx.bottom",
        ],
    )
    m["roiCenterOffsetMaxDelta"] = max_delta_for_paths(
        py_det,
        rs_det,
        [
            "roiCalibration.panelCenterOffsetFromRoiCenterNorm.x",
            "roiCalibration.panelCenterOffsetFromRoiCenterNorm.y",
        ],
    )

    p_row_n = int(p_roi.get("rowBandCount", 0))
    r_row_n = int(r_roi.get("rowBandCount", 0))
    p_col_n = int(p_roi.get("columnBandCount", 0))
    r_col_n = int(r_roi.get("columnBandCount", 0))
    p_peak_n = int(p_roi.get("rowPeakCount", 0))
    r_peak_n = int(r_roi.get("rowPeakCount", 0))
    m["rowBandCountMismatch"] = int(p_row_n != r_row_n)
    m["columnBandCountMismatch"] = int(p_col_n != r_col_n)
    m["rowPeakCountMismatch"] = int(p_peak_n != r_peak_n)
    m["rowBandCountDelta"] = abs(p_row_n - r_row_n)
    m["columnBandCountDelta"] = abs(p_col_n - r_col_n)
    m["rowBandFieldMaxDelta"] = band_field_max_delta(
        p_roi.get("rowBands") or [],
        r_roi.get("rowBands") or [],
        ("y0", "y1", "y0Px", "y1Px", "peak"),
    )
    m["columnBandFieldMaxDelta"] = band_field_max_delta(
        p_roi.get("columnBands") or [],
        r_roi.get("columnBands") or [],
        ("x0", "x1", "x0Px", "x1Px", "peak"),
    )
    m["explanationExactMismatch"] = bool(
        exact(p_roi.get("explanation"), r_roi.get("explanation"))
    )
    return m


def evaluate_structured(fixture: dict, det: dict, threshold: float) -> dict:
    """Evaluate a single detection against labels + structural invariants.

    This does not use the Python detector as truth: it checks labels, mapping,
    bounds, score/level/page/overlay coherence, and calibration hints directly.
    """
    checks_run = 0
    failures: list[str] = []

    def check(name: str, ok: bool, detail: str = "") -> None:
        nonlocal checks_run
        checks_run += 1
        if not ok:
            failures.append(f"{name}: {detail}" if detail else name)

    roi = det.get("roiDetection") or {}
    input_kind = det.get("inputKind")
    presence = bool(roi.get("presence"))
    score = float(roi.get("presenceScore", 0.0))
    page = (roi.get("activeTabHint") or {}).get("page")
    other = roi.get("otherOverlayHint") or {}
    label = fixture.get("label")
    label_expected = None
    if label in ("positive", "negative"):
        label_expected = label == "positive"
        check(
            "label_presence",
            presence is label_expected,
            f"label={label} presence={presence} score={score}",
        )
        if label_expected:
            check("positive_page_main_stage0", page == "main", f"page={page}")
        else:
            check("negative_page_unknown", page == "unknown", f"page={page}")
            check("negative_score_below_threshold", score < threshold, f"score={score}")

    check(
        "presence_threshold_consistency",
        presence == (score >= threshold),
        f"presence={presence} score={score} threshold={threshold}",
    )
    expected_level = (
        ("high" if score >= 0.75 else "medium")
        if presence
        else ("borderline" if score >= threshold * 0.75 else "low")
    )
    check(
        "presence_level_consistency",
        roi.get("presenceLevel") == expected_level,
        f"got={roi.get('presenceLevel')} expected={expected_level} score={score}",
    )
    if presence:
        check(
            "present_page_known",
            page in ("main", "likely-secondary-or-unknown"),
            f"page={page}",
        )
        check(
            "present_overlay_kind_none",
            other.get("kind") == "none" and not bool(other.get("likely")),
            f"other={other}",
        )
    else:
        check("absent_page_unknown", page == "unknown", f"page={page}")
        kind = other.get("kind")
        check(
            "overlay_kind_known",
            kind in ("none", "buy-menu-like", "dark-or-black-overlay", "bright-gamescene"),
            f"kind={kind}",
        )
        expected_likely = kind in ("buy-menu-like", "dark-or-black-overlay")
        check(
            "overlay_likely_coherence",
            bool(other.get("likely")) == expected_likely,
            f"kind={kind} likely={other.get('likely')}",
        )

    roi_size = roi.get("roiSize") or {}
    roi_w = int(roi_size.get("w", 0))
    roi_h = int(roi_size.get("h", 0))
    check("roi_size_positive", roi_w > 0 and roi_h > 0, f"{roi_size}")

    panel = roi.get("panelBox") or {}
    norm = panel.get("normalized") or {}
    px = panel.get("px") or {}
    norm_keys = ("x0", "y0", "x1", "y1")
    norm_ok = all(is_number(norm.get(k)) for k in norm_keys)
    check("panel_norm_numeric", norm_ok, f"{norm}")
    if norm_ok:
        check(
            "panel_norm_bounds_ordered",
            0.0 <= norm["x0"] < norm["x1"] <= 1.0
            and 0.0 <= norm["y0"] < norm["y1"] <= 1.0,
            f"{norm}",
        )
    px_keys = ("x", "y", "w", "h")
    px_ok = all(is_number(px.get(k)) for k in px_keys)
    check("panel_px_numeric", px_ok, f"{px}")
    if px_ok and roi_w > 0 and roi_h > 0:
        check(
            "panel_px_in_roi",
            px["x"] >= 0
            and px["y"] >= 0
            and px["w"] >= 1
            and px["h"] >= 1
            and px["x"] + px["w"] <= roi_w + 1
            and px["y"] + px["h"] <= roi_h + 1,
            f"px={px} roi={roi_w}x{roi_h}",
        )

    features = roi.get("features") or {}
    components = roi.get("components") or {}
    if label_expected is True:
        check(
            "positive_panel_geometry",
            norm_ok
            and norm["x1"] - norm["x0"] >= 0.40
            and norm["y1"] - norm["y0"] >= 0.45
            and 0.35 <= (norm["x0"] + norm["x1"]) / 2.0 <= 0.65,
            f"panel={norm}",
        )
        check(
            "positive_panel_dark_fill",
            float(features.get("panelDarkFill", 0.0)) >= 0.55,
            f"panelDarkFill={features.get('panelDarkFill')}",
        )
        check(
            "positive_components_nonzero",
            float(components.get("geometric", 0.0)) > 0
            and float(components.get("bottleneck", 0.0)) > 0,
            f"geometric={components.get('geometric')} bottleneck={components.get('bottleneck')}",
        )

    main_band = roi.get("mainContentBand") or {}
    if all(is_number(main_band.get(k)) for k in ("y0", "y1", "y0Px", "y1Px")):
        check(
            "main_band_bounds_ordered",
            0.0 <= main_band["y0"] <= main_band["y1"] <= 1.0
            and 0 <= main_band["y0Px"] <= main_band["y1Px"] <= roi_h + 1,
            f"{main_band}",
        )
    else:
        check("main_band_numeric", False, f"{main_band}")

    row_bands = roi.get("rowBands") or []
    col_bands = roi.get("columnBands") or []
    check(
        "row_band_count_consistency",
        int(roi.get("rowBandCount", -1)) == len(row_bands),
        f"count={roi.get('rowBandCount')} len={len(row_bands)}",
    )
    check(
        "column_band_count_consistency",
        int(roi.get("columnBandCount", -1)) == len(col_bands),
        f"count={roi.get('columnBandCount')} len={len(col_bands)}",
    )
    last_y = -1.0
    row_ok = True
    for band in row_bands:
        if not all(is_number(band.get(k)) for k in ("y0", "y1", "y0Px", "y1Px", "peak")):
            row_ok = False
            break
        if not (0.0 <= band["y0"] < band["y1"] <= 1.0 and band["y0"] >= last_y):
            row_ok = False
            break
        if not (0 <= band["y0Px"] <= band["y1Px"] <= roi_h + 1 and band["peak"] >= 0):
            row_ok = False
            break
        last_y = band["y0"]
    check("row_bands_valid_sorted", row_ok, f"rowBands={row_bands}")
    last_x = -1.0
    col_ok = True
    for band in col_bands:
        if not all(is_number(band.get(k)) for k in ("x0", "x1", "x0Px", "x1Px", "peak")):
            col_ok = False
            break
        if not (0.0 <= band["x0"] < band["x1"] <= 1.0 and band["x0"] >= last_x):
            col_ok = False
            break
        if not (0 <= band["x0Px"] <= band["x1Px"] <= roi_w + 1 and band["peak"] >= 0):
            col_ok = False
            break
        last_x = band["x0"]
    check("column_bands_valid_sorted", col_ok, f"columnBands={col_bands}")
    if presence:
        check("present_has_row_band", len(row_bands) >= 1, f"count={len(row_bands)}")
        check("present_has_column_band", len(col_bands) >= 1, f"count={len(col_bands)}")

    cal = det.get("roiCalibration") or {}
    hint = cal.get("hint")
    if presence:
        if input_kind == "roi":
            check(
                "roi_present_calibration_hint",
                hint in (
                    "panel_centered_horizontally_in_roi",
                    "panel_touches_roi_left_or_right_edge",
                ),
                f"hint={hint}",
            )
        else:
            check(
                "fullframe_present_calibration_hint",
                hint in (
                    "panel_inside_default_roi_with_margin",
                    "panel_centered_with_vertical_fill",
                    "panel_touches_roi_left_or_right_edge",
                ),
                f"hint={hint}",
            )
    else:
        check("absent_calibration_hint", hint == "unavailable_no_panel", f"hint={hint}")

    if input_kind == "roi":
        origin = det.get("roiOrigin") or {}
        fx, fy = fixture["roiOrigin"]
        check("roi_origin_echo", origin == {"x": fx, "y": fy}, f"origin={origin}")
        src = det.get("panelBoxSourcePx") or {}
        check(
            "roi_source_panel_mapping",
            px_ok
            and src == {
                "x": fx + int(px["x"]),
                "y": fy + int(px["y"]),
                "w": int(px["w"]),
                "h": int(px["h"]),
            },
            f"src={src} origin={origin} px={px}",
        )
        check(
            "roi_input_calibration_block",
            cal.get("inputRoiNormalized") == {"x": 0.0, "y": 0.0, "w": 1.0, "h": 1.0},
            f"inputRoiNormalized={cal.get('inputRoiNormalized')}",
        )
        margins = cal.get("panelMarginsInRoiNormalized") or {}
        if norm_ok and all(is_number(margins.get(k)) for k in ("left", "right", "top", "bottom")):
            check(
                "roi_panel_margins_consistent",
                abs(margins["left"] - norm["x0"]) <= 0.001
                and abs(margins["right"] - (1.0 - norm["x1"])) <= 0.001
                and abs(margins["top"] - norm["y0"]) <= 0.001
                and abs(margins["bottom"] - (1.0 - norm["y1"])) <= 0.001,
                f"margins={margins} norm={norm}",
            )
        else:
            check("roi_panel_margins_numeric", False, f"margins={margins}")
        offset = cal.get("panelCenterOffsetFromRoiCenterNorm") or {}
        if norm_ok and is_number(offset.get("x")) and is_number(offset.get("y")):
            exp_x = (norm["x0"] + norm["x1"] - 1.0) / 2.0
            exp_y = (norm["y0"] + norm["y1"] - 1.0) / 2.0
            check(
                "roi_center_offset_consistent",
                abs(offset["x"] - exp_x) <= 0.001 and abs(offset["y"] - exp_y) <= 0.001,
                f"offset={offset} expected=({exp_x},{exp_y})",
            )
        else:
            check("roi_center_offset_numeric", False, f"offset={offset}")
    elif input_kind == "fullframe":
        frame_size = det.get("frameSize") or {}
        check(
            "fullframe_size_echo",
            frame_size == {"w": fixture["width"], "h": fixture["height"]},
            f"frameSize={frame_size} input={fixture['width']}x{fixture['height']}",
        )
        crop = det.get("roiCropBoxPx") or {}
        crop_ok = all(is_number(crop.get(k)) for k in ("x", "y", "w", "h", "right", "bottom"))
        check("fullframe_crop_numeric", crop_ok, f"{crop}")
        if crop_ok:
            check(
                "fullframe_crop_bounds",
                crop["x"] >= 0
                and crop["y"] >= 0
                and crop["w"] >= 1
                and crop["h"] >= 1
                and crop["right"] == crop["x"] + crop["w"]
                and crop["bottom"] == crop["y"] + crop["h"]
                and crop["right"] <= fixture["width"]
                and crop["bottom"] <= fixture["height"],
                f"crop={crop} frame={fixture['width']}x{fixture['height']}",
            )
        src = det.get("panelBoxSourcePx") or {}
        check(
            "fullframe_source_panel_mapping",
            px_ok
            and crop_ok
            and src
            == {
                "x": int(crop["x"]) + int(px["x"]),
                "y": int(crop["y"]) + int(px["y"]),
                "w": int(px["w"]),
                "h": int(px["h"]),
            },
            f"src={src} crop={crop} px={px}",
        )
        pfn = det.get("panelBoxFrameNormalized")
        check("fullframe_panel_norm_present", isinstance(pfn, dict), f"{pfn}")
        if isinstance(pfn, dict):
            check(
                "fullframe_panel_norm_bounds",
                all(is_number(pfn.get(k)) for k in ("x", "y", "w", "h"))
                and 0.0 <= pfn["x"] <= 1.0
                and 0.0 <= pfn["y"] <= 1.0
                and pfn["w"] > 0.0
                and pfn["h"] > 0.0
                and pfn["x"] + pfn["w"] <= 1.001
                and pfn["y"] + pfn["h"] <= 1.001,
                f"{pfn}",
            )
        default_norm = cal.get("defaultRoiNormalized")
        check(
            "fullframe_default_roi_block",
            cal.get("defaultProfile") == "cs2-16x9-normalized-v1"
            and isinstance(default_norm, dict)
            and is_number(default_norm.get("x")),
            f"profile={cal.get('defaultProfile')} norm={default_norm}",
        )
        if presence and crop_ok and px_ok:
            margins = cal.get("defaultRoiMarginsPx")
            check("fullframe_present_margins_present", isinstance(margins, dict), f"{margins}")
            if isinstance(margins, dict) and all(
                is_number(margins.get(k)) for k in ("left", "top", "right", "bottom")
            ):
                left, top, right, bottom = (
                    margins["left"],
                    margins["top"],
                    margins["right"],
                    margins["bottom"],
                )
                if left >= 2 and right >= 2:
                    expected_hint = (
                        "panel_inside_default_roi_with_margin"
                        if top >= 2 and bottom >= 2
                        else "panel_centered_with_vertical_fill"
                    )
                else:
                    expected_hint = "panel_touches_roi_left_or_right_edge"
                check(
                    "fullframe_calibration_hint_consistent",
                    hint == expected_hint,
                    f"hint={hint} expected={expected_hint} margins={margins}",
                )
        if not presence:
            check(
                "fullframe_absent_margins_none",
                cal.get("defaultRoiMarginsPx") is None,
                f"margins={cal.get('defaultRoiMarginsPx')}",
            )
    else:
        check("input_kind_known", False, f"inputKind={input_kind}")

    return {
        "labelExpected": label_expected,
        "checksRun": checks_run,
        "failures": failures,
    }


def summarize_record(
    fixture: dict,
    py_det: dict,
    rust_envelopes: list[dict],
    rust_cli_ms: list[float],
    python_ms: float,
    threshold: float,
) -> tuple[dict, list[dict]]:
    rs_det = rust_envelopes[0]["detection"]
    metrics = compare_detections(py_det, rs_det)
    p_roi = py_det.get("roiDetection") or {}
    r_roi = rs_det.get("roiDetection") or {}
    p_tab = p_roi.get("activeTabHint") or {}
    r_tab = r_roi.get("activeTabHint") or {}
    p_other = p_roi.get("otherOverlayHint") or {}
    r_other = r_roi.get("otherOverlayHint") or {}
    p_cal = py_det.get("roiCalibration") or {}
    r_cal = rs_det.get("roiCalibration") or {}

    digests = [canonical_sha256(env["detection"]) for env in rust_envelopes]
    repeat_mismatch = any(d != digests[0] for d in digests[1:])

    record = {
        "schemaVersion": SCHEMA_VERSION,
        "id": fixture["id"],
        "sessionId": fixture.get("sessionId"),
        "frameId": fixture.get("frameId"),
        "mode": fixture["mode"],
        "inputKind": py_det.get("inputKind"),
        "format": fixture["format"],
        "width": fixture["width"],
        "height": fixture["height"],
        "roiOrigin": {
            "x": fixture["roiOrigin"][0],
            "y": fixture["roiOrigin"][1],
        },
        "threshold": threshold,
        "label": fixture.get("label"),
        "runtime": {
            "pythonMs": round4(python_ms),
            "rustCliMs": round4(rust_cli_ms[0]),
            "rustCliMsAll": [round4(v) for v in rust_cli_ms],
            "rustReportedMs": round4(rust_envelopes[0].get("runtimeMs", 0.0)),
        },
        "python": {
            "presence": p_roi.get("presence"),
            "presenceScore": p_roi.get("presenceScore"),
            "presenceLevel": p_roi.get("presenceLevel"),
            "page": p_tab.get("page"),
            "overlayKind": p_other.get("kind"),
            "overlayLikely": p_other.get("likely"),
            "panelBoxNorm": p_roi.get("panelBox", {}).get("normalized"),
            "panelBoxPx": p_roi.get("panelBox", {}).get("px"),
            "calibrationHint": p_cal.get("hint"),
            "sha256": canonical_sha256(py_det),
        },
        "rust": {
            "presence": r_roi.get("presence"),
            "presenceScore": r_roi.get("presenceScore"),
            "presenceLevel": r_roi.get("presenceLevel"),
            "page": r_tab.get("page"),
            "overlayKind": r_other.get("kind"),
            "overlayLikely": r_other.get("likely"),
            "panelBoxNorm": r_roi.get("panelBox", {}).get("normalized"),
            "panelBoxPx": r_roi.get("panelBox", {}).get("px"),
            "calibrationHint": r_cal.get("hint"),
            "sha256": digests[0],
        },
        "metrics": metrics,
        "structured": evaluate_structured(fixture, rs_det, threshold),
        "repeatability": {
            "runs": len(rust_envelopes),
            "digests": digests if len(digests) > 1 else [digests[0]],
            "digestMismatch": repeat_mismatch,
        },
        # Kept out of JSONL; used by debug overlay writer / aggregation helpers.
        "_detections": (py_det, rs_det),
        "_fixture": fixture,
    }
    return record, [env["detection"] for env in rust_envelopes]


def raw_and_reference_image(image: Image.Image, fmt: str) -> tuple[int, int, bytes, Image.Image]:
    if fmt == "rgb8":
        rgb = image.convert("RGB")
        w, h = rgb.size
        return w, h, rgb.tobytes(), rgb
    if fmt == "gray8":
        gray = image.convert("L")
        w, h = gray.size
        # Python detector converts to RGB internally; mirror gray8 -> RGB.
        ref_rgb = gray.convert("RGB")
        return w, h, gray.tobytes(), ref_rgb
    raise ValueError(f"unsupported format: {fmt}")


def invoke_rust(
    bin_path: Path,
    raw: bytes,
    width: int,
    height: int,
    fmt: str,
    input_kind: str,
    roi_origin: tuple[int, int],
    threshold: float,
) -> tuple[dict, float]:
    cmd = [
        str(bin_path),
        "scoreboard-detect",
        "--input",
        "-",
        "--width",
        str(width),
        "--height",
        str(height),
        "--format",
        fmt,
        "--input-kind",
        input_kind,
        "--roi-origin",
        f"{roi_origin[0]},{roi_origin[1]}",
        "--presence-threshold",
        f"{threshold:.17g}",
        "--compact",
    ]
    started = time.perf_counter()
    proc = subprocess.run(cmd, input=raw, capture_output=True, check=False)
    elapsed_ms = (time.perf_counter() - started) * 1000.0
    if proc.returncode != 0:
        raise RuntimeError(
            f"Rust CLI failed ({proc.returncode}): "
            f"{proc.stderr.decode('utf-8', errors='replace').strip()}"
        )
    try:
        envelope = json.loads(proc.stdout.decode("utf-8"))
    except Exception as exc:  # noqa: BLE001
        raise RuntimeError(f"invalid Rust CLI JSON: {exc}") from exc
    if envelope.get("schemaVersion") != 1:
        raise RuntimeError(f"unexpected Rust envelope schemaVersion: {envelope.get('schemaVersion')}")
    if envelope.get("algoVersion") != ALGO_VERSION:
        raise RuntimeError(
            f"Rust algoVersion {envelope.get('algoVersion')!r} != {ALGO_VERSION!r}"
        )
    if "detection" not in envelope:
        raise RuntimeError("Rust envelope missing detection payload")
    return envelope, elapsed_ms


def parse_origin(text: str) -> tuple[int, int]:
    parts = text.split(",", 1)
    if len(parts) != 2:
        raise ValueError(f"invalid roi-origin {text!r}; expected X,Y")
    return int(parts[0]), int(parts[1])


def load_corpus_index(corpus: Path) -> tuple[dict, dict, list[dict]]:
    frames_path = corpus / "frames.jsonl"
    if not frames_path.exists():
        raise SystemExit(f"corpus metadata not found: {frames_path}")
    frame_rows = []
    with frames_path.open("r", encoding="utf-8") as fh:
        for line in fh:
            line = line.strip()
            if line:
                frame_rows.append(json.loads(line))
    frames_by_id: dict[tuple[str, int], dict] = {}
    for row in frame_rows:
        sid = row.get("sessionId")
        fid = row.get("frameId")
        if sid is not None and fid is not None:
            frames_by_id[(str(sid), int(fid))] = row
    labels: dict[tuple[str, int], dict] = {}
    labels_path = corpus / "scoreboard_labels.jsonl"
    if labels_path.exists():
        with labels_path.open("r", encoding="utf-8") as fh:
            for line in fh:
                line = line.strip()
                if not line:
                    continue
                row = json.loads(line)
                sid = row.get("sessionId")
                fid = row.get("frameId")
                if sid is not None and fid is not None:
                    labels[(str(sid), int(fid))] = row
    return frames_by_id, labels, frame_rows


def build_corpus_fixtures(
    corpus: Path,
    sessions: list[str],
    frame_ids: set[int],
    modes: list[str],
) -> list[dict]:
    frames_by_id, labels, frame_rows = load_corpus_index(corpus)
    fixtures: list[dict] = []
    seen_ids: set[str] = set()
    # Discover ROI PNGs in deterministic order.
    crop_root = corpus / "rois" / "scoreboard"
    crop_paths = sorted(crop_root.glob("*/*.png")) if crop_root.exists() else []
    for crop in crop_paths:
        session = crop.parent.name
        stem = crop.stem  # frame-00000136
        try:
            fid = int(stem.split("-")[-1])
        except ValueError:
            continue
        sid = session
        # Prefer metadata sessionId for the directory (directory name is sessionId).
        meta = frames_by_id.get((sid, fid))
        if meta is None:
            # Some corpora may use truncated dirs; try unique suffix match.
            matches = [
                k for k in frames_by_id if k[1] == fid and k[0].endswith(sid)
            ]
            if len(matches) == 1:
                meta = frames_by_id[matches[0]]
                sid = meta.get("sessionId", sid)
        if sessions and not any(_session_matches(sid, token) for token in sessions):
            continue
        if frame_ids and fid not in frame_ids:
            continue
        origin = (0, 0)
        source_frame_path = None
        frame_size = None
        if meta is not None:
            sb_box = (meta.get("roiBoxes") or {}).get("scoreboard") or {}
            if "x" in sb_box and "y" in sb_box:
                origin = (int(sb_box["x"]), int(sb_box["y"]))
            rel_frame = meta.get("path") or meta.get("sourcePath")
            if rel_frame:
                candidate = Path(rel_frame)
                if not candidate.is_absolute():
                    candidate = REPO_ROOT / candidate
                if candidate.exists():
                    source_frame_path = candidate
            fs = meta.get("frameSize") or meta.get("dimensions")
            if isinstance(fs, dict) and "w" in fs:
                frame_size = (int(fs["w"]), int(fs["h"]))
            elif isinstance(fs, dict) and "width" in fs:
                frame_size = (int(fs["width"]), int(fs["height"]))
            elif meta.get("width") and meta.get("height"):
                frame_size = (int(meta["width"]), int(meta["height"]))
        label_row = labels.get((sid, fid)) or {}
        base_id = f"{sid}:{fid}"
        for mode in modes:
            if mode == "fullframe":
                if source_frame_path is None:
                    continue
                image_path = source_frame_path
                input_kind = "fullframe"
                use_origin = (0, 0)
            else:
                image_path = crop
                input_kind = "roi"
                use_origin = origin
            item_id = base_id if mode == "roi" else f"{base_id}:fullframe"
            if item_id in seen_ids:
                continue
            seen_ids.add(item_id)
            fixtures.append(
                {
                    "id": item_id,
                    "sessionId": sid,
                    "frameId": fid,
                    "mode": mode,
                    "imagePath": image_path,
                    "format": "rgb8",
                    "input_kind": input_kind,
                    "roiOrigin": use_origin,
                    "threshold": py_ref.DEFAULT_PRESENCE_THRESHOLD,
                    "label": label_row.get("label")
                    or (meta.get("seedLabel") if meta else None),
                    "sourceFrameSize": frame_size,
                }
            )
    fixtures.sort(key=lambda f: (str(f["sessionId"]), int(f["frameId"]), f["mode"]))
    return fixtures


def _session_matches(session_id: str, token: str) -> bool:
    token = token.strip()
    if not token:
        return True
    if session_id == token:
        return True
    if session_id.endswith(token):
        return True
    return token in session_id


def build_synthetic_fixtures() -> list[dict]:
    """Deterministic synthetic fixtures; requires no raw assets."""
    thr = py_ref.DEFAULT_PRESENCE_THRESHOLD
    fixtures: list[dict] = []

    def add(
        name: str,
        image: Image.Image,
        mode: str,
        origin: tuple[int, int] = (0, 0),
        fmt: str = "rgb8",
        threshold: float = thr,
        label: str | None = None,
    ) -> None:
        fixtures.append(
            {
                "id": name,
                "sessionId": "synthetic",
                "frameId": len(fixtures) + 1,
                "mode": mode,
                "image": image,
                "format": fmt,
                "input_kind": mode,
                "roiOrigin": origin,
                "threshold": threshold,
                "label": label,
            }
        )

    game = py_ref._synthetic_game_background(872, 367, seed=7)
    add("roi_game_background", game, "roi", label="negative")

    sb = py_ref._synthetic_game_background(872, 367, seed=11)
    py_ref._draw_synthetic_scoreboard(sb)
    add("roi_scoreboard", sb, "roi", label="positive")
    add("roi_scoreboard_origin", sb, "roi", origin=(206, 173), label="positive")
    add("roi_scoreboard_gray8", sb.convert("L"), "roi", fmt="gray8", label="positive")
    add("roi_scoreboard_high_threshold", sb, "roi", threshold=0.99)

    dark = Image.new("RGB", (872, 367), (4, 4, 6))
    add("roi_dark_overlay", dark, "roi", label="negative")

    buy = py_ref._synthetic_game_background(872, 367, seed=23)
    py_ref._draw_synthetic_buy_menu(buy)
    add("roi_buy_menu", buy, "roi", label="negative")
    full = py_ref._synthetic_game_background(1280, 720, seed=31)
    roi = py_ref.normalized_rect_to_pixels(py_ref.DEFAULT_ROI_NORMALIZED, 1280, 720)
    px0 = roi["x"] + 0.12 * roi["w"]
    px1 = roi["x"] + 0.88 * roi["w"]
    py0 = roi["y"] + 0.05 * roi["h"]
    py1 = roi["y"] + 0.97 * roi["h"]
    py_ref._draw_synthetic_scoreboard(
        full, (px0 / 1280, py0 / 720, px1 / 1280, py1 / 720)
    )
    add("fullframe_scoreboard", full, "fullframe", label="positive")
    add(
        "fullframe_game_background",
        py_ref._synthetic_game_background(1280, 720, seed=41),
        "fullframe",
        label="negative",
    )
    return fixtures


def distribution_stats(values: list[float]) -> dict:
    if not values:
        return {"count": 0, "mean": 0.0, "median": 0.0, "p95": 0.0, "max": 0.0, "total": 0.0}
    ordered = sorted(values)
    n = len(ordered)
    if n == 1:
        p95 = ordered[0]
    else:
        # nearest-rank p95
        idx = min(n - 1, math.ceil(0.95 * n) - 1)
        p95 = ordered[max(0, idx)]
    return {
        "count": n,
        "mean": round4(statistics.fmean(ordered)),
        "median": round4(statistics.median(ordered)),
        "p95": round4(p95),
        "max": round4(max(ordered)),
        "total": round4(sum(ordered)),
    }


def safe_filename(text: str) -> str:
    return "".join(ch if ch.isalnum() or ch in "-_." else "_" for ch in text)


def write_debug_overlay(
    debug_dir: Path,
    fixture: dict,
    image: Image.Image,
    py_det: dict,
    rs_det: dict,
    record: dict,
) -> str:
    debug_dir.mkdir(parents=True, exist_ok=True)
    canvas = image.convert("RGB").copy()
    draw = ImageDraw.Draw(canvas)

    def panel_px(det: dict) -> tuple[int, int, int, int] | None:
        if det.get("inputKind") == "fullframe":
            src = det.get("panelBoxSourcePx") or {}
            if "x" in src:
                return int(src["x"]), int(src["y"]), int(src["w"]), int(src["h"])
        roi = det.get("roiDetection") or {}
        px = (roi.get("panelBox") or {}).get("px") or {}
        if "x" not in px:
            return None
        ox = int((det.get("roiOrigin") or {}).get("x", 0))
        oy = int((det.get("roiOrigin") or {}).get("y", 0))
        return ox + int(px["x"]), oy + int(px["y"]), int(px["w"]), int(px["h"])

    p_box = panel_px(py_det)
    r_box = panel_px(rs_det)
    if p_box:
        x, y, w, h = p_box
        if w >= 2 and h >= 2:
            draw.rectangle(
                [x, y, x + w - 1, y + h - 1], outline=(60, 140, 255), width=1
            )
    if r_box:
        x, y, w, h = r_box
        if w >= 2 and h >= 2:
            draw.rectangle(
                [x, y, x + w - 1, y + h - 1], outline=(255, 70, 70), width=1
            )
    p_roi = py_det.get("roiDetection") or {}
    r_roi = rs_det.get("roiDetection") or {}
    lines = [
        f"id={fixture['id']} mode={fixture['mode']}",
        f"presence py={p_roi.get('presence')} rs={r_roi.get('presence')} "
        f"score py={p_roi.get('presenceScore')} rs={r_roi.get('presenceScore')}",
        f"level py={p_roi.get('presenceLevel')} rs={r_roi.get('presenceLevel')}",
        f"blue=python panel red=rust panel",
    ]
    for i, line in enumerate(lines):
        draw.text((4, 4 + i * 12), line, fill=(255, 255, 255))
    filename = f"{safe_filename(fixture['sessionId'] or 'synthetic')}__{fixture['frameId']}__{fixture['mode']}.png"
    canvas.save(debug_dir / filename)
    return str(debug_dir / filename)


def process_fixture(
    fixture: dict,
    bin_path: Path,
    repeat: int,
    threshold: float | None,
) -> tuple[dict, list[dict]]:
    thr = threshold if threshold is not None else fixture["threshold"]
    if "image" in fixture:
        image = fixture["image"]
    else:
        with Image.open(fixture["imagePath"]) as opened:
            image = opened.convert("RGB") if fixture["format"] == "rgb8" else opened.convert("L")
    width, height, raw, ref_image = raw_and_reference_image(image, fixture["format"])
    fixture["width"] = width
    fixture["height"] = height
    origin = fixture["roiOrigin"]
    input_kind = fixture["input_kind"]

    py_started = time.perf_counter()
    py_det = py_ref.detect_image(
        ref_image,
        input_kind=input_kind,
        roi_origin=origin,
        presence_threshold=thr,
    )
    python_ms = (time.perf_counter() - py_started) * 1000.0

    envelopes: list[dict] = []
    cli_ms: list[float] = []
    for _ in range(max(1, repeat)):
        env, elapsed = invoke_rust(
            bin_path, raw, width, height, fixture["format"], input_kind, origin, thr
        )
        envelopes.append(env)
        cli_ms.append(elapsed)
    record, _ = summarize_record(fixture, py_det, envelopes, cli_ms, python_ms, thr)
    return record, [e["detection"] for e in envelopes]


def label_confusion(records: list[dict], side: str) -> dict:
    tp = fp = tn = fn = 0
    for record in records:
        expected = record.get("structured", {}).get("labelExpected")
        if expected is None:
            continue
        predicted = bool((record.get(side) or {}).get("presence"))
        if expected and predicted:
            tp += 1
        elif expected and not predicted:
            fn += 1
        elif not expected and predicted:
            fp += 1
        else:
            tn += 1
    total = tp + fp + tn + fn
    precision = tp / (tp + fp) if (tp + fp) else 0.0
    recall = tp / (tp + fn) if (tp + fn) else 0.0
    f1 = (2 * precision * recall / (precision + recall)) if (precision + recall) else 0.0
    accuracy = (tp + tn) / total if total else 0.0
    return {
        "total": total,
        "tp": tp,
        "fp": fp,
        "tn": tn,
        "fn": fn,
        "precision": round4(precision),
        "recall": round4(recall),
        "f1": round4(f1),
        "accuracy": round4(accuracy),
    }


def classify_divergences(records: list[dict], tolerances: dict) -> dict:
    """Classify Rust-vs-Python differences using labels + invariants + tolerances."""
    buckets: dict[str, list[dict]] = {}

    def add(category: str, record: dict, detail: str = "") -> None:
        buckets.setdefault(category, []).append(
            {
                "id": record["id"],
                "detail": detail,
            }
        )

    norm_keys = (
        "panelNormMaxDelta",
        "mainBandNormMaxDelta",
        "panelFrameNormMaxDelta",
        "roiCenterOffsetMaxDelta",
    )
    px_keys = (
        "panelPxMaxIntDelta",
        "mainBandPxMaxIntDelta",
        "panelSourceMaxIntDelta",
        "roiCropBoxMaxIntDelta",
        "roiMarginsMaxIntDelta",
    )
    for record in records:
        m = record["metrics"]
        st = record["structured"]
        expected = st.get("labelExpected")
        rust_presence = bool(record["rust"]["presence"])
        py_presence = bool(record["python"]["presence"])

        if m["presenceMismatch"]:
            if expected is not None and rust_presence == expected and py_presence != expected:
                add(
                    "python_reference_diverges_rust_matches_label",
                    record,
                    f"label={expected} rust={rust_presence} python={py_presence}",
                )
            elif expected is not None and py_presence == expected and rust_presence != expected:
                add(
                    "rust_semantic_bug_presence_mismatch",
                    record,
                    f"label={expected} rust={rust_presence} python={py_presence}",
                )
            else:
                add(
                    "unresolved_presence_divergence",
                    record,
                    f"label={expected} rust={rust_presence} python={py_presence}",
                )

        for key in (
            "presenceLevelMismatch",
            "activeTabPageMismatch",
            "otherOverlayKindMismatch",
            "otherOverlayLikelyMismatch",
            "inputKindMismatch",
            "calibrationHintMismatch",
            "roiOriginMismatch",
        ):
            if not m[key]:
                continue
            if (
                key == "activeTabPageMismatch"
                and expected is True
                and record["rust"]["page"] == "main"
            ):
                add(
                    "python_reference_diverges_rust_matches_labeled_page",
                    record,
                    f"pythonPage={record['python']['page']} rustPage={record['rust']['page']}",
                )
            else:
                add(
                    "unresolved_semantic_divergence",
                    record,
                    f"{key}: python={record['python'].get(key.replace('Mismatch', ''))} rust={record['rust'].get(key.replace('Mismatch', ''))}",
                )

        if m["scoreDelta"] > tolerances["score"]:
            add(
                "unresolved_score_divergence",
                record,
                f"scoreDelta={m['scoreDelta']} tolerance={tolerances['score']}",
            )
        elif m["scoreDelta"] > 0:
            add("tolerable_numeric_quantization", record, f"scoreDelta={m['scoreDelta']}")

        geom_over = any(m[k] > tolerances["geometry"] for k in norm_keys) or any(
            m[k] > tolerances["px"] for k in px_keys
        )
        if geom_over:
            add(
                "unresolved_geometry_divergence",
                record,
                "panel/band/calibration geometry exceeds tolerance",
            )
        elif any(m[k] > 0 for k in norm_keys + px_keys):
            nonzero_geo = [k for k in norm_keys + px_keys if m[k] > 0]
            if (
                nonzero_geo == ["roiCenterOffsetMaxDelta"]
                and record.get("inputKind") == "roi"
                and m["roiCenterOffsetMaxDelta"] <= 0.0001
            ):
                add(
                    "python_reference_rounding_quirk_roi_center_offset",
                    record,
                    f"delta={m['roiCenterOffsetMaxDelta']} (Python pre-divides rounding)",
                )
            else:
                add("tolerable_numeric_quantization", record, "sub-tolerance geometry delta")
        if (
            m["rowBandFieldMaxDelta"] > tolerances["band_geometry"]
            or m["columnBandFieldMaxDelta"] > tolerances["band_geometry"]
        ):
            add(
                "unresolved_band_geometry_divergence",
                record,
                f"rowField={m['rowBandFieldMaxDelta']} colField={m['columnBandFieldMaxDelta']}",
            )
        if m["rowBandCountMismatch"] or m["columnBandCountMismatch"]:
            add(
                "review_band_count_difference",
                record,
                f"rowDelta={m['rowBandCountDelta']} colDelta={m['columnBandCountDelta']}",
            )
        if m["rowPeakCountMismatch"]:
            add(
                "tolerable_float_peak_sensitivity",
                record,
                "row peak hint differs by one (Python 3.12 compensated sum vs f64 accumulation)",
            )

    summary_buckets = {}
    for category in sorted(buckets):
        items = sorted(buckets[category], key=lambda x: x["id"])
        summary_buckets[category] = {
            "count": len(items),
            "ids": [item["id"] for item in items],
            "samples": items[:10],
        }
    return {
        "counts": {k: v["count"] for k, v in summary_buckets.items()},
        "buckets": summary_buckets,
        "failures": [
            k
            for k in summary_buckets
            if k.startswith("rust_semantic_bug") or k.startswith("unresolved_")
        ],
    }


def aggregate(records: list[dict], fixtures_by_id: dict[str, dict], tolerances: dict) -> dict:
    semantic_keys = [
        "presenceMismatch",
        "presenceLevelMismatch",
        "activeTabPageMismatch",
        "otherOverlayKindMismatch",
        "otherOverlayLikelyMismatch",
        "inputKindMismatch",
        "calibrationHintMismatch",
        "roiOriginMismatch",
    ]
    semantic = {
        {
            "presenceMismatch": "presenceMismatches",
            "presenceLevelMismatch": "presenceLevelMismatches",
            "activeTabPageMismatch": "pageMismatches",
            "otherOverlayKindMismatch": "overlayKindMismatches",
            "otherOverlayLikelyMismatch": "overlayLikelyMismatches",
            "inputKindMismatch": "inputKindMismatches",
            "calibrationHintMismatch": "calibrationHintMismatches",
            "roiOriginMismatch": "roiOriginMismatches",
        }[key]: sum(1 for r in records if r["metrics"][key])
        for key in semantic_keys
    }

    score_deltas = [r["metrics"]["scoreDelta"] for r in records]
    confidence_deltas = [r["metrics"]["confidenceDelta"] for r in records]
    feature_deltas = [r["metrics"]["featureMaxDelta"] for r in records]
    component_deltas = [r["metrics"]["componentMaxDelta"] for r in records]

    def max_of(key: str) -> float:
        return max((r["metrics"][key] for r in records), default=0.0)

    norm_keys = (
        "panelNormMaxDelta",
        "mainBandNormMaxDelta",
        "panelFrameNormMaxDelta",
        "roiCenterOffsetMaxDelta",
    )
    px_keys = (
        "panelPxMaxIntDelta",
        "mainBandPxMaxIntDelta",
        "panelSourceMaxIntDelta",
        "roiCropBoxMaxIntDelta",
        "roiMarginsMaxIntDelta",
    )
    max_norm = max((r["metrics"][k] for r in records for k in norm_keys), default=0.0)
    max_px = max((r["metrics"][k] for r in records for k in px_keys), default=0.0)
    geometry_over = sum(
        1
        for r in records
        if any(r["metrics"][k] > tolerances["geometry"] for k in norm_keys)
        or any(r["metrics"][k] > tolerances["px"] for k in px_keys)
    )
    geometry = {k: round4(max_of(k)) if "Int" not in k else int(max_of(k)) for k in norm_keys + px_keys}
    geometry["maxNormalizedDelta"] = round4(max_norm)
    geometry["maxPxDelta"] = int(max_px)
    geometry["overToleranceCount"] = geometry_over

    row_band_mismatches = sum(r["metrics"]["rowBandCountMismatch"] for r in records)
    col_band_mismatches = sum(r["metrics"]["columnBandCountMismatch"] for r in records)
    peak_mismatches = sum(r["metrics"]["rowPeakCountMismatch"] for r in records)
    band_field_over = sum(
        1
        for r in records
        if r["metrics"]["rowBandFieldMaxDelta"] > tolerances["band_geometry"]
        or r["metrics"]["columnBandFieldMaxDelta"] > tolerances["band_geometry"]
    )
    bands = {
        "rowPeakCountMismatches": peak_mismatches,
        "rowBandCountMismatches": row_band_mismatches,
        "columnBandCountMismatches": col_band_mismatches,
        "rowBandCountDeltaMax": max(
            (r["metrics"]["rowBandCountDelta"] for r in records), default=0
        ),
        "columnBandCountDeltaMax": max(
            (r["metrics"]["columnBandCountDelta"] for r in records), default=0
        ),
        "rowBandFieldMaxDelta": round4(max_of("rowBandFieldMaxDelta")),
        "columnBandFieldMaxDelta": round4(max_of("columnBandFieldMaxDelta")),
        "fixturesWithRowBandCountMismatch": row_band_mismatches,
        "fixturesWithColumnBandCountMismatch": col_band_mismatches,
        "overFieldToleranceCount": band_field_over,
    }

    repeat_digest_mismatches = sum(
        1 for r in records if r["repeatability"]["digestMismatch"]
    )
    runs = max((r["repeatability"]["runs"] for r in records), default=0)
    repeatability = {
        "requestedRuns": runs,
        "fixturesChecked": len(records),
        "digestMismatches": repeat_digest_mismatches,
        "comparisons": sum(max(0, r["repeatability"]["runs"] - 1) for r in records),
    }

    python_ms = [r["runtime"]["pythonMs"] for r in records]
    rust_cli_all = [v for r in records for v in r["runtime"]["rustCliMsAll"]]
    rust_reported = [r["runtime"]["rustReportedMs"] for r in records]
    runtime = {
        "pythonMs": distribution_stats(python_ms),
        "rustCliMs": distribution_stats(rust_cli_all),
        "rustReportedMs": distribution_stats(rust_reported),
    }

    score_over = sum(1 for d in score_deltas if d > tolerances["score"])

    # Structured semantic evaluation (labels + invariants; Python-independent).
    rust_labels = label_confusion(records, "rust")
    python_labels = label_confusion(records, "python")
    invariant_failures = [
        {"id": r["id"], "failures": r["structured"]["failures"]}
        for r in records
        if r["structured"]["failures"]
    ]
    invariant_failure_count = sum(len(item["failures"]) for item in invariant_failures)
    checks_run = sum(r["structured"]["checksRun"] for r in records)

    def count_hints(key_fn) -> dict:
        rust_counts = collections.Counter(key_fn(r["rust"]) for r in records)
        py_counts = collections.Counter(key_fn(r["python"]) for r in records)
        return {
            "rust": dict(sorted(rust_counts.items())),
            "pythonReference": dict(sorted(py_counts.items())),
        }

    calibration_hints = count_hints(lambda d: d.get("calibrationHint"))
    calibration_hints["exactMismatches"] = semantic["calibrationHintMismatches"]
    overlay_hints = count_hints(lambda d: d.get("overlayKind"))
    overlay_hints["exactMismatches"] = semantic["overlayKindMismatches"]
    page_hints = count_hints(lambda d: d.get("page"))
    page_hints["exactMismatches"] = semantic["pageMismatches"]
    semantic_evaluation = {
        "labels": {
            "rust": rust_labels,
            "pythonReference": python_labels,
        },
        "invariants": {
            "checksRun": checks_run,
            "failures": invariant_failure_count,
            "fixturesWithFailures": len(invariant_failures),
            "failureSamples": invariant_failures[:20],
        },
        "calibrationHints": calibration_hints,
        "overlayHints": overlay_hints,
        "pageHints": page_hints,
    }
    divergences = classify_divergences(records, tolerances)

    failures: list[str] = []
    warnings: list[str] = []
    if invariant_failure_count > 0:
        sample = invariant_failures[0]
        failures.append(
            f"structured invariant failures: {invariant_failure_count} across "
            f"{len(invariant_failures)} fixture(s), e.g. {sample['id']}: {sample['failures'][0]}"
        )
    if rust_labels["fp"] or rust_labels["fn"]:
        failures.append(
            f"Rust label mismatches: fp={rust_labels['fp']} fn={rust_labels['fn']}"
        )
    for category in divergences["failures"]:
        failures.append(
            f"{category}: {divergences['counts'][category]} fixture(s) "
            f"(unresolved or Rust bug; inspect divergences)"
        )
    if repeat_digest_mismatches > 0:
        failures.append(
            f"{repeat_digest_mismatches} fixture(s) had nondeterministic Rust output"
        )
    if tolerances.get("score") and score_over > 0 and not any(
        c.startswith("unresolved_score") or c.startswith("rust_semantic_bug")
        for c in divergences["counts"]
    ):
        warnings.append(
            f"{score_over} score parity delta(s) exceed reference tolerance "
            f"{tolerances['score']} (see divergences)"
        )
    if row_band_mismatches > 0:
        warnings.append(f"row band count differences: {row_band_mismatches}")
    if col_band_mismatches > 0:
        warnings.append(f"column band count differences: {col_band_mismatches}")
    if peak_mismatches > 0:
        warnings.append(f"row peak count differences: {peak_mismatches}")
    for category, count in divergences["counts"].items():
        if category in divergences["failures"]:
            continue
        if category == "tolerable_numeric_quantization":
            warnings.append(f"tolerable numeric quantization differences: {count}")
        elif category == "tolerable_float_peak_sensitivity":
            warnings.append(f"tolerable float peak-hint differences: {count}")
        elif category == "review_band_count_difference":
            warnings.append(f"band count differences to review: {count}")
        elif category.startswith("python_reference_"):
            warnings.append(
                f"documented Python-reference divergence (Rust matches label/invariant): "
                f"{count} ({category})"
            )
    if tolerances.get("max_band_count_mismatches") is not None:
        limit = int(tolerances["max_band_count_mismatches"])
        if row_band_mismatches > limit or col_band_mismatches > limit:
            failures.append(
                f"band count mismatches exceed configured limit {limit}: "
                f"row={row_band_mismatches}, col={col_band_mismatches}"
            )
    def bucket_deltas(items: list[tuple[dict, float]]) -> dict:
        out = {}
        for r, delta in items:
            b = r["mode"]
            cur = out.setdefault(b, {"count": 0, "max": 0.0, "mean": 0.0, "sum": 0.0})
            cur["count"] += 1
            cur["sum"] += delta
            cur["max"] = max(cur["max"], delta)
        for val in out.values():
            val["mean"] = round4(val["sum"] / max(1, val["count"]))
            val["max"] = round4(val["max"])
            val["sum"] = round4(val["sum"])
        return out

    score = {
        "maxAbsDelta": round4(max(score_deltas, default=0.0)),
        "meanAbsDelta": round4(
            statistics.fmean(score_deltas) if score_deltas else 0.0
        ),
        "overToleranceCount": score_over,
        "tolerance": tolerances["score"],
        "deltasByMode": bucket_deltas(list(zip(records, score_deltas))),
    }
    return {
        "semantic": semantic,
        "semanticEvaluation": semantic_evaluation,
        "divergences": divergences,
        "parityNotes": PARITY_NOTES,
        "score": score,
        "confidence": {
            "maxAbsDelta": round4(max(confidence_deltas, default=0.0)),
            "meanAbsDelta": round4(
                statistics.fmean(confidence_deltas) if confidence_deltas else 0.0
            ),
        },
        "features": {
            "maxAbsDelta": round4(max(feature_deltas, default=0.0)),
            "meanAbsDelta": round4(
                statistics.fmean(feature_deltas) if feature_deltas else 0.0
            ),
        },
        "components": {
            "maxAbsDelta": round4(max(component_deltas, default=0.0)),
            "meanAbsDelta": round4(
                statistics.fmean(component_deltas) if component_deltas else 0.0
            ),
        },
        "geometry": geometry,
        "bands": bands,
        "repeatability": repeatability,
        "runtime": runtime,
        "status": {"ok": not failures, "failures": failures, "warnings": warnings},
    }


def write_report(output: Path, summary: dict, records: list[dict]) -> None:
    output.mkdir(parents=True, exist_ok=True)
    clean_records = []
    for record in records:
        clean = {k: v for k, v in record.items() if not k.startswith("_")}
        clean_records.append(clean)
    with (output / "records.jsonl").open("w", encoding="utf-8") as fh:
        for record in clean_records:
            fh.write(json.dumps(record, ensure_ascii=False, sort_keys=True) + "\n")
    (output / "summary.json").write_text(
        json.dumps(summary, ensure_ascii=False, indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
    )
    s = summary
    lines = [
        "# Rust/Python scoreboard detector parity report",
        "",
        f"- Tool: `{s['tool']}`",
        f"- Rust algorithm: `{s['algoVersion']}`; Python reference: `{s['referenceTool']}`",
        f"- Generated: {s['generatedAtUtc']}",
        f"- Local-only fixtures/reports: raw crops/frames/expected outputs stay under gitignored `eval/`; not committed.",
        f"- Binary: `{s['binary']}`",
        f"- Status: **{'PASS' if s['status']['ok'] else 'FAIL'}**",
        "",
        "## Selection",
        "",
        f"- Corpus: `{s['selection'].get('corpus')}`",
        f"- Modes: {', '.join(s['selection'].get('modes') or [])}",
        f"- Sessions filter: {s['selection'].get('sessions') or []}",
        f"- Frames filter: {s['selection'].get('frames') or []}",
        f"- Limit/offset: {s['selection'].get('limit')} / {s['selection'].get('offset')}",
        f"- Repeat runs per fixture: {s['selection'].get('repeat')}",
        "",
        "## Result totals",
        "",
        f"- Fixtures compared: {s['counts']['processed']} / {s['counts']['selected']} selected "
        f"(modes: {s['counts']['byMode']})",
        f"- Errors: {s['counts']['errors']}",
        f"- Semantic correctness is anchored to fixture labels + structured invariants; "
        f"Python output is a reference signal, not an oracle.",
        "",
        "## Semantic evaluation (labels + structured invariants)",
        "",
    ]
    rl = s["semanticEvaluation"]["labels"]["rust"]
    pl = s["semanticEvaluation"]["labels"]["pythonReference"]
    lines += [
        f"- Labeled fixtures: Rust TP={rl['tp']} FP={rl['fp']} TN={rl['tn']} FN={rl['fn']} "
        f"precision={rl['precision']} recall={rl['recall']} F1={rl['f1']} accuracy={rl['accuracy']}",
        f"- Python reference labels: TP={pl['tp']} FP={pl['fp']} TN={pl['tn']} FN={pl['fn']} "
        f"precision={pl['precision']} recall={pl['recall']} F1={pl['f1']} accuracy={pl['accuracy']}",
        f"- Structured invariants: {s['semanticEvaluation']['invariants']['checksRun']} checks, "
        f"{s['semanticEvaluation']['invariants']['failures']} failures across "
        f"{s['semanticEvaluation']['invariants']['fixturesWithFailures']} fixture(s)",
        f"- Calibration hints exact mismatches: "
        f"{s['semanticEvaluation']['calibrationHints']['exactMismatches']}; "
        f"overlay hint mismatches: {s['semanticEvaluation']['overlayHints']['exactMismatches']}; "
        f"page hint mismatches: {s['semanticEvaluation']['pageHints']['exactMismatches']}",
        "",
        "## Rust-vs-Python reference parity (signal)",
        "",
        "| Check | Mismatches |",
        "| --- | ---: |",
    ]
    for key, val in s["semantic"].items():
        lines.append(f"| `{key}` | {val} |")
    lines += [
        "",
        "## Divergence classification",
        "",
    ]
    if s["divergences"]["counts"]:
        for cat, count in s["divergences"]["counts"].items():
            lines.append(f"- `{cat}`: {count}")
    else:
        lines.append("- No Rust-vs-Python differences observed.")
    lines += [
        "",
        "## Scores and numeric features",
        "",
        f"- Presence score delta: max {s['score']['maxAbsDelta']} "
        f"(tolerance {s['score']['tolerance']}), mean {s['score']['meanAbsDelta']}; "
        f"over tolerance {s['score']['overToleranceCount']}",
        f"- Presence confidence delta: max {s['confidence']['maxAbsDelta']}, mean {s['confidence']['meanAbsDelta']}",
        f"- Feature max delta: max {s['features']['maxAbsDelta']}, mean {s['features']['meanAbsDelta']}",
        f"- Component max delta: max {s['components']['maxAbsDelta']}, mean {s['components']['meanAbsDelta']}",
        "",
        "## Geometry and band tolerances",
        "",
        f"- Panel box normalized max delta: {s['geometry']['panelNormMaxDelta']}",
        f"- Panel box px max integer delta: {s['geometry']['panelPxMaxIntDelta']}",
        f"- Main content band normalized/px max delta: "
        f"{s['geometry']['mainBandNormMaxDelta']} / {s['geometry']['mainBandPxMaxIntDelta']}",
        f"- Source panel box px max delta: {s['geometry']['panelSourceMaxIntDelta']}",
        f"- Full-frame panel box normalized max delta: {s['geometry']['panelFrameNormMaxDelta']}",
        f"- ROI crop box px max delta: {s['geometry']['roiCropBoxMaxIntDelta']}",
        f"- ROI calibration margins px max delta: {s['geometry']['roiMarginsMaxIntDelta']}",
        f"- ROI center offset max delta: {s['geometry']['roiCenterOffsetMaxDelta']}",
        f"- Geometry over tolerance: {s['geometry']['overToleranceCount']}",
        f"- Row/column band count mismatches: "
        f"{s['bands']['rowBandCountMismatches']} / {s['bands']['columnBandCountMismatches']} "
        f"(max count delta {s['bands']['rowBandCountDeltaMax']} / {s['bands']['columnBandCountDeltaMax']})",
        f"- Row peak count mismatches: {s['bands']['rowPeakCountMismatches']}",
        f"- Band field max delta: row {s['bands']['rowBandFieldMaxDelta']}, "
        f"column {s['bands']['columnBandFieldMaxDelta']} "
        f"(over tolerance {s['bands']['overFieldToleranceCount']})",
        "",
        "## Determinism and runtime",
        "",
        f"- Repeatability runs/fixture: {s['repeatability']['requestedRuns']}; "
        f"checked {s['repeatability']['fixturesChecked']} fixtures, "
        f"{s['repeatability']['comparisons']} comparisons, "
        f"digest mismatches: {s['repeatability']['digestMismatches']}",
        f"- Python reference ms: mean {s['runtime']['pythonMs']['mean']}, "
        f"median {s['runtime']['pythonMs']['median']}, p95 {s['runtime']['pythonMs']['p95']}",
        f"- Rust CLI wall ms (process incl. startup): mean {s['runtime']['rustCliMs']['mean']}, "
        f"median {s['runtime']['rustCliMs']['median']}, p95 {s['runtime']['rustCliMs']['p95']}",
        f"- Rust reported detect-only ms: mean {s['runtime']['rustReportedMs']['mean']}, "
        f"median {s['runtime']['rustReportedMs']['median']}, p95 {s['runtime']['rustReportedMs']['p95']}",
        "",
        "## Failures and warnings",
        "",
    ]
    if s["status"]["failures"]:
        lines += [f"- FAIL: {msg}" for msg in s["status"]["failures"]]
    else:
        lines.append("- No failures.")
    for msg in s["status"]["warnings"]:
        lines.append(f"- WARN: {msg}")
    lines += ["", "## Parity notes (fixes / known reference differences)", ""]
    for note in s.get("parityNotes") or []:
        lines.append(f"- {note}")
    lines.append("")
    (output / "REPORT.md").write_text("\n".join(lines) + "\n", encoding="utf-8")


def run_harness(
    fixtures: list[dict],
    bin_path: Path,
    repeat: int,
    threshold: float | None,
    tolerances: dict,
    selection: dict,
    output: Path | None,
    write_debug: bool,
) -> dict:
    records: list[dict] = []
    errors: list[dict] = []
    debug_files: list[str] = []
    selected = len(fixtures)
    for fixture in fixtures:
        try:
            record, _ = process_fixture(fixture, bin_path, repeat, threshold)
            records.append(record)
        except Exception as exc:  # noqa: BLE001
            errors.append({"id": fixture.get("id"), "error": str(exc)})
            continue
        if write_debug and output is not None:
            m = record["metrics"]
            needs_debug = any(m[k] for k in HARD_SEMANTIC_KEYS) or any(
                m[k] for k in EXTRA_SEMANTIC_KEYS
            ) or bool(record["structured"]["failures"])
            if (
                m["scoreDelta"] > tolerances["score"]
                or any(
                    m[k] > tolerances["geometry"]
                    for k in (
                        "panelNormMaxDelta",
                        "mainBandNormMaxDelta",
                        "panelFrameNormMaxDelta",
                        "roiCenterOffsetMaxDelta",
                    )
                )
                or any(
                    m[k] > tolerances["px"]
                    for k in (
                        "panelPxMaxIntDelta",
                        "mainBandPxMaxIntDelta",
                        "panelSourceMaxIntDelta",
                        "roiCropBoxMaxIntDelta",
                        "roiMarginsMaxIntDelta",
                    )
                )
                or m["rowBandFieldMaxDelta"] > tolerances["band_geometry"]
                or m["columnBandFieldMaxDelta"] > tolerances["band_geometry"]
                or m["rowBandCountMismatch"]
                or m["columnBandCountMismatch"]
            ):
                needs_debug = True
            if needs_debug:
                py_det, rs_det = record["_detections"]
                if "image" in fixture:
                    image = fixture["image"]
                else:
                    with Image.open(fixture["imagePath"]) as opened:
                        image = opened.convert("RGB")
                path = write_debug_overlay(
                    output / "debug", fixture, image, py_det, rs_det, record
                )
                debug_files.append(path)

    agg = aggregate(records, {f["id"]: f for f in fixtures}, tolerances)
    if errors:
        agg["status"]["ok"] = False
        agg["status"]["failures"].insert(0, f"{len(errors)} fixture(s) errored")
    summary = {
        "schemaVersion": SCHEMA_VERSION,
        "tool": TOOL_NAME,
        "algoVersion": ALGO_VERSION,
        "referenceTool": py_ref.TOOL_NAME,
        "generatedAtUtc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "binary": str(bin_path),
        "note": (
            "Local-only raw fixtures and derived reports; do not commit eval/ artifacts. "
            "Semantic correctness is evaluated from labels + structured invariants; "
            "Python output is a reference signal, not an oracle."
        ),
        "referenceEnvironment": {
            "python": platform.python_version(),
            "pillow": PILLOW_VERSION,
        },
        "selection": selection,
        "tolerances": tolerances,
        "counts": {
            "selected": selected,
            "processed": len(records),
            "errors": len(errors),
            "byMode": {
                mode: sum(1 for r in records if r["mode"] == mode)
                for mode in sorted({r["mode"] for r in records})
            },
        },
        **agg,
        "errors": errors,
        "debugOverlays": len(debug_files),
    }
    if output is not None:
        output.mkdir(parents=True, exist_ok=True)
        write_report(output, summary, records)
    return summary


def run_self_test(bin_path: Path, repeat: int) -> int:
    fixtures = build_synthetic_fixtures()
    tolerances = default_tolerances()
    summary = run_harness(
        fixtures,
        bin_path,
        repeat=repeat,
        threshold=None,
        tolerances=tolerances,
        selection={
            "corpus": "synthetic-self-test",
            "modes": ["roi", "fullframe"],
            "sessions": [],
            "frames": [],
            "limit": None,
            "offset": None,
            "repeat": repeat,
            "filters": "synthetic fixtures only; no raw assets",
        },
        output=None,
        write_debug=False,
    )
    print(
        f"self-test: processed={summary['counts']['processed']}/{summary['counts']['selected']} "
        f"errors={summary['counts']['errors']} "
        f"presenceMismatches={summary['semantic']['presenceMismatches']} "
        f"levelMismatches={summary['semantic']['presenceLevelMismatches']} "
        f"pageMismatches={summary['semantic']['pageMismatches']} "
        f"overlayMismatches={summary['semantic']['overlayKindMismatches']} "
        f"maxScoreDelta={summary['score']['maxAbsDelta']} "
        f"repeatMismatches={summary['repeatability']['digestMismatches']}"
    )
    if not summary["status"]["ok"]:
        for msg in summary["status"]["failures"]:
            print(f"  FAIL: {msg}", file=sys.stderr)
        return 1
    # Explicit self-test assertions (beyond generic status checks).
    required_zero = (
        "presenceMismatches",
        "presenceLevelMismatches",
        "pageMismatches",
        "overlayKindMismatches",
        "overlayLikelyMismatches",
        "inputKindMismatches",
        "calibrationHintMismatches",
    )
    for key in required_zero:
        if summary["semantic"][key] != 0:
            print(f"self-test failed: {key}={summary['semantic'][key]}", file=sys.stderr)
            return 1
    if summary["score"]["maxAbsDelta"] > tolerances["score"]:
        print("self-test failed: score delta over tolerance", file=sys.stderr)
        return 1
    if summary["repeatability"]["digestMismatches"] != 0:
        print("self-test failed: nondeterministic output", file=sys.stderr)
        return 1
    if summary["counts"]["processed"] != len(fixtures):
        print("self-test failed: fixture count mismatch", file=sys.stderr)
        return 1
    ev = summary["semanticEvaluation"]
    if ev["invariants"]["failures"] != 0:
        print(
            f"self-test failed: structured invariant failures {ev['invariants']['failureSamples']}",
            file=sys.stderr,
        )
        return 1
    rust_labels = ev["labels"]["rust"]
    if rust_labels["total"] == 0 or rust_labels["fp"] or rust_labels["fn"]:
        print(f"self-test failed: label evaluation {rust_labels}", file=sys.stderr)
        return 1
    if summary["divergences"]["failures"]:
        print(f"self-test failed: divergence failures {summary['divergences']['failures']}", file=sys.stderr)
        return 1
    # Spot-check that synthetic fixtures exercise both decisions and gray8.
    expected_presence = {
        "roi_game_background": False,
        "roi_scoreboard": True,
        "roi_scoreboard_origin": True,
        "roi_scoreboard_gray8": True,
        "roi_scoreboard_high_threshold": False,
        "roi_dark_overlay": False,
        "roi_buy_menu": False,
        "fullframe_scoreboard": True,
        "fullframe_game_background": False,
    }
    # Tiny inline check via fresh process? We already compare Python/Rust;
    # verify Python decisions as fixture sanity so self-test is meaningful.
    for fixture in fixtures:
        expected = expected_presence.get(fixture["id"])
        if expected is None:
            continue
        # Recompute only cheap reference decision on image fixtures.
        if "image" in fixture:
            _, _, _, ref_image = raw_and_reference_image(fixture["image"], fixture["format"])
            det = py_ref.detect_image(
                ref_image,
                input_kind=fixture["input_kind"],
                roi_origin=fixture["roiOrigin"],
                presence_threshold=fixture["threshold"],
            )
            got = bool((det.get("roiDetection") or {}).get("presence"))
            if got != expected:
                print(
                    f"self-test failed: fixture {fixture['id']} presence={got}, expected={expected}",
                    file=sys.stderr,
                )
                return 1
    print("self-test: OK")
    return 0


def default_tolerances() -> dict:
    return {
        "score": 0.005,
        "geometry": 0.01,
        "px": 4,
        "band_geometry": 0.05,
        "max_band_count_mismatches": None,
    }


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    ap = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    ap.add_argument("--corpus", type=Path, default=DEFAULT_CORPUS, help="local ignored corpus dir")
    ap.add_argument("--output", type=Path, default=DEFAULT_OUTPUT, help="output dir (ignored eval tree)")
    ap.add_argument("--bin", type=str, default=None, help="gegenschlag-vision binary path")
    ap.add_argument("--self-test", action="store_true", help="run synthetic self-test (no raw assets)")
    ap.add_argument("--mode", choices=["roi", "fullframe", "both"], default="roi")
    ap.add_argument("--session", action="append", default=[], help="session id/tail filter (repeatable/comma)")
    ap.add_argument("--frames", action="append", default=[], help="comma-separated frame IDs filter")
    ap.add_argument("--limit", type=int, default=None, help="limit fixtures after filters")
    ap.add_argument("--offset", type=int, default=0, help="offset fixtures after filters")
    ap.add_argument("--repeat", type=int, default=1, help="Rust invocations per fixture (repeatability)")
    ap.add_argument("--presence-threshold", type=float, default=None, help="override detector threshold")
    ap.add_argument("--format", choices=["rgb8", "gray8"], default="rgb8", help="raw buffer format sent to Rust")
    ap.add_argument("--write-debug", action="store_true", help="write mismatch/geometry overlays under <output>/debug")
    ap.add_argument("--score-tolerance", type=float, default=0.005)
    ap.add_argument("--geometry-tolerance", type=float, default=0.01)
    ap.add_argument("--px-tolerance", type=float, default=4.0)
    ap.add_argument("--band-geometry-tolerance", type=float, default=0.05)
    ap.add_argument("--max-band-count-mismatches", type=int, default=None)
    return ap.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    bin_path = resolve_bin(args.bin)
    if args.self_test:
        return run_self_test(bin_path, repeat=max(2, args.repeat))

    if args.repeat < 1:
        print("--repeat must be >= 1", file=sys.stderr)
        return 2
    if args.limit is not None and args.limit < 0:
        print("--limit must be >= 0", file=sys.stderr)
        return 2
    if args.offset < 0:
        print("--offset must be >= 0", file=sys.stderr)
        return 2

    sessions: list[str] = []
    for token in args.session:
        sessions.extend(part for part in token.split(",") if part.strip())
    frame_ids: set[int] = set()
    for token in args.frames:
        for part in token.split(","):
            part = part.strip()
            if part:
                try:
                    frame_ids.add(int(part))
                except ValueError:
                    print(f"invalid frame id: {part}", file=sys.stderr)
                    return 2

    modes = ["roi", "fullframe"] if args.mode == "both" else [args.mode]
    fixtures = build_corpus_fixtures(args.corpus, sessions, frame_ids, modes)
    fixtures.sort(key=lambda f: (str(f["sessionId"]), int(f["frameId"]), f["mode"]))
    if args.offset:
        fixtures = fixtures[args.offset :]
    if args.limit is not None:
        fixtures = fixtures[: args.limit]
    for fixture in fixtures:
        fixture["format"] = args.format
    tolerances = {
        "score": args.score_tolerance,
        "geometry": args.geometry_tolerance,
        "px": args.px_tolerance,
        "band_geometry": args.band_geometry_tolerance,
        "max_band_count_mismatches": args.max_band_count_mismatches,
    }
    try:
        corpus_display = str(args.corpus.resolve().relative_to(REPO_ROOT))
    except ValueError:
        corpus_display = str(args.corpus)
    selection = {
        "corpus": corpus_display,
        "modes": modes,
        "sessions": sessions,
        "frames": sorted(frame_ids),
        "limit": args.limit,
        "offset": args.offset,
        "repeat": args.repeat,
        "format": args.format,
        "presenceThresholdOverride": args.presence_threshold,
        "fixtures": "local-only raw fixtures/expected outputs; not committed",
    }
    summary = run_harness(
        fixtures,
        bin_path,
        repeat=args.repeat,
        threshold=args.presence_threshold,
        tolerances=tolerances,
        selection=selection,
        output=args.output,
        write_debug=args.write_debug,
    )
    print(
        f"parity: processed={summary['counts']['processed']}/{summary['counts']['selected']} "
        f"errors={summary['counts']['errors']} "
        f"presenceMismatches={summary['semantic']['presenceMismatches']} "
        f"levelMismatches={summary['semantic']['presenceLevelMismatches']} "
        f"pageMismatches={summary['semantic']['pageMismatches']} "
        f"overlayMismatches={summary['semantic']['overlayKindMismatches']} "
        f"maxScoreDelta={summary['score']['maxAbsDelta']} "
        f"meanScoreDelta={summary['score']['meanAbsDelta']} "
        f"rowBandCountDiffs={summary['bands']['rowBandCountMismatches']} "
        f"colBandCountDiffs={summary['bands']['columnBandCountMismatches']} "
        f"repeatMismatches={summary['repeatability']['digestMismatches']} "
        f"status={'PASS' if summary['status']['ok'] else 'FAIL'}"
    )
    for msg in summary["status"]["failures"]:
        print(f"  FAIL: {msg}", file=sys.stderr)
    for msg in summary["status"]["warnings"]:
        print(f"  WARN: {msg}", file=sys.stderr)
    if args.output is not None:
        try:
            out_display = args.output.resolve().relative_to(REPO_ROOT)
        except ValueError:
            out_display = args.output
        print(f"wrote {out_display}/summary.json, records.jsonl, REPORT.md")
    return 0 if summary["status"]["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
