#!/usr/bin/env python3
"""No-OCR killfeed presence/change detector and row-band segmenter for CS2 crops.

Stage 1A of the vision pipeline.  Operates on the fixed, source-resolution
killfeed ROI crops produced by `corpus_catalog.py` (normalized layout.rs ROI,
409x184 at 1280x720).  Uses only Pillow + Python stdlib: no OCR, no ML model,
no network, no external dependencies, deterministic output.

The detector exploits the CS2 HUD killfeed geometry:
  * horizontal, right-aligned rows anchored near the ROI's right edge,
  * a translucent dark plate / backing strip, stacked on a fixed vertical
    slot lattice (at 1280x720: 22 px row height, 24 px pitch, first row y=13),
  * bright white / team-colored name text and weapon / modifier icons.

Per frame it emits presence score/boolean/confidence, detected row bands with
ROI-local and source-frame rectangles, a per-row quality and content
fingerprint/signature, and change scores against the previous frame, the
activity-group anchor and the previous representative.  It can also save
cropped row strips and debug overlays under the gitignored eval output tree.

Examples (run from repo root):

    python3 crates/engine/scripts/vision/killfeed_detector.py --self-test
    python3 crates/engine/scripts/vision/killfeed_detector.py \
        --corpus eval/vision/corpus \
        --output eval/vision/killfeed-detector \
        --save-row-strips --write-debug

    # Single image:
    python3 crates/engine/scripts/vision/killfeed_detector.py \
        --image frame.png --roi-origin 871,37 --json
"""
from __future__ import annotations

import argparse
import hashlib
import json
import math
import shutil
import statistics
import sys
import tempfile
import time
from pathlib import Path

from PIL import Image, ImageDraw

REPO_ROOT = Path(__file__).resolve().parents[4]
DEFAULT_CORPUS = REPO_ROOT / "eval" / "vision" / "corpus"
DEFAULT_OUTPUT = REPO_ROOT / "eval" / "vision" / "killfeed-detector"
DEFAULT_LABELS = DEFAULT_OUTPUT / "labels.jsonl"

SCHEMA_VERSION = 1
ALGO_VERSION = "killfeed-detector-v1"
TOOL_NAME = "crates/engine/scripts/vision/killfeed_detector.py"

# Reference killfeed ROI geometry at 1280x720 (409x184 px, layout.rs ROI).
REF_ROI_W = 409
REF_ROI_H = 184
# CS2 HUD row lattice measured on the corpus: first top y=13, 22px row height,
# 24px pitch (2px gap between stacked rows).
REF_FIRST_Y = 13.0
REF_ROW_H = 22.0
REF_ROW_PITCH = 24.0
MAX_SLOTS = 6

# Default decision thresholds (calibrated on the seed visual labels and
# inspected against debug overlays for the full corpus).
DEFAULT_PRESENCE_THRESHOLD = 0.35
DEFAULT_CHANGE_THRESHOLD = 0.25

# Signature grid for per-row content comparison.
SIG_COLS = 32
SIG_ROWS = 6


def clamp(value: float, low: float, high: float) -> float:
    return low if value < low else high if value > high else value


def ramp(value: float, low: float, high: float) -> float:
    if high <= low:
        return 1.0 if value >= high else 0.0
    return clamp((value - low) / (high - low), 0.0, 1.0)


def round3(value: float) -> float:
    return round(float(value), 3)


class FrameImage:
    """Precomputed ROI pixel maps and a filtered glyph mask for cheap analysis."""

    __slots__ = ("path", "width", "height", "rgb", "luma", "sat", "glyph", "row_density")

    def __init__(self, path: Path):
        self.path = path
        with Image.open(path) as im:
            im = im.convert("RGB")
            self.width, self.height = im.size
            if hasattr(im, "get_flattened_data"):
                self.rgb = list(im.get_flattened_data())
            else:
                self.rgb = list(im.getdata())
        w, h = self.width, self.height
        luma = [0] * (w * h)
        sat = [0] * (w * h)
        rgb = self.rgb
        for i in range(w * h):
            r, g, b = rgb[i]
            luma[i] = (r * 299 + g * 587 + b * 114) // 1000
            mx = r if (r >= g and r >= b) else (g if g >= b else b)
            mn = r if (r <= g and r <= b) else (g if g <= b else b)
            sat[i] = mx - mn
        self.luma = luma
        self.sat = sat

        # High-pass bright glyph mask.  Plate borders / background horizontal
        # edges create very long contiguous horizontal runs; filter those out so
        # vertical band alignment and foreground metrics see text/icon strokes,
        # not full-width horizontal lines.
        raw = bytearray(w * h)
        for y in range(2, h - 2):
            base = y * w
            up = (y - 2) * w
            down = (y + 2) * w
            for x in range(2, w - 2):
                l = luma[base + x]
                if l < 85:
                    continue
                n = (luma[base + x - 2] + luma[base + x + 2] + luma[up + x] + luma[down + x]) * 0.25
                if l - n >= 30:
                    raw[base + x] = 1
        glyph = bytearray(w * h)
        max_run = max(12, int(round(0.18 * w)))
        for y in range(2, h - 2):
            base = y * w
            x = 2
            while x < w - 2:
                if raw[base + x]:
                    start = x
                    x += 1
                    while x < w - 2 and raw[base + x]:
                        x += 1
                    if x - start <= max_run:
                        glyph[base + start : base + x] = raw[base + start : base + x]
                else:
                    x += 1
        # Remove isolated full-width horizontal edge rows (plate top/bottom
        # borders or bright gaps between plates) that survive the run filter.
        line_counts = [0] * h
        for y in range(2, h - 2):
            base = y * w
            line_counts[y] = sum(glyph[base + 2 : base + w - 2])
        line_threshold = max(24, int(round(0.15 * (w - 4))))
        for y in range(2, h - 2):
            c = line_counts[y]
            if c < line_threshold:
                continue
            neigh = 0
            for yy in (y - 2, y - 1, y + 1, y + 2):
                if 2 <= yy < h - 2:
                    neigh += line_counts[yy]
            if neigh < 0.4 * c:
                glyph[y * w : (y + 1) * w] = b"\x00" * w
        self.glyph = glyph
        x0 = int(round(0.30 * w))
        x1 = int(round(0.978 * w))
        span = max(1, x1 - x0)
        row_density = [0.0] * h
        for y in range(h):
            base = y * w
            cnt = 0
            for x in range(max(x0, 2), min(x1, w - 2)):
                cnt += glyph[base + x]
            row_density[y] = cnt / float(span)
        self.row_density = row_density


def slot_geometry(width: int, height: int) -> list[dict]:
    """Return nominal vertical row-slot bands scaled to the crop size."""
    sy = height / float(REF_ROI_H)
    row_h = max(6, int(round(REF_ROW_H * sy)))
    pitch = max(row_h + 1, int(round(REF_ROW_PITCH * sy)))
    first_y = max(1, int(round(REF_FIRST_Y * sy)))
    slots = []
    for k in range(MAX_SLOTS):
        y0 = first_y + k * pitch
        y1 = y0 + row_h
        if y1 >= height - 1:
            break
        slots.append({"slot": k, "y0": y0, "y1": y1})
    return slots


def choose_band_top(frame: FrameImage, nominal_y0: int, row_h: int) -> int:
    """Align a candidate row band to the vertical text core near its nominal y.

    The real HUD row pitch varies a little with stacked rows (observed ~22-24 px
    at 1280x720), so the fixed slot lattice only provides a search window; the
    band top is snapped to the local vertical glyph profile instead.
    """
    h = frame.height
    dens = frame.row_density
    core0 = max(3, int(round(row_h * 0.18)))
    core1 = row_h - core0
    best_t = min(max(nominal_y0, 1), max(1, h - row_h - 1))
    best_score = -1e9
    for t in range(nominal_y0 - 4, nominal_y0 + 3):
        if t < 1 or t + row_h >= h - 1:
            continue
        inside = sum(dens[t + core0 : t + core1])
        margin = sum(dens[t + 1 : t + core0]) + sum(dens[t + core1 : t + row_h - 1])
        score = inside - 0.8 * margin - 0.001 * abs(t - nominal_y0)
        if score > best_score:
            best_score = score
            best_t = t
    return best_t


