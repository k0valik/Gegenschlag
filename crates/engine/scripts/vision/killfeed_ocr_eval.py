#!/usr/bin/env python3
"""Stage 2B offline killfeed name-strip OCR + name-image cache eval harness.

Recognition-only evaluation over local killfeed segmentation output.  It never
uses a neural detector in the hot path and never calls the network.  Pillow and
the Python standard library are the only dependencies; the optional external
PP-OCRv6 probe is invoked only when raw OCR is neither cached nor mocked.

Pipeline:
  segmentation JSONL -> role-box name crops (killer / assister / victim kept
  distinct) -> recognition normalization (~48 px high, aspect-preserving,
  padded to fixed width buckets) -> committed name-image cluster cache
  (`name_cluster.py`, color-independent glyph descriptors) -> OCR only on
  new-cluster representatives (raw cache / mock / pinned probe) -> separate
  roster identity resolution -> local JSONL + report under eval/vision/.

Input schema (`schema`: `killfeed-segmentation-v1`, `schemaVersion`: 1), one
JSON object per line (all boxes in image pixels unless `coordinateSpace:
"frame"` with `imageOrigin`=[x,y]).  Direct Stage 2 `killfeed-segmentation-v1`
rows (with `algoVersion`, `roles.killer/victim`, `roles.assisters[]`,
`rectRoi`, `capturedAtMs`, `nameStripFile`, `unknownFlags`) are auto-adapted by
`killfeed_ocr_adapter.py`; the optional `roles.assisters` vector is preserved
as distinct `assister`, `assister2`, ... strips (never collapsed/relabelled),
and row/role ambiguity/unknown metadata is carried through strips/raw records:

  {
    "schema": "killfeed-segmentation-v1",
    "schemaVersion": 1,
    "sessionId": "session-a",
    "frameId": 128,
    "rowId": "session-a:128:row0",
    "rowIndex": 0,
    "timestampMs": 1798661354336,
    "image": "relative/or/absolute/frame-or-roi.png",
    "coordinateSpace": "image",
    "imageOrigin": [871, 37],
    "rowBand": [x0, y0, x1, y1],
    "confidence": 0.92,
    "ambiguous": false,
    "ambiguityReasons": [],
    "roles": {
      "killer":   {"box": [x0, y0, x1, y1], "confidence": 0.93, "ambiguous": false},
      "assister": {"box": [x0, y0, x1, y1], "confidence": 0.81} | null,
      "assisters": [ {"box": [...], "assisterIndex": 0}, ... ] | optional,
      "victim":   {"box": [x0, y0, x1, y1], "confidence": 0.95}
    }
  }

Role boxes are always separate strips (`<rowId>:<role>`); an assister is
never relabeled as a killer, and no economy/kill-reward inference is emitted
(assists pay no kill reward).  Roster resolution is a separate record and
never rewrites raw OCR text or candidate texts.

Local outputs (gitignored under eval/vision/killfeed-ocr/):
  strips.jsonl        per-strip crop/normalization/name-cache decision
  ocr-raw.jsonl       per-strip raw OCR record (crop/timestamp/model/tier/
                      backend metadata, rawText, all candidates, warnings)
  resolved.jsonl      separate roster resolution (status/candidates/alias)
  report.json/.md     aggregates, cache counts, CER/exact-name accuracy,
                      warnings/unresolved cases, caveats
  name-cache.json     persisted local name-image cache (killfeed crops only)
  normalized/<digest>.png  deterministic normalized recognition inputs
  raw/<ocr-key>/<digest>.json  cached raw OCR wrapper for --reuse-ocr

Typical local use once Stage 2A segmentation JSONL exists:

  python3 crates/engine/scripts/vision/killfeed_ocr_eval.py \
      --segmentation eval/vision/killfeed-segmentation/rows.jsonl \
      --out-dir eval/vision/killfeed-ocr \
      --roster eval/vision/ground-truth/<demo>/roster.json \
      --ground-truth eval/vision/killfeed-ocr/ground-truth.jsonl \
      --probe eval/ocr/probe/target/release/ocr-probe \
      --models-dir prior-art/ocr-rs/models --tier medium

  # rerun thresholds/segmentation without rerunning OCR
  python3 .../killfeed_ocr_eval.py --segmentation ... --reuse-ocr --tier medium

  # synthetic, redacted, deterministic self-test (no real names/probe)
  python3 crates/engine/scripts/vision/killfeed_ocr_eval.py --self-test

Vetted OCR only: never execute/build/copy `prior-art/ocr-rs-unvetted` (the
script refuses paths containing `ocr-rs-unvetted`).  Use the vetted laptop
probe/models or cached/mocked OCR JSON.
"""
from __future__ import annotations

import argparse
import base64
import collections
import copy
import hashlib
import json
import math
import os
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
import unicodedata
from pathlib import Path
from typing import Any

try:
    from PIL import Image, ImageDraw, ImageFont
except Exception as exc:  # pragma: no cover - exercised only when Pillow missing
    Image = None
    ImageDraw = None
    ImageFont = None
    _PIL_IMPORT_ERROR = exc
else:
    _PIL_IMPORT_ERROR = None

SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPT_DIR.parents[3]
sys.path.insert(0, str(SCRIPT_DIR))
try:
    import name_cluster as nc
except Exception as exc:  # pragma: no cover
    nc = None
    _NC_IMPORT_ERROR = exc
else:
    _NC_IMPORT_ERROR = None

SCHEMA_VERSION = 1
TOOL_NAME = "crates/engine/scripts/vision/killfeed_ocr_eval.py"
INPUT_SCHEMA_ID = "killfeed-segmentation-v1"
STRIP_SCHEMA_ID = "killfeed-ocr-strip-v1"
RAW_SCHEMA_ID = "killfeed-ocr-raw-v1"
RESOLVED_SCHEMA_ID = "killfeed-ocr-resolved-v1"
REPORT_SCHEMA_ID = "killfeed-ocr-eval-v1"
NAME_CACHE_SCHEMA = "killfeed-name-cache-v1"
RAW_CACHE_SCHEMA = "killfeed-ocr-raw-cache-v1"
MOCK_SCHEMA = "killfeed-ocr-mock-v1"
SELF_TEST_SCHEMA = "killfeed-ocr-self-test-v1"

ROLES = ("killer", "assister", "victim")
DEFAULT_OUT_DIR = REPO_ROOT / "eval" / "vision" / "killfeed-ocr"
DEFAULT_PROBE = REPO_ROOT / "eval" / "ocr" / "probe" / "target" / "release" / "ocr-probe"
DEFAULT_MODELS_DIR = REPO_ROOT / "prior-art" / "ocr-rs" / "models"
DEFAULT_TIER = "medium"
TIERS = ("tiny", "small", "medium")
DEFAULT_WIDTH_BUCKETS = (64, 96, 128, 160, 192, 256, 320, 384, 512)
DEFAULT_OCR_HEIGHT = 48


class InputError(Exception):
    """Deterministic validation/configuration error."""


def _require_deps() -> None:
    if _PIL_IMPORT_ERROR is not None or Image is None:
        raise RuntimeError(f"Pillow is required: {_PIL_IMPORT_ERROR}")
    if _NC_IMPORT_ERROR is not None or nc is None:
        raise RuntimeError(f"name_cluster.py import failed: {_NC_IMPORT_ERROR}")


def repo_relative(path: Path) -> str:
    try:
        return str(path.resolve().relative_to(REPO_ROOT.resolve()))
    except ValueError:
        return str(path)


def safe_token(value: str) -> str:
    cleaned = re.sub(r"[^A-Za-z0-9_.-]+", "_", str(value)).strip("._")
    return cleaned or "x"


