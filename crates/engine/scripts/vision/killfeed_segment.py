#!/usr/bin/env python3
"""Stage 2 offline killfeed row segmentation prototype (no OCR, Pillow+stdlib).

Consumes Stage 1A row strips (and their metadata) and splits each row into
separate roles and icon tokens for future recognition-only OCR:

    [ killer name ] [ "+" [ assister name ] ] [ weapon ] [ modifiers ] [ victim name ]

Semantic invariants (ADR-003/005/008/009):
  * Assister is distinct from killer. Assists pay no kill-reward money; the
    killer and every assister are always emitted as separate role boxes and
    fields. A `+` text marker is its own token box, never merged into a name.
  * Icons/modifiers (weapon, headshot, wallbang/penetrate, smoke, no-scope,
    blind, in-air, suicide, honor, flash-assist) are separate from name boxes.
  * Unknown/unmatched icon-like blobs are preserved as raw/unknown tokens and
    still delimit name regions; icons are never required to accept killer+victim.
  * Knife visual variants share canonical weapon class `knife` (raw variant kept,
    variant ambiguity not flagged as a weapon-identity conflict). Shotguns and
    other weapons keep exact raw identities; close top-2 matches preserve
    ambiguity/warnings instead of collapsing.
  * Color/team side is not inferred here; only shapes/geometry/roles.

Usage:
    python3 crates/engine/scripts/vision/killfeed_segment.py --self-test
    python3 crates/engine/scripts/vision/killfeed_segment.py \
        --manifest eval/vision/icons/cs2-2000955/manifest.json \
        --rows-dir eval/vision/killfeed-detector/rows \
        --frames eval/vision/killfeed-detector/frames.jsonl \
        --source-frames eval/vision/corpus/frames.jsonl \
        --output eval/vision/killfeed-segmentation --write-debug --save-name-strips
"""
from __future__ import annotations

import argparse
import hashlib
import json
import math
import sys
import tempfile
import time
from pathlib import Path

from PIL import Image, ImageDraw

REPO_ROOT = Path(__file__).resolve().parents[4]
DEFAULT_MANIFEST = REPO_ROOT / "eval" / "vision" / "icons" / "cs2-local" / "manifest.json"
DEFAULT_ROWS = REPO_ROOT / "eval" / "vision" / "killfeed-detector" / "rows"
DEFAULT_FRAMES = REPO_ROOT / "eval" / "vision" / "killfeed-detector" / "frames.jsonl"
DEFAULT_OUTPUT = REPO_ROOT / "eval" / "vision" / "killfeed-segmentation"

SCHEMA_VERSION = 1
ALGO_VERSION = "killfeed-segmentation-v1"
TOOL_NAME = "crates/engine/scripts/vision/killfeed_segment.py"
STAGE_BOUNDARY = "stage2-row-content-split-no-ocr"

# Reference killfeed CSS geometry: icon image height 24 CSS px, label font 16.
REF_ICON_CSS_HEIGHT = 24.0
REF_FRAME_HEIGHT = 1080.0
REF_ROW_HEIGHT = 22.0

DEFAULT_MIN_ICON_SCORE = 0.68
DEFAULT_MARGIN = 0.04
DEFAULT_ASPECT_TOL = 0.40
DEFAULT_HUD_SCALE = 1.0
# Pair-merged icon candidates (disjoint silhouettes of one glyph) need a much
# stronger match than single components, because merging unrelated background
# or text fragments can create accidental long-weapon shapes.
DEFAULT_MERGED_MIN_SCORE = 0.78
DEFAULT_MERGED_GAIN = 0.10


def round3(v: float) -> float:
    return round(float(v), 3)


def ramp(v: float, lo: float, hi: float) -> float:
    if hi <= lo:
        return 1.0 if v >= hi else 0.0
    return max(0.0, min(1.0, (v - lo) / (hi - lo)))


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def rect_dict(x: int, y: int, w: int, h: int) -> dict:
    return {"x": int(x), "y": int(y), "w": int(w), "h": int(h)}


# --- manifest / templates ----------------------------------------------------


class TemplateSet:
    def __init__(self, manifest_path: Path):
        self.manifest_path = manifest_path
        self.root = manifest_path.parent
        manifest = json.loads(manifest_path.read_text())
        self.manifest = manifest
        self.templates: list[dict] = []
        self.by_id: dict[str, dict] = {}
        for t in manifest.get("templates", []):
            if not t.get("matchInKillfeed", True):
                continue
            gray = Image.open(self.root / t["file"]).convert("L")
            alpha = Image.open(self.root / t["alphaFile"]).convert("L")
            item = {
                "id": t.get("rawIconId") or t.get("weapon"),
                "rawIconId": t.get("rawIconId") or t.get("weapon"),
                "iconClass": t.get("iconClass", "unknown"),
                "canonicalWeaponId": t.get("canonicalWeaponId"),
                "semanticGroup": t.get("semanticGroup"),
                "modifierFlags": list(t.get("modifierFlags", [])),
                "isKnife": bool(t.get("isKnife", False)),
                "isWeapon": bool(t.get("isWeapon", False)),
                "isModifier": bool(t.get("isModifier", False)),
                "isEnvironment": bool(t.get("isEnvironment", False)),
                "isAssistMarker": bool(t.get("isAssistMarker", False)),
                "meaning": t.get("meaning", ""),
                "economyClass": t.get("economyClass"),
                "economyRuleVerified": bool(t.get("economyRuleVerified", False)),
                "contentHeightRatio": float(t.get("contentHeightRatio", 1.0)),
                "aspect": gray.width / float(gray.height),
                "gray": gray,
                "alpha": alpha,
            }
            self.templates.append(item)
            self.by_id[item["id"]] = item
        self._resize_cache: dict[tuple[str, int, int], list[float]] = {}

    def resized_gray(self, tid: str, w: int, h: int) -> list[float]:
        key = (tid, w, h)
        cached = self._resize_cache.get(key)
        if cached is not None:
            return cached
        img = self.by_id[tid]["gray"].resize((w, h), Image.LANCZOS)
        data = [float(v) for v in img.tobytes()]
        self._resize_cache[key] = data
        return data


def load_row_metadata(frames_path: Path | None, source_frames_path: Path | None):
    row_index: dict[tuple, dict] = {}
    frame_by_key: dict[tuple, dict] = {}
    if frames_path and frames_path.is_file():
        for line in frames_path.read_text().splitlines():
            if not line.strip():
                continue
            f = json.loads(line)
            key = (f.get("sessionId"), f.get("frameId"))
            frame_by_key[key] = f
            for r in f.get("rows", []):
                row_index[(f.get("sessionId"), f.get("frameId"), r.get("slot"), r.get("rowId"))] = {
                    "row": r,
                    "frame": f,
                }
    source_dims: dict[str, tuple[int, int]] = {}
    if source_frames_path and source_frames_path.is_file():
        for line in source_frames_path.read_text().splitlines():
            if not line.strip():
                continue
            f = json.loads(line)
            if f.get("sessionId") and f.get("width") and f.get("height"):
                source_dims.setdefault(f["sessionId"], (int(f["width"]), int(f["height"])))
    return row_index, frame_by_key, source_dims


# --- row analysis ------------------------------------------------------------


def components_from_mask(mask: list[bytearray], W: int, H: int) -> list[dict]:
    seen = [bytearray(H) for _ in range(W)]
    comps = []
    for x in range(W):
        for y in range(H):
            if not mask[x][y] or seen[x][y]:
                continue
            stack = [(x, y)]
            seen[x][y] = 1
            pts = []
            while stack:
                cx, cy = stack.pop()
                pts.append((cx, cy))
                for dx in (-1, 0, 1):
                    nx = cx + dx
                    if nx < 0 or nx >= W:
                        continue
                    for dy in (-1, 0, 1):
                        ny = cy + dy
                        if 0 <= ny < H and mask[nx][ny] and not seen[nx][ny]:
                            seen[nx][ny] = 1
                            stack.append((nx, ny))
            xs = [p[0] for p in pts]
            ys = [p[1] for p in pts]
            x0, x1 = min(xs), max(xs)
            y0, y1 = min(ys), max(ys)
            comps.append(
                {
                    "x0": x0,
                    "y0": y0,
                    "x1": x1,
                    "y1": y1,
                    "w": x1 - x0 + 1,
                    "h": y1 - y0 + 1,
                    "area": len(pts),
                    "pts": pts,
                }
            )
    return comps