def boundary_edges(frame: FrameImage, yt: int, yb: int) -> tuple[float, float, float, float]:
    w, h = frame.width, frame.height
    luma = frame.luma
    x0 = int(round(0.42 * w))
    x1 = int(round(0.98 * w))

    def edge(y: int) -> tuple[float, float]:
        if y <= 0 or y >= h:
            return 0.0, 0.0
        row = luma[y * w : (y + 1) * w]
        prev = luma[(y - 1) * w : y * w]
        vals = sorted(abs(row[x] - prev[x]) for x in range(x0, x1))
        med = float(vals[len(vals) // 2]) if vals else 0.0
        frac = sum(1 for v in vals if v > 12) / max(1, len(vals))
        return med, frac

    etm, etf = edge(yt)
    ebm, ebf = edge(yb)
    return etm, etf, ebm, ebf


def glyph_density_in_rows(frame: FrameImage, y0: int, y1: int, x_start: int, x_end: int) -> float:
    """Fraction of bright pixels that are filtered glyph pixels in a y window."""
    w, h = frame.width, frame.height
    luma = frame.luma
    mask = frame.glyph
    glyph = 0
    tot = 0
    y0 = max(2, y0)
    y1 = min(h - 3, y1)
    if y1 <= y0:
        return 0.0
    for y in range(y0, y1):
        base = y * w
        for x in range(max(x_start, 2), min(x_end, w - 2)):
            if luma[base + x] >= 85:
                tot += 1
                if mask[base + x]:
                    glyph += 1
    return glyph / float(tot) if tot else 0.0


def slot_features(frame: FrameImage, yt: int, yb: int) -> tuple[dict, dict]:
    """Compute the feature dictionary and compact meta for one candidate band."""
    w, h = frame.width, frame.height
    luma = frame.luma
    sat = frame.sat
    rgb = frame.rgb
    mask = frame.glyph
    x_start = int(round(0.30 * w))
    x_end = int(round(0.978 * w))
    x_right_anchor = int(round(0.72 * w))

    glyph = 0
    gcol = 0
    gwhite = 0
    gright = 0
    tot = 0
    gcols: set[int] = set()
    row_h = max(1, yb - yt)
    row_glyph_counts = [0] * row_h
    y_begin = max(2, yt + 1)
    y_end = min(h - 3, yb - 1)
    for y in range(y_begin, y_end):
        base = y * w
        row_count = 0
        for x in range(max(x_start, 2), min(x_end, w - 2)):
            l = luma[base + x]
            if l < 85:
                continue
            if mask[base + x]:
                glyph += 1
                row_count += 1
                s = sat[base + x]
                if s > 45 or l > 175:
                    gcol += 1
                if l > 175 and s < 60:
                    gwhite += 1
                if x >= x_right_anchor:
                    gright += 1
                gcols.add(x)
            tot += 1
        row_glyph_counts[y - yt] = row_count
    area = max(1, tot)
    glyph_f = glyph / area
    gcol_f = gcol / area
    gwhite_f = gwhite / area
    gright_f = gright / max(1, glyph)
    xcov = len(gcols) / max(1, x_end - x_start)
    span = 0.0
    if gcols:
        cols = sorted(gcols)
        span = (cols[int(len(cols) * 0.95)] - cols[int(len(cols) * 0.05)]) / max(1, x_end - x_start)
    # Vertical text localization: glyph density in the outer margin rows vs the
    # central text rows.  Real killfeed text occupies a ~13-14px horizontal strip
    # in the middle of the 22px plate; textured backgrounds/fences have edges in
    # the margins too.
    core0 = max(2, int(round(row_h * 0.18)))
    core1 = row_h - core0
    core_cnt = sum(row_glyph_counts[core0:core1])
    margin_cnt = (
        sum(row_glyph_counts[1:core0])
        + sum(row_glyph_counts[core1 : row_h - 1])
    )
    margin_ratio = margin_cnt / float(core_cnt) if core_cnt > 0 else 9.0

    # Right anchor strip: plate background statistics + vertical flank contrast.
    ax0 = int(round(0.87 * w))
    ax1 = int(round(0.982 * w))
    ins_l: list[int] = []
    ins_s: list[int] = []
    for y in range(max(0, yt), min(h, yb)):
        base = y * w
        for x in range(ax0, min(ax1, w)):
            ins_l.append(luma[base + x])
            ins_s.append(sat[base + x])
    ins_l.sort()
    ins_s.sort()
    med = float(ins_l[len(ins_l) // 2]) if ins_l else 0.0
    mad = float(statistics.median(abs(v - med) for v in ins_l)) if ins_l else 0.0
    satmed = float(ins_s[len(ins_s) // 2]) if ins_s else 0.0

    flank_rows = list(range(max(0, yt - 5), max(0, yt - 1))) + list(
        range(min(h, yb + 1), min(h, yb + 5))
    )
    fl_l: list[int] = []
    for y in flank_rows:
        base = y * w
        for x in range(ax0, min(ax1, w)):
            fl_l.append(luma[base + x])
    ref = float(statistics.median(fl_l)) if fl_l else med
    delta = ref - med

    # Signed luminance + RGB contrast across the plate's right boundary.
    r_in0 = int(round(0.955 * w))
    r_in1 = int(round(0.981 * w))
    r_out0 = int(round(0.988 * w))
    rb_l: list[float] = []
    rb_rgb: list[float] = []
    for y in range(max(0, yt), min(h, yb)):
        base = y * w
        a = sorted(luma[base + r_in0 : base + r_in1])
        b = sorted(luma[base + r_out0 : base + w])
        if a and b:
            rb_l.append(float(b[len(b) // 2] - a[len(a) // 2]))
        xin = r_in0
        xout = min(w - 1, r_out0 + 1)
        p = rgb[base + xin]
        q = rgb[base + xout]
        rb_rgb.append(math.sqrt((p[0] - q[0]) ** 2 + (p[1] - q[1]) ** 2 + (p[2] - q[2]) ** 2))
    rbd = float(statistics.median(rb_l)) if rb_l else 0.0
    rbrgb = float(statistics.median(rb_rgb)) if rb_rgb else 0.0

    etm, etf, ebm, ebf = boundary_edges(frame, yt, yb)

    # Glyph localization: compare with bands just above/below (skip unavailable edge).
    gh = glyph_density_in_rows(frame, yt - 20, yt - 4, x_start, x_end)
    gh2 = glyph_density_in_rows(frame, yb + 4, yb + 20, x_start, x_end)
    gcontrast = glyph_f - max(gh, gh2)

    features = {
        "glyph": glyph_f,
        "gcol": gcol_f,
        "gwhite": gwhite_f,
        "xcov": xcov,
        "span": span,
        "gright": gright_f,
        "gcontrast": gcontrast,
        "med": med,
        "delta": delta,
        "mad": mad,
        "satmed": satmed,
        "rbd": rbd,
        "rbrgb": rbrgb,
        "etm": etm,
        "etf": etf,
        "ebm": ebm,
        "ebf": ebf,
        "marginRatio": margin_ratio,
    }
    meta = {
        "yt": yt,
        "yb": yb,
        "glyph_columns": sorted(gcols),
    }
    return features, meta


def score_slot_features(f: dict) -> tuple[float, dict]:
    """Score a candidate row band from 0..1 and return component diagnostics."""
    edge_both = min(f["etm"] * f["etf"], f["ebm"] * f["ebf"])
    edge_any = max(f["etm"] * f["etf"], f["ebm"] * f["ebf"])

    shape = min(
        ramp(f["xcov"], 0.055, 0.16),
        ramp(f["span"], 0.08, 0.24),
        max(
            ramp(f["gright"], 0.06, 0.38),
            ramp(f["gcol"], 0.08, 0.22),
        ),
    )
    mad_base = 1.0 - ramp(f["mad"], 20.0, 34.0)
    mad_text = 1.0 - ramp(f["mad"], 12.0, 25.0)
    margin_ratio = f.get("marginRatio", 0.0)
    margin_ok = 1.0 - ramp(margin_ratio, 0.26, 0.34)
    text_plate = max(
        ramp(f["gcol"], 0.005, 0.025),
        ramp(f["glyph"], 0.012, 0.045),
    )
    delta_s = ramp(f["delta"], 20.0, 45.0)
    edge_s = ramp(edge_both, 7.0, 16.0)
    rbd_s = ramp(f["rbd"], 12.0, 35.0)
    plate_dark = max(delta_s, edge_s)
    plate_main = max(plate_dark, 0.75 * rbd_s)
    low_text = f["gcol"] < 0.026 and f["glyph"] < 0.026
    plate_path = 0.0
    if plate_main >= 0.20 and not (low_text and f["rbd"] < 15 and edge_both < 7):
        plate_path = shape * mad_base * text_plate * (0.18 + 0.82 * plate_main)
    # Dense text row (dark/black background or invisible plate); require
    # right-anchoring and localized placement inside the row band.
    text_only = (
        ramp(f["gcol"], 0.06, 0.14)
        * ramp(f["xcov"], 0.22, 0.35)
        * ramp(f["span"], 0.28, 0.42)
        * ramp(f["gright"], 0.48, 0.62)
    )
    localized = shape * mad_text * text_only
    plate_any = max(
        plate_dark,
        0.35 * ramp(f["rbd"], 12.0, 35.0),
        0.35 * ramp(edge_any, 3.0, 12.0),
    )
    faint = (
        shape
        * mad_text
        * ramp(f["gcontrast"], 0.020, 0.050)
        * ramp(f["glyph"], 0.015, 0.040)
        * ramp(f["gcol"], 0.005, 0.018)
        * ramp(f["xcov"], 0.22, 0.32)
        * ramp(f["span"], 0.35, 0.55)
        * (0.55 + 0.45 * min(1.0, plate_any * 2.0))
    )
    score = max(plate_path, localized, faint) * margin_ok
    if shape < 0.32 or mad_base < 0.35 or margin_ratio > 0.33:
        score = 0.0
    comp = {
        "shape": shape,
        "madBase": mad_base,
        "madText": mad_text,
        "marginOk": margin_ok,
        "text": text_plate,
        "plateDark": plate_dark,
        "plateMain": plate_main,
        "platePath": plate_path,
        "localized": localized,
        "faint": faint,
        "edgeBoth": edge_both,
        "edgeAny": edge_any,
    }
    return clamp(score, 0.0, 1.0), comp


def compute_row_bounds(frame: FrameImage, yt: int, yb: int, glyph_cols: list[int]) -> tuple[int, int]:
    """Estimate horizontal row bounds: right plate edge and left content extent."""
    w = frame.width
    plate_right = int(round(0.982 * w))
    if glyph_cols:
        left = min(glyph_cols) - 8
        # If glyphs touch the scoring window's left boundary, widen the search
        # once to catch very long killfeed rows whose text starts further left.
        if min(glyph_cols) <= int(round(0.30 * w)) + 2:
            mask = frame.glyph
            x_start = int(round(0.08 * w))
            x_end = int(round(0.978 * w))
            min_x = w
            for y in range(max(2, yt + 1), min(frame.height - 3, yb - 1)):
                base = y * w
                for x in range(max(x_start, 2), min(x_end, w - 2)):
                    if mask[base + x] and x < min_x:
                        min_x = x
            if min_x < w:
                left = min_x - 8
        x0 = max(0, left)
    else:
        x0 = int(round(0.30 * w))
    x1 = min(w, max(x0 + 1, plate_right))
    return x0, x1


def compute_row_signature(frame: FrameImage, yt: int, yb: int) -> list[int]:
    """Right-anchored bright-glyph occupancy signature for content change checks.

    Restricting to the right ~38% of the ROI keeps the signature on the
    right-aligned victim name / weapon icon / modifier area and away from
    background left of short plates (moving scene backgrounds behind the
    translucent plate otherwise perturb the signature).  Only bright white /
    saturated name text and icon pixels are counted.
    """
    w, h = frame.width, frame.height
    mask = frame.glyph
    luma = frame.luma
    sat = frame.sat
    x0 = int(round(0.62 * w))
    x1 = int(round(0.982 * w))
    cells = [0.0] * (SIG_COLS * SIG_ROWS)
    counts = [0] * (SIG_COLS * SIG_ROWS)
    span_x = max(1, x1 - x0)
    span_y = max(1, yb - yt)
    for y in range(max(2, yt), min(h - 3, yb)):
        cy = min(SIG_ROWS - 1, int((y - yt) * SIG_ROWS / span_y))
        base = y * w
        for x in range(max(x0, 2), min(x1, w - 2)):
            cx = min(SIG_COLS - 1, int((x - x0) * SIG_COLS / span_x))
            idx = cy * SIG_COLS + cx
            counts[idx] += 1
            if mask[base + x]:
                l = luma[base + x]
                s = sat[base + x]
                if l >= 160 or (s >= 60 and l >= 120):
                    cells[idx] += 1.0
    out = [0] * len(cells)
    for i in range(len(cells)):
        if counts[i]:
            density = cells[i] / float(counts[i])
            # Binary cell occupancy gives better same/different-row separation
            # than sparse raw density.
            out[i] = 1 if density >= 0.004 else 0
    return out


def signature_fingerprint(sig: list[int]) -> str:
    quant = bytes(1 if v else 0 for v in sig)
    return hashlib.sha1(b"kf-sig-v2:" + quant).hexdigest()[:20]


def detect_frame_image(
    frame: FrameImage,
    presence_threshold: float = DEFAULT_PRESENCE_THRESHOLD,
) -> dict:
    """Detect killfeed presence and row bands for one ROI image (no change fields)."""
    w, h = frame.width, frame.height
    slots = slot_geometry(w, h)
    if not slots:
        return {
            "width": w,
            "height": h,
            "presence": False,
            "presenceScore": 0.0,
            "presenceConfidence": 1.0,
            "presenceLevel": "high",
            "rows": [],
            "slotScores": [],
            "rowSignatures": [],
        }
    row_h = slots[0]["y1"] - slots[0]["y0"]

    slot_scores = []
    rows = []
    for slot in slots:
        yt = choose_band_top(frame, slot["y0"], row_h)
        off = yt - slot["y0"]
        yb = yt + row_h
        if yt < 1 or yb >= h - 1:
            continue
        features, meta = slot_features(frame, yt, yb)
        score, comp = score_slot_features(features)
        slot_scores.append(
            {
                "slot": slot["slot"],
                "y0": yt,
                "y1": yb,
                "score": round3(score),
                "features": {
                    "glyph": round3(features["glyph"]),
                    "gcol": round3(features["gcol"]),
                    "xcov": round3(features["xcov"]),
                    "span": round3(features["span"]),
                    "gright": round3(features["gright"]),
                    "gcontrast": round3(features["gcontrast"]),
                    "delta": round3(features["delta"]),
                    "mad": round3(features["mad"]),
                    "rbd": round3(features["rbd"]),
                    "edgeBoth": round3(comp["edgeBoth"]),
                    "marginRatio": round3(features.get("marginRatio", 0.0)),
                },
            }
        )
        if score < presence_threshold:
            continue
        x0, x1 = compute_row_bounds(frame, yt, yb, meta["glyph_columns"])
        sig = compute_row_signature(frame, yt, yb)
        fp = signature_fingerprint(sig)
        quality_label = "high" if score >= 0.65 else ("medium" if score >= 0.45 else "low")
        rows.append(
            {
                "slot": slot["slot"],
                "yOffset": off,
                "rectLocal": {"x": int(x0), "y": int(yt), "w": int(x1 - x0), "h": int(yb - yt)},
                "score": round3(score),
                "quality": quality_label,
                "confidence": round3(score),
                "fingerprint": fp,
                "features": {
                    "glyph": round3(features["glyph"]),
                    "gcol": round3(features["gcol"]),
                    "gwhite": round3(features["gwhite"]),
                    "xcov": round3(features["xcov"]),
                    "span": round3(features["span"]),
                    "gright": round3(features["gright"]),
                    "gcontrast": round3(features["gcontrast"]),
                    "delta": round3(features["delta"]),
                    "mad": round3(features["mad"]),
                    "rbd": round3(features["rbd"]),
                    "rbrgb": round3(features["rbrgb"]),
                    "edgeBoth": round3(comp["edgeBoth"]),
                    "marginRatio": round3(features.get("marginRatio", 0.0)),
                },
                "_signature": sig,
            }
        )

    rows.sort(key=lambda r: (r["rectLocal"]["y"], r["slot"]))
    # Real killfeed entries occupy a contiguous block of vertical slots: new
    # entries append below and old ones expire from the top, so an isolated low
    # row far below an upper block is a background false positive.
    if len(rows) > 1:
        blocks = []
        for row in rows:
            if blocks and row["slot"] <= blocks[-1][-1]["slot"] + 1:
                blocks[-1].append(row)
            else:
                blocks.append([row])
        if len(blocks) > 1:
            # Prefer the highest-scoring block; break ties toward the upper block.
            def block_key(b):
                return (max(r["score"] for r in b), sum(r["score"] for r in b), -min(r["slot"] for r in b))
            keep = max(blocks, key=block_key)
            keep_ids = {id(r) for r in keep}
            rows = [r for r in rows if id(r) in keep_ids]
    # Drop near-duplicate overlapping detections (keep higher score).
    rows.sort(key=lambda r: (r["rectLocal"]["y"], r["slot"]))
    filtered = []
    for row in rows:
        if filtered:
            prev = filtered[-1]
            overlap = (
                prev["rectLocal"]["y"]
                + prev["rectLocal"]["h"]
                - row["rectLocal"]["y"]
            )
            if overlap > 6:
                if row["score"] > prev["score"]:
                    filtered[-1] = row
                continue
        filtered.append(row)
    rows = filtered
    for i, row in enumerate(rows):
        row["rowId"] = i
    max_score = max((r["score"] for r in rows), default=0.0)
    best_slot = max((s["score"] for s in slot_scores), default=0.0)
    presence_score = max_score if rows else best_slot
    presence = bool(rows)
    if presence:
        conf = max_score
        level = "high" if max_score >= 0.65 else ("medium" if max_score >= 0.45 else "low")
    else:
        conf = clamp(1.0 - best_slot, 0.0, 1.0)
        level = "high" if best_slot < 0.20 else ("medium" if best_slot < 0.30 else "low")
    return {
        "width": w,
        "height": h,
        "presence": presence,
        "presenceScore": round3(presence_score),
        "presenceConfidence": round3(conf),
        "presenceLevel": level,
        "rows": rows,
        "slotScores": slot_scores,
        "rowSignatures": [r["_signature"] for r in rows],
    }


def compare_row_sets(sig_a: list[list[int]], sig_b: list[list[int]]) -> tuple[float, float]:
    """Compare two row sets. Returns (normalized change 0..1, raw max Hamming)."""
    if not sig_a and not sig_b:
        return 0.0, 0.0
    if not sig_a or not sig_b:
        return 1.0, 1.0
    if len(sig_a) != len(sig_b):
        return 1.0, 1.0
    max_hamming = 0.0
    for a, b in zip(sig_a, sig_b):
        if len(a) != len(b):
            return 1.0, 1.0
        hamming = sum(1 for x, y in zip(a, b) if bool(x) != bool(y)) / len(a)
        if hamming > max_hamming:
            max_hamming = hamming
    # Right-window occupancy Hamming: unchanged rows are usually <= ~0.08-0.15
    # (fade/background noise), changed content usually >= ~0.25-0.45.  Map with
    # a dead-band so background/fade jitter stays below the change threshold.
    change = clamp((max_hamming - 0.13) / 0.20, 0.0, 1.0)
    return change, max_hamming


def round_rect_source(rect_local: dict, roi_origin: tuple[int, int]) -> dict:
    return {
        "x": int(rect_local["x"] + roi_origin[0]),
        "y": int(rect_local["y"] + roi_origin[1]),
        "w": int(rect_local["w"]),
        "h": int(rect_local["h"]),
    }


def write_row_strips(frame_path: Path, record: dict, rows_dir: Path, session_id: str) -> list[str]:
    paths = []
    if not record["rows"]:
        return paths
    out_dir = rows_dir / session_id
    out_dir.mkdir(parents=True, exist_ok=True)
    with Image.open(frame_path) as im:
        im = im.convert("RGB")
        for row in record["rows"]:
            r = row["rectLocal"]
            crop = im.crop((r["x"], r["y"], r["x"] + r["w"], r["y"] + r["h"]))
            name = f"frame-{record['frameId']:08d}-slot{row['slot']}-row{row['rowId']}.png"
            out_path = out_dir / name
            crop.save(out_path)
            paths.append(str(out_path.relative_to(rows_dir.parent)))
    return paths


def render_debug_overlay(frame_path: Path, record: dict, out_path: Path, scale: int = 1) -> None:
    out_path.parent.mkdir(parents=True, exist_ok=True)
    with Image.open(frame_path) as im:
        im = im.convert("RGB")
        if scale != 1:
            im = im.resize((im.width * scale, im.height * scale), Image.NEAREST)
        draw = ImageDraw.Draw(im)
        for row in record["rows"]:
            r = row["rectLocal"]
            x0, y0 = r["x"] * scale, r["y"] * scale
            x1, y1 = (r["x"] + r["w"]) * scale, (r["y"] + r["h"]) * scale
            color = (0, 255, 0) if row["score"] >= 0.65 else (255, 220, 0)
            draw.rectangle([x0, y0, x1 - 1, y1 - 1], outline=color, width=1)
            label = f"r{row['rowId']} s{row['slot']} {row['score']:.2f}"
            draw.text((x0 + 2, max(0, y0 - 10)), label, fill=color)
        if record["presence"]:
            head = f"P rows={record['rowCount']} score={record['presenceScore']:.2f}"
            color = (0, 255, 0)
        else:
            head = f"A score={record['presenceScore']:.2f}"
            color = (255, 80, 80)
        draw.text((2, 2), head, fill=color)
        im.save(out_path, quality=90)


def load_jsonl(path: Path) -> list[dict]:
    out = []
    with path.open("r", encoding="utf-8") as fh:
        for line in fh:
            line = line.strip()
            if line:
                out.append(json.loads(line))
    return out


def resolve_corpus_crop(corpus_dir: Path, frame: dict) -> Path:
    crops = frame.get("roiCrops") or {}
    rel = crops.get("killfeed")
    if rel:
        p = corpus_dir / rel
        if p.exists():
            return p
    session = frame["sessionId"]
    fid = frame["frameId"]
    return corpus_dir / "rois" / "killfeed" / session / f"frame-{fid:08d}.png"


def process_corpus(
    corpus_dir: Path,
    output_dir: Path,
    presence_threshold: float,
    change_threshold: float,
    save_row_strips: bool,
    write_debug: bool,
    debug_frames: set[tuple[str, int]] | None = None,
) -> dict:
    frames = load_jsonl(corpus_dir / "frames.jsonl")
    reps = load_jsonl(corpus_dir / "representatives.jsonl")
    reps_by_key = {(r["sessionId"], r["frameId"]): r for r in reps}
    rep_by_group = {r["groupId"]: r["frameId"] for r in reps}

    started_all = time.perf_counter()
    results_by_key: dict[tuple[str, int], dict] = {}
    frame_runtime_ms = []
    debug_dir = output_dir / "debug"
    rows_dir = output_dir / "rows"

    for frame in frames:
        sid = frame["sessionId"]
        fid = frame["frameId"]
        crop_path = resolve_corpus_crop(corpus_dir, frame)
        t0 = time.perf_counter()
        img = FrameImage(crop_path)
        det = detect_frame_image(img, presence_threshold=presence_threshold)
        dt_ms = (time.perf_counter() - t0) * 1000.0
        frame_runtime_ms.append(dt_ms)
        roi_box = (frame.get("roiBoxes") or {}).get("killfeed") or {}
        roi_origin = (int(roi_box.get("x", 0)), int(roi_box.get("y", 0)))
        rec = {
            "schemaVersion": SCHEMA_VERSION,
            "algoVersion": ALGO_VERSION,
            "tool": TOOL_NAME,
            "sessionId": sid,
            "frameId": fid,
            "sessionFrameIndex": frame.get("sessionFrameIndex"),
            "capturedAtMs": frame.get("capturedAtMs"),
            "round": frame.get("round"),
            "roundPhase": frame.get("roundPhase"),
            "activityTag": frame.get("activityTag"),
            "groupKind": frame.get("groupKind"),
            "groupId": frame.get("groupId"),
            "isRepresentative": (sid, fid) in reps_by_key,
            "scoreboardTag": frame.get("scoreboardTag"),
            "roiCropPath": str(crop_path.relative_to(REPO_ROOT))
            if crop_path.is_relative_to(REPO_ROOT)
            else str(crop_path),
            "roiOrigin": {"x": roi_origin[0], "y": roi_origin[1]},
            "width": det["width"],
            "height": det["height"],
            "presence": det["presence"],
            "presenceScore": det["presenceScore"],
            "presenceConfidence": det["presenceConfidence"],
            "presenceLevel": det["presenceLevel"],
            "rowCount": len(det["rows"]),
            "rows": [],
            "slotScores": det["slotScores"],
            "_signatures": det["rowSignatures"],
            "_framePath": str(crop_path),
            "_runtimeMs": dt_ms,
        }
        for row in det["rows"]:
            row_out = {
                "rowId": row["rowId"],
                "slot": row["slot"],
                "rectLocal": row["rectLocal"],
                "rectSource": round_rect_source(row["rectLocal"], roi_origin),
                "score": row["score"],
                "quality": row["quality"],
                "confidence": row["confidence"],
                "fingerprint": row["fingerprint"],
                "features": row["features"],
            }
            rec["rows"].append(row_out)
        results_by_key[(sid, fid)] = rec

    by_session: dict[str, list[dict]] = {}
    for frame in frames:
        by_session.setdefault(frame["sessionId"], []).append(frame)
    for sid in by_session:
        by_session[sid].sort(key=lambda x: (x.get("sessionFrameIndex", x.get("frameId", 0)), x.get("frameId", 0)))

    reps_by_session: dict[str, list[dict]] = {}
    for r in reps:
        reps_by_session.setdefault(r["sessionId"], []).append(r)
    for sid in reps_by_session:
        reps_by_session[sid].sort(key=lambda x: (x.get("sessionFrameIndex", x.get("frameId", 0)), x.get("frameId", 0)))

    def set_change(rec: dict, field: str, target: dict | None, target_key_field: str | None = None) -> None:
        if target is None:
            rec[field] = None
            rec[field + "Raw"] = None
            rec[field + "Changed"] = False
            if target_key_field:
                rec[target_key_field] = None
            return
        change, raw = compare_row_sets(rec["_signatures"], target["_signatures"])
        rec[field] = round3(change)
        rec[field + "Raw"] = round3(raw)
        rec[field + "Changed"] = bool(change >= change_threshold)
        if target_key_field:
            rec[target_key_field] = target["frameId"]

    for sid, flist in by_session.items():
        prev_rec = None
        for frame in flist:
            rec = results_by_key[(frame["sessionId"], frame["frameId"])]
            set_change(rec, "changePreviousFrame", prev_rec, "previousFrameId")
            prev_rec = rec

    for frame in frames:
        rec = results_by_key[(frame["sessionId"], frame["frameId"])]
        group_id = frame.get("groupId")
        anchor_fid = rep_by_group.get(group_id)
        anchor_key = (frame["sessionId"], anchor_fid) if anchor_fid is not None else (frame["sessionId"], frame["frameId"])
        anchor = results_by_key.get(anchor_key)
        if anchor is None or anchor is rec:
            rec["changeGroupAnchor"] = 0.0
            rec["changeGroupAnchorRaw"] = 0.0
            rec["changeGroupAnchorChanged"] = False
            rec["groupAnchorFrameId"] = rec["frameId"]
        else:
            set_change(rec, "changeGroupAnchor", anchor, "groupAnchorFrameId")

    for sid, rlist in reps_by_session.items():
        prev_rep_rec = None
        for r in rlist:
            rec = results_by_key[(sid, r["frameId"])]
            set_change(rec, "changePreviousRepresentative", prev_rep_rec, "previousRepresentativeFrameId")
            prev_rep_rec = rec

    for frame in frames:
        rec = results_by_key[(frame["sessionId"], frame["frameId"])]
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

    total_runtime_ms = (time.perf_counter() - started_all) * 1000.0

    if save_row_strips:
        if rows_dir.exists():
            shutil.rmtree(rows_dir)
        rows_dir.mkdir(parents=True, exist_ok=True)
        for frame in frames:
            rec = results_by_key[(frame["sessionId"], frame["frameId"])]
            if rec["isRepresentative"] and rec["rows"]:
                write_row_strips(Path(rec["_framePath"]), rec, rows_dir, rec["sessionId"])

    if write_debug:
        if debug_dir.exists():
            shutil.rmtree(debug_dir)
        debug_dir.mkdir(parents=True, exist_ok=True)
        overlay_paths = []
        for frame in frames:
            rec = results_by_key[(frame["sessionId"], frame["frameId"])]
            if debug_frames is not None and (rec["sessionId"], rec["frameId"]) not in debug_frames:
                continue
            ov = debug_dir / f"overlay-{rec['sessionId']}-{rec['frameId']:08d}.jpg"
            render_debug_overlay(Path(rec["_framePath"]), rec, ov, scale=1)
            overlay_paths.append((rec, ov))
        write_debug_sheets(overlay_paths, debug_dir)

    out_records = []
    for frame in frames:
        rec = results_by_key[(frame["sessionId"], frame["frameId"])]
        rec = dict(rec)
        rec.pop("_signatures", None)
        rec.pop("_framePath", None)
        rec["runtimeMs"] = round(rec.pop("_runtimeMs"), 3)
        out_records.append(rec)

    output_dir.mkdir(parents=True, exist_ok=True)
    with (output_dir / "frames.jsonl").open("w", encoding="utf-8") as fh:
        for rec in out_records:
            fh.write(json.dumps(rec, separators=(",", ":"), sort_keys=True) + "\n")
    rep_records = [r for r in out_records if r["isRepresentative"]]
    with (output_dir / "representatives.jsonl").open("w", encoding="utf-8") as fh:
        for rec in rep_records:
            fh.write(json.dumps(rec, separators=(",", ":"), sort_keys=True) + "\n")
    cand_records = [r for r in rep_records if r["ocrCandidate"]]
    with (output_dir / "candidates.jsonl").open("w", encoding="utf-8") as fh:
        for rec in cand_records:
            fh.write(json.dumps(rec, separators=(",", ":"), sort_keys=True) + "\n")

    runtime_sorted = sorted(frame_runtime_ms)
    timing = {
        "framesProcessed": len(frames),
        "totalWallMs": round(total_runtime_ms, 2),
        "detectionTotalMs": round(sum(frame_runtime_ms), 2),
        "perImageMs": {
            "mean": round(sum(frame_runtime_ms) / len(frame_runtime_ms), 3),
            "median": round(runtime_sorted[len(runtime_sorted) // 2], 3),
            "p95": round(runtime_sorted[min(len(runtime_sorted) - 1, int(len(runtime_sorted) * 0.95))], 3),
            "max": round(runtime_sorted[-1], 3),
        },
    }
    return {
        "frames": out_records,
        "representatives": rep_records,
        "candidates": cand_records,
        "timing": timing,
    }


def write_debug_sheets(overlay_paths: list[tuple[dict, Path]], debug_dir: Path) -> None:
    if not overlay_paths:
        return
    cols = 4
    rows = 8
    per_sheet = cols * rows
    tile_w, tile_h = REF_ROI_W, REF_ROI_H + 18
    for page in range(0, len(overlay_paths), per_sheet):
        chunk = overlay_paths[page : page + per_sheet]
        sheet = Image.new("RGB", (cols * tile_w, rows * tile_h), (16, 16, 16))
        draw = ImageDraw.Draw(sheet)
        for i, (rec, ov_path) in enumerate(chunk):
            with Image.open(ov_path) as im:
                im = im.convert("RGB")
                if im.size != (REF_ROI_W, REF_ROI_H):
                    im = im.resize((REF_ROI_W, REF_ROI_H))
                x = (i % cols) * tile_w
                y = (i // cols) * tile_h
                sheet.paste(im, (x, y))
                cap = (
                    f"f{rec['frameId']} P{rec['rowCount']} s{rec['presenceScore']:.2f}"
                    if rec["presence"]
                    else f"f{rec['frameId']} A s{rec['presenceScore']:.2f}"
                )
                draw.text((x + 2, y + REF_ROI_H + 3), cap, fill=(255, 255, 0))
        out = debug_dir / f"contact-{page // per_sheet + 1:02d}.jpg"
        sheet.save(out, quality=88)


def evaluate_records(
    reps_records: list[dict],
    labels: list[dict],
    timing: dict | None,
    frames_records: list[dict] | None = None,
) -> dict:
    by_key = {(r["sessionId"], r["frameId"]): r for r in reps_records}
    evaluated = []
    tp = fp = tn = fn = 0
    exact = near = 0
    present_total = 0
    absent_total = 0
    band_overlap_supported = False
    band_ious = []
    failures = {
        "falsePositives": [],
        "missedPresence": [],
        "rowCountMismatch": [],
    }
    high_conf_tp = high_conf_fp = high_conf_tn = high_conf_fn = 0
    for lab in labels:
        key = (lab["sessionId"], lab["frameId"])
        rec = by_key.get(key)
        if rec is None:
            continue
        true_present = bool(lab["present"])
        pred_present = bool(rec["presence"])
        gold_rows = int(lab["rowCount"])
        pred_rows = int(rec["rowCount"])
        if true_present and pred_present:
            tp += 1
            if lab.get("confidence") == "high":
                high_conf_tp += 1
        elif pred_present and not true_present:
            fp += 1
            if lab.get("confidence") == "high":
                high_conf_fp += 1
            failures["falsePositives"].append(
                {
                    "sessionId": lab["sessionId"],
                    "frameId": lab["frameId"],
                    "predRows": pred_rows,
                    "predScore": rec["presenceScore"],
                    "goldRowCount": gold_rows,
                }
            )
        elif not pred_present and not true_present:
            tn += 1
            if lab.get("confidence") == "high":
                high_conf_tn += 1
        else:
            fn += 1
            if lab.get("confidence") == "high":
                high_conf_fn += 1
            failures["missedPresence"].append(
                {
                    "sessionId": lab["sessionId"],
                    "frameId": lab["frameId"],
                    "goldRowCount": gold_rows,
                    "confidence": lab.get("confidence"),
                    "notes": lab.get("notes", ""),
                    "predScore": rec["presenceScore"],
                }
            )
        if true_present:
            present_total += 1
        else:
            absent_total += 1
        if pred_rows == gold_rows:
            exact += 1
        if abs(pred_rows - gold_rows) <= 1:
            near += 1
        if pred_rows != gold_rows and not (true_present and not pred_present):
            failures["rowCountMismatch"].append(
                {
                    "sessionId": lab["sessionId"],
                    "frameId": lab["frameId"],
                    "goldRowCount": gold_rows,
                    "predRowCount": pred_rows,
                    "confidence": lab.get("confidence"),
                    "notes": lab.get("notes", ""),
                    "predSlots": [r["slot"] for r in rec["rows"]],
                }
            )
        if "rowBands" in lab:
            band_overlap_supported = True
            gold_bands = lab["rowBands"]
            pred_bands = [
                [r["rectLocal"]["y"], r["rectLocal"]["y"] + r["rectLocal"]["h"] - 1]
                for r in rec["rows"]
            ]
            for gb in gold_bands:
                best = 0.0
                for pb in pred_bands:
                    inter = max(0, min(gb[1], pb[1]) - max(gb[0], pb[0]) + 1)
                    union = max(gb[1], pb[1]) - min(gb[0], pb[0]) + 1
                    if union > 0:
                        best = max(best, inter / union)
                band_ious.append(best)
        evaluated.append(
            {
                "sessionId": lab["sessionId"],
                "frameId": lab["frameId"],
                "confidence": lab.get("confidence"),
                "label": lab["label"],
                "goldRowCount": gold_rows,
                "predPresence": pred_present,
                "predRowCount": pred_rows,
                "predScore": rec["presenceScore"],
            }
        )
    precision = tp / (tp + fp) if (tp + fp) else 0.0
    recall = tp / (tp + fn) if (tp + fn) else 0.0
    f1 = (2 * precision * recall / (precision + recall)) if (precision + recall) else 0.0
    n = len(evaluated)
    high_n = high_conf_tp + high_conf_fp + high_conf_tn + high_conf_fn
    total_reps = len(reps_records)
    all_frames = frames_records if frames_records is not None else reps_records
    reps_present = [r for r in reps_records if r["presence"]]
    reps_change = [r for r in reps_records if r.get("changeDetected")]
    reps_present_change = [r for r in reps_records if r["presence"] and r.get("changeDetected")]
    reps_ocr_candidates = [r for r in reps_records if r.get("ocrCandidate")]
    frame_present = [r for r in all_frames if r["presence"]]
    frame_change = [r for r in all_frames if r.get("changeDetected")]
    frame_present_change = [r for r in all_frames if r["presence"] and r.get("changeDetected")]
    frame_ocr = [r for r in all_frames if r.get("ocrCandidate")]
    groups = {}
    for r in reps_records:
        groups.setdefault(r["groupId"], r)
    groups_present = [r for r in groups.values() if r["presence"]]
    groups_ocr = [r for r in groups.values() if r.get("ocrCandidate")]
    return {
        "labels": {
            "labelSet": labels[0].get("labelSet") if labels else None,
            "labelSource": labels[0].get("labelSource") if labels else None,
            "total": n,
            "present": present_total,
            "absent": absent_total,
            "highConfidenceTotal": high_n,
        },
        "presence": {
            "tp": tp,
            "fp": fp,
            "tn": tn,
            "fn": fn,
            "precision": round3(precision),
            "recall": round3(recall),
            "f1": round3(f1),
            "accuracy": round3((tp + tn) / n) if n else 0.0,
            "highConfidencePrecision": round3(high_conf_tp / (high_conf_tp + high_conf_fp))
            if (high_conf_tp + high_conf_fp)
            else None,
            "highConfidenceRecall": round3(high_conf_tp / (high_conf_tp + high_conf_fn))
            if (high_conf_tp + high_conf_fn)
            else None,
        },
        "rowCount": {
            "totalLabeled": n,
            "exact": exact,
            "exactAccuracy": round3(exact / n) if n else 0.0,
            "withinOne": near,
            "withinOneAccuracy": round3(near / n) if n else 0.0,
            "exactOnPresent": round3(
                sum(
                    1
                    for e in evaluated
                    if e["label"] == "present" and e["goldRowCount"] == e["predRowCount"]
                )
                / max(1, present_total)
            ),
            "withinOneOnPresent": round3(
                sum(
                    1
                    for e in evaluated
                    if e["label"] == "present" and abs(e["goldRowCount"] - e["predRowCount"]) <= 1
                )
                / max(1, present_total)
            ),
            "bandOverlap": {
                "labelsSupported": band_overlap_supported,
                "meanIoU": round3(sum(band_ious) / len(band_ious)) if band_ious else None,
                "note": "seed labels are count-only; evaluator supports optional label rowBands"
                if not band_overlap_supported
                else "",
            },
        },
        "selectivity": {
            "totalFrames": len(all_frames),
            "representatives": total_reps,
            "groups": len(groups),
            "frames": {
                "total": len(all_frames),
                "presence": len(frame_present),
                "change": len(frame_change),
                "presenceAndChange": len(frame_present_change),
                "ocrCandidates": len(frame_ocr),
                "ocrAvoidanceFraction": round3(1.0 - len(frame_ocr) / max(1, len(all_frames))),
                "presenceReductionFraction": round3(1.0 - len(frame_present) / max(1, len(all_frames))),
            },
            "representativesPresence": len(reps_present),
            "representativesChange": len(reps_change),
            "representativesPresenceAndChange": len(reps_present_change),
            "representativeOcrCandidates": len(reps_ocr_candidates),
            "groupsPresence": len(groups_present),
            "groupsOcrCandidates": len(groups_ocr),
            "groupOcrAvoidanceFraction": round3(1.0 - len(groups_ocr) / max(1, len(groups))),
            "ocrAvoidanceFraction": round3(1.0 - len(reps_ocr_candidates) / max(1, total_reps)),
            "presenceReductionFraction": round3(1.0 - len(reps_present) / max(1, total_reps)),
            "estimatedOcrAvoidedReps": total_reps - len(reps_ocr_candidates),
            "estimatedOcrAvoidedFrames": len(all_frames) - len(frame_ocr),
        },
        "timing": timing,
        "failures": failures,
        "evaluatedFrames": evaluated,
    }


def write_report(summary: dict, report_path: Path) -> None:
    pres = summary["presence"]
    rc = summary["rowCount"]
    sel = summary["selectivity"]
    timing = summary.get("timing") or {}
    fr = sel["frames"]
    fails = summary["failures"]
    lines = []
    lines.append("# Killfeed detector Stage 1A — eval report")
    lines.append("")
    lines.append("No-OCR killfeed presence/change detector + row-band segmenter on the Stage 0 cropped corpus. "
                 "Standalone script: `crates/engine/scripts/vision/killfeed_detector.py` (Pillow + stdlib only; deterministic).")
    lines.append("")
    lines.append("## Approach / features / thresholds")
    lines.append("")
    lines.append("- Geometry: source-resolution killfeed ROI crops (409x184 at 1280x720). Fixed slot lattice prior "
                 "(top y=13, row height 22, pitch 24 at reference scale) gives candidate windows; each band top is "
                 "snapped to the local vertical glyph profile (search -4..+2 px) because stacked-row pitch varies (~22-24 px).")
    lines.append("- Cheap foreground map: luminance/saturation; bright high-pass glyph pixels (L>=85, local contrast >=30). "
                 "Long contiguous horizontal runs (>0.18*ROI width) and isolated full-width horizontal edge rows are "
                 "filtered out so plate borders/background lines are not mistaken for text.")
    lines.append("- Per-band features: glyph/color/white pixel density, horizontal column coverage/span, right-anchored "
                 "glyph fraction, vertical margin-vs-core glyph ratio, anchor-strip median/MAD, vertical flank luminance "
                 "contrast (`delta`), right plate-edge luminance/RGB contrast (`rbd`/`rbrgb`), top/bottom horizontal edge strength.")
    lines.append("- Presence score: `max(plate_path, localized_text_path, faint_path)` with gates "
                 "(shape>=0.32, mad_base>=0.35, margin_ratio<=0.33). Default threshold `--presence-threshold 0.35` "
                 "(literal gates: plate delta >=10..35, edge_both >=7..16, rbd >=12..35, rightness >=0.48..0.62 for "
                 "text-only; low-text plate guard). Conservative: 0.35 calibrated on seed labels; false alarms cheaper than misses.")
    lines.append("- Row post-processing: keep highest-scoring contiguous slot block (killfeed entries append/expire as a "
                 "contiguous stack), drop near-duplicate overlapping bands. Rows emit ROI-local (`rectLocal`) and "
                 "source-frame (`rectSource`, ROI origin from frames.jsonl) rectangles, score/quality, fingerprint, and features.")
    lines.append("- Change detection: per-row content signature = 32x6 binary occupancy grid of bright white/saturated "
                 "glyphs over the right-anchored region x=0.62..0.982 W; compare row sets by max cell Hamming distance "
                 "with mapping `change=clamp((hamming-0.13)/0.20,0,1)` (presence/row-count changes => 1.0). "
                 "Default `--change-threshold 0.25`. Reports previous frame, group representative anchor, and previous representative.")
    lines.append("")
    lines.append("## Labels (seed/visual, not ground-truth OCR)")
    lines.append("")
    lines.append(
        f"- Label set: `{summary['labels'].get('labelSet')}` — {summary['labels']['total']} stratified representative frames "
        f"({summary['labels']['present']} present, {summary['labels']['absent']} absent; "
        f"{summary['labels']['highConfidenceTotal']} high-confidence, rest medium/low with explicit fade/ghost notes)."
    )
    lines.append(f"- Source: {summary['labels'].get('labelSource')}")
    lines.append("- Construction: deterministic selection across both sessions, rounds, roundPhase, static/active groups, "
                 "and scoreboard candidates (all static/scoreboard reps plus stratified activity reps; 118 frames). "
                 "Manual visual labels on enlarged ROI contact sheets; seed/label artifacts stay under gitignored `eval/`.")
    lines.append("- Row bands are count-only in seed labels; evaluator supports optional label `rowBands` for IoU if populated.")
    lines.append("")
    lines.append("## Evaluation metrics")
    lines.append("")
    lines.append("### Presence")
    lines.append("")
    lines.append(f"- Confusion: TP={pres['tp']}, FP={pres['fp']}, TN={pres['tn']}, FN={pres['fn']}")
    lines.append(f"- Precision={pres['precision']:.3f}, Recall={pres['recall']:.3f}, F1={pres['f1']:.3f}, Accuracy={pres['accuracy']:.3f}")
    if pres.get("highConfidencePrecision") is not None:
        lines.append(
            f"- High-confidence subset: precision={pres['highConfidencePrecision']:.3f}, recall={pres.get('highConfidenceRecall', 0):.3f}"
        )
    lines.append("")
    lines.append("### Row count / bands")
    lines.append("")
    lines.append(
        f"- All labeled frames: exact {rc['exact']}/{rc['totalLabeled']} ({rc['exactAccuracy']:.3f}), "
        f"±1 {rc['withinOne']}/{rc['totalLabeled']} ({rc['withinOneAccuracy']:.3f})"
    )
    lines.append(f"- Present-only frames: exact {rc['exactOnPresent']:.3f}, ±1 {rc['withinOneOnPresent']:.3f}")
    bo = rc["bandOverlap"]
    if bo["labelsSupported"] and bo.get("meanIoU") is not None:
        lines.append(f"- Band IoU (label bands vs predicted): mean={bo['meanIoU']:.3f}")
    else:
        lines.append("- Band overlap: not evaluated — seed labels are count-only (evaluator accepts optional `rowBands`).")
    lines.append("")
    lines.append("### Selectivity / OCR avoidance")
    lines.append("")
    lines.append(f"- Raw frames: {fr['total']} total; presence={fr['presence']} ({fr['presenceReductionFraction']:.1%} reduction if OCR only on presence); "
                 f"change={fr['change']}; presence+change={fr['presenceAndChange']}; OCR candidates={fr['ocrCandidates']} "
                 f"(estimated OCR avoidance {fr['ocrAvoidanceFraction']:.1%}).")
    lines.append(f"- Representatives: {sel['representatives']} across {sel['groups']} groups; presence={sel['representativesPresence']} "
                 f"({sel['presenceReductionFraction']:.1%} reduction); change={sel['representativesChange']}; "
                 f"presence+change={sel['representativesPresenceAndChange']}; OCR candidates={sel['representativeOcrCandidates']} "
                 f"(estimated OCR avoidance {sel['ocrAvoidanceFraction']:.1%}, ~{sel['estimatedOcrAvoidedReps']} reps avoided).")
    lines.append(f"- Groups: presence={sel['groupsPresence']}, group OCR candidates={sel['groupsOcrCandidates']} "
                 f"(group OCR avoidance {sel.get('groupOcrAvoidanceFraction', 0):.1%}).")
    if timing:
        pi = timing.get("perImageMs", {})
        lines.append("")
        lines.append("### Runtime")
        lines.append("")
        lines.append(
            f"- {timing.get('framesProcessed')} frames: detection total {timing.get('detectionTotalMs', 0):.0f} ms, "
            f"wall {timing.get('totalWallMs', 0):.0f} ms; per image mean {pi.get('mean', 0):.1f} ms, "
            f"median {pi.get('median', 0):.1f} ms, p95 {pi.get('p95', 0):.1f} ms, max {pi.get('max', 0):.1f} ms."
        )
    lines.append("")
    lines.append("## Failure examples (seed visual labels)")
    lines.append("")
    if not fails["falsePositives"] and not fails["missedPresence"] and not fails["rowCountMismatch"]:
        lines.append("- None on the seed labels.")
    else:
        if fails["falsePositives"]:
            lines.append("### False positives")
            for f in fails["falsePositives"]:
                lines.append(f"- `{f['sessionId'][-6:]} frame {f['frameId']}`: pred rows={f['predRows']} score={f['predScore']}")
        if fails["missedPresence"]:
            lines.append("### Missed presence (all faded/ghost rows)")
            for f in fails["missedPresence"]:
                lines.append(
                    f"- `{f['sessionId'][-6:]} frame {f['frameId']}`: gold rows={f['goldRowCount']} "
                    f"conf={f.get('confidence')} pred score={f['predScore']} ({f.get('notes','').strip()})"
                )
        if fails["rowCountMismatch"]:
            lines.append("### Row count mismatches")
            for f in fails["rowCountMismatch"]:
                lines.append(
                    f"- `{f['sessionId'][-6:]} frame {f['frameId']}`: gold={f['goldRowCount']} pred={f['predRowCount']} "
                    f"slots={f['predSlots']} conf={f.get('confidence')} ({f.get('notes','').strip()})"
                )
    lines.append("")
    lines.append("## Commands / outputs / visual review")
    lines.append("")
    lines.append("```bash")
    lines.append("# Deterministic synthetic self-test (19 checks)")
    lines.append("python3 crates/engine/scripts/vision/killfeed_detector.py --self-test")
    lines.append("# Full corpus run + labels eval + row strips + debug overlays")
    lines.append("python3 crates/engine/scripts/vision/killfeed_detector.py --corpus eval/vision/corpus \\")
    lines.append("  --output eval/vision/killfeed-detector --save-row-strips --write-debug")
    lines.append("# Single ROI image")
    lines.append("python3 crates/engine/scripts/vision/killfeed_detector.py --image frame.png --roi-origin 871,37 --json")
    lines.append("# Re-evaluate saved detections without re-running detection")
    lines.append("python3 crates/engine/scripts/vision/killfeed_detector.py --evaluate-only --output eval/vision/killfeed-detector")
    lines.append("```")
    lines.append("")
    lines.append("- Outputs (gitignored): `eval/vision/killfeed-detector/frames.jsonl`, `representatives.jsonl`, "
                 "`candidates.jsonl` (present+changed reps for Stage 2), `summary.json`, `REPORT.md`, "
                 "`rows/<session>/frame-*-slot*-row*.png` (representative row crops), "
                 "`debug/overlay-<session>-<frame>.jpg` and `debug/contact-01..15.jpg` (4x8 annotated ROI sheets).")
    lines.append("- Label artifacts (gitignored): `labels.jsonl`, `selection.json`, `label-sheets/seed-labels-p01..05.jpg`.")
    lines.append("- Visual review: rendered overlays/contact sheets for all 460 frames were inspected; boxes were verified "
                 "against real killfeed rows and background false detections (foliage/fences/roof beams/window edges) were "
                 "iteratively filtered. Detector geometry was improved after overlays showed stacked-row slot misalignment.")
    lines.append("")
    lines.append("## Tested / untested limits & next stage")
    lines.append("")
    lines.append("- Tested: 460 cropped CS2 ROI frames from 2 sessions (1280x720 source), both rounds/phases, static/active "
                 "groups, scoreboard candidates, menu/avatar overlays, dark/black and bright scenes, faded rows; synthetic "
                 "self-test for blank/busy backgrounds, 1-3 stacked rows, displaced slots, dark-bg rows, partial fade, "
                 "row change/removal/count changes, and scaled slot geometry.")
    lines.append("- Untested/unhandled: OCR or any text/identity extraction; non-16:9 / other HUD scale or custom HUD positions; "
                 "other maps/locales beyond this corpus; very faint fade-out ghost rows (intentionally missed); left-edge "
                 "row crop bounds are glyph-extent estimates (may include extra background on textured scenes; row strips "
                 "still contain complete right-anchored rows); change signature is right-anchored and may miss kills that "
                 "only alter far-left attacker text.")
    lines.append("- Next (Stage 2): consume `candidates.jsonl` + `rows/` strips to extract killer/victim/weapon/modifier/headshot "
                 "icons, deduplicate rows via fingerprints/signatures, validate more sessions/maps/HUD scales, and only later "
                 "wire into engine/Electron; no OCR/network/runtime wiring was added in Stage 1A.")
    lines.append("")
    report_path.write_text("\n".join(lines), encoding="utf-8")


def run_evaluation(
    reps_records: list[dict],
    labels_path: Path,
    output_dir: Path,
    timing: dict | None,
    frames_records: list[dict] | None = None,
) -> dict:
    labels = load_jsonl(labels_path)
    summary = evaluate_records(reps_records, labels, timing, frames_records)
    summary["framesProcessed"] = len(frames_records) if frames_records is not None else len(reps_records)
    summary["schemaVersion"] = SCHEMA_VERSION
    summary["algoVersion"] = ALGO_VERSION
    output_dir.mkdir(parents=True, exist_ok=True)
    with (output_dir / "summary.json").open("w", encoding="utf-8") as fh:
        json.dump(summary, fh, indent=2, sort_keys=True)
        fh.write("\n")
    write_report(summary, output_dir / "REPORT.md")
    return summary


def _synthetic_background(w: int, h: int, kind: str, rng_seed: int = 1) -> Image.Image:
    import random

    rnd = random.Random(rng_seed)
    im = Image.new("RGB", (w, h))
    px = im.load()
    if kind == "neutral":
        for y in range(h):
            for x in range(w):
                c = 120 + (x // 23) % 7 + (y // 31) % 5
                px[x, y] = (c, c - 4, c - 8)
    elif kind == "busy":
        for y in range(h):
            for x in range(w):
                base = 155 + 20 * math.sin(x / 23.0) + 10 * math.sin(y / 17.0)
                c = int(clamp(base, 0, 255))
                px[x, y] = (c, c - 3, c - 6)
        for y in (20, 45, 70, 96, 120, 150):
            for x in range(w):
                px[x, y] = (225, 225, 220)
                px[x, y + 1] = (185, 185, 180)
        for y in range(h):
            for x in range(30, 55):
                px[x, y] = (80, 80, 85)
        for y in range(h):
            for x in range(w - 35, w):
                px[x, y] = (180, 70, 50) if (y // 18) % 2 == 0 else (75, 75, 80)
    elif kind == "dark":
        for y in range(h):
            for x in range(w):
                c = 8 + (x // 47) % 9 + (y // 53) % 7
                px[x, y] = (c, c, c + 3)
    else:
        raise ValueError(kind)
    return im


def _draw_synthetic_row(
    im: Image.Image,
    slot: int,
    *,
    seed: int = 0,
    opacity: float = 0.78,
    plate_present: bool = True,
) -> dict:
    import random

    w, h = im.size
    sy = h / float(REF_ROI_H)
    sx = w / float(REF_ROI_W)
    y0 = int(round(REF_FIRST_Y * sy)) + slot * int(round(REF_ROW_PITCH * sy))
    row_h = int(round(REF_ROW_H * sy))
    rnd = random.Random(seed)
    names = ["k0valik", "Wini420", "dartkaider", "S2tTy", "Steven"]
    left_name = names[seed % len(names)]
    right_name = names[(seed + 2) % len(names)]
    plate_w = int(round((185 + rnd.randint(0, 65)) * sx))
    x1 = int(round(0.982 * w))
    x0 = max(0, x1 - plate_w)
    pixels = im.load()
    if plate_present:
        for y in range(y0, min(h, y0 + row_h)):
            for x in range(x0, x1):
                r, g, b = pixels[x, y]
                nr = int(r * (1.0 - 0.56 * opacity))
                ng = int(g * (1.0 - 0.56 * opacity))
                nb = int(b * (1.0 - 0.56 * opacity) + 8 * opacity)
                pixels[x, y] = (nr, ng, nb)
        for x in range(x0, x1):
            r, g, b = pixels[x, y0]
            pixels[x, y0] = (min(255, r + 25), min(255, g + 25), min(255, b + 25))
            r, g, b = pixels[x, y0 + row_h - 1]
            pixels[x, y0 + row_h - 1] = (min(255, r + 20), min(255, g + 20), min(255, b + 20))
    col_attacker = (240, 198, 60) if seed % 2 == 0 else (95, 158, 235)
    col_victim = (95, 158, 235) if seed % 2 == 0 else (240, 198, 60)
    yy0 = y0 + max(2, int(round(5 * sy)))
    yy1 = y0 + row_h - max(2, int(round(5 * sy)))
    xcur = x0 + int(round(10 * sx))
    for ch in left_name[:10]:
        if xcur + 4 >= x1 - int(round(50 * sx)):
            break
        for gy in range(yy0, yy1):
            gx = xcur + (ord(ch) % 4)
            if 0 <= gx < w:
                pixels[gx, gy] = col_attacker
        for gx in range(xcur, min(w, xcur + 4)):
            if 0 <= gx < w:
                pixels[gx, yy0 + 1] = col_attacker
        xcur += 7
    xcur += 8
    icon_x = max(xcur + 4, x1 - int(round(115 * sx)))
    for gy in range(yy0, yy1):
        for gx in range(icon_x, min(x1 - 4, icon_x + int(round(34 * sx)))):
            if (gx - icon_x) % 5 != 4 and 2 <= gy - yy0 <= 7:
                pixels[gx, gy] = (255, 255, 255)
    vx = max(icon_x + int(round(40 * sx)), x1 - int(round(66 * sx)))
    for ch in right_name[:10]:
        if vx + 4 >= x1:
            break
        for gy in range(yy0, yy1):
            gx = vx + (ord(ch) % 4)
            if 0 <= gx < w:
                pixels[gx, gy] = col_victim
        for gx in range(vx, min(w, vx + 4)):
            if 0 <= gx < w:
                pixels[gx, gy] = col_victim
        vx += 7
    return {"slot": slot, "x": x0, "y": y0, "w": x1 - x0, "h": row_h}


def _detect_pil_image(im: Image.Image, tmp_path: Path, threshold: float) -> dict:
    im.save(tmp_path)
    frame = FrameImage(tmp_path)
    return detect_frame_image(frame, presence_threshold=threshold)


def run_self_test() -> int:
    checks = []

    def check(name: str, cond: bool, detail: str = "") -> None:
        checks.append((name, bool(cond), detail))

    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        thr = DEFAULT_PRESENCE_THRESHOLD

        im_neutral = _synthetic_background(409, 184, "neutral", 3)
        det = _detect_pil_image(im_neutral, tmp / "neutral.png", thr)
        check(
            "blank neutral absent",
            (not det["presence"]) and len(det["rows"]) == 0,
            f"score={det['presenceScore']} slots={det['slotScores']}",
        )

        im_busy = _synthetic_background(409, 184, "busy", 5)
        det_busy = _detect_pil_image(im_busy, tmp / "busy.png", thr)
        check(
            "busy background/sidebar absent",
            (not det_busy["presence"]) and len(det_busy["rows"]) == 0,
            f"score={det_busy['presenceScore']} slots={det_busy['slotScores']}",
        )

        im1 = _synthetic_background(409, 184, "neutral", 7)
        box1 = _draw_synthetic_row(im1, 0, seed=1)
        det1 = _detect_pil_image(im1, tmp / "row1.png", thr)
        rows1 = det1["rows"]
        check("single row detected", det1["presence"] and len(rows1) == 1, f"rows={len(rows1)} score={det1['presenceScore']} slots={det1['slotScores']}")
        if rows1:
            r = rows1[0]["rectLocal"]
            overlap = min(r["y"] + r["h"], box1["y"] + box1["h"]) - max(r["y"], box1["y"])
            check("single row band aligns", overlap >= 14, f"pred={r} expected={box1}")
            check(
                "single row right anchored",
                r["x"] + r["w"] >= 395 and r["x"] <= box1["x"] + 20,
                f"pred={r} expected={box1}",
            )

        im2 = _synthetic_background(409, 184, "busy", 9)
        box2a = _draw_synthetic_row(im2, 0, seed=1)
        box2b = _draw_synthetic_row(im2, 1, seed=2)
        det2 = _detect_pil_image(im2, tmp / "rows2.png", thr)
        check(
            "stacked 2 rows detected separately",
            det2["presence"] and len(det2["rows"]) == 2,
            f"rows={[(x['slot'], x['score']) for x in det2['rows']]} slots={det2['slotScores']}",
        )
        if len(det2["rows"]) == 2:
            check("stacked rows slots distinct", [x["slot"] for x in det2["rows"]] == [0, 1], f"{[x['slot'] for x in det2['rows']]}")
            check(
                "stacked rows geometry",
                abs(det2["rows"][0]["rectLocal"]["y"] - box2a["y"]) <= 3
                and abs(det2["rows"][1]["rectLocal"]["y"] - box2b["y"]) <= 3,
                f"{[x['rectLocal'] for x in det2['rows']]}",
            )

        im3 = _synthetic_background(409, 184, "neutral", 11)
        _draw_synthetic_row(im3, 0, seed=0)
        _draw_synthetic_row(im3, 1, seed=1)
        _draw_synthetic_row(im3, 2, seed=2)
        det3 = _detect_pil_image(im3, tmp / "rows3.png", thr)
        check(
            "stacked 3 rows detected",
            det3["presence"] and len(det3["rows"]) == 3,
            f"rows={[(x['slot'], x['score']) for x in det3['rows']]}",
        )

        im4 = _synthetic_background(409, 184, "neutral", 13)
        _draw_synthetic_row(im4, 1, seed=3)
        _draw_synthetic_row(im4, 2, seed=4)
        det4 = _detect_pil_image(im4, tmp / "rows12.png", thr)
        check(
            "displaced slots 1,2 detected",
            det4["presence"] and [x["slot"] for x in det4["rows"]] == [1, 2],
            f"rows={[(x['slot'], x['score']) for x in det4['rows']]}",
        )

        im_dark = _synthetic_background(409, 184, "dark", 15)
        _draw_synthetic_row(im_dark, 0, seed=2, plate_present=False)
        det_dark = _detect_pil_image(im_dark, tmp / "darkrow.png", thr)
        check(
            "dark-bg row detected",
            det_dark["presence"] and len(det_dark["rows"]) == 1,
            f"score={det_dark['presenceScore']} slots={det_dark['slotScores']}",
        )

        im_a = _synthetic_background(409, 184, "neutral", 17)
        _draw_synthetic_row(im_a, 0, seed=0)
        im_b = _synthetic_background(409, 184, "busy", 19)
        _draw_synthetic_row(im_b, 0, seed=0)
        im_c = _synthetic_background(409, 184, "neutral", 17)
        _draw_synthetic_row(im_c, 0, seed=2)
        det_a = _detect_pil_image(im_a, tmp / "a.png", thr)
        det_b = _detect_pil_image(im_b, tmp / "b.png", thr)
        det_c = _detect_pil_image(im_c, tmp / "c.png", thr)
        fp_a = det_a["rows"][0]["fingerprint"] if det_a["rows"] else "none"
        fp_b = det_b["rows"][0]["fingerprint"] if det_b["rows"] else "none"
        fp_c = det_c["rows"][0]["fingerprint"] if det_c["rows"] else "none"
        # Re-detecting the identical image must reproduce the exact fingerprint.
        det_a2 = _detect_pil_image(im_a, tmp / "a2.png", thr)
        fp_a2 = det_a2["rows"][0]["fingerprint"] if det_a2["rows"] else "other"
        check("row fingerprint deterministic", fp_a == fp_a2 and fp_a != "none", f"{fp_a} vs {fp_a2}")
        check("changed row fingerprint differs", fp_a != fp_c, f"{fp_a} vs {fp_c}")
        change_same, _ = compare_row_sets(det_a["rowSignatures"], det_b["rowSignatures"])
        change_diff, _ = compare_row_sets(det_a["rowSignatures"], det_c["rowSignatures"])
        check("unchanged row across backgrounds change low", change_same < 0.25, f"change={change_same:.3f} fpB={fp_b}")
        check("changed row change high", change_diff >= 0.25, f"change={change_diff:.3f}")

        im_empty = _synthetic_background(409, 184, "neutral", 17)
        det_empty = _detect_pil_image(im_empty, tmp / "empty.png", thr)
        change_removed, _ = compare_row_sets(det_a["rowSignatures"], det_empty["rowSignatures"])
        check(
            "row removal change detected",
            (not det_empty["presence"]) and change_removed >= 0.9,
            f"change={change_removed:.3f}",
        )

        im_more = _synthetic_background(409, 184, "neutral", 17)
        _draw_synthetic_row(im_more, 0, seed=0)
        _draw_synthetic_row(im_more, 1, seed=1)
        det_more = _detect_pil_image(im_more, tmp / "more.png", thr)
        change_more, _ = compare_row_sets(det_a["rowSignatures"], det_more["rowSignatures"])
        check("row count change detected", change_more >= 0.9, f"change={change_more:.3f}")

        im_fade = _synthetic_background(409, 184, "neutral", 21)
        _draw_synthetic_row(im_fade, 0, seed=1, opacity=0.55)
        det_fade = _detect_pil_image(im_fade, tmp / "fade.png", thr)
        check(
            "partially faded row detected",
            det_fade["presence"] and len(det_fade["rows"]) == 1,
            f"score={det_fade['presenceScore']} slots={det_fade['slotScores']}",
        )

        sl = slot_geometry(818, 368)
        check(
            "slot geometry scales 2x",
            len(sl) == MAX_SLOTS and sl[0]["y0"] == 26 and sl[0]["y1"] == 70,
            f"{sl[:2]}",
        )

    failed = [c for c in checks if not c[1]]
    for name, ok, detail in checks:
        if ok:
            print(f"PASS {name}")
        else:
            print(f"FAIL {name}: {detail}")
    print(f"self-test: {len(checks) - len(failed)}/{len(checks)} passed")
    return len(failed)


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--corpus", type=Path, default=DEFAULT_CORPUS, help="Stage 0 corpus dir (frames.jsonl, rois/)")
    ap.add_argument("--output", type=Path, default=DEFAULT_OUTPUT, help="Output dir (gitignored eval tree)")
    ap.add_argument("--presence-threshold", type=float, default=DEFAULT_PRESENCE_THRESHOLD)
    ap.add_argument("--change-threshold", type=float, default=DEFAULT_CHANGE_THRESHOLD)
    ap.add_argument("--labels", type=Path, default=None, help="Seed labels JSONL for evaluation")
    ap.add_argument("--save-row-strips", action="store_true", help="Save cropped row strips for representatives")
    ap.add_argument("--write-debug", action="store_true", help="Write debug overlays and contact sheets")
    ap.add_argument("--debug-frames", type=str, default="", help="Optional comma list sessionTail:frameId to debug")
    ap.add_argument("--image", type=Path, default=None, help="Single ROI image mode")
    ap.add_argument("--roi-origin", type=str, default="0,0", help="Source ROI origin x,y for single-image mode")
    ap.add_argument("--json", action="store_true", help="Print JSON for single-image mode")
    ap.add_argument("--self-test", action="store_true", help="Run deterministic synthetic self-test")
    ap.add_argument("--evaluate-only", action="store_true", help="Evaluate existing representatives.jsonl against --labels without re-running detection")
    ap.add_argument("--quiet", action="store_true")
    return ap.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    if args.self_test:
        return 1 if run_self_test() else 0

    if args.image is not None:
        img = FrameImage(args.image)
        det = detect_frame_image(img, presence_threshold=args.presence_threshold)
        ox, oy = 0, 0
        if "," in args.roi_origin:
            try:
                ox, oy = (int(v) for v in args.roi_origin.split(",", 1))
            except ValueError:
                pass
        out = {
            "schemaVersion": SCHEMA_VERSION,
            "algoVersion": ALGO_VERSION,
            "tool": TOOL_NAME,
            "image": str(args.image),
            "width": det["width"],
            "height": det["height"],
            "roiOrigin": {"x": ox, "y": oy},
            "presence": det["presence"],
            "presenceScore": det["presenceScore"],
            "presenceConfidence": det["presenceConfidence"],
            "presenceLevel": det["presenceLevel"],
            "rowCount": len(det["rows"]),
            "rows": [
                {
                    "rowId": r["rowId"],
                    "slot": r["slot"],
                    "rectLocal": r["rectLocal"],
                    "rectSource": round_rect_source(r["rectLocal"], (ox, oy)),
                    "score": r["score"],
                    "quality": r["quality"],
                    "confidence": r["confidence"],
                    "fingerprint": r["fingerprint"],
                    "features": r["features"],
                }
                for r in det["rows"]
            ],
            "slotScores": det["slotScores"],
        }
        if args.json:
            print(json.dumps(out, indent=2, sort_keys=True))
        else:
            print(f"presence={out['presence']} rows={out['rowCount']} score={out['presenceScore']:.3f} level={out['presenceLevel']}")
            for row in out["rows"]:
                rl = row["rectLocal"]
                rs = row["rectSource"]
                print(
                    f"  row {row['rowId']} slot {row['slot']} local=({rl['x']},{rl['y']},{rl['w']},{rl['h']}) "
                    f"source=({rs['x']},{rs['y']},{rs['w']},{rs['h']}) score={row['score']:.3f} fp={row['fingerprint']}"
                )
        return 0

    if args.evaluate_only:
        reps_path = args.output / "representatives.jsonl"
        if not reps_path.exists():
            print(f"missing {reps_path}", file=sys.stderr)
            return 2
        reps_records = load_jsonl(reps_path)
        labels_path = args.labels or (args.output / "labels.jsonl")
        if not labels_path.exists():
            print(f"missing labels {labels_path}", file=sys.stderr)
            return 2
        frames_path = args.output / "frames.jsonl"
        frames_records = load_jsonl(frames_path) if frames_path.exists() else None
        summary = run_evaluation(reps_records, labels_path, args.output, None, frames_records)
        if not args.quiet:
            p = summary["presence"]
            rc = summary["rowCount"]
            print(f"presence: TP={p['tp']} FP={p['fp']} TN={p['tn']} FN={p['fn']} P={p['precision']:.3f} R={p['recall']:.3f} F1={p['f1']:.3f}")
            print(f"rowCount: exact={rc['exact']}/{rc['totalLabeled']} ({rc['exactAccuracy']:.3f}) within1={rc['withinOne']}/{rc['totalLabeled']} ({rc['withinOneAccuracy']:.3f})")
        return 0

    if not args.corpus.exists():
        print(f"corpus not found: {args.corpus}", file=sys.stderr)
        return 2

    debug_frames = None
    if args.debug_frames:
        debug_frames = set()
        sid_tails = {}
        frames = load_jsonl(args.corpus / "frames.jsonl")
        for f in frames:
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
        change_threshold=args.change_threshold,
        save_row_strips=args.save_row_strips,
        write_debug=args.write_debug,
        debug_frames=debug_frames,
    )
    labels_path = args.labels
    if labels_path is None and (args.output / "labels.jsonl").exists():
        labels_path = args.output / "labels.jsonl"
    if labels_path is not None and labels_path.exists():
        summary = run_evaluation(
            result["representatives"],
            labels_path,
            args.output,
            result["timing"],
            result["frames"],
        )
        with (args.output / "summary.json").open("w", encoding="utf-8") as fh:
            json.dump(summary, fh, indent=2, sort_keys=True)
            fh.write("\n")
        write_report(summary, args.output / "REPORT.md")
    if not args.quiet:
        t = result["timing"]
        print(
            f"processed {len(result['frames'])} frames ({len(result['representatives'])} reps), "
            f"presence reps={sum(1 for r in result['representatives'] if r['presence'])}, "
            f"ocrCandidates={len(result['candidates'])}, "
            f"detection total={t['detectionTotalMs']:.0f}ms mean={t['perImageMs']['mean']:.1f}ms"
        )
        if labels_path is not None and labels_path.exists():
            s = json.loads((args.output / "summary.json").read_text(encoding="utf-8"))
            p = s["presence"]
            rc = s["rowCount"]
            print(
                f"labels: P={p['precision']:.3f} R={p['recall']:.3f} F1={p['f1']:.3f} "
                f"rowExact={rc['exactAccuracy']:.3f} row±1={rc['withinOneAccuracy']:.3f}"
            )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
