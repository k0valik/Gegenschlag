#!/usr/bin/env python3
"""No-OCR scoreboard presence / layout detector for CS2 frames and ROIs.

Stage 3A of the vision pipeline.  Cheap, conservative pixel-only groundwork
for gating OCR and for coarse scoreboard localization.  Uses Pillow + Python
stdlib only: no OCR, no ML model, no network, no external binaries.

What it is:
  * A conservative presence gate: score + boolean + confidence for whether a
    centered CS2 scoreboard overlay panel is visible.  False negatives are
    expensive (OCR opportunity lost); false positives cost OCR time.
  * A coarse panel box inside a full frame or scoreboard ROI, with a
    viewport/ROI calibration hint comparing the observed panel geometry to the
    default normalized `layout.rs` scoreboard ROI.
  * A tentative layout/page hint (`main` vs `likely-secondary-or-unknown`)
    derived only from panel/table geometry.  There are NO secondary-tab labels
    in the Stage 0 corpus; the hint carries explicit uncertainty metadata
    instead of invented labels.
  * Cheap visual features and explanations: dark/low-chroma center fraction,
    center-vs-margin dominance, center edge/text density, rough row/column
    bands, bright glyph density, panel fill/shape.
  * An optional early "other overlay" hint (buy-menu-like left-edge dark grid
    or near-black frame) so downstream stages can avoid OCR even when an
    overlay exists.

What it is NOT:
  * Not an OCR token parser and not a replacement for
    `crates/engine/src/core/vision/scoreboard.rs`.  Header/column labels,
    player rows, sort changes, names/numbers and identity resolution remain
    token-based there.
  * Not calibrated for resolutions, HUD scales, aspect ratios, themes or
    secondary scoreboard tabs absent from the 2-session 1280x720 Stage 0
    corpus.  See REPORT.md emitted by the corpus run.

Examples (run from repo root):

    python3 crates/engine/scripts/vision/scoreboard_detector.py --self-test
    python3 crates/engine/scripts/vision/scoreboard_detector.py \
        --corpus eval/vision/corpus \
        --output eval/vision/scoreboard-detector \
        --write-debug --full-frame-check

    # Single image (ROI crop or full frame auto-detected):
    python3 crates/engine/scripts/vision/scoreboard_detector.py \
        --image frame.png --json
    python3 crates/engine/scripts/vision/scoreboard_detector.py \
        --image eval/vision/corpus/rois/scoreboard/<session>/frame-00000139.png \
        --input-kind roi --roi-origin 206,173 --json

Outputs (gitignored eval tree):
    eval/vision/scoreboard-detector/frames.jsonl
    eval/vision/scoreboard-detector/candidates.jsonl
    eval/vision/scoreboard-detector/summary.json
    eval/vision/scoreboard-detector/REPORT.md
    eval/vision/scoreboard-detector/debug/...          (with --write-debug)
"""
from __future__ import annotations

import argparse
import json
import math
import random
import statistics
import sys
import tempfile
import time
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw, ImageStat

REPO_ROOT = Path(__file__).resolve().parents[4]
DEFAULT_CORPUS = REPO_ROOT / "eval" / "vision" / "corpus"
DEFAULT_OUTPUT = REPO_ROOT / "eval" / "vision" / "scoreboard-detector"

SCHEMA_VERSION = 1
ALGO_VERSION = "scoreboard-detector-v1"
TOOL_NAME = "crates/engine/scripts/vision/scoreboard_detector.py"

# Default normalized scoreboard ROI from crates/engine/src/core/vision/layout.rs
# (profile `cs2-16x9-normalized-v1`, calibrated on 1366x768).
DEFAULT_ROI_PROFILE = "cs2-16x9-normalized-v1"
DEFAULT_ROI_NORMALIZED = {
    "x": 220.0 / 1366.0,
    "y": 185.0 / 768.0,
    "w": 930.0 / 1366.0,
    "h": 390.0 / 768.0,
}

# Analysis grid width used for dark/chroma masks and edge maps.  Height is
# derived preserving the input aspect ratio.  At 872x367 (Stage 0 ROI) this is
# 436x184, enough to keep row-band structure without expensive full-res loops.
ANALYSIS_WIDTH = 436
DEFAULT_PRESENCE_THRESHOLD = 0.50

# Pixel-level panel heuristic constants (Stage 0 1280x720 calibrated).
DARK_LUMA_MAX = 85.0
DARK_CHROMA_MAX = 40.0
EDGE_THRESHOLD = 24.0
CORE_BOX = (0.18, 0.06, 0.82, 0.94)   # x0,y0,x1,y1 normalized ROI
LEFT_MARGIN_BOX = (0.00, 0.06, 0.09, 0.94)
RIGHT_MARGIN_BOX = (0.91, 0.06, 1.00, 0.94)

# Panel/row detection thresholds inside the analysis grid.
PANEL_COLUMN_DARK_THRESHOLD = 0.42
PANEL_ROW_DARK_THRESHOLD = 0.32
ROW_SIGNAL_THRESHOLD = 0.05
COLUMN_SIGNAL_THRESHOLD = 0.04


def clamp(value: float, low: float, high: float) -> float:
    return low if value < low else high if value > high else value


def ramp(value: float, low: float, high: float) -> float:
    if high <= low:
        return 1.0 if value >= high else 0.0
    return clamp((value - low) / (high - low), 0.0, 1.0)


def round3(value: float) -> float:
    return round(float(value), 3)


def round4(value: float) -> float:
    return round(float(value), 4)


def normalized_rect_to_pixels(norm: dict, frame_w: int, frame_h: int) -> dict:
    """Mirror layout.rs NormalizedRect::to_pixels / corpus_catalog geometry."""
    fw, fh = float(frame_w), float(frame_h)
    x0 = math.floor(round(clamp(float(norm["x"]), 0.0, 1.0) * fw, 9))
    y0 = math.floor(round(clamp(float(norm["y"]), 0.0, 1.0) * fh, 9))
    x1 = math.ceil(round(clamp(float(norm["x"]) + float(norm["w"]), 0.0, 1.0) * fw, 9))
    y1 = math.ceil(round(clamp(float(norm["y"]) + float(norm["h"]), 0.0, 1.0) * fh, 9))
    x = max(0, min(x0, frame_w - 1))
    y = max(0, min(y0, frame_h - 1))
    right = max(x + 1, min(x1, frame_w))
    bottom = max(y + 1, min(y1, frame_h))
    return {"x": x, "y": y, "w": right - x, "h": bottom - y, "right": right, "bottom": bottom}


def infer_input_kind(image: Image.Image) -> str:
    """Best-effort auto distinction between full frame and scoreboard ROI."""
    w, h = image.size
    aspect = w / float(max(1, h))
    if w >= 900 and h >= 500 and abs(aspect - 16.0 / 9.0) <= 0.08:
        return "fullframe"
    return "roi"


def _mean_mask(mask: Image.Image, box: tuple[int, int, int, int]) -> float:
    x0 = max(0, int(box[0]))
    y0 = max(0, int(box[1]))
    x1 = min(mask.width, int(box[2]))
    y1 = min(mask.height, int(box[3]))
    if x1 <= x0 or y1 <= y0:
        return 0.0
    crop = mask.crop((x0, y0, x1, y1))
    return ImageStat.Stat(crop).mean[0] / 255.0


def _segments_from_profile(
    profile: list[float], threshold: float, min_len: int = 1
) -> list[tuple[int, int]]:
    """Contiguous runs where profile >= threshold (inclusive indices)."""
    segs: list[tuple[int, int]] = []
    start = None
    for i, value in enumerate(profile):
        active = value >= threshold
        if active and start is None:
            start = i
        elif not active and start is not None:
            if i - start >= min_len:
                segs.append((start, i - 1))
            start = None
    if start is not None and len(profile) - start >= min_len:
        segs.append((start, len(profile) - 1))
    return segs


