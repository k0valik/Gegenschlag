#!/usr/bin/env python3
"""Build a local, no-OCR vision corpus catalog from captured GSI frames.

This standalone CLI scans `eval/gsi-captures/*/capture/manifest.json`, writes
one JSONL record per frame, crops the fixed killfeed/scoreboard ROIs at source
resolution, computes cheap grayscale signatures and temporal diff metrics,
clusters near-identical frames into activity/static groups with representatives,
and scores likely scoreboard-overlay frames with a transparent visual heuristic.

No OCR, network access, demo reading, or third-party packages beyond Pillow are
used. Raw frames/crops/contact sheets stay under the gitignored `eval/` tree.

Run from the repo root:

    python3 crates/engine/scripts/vision/corpus_catalog.py
    python3 crates/engine/scripts/vision/corpus_catalog.py         --evaluation-resolution canonical-1080p --out eval/vision/corpus-1080p
    python3 crates/engine/scripts/vision/corpus_catalog.py --capture <sessionId|path> [...]
    python3 crates/engine/scripts/vision/corpus_catalog.py --self-test

`--evaluation-resolution canonical-1080p` normalizes each source frame to the
canonical 1920x1080 evaluation canvas (aspect-preserving fit, centered black
padding; see `frame_normalization.py`) before cropping ROIs. The default
`source` mode preserves legacy source-resolution crops for the old 1280x720
corpus; 1280x720 sources are marked legacy in the catalog metadata.

With no --capture/--session, all capture sessions are rebuilt from scratch.
With one or more --capture/--session selectors, only those sessions are
processed (ROI crops + metadata) and merged into the existing index/output;
unchanged sessions keep their existing frame records and overview sheets.
"""
from __future__ import annotations

import argparse
import base64
import hashlib
import io
import json
import math
import os
import statistics
import sys
import tempfile
from collections import deque
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timezone
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw, ImageFont

try:
    from frame_normalization import (
        CANONICAL_EVALUATION_HEIGHT,
        CANONICAL_EVALUATION_WIDTH,
        NORMALIZATION_VERSION,
        is_legacy_stage0_source,
        map_source_rect_to_canonical,
        normalize_image,
        plan_for_size,
    )
except ImportError:  # pragma: no cover - package-style import fallback
    from .frame_normalization import (
        CANONICAL_EVALUATION_HEIGHT,
        CANONICAL_EVALUATION_WIDTH,
        NORMALIZATION_VERSION,
        is_legacy_stage0_source,
        map_source_rect_to_canonical,
        normalize_image,
        plan_for_size,
    )

REPO_ROOT = Path(__file__).resolve().parents[4]
DEFAULT_CAPTURES = REPO_ROOT / "eval" / "gsi-captures"
DEFAULT_OUT = REPO_ROOT / "eval" / "vision" / "corpus"

SCHEMA_VERSION = 1
ROI_PROFILE_ID = "cs2-16x9-normalized-v1"
REFERENCE_WIDTH = 1366
REFERENCE_HEIGHT = 768

# Exact reference boxes from crates/engine/src/core/vision/layout.rs
# (stored there as normalized viewport fractions).
ROI_DEFINITIONS = {
    "killfeed": {
        "referenceBox": {"x": 930, "y": 40, "w": 436, "h": 195},
        "normalized": {
            "x": 930.0 / REFERENCE_WIDTH,
            "y": 40.0 / REFERENCE_HEIGHT,
            "w": 436.0 / REFERENCE_WIDTH,
            "h": 195.0 / REFERENCE_HEIGHT,
        },
        "marginPx": 0,
    },
    "scoreboard": {
        "referenceBox": {"x": 220, "y": 185, "w": 930, "h": 390},
        "normalized": {
            "x": 220.0 / REFERENCE_WIDTH,
            "y": 185.0 / REFERENCE_HEIGHT,
            "w": 930.0 / REFERENCE_WIDTH,
            "h": 390.0 / REFERENCE_HEIGHT,
        },
        "marginPx": 0,
    },
}

SIGNATURE_SIZE = 16
CHANGED_PIXEL_THRESHOLD = 8
# Conservative near-identical thresholds used for anchored static clustering.
MAX_CHANGED_PIXEL_RATIO = 0.02
MAX_SIGNATURE_MEAN_ABS_DIFF = 4.0
SCOREBOARD_CANDIDATE_THRESHOLD = 30.0

OVERVIEW_COLUMNS = 8
OVERVIEW_ROWS = 8
OVERVIEW_THUMB = (192, 108)
CANDIDATE_COLUMNS = 4
CANDIDATE_ROWS = 6
CANDIDATE_THUMB = (320, 180)

# Source-resolution ROI crops stay lossless PNG; level 1 is much faster to write
# than Pillow's default/higher zlib levels while keeping files ~10% larger.
CROP_PNG_COMPRESS_LEVEL = 1
IO_WORKERS = max(1, min(8, os.cpu_count() or 1))
PREFETCH_IMAGES = 4
MAX_PENDING_CROP_SAVES = IO_WORKERS * 2

FONT_CANDIDATES = (
    "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
)


def clamp(value: float, low: float, high: float) -> float:
    return low if value < low else high if value > high else value


def ramp(value: float, low: float, high: float) -> float:
    if high <= low:
        return 1.0 if value >= high else 0.0
    return clamp((value - low) / (high - low), 0.0, 1.0)


def repo_relative(path: Path, base: Path = REPO_ROOT) -> str:
    try:
        return str(path.resolve().relative_to(base.resolve()))
    except ValueError:
        return str(path.resolve())


def normalized_rect_to_pixel_box(norm: dict, frame_width: int, frame_height: int) -> dict:
    """Convert a normalized ROI rect to clamped integer pixels.

    Mirrors `NormalizedRect::to_pixels` in layout.rs: floor the top-left, ceil
    the bottom-right, clamp to the viewport, and guarantee at least 1x1.
    """
    fw = float(frame_width)
    fh = float(frame_height)
    # Round scaled coordinates to 1e-9 first so exact reference fractions
    # (e.g. 1150/1366 * 1366) do not produce ceil(1150.0000000000002) noise.
    x0 = math.floor(round(clamp(float(norm["x"]), 0.0, 1.0) * fw, 9))
    y0 = math.floor(round(clamp(float(norm["y"]), 0.0, 1.0) * fh, 9))
    x1 = math.ceil(round(clamp(float(norm["x"]) + float(norm["w"]), 0.0, 1.0) * fw, 9))
    y1 = math.ceil(round(clamp(float(norm["y"]) + float(norm["h"]), 0.0, 1.0) * fh, 9))

    x = max(0, min(x0, max(0, frame_width - 1)))
    y = max(0, min(y0, max(0, frame_height - 1)))
    right = max(x + 1, min(x1, frame_width))
    bottom = max(y + 1, min(y1, frame_height))
    return {
        "x": x,
        "y": y,
        "w": right - x,
        "h": bottom - y,
        "right": right,
        "bottom": bottom,
    }


def roi_box_for_frame(name: str, frame_width: int, frame_height: int) -> dict:
    return normalized_rect_to_pixel_box(
        ROI_DEFINITIONS[name]["normalized"], frame_width, frame_height
    )


def make_signature(gray_image: Image.Image, size: int = SIGNATURE_SIZE) -> tuple[dict, bytes]:
    """Downscaled grayscale ROI signature (base64 in output, raw bytes internal)."""
    resized = gray_image.resize((size, size), Image.Resampling.BOX)
    raw = resized.tobytes()
    return (
        {
            "size": size,
            "encoding": "base64:u8-gray",
            "data": base64.b64encode(raw).decode("ascii"),
        },
        raw,
    )


def signature_mean_abs_diff(a: bytes, b: bytes) -> float:
    if not a or not b:
        return 0.0
    n = min(len(a), len(b))
    return sum(abs(a[i] - b[i]) for i in range(n)) / n


def image_diff_metrics(
    prev_gray: Image.Image,
    cur_gray: Image.Image,
    changed_threshold: int = CHANGED_PIXEL_THRESHOLD,
) -> dict:
    """Consecutive-frame changed-pixel ratio and mean absolute difference."""
    if prev_gray.size != cur_gray.size:
        return {
            "sizeMismatch": True,
            "changedPixelThreshold": changed_threshold,
            "changedPixelRatio": 1.0,
            "meanAbsDiff": 255.0,
        }
    diff = ImageChops.difference(prev_gray, cur_gray)
    hist = diff.histogram()
    total = prev_gray.size[0] * prev_gray.size[1]
    if total <= 0:
        return {
            "sizeMismatch": False,
            "changedPixelThreshold": changed_threshold,
            "changedPixelRatio": 0.0,
            "meanAbsDiff": 0.0,
        }
    mean_abs = sum(i * count for i, count in enumerate(hist)) / total
    changed = sum(hist[changed_threshold + 1 :]) / total
    return {
        "changedPixelThreshold": changed_threshold,
        "changedPixelRatio": round(changed, 6),
        "meanAbsDiff": round(mean_abs, 4),
    }


LUT_LT85 = [255 if value < 85 else 0 for value in range(256)]
LUT_LT80 = [255 if value < 80 else 0 for value in range(256)]
LUT_GT24 = [255 if value > 24 else 0 for value in range(256)]


def extract_scoreboard_features(crop: Image.Image) -> dict:
    """Cheap visual features for a likely centered scoreboard table overlay.

    The scoreboard ROI is reduced to 160px wide (analysis only; saved crops are
    untouched) and summarized by dark/low-saturation pixel fractions in the
    center, all ROI, and side margins, plus center dominance and edge density.
    Pixel masks/histograms are evaluated with Pillow C operations (same values
    as the former per-pixel Python loops).
    """
    width = 160
    height = max(1, round(width * crop.height / max(1, crop.width)))
    small = crop.convert("RGB").resize((width, height), Image.Resampling.BILINEAR)
    luma_image = small.convert("L")
    sat_image = small.convert("HSV").split()[1]
    luma = luma_image.tobytes()
    sat = sat_image.tobytes()
    n = width * height

    mean_luma = sum(luma) / n
    mean_sat = sum(sat) / n
    black_ratio = sum(luma_image.histogram()[:15]) / n

    x_left = int(0.12 * width)
    x_right = int(0.88 * width)
    xc0, xc1 = int(0.25 * width), int(0.75 * width)
    yc0, yc1 = int(0.10 * height), int(0.90 * height)

    dark_mask = ImageChops.darker(
        luma_image.point(LUT_LT85), sat_image.point(LUT_LT80)
    )
    masks = {
        "all": (dark_mask, n),
        "left": (dark_mask.crop((0, 0, x_left, height)), x_left * height),
        "right": (
            dark_mask.crop((x_right, 0, width, height)),
            (width - x_right) * height,
        ),
        "center": (
            dark_mask.crop((xc0, yc0, xc1, yc1)),
            (xc1 - xc0) * (yc1 - yc0),
        ),
    }
    dark_counts = {
        key: (mask.histogram()[255], total)
        for key, (mask, total) in masks.items()
    }

    def frac(key: str) -> float:
        count, total = dark_counts[key]
        return count / total if total else 0.0

    dark_all = frac("all")
    dark_left = frac("left")
    dark_right = frac("right")
    dark_center = frac("center")
    dominance = dark_center - max(dark_left, dark_right)

    pair_count = max(1, (width - 1) * (height - 1))
    if width > 1 and height > 1:
        base = luma_image.crop((0, 0, width - 1, height - 1))
        diff_x = ImageChops.difference(
            base, luma_image.crop((1, 0, width, height - 1))
        )
        diff_y = ImageChops.difference(
            base, luma_image.crop((0, 1, width - 1, height))
        )
        edge_mask = ImageChops.add(diff_x, diff_y, scale=1.0, offset=0).point(
            LUT_GT24
        )
        edge_pixels = edge_mask.histogram()[255]
    else:
        edge_pixels = 0
    edge_density = edge_pixels / pair_count

    return {
        "meanLuminance": round(mean_luma, 2),
        "meanSaturation": round(mean_sat, 2),
        "blackPixelRatio": round(black_ratio, 4),
        "centralDarkLowSatRatio": round(dark_center, 4),
        "allDarkLowSatRatio": round(dark_all, 4),
        "leftMarginDarkLowSatRatio": round(dark_left, 4),
        "rightMarginDarkLowSatRatio": round(dark_right, 4),
        "centerDominance": round(dominance, 4),
        "edgeDensity": round(edge_density, 4),
    }


