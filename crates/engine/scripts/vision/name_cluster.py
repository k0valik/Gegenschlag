#!/usr/bin/env python3
"""No-OCR visual name-image clustering prototype for CS2 killfeed name crops.

Stage 2 prep tool.  Inputs are cropped name strips/regions (future Stage 1
killfeed row crops, a directory or a manifest, or in-memory synthetic Pillow
images).  It never calls OCR, an ML model, or the network.

Pipeline per crop:
  1. Estimate local background per channel with a median filter.
  2. Convert colour contrast to a polarity-aware foreground field so team
     colours, light/dark backgrounds, plate/gradient changes and opposite-
     polarity outlines collapse to the same glyph field.
  3. Normalise foreground strength, suppress noise floor, compute centroid and
     second moments, and resample (anisotropically) onto a fixed canvas.
     This absorbs crop padding, translation, slight scale and horizontal
     compression changes.
  4. Compare against existing cluster representatives/centroids using a blend
     of soft cosine, soft IoU and zero-mean correlation with small shift search.
  5. Assign an existing cluster or create a new one; if the best score is in
     the grey band or the top-2 candidates are too close (near-identical /
     copied names), mark the item ambiguous/unresolved instead of forcing a
     merge.  Keep top candidates, scores, margin, descriptors, representative
     info and raw crop references.

CLI examples (from repo root):

    python3 crates/engine/scripts/vision/name_cluster.py --self-test
    python3 crates/engine/scripts/vision/name_cluster.py \
        --input-dir some/name/crops --out-dir eval/vision/names/cluster-run
    python3 crates/engine/scripts/vision/name_cluster.py \
        --manifest eval/vision/names/rows-manifest.jsonl \
        --out-dir eval/vision/names/cluster-run --save-representatives

Manifest JSONL item fields (all optional except path):
  {"id":"row-001","path":"crops/row1.png","box":[x0,y0,x1,y1],
   "session":"match-a","label":"optional-local-label"}

A JSON manifest may be a list of items or ``{"sessionId": "...", "items": [...]}``.
Items can also supply ``"session"`` to cluster multiple sessions separately.
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import json
import math
import sys
import tempfile
import time
from pathlib import Path
from typing import Any

try:
    from PIL import Image, ImageDraw, ImageFilter, ImageFont
except Exception as exc:  # pragma: no cover - exercised only when Pillow missing
    Image = None
    _PIL_IMPORT_ERROR = exc
else:
    _PIL_IMPORT_ERROR = None

REPO_ROOT = Path(__file__).resolve().parents[4]

SCHEMA_VERSION = 1
TOOL_NAME = "crates/engine/scripts/vision/name_cluster.py"
SCHEMA_ID = "vision-name-cluster-v1"
EXTRACTOR_ID = "median-bg-pol-diff-moment-canvas-v1"
ALGORITHM_ID = "name-cluster-ncc-iou-v1"

# Fixed descriptor canvas (small enough for pure-Python comparison, large
# enough to retain glyph shape distinctions).
CANVAS_W = 64
CANVAS_H = 16
ZOOM = 3.2
NOISE_FLOOR = 0.05
NORM_PERCENTILE = 0.95
SIGMA_FLOOR = 1.2
SIGNATURE_W = 16
SIGNATURE_H = 4

# Default clustering thresholds (calibrated on deterministic synthetic tests;
# re-measure on real Stage 1 name crops before production use).
DEFAULT_MATCH_THRESHOLD = 0.66
DEFAULT_NEW_THRESHOLD = 0.58
DEFAULT_AMBIGUITY_MARGIN = 0.20
DEFAULT_SHIFT_RADIUS = 1
DEFAULT_TOP_CANDIDATES = 5


def _require_pillow():
    if Image is None:
        raise RuntimeError(f"Pillow is required for image operations: {_PIL_IMPORT_ERROR}")


def percentile(sorted_vals: list[float], q: float) -> float:
    if not sorted_vals:
        return 0.0
    if len(sorted_vals) == 1:
        return float(sorted_vals[0])
    idx = (len(sorted_vals) - 1) * q
    lo = int(idx)
    hi = min(lo + 1, len(sorted_vals) - 1)
    frac = idx - lo
    return sorted_vals[lo] * (1.0 - frac) + sorted_vals[hi] * frac


def _pixels(im: "Image.Image") -> list:
    if hasattr(im, "get_flattened_data"):
        return list(im.get_flattened_data())
    return list(im.getdata())  # pragma: no cover - older Pillow fallback


def _b64_patch(patch: list[float]) -> str:
    raw = bytes(max(0, min(255, int(round(v * 255.0)))) for v in patch)
    return base64.b64encode(raw).decode("ascii")


def _signature(patch: list[float]) -> list[float]:
    """Compact 16x4 pooled perceptual signature for serialization/triage."""
    out = []
    for sy in range(SIGNATURE_H):
        y0 = sy * CANVAS_H / SIGNATURE_H
        y1 = (sy + 1) * CANVAS_H / SIGNATURE_H
        for sx in range(SIGNATURE_W):
            x0 = sx * CANVAS_W / SIGNATURE_W
            x1 = (sx + 1) * CANVAS_W / SIGNATURE_W
            total = 0.0
            count = 0
            for y in range(int(math.floor(y0)), int(math.ceil(y1))):
                for x in range(int(math.floor(x0)), int(math.ceil(x1))):
                    total += patch[y * CANVAS_W + x]
                    count += 1
            out.append(round(total / count, 4) if count else 0.0)
    return out


class NameDescriptor:
    """Normalized glyph descriptor for one name crop."""

    __slots__ = ("patch", "signature", "meta", "digest", "source_digest")

    def __init__(self, patch: list[float], meta: dict, source_digest: str | None = None):
        self.patch = patch
        self.signature = _signature(patch)
        self.meta = meta
        raw = bytes(max(0, min(255, int(round(v * 255.0)))) for v in patch)
        self.digest = hashlib.sha256(raw).hexdigest()
        self.source_digest = source_digest

    def to_json(self, include_patch: bool = True) -> dict:
        out = {
            "extractor": EXTRACTOR_ID,
            "canvas": [CANVAS_W, CANVAS_H],
            "digest": self.digest,
            "signature": self.signature,
            "meta": self.meta,
        }
        if self.source_digest:
            out["sourceDigest"] = self.source_digest
        if include_patch:
            out["patchB64"] = _b64_patch(self.patch)
        return out


def extract_descriptor(image_or_path: Any, source_digest: str | None = None) -> NameDescriptor:
    """Preprocess a name crop and return a normalized NameDescriptor."""
    _require_pillow()
    if isinstance(image_or_path, (str, Path)):
        path = Path(image_or_path)
        with Image.open(path) as im:
            rgb = im.convert("RGB")
        if source_digest is None:
            source_digest = hashlib.sha256(path.read_bytes()).hexdigest()
    elif isinstance(image_or_path, Image.Image):
        rgb = image_or_path.convert("RGB")
    else:
        raise TypeError("image_or_path must be a PIL Image or path")

    w, h = rgb.size
    if w <= 0 or h <= 0:
        raise ValueError("empty name crop")

    min_dim = min(w, h)
    k = 9 if min_dim >= 12 else 5
    if k >= min_dim:
        k = max(3, min_dim if min_dim % 2 == 1 else min_dim - 1)
    if k % 2 == 0:
        k += 1
    bg = rgb.filter(ImageFilter.MedianFilter(k))
    pix = _pixels(rgb)
    bgp = _pixels(bg)

    vals: list[float] = []
    signs: list[int] = []
    pos_sum = 0.0
    neg_sum = 0.0
    for (r, g, b), (br, bgg, bb) in zip(pix, bgp):
        dr, dg, db = r - br, g - bgg, b - bb
        ar, ag, ab = abs(dr), abs(dg), abs(db)
        if ar >= ag and ar >= ab:
            signed, mag = dr, ar
        elif ag >= ab:
            signed, mag = dg, ag
        else:
            signed, mag = db, ab
        vals.append(float(mag))
        sign = 1 if signed >= 0 else -1
        signs.append(sign)
        if sign >= 0:
            pos_sum += mag
        else:
            neg_sum += mag
    polarity = 1 if pos_sum >= neg_sum else -1

    fg = [mag if sign == polarity else 0.0 for mag, sign in zip(vals, signs)]
    nonzero = sorted(v for v in fg if v > 0.0)
    scale = max(percentile(nonzero, NORM_PERCENTILE), 1.0)
    norm = [min(1.0, v / scale) for v in fg]
    norm = [
        0.0 if v < NOISE_FLOOR else (v - NOISE_FLOOR) / (1.0 - NOISE_FLOOR)
        for v in norm
    ]

    mass = sum(norm)
    if mass <= 1e-9:
        patch = [0.0] * (CANVAS_W * CANVAS_H)
        meta = {
            "sourceWidth": w,
            "sourceHeight": h,
            "polarity": "positive" if polarity > 0 else "negative",
            "centroid": [0.0, 0.0],
            "sigma": [0.0, 0.0],
            "foregroundMass": 0.0,
            "empty": True,
        }
        return NameDescriptor(patch, meta, source_digest)

    cx = sum((i % w) * v for i, v in enumerate(norm)) / mass
    cy = sum((i // w) * v for i, v in enumerate(norm)) / mass
    sx = math.sqrt(sum(((i % w) - cx) ** 2 * v for i, v in enumerate(norm)) / mass)
    sy = math.sqrt(sum(((i // w) - cy) ** 2 * v for i, v in enumerate(norm)) / mass)
    sx = max(sx, SIGMA_FLOOR)
    sy = max(sy, SIGMA_FLOOR)
    half_x = ZOOM * sx
    half_y = ZOOM * sy

    # Bilinear sample onto fixed canvas, centred on foreground moments and
    # scaled anisotropically by second moments (shift/scale/compression
    # invariance).
    patch = [0.0] * (CANVAS_W * CANVAS_H)
    for j in range(CANVAS_H):
        src_y = cy + (((j + 0.5) / CANVAS_H * 2.0 - 1.0) * half_y) - 0.5
        y0 = int(math.floor(src_y))
        ty = src_y - y0
        for i in range(CANVAS_W):
            src_x = cx + (((i + 0.5) / CANVAS_W * 2.0 - 1.0) * half_x) - 0.5
            x0 = int(math.floor(src_x))
            tx = src_x - x0

            def sample(xx: int, yy: int) -> float:
                if xx < 0 or xx >= w or yy < 0 or yy >= h:
                    return 0.0
                return norm[yy * w + xx]

            v00 = sample(x0, y0)
            v10 = sample(x0 + 1, y0)
            v01 = sample(x0, y0 + 1)
            v11 = sample(x0 + 1, y0 + 1)
            top = v00 * (1.0 - tx) + v10 * tx
            bot = v01 * (1.0 - tx) + v11 * tx
            patch[j * CANVAS_W + i] = max(0.0, min(1.0, top * (1.0 - ty) + bot * ty))

    meta = {
        "sourceWidth": w,
        "sourceHeight": h,
        "polarity": "positive" if polarity > 0 else "negative",
        "centroid": [round(cx, 2), round(cy, 2)],
        "sigma": [round(sx, 2), round(sy, 2)],
        "foregroundMass": round(mass, 2),
        "backgroundKernel": k,
        "empty": False,
    }
    return NameDescriptor(patch, meta, source_digest)


def _shift_patch(patch: list[float], dx: int, dy: int) -> list[float]:
    if dx == 0 and dy == 0:
        return patch
    out = [0.0] * (CANVAS_W * CANVAS_H)
    for y in range(CANVAS_H):
        yy = y + dy
        if yy < 0 or yy >= CANVAS_H:
            continue
        src_row = y * CANVAS_W
        dst_row = yy * CANVAS_W
        for x in range(CANVAS_W):
            xx = x + dx
            if 0 <= xx < CANVAS_W:
                out[dst_row + xx] = patch[src_row + x]
    return out


def compare_patches(pa: list[float], pb: list[float], shift_radius: int = DEFAULT_SHIFT_RADIUS) -> dict:
    """Compare two normalized patches with small translation search.

    Score = 0.45 * soft cosine + 0.35 * soft IoU + 0.20 * non-negative Pearson
    correlation over the canvas (background is ~0, so foreground dominates).
    """
    n = CANVAS_W * CANVAS_H
    best = {"score": -1.0, "cosine": 0.0, "softIoU": 0.0, "pearson": 0.0, "shift": [0, 0]}
    na = sum(a * a for a in pa)
    mean_a = sum(pa) / n
    var_a = sum((a - mean_a) ** 2 for a in pa)
    for dy in range(-shift_radius, shift_radius + 1):
        for dx in range(-shift_radius, shift_radius + 1):
            b = _shift_patch(pb, dx, dy)
            dot = sum(a * c for a, c in zip(pa, b))
            nb = sum(c * c for c in b)
            cosine = dot / math.sqrt(na * nb) if na > 1e-9 and nb > 1e-9 else 0.0
            smin = sum(a if a < c else c for a, c in zip(pa, b))
            smax = sum(a if a > c else c for a, c in zip(pa, b))
            soft_iou = smin / smax if smax > 1e-9 else 0.0
            mean_b = sum(b) / n
            num = sum((a - mean_a) * (c - mean_b) for a, c in zip(pa, b))
            var_b = sum((c - mean_b) ** 2 for c in b)
            pearson = num / math.sqrt(var_a * var_b) if var_a > 1e-9 and var_b > 1e-9 else 0.0
            pearson = max(0.0, pearson)
            score = 0.45 * cosine + 0.35 * soft_iou + 0.20 * pearson
            if score > best["score"]:
                best = {
                    "score": round(score, 6),
                    "cosine": round(cosine, 6),
                    "softIoU": round(soft_iou, 6),
                    "pearson": round(pearson, 6),
                    "shift": [dx, dy],
                }
    return best


def compare_descriptors(a: NameDescriptor, b: NameDescriptor, shift_radius: int = DEFAULT_SHIFT_RADIUS) -> dict:
    return compare_patches(a.patch, b.patch, shift_radius)


class Cluster:
    def __init__(self, cluster_id: str, session_id: str, item_id: str, descriptor: NameDescriptor, raw: dict | None):
        self.cluster_id = cluster_id
        self.session_id = session_id
        self.representative_item_id = item_id
        self.representative_descriptor = descriptor
        self.representative_raw = raw or {}
        self.centroid = list(descriptor.patch)
        self.size = 1
        self.member_ids = [item_id]

    def add(self, item_id: str, descriptor: NameDescriptor, raw: dict | None):
        self.member_ids.append(item_id)
        n = self.size
        self.size += 1
        cp = self.centroid
        dp = descriptor.patch
        inv = 1.0 / self.size
        for i in range(len(cp)):
            cp[i] = (cp[i] * n + dp[i]) * inv
        if raw and not self.representative_raw:
            self.representative_raw = raw

    def to_json(self, session_id: str, include_patch: bool = True) -> dict:
        return {
            "clusterId": self.cluster_id,
            "sessionId": session_id,
            "size": self.size,
            "memberIds": list(self.member_ids),
            "representativeItemId": self.representative_item_id,
            "representativeRaw": self.representative_raw,
            "representativeDescriptor": self.representative_descriptor.to_json(include_patch=include_patch),
            "centroidSignature": _signature(self.centroid),
        }


class NameClusterer:
    """Sequential within-session name-crop clusterer (no OCR)."""

    def __init__(
        self,
        session_id: str = "default",
        *,
        match_threshold: float = DEFAULT_MATCH_THRESHOLD,
        new_threshold: float = DEFAULT_NEW_THRESHOLD,
        ambiguity_margin: float = DEFAULT_AMBIGUITY_MARGIN,
        shift_radius: int = DEFAULT_SHIFT_RADIUS,
        top_candidates: int = DEFAULT_TOP_CANDIDATES,
    ):
        if new_threshold > match_threshold:
            raise ValueError("new_threshold must be <= match_threshold")
        self.session_id = session_id
        self.match_threshold = match_threshold
        self.new_threshold = new_threshold
        self.ambiguity_margin = ambiguity_margin
        self.shift_radius = shift_radius
        self.top_candidates = top_candidates
        self.clusters: list[Cluster] = []
        self.items: list[dict] = []
        self._next_cluster = 1
        self._next_item = 1
        self._cluster_ids: dict[str, Cluster] = {}
        self._item_ids: set[str] = set()

    def _new_cluster_id(self) -> str:
        cid = f"c{self._next_cluster:03d}"
        self._next_cluster += 1
        return cid

    def _resolve_item_id(self, item_id: str | None) -> str:
        if item_id:
            if item_id in self._item_ids:
                raise ValueError(f"duplicate item id: {item_id}")
            return item_id
        while True:
            candidate = f"item-{self._next_item:04d}"
            self._next_item += 1
            if candidate not in self._item_ids:
                return candidate

    def _score_clusters(self, descriptor: NameDescriptor) -> list[dict]:
        candidates = []
        for cluster in self.clusters:
            rep = compare_patches(descriptor.patch, cluster.representative_descriptor.patch, self.shift_radius)
            cen = compare_patches(descriptor.patch, cluster.centroid, self.shift_radius)
            use_rep = rep["score"] >= cen["score"]
            chosen = rep if use_rep else cen
            candidates.append({
                "clusterId": cluster.cluster_id,
                "score": chosen["score"],
                "comparedTo": "representative" if use_rep else "centroid",
                "representativeScore": rep["score"],
                "centroidScore": cen["score"],
                "cosine": chosen["cosine"],
                "softIoU": chosen["softIoU"],
                "pearson": chosen["pearson"],
                "shift": chosen["shift"],
            })
        candidates.sort(key=lambda c: (-c["score"], c["clusterId"]))
        return candidates

    def seed_cluster(self, descriptor: NameDescriptor, item_id: str | None = None,
                     raw: dict | None = None) -> Cluster:
        """Seed a cluster directly (e.g. known visual reps or synthetic tests)."""
        iid = self._resolve_item_id(item_id)
        self._item_ids.add(iid)
        cid = self._new_cluster_id()
        cluster = Cluster(cid, self.session_id, iid, descriptor, raw)
        self.clusters.append(cluster)
        self._cluster_ids[cid] = cluster
        return cluster

    def add_descriptor(self, descriptor: NameDescriptor, *, item_id: str | None = None,
                       raw: dict | None = None, label: str | None = None) -> dict:
        iid = self._resolve_item_id(item_id)
        self._item_ids.add(iid)
        candidates = self._score_clusters(descriptor)
        top = candidates[: self.top_candidates]
        top1 = candidates[0] if candidates else None
        top2 = candidates[1] if len(candidates) > 1 else None
        top2_relevant = top2 if top2 and top2["score"] >= self.new_threshold else None
        margin = None
        if top1:
            margin = round(top1["score"] - top2["score"], 6) if top2 else round(top1["score"], 6)

        status = "new"
        assigned_cluster = None
        reason = None
        if top1 is None:
            status = "new"
            reason = "first_cluster"
        elif top1["score"] < self.new_threshold:
            status = "new"
            reason = "below_new_threshold"
        elif top1["score"] < self.match_threshold:
            status = "ambiguous"
            reason = "grey_band_between_new_and_match_threshold"
        elif top2_relevant is not None and (top1["score"] - top2_relevant["score"]) < self.ambiguity_margin:
            status = "ambiguous"
            reason = "top_candidates_within_ambiguity_margin"
        else:
            status = "matched"
            reason = "matched_clear_top_candidate"
            assigned_cluster = self._cluster_ids[top1["clusterId"]]
            assigned_cluster.add(iid, descriptor, raw)

        if status == "new":
            cid = self._new_cluster_id()
            cluster = Cluster(cid, self.session_id, iid, descriptor, raw)
            self.clusters.append(cluster)
            self._cluster_ids[cid] = cluster
            assigned_cluster = cluster

        item = {
            "itemId": iid,
            "sessionId": self.session_id,
            "status": status,
            "reason": reason,
            "clusterId": assigned_cluster.cluster_id if status in ("new", "matched") else None,
            "topClusterId": top1["clusterId"] if top1 else None,
            "topScore": top1["score"] if top1 else None,
            "secondScore": top2["score"] if top2 else None,
            "ambiguityMargin": margin,
            "topCandidates": top,
            "label": label,
            "raw": raw or {},
            "descriptor": descriptor.to_json(include_patch=True),
        }
        self.items.append(item)
        return item

    def add_image(self, image_or_path: Any, *, item_id: str | None = None,
                  raw: dict | None = None, label: str | None = None) -> dict:
        descriptor = extract_descriptor(image_or_path)
        return self.add_descriptor(descriptor, item_id=item_id, raw=raw, label=label)

    def summary(self, elapsed_ms: float | None = None) -> dict:
        counts = {"new": 0, "matched": 0, "ambiguous": 0}
        for item in self.items:
            counts[item["status"]] = counts.get(item["status"], 0) + 1
        return {
            "sessionId": self.session_id,
            "itemCount": len(self.items),
            "clusterCount": len(self.clusters),
            "statusCounts": counts,
            "ambiguousItemIds": [item["itemId"] for item in self.items if item["status"] == "ambiguous"],
            "config": {
                "extractor": EXTRACTOR_ID,
                "algorithm": ALGORITHM_ID,
                "canvas": [CANVAS_W, CANVAS_H],
                "zoom": ZOOM,
                "noiseFloor": NOISE_FLOOR,
                "normPercentile": NORM_PERCENTILE,
                "sigmaFloor": SIGMA_FLOOR,
                "shiftRadius": self.shift_radius,
                "matchThreshold": self.match_threshold,
                "newThreshold": self.new_threshold,
                "ambiguityMargin": self.ambiguity_margin,
                "topCandidates": self.top_candidates,
            },
            "elapsedMs": round(elapsed_ms, 3) if elapsed_ms is not None else None,
        }


def _crop_box(image: Any, box: list[int] | tuple[int, int, int, int] | None):
    if not box:
        return image
    x0, y0, x1, y1 = [int(v) for v in box]
    return image.crop((x0, y0, x1, y1))


def _load_item_image(path: Path, crop: list | None):
    _require_pillow()
    with Image.open(path) as im:
        rgb = im.convert("RGB")
    cropped = _crop_box(rgb, crop)
    raw = {
        "path": str(path),
        "cropBox": list(crop) if crop else None,
        "cropWidth": cropped.width,
        "cropHeight": cropped.height,
    }
    return cropped, raw


def _normalize_manifest_items(manifest_path: Path) -> list[dict]:
    text = manifest_path.read_text(encoding="utf-8")
    stripped = text.strip()
    if not stripped:
        return []
    if manifest_path.suffix.lower() == ".jsonl":
        raw_items = [json.loads(line) for line in stripped.splitlines() if line.strip()]
        top_session = "default"
    else:
        try:
            data = json.loads(stripped)
        except json.JSONDecodeError:
            raw_items = [json.loads(line) for line in stripped.splitlines() if line.strip()]
            data = raw_items
        if isinstance(data, list):
            raw_items = data
            top_session = "default"
        elif isinstance(data, dict):
            raw_items = data.get("items") or []
            top_session = data.get("sessionId") or data.get("session") or "default"
        else:
            raise ValueError("manifest must be a JSON object/array or JSONL")
    base_dir = manifest_path.parent
    items = []
    for idx, item in enumerate(raw_items):
        if not isinstance(item, dict) or not item.get("path"):
            raise ValueError(f"manifest item {idx} missing path")
        path = Path(item["path"])
        if not path.is_absolute():
            candidate = base_dir / path
            path = candidate if candidate.exists() else (Path.cwd() / path)
        items.append({
            "id": item.get("id"),
            "path": path,
            "box": item.get("box") or item.get("crop"),
            "session": item.get("session") or item.get("sessionId") or top_session,
            "label": item.get("label"),
        })
    return items


def _scan_input_dir(input_dir: Path) -> list[dict]:
    exts = {".png", ".jpg", ".jpeg", ".bmp", ".webp", ".gif"}
    items = []
    for path in sorted(p for p in input_dir.iterdir() if p.is_file() and p.suffix.lower() in exts):
        items.append({"id": path.stem, "path": path, "box": None, "session": "default", "label": None})
    return items


def run_cluster_job(
    *,
    items: list[dict],
    out_dir: Path | None = None,
    config: dict | None = None,
    save_representatives: bool = False,
) -> dict:
    """Run clustering over manifest/input items grouped by session."""
    _require_pillow()
    cfg = {
        "match_threshold": DEFAULT_MATCH_THRESHOLD,
        "new_threshold": DEFAULT_NEW_THRESHOLD,
        "ambiguity_margin": DEFAULT_AMBIGUITY_MARGIN,
        "shift_radius": DEFAULT_SHIFT_RADIUS,
        "top_candidates": DEFAULT_TOP_CANDIDATES,
    }
    if config:
        cfg.update(config)

    started = time.perf_counter()
    session_order: list[str] = []
    grouped: dict[str, list[dict]] = {}
    for item in items:
        sid = str(item.get("session") or "default")
        if sid not in grouped:
            grouped[sid] = []
            session_order.append(sid)
        grouped[sid].append(item)

    session_results = []
    all_cluster_jsons = []
    all_item_jsons = []
    if out_dir is not None:
        out_dir.mkdir(parents=True, exist_ok=True)
        rep_dir = out_dir / "representatives"
        if save_representatives:
            rep_dir.mkdir(parents=True, exist_ok=True)
    else:
        rep_dir = None

    for sid in session_order:
        clusterer = NameClusterer(sid, **cfg)
        session_started = time.perf_counter()
        for idx, item in enumerate(grouped[sid]):
            path = Path(item["path"])
            crop_box = item.get("box")
            image, raw = _load_item_image(path, crop_box)
            raw["sourceDigest"] = hashlib.sha256(path.read_bytes()).hexdigest()
            descriptor = extract_descriptor(image)
            raw["normalizedDigest"] = descriptor.digest
            item_id = item.get("id") or f"item-{idx + 1:04d}"
            clusterer.add_descriptor(
                descriptor,
                item_id=item_id,
                raw=raw,
                label=item.get("label"),
            )
        elapsed_ms = (time.perf_counter() - session_started) * 1000.0
        sess_summary = clusterer.summary(elapsed_ms)
        session_results.append(sess_summary)
        all_item_jsons.extend(clusterer.items)

        for cluster in clusterer.clusters:
            cjson = cluster.to_json(sid, include_patch=True)
            all_cluster_jsons.append(cjson)
            if rep_dir is not None and save_representatives:
                # Save normalized representative patch and, when available, the
                # raw cropped name image for visual review.
                patch_bytes = bytes(
                    max(0, min(255, int(round(v * 255.0))))
                    for v in cluster.representative_descriptor.patch
                )
                rep_img = Image.frombytes("L", (CANVAS_W, CANVAS_H), patch_bytes)
                rep_img = rep_img.resize((CANVAS_W * 4, CANVAS_H * 4), Image.Resampling.NEAREST)
                rep_img.save(rep_dir / f"{cid_safe(cluster.cluster_id)}_normalized.png")
                raw_path = (cluster.representative_raw or {}).get("path")
                raw_box = (cluster.representative_raw or {}).get("cropBox")
                if raw_path and Path(raw_path).exists():
                    try:
                        raw_im, _ = _load_item_image(Path(raw_path), raw_box)
                        raw_im.save(rep_dir / f"{cid_safe(cluster.cluster_id)}_raw.png")
                    except Exception:
                        pass

    elapsed_ms = (time.perf_counter() - started) * 1000.0
    counts = {"new": 0, "matched": 0, "ambiguous": 0}
    for item in all_item_jsons:
        counts[item["status"]] = counts.get(item["status"], 0) + 1
    summary = {
        "schema": SCHEMA_ID,
        "schemaVersion": SCHEMA_VERSION,
        "tool": TOOL_NAME,
        "sessionCount": len(session_order),
        "itemCount": len(all_item_jsons),
        "clusterCount": len(all_cluster_jsons),
        "statusCounts": counts,
        "sessions": session_results,
        "elapsedMs": round(elapsed_ms, 3),
        "config": {
            "extractor": EXTRACTOR_ID,
            "algorithm": ALGORITHM_ID,
            "canvas": [CANVAS_W, CANVAS_H],
            "zoom": ZOOM,
            "noiseFloor": NOISE_FLOOR,
            "normPercentile": NORM_PERCENTILE,
            "sigmaFloor": SIGMA_FLOOR,
            "shiftRadius": cfg["shift_radius"],
            "matchThreshold": cfg["match_threshold"],
            "newThreshold": cfg["new_threshold"],
            "ambiguityMargin": cfg["ambiguity_margin"],
            "topCandidates": cfg["top_candidates"],
        },
        "thresholdTradeoffs": {
            "matchThreshold": "higher = fewer false merges, more grey-band ambiguous items and more clusters",
            "newThreshold": "lower = fewer new clusters, more grey-band ambiguous items; scores below create new clusters",
            "ambiguityMargin": "higher = more near-identical/copied candidates flagged ambiguous instead of forced merge",
            "greyBand": f"[{cfg['new_threshold']}, {cfg['match_threshold']}) is unresolved/ambiguous",
        },
    }

    if out_dir is not None:
        with (out_dir / "items.jsonl").open("w", encoding="utf-8") as fh:
            for item in all_item_jsons:
                fh.write(json.dumps(item, ensure_ascii=False) + "\n")
        (out_dir / "clusters.json").write_text(
            json.dumps(all_cluster_jsons, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
        )
        (out_dir / "summary.json").write_text(
            json.dumps(summary, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
        )
    return {
        "summary": summary,
        "items": all_item_jsons,
        "clusters": all_cluster_jsons,
        "sessionResults": session_results,
    }


def cid_safe(value: str) -> str:
    return "".join(ch if ch.isalnum() or ch in "-_" else "_" for ch in value)


# ---------------------------------------------------------------------------
# Deterministic synthetic self-test
# ---------------------------------------------------------------------------

def _render_name(
    name: str,
    *,
    fg: tuple[int, int, int] = (245, 245, 245),
    bg: tuple[int, int, int] = (20, 24, 30),
    stroke: int = 0,
    stroke_fill: tuple[int, int, int] = (0, 0, 0),
    pad: tuple[int, int, int, int] = (10, 4, 14, 5),
    scale: float = 1.0,
    hscale: float = 1.0,
    shift: tuple[int, int] = (0, 0),
    row_style: str | None = None,
    font_size: int = 15,
    noise_seed: int | None = None,
):
    _require_pillow()
    font = ImageFont.load_default(size=font_size)
    tmp = Image.new("RGB", (360, 56), bg)
    draw = ImageDraw.Draw(tmp)
    if stroke:
        draw.text((14, 10), name, font=font, fill=fg, stroke_width=stroke, stroke_fill=stroke_fill)
    else:
        draw.text((14, 10), name, font=font, fill=fg)
    if row_style == "border":
        draw.rectangle([0, 0, 359, 55], outline=(110, 115, 125), width=1)
    elif row_style == "side_accent":
        draw.rectangle([0, 0, 3, 55], fill=(210, 60, 50))
        draw.rectangle([356, 0, 359, 55], fill=(70, 130, 230))
    elif row_style == "plate":
        draw.rectangle([4, 3, 355, 52], fill=(34, 38, 44), outline=(70, 74, 82), width=1)
        draw.text((14, 10), name, font=font, fill=fg, stroke_width=stroke,
                  stroke_fill=stroke_fill if stroke else None)

    tb = draw.textbbox((14, 10), name, font=font, stroke_width=stroke)
    l, t, r, b = tb
    im = tmp.crop((
        max(0, l - pad[0]),
        max(0, t - pad[1]),
        min(360, r + pad[2]),
        min(56, b + pad[3]),
    ))
    if scale != 1.0 or hscale != 1.0:
        im = im.resize(
            (max(1, int(round(im.width * scale * hscale))),
             max(1, int(round(im.height * scale)))),
            Image.Resampling.BILINEAR,
        )
    if shift != (0, 0):
        canvas = Image.new("RGB", (im.width + abs(shift[0]), im.height + abs(shift[1])), bg)
        canvas.paste(im, (max(0, shift[0]), max(0, shift[1])))
        im = canvas
    if noise_seed is not None:
        # Deterministic low-amplitude per-pixel noise (LCG, no global RNG state).
        seed = noise_seed & 0xFFFFFFFF
        px = im.load()
        for y in range(im.height):
            for x in range(im.width):
                seed = (1664525 * seed + 1013904223) & 0xFFFFFFFF
                delta = ((seed >> 24) % 5) - 2
                rr, gg, bb = px[x, y]
                px[x, y] = (
                    max(0, min(255, rr + delta)),
                    max(0, min(255, gg + delta)),
                    max(0, min(255, bb + delta)),
                )
    return im


def run_self_test(out_dir: Path | None = None) -> int:
    _require_pillow()
    checks: list[tuple[bool, str]] = []
    metrics: dict[str, Any] = {}

    def check(cond: bool, label: str):
        checks.append((bool(cond), label))

    base_name = "Kestrel7"

    # 1) Same glyph style under colour/background/side/row-style changes.
    clusterer = NameClusterer("same-style")
    base_img = _render_name(base_name)
    clusterer.add_image(base_img, item_id="base")
    variations = [
        ("color_red", _render_name(base_name, fg=(230, 55, 45))),
        ("color_blue", _render_name(base_name, fg=(70, 145, 240))),
        ("color_teal", _render_name(base_name, fg=(40, 200, 170))),
        ("light_bg_dark_text", _render_name(base_name, fg=(25, 25, 25), bg=(225, 225, 215))),
        ("gray_bg", _render_name(base_name, fg=(240, 240, 240), bg=(95, 100, 105))),
        ("outline_dark_bg", _render_name(base_name, stroke=1)),
        ("padding_changed", _render_name(base_name, pad=(2, 1, 32, 9))),
        ("row_border", _render_name(base_name, row_style="border")),
        ("row_side_accent", _render_name(base_name, row_style="side_accent")),
        ("row_plate_fill", _render_name(base_name, row_style="plate", fg=(235, 235, 235))),
        ("shifted", _render_name(base_name, shift=(3, 2))),
        ("scale_094", _render_name(base_name, scale=0.94)),
        ("scale_106", _render_name(base_name, scale=1.06)),
        ("hcompress_096", _render_name(base_name, hscale=0.96)),
        ("hcompress_104", _render_name(base_name, hscale=1.04)),
        ("pixel_noise", _render_name(base_name, noise_seed=12345)),
    ]
    style_scores = {}
    for label, img in variations:
        item = clusterer.add_image(img, item_id=label)
        style_scores[label] = item["topScore"]
    metrics["sameStyleScores"] = style_scores
    check(clusterer.summary()["clusterCount"] == 1, "same-style variations cluster together")
    check(all(i["status"] in ("new", "matched") for i in clusterer.items),
          "same-style variations are not flagged ambiguous")
    check(all(i["clusterId"] == "c001" for i in clusterer.items),
          "same-style variations share cluster c001")
    check(min(v for v in style_scores.values() if v is not None) >= DEFAULT_MATCH_THRESHOLD,
          f"same-style min score >= match threshold ({DEFAULT_MATCH_THRESHOLD})")

    # 2) Distinct names separate.
    distinct_clusterer = NameClusterer("distinct")
    distinct_names = ["Kestrel7", "Marrow23", "Shale", "Brisk99", "Quill42", "Tannic"]
    distinct_imgs = {n: _render_name(n) for n in distinct_names}
    distinct_descs = {n: extract_descriptor(distinct_imgs[n]) for n in distinct_names}
    cross_scores = []
    for i, a in enumerate(distinct_names):
        for b in distinct_names[i + 1:]:
            cross_scores.append((round(compare_descriptors(distinct_descs[a], distinct_descs[b])["score"], 4), a, b))
    cross_scores.sort(reverse=True)
    metrics["distinctMaxCrossScores"] = cross_scores[:5]
    for n in distinct_names:
        distinct_clusterer.add_descriptor(distinct_descs[n], item_id=n)
    check(distinct_clusterer.summary()["clusterCount"] == len(distinct_names),
          "distinct names create separate clusters")
    check(all(i["status"] == "new" for i in distinct_clusterer.items),
          "distinct names all create new clusters")
    check(not cross_scores or cross_scores[0][0] < DEFAULT_NEW_THRESHOLD,
          "distinct cross-scores stay below new-cluster threshold")

    # 3) Near-identical / copied names flagged ambiguous instead of forced merge.
    near_clusterer = NameClusterer("near-identical")
    seed_a = extract_descriptor(_render_name("Duskfall"))
    seed_b = extract_descriptor(_render_name("DuskfaIl"))  # capital I vs lowercase l
    seed_copy = extract_descriptor(_render_name("CopiedName"))
    c_a = near_clusterer.seed_cluster(seed_a, item_id="seed-a")
    c_b = near_clusterer.seed_cluster(seed_b, item_id="seed-b")
    query = near_clusterer.add_image(_render_name("Duskfall"), item_id="query-near")
    check(query["status"] == "ambiguous", "near-identical seeded candidates flag query ambiguous")
    check(query["reason"] == "top_candidates_within_ambiguity_margin",
          "near-identical ambiguity reason is margin")
    check(len(query["topCandidates"]) >= 2, "near-identical query reports top candidates")
    check(query["clusterId"] is None, "ambiguous query is not assigned to a cluster")
    check(all(c.size == 1 for c in near_clusterer.clusters),
          "ambiguous query does not mutate either candidate cluster")
    metrics["nearIdentical"] = {
        "topCandidates": query["topCandidates"][:2],
        "ambiguityMargin": query["ambiguityMargin"],
        "seedClusters": [c_a.cluster_id, c_b.cluster_id],
    }
    check(query["topScore"] is not None and query["topScore"] >= DEFAULT_MATCH_THRESHOLD,
          "near-identical top score is visually high")

    # Copied/exact duplicate seeded clusters (same rendered image) -> ambiguous.
    copy_clusterer = NameClusterer("copied-names")
    copy_clusterer.seed_cluster(seed_copy, item_id="copy-seed-a")
    copy_clusterer.seed_cluster(seed_copy, item_id="copy-seed-b")
    copy_query = copy_clusterer.add_image(_render_name("CopiedName", fg=(230, 55, 45)),
                                          item_id="copy-query")
    check(copy_query["status"] == "ambiguous", "identical copied names flag ambiguous")
    check(copy_query["clusterId"] is None, "copied-name query remains unresolved")
    metrics["copiedNames"] = {
        "topScore": copy_query["topScore"],
        "secondScore": copy_query["secondScore"],
        "ambiguityMargin": copy_query["ambiguityMargin"],
    }

    # Grey band: force a narrow band around a known distinct-ish pair score so
    # the threshold logic is exercised deterministically.
    grey_clusterer = NameClusterer("grey-band", new_threshold=0.40, match_threshold=0.95)
    grey_clusterer.add_descriptor(extract_descriptor(_render_name("Kestrel7")), item_id="grey-a")
    grey_item = grey_clusterer.add_descriptor(extract_descriptor(_render_name("Marrow23")), item_id="grey-b")
    check(grey_item["status"] == "ambiguous" and grey_item["reason"] == "grey_band_between_new_and_match_threshold",
          "grey-band scores are flagged ambiguous instead of forced merge/new")
    metrics["greyBand"] = {
        "topScore": grey_item["topScore"],
        "newThreshold": 0.40,
        "matchThreshold": 0.95,
    }

    # 4) Sequential tolerance: same name with shift/scale/compression/noise
    #    cluster to representative and keep clear of distinct names.
    tolerance_clusterer = NameClusterer("tolerance")
    tolerance_clusterer.add_image(_render_name("Kestrel7"), item_id="tol-base")
    tol_variants = [
        ("tol-shift", _render_name("Kestrel7", shift=(2, 1))),
        ("tol-scale-down", _render_name("Kestrel7", scale=0.94)),
        ("tol-scale-up", _render_name("Kestrel7", scale=1.06)),
        ("tol-hcompress", _render_name("Kestrel7", hscale=0.95)),
        ("tol-expand", _render_name("Kestrel7", hscale=1.05)),
        ("tol-noise", _render_name("Kestrel7", noise_seed=777)),
        ("tol-outline", _render_name("Kestrel7", stroke=1)),
    ]
    tol_scores = {}
    for label, img in tol_variants:
        item = tolerance_clusterer.add_image(img, item_id=label)
        tol_scores[label] = {"score": item["topScore"], "status": item["status"],
                             "clusterId": item["clusterId"]}
    metrics["toleranceScores"] = tol_scores
    check(tolerance_clusterer.summary()["clusterCount"] == 1,
          "shift/scale/compression/noise variants keep one cluster")
    check(all(v["status"] in ("matched", "new") and v["clusterId"] == "c001"
              for v in tol_scores.values()),
          "tolerance variants match cluster c001")
    check(all(v["status"] == "matched" for v in tol_scores.values()),
          "tolerance variants are matched (not ambiguous)")

    # 5) Exact duplicate crop matches its own cluster (matched) and does not
    #    create a new cluster; inherent duplicate ambiguity documented above.
    dup_item = tolerance_clusterer.add_image(_render_name("Kestrel7"), item_id="tol-dup")
    check(dup_item["status"] == "matched" and dup_item["clusterId"] == "c001",
          "exact duplicate crop reuses existing cluster")
    metrics["exactDuplicateScore"] = dup_item["topScore"]

    # 6) CLI/manifest serialization & artifact preservation.
    with tempfile.TemporaryDirectory(prefix="ggsc-name-cluster-") as tmp:
        tmp_path = Path(tmp)
        imgs_dir = tmp_path / "crops"
        imgs_dir.mkdir()
        manifest = tmp_path / "manifest.jsonl"
        lines = []
        for idx, (name, kw) in enumerate([
            ("Kestrel7", {}),
            ("Kestrel7", {"fg": (230, 55, 45)}),
            ("Marrow23", {}),
        ], start=1):
            img_path = imgs_dir / f"row{idx}.png"
            _render_name(name, **kw).save(img_path)
            lines.append(json.dumps({"id": f"r{idx}", "path": str(img_path), "session": "match-a"}))
        manifest.write_text("\n".join(lines) + "\n", encoding="utf-8")
        items = _normalize_manifest_items(manifest)
        job_out_dir = tmp_path / "out"
        result = run_cluster_job(items=items, out_dir=job_out_dir, save_representatives=True)
        check((job_out_dir / "summary.json").exists()
              and (job_out_dir / "items.jsonl").exists()
              and (job_out_dir / "clusters.json").exists(),
              "CLI job writes summary/items/clusters artifacts")
        check(result["summary"]["itemCount"] == 3 and result["summary"]["clusterCount"] == 2,
              "CLI job clusters same-name and distinct-name crops")
        check(all("patchB64" in i["descriptor"] and i["descriptor"]["signature"]
                  for i in result["items"]),
              "item descriptors preserve patch and signature")
        clusters = result["clusters"]
        check(all("representativeRaw" in c and "representativeDescriptor" in c for c in clusters),
              "cluster records preserve representative/raw info")
        check((job_out_dir / "representatives" / "c001_normalized.png").exists(),
              "representative normalized PNG saved")
        check((job_out_dir / "representatives" / "c001_raw.png").exists(),
              "representative raw crop PNG saved")
        # Multi-session manifest grouping: same names in two sessions use separate clusters.
        multi_items = [
            {"id": "a1", "path": items[0]["path"], "session": "match-a", "box": None},
            {"id": "b1", "path": items[0]["path"], "session": "match-b", "box": None},
        ]
        multi = run_cluster_job(items=multi_items, out_dir=None)
        check(multi["summary"]["sessionCount"] == 2 and multi["summary"]["clusterCount"] == 2,
              "sessions cluster independently")
        # Crop box support: a crop around the rendered name matches the full crop.
        wide = _render_name("Kestrel7", pad=(30, 10, 40, 12))
        wide_path = tmp_path / "wide.png"
        wide.save(wide_path)
        full_desc = extract_descriptor(wide)
        box_desc = extract_descriptor(_crop_box(wide, [8, 2, wide.width - 16, wide.height - 4]))
        crop_score = compare_descriptors(full_desc, box_desc)["score"]
        check(crop_score >= DEFAULT_MATCH_THRESHOLD, "manifest crop box region matches full crop descriptor")
        metrics["cropBoxScore"] = crop_score

    failed = [label for ok, label in checks if not ok]
    passed = len(checks) - len(failed)
    print(f"name_cluster self-test: {passed}/{len(checks)} passed")
    for label in failed:
        print(f"  FAIL: {label}")
    if out_dir is not None:
        out_dir.mkdir(parents=True, exist_ok=True)
        payload = {
            "schema": "vision-name-cluster-self-test-v1",
            "tool": TOOL_NAME,
            "passed": passed,
            "failed": len(failed),
            "checks": [{"label": label, "ok": ok} for ok, label in checks],
            "metrics": metrics,
            "thresholds": {
                "matchThreshold": DEFAULT_MATCH_THRESHOLD,
                "newThreshold": DEFAULT_NEW_THRESHOLD,
                "ambiguityMargin": DEFAULT_AMBIGUITY_MARGIN,
                "shiftRadius": DEFAULT_SHIFT_RADIUS,
            },
        }
        (out_dir / "self-test.json").write_text(
            json.dumps(payload, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
        )
    return 1 if failed else 0





def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    ap = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    src = ap.add_mutually_exclusive_group()
    src.add_argument("--manifest", type=Path, help="JSON/JSONL manifest of name crop items")
    src.add_argument("--input-dir", type=Path, help="Directory of name crop images (sorted)")
    src.add_argument("--image", type=Path, help="Single name crop image")
    ap.add_argument("--session-id", default="default", help="Session id for --image/--input-dir")
    ap.add_argument("--out-dir", type=Path, help="Output dir for summary/items/clusters/representatives")
    ap.add_argument("--save-representatives", action="store_true",
                    help="Save normalized and raw representative PNGs under <out-dir>/representatives")
    ap.add_argument("--match-threshold", type=float, default=DEFAULT_MATCH_THRESHOLD)
    ap.add_argument("--new-threshold", type=float, default=DEFAULT_NEW_THRESHOLD)
    ap.add_argument("--ambiguity-margin", type=float, default=DEFAULT_AMBIGUITY_MARGIN)
    ap.add_argument("--shift-radius", type=int, default=DEFAULT_SHIFT_RADIUS)
    ap.add_argument("--self-test", action="store_true", help="Run deterministic synthetic self-test")
    return ap.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    if args.self_test:
        return run_self_test(out_dir=args.out_dir)
    if _PIL_IMPORT_ERROR is not None:
        print(f"error: Pillow is required: {_PIL_IMPORT_ERROR}", file=sys.stderr)
        return 2
    items: list[dict]
    if args.manifest:
        if not args.manifest.exists():
            print(f"error: manifest not found: {args.manifest}", file=sys.stderr)
            return 2
        items = _normalize_manifest_items(args.manifest)
    elif args.input_dir:
        if not args.input_dir.exists():
            print(f"error: input dir not found: {args.input_dir}", file=sys.stderr)
            return 2
        items = _scan_input_dir(args.input_dir)
        for item in items:
            item["session"] = args.session_id
    elif args.image:
        if not args.image.exists():
            print(f"error: image not found: {args.image}", file=sys.stderr)
            return 2
        items = [{"id": args.image.stem, "path": args.image, "box": None,
                  "session": args.session_id, "label": None}]
    else:
        print("error: provide --manifest, --input-dir, --image, or --self-test", file=sys.stderr)
        return 2

    config = {
        "match_threshold": args.match_threshold,
        "new_threshold": args.new_threshold,
        "ambiguity_margin": args.ambiguity_margin,
        "shift_radius": args.shift_radius,
    }
    result = run_cluster_job(
        items=items,
        out_dir=args.out_dir,
        config=config,
        save_representatives=args.save_representatives,
    )
    if args.out_dir:
        print(f"items={result['summary']['itemCount']} clusters={result['summary']['clusterCount']} "
              f"statusCounts={result['summary']['statusCounts']} -> {args.out_dir}")
    else:
        print(json.dumps(result["summary"], ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