def build_row_model(im: Image.Image, contrast_thr: int = 28, luma_min: int = 70):
    """Compute luma/saturation maps, column-background masks and components.

    `mask` combines brightness contrast (white/grey icons, faded grey text)
    with a chromatic-name rule (CT/T coloured names can be dimmer than a bright
    translucent plate). `icon_mask` keeps only low-saturation bright pixels so
    weapon/modifier icons can be isolated even when they touch coloured names.
    """
    W, H = im.size
    rgb = list(im.convert("RGB").get_flattened_data() if hasattr(im, "get_flattened_data") else im.convert("RGB").getdata())
    luma = [((r * 299 + g * 587 + b * 114) // 1000) for (r, g, b) in rgb]
    sat = [(max(r, g, b) - min(r, g, b)) for (r, g, b) in rgb]
    lum2 = [[luma[y * W + x] for y in range(H)] for x in range(W)]
    col_bg = [0] * W
    col_bg_rgb = [(0, 0, 0)] * W
    mask = [bytearray(H) for _ in range(W)]
    icon_mask = [bytearray(H) for _ in range(W)]
    for x in range(W):
        col = sorted(lum2[x][2 : max(3, H - 2)])
        bg = col[max(0, int(len(col) * 0.25))] if col else 0
        col_bg[x] = bg
        ys = range(2, max(3, H - 2))
        rs = sorted(rgb[y * W + x][0] for y in ys)
        gs = sorted(rgb[y * W + x][1] for y in ys)
        bs = sorted(rgb[y * W + x][2] for y in ys)
        mid = len(rs) // 2
        bg_rgb = (rs[mid], gs[mid], bs[mid])
        col_bg_rgb[x] = bg_rgb
        for y in range(1, H - 1):
            l = lum2[x][y]
            idx = y * W + x
            r, g, b = rgb[idx]
            bright = l - bg >= contrast_thr and l >= luma_min
            cd = max(abs(r - bg_rgb[0]), abs(g - bg_rgb[1]), abs(b - bg_rgb[2]))
            colorful = (
                sat[idx] >= 30
                and l >= 70
                and b > r + 20
                and b > g + 5
                and cd >= 28
            )
            if bright or colorful:
                mask[x][y] = 1
            if bright and sat[idx] <= 65:
                icon_mask[x][y] = 1
    comps = components_from_mask(mask, W, H)
    icon_comps = components_from_mask(icon_mask, W, H)
    return {
        "W": W,
        "H": H,
        "rgb": rgb,
        "luma": luma,
        "sat": sat,
        "col_bg": col_bg,
        "col_bg_rgb": col_bg_rgb,
        "mask": mask,
        "icon_mask": icon_mask,
        "comps": comps,
        "icon_comps": icon_comps,
    }


def comp_saturation(model: dict, comp: dict) -> float:
    W = model["W"]
    rgb = model["rgb"]
    vals = []
    for x, y in comp["pts"]:
        r, g, b = rgb[y * W + x]
        vals.append(max(r, g, b) - min(r, g, b))
    vals.sort()
    return vals[len(vals) // 2] if vals else 0.0


def _is_line_noise(comp: dict, W: int) -> bool:
    if comp["h"] <= 3 and comp["w"] >= max(24, int(0.28 * W)):
        return True
    if comp["w"] >= int(0.45 * W) and comp["h"] <= 7:
        return True
    return False


def find_content_region(model: dict, expected_icon_h: float) -> dict:
    W, H = model["W"], model["H"]
    comps = [
        c
        for c in model["comps"]
        if c["area"] >= 2
        and not _is_line_noise(c, W)
        and c["w"] <= max(20, int(0.6 * W))
        and c["h"] <= H - 1
    ]
    if not comps:
        return {"comps": [], "left": W, "right": W, "valid": False}
    # Anchor at rightmost substantial component (row strips are right-anchored).
    substantial = [c for c in comps if c["area"] >= 3 and c["h"] >= 3]
    anchor_pool = substantial or comps
    anchor = max(anchor_pool, key=lambda c: (c["x1"], -c["area"]))
    content = {id(anchor): anchor}
    left = anchor["x0"]
    gap_thresh = max(5, int(round(0.55 * expected_icon_h)))
    remaining = sorted(comps, key=lambda c: -c["x1"])
    changed = True
    while changed:
        changed = False
        best = None
        for c in remaining:
            if id(c) in content:
                continue
            if c["x1"] < left:
                gap = left - c["x1"]
                if gap <= gap_thresh:
                    if best is None or c["x1"] > best["x1"]:
                        best = c
        if best is not None:
            content[id(best)] = best
            left = min(left, best["x0"])
            changed = True
    chosen = sorted(content.values(), key=lambda c: c["x0"])
    return {
        "comps": chosen,
        "left": left,
        "right": max(c["x1"] for c in chosen),
        "valid": True,
        "excludedCount": len(comps) - len(chosen),
    }


def patch_signal(model: dict, x0: int, y0: int, w: int, h: int) -> list[float]:
    W = model["W"]
    luma = model["luma"]
    vals = [float(luma[(y0 + yy) * W + (x0 + xx)]) for yy in range(h) for xx in range(w)]
    # ZNCC removes the constant plate background offset itself; keep raw luma.
    return vals


def match_patch(model: dict, box: tuple[int, int, int, int], templates: TemplateSet, aspect_tol: float):
    x0, y0, w, h = box
    if w < 2 or h < 2:
        return []
    ps = patch_signal(model, x0, y0, w, h)
    mp = sum(ps) / len(ps)
    vp = sum((v - mp) ** 2 for v in ps)
    if vp <= 1e-6:
        return []
    patch_aspect = w / float(h)
    scores = []
    for t in templates.templates:
        ta = t["aspect"]
        if abs(patch_aspect - ta) / ta > aspect_tol:
            continue
        tv = templates.resized_gray(t["id"], w, h)
        mt = sum(tv) / len(tv)
        vt = sum((v - mt) ** 2 for v in tv)
        if vt <= 1e-6:
            continue
        cov = 0.0
        for i in range(len(ps)):
            cov += (ps[i] - mp) * (tv[i] - mt)
        z = cov / math.sqrt(vp * vt)
        if z > 0.05:
            scores.append((z, t["id"]))
    scores.sort(key=lambda it: (-it[0], it[1]))
    return scores[:5]


def match_patch_best(
    model: dict,
    comp: dict,
    templates: TemplateSet,
    aspect_tol: float,
    W: int,
    H: int,
) -> tuple[list[tuple[float, str]], tuple[int, int, int, int]]:
    """Match a component bbox with both exact bbox and 1px anti-alias padding."""
    best_box = None
    merged: dict[str, float] = {}
    best_top = -2.0
    for pad in (0, 1):
        x0 = max(0, comp["x0"] - pad)
        y0 = max(0, comp["y0"] - pad)
        x1 = min(W - 1, comp["x1"] + pad)
        y1 = min(H - 1, comp["y1"] + pad)
        box = (x0, y0, x1 - x0 + 1, y1 - y0 + 1)
        scores = match_patch(model, box, templates, aspect_tol)
        if scores and scores[0][0] > best_top:
            best_top = scores[0][0]
            best_box = box
        # Always prefer the 1px padded box as the visual icon extent when the
        # row isn't clipped, while merging scores from both boxes per template.
        for sc, tid in scores:
            if tid not in merged or sc > merged[tid]:
                merged[tid] = sc
        if pad == 1:
            best_box = box if best_box is None else best_box
    if best_box is None:
        best_box = (comp["x0"], comp["y0"], comp["w"], comp["h"])
    combined = sorted(((sc, tid) for tid, sc in merged.items()), key=lambda it: (-it[0], it[1]))[:5]
    return combined, best_box


def classify_icon_match(
    scores: list[tuple[float, str]],
    templates: TemplateSet,
    min_score: float,
    margin: float,
):
    if not scores:
        return None
    top_score, top_id = scores[0]
    conf = ((top_score - min_score) / max(1e-3, 1.0 - min_score)) * 0.5 + 0.5 if top_score >= min_score else 0.0
    top = templates.by_id[top_id]
    # Distinct raw candidates that pass threshold-ish (keep close top matches).
    close = [(s, tid) for s, tid in scores if tid != top_id]
    ambiguous = False
    ambiguous_with = []
    raw_variant_ambiguous = False
    class_conf = conf
    if top["isKnife"]:
        knife_best = max((s for s, tid in scores if templates.by_id[tid]["isKnife"]), default=top_score)
        nonknife = [(s, tid) for s, tid in scores if not templates.by_id[tid]["isKnife"]]
        nonknife_score = nonknife[0][0] if nonknife else 0.0
        class_top = knife_best
        class_conf = (
            ((class_top - min_score) / max(1e-3, 1.0 - min_score)) * 0.5 + 0.5
            if class_top >= min_score
            else 0.0
        )
        knife_variants = [(s, tid) for s, tid in scores if templates.by_id[tid]["isKnife"] and tid != top_id]
        if knife_variants and knife_best - knife_variants[0][0] < margin:
            raw_variant_ambiguous = True
        if nonknife_score >= min_score and class_top - nonknife_score < margin:
            ambiguous = True
            ambiguous_with = [tid for s, tid in nonknife if class_top - s < margin][:3]
        elif knife_variants and raw_variant_ambiguous:
            ambiguous_with = [tid for s, tid in knife_variants if knife_best - s < margin][:3]
    else:
        if len(close) >= 1:
            s2, tid2 = close[0]
            if top_score - s2 < margin and s2 >= min_score:
                ambiguous = True
                ambiguous_with = [tid for s, tid in close if top_score - s < margin][:3]
    accepted = top_score >= min_score
    decision = "matched" if accepted and not ambiguous else ("ambiguous" if accepted else "unmatched")
    return {
        "rawIconId": top_id,
        "weapon": top_id,
        "canonicalWeaponId": top["canonicalWeaponId"] if not top["isKnife"] else "knife",
        "iconClass": top["iconClass"],
        "semanticGroup": top["semanticGroup"],
        "modifierFlags": top["modifierFlags"],
        "isKnife": top["isKnife"],
        "isWeapon": top["isWeapon"],
        "isModifier": top["isModifier"],
        "isEnvironment": top["isEnvironment"],
        "isAssistMarker": top["isAssistMarker"],
        "meaning": top["meaning"],
        "score": round3(top_score),
        "confidence": round3(conf if accepted else 0.0),
        "classConfidence": round3(class_conf if accepted else 0.0),
        "threshold": min_score,
        "unambiguous": bool(accepted and not ambiguous),
        "ambiguous": bool(accepted and ambiguous),
        "ambiguousWith": ambiguous_with if accepted else [],
        "rawVariantAmbiguous": bool(raw_variant_ambiguous),
        "unknown": False,
        "decision": decision,
        "topCandidates": [
            {
                "rawIconId": tid,
                "score": round3(s),
                "semanticGroup": templates.by_id[tid]["semanticGroup"],
                "isKnife": templates.by_id[tid]["isKnife"],
            }
            for s, tid in scores[:3]
        ],
    }


def is_plus_glyph(comp: dict, model: dict) -> tuple[bool, float]:
    """Detect the small isolated '+' assist marker glyph shape."""
    w, h, pts = comp["w"], comp["h"], comp["pts"]
    if w < 3 or h < 3 or w > 12 or h > 12:
        return False, 0.0
    if not (0.5 <= w / float(h) <= 1.6):
        return False, 0.0
    grid = [[0] * w for _ in range(h)]
    x0, y0 = comp["x0"], comp["y0"]
    for x, y in pts:
        grid[y - y0][x - x0] = 1
    # Must be a single connected shape with cross/plus structure: a near-full
    # horizontal bar and a near-full vertical stem crossing near the middle.
    row_cov = [sum(r) for r in grid]
    col_cov = [sum(grid[y][x] for y in range(h)) for x in range(w)]
    max_row = max(row_cov)
    max_col = max(col_cov)
    if max_row < max(3, int(math.ceil(0.7 * w))):
        return False, 0.0
    if max_col < max(3, int(math.ceil(0.7 * h))):
        return False, 0.0
    rows = [r for r, c in enumerate(row_cov) if c >= 0.7 * w]
    cols = [c for c, v in enumerate(col_cov) if v >= 0.7 * h]
    rows = [r for r in rows if 0.2 * h <= r <= 0.8 * h]
    cols = [c for c in cols if 0.2 * w <= c <= 0.8 * w]
    if not rows or not cols:
        return False, 0.0
    # Require arms on both sides of the center: plus, not T/F/L.
    c = cols[len(cols) // 2]
    r = rows[len(rows) // 2]
    if grid[r][0] == 0 or grid[r][w - 1] == 0:
        return False, 0.0
    if grid[0][c] == 0 or grid[h - 1][c] == 0:
        return False, 0.0
    fill = comp["area"] / float(w * h)
    if fill < 0.16 or fill > 0.75:
        return False, 0.0
    score = 0.5 + 0.25 * (max_row / float(w)) + 0.25 * (max_col / float(h))
    return True, min(1.0, score)


def union_bbox(comps: list[dict]) -> dict | None:
    if not comps:
        return None
    x0 = min(c["x0"] for c in comps)
    y0 = min(c["y0"] for c in comps)
    x1 = max(c["x1"] for c in comps)
    y1 = max(c["y1"] for c in comps)
    return rect_dict(x0, y0, x1 - x0 + 1, y1 - y0 + 1)


def shift_rect(rect: dict, dx: int, dy: int) -> dict:
    return rect_dict(rect["x"] + dx, rect["y"] + dy, rect["w"], rect["h"])


def comp_contrast(model: dict, comp: dict) -> float:
    W, H = model["W"], model["H"]
    luma = model["luma"]
    xs = [p[0] for p in comp["pts"]]
    ys = [p[1] for p in comp["pts"]]
    vals = []
    for x, y in comp["pts"]:
        col = sorted(luma[yy * W + x] for yy in range(1, H - 1))
        bg = col[max(0, int(len(col) * 0.25))]
        vals.append(luma[y * W + x] - bg)
    vals.sort()
    return float(vals[len(vals) // 2]) if vals else 0.0


def _is_glyph_comp(comp: dict, W: int, max_w: int, max_h: int) -> bool:
    if comp["area"] < 2 or comp["h"] <= 2:
        return False
    if _is_line_noise(comp, W):
        return False
    if comp["w"] > max_w or comp["h"] > max_h:
        return False
    return True


def _rects_overlap(a: dict, b: dict, pad: int = 0) -> bool:
    return not (
        a["x"] + a["w"] - 1 + pad < b["x"]
        or b["x"] + b["w"] - 1 + pad < a["x"]
        or a["y"] + a["h"] - 1 + pad < b["y"]
        or b["y"] + b["h"] - 1 + pad < a["y"]
    )


def _touches_strip_edge(comp: dict, H: int) -> bool:
    """True for components touching the top/bottom row-strip border.

    Killfeed glyphs/icons sit inside the row band; components clipped by or
    bleeding into the strip edge are background/adjacent-row noise (e.g. stray
    `y=1` pixels in faded rows).
    """
    guard = max(1, int(round(H * 0.05)))
    return comp["y0"] <= guard or comp["y1"] >= H - 1


def _plus_runs_at(model: dict, cx: int, cy: int):
    """Measure the raw-luma horizontal/vertical stroke runs through (cx, cy).

    Returns (h_span, v_span, left_arm, right_arm, up_arm, down_arm).
    """
    W, H = model["W"], model["H"]
    luma = model["luma"]
    col_bg = model["col_bg"]

    def contrast(px: int, py: int) -> int:
        if px < 0 or px >= W or py < 0 or py >= H:
            return -999
        return luma[py * W + px] - col_bg[px]

    if contrast(cx, cy) < 8 or luma[cy * W + cx] < 65:
        return 0, 0, 0, 0, 0, 0
    xl = cx
    while xl > 0 and contrast(xl - 1, cy) >= 8 and luma[cy * W + xl - 1] >= 65:
        xl -= 1
    xr = cx
    while xr + 1 < W and contrast(xr + 1, cy) >= 8 and luma[cy * W + xr + 1] >= 65:
        xr += 1
    yt = cy
    while yt > 0 and contrast(cx, yt - 1) >= 8 and luma[(yt - 1) * W + cx] >= 65:
        yt -= 1
    yb = cy
    while yb + 1 < H and contrast(cx, yb + 1) >= 8 and luma[(yb + 1) * W + cx] >= 65:
        yb += 1
    return xr - xl + 1, yb - yt + 1, cx - xl, xr - cx, cy - yt, yb - cy


def _plus_run_ok(r) -> bool:
    hs, vs, la, ra, ua, da = r
    if hs < 4 or vs < 4 or hs > 10 or vs > 9:
        return False
    if min(la, ra, ua, da) < 1:
        return False
    # Reject letter-like asymmetric crossings (e.g. a 'd' stem at one edge).
    if max(la, ra) * 3 > (hs - 1) * 2 + 1:
        return False
    if max(ua, da) * 3 > (vs - 1) * 2 + 1:
        return False
    return True


def detect_plus_marker(comp: dict, model: dict) -> tuple[bool, float]:
    """Detect the isolated killfeed '+' assist separator glyph.

    Works on both the full cross shape (when the mask captures it) and the
    horizontal-bar-only fragment (when only the bright bar passes threshold):
    the raw luma / column-background contrast is checked for a vertical stem
    crossing a horizontal bar, with balanced arms and near-square shape so
    letters like 't'/'d'/'k' are not mistaken for a plus.
    """
    w, h = comp["w"], comp["h"]
    if w < 3 or w > 9 or h < 3 or h > 8:
        return False, 0.0
    if not (0.65 <= w / float(h) <= 1.9):
        return False, 0.0
    fill = comp["area"] / float(w * h)
    if fill > 0.68:
        return False, 0.0
    grid = [[0] * w for _ in range(h)]
    x0, y0 = comp["x0"], comp["y0"]
    for x, y in comp["pts"]:
        grid[y - y0][x - x0] = 1
    row_cov = [sum(r) for r in grid]
    col_cov = [sum(grid[y][x] for y in range(h)) for x in range(w)]

    candidates: list[tuple[int, int]] = []  # (cx, cy)
    # Full-cross path: near-full row and column crossing near the centre.
    if h >= 4 and w >= 4:
        full_rows = [r for r in range(h) if row_cov[r] >= max(3, int(math.ceil(0.9 * w)))]
        full_cols = [c for c in range(w) if col_cov[c] >= max(3, int(math.ceil(0.9 * h)))]
        for r in full_rows:
            for c in full_cols:
                if not (0.3 * (h - 1) <= r <= 0.7 * (h - 1) and 0.3 * (w - 1) <= c <= 0.7 * (w - 1)):
                    continue
                if grid[r][0] and grid[r][w - 1] and grid[0][c] and grid[h - 1][c]:
                    candidates.append((x0 + c, y0 + r))
    # Bar-fragment path: bright horizontal bar whose vertical stem was dimmer.
    if not candidates and h <= 3 and w >= 3 and w / float(h) >= 1.2:
        r = max(range(h), key=lambda rr: row_cov[rr])
        if row_cov[r] >= max(3, int(math.ceil(0.75 * w))):
            xs = [x for x in range(w) if grid[r][x]]
            if xs:
                candidates.append((x0 + (min(xs) + max(xs)) // 2, y0 + r))
    # Blurred/merged plus recovery: faded rows can fuse the small plus with
    # noise into a dense square-ish blob whose mask lacks a clean full cross,
    # but the raw luma still contains a centred long-bar cross. Keep this very
    # narrow (only larger square blobs, strong symmetrical arms) so letters
    # are not mistaken for a plus.
    if not candidates and 8 <= w <= 9 and 6 <= h <= 7 and 0.5 <= fill <= 0.68:
        found = None
        for yy in range(y0 + int(h * 0.35), y0 + int(h * 0.65) + 1):
            for xx in range(x0 + int(w * 0.25), x0 + int(w * 0.75) + 1):
                r = _plus_runs_at(model, xx, yy)
                hs, vs, la, ra, ua, da = r
                if not (8 <= hs <= 10 and 4 <= vs <= 6 and la >= 3 and ra >= 3 and ua >= 2 and da >= 2):
                    continue
                if max(la, ra) * 3 > (hs - 1) * 2 + 1 or max(ua, da) * 3 > (vs - 1) * 2 + 1:
                    continue
                found = (xx, yy)
                break
            if found:
                break
        if found:
            candidates.append(found)
    best = 0.0
    for cx, cy in candidates:
        s1 = _plus_runs_at(model, cx, cy)
        # Test immediate x neighbours too (stem may be 1px off bar centre).
        best_r = s1 if _plus_run_ok(s1) else None
        for dx in (-1, 1):
            s2 = _plus_runs_at(model, cx + dx, cy)
            if _plus_run_ok(s2) and (best_r is None or s2[1] > best_r[1]):
                best_r = s2
        if best_r is None:
            continue
        hs, vs = best_r[0], best_r[1]
        score = 0.5 * ramp(hs, 4, 6) + 0.5 * ramp(vs, 4, 6)
        best = max(best, min(1.0, score))
    if best <= 0.0:
        return False, 0.0
    return True, best


def _unknown_icon_match(scores: list[tuple[float, str]], templates: TemplateSet, min_icon_score: float) -> dict:
    return {
        "rawIconId": None,
        "weapon": None,
        "canonicalWeaponId": None,
        "iconClass": "unknown",
        "semanticGroup": "unknown",
        "modifierFlags": [],
        "isKnife": False,
        "isWeapon": False,
        "isModifier": False,
        "isEnvironment": False,
        "isAssistMarker": False,
        "meaning": "unmatched/unknown icon-like token (raw preserved)",
        "score": round3(scores[0][0]) if scores else 0.0,
        "confidence": 0.0,
        "classConfidence": 0.0,
        "threshold": min_icon_score,
        "unambiguous": False,
        "ambiguous": True,
        "ambiguousWith": [scores[0][1]] if scores else [],
        "rawVariantAmbiguous": False,
        "unknown": True,
        "decision": "unknown_icon",
        "topCandidates": [
            {
                "rawIconId": tid,
                "score": round3(s),
                "semanticGroup": templates.by_id[tid]["semanticGroup"],
                "isKnife": templates.by_id[tid]["isKnife"],
            }
            for s, tid in scores[:3]
        ],
    }


def _accept_merged_match(
    score: float, best_single: float, merged_min_score: float
) -> bool:
    """Gate pair-merged icon candidates against accidental long-shape merges."""
    return (
        score >= merged_min_score
        and score >= best_single + DEFAULT_MERGED_GAIN
    )


def segment_row(
    im: Image.Image,
    templates: TemplateSet,
    *,
    expected_icon_h: float,
    min_icon_score: float = DEFAULT_MIN_ICON_SCORE,
    margin: float = DEFAULT_MARGIN,
    aspect_tol: float = DEFAULT_ASPECT_TOL,
    row_meta: dict | None = None,
) -> dict:
    model = build_row_model(im)
    W, H = model["W"], model["H"]
    icon_min_h = max(4, int(round(0.55 * expected_icon_h)))
    icon_min_area = max(12, int(round(0.08 * expected_icon_h * expected_icon_h)))
    unknown_icon_h = max(9, int(round(0.68 * expected_icon_h)))
    max_icon_w = max(24, int(round(expected_icon_h * 6.0)))
    max_content_comp_w = max(72, int(round(expected_icon_h * 4.5)))
    max_glyph_h = max(9, int(round(expected_icon_h * 0.68)))
    gap_thresh = max(5, int(round(0.55 * expected_icon_h)))
    warnings: list[str] = []
    ambiguities: list[str] = []

    # --- isolated neutral/white icon components + template anchors -----------
    # Some weapon/modifier glyphs are visually disjoint pieces (e.g. stock +
    # receiver, pistol slide + grip, grenade body + handle); evaluate single
    # component boxes and near-adjacent pairs, then keep non-overlapping
    # high-scoring anchors. Pair-merged boxes must match much more strongly than
    # either piece alone, so unrelated background fragments cannot fuse into
    # accidental long-weapon shapes.
    piece_min_h = max(4, int(round(0.30 * expected_icon_h)))
    pieces = [
        c
        for c in model["icon_comps"]
        if c["h"] >= piece_min_h
        and c["w"] >= 3
        and c["w"] <= max_icon_w
        and c["area"] >= max(8, int(round(0.03 * expected_icon_h * expected_icon_h)))
        and not _is_line_noise(c, W)
        and not _touches_strip_edge(c, H)
    ]
    pieces.sort(key=lambda c: c["x0"])
    piece_best_cache: dict[tuple, float] = {}

    def _best_piece_score(comp: dict) -> float:
        key = (comp["x0"], comp["y0"], comp["x1"], comp["y1"])
        if key not in piece_best_cache:
            sc, _box = match_patch_best(model, comp, templates, aspect_tol, W, H)
            piece_best_cache[key] = sc[0][0] if sc else 0.0
        return piece_best_cache[key]

    merge_gap = max(4, int(round(0.30 * expected_icon_h)))
    cand_boxes = []
    seen_boxes = set()
    for c in pieces:
        key = (c["x0"], c["y0"], c["x1"], c["y1"])
        if key not in seen_boxes:
            seen_boxes.add(key)
            cand_boxes.append(c)
        # A low-saturation icon core on a coloured plate can be a subset of a
        # brighter full-mask component (e.g. white skull + red-tinted burst).
        # Offer the containing compact mask component as an extra candidate.
        for m in model["comps"]:
            if not (
                m["x0"] <= c["x0"]
                and m["x1"] >= c["x1"]
                and m["y0"] <= c["y0"]
                and m["y1"] >= c["y1"]
            ):
                continue
            if (m["x0"], m["y0"], m["x1"], m["y1"]) == key:
                continue
            if _touches_strip_edge(m, H) or _is_line_noise(m, W):
                continue
            if m["w"] > max_icon_w or m["h"] > max(icon_min_h + 4, int(round(expected_icon_h * 1.4))):
                continue
            if m["area"] < c["area"] or m["area"] > 4 * c["area"]:
                continue
            mkey = (m["x0"], m["y0"], m["x1"], m["y1"])
            if mkey in seen_boxes:
                continue
            seen_boxes.add(mkey)
            cand_boxes.append(
                {
                    "x0": m["x0"],
                    "y0": m["y0"],
                    "x1": m["x1"],
                    "y1": m["y1"],
                    "w": m["w"],
                    "h": m["h"],
                    "area": m["area"],
                    "pts": m["pts"],
                    "mask_expanded": True,
                }
            )
    for i in range(len(pieces)):
        a = pieces[i]
        for j in range(i + 1, len(pieces)):
            b = pieces[j]
            gap = b["x0"] - a["x1"] - 1
            if gap > merge_gap:
                break
            if gap < -2:
                continue
            if not (a["y0"] <= b["y1"] and b["y0"] <= a["y1"]):
                continue
            x0 = min(a["x0"], b["x0"])
            y0 = min(a["y0"], b["y0"])
            x1 = max(a["x1"], b["x1"])
            y1 = max(a["y1"], b["y1"])
            if (x1 - x0 + 1) > max_icon_w or (y1 - y0 + 1) > max(icon_min_h + 4, int(round(expected_icon_h * 1.4))):
                continue
            merged = {"x0": x0, "y0": y0, "x1": x1, "y1": y1}
            if _touches_strip_edge(merged, H):
                continue
            key = (x0, y0, x1, y1)
            if key in seen_boxes:
                continue
            seen_boxes.add(key)
            pts = a["pts"] + b["pts"]
            cand_boxes.append(
                {
                    "x0": x0,
                    "y0": y0,
                    "x1": x1,
                    "y1": y1,
                    "w": x1 - x0 + 1,
                    "h": y1 - y0 + 1,
                    "area": len(pts),
                    "pts": pts,
                    "merged": True,
                    "merged_best_single": max(_best_piece_score(a), _best_piece_score(b)),
                }
            )
    merged_min_score = max(DEFAULT_MERGED_MIN_SCORE, min_icon_score + DEFAULT_MERGED_GAIN)
    anchor_cands = []
    for comp in cand_boxes:
        if (
            comp["h"] < icon_min_h
            or comp["w"] < 4
            or comp["w"] > max_icon_w
            or comp["area"] < icon_min_area
        ):
            continue
        scores, box = match_patch_best(model, comp, templates, aspect_tol, W, H)
        m = classify_icon_match(scores, templates, min_icon_score, margin)
        if m is not None and m["decision"] in ("matched", "ambiguous"):
            if comp.get("merged") and not _accept_merged_match(
                m["score"], comp.get("merged_best_single", 0.0), merged_min_score
            ):
                continue
            anchor_cands.append(
                {
                    "comp": comp,
                    "match": m,
                    "rect": rect_dict(*box),
                    "score": m["score"],
                }
            )
    anchors = []
    for cand in sorted(anchor_cands, key=lambda a: (-a["score"], a["rect"]["x"])):
        if any(_rects_overlap(cand["rect"], kept["rect"], 0) for kept in anchors):
            continue
        anchors.append(cand)

    anchor_rects = [a["rect"] for a in anchors]
    unk_icon_comps: list[dict] = []
    for c in model["icon_comps"]:
        if c["h"] < unknown_icon_h or c["w"] < 5 or c["w"] > max_icon_w:
            continue
        if _touches_strip_edge(c, H):
            continue
        if c["area"] < max(30, int(round(0.12 * expected_icon_h * expected_icon_h))):
            continue
        # A component that is already a normal text glyph (not just a
        # tall-narrow fragment) must stay name text, not become an unknown icon
        # -- unless it is a tall wide blob with no tightly adjacent normal
        # glyphs (background/occluded icon-like blob, not a name fragment).
        if _is_glyph_comp(c, W, max_content_comp_w, max_glyph_h):
            detached_blob = False
            if c["h"] >= max_glyph_h and c["w"] >= 15:
                tight_gap = max(2, int(round(0.2 * expected_icon_h)))
                tight_neighbors = 0
                for o in model["comps"]:
                    if (o["x0"], o["y0"], o["x1"], o["y1"]) == (c["x0"], c["y0"], c["x1"], c["y1"]):
                        continue
                    if o["area"] < 4 or o["h"] > max_glyph_h - 2:
                        continue
                    if o["y1"] < c["y0"] or o["y0"] > c["y1"]:
                        continue
                    gap = (
                        c["x0"] - o["x1"] - 1
                        if o["x1"] < c["x0"]
                        else o["x0"] - c["x1"] - 1
                    )
                    if gap <= tight_gap:
                        tight_neighbors += 1
                if tight_neighbors == 0:
                    detached_blob = True
            if not detached_blob:
                continue
        if any(_rects_overlap(rect_dict(c["x0"], c["y0"], c["w"], c["h"]), r, 1) for r in anchor_rects):
            continue
        unk_icon_comps.append(c)

    text_comps: list[dict] = []
    anchor_icons: list[dict] = []
    unknown_boxes: list[dict] = []
    content_left, content_right = 0, W - 1
    band_y0, band_y1 = 0, H - 1

    if anchors:
        strong = [a for a in anchors if a["score"] >= max(0.70, min_icon_score + 0.05)]
        pool = strong or anchors
        seed = min(pool, key=lambda a: (a["rect"]["x"], -a["score"]))
        # Remove matched icon pixels so touching names split cleanly.
        text_mask = [bytearray(row) for row in model["mask"]]
        for a in anchors:
            r = a["rect"]
            for x in range(max(0, r["x"] - 1), min(W, r["x"] + r["w"] + 1)):
                for y in range(max(0, r["y"] - 1), min(H, r["y"] + r["h"] + 1)):
                    text_mask[x][y] = 0
        raw_text_comps = components_from_mask(text_mask, W, H)
        tall_narrow_h = max(14, int(round(expected_icon_h * 0.9)))

        def _glyph_ok(c: dict) -> bool:
            crect = rect_dict(c["x0"], c["y0"], c["w"], c["h"])
            if any(
                _rects_overlap(crect, rect_dict(u["x0"], u["y0"], u["w"], u["h"]), 0)
                for u in unk_icon_comps
            ):
                return False
            return _is_glyph_comp(c, W, max_content_comp_w, max_glyph_h) or (
                c["area"] >= 3
                and not _is_line_noise(c, W)
                and c["w"] <= 10
                and c["h"] <= tall_narrow_h
                and not (
                    c["h"] >= 8
                    and c["area"] / float(c["w"] * c["h"]) > 0.68
                )
            )

        glyphs = [c for c in raw_text_comps if _glyph_ok(c)]
        # Units for right-anchored content-chain expansion around the seed icon.
        units = []
        for c in glyphs:
            units.append(
                {"kind": "text", "id": id(c), "comp": c, "x0": c["x0"], "x1": c["x1"], "y0": c["y0"], "y1": c["y1"]}
            )
        for a in anchors:
            r = a["rect"]
            units.append(
                {
                    "kind": "icon",
                    "id": id(a),
                    "anchor": a,
                    "x0": r["x"],
                    "x1": r["x"] + r["w"] - 1,
                    "y0": r["y"],
                    "y1": r["y"] + r["h"] - 1,
                }
            )
        # Also allow tall low-saturation icon blobs to delimit content if unmatched.
        for c in unk_icon_comps:
            units.append(
                {
                    "kind": "unknown_icon",
                    "id": id(c),
                    "comp": c,
                    "x0": c["x0"],
                    "x1": c["x1"],
                    "y0": c["y0"],
                    "y1": c["y1"],
                }
            )
        seed_unit = next(u for u in units if u["id"] == id(seed))
        seed_cy = seed["rect"]["y"] + (seed["rect"]["h"] - 1) / 2.0
        band_half = max(4.0, expected_icon_h * 0.38)
        band_y0 = seed_cy - band_half
        band_y1 = seed_cy + band_half
        included = {seed_unit["id"]}
        left = seed_unit["x0"]
        right = seed_unit["x1"]

        def v_overlap(u):
            cy = (u["y0"] + u["y1"]) / 2.0
            return band_y0 <= cy <= band_y1

        changed = True
        while changed:
            changed = False
            cand = [
                u
                for u in units
                if u["id"] not in included
                and u["kind"] != "unknown_icon"
                and v_overlap(u)
                and u["x0"] < left
                and left - u["x1"] <= gap_thresh
                and u["x1"] <= left + gap_thresh
            ]
            if cand:
                u = max(cand, key=lambda uu: (uu["x1"], -uu["x0"]))
                included.add(u["id"])
                left = min(left, u["x0"])
                changed = True
            cand = [
                u
                for u in units
                if u["id"] not in included
                and v_overlap(u)
                and u["x1"] > right
                and u["x0"] - right <= gap_thresh
                and u["x0"] >= right - gap_thresh
            ]
            if cand:
                u = min(cand, key=lambda uu: (uu["x0"], -uu["x1"]))
                included.add(u["id"])
                right = max(right, u["x1"])
                changed = True
        content_left, content_right = left, right

        # Collect included units and any components inside the content bounds.
        text_by_id = {}
        for u in units:
            if u["id"] in included and u["kind"] == "text":
                text_by_id[u["id"]] = u["comp"]
            elif u["kind"] == "icon" and u["id"] in included:
                anchor_icons.append(u["anchor"])
        for c in glyphs:
            cy = (c["y0"] + c["y1"]) / 2.0
            if c["x0"] >= content_left and c["x1"] <= content_right and band_y0 <= cy <= band_y1:
                text_by_id[id(c)] = c
        # Unmatched icon-like blobs inside content bounds become unknown tokens.
        for u in units:
            if u["kind"] != "unknown_icon":
                continue
            c = u["comp"]
            if c["x0"] < content_left or c["x1"] > content_right:
                continue
            cy = (c["y0"] + c["y1"]) / 2.0
            if not (band_y0 <= cy <= band_y1):
                continue
            scores, box = match_patch_best(model, c, templates, aspect_tol, W, H)
            unknown_boxes.append(
                {
                    "comp": c,
                    "match": _unknown_icon_match(scores, templates, min_icon_score),
                    "rect": rect_dict(*box),
                }
            )
        # Drop text components that are actually inside an icon box.
        all_icon_rects = [a["rect"] for a in anchor_icons] + [b["rect"] for b in unknown_boxes]
        text_comps = [
            c
            for c in text_by_id.values()
            if not any(
                _rects_overlap(rect_dict(c["x0"], c["y0"], c["w"], c["h"]), r, 0) for r in all_icon_rects
            )
        ]
    else:
        warnings.append("no_icon_anchor")
        ambiguities.append("no_icon_anchor")
        # Fallback: right-anchored chain over filtered glyphs + unknown icons.
        tall_narrow_h = max(14, int(round(expected_icon_h * 0.9)))

        def _glyph_ok(c: dict) -> bool:
            crect = rect_dict(c["x0"], c["y0"], c["w"], c["h"])
            if any(
                _rects_overlap(crect, rect_dict(u["x0"], u["y0"], u["w"], u["h"]), 0)
                for u in unk_icon_comps
            ):
                return False
            return _is_glyph_comp(c, W, max_content_comp_w, max_glyph_h) or (
                c["area"] >= 3
                and not _is_line_noise(c, W)
                and c["w"] <= 10
                and c["h"] <= tall_narrow_h
                and not (
                    c["h"] >= 8
                    and c["area"] / float(c["w"] * c["h"]) > 0.68
                )
            )

        glyphs = [c for c in model["comps"] if _glyph_ok(c)]
        units = [
            {"kind": "text", "id": id(c), "comp": c, "x0": c["x0"], "x1": c["x1"], "y0": c["y0"], "y1": c["y1"]}
            for c in glyphs
        ]
        for c in unk_icon_comps:
            units.append(
                {
                    "kind": "unknown_icon",
                    "id": id(c),
                    "comp": c,
                    "x0": c["x0"],
                    "x1": c["x1"],
                    "y0": c["y0"],
                    "y1": c["y1"],
                }
            )
        if units:
            seed_unit = max(units, key=lambda u: (u["x1"], u["y1"] - u["y0"]))
            seed_cy = (seed_unit["y0"] + seed_unit["y1"]) / 2.0
            band_half = max(4.0, expected_icon_h * 0.38)
            band_y0 = seed_cy - band_half
            band_y1 = seed_cy + band_half
            included = {seed_unit["id"]}
            left, right = seed_unit["x0"], seed_unit["x1"]

            def v_overlap(u):
                cy = (u["y0"] + u["y1"]) / 2.0
                return band_y0 <= cy <= band_y1

            changed = True
            while changed:
                changed = False
                cand = [
                    u
                    for u in units
                    if u["id"] not in included
                    and v_overlap(u)
                    and u["x0"] < left
                    and left - u["x1"] <= gap_thresh
                    and u["x1"] <= left + gap_thresh
                ]
                if cand:
                    u = max(cand, key=lambda uu: (uu["x1"], -uu["x0"]))
                    included.add(u["id"])
                    left = min(left, u["x0"])
                    changed = True
                cand = [
                    u
                    for u in units
                    if u["id"] not in included
                    and v_overlap(u)
                    and u["x1"] > right
                    and u["x0"] - right <= gap_thresh
                    and u["x0"] >= right - gap_thresh
                ]
                if cand:
                    u = min(cand, key=lambda uu: (uu["x0"], -uu["x1"]))
                    included.add(u["id"])
                    right = max(right, u["x1"])
                    changed = True
            content_left, content_right = left, right
            text_comps = [u["comp"] for u in units if u["kind"] == "text" and u["id"] in included]
            for u in units:
                if u["kind"] != "unknown_icon" or u["id"] not in included:
                    continue
                c = u["comp"]
                scores, box = match_patch_best(model, c, templates, aspect_tol, W, H)
                unknown_boxes.append(
                    {
                        "comp": c,
                        "match": _unknown_icon_match(scores, templates, min_icon_score),
                        "rect": rect_dict(*box),
                    }
                )

    icon_boxes = []
    for a in anchor_icons:
        icon_boxes.append({"comp": a["comp"], "match": a["match"], "rect": a["rect"]})
    for b in unknown_boxes:
        icon_boxes.append({"comp": b["comp"], "match": b["match"], "rect": b["rect"]})
    icon_boxes.sort(key=lambda b: b["rect"]["x"])
    text_comps = sorted(text_comps, key=lambda c: c["x0"])

    # --- separator icons, plus markers, roles ---------------------------------
    def has_text_left(r):
        return any(c["x1"] < r["x"] for c in text_comps)

    def has_text_right(r):
        return any(c["x0"] > r["x"] + r["w"] - 1 for c in text_comps)

    separator = [b for b in icon_boxes if has_text_left(b["rect"]) and has_text_right(b["rect"])]
    if separator:
        sep_left = min(b["rect"]["x"] for b in separator)
        sep_right = max(b["rect"]["x"] + b["rect"]["w"] - 1 for b in separator)
        left_text = [c for c in text_comps if c["x1"] < sep_left]
        right_text = [c for c in text_comps if c["x0"] > sep_right]
        middle_text = [c for c in text_comps if c not in left_text and c not in right_text]
    else:
        sep_left = sep_right = None
        left_text, right_text, middle_text = [], [], []

    plus_markers = []
    plus_comps_ids = set()
    for c in left_text:
        ok, pscore = detect_plus_marker(c, model)
        if ok:
            plus_markers.append({"comp": c, "score": pscore})
            plus_comps_ids.add(id(c))
    plus_markers.sort(key=lambda p: p["comp"]["x0"])
    left_nonplus = sorted([c for c in left_text if id(c) not in plus_comps_ids], key=lambda c: c["x0"])

    left_segments: list[list[dict]] = []
    if plus_markers:
        cur = []
        for c in sorted(left_text, key=lambda c: c["x0"]):
            if id(c) in plus_comps_ids:
                left_segments.append(cur)
                cur = []
            else:
                cur.append(c)
        left_segments.append(cur)
    else:
        left_segments = [left_nonplus] if left_nonplus else []

    killer_comps = left_segments[0] if left_segments else []
    assist_groups = [g for g in left_segments[1:] if g]
    victim_comps = sorted(right_text, key=lambda c: c["x0"])

    if not separator:
        if not icon_boxes and text_comps:
            warnings.append("no_separator_icon")
            ambiguities.append("no_separator_icon")
        elif icon_boxes and text_comps:
            left_icons = [b for b in icon_boxes if b["rect"]["x"] < min(c["x0"] for c in text_comps)]
            if left_icons:
                victim_comps = sorted(text_comps, key=lambda c: c["x0"])
                killer_comps = []
                assist_groups = []
                warnings.append("leading_icon_victim_only_layout")
            else:
                killer_comps = sorted(text_comps, key=lambda c: c["x0"])
                victim_comps = []
                warnings.append("trailing_icon_layout")
    elif middle_text:
        warnings.append("text_between_separator_icons")
        ambiguities.append("text_between_separator_icons")

    has_killer = bool(killer_comps)
    has_assister = len(assist_groups) > 0
    has_victim = bool(victim_comps)
    leading_icons = [
        b
        for b in icon_boxes
        if not separator
        and b["rect"]["x"] < (min(c["x0"] for c in text_comps) if text_comps else W)
    ]
    leading_classes = {b["match"]["rawIconId"] for b in leading_icons}
    leading_flags = {f for b in leading_icons for f in b["match"]["modifierFlags"]}
    if has_killer and has_victim and has_assister:
        layout_class = "assisted_kill"
    elif has_killer and has_victim:
        layout_class = "normal_kill"
    elif has_victim and not has_killer:
        if "icon_suicide" in leading_classes or "suicide" in leading_flags:
            layout_class = "victim_only_suicide"
        elif (
            any(b["match"]["isEnvironment"] for b in leading_icons)
            or any(b["match"]["rawIconId"] in ("planted_c4", "prop_exploding_barrel") for b in leading_icons)
            or "world" in leading_classes
        ):
            layout_class = "victim_only_environment"
        else:
            layout_class = "victim_only_unattributed"
    elif has_killer and not has_victim:
        layout_class = "killer_only_incomplete"
    else:
        layout_class = "empty_or_unsegmented"

    sep_matches = [b["match"] for b in separator]
    sep_scores = [m["score"] for m in sep_matches if not m["unknown"]] or [0.0]
    sep_unknown = any(m["unknown"] for m in sep_matches)
    best_sep = max(sep_scores) if sep_scores else 0.0
    sep_amb = any(m["ambiguous"] for m in sep_matches)
    if separator:
        layout_conf = 0.55 + 0.45 * ramp(best_sep, 0.45, 0.90)
        if sep_unknown:
            layout_conf = min(layout_conf, 0.62)
            warnings.append("unknown_separator_icon")
            ambiguities.append("unknown_separator_icon")
        if sep_amb:
            layout_conf *= 0.88
            warnings.append("ambiguous_separator_icon")
            ambiguities.append("ambiguous_separator_icon")
    elif icon_boxes:
        layout_conf = 0.55
    else:
        layout_conf = 0.25 if layout_class == "empty_or_unsegmented" else 0.35

    contrasts = [comp_contrast(model, c) for c in text_comps]
    med_contrast = sorted(contrasts)[len(contrasts) // 2] if contrasts else 0.0
    contrast_factor = 0.55 + 0.45 * ramp(med_contrast, 12.0, 55.0)
    low_contrast = bool(text_comps and med_contrast < 22.0)
    if low_contrast:
        warnings.append("low_contrast")
        ambiguities.append("low_contrast")
    layout_conf = max(0.0, min(1.0, layout_conf * contrast_factor))
    if layout_class == "empty_or_unsegmented":
        layout_conf = 0.0

    row_rect_local = None
    row_rect_source = None
    if row_meta:
        row_rect_local = row_meta.get("rectLocal")
        row_rect_source = row_meta.get("rectSource")

    def to_rects(r: dict | None):
        if r is None:
            return None
        rect_row = r
        rect_roi = shift_rect(rect_row, row_rect_local["x"], row_rect_local["y"]) if row_rect_local else None
        rect_src = shift_rect(rect_row, row_rect_source["x"], row_rect_source["y"]) if row_rect_source else None
        return rect_row, rect_roi, rect_src

    def _role_bbox(comps: list[dict]) -> dict | None:
        if not comps:
            return None
        line_comps = [
            c
            for c in comps
            if c["h"] <= max_glyph_h - 1 and not _touches_strip_edge(c, H) and c["area"] >= 3
        ]
        if not line_comps:
            line_comps = [
                c
                for c in comps
                if c["h"] <= max_glyph_h and not _touches_strip_edge(c, H) and c["area"] >= 3
            ]
        boxes = []
        if line_comps:
            ly0 = min(c["y0"] for c in line_comps)
            ly1 = max(c["y1"] for c in line_comps)
            for c in comps:
                if c["y1"] < ly0 or c["y0"] > ly1:
                    continue
                cy0 = max(c["y0"], ly0)
                cy1 = min(c["y1"], ly1)
                if cy1 >= cy0:
                    boxes.append((c["x0"], cy0, c["x1"], cy1))
        if not boxes:
            boxes = [(c["x0"], c["y0"], c["x1"], c["y1"]) for c in comps]
        x0 = min(b[0] for b in boxes)
        y0 = min(b[1] for b in boxes)
        x1 = max(b[2] for b in boxes)
        y1 = max(b[3] for b in boxes)
        return rect_dict(x0, y0, x1 - x0 + 1, y1 - y0 + 1)

    def role_obj(role: str, comps: list[dict], base_conf: float):
        bbox = _role_bbox(comps)
        if bbox is None:
            return {
                "role": role,
                "present": False,
                "rectRow": None,
                "rectRoi": None,
                "rectSource": None,
                "confidence": 0.0,
                "ambiguous": True,
                "ambiguity": "absent",
                "ambiguityFlags": ["absent"],
                "glyphComponents": 0,
            }
        rect_row, rect_roi, rect_src = to_rects(bbox)
        c_confs = [comp_contrast(model, c) for c in comps]
        c_med = sorted(c_confs)[len(c_confs) // 2] if c_confs else 0.0
        conf = base_conf * (0.65 + 0.35 * ramp(c_med, 12.0, 55.0))
        flags = []
        if low_contrast:
            flags.append("low_contrast")
        if len(comps) == 1 and bbox["w"] <= 6:
            flags.append("single_narrow_glyph")
        conf = round3(max(0.0, min(1.0, conf)))
        return {
            "role": role,
            "present": True,
            "rectRow": rect_row,
            "rectRoi": rect_roi,
            "rectSource": rect_src,
            "confidence": conf,
            "ambiguous": bool(flags),
            "ambiguity": flags[0] if flags else "none",
            "ambiguityFlags": flags,
            "glyphComponents": len(comps),
            "sourceFrame": rect_src,
        }

    killer_obj = role_obj("killer", killer_comps, layout_conf)
    assist_objs = [role_obj("assister", g, layout_conf) for g in assist_groups]
    if assist_groups and not has_killer:
        ambiguities.append("missing_killer_before_assist_marker")
        warnings.append("missing_killer_before_assist_marker")
        killer_obj["ambiguous"] = True
        killer_obj["ambiguity"] = "missing_killer_before_assist_marker"
        killer_obj["ambiguityFlags"] = ["missing_killer_before_assist_marker"]
    victim_obj = role_obj("victim", victim_comps, layout_conf)

    marker_objs = []
    for p in plus_markers:
        c = p["comp"]
        bbox = rect_dict(c["x0"], c["y0"], c["w"], c["h"])
        rect_row, rect_roi, rect_src = to_rects(bbox)
        marker_objs.append(
            {
                "kind": "assist_marker",
                "roleMarker": "plus",
                "token": "+",
                "templateId": "assist_plus_text_glyph",
                "rectRow": rect_row,
                "rectRoi": rect_roi,
                "rectSource": rect_src,
                "sourceFrame": rect_src,
                "score": round3(p["score"]),
                "confidence": round3(p["score"] * contrast_factor),
                "ambiguous": False,
                "ambiguity": "none",
                "ambiguityFlags": [],
                "separateFromNames": True,
            }
        )

    icon_entries = []
    for b in icon_boxes:
        m = dict(b["match"])
        rect_row, rect_roi, rect_src = to_rects(b["rect"])
        in_sep = b in separator
        if not in_sep:
            if text_comps and b["rect"]["x"] < min(c["x0"] for c in text_comps):
                hint = "leading"
            elif text_comps and b["rect"]["x"] > max(c["x1"] for c in text_comps):
                hint = "trailing"
            else:
                hint = "unassigned"
        else:
            hint = "separator"
        if m["ambiguous"]:
            if "icon_identity_ambiguous" not in ambiguities:
                ambiguities.append("icon_identity_ambiguous")
            if "icon_identity_ambiguous" not in warnings:
                warnings.append("icon_identity_ambiguous")
        if m["rawVariantAmbiguous"] and "knife_raw_variant_ambiguous" not in warnings:
            warnings.append("knife_raw_variant_ambiguous")
        if m["unknown"]:
            if "unmatched_icon_blob" not in warnings:
                warnings.append("unmatched_icon_blob")
            if "unknown_icon_token" not in ambiguities:
                ambiguities.append("unknown_icon_token")
        m.update(
            {
                "rectRow": rect_row,
                "rectRoi": rect_roi,
                "rectSource": rect_src,
                "sourceFrame": rect_src,
                "roleHint": hint,
                "separator": bool(in_sep),
            }
        )
        icon_entries.append(m)

    if not text_comps and not icon_boxes:
        if "no_foreground_detected" not in warnings:
            warnings.append("no_foreground_detected")
    if layout_conf < 0.5 and layout_class not in ("empty_or_unsegmented",):
        if "low_layout_confidence" not in warnings:
            warnings.append("low_layout_confidence")

    dedup_warnings = []
    for w in warnings:
        if w not in dedup_warnings:
            dedup_warnings.append(w)
    dedup_amb = []
    for a in ambiguities:
        if a not in dedup_amb:
            dedup_amb.append(a)

    return {
        "schemaVersion": SCHEMA_VERSION,
        "tool": TOOL_NAME,
        "algoVersion": ALGO_VERSION,
        "stageBoundary": STAGE_BOUNDARY,
        "layout": {
            "classification": layout_class,
            "hasKiller": has_killer,
            "hasAssister": has_assister,
            "assistCount": len(assist_objs),
            "hasVictim": has_victim,
            "hasSeparatorIcons": bool(separator),
            "iconCount": len(icon_entries),
            "assistMarkerCount": len(marker_objs),
            "confidence": round3(layout_conf),
            "ambiguous": bool(dedup_amb),
            "ambiguityFlags": dedup_amb,
            "warnings": dedup_warnings,
        },
        "roles": {
            "killer": killer_obj,
            "assisters": assist_objs,
            "victim": victim_obj,
        },
        "assistMarkers": marker_objs,
        "icons": icon_entries,
        "quality": {
            "rowQuality": row_meta.get("quality") if row_meta else None,
            "medianContrast": round3(med_contrast),
            "lowContrast": low_contrast,
            "contentLeft": content_left,
            "contentRight": content_right,
            "foregroundComponents": len(text_comps),
            "expectedIconHeight": round3(expected_icon_h),
            "iconAnchorCount": len(anchors),
            "unknownIconCount": len(unknown_boxes),
        },
        "debug": {
            "textComponentCount": len(text_comps),
            "iconComponentCount": len(icon_boxes),
            "mixedTextBetweenSeparators": len(middle_text),
        },
    }


# --- corpus CLI --------------------------------------------------------------


def strip_meta_from_name(path: Path):
    # frame-00000025-slot0-row0.png
    parts = path.stem.split("-")
    frame = int(parts[1])
    slot = int(parts[2][4:])
    row = int(parts[3][3:])
    return path.parent.name, frame, slot, row


def build_overlay(row_im: Image.Image, seg: dict, scale: int = 3) -> Image.Image:
    W, H = row_im.size
    out = row_im.resize((W * scale, H * scale), Image.NEAREST).convert("RGB")
    draw = ImageDraw.Draw(out)

    def draw_rect(r, color):
        if not r:
            return
        x0, y0 = r["x"] * scale, r["y"] * scale
        x1, y1 = (r["x"] + r["w"] - 1) * scale, (r["y"] + r["h"] - 1) * scale
        draw.rectangle([x0, y0, x1, y1], outline=color, width=1)

    roles = seg["roles"]
    draw_rect(roles["killer"].get("rectRow"), (255, 80, 80))
    for a in roles["assisters"]:
        draw_rect(a.get("rectRow"), (255, 160, 0))
    draw_rect(roles["victim"].get("rectRow"), (0, 220, 255))
    for m in seg["assistMarkers"]:
        draw_rect(m.get("rectRow"), (80, 255, 80))
    for ic in seg["icons"]:
        draw_rect(ic.get("rectRow"), (255, 255, 0) if ic.get("decision") != "unknown_icon" else (180, 120, 255))
    return out


def run_corpus(args) -> int:
    manifest_path = Path(args.manifest)
    if not manifest_path.is_file():
        print(f"error: manifest not found: {manifest_path}", file=sys.stderr)
        return 2
    templates = TemplateSet(manifest_path)
    row_index, _frame_by_key, source_dims = load_row_metadata(
        Path(args.frames) if args.frames else None,
        Path(args.source_frames) if args.source_frames else None,
    )
    rows_dir = Path(args.rows_dir)
    row_paths = sorted(rows_dir.rglob("*.png"))
    if args.limit:
        row_paths = row_paths[: args.limit]
    out_dir = Path(args.output)
    out_dir.mkdir(parents=True, exist_ok=True)
    debug_dir = out_dir / "debug"
    names_dir = out_dir / "name-strips"
    if args.write_debug:
        debug_dir.mkdir(parents=True, exist_ok=True)
    if args.save_name_strips:
        names_dir.mkdir(parents=True, exist_ok=True)
    out_jsonl = out_dir / "rows.jsonl"
    overlays = []
    counts: dict[str, int] = {}
    icon_counts: dict[str, int] = {}
    role_counts = {"killer": 0, "assister": 0, "victim": 0}
    assist_rows = 0
    ambiguity_count = 0
    start = time.time()
    with open(out_jsonl, "w") as fout:
        for path in row_paths:
            session, frame_id, slot, row_id = strip_meta_from_name(path)
            meta_entry = row_index.get((session, frame_id, slot, row_id))
            row = meta_entry["row"] if meta_entry else None
            frame = meta_entry["frame"] if meta_entry else None
            im = Image.open(path).convert("RGB")
            H = im.height
            source_h = None
            if source_dims.get(session):
                source_h = source_dims[session][1]
            if row and row.get("rectLocal", {}).get("h"):
                expected_icon_h = 0.727 * row["rectLocal"]["h"]
            elif source_h:
                expected_icon_h = REF_ICON_CSS_HEIGHT * source_h / REF_FRAME_HEIGHT * args.hud_scale
            else:
                expected_icon_h = 16.0
            if args.icon_height:
                expected_icon_h = args.icon_height
            elif source_h:
                expected_icon_h = REF_ICON_CSS_HEIGHT * source_h / REF_FRAME_HEIGHT * args.hud_scale
            seg = segment_row(
                im,
                templates,
                expected_icon_h=expected_icon_h,
                min_icon_score=args.min_icon_score,
                margin=args.margin,
                row_meta=row,
            )
            # Attach capture metadata.
            roi_origin = frame.get("roiOrigin") if frame else None
            rec = {
                "schemaVersion": SCHEMA_VERSION,
                "tool": TOOL_NAME,
                "algoVersion": ALGO_VERSION,
                "stageBoundary": STAGE_BOUNDARY,
                "sessionId": session,
                "frameId": frame_id,
                "slot": slot,
                "rowId": row_id,
                "rowStripPath": str(path),
                "rowStripSha256": sha256_file(path),
                "roiCropPath": frame.get("roiCropPath") if frame else None,
                "capturedAtMs": frame.get("capturedAtMs") if frame else None,
                "round": frame.get("round") if frame else None,
                "roundPhase": frame.get("roundPhase") if frame else None,
                "roiOrigin": roi_origin,
                "rowStripSize": {"w": im.width, "h": im.height},
                "rowRectLocal": row.get("rectLocal") if row else None,
                "rowRectSource": row.get("rectSource") if row else None,
                "sourceFrameSize": (
                    {"w": source_dims[session][0], "h": source_dims[session][1]}
                    if session in source_dims
                    else None
                ),
                "rowMeta": {
                    "quality": row.get("quality") if row else None,
                    "confidence": row.get("confidence") if row else None,
                    "score": row.get("score") if row else None,
                    "fingerprint": row.get("fingerprint") if row else None,
                },
                **seg,
                "runtimeMs": 0.0,
            }
            # Save name strips (future recognition-only OCR handoff).
            if args.save_name_strips:
                for role_name, role_obj in (
                    [("killer", seg["roles"]["killer"])]
                    + [(f"assister{i}", a) for i, a in enumerate(seg["roles"]["assisters"])]
                    + [("victim", seg["roles"]["victim"])]
                ):
                    r = role_obj.get("rectRow")
                    if not r:
                        continue
                    x0 = max(0, r["x"] - 1)
                    y0 = max(0, r["y"] - 1)
                    x1 = min(im.width, r["x"] + r["w"] + 1)
                    y1 = min(im.height, r["y"] + r["h"] + 1)
                    crop = im.crop((x0, y0, x1, y1))
                    rel = f"{session}/frame-{frame_id:08d}-slot{slot}-row{row_id}-{role_name}.png"
                    target = names_dir / rel
                    target.parent.mkdir(parents=True, exist_ok=True)
                    crop.save(target)
                    role_obj["nameStripFile"] = str(target)
            fout.write(json.dumps(rec, sort_keys=True) + "\n")
            cls = seg["layout"]["classification"]
            counts[cls] = counts.get(cls, 0) + 1
            if seg["layout"]["ambiguous"]:
                ambiguity_count += 1
            if seg["roles"]["killer"]["present"]:
                role_counts["killer"] += 1
            role_counts["assister"] += len(seg["roles"]["assisters"])
            if seg["roles"]["victim"]["present"]:
                role_counts["victim"] += 1
            if seg["roles"]["assisters"]:
                assist_rows += 1
            for ic in seg["icons"]:
                key = ic.get("rawIconId") or "unknown_icon"
                icon_counts[key] = icon_counts.get(key, 0) + 1
            if args.write_debug:
                ov = build_overlay(im, seg, scale=3)
                label = (
                    f"{session[-6:]} f{frame_id} s{slot} {cls} conf={seg['layout']['confidence']} "
                    f"killer={seg['roles']['killer'].get('rectRow')} "
                    f"assist={[a.get('rectRow') for a in seg['roles']['assisters']]} "
                    f"victim={seg['roles']['victim'].get('rectRow')} "
                    f"icons={[ic.get('rawIconId') or '?unk' for ic in seg['icons']]} "
                    f"flags={seg['layout']['warnings']}"
                )
                overlays.append((ov, label, bool(seg["layout"]["ambiguous"])))

    summary = {
        "schemaVersion": SCHEMA_VERSION,
        "algoVersion": ALGO_VERSION,
        "manifest": str(manifest_path),
        "rowCount": len(row_paths),
        "layoutClasses": counts,
        "assistRows": assist_rows,
        "roleCounts": role_counts,
        "iconMatchCounts": icon_counts,
        "ambiguousRows": ambiguity_count,
        "elapsedMs": int((time.time() - start) * 1000),
        "outputJsonl": str(out_jsonl),
    }
    (out_dir / "summary.json").write_text(json.dumps(summary, indent=2, sort_keys=True) + "\n")
    if args.write_debug and overlays:
        make_contact_sheets(overlays, debug_dir)
    print(json.dumps(summary, indent=2, sort_keys=True))
    return 0


def make_contact_sheets(overlays, debug_dir: Path, per_sheet: int = 24):
    W = max(ov.width for ov, _, _ in overlays) + 360
    row_h = 78
    for idx in range(0, len(overlays), per_sheet):
        chunk = overlays[idx : idx + per_sheet]
        sheet = Image.new("RGB", (W, len(chunk) * row_h + 6), (24, 24, 24))
        draw = ImageDraw.Draw(sheet)
        for k, (ov, label, amb) in enumerate(chunk):
            y = k * row_h + 4
            sheet.paste(ov, (4, y))
            color = (255, 210, 120) if amb else (210, 210, 210)
            # Wrap long labels into two short lines.
            draw.text((ov.width + 10, y + 2), label[:190], fill=color)
            if len(label) > 190:
                draw.text((ov.width + 10, y + 18), label[190:380], fill=color)
        sheet.save(debug_dir / f"seg-contact-{idx // per_sheet + 1:02d}.jpg", quality=88)


# --- synthetic self-test -----------------------------------------------------


def _save_synth_template(root: Path, tid: str, shape_fn, metadata: dict):
    size = 64
    mask = Image.new("L", (size, size), 0)
    px = mask.load()
    shape_fn(px, size)
    bbox = mask.getbbox()
    assert bbox is not None, f"empty synthetic template {tid}"
    mask = mask.crop(bbox)
    w, h = mask.size
    # Contract: templates are tightly cropped; grayscale is shape-on-black.
    gray = mask
    rgba = Image.merge(
        "RGBA",
        (Image.new("L", (w, h), 255), Image.new("L", (w, h), 255), Image.new("L", (w, h), 255), mask),
    )
    (root / "gray").mkdir(parents=True, exist_ok=True)
    (root / "alpha").mkdir(parents=True, exist_ok=True)
    (root / "rgba").mkdir(parents=True, exist_ok=True)
    gray.save(root / "gray" / f"{tid}.png")
    mask.save(root / "alpha" / f"{tid}.png")
    rgba.save(root / "rgba" / f"{tid}.png")
    return {
        "weapon": tid,
        "rawIconId": tid,
        "file": f"gray/{tid}.png",
        "alphaFile": f"alpha/{tid}.png",
        "rgbaFile": f"rgba/{tid}.png",
        "sha256": "0" * 64,
        "width": w,
        "height": h,
        "source": "synthetic-self-test",
        "matchInKillfeed": True,
        "contentHeightRatio": 0.875,
        **metadata,
    }


def _shape_rifle(px, n):
    # Solid connected gun-like silhouette (full height span, top-right notch).
    for y in range(8, 56):
        for x in range(2, 62):
            if not (x >= 48 and y < 22):
                px[x, y] = 255


def _shape_alt_rifle(px, n):
    # Similar to rifle with a different notch -> close top-2 ambiguity test.
    for y in range(8, 56):
        for x in range(2, 62):
            if not (x < 18 and y < 24):
                px[x, y] = 255


def _shape_pistol(px, n):
    # Solid L-shaped pistol silhouette.
    for y in range(12, 52):
        for x in range(10, 54):
            if not (y >= 38 and x >= 34):
                px[x, y] = 255


def _shape_skull(px, n):
    # Solid disc (modifier token).
    for y in range(8, 56):
        for x in range(8, 56):
            dx, dy = x - 32, y - 32
            if dx * dx + dy * dy <= 23 * 23:
                px[x, y] = 255


def _shape_suicide(px, n):
    # Solid square with a bottom notch (distinct from headshot disc).
    for y in range(8, 56):
        for x in range(8, 56):
            if not (y >= 40 and 24 <= x <= 40):
                px[x, y] = 255


def _shape_knife_a(px, n):
    for y in range(8, 56):
        for x in range(4, 60):
            if x >= 4 + (y - 8) // 4:
                px[x, y] = 255


def _shape_knife_b(px, n):
    for y in range(8, 56):
        for x in range(4, 60):
            if x >= 8 + (y - 8) // 3:
                px[x, y] = 255


def _shape_unknown(px, n):
    # Solid diamond, distinct from all synthetic templates above.
    for y in range(6, 58):
        half = max(0, 24 - abs(y - 32))
        for x in range(max(0, 32 - half), min(63, 32 + half) + 1):
            px[x, y] = 255


def _shape_splitgun(px, n):
    # Wide two-piece silhouette (disconnected stock/barrel blocks) to test
    # pair-merged icon candidates from a genuinely split glyph.
    for y in range(24, 40):
        for x in range(2, 26):
            px[x, y] = 255
        for x in range(30, 62):
            px[x, y] = 255


def _draw_fake_name(draw: ImageDraw.ImageDraw, x0: int, y: int, n_chars: int, color, scale=1):
    """Draw blocky synthetic glyph blocks (no fonts); returns rightmost x."""
    x = x0
    for i in range(n_chars):
        w = 5
        h = 6
        draw.rectangle([x, y + 4, x + w - 1, y + 4 + h - 1], fill=color)
        if i % 3 == 1:
            draw.rectangle([x + 1, y + 6, x + 3, y + 7], fill=(20, 20, 20))
        x += w + 2
    return x - 2


def _draw_fake_icon(im: Image.Image, mask_img: Image.Image, x: int, y: int, h: int, color=(235, 235, 235)):
    w = max(2, int(round(mask_img.width * h / mask_img.height)))
    m = mask_img.resize((w, h), Image.LANCZOS)
    px = m.load()
    dst = im.load()
    for yy in range(h):
        for xx in range(w):
            a = px[xx, yy] / 255.0
            if a > 0:
                r, g, b = dst[x + xx, y + yy]
                dst[x + xx, y + yy] = (
                    int(r * (1 - a) + color[0] * a),
                    int(g * (1 - a) + color[1] * a),
                    int(b * (1 - a) + color[2] * a),
                )
    return x + w


def _draw_plus_glyph(draw: ImageDraw.ImageDraw, x: int, y: int, color=(235, 205, 205)):
    # 5x5 plus
    draw.rectangle([x + 2, y, x + 2, y + 4], fill=color)
    draw.rectangle([x, y + 2, x + 4, y + 2], fill=color)


def run_self_test() -> int:
    checks = 0
    with tempfile.TemporaryDirectory() as td:
        root = Path(td)
        templates_meta = [
            _save_synth_template(
                root,
                "ak47",
                _shape_rifle,
                {
                    "iconClass": "weapon",
                    "canonicalWeaponId": "ak47",
                    "semanticGroup": "rifle",
                    "isWeapon": True,
                    "aspect": 1.7,
                },
            ),
            _save_synth_template(
                root,
                "m4a1_silencer",
                _shape_alt_rifle,
                {
                    "iconClass": "weapon",
                    "canonicalWeaponId": "m4a1_silencer",
                    "semanticGroup": "rifle",
                    "isWeapon": True,
                    "aspect": 1.7,
                },
            ),
            _save_synth_template(
                root,
                "xm1014",
                _shape_pistol,
                {
                    "iconClass": "weapon",
                    "canonicalWeaponId": "xm1014",
                    "semanticGroup": "shotgun",
                    "isWeapon": True,
                },
            ),
            _save_synth_template(
                root,
                "sawedoff",
                _shape_pistol,
                {
                    "iconClass": "weapon",
                    "canonicalWeaponId": "sawedoff",
                    "semanticGroup": "shotgun",
                    "isWeapon": True,
                },
            ),
            _save_synth_template(
                root,
                "knife_a",
                _shape_knife_a,
                {
                    "iconClass": "weapon",
                    "canonicalWeaponId": "knife",
                    "semanticGroup": "knife",
                    "isKnife": True,
                    "isWeapon": True,
                },
            ),
            _save_synth_template(
                root,
                "knife_b",
                _shape_knife_b,
                {
                    "iconClass": "weapon",
                    "canonicalWeaponId": "knife",
                    "semanticGroup": "knife",
                    "isKnife": True,
                    "isWeapon": True,
                },
            ),
            _save_synth_template(
                root,
                "icon_headshot",
                _shape_skull,
                {
                    "iconClass": "modifier",
                    "modifierFlags": ["headshot"],
                    "isModifier": True,
                },
            ),
            _save_synth_template(
                root,
                "icon_suicide",
                _shape_suicide,
                {
                    "iconClass": "death_indicator",
                    "modifierFlags": ["suicide"],
                },
            ),
            _save_synth_template(
                root,
                "splitgun",
                _shape_splitgun,
                {
                    "iconClass": "weapon",
                    "canonicalWeaponId": "splitgun",
                    "semanticGroup": "rifle",
                    "isWeapon": True,
                },
            ),
        ]
        manifest = {
            "format": 1,
            "game": "synthetic-self-test",
            "extractor": "killfeed_segment.py-self-test",
            "licenseNote": "synthetic",
            "templates": templates_meta,
        }
        (root / "manifest.json").write_text(json.dumps(manifest))
        templates = TemplateSet(root / "manifest.json")
        # Preload template masks for drawing.
        mask_by_id = {
            t["rawIconId"]: Image.open(root / t["alphaFile"]).convert("L") for t in templates_meta
        }
        # 1) Assist row: killer + assister [weapon] [headshot] victim.
        im = Image.new("RGB", (250, 22), (55, 48, 40))
        dr = ImageDraw.Draw(im)
        k_end = _draw_fake_name(dr, 8, 8, 4, (210, 170, 80))
        _draw_plus_glyph(dr, k_end + 5, 8)
        a_start = k_end + 13
        a_end = _draw_fake_name(dr, a_start, 8, 5, (210, 170, 80))
        wx = a_end + 5
        w_end = _draw_fake_icon(im, mask_by_id["ak47"], wx, 5, 12)
        hx = w_end + 3
        h_end = _draw_fake_icon(im, mask_by_id["icon_headshot"], hx, 5, 12)
        vx = h_end + 4
        _draw_fake_name(dr, vx, 8, 5, (110, 155, 230))
        seg = segment_row(im, templates, expected_icon_h=12.0)
        assert seg["layout"]["classification"] == "assisted_kill", seg["layout"]
        assert seg["layout"]["assistCount"] == 1
        assert seg["roles"]["killer"]["present"] and seg["roles"]["assisters"][0]["present"]
        assert seg["roles"]["victim"]["present"]
        k_r = seg["roles"]["killer"]["rectRow"]
        a_r = seg["roles"]["assisters"][0]["rectRow"]
        v_r = seg["roles"]["victim"]["rectRow"]
        m_r = seg["assistMarkers"][0]["rectRow"]
        assert k_r["x"] < m_r["x"] < a_r["x"] < v_r["x"], (k_r, m_r, a_r, v_r)
        assert k_r["x"] + k_r["w"] <= m_r["x"], "plus marker merged into killer box"
        assert m_r["x"] + m_r["w"] <= a_r["x"], "plus marker merged into assister box"
        assert seg["assistMarkers"][0]["token"] == "+"
        assert any(ic.get("canonicalWeaponId") == "ak47" for ic in seg["icons"])
        assert any("headshot" in ic.get("modifierFlags", []) for ic in seg["icons"])
        assert seg["icons"][0]["rectRow"]["x"] >= a_r["x"] + a_r["w"]
        checks += 11
        # 2) No-assist normal kill.
        im2 = Image.new("RGB", (180, 22), (45, 48, 55))
        dr = ImageDraw.Draw(im2)
        _draw_fake_name(dr, 8, 8, 5, (110, 155, 230))
        w_end = _draw_fake_icon(im2, mask_by_id["ak47"], 45, 5, 12)
        _draw_fake_name(dr, w_end + 4, 8, 4, (210, 170, 80))
        seg2 = segment_row(im2, templates, expected_icon_h=12.0)
        assert seg2["layout"]["classification"] == "normal_kill", seg2["layout"]
        assert seg2["layout"]["assistCount"] == 0
        assert seg2["roles"]["killer"]["present"] and seg2["roles"]["victim"]["present"]
        assert not seg2["roles"]["killer"]["ambiguous"]
        checks += 4
        # 3) Victim-only suicide layout (skull icon left, one name right).
        im3 = Image.new("RGB", (135, 22), (45, 45, 45))
        dr = ImageDraw.Draw(im3)
        i_end = _draw_fake_icon(im3, mask_by_id["icon_suicide"], 8, 5, 12)
        _draw_fake_name(dr, i_end + 4, 8, 5, (210, 170, 80))
        seg3 = segment_row(im3, templates, expected_icon_h=12.0)
        assert seg3["layout"]["classification"] == "victim_only_suicide", seg3["layout"]
        assert not seg3["roles"]["killer"]["present"]
        assert seg3["roles"]["victim"]["present"]
        assert seg3["roles"]["assisters"] == []
        checks += 4
        # 4) Close top-2 ambiguity (two synthetic shotguns identical pixels)
        # and distinct canonical ids preserved (no shotgun collapse).
        im4 = Image.new("RGB", (150, 22), (45, 48, 55))
        dr = ImageDraw.Draw(im4)
        _draw_fake_name(dr, 8, 8, 4, (110, 155, 230))
        w_end = _draw_fake_icon(im4, mask_by_id["xm1014"], 40, 5, 12)
        _draw_fake_name(dr, w_end + 4, 8, 4, (210, 170, 80))
        seg4 = segment_row(im4, templates, expected_icon_h=12.0)
        weapon_icons = [ic for ic in seg4["icons"] if ic.get("iconClass") == "weapon"]
        assert weapon_icons, seg4["icons"]
        w0 = weapon_icons[0]
        assert w0["ambiguous"] is True and w0["unambiguous"] is False
        assert set(w0["ambiguousWith"]) >= {"xm1014", "sawedoff"} or len(w0["topCandidates"]) >= 2
        canons = {c["rawIconId"]: c["semanticGroup"] for c in templates_meta if c["rawIconId"] in ("xm1014", "sawedoff")}
        assert canons["xm1014"] == canons["sawedoff"] == "shotgun"
        assert len({c["canonicalWeaponId"] for c in templates_meta if c["rawIconId"] in ("xm1014", "sawedoff")}) == 2
        checks += 5
        # 5) Knife variant ambiguity is not a weapon-identity conflict.
        im5 = Image.new("RGB", (150, 22), (45, 48, 55))
        dr = ImageDraw.Draw(im5)
        _draw_fake_name(dr, 8, 8, 4, (110, 155, 230))
        # draw knife_a
        w_end = _draw_fake_icon(im5, mask_by_id["knife_a"], 40, 5, 12)
        _draw_fake_name(dr, w_end + 4, 8, 4, (210, 170, 80))
        seg5 = segment_row(im5, templates, expected_icon_h=12.0, min_icon_score=0.45)
        k_icons = [ic for ic in seg5["icons"] if ic.get("isKnife")]
        assert k_icons, seg5["icons"]
        assert k_icons[0]["canonicalWeaponId"] == "knife"
        assert k_icons[0]["ambiguous"] is False
        checks += 3
        # 6) Unknown icon blob still separates killer and victim; token preserved.
        im6 = Image.new("RGB", (170, 22), (45, 48, 55))
        dr = ImageDraw.Draw(im6)
        k6 = _draw_fake_name(dr, 8, 8, 4, (110, 155, 230))
        unk_img = Image.new("L", (64, 64), 0)
        upx = unk_img.load()
        _shape_unknown(upx, 64)
        u_end = _draw_fake_icon(im6, unk_img.crop(unk_img.getbbox()), k6 + 5, 5, 12)
        _draw_fake_name(dr, u_end + 4, 8, 4, (210, 170, 80))
        seg6 = segment_row(im6, templates, expected_icon_h=12.0, min_icon_score=0.80)
        assert seg6["roles"]["killer"]["present"] and seg6["roles"]["victim"]["present"], seg6
        assert any(ic.get("unknown") for ic in seg6["icons"]), seg6["icons"]
        assert "unknown_separator_icon" in seg6["layout"]["ambiguityFlags"]
        checks += 3
        # 7) Explicit multi-assister support: killer + a1 + a2 stay distinct.
        im_ma = Image.new("RGB", (320, 22), (45, 48, 55))
        dr = ImageDraw.Draw(im_ma)
        mk_end = _draw_fake_name(dr, 8, 8, 4, (210, 170, 80))
        _draw_plus_glyph(dr, mk_end + 5, 8)
        m1_start = mk_end + 13
        m1_end = _draw_fake_name(dr, m1_start, 8, 4, (110, 155, 230))
        _draw_plus_glyph(dr, m1_end + 5, 8)
        m2_start = m1_end + 13
        m2_end = _draw_fake_name(dr, m2_start, 8, 4, (210, 170, 80))
        mw_end = _draw_fake_icon(im_ma, mask_by_id["ak47"], m2_end + 5, 5, 12)
        _draw_fake_name(dr, mw_end + 4, 8, 5, (110, 155, 230))
        seg_ma = segment_row(im_ma, templates, expected_icon_h=12.0)
        assert seg_ma["layout"]["classification"] == "assisted_kill", seg_ma["layout"]
        assert seg_ma["layout"]["assistCount"] == 2
        assert len(seg_ma["roles"]["assisters"]) == 2
        assert len(seg_ma["assistMarkers"]) == 2
        mk = seg_ma["roles"]["killer"]["rectRow"]
        ma1 = seg_ma["roles"]["assisters"][0]["rectRow"]
        ma2 = seg_ma["roles"]["assisters"][1]["rectRow"]
        mv = seg_ma["roles"]["victim"]["rectRow"]
        assert mk["x"] + mk["w"] <= ma1["x"] <= ma2["x"] and ma2["x"] + ma2["w"] <= mv["x"]
        assert all(m["token"] == "+" and m["separateFromNames"] for m in seg_ma["assistMarkers"])
        checks += 6
        # 8) Letter-like 'd' stroke must not be classified as '+' (false
        # second assister regression); a real cross still is.
        im_pp = Image.new("RGB", (60, 22), (55, 48, 40))
        pat = ["....#.", "...##.", "######", "#...#.", "#...#.", "#...##"]
        for yy, row in enumerate(pat):
            for xx, ch in enumerate(row):
                if ch == "#":
                    im_pp.putpixel((5 + xx, 8 + yy), (230, 225, 210))
        for yy, row in enumerate(["..#..", "..#..", "#####", "..#..", "..#.."]):
            for xx, ch in enumerate(row):
                if ch == "#":
                    im_pp.putpixel((30 + xx, 9 + yy), (235, 235, 235))
        model_pp = build_row_model(im_pp)
        comps_pp = [c for c in model_pp["comps"] if c["area"] >= 5]
        assert len(comps_pp) >= 2, comps_pp
        letter_comp = min(comps_pp, key=lambda c: c["x0"])
        plus_comp = max(comps_pp, key=lambda c: c["x0"])
        assert detect_plus_marker(letter_comp, model_pp)[0] is False
        assert detect_plus_marker(plus_comp, model_pp)[0] is True
        # Thick low-res plus (fill > 0.55) is still accepted.
        im_th = Image.new("RGB", (30, 22), (50, 45, 40))
        for yy, row in enumerate(["..#+.", "..##.", "#####", "#####", "..##."]):
            for xx, ch in enumerate(row):
                if ch in "#+":
                    im_th.putpixel((6 + xx, 8 + yy), (235, 235, 235))
        model_th = build_row_model(im_th)
        thick_comp = max(model_th["comps"], key=lambda c: c["area"])
        assert detect_plus_marker(thick_comp, model_th)[0] is True
        checks += 4
        # 9) Pair-merged candidate gating helper + genuinely split silhouette.
        assert not _accept_merged_match(0.65, 0.55, 0.78)
        assert not _accept_merged_match(0.72, 0.65, 0.78)
        assert _accept_merged_match(0.95, 0.75, 0.78)
        im_sg = Image.new("RGB", (190, 22), (45, 48, 55))
        dr = ImageDraw.Draw(im_sg)
        _draw_fake_name(dr, 8, 8, 4, (210, 170, 80))
        sg_end = _draw_fake_icon(im_sg, mask_by_id["splitgun"], 45, 5, 12)
        _draw_fake_name(dr, sg_end + 4, 8, 4, (110, 155, 230))
        seg_sg = segment_row(im_sg, templates, expected_icon_h=12.0)
        sg_icons = [ic for ic in seg_sg["icons"] if ic.get("rawIconId") == "splitgun"]
        assert len(sg_icons) == 1, seg_sg["icons"]
        assert sg_icons[0]["score"] >= 0.78
        max_single = max(
            (
                max(
                    (
                        sc
                        for sc, tid in (
                            match_patch_best(
                                build_row_model(im_sg), p, templates, DEFAULT_ASPECT_TOL, im_sg.width, im_sg.height
                            )[0]
                        )
                        if tid == "splitgun"
                    ),
                    default=0.0,
                )
                for p in [c for c in build_row_model(im_sg)["icon_comps"] if c["area"] >= 8]
            ),
            default=0.0,
        )
        assert max_single < sg_icons[0]["score"] - 0.05 or max_single < DEFAULT_MERGED_MIN_SCORE
        checks += 5
        # 10) Stray top-border glyph outlier does not stretch role bbox.
        im_st = Image.new("RGB", (190, 22), (50, 48, 45))
        dr = ImageDraw.Draw(im_st)
        _draw_fake_name(dr, 8, 8, 4, (210, 170, 80))
        st_end = _draw_fake_icon(im_st, mask_by_id["ak47"], 45, 5, 12)
        st_v = st_end + 4
        _draw_fake_name(dr, st_v, 8, 5, (110, 155, 230))
        for yy in range(1, 7):
            im_st.putpixel((st_v + 8, yy), (190, 190, 190))
            im_st.putpixel((st_v + 9, yy), (190, 190, 190))
        seg_st = segment_row(im_st, templates, expected_icon_h=12.0)
        vr = seg_st["roles"]["victim"]["rectRow"]
        assert vr is not None and vr["y"] >= 6 and vr["h"] <= 10, vr
        checks += 2
        # 11) Detached wide-tall low-sat blob is an unknown icon token, not name text.
        im_bl = Image.new("RGB", (220, 22), (45, 48, 55))
        dr = ImageDraw.Draw(im_bl)
        _draw_fake_name(dr, 8, 8, 4, (210, 170, 80))
        bl_w_end = _draw_fake_icon(im_bl, mask_by_id["ak47"], 38, 5, 12)
        # detached wide-tall low-saturation blob between weapon and victim
        for yy in range(4, 17):
            for xx in range(bl_w_end + 5, bl_w_end + 27):
                im_bl.putpixel((xx, yy), (185, 185, 185))
        _draw_fake_name(dr, bl_w_end + 31, 8, 4, (110, 155, 230))
        seg_bl = segment_row(im_bl, templates, expected_icon_h=12.0, min_icon_score=0.80)
        unk_bl = [ic for ic in seg_bl["icons"] if ic.get("unknown")]
        assert len(unk_bl) == 1, seg_bl["icons"]
        assert seg_bl["roles"]["victim"]["rectRow"]["x"] >= bl_w_end + 30, seg_bl["roles"]["victim"]
        assert seg_bl["layout"]["classification"] == "normal_kill"
        checks += 3
        # 12) Determinism.
        seg_a = segment_row(im, templates, expected_icon_h=12.0)
        seg_b = segment_row(im, templates, expected_icon_h=12.0)
        assert json.dumps(seg_a, sort_keys=True) == json.dumps(seg_b, sort_keys=True)
        checks += 1
    print(f"killfeed_segment self-test: {checks} checks passed")
    return 0


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--self-test", action="store_true")
    ap.add_argument("--manifest", default=str(DEFAULT_MANIFEST))
    ap.add_argument("--rows-dir", default=str(DEFAULT_ROWS))
    ap.add_argument("--frames", default=str(DEFAULT_FRAMES))
    ap.add_argument("--source-frames", default=str(REPO_ROOT / "eval" / "vision" / "corpus" / "frames.jsonl"))
    ap.add_argument("--output", default=str(DEFAULT_OUTPUT))
    ap.add_argument("--write-debug", action="store_true")
    ap.add_argument("--save-name-strips", action="store_true")
    ap.add_argument("--min-icon-score", type=float, default=DEFAULT_MIN_ICON_SCORE)
    ap.add_argument("--margin", type=float, default=DEFAULT_MARGIN)
    ap.add_argument("--aspect-tol", type=float, default=DEFAULT_ASPECT_TOL)
    ap.add_argument("--hud-scale", type=float, default=DEFAULT_HUD_SCALE)
    ap.add_argument("--icon-height", type=float, default=None)
    ap.add_argument("--limit", type=int, default=None)
    args = ap.parse_args(argv)
    if args.self_test:
        return run_self_test()
    return run_corpus(args)


if __name__ == "__main__":
    sys.exit(main())