def score_scoreboard_candidate(
    features: dict, threshold: float = SCOREBOARD_CANDIDATE_THRESHOLD
) -> dict:
    """Transparent 0..100 score for a likely centered scoreboard overlay table.

    The score requires a dark/desaturated center panel that dominates lighter
    side margins, has text/table-like edge detail, and is neither a near-black
    frame nor a panel spanning the left edge (buy menu/death overlays).
    """
    dc = features["centralDarkLowSatRatio"]
    dark_all = features["allDarkLowSatRatio"]
    dark_left = features["leftMarginDarkLowSatRatio"]
    dominance = features["centerDominance"]
    edge = features["edgeDensity"]
    black = features["blackPixelRatio"]

    core = ramp(dc, 0.38, 0.80)
    dom_r = ramp(dominance, 0.10, 0.28)
    left_clear = 1.0 - ramp(dark_left, 0.55, 0.85)
    detail = ramp(edge, 0.055, 0.12) * (1.0 - 0.75 * ramp(edge, 0.29, 0.37))
    coverage = ramp(dark_all, 0.32, 0.60)
    not_black = 1.0 - ramp(black, 0.30, 0.55)

    score = (
        100.0
        * core
        * dom_r
        * (0.40 + 0.25 * left_clear + 0.20 * detail + 0.15 * coverage)
        * not_black
    )
    score = round(clamp(score, 0.0, 100.0), 2)

    reasons = []
    if dc >= 0.50:
        reasons.append(f"central dark/low-sat panel fraction {dc:.2f}")
    elif dc <= 0.25:
        reasons.append(f"bright/colorful center (dark fraction {dc:.2f})")
    else:
        reasons.append(f"moderate central dark fraction {dc:.2f}")
    if dominance >= 0.25:
        reasons.append(f"center dominates side margins by +{dominance:.2f}")
    elif dominance <= 0.05:
        reasons.append(f"no center-vs-margin dark dominance ({dominance:+.2f})")
    else:
        reasons.append(f"weak center dominance ({dominance:+.2f})")
    if dark_left > 0.80:
        reasons.append(f"left edge dark (buy menu/death/wall-like, {dark_left:.2f})")
    elif dark_left <= 0.55:
        reasons.append(f"left margin clear ({dark_left:.2f})")
    if edge < 0.055:
        reasons.append(f"little edge/text detail ({edge:.3f})")
    elif edge >= 0.12:
        reasons.append(f"table/text edge density {edge:.3f}")
    else:
        reasons.append(f"moderate edge density {edge:.3f}")
    if black > 0.30:
        reasons.append(f"mostly black frame ({black:.2f})")
    if dark_all < 0.35:
        reasons.append(f"limited dark coverage ({dark_all:.2f})")
    reasons.append(
        f"score {score:.1f} {'>=' if score >= threshold else '<'} threshold {threshold:.1f}"
    )

    candidate = score >= threshold
    if not candidate:
        confidence = "none"
    elif score >= 80.0:
        confidence = "high"
    elif score >= 50.0:
        confidence = "medium"
    else:
        confidence = "low"
    return {
        "score": score,
        "threshold": threshold,
        "candidate": candidate,
        "confidence": confidence,
        "reason": "; ".join(reasons),
        "reasons": reasons,
        "features": features,
    }


def hash_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def load_font(size: int) -> ImageFont.ImageFont:
    for candidate in FONT_CANDIDATES:
        font_path = Path(candidate)
        if font_path.is_file():
            try:
                return ImageFont.truetype(str(font_path), size)
            except OSError:
                pass
    return ImageFont.load_default()


def contain_resize(image: Image.Image, box_w: int, box_h: int) -> tuple[Image.Image, int, int]:
    """Resize preserving aspect ratio and return image + centered paste offset."""
    scale = min(box_w / image.width, box_h / image.height)
    new_w = max(1, round(image.width * scale))
    new_h = max(1, round(image.height * scale))
    resized = image.convert("RGB").resize((new_w, new_h), Image.Resampling.BILINEAR)
    return resized, (box_w - new_w) // 2, (box_h - new_h) // 2


def read_jsonl(path: Path) -> list[dict]:
    if not path.is_file():
        return []
    rows = []
    with path.open("r", encoding="utf-8") as handle:
        for line in handle:
            line = line.strip()
            if line:
                rows.append(json.loads(line))
    return rows


def load_labels(out_dir: Path) -> dict[tuple[str, int], dict]:
    labels = {}
    for row in read_jsonl(out_dir / "scoreboard_labels.jsonl"):
        sid = row.get("sessionId")
        fid = row.get("frameId")
        if sid is not None and fid is not None:
            labels[(sid, int(fid))] = row
    return labels


def public_value(value):
    if isinstance(value, dict):
        return {
            key: public_value(val)
            for key, val in value.items()
            if not str(key).startswith("_")
        }
    if isinstance(value, list):
        return [public_value(item) for item in value]
    return value