def sha256_text(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def read_json_any(path: Path) -> Any:
    text = path.read_text(encoding="utf-8").strip()
    if not text:
        return None
    if path.suffix.lower() == ".jsonl":
        return [json.loads(line) for line in text.splitlines() if line.strip()]
    try:
        return json.loads(text)
    except json.JSONDecodeError:
        return [json.loads(line) for line in text.splitlines() if line.strip()]


def write_json(path: Path, value: Any) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(
        json.dumps(value, ensure_ascii=False, indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
    )


def write_jsonl(path: Path, records: list[dict[str, Any]]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8") as fh:
        for record in records:
            fh.write(json.dumps(record, ensure_ascii=False, sort_keys=True) + "\n")


def parse_number(value: Any) -> float | None:
    if value is None or isinstance(value, bool):
        return None
    if isinstance(value, (int, float)):
        if isinstance(value, float) and (math.isnan(value) or math.isinf(value)):
            return None
        return float(value)
    if isinstance(value, str):
        try:
            return float(value.strip())
        except ValueError:
            return None
    return None


def parse_bool(value: Any, default: bool = False) -> bool:
    if value is None:
        return default
    if isinstance(value, bool):
        return value
    if isinstance(value, str):
        return value.strip().lower() in ("1", "true", "yes")
    return bool(value)


def parse_timestamp(value: Any) -> int | float | None:
    num = parse_number(value)
    if num is None:
        return None
    if isinstance(value, int) or (isinstance(num, float) and num.is_integer()):
        return int(num)
    return num


def parse_rect(value: Any, label: str = "box") -> list[int]:
    if isinstance(value, dict):
        if all(k in value for k in ("x", "y", "w", "h")):
            x, y, w, h = (parse_number(value[k]) for k in ("x", "y", "w", "h"))
            if None in (x, y, w, h):
                raise InputError(f"{label}: non-numeric x/y/w/h")
            box = [int(round(x)), int(round(y)), int(round(x + w)), int(round(y + h))]
        elif all(k in value for k in ("x0", "y0", "x1", "y1")):
            vals = [parse_number(value[k]) for k in ("x0", "y0", "x1", "y1")]
            if None in vals:
                raise InputError(f"{label}: non-numeric x0/y0/x1/y1")
            box = [int(round(v)) for v in vals]
        else:
            raise InputError(f"{label}: expected box dict with x/y/w/h or x0/y0/x1/y1")
    elif isinstance(value, (list, tuple)) and len(value) == 4:
        vals = [parse_number(v) for v in value]
        if None in vals:
            raise InputError(f"{label}: non-numeric box coordinates")
        box = [int(round(v)) for v in vals]
    else:
        raise InputError(f"{label}: expected [x0,y0,x1,y1] or {{x,y,w,h}}")
    if box[2] <= box[0] or box[3] <= box[1]:
        raise InputError(f"{label}: empty/invalid box {box}")
    return box


def parse_origin(value: Any, label: str = "origin") -> list[int]:
    if value is None:
        return [0, 0]
    if isinstance(value, dict) and "x" in value and "y" in value:
        x, y = parse_number(value["x"]), parse_number(value["y"])
        if x is None or y is None:
            raise InputError(f"{label}: non-numeric x/y")
        return [int(round(x)), int(round(y))]
    if isinstance(value, (list, tuple)) and len(value) == 2:
        vals = [parse_number(v) for v in value]
        if None in vals:
            raise InputError(f"{label}: non-numeric origin")
        return [int(round(v)) for v in vals]
    raise InputError(f"{label}: expected [x, y]")


def parse_role_box(raw: Any, role: str) -> dict[str, Any] | None:
    if raw is None:
        return None
    if isinstance(raw, (list, tuple)):
        return {
            "box": parse_rect(raw, role),
            "confidence": None,
            "ambiguous": False,
            "ambiguityReasons": [],
        }
    if not isinstance(raw, dict):
        raise InputError(f"role {role}: expected box object/list or null")
    box_val = raw.get("box")
    if box_val is None:
        box_val = raw.get("bbox")
    if box_val is None:
        box_val = raw.get("rect")
    if box_val is None and all(k in raw for k in ("x", "y", "w", "h")):
        box_val = raw
    if box_val is None:
        raise InputError(f"role {role}: missing box/bbox")
    reasons = (
        raw.get("ambiguityReasons")
        or raw.get("ambiguityFlags")
        or raw.get("reasons")
        or []
    )
    if not isinstance(reasons, list):
        reasons = [str(reasons)]
    parsed = {
        "box": parse_rect(box_val, f"role {role}"),
        "confidence": parse_number(
            raw.get("confidence", raw.get("score", raw.get("roleConfidence")))
        ),
        "ambiguous": parse_bool(raw.get("ambiguous"), False),
        "ambiguityReasons": [str(r) for r in reasons],
    }
    if isinstance(raw.get("nameStripFile"), str) and raw["nameStripFile"]:
        parsed["nameStripFile"] = raw["nameStripFile"]
    for key in ("assisterIndex", "assisterCount"):
        if isinstance(raw.get(key), int) and not isinstance(raw.get(key), bool):
            parsed[key] = raw[key]
    for key in ("rectRoi", "rectRow", "rectSource", "sourceFrame"):
        if isinstance(raw.get(key), dict):
            parsed[key] = raw[key]
    return parsed


def resolve_local_image(image: Any, base_dir: Path) -> Path:
    if not isinstance(image, str) or not image.strip():
        raise InputError("missing image path")
    raw = Path(image)
    if raw.is_absolute():
        candidate = raw
    else:
        candidate = base_dir / raw
        if not candidate.is_file():
            alt = Path.cwd() / raw
            candidate = alt if alt.is_file() else candidate
    if not candidate.is_file():
        raise InputError(f"image not found: {image} (resolved: {candidate})")
    return candidate


def ordered_role_keys(roles: dict[str, Any]) -> list[str]:
    """Deterministic role iteration order keeping multi-assisters distinct."""
    keys = [k for k in ("killer", "assister", "victim") if k in roles]
    extras = sorted(
        (
            k
            for k in roles
            if k.startswith("assister") and k not in ("assister",) and k[8:].isdigit()
        ),
        key=lambda k: int(k[8:]),
    )
    out = [k for k in ("killer", "assister") if k in keys]
    out.extend(extras)
    if "victim" in keys:
        out.append("victim")
    return out


def normalize_segmentation_row(
    raw: Any,
    index: int,
    base_dir: Path,
    default_session: str = "default",
) -> dict[str, Any]:
    if not isinstance(raw, dict):
        raise InputError(f"segmentation row {index}: expected JSON object")
    try:
        import killfeed_ocr_adapter as _ocr_adapter  # type: ignore
    except Exception:  # pragma: no cover - adapter is alongside this script
        _ocr_adapter = None
    if _ocr_adapter is not None and _ocr_adapter.is_stage2_row(raw):
        try:
            raw = _ocr_adapter.adapt_segmentation_row(raw, index)
        except _ocr_adapter.AdapterError as exc:
            raise InputError(f"segmentation row {index}: {exc}") from exc
    schema = raw.get("schema")
    version = raw.get("schemaVersion", raw.get("schema_version"))
    if schema is None and version is None:
        raise InputError(
            f"segmentation row {index}: missing schema/schemaVersion "
            f"(expected {INPUT_SCHEMA_ID} v1)"
        )
    if schema is not None and schema != INPUT_SCHEMA_ID:
        raise InputError(
            f"segmentation row {index}: unsupported schema {schema!r} "
            f"(expected {INPUT_SCHEMA_ID})"
        )
    if version is not None and version != SCHEMA_VERSION:
        raise InputError(
            f"segmentation row {index}: unsupported schemaVersion {version!r}"
        )

    session_raw = raw.get("sessionId", raw.get("session_id", default_session))
    if not isinstance(session_raw, str) or not session_raw:
        raise InputError(f"segmentation row {index}: sessionId must be a non-empty string")
    session_id = session_raw
    frame_id = raw.get("frameId", raw.get("frame_id", index + 1))
    if frame_id is None:
        frame_id = index + 1
    row_index = raw.get("rowIndex", raw.get("row_index"))
    if row_index is not None:
        try:
            row_index = int(row_index)
        except (TypeError, ValueError) as exc:
            raise InputError(f"segmentation row {index}: rowIndex must be an int") from exc
    row_id = raw.get("rowId") or raw.get("row_id")
    if row_id is None:
        row_id = f"{session_id}:frame:{frame_id}:row:{row_index if row_index is not None else index}"
    if not isinstance(row_id, str) or not row_id:
        raise InputError(f"segmentation row {index}: rowId must be a non-empty string")

    image_path = resolve_local_image(
        raw.get("imagePath")
        or raw.get("image")
        or raw.get("framePath")
        or raw.get("frame")
        or raw.get("roiCropPath"),
        base_dir,
    )
    coordinate_space = raw.get("coordinateSpace", raw.get("coordinate_space", "image"))
    if coordinate_space not in ("image", "frame"):
        raise InputError(
            f"segmentation row {index}: coordinateSpace must be 'image' or 'frame'"
        )
    image_origin = parse_origin(
        raw.get("imageOrigin", raw.get("roiOrigin", raw.get("image_origin"))),
        "imageOrigin",
    )

    row_band = raw.get("rowBand", raw.get("row_band", raw.get("band")))
    if row_band is not None:
        row_band = parse_rect(row_band, "rowBand")
        if coordinate_space == "frame":
            row_band = [
                row_band[0] - image_origin[0],
                row_band[1] - image_origin[1],
                row_band[2] - image_origin[0],
                row_band[3] - image_origin[1],
            ]

    roles_raw = raw.get("roles")
    if roles_raw is None:
        roles_raw = {role: raw.get(role) for role in ROLES if role in raw}
        if not roles_raw:
            raise InputError(f"segmentation row {index}: missing roles object")
    if not isinstance(roles_raw, dict):
        raise InputError(f"segmentation row {index}: roles must be an object")
    role_sources: list[tuple[str, Any]] = []
    if "killer" in roles_raw:
        role_sources.append(("killer", roles_raw.get("killer")))
    assister_vector = roles_raw.get("assisters")
    if isinstance(assister_vector, list):
        valid = [a for a in assister_vector if a is not None]
        for aidx, a_raw in enumerate(valid):
            key = "assister" if aidx == 0 else f"assister{aidx + 1}"
            if isinstance(a_raw, dict):
                a_copy = dict(a_raw)
                a_copy.setdefault("assisterIndex", aidx)
                a_copy.setdefault("assisterCount", len(valid))
                role_sources.append((key, a_copy))
            else:
                role_sources.append((key, a_raw))
    else:
        if "assister" in roles_raw or isinstance(roles_raw.get("assister"), list):
            if isinstance(roles_raw.get("assister"), list):
                valid = [a for a in roles_raw["assister"] if a is not None]
                for aidx, a_raw in enumerate(valid):
                    key = "assister" if aidx == 0 else f"assister{aidx + 1}"
                    role_sources.append((key, a_raw))
            else:
                role_sources.append(("assister", roles_raw.get("assister")))
    for k in sorted(
        k
        for k in roles_raw
        if k.startswith("assister")
        and k not in ("assister", "assisters")
        and k[8:].isdigit()
    ):
        if all(existing != k for existing, _ in role_sources):
            role_sources.append((k, roles_raw.get(k)))
    if "victim" in roles_raw:
        role_sources.append(("victim", roles_raw.get("victim")))
    known_role_keys = {"killer", "assister", "victim", "assisters"} | {
        k for k, _ in role_sources
    }
    ignored_role_keys = sorted(k for k in roles_raw if k not in known_role_keys)
    roles: dict[str, dict[str, Any] | None] = {}
    for role, raw_role in role_sources:
        parsed = parse_role_box(raw_role, role)
        if parsed is not None and coordinate_space == "frame":
            ox, oy = image_origin
            b = parsed["box"]
            parsed["box"] = [b[0] - ox, b[1] - oy, b[2] - ox, b[3] - oy]
            if parsed["box"][2] <= parsed["box"][0] or parsed["box"][3] <= parsed["box"][1]:
                raise InputError(f"segmentation row {index}: role {role} box empty after origin shift")
        roles[role] = parsed

    reasons = raw.get("ambiguityReasons") or []
    if not isinstance(reasons, list):
        reasons = [str(reasons)]
    warnings = raw.get("warnings") or []
    if not isinstance(warnings, list):
        warnings = [str(warnings)]
    if ignored_role_keys:
        warnings = list(warnings) + [f"ignored_role_keys:{','.join(ignored_role_keys)}"]

    return {
        "schema": INPUT_SCHEMA_ID,
        "schemaVersion": SCHEMA_VERSION,
        "sessionId": session_id,
        "frameId": frame_id,
        "rowId": row_id,
        "rowIndex": row_index,
        "timestampMs": parse_timestamp(
            raw.get("timestampMs", raw.get("capturedAtMs", raw.get("timestamp_ms")))
        ),
        "imagePath": image_path,
        "coordinateSpace": coordinate_space,
        "imageOrigin": image_origin,
        "rowBand": row_band,
        "confidence": parse_number(raw.get("confidence")),
        "ambiguous": parse_bool(raw.get("ambiguous"), False),
        "ambiguityReasons": [str(r) for r in reasons],
        "warnings": [str(w) for w in warnings],
        "roles": roles,
        "nameStripFiles": (
            copy.deepcopy(raw.get("nameStripFiles"))
            if isinstance(raw.get("nameStripFiles"), dict)
            else {}
        ),
        "unknownFlags": [str(f) for f in (raw.get("unknownFlags") or []) if str(f)],
        "sourceMetadata": (
            copy.deepcopy(raw.get("sourceMetadata"))
            if isinstance(raw.get("sourceMetadata"), dict)
            else None
        ),
    }


def load_segmentation_rows(path: Path, limit: int | None = None) -> list[dict[str, Any]]:
    if not path.is_file():
        raise InputError(f"segmentation file not found: {path}")
    rows: list[dict[str, Any]] = []
    seen_rows: set[str] = set()
    base_dir = path.parent
    for idx, line in enumerate(path.read_text(encoding="utf-8").splitlines()):
        line = line.strip()
        if not line:
            continue
        try:
            raw = json.loads(line)
        except json.JSONDecodeError as exc:
            raise InputError(f"segmentation line {idx + 1}: invalid JSON: {exc}") from exc
        row = normalize_segmentation_row(raw, idx, base_dir)
        if row["rowId"] in seen_rows:
            raise InputError(f"duplicate rowId: {row['rowId']}")
        seen_rows.add(row["rowId"])
        rows.append(row)
        if limit is not None and len(rows) >= limit:
            break
    return rows


# ---------------------------------------------------------------------------
# Recognition normalization (name strips -> PP-OCRv6 recognition canvas)
# ---------------------------------------------------------------------------


def parse_width_buckets(text: str) -> list[int]:
    try:
        buckets = sorted({int(part.strip()) for part in str(text).split(",") if part.strip()})
    except ValueError as exc:
        raise InputError(f"invalid --width-buckets: {text!r}") from exc
    if not buckets or any(b <= 0 for b in buckets):
        raise InputError("--width-buckets must contain positive integers")
    return buckets


def border_median_rgb(image: Any) -> tuple[int, int, int]:
    w, h = image.size
    px = image.load()
    vals = [[], [], []]
    for x in range(w):
        for y in (0, h - 1):
            if 0 <= x < w and 0 <= y < h:
                p = px[x, y]
                for c in range(3):
                    vals[c].append(p[c])
    for y in range(1, max(1, h - 1)):
        for x in (0, w - 1):
            if 0 <= x < w and 0 <= y < h:
                p = px[x, y]
                for c in range(3):
                    vals[c].append(p[c])
    if not vals[0]:
        return (0, 0, 0)
    out = []
    for c in range(3):
        ordered = sorted(vals[c])
        out.append(int(ordered[len(ordered) // 2]))
    return tuple(out)  # type: ignore[return-value]


def normalize_name_strip(
    crop: Any,
    *,
    height: int,
    width_buckets: list[int],
    padding_mode: str = "border-median-rgb",
) -> tuple[Any, dict[str, Any]]:
    _require_deps()
    if not isinstance(crop, Image.Image):
        crop = Image.open(crop)
    rgb = crop.convert("RGB")
    sw, sh = rgb.size
    if sw <= 0 or sh <= 0:
        raise ValueError("empty crop")
    target_w = max(1, int(round(sw * float(height) / float(sh))))
    resized = rgb.resize((target_w, height), Image.Resampling.BILINEAR)
    bucket = next((b for b in width_buckets if b >= target_w), None)
    if bucket is None:
        # Keep aspect ratio; never clip long names. Round up to a 64 px bucket.
        bucket = ((target_w + 63) // 64) * 64
    fill = border_median_rgb(resized)
    canvas = Image.new("RGB", (bucket, height), fill)
    canvas.paste(resized, (0, 0))
    digest = hashlib.sha256(
        b"killfeed-normalized-v1:" + f"{bucket}x{height}:".encode("ascii") + canvas.tobytes()
    ).hexdigest()
    meta = {
        "width": bucket,
        "height": height,
        "contentWidth": target_w,
        "contentHeight": height,
        "sourceWidth": sw,
        "sourceHeight": sh,
        "scale": round(height / float(sh), 6),
        "widthBucket": bucket,
        "paddingMode": padding_mode,
        "fillRgb": list(fill),
        "digest": digest,
    }
    return canvas, meta


def save_normalized_strip(canvas: Any, out_dir: Path, digest: str) -> str:
    path = out_dir / "normalized" / f"{digest}.png"
    path.parent.mkdir(parents=True, exist_ok=True)
    if not path.is_file():
        canvas.save(path, format="PNG")
    return str(path.relative_to(out_dir))


# ---------------------------------------------------------------------------
# OCR keys, payloads, preservation flags
# ---------------------------------------------------------------------------


def model_spec(args: argparse.Namespace) -> list[dict[str, Any]]:
    models_dir = Path(args.models_dir)
    names = [
        f"PP-OCRv6_{args.tier}_det.mnn",
        f"PP-OCRv6_{args.tier}_rec.mnn",
        f"ppocr_keys_v6_{args.tier}.txt",
    ]
    out = []
    for name in names:
        path = models_dir / name
        out.append(
            {
                "name": name,
                "exists": path.is_file(),
                "sizeBytes": path.stat().st_size if path.is_file() else None,
            }
        )
    return out


def make_ocr_key(args: argparse.Namespace) -> tuple[str, dict[str, Any]]:
    buckets = parse_width_buckets(args.width_buckets)
    payload = {
        "schemaVersion": 1,
        "tier": args.tier,
        "backend": args.backend,
        "mode": "engine",
        "minConf": args.min_conf,
        "preset": args.preset,
        "normalization": {
            "height": args.ocr_height,
            "stripPad": args.strip_pad,
            "widthBuckets": buckets,
            "paddingMode": "border-median-rgb",
            "paddingAlgorithmVersion": 1,
        },
        "models": model_spec(args),
    }
    digest = sha256_text(json.dumps(payload, sort_keys=True, separators=(",", ":")))
    key = f"{safe_token(args.tier)}-{safe_token(args.backend)}-{digest[:16]}"
    return key, payload


def text_preservation_flags(text: str | None) -> list[str]:
    if not isinstance(text, str) or not text:
        return []
    flags: list[str] = []
    if "\ufffd" in text:
        flags.append("cid_or_replacement_char")
    if any(ch.isspace() for ch in text):
        pass
    has_cyrillic = any(0x0400 <= ord(ch) <= 0x052F for ch in text)
    has_greek = any(0x0370 <= ord(ch) <= 0x03FF for ch in text)
    has_cjk = any(
        0x3040 <= ord(ch) <= 0x30FF or 0x3400 <= ord(ch) <= 0x9FFF or 0xAC00 <= ord(ch) <= 0xD7AF
        for ch in text
    )
    has_latin = any(("A" <= ch <= "Z") or ("a" <= ch <= "z") for ch in text)
    if has_cyrillic:
        flags.append("cyrillic")
    if has_greek:
        flags.append("greek")
    if has_cjk:
        flags.append("cjk_or_kana_hangul")
    if any(ord(ch) > 127 for ch in text):
        flags.append("non_ascii_unicode")
    if any(ord(ch) > 0xFFFF for ch in text):
        flags.append("astral_or_emoji")
    if (has_cyrillic or has_greek) and has_latin:
        flags.append("mixed_script")
    if any(ch.isdigit() and ch in "013456789" for ch in text) and any(
        ch.isalpha() for ch in text
    ):
        flags.append("l33t_digits")
    if any(ch in "[](){}\u3010\u3011" for ch in text):
        flags.append("clan_tag_brackets")
    # Common lookalike/ambiguous characters (capital I vs lowercase l, 0/O).
    if any(pair in text for pair in ("Il", "lI", "0O", "O0", "rn", "vv")):
        flags.append("visual_confusable_sequence")
    return flags


def _result_sort_reading_order(results: list[dict[str, Any]]) -> list[dict[str, Any]]:
    indexed = list(enumerate(results))
    if results and all(
        isinstance(r.get("bbox"), dict) and "x" in r["bbox"] and "y" in r["bbox"]
        for r in results
    ):
        indexed.sort(
            key=lambda pair: (
                int(round((parse_number(pair[1]["bbox"].get("y")) or 0) / 8.0)),
                parse_number(pair[1]["bbox"].get("x")) or 0.0,
                pair[0],
            )
        )
    return [r for _, r in indexed]


def build_ocr_payload(
    results: list[dict[str, Any]] | None,
    *,
    error: str | None = None,
    raw_meta: dict[str, Any] | None = None,
    ocr_key: str,
    args: argparse.Namespace,
) -> dict[str, Any]:
    clean_results: list[dict[str, Any]] = []
    for res in results or []:
        if not isinstance(res, dict):
            continue
        text = res.get("text")
        if not isinstance(text, str):
            text = "" if text is None else str(text)
        item = {
            "text": text,
            "confidence": parse_number(res.get("confidence")),
        }
        if "bbox" in res:
            item["bbox"] = res.get("bbox")
        clean_results.append(item)

    ordered = _result_sort_reading_order(clean_results)
    if len(ordered) == 1:
        raw_text: str | None = ordered[0]["text"]
    else:
        parts = [r["text"] for r in ordered if isinstance(r.get("text"), str) and r["text"] != ""]
        raw_text = " ".join(parts) if parts else None

    confidences = [r["confidence"] for r in clean_results if r.get("confidence") is not None]
    confidence = max(confidences) if confidences else None
    top_candidates = sorted(
        clean_results,
        key=lambda r: (-(r.get("confidence") if r.get("confidence") is not None else -1.0), r.get("text", "")),
    )

    warnings: list[str] = []
    if error:
        warnings.append(f"ocr_error:{error}")
    if not clean_results:
        warnings.append("no_ocr_results")
    if raw_text is not None and not raw_text.strip():
        warnings.append("empty_raw_text")
    if confidence is not None and confidence < args.low_conf_threshold:
        warnings.append("low_confidence")
    distinct_texts: list[str] = []
    for r in clean_results:
        t = r.get("text", "")
        if t and t not in distinct_texts:
            distinct_texts.append(t)
    if len(distinct_texts) > 1:
        warnings.append("multiple_candidate_texts")
        ranked = sorted(
            [r for r in clean_results if r.get("text")],
            key=lambda r: -(r.get("confidence") if r.get("confidence") is not None else -1.0),
        )
        if len(ranked) >= 2:
            c1 = ranked[0].get("confidence") or 0.0
            c2 = ranked[1].get("confidence") or 0.0
            if ranked[0].get("text") != ranked[1].get("text") and abs(c1 - c2) < args.candidate_margin:
                warnings.append("close_candidate_confidences")

    flags: list[str] = []
    for text in [raw_text] + [r.get("text") for r in clean_results]:
        for flag in text_preservation_flags(text):
            if flag not in flags:
                flags.append(flag)

    return {
        "ocrKey": ocr_key,
        "tier": args.tier,
        "backend": args.backend,
        "model": f"PP-OCRv6_{args.tier}_rec",
        "rawText": raw_text,
        "confidence": round(confidence, 6) if confidence is not None else None,
        "results": clean_results,
        "topCandidates": top_candidates,
        "textFlags": flags,
        "warnings": warnings,
        "error": error,
        "rawMeta": raw_meta or {},
    }


# ---------------------------------------------------------------------------
# Name-image cache persistence (compatible with name_cluster.py descriptors)
# ---------------------------------------------------------------------------


def descriptor_from_cache(data: Any) -> Any:
    _require_deps()
    if not isinstance(data, dict):
        raise ValueError("missing representativeDescriptor")
    if data.get("extractor") not in (None, nc.EXTRACTOR_ID):
        raise ValueError(f"incompatible extractor {data.get('extractor')!r}")
    patch_b64 = data.get("patchB64")
    if not isinstance(patch_b64, str):
        raise ValueError("missing patchB64")
    raw = base64.b64decode(patch_b64)
    if len(raw) != nc.CANVAS_W * nc.CANVAS_H:
        raise ValueError("unexpected patch length")
    patch = [b / 255.0 for b in raw]
    meta = data.get("meta") or {}
    desc = nc.NameDescriptor(patch, meta, data.get("sourceDigest"))
    return desc


def load_name_cache(path: Path) -> dict[str, Any]:
    if not path.is_file():
        return {"schema": NAME_CACHE_SCHEMA, "schemaVersion": 1, "sessions": {}}
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except Exception as exc:  # noqa: BLE001
        raise InputError(f"invalid name cache {path}: {exc}") from exc
    if not isinstance(data, dict):
        raise InputError(f"invalid name cache {path}: expected object")
    if data.get("schema") not in (None, NAME_CACHE_SCHEMA):
        raise InputError(f"invalid name cache schema in {path}: {data.get('schema')!r}")
    if data.get("schemaVersion") not in (None, SCHEMA_VERSION):
        raise InputError(f"invalid name cache schemaVersion in {path}")
    cfg = data.get("config") or {}
    if cfg.get("extractor") not in (None, nc.EXTRACTOR_ID):
        raise InputError(
            f"name cache extractor mismatch in {path}: {cfg.get('extractor')!r}"
        )
    if not isinstance(data.get("sessions"), dict):
        data["sessions"] = {}
    return data


def raw_cache_path(out_dir: Path, ocr_key: str, digest: str) -> Path:
    return out_dir / "raw" / ocr_key / f"{digest}.json"


def write_raw_cache(
    out_dir: Path,
    ocr_key: str,
    secret: dict[str, Any],
    *,
    args: argparse.Namespace,
    payload: dict[str, Any],
    backend_raw: Any = None,
    backend_raw_path: str | None = None,
) -> str:
    path = raw_cache_path(out_dir, ocr_key, secret["normalizedDigest"])
    wrapper = {
        "schema": RAW_CACHE_SCHEMA,
        "schemaVersion": SCHEMA_VERSION,
        "tool": TOOL_NAME,
        "ocrKey": ocr_key,
        "tier": args.tier,
        "backend": args.backend,
        "normalizedDigest": secret["normalizedDigest"],
        "normalized": secret.get("normalized"),
        "payload": payload,
        "backendRawPath": backend_raw_path,
        "backendRaw": backend_raw,
    }
    write_json(path, wrapper)
    return str(path.relative_to(out_dir))


def load_raw_cache(
    path: Path,
    ocr_key: str,
    digest: str,
) -> dict[str, Any] | None:
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except Exception:  # noqa: BLE001
        return None
    if not isinstance(data, dict):
        return None
    if data.get("schema") == RAW_CACHE_SCHEMA:
        if data.get("ocrKey") != ocr_key or data.get("normalizedDigest") != digest:
            return None
        payload = data.get("payload")
        if not isinstance(payload, dict):
            return None
        return copy.deepcopy(payload)
    # Tolerate a bare probe JSON placed in the cache directory.
    if isinstance(data.get("results"), list):
        return None
    return None


# ---------------------------------------------------------------------------
# OCR backends
# ---------------------------------------------------------------------------


def assert_not_quarantined(*paths: Path) -> None:
    for path in paths:
        if "ocr-rs-unvetted" in str(path):
            raise InputError(
                "refusing quarantined local OCR artifacts (ocr-rs-unvetted); "
                "use the vetted probe/models or cached/mocked OCR"
            )


def build_probe_command(
    *,
    probe: Path,
    det: Path,
    rec: Path,
    charset: Path,
    image: Path,
    raw_out: Path,
    threads: int,
    min_conf: float,
    preset: str,
) -> list[str]:
    return [
        str(probe),
        str(det),
        str(rec),
        str(charset),
        str(image),
        "--mode",
        "engine",
        "--threads",
        str(int(threads)),
        "--min-conf",
        str(min_conf),
        "--preset",
        preset,
        "--warmup",
        "0",
        "--runs",
        "1",
        "--json-out",
        str(raw_out),
    ]


def extract_probe_meta(raw: Any) -> dict[str, Any]:
    if not isinstance(raw, dict):
        return {}
    keys = (
        "impl",
        "version",
        "mnn_version",
        "mode",
        "preset",
        "threads_requested",
        "min_conf",
        "total_elapsed_ms",
        "load_ms",
        "cold_run_ms",
        "image_width",
        "image_height",
        "input_width",
        "input_height",
    )
    return {k: raw.get(k) for k in keys if k in raw}


class MockOcrBackend:
    backend_id = "mock"

    def __init__(self, path: Path, args: argparse.Namespace):
        if not path.is_file():
            raise InputError(f"mock OCR file not found: {path}")
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
        except Exception as exc:  # noqa: BLE001
            raise InputError(f"invalid mock OCR JSON {path}: {exc}") from exc
        if not isinstance(data, dict) or not isinstance(data.get("responses"), dict):
            raise InputError(
                f"mock OCR JSON must be an object with schema {MOCK_SCHEMA} and responses"
            )
        if data.get("schema") not in (None, MOCK_SCHEMA):
            raise InputError(f"unsupported mock OCR schema: {data.get('schema')!r}")
        self.responses: dict[str, Any] = data["responses"]
        self.args = args
        self.stats = {"batches": 0, "items": 0}

    def recognize_batch(self, items: list[dict[str, Any]]) -> dict[str, dict[str, Any]]:
        self.stats["batches"] += 1
        out: dict[str, dict[str, Any]] = {}
        for item in items:
            self.stats["items"] += 1
            digest = item["normalizedDigest"]
            resp = self.responses.get(digest)
            if resp is None:
                out[item["taskId"]] = {
                    "results": [],
                    "error": "mock_response_missing",
                    "rawMeta": {"backend": "mock"},
                    "backendRaw": None,
                }
                continue
            if not isinstance(resp, dict):
                out[item["taskId"]] = {
                    "results": [],
                    "error": "mock_response_not_object",
                    "rawMeta": {"backend": "mock"},
                    "backendRaw": None,
                }
                continue
            if resp.get("error"):
                out[item["taskId"]] = {
                    "results": [],
                    "error": str(resp["error"]),
                    "rawMeta": {"backend": "mock"},
                    "backendRaw": resp,
                }
                continue
            if isinstance(resp.get("results"), list):
                results = copy.deepcopy(resp["results"])
            elif isinstance(resp.get("text"), str):
                results = [
                    {
                        "text": resp["text"],
                        "confidence": resp.get("confidence", 1.0),
                    }
                ]
            else:
                results = []
            out[item["taskId"]] = {
                "results": results,
                "error": None,
                "rawMeta": {"backend": "mock"},
                "backendRaw": resp,
            }
        return out


class ProbeOcrBackend:
    backend_id = "ocr-probe"

    def __init__(self, args: argparse.Namespace, ocr_key: str, out_dir: Path):
        self.args = args
        self.ocr_key = ocr_key
        self.out_dir = out_dir
        self.probe = Path(args.probe)
        self.models_dir = Path(args.models_dir)
        assert_not_quarantined(self.probe, self.models_dir)
        self.det = self.models_dir / f"PP-OCRv6_{args.tier}_det.mnn"
        self.rec = self.models_dir / f"PP-OCRv6_{args.tier}_rec.mnn"
        self.charset = self.models_dir / f"ppocr_keys_v6_{args.tier}.txt"
        missing = [
            str(p)
            for p in (self.probe, self.det, self.rec, self.charset)
            if not p.is_file()
        ]
        if missing:
            raise InputError(
                "missing probe/models: "
                + ", ".join(missing)
                + " (use --reuse-ocr with cached raw JSON, --mock-ocr, or point "
                "--probe/--models-dir at the vetted laptop probe/models)"
            )
        self.stats = {"batches": 0, "invocations": 0, "errors": 0}

    def recognize_batch(self, items: list[dict[str, Any]]) -> dict[str, dict[str, Any]]:
        self.stats["batches"] += 1
        out: dict[str, dict[str, Any]] = {}
        for item in items:
            digest = item["normalizedDigest"]
            image_path = Path(item["normalizedPath"])
            raw_probe_path = self.out_dir / "raw" / self.ocr_key / f"{digest}.probe.json"
            raw_probe_path.parent.mkdir(parents=True, exist_ok=True)
            cmd = build_probe_command(
                probe=self.probe,
                det=self.det,
                rec=self.rec,
                charset=self.charset,
                image=image_path,
                raw_out=raw_probe_path,
                threads=self.args.threads,
                min_conf=self.args.min_conf,
                preset=self.args.preset,
            )
            self.stats["invocations"] += 1
            start = time.perf_counter()
            try:
                proc = subprocess.run(
                    cmd,
                    text=True,
                    capture_output=True,
                    timeout=self.args.timeout,
                )
            except subprocess.TimeoutExpired:
                self.stats["errors"] += 1
                out[item["taskId"]] = {
                    "results": [],
                    "error": f"probe_timeout_{self.args.timeout}s",
                    "rawMeta": {"backend": "ocr-probe"},
                    "backendRaw": None,
                }
                continue
            except OSError as exc:
                self.stats["errors"] += 1
                out[item["taskId"]] = {
                    "results": [],
                    "error": f"probe_exec_failed:{exc}",
                    "rawMeta": {"backend": "ocr-probe"},
                    "backendRaw": None,
                }
                continue
            _ = time.perf_counter() - start
            if proc.returncode != 0:
                self.stats["errors"] += 1
                detail = (proc.stderr or proc.stdout or "").strip().splitlines()
                msg = detail[-1][:200] if detail else ""
                out[item["taskId"]] = {
                    "results": [],
                    "error": f"probe_exit_{proc.returncode}:{msg}",
                    "rawMeta": {"backend": "ocr-probe"},
                    "backendRaw": None,
                }
                continue
            if not raw_probe_path.is_file():
                self.stats["errors"] += 1
                out[item["taskId"]] = {
                    "results": [],
                    "error": "probe_no_json_output",
                    "rawMeta": {"backend": "ocr-probe"},
                    "backendRaw": None,
                }
                continue
            try:
                raw = json.loads(raw_probe_path.read_text(encoding="utf-8"))
            except Exception as exc:  # noqa: BLE001
                self.stats["errors"] += 1
                out[item["taskId"]] = {
                    "results": [],
                    "error": f"probe_invalid_json:{exc}",
                    "rawMeta": {"backend": "ocr-probe"},
                    "backendRaw": None,
                }
                continue
            out[item["taskId"]] = {
                "results": raw.get("results") or raw.get("tokens") or [],
                "error": None,
                "rawMeta": extract_probe_meta(raw),
                "backendRaw": None,
                "backendRawPath": str(raw_probe_path.relative_to(self.out_dir)),
            }
        return out


# ---------------------------------------------------------------------------
# Roster and resolution (separate from raw OCR; never rewrites raw text)
# ---------------------------------------------------------------------------


def load_roster(path: Path | None) -> list[dict[str, Any]]:
    if path is None:
        return []
    if not path.is_file():
        raise InputError(f"roster file not found: {path}")
    try:
        data = read_json_any(path)
    except Exception as exc:  # noqa: BLE001
        raise InputError(f"invalid roster {path}: {exc}") from exc
    if isinstance(data, dict):
        raw_players = data.get("players")
        if raw_players is None:
            raw_players = data.get("roster")
        if raw_players is None:
            raw_players = data.get("entries")
    else:
        raw_players = data
    if not isinstance(raw_players, list):
        raise InputError(f"roster {path}: expected players list")
    players: list[dict[str, Any]] = []
    for idx, entry in enumerate(raw_players):
        if isinstance(entry, str):
            name = entry
            raw = {}
        elif isinstance(entry, dict):
            raw = entry
            name = (
                raw.get("canonicalName")
                or raw.get("name")
                or raw.get("displayName")
                or raw.get("playerName")
            )
        else:
            continue
        if not isinstance(name, str) or not name:
            continue
        player_id = raw.get("playerId") or raw.get("id") or raw.get("steamId") or raw.get("steamid")
        if player_id is None:
            player_id = f"player-{idx + 1}"
        aliases_raw = raw.get("aliases") or []
        if isinstance(aliases_raw, str):
            aliases_raw = [aliases_raw]
        aliases: list[str] = []
        for alias in [name] + list(aliases_raw):
            if isinstance(alias, str) and alias and alias not in aliases:
                aliases.append(alias)
        players.append({"id": str(player_id), "name": name, "aliases": aliases})
    return players


def load_ground_truth(path: Path | None) -> dict[str, Any]:
    if path is None:
        return {"provided": False, "byStrip": {}, "byRowRole": {}}
    if not path.is_file():
        raise InputError(f"ground-truth file not found: {path}")
    try:
        data = read_json_any(path)
    except Exception as exc:  # noqa: BLE001
        raise InputError(f"invalid ground truth {path}: {exc}") from exc
    if isinstance(data, dict):
        entries = data.get("entries")
        if entries is None:
            entries = data.get("items")
        if entries is None:
            entries = data.get("rows")
        if entries is None and any(k in data for k in ("rowId", "stripId")):
            entries = [data]
    else:
        entries = data
    if not isinstance(entries, list):
        raise InputError(f"ground truth {path}: expected entries list")
    by_strip: dict[str, str] = {}
    by_row_role: dict[tuple[str, str], str] = {}
    for entry in entries:
        if not isinstance(entry, dict):
            continue
        expected = entry.get("expected", entry.get("name", entry.get("text")))
        if isinstance(expected, dict):
            row_id = entry.get("rowId") or entry.get("row_id")
            if row_id is not None:
                for role, value in expected.items():
                    if isinstance(value, str):
                        by_row_role[(str(row_id), str(role))] = value
            continue
        if not isinstance(expected, str):
            continue
        strip_id = entry.get("stripId") or entry.get("strip_id")
        if strip_id is not None:
            by_strip[str(strip_id)] = expected
        row_id = entry.get("rowId") or entry.get("row_id")
        role = entry.get("role", "*")
        if row_id is not None:
            by_row_role[(str(row_id), str(role))] = expected
    return {
        "provided": True,
        "byStrip": by_strip,
        "byRowRole": by_row_role,
        "entryCount": len(by_strip) + len(by_row_role),
    }


def ground_truth_expected(gt: dict[str, Any], strip: dict[str, Any]) -> str | None:
    if strip["stripId"] in gt["byStrip"]:
        return gt["byStrip"][strip["stripId"]]
    row_id = strip["rowId"]
    role = strip["role"]
    if (row_id, role) in gt["byRowRole"]:
        return gt["byRowRole"][(row_id, role)]
    if (row_id, "*") in gt["byRowRole"]:
        return gt["byRowRole"][(row_id, "*")]
    return None


def normalize_match_text(text: str) -> str:
    return unicodedata.normalize("NFC", text).casefold().strip()


def levenshtein(a: str, b: str) -> int:
    if a == b:
        return 0
    if not a:
        return len(b)
    if not b:
        return len(a)
    if len(a) > len(b):
        a, b = b, a
    prev = list(range(len(a) + 1))
    for i, cb in enumerate(b, start=1):
        cur = [i]
        for j, ca in enumerate(a, start=1):
            cost = 0 if ca == cb else 1
            cur.append(min(cur[j - 1] + 1, prev[j] + 1, prev[j - 1] + cost))
        prev = cur
    return prev[-1]


def candidate_texts_from_raw(raw_record: dict[str, Any]) -> list[dict[str, Any]]:
    out: list[dict[str, Any]] = []
    seen: set[str] = set()
    for res in raw_record.get("results") or []:
        text = res.get("text")
        if isinstance(text, str) and text.strip() and text not in seen:
            seen.add(text)
            out.append({"text": text, "confidence": res.get("confidence")})
    raw_text = raw_record.get("rawText")
    if isinstance(raw_text, str) and raw_text.strip() and raw_text not in seen:
        out.append({"text": raw_text, "confidence": raw_record.get("confidence")})
    # Preserve topCandidates that may not appear in results order.
    for cand in raw_record.get("topCandidates") or []:
        text = cand.get("text")
        if isinstance(text, str) and text.strip() and text not in seen:
            seen.add(text)
            out.append({"text": text, "confidence": cand.get("confidence")})
    return out


def resolve_identity(
    raw_record: dict[str, Any],
    roster: list[dict[str, Any]],
    *,
    fuzzy_threshold: float,
    ambiguity_margin: float,
) -> dict[str, Any]:
    raw_text = raw_record.get("rawText")
    base = {
        "rawText": raw_text,
        "rawTextUnchanged": True,
        "canonicalPlayerId": None,
        "canonicalName": None,
        "matchedAlias": None,
        "matchConfidence": None,
        "matchNormalization": "NFC+casefold+levenshtein",
        "candidatePlayers": [],
        "candidateTexts": [],
        "rosterMatched": False,
        "warnings": [],
    }
    status = raw_record.get("ocrStatus")
    if status == "skipped_low_quality":
        return {**base, "status": "unresolved", "reason": "low_quality_strip_skipped"}
    if status == "skipped_ambiguous":
        return {**base, "status": "unresolved", "reason": "name_image_cache_ambiguous"}
    if status == "error":
        return {**base, "status": "unresolved", "reason": "ocr_error"}
    if status == "no_ocr":
        return {**base, "status": "unresolved", "reason": "no_ocr_result"}
    if status == "empty_text" or not isinstance(raw_text, str) or not raw_text.strip():
        return {**base, "status": "unresolved", "reason": "empty_ocr_text"}
    if not roster:
        return {**base, "status": "unresolved", "reason": "no_roster_provided"}

    candidates = candidate_texts_from_raw(raw_record)
    text_results: list[dict[str, Any]] = []
    all_player_matches: list[dict[str, Any]] = []
    for cand in candidates:
        text = cand["text"]
        norm = normalize_match_text(text)
        matches_by_player: list[dict[str, Any]] = []
        for player in roster:
            best = None
            for alias in player["aliases"]:
                alias_norm = normalize_match_text(alias)
                if not alias_norm:
                    continue
                dist = levenshtein(norm, alias_norm)
                max_len = max(len(norm), len(alias_norm), 1)
                score = 1.0 if dist == 0 else max(0.0, 1.0 - dist / max_len)
                if best is None or score > best["score"]:
                    best = {
                        "playerId": player["id"],
                        "canonicalName": player["name"],
                        "alias": alias,
                        "score": round(score, 6),
                        "distance": dist,
                        "text": text,
                    }
            if best is not None and best["score"] >= fuzzy_threshold:
                matches_by_player.append(best)
        matches_by_player.sort(key=lambda m: (-m["score"], m["playerId"]))
        all_player_matches.extend(matches_by_player[:5])
        if not matches_by_player:
            text_results.append({"text": text, "status": "no_match", "matches": []})
            continue
        top = matches_by_player[0]
        second = matches_by_player[1] if len(matches_by_player) > 1 else None
        if second is not None and (top["score"] - second["score"]) < ambiguity_margin:
            text_results.append(
                {
                    "text": text,
                    "status": "ambiguous",
                    "matches": matches_by_player[:3],
                }
            )
        else:
            text_results.append(
                {"text": text, "status": "resolved", "matches": [top]}
            )

    resolved_players: dict[str, dict[str, Any]] = {}
    ambiguous = False
    ambiguous_reasons: list[str] = []
    for tr in text_results:
        if tr["status"] == "ambiguous":
            ambiguous = True
            ambiguous_reasons.append("ambig_roster_candidates")
            for m in tr["matches"]:
                prev = resolved_players.get(m["playerId"])
                if prev is None or m["score"] > prev["score"]:
                    resolved_players[m["playerId"]] = m
        elif tr["status"] == "resolved":
            m = tr["matches"][0]
            prev = resolved_players.get(m["playerId"])
            if prev is None or m["score"] > prev["score"]:
                resolved_players[m["playerId"]] = m

    # Deduplicate candidatePlayers keeping best score per player and text.
    dedup: dict[tuple[str, str, int], dict[str, Any]] = {}
    for m in all_player_matches:
        key = (m["playerId"], m["text"], m["distance"])
        prev = dedup.get(key)
        if prev is None or m["score"] > prev["score"]:
            dedup[key] = m
    candidate_players = sorted(
        dedup.values(), key=lambda m: (-m["score"], m["playerId"], m["text"])
    )[:8]
    candidate_texts = [
        {"text": c["text"], "confidence": c.get("confidence"), "status": tr["status"]}
        for c, tr in zip(candidates, text_results)
    ]

    if len(resolved_players) > 1:
        ambiguous = True
        ambiguous_reasons.append("conflicting_candidate_texts")
    if ambiguous:
        return {
            **base,
            "status": "ambiguous",
            "reason": "+".join(dict.fromkeys(ambiguous_reasons)) or "ambiguous",
            "candidatePlayers": candidate_players,
            "candidateTexts": candidate_texts,
            "warnings": ["resolution_ambiguous"],
        }
    if not resolved_players:
        near = [m for m in candidate_players if m["score"] >= 0.5]
        return {
            **base,
            "status": "unresolved",
            "reason": "no_roster_match",
            "candidatePlayers": near,
            "candidateTexts": candidate_texts,
            "warnings": ["no_roster_match"],
        }
    best = max(resolved_players.values(), key=lambda m: m["score"])
    return {
        **base,
        "status": "resolved",
        "reason": "roster_match",
        "canonicalPlayerId": best["playerId"],
        "canonicalName": best["canonicalName"],
        "matchedAlias": best["alias"],
        "matchConfidence": best["score"],
        "candidatePlayers": candidate_players,
        "candidateTexts": candidate_texts,
        "rosterMatched": True,
        "warnings": [],
    }


# ---------------------------------------------------------------------------
# Evaluation pipeline
# ---------------------------------------------------------------------------


def ensure_pillow() -> None:
    if _PIL_IMPORT_ERROR is not None or Image is None:
        raise InputError(f"Pillow is required for image operations: {_PIL_IMPORT_ERROR}")


def create_backend(args: argparse.Namespace, ocr_key: str, out_dir: Path) -> Any:
    if args.mock_ocr:
        return MockOcrBackend(Path(args.mock_ocr), args)
    return ProbeOcrBackend(args, ocr_key, out_dir)


def evaluate(args: argparse.Namespace) -> dict[str, Any]:
    ensure_pillow()
    _require_deps()
    if not args.segmentation:
        raise InputError("--segmentation is required (or use --self-test)")
    seg_path = Path(args.segmentation)
    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    buckets = parse_width_buckets(args.width_buckets)
    ocr_key, ocr_key_payload = make_ocr_key(args)

    seg_sha = sha256_file(seg_path)
    rows = load_segmentation_rows(seg_path, limit=args.limit)
    roster = load_roster(Path(args.roster) if args.roster else None)
    gt = load_ground_truth(Path(args.ground_truth) if args.ground_truth else None)

    name_cache_path = Path(args.name_cache) if args.name_cache else (out_dir / "name-cache.json")
    prior_cache = load_name_cache(name_cache_path) if args.reuse_ocr else load_name_cache(
        name_cache_path
    ) if name_cache_path.is_file() else {"sessions": {}}
    prior_sessions = prior_cache.get("sessions") or {}

    session_order: list[str] = []
    rows_by_session: dict[str, list[dict[str, Any]]] = collections.OrderedDict()
    for row in rows:
        sid = row["sessionId"]
        if sid not in rows_by_session:
            rows_by_session[sid] = []
            session_order.append(sid)
        rows_by_session[sid].append(row)

    session_states: dict[str, dict[str, Any]] = {}
    for sid in session_order:
        clusterer = nc.NameClusterer(
            sid,
            match_threshold=args.match_threshold,
            new_threshold=args.new_threshold,
            ambiguity_margin=args.ambiguity_margin,
            shift_radius=args.shift_radius,
        )
        state = {
            "sessionId": sid,
            "clusterer": clusterer,
            "meta": {},
            "old_cid_map": {},
        }
        state["prior_decisions"] = {}
        state["prior_strip_payload"] = {}
        if args.reuse_ocr:
            prior_session = prior_sessions.get(sid) or {}
            decs = prior_session.get("stripDecisions")
            if isinstance(decs, dict):
                state["prior_decisions"] = {
                    str(k): copy.deepcopy(v)
                    for k, v in decs.items()
                    if isinstance(v, dict)
                }
            for pentry in prior_session.get("clusters") or []:
                if not isinstance(pentry, dict):
                    continue
                try:
                    desc = descriptor_from_cache(pentry.get("representativeDescriptor"))
                except Exception:  # noqa: BLE001
                    continue
                raw = pentry.get("representativeRaw") or {}
                cluster = clusterer.seed_cluster(
                    desc,
                    item_id=f"cache:{pentry.get('clusterId')}",
                    raw=raw,
                )
                centroid_b64 = pentry.get("centroidPatchB64")
                if isinstance(centroid_b64, str):
                    try:
                        centroid_raw = base64.b64decode(centroid_b64)
                        if len(centroid_raw) == nc.CANVAS_W * nc.CANVAS_H:
                            cluster.centroid = [b / 255.0 for b in centroid_raw]
                    except Exception:  # noqa: BLE001
                        pass
                ocr_by_key = pentry.get("ocrByKey") or {}
                payload = ocr_by_key.get(ocr_key)
                if payload is None and pentry.get("ocrKey") == ocr_key and pentry.get("ocrRaw"):
                    payload = pentry["ocrRaw"]
                cm = {
                    "sessionId": sid,
                    "clusterId": cluster.cluster_id,
                    "oldClusterId": pentry.get("clusterId"),
                    "prior": pentry,
                    "representativeStripId": None,
                    "priorRepresentativeItemId": pentry.get("representativeItemId"),
                    "representativeRaw": raw,
                    "rolesSeen": list(pentry.get("rolesSeen") or []),
                    "memberStripIds": [],
                    "ocrPayload": copy.deepcopy(payload) if isinstance(payload, dict) else None,
                    "ocrSource": "prior_name_cache" if isinstance(payload, dict) else None,
                    "ocrTaskStripId": None,
                    "firstSeenTimestampMs": pentry.get("firstSeenTimestampMs"),
                    "priorSize": pentry.get("size") if isinstance(pentry.get("size"), int) else 1,
                }
                prior_payload = ocr_by_key.get(ocr_key)
                if prior_payload is None and pentry.get("ocrKey") == ocr_key and isinstance(pentry.get("ocrRaw"), dict):
                    prior_payload = pentry["ocrRaw"]
                if isinstance(prior_payload, dict):
                    for member_id in pentry.get("memberStripIds") or []:
                        if isinstance(member_id, str) and member_id not in state["prior_strip_payload"]:
                            state["prior_strip_payload"][member_id] = prior_payload
                    rep_item_id = pentry.get("representativeItemId")
                    if isinstance(rep_item_id, str) and rep_item_id not in state["prior_strip_payload"]:
                        state["prior_strip_payload"][rep_item_id] = prior_payload
                state["meta"][cluster.cluster_id] = cm
                state["old_cid_map"][cluster.cluster_id] = pentry.get("clusterId")
        session_states[sid] = state

    all_strips: list[dict[str, Any]] = []
    internal_by_id: dict[str, dict[str, Any]] = {}
    strip_by_id: dict[str, dict[str, Any]] = {}
    counters: collections.Counter = collections.Counter()
    warning_counts: collections.Counter = collections.Counter()
    flags_counts: collections.Counter = collections.Counter()
    tasks: list[dict[str, Any]] = []
    rows_with_assister = 0
    opened_images: dict[str, tuple[int, int]] = {}

    def add_warning(strip: dict[str, Any], warning: str) -> None:
        if warning and warning not in strip.setdefault("warnings", []):
            strip["warnings"].append(warning)

    for sid in session_order:
        state = session_states[sid]
        for row in rows_by_session[sid]:
            if any(
                row["roles"].get(k) is not None
                for k in row["roles"]
                if k == "assister" or (k.startswith("assister") and k[8:].isdigit())
            ):
                rows_with_assister += 1
            try:
                with Image.open(row["imagePath"]) as im:
                    image_rgb = im.convert("RGB")
            except Exception as exc:  # noqa: BLE001
                raise InputError(f"failed to open image {row['imagePath']}: {exc}") from exc
            img_w, img_h = image_rgb.size
            opened_images[str(row["imagePath"])] = (img_w, img_h)
            for role in ordered_role_keys(row["roles"]):
                role_box = row["roles"].get(role)
                if role_box is None:
                    continue
                strip_id = f"{row['rowId']}:{role}"
                if strip_id in strip_by_id:
                    raise InputError(f"duplicate strip id: {strip_id}")
                original_box = list(role_box["box"])
                pad = int(args.strip_pad)
                crop_box = [
                    max(0, original_box[0] - pad),
                    max(0, original_box[1] - pad),
                    min(img_w, original_box[2] + pad),
                    min(img_h, original_box[3] + pad),
                ]
                strip: dict[str, Any] = {
                    "schema": STRIP_SCHEMA_ID,
                    "schemaVersion": SCHEMA_VERSION,
                    "stripId": strip_id,
                    "sessionId": sid,
                    "frameId": row["frameId"],
                    "rowId": row["rowId"],
                    "rowIndex": row["rowIndex"],
                    "rowBand": row["rowBand"],
                    "role": role,
                    "roleBox": original_box,
                    "roleBoxClipped": (
                        max(0, original_box[0]) != original_box[0]
                        or max(0, original_box[1]) != original_box[1]
                        or min(img_w, original_box[2]) != original_box[2]
                        or min(img_h, original_box[3]) != original_box[3]
                    ),
                    "cropBox": crop_box,
                    "sourceImage": repo_relative(row["imagePath"]),
                    "sourceWidth": img_w,
                    "sourceHeight": img_h,
                    "imageOrigin": row["imageOrigin"],
                    "coordinateSpace": row["coordinateSpace"],
                    "timestampMs": row["timestampMs"],
                    "roleConfidence": role_box["confidence"],
                    "roleAmbiguous": role_box["ambiguous"],
                    "roleAmbiguityReasons": role_box["ambiguityReasons"],
                    "roleGroup": "assister" if role.startswith("assister") else role,
                    "assisterIndex": role_box.get("assisterIndex"),
                    "assisterCount": role_box.get("assisterCount"),
                    "nameStripFile": role_box.get("nameStripFile"),
                    "rowConfidence": row["confidence"],
                    "rowAmbiguous": row["ambiguous"],
                    "rowAmbiguityReasons": row["ambiguityReasons"],
                    "unknownFlags": list(row.get("unknownFlags") or []),
                    "sourceMetadata": copy.deepcopy(row.get("sourceMetadata")),
                    "warnings": list(row.get("warnings") or []),
                    "lowQualitySkip": False,
                    "lowQualityReasons": [],
                    "nameCacheStatus": None,
                    "clusterId": None,
                    "clusterReason": None,
                    "topScore": None,
                    "secondScore": None,
                    "ambiguityMargin": None,
                    "topClusterCandidates": [],
                    "descriptor": None,
                    "normalized": None,
                    "ocrDisposition": None,
                    "ocrSource": None,
                    "ocrError": None,
                    "ocrRawRef": strip_id,
                }
                all_strips.append(strip)
                strip_by_id[strip_id] = strip
                internal_by_id[strip_id] = {"state": state, "descriptor": None}

                low_quality_reasons: list[str] = []
                if crop_box[2] <= crop_box[0] or crop_box[3] <= crop_box[1]:
                    low_quality_reasons.append("empty_crop_box")
                    crop_rgb = None
                else:
                    crop_rgb = image_rgb.crop(tuple(crop_box))
                    if crop_rgb.width < 2 or crop_rgb.height < 2:
                        low_quality_reasons.append("crop_too_small")
                    normalized_canvas = None
                    try:
                        normalized_canvas, norm_meta = normalize_name_strip(
                            crop_rgb,
                            height=args.ocr_height,
                            width_buckets=buckets,
                        )
                        norm_rel = save_normalized_strip(
                            normalized_canvas, out_dir, norm_meta["digest"]
                        )
                        norm_meta["path"] = norm_rel
                        strip["normalized"] = norm_meta
                    except Exception as exc:  # noqa: BLE001
                        low_quality_reasons.append(f"normalize_failed:{exc}")
                        norm_meta = None
                    descriptor = None
                    if crop_rgb is not None and crop_rgb.width >= 1 and crop_rgb.height >= 1:
                        try:
                            descriptor = nc.extract_descriptor(crop_rgb)
                        except Exception as exc:  # noqa: BLE001
                            low_quality_reasons.append(f"descriptor_failed:{exc}")
                    if descriptor is not None:
                        meta = descriptor.meta or {}
                        mass = float(meta.get("foregroundMass") or 0.0)
                        if meta.get("empty") or mass < args.min_foreground_mass:
                            low_quality_reasons.append("low_foreground_mass")
                        strip["descriptor"] = {
                            "extractor": nc.EXTRACTOR_ID,
                            "digest": descriptor.digest,
                            "meta": meta,
                        }
                        internal_by_id[strip_id]["descriptor"] = descriptor
                    else:
                        low_quality_reasons.append("missing_descriptor")
                if low_quality_reasons:
                    strip["lowQualitySkip"] = True
                    strip["lowQualityReasons"] = low_quality_reasons
                    strip["nameCacheStatus"] = "low_quality_skip"
                    for reason in low_quality_reasons:
                        add_warning(strip, f"low_quality:{reason}")
                    continue
                if "empty_crop_box" in low_quality_reasons or crop_rgb is None:
                    continue
                # Name-image cache clustering (uses committed name_cluster.py).
                descriptor = internal_by_id[strip_id]["descriptor"]
                if descriptor is None:
                    strip["lowQualitySkip"] = True
                    strip["lowQualityReasons"] = ["missing_descriptor"]
                    strip["nameCacheStatus"] = "low_quality_skip"
                    continue
                crop_meta = {
                    "stripId": strip_id,
                    "role": role,
                    "sessionId": sid,
                    "frameId": row["frameId"],
                    "rowId": row["rowId"],
                    "timestampMs": row["timestampMs"],
                    "sourceImage": strip["sourceImage"],
                    "cropBox": crop_box,
                    "roleBox": original_box,
                    "normalizedDigest": (strip.get("normalized") or {}).get("digest"),
                }
                norm_digest = (strip.get("normalized") or {}).get("digest")
                prior_dec = state.get("prior_decisions", {}).get(strip_id)
                prior_ambiguous = (
                    args.reuse_ocr
                    and isinstance(prior_dec, dict)
                    and prior_dec.get("nameCacheStatus") == "ambiguous"
                    and prior_dec.get("normalizedDigest") == norm_digest
                )
                if prior_ambiguous:
                    candidates = state["clusterer"]._score_clusters(descriptor)
                    item = {
                        "status": "ambiguous",
                        "clusterId": None,
                        "reason": "prior_name_cache_ambiguous",
                        "topScore": candidates[0]["score"] if candidates else None,
                        "secondScore": candidates[1]["score"] if len(candidates) > 1 else None,
                        "ambiguityMargin": (
                            round(candidates[0]["score"] - candidates[1]["score"], 6)
                            if len(candidates) > 1
                            else None
                        ),
                        "topCandidates": candidates[: state["clusterer"].top_candidates],
                    }
                else:
                    item = state["clusterer"].add_descriptor(
                        descriptor,
                        item_id=strip_id,
                        raw=crop_meta,
                        label=None,
                    )
                status = item["status"]
                if status == "new":
                    strip["nameCacheStatus"] = "miss"
                elif status == "matched":
                    strip["nameCacheStatus"] = "hit"
                else:
                    strip["nameCacheStatus"] = "ambiguous"
                strip["clusterId"] = item.get("clusterId")
                strip["clusterReason"] = item.get("reason")
                strip["topScore"] = item.get("topScore")
                strip["secondScore"] = item.get("secondScore")
                strip["ambiguityMargin"] = item.get("ambiguityMargin")

                def map_cid(cid: str | None) -> str | None:
                    if cid is None:
                        return None
                    return state["old_cid_map"].get(cid, cid)

                top_cands = []
                for cand in item.get("topCandidates") or []:
                    mapped = copy.deepcopy(cand)
                    mapped["clusterId"] = map_cid(cand.get("clusterId"))
                    mapped["currentClusterId"] = cand.get("clusterId")
                    top_cands.append(mapped)
                strip["topClusterCandidates"] = top_cands

                if status in ("new", "matched"):
                    cid = item["clusterId"]
                    cm = state["meta"].get(cid)
                    if cm is None:
                        cm = {
                            "sessionId": sid,
                            "clusterId": cid,
                            "oldClusterId": state["old_cid_map"].get(cid),
                            "prior": None,
                            "representativeStripId": strip_id if status == "new" else None,
                            "priorRepresentativeItemId": None,
                            "representativeRaw": crop_meta if status == "new" else {},
                            "rolesSeen": [],
                            "memberStripIds": [],
                            "ocrPayload": None,
                            "ocrSource": None,
                            "ocrTaskStripId": None,
                            "firstSeenTimestampMs": row["timestampMs"],
                            "priorSize": 0,
                        }
                        state["meta"][cid] = cm
                    if (
                        args.reuse_ocr
                        and isinstance(cm.get("ocrPayload"), dict) is False
                        and cm.get("ocrPayload") is None
                    ):
                        prior_payload = state.get("prior_strip_payload", {}).get(strip_id)
                        if isinstance(prior_payload, dict):
                            cm["ocrPayload"] = copy.deepcopy(prior_payload)
                            cm["ocrSource"] = "prior_name_cache"
                    if role not in cm["rolesSeen"]:
                        cm["rolesSeen"].append(role)
                    cm["memberStripIds"].append(strip_id)
                    if cm["ocrPayload"] is None and cm["ocrTaskStripId"] is None:
                        cm["ocrTaskStripId"] = strip_id
                        if not cm.get("representativeStripId"):
                            cm["representativeStripId"] = strip_id
                        if cm.get("prior") is None:
                            cm["representativeRaw"] = crop_meta
                    # Fill task reference later (all clusters collected below).

    # Collect OCR tasks for clusters that do not yet have OCR for this key.
    for sid in session_order:
        state = session_states[sid]
        for cid, cm in state["meta"].items():
            if cm.get("ocrPayload") is not None or not cm.get("ocrTaskStripId"):
                continue
            rep_strip = strip_by_id.get(cm["ocrTaskStripId"])
            if rep_strip is None or rep_strip.get("normalized") is None:
                continue
            tasks.append(
                {
                    "sessionId": sid,
                    "clusterId": cid,
                    "stripId": cm["ocrTaskStripId"],
                    "normalizedDigest": rep_strip["normalized"]["digest"],
                    "normalizedPath": out_dir / rep_strip["normalized"]["path"],
                    "normalized": rep_strip["normalized"],
                    "cm": cm,
                    "state": state,
                }
            )

    raw_cache_hits = 0
    pending_tasks: list[dict[str, Any]] = []
    for task in tasks:
        digest = task["normalizedDigest"]
        cache_path = raw_cache_path(out_dir, ocr_key, digest)
        if args.reuse_ocr and cache_path.is_file():
            payload = load_raw_cache(cache_path, ocr_key, digest)
            if payload is not None:
                task["cm"]["ocrPayload"] = payload
                task["cm"]["ocrSource"] = "raw_ocr_cache"
                task["ocrSource"] = "raw_ocr_cache"
                task["rawCachePath"] = str(cache_path.relative_to(out_dir))
                raw_cache_hits += 1
                continue
        pending_tasks.append(task)

    backend = None
    backend_stats = {"batches": 0, "invocations": 0, "items": 0}
    ocr_calls = 0
    ocr_errors = 0
    if pending_tasks:
        backend = create_backend(args, ocr_key, out_dir)
        task_by_bucket: dict[int, list[dict[str, Any]]] = collections.defaultdict(list)
        for task in pending_tasks:
            task_by_bucket[int(task["normalized"]["widthBucket"])].append(task)
        for bucket in sorted(task_by_bucket):
            group = sorted(
                task_by_bucket[bucket],
                key=lambda t: (t["normalizedDigest"], t["sessionId"], t["stripId"]),
            )
            items = []
            for idx, task in enumerate(group):
                task["taskId"] = f"task-{bucket}-{idx}"
                task["normalizedPath"] = out_dir / task["normalized"]["path"]
                items.append(
                    {
                        "taskId": task["taskId"],
                        "stripId": task["stripId"],
                        "sessionId": task["sessionId"],
                        "normalizedDigest": task["normalizedDigest"],
                        "normalizedPath": str(task["normalizedPath"]),
                        "normalized": task["normalized"],
                        "widthBucket": bucket,
                    }
                )
            results = backend.recognize_batch(items)
            for task in group:
                res = results.get(task["taskId"], {})
                ocr_calls += 1
                error = res.get("error")
                if error:
                    ocr_errors += 1
                payload = build_ocr_payload(
                    res.get("results"),
                    error=error,
                    raw_meta=res.get("rawMeta") or {},
                    ocr_key=ocr_key,
                    args=args,
                )
                task["cm"]["ocrPayload"] = payload
                task["cm"]["ocrSource"] = "ocr_call"
                task["ocrSource"] = "ocr_call"
                if not error:
                    rel = write_raw_cache(
                        out_dir,
                        ocr_key,
                        {
                            "normalizedDigest": task["normalizedDigest"],
                            "normalized": task["normalized"],
                        },
                        args=args,
                        payload=payload,
                        backend_raw=res.get("backendRaw"),
                        backend_raw_path=res.get("backendRawPath"),
                    )
                    task["rawCachePath"] = rel
        backend_stats = dict(getattr(backend, "stats", backend_stats))

    raw_records: list[dict[str, Any]] = []
    resolved_records: list[dict[str, Any]] = []

    for strip in all_strips:
        strip_id = strip["stripId"]
        state = internal_by_id[strip_id]["state"]
        disposition = None
        source = None
        reused_from = None
        payload: dict[str, Any] | None = None
        raw_cache_rel = None
        cm = state["meta"].get(strip.get("clusterId")) if strip.get("clusterId") else None
        if strip["lowQualitySkip"]:
            disposition = "skipped_low_quality"
        elif strip["nameCacheStatus"] == "ambiguous":
            disposition = "skipped_ambiguous"
        elif cm is None:
            disposition = "error"
            strip["ocrError"] = "missing_cluster_metadata"
        else:
            payload = cm.get("ocrPayload")
            if payload is None:
                disposition = "error"
                strip["ocrError"] = "missing_ocr_payload"
            elif payload.get("error"):
                disposition = "error"
                strip["ocrError"] = str(payload.get("error"))
            elif cm.get("ocrTaskStripId") == strip_id:
                if cm.get("ocrSource") == "raw_ocr_cache":
                    disposition = "reused_raw_cache"
                    source = "raw_ocr_cache"
                    raw_cache_rel = str(
                        raw_cache_path(
                            out_dir, ocr_key, strip["normalized"]["digest"]
                        ).relative_to(out_dir)
                    )
                elif cm.get("ocrSource") == "ocr_call":
                    disposition = "ocr_called"
                    source = "ocr_call"
                    raw_cache_rel = str(
                        raw_cache_path(
                            out_dir, ocr_key, strip["normalized"]["digest"]
                        ).relative_to(out_dir)
                    )
                elif cm.get("ocrSource") == "prior_name_cache":
                    disposition = "reused_name_cache"
                    source = "name_cache_hit"
                else:
                    disposition = "reused_name_cache"
                    source = "name_cache_hit"
            else:
                disposition = "reused_name_cache"
                source = "name_cache_hit"
                reused_from = cm.get("ocrTaskStripId") or cm.get("priorRepresentativeItemId") or cm.get("oldClusterId")
        strip["ocrDisposition"] = disposition
        strip["ocrSource"] = source
        if payload is not None and payload.get("error"):
            strip["ocrError"] = str(payload.get("error"))

        raw_text = payload.get("rawText") if payload else None
        results = copy.deepcopy(payload.get("results") or []) if payload else []
        top_candidates = copy.deepcopy(payload.get("topCandidates") or []) if payload else []
        confidence = payload.get("confidence") if payload else None
        flags = list(payload.get("textFlags") or []) if payload else []
        payload_warnings = list(payload.get("warnings") or []) if payload else []
        raw_meta = copy.deepcopy(payload.get("rawMeta") or {}) if payload else {}

        if disposition == "skipped_low_quality":
            ocr_status = "skipped_low_quality"
        elif disposition == "skipped_ambiguous":
            ocr_status = "skipped_ambiguous"
        elif disposition == "error":
            ocr_status = "error"
        elif raw_text is None:
            ocr_status = "no_ocr"
        elif not str(raw_text).strip():
            ocr_status = "empty_text"
        else:
            ocr_status = "ok"

        warnings = list(payload_warnings)
        if ocr_status in ("skipped_low_quality", "skipped_ambiguous", "no_ocr", "error"):
            warnings.append(f"ocr_status:{ocr_status}")
        cluster_rep_id = None
        if cm is not None:
            cluster_rep_id = cm.get("ocrTaskStripId") or cm.get("priorRepresentativeItemId")
        raw_record = {
            "schema": RAW_SCHEMA_ID,
            "schemaVersion": SCHEMA_VERSION,
            "stripId": strip_id,
            "sessionId": strip["sessionId"],
            "frameId": strip["frameId"],
            "rowId": strip["rowId"],
            "rowIndex": strip["rowIndex"],
            "timestampMs": strip["timestampMs"],
            "role": strip["role"],
            "roleGroup": strip.get("roleGroup", strip["role"]),
            "assisterIndex": strip.get("assisterIndex"),
            "nameStripFile": strip.get("nameStripFile"),
            "unknownFlags": list(strip.get("unknownFlags") or []),
            "sourceMetadata": copy.deepcopy(strip.get("sourceMetadata")),
            "sourceImage": strip["sourceImage"],
            "sourceWidth": strip["sourceWidth"],
            "sourceHeight": strip["sourceHeight"],
            "imageOrigin": strip["imageOrigin"],
            "coordinateSpace": strip["coordinateSpace"],
            "crop": {
                "roleBox": strip["roleBox"],
                "cropBox": strip["cropBox"],
                "padPx": int(args.strip_pad),
            },
            "normalized": copy.deepcopy(strip.get("normalized")),
            "ocr": {
                "backend": args.backend,
                "tier": args.tier,
                "model": f"PP-OCRv6_{args.tier}_rec",
                "detModel": f"PP-OCRv6_{args.tier}_det",
                "charset": f"ppocr_keys_v6_{args.tier}.txt",
                "mode": "engine",
                "minConf": args.min_conf,
                "threads": args.threads,
                "preset": args.preset,
                "ocrKey": ocr_key,
                "source": source,
                "disposition": disposition,
                "clusterId": strip.get("clusterId"),
                "clusterRepresentativeStripId": cluster_rep_id,
                "reusedFromRepresentativeStripId": reused_from if source == "name_cache_hit" else None,
                "rawCachePath": raw_cache_rel,
                "rawMeta": raw_meta,
            },
            "ocrStatus": ocr_status,
            "rawText": raw_text,
            "confidence": confidence,
            "results": results,
            "topCandidates": top_candidates,
            "textFlags": flags,
            "warnings": list(dict.fromkeys(warnings)),
            "error": payload.get("error") if payload else strip.get("ocrError"),
            "rawTextPreserved": True,
        }
        raw_records.append(raw_record)

        resolution = resolve_identity(
            raw_record,
            roster,
            fuzzy_threshold=args.fuzzy_threshold,
            ambiguity_margin=args.roster_ambiguity_margin,
        )
        resolved_record = {
            "schema": RESOLVED_SCHEMA_ID,
            "schemaVersion": SCHEMA_VERSION,
            "stripId": strip_id,
            "sessionId": strip["sessionId"],
            "frameId": strip["frameId"],
            "rowId": strip["rowId"],
            "timestampMs": strip["timestampMs"],
            "role": strip["role"],
            "rawTextEcho": raw_record["rawText"],
            "rawTextPreserved": True,
            "ocrDisposition": disposition,
            "resolution": {
                "status": resolution["status"],
                "reason": resolution["reason"],
                "canonicalPlayerId": resolution["canonicalPlayerId"],
                "canonicalName": resolution["canonicalName"],
                "matchedAlias": resolution["matchedAlias"],
                "matchConfidence": resolution["matchConfidence"],
                "matchNormalization": resolution["matchNormalization"],
                "rosterMatched": resolution["rosterMatched"],
                "candidatePlayers": resolution["candidatePlayers"],
                "candidateTexts": resolution["candidateTexts"],
                "rawTextUnchanged": True,
                "warnings": resolution["warnings"],
            },
            "roleSemantics": {
                "role": strip["role"],
                "roleGroup": "assister" if strip["role"].startswith("assister") else strip["role"],
                "assisterIndex": strip.get("assisterIndex"),
                "isAssister": strip["role"].startswith("assister"),
                "assisterTreatedAsKiller": False,
                "economyInferred": False,
                "killRewardApplied": False,
            },
            "warnings": resolution["warnings"],
        }
        resolved_records.append(resolved_record)

        # Counter bookkeeping (per strip).
        counters["stripsTotal"] += 1
        counters[f"role:{strip['role']}"] += 1
        counters[f"nameCacheStatus:{strip['nameCacheStatus']}"] += 1
        counters[f"ocrDisposition:{disposition}"] += 1
        counters[f"resolutionStatus:{resolution['status']}"] += 1
        counters[f"resolutionReason:{resolution['reason']}"] += 1
        if strip["nameCacheStatus"] == "hit" and disposition in ("ocr_called", "reused_raw_cache"):
            counters["nameCacheHitOcrRefresh"] += 1
        if strip.get("clusterId"):
            counters["stripsClustered"] += 1
        if raw_record["ocrStatus"] != "ok":
            counters[f"ocrStatus:{raw_record['ocrStatus']}"] += 1
        for w in raw_record["warnings"]:
            warning_counts[w] += 1
        for w in resolution.get("warnings") or []:
            warning_counts[w] += 1
        for flag in raw_record["textFlags"]:
            flags_counts[flag] += 1

    # Persist name cache (preserve untouched sessions; merge per-key OCR payloads).
    existing_sessions = prior_cache.get("sessions") or {}
    out_sessions: dict[str, Any] = {}
    for sid, entry in existing_sessions.items():
        if sid not in session_states:
            out_sessions[sid] = entry
    for sid in session_order:
        state = session_states[sid]
        clusters_out = []
        for cluster in state["clusterer"].clusters:
            cm = state["meta"].get(cluster.cluster_id) or {}
            prior_entry = cm.get("prior") or {}
            ocr_by_key: dict[str, Any] = {}
            for key, value in (prior_entry.get("ocrByKey") or {}).items():
                if isinstance(key, str) and isinstance(value, dict):
                    ocr_by_key[key] = value
            if prior_entry.get("ocrKey") == ocr_key and isinstance(prior_entry.get("ocrRaw"), dict):
                ocr_by_key.setdefault(ocr_key, prior_entry["ocrRaw"])
            payload = cm.get("ocrPayload")
            if isinstance(payload, dict) and not payload.get("error"):
                ocr_by_key[ocr_key] = payload
            roles_seen: list[str] = []
            for role in list(prior_entry.get("rolesSeen") or []) + list(cm.get("rolesSeen") or []):
                role_group = "assister" if role.startswith("assister") else role
                if role_group in ROLES and role_group not in roles_seen:
                    roles_seen.append(role_group)
            prior_size = int(cm.get("priorSize") or 0)
            new_members = len(cm.get("memberStripIds") or [])
            size = (prior_size + new_members) if cm.get("oldClusterId") else len(cm.get("memberStripIds") or []) or cluster.size
            rep_raw = cm.get("representativeRaw") or cluster.representative_raw or {}
            clusters_out.append(
                {
                    "clusterId": cluster.cluster_id,
                    "oldClusterId": cm.get("oldClusterId"),
                    "size": size,
                    "memberStripIds": list(cm.get("memberStripIds") or []),
                    "representativeItemId": cm.get("representativeStripId")
                    or prior_entry.get("representativeItemId"),
                    "representativeRaw": rep_raw,
                    "representativeDescriptor": cluster.representative_descriptor.to_json(include_patch=True),
                    "centroidPatchB64": nc._b64_patch(cluster.centroid),
                    "centroidSignature": nc._signature(cluster.centroid),
                    "rolesSeen": roles_seen,
                    "firstSeenTimestampMs": cm.get("firstSeenTimestampMs")
                    if cm.get("firstSeenTimestampMs") is not None
                    else prior_entry.get("firstSeenTimestampMs"),
                    "ocrByKey": ocr_by_key,
                }
            )
        decisions_out: dict[str, Any] = {}
        prior_decisions_existing = (
            (existing_sessions.get(sid) or {}).get("stripDecisions")
            if isinstance(existing_sessions.get(sid), dict)
            else None
        )
        if isinstance(prior_decisions_existing, dict):
            decisions_out.update(copy.deepcopy(prior_decisions_existing))
        for strip in all_strips:
            if strip.get("sessionId") != sid:
                continue
            decisions_out[strip["stripId"]] = {
                "normalizedDigest": (strip.get("normalized") or {}).get("digest"),
                "nameCacheStatus": strip.get("nameCacheStatus"),
                "clusterId": strip.get("clusterId"),
                "reason": strip.get("clusterReason"),
            }
        out_sessions[sid] = {"clusters": clusters_out, "stripDecisions": decisions_out}
    name_cache_out = {
        "schema": NAME_CACHE_SCHEMA,
        "schemaVersion": SCHEMA_VERSION,
        "tool": TOOL_NAME,
        "config": {
            "extractor": nc.EXTRACTOR_ID,
            "algorithm": nc.ALGORITHM_ID,
            "canvas": [nc.CANVAS_W, nc.CANVAS_H],
            "matchThreshold": args.match_threshold,
            "newThreshold": args.new_threshold,
            "ambiguityMargin": args.ambiguity_margin,
            "shiftRadius": args.shift_radius,
            "builtFrom": "killfeed-name-crops-only",
        },
        "sessions": out_sessions,
    }
    write_json(name_cache_path, name_cache_out)

    # Write per-strip outputs.
    write_jsonl(out_dir / "strips.jsonl", all_strips)
    write_jsonl(out_dir / "ocr-raw.jsonl", raw_records)
    write_jsonl(out_dir / "resolved.jsonl", resolved_records)

    report = build_report(
        args=args,
        seg_path=seg_path,
        seg_sha=seg_sha,
        rows=rows,
        all_strips=all_strips,
        raw_records=raw_records,
        resolved_records=resolved_records,
        counters=counters,
        warning_counts=warning_counts,
        flags_counts=flags_counts,
        session_states=session_states,
        session_order=session_order,
        rows_with_assister=rows_with_assister,
        roster=roster,
        gt=gt,
        ocr_key=ocr_key,
        ocr_key_payload=ocr_key_payload,
        raw_cache_hits=raw_cache_hits,
        ocr_calls=ocr_calls,
        ocr_errors=ocr_errors,
        backend_stats=backend_stats,
        backend_id=getattr(backend, "backend_id", "none") if backend else "none",
        tasks_total=len(tasks),
        out_dir=out_dir,
        name_cache_path=name_cache_path,
    )
    write_json(out_dir / "report.json", report)
    write_report_markdown(out_dir / "report.md", report)
    return report


def _accuracy_bucket(entries: list[dict[str, Any]]) -> dict[str, Any]:
    if not entries:
        return {
            "count": 0,
            "rawExact": None,
            "rawExactAccuracy": None,
            "rawNormalizedExactAccuracy": None,
            "rawCerMean": None,
            "rawCerMedian": None,
            "rawCerNormalizedMean": None,
            "resolvedExact": None,
            "resolvedExactAccuracy": None,
            "resolvedCerMean": None,
            "resolvedCerMedian": None,
        }
    n = len(entries)
    raw_exact = sum(1 for e in entries if e["rawExact"])
    raw_norm_exact = sum(1 for e in entries if e["rawNormExact"])
    resolved_exact = sum(1 for e in entries if e["resolvedExact"])
    raw_cers = [e["rawCer"] for e in entries]
    raw_norm_cers = [e["rawNormCer"] for e in entries]
    resolved_cers = [e["resolvedCer"] for e in entries]
    return {
        "count": n,
        "rawExact": raw_exact,
        "rawExactAccuracy": round(raw_exact / n, 4),
        "rawNormalizedExactAccuracy": round(raw_norm_exact / n, 4),
        "rawCerMean": round(statistics.fmean(raw_cers), 4),
        "rawCerMedian": round(statistics.median(raw_cers), 4),
        "rawCerNormalizedMean": round(statistics.fmean(raw_norm_cers), 4),
        "resolvedExact": resolved_exact,
        "resolvedExactAccuracy": round(resolved_exact / n, 4),
        "resolvedCerMean": round(statistics.fmean(resolved_cers), 4),
        "resolvedCerMedian": round(statistics.median(resolved_cers), 4),
    }


def compute_accuracy(
    raw_records: list[dict[str, Any]],
    resolved_records: list[dict[str, Any]],
    gt: dict[str, Any],
) -> dict[str, Any]:
    if not gt.get("provided"):
        return {"provided": False, "evaluated": 0}
    resolved_by_id = {r["stripId"]: r for r in resolved_records}
    entries: list[dict[str, Any]] = []
    for raw in raw_records:
        strip_like = {
            "stripId": raw["stripId"],
            "rowId": raw["rowId"],
            "role": raw["role"],
        }
        expected = ground_truth_expected(gt, strip_like)
        if expected is None:
            continue
        raw_text = raw.get("rawText")
        actual = raw_text if isinstance(raw_text, str) else ""
        resolved = resolved_by_id.get(raw["stripId"], {}).get("resolution") or {}
        resolved_name = (
            resolved.get("canonicalName")
            if resolved.get("status") == "resolved"
            and isinstance(resolved.get("canonicalName"), str)
            else ""
        )
        actual_norm = normalize_match_text(actual)
        expected_norm = normalize_match_text(expected)
        resolved_norm = normalize_match_text(resolved_name)
        entries.append(
            {
                "stripId": raw["stripId"],
                "role": raw["role"],
                "expected": expected,
                "actual": actual,
                "resolvedName": resolved_name,
                "rawExact": actual == expected,
                "rawNormExact": actual_norm == expected_norm,
                "resolvedExact": bool(resolved_name) and resolved_name == expected,
                "rawCer": levenshtein(actual, expected) / max(1, len(expected)),
                "rawNormCer": levenshtein(actual_norm, expected_norm)
                / max(1, len(expected_norm)),
                "resolvedCer": levenshtein(resolved_name, expected) / max(1, len(expected)),
            }
        )
    overall = _accuracy_bucket(entries)
    role_names = list(ROLES)
    for entry in entries:
        if entry["role"] not in role_names:
            role_names.append(entry["role"])
    by_role = {
        role: _accuracy_bucket([e for e in entries if e["role"] == role])
        for role in role_names
    }
    return {
        "provided": True,
        "evaluated": len(entries),
        "expectedEntries": gt.get("entryCount", 0),
        "overall": overall,
        "byRole": by_role,
        "cases": entries,
    }


def build_report(
    *,
    args: argparse.Namespace,
    seg_path: Path,
    seg_sha: str,
    rows: list[dict[str, Any]],
    all_strips: list[dict[str, Any]],
    raw_records: list[dict[str, Any]],
    resolved_records: list[dict[str, Any]],
    counters: collections.Counter,
    warning_counts: collections.Counter,
    flags_counts: collections.Counter,
    session_states: dict[str, dict[str, Any]],
    session_order: list[str],
    rows_with_assister: int,
    roster: list[dict[str, Any]],
    gt: dict[str, Any],
    ocr_key: str,
    ocr_key_payload: dict[str, Any],
    raw_cache_hits: int,
    ocr_calls: int,
    ocr_errors: int,
    backend_stats: dict[str, Any],
    backend_id: str,
    tasks_total: int,
    out_dir: Path,
    name_cache_path: Path,
) -> dict[str, Any]:
    total_strips = len(all_strips)
    low_quality = counters.get("nameCacheStatus:low_quality_skip", 0)
    ambiguous = counters.get("nameCacheStatus:ambiguous", 0)
    name_hits = counters.get("nameCacheStatus:hit", 0)
    name_misses = counters.get("nameCacheStatus:miss", 0)
    reused_name = counters.get("ocrDisposition:reused_name_cache", 0)
    reused_raw = counters.get("ocrDisposition:reused_raw_cache", 0)
    ocr_called_strips = counters.get("ocrDisposition:ocr_called", 0)
    skipped_ambiguous = counters.get("ocrDisposition:skipped_ambiguous", 0)
    skipped_low = counters.get("ocrDisposition:skipped_low_quality", 0)
    error_strips = counters.get("ocrDisposition:error", 0)
    eligible = max(0, total_strips - skipped_low)
    reduction_ratio = (
        round(max(0.0, 1.0 - (ocr_calls / float(eligible))), 4) if eligible else None
    )

    cluster_count = 0
    clusters_with_ocr = 0
    clusters_with_multiple_roles = 0
    for sid in session_order:
        state = session_states[sid]
        for cm in state["meta"].values():
            cluster_count += 1
            if cm.get("ocrPayload") and not cm["ocrPayload"].get("error"):
                clusters_with_ocr += 1
            if len(set(cm.get("rolesSeen") or [])) > 1:
                clusters_with_multiple_roles += 1

    confidence_values = [
        r["confidence"]
        for r in raw_records
        if isinstance(r.get("confidence"), (int, float))
    ]
    confidence_stats = {
        "count": len(confidence_values),
        "min": round(min(confidence_values), 4) if confidence_values else None,
        "mean": round(statistics.fmean(confidence_values), 4) if confidence_values else None,
        "p50": round(statistics.median(confidence_values), 4) if confidence_values else None,
        "max": round(max(confidence_values), 4) if confidence_values else None,
        "belowLowThreshold": sum(
            1
            for v in confidence_values
            if v < args.low_conf_threshold
        ),
        "lowThreshold": args.low_conf_threshold,
    }

    accuracy = compute_accuracy(raw_records, resolved_records, gt)
    accuracy_for_report = dict(accuracy)
    accuracy_cases = accuracy_for_report.pop("cases", None)
    if accuracy_for_report.get("provided"):
        accuracy_for_report["mismatchCount"] = sum(
            1
            for e in accuracy_cases or []
            if not e["rawExact"] or not e["resolvedExact"]
        )

    unresolved_cases = []
    warning_cases = []
    for raw, resolved in zip(raw_records, resolved_records):
        res = resolved["resolution"]
        if res["status"] != "resolved":
            unresolved_cases.append(
                {
                    "stripId": raw["stripId"],
                    "rowId": raw["rowId"],
                    "role": raw["role"],
                    "sessionId": raw["sessionId"],
                    "frameId": raw["frameId"],
                    "resolutionStatus": res["status"],
                    "reason": res["reason"],
                    "ocrStatus": raw["ocrStatus"],
                    "ocrDisposition": raw["ocr"].get("disposition"),
                    "rawText": raw.get("rawText"),
                    "confidence": raw.get("confidence"),
                    "textFlags": raw.get("textFlags") or [],
                    "warnings": raw.get("warnings") or [],
                    "candidatePlayers": res.get("candidatePlayers") or [],
                }
            )
        if raw.get("warnings") or res.get("warnings"):
            warning_cases.append(
                {
                    "stripId": raw["stripId"],
                    "role": raw["role"],
                    "warnings": list(raw.get("warnings") or [])
                    + list(res.get("warnings") or []),
                }
            )
    max_cases = max(1, int(args.max_report_cases))
    observed_roles = list(ROLES)
    for strip in all_strips:
        if strip["role"] not in observed_roles:
            observed_roles.append(strip["role"])
    role_counts = {role: counters.get(f"role:{role}", 0) for role in observed_roles}
    assister_ids = {
        s["stripId"] for s in all_strips if s["role"].startswith("assister")
    }
    killer_ids = {s["stripId"] for s in all_strips if s["role"] == "killer"}
    multi_assister_strips = sum(
        1 for s in all_strips if isinstance(s.get("assisterIndex"), int) and s["assisterIndex"] > 0
    )
    aligned_assister_strips = sum(
        1 for s in all_strips if isinstance(s.get("assisterCount"), int) and s["assisterCount"] > 1
    )
    role_semantics = {
        "roles": list(ROLES),
        "observedRoles": observed_roles,
        "stripsByRole": role_counts,
        "rowsWithAssister": rows_with_assister,
        "multiAssisterStrips": multi_assister_strips,
        "multiAssisterVectorStrips": aligned_assister_strips,
        "assisterStripIdsOverlapKiller": len(assister_ids & killer_ids),
        "assisterIsNotKiller": True,
        "assisterTreatedAsKillerCount": len(assister_ids & killer_ids),
        "economyInferred": False,
        "killRewardApplied": False,
        "assistsPayKillReward": False,
        "note": (
            "Killer/assister/victim roles are kept as separate strips and "
            "separate resolved identity records; extra assisters remain distinct "
            "as assister2/assister3 strips (never collapsed or relabelled), and no "
            "economy or kill-reward inference is performed (assists pay no kill reward)."
        ),
    }

    report = {
        "schema": REPORT_SCHEMA_ID,
        "schemaVersion": SCHEMA_VERSION,
        "tool": TOOL_NAME,
        "input": {
            "segmentation": repo_relative(seg_path),
            "sha256": seg_sha,
            "schema": INPUT_SCHEMA_ID,
            "rows": len(rows),
            "strips": total_strips,
            "rowsWithAssister": rows_with_assister,
            "sessions": len(session_order),
            "limit": args.limit,
        },
        "config": {
            "tier": args.tier,
            "backend": args.backend,
            "tierChoices": list(TIERS),
            "ocrKey": ocr_key,
            "ocrKeyPayload": ocr_key_payload,
            "ocrHeight": args.ocr_height,
            "widthBuckets": parse_width_buckets(args.width_buckets),
            "stripPad": args.strip_pad,
            "minConf": args.min_conf,
            "threads": args.threads,
            "preset": args.preset,
            "reuseOcr": bool(args.reuse_ocr),
            "mockOcr": bool(args.mock_ocr),
            "probe": repo_relative(Path(args.probe)) if args.probe else None,
            "modelsDir": repo_relative(Path(args.models_dir)) if args.models_dir else None,
            "nameCache": repo_relative(name_cache_path),
            "nameCluster": {
                "extractor": nc.EXTRACTOR_ID,
                "algorithm": nc.ALGORITHM_ID,
                "canvas": [nc.CANVAS_W, nc.CANVAS_H],
                "matchThreshold": args.match_threshold,
                "newThreshold": args.new_threshold,
                "ambiguityMargin": args.ambiguity_margin,
                "shiftRadius": args.shift_radius,
            },
            "minForegroundMass": args.min_foreground_mass,
            "lowConfThreshold": args.low_conf_threshold,
            "candidateMargin": args.candidate_margin,
            "fuzzyThreshold": args.fuzzy_threshold,
            "rosterAmbiguityMargin": args.roster_ambiguity_margin,
        },
        "cache": {
            "stripsTotal": total_strips,
            "clustersTotal": cluster_count,
            "clustersWithOcr": clusters_with_ocr,
            "clustersWithMultipleRoles": clusters_with_multiple_roles,
            "nameCacheHits": name_hits,
            "nameCacheMisses": name_misses,
            "nameCacheAmbiguous": ambiguous,
            "lowQualitySkips": low_quality,
            "nameCacheHitOcrRefresh": counters.get("nameCacheHitOcrRefresh", 0),
            "ocrCacheHits": reused_name + reused_raw,
            "ocrReusedNameCache": reused_name,
            "ocrReusedRawCache": reused_raw,
            "rawOcrCacheHitsThisRun": raw_cache_hits,
            "ocrCacheMisses": ocr_called_strips,
            "ocrCalls": ocr_calls,
            "ocrTasksTotal": tasks_total,
            "ocrErrors": ocr_errors,
            "ocrSkips": skipped_ambiguous + skipped_low,
            "ocrSkippedAmbiguous": skipped_ambiguous,
            "ocrSkippedLowQuality": skipped_low,
            "errorStrips": error_strips,
            "ocrEligibleStrips": eligible,
            "representativeReductionRatio": reduction_ratio,
            "ocrCallsPerEligibleStrip": round(ocr_calls / float(eligible), 4)
            if eligible
            else None,
            "countsSumToStrips": (
                reused_name
                + reused_raw
                + ocr_called_strips
                + skipped_ambiguous
                + skipped_low
                + error_strips
            )
            == total_strips,
            "backendId": backend_id,
            "backendStats": backend_stats,
            "cacheDecisionCounts": {
                "nameCacheStatus": {
                    k.split(":", 1)[1]: v
                    for k, v in sorted(counters.items())
                    if k.startswith("nameCacheStatus:")
                },
                "ocrDisposition": {
                    k.split(":", 1)[1]: v
                    for k, v in sorted(counters.items())
                    if k.startswith("ocrDisposition:")
                },
            },
        },
        "ocr": {
            "rawTextsPresent": sum(
                1 for r in raw_records if isinstance(r.get("rawText"), str) and r["rawText"].strip()
            ),
            "confidence": confidence_stats,
            "warningCounts": dict(sorted(warning_counts.items())),
            "warningCaseCount": len(warning_cases),
            "warningCases": warning_cases[:max_cases],
            "warningCasesTruncated": len(warning_cases) > max_cases,
            "textFlagCounts": dict(sorted(flags_counts.items())),
            "resolutionStatusCounts": {
                k.split(":", 1)[1]: v
                for k, v in sorted(counters.items())
                if k.startswith("resolutionStatus:")
            },
            "resolutionReasonCounts": {
                k.split(":", 1)[1]: v
                for k, v in sorted(counters.items())
                if k.startswith("resolutionReason:")
            },
            "unresolvedCount": len(unresolved_cases),
            "unresolvedCases": unresolved_cases[:max_cases],
            "unresolvedCasesTruncated": len(unresolved_cases) > max_cases,
            "rosterCount": len(roster),
        },
        "roleSemantics": role_semantics,
        "accuracy": accuracy_for_report,
        "caveats": {
            "rawTextPreserved": True,
            "resolutionNeverRewritesRaw": True,
            "confidenceAloneNeverSelects": True,
            "rawVsResolvedSeparateFiles": {
                "raw": "ocr-raw.jsonl",
                "resolved": "resolved.jsonl",
            },
            "dictionaryCoverage": {
                "latin": "PP-OCRv6 dictionaries are tier-dependent; Latin names generally covered.",
                "cyrillic": (
                    "Official PP-OCRv6 variants do not reliably cover Cyrillic; "
                    "community fine-tunes would need MNN conversion and real-strip testing."
                ),
                "cjkAndEmoji": "Tier-dependent/limited; emoji/CID glyphs may be dropped or replaced.",
                "l33tAndUnicode": (
                    "Raw text and all OCR candidates are preserved verbatim; "
                    "lookalike digits/Cyrillic/mixed-script/clan tags are flagged, never normalized away."
                ),
            },
            "candidatePolicy": (
                "All OCR results are kept in results/topCandidates with rawText; "
                "resolution flags close/conflicting candidates as ambiguous instead of choosing by confidence alone."
            ),
            "nameCachePolicy": (
                "Name-image clusters use committed name_cluster.py descriptors (color/luminance/shape), "
                "cluster hits reuse representative OCR, ambiguous/near-identical duplicates stay unresolved, "
                "and low-quality strips skip OCR rather than forcing a roster match."
            ),
            "note": (
                "PP-OCRv6 official dictionary/script coverage limits mean Cyrillic/Unicode/emoji/clan-tag names "
                "may require a fine-tuned or alternative recognizer; this harness quantifies CER/exact accuracy "
                "against roster/ground truth once real strips exist."
            ),
        },
        "artifacts": {
            "outDir": repo_relative(out_dir),
            "strips": "strips.jsonl",
            "ocrRaw": "ocr-raw.jsonl",
            "resolved": "resolved.jsonl",
            "nameCache": repo_relative(name_cache_path),
            "reportJson": "report.json",
            "reportMd": "report.md",
            "normalizedDir": "normalized",
            "rawCacheDir": f"raw/{ocr_key}",
        },
    }
    return report


def write_report_markdown(path: Path, report: dict[str, Any]) -> None:
    inp = report["input"]
    cfg = report["config"]
    cache = report["cache"]
    ocr = report["ocr"]
    roles = report["roleSemantics"]
    accuracy = report["accuracy"]
    lines = [
        "# Killfeed name-strip OCR eval (Stage 2B)",
        "",
        "Recognition-only offline evaluation; outputs are local/gitignored under `eval/vision/`.",
        "",
        "## Input / config",
        "",
        f"- segmentation: `{inp['segmentation']}` ({inp['rows']} rows, {inp['strips']} strips, {inp['sessions']} sessions)",
        f"- tier: `{cfg['tier']}` | backend: `{cfg['backend']}` | ocrKey: `{cfg['ocrKey']}`",
        f"- normalization: height {cfg['ocrHeight']} px, strip pad {cfg['stripPad']} px, buckets {cfg['widthBuckets']}",
        f"- reuse-ocr: {cfg['reuseOcr']} | mock-ocr: {cfg['mockOcr']} | minConf: {cfg['minConf']}",
        f"- name_cluster: extractor `{cfg['nameCluster']['extractor']}`, algorithm `{cfg['nameCluster']['algorithm']}`, thresholds match={cfg['nameCluster']['matchThreshold']} new={cfg['nameCluster']['newThreshold']} margin={cfg['nameCluster']['ambiguityMargin']}",
        "",
        "## OCR / name-image cache",
        "",
        "| metric | value |",
        "| --- | --- |",
        f"| strips total | {cache['stripsTotal']} |",
        f"| clusters total | {cache['clustersTotal']} |",
        f"| clusters with OCR | {cache['clustersWithOcr']} |",
        f"| name-cache hits / misses / ambiguous / low-quality | {cache['nameCacheHits']} / {cache['nameCacheMisses']} / {cache['nameCacheAmbiguous']} / {cache['lowQualitySkips']} |",
        f"| OCR cache hits (name cache + raw cache) | {cache['ocrCacheHits']} ({cache['ocrReusedNameCache']} + {cache['ocrReusedRawCache']}) |",
        f"| OCR calls (tasks) / errors | {cache['ocrCalls']} / {cache['ocrErrors']} |",
        f"| OCR skips (ambiguous + low quality) | {cache['ocrSkips']} ({cache['ocrSkippedAmbiguous']} + {cache['ocrSkippedLowQuality']}) |",
        f"| eligible strips / representative reduction ratio | {cache['ocrEligibleStrips']} / {cache['representativeReductionRatio']} |",
        f"| counts sum to strips | {cache['countsSumToStrips']} |",
        f"| backend | {cache['backendId']} {cache['backendStats']} |",
        "",
        "## Role semantics",
        "",
        f"- strips by role: {roles['stripsByRole']} (rows with assister: {roles['rowsWithAssister']})",
        f"- assister strips overlap killer strips: {roles['assisterStripIdsOverlapKiller']} (assister is not killer: {roles['assisterIsNotKiller']})",
        f"- economy inferred: {roles['economyInferred']} | kill reward applied: {roles['killRewardApplied']} | assists pay kill reward: {roles['assistsPayKillReward']}",
        "",
        "## Resolution + accuracy",
        "",
        f"- roster players: {ocr['rosterCount']}",
        f"- resolution status counts: {ocr['resolutionStatusCounts']}",
        f"- resolution reason counts: {ocr['resolutionReasonCounts']}",
        f"- raw texts present: {ocr['rawTextsPresent']}",
        f"- confidence: {ocr['confidence']}",
        f"- warnings: {ocr['warningCounts']} ({ocr['warningCaseCount']} cases, truncated={ocr['warningCasesTruncated']})",
        f"- unresolved: {ocr['unresolvedCount']} (truncated={ocr['unresolvedCasesTruncated']})",
        "",
    ]
    if accuracy.get("provided"):
        o = accuracy["overall"]
        lines += [
            f"Ground-truth evaluated strips: {accuracy['evaluated']} / expected entries {accuracy.get('expectedEntries')} (mismatch cases: {accuracy.get('mismatchCount')})",
            "",
            "| bucket | n | raw exact | raw norm exact | raw CER mean | raw CER median | resolved exact | resolved CER mean |",
            "| --- | --- | --- | --- | --- | --- | --- | --- |",
        ]
        for name, bucket in [("overall", o)] + [
            (role, accuracy["byRole"][role]) for role in accuracy["byRole"]
        ]:
            lines.append(
                f"| {name} | {bucket['count']} | {bucket['rawExactAccuracy']} | "
                f"{bucket['rawNormalizedExactAccuracy']} | {bucket['rawCerMean']} | "
                f"{bucket['rawCerMedian']} | {bucket['resolvedExactAccuracy']} | "
                f"{bucket['resolvedCerMean']} |"
            )
        lines.append("")
    else:
        lines += ["Ground-truth mapping not provided; CER/exact accuracy skipped.", ""]
    lines += [
        "## Caveats",
        "",
        f"- raw OCR vs resolved identity are separate files: `{report['caveats']['rawVsResolvedSeparateFiles']['raw']}` and `{report['caveats']['rawVsResolvedSeparateFiles']['resolved']}`",
        f"- raw text preserved: {report['caveats']['rawTextPreserved']}; resolution never rewrites raw: {report['caveats']['resolutionNeverRewritesRaw']}",
        f"- never choose by confidence alone: {report['caveats']['confidenceAloneNeverSelects']}",
        f"- dictionary coverage: {report['caveats']['dictionaryCoverage']}",
        f"- text flags: {ocr['textFlagCounts']}",
        f"- candidate policy: {report['caveats']['candidatePolicy']}",
        f"- name cache policy: {report['caveats']['nameCachePolicy']}",
        f"- note: {report['caveats']['note']}",
        "",
    ]
    if ocr["unresolvedCases"]:
        lines += ["## Unresolved cases (capped)", ""]
        for case in ocr["unresolvedCases"][:20]:
            lines.append(
                f"- `{case['stripId']}` role={case['role']} status={case['resolutionStatus']} reason={case['reason']} "
                f"ocrStatus={case['ocrStatus']} rawText={case['rawText']!r}"
            )
        lines.append("")
    lines += [
        "## Artifacts",
        "",
        f"- `{report['artifacts']['outDir']}/strips.jsonl`",
        f"- `{report['artifacts']['outDir']}/ocr-raw.jsonl`",
        f"- `{report['artifacts']['outDir']}/resolved.jsonl`",
        f"- `{report['artifacts']['outDir']}/report.json`",
        f"- `{report['artifacts']['nameCache']}`",
        f"- `{report['artifacts']['outDir']}/normalized/`",
        f"- `{report['artifacts']['outDir']}/{report['artifacts']['rawCacheDir']}/`",
        "",
    ]
    path.write_text("\n".join(lines), encoding="utf-8")


# ---------------------------------------------------------------------------
# Synthetic deterministic self-test (no real names/captures; mocked OCR)
# ---------------------------------------------------------------------------


def _render_test_name(
    name: str,
    *,
    fg: tuple[int, int, int] = (245, 245, 245),
    bg: tuple[int, int, int] = (20, 24, 30),
    font_size: int = 15,
) -> Any:
    ensure_pillow()
    font = ImageFont.load_default(size=font_size)
    tmp = Image.new("RGB", (420, 56), bg)
    draw = ImageDraw.Draw(tmp)
    draw.text((14, 10), name, font=font, fill=fg)
    tb = draw.textbbox((14, 10), name, font=font)
    l, t, r, b = tb
    return tmp.crop(
        (max(0, l - 10), max(0, t - 4), min(420, r + 12), min(56, b + 5))
    )


def _make_synthetic_row_frame(entries: list[tuple[str, str, tuple[int, int, int]]]):
    """Render one synthetic killfeed row with distinct killer/assister/victim strips."""
    ensure_pillow()
    font = ImageFont.load_default(size=15)
    widths = []
    texts = []
    y = 10
    x = 12
    scratch = Image.new("RGB", (10, 10), (20, 24, 30))
    scratch_draw = ImageDraw.Draw(scratch)
    for role, name, color in entries:
        if name is None:
            widths.append((role, 80, color, None, None))
            continue
        bbox = scratch_draw.textbbox((0, 0), name, font=font)
        text_w = max(16, bbox[2] - bbox[0])
        text_h = max(10, bbox[3] - bbox[1])
        widths.append((role, text_w, color, name, bbox))
    total_w = x + sum(w + 30 for _, w, _, _, _ in widths) + 20
    img = Image.new("RGB", (total_w, 56), (20, 24, 30))
    draw = ImageDraw.Draw(img)
    boxes: dict[str, list[int] | None] = {}
    cur_x = x
    for role, text_w, color, name, bbox in widths:
        if name is None:
            # Blank boxed region for low-quality test.
            box = [cur_x, 12, cur_x + 70, 42]
            boxes[role] = box
            cur_x = box[2] + 30
            continue
        draw.text((cur_x, y), name, font=font, fill=color)
        bx0, by0, bx1, by1 = draw.textbbox((cur_x, y), name, font=font)
        boxes[role] = [bx0 - 1, by0 - 1, bx1 + 1, by1 + 1]
        cur_x = bx1 + 30
    return img, boxes


def _normalized_digest_for_box(image: Any, box: list[int], args: argparse.Namespace) -> str:
    buckets = parse_width_buckets(args.width_buckets)
    x0 = max(0, box[0] - args.strip_pad)
    y0 = max(0, box[1] - args.strip_pad)
    x1 = min(image.width, box[2] + args.strip_pad)
    y1 = min(image.height, box[3] + args.strip_pad)
    crop = image.crop((x0, y0, x1, y1))
    _, meta = normalize_name_strip(crop, height=args.ocr_height, width_buckets=buckets)
    return meta["digest"]


def write_probe_cache_fixture(out_dir: Path, ocr_key: str, digest: str, payload: dict[str, Any]) -> None:
    path = raw_cache_path(out_dir, ocr_key, digest)
    write_json(
        path,
        {
            "schema": RAW_CACHE_SCHEMA,
            "schemaVersion": 1,
            "tool": TOOL_NAME,
            "ocrKey": ocr_key,
            "normalizedDigest": digest,
            "payload": payload,
        },
    )


def run_self_test(out_dir: Path | None = None) -> int:
    ensure_pillow()
    _require_deps()
    checks: list[tuple[bool, str]] = []
    metrics: dict[str, Any] = {}

    def check(cond: bool, label: str) -> None:
        checks.append((bool(cond), label))

    with tempfile.TemporaryDirectory(prefix="ggsc-killfeed-ocr-") as tmp_str:
        tmp = Path(tmp_str)
        images_dir = tmp / "images"
        images_dir.mkdir(parents=True, exist_ok=True)

        # Synthetic row frames (invented names only; no real captures).
        row1_img, row1_boxes = _make_synthetic_row_frame(
            [
                ("killer", "Alder7", (240, 240, 240)),
                ("assister", "Brisk", (240, 110, 90)),
                ("victim", "Cinder42", (90, 150, 240)),
            ]
        )
        row1_path = images_dir / "row1.png"
        row1_img.save(row1_path)

        # Same names in different colors (color-independent cache hits).
        row2_img, row2_boxes = _make_synthetic_row_frame(
            [
                ("killer", "Alder7", (90, 150, 240)),
                ("victim", "Brisk", (240, 110, 90)),
            ]
        )
        row2_path = images_dir / "row2.png"
        row2_img.save(row2_path)

        # Unicode/l33t preservation case.
        row3_img, row3_boxes = _make_synthetic_row_frame(
            [("killer", "K3str3l7", (225, 225, 225))]
        )
        row3_path = images_dir / "row3.png"
        row3_img.save(row3_path)

        # Low-quality blank strip + normal victim.
        row4_img, row4_boxes = _make_synthetic_row_frame(
            [
                ("killer", None, (0, 0, 0)),
                ("victim", "Brisk", (90, 150, 240)),
            ]
        )
        row4_path = images_dir / "row4.png"
        row4_img.save(row4_path)

        # Conflicting OCR candidate texts -> must not pick by confidence.
        row5_img, row5_boxes = _make_synthetic_row_frame(
            [("killer", "Twinfall", (200, 200, 200))]
        )
        row5_path = images_dir / "row5.png"
        row5_img.save(row5_path)

        # Near-identical duplicate names (seeded into prior cache below).
        row6_img, row6_boxes = _make_synthetic_row_frame(
            [("killer", "Duskfall", (200, 200, 200))]
        )
        row6_path = images_dir / "row6.png"
        row6_img.save(row6_path)

        common_args = [
            "--out-dir",
            str(tmp / "out"),
            "--tier",
            "small",
            "--backend",
            "mock",
            "--reuse-ocr",
            "--roster",
            str(tmp / "roster.json"),
            "--ground-truth",
            str(tmp / "ground-truth.jsonl"),
            "--mock-ocr",
            str(tmp / "mock-ocr.json"),
        ]
        base_ns = parse_args(common_args + ["--segmentation", str(tmp / "unused.jsonl")])

        # Compute normalized digests for mock responses using the real normalizer.
        def digest_for(img, boxes, role):
            return _normalized_digest_for_box(img, boxes[role], base_ns)

        d_alder = digest_for(row1_img, row1_boxes, "killer")
        d_brisk = digest_for(row1_img, row1_boxes, "assister")
        d_cinder = digest_for(row1_img, row1_boxes, "victim")
        d_alder2 = digest_for(row2_img, row2_boxes, "killer")
        d_brisk2 = digest_for(row2_img, row2_boxes, "victim")
        d_k3 = digest_for(row3_img, row3_boxes, "killer")
        d_twin = digest_for(row5_img, row5_boxes, "killer")
        d_dusk = digest_for(row6_img, row6_boxes, "killer")

        mock = {
            "schema": MOCK_SCHEMA,
            "schemaVersion": 1,
            "responses": {
                d_alder: {"results": [{"text": "Alder7", "confidence": 0.95}]},
                d_brisk: {"results": [{"text": "Brisk", "confidence": 0.90}]},
                d_cinder: {"results": [{"text": "Cinder4Z", "confidence": 0.80}]},
                d_alder2: {"results": [{"text": "Alder7", "confidence": 0.94}]},
                d_brisk2: {"results": [{"text": "Brisk", "confidence": 0.92}]},
                d_k3: {"results": [{"text": "K3str\u0435l7", "confidence": 0.65}]},
                d_twin: {
                    "results": [
                        {"text": "Alder7", "confidence": 0.91},
                        {"text": "Brisk", "confidence": 0.86},
                    ]
                },
                # d_dusk intentionally absent; ambiguous cache hit must skip OCR.
            },
        }
        write_json(tmp / "mock-ocr.json", mock)

        roster = {
            "players": [
                {"playerId": "p1", "name": "Alder7", "aliases": ["alder"]},
                {"playerId": "p2", "name": "Brisk"},
                {"playerId": "p3", "name": "Cinder42"},
                {"playerId": "p4", "name": "Duskfall"},
                {"playerId": "p5", "name": "DuskfaIl"},
            ]
        }
        write_json(tmp / "roster.json", roster)
        gt_entries = [
            {"rowId": "r1", "role": "killer", "expected": "Alder7"},
            {"rowId": "r1", "role": "assister", "expected": "Brisk"},
            {"rowId": "r1", "role": "victim", "expected": "Cinder42"},
            {"rowId": "r2", "role": "killer", "expected": "Alder7"},
            {"rowId": "r2", "role": "victim", "expected": "Brisk"},
            {"rowId": "r3", "role": "killer", "expected": "K3str\u0435l7"},
        ]
        write_jsonl(tmp / "ground-truth.jsonl", gt_entries)

        def seg_row(row_id, frame_id, img_path, boxes, timestamp_ms, session="sess-1"):
            roles = {}
            for role in ROLES:
                box = boxes.get(role)
                roles[role] = {"box": box, "confidence": 0.9} if box else None
            return {
                "schema": INPUT_SCHEMA_ID,
                "schemaVersion": 1,
                "sessionId": session,
                "frameId": frame_id,
                "rowId": row_id,
                "rowIndex": 0,
                "timestampMs": timestamp_ms,
                "image": str(img_path),
                "roles": roles,
            }

        seg_rows = [
            seg_row("r1", 1, row1_path, row1_boxes, 1001),
            seg_row("r2", 2, row2_path, row2_boxes, 1002),
            seg_row("r3", 3, row3_path, row3_boxes, 1003),
            seg_row("r4", 4, row4_path, row4_boxes, 1004),
            seg_row("r5", 5, row5_path, row5_boxes, 1005),
            seg_row("r6", 6, row6_path, row6_boxes, 1006),
        ]
        seg_path = tmp / "segmentation.jsonl"
        write_jsonl(seg_path, seg_rows)

        # Pre-seed a name cache with two near-identical duplicate names so the
        # Duskfall query is ambiguous (near-identical/copied names stay unresolved).
        dusk_a = _render_test_name("Duskfall")
        dusk_b = _render_test_name("DuskfaIl")  # capital I vs lowercase l
        desc_a = nc.extract_descriptor(dusk_a)
        desc_b = nc.extract_descriptor(dusk_b)
        prior_cache = {
            "schema": NAME_CACHE_SCHEMA,
            "schemaVersion": 1,
            "config": {
                "extractor": nc.EXTRACTOR_ID,
                "algorithm": nc.ALGORITHM_ID,
                "canvas": [nc.CANVAS_W, nc.CANVAS_H],
            },
            "sessions": {
                "sess-1": {
                    "clusters": [
                        {
                            "clusterId": "c001",
                            "size": 1,
                            "representativeItemId": "prior-a",
                            "representativeRaw": {"source": "prior"},
                            "representativeDescriptor": desc_a.to_json(include_patch=True),
                            "rolesSeen": ["killer"],
                            "ocrByKey": {},
                        },
                        {
                            "clusterId": "c002",
                            "size": 1,
                            "representativeItemId": "prior-b",
                            "representativeRaw": {"source": "prior"},
                            "representativeDescriptor": desc_b.to_json(include_patch=True),
                            "rolesSeen": ["killer"],
                            "ocrByKey": {},
                        },
                    ]
                }
            },
        }
        write_json(tmp / "out" / "name-cache.json", prior_cache)

        # Run 1: fresh evaluation with mocked OCR.
        args1 = parse_args(common_args + ["--segmentation", str(seg_path)])
        report1 = evaluate(args1)
        metrics["run1Cache"] = report1["cache"]
        metrics["run1Accuracy"] = report1["accuracy"]
        eval_out = tmp / "out"
        strips1 = [json.loads(l) for l in (eval_out / "strips.jsonl").read_text().splitlines() if l]
        raw1 = [json.loads(l) for l in (eval_out / "ocr-raw.jsonl").read_text().splitlines() if l]
        resolved1 = [json.loads(l) for l in (eval_out / "resolved.jsonl").read_text().splitlines() if l]
        raw_by_id = {r["stripId"]: r for r in raw1}
        res_by_id = {r["stripId"]: r for r in resolved1}
        strip_by_id = {s["stripId"]: s for s in strips1}

        check(len(raw1) == len(strips1), "raw OCR and strip records cover the same strips")
        check(len(resolved1) == len(strips1), "resolved records cover the same strips")
        check(report1["cache"]["countsSumToStrips"] is True, "cache dispositions sum to strips")
        check(
            report1["roleSemantics"]["assisterIsNotKiller"] is True
            and report1["roleSemantics"]["assisterTreatedAsKillerCount"] == 0
            and report1["roleSemantics"]["economyInferred"] is False
            and report1["roleSemantics"]["killRewardApplied"] is False
            and report1["roleSemantics"]["assistsPayKillReward"] is False,
            "role semantics preserve assister distinct from killer and no economy/reward inference",
        )
        check(
            "r1:killer" in raw_by_id
            and "r1:assister" in raw_by_id
            and "r1:victim" in raw_by_id,
            "killer/assister/victim strips cut separately",
        )
        check(
            res_by_id["r1:assister"]["resolution"]["canonicalName"] == "Brisk"
            and res_by_id["r1:killer"]["resolution"]["canonicalName"] == "Alder7",
            "assister resolves to Brisk not killer Alder7",
        )
        check(
            all(
                raw_by_id[k]["role"] == k.rsplit(":", 1)[1]
                for k in ("r1:killer", "r1:assister", "r1:victim")
            ),
            "strip roles retained on raw records",
        )
        check(
            all(s["normalized"]["height"] == 48 for s in strips1 if s.get("normalized")),
            "normalized strips are 48 px high",
        )
        check(
            all(
                s["normalized"]["width"] >= s["normalized"]["contentWidth"]
                and s["normalized"]["width"] in parse_width_buckets(args1.width_buckets)
                or s["normalized"]["width"] % 64 == 0
                for s in strips1
                if s.get("normalized")
            ),
            "normalized strips use fixed width buckets preserving aspect",
        )
        check(
            strip_by_id["r2:killer"]["nameCacheStatus"] == "hit"
            and raw_by_id["r2:killer"]["ocr"]["disposition"] == "reused_name_cache",
            "same name in different color reuses name-cache OCR without rerun",
        )
        check(
            report1["cache"]["ocrCalls"] == 5
            and report1["cache"]["ocrTasksTotal"] == 5,
            "OCR called only for unique new-cluster representatives (5 tasks)",
        )
        check(
            report1["cache"]["nameCacheHits"] >= 2
            and report1["cache"]["nameCacheMisses"] >= 5,
            "name-cache hit/miss counts populated",
        )
        check(
            report1["cache"]["representativeReductionRatio"] is not None
            and report1["cache"]["representativeReductionRatio"] > 0.3,
            "representative reduction ratio computed > 0",
        )
        check(
            raw_by_id["r1:victim"]["rawText"] == "Cinder4Z"
            and res_by_id["r1:victim"]["resolution"]["canonicalName"] == "Cinder42"
            and res_by_id["r1:victim"]["rawTextEcho"] == "Cinder4Z",
            "raw OCR misread preserved; roster resolution separate and fuzzy-tolerated",
        )
        check(
            raw_by_id["r3:killer"]["rawText"] == "K3str\u0435l7"
            and "cyrillic" in raw_by_id["r3:killer"]["textFlags"]
            and "l33t_digits" in raw_by_id["r3:killer"]["textFlags"]
            and "non_ascii_unicode" in raw_by_id["r3:killer"]["textFlags"]
            and "mixed_script" in raw_by_id["r3:killer"]["textFlags"]
            and res_by_id["r3:killer"]["resolution"]["status"] == "unresolved",
            "Cyrillic/l33t/Unicode raw text/flags preserved; unresolved without forced roster match",
        )
        check(
            "cid_or_replacement_char" in text_preservation_flags("Alder\ufffd7")
            and "l33t_digits" in text_preservation_flags("K3str\u0435l7"),
            "CID/replacement char and l33t preservation flags detected",
        )
        check(
            res_by_id["r5:killer"]["resolution"]["status"] == "ambiguous"
            and len(res_by_id["r5:killer"]["resolution"]["candidatePlayers"]) >= 2
            and raw_by_id["r5:killer"]["rawText"] == "Alder7 Brisk",
            "conflicting candidate texts flagged ambiguous instead of confidence-only pick",
        )
        check(
            strip_by_id["r6:killer"]["nameCacheStatus"] == "ambiguous"
            and strip_by_id["r6:killer"]["ocrDisposition"] == "skipped_ambiguous"
            and res_by_id["r6:killer"]["resolution"]["status"] == "unresolved"
            and res_by_id["r6:killer"]["resolution"]["reason"] == "name_image_cache_ambiguous",
            "near-identical duplicate names stay ambiguous and skip OCR",
        )
        check(
            strip_by_id["r4:killer"]["nameCacheStatus"] == "low_quality_skip"
            and strip_by_id["r4:killer"]["ocrDisposition"] == "skipped_low_quality"
            and res_by_id["r4:killer"]["resolution"]["status"] == "unresolved",
            "low-quality blank strip skips OCR and remains unresolved",
        )
        acc = report1["accuracy"]
        check(
            acc["provided"] is True
            and acc["overall"]["count"] == 6
            and acc["overall"]["rawExact"] == 5
            and abs(acc["overall"]["rawCerMean"] - (1.0 / 8.0) / 6.0) < 1e-4,
            "CER/exact-name accuracy computed for 6 ground-truth strips",
        )
        check(
            raw_by_id["r1:killer"]["timestampMs"] == 1001
            and raw_by_id["r1:killer"]["ocr"]["tier"] == "small"
            and raw_by_id["r1:killer"]["ocr"]["backend"] == "mock"
            and raw_by_id["r1:killer"]["crop"]["roleBox"] == row1_boxes["killer"],
            "raw records carry crop/timestamp/model/tier/backend metadata",
        )
        check(
            (eval_out / "strips.jsonl").is_file()
            and (eval_out / "ocr-raw.jsonl").is_file()
            and (eval_out / "resolved.jsonl").is_file()
            and (eval_out / "report.json").is_file()
            and (eval_out / "report.md").is_file()
            and (eval_out / "name-cache.json").is_file(),
            "all local artifacts emitted",
        )

        # Run 2: raw OCR cache reuse across a new session/segmentation selection,
        # with no mock/probe available (cache must cover all OCR).
        seg2_rows = [
            seg_row("r2-1", 1, row1_path, row1_boxes, 2001, session="sess-reuse"),
        ]
        seg2_path = tmp / "segmentation-reuse.jsonl"
        write_jsonl(seg2_path, seg2_rows)
        args2 = parse_args(
            [
                "--segmentation",
                str(seg2_path),
                "--out-dir",
                str(eval_out),
                "--tier",
                "small",
                "--backend",
                "mock",
                "--reuse-ocr",
                "--roster",
                str(tmp / "roster.json"),
            ]
        )
        report2 = evaluate(args2)
        metrics["run2Cache"] = report2["cache"]
        check(
            report2["cache"]["ocrCalls"] == 0
            and report2["cache"]["rawOcrCacheHitsThisRun"] == 3
            and report2["cache"]["ocrReusedRawCache"] == 3,
            "cached raw OCR reused across new segmentation/session without probe (3 hits, 0 calls)",
        )
        raw2 = [json.loads(l) for l in (eval_out / "ocr-raw.jsonl").read_text().splitlines() if l]
        raw2_by_id = {r["stripId"]: r for r in raw2}
        check(
            raw2_by_id["r2-1:victim"]["rawText"] == "Cinder4Z"
            and raw2_by_id["r2-1:victim"]["ocr"]["source"] == "raw_ocr_cache"
            and raw2_by_id["r2-1:victim"]["ocrStatus"] == "ok",
            "reused raw OCR preserves raw text and source metadata",
        )
        check(
            report2["cache"]["nameCacheHits"] == 0,
            "new session did not reuse prior-session name clusters",
        )

        # Run 3: name-cache reuse after crop-box shift (new strip digest) with
        # no mock/probe; all strips must match cached name clusters and reuse OCR.
        shifted_boxes = {
            role: (
                [box[0] + 1, box[1] + 1, box[2] + 1, box[3] + 1]
                if box
                else None
            )
            for role, box in row1_boxes.items()
        }
        seg3_rows = [seg_row("r1-shift", 1, row1_path, shifted_boxes, 3001, session="sess-1")]
        seg3_path = tmp / "segmentation-shift.jsonl"
        write_jsonl(seg3_path, seg3_rows)
        args3 = parse_args(
            [
                "--segmentation",
                str(seg3_path),
                "--out-dir",
                str(eval_out),
                "--tier",
                "small",
                "--backend",
                "mock",
                "--reuse-ocr",
                "--roster",
                str(tmp / "roster.json"),
            ]
        )
        report3 = evaluate(args3)
        metrics["run3Cache"] = report3["cache"]
        raw3 = [json.loads(l) for l in (eval_out / "ocr-raw.jsonl").read_text().splitlines() if l]
        raw3_by_id = {r["stripId"]: r for r in raw3}
        check(
            report3["cache"]["ocrCalls"] == 0
            and report3["cache"]["nameCacheHits"] == 3
            and report3["cache"]["ocrReusedNameCache"] == 3,
            "persisted name cache reuses OCR after crop-box shift (threshold/segmentation change)",
        )
        check(
            raw3_by_id["r1-shift:assister"]["rawText"] == "Brisk"
            and raw3_by_id["r1-shift:assister"]["ocr"]["source"] == "name_cache_hit"
            and raw3_by_id["r1-shift:assister"]["role"] == "assister",
            "name-cache OCR reuse retains role/raw metadata",
        )

        # Run 4: Stage 2 alias adapter + multi-assister vector preserved as distinct strips.
        multi_entries = [
            ("killer", "Alder7", (240, 240, 240)),
            ("assister", "Brisk", (240, 110, 90)),
            ("assister2", "Dune", (220, 200, 90)),
            ("victim", "Cinder42", (90, 150, 240)),
        ]
        multi_img, multi_boxes = _make_synthetic_row_frame(multi_entries)
        multi_path = images_dir / "row-multi.png"
        multi_img.save(multi_path)
        multi_digests = {
            role: _normalized_digest_for_box(multi_img, multi_boxes[role], base_ns)
            for role in ("killer", "assister", "assister2", "victim")
        }
        mock_multi = {
            "schema": MOCK_SCHEMA,
            "schemaVersion": 1,
            "responses": {
                multi_digests["killer"]: {"results": [{"text": "Alder7", "confidence": 0.95}]},
                multi_digests["assister"]: {"results": [{"text": "Brisk", "confidence": 0.91}]},
                multi_digests["assister2"]: {"results": [{"text": "Dune", "confidence": 0.89}]},
                multi_digests["victim"]: {"results": [{"text": "Cinder42", "confidence": 0.93}]},
            },
        }
        write_json(tmp / "mock-multi.json", mock_multi)

        def rect_wh(box):
            return {"x": box[0], "y": box[1], "w": box[2] - box[0], "h": box[3] - box[1]}

        def stage2_role(role_name, box, strip_name):
            return {
                "role": role_name,
                "present": True,
                "confidence": 0.9,
                "ambiguous": False,
                "ambiguityFlags": [],
                "rectRoi": rect_wh(box),
                "rectRow": rect_wh(box),
                "nameStripFile": strip_name,
            }

        stage2_row = {
            "schemaVersion": 1,
            "algoVersion": "killfeed-segmentation-v1",
            "stageBoundary": "stage2-row-content-split-no-ocr",
            "tool": "synthetic",
            "sessionId": "sess-multi",
            "frameId": 9,
            "rowId": 0,
            "slot": 0,
            "round": 3,
            "roundPhase": "live",
            "capturedAtMs": 4001,
            "roiCropPath": str(multi_path),
            "roiOrigin": {"x": 0, "y": 0},
            "rowRectLocal": {"x": 0, "y": 0, "w": 10, "h": 10},
            "rowMeta": {"confidence": 0.9},
            "layout": {
                "classification": "assisted_kill",
                "ambiguous": False,
                "ambiguityFlags": [],
                "warnings": ["icon_identity_ambiguous"],
                "assistCount": 2,
            },
            "icons": [{"rawIconId": "unknown_icon", "unknown": True}],
            "roles": {
                "killer": stage2_role("killer", multi_boxes["killer"], "killer.png"),
                "assisters": [
                    stage2_role("assister", multi_boxes["assister"], "assister0.png"),
                    stage2_role("assister", multi_boxes["assister2"], "assister1.png"),
                ],
                "victim": stage2_role("victim", multi_boxes["victim"], "victim.png"),
            },
        }
        multi_seg_path = tmp / "segmentation-multi.jsonl"
        write_jsonl(multi_seg_path, [stage2_row])
        multi_out = tmp / "out-multi"
        args4 = parse_args(
            [
                "--segmentation",
                str(multi_seg_path),
                "--out-dir",
                str(multi_out),
                "--tier",
                "small",
                "--backend",
                "mock",
                "--mock-ocr",
                str(tmp / "mock-multi.json"),
                "--roster",
                str(tmp / "roster.json"),
            ]
        )
        report4 = evaluate(args4)
        metrics["run4MultiAssister"] = {
            "cache": report4["cache"],
            "roleSemantics": report4["roleSemantics"],
        }
        raw4 = [json.loads(l) for l in (multi_out / "ocr-raw.jsonl").read_text().splitlines() if l]
        raw4_by_id = {r["stripId"]: r for r in raw4}
        strips4 = [json.loads(l) for l in (multi_out / "strips.jsonl").read_text().splitlines() if l]
        strips4_by_id = {s["stripId"]: s for s in strips4}
        base_id = "sess-multi:frame:9:row:0"
        check(
            report4["roleSemantics"]["multiAssisterStrips"] == 1
            and report4["roleSemantics"]["stripsByRole"].get("assister2") == 1
            and report4["roleSemantics"]["assisterIsNotKiller"] is True
            and report4["roleSemantics"]["assisterTreatedAsKillerCount"] == 0,
            "multi-assister vector preserved as distinct assister/assister2 strips",
        )
        check(
            f"{base_id}:killer" in raw4_by_id
            and f"{base_id}:assister" in raw4_by_id
            and f"{base_id}:assister2" in raw4_by_id
            and f"{base_id}:victim" in raw4_by_id
            and raw4_by_id[f"{base_id}:assister"]["rawText"] == "Brisk"
            and raw4_by_id[f"{base_id}:assister2"]["rawText"] == "Dune"
            and raw4_by_id[f"{base_id}:killer"]["rawText"] == "Alder7"
            and raw4_by_id[f"{base_id}:victim"]["rawText"] == "Cinder42",
            "all four multi-assister role strips OCR'd with distinct raw text",
        )
        check(
            raw4_by_id[f"{base_id}:assister2"]["roleGroup"] == "assister"
            and raw4_by_id[f"{base_id}:assister2"]["assisterIndex"] == 1
            and raw4_by_id[f"{base_id}:assister2"]["nameStripFile"] == "assister1.png"
            and raw4_by_id[f"{base_id}:assister2"]["timestampMs"] == 4001
            and raw4_by_id[f"{base_id}:assister2"]["unknownFlags"]
            and "icon_identity_ambiguous" in strips4_by_id[f"{base_id}:assister2"]["warnings"]
            and "unknown_icon_present" in strips4_by_id[f"{base_id}:assister2"]["unknownFlags"],
            "multi-assister strip keeps role metadata, nameStripFile, timestamp and unknowns",
        )
        check(
            report4["roleSemantics"]["rowsWithAssister"] == 1
            and report4["roleSemantics"]["assistsPayKillReward"] is False
            and report4["roleSemantics"]["economyInferred"] is False,
            "multi-assister row keeps assist semantics without economy inference",
        )

        # Schema validation checks.
        invalid_cases = [
            {"sessionId": "s", "rowId": "r", "image": str(row1_path), "roles": {}}
        ]
        for bad in invalid_cases:
            try:
                normalize_segmentation_row(bad, 0, tmp)
                bad_raised = False
            except InputError:
                bad_raised = True
            check(bad_raised, "schema validation rejects missing schemaVersion")
        try:
            normalize_segmentation_row(
                {
                    "schema": INPUT_SCHEMA_ID,
                    "schemaVersion": 2,
                    "sessionId": "s",
                    "rowId": "r",
                    "image": str(row1_path),
                    "roles": {"killer": {"box": [1, 1, 5, 5]}},
                },
                0,
                tmp,
            )
            bad_v = False
        except InputError:
            bad_v = True
        check(bad_v, "schema validation rejects unsupported schemaVersion")
        try:
            normalize_segmentation_row(
                {
                    "schema": INPUT_SCHEMA_ID,
                    "schemaVersion": 1,
                    "sessionId": "s",
                    "rowId": "r",
                    "image": str(row1_path),
                    "roles": {"killer": {"box": [5, 5, 2, 2]}},
                },
                0,
                tmp,
            )
            bad_box = False
        except InputError:
            bad_box = True
        check(bad_box, "schema validation rejects invalid role box")

        # Probe command construction (no execution, no models needed).
        cmd = build_probe_command(
            probe=Path("/vetted/ocr-probe"),
            det=Path("/vetted/PP-OCRv6_medium_det.mnn"),
            rec=Path("/vetted/PP-OCRv6_medium_rec.mnn"),
            charset=Path("/vetted/ppocr_keys_v6_medium.txt"),
            image=Path("/tmp/strip.png"),
            raw_out=Path("/tmp/strip.json"),
            threads=2,
            min_conf=0.15,
            preset="normal",
        )
        check(
            cmd[0] == "/vetted/ocr-probe"
            and "/vetted/PP-OCRv6_medium_rec.mnn" in cmd
            and "--mode" in cmd
            and "--json-out" in cmd,
            "probe command builder uses configured tier/models/backend options",
        )
        # Quarantined checkout guard.
        try:
            assert_not_quarantined(Path("/repo/prior-art/ocr-rs-unvetted/models"))
            guard_ok = False
        except InputError:
            guard_ok = True
        check(guard_ok, "quarantined ocr-rs-unvetted path is refused")

        # Mock response error / missing response handling.
        missing_digest = "0" * 64
        mock_backend = MockOcrBackend(tmp / "mock-ocr.json", base_ns)
        res_missing = mock_backend.recognize_batch(
            [{"taskId": "t1", "normalizedDigest": missing_digest, "stripId": "s"}]
        )
        check(
            res_missing["t1"]["error"] == "mock_response_missing",
            "mock backend reports missing digest without fabricating text",
        )

        if out_dir is not None:
            self_out = out_dir
            self_out.mkdir(parents=True, exist_ok=True)
            write_json(
                self_out / "self-test.json",
                {
                    "schema": SELF_TEST_SCHEMA,
                    "schemaVersion": 1,
                    "tool": TOOL_NAME,
                    "passed": sum(1 for ok, _ in checks if ok),
                    "failed": sum(1 for ok, _ in checks if not ok),
                    "checks": [{"label": label, "ok": ok} for ok, label in checks],
                    "metrics": metrics,
                },
            )

    passed = sum(1 for ok, _ in checks if ok)
    failed = [label for ok, label in checks if not ok]
    print(f"killfeed_ocr_eval self-test: {passed}/{len(checks)} passed")
    for label in failed:
        print(f"  FAIL: {label}")
    return 1 if failed else 0


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    ap = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    ap.add_argument("--segmentation", help="Stage 2A killfeed segmentation JSONL")
    ap.add_argument("--out-dir", default=None, help="Local output dir (default eval/vision/killfeed-ocr)")
    ap.add_argument("--roster", default=None, help="Roster JSON/JSONL for separate identity resolution")
    ap.add_argument("--ground-truth", default=None, help="Ground-truth name mapping JSON/JSONL for CER/exact accuracy")
    ap.add_argument("--name-cache", default=None, help="Name-image cache path (default <out-dir>/name-cache.json)")
    ap.add_argument("--reuse-ocr", action="store_true", help="Reuse cached raw OCR JSON and prior name-cache OCR payloads")
    ap.add_argument("--mock-ocr", default=None, help="Mock OCR responses JSON (for deterministic offline tests)")
    ap.add_argument("--probe", default=str(DEFAULT_PROBE), help="Pinned ocr-probe executable")
    ap.add_argument("--models-dir", default=str(DEFAULT_MODELS_DIR), help="Directory with pinned PP-OCRv6 models")
    ap.add_argument("--tier", default=DEFAULT_TIER, choices=TIERS, help="PP-OCRv6 tier (tiny|small|medium)")
    ap.add_argument("--backend", default=None, help="Backend label recorded in metadata/cache key (default mock or ocr-probe-mnn)")
    ap.add_argument("--threads", type=int, default=2, help="Probe threads")
    ap.add_argument("--min-conf", type=float, default=0.15, help="Probe min confidence")
    ap.add_argument("--preset", default="normal", choices=("normal", "fast"), help="Probe preset")
    ap.add_argument("--timeout", type=float, default=60.0, help="Per-strip probe timeout seconds")
    ap.add_argument("--ocr-height", type=int, default=DEFAULT_OCR_HEIGHT, help="Recognition strip height in px (default 48)")
    ap.add_argument("--strip-pad", type=int, default=2, help="Pixels added around role box before normalization")
    ap.add_argument(
        "--width-buckets",
        default=",".join(str(b) for b in DEFAULT_WIDTH_BUCKETS),
        help="Comma-separated fixed padded width buckets",
    )
    ap.add_argument("--match-threshold", type=float, default=nc.DEFAULT_MATCH_THRESHOLD if nc else 0.66)
    ap.add_argument("--new-threshold", type=float, default=nc.DEFAULT_NEW_THRESHOLD if nc else 0.58)
    ap.add_argument("--ambiguity-margin", type=float, default=nc.DEFAULT_AMBIGUITY_MARGIN if nc else 0.20)
    ap.add_argument("--shift-radius", type=int, default=nc.DEFAULT_SHIFT_RADIUS if nc else 1)
    ap.add_argument("--min-foreground-mass", type=float, default=0.5, help="Low-quality skip threshold")
    ap.add_argument("--low-conf-threshold", type=float, default=0.5, help="Low-confidence warning threshold")
    ap.add_argument("--candidate-margin", type=float, default=0.10, help="Close OCR candidate confidence margin warning")
    ap.add_argument("--fuzzy-threshold", type=float, default=0.80, help="Roster fuzzy match similarity threshold")
    ap.add_argument("--roster-ambiguity-margin", type=float, default=0.05, help="Top-2 roster candidate margin")
    ap.add_argument("--max-report-cases", type=int, default=200, help="Cap warning/unresolved cases embedded in report.json")
    ap.add_argument("--limit", type=int, default=None, help="Limit segmentation rows (smoke testing)")
    ap.add_argument("--self-test", action="store_true", help="Run deterministic synthetic/mocked self-test")
    args = ap.parse_args(argv)
    if args.backend is None:
        args.backend = "mock" if args.mock_ocr else "ocr-probe-mnn"
    return args


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    if args.self_test:
        return run_self_test(out_dir=Path(args.out_dir) if args.out_dir else None)
    if args.out_dir is None:
        args.out_dir = str(DEFAULT_OUT_DIR)
    try:
        report = evaluate(args)
    except InputError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2
    except RuntimeError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2
    cache = report["cache"]
    accuracy = report["accuracy"]
    print(
        f"killfeed_ocr_eval: strips={cache['stripsTotal']} clusters={cache['clustersTotal']} "
        f"nameCacheHits={cache['nameCacheHits']} ocrCalls={cache['ocrCalls']} "
        f"reduction={cache['representativeReductionRatio']} "
        f"unresolved={report['ocr']['unresolvedCount']} "
        f"accuracy={'n/a' if not accuracy.get('provided') else accuracy['overall']['rawExactAccuracy']}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