def detect_roi_image(
    image: Image.Image,
    presence_threshold: float = DEFAULT_PRESENCE_THRESHOLD,
) -> dict:
    """Analyze a scoreboard ROI crop (or a crop produced from a full frame)."""
    roi = image.convert("RGB")
    roi_w, roi_h = roi.size
    W = ANALYSIS_WIDTH
    H = max(1, int(round(W * roi_h / float(max(1, roi_w)))))
    sm = roi.resize((W, H), Image.Resampling.BILINEAR)
    R, G, B = sm.split()
    luma = sm.convert("L")
    max_rgb = ImageChops.lighter(ImageChops.lighter(R, G), B)
    min_rgb = ImageChops.darker(ImageChops.darker(R, G), B)
    chroma = ImageChops.difference(max_rgb, min_rgb)

    dark = ImageChops.multiply(
        luma.point(lambda v: 255 if v < DARK_LUMA_MAX else 0),
        chroma.point(lambda v: 255 if v < DARK_CHROMA_MAX else 0),
    )

    # Edge map: shifted-difference max so there are no arbitrary filter kernels.
    gx = ImageChops.difference(luma.crop((0, 0, W - 1, H)), luma.crop((1, 0, W, H)))
    gy = ImageChops.difference(luma.crop((0, 0, W, H - 1)), luma.crop((0, 1, W, H)))
    gxp = Image.new("L", (W, H), 0)
    gyp = Image.new("L", (W, H), 0)
    gxp.paste(gx, (0, 0))
    gyp.paste(gy, (0, 0))
    edge_mag = ImageChops.add(gxp, gyp)
    edge = edge_mag.point(lambda v: 255 if v > EDGE_THRESHOLD else 0)
    bright = luma.point(lambda v: 255 if v > 125 else 0)

    def box_frac(x0: float, y0: float, x1: float, y1: float) -> tuple[int, int, int, int]:
        return (int(x0 * W), int(y0 * H), int(x1 * W), int(y1 * H))

    center_dark = _mean_mask(dark, box_frac(*CORE_BOX))
    left_dark = _mean_mask(dark, box_frac(*LEFT_MARGIN_BOX))
    right_dark = _mean_mask(dark, box_frac(*RIGHT_MARGIN_BOX))
    dominance = center_dark - max(left_dark, right_dark)
    center_edge = _mean_mask(edge, box_frac(*CORE_BOX))
    all_edge = _mean_mask(edge, (0, 0, W, H))
    all_dark = _mean_mask(dark, (0, 0, W, H))
    mean_luma = ImageStat.Stat(luma).mean[0]
    mean_chroma = ImageStat.Stat(chroma).mean[0]
    bright_core = _mean_mask(bright, box_frac(*CORE_BOX))

    # --- Coarse panel bounds from column/row dark profiles. -----------------
    y0c, y1c = int(0.05 * H), int(0.95 * H)
    col_img = dark.crop((0, y0c, W, max(y0c + 1, y1c))).resize(
        (W, 1), Image.Resampling.BOX
    )
    col_raw = [v / 255.0 for v in col_img.tobytes()]
    col_f = [
        sum(col_raw[max(0, x - 2) : min(W, x + 3)])
        / len(col_raw[max(0, x - 2) : min(W, x + 3)])
        for x in range(W)
    ]

    cx = W // 2
    if col_f[cx] < PANEL_COLUMN_DARK_THRESHOLD:
        candidates = [
            x for x in range(int(0.35 * W), int(0.65 * W))
            if col_f[x] >= PANEL_COLUMN_DARK_THRESHOLD
        ]
        cx = min(candidates, key=lambda x: abs(x - W / 2)) if candidates else None
    if cx is not None:
        x0 = cx
        x1 = cx
        while x0 > 0 and col_f[x0 - 1] >= PANEL_COLUMN_DARK_THRESHOLD:
            x0 -= 1
        while x1 < W - 1 and col_f[x1 + 1] >= PANEL_COLUMN_DARK_THRESHOLD:
            x1 += 1
    else:
        x0, x1 = int(0.10 * W), int(0.90 * W)

    px0, px1 = max(0, x0), min(W, x1 + 1)
    row_img = dark.crop((px0, 0, max(px0 + 1, px1), H)).resize(
        (1, H), Image.Resampling.BOX
    )
    row_dark_profile = [v / 255.0 for v in row_img.tobytes()]
    row_intervals = _segments_from_profile(
        row_dark_profile, PANEL_ROW_DARK_THRESHOLD, min_len=1
    )
    if row_intervals:
        cy = H // 2
        ry0, ry1 = max(
            row_intervals,
            key=lambda iv: (iv[0] <= cy <= iv[1], iv[1] - iv[0]),
        )
    else:
        ry0, ry1 = 0, H - 1

    panel_norm = {
        "x0": x0 / float(W),
        "y0": ry0 / float(H),
        "x1": (x1 + 1) / float(W),
        "y1": (ry1 + 1) / float(H),
    }
    panel_w = panel_norm["x1"] - panel_norm["x0"]
    panel_h = panel_norm["y1"] - panel_norm["y0"]
    panel_center_x = (panel_norm["x0"] + panel_norm["x1"]) / 2.0
    panel_dark = _mean_mask(
        dark,
        (
            int(panel_norm["x0"] * W),
            int(panel_norm["y0"] * H),
            max(1, int(panel_norm["x1"] * W)),
            max(1, int(panel_norm["y1"] * H)),
        ),
    )

    # --- Rough table row/column segmentation hints inside the panel. -------
    inner_x0 = max(int(panel_norm["x0"] * W), int(0.17 * W))
    inner_x1 = min(int(panel_norm["x1"] * W), int(0.83 * W))
    inner_y0 = max(int(panel_norm["y0"] * H), int(0.03 * H))
    inner_y1 = min(int(panel_norm["y1"] * H), int(0.97 * H))
    if inner_x1 <= inner_x0 + 2:
        inner_x0, inner_x1 = int(0.17 * W), int(0.83 * W)
    if inner_y1 <= inner_y0 + 2:
        inner_y0, inner_y1 = int(0.03 * H), int(0.97 * H)

    bright_c = bright.crop((inner_x0, inner_y0, inner_x1, inner_y1))
    edge_c = edge.crop((inner_x0, inner_y0, inner_x1, inner_y1))
    row_edge = list(edge_c.resize((1, inner_y1 - inner_y0), Image.Resampling.BOX).tobytes())
    row_bright = list(
        bright_c.resize((1, inner_y1 - inner_y0), Image.Resampling.BOX).tobytes()
    )
    raw_row_sig = [
        max(re / 255.0, (br / 255.0) * 1.5)
        for re, br in zip(row_edge, row_bright)
    ]
    row_sig = [
        sum(raw_row_sig[max(0, i - 1) : min(len(raw_row_sig), i + 2)])
        / len(raw_row_sig[max(0, i - 1) : min(len(raw_row_sig), i + 2)])
        for i in range(len(raw_row_sig))
    ]
    row_segments = _segments_from_profile(row_sig, ROW_SIGNAL_THRESHOLD, min_len=2)
    row_peaks = []
    for i in range(1, len(row_sig) - 1):
        if (
            row_sig[i] >= row_sig[i - 1]
            and row_sig[i] > row_sig[i + 1]
            and row_sig[i] > 0.06
        ):
            if not row_peaks or i - row_peaks[-1] >= 3:
                row_peaks.append(i)
            elif row_sig[i] > row_sig[row_peaks[-1]]:
                row_peaks[-1] = i
    row_active = (
        sum(1 for v in row_sig if v > ROW_SIGNAL_THRESHOLD) / max(1, len(row_sig))
    )

    col_edge = list(
        edge_c.resize((inner_x1 - inner_x0, 1), Image.Resampling.BOX).tobytes()
    )
    col_bright = list(
        bright_c.resize((inner_x1 - inner_x0, 1), Image.Resampling.BOX).tobytes()
    )
    raw_col_sig = [
        max(ce / 255.0, (cb / 255.0) * 1.5)
        for ce, cb in zip(col_edge, col_bright)
    ]
    col_sig = [
        sum(raw_col_sig[max(0, i - 1) : min(len(raw_col_sig), i + 2)])
        / len(raw_col_sig[max(0, i - 1) : min(len(raw_col_sig), i + 2)])
        for i in range(len(raw_col_sig))
    ]
    col_segments = _segments_from_profile(
        col_sig, COLUMN_SIGNAL_THRESHOLD, min_len=2
    )
    col_active = (
        sum(1 for v in col_sig if v > COLUMN_SIGNAL_THRESHOLD)
        / max(1, len(col_sig))
    )

    # Convert segmentation hints back to ROI-normalized coordinates (+ px).
    def row_band_record(seg: tuple[int, int]) -> dict:
        y0n = (inner_y0 + seg[0]) / float(H)
        y1n = (inner_y0 + seg[1] + 1) / float(H)
        return {
            "y0": round4(y0n),
            "y1": round4(y1n),
            "y0Px": int(round(y0n * roi_h)),
            "y1Px": int(round(y1n * roi_h)),
            "peak": round3(max(row_sig[seg[0] : seg[1] + 1])),
        }

    def col_band_record(seg: tuple[int, int]) -> dict:
        x0n = (inner_x0 + seg[0]) / float(W)
        x1n = (inner_x0 + seg[1] + 1) / float(W)
        return {
            "x0": round4(x0n),
            "x1": round4(x1n),
            "x0Px": int(round(x0n * roi_w)),
            "x1Px": int(round(x1n * roi_w)),
            "peak": round3(max(col_sig[seg[0] : seg[1] + 1])),
        }

    # --- Presence scoring (conservative, continuous, transparent). ----------
    c_center_dark = ramp(center_dark, 0.55, 0.90)
    c_dominance = ramp(dominance, 0.05, 0.42)
    c_edge = ramp(center_edge, 0.060, 0.150) * (1.0 - ramp(center_edge, 0.20, 0.28))
    c_width = ramp(panel_w, 0.40, 0.73) * (1.0 - ramp(panel_w, 0.94, 1.00))
    c_height = ramp(panel_h, 0.45, 0.85)
    c_centered = 1.0 - ramp(abs(panel_center_x - 0.5), 0.015, 0.090)
    c_fill = ramp(panel_dark, 0.55, 0.90)
    c_left = 1.0 - ramp(left_dark, 0.52, 0.90)
    c_right = 1.0 - ramp(right_dark, 0.62, 0.95)
    c_side = math.sqrt(max(0.0, c_left * c_right))
    c_row_table = ramp(row_active, 0.30, 0.68) * (1.0 - ramp(row_active, 0.80, 0.93))
    c_col_table = ramp(col_active, 0.25, 0.60) * (1.0 - ramp(col_active, 0.80, 0.92))
    c_table = 0.5 * (c_row_table + c_col_table)
    c_not_black = 1.0 - ramp(1.0 - mean_luma / 255.0, 0.90, 0.985)

    weighted = [
        (c_center_dark, 0.20),
        (c_dominance, 0.15),
        (c_edge, 0.15),
        (c_width, 0.10),
        (c_height, 0.08),
        (c_centered, 0.08),
        (c_fill, 0.08),
        (c_side, 0.06),
        (c_table, 0.08),
        (c_not_black, 0.02),
    ]
    geometric = 1.0
    for value, weight in weighted:
        if value <= 0.0:
            geometric = 0.0
            break
        geometric *= value ** weight
    bottleneck = min(
        c_center_dark,
        c_dominance,
        c_edge,
        c_width,
        c_height,
        c_centered,
        c_fill,
        c_side,
        c_table,
        c_not_black,
    )
    score = round3(
        clamp(
            0.60 * geometric + 0.40 * math.sqrt(max(0.0, geometric * bottleneck)),
            0.0,
            1.0,
        )
    )

    presence = score >= presence_threshold
    if presence:
        confidence = round3(
            clamp(
                0.55
                + 0.45
                * (score - presence_threshold)
                / max(1e-6, 1.0 - presence_threshold),
                0.0,
                1.0,
            )
        )
        level = "high" if score >= 0.75 else "medium"
    else:
        confidence = round3(
            clamp(1.0 - score / max(1e-6, presence_threshold), 0.0, 1.0)
        )
        level = "low"
        if score >= presence_threshold * 0.75:
            level = "borderline"

    # --- Other overlay early hint (independent from scoreboard presence). ---
    touches_left = panel_norm["x0"] < 0.06
    buy_menu_like = bool(
        (not presence)
        and touches_left
        and left_dark >= 0.85
        and center_dark >= 0.80
        and center_edge >= 0.06
        and all_dark >= 0.65
        and panel_h >= 0.85
        and panel_norm["y0"] <= 0.05
    )
    dark_overlay_like = bool(
        (not presence)
        and (mean_luma < 18.0 or (all_dark >= 0.92 and center_edge < 0.04))
    )
    if buy_menu_like:
        other_kind = "buy-menu-like"
        other_conf = round3(
            clamp(0.5 + 0.5 * ramp(left_dark, 0.85, 0.97), 0.0, 1.0)
        )
    elif dark_overlay_like:
        other_kind = "dark-or-black-overlay"
        other_conf = round3(
            clamp(
                max(1.0 - mean_luma / 25.0, ramp(all_dark, 0.88, 0.97)),
                0.0,
                1.0,
            )
        )
    elif (not presence) and mean_luma > 130 and center_edge > 0.20:
        other_kind = "bright-gamescene"
        other_conf = 0.3
    else:
        other_kind = "none"
        other_conf = 0.0

    # --- Tentative active tab/page hint. ------------------------------------
    table_like_main = bool(
        presence
        and 8 <= len(row_peaks) <= 22
        and 2 <= len(row_segments) <= 14
        and 0.45 <= row_active <= 0.80
        and 0.35 <= col_active <= 0.80
        and 0.60 <= panel_w <= 0.95
    )
    if presence:
        page = "main" if table_like_main else "likely-secondary-or-unknown"
        tab_conf = round3(confidence * (0.80 if table_like_main else 0.35))
        tab_note = (
            "Panel matches main scoreboard table geometry (multi-row/multi-column); "
            "layout-only hint, no secondary-tab labels exist in Stage 0 corpus."
            if table_like_main
            else "Panel present but table geometry is atypical; could be a secondary tab "
            "or unusual HUD layout. Layout-only guess, not verified by labels."
        )
    else:
        page = "unknown"
        tab_conf = 0.0
        tab_note = (
            "No scoreboard panel detected; other overlay hint: " + other_kind
            if other_kind != "none"
            else "No scoreboard panel detected."
        )

    explanation = [
        f"center dark/low-chroma fraction {center_dark:.2f}",
        f"center dominance {dominance:+.2f} (left {left_dark:.2f}, right {right_dark:.2f})",
        f"center edge/text density {center_edge:.3f}",
        f"panel box x[{panel_norm['x0']:.2f},{panel_norm['x1']:.2f}] "
        f"y[{panel_norm['y0']:.2f},{panel_norm['y1']:.2f}] "
        f"(w {panel_w:.2f}, h {panel_h:.2f}, cx {panel_center_x:.2f}, fill {panel_dark:.2f})",
        f"table hints: row peaks {len(row_peaks)}, row bands {len(row_segments)}, "
        f"row active {row_active:.2f}, col active {col_active:.2f}",
        f"score {score:.2f} {'>=' if presence else '<'} threshold {presence_threshold:.2f}",
    ]

    main_content_y0 = (
        (inner_y0 + row_segments[0][0]) / float(H) if row_segments else panel_norm["y0"]
    )
    main_content_y1 = (
        (inner_y0 + row_segments[-1][1] + 1) / float(H)
        if row_segments
        else panel_norm["y1"]
    )

    return {
        "roiSize": {"w": roi_w, "h": roi_h},
        "presence": presence,
        "presenceScore": score,
        "presenceThreshold": presence_threshold,
        "presenceConfidence": confidence,
        "presenceLevel": level,
        "panelBox": {
            "normalized": {k: round4(v) for k, v in panel_norm.items()},
            "px": {
                "x": int(round(panel_norm["x0"] * roi_w)),
                "y": int(round(panel_norm["y0"] * roi_h)),
                "w": max(1, int(round(panel_w * roi_w))),
                "h": max(1, int(round(panel_h * roi_h))),
            },
        },
        "mainContentBand": {
            "y0": round4(main_content_y0),
            "y1": round4(main_content_y1),
            "y0Px": int(round(main_content_y0 * roi_h)),
            "y1Px": int(round(main_content_y1 * roi_h)),
        },
        "rowBands": [row_band_record(s) for s in row_segments],
        "columnBands": [col_band_record(s) for s in col_segments],
        "rowPeakCount": len(row_peaks),
        "rowBandCount": len(row_segments),
        "columnBandCount": len(col_segments),
        "features": {
            "centerDarkLowChromaRatio": round4(center_dark),
            "allDarkLowChromaRatio": round4(all_dark),
            "leftMarginDarkRatio": round4(left_dark),
            "rightMarginDarkRatio": round4(right_dark),
            "centerDominance": round4(dominance),
            "centerEdgeDensity": round4(center_edge),
            "allEdgeDensity": round4(all_edge),
            "brightCenterRatio": round4(bright_core),
            "meanLuminance": round3(mean_luma),
            "meanChroma": round3(mean_chroma),
            "panelWidthRatio": round4(panel_w),
            "panelHeightRatio": round4(panel_h),
            "panelCenterX": round4(panel_center_x),
            "panelDarkFill": round4(panel_dark),
            "rowActiveFraction": round4(row_active),
            "columnActiveFraction": round4(col_active),
            "rowPeakCount": len(row_peaks),
            "rowBandCount": len(row_segments),
            "columnBandCount": len(col_segments),
        },
        "components": {
            "centerDark": round3(c_center_dark),
            "dominance": round3(c_dominance),
            "edgeDetail": round3(c_edge),
            "panelWidth": round3(c_width),
            "panelHeight": round3(c_height),
            "centered": round3(c_centered),
            "panelFill": round3(c_fill),
            "leftClear": round3(c_left),
            "rightClear": round3(c_right),
            "side": round3(c_side),
            "rowTable": round3(c_row_table),
            "columnTable": round3(c_col_table),
            "table": round3(c_table),
            "notBlack": round3(c_not_black),
            "geometric": round3(geometric),
            "bottleneck": round3(bottleneck),
        },
        "activeTabHint": {
            "page": page,
            "confidence": tab_conf,
            "basis": "pixel-panel/table-layout-only",
            "labelCoverage": "no_secondary_tab_labels_in_corpus",
            "note": tab_note,
        },
        "otherOverlayHint": {
            "likely": bool(buy_menu_like or dark_overlay_like),
            "kind": other_kind,
            "confidence": other_conf,
        },
        "explanation": explanation,
    }