def write_jsonl(path: Path, records: list[dict]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8") as handle:
        for record in records:
            handle.write(json.dumps(public_value(record), ensure_ascii=False, sort_keys=False))
            handle.write("\n")


def write_json(path: Path, payload: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8") as handle:
        json.dump(public_value(payload), handle, indent=2, ensure_ascii=False, sort_keys=False)
        handle.write("\n")


def choose_medoid(group: list[dict]) -> dict:
    if len(group) == 1:
        return group[0]
    best_index = 0
    best_cost = None
    for i, candidate in enumerate(group):
        cost = 0.0
        for j, other in enumerate(group):
            if i == j:
                continue
            for name in ("killfeed", "scoreboard"):
                cost += signature_mean_abs_diff(
                    candidate["_sigBytes"][name], other["_sigBytes"][name]
                )
        if best_cost is None or cost < best_cost - 1e-9:
            best_cost = cost
            best_index = i
    return group[best_index]


def build_group_record(
    session_id: str,
    group_index: int,
    group_frames: list[dict],
    match_info: dict | None,
) -> dict:
    kind = "static" if len(group_frames) > 1 else "activity"
    rep = choose_medoid(group_frames) if len(group_frames) > 1 else group_frames[0]
    group_id = f"{session_id}:g{group_index:04d}"

    max_changed = None
    max_mean_abs = None
    max_sig_diff = None
    for frame in group_frames:
        diffs = frame.get("consecutiveDiff") or {}
        for name in ("killfeed", "scoreboard"):
            metric = diffs.get(name)
            if not metric:
                continue
            if "changedPixelRatio" in metric:
                value = metric["changedPixelRatio"]
                if max_changed is None or value > max_changed:
                    max_changed = value
            if "meanAbsDiff" in metric:
                value = metric["meanAbsDiff"]
                if max_mean_abs is None or value > max_mean_abs:
                    max_mean_abs = value
            if "signatureMeanAbsDiff" in metric:
                value = metric["signatureMeanAbsDiff"]
                if max_sig_diff is None or value > max_sig_diff:
                    max_sig_diff = value

    for frame in group_frames:
        frame["groupId"] = group_id
        frame["groupKind"] = kind
        frame["activityTag"] = "static" if kind == "static" else "active"
        frame["representative"] = frame is rep
        frame["scoreboardTag"] = (
            "candidate" if frame["scoreboard"]["candidate"] else "non_candidate"
        )
        frame["tags"] = [
            frame["activityTag"],
            "scoreboard_candidate"
            if frame["scoreboard"]["candidate"]
            else "scoreboard_non_candidate",
        ]

    return {
        "groupId": group_id,
        "sessionId": session_id,
        "kind": kind,
        "frameIds": [frame["frameId"] for frame in group_frames],
        "frameCount": len(group_frames),
        "startFrameId": group_frames[0]["frameId"],
        "endFrameId": group_frames[-1]["frameId"],
        "representativeFrameId": rep["frameId"],
        "representativeReason": (
            "medoid of anchored near-identical static cluster"
            if kind == "static"
            else "sole frame of active group"
        ),
        "metrics": {
            "maxConsecutiveChangedPixelRatio": max_changed,
            "maxConsecutiveMeanAbsDiff": max_mean_abs,
            "maxConsecutiveSignatureMeanAbsDiff": max_sig_diff,
        },
        "demo": (match_info or {}).get("demo"),
    }


def build_segments(session_id: str, groups: list[dict]) -> list[dict]:
    segments: list[dict] = []
    for group in groups:
        seg_kind = group["kind"]
        if segments and segments[-1]["kind"] == seg_kind:
            seg = segments[-1]
            seg["frameIds"].extend(group["frameIds"])
            seg["frameCount"] += group["frameCount"]
            seg["endFrameId"] = group["endFrameId"]
            seg["groupIds"].append(group["groupId"])
            seg["representativeFrameIds"].append(group["representativeFrameId"])
        else:
            segments.append(
                {
                    "kind": seg_kind,
                    "sessionId": session_id,
                    "frameIds": list(group["frameIds"]),
                    "frameCount": group["frameCount"],
                    "startFrameId": group["startFrameId"],
                    "endFrameId": group["endFrameId"],
                    "groupIds": [group["groupId"]],
                    "representativeFrameIds": [group["representativeFrameId"]],
                }
            )
    for index, seg in enumerate(segments, start=1):
        seg["segmentId"] = f"{session_id}:s{index:04d}"
    return segments


def session_match_summary(match_link: dict | None) -> dict | None:
    if not match_link:
        return None
    keys = (
        "sessionId",
        "map",
        "mode",
        "localSteamId",
        "side",
        "payloadCount",
        "roundsSeen",
        "score",
        "demo",
        "captureFrames",
        "captureFrameRange",
    )
    return {key: match_link.get(key) for key in keys if key in match_link}


def discover_sessions(captures_dir: Path) -> tuple[list[dict], list[dict]]:
    sessions = []
    skipped = []
    if not captures_dir.is_dir():
        raise FileNotFoundError(f"captures directory not found: {captures_dir}")
    for session_dir in sorted(p for p in captures_dir.iterdir() if p.is_dir()):
        manifest_path = session_dir / "capture" / "manifest.json"
        if not manifest_path.is_file():
            skipped.append(
                {
                    "sessionDir": repo_relative(session_dir),
                    "reason": "no capture/manifest.json",
                }
            )
            continue
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        frames = manifest.get("frames") or []
        if not isinstance(frames, list) or not frames:
            skipped.append(
                {
                    "sessionDir": repo_relative(session_dir),
                    "reason": "manifest has no frames",
                }
            )
            continue
        match_link = None
        match_link_path = session_dir / "match-link.json"
        if match_link_path.is_file():
            match_link = json.loads(match_link_path.read_text(encoding="utf-8"))
        session_id = manifest.get("sessionId") or session_dir.name
        sessions.append(
            {
                "sessionId": session_id,
                "sessionDir": session_dir,
                "manifestPath": manifest_path,
                "manifestFormat": manifest.get("format"),
                "frames": sorted(
                    frames,
                    key=lambda item: (int(item.get("frameId", 0)), int(item.get("capturedAtMs", 0))),
                ),
                "matchLink": match_link,
                "matchLinkPath": match_link_path if match_link_path.is_file() else None,
            }
        )
    return sessions, skipped


def load_rgb_and_hash(path: Path) -> tuple[Image.Image, str, int]:
    """Read one source frame once: SHA-256 the file bytes and decode RGB for ROI work."""
    data = path.read_bytes()
    digest = hashlib.sha256(data).hexdigest()
    with Image.open(io.BytesIO(data)) as opened:
        image = opened.convert("RGB")
    return image, digest, len(data)


def save_png_crop(crop: Image.Image, path: Path) -> None:
    crop.save(path, format="PNG", compress_level=CROP_PNG_COMPRESS_LEVEL)


def build_session_summary(
    session_id: str,
    session_dir_rel: str,
    manifest_path: str | None,
    match_link_path: str | None,
    match_summary: dict | None,
    session_frames: list[dict],
    session_groups: list[dict],
) -> dict:
    dims_seen = sorted(
        {f"{frame['width']}x{frame['height']}" for frame in session_frames}
    )
    source_dims_seen = sorted(
        {
            f"{frame.get('sourceWidth', frame['width'])}x{frame.get('sourceHeight', frame['height'])}"
            for frame in session_frames
        }
    )
    trigger_counts: dict[str, int] = {}
    phase_counts: dict[str, int] = {}
    match_quality_counts: dict[str, int] = {}
    round_values = set()
    map_values = set()
    for frame in session_frames:
        trigger_counts[str(frame.get("trigger"))] = (
            trigger_counts.get(str(frame.get("trigger")), 0) + 1
        )
        phase = str(frame.get("roundPhase"))
        phase_counts[phase] = phase_counts.get(phase, 0) + 1
        quality = str((frame.get("alignment") or {}).get("matchQuality"))
        match_quality_counts[quality] = match_quality_counts.get(quality, 0) + 1
        round_values.add(frame.get("round"))
        map_values.add(frame.get("map"))
    return {
        "sessionId": session_id,
        "sessionDir": session_dir_rel,
        "manifestPath": manifest_path,
        "matchLinkPath": match_link_path,
        "matchLink": match_summary,
        "map": (
            next(iter(map_values))
            if len(map_values) == 1
            else sorted(str(v) for v in map_values)
        ),
        "rounds": sorted(v for v in round_values if v is not None),
        "frameCount": len(session_frames),
        "firstFrameId": session_frames[0]["frameId"],
        "lastFrameId": session_frames[-1]["frameId"],
        "dimensions": dims_seen,
        "sourceDimensions": source_dims_seen,
        "evaluationMode": (
            (session_frames[0].get("evaluationNormalization") or {}).get("mode")
            if session_frames
            else None
        ),
        "triggerCounts": trigger_counts,
        "roundPhaseCounts": phase_counts,
        "matchQualityCounts": match_quality_counts,
        "groupCount": len(session_groups),
        "staticGroupCount": sum(1 for g in session_groups if g["kind"] == "static"),
        "activityGroupCount": sum(1 for g in session_groups if g["kind"] == "activity"),
        "representativeCount": len(session_groups),
        "scoreboardCandidateCount": sum(
            1 for f in session_frames if f["scoreboard"]["candidate"]
        ),
    }


def frame_in_capture_match_window(frame_meta: dict, match_link: dict | None) -> bool:
    """Filter frames outside the archived matchWindow when a match-link has correlation."""
    if not isinstance(match_link, dict):
        return True
    window = match_link.get("matchWindow")
    if not isinstance(window, dict):
        return True
    corr = frame_meta.get("correlation") if isinstance(frame_meta.get("correlation"), dict) else {}
    flags = corr.get("flags") if isinstance(corr.get("flags"), list) else []
    if "map_removed" in flags:
        return False
    if "map" in corr and corr.get("map") is None:
        return False
    start_seq = window.get("startSeq")
    end_seq = window.get("endSeq")
    seq = corr.get("payloadSeq")
    if start_seq is not None and end_seq is not None and seq is not None:
        return int(start_seq) <= int(seq) <= int(end_seq)
    start_ms = window.get("startReceivedAtMs")
    end_ms = window.get("endReceivedAtMs")
    captured = frame_meta.get("capturedAtMs")
    if start_ms is not None and end_ms is not None and captured is not None:
        return int(start_ms) <= int(captured) <= int(end_ms)
    return True


def process_session(
    session: dict,
    out_dir: Path,
    rois_dir: Path,
    evaluation_resolution: str = "source",
) -> tuple[list[dict], list[dict], list[dict], list[dict], dict]:
    """Process one capture session into records, groups, segments, reps and summary."""
    session_id = session["sessionId"]
    session_dir = session["sessionDir"]
    match_summary = session_match_summary(session["matchLink"])

    session_frames: list[dict] = []
    groups_frames: list[list[dict]] = []
    current_group: list[dict] = []

    previous_gray: dict[str, Image.Image] = {}
    previous_sig: dict[str, bytes] = {}
    previous_frame_id: int | None = None
    anchor_gray: dict[str, Image.Image] = {}
    anchor_sig: dict[str, bytes] = {}

    all_frames_meta = session["frames"]
    frames_meta = [
        frame_meta
        for frame_meta in all_frames_meta
        if frame_in_capture_match_window(frame_meta, session.get("matchLink"))
    ]
    if not frames_meta:
        raise RuntimeError(
            f"no frames for session {session_id} remain inside its matched capture window"
        )
    expected_crop_names = {
        f"frame-{int(frame_meta['frameId']):08d}.png" for frame_meta in frames_meta
    }
    for roi_name in ("killfeed", "scoreboard"):
        roi_session_dir = rois_dir / roi_name / session_id
        roi_session_dir.mkdir(parents=True, exist_ok=True)
        for stale_crop in roi_session_dir.glob("frame-*.png"):
            if stale_crop.name not in expected_crop_names:
                stale_crop.unlink()
    source_paths = []
    for frame_meta in frames_meta:
        source_path = session_dir / frame_meta["filePath"]
        if not source_path.is_file():
            raise FileNotFoundError(
                f"missing frame file for session {session_id}: {source_path}"
            )
        source_paths.append(source_path)

    with ThreadPoolExecutor(max_workers=IO_WORKERS) as load_pool, ThreadPoolExecutor(
        max_workers=IO_WORKERS
    ) as save_pool:
        image_futures: dict[int, object] = {}
        next_load = 0

        def pump_prefetch(current_index: int) -> None:
            nonlocal next_load
            while (
                next_load < len(frames_meta)
                and next_load < current_index + PREFETCH_IMAGES
            ):
                image_futures[next_load] = load_pool.submit(
                    load_rgb_and_hash, source_paths[next_load]
                )
                next_load += 1

        pending_saves: deque = deque()
        for frame_index, frame_meta in enumerate(frames_meta):
            frame_id = int(frame_meta["frameId"])
            pump_prefetch(frame_index)
            source_image, source_sha256, file_size = image_futures.pop(frame_index).result()
            source_width, source_height = source_image.size
            normalization_plan = None
            if evaluation_resolution == "canonical-1080p":
                normalization_plan = plan_for_size(source_width, source_height)
                image, _ = normalize_image(source_image)
            else:
                image = source_image
            width, height = image.size
            source_path = source_paths[frame_index]

            roi_boxes = {}
            roi_crops = {}
            roi_gray: dict[str, Image.Image] = {}
            signatures = {}
            sig_bytes: dict[str, bytes] = {}
            crops_png = {}
            for roi_name in ("killfeed", "scoreboard"):
                source_box = roi_box_for_frame(roi_name, source_width, source_height)
                box = (
                    map_source_rect_to_canonical(normalization_plan, source_box)
                    if normalization_plan is not None
                    else source_box
                )
                normalized = ROI_DEFINITIONS[roi_name]["normalized"]
                roi_boxes[roi_name] = {
                    **box,
                    "normalized": {k: round(v, 8) for k, v in normalized.items()},
                    "referenceBox": ROI_DEFINITIONS[roi_name]["referenceBox"],
                    "marginPx": ROI_DEFINITIONS[roi_name]["marginPx"],
                }
                crop = image.crop((box["x"], box["y"], box["right"], box["bottom"]))
                if crop.size != (box["w"], box["h"]):
                    raise RuntimeError(
                        f"crop geometry mismatch for {session_id} #{frame_id} {roi_name}"
                    )
                crop_rel = (
                    Path("rois")
                    / roi_name
                    / session_id
                    / f"frame-{frame_id:08d}.png"
                )
                crop_path = out_dir / crop_rel
                pending_saves.append(save_pool.submit(save_png_crop, crop, crop_path))
                while len(pending_saves) >= MAX_PENDING_CROP_SAVES:
                    pending_saves.popleft().result()
                crops_png[roi_name] = crop
                roi_crops[roi_name] = str(crop_rel)
                gray = crop.convert("L")
                roi_gray[roi_name] = gray
                signature, raw_sig = make_signature(gray)
                signatures[roi_name] = signature
                sig_bytes[roi_name] = raw_sig

            # Consecutive-frame metrics (relative to previous frame in session).
            consecutive = {
                "previousFrameId": previous_frame_id,
                "killfeed": None,
                "scoreboard": None,
            }
            if previous_frame_id is not None:
                for roi_name in ("killfeed", "scoreboard"):
                    if previous_gray[roi_name].size == roi_gray[roi_name].size:
                        metric = image_diff_metrics(
                            previous_gray[roi_name], roi_gray[roi_name]
                        )
                        metric["signatureMeanAbsDiff"] = round(
                            signature_mean_abs_diff(
                                previous_sig[roi_name], sig_bytes[roi_name]
                            ),
                            4,
                        )
                        consecutive[roi_name] = metric
                    else:
                        consecutive[roi_name] = {
                            "sizeMismatch": True,
                            "changedPixelThreshold": CHANGED_PIXEL_THRESHOLD,
                            "changedPixelRatio": 1.0,
                            "meanAbsDiff": 255.0,
                            "signatureMeanAbsDiff": signature_mean_abs_diff(
                                previous_sig[roi_name], sig_bytes[roi_name]
                            ),
                        }

            scoreboard_eval = score_scoreboard_candidate(
                extract_scoreboard_features(crops_png["scoreboard"]),
                threshold=SCOREBOARD_CANDIDATE_THRESHOLD,
            )

            corr = frame_meta.get("correlation") or {}
            alignment = {
                "withinTolerance": corr.get("withinTolerance"),
                "matchQuality": corr.get("matchQuality"),
                "deltaMs": corr.get("deltaMs"),
                "absDeltaMs": corr.get("absDeltaMs"),
                "skewToleranceMs": corr.get("skewToleranceMs"),
            }
            correlation = {
                "round": corr.get("round"),
                "roundPhase": corr.get("roundPhase"),
                "map": corr.get("map"),
                "mapPhase": corr.get("mapPhase"),
                "payloadSeq": corr.get("payloadSeq"),
                "payloadReceivedAtMs": corr.get("payloadReceivedAtMs"),
                **alignment,
            }

            source_rel = repo_relative(source_path)
            record = {
                "schemaVersion": SCHEMA_VERSION,
                "sessionId": session_id,
                "frameId": frame_id,
                "sessionFrameIndex": frame_index,
                "path": source_rel,
                "sourcePath": source_rel,
                "manifestPath": repo_relative(session["manifestPath"]),
                "format": frame_meta.get("format"),
                "width": width,
                "height": height,
                "sourceWidth": source_width,
                "sourceHeight": source_height,
                "dimensions": {"width": width, "height": height},
                "sourceDimensions": {
                    "width": source_width,
                    "height": source_height,
                },
                "evaluationNormalization": {
                    "mode": evaluation_resolution,
                    "policyVersion": NORMALIZATION_VERSION,
                    "canonicalEvaluationFrame": normalization_plan is not None,
                    "canonicalWidth": CANONICAL_EVALUATION_WIDTH,
                    "canonicalHeight": CANONICAL_EVALUATION_HEIGHT,
                    "plan": normalization_plan,
                    "legacyStage0Source": (
                        is_legacy_stage0_source(normalization_plan)
                        if normalization_plan is not None
                        else (
                            source_width == 1280 and source_height == 720
                        )
                    ),
                },
                "manifestWidth": frame_meta.get("width"),
                "manifestHeight": frame_meta.get("height"),
                "capturedAtMs": frame_meta.get("capturedAtMs"),
                "trigger": frame_meta.get("trigger"),
                "fileSizeBytes": file_size,
                "sha256": source_sha256,
                "round": corr.get("round"),
                "roundPhase": corr.get("roundPhase"),
                "map": corr.get("map"),
                "mapPhase": corr.get("mapPhase"),
                "alignment": alignment,
                "correlation": correlation,
                "matchLinkPath": (
                    repo_relative(session["matchLinkPath"])
                    if session["matchLinkPath"]
                    else None
                ),
                "matchLink": match_summary,
                "demo": (match_summary or {}).get("demo"),
                "roiProfile": ROI_PROFILE_ID,
                "roiMarginPx": {"killfeed": 0, "scoreboard": 0},
                "roiBoxes": roi_boxes,
                "roiCrops": roi_crops,
                "signatures": signatures,
                "consecutiveDiff": consecutive,
                "scoreboard": scoreboard_eval,
                "activityTag": None,
                "groupId": None,
                "groupKind": None,
                "representative": False,
                "scoreboardTag": None,
                "tags": [],
                "_sigBytes": sig_bytes,
            }
            session_frames.append(record)

            # Anchored near-identical clustering on both ROI crops. Check the
            # cheap signature first so active frames reject before full-res diff.
            near_identical = False
            if current_group and anchor_sig and anchor_gray:
                near_identical = True
                for roi_name in ("killfeed", "scoreboard"):
                    if anchor_gray[roi_name].size != roi_gray[roi_name].size:
                        near_identical = False
                        break
                    if (
                        signature_mean_abs_diff(
                            anchor_sig[roi_name], sig_bytes[roi_name]
                        )
                        > MAX_SIGNATURE_MEAN_ABS_DIFF
                    ):
                        near_identical = False
                        break
                    anchor_diff = image_diff_metrics(
                        anchor_gray[roi_name], roi_gray[roi_name]
                    )
                    if anchor_diff.get("sizeMismatch"):
                        near_identical = False
                        break
                    if anchor_diff["changedPixelRatio"] > MAX_CHANGED_PIXEL_RATIO:
                        near_identical = False
                        break
            if current_group and near_identical:
                current_group.append(record)
            else:
                if current_group:
                    groups_frames.append(current_group)
                current_group = [record]
                anchor_gray = roi_gray
                anchor_sig = sig_bytes

            previous_gray = roi_gray
            previous_sig = sig_bytes
            previous_frame_id = frame_id

        for pending in pending_saves:
            pending.result()

    if current_group:
        groups_frames.append(current_group)

    session_groups: list[dict] = []
    representatives: list[dict] = []
    for group_index, group_frames in enumerate(groups_frames, start=1):
        group_record = build_group_record(
            session_id, group_index, group_frames, match_summary
        )
        session_groups.append(group_record)
        rep = next(frame for frame in group_frames if frame["representative"])
        rep_public = public_value(rep)
        rep_public["representativeForFrames"] = [
            frame["frameId"] for frame in group_frames
        ]
        rep_public["representativeReason"] = group_record["representativeReason"]
        representatives.append(rep_public)
    session_segments = build_segments(session_id, session_groups)
    session_summary = build_session_summary(
        session_id,
        repo_relative(session_dir),
        repo_relative(session["manifestPath"]),
        (
            repo_relative(session["matchLinkPath"])
            if session["matchLinkPath"]
            else None
        ),
        match_summary,
        session_frames,
        session_groups,
    )
    return session_frames, session_groups, session_segments, representatives, session_summary


def resolve_selected_sessions(
    sessions: list[dict], selectors: list[str], captures_dir: Path
) -> list[dict]:
    """Resolve CLI selectors (session id, dir name, or capture dir path)."""
    matched: list[dict] = []
    seen: set[str] = set()
    for selector in selectors:
        found = None
        selector_path = Path(selector)
        if selector_path.is_dir():
            resolved = selector_path.resolve()
            found = next(
                (s for s in sessions if s["sessionDir"].resolve() == resolved), None
            )
        if found is None:
            candidate_dir = captures_dir / selector
            if candidate_dir.is_dir():
                resolved = candidate_dir.resolve()
                found = next(
                    (s for s in sessions if s["sessionDir"].resolve() == resolved), None
                )
        if found is None:
            found = next(
                (
                    s
                    for s in sessions
                    if s["sessionId"] == selector
                    or s["sessionDir"].name == selector
                ),
                None,
            )
        if found is None:
            raise RuntimeError(f"capture session not found: {selector}")
        if found["sessionId"] not in seen:
            seen.add(found["sessionId"])
            matched.append(found)
    return matched


def finalize_corpus(
    out_dir: Path,
    captures_dir: Path,
    all_frames: list[dict],
    all_groups: list[dict],
    all_segments: list[dict],
    representatives: list[dict],
    session_summaries: list[dict],
    skipped_sessions: list[dict],
    labels: dict[tuple[str, int], dict],
    overview_sessions: set[str] | None = None,
    merge_sheets: bool = False,
    evaluation_resolution: str = "source",
) -> dict:
    write_jsonl(out_dir / "frames.jsonl", all_frames)
    write_jsonl(out_dir / "representatives.jsonl", representatives)

    activity_groups_payload = {
        "schemaVersion": SCHEMA_VERSION,
        "generatedAt": datetime.now(timezone.utc).isoformat(),
        "definitions": {
            "roiProfile": ROI_PROFILE_ID,
            "nearIdentical": {
                "anchor": "first frame of each group; each later frame is compared to the group anchor",
                "rois": ["killfeed", "scoreboard"],
                "changedPixelThreshold": CHANGED_PIXEL_THRESHOLD,
                "maxChangedPixelRatio": MAX_CHANGED_PIXEL_RATIO,
                "maxSignatureMeanAbsDiff": MAX_SIGNATURE_MEAN_ABS_DIFF,
                "signature": f"{SIGNATURE_SIZE}x{SIGNATURE_SIZE} grayscale luminance (base64)",
            },
            "groups": "contiguous near-identical clusters: kind=static when >=2 frames, kind=activity for non-near-identical singleton frames",
            "segments": "maximal contiguous runs of the same group kind; all frames remain in frames.jsonl",
            "representatives": "one medoid representative per group; static representatives expand to all frames in their group",
        },
        "groups": all_groups,
        "segments": all_segments,
    }
    write_json(out_dir / "activity_groups.json", activity_groups_payload)

    candidate_frames = [f for f in all_frames if f["scoreboard"]["candidate"]]
    candidate_frames_sorted = sorted(
        candidate_frames,
        key=lambda f: (
            -f["scoreboard"]["score"],
            f["sessionId"],
            f["frameId"],
        ),
    )
    candidate_rows = []
    for rank, frame in enumerate(candidate_frames_sorted, start=1):
        label_record = labels.get((frame["sessionId"], frame["frameId"]))
        candidate_rows.append(
            {
                "schemaVersion": SCHEMA_VERSION,
                "rank": rank,
                "sessionId": frame["sessionId"],
                "frameId": frame["frameId"],
                "capturedAtMs": frame["capturedAtMs"],
                "trigger": frame["trigger"],
                "round": frame["round"],
                "roundPhase": frame["roundPhase"],
                "map": frame["map"],
                "score": frame["scoreboard"]["score"],
                "confidence": frame["scoreboard"]["confidence"],
                "threshold": frame["scoreboard"]["threshold"],
                "candidate": True,
                "reason": frame["scoreboard"]["reason"],
                "reasons": frame["scoreboard"]["reasons"],
                "features": frame["scoreboard"]["features"],
                "sourcePath": frame["path"],
                "roiCrops": frame["roiCrops"],
                "seedLabel": label_record.get("label") if label_record else None,
                "seedLabelConfidence": label_record.get("confidence") if label_record else None,
            }
        )
    write_jsonl(out_dir / "scoreboard_candidates.jsonl", candidate_rows)

    contact_sheets = generate_contact_sheets(
        out_dir,
        all_frames,
        candidate_frames_sorted,
        labels,
        overview_sessions=overview_sessions,
        merge_existing=merge_sheets,
    )

    # Summary + score distribution and optional label agreement.
    all_scores = [frame["scoreboard"]["score"] for frame in all_frames]
    buckets = []
    for bucket_start in range(0, 100, 10):
        bucket_end = bucket_start + 10
        if bucket_start == 90:
            count = sum(1 for score in all_scores if score >= 90.0)
        else:
            count = sum(
                1 for score in all_scores if bucket_start <= score < bucket_end
            )
        buckets.append(
            {
                "range": f"{bucket_start}-{bucket_end}",
                "minInclusive": bucket_start,
                "maxExclusive": bucket_end if bucket_start < 90 else None,
                "count": count,
            }
        )

    label_summary = None
    if labels:
        positive_labels = {
            key for key, value in labels.items() if value.get("label") == "positive"
        }
        candidate_keys = {
            (f["sessionId"], f["frameId"])
            for f in all_frames
            if f["scoreboard"]["candidate"]
        }
        all_keys = {(f["sessionId"], f["frameId"]) for f in all_frames}
        labeled_keys = positive_labels | {
            key for key, value in labels.items() if value.get("label") == "negative"
        }
        labeled_positive = positive_labels & all_keys & labeled_keys
        labeled_negative = {
            key
            for key, value in labels.items()
            if value.get("label") == "negative" and key in all_keys
        }
        candidate_keys = candidate_keys & all_keys
        tp = len(candidate_keys & labeled_positive)
        fp = len(candidate_keys & labeled_negative)
        fn = len(labeled_positive - candidate_keys)
        tn = len(labeled_negative - candidate_keys)
        precision = tp / (tp + fp) if (tp + fp) else None
        recall = tp / (tp + fn) if (tp + fn) else None
        f1 = (
            2 * precision * recall / (precision + recall)
            if precision is not None and recall is not None and (precision + recall) > 0
            else None
        )
        misclassified = [
            {
                "sessionId": f["sessionId"],
                "frameId": f["frameId"],
                "score": f["scoreboard"]["score"],
                "confidence": f["scoreboard"]["confidence"],
                "label": labels[(f["sessionId"], f["frameId"])].get("label"),
            }
            for f in candidate_frames_sorted
            if labels.get((f["sessionId"], f["frameId"]), {}).get("label") == "negative"
        ]
        false_negatives = [
            {
                "sessionId": frame["sessionId"],
                "frameId": frame["frameId"],
                "score": frame["scoreboard"]["score"],
            }
            for frame in all_frames
            if (frame["sessionId"], frame["frameId"]) in positive_labels
            and not frame["scoreboard"]["candidate"]
        ]
        label_summary = {
            "labelsFile": "scoreboard_labels.jsonl",
            "labeledFrameCount": len(labels),
            "labelCounts": {
                "positive": len(positive_labels),
                "negative": len(
                    [1 for v in labels.values() if v.get("label") == "negative"]
                ),
            },
            "labelSources": sorted(
                {str(v.get("source")) for v in labels.values() if v.get("source")}
            ),
            "evaluationOnLabeledFrames": {
                "truePositives": tp,
                "falsePositives": fp,
                "trueNegatives": tn,
                "falseNegatives": fn,
                "precision": round(precision, 4) if precision is not None else None,
                "recall": round(recall, 4) if recall is not None else None,
                "f1": round(f1, 4) if f1 is not None else None,
            },
            "candidateFalsePositives": misclassified,
            "candidateFalseNegatives": false_negatives,
        }

    output_paths = {
        "framesJsonl": repo_relative(out_dir / "frames.jsonl"),
        "activityGroups": repo_relative(out_dir / "activity_groups.json"),
        "representativesJsonl": repo_relative(out_dir / "representatives.jsonl"),
        "scoreboardCandidatesJsonl": repo_relative(
            out_dir / "scoreboard_candidates.jsonl"
        ),
        "scoreboardLabelsJsonl": repo_relative(out_dir / "scoreboard_labels.jsonl"),
        "contactSheetsManifest": repo_relative(
            out_dir / "contact-sheets" / "manifest.json"
        ),
        "summary": repo_relative(out_dir / "summary.json"),
        "roiCropsKillfeedDir": repo_relative(out_dir / "rois" / "killfeed"),
        "roiCropsScoreboardDir": repo_relative(out_dir / "rois" / "scoreboard"),
        "contactSheetsDir": repo_relative(out_dir / "contact-sheets"),
    }

    summary = {
        "schemaVersion": SCHEMA_VERSION,
        "generatedAt": datetime.now(timezone.utc).isoformat(),
        "tool": "crates/engine/scripts/vision/corpus_catalog.py",
        "capturesDir": repo_relative(captures_dir),
        "outputDir": repo_relative(out_dir),
        "noOcr": True,
        "networkUsed": False,
        "roiProfile": {
            "id": ROI_PROFILE_ID,
            "source": "crates/engine/src/core/vision/layout.rs",
            "referenceViewport": {
                "width": REFERENCE_WIDTH,
                "height": REFERENCE_HEIGHT,
            },
            "rois": {
                name: {
                    "referenceBox": defn["referenceBox"],
                    "normalized": {
                        k: round(v, 8) for k, v in defn["normalized"].items()
                    },
                    "marginPx": defn["marginPx"],
                }
                for name, defn in ROI_DEFINITIONS.items()
            },
            "notes": [
                "killfeed margin is 0: crops use the exact widened layout.rs ROI",
                "crops are source-resolution PNGs of the ROI only; never resized or stretched",
                "signatures/features are computed on downscaled grayscale analysis copies only",
            ],
        },
        "evaluationNormalization": {
            "mode": evaluation_resolution,
            "policyVersion": NORMALIZATION_VERSION,
            "canonicalWidth": CANONICAL_EVALUATION_WIDTH,
            "canonicalHeight": CANONICAL_EVALUATION_HEIGHT,
            "canonicalEvaluationFrame": evaluation_resolution == "canonical-1080p",
            "legacyStage0SourceFrames": sum(
                1
                for frame in all_frames
                if ((frame.get("evaluationNormalization") or {}).get("legacyStage0Source"))
                or (
                    frame.get("sourceWidth") == 1280
                    and frame.get("sourceHeight") == 720
                )
            ),
            "sourceDimensions": {
                dim: sum(
                    1
                    for frame in all_frames
                    if f"{frame.get('sourceWidth', frame['width'])}x{frame.get('sourceHeight', frame['height'])}" == dim
                )
                for dim in sorted(
                    {
                        f"{frame.get('sourceWidth', frame['width'])}x{frame.get('sourceHeight', frame['height'])}"
                        for frame in all_frames
                    }
                )
            },
            "notes": [
                "canonical-1080p normalizes source frames to 1920x1080 with aspect-preserving fit, centered placement and black padding",
                "source mode keeps legacy source-resolution crops for pre-gate compatibility",
                "1280x720 sources are marked legacy because they were downscaled capture artifacts, not native 1080p evidence",
            ],
        },
        "frameCounts": {
            "total": len(all_frames),
            "sessions": len(session_summaries),
            "bySession": {
                s["sessionId"]: s["frameCount"] for s in session_summaries
            },
            "formats": {
                str(fmt): sum(1 for f in all_frames if f["format"] == fmt)
                for fmt in sorted({f["format"] for f in all_frames})
            },
            "dimensions": {
                dim: sum(
                    1
                    for f in all_frames
                    if f"{f['width']}x{f['height']}" == dim
                )
                for dim in sorted({f"{f['width']}x{f['height']}" for f in all_frames})
            },
            "activityTags": {
                "static": sum(1 for f in all_frames if f["activityTag"] == "static"),
                "active": sum(1 for f in all_frames if f["activityTag"] == "active"),
            },
            "scoreboardTags": {
                "candidate": len(candidate_frames_sorted),
                "non_candidate": len(all_frames) - len(candidate_frames_sorted),
            },
        },
        "groupCounts": {
            "totalGroups": len(all_groups),
            "staticGroups": sum(1 for g in all_groups if g["kind"] == "static"),
            "activityGroups": sum(1 for g in all_groups if g["kind"] == "activity"),
            "framesInStaticGroups": sum(
                g["frameCount"] for g in all_groups if g["kind"] == "static"
            ),
            "framesInActivityGroups": sum(
                g["frameCount"] for g in all_groups if g["kind"] == "activity"
            ),
            "representatives": len(representatives),
            "segments": len(all_segments),
            "definitions": activity_groups_payload["definitions"],
        },
        "candidateCounts": {
            "threshold": SCOREBOARD_CANDIDATE_THRESHOLD,
            "total": len(candidate_frames_sorted),
            "bySession": {
                s["sessionId"]: s["scoreboardCandidateCount"]
                for s in session_summaries
            },
            "confidence": {
                level: sum(
                    1
                    for f in candidate_frames_sorted
                    if f["scoreboard"]["confidence"] == level
                )
                for level in ("high", "medium", "low")
            },
        },
        "scoreDistribution": {
            "allFrames": {
                "min": min(all_scores) if all_scores else None,
                "max": max(all_scores) if all_scores else None,
                "mean": round(statistics.mean(all_scores), 3) if all_scores else None,
                "median": round(statistics.median(all_scores), 3) if all_scores else None,
                "histogram10": buckets,
            },
            "candidates": {
                "min": min((f["scoreboard"]["score"] for f in candidate_frames_sorted), default=None),
                "max": max((f["scoreboard"]["score"] for f in candidate_frames_sorted), default=None),
                "mean": round(
                    statistics.mean(
                        [f["scoreboard"]["score"] for f in candidate_frames_sorted]
                    ),
                    3,
                )
                if candidate_frames_sorted
                else None,
                "scores": [
                    {
                        "sessionId": f["sessionId"],
                        "frameId": f["frameId"],
                        "score": f["scoreboard"]["score"],
                        "confidence": f["scoreboard"]["confidence"],
                    }
                    for f in candidate_frames_sorted
                ],
            },
        },
        "labelSummary": label_summary,
        "sessions": session_summaries,
        "skippedSessionDirectories": skipped_sessions,
        "contactSheets": contact_sheets,
        "outputPaths": output_paths,
        "notes": [
            "All frames are retained in frames.jsonl; representatives.jsonl is a conservative subset for faster downstream passes.",
            "Near-identical clustering is anchored to each group's first frame on both killfeed and scoreboard ROIs.",
            "Scoreboard scores are a transparent no-OCR visual heuristic; candidate precision/recall is not guaranteed and labels are seed annotations.",
            "Raw crops, contact sheets and labels stay under gitignored eval/vision/ and are never committed.",
            "Run `python3 crates/engine/scripts/vision/corpus_catalog.py --self-test` for synthetic checks of crop geometry, diff, clustering and scoreboard heuristic.",
            "Use `--evaluation-resolution canonical-1080p` for the canonical 1920x1080 evaluation baseline; source mode crops are source-resolution and legacy 1280x720 metrics remain historical.",
        ],
    }
    write_json(out_dir / "summary.json", summary)
    return summary


def process_corpus(
    captures_dir: Path,
    out_dir: Path,
    select_sessions: list[str] | None = None,
    evaluation_resolution: str = "source",
) -> dict:
    if evaluation_resolution not in ("source", "canonical-1080p"):
        raise ValueError(
            f"unsupported evaluation resolution mode: {evaluation_resolution}"
        )
    sessions, skipped_sessions = discover_sessions(captures_dir)
    if not sessions:
        raise RuntimeError(f"no capture sessions with frames found under {captures_dir}")

    out_dir.mkdir(parents=True, exist_ok=True)
    rois_dir = out_dir / "rois"
    rois_dir.mkdir(parents=True, exist_ok=True)
    labels = load_labels(out_dir)

    if select_sessions:
        targets = resolve_selected_sessions(sessions, select_sessions, captures_dir)
        selected_ids = {session["sessionId"] for session in targets}
        existing_frames = read_jsonl(out_dir / "frames.jsonl")
        existing_groups_payload = {}
        groups_path = out_dir / "activity_groups.json"
        if groups_path.is_file():
            existing_groups_payload = json.loads(groups_path.read_text(encoding="utf-8"))
        existing_reps = read_jsonl(out_dir / "representatives.jsonl")
        existing_summary_path = out_dir / "summary.json"
        existing_summary = {}
        if existing_summary_path.is_file():
            existing_summary = json.loads(existing_summary_path.read_text(encoding="utf-8"))
        if existing_frames:
            if existing_summary and existing_summary.get("schemaVersion") != SCHEMA_VERSION:
                raise RuntimeError(
                    "existing corpus schemaVersion mismatch; run a full rebuild without --capture"
                )
            if any(
                int(frame.get("schemaVersion", SCHEMA_VERSION)) != SCHEMA_VERSION
                for frame in existing_frames
            ):
                raise RuntimeError(
                    "existing frames.jsonl schemaVersion mismatch; run a full rebuild without --capture"
                )
            existing_roi = (existing_summary.get("roiProfile") or {}).get("id")
            if existing_roi not in (None, ROI_PROFILE_ID):
                raise RuntimeError(
                    "existing corpus ROI profile mismatch; run a full rebuild without --capture"
                )
            existing_eval_mode = (
                existing_summary.get("evaluationNormalization") or {}
            ).get("mode")
            if existing_eval_mode not in (None, evaluation_resolution):
                raise RuntimeError(
                    "existing corpus evaluation-resolution mode mismatch; run a full rebuild without --capture"
                )
        old_summaries = {
            entry["sessionId"]: entry
            for entry in existing_summary.get("sessions", [])
            if entry.get("sessionId") not in selected_ids
        }
        all_frames = [
            frame
            for frame in existing_frames
            if frame.get("sessionId") not in selected_ids
        ]
        all_groups = [
            group
            for group in existing_groups_payload.get("groups", [])
            if group.get("sessionId") not in selected_ids
        ]
        all_segments = [
            segment
            for segment in existing_groups_payload.get("segments", [])
            if segment.get("sessionId") not in selected_ids
        ]
        representatives = [
            rep
            for rep in existing_reps
            if rep.get("sessionId") not in selected_ids
        ]
        new_summaries: list[dict] = []
        merge_sheets = True
        overview_sessions: set[str] | None = selected_ids
    else:
        selected_ids = set()
        old_summaries = {}
        all_frames = []
        all_groups = []
        all_segments = []
        representatives = []
        new_summaries = []
        merge_sheets = False
        overview_sessions = None
        targets = sessions
        existing_frames = []

    for session in targets:
        (
            session_frames,
            session_groups,
            session_segments,
            session_reps,
            session_summary,
        ) = process_session(
            session, out_dir, rois_dir, evaluation_resolution=evaluation_resolution
        )
        all_frames.extend(session_frames)
        all_groups.extend(session_groups)
        all_segments.extend(session_segments)
        representatives.extend(session_reps)
        new_summaries.append(session_summary)

    all_session_ids = sorted({frame["sessionId"] for frame in all_frames})
    session_order = {sid: index for index, sid in enumerate(all_session_ids)}
    all_frames.sort(key=lambda f: (session_order[f["sessionId"]], int(f["frameId"])))
    all_groups.sort(
        key=lambda g: (session_order[g["sessionId"]], str(g.get("groupId", "")))
    )
    all_segments.sort(
        key=lambda seg: (
            session_order[seg["sessionId"]],
            str(seg.get("segmentId", "")),
        )
    )
    representatives.sort(
        key=lambda rep: (
            session_order[rep["sessionId"]],
            int(
                (rep.get("representativeForFrames") or [rep.get("frameId", 0)])[0]
            ),
        )
    )

    if select_sessions:
        merged_summaries = {sid: summary for sid, summary in old_summaries.items()}
        for summary in new_summaries:
            merged_summaries[summary["sessionId"]] = summary
        for session_id in all_session_ids:
            if session_id in merged_summaries:
                continue
            session_frames = [f for f in all_frames if f["sessionId"] == session_id]
            session_groups = [g for g in all_groups if g["sessionId"] == session_id]
            first = session_frames[0]
            merged_summaries[session_id] = build_session_summary(
                session_id,
                repo_relative(captures_dir / session_id),
                first.get("manifestPath"),
                first.get("matchLinkPath"),
                first.get("matchLink"),
                session_frames,
                session_groups,
            )
        session_summaries = [merged_summaries[sid] for sid in all_session_ids]
    else:
        session_summaries = sorted(new_summaries, key=lambda entry: entry["sessionId"])

    return finalize_corpus(
        out_dir,
        captures_dir,
        all_frames,
        all_groups,
        all_segments,
        representatives,
        session_summaries,
        skipped_sessions,
        labels,
        overview_sessions=overview_sessions,
        merge_sheets=merge_sheets,
        evaluation_resolution=evaluation_resolution,
    )


def generate_contact_sheets(
    out_dir: Path,
    all_frames: list[dict],
    candidate_frames: list[dict],
    labels: dict[tuple[str, int], dict],
    overview_sessions: set[str] | None = None,
    merge_existing: bool = False,
) -> dict:
    sheets_dir = out_dir / "contact-sheets"
    sheets_dir.mkdir(parents=True, exist_ok=True)
    overview_font = load_font(9)
    overview_label_h = 15
    candidate_font = load_font(11)
    candidate_label_h = 46
    sheet_records = []

    existing_sheets: list[dict] = []
    if merge_existing and (sheets_dir / "manifest.json").is_file():
        try:
            existing_sheets = json.loads(
                (sheets_dir / "manifest.json").read_text(encoding="utf-8")
            ).get("sheets", [])
        except (json.JSONDecodeError, OSError):
            existing_sheets = []
    # If merging but there is no old manifest, regenerate all overview sheets.
    if merge_existing and not existing_sheets:
        overview_sessions = None

    def load_thumb(frame: dict, box: tuple[int, int]) -> tuple[Image.Image, int, int]:
        path = Path(frame["path"])
        if not path.is_absolute():
            path = REPO_ROOT / path
        with Image.open(path) as image:
            # JPEG thumbnails only need a reduced decode; draft() lets libjpeg
            # produce the reduced image directly instead of full QHD decode.
            if image.format == "JPEG":
                image.draft("RGB", box)
            return contain_resize(image, box[0], box[1])

    sessions_order = []
    frames_by_session: dict[str, list[dict]] = {}
    for frame in all_frames:
        sid = frame["sessionId"]
        if sid not in frames_by_session:
            sessions_order.append(sid)
            frames_by_session[sid] = []
        frames_by_session[sid].append(frame)
    session_rank = {sid: index for index, sid in enumerate(sessions_order)}

    overview_records: list[dict] = []
    if merge_existing:
        for record in existing_sheets:
            if (
                record.get("kind") == "overview"
                and record.get("sessionId") not in (overview_sessions or set())
            ):
                overview_records.append(record)

    per_page = OVERVIEW_COLUMNS * OVERVIEW_ROWS
    overview_targets = (
        set(overview_sessions) if overview_sessions is not None else set(sessions_order)
    )
    with ThreadPoolExecutor(max_workers=IO_WORKERS) as thumb_pool:
        for sid in sessions_order:
            if sid not in overview_targets:
                continue
            # Remove stale pages for this session before regenerating them.
            for old_page in sheets_dir.glob(f"overview-{sid}-p*.jpg"):
                old_page.unlink()
            session_frames = sorted(frames_by_session[sid], key=lambda f: f["frameId"])
            for page_index in range(0, len(session_frames), per_page):
                page_frames = session_frames[page_index : page_index + per_page]
                rows = max(1, math.ceil(len(page_frames) / OVERVIEW_COLUMNS))
                sheet = Image.new(
                    "RGB",
                    (
                        OVERVIEW_COLUMNS * OVERVIEW_THUMB[0],
                        rows * (OVERVIEW_THUMB[1] + overview_label_h),
                    ),
                    (18, 18, 18),
                )
                draw = ImageDraw.Draw(sheet)
                thumbs = list(
                    thumb_pool.map(
                        lambda frame: load_thumb(frame, OVERVIEW_THUMB), page_frames
                    )
                )
                for i, (frame, (thumb, ox, oy)) in enumerate(
                    zip(page_frames, thumbs)
                ):
                    col = i % OVERVIEW_COLUMNS
                    row = i // OVERVIEW_COLUMNS
                    x = col * OVERVIEW_THUMB[0]
                    y = row * (OVERVIEW_THUMB[1] + overview_label_h)
                    sheet.paste(thumb, (x + ox, y + overview_label_h + oy))
                    marker = "*" if frame["scoreboard"]["candidate"] else " "
                    label = f"{frame['sessionId']} #{frame['frameId']}{marker}"
                    draw.text(
                        (x + 2, y + 2),
                        label,
                        fill=(245, 245, 245),
                        font=overview_font,
                    )
                page_no = page_index // per_page + 1
                filename = f"overview-{sid}-p{page_no:02d}.jpg"
                sheet.save(sheets_dir / filename, format="JPEG", quality=88)
                overview_records.append(
                    {
                        "kind": "overview",
                        "path": f"contact-sheets/{filename}",
                        "sessionId": sid,
                        "page": page_no,
                        "columns": OVERVIEW_COLUMNS,
                        "rows": rows,
                        "thumbnail": {
                            "width": OVERVIEW_THUMB[0],
                            "height": OVERVIEW_THUMB[1],
                        },
                        "frameIds": [f["frameId"] for f in page_frames],
                        "frameCount": len(page_frames),
                        "labelFormat": "full sessionId #frameId; trailing * marks scoreboard heuristic candidate",
                    }
                )
        overview_records.sort(
            key=lambda record: (
                session_rank.get(record.get("sessionId"), 10**9),
                int(record.get("page", 0)),
            )
        )
        sheet_records.extend(overview_records)

        # Candidate sheet(s), highest score first. Always regenerate globally
        # because targeted sessions can change the ranking.
        for old_candidate_page in sheets_dir.glob("scoreboard-candidates-p*.jpg"):
            old_candidate_page.unlink()
        cand_per_page = CANDIDATE_COLUMNS * CANDIDATE_ROWS
        for page_index in range(0, len(candidate_frames), cand_per_page):
            page_frames = candidate_frames[page_index : page_index + cand_per_page]
            rows = max(1, math.ceil(len(page_frames) / CANDIDATE_COLUMNS))
            sheet = Image.new(
                "RGB",
                (
                    CANDIDATE_COLUMNS * CANDIDATE_THUMB[0],
                    rows * (CANDIDATE_THUMB[1] + candidate_label_h),
                ),
                (16, 16, 16),
            )
            draw = ImageDraw.Draw(sheet)
            thumbs = list(
                thumb_pool.map(
                    lambda frame: load_thumb(frame, CANDIDATE_THUMB), page_frames
                )
            )
            for i, (frame, (thumb, ox, oy)) in enumerate(
                zip(page_frames, thumbs)
            ):
                col = i % CANDIDATE_COLUMNS
                row = i // CANDIDATE_COLUMNS
                x = col * CANDIDATE_THUMB[0]
                y = row * (CANDIDATE_THUMB[1] + candidate_label_h)
                sheet.paste(thumb, (x + ox, y + candidate_label_h + oy))
                rank = page_index + i + 1
                sb = frame["scoreboard"]
                label = f"#{rank} {frame['sessionId']} #{frame['frameId']}"
                label2 = f"score={sb['score']:.1f} conf={sb['confidence']} r{frame['round']} {frame['roundPhase']}"
                draw.text((x + 3, y + 2), label, fill=(255, 255, 255), font=candidate_font)
                draw.text(
                    (x + 3, y + 15), label2, fill=(210, 220, 210), font=candidate_font
                )
                label_record = labels.get((frame["sessionId"], frame["frameId"]))
                if label_record:
                    label3 = f"GT: {label_record.get('label')}"
                    draw.text(
                        (x + 3, y + 28), label3, fill=(190, 235, 190), font=candidate_font
                    )
            page_no = page_index // cand_per_page + 1
            filename = f"scoreboard-candidates-p{page_no:02d}.jpg"
            sheet.save(sheets_dir / filename, format="JPEG", quality=88)
            sheet_records.append(
                {
                    "kind": "scoreboard_candidates",
                    "path": f"contact-sheets/{filename}",
                    "page": page_no,
                    "columns": CANDIDATE_COLUMNS,
                    "rows": rows,
                    "thumbnail": {
                        "width": CANDIDATE_THUMB[0],
                        "height": CANDIDATE_THUMB[1],
                    },
                    "frameIds": [f["frameId"] for f in page_frames],
                    "sessions": sorted({f["sessionId"] for f in page_frames}),
                    "frameCount": len(page_frames),
                    "labelFormat": "line1 rank + full sessionId #frameId; line2 score/confidence/round/phase; line3 optional GT label",
                    "candidateRankRange": [
                        page_index + 1,
                        page_index + len(page_frames),
                    ],
                }
            )

    manifest = {
        "schemaVersion": SCHEMA_VERSION,
        "generatedAt": datetime.now(timezone.utc).isoformat(),
        "sheetCount": len(sheet_records),
        "sheets": sheet_records,
        "notes": [
            "Overview sheets page through every frame per session (8x8 grid).",
            "Candidate sheets show only heuristic scoreboard candidates sorted by score descending (4x6 grid).",
            "Thumbnails preserve source aspect ratio inside their cells; they are review artifacts only.",
            "If scoreboard_labels.jsonl exists, candidate labels show GT=<label>.",
        ],
    }
    write_json(sheets_dir / "manifest.json", manifest)
    return manifest


def run_self_test() -> int:
    checks = 0

    def check(condition: bool, message: str) -> None:
        nonlocal checks
        if not condition:
            raise AssertionError(message)
        checks += 1

    # 1. ROI geometry at reference and capture dimensions.
    kf_ref = roi_box_for_frame("killfeed", 1366, 768)
    sb_ref = roi_box_for_frame("scoreboard", 1366, 768)
    check(
        (kf_ref["x"], kf_ref["y"], kf_ref["w"], kf_ref["h"]) == (930, 40, 436, 195),
        f"killfeed reference box mismatch: {kf_ref}",
    )
    check(
        (sb_ref["x"], sb_ref["y"], sb_ref["w"], sb_ref["h"]) == (220, 185, 930, 390),
        f"scoreboard reference box mismatch: {sb_ref}",
    )
    kf_720 = roi_box_for_frame("killfeed", 1280, 720)
    sb_720 = roi_box_for_frame("scoreboard", 1280, 720)
    check(
        (kf_720["x"], kf_720["y"], kf_720["w"], kf_720["h"]) == (871, 37, 409, 184),
        f"killfeed 1280x720 box mismatch: {kf_720}",
    )
    check(
        (sb_720["x"], sb_720["y"], sb_720["w"], sb_720["h"]) == (206, 173, 872, 367),
        f"scoreboard 1280x720 box mismatch: {sb_720}",
    )
    check(
        kf_720["x"] == math.floor(930 / 1366 * 1280)
        and kf_720["right"] == math.ceil(1366 / 1366 * 1280)
        and kf_720["bottom"] == math.ceil(235 / 768 * 720),
        "killfeed floor/ceil scaling mismatch",
    )

    # 1b. Canonical 1080p evaluation normalization plan and geometry.
    check(
        plan_for_size(2560, 1440)["contentWidth"] == CANONICAL_EVALUATION_WIDTH
        and plan_for_size(2560, 1440)["contentHeight"] == CANONICAL_EVALUATION_HEIGHT
        and plan_for_size(1280, 720)["contentWidth"] == CANONICAL_EVALUATION_WIDTH
        and plan_for_size(1280, 720)["offsetX"] == 0
        and plan_for_size(3440, 1440)["contentWidth"] == CANONICAL_EVALUATION_WIDTH
        and plan_for_size(3440, 1440)["contentHeight"] == 804
        and plan_for_size(3440, 1440)["offsetY"] == 138
        and plan_for_size(1024, 768)["contentWidth"] == 1440
        and plan_for_size(1024, 768)["offsetX"] == 240
        and plan_for_size(2560, 1440)["version"] == NORMALIZATION_VERSION,
        "canonical evaluation normalization plan mismatch",
    )

    # 2. Crop preserves source pixels/coordinates (no stretch/resample).
    synthetic = Image.new("RGB", (200, 100))
    pixels = synthetic.load()
    for y in range(100):
        for x in range(200):
            pixels[x, y] = ((x * 3) % 256, (y * 5) % 256, ((x + y) * 7) % 256)
    norm = {"x": 0.10, "y": 0.20, "w": 0.50, "h": 0.60}
    box = normalized_rect_to_pixel_box(norm, 200, 100)
    crop = synthetic.crop((box["x"], box["y"], box["right"], box["bottom"]))
    check(crop.size == (box["w"], box["h"]), "crop size must equal pixel box without resizing")
    check(
        crop.getpixel((0, 0)) == synthetic.getpixel((box["x"], box["y"])),
        "crop top-left pixel must map to source coordinate",
    )
    check(
        crop.getpixel((crop.width - 1, crop.height - 1))
        == synthetic.getpixel((box["right"] - 1, box["bottom"] - 1)),
        "crop bottom-right pixel must map to source coordinate",
    )

    # 3. Diff metrics and signature determinism.
    img_a = Image.new("L", (32, 24), 40)
    img_b = img_a.copy()
    for y in range(4, 8):
        for x in range(4, 8):
            img_b.putpixel((x, y), 240)
    identical = image_diff_metrics(img_a, img_a)
    check(identical["meanAbsDiff"] == 0.0 and identical["changedPixelRatio"] == 0.0, "identical diff must be zero")
    changed = image_diff_metrics(img_a, img_b)
    expected_ratio = 16 / (32 * 24)
    check(abs(changed["changedPixelRatio"] - expected_ratio) < 1e-6, f"changed ratio mismatch: {changed}")
    expected_mad = 16 * abs(240 - 40) / (32 * 24)
    check(abs(changed["meanAbsDiff"] - expected_mad) < 1e-3, f"changed mean abs diff mismatch: {changed}")
    sig_a, raw_a = make_signature(img_a)
    sig_a2, raw_a2 = make_signature(img_a)
    sig_b, raw_b = make_signature(img_b)
    check(sig_a == sig_a2 and raw_a == raw_a2, "signature must be deterministic")
    check(
        len(base64.b64decode(sig_a["data"])) == SIGNATURE_SIZE * SIGNATURE_SIZE,
        "signature payload length mismatch",
    )
    check(signature_mean_abs_diff(raw_a, raw_a) == 0.0, "identical signatures must have zero distance")
    check(signature_mean_abs_diff(raw_a, raw_b) > 0.0, "changed signature distance should be positive")
    _, raw_c = make_signature(Image.new("L", (32, 24), 220))
    check(signature_mean_abs_diff(raw_a, raw_c) > 50.0, "bright signature distance should be large")

    # 4. Scoreboard heuristic on synthetic panels.
    panel = Image.new("RGB", (320, 180), (185, 175, 150))
    draw = ImageDraw.Draw(panel)
    draw.rectangle((80, 34, 240, 146), fill=(42, 42, 46))
    for y in range(42, 140, 8):
        draw.line((90, y, 230, y), fill=(120, 120, 125), width=1)
    for x in range(100, 230, 18):
        draw.line((x, 44, x, 136), fill=(80, 80, 85), width=1)
    features = extract_scoreboard_features(panel)
    scored = score_scoreboard_candidate(features, threshold=SCOREBOARD_CANDIDATE_THRESHOLD)
    check(scored["candidate"] and scored["score"] >= SCOREBOARD_CANDIDATE_THRESHOLD, f"synthetic scoreboard panel not detected: {scored}")

    bright = Image.new("RGB", (320, 180), (170, 160, 130))
    bright_score = score_scoreboard_candidate(
        extract_scoreboard_features(bright), threshold=SCOREBOARD_CANDIDATE_THRESHOLD
    )
    check(not bright_score["candidate"], f"bright plain frame falsely detected: {bright_score}")
    near_black = Image.new("RGB", (320, 180), (2, 2, 2))
    black_score = score_scoreboard_candidate(
        extract_scoreboard_features(near_black), threshold=SCOREBOARD_CANDIDATE_THRESHOLD
    )
    check(not black_score["candidate"], f"near-black frame falsely detected: {black_score}")
    left_panel = Image.new("RGB", (320, 180), (185, 175, 150))
    draw_left = ImageDraw.Draw(left_panel)
    draw_left.rectangle((0, 20, 230, 160), fill=(40, 40, 44))
    for y in range(30, 150, 8):
        draw_left.line((10, y, 220, y), fill=(130, 130, 135), width=1)
    left_score = score_scoreboard_candidate(
        extract_scoreboard_features(left_panel), threshold=SCOREBOARD_CANDIDATE_THRESHOLD
    )
    check(not left_score["candidate"], f"left-anchored buy-menu-like panel falsely detected: {left_score}")

    # 5. Synthetic end-to-end catalog: crop, diff, anchored cluster, reps, sheets.
    with tempfile.TemporaryDirectory(prefix="gegenschlag-corpus-selftest-") as temp_name:
        temp = Path(temp_name)
        captures = temp / "captures"
        session_dir = captures / "synthetic-session"
        frames_dir = session_dir / "capture" / "frames"
        frames_dir.mkdir(parents=True)
        out_dir = temp / "out"

        def make_pattern(seed: int) -> Image.Image:
            image = Image.new("RGB", (320, 180), (20, 20, 20))
            px = image.load()
            for y in range(180):
                for x in range(320):
                    v = (x * (seed + 1) + y * (seed + 3) + seed * 37) % 256
                    px[x, y] = (v, (v * 3 + seed) % 256, (255 - v) % 256)
            return image

        pattern_a = make_pattern(1)
        pattern_b = make_pattern(5)
        pattern_c = make_pattern(9)
        frame_patterns = [pattern_a, pattern_a.copy(), pattern_b, pattern_c, pattern_c.copy()]
        manifest_frames = []
        for index, pattern in enumerate(frame_patterns, start=1):
            frame_id = 100 + index
            filename = f"frame-{frame_id:08d}.png"
            pattern.save(frames_dir / filename, format="PNG")
            manifest_frames.append(
                {
                    "frameId": frame_id,
                    "sessionId": "synthetic-session",
                    "capturedAtMs": 1000000 + index * 1000,
                    "trigger": "timed",
                    "width": 320,
                    "height": 180,
                    "format": "png",
                    "filePath": f"capture/frames/{filename}",
                    "correlation": {
                        "round": 1,
                        "roundPhase": "live",
                        "map": "de_test",
                        "mapPhase": "live",
                        "payloadSeq": index,
                        "payloadReceivedAtMs": 1000000 + index * 1000,
                        "deltaMs": 0,
                        "absDeltaMs": 0,
                        "skewToleranceMs": 250,
                        "withinTolerance": True,
                        "matchQuality": "within_tolerance",
                    },
                }
            )
        (session_dir / "capture" / "manifest.json").write_text(
            json.dumps({"format": 0, "sessionId": "synthetic-session", "frames": manifest_frames}),
            encoding="utf-8",
        )
        (session_dir / "match-link.json").write_text(
            json.dumps({"sessionId": "synthetic-session", "map": "de_test", "demo": "synthetic.dem"}),
            encoding="utf-8",
        )

        summary = process_corpus(captures, out_dir)
        frames_rows = read_jsonl(out_dir / "frames.jsonl")
        check(len(frames_rows) == 5, f"expected 5 synthetic frames, got {len(frames_rows)}")
        check(summary["frameCounts"]["total"] == 5, "summary frame count mismatch")
        groups_payload = json.loads((out_dir / "activity_groups.json").read_text(encoding="utf-8"))
        kinds = [group["kind"] for group in groups_payload["groups"]]
        check(kinds == ["static", "activity", "static"], f"unexpected synthetic groups: {kinds}")
        reps = read_jsonl(out_dir / "representatives.jsonl")
        check(len(reps) == 3, f"expected 3 representatives, got {len(reps)}")
        check(
            [row["frameId"] for row in reps] == [101, 103, 104],
            f"unexpected representative ids: {[row['frameId'] for row in reps]}",
        )
        check(frames_rows[0]["activityTag"] == "static" and frames_rows[1]["activityTag"] == "static", "first static cluster tags wrong")
        check(frames_rows[2]["activityTag"] == "active", "changed frame should be active")
        check(frames_rows[0]["consecutiveDiff"]["killfeed"] is None, "first frame diff should be null")
        check(frames_rows[1]["consecutiveDiff"]["killfeed"]["changedPixelRatio"] == 0.0, "identical consecutive frame diff should be zero")
        check(frames_rows[1]["consecutiveDiff"]["scoreboard"]["meanAbsDiff"] == 0.0, "identical scoreboard diff should be zero")
        check(frames_rows[0]["demo"] == "synthetic.dem", "demo should propagate from match-link")
        check(frames_rows[0]["matchLink"]["demo"] == "synthetic.dem", "match-link summary missing")
        kf_row = frames_rows[0]["roiBoxes"]["killfeed"]
        crop_path = out_dir / frames_rows[0]["roiCrops"]["killfeed"]
        with Image.open(crop_path) as crop_image:
            check(crop_image.size == (kf_row["w"], kf_row["h"]), "saved crop size must match ROI box")
        check((out_dir / "scoreboard_candidates.jsonl").is_file(), "scoreboard candidates file missing")
        check((out_dir / "contact-sheets" / "manifest.json").is_file(), "contact sheet manifest missing")
        sheet_manifest = json.loads((out_dir / "contact-sheets" / "manifest.json").read_text(encoding="utf-8"))
        check(sheet_manifest["sheetCount"] >= 1, "expected at least one contact sheet")
        for sheet in sheet_manifest["sheets"]:
            check((out_dir / sheet["path"]).is_file(), f"missing contact sheet {sheet['path']}")

        # Targeted/merge mode: add a second session without rebuilding the first.
        session2_dir = captures / "synthetic-session-2"
        frames2_dir = session2_dir / "capture" / "frames"
        frames2_dir.mkdir(parents=True)
        manifest_frames2 = []
        for index, pattern in enumerate([pattern_a, pattern_b], start=1):
            frame_id = 200 + index
            filename = f"frame-{frame_id:08d}.png"
            pattern.save(frames2_dir / filename, format="PNG")
            manifest_frames2.append(
                {
                    "frameId": frame_id,
                    "sessionId": "synthetic-session-2",
                    "capturedAtMs": 2000000 + index * 1000,
                    "trigger": "timed",
                    "width": 320,
                    "height": 180,
                    "format": "png",
                    "filePath": f"capture/frames/{filename}",
                    "correlation": {
                        "round": 2,
                        "roundPhase": "live",
                        "map": "de_test",
                        "mapPhase": "live",
                        "payloadSeq": index,
                        "payloadReceivedAtMs": 2000000 + index * 1000,
                        "deltaMs": 0,
                        "absDeltaMs": 0,
                        "skewToleranceMs": 250,
                        "withinTolerance": True,
                        "matchQuality": "within_tolerance",
                    },
                }
            )
        (session2_dir / "capture" / "manifest.json").write_text(
            json.dumps(
                {
                    "format": 0,
                    "sessionId": "synthetic-session-2",
                    "frames": manifest_frames2,
                }
            ),
            encoding="utf-8",
        )
        # Add an out-of-match/menu frame to verify matchWindow filtering at indexing time.
        outside_filename = "frame-00000203.png"
        pattern_a.save(frames2_dir / outside_filename, format="PNG")
        manifest_frames2.append(
            {
                "frameId": 203,
                "sessionId": "synthetic-session-2",
                "capturedAtMs": 2003000,
                "trigger": "timed",
                "width": 320,
                "height": 180,
                "format": "png",
                "filePath": f"capture/frames/{outside_filename}",
                "correlation": {
                    "round": 2,
                    "roundPhase": "freezetime",
                    "map": "de_test",
                    "mapPhase": "gameover",
                    "payloadSeq": 3,
                    "payloadReceivedAtMs": 2003000,
                    "flags": ["gameover", "menu", "map_removed"],
                },
            }
        )
        (session2_dir / "capture" / "manifest.json").write_text(
            json.dumps(
                {
                    "format": 0,
                    "sessionId": "synthetic-session-2",
                    "frames": manifest_frames2,
                }
            ),
            encoding="utf-8",
        )
        (session2_dir / "match-link.json").write_text(
            json.dumps(
                {
                    "sessionId": "synthetic-session-2",
                    "map": "de_test",
                    "demo": "synthetic-2.dem",
                    "matchWindow": {
                        "startSeq": 1,
                        "endSeq": 2,
                        "startReceivedAtMs": 2001000,
                        "endReceivedAtMs": 2002000,
                    },
                }
            ),
            encoding="utf-8",
        )
        old_overview = out_dir / "contact-sheets" / "overview-synthetic-session-p01.jpg"
        check(old_overview.is_file(), "first-session overview page missing before merge")
        old_first_frame = frames_rows[0]
        summary_merged = process_corpus(
            captures, out_dir, select_sessions=["synthetic-session-2"]
        )
        merged_frames = read_jsonl(out_dir / "frames.jsonl")
        check(len(merged_frames) == 7, f"targeted merge frame count wrong: {len(merged_frames)}")
        check(summary_merged["frameCounts"]["total"] == 7, "merged summary frame total wrong")
        check(
            [s["sessionId"] for s in summary_merged["sessions"]]
            == ["synthetic-session", "synthetic-session-2"],
            "merged session summaries wrong",
        )
        check(
            any(frame["frameId"] == 201 for frame in merged_frames)
            and any(frame["frameId"] == 102 for frame in merged_frames),
            "merged frames lost a session",
        )
        merged_first = next(
            frame
            for frame in merged_frames
            if frame["sessionId"] == "synthetic-session" and frame["frameId"] == 101
        )
        check(
            merged_first["sha256"] == old_first_frame["sha256"]
            and merged_first["groupId"] == old_first_frame["groupId"],
            "unchanged session frame metadata changed during merge",
        )
        merged_groups = json.loads(
            (out_dir / "activity_groups.json").read_text(encoding="utf-8")
        )
        group_sessions = [g["sessionId"] for g in merged_groups["groups"]]
        check(
            "synthetic-session" in group_sessions
            and "synthetic-session-2" in group_sessions,
            "merged activity groups lost a session",
        )
        check(old_overview.is_file(), "unchanged overview page disappeared during merge")
        new_overview = out_dir / "contact-sheets" / "overview-synthetic-session-2-p01.jpg"
        check(new_overview.is_file(), "targeted session overview page missing")
        check(
            not (
                out_dir
                / "rois"
                / "killfeed"
                / "synthetic-session-2"
                / "frame-00000203.png"
            ).exists(),
            "outside-match frame was indexed despite matchWindow filter",
        )
        check(
            merged_frames[-1]["frameId"] == 202,
            "outside-match frame leaked into merged frames",
        )
        merged_sheet_manifest = json.loads(
            (out_dir / "contact-sheets" / "manifest.json").read_text(encoding="utf-8")
        )
        check(
            {s["sessionId"] for s in merged_sheet_manifest["sheets"] if s["kind"] == "overview"}
            == {"synthetic-session", "synthetic-session-2"},
            "merged contact sheet manifest overview sessions wrong",
        )
        for sheet in merged_sheet_manifest["sheets"]:
            check((out_dir / sheet["path"]).is_file(), f"missing merged contact sheet {sheet['path']}")
        # Full rebuild remains available and includes both sessions.
        full_again = process_corpus(captures, out_dir)
        check(full_again["frameCounts"]["total"] == 7, "full rebuild after merge wrong")

        # Canonical evaluation mode normalizes 1440p source frames to 1920x1080
        # and maps ROI crops into canonical canvas coordinates.
        canonical_captures = temp / "canonical-captures"
        canonical_session = canonical_captures / "synthetic-1440p"
        canonical_frames_dir = canonical_session / "capture" / "frames"
        canonical_frames_dir.mkdir(parents=True)
        canonical_pattern = Image.new("RGB", (2560, 1440), (28, 36, 54))
        canonical_pattern.save(
            canonical_frames_dir / "frame-00000301.png", format="PNG"
        )
        (canonical_session / "capture" / "manifest.json").write_text(
            json.dumps(
                {
                    "format": 0,
                    "sessionId": "synthetic-1440p",
                    "frames": [
                        {
                            "frameId": 301,
                            "sessionId": "synthetic-1440p",
                            "capturedAtMs": 3000000,
                            "trigger": "timed",
                            "width": 2560,
                            "height": 1440,
                            "format": "png",
                            "filePath": "capture/frames/frame-00000301.png",
                        }
                    ],
                }
            ),
            encoding="utf-8",
        )
        canonical_out = temp / "canonical-out"
        canonical_summary = process_corpus(
            canonical_captures,
            canonical_out,
            evaluation_resolution="canonical-1080p",
        )
        canonical_row = read_jsonl(canonical_out / "frames.jsonl")[0]
        check(
            canonical_row["width"] == CANONICAL_EVALUATION_WIDTH
            and canonical_row["height"] == CANONICAL_EVALUATION_HEIGHT
            and canonical_row["sourceWidth"] == 2560
            and canonical_row["sourceHeight"] == 1440
            and canonical_row["evaluationNormalization"]["canonicalEvaluationFrame"]
            and canonical_row["evaluationNormalization"]["plan"]["contentWidth"]
            == CANONICAL_EVALUATION_WIDTH
            and canonical_summary["evaluationNormalization"]["mode"]
            == "canonical-1080p"
            and canonical_summary["evaluationNormalization"]["legacyStage0SourceFrames"] == 0,
            "canonical 1440p evaluation frame metadata mismatch",
        )
        canonical_crop = canonical_out / canonical_row["roiCrops"]["scoreboard"]
        with Image.open(canonical_crop) as crop_image:
            sb = canonical_row["roiBoxes"]["scoreboard"]
            check(
                crop_image.size == (sb["w"], sb["h"])
                and sb["w"] > 1000
                and sb["h"] > 500,
                "canonical scoreboard ROI crop size mismatch",
            )

    print(f"self-test OK ({checks} checks)")
    return 0


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=(
            "Build no-OCR corpus catalog, ROI crops, activity groups, representatives, "
            "scoreboard candidate tags and contact sheets from capture manifests."
        )
    )
    parser.add_argument(
        "--captures",
        type=Path,
        default=DEFAULT_CAPTURES,
        help=f"capture root directory (default: {repo_relative(DEFAULT_CAPTURES)})",
    )
    parser.add_argument(
        "--out",
        type=Path,
        default=DEFAULT_OUT,
        help=f"output corpus directory (default: {repo_relative(DEFAULT_OUT)})",
    )
    parser.add_argument(
        "--capture",
        "--session",
        dest="capture_selectors",
        action="append",
        default=[],
        metavar="SESSION",
        help="only process this capture session id/dir and merge into existing output (repeatable); default rebuilds all",
    )
    parser.add_argument(
        "--evaluation-resolution",
        choices=("source", "canonical-1080p"),
        default="source",
        help=(
            "evaluation frame policy: source keeps source-resolution crops (legacy / old corpus), "
            "canonical-1080p normalizes each frame to 1920x1080 with aspect-preserving black padding"
        ),
    )
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="run deterministic synthetic self-tests and exit without reading real frames",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    if args.self_test:
        return run_self_test()
    captures = args.captures if args.captures.is_absolute() else (Path.cwd() / args.captures)
    out_dir = args.out if args.out.is_absolute() else (Path.cwd() / args.out)
    summary = process_corpus(
        captures.resolve(),
        out_dir.resolve(),
        select_sessions=args.capture_selectors or None,
        evaluation_resolution=args.evaluation_resolution,
    )
    print(
        json.dumps(
            {
                "status": "ok",
                "frames": summary["frameCounts"]["total"],
                "groups": summary["groupCounts"]["totalGroups"],
                "staticGroups": summary["groupCounts"]["staticGroups"],
                "representatives": summary["groupCounts"]["representatives"],
                "scoreboardCandidates": summary["candidateCounts"]["total"],
                "outputDir": summary["outputDir"],
                "summary": summary["outputPaths"]["summary"],
                "labelsEvaluated": summary["labelSummary"] is not None,
            },
            indent=2,
        )
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