def _map_roi_result_to_source(
    det: dict,
    roi_origin: tuple[int, int],
    roi_box_px: dict | None = None,
    frame_size: tuple[int, int] | None = None,
) -> dict:
    """Add source-frame panel box + default-ROI calibration metadata."""
    ox, oy = roi_origin
    panel_local_px = det["panelBox"]["px"]
    panel_src_px = {
        "x": ox + panel_local_px["x"],
        "y": oy + panel_local_px["y"],
        "w": panel_local_px["w"],
        "h": panel_local_px["h"],
    }
    out = {
        "panelBoxSourcePx": panel_src_px,
    }
    if frame_size and roi_box_px:
        fw, fh = frame_size
        norm = {
            "x": panel_src_px["x"] / float(fw),
            "y": panel_src_px["y"] / float(fh),
            "w": panel_src_px["w"] / float(fw),
            "h": panel_src_px["h"] / float(fh),
        }
        out["panelBoxFrameNormalized"] = {k: round4(v) for k, v in norm.items()}
        if det["presence"]:
            margins = {
                "left": panel_src_px["x"] - roi_box_px["x"],
                "top": panel_src_px["y"] - roi_box_px["y"],
                "right": (roi_box_px["x"] + roi_box_px["w"])
                - (panel_src_px["x"] + panel_src_px["w"]),
                "bottom": (roi_box_px["y"] + roi_box_px["h"])
                - (panel_src_px["y"] + panel_src_px["h"]),
            }
            if margins["left"] >= 2 and margins["right"] >= 2:
                if margins["top"] >= 2 and margins["bottom"] >= 2:
                    hint = "panel_inside_default_roi_with_margin"
                else:
                    hint = "panel_centered_with_vertical_fill"
            else:
                hint = "panel_touches_roi_left_or_right_edge"
        else:
            margins = None
            hint = "unavailable_no_panel"
        out["roiCalibration"] = {
            "defaultProfile": DEFAULT_ROI_PROFILE,
            "defaultRoiNormalized": {
                k: round4(v) for k, v in DEFAULT_ROI_NORMALIZED.items()
            },
            "roiBoxPx": roi_box_px,
            "defaultRoiMarginsPx": margins,
            "panelCenterOffsetFromRoiCenterNorm": {
                "x": round4(
                    (norm["x"] + norm["w"] / 2.0)
                    - (roi_box_px["x"] / float(fw) + roi_box_px["w"] / float(fw) / 2.0)
                ),
                "y": round4(
                    (norm["y"] + norm["h"] / 2.0)
                    - (roi_box_px["y"] / float(fh) + roi_box_px["h"] / float(fh) / 2.0)
                ),
            },
            "hint": hint,
        }
    else:
        # Standalone ROI input: still expose a local ROI calibration hint.
        margins_norm = {
            "left": round4(det["panelBox"]["normalized"]["x0"]),
            "right": round4(1.0 - det["panelBox"]["normalized"]["x1"]),
            "top": round4(det["panelBox"]["normalized"]["y0"]),
            "bottom": round4(1.0 - det["panelBox"]["normalized"]["y1"]),
        }
        if not det["presence"]:
            local_hint = "unavailable_no_panel"
        elif margins_norm["left"] >= 0.02 and margins_norm["right"] >= 0.02:
            local_hint = "panel_centered_horizontally_in_roi"
        else:
            local_hint = "panel_touches_roi_left_or_right_edge"
        out["roiCalibration"] = {
            "defaultProfile": DEFAULT_ROI_PROFILE,
            "inputRoiNormalized": {"x": 0.0, "y": 0.0, "w": 1.0, "h": 1.0},
            "panelMarginsInRoiNormalized": margins_norm,
            "panelCenterOffsetFromRoiCenterNorm": {
                "x": round4(
                    det["panelBox"]["normalized"]["x0"]
                    + det["panelBox"]["normalized"]["x1"]
                    - 1.0
                )
                / 2.0,
                "y": round4(
                    det["panelBox"]["normalized"]["y0"]
                    + det["panelBox"]["normalized"]["y1"]
                    - 1.0
                )
                / 2.0,
            },
            "hint": local_hint,
        }
    return out


def detect_full_frame(
    image: Image.Image,
    presence_threshold: float = DEFAULT_PRESENCE_THRESHOLD,
    roi_normalized: dict | None = None,
) -> dict:
    """Crop the default normalized scoreboard ROI from a full frame and detect."""
    frame = image.convert("RGB")
    fw, fh = frame.size
    norm = roi_normalized or DEFAULT_ROI_NORMALIZED
    roi_box = normalized_rect_to_pixels(norm, fw, fh)
    crop = frame.crop((roi_box["x"], roi_box["y"], roi_box["right"], roi_box["bottom"]))
    det = detect_roi_image(crop, presence_threshold=presence_threshold)
    mapped = _map_roi_result_to_source(
        det,
        (roi_box["x"], roi_box["y"]),
        roi_box_px=roi_box,
        frame_size=(fw, fh),
    )
    return {
        "inputKind": "fullframe",
        "frameSize": {"w": fw, "h": fh},
        "roiCropBoxPx": roi_box,
        "roiDetection": det,
        **mapped,
    }


def detect_image(
    image: Image.Image,
    input_kind: str = "auto",
    roi_origin: tuple[int, int] = (0, 0),
    presence_threshold: float = DEFAULT_PRESENCE_THRESHOLD,
) -> dict:
    kind = infer_input_kind(image) if input_kind == "auto" else input_kind
    if kind == "fullframe":
        return detect_full_frame(image, presence_threshold=presence_threshold)
    det = detect_roi_image(image, presence_threshold=presence_threshold)
    mapped = _map_roi_result_to_source(det, roi_origin)
    return {
        "inputKind": "roi",
        "roiOrigin": {"x": roi_origin[0], "y": roi_origin[1]},
        "roiDetection": det,
        **mapped,
    }


# ---------------------------------------------------------------------------
# Corpus evaluation


def load_jsonl(path: Path) -> list[dict]:
    rows = []
    with path.open("r", encoding="utf-8") as fh:
        for line in fh:
            line = line.strip()
            if line:
                rows.append(json.loads(line))
    return rows


def write_jsonl(path: Path, rows: list[dict]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8") as fh:
        for row in rows:
            fh.write(json.dumps(row, ensure_ascii=False, sort_keys=False) + "\n")


def resolve_corpus_crop(corpus_dir: Path, frame: dict) -> Path:
    rel = ((frame.get("roiCrops") or {}).get("scoreboard"))
    if rel:
        p = corpus_dir / rel
        if p.exists():
            return p
    return (
        corpus_dir
        / "rois"
        / "scoreboard"
        / frame["sessionId"]
        / f"frame-{int(frame['frameId']):08d}.png"
    )


def resolve_source_frame(corpus_dir: Path, frame: dict) -> Path | None:
    rel = frame.get("path") or frame.get("sourcePath")
    if not rel:
        return None
    p = Path(rel)
    if not p.is_absolute():
        p = REPO_ROOT / p
    return p if p.exists() else None


def process_corpus(
    corpus_dir: Path,
    output_dir: Path,
    presence_threshold: float,
    write_debug: bool,
    full_frame_check: bool,
    debug_frames: set[tuple[str, int]] | None,
) -> dict:
    frames = load_jsonl(corpus_dir / "frames.jsonl")
    labels_path = corpus_dir / "scoreboard_labels.jsonl"
    labels = load_jsonl(labels_path) if labels_path.exists() else []
    label_by_key = {(x["sessionId"], x["frameId"]): x for x in labels}

    started_all = time.perf_counter()
    records = []
    debug_items = []
    timings = []
    full_timings = []
    debug_dir = output_dir / "debug"

    for frame in frames:
        sid = frame["sessionId"]
        fid = int(frame["frameId"])
        key = (sid, fid)
        crop_path = resolve_corpus_crop(corpus_dir, frame)
        roi_box = (frame.get("roiBoxes") or {}).get("scoreboard") or {}
        frame_w = int(frame.get("width") or 1280)
        frame_h = int(frame.get("height") or 720)
        if not roi_box:
            roi_box = normalized_rect_to_pixels(DEFAULT_ROI_NORMALIZED, frame_w, frame_h)
        ox, oy = int(roi_box.get("x", 0)), int(roi_box.get("y", 0))

        t0 = time.perf_counter()
        with Image.open(crop_path) as im:
            roi_image = im.convert("RGB")
            roi_size = roi_image.size
            det = detect_roi_image(roi_image, presence_threshold=presence_threshold)
        dt_ms = (time.perf_counter() - t0) * 1000.0
        timings.append(dt_ms)
        mapped = _map_roi_result_to_source(
            det,
            (ox, oy),
            roi_box_px=roi_box,
            frame_size=(frame_w, frame_h),
        )

        rec = {
            "schemaVersion": SCHEMA_VERSION,
            "algoVersion": ALGO_VERSION,
            "tool": TOOL_NAME,
            "sessionId": sid,
            "frameId": fid,
            "sessionFrameIndex": frame.get("sessionFrameIndex"),
            "round": frame.get("round"),
            "roundPhase": frame.get("roundPhase"),
            "map": frame.get("map"),
            "frameSize": {"w": frame_w, "h": frame_h},
            "roiCropPath": str(crop_path.relative_to(REPO_ROOT))
            if crop_path.is_relative_to(REPO_ROOT)
            else str(crop_path),
            "roiOrigin": {"x": ox, "y": oy},
            "roiSize": {"w": roi_size[0], "h": roi_size[1]},
            "seedLabel": (label_by_key.get(key) or {}).get("label"),
            "seedLabelConfidence": (label_by_key.get(key) or {}).get("confidence"),
            "seedHeuristicCandidate": (label_by_key.get(key) or {}).get("heuristicCandidate"),
            "seedHeuristicScore": (label_by_key.get(key) or {}).get("heuristicScore"),
            "roi": det,
            **mapped,
            "runtimeMs": round(dt_ms, 2),
        }

        if full_frame_check:
            source_path = resolve_source_frame(corpus_dir, frame)
            if source_path is not None:
                t1 = time.perf_counter()
                with Image.open(source_path) as im:
                    full_image = im.convert("RGB")
                    full = detect_full_frame(
                        full_image, presence_threshold=presence_threshold
                    )
                fdt_ms = (time.perf_counter() - t1) * 1000.0
                full_timings.append(fdt_ms)
                det_full = full["roiDetection"]
                rec["fullFrame"] = {
                    "inputKind": "fullframe",
                    "frameSize": full["frameSize"],
                    "roiCropBoxPx": full["roiCropBoxPx"],
                    "presence": det_full["presence"],
                    "presenceScore": det_full["presenceScore"],
                    "presenceConfidence": det_full["presenceConfidence"],
                    "presenceLevel": det_full["presenceLevel"],
                    "panelBoxSourcePx": full["panelBoxSourcePx"],
                    "panelBoxFrameNormalized": full.get("panelBoxFrameNormalized"),
                    "roiCalibration": full.get("roiCalibration"),
                    "activeTabHint": det_full["activeTabHint"],
                    "otherOverlayHint": det_full["otherOverlayHint"],
                    "features": det_full["features"],
                    "runtimeMs": round(fdt_ms, 2),
                }
                rec["fullFrameParity"] = bool(
                    det_full["presence"] == det["presence"]
                    and abs(det_full["presenceScore"] - det["presenceScore"]) <= 0.15
                )
        records.append(rec)

        lab = label_by_key.get(key)
        want_debug = bool(write_debug) and (
            (
                debug_frames is None
                and (
                    det["presence"]
                    or (lab and lab.get("heuristicCandidate"))
                    or det["otherOverlayHint"]["likely"]
                )
            )
            or (debug_frames is not None and key in debug_frames)
        )
        if want_debug:
            debug_items.append((key, rec, crop_path))

    total_runtime_ms = (time.perf_counter() - started_all) * 1000.0
    candidates = [r for r in records if r["roi"]["presence"]]

    write_jsonl(output_dir / "frames.jsonl", records)
    candidate_rows = []
    for r in candidates:
        candidate_rows.append(
            {
                "sessionId": r["sessionId"],
                "frameId": r["frameId"],
                "presenceScore": r["roi"]["presenceScore"],
                "presenceConfidence": r["roi"]["presenceConfidence"],
                "panelBoxSourcePx": r["panelBoxSourcePx"],
                "panelBoxFrameNormalized": r.get("panelBoxFrameNormalized"),
                "mainContentBand": r["roi"]["mainContentBand"],
                "rowBands": r["roi"]["rowBands"],
                "columnBands": r["roi"]["columnBands"],
                "activeTabHint": r["roi"]["activeTabHint"],
                "otherOverlayHint": r["roi"]["otherOverlayHint"],
                "features": r["roi"]["features"],
                "explanation": r["roi"]["explanation"],
            }
        )
    write_jsonl(output_dir / "candidates.jsonl", candidate_rows)

    summary = evaluate_records(
        records,
        labels,
        presence_threshold=presence_threshold,
        total_runtime_ms=total_runtime_ms,
        timings=timings,
        full_timings=full_timings,
    )
    summary["corpus"] = {
        "path": str(corpus_dir.relative_to(REPO_ROOT))
        if corpus_dir.is_relative_to(REPO_ROOT)
        else str(corpus_dir),
        "framesFile": "frames.jsonl",
        "labelsFile": "scoreboard_labels.jsonl",
        "framesProcessed": len(records),
        "sessions": sorted({r["sessionId"] for r in records}),
        "frameSizeSeen": sorted(
            {f"{r['frameSize']['w']}x{r['frameSize']['h']}" for r in records}
        ),
        "roiSizeSeen": sorted(
            {f"{r['roiSize']['w']}x{r['roiSize']['h']}" for r in records}
        ),
        "mapsSeen": sorted({str(r.get("map")) for r in records}),
        "roundPhasesSeen": sorted({str(r.get("roundPhase")) for r in records}),
    }
    summary["fullFrameCheck"] = summarize_full_frame(records, labels)
    summary["debugWritten"] = len(debug_items)

    output_dir.mkdir(parents=True, exist_ok=True)
    with (output_dir / "summary.json").open("w", encoding="utf-8") as fh:
        json.dump(summary, fh, indent=2, ensure_ascii=False, sort_keys=False)
        fh.write("\n")

    write_report(summary, output_dir / "REPORT.md")

    if write_debug and debug_items:
        write_debug_outputs(records, debug_items, debug_dir, presence_threshold)

    return {"records": records, "candidates": candidates, "summary": summary}


def evaluate_records(
    records: list[dict],
    labels: list[dict],
    presence_threshold: float,
    total_runtime_ms: float,
    timings: list[float],
    full_timings: list[float],
) -> dict:
    by_key = {(r["sessionId"], r["frameId"]): r for r in records}
    tp = fp = tn = fn = 0
    h_tp = h_fp = h_tn = h_fn = 0
    failures = {"falsePositives": [], "falseNegatives": [], "stage0Rejected": []}
    scored = []
    for lab in labels:
        key = (lab["sessionId"], lab["frameId"])
        rec = by_key.get(key)
        if rec is None:
            continue
        det = rec["roi"]
        pred = bool(det["presence"])
        gold = lab.get("label") == "positive"
        conf = lab.get("confidence")
        row = {
            "sessionId": key[0],
            "frameId": key[1],
            "label": lab.get("label"),
            "confidence": conf,
            "predicted": pred,
            "score": det["presenceScore"],
            "level": det["presenceLevel"],
            "pageHint": det["activeTabHint"]["page"],
            "otherOverlayKind": det["otherOverlayHint"]["kind"],
        }
        scored.append(row)
        if gold and pred:
            tp += 1
            if conf == "high":
                h_tp += 1
        elif pred and not gold:
            fp += 1
            if conf == "high":
                h_fp += 1
            failures["falsePositives"].append(
                {
                    **row,
                    "explanation": det["explanation"],
                    "features": det["features"],
                    "components": det["components"],
                    "notes": lab.get("notes"),
                }
            )
        elif not pred and not gold:
            tn += 1
            if conf == "high":
                h_tn += 1
        else:
            fn += 1
            if conf == "high":
                h_fn += 1
            failures["falseNegatives"].append(
                {
                    **row,
                    "explanation": det["explanation"],
                    "features": det["features"],
                    "components": det["components"],
                    "notes": lab.get("notes"),
                }
            )
        if lab.get("heuristicCandidate") and not pred:
            failures["stage0Rejected"].append(
                {
                    "sessionId": key[0],
                    "frameId": key[1],
                    "label": lab.get("label"),
                    "seedHeuristicScore": lab.get("heuristicScore"),
                    "predScore": det["presenceScore"],
                    "otherOverlayKind": det["otherOverlayHint"]["kind"],
                    "explanation": det["explanation"],
                }
            )

    precision = tp / (tp + fp) if (tp + fp) else 0.0
    recall = tp / (tp + fn) if (tp + fn) else 0.0
    f1 = 2 * precision * recall / (precision + recall) if (precision + recall) else 0.0

    s0_tp = s0_fp = s0_tn = s0_fn = 0
    for lab in labels:
        gold = lab.get("label") == "positive"
        pred0 = bool(lab.get("heuristicCandidate"))
        if gold and pred0:
            s0_tp += 1
        elif pred0 and not gold:
            s0_fp += 1
        elif not pred0 and not gold:
            s0_tn += 1
        else:
            s0_fn += 1
    s0_p = s0_tp / (s0_tp + s0_fp) if (s0_tp + s0_fp) else 0.0
    s0_r = s0_tp / (s0_tp + s0_fn) if (s0_tp + s0_fn) else 0.0
    s0_f1 = 2 * s0_p * s0_r / (s0_p + s0_r) if (s0_p + s0_r) else 0.0

    positive_scores = sorted(r["score"] for r in scored if r["label"] == "positive")
    negative_scores = sorted(r["score"] for r in scored if r["label"] != "positive")

    def quantiles(vals: list[float]) -> dict:
        if not vals:
            return {}
        n = len(vals)

        def q(p: float) -> float:
            idx = min(n - 1, max(0, int(round(p * (n - 1)))))
            return round3(vals[idx])

        return {
            "min": round3(vals[0]),
            "p05": q(0.05),
            "p25": q(0.25),
            "median": round3(statistics.median(vals)),
            "p75": q(0.75),
            "p95": q(0.95),
            "max": round3(vals[-1]),
        }

    sweep = []
    for thr in (0.25, 0.40, 0.50, 0.60, 0.75, 0.90):
        stp = sfp = stn = sfn = 0
        for r in scored:
            pred = r["score"] >= thr
            gold = r["label"] == "positive"
            if gold and pred:
                stp += 1
            elif pred and not gold:
                sfp += 1
            elif not pred and not gold:
                stn += 1
            else:
                sfn += 1
        sp = stp / (stp + sfp) if (stp + sfp) else 0.0
        sr = stp / (stp + sfn) if (stp + sfn) else 0.0
        sweep.append(
            {
                "threshold": thr,
                "tp": stp,
                "fp": sfp,
                "tn": stn,
                "fn": sfn,
                "precision": round3(sp),
                "recall": round3(sr),
                "f1": round3(2 * sp * sr / (sp + sr)) if (sp + sr) else 0.0,
                "candidates": stp + sfp,
            }
        )

    by_session = {}
    for r in records:
        s = by_session.setdefault(
            r["sessionId"],
            {
                "frames": 0,
                "candidates": 0,
                "positives": 0,
                "positiveCandidates": 0,
                "otherOverlayFlagged": 0,
            },
        )
        s["frames"] += 1
        if r["roi"]["presence"]:
            s["candidates"] += 1
        s["positives"] += 1 if r.get("seedLabel") == "positive" else 0
        if r["roi"]["presence"] and r.get("seedLabel") == "positive":
            s["positiveCandidates"] += 1
        if r["roi"]["otherOverlayHint"]["likely"]:
            s["otherOverlayFlagged"] += 1

    near_threshold = sorted(
        [
            {
                "sessionId": r["sessionId"],
                "frameId": r["frameId"],
                "label": r["label"],
                "score": r["score"],
                "predicted": r["predicted"],
            }
            for r in scored
            if abs(r["score"] - presence_threshold) <= 0.15
        ],
        key=lambda x: -x["score"],
    )
    top_non_candidates = [
        {
            "sessionId": r["sessionId"],
            "frameId": r["frameId"],
            "label": r.get("seedLabel"),
            "score": r["roi"]["presenceScore"],
            "explanation": r["roi"]["explanation"],
            "features": r["roi"]["features"],
        }
        for r in sorted(
            [x for x in records if not x["roi"]["presence"]],
            key=lambda x: -x["roi"]["presenceScore"],
        )[:15]
    ]

    panel_stats = {}
    cands = [r for r in records if r["roi"]["presence"]]
    if cands:
        widths = [r["roi"]["features"]["panelWidthRatio"] for r in cands]
        heights = [r["roi"]["features"]["panelHeightRatio"] for r in cands]
        cx = [r["roi"]["features"]["panelCenterX"] for r in cands]
        panel_stats = {
            "count": len(cands),
            "panelWidthRatio": quantiles(sorted(widths)),
            "panelHeightRatio": quantiles(sorted(heights)),
            "panelCenterX": quantiles(sorted(cx)),
            "rowBandCounts": sorted({r["roi"]["rowBandCount"] for r in cands}),
            "rowPeakCountRange": [
                min(r["roi"]["rowPeakCount"] for r in cands),
                max(r["roi"]["rowPeakCount"] for r in cands),
            ],
            "pageHints": {
                p: sum(1 for r in cands if r["roi"]["activeTabHint"]["page"] == p)
                for p in sorted({r["roi"]["activeTabHint"]["page"] for r in cands})
            },
        }

    other_flag_counts = {}
    other_examples = []
    for r in records:
        h = r["roi"]["otherOverlayHint"]
        other_flag_counts[h["kind"]] = other_flag_counts.get(h["kind"], 0) + 1
        if h["likely"]:
            other_examples.append(
                {
                    "sessionId": r["sessionId"],
                    "frameId": r["frameId"],
                    "kind": h["kind"],
                    "confidence": h["confidence"],
                    "score": r["roi"]["presenceScore"],
                }
            )

    timings_sorted = sorted(timings)
    timing_summary = {
        "detectionTotalMs": round(total_runtime_ms, 1),
        "perImageMs": {
            "mean": round(statistics.mean(timings), 2) if timings else 0.0,
            "median": round(statistics.median(timings), 2) if timings else 0.0,
            "p95": round(
                timings_sorted[
                    min(len(timings_sorted) - 1, int(0.95 * len(timings_sorted)))
                ]
                if timings_sorted
                else 0.0,
                2,
            ),
            "max": round(max(timings), 2) if timings else 0.0,
        },
    }
    if full_timings:
        ft_sorted = sorted(full_timings)
        timing_summary["fullFramePerImageMs"] = {
            "mean": round(statistics.mean(full_timings), 2),
            "median": round(statistics.median(full_timings), 2),
            "p95": round(
                ft_sorted[min(len(ft_sorted) - 1, int(0.95 * len(ft_sorted)))], 2
            ),
            "max": round(max(full_timings), 2),
        }

    total = len(records)
    return {
        "tool": TOOL_NAME,
        "algoVersion": ALGO_VERSION,
        "presenceThreshold": presence_threshold,
        "labels": {
            "total": len(scored),
            "positives": len(positive_scores),
            "negatives": len(negative_scores),
            "source": "Stage 0 seed visual labels (scoreboard_labels.jsonl); not universal ground truth",
        },
        "presence": {
            "tp": tp,
            "fp": fp,
            "tn": tn,
            "fn": fn,
            "precision": round3(precision),
            "recall": round3(recall),
            "f1": round3(f1),
            "accuracy": round3((tp + tn) / max(1, tp + fp + tn + fn)),
            "highConfidence": {
                "tp": h_tp,
                "fp": h_fp,
                "tn": h_tn,
                "fn": h_fn,
                "precision": round3(h_tp / (h_tp + h_fp)) if (h_tp + h_fp) else None,
                "recall": round3(h_tp / (h_tp + h_fn)) if (h_tp + h_fn) else None,
            },
        },
        "stage0HeuristicComparison": {
            "tp": s0_tp,
            "fp": s0_fp,
            "tn": s0_tn,
            "fn": s0_fn,
            "precision": round3(s0_p),
            "recall": round3(s0_r),
            "f1": round3(s0_f1),
        },
        "candidateReduction": {
            "totalFrames": total,
            "candidates": len(cands),
            "nonCandidates": total - len(cands),
            "reductionFraction": round3(1.0 - len(cands) / max(1, total)),
            "ocrAvoidedFrames": total - len(cands),
            "stage0Candidates": s0_tp + s0_fp,
            "candidatesDeltaVsStage0": len(cands) - (s0_tp + s0_fp),
        },
        "scoreDistribution": {
            "positives": quantiles(positive_scores),
            "negatives": quantiles(negative_scores),
            "minPositiveScore": round3(positive_scores[0]) if positive_scores else None,
            "maxNegativeScore": round3(negative_scores[-1]) if negative_scores else None,
            "margin": round3(positive_scores[0] - negative_scores[-1])
            if positive_scores and negative_scores
            else None,
            "positiveScores": [
                {"sessionId": r["sessionId"], "frameId": r["frameId"], "score": r["score"]}
                for r in scored
                if r["label"] == "positive"
            ],
        },
        "thresholdSweep": sweep,
        "bySession": by_session,
        "panelGeometry": panel_stats,
        "otherOverlayHints": {
            "counts": other_flag_counts,
            "flagged": other_examples,
            "note": "Optional early heuristic flag; not part of scoreboard presence labels.",
        },
        "nearThreshold": near_threshold,
        "topNonCandidates": top_non_candidates,
        "failures": failures,
        "timing": timing_summary,
        "byFrame": scored,
    }


def summarize_full_frame(records: list[dict], labels: list[dict]) -> dict:
    subset = [r for r in records if "fullFrame" in r]
    if not subset:
        return {"enabled": False}
    label_by_key = {(x["sessionId"], x["frameId"]): x for x in labels}
    parity = sum(1 for r in subset if r.get("fullFrameParity"))
    tp = fp = tn = fn = 0
    for r in subset:
        det = r["fullFrame"]
        pred = bool(det["presence"])
        lab = label_by_key.get((r["sessionId"], r["frameId"])) or {}
        gold = lab.get("label") == "positive"
        if gold and pred:
            tp += 1
        elif pred and not gold:
            fp += 1
        elif not pred and not gold:
            tn += 1
        else:
            fn += 1
    hints = {}
    for r in subset:
        hint = (r["fullFrame"].get("roiCalibration") or {}).get("hint", "unknown")
        hints[hint] = hints.get(hint, 0) + 1
    return {
        "enabled": True,
        "frames": len(subset),
        "presenceParityWithRoi": parity,
        "presenceParityFraction": round3(parity / len(subset)),
        "scoreMaxAbsDelta": round3(
            max(
                abs(r["fullFrame"]["presenceScore"] - r["roi"]["presenceScore"])
                for r in subset
            )
        ),
        "labels": {"tp": tp, "fp": fp, "tn": tn, "fn": fn},
        "roiCalibrationHints": hints,
        "note": "Full-frame mode crops the default normalized layout.rs scoreboard ROI then runs the same ROI detector.",
    }


# ---------------------------------------------------------------------------
# Debug output


def render_debug_overlay(image_path: Path, record: dict, out_path: Path) -> None:
    """Draw panel box, score, presence flag, tab/other hints on the ROI crop."""
    out_path.parent.mkdir(parents=True, exist_ok=True)
    with Image.open(image_path) as im:
        im = im.convert("RGB")
        draw = ImageDraw.Draw(im)
        det = record["roi"]
        n = det["panelBox"]["normalized"]
        w, h = im.size
        x0, y0 = int(n["x0"] * w), int(n["y0"] * h)
        x1, y1 = int(n["x1"] * w) - 1, int(n["y1"] * h) - 1
        color = (0, 255, 0) if det["presence"] else (255, 80, 80)
        draw.rectangle([x0, y0, x1, y1], outline=color, width=2)
        for band in det["rowBands"]:
            by0, by1 = int(band["y0"] * h), int(band["y1"] * h)
            draw.line([x0, by0, x1, by0], fill=(0, 200, 255), width=1)
            draw.line([x0, by1, x1, by1], fill=(0, 200, 255), width=1)
        for band in det["columnBands"][:8]:
            bx0, bx1 = int(band["x0"] * w), int(band["x1"] * w)
            draw.line([bx0, y0, bx0, y1], fill=(255, 180, 0), width=1)
        head = (
            f"{'P' if det['presence'] else 'N'} score={det['presenceScore']:.2f} "
            f"tab={det['activeTabHint']['page']} other={det['otherOverlayHint']['kind']}"
        )
        draw.rectangle([0, 0, min(w, 620), 16], fill=(0, 0, 0))
        draw.text((2, 2), head, fill=color)
        draw.text(
            (2, h - 14),
            f"{record['sessionId'][-6:]} f{record['frameId']}",
            fill=(255, 255, 0),
        )
        im.save(out_path, quality=88)


def write_debug_outputs(
    records: list[dict],
    debug_items: list[tuple],
    debug_dir: Path,
    presence_threshold: float,
) -> None:
    debug_dir.mkdir(parents=True, exist_ok=True)
    for key, rec, crop_path in debug_items:
        ov_path = debug_dir / f"overlay-{rec['sessionId']}-{rec['frameId']:08d}.jpg"
        render_debug_overlay(crop_path, rec, ov_path)

    # Review sheet: all candidates + seeded positives + flagged overlays + top non-candidates.
    top_non = sorted(
        [r for r in records if not r["roi"]["presence"]],
        key=lambda r: -r["roi"]["presenceScore"],
    )[:15]
    sheet_items = []
    seen = set()
    ordered = (
        [r for r in records if r["roi"]["presence"] or r.get("seedLabel") == "positive"]
        + [r for r in records if r["roi"]["otherOverlayHint"]["likely"]]
        + top_non
    )
    for rec in ordered:
        k = (rec["sessionId"], rec["frameId"])
        if k not in seen:
            seen.add(k)
            sheet_items.append(rec)

    cols = 4
    tile_w, tile_h = 436, 184 + 18
    per_sheet = cols * 4
    for page in range(0, len(sheet_items), per_sheet):
        chunk = sheet_items[page : page + per_sheet]
        rows = (len(chunk) + cols - 1) // cols
        sheet = Image.new("RGB", (cols * tile_w, rows * tile_h), (14, 14, 14))
        draw = ImageDraw.Draw(sheet)
        for i, rec in enumerate(chunk):
            ov_path = debug_dir / f"overlay-{rec['sessionId']}-{rec['frameId']:08d}.jpg"
            if not ov_path.exists():
                render_debug_overlay(resolve_debug_crop_path(rec), rec, ov_path)
            with Image.open(ov_path) as im:
                im = im.convert("RGB").resize((tile_w, 184), Image.Resampling.BILINEAR)
                x = (i % cols) * tile_w
                y = (i // cols) * tile_h
                sheet.paste(im, (x, y))
            cap = (
                f"{rec['sessionId'][-6:]} f{rec['frameId']} "
                f"{'P' if rec['roi']['presence'] else 'N'} "
                f"s={rec['roi']['presenceScore']:.2f} "
                f"{rec['roi']['activeTabHint']['page']} "
                f"o={rec['roi']['otherOverlayHint']['kind']}"
            )
            draw.text((x + 2, y + 184 + 3), cap, fill=(255, 255, 0))
        out = debug_dir / f"contact-{page // per_sheet + 1:02d}.jpg"
        sheet.save(out, quality=88)

    # Edge-case review sheet: false pos/neg + Stage0 candidates + near threshold.
    edge_items = []
    seen_edge = set()
    for rec in records:
        det = rec["roi"]
        lab = rec.get("seedLabel")
        if (
            (det["presence"] and lab != "positive")
            or ((not det["presence"]) and lab == "positive")
            or rec.get("seedHeuristicCandidate")
            or abs(det["presenceScore"] - presence_threshold) <= 0.12
        ):
            k = (rec["sessionId"], rec["frameId"])
            if k not in seen_edge:
                seen_edge.add(k)
                edge_items.append(rec)
    for page in range(0, len(edge_items), per_sheet):
        chunk = edge_items[page : page + per_sheet]
        rows = (len(chunk) + cols - 1) // cols
        sheet = Image.new("RGB", (cols * tile_w, rows * tile_h), (14, 14, 14))
        draw = ImageDraw.Draw(sheet)
        for i, rec in enumerate(chunk):
            ov_path = debug_dir / f"overlay-{rec['sessionId']}-{rec['frameId']:08d}.jpg"
            if not ov_path.exists():
                render_debug_overlay(
                    resolve_debug_crop_path(rec), rec, ov_path
                )
            with Image.open(ov_path) as im:
                im = im.convert("RGB").resize((tile_w, 184), Image.Resampling.BILINEAR)
                x = (i % cols) * tile_w
                y = (i // cols) * tile_h
                sheet.paste(im, (x, y))
            cap = (
                f"{rec['sessionId'][-6:]} f{rec['frameId']} lab={rec.get('seedLabel')} "
                f"{'P' if rec['roi']['presence'] else 'N'} s={rec['roi']['presenceScore']:.2f}"
            )
            draw.text((x + 2, y + 184 + 3), cap, fill=(255, 180, 0))
        sheet.save(debug_dir / f"edge-review-{page // per_sheet + 1:02d}.jpg", quality=88)


def resolve_debug_crop_path(rec: dict) -> Path:
    p = Path(rec["roiCropPath"])
    return p if p.is_absolute() else REPO_ROOT / p


# ---------------------------------------------------------------------------
# Report


def write_report(summary: dict, report_path: Path) -> None:
    p = summary["presence"]
    s0 = summary["stage0HeuristicComparison"]
    cr = summary["candidateReduction"]
    sd = summary["scoreDistribution"]
    lines = []
    lines.append("# Scoreboard pixel detector Stage 3A — eval report")
    lines.append("")
    lines.append("No-OCR, Pillow+stdlib pixel-only presence/layout detector on the")
    lines.append("Stage 0 1280x720 corpus (20 seeded positives / 440 seeded negatives).")
    lines.append("Seed labels are visual annotations, not universal ground truth.")
    lines.append("")
    lines.append("## Presence on 460 frames (ROI crops)")
    lines.append("")
    lines.append(f"- Threshold: `{summary['presenceThreshold']}`")
    lines.append(
        f"- Confusion: TP={p['tp']}, FP={p['fp']}, TN={p['tn']}, FN={p['fn']}"
    )
    lines.append(
        f"- Precision={p['precision']:.3f}, Recall={p['recall']:.3f}, "
        f"F1={p['f1']:.3f}, Accuracy={p['accuracy']:.3f}"
    )
    lines.append(
        f"- Stage 0 heuristic on same labels: TP={s0['tp']}, FP={s0['fp']}, "
        f"TN={s0['tn']}, FN={s0['fn']}; P={s0['precision']:.3f}, "
        f"R={s0['recall']:.3f}, F1={s0['f1']:.3f}"
    )
    lines.append(
        f"- Candidates: {cr['candidates']}/{cr['totalFrames']} "
        f"({cr['reductionFraction'] * 100:.1f}% reduction, "
        f"{cr['ocrAvoidedFrames']} frames skipped); "
        f"Stage 0 candidates={cr['stage0Candidates']} "
        f"(delta {cr['candidatesDeltaVsStage0']:+d})"
    )
    lines.append(
        f"- Score separation: min positive={sd['minPositiveScore']}, "
        f"max negative={sd['maxNegativeScore']}, margin={sd['margin']}"
    )
    lines.append("")
    lines.append("### Score distribution")
    lines.append("")
    lines.append("| group | min | p05 | median | p95 | max |")
    lines.append("|---|---|---|---|---|---|")
    for name in ("positives", "negatives"):
        q = sd[name]
        lines.append(
            f"| {name} | {q.get('min')} | {q.get('p05')} | {q.get('median')} "
            f"| {q.get('p95')} | {q.get('max')} |"
        )
    lines.append("")
    lines.append("### Threshold sweep (score >= threshold)")
    lines.append("")
    lines.append("| threshold | TP | FP | TN | FN | P | R | F1 | candidates |")
    lines.append("|---|---|---|---|---|---|---|---|---|")
    for row in summary["thresholdSweep"]:
        lines.append(
            f"| {row['threshold']:.2f} | {row['tp']} | {row['fp']} | {row['tn']} "
            f"| {row['fn']} | {row['precision']:.3f} | {row['recall']:.3f} "
            f"| {row['f1']:.3f} | {row['candidates']} |"
        )
    lines.append("")
    lines.append("### By session")
    lines.append("")
    lines.append(
        "| session | frames | candidates | seeded positives | positive candidates | other-overlay flagged |"
    )
    lines.append("|---|---|---|---|---|---|")
    for sid, v in summary["bySession"].items():
        lines.append(
            f"| {sid} | {v['frames']} | {v['candidates']} | {v['positives']} "
            f"| {v['positiveCandidates']} | {v['otherOverlayFlagged']} |"
        )
    lines.append("")
    lines.append("### Panel / tab hint geometry on candidates")
    lines.append("")
    pg = summary.get("panelGeometry") or {}
    if pg:
        lines.append(
            f"- Panel width ratio (of ROI): min={pg['panelWidthRatio']['min']}, "
            f"median={pg['panelWidthRatio']['median']}, max={pg['panelWidthRatio']['max']}"
        )
        lines.append(
            f"- Panel height ratio (of ROI): min={pg['panelHeightRatio']['min']}, "
            f"median={pg['panelHeightRatio']['median']}, max={pg['panelHeightRatio']['max']}"
        )
        lines.append(
            f"- Panel center x (ROI normalized): min={pg['panelCenterX']['min']}, "
            f"median={pg['panelCenterX']['median']}, max={pg['panelCenterX']['max']}"
        )
        lines.append(
            f"- Row bands per candidate: {pg['rowBandCounts']}; "
            f"row peaks range {pg['rowPeakCountRange']}"
        )
        lines.append(f"- Active-tab/page layout hints: {pg['pageHints']}")
    lines.append("")
    lines.append("### Other overlay hints (informational)")
    lines.append("")
    lines.append(f"- Counts: {summary['otherOverlayHints']['counts']}")
    flagged = summary["otherOverlayHints"]["flagged"]
    lines.append(
        "- Flagged frame ids: "
        + (
            ", ".join(
                f"{x['sessionId'][-6:]}:{x['frameId']}({x['kind']})" for x in flagged
            )
            if flagged
            else "none"
        )
    )
    lines.append("")
    lines.append("### Failure / seed comparison")
    lines.append("")
    fail = summary["failures"]
    if not fail["falsePositives"] and not fail["falseNegatives"]:
        lines.append(
            "- No seeded false positives or false negatives at the selected threshold."
        )
    else:
        lines.append(f"- False positives: {len(fail['falsePositives'])}")
        for x in fail["falsePositives"]:
            lines.append(
                f"  - {x['sessionId'][-6:]}:{x['frameId']} label={x['label']} "
                f"score={x['score']:.3f}: {x['explanation']}"
            )
        lines.append(f"- False negatives: {len(fail['falseNegatives'])}")
        for x in fail["falseNegatives"]:
            lines.append(
                f"  - {x['sessionId'][-6:]}:{x['frameId']} label={x['label']} "
                f"score={x['score']:.3f}: {x['explanation']}"
            )
    if fail["stage0Rejected"]:
        lines.append("- Stage 0 candidate frames rejected by this detector:")
        for x in fail["stage0Rejected"]:
            lines.append(
                f"  - {x['sessionId'][-6:]}:{x['frameId']} seed={x['label']} "
                f"stage0={x['seedHeuristicScore']} -> new={x['predScore']:.3f}; "
                f"{x['explanation'][0]}; {x['explanation'][2]}"
            )
    lines.append("")
    lines.append("### Top non-candidates by score (FP-risk review)")
    lines.append("")
    for x in summary["topNonCandidates"][:10]:
        lines.append(
            f"- {x['sessionId'][-6:]}:{x['frameId']} label={x['label']} "
            f"score={x['score']:.3f}: " + "; ".join(x["explanation"][:4])
        )
    lines.append("")
    ff = summary.get("fullFrameCheck") or {}
    if ff.get("enabled"):
        lines.append("### Full-frame mode check")
        lines.append("")
        lines.append(
            f"- Frames: {ff['frames']}; presence parity with ROI crops: "
            f"{ff['presenceParityWithRoi']}/{ff['frames']} "
            f"({ff['presenceParityFraction']:.3f}); "
            f"max score delta={ff['scoreMaxAbsDelta']}"
        )
        lines.append(f"- Full-frame confusion: {ff['labels']}")
        lines.append(f"- ROI calibration hints: {ff['roiCalibrationHints']}")
        lines.append(f"- {ff['note']}")
        lines.append("")
    t = summary.get("timing") or {}
    if t:
        lines.append("### Timing")
        lines.append("")
        lines.append(
            f"- ROI detection: total {t['detectionTotalMs']} ms, "
            f"mean {t['perImageMs']['mean']} ms, "
            f"median {t['perImageMs']['median']} ms, "
            f"p95 {t['perImageMs']['p95']} ms"
        )
        if "fullFramePerImageMs" in t:
            ft = t["fullFramePerImageMs"]
            lines.append(
                f"- Full-frame detection (load+crop+detect): "
                f"mean {ft['mean']} ms, median {ft['median']} ms, p95 {ft['p95']} ms"
            )
        lines.append("")
    lines.append("## Guaranteed vs untested")
    lines.append("")
    lines.append("Corpus coverage/guarantees:")
    lines.append(
        "- 2 capture sessions, all 1280x720 (16:9), default HUD scale, default/dark scoreboard theme."
    )
    lines.append(
        "- 20 seeded positives across freezetime/round-over frames, 440 seeded negatives "
        "including live gameplay, near-black transition frames, and buy-menu overlays "
        "(no labels for buy menu)."
    )
    lines.append(
        "- No secondary-tab labels; `activeTabHint=main` is a geometry hint, not verified tab identity."
    )
    lines.append("")
    lines.append("Untested / not guaranteed:")
    lines.append(
        "- Resolutions/aspect ratios other than 1280x720 16:9 (1080p/1440p/ultrawide/4:3), "
        "HUD scales != 1.0, interface opacity/theme variations, colorblind/other HUD themes, localized fonts."
    )
    lines.append(
        "- Secondary scoreboard tabs/pages, spectator/observer scoreboards, "
        "death/team-select/buy-menu variants beyond the few incidental corpus frames, "
        "or overlays shifted outside the default ROI."
    )
    lines.append(
        "- Full-frame mode currently assumes the default normalized layout.rs scoreboard ROI; "
        "it does not search arbitrary screen regions if HUD calibration moves the panel outside that crop."
    )
    lines.append("")
    lines.append("## Segmentation groundwork (pixel vs token boundary)")
    lines.append("")
    lines.append("Reliable pixel-only outputs for Stage 3B pre-segmentation:")
    lines.append(
        "- Conservative presence gate + coarse panel box (ROI/frame normalized and pixels) "
        "and default-ROI margins."
    )
    lines.append(
        "- Main content band, rough horizontal row bands/peaks, and rough column bands/density hints."
    )
    lines.append(
        "- Early other-overlay hint (buy-menu-like left-edge grid, near-black transition)."
    )
    lines.append("")
    lines.append("Keep token-based in `crates/engine/src/core/vision/scoreboard.rs`:")
    lines.append(
        "- Header/meta labels (mode, map, timer), column header anchors/labels, sort changes."
    )
    lines.append(
        "- Individual player roster rows/names, numeric field values, side/team association, "
        "identity resolution, and moving-row/side-swap tracking."
    )
    lines.append("")
    lines.append(
        "Future Stage 3B combination: detector panel box + content band can drive a tighter OCR crop "
        "and scale-normalized coordinates; row/column density hints can guide OCR row grouping/column "
        "anchors, then the OCR-token parser remains the source of truth for labels/values/rosters and identity."
    )
    lines.append("")
    report_path.parent.mkdir(parents=True, exist_ok=True)
    report_path.write_text("\n".join(lines) + "\n", encoding="utf-8")


# ---------------------------------------------------------------------------
# Deterministic synthetic self-test


def _synthetic_game_background(w: int, h: int, seed: int = 1) -> Image.Image:
    rng = random.Random(seed)
    im = Image.new("RGB", (w, h), (120, 110, 95))
    draw = ImageDraw.Draw(im)
    for _ in range(36):
        x0 = rng.randrange(0, w)
        y0 = rng.randrange(0, h)
        x1 = min(w, x0 + rng.randrange(w // 12, w // 3))
        y1 = min(h, y0 + rng.randrange(h // 12, h // 3))
        c = (rng.randrange(60, 210), rng.randrange(60, 200), rng.randrange(50, 190))
        draw.rectangle([x0, y0, x1, y1], fill=c)
    for _ in range(w * h // 40):
        x = rng.randrange(w)
        y = rng.randrange(h)
        draw.point(
            (x, y),
            fill=(rng.randrange(220), rng.randrange(220), rng.randrange(220)),
        )
    return im


def _draw_synthetic_scoreboard(
    im: Image.Image,
    panel_norm: tuple[float, float, float, float] = (0.12, 0.03, 0.88, 0.98),
    rows: int = 10,
) -> None:
    w, h = im.size
    x0, y0, x1, y1 = (
        int(panel_norm[0] * w),
        int(panel_norm[1] * h),
        int(panel_norm[2] * w),
        int(panel_norm[3] * h),
    )
    draw = ImageDraw.Draw(im)
    draw.rectangle([x0, y0, x1, y1], fill=(38, 38, 40))
    draw.rectangle([x0, y0, x1, y0 + max(2, h // 40)], fill=(70, 70, 72))
    inner_x0, inner_x1 = x0 + int(0.06 * (x1 - x0)), x1 - int(0.06 * (x1 - x0))
    top = y0 + int(0.10 * (y1 - y0))
    span = (y1 - y0) * 0.78
    pitch = span / max(1, rows + 2)
    for r in range(rows + 2):
        if r == rows // 2:
            continue
        y = int(top + r * pitch)
        draw.rectangle(
            [inner_x0, y, inner_x0 + int(0.20 * (x1 - x0)), y + max(2, int(pitch * 0.35))],
            fill=(205, 205, 205),
        )
        for c in range(6):
            cx = inner_x0 + int((0.48 + c * 0.085) * (x1 - x0))
            draw.rectangle(
                [cx, y, cx + max(2, int(0.045 * (x1 - x0))), y + max(2, int(pitch * 0.35))],
                fill=(190, 190, 190),
            )
        draw.rectangle(
            [
                inner_x0 + int(0.23 * (x1 - x0)),
                y,
                inner_x0 + int(0.28 * (x1 - x0)),
                y + max(2, int(pitch * 0.35)),
            ],
            fill=(220, 170, 60),
        )


def _draw_synthetic_buy_menu(im: Image.Image) -> None:
    w, h = im.size
    draw = ImageDraw.Draw(im)
    draw.rectangle([0, 0, int(0.78 * w), h], fill=(36, 36, 38))
    for row in range(5):
        for col in range(4):
            x0 = int(0.03 * w + col * 0.18 * w)
            y0 = int(0.05 * h + row * 0.18 * h)
            draw.rectangle(
                [x0, y0, x0 + int(0.15 * w), y0 + int(0.14 * h)],
                outline=(110, 110, 110),
                fill=(52, 52, 54),
            )
            draw.rectangle(
                [x0 + 4, y0 + 4, x0 + int(0.11 * w), y0 + 12],
                fill=(200, 200, 200),
            )


def _detect_pil(
    im: Image.Image,
    threshold: float,
    input_kind: str = "auto",
    origin: tuple[int, int] = (0, 0),
) -> dict:
    with tempfile.TemporaryDirectory() as td:
        p = Path(td) / "image.png"
        im.save(p)
        with Image.open(p) as opened:
            return detect_image(
                opened,
                input_kind=input_kind,
                roi_origin=origin,
                presence_threshold=threshold,
            )


def run_self_test() -> int:
    checks: list[tuple[str, bool, str]] = []

    def check(name: str, ok: bool, detail: str = "") -> None:
        checks.append((name, ok, detail))

    thr = DEFAULT_PRESENCE_THRESHOLD

    game = _synthetic_game_background(872, 367, seed=7)
    det_game = _detect_pil(game, thr, input_kind="roi")
    dg = det_game["roiDetection"]
    check(
        "synthetic game frame rejected",
        not dg["presence"] and dg["presenceScore"] < thr,
        f"score={dg['presenceScore']}",
    )

    sb = _synthetic_game_background(872, 367, seed=11)
    _draw_synthetic_scoreboard(sb)
    det_sb = _detect_pil(sb, thr, input_kind="roi")
    ds = det_sb["roiDetection"]
    box = ds["panelBox"]["normalized"]
    check(
        "synthetic scoreboard accepted",
        ds["presence"] and ds["presenceScore"] >= thr,
        f"score={ds['presenceScore']} comps={ds['components']} feats={ds['features']}",
    )
    check(
        "synthetic panel box coarse match",
        abs(box["x0"] - 0.12) < 0.08
        and abs(box["x1"] - 0.88) < 0.08
        and box["y1"] - box["y0"] > 0.70,
        f"box={box}",
    )
    check(
        "synthetic scoreboard row/column hints non-empty",
        ds["rowBandCount"] >= 1
        and ds["columnBandCount"] >= 1
        and "main" in ds["activeTabHint"]["page"],
        f"rows={ds['rowBandCount']} cols={ds['columnBandCount']} "
        f"tab={ds['activeTabHint']['page']}",
    )

    dark = Image.new("RGB", (872, 367), (4, 4, 6))
    det_dark = _detect_pil(dark, thr, input_kind="roi")
    dd = det_dark["roiDetection"]
    check(
        "synthetic dark frame rejected with dark-overlay hint",
        (not dd["presence"])
        and dd["otherOverlayHint"]["kind"] == "dark-or-black-overlay"
        and dd["activeTabHint"]["page"] == "unknown",
        f"score={dd['presenceScore']} other={dd['otherOverlayHint']}",
    )

    buy = _synthetic_game_background(872, 367, seed=23)
    _draw_synthetic_buy_menu(buy)
    det_buy = _detect_pil(buy, thr, input_kind="roi")
    db = det_buy["roiDetection"]
    check(
        "synthetic buy-menu-like overlay rejected + flagged",
        (not db["presence"]) and db["otherOverlayHint"]["kind"] == "buy-menu-like",
        f"score={db['presenceScore']} other={db['otherOverlayHint']} "
        f"feats={db['features']}",
    )

    full = _synthetic_game_background(1280, 720, seed=31)
    roi = normalized_rect_to_pixels(DEFAULT_ROI_NORMALIZED, 1280, 720)
    px0 = roi["x"] + 0.12 * roi["w"]
    px1 = roi["x"] + 0.88 * roi["w"]
    py0 = roi["y"] + 0.05 * roi["h"]
    py1 = roi["y"] + 0.97 * roi["h"]
    _draw_synthetic_scoreboard(
        full, (px0 / 1280, py0 / 720, px1 / 1280, py1 / 720)
    )
    det_full = _detect_pil(full, thr, input_kind="fullframe")
    dfull = det_full["roiDetection"]
    check(
        "full-frame synthetic scoreboard accepted + calibration mapped",
        dfull["presence"]
        and det_full["roiCalibration"]["hint"]
        == "panel_inside_default_roi_with_margin"
        and abs(det_full["panelBoxFrameNormalized"]["x"] - px0 / 1280) < 0.06,
        f"score={dfull['presenceScore']} hint={det_full['roiCalibration']['hint']} "
        f"box={det_full.get('panelBoxFrameNormalized')}",
    )

    full_game = _synthetic_game_background(1280, 720, seed=37)
    det_fg = _detect_pil(full_game, thr, input_kind="fullframe")
    check(
        "full-frame synthetic game rejected",
        not det_fg["roiDetection"]["presence"],
        f"score={det_fg['roiDetection']['presenceScore']}",
    )

    sb2 = sb.resize((sb.width * 2, sb.height * 2), Image.Resampling.BILINEAR)
    det_sb2 = _detect_pil(sb2, thr, input_kind="roi")
    det_sb_again = _detect_pil(sb, thr, input_kind="roi")
    check(
        "deterministic repeat detection",
        det_sb["roiDetection"]["presenceScore"]
        == det_sb_again["roiDetection"]["presenceScore"],
        f"{det_sb['roiDetection']['presenceScore']} vs "
        f"{det_sb_again['roiDetection']['presenceScore']}",
    )
    check(
        "scaled 2x ROI score stable",
        abs(
            det_sb2["roiDetection"]["presenceScore"]
            - det_sb["roiDetection"]["presenceScore"]
        )
        <= 0.08,
        f"{det_sb2['roiDetection']['presenceScore']} vs "
        f"{det_sb['roiDetection']['presenceScore']}",
    )

    check(
        "auto input-kind distinguishes ROI vs full frame",
        infer_input_kind(sb) == "roi" and infer_input_kind(full) == "fullframe",
        f"roi={infer_input_kind(sb)} full={infer_input_kind(full)}",
    )

    failed = [c for c in checks if not c[1]]
    for name, ok, detail in checks:
        if ok:
            print(f"PASS {name}")
        else:
            print(f"FAIL {name}: {detail}")
    print(f"self-test: {len(checks) - len(failed)}/{len(checks)} passed")
    return len(failed)


# ---------------------------------------------------------------------------
# CLI


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    ap = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    ap.add_argument("--corpus", type=Path, default=DEFAULT_CORPUS, help="Stage 0 corpus dir")
    ap.add_argument("--output", type=Path, default=DEFAULT_OUTPUT, help="Output dir (gitignored eval tree)")
    ap.add_argument("--presence-threshold", type=float, default=DEFAULT_PRESENCE_THRESHOLD)
    ap.add_argument("--write-debug", action="store_true", help="Write debug overlays + contact sheets")
    ap.add_argument("--full-frame-check", action="store_true", help="Also evaluate full source frames")
    ap.add_argument("--debug-frames", type=str, default="", help="Comma list sessionTail:frameId to force-debug")
    ap.add_argument("--image", type=Path, default=None, help="Single image mode (ROI or full frame)")
    ap.add_argument("--input-kind", choices=["auto", "roi", "fullframe"], default="auto")
    ap.add_argument("--roi-origin", type=str, default="0,0", help="Source ROI origin x,y for single ROI image")
    ap.add_argument("--json", action="store_true", help="Print JSON for single-image mode")
    ap.add_argument("--self-test", action="store_true", help="Run deterministic synthetic self-test")
    ap.add_argument("--quiet", action="store_true")
    return ap.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    if args.self_test:
        return 1 if run_self_test() else 0

    if args.image is not None:
        ox, oy = 0, 0
        if "," in args.roi_origin:
            try:
                ox, oy = (int(v) for v in args.roi_origin.split(",", 1))
            except ValueError:
                pass
        with Image.open(args.image) as im:
            det = detect_image(
                im,
                input_kind=args.input_kind,
                roi_origin=(ox, oy),
                presence_threshold=args.presence_threshold,
            )
        out = {
            "schemaVersion": SCHEMA_VERSION,
            "algoVersion": ALGO_VERSION,
            "tool": TOOL_NAME,
            "image": str(args.image),
            **det,
        }
        if args.json:
            print(json.dumps(out, indent=2, ensure_ascii=False, sort_keys=False))
        else:
            d = det["roiDetection"]
            print(
                f"presence={d['presence']} score={d['presenceScore']:.3f} "
                f"level={d['presenceLevel']} tab={d['activeTabHint']['page']} "
                f"other={d['otherOverlayHint']['kind']}"
            )
            print(
                "panel local norm="
                + json.dumps(d["panelBox"]["normalized"], sort_keys=True)
            )
            if "roiCalibration" in det:
                print(f"calibration={det['roiCalibration']['hint']}")
        return 0

    if not args.corpus.exists():
        print(f"corpus not found: {args.corpus}", file=sys.stderr)
        return 2

    debug_frames = None
    if args.debug_frames:
        debug_frames = set()
        sid_tails = {}
        for f in load_jsonl(args.corpus / "frames.jsonl"):
            sid_tails.setdefault(f["sessionId"][-6:], f["sessionId"])
        for token in args.debug_frames.split(","):
            token = token.strip()
            if not token:
                continue
            tail, fid = token.split(":")
            debug_frames.add((sid_tails.get(tail, tail), int(fid)))

    result = process_corpus(
        args.corpus,
        args.output,
        presence_threshold=args.presence_threshold,
        write_debug=args.write_debug,
        full_frame_check=args.full_frame_check,
        debug_frames=debug_frames,
    )
    if not args.quiet:
        s = result["summary"]
        p = s["presence"]
        cr = s["candidateReduction"]
        print(
            f"processed {cr['totalFrames']} frames; candidates={cr['candidates']} "
            f"({cr['reductionFraction'] * 100:.1f}% skipped); "
            f"TP={p['tp']} FP={p['fp']} TN={p['tn']} FN={p['fn']} "
            f"P={p['precision']:.3f} R={p['recall']:.3f} F1={p['f1']:.3f}"
        )
        if s["fullFrameCheck"].get("enabled"):
            ff = s["fullFrameCheck"]
            print(
                f"full-frame: parity={ff['presenceParityWithRoi']}/{ff['frames']} "
                f"confusion={ff['labels']}"
            )
        t = s["timing"]["perImageMs"]
        print(
            f"ROI detection mean={t['mean']}ms median={t['median']}ms p95={t['p95']}ms"
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
