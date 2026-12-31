#!/usr/bin/env python3
"""Adapter: Stage 2 `killfeed-segmentation-v1` rows -> OCR eval input rows.

The Stage 2 segmentation output (`eval/vision/killfeed-segmentation/rows.jsonl`,
`algoVersion: killfeed-segmentation-v1`) is a richer per-frame row record:
role boxes carry `rectRoi`/`rectRow`/`rectSource` rectangles, `nameStripFile`
references, ambiguity flags/confidence, and `roles.assisters` is a vector.
The Stage 2B OCR evaluation harness (`killfeed_ocr_eval.py`) consumes a
simpler `schema: killfeed-segmentation-v1` input contract with `roles.killer /
assister / victim` boxes in source-image pixels.

This module maps the former into the latter without dropping:

- role distinction (`killer`, each `assister` kept distinct, `victim`);
- multi-assister vectors (`assister`, `assister2`, ...; never collapsed);
- coordinates (ROI-local role boxes + ROI image path + origin) and
  `nameStripFile` references / row strip paths;
- timestamps (`capturedAtMs`), frame/session/round/slot metadata;
- unknown/ambiguous flags from the layout, roles and icons.

Local-only: Pillow is not required to adapt rows (only for the self-test
synthetic image).  No OCR, no network, no production runtime wiring.
"""
from __future__ import annotations

import argparse
import base64
import copy
import tempfile
import json
import sys
from pathlib import Path
from typing import Any

SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPT_DIR.parents[3]

INPUT_SCHEMA_ID = "killfeed-segmentation-v1"
STAGE2_ALGO_VERSION = "killfeed-segmentation-v1"
STAGE2_TOOL = "crates/engine/scripts/vision/killfeed_ocr_adapter.py"
ADAPTER_VERSION = "killfeed-ocr-adapter-v1"

BASE_ROLES = ("killer", "assister", "victim")


class AdapterError(Exception):
    """Deterministic Stage 2 -> OCR-eval adapter validation error."""


def is_stage2_row(raw: Any) -> bool:
    """Heuristic used by both CLI and the OCR harness alias path."""
    if not isinstance(raw, dict):
        return False
    if raw.get("schema") == INPUT_SCHEMA_ID and isinstance(raw.get("roles"), dict):
        # Already in the OCR eval input contract unless it is Stage 2 output
        # (Stage 2 has algoVersion/stageBoundary and no schema field).
        if raw.get("schema") == INPUT_SCHEMA_ID:
            return False
    if raw.get("algoVersion") == STAGE2_ALGO_VERSION:
        return True
    if raw.get("stageBoundary") == "stage2-row-content-split-no-ocr":
        return True
    roles = raw.get("roles")
    if isinstance(roles, dict):
        for role in roles.values():
            if isinstance(role, dict) and ("rectRoi" in role or "rectRow" in role):
                return True
        if isinstance(roles.get("assisters"), list):
            return True
    return False


def _rect_to_box(rect: Any) -> list[int] | None:
    if not isinstance(rect, dict):
        return None
    try:
        x = int(round(float(rect["x"])))
        y = int(round(float(rect["y"])))
        w = int(round(float(rect["w"])))
        h = int(round(float(rect["h"])))
    except (KeyError, TypeError, ValueError):
        return None
    if w <= 0 or h <= 0:
        return None
    return [x, y, x + w, y + h]


def _rect_copy(rect: Any) -> dict[str, int] | None:
    if not isinstance(rect, dict):
        return None
    try:
        out = {k: int(round(float(rect[k]))) for k in ("x", "y", "w", "h")}
    except (KeyError, TypeError, ValueError):
        return None
    return out


def _clean_flags(value: Any) -> list[str]:
    if value is None:
        return []
    if isinstance(value, str):
        return [value] if value else []
    if isinstance(value, list):
        return [str(v) for v in value if v is not None and str(v)]
    return [str(value)]


def adapt_stage2_role(
    raw_role: Any,
    role: str,
    *,
    assister_index: int | None = None,
    assister_count: int | None = None,
) -> dict[str, Any] | None:
    """Convert one Stage 2 role object into an OCR-eval role box object.

    Box coordinates are ROI-local (`rectRoi`) because the adapted row's
    `image` points at the Stage 2 `roiCropPath`.  All other rectangles,
    name-strip references and ambiguity metadata are retained as extras.
    """
    if not isinstance(raw_role, dict):
        return None
    rect_roi = raw_role.get("rectRoi")
    box = _rect_to_box(rect_roi)
    if box is None:
        # Stage 2 rows can have empty/incomplete role boxes; preserve the
        # role record as present-but-no-box rather than inventing coordinates.
        box = None
    if box is None and raw_role.get("present") is False:
        return None
    if box is None:
        return None
    out: dict[str, Any] = {
        "box": box,
        "confidence": raw_role.get("confidence"),
        "ambiguous": bool(raw_role.get("ambiguous", False)),
        "ambiguityFlags": _clean_flags(raw_role.get("ambiguityFlags")),
        "ambiguityReasons": _clean_flags(raw_role.get("ambiguityFlags")),
        "sourceRole": raw_role.get("role", role),
        "present": bool(raw_role.get("present", True)),
        "rectRoi": _rect_copy(rect_roi),
        "rectRow": _rect_copy(raw_role.get("rectRow")),
        "rectSource": _rect_copy(raw_role.get("rectSource")),
        "sourceFrame": _rect_copy(raw_role.get("sourceFrame")),
    }
    if isinstance(raw_role.get("nameStripFile"), str):
        out["nameStripFile"] = raw_role["nameStripFile"]
    if isinstance(raw_role.get("glyphComponents"), int):
        out["glyphComponents"] = raw_role["glyphComponents"]
    if role != out["sourceRole"]:
        out["role"] = role
    if assister_index is not None:
        out["assisterIndex"] = assister_index
    if assister_count is not None:
        out["assisterCount"] = assister_count
    return out


def collect_unknown_flags(raw: dict[str, Any], roles: dict[str, Any], icons: list[Any]) -> list[str]:
    flags: list[str] = []
    layout = raw.get("layout") if isinstance(raw.get("layout"), dict) else {}
    for w in _clean_flags(layout.get("ambiguityFlags")):
        if w not in flags:
            flags.append(w)
    for w in _clean_flags(layout.get("warnings")):
        if w and w not in flags:
            flags.append(w)
    role_map = raw.get("roles") if isinstance(raw.get("roles"), dict) else {}
    for key, raw_role in role_map.items():
        if key == "assisters" and isinstance(raw_role, list):
            items = raw_role
        elif isinstance(raw_role, dict):
            items = [raw_role]
        else:
            items = []
        for item in items:
            if not isinstance(item, dict):
                continue
            for f in _clean_flags(item.get("ambiguityFlags")):
                if f and f not in flags:
                    flags.append(f)
    if not roles.get("killer"):
        if "killer_missing" not in flags:
            flags.append("killer_missing")
    if not roles.get("victim"):
        if "victim_missing" not in flags:
            flags.append("victim_missing")
    unknown_icons = []
    for icon in icons:
        if not isinstance(icon, dict):
            continue
        if icon.get("unknown") or str(icon.get("rawIconId", "")).startswith("unknown"):
            rid = str(icon.get("rawIconId") or "unknown_icon")
            unknown_icons.append(rid)
    if unknown_icons and "unknown_icon_present" not in flags:
        flags.append("unknown_icon_present")
    if any(str(w).startswith("unknown_") or str(w).startswith("unmatched_") for w in flags):
        if "unknown_or_unmatched_token" not in flags:
            flags.append("unknown_or_unmatched_token")
    return flags


def adapt_segmentation_row(raw: Any, index: int = 0) -> dict[str, Any]:
    """Adapt one Stage 2 `killfeed-segmentation-v1` row to OCR eval input."""
    if not isinstance(raw, dict):
        raise AdapterError(f"row {index}: expected JSON object")
    if raw.get("schema") == INPUT_SCHEMA_ID and not is_stage2_row(raw):
        return copy.deepcopy(raw)
    if not is_stage2_row(raw):
        raise AdapterError(
            f"row {index}: not a Stage 2 killfeed-segmentation-v1 row "
            f"(algoVersion={raw.get('algoVersion')!r})"
        )
    session_raw = raw.get("sessionId")
    session_id = str(session_raw) if isinstance(session_raw, str) and session_raw else "default"
    frame_id = raw.get("frameId")
    source_row_id = raw.get("rowId")
    try:
        row_index = int(source_row_id) if source_row_id is not None else int(index)
    except (TypeError, ValueError):
        row_index = index
    row_id = f"{session_id}:frame:{frame_id}:row:{row_index}"
    image = raw.get("roiCropPath") or raw.get("imagePath") or raw.get("image")
    if not isinstance(image, str) or not image:
        raise AdapterError(f"row {index}: missing roiCropPath/imagePath")

    raw_roles = raw.get("roles") if isinstance(raw.get("roles"), dict) else {}
    killer = adapt_stage2_role(raw_roles.get("killer"), "killer")
    victim = adapt_stage2_role(raw_roles.get("victim"), "victim")
    assisters_raw: list[Any] = []
    if isinstance(raw_roles.get("assisters"), list):
        assisters_raw = raw_roles["assisters"]
    elif raw_roles.get("assister") is not None:
        assisters_raw = [raw_roles.get("assister")]
    adapted_assisters: list[dict[str, Any] | None] = []
    for idx, item in enumerate(assisters_raw):
        adapted_assisters.append(
            adapt_stage2_role(
                item,
                "assister",
                assister_index=idx,
                assister_count=len(assisters_raw),
            )
        )
    valid_assisters = [a for a in adapted_assisters if a is not None]

    roles: dict[str, Any] = {
        "killer": killer,
        "assister": valid_assisters[0] if valid_assisters else None,
        "victim": victim,
    }
    for idx, assister in enumerate(valid_assisters[1:], start=1):
        roles[f"assister{idx + 1}"] = assister
    roles["assisters"] = valid_assisters

    layout = raw.get("layout") if isinstance(raw.get("layout"), dict) else {}
    quality = raw.get("quality") if isinstance(raw.get("quality"), dict) else {}
    row_meta = raw.get("rowMeta") if isinstance(raw.get("rowMeta"), dict) else {}
    icons = raw.get("icons") if isinstance(raw.get("icons"), list) else []
    unknown_flags = collect_unknown_flags(raw, roles, icons)

    ambiguity_reasons = _clean_flags(layout.get("ambiguityFlags"))
    warnings: list[str] = []
    for w in _clean_flags(layout.get("warnings")):
        if w not in warnings:
            warnings.append(w)
    for flag in unknown_flags:
        if flag not in warnings:
            warnings.append(flag)
    # Preserve role ambiguity reasons at row level too (killer/assisters/victim).
    for role_obj in [killer, *valid_assisters, victim]:
        if not isinstance(role_obj, dict):
            continue
        for flag in _clean_flags(role_obj.get("ambiguityFlags")):
            tag = f"role_flag:{flag}"
            if tag not in warnings:
                warnings.append(tag)

    row_band = _rect_to_box(raw.get("rowRectLocal"))
    timestamp = raw.get("capturedAtMs")
    if not isinstance(timestamp, (int, float)) or isinstance(timestamp, bool):
        timestamp = None
    name_strip_files: dict[str, str] = {}
    if isinstance(killer, dict) and isinstance(killer.get("nameStripFile"), str):
        name_strip_files["killer"] = killer["nameStripFile"]
    for idx, assister in enumerate(valid_assisters):
        key = "assister" if idx == 0 else f"assister{idx + 1}"
        if isinstance(assister.get("nameStripFile"), str):
            name_strip_files[key] = assister["nameStripFile"]
    if isinstance(victim, dict) and isinstance(victim.get("nameStripFile"), str):
        name_strip_files["victim"] = victim["nameStripFile"]

    icon_summary = []
    for icon in icons:
        if not isinstance(icon, dict):
            continue
        icon_summary.append(
            {
                "rawIconId": icon.get("rawIconId"),
                "canonicalWeaponId": icon.get("canonicalWeaponId"),
                "iconClass": icon.get("iconClass"),
                "unknown": bool(icon.get("unknown", False)),
                "ambiguous": bool(icon.get("ambiguous", False)),
                "ambiguousWith": list(icon.get("ambiguousWith") or []),
                "roleHint": icon.get("roleHint"),
                "rectRoi": _rect_copy(icon.get("rectRoi")),
            }
        )

    out: dict[str, Any] = {
        "schema": INPUT_SCHEMA_ID,
        "schemaVersion": 1,
        "sessionId": session_id,
        "frameId": frame_id,
        "rowId": row_id,
        "rowIndex": row_index,
        "timestampMs": timestamp,
        "image": image,
        "coordinateSpace": "image",
        "imageOrigin": raw.get("roiOrigin"),
        "rowBand": row_band,
        "confidence": row_meta.get("confidence", layout.get("confidence")),
        "ambiguous": bool(layout.get("ambiguous", False)),
        "ambiguityReasons": ambiguity_reasons,
        "warnings": warnings,
        "unknownFlags": unknown_flags,
        "roles": roles,
        "nameStripFiles": name_strip_files,
        "rowStripPath": raw.get("rowStripPath"),
        "rowRectSource": _rect_copy(raw.get("rowRectSource")),
        "sourceMetadata": {
            "adapterVersion": ADAPTER_VERSION,
            "sourceTool": raw.get("tool"),
            "sourceAlgoVersion": raw.get("algoVersion"),
            "stageBoundary": raw.get("stageBoundary"),
            "sourceFrameId": frame_id,
            "sourceRowId": source_row_id,
            "slot": raw.get("slot"),
            "round": raw.get("round"),
            "roundPhase": raw.get("roundPhase"),
            "roiCropPath": raw.get("roiCropPath"),
            "roiOrigin": copy.deepcopy(raw.get("roiOrigin")),
            "sourceFrameSize": copy.deepcopy(raw.get("sourceFrameSize")),
            "rowStripPath": raw.get("rowStripPath"),
            "nameStripFiles": copy.deepcopy(name_strip_files),
            "layout": copy.deepcopy(layout),
            "quality": copy.deepcopy(quality),
            "rowMeta": copy.deepcopy(row_meta),
            "assistMarkerCount": len(raw.get("assistMarkers") or []),
            "icons": icon_summary,
            "unknownFlags": list(unknown_flags),
        },
    }
    return out


def adapt_rows(rows: list[Any]) -> tuple[list[dict[str, Any]], dict[str, Any]]:
    out: list[dict[str, Any]] = []
    seen: set[str] = set()
    multi_assister_rows = 0
    assister_vectors = 0
    unknowns = 0
    for idx, raw in enumerate(rows):
        adapted = adapt_segmentation_row(raw, idx)
        if adapted["rowId"] in seen:
            raise AdapterError(f"row {idx}: duplicate adapted rowId {adapted['rowId']}")
        seen.add(adapted["rowId"])
        roles = adapted.get("roles") or {}
        raw_assisters = roles.get("assisters") or []
        if isinstance(raw_assisters, list):
            assister_vectors += 1
            if len(raw_assisters) > 1:
                multi_assister_rows += 1
        if adapted.get("unknownFlags"):
            unknowns += 1
        out.append(adapted)
    summary = {
        "schema": "killfeed-ocr-adapter-v1",
        "schemaVersion": 1,
        "tool": STAGE2_TOOL,
        "inputRows": len(rows),
        "adaptedRows": len(out),
        "multiAssisterRows": multi_assister_rows,
        "rowsWithAssisterVector": assister_vectors,
        "rowsWithUnknownOrAmbiguousFlags": unknowns,
    }
    return out, summary


def load_rows(path: Path) -> list[Any]:
    rows: list[Any] = []
    for idx, line in enumerate(path.read_text(encoding="utf-8").splitlines()):
        line = line.strip()
        if not line:
            continue
        try:
            rows.append(json.loads(line))
        except json.JSONDecodeError as exc:
            raise AdapterError(f"line {idx + 1}: invalid JSON: {exc}") from exc
    return rows


def write_jsonl(path: Path, rows: list[dict[str, Any]]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8") as fh:
        for row in rows:
            fh.write(json.dumps(row, ensure_ascii=False, sort_keys=True) + "\n")


def run_self_test() -> int:
    checks: list[tuple[bool, str]] = []

    def check(cond: bool, label: str) -> None:
        checks.append((bool(cond), label))

    # Synthetic redacted row: one killer, two assisters, one victim.
    raw = {
        "schemaVersion": 1,
        "algoVersion": STAGE2_ALGO_VERSION,
        "stageBoundary": "stage2-row-content-split-no-ocr",
        "tool": "killfeed_segment.py",
        "sessionId": "synthetic-session",
        "frameId": 42,
        "capturedAtMs": 1700000000042,
        "rowId": 0,
        "slot": 1,
        "round": 7,
        "roundPhase": "live",
        "roiCropPath": "synthetic/roi.png",
        "roiOrigin": {"x": 871, "y": 37},
        "rowRectLocal": {"x": 10, "y": 4, "w": 180, "h": 22},
        "rowRectSource": {"x": 881, "y": 41, "w": 180, "h": 22},
        "rowStripPath": "synthetic/row-strip.png",
        "rowMeta": {"confidence": 0.88, "quality": "high"},
        "layout": {
            "classification": "assisted_kill",
            "ambiguous": True,
            "ambiguityFlags": ["icon_identity_ambiguous"],
            "warnings": ["icon_identity_ambiguous", "unknown_separator_icon", "unmatched_icon_blob"],
            "assistCount": 2,
        },
        "quality": {"rowQuality": "high"},
        "icons": [
            {"rawIconId": "unknown_icon", "unknown": True, "ambiguous": True, "ambiguousWith": ["knife"]}
        ],
        "roles": {
            "killer": {
                "role": "killer",
                "present": True,
                "confidence": 0.95,
                "ambiguous": False,
                "ambiguityFlags": [],
                "rectRoi": {"x": 12, "y": 7, "w": 30, "h": 8},
                "rectRow": {"x": 2, "y": 3, "w": 30, "h": 8},
                "rectSource": {"x": 883, "y": 44, "w": 30, "h": 8},
                "nameStripFile": "synthetic/killer.png",
                "glyphComponents": 6,
            },
            "assisters": [
                {
                    "role": "assister",
                    "present": True,
                    "confidence": 0.9,
                    "ambiguous": False,
                    "ambiguityFlags": [],
                    "rectRoi": {"x": 50, "y": 7, "w": 24, "h": 8},
                    "rectRow": {"x": 40, "y": 3, "w": 24, "h": 8},
                    "nameStripFile": "synthetic/assister0.png",
                },
                {
                    "role": "assister",
                    "present": True,
                    "confidence": 0.8,
                    "ambiguous": True,
                    "ambiguityFlags": ["single_narrow_glyph"],
                    "rectRoi": {"x": 80, "y": 7, "w": 20, "h": 8},
                    "rectRow": {"x": 70, "y": 3, "w": 20, "h": 8},
                    "nameStripFile": "synthetic/assister1.png",
                },
            ],
            "victim": {
                "role": "victim",
                "present": True,
                "confidence": 0.85,
                "ambiguous": False,
                "ambiguityFlags": [],
                "rectRoi": {"x": 120, "y": 7, "w": 34, "h": 8},
                "rectRow": {"x": 110, "y": 3, "w": 34, "h": 8},
                "nameStripFile": "synthetic/victim.png",
            },
        },
    }
    adapted = adapt_segmentation_row(raw)
    roles = adapted["roles"]
    check(adapted["schema"] == INPUT_SCHEMA_ID, "adapter emits schema killfeed-segmentation-v1")
    check(adapted["sessionId"] == "synthetic-session", "sessionId preserved")
    check(adapted["rowId"] == "synthetic-session:frame:42:row:0", "deterministic unique rowId")
    check(adapted["timestampMs"] == 1700000000042, "capturedAtMs mapped to timestampMs")
    check(adapted["image"] == "synthetic/roi.png", "roiCropPath mapped to image")
    check(adapted["coordinateSpace"] == "image", "coordinates are image/ROI-local")
    check(adapted["rowBand"] == [10, 4, 190, 26], "rowRectLocal mapped to rowBand [x0,y0,x1,y1]")
    check(adapted["roles"]["killer"]["box"] == [12, 7, 42, 15], "killer rectRoi mapped to box")
    check(adapted["roles"]["assister"]["box"] == [50, 7, 74, 15], "first assister mapped distinctly")
    check("assister2" in adapted["roles"], "second assister preserved as separate key")
    check(adapted["roles"]["assister2"]["box"] == [80, 7, 100, 15], "second assister box preserved")
    check(
        len(adapted["roles"]["assisters"]) == 2
        and adapted["roles"]["assisters"][1]["assisterIndex"] == 1
        and adapted["roles"]["assisters"][1]["assisterCount"] == 2,
        "assister vector order/index/count preserved",
    )
    check(
        adapted["roles"]["killer"]["nameStripFile"] == "synthetic/killer.png"
        and adapted["roles"]["assister"]["nameStripFile"] == "synthetic/assister0.png"
        and adapted["roles"]["assister2"]["nameStripFile"] == "synthetic/assister1.png"
        and adapted["roles"]["victim"]["nameStripFile"] == "synthetic/victim.png",
        "name strip paths preserved per role",
    )
    check(
        adapted["nameStripFiles"]["assister2"] == "synthetic/assister1.png",
        "nameStripFiles map preserves all roles",
    )
    check(adapted["ambiguous"] is True and adapted["ambiguityReasons"] == ["icon_identity_ambiguous"], "row ambiguity preserved")
    check(
        "unknown_separator_icon" in adapted["unknownFlags"]
        and "unknown_icon_present" in adapted["unknownFlags"]
        and "unknown_or_unmatched_token" in adapted["unknownFlags"]
        and "unknown_icon" in adapted["sourceMetadata"]["icons"][0]["rawIconId"],
        "unknown/unmatched flags and icon records preserved",
    )
    check(
        adapted["sourceMetadata"]["slot"] == 1
        and adapted["sourceMetadata"]["round"] == 7
        and adapted["sourceMetadata"]["roundPhase"] == "live"
        and adapted["sourceMetadata"]["layout"]["classification"] == "assisted_kill",
        "frame/session/round/slot/layout metadata preserved",
    )

    # Missing role/incomplete row kept as null roles plus missing flags.
    raw_missing = copy.deepcopy(raw)
    raw_missing["frameId"] = 43
    raw_missing["rowId"] = 1
    raw_missing["roles"] = {
        "killer": None,
        "assisters": [],
        "victim": {
            "role": "victim",
            "present": True,
            "rectRoi": {"x": 120, "y": 7, "w": 34, "h": 8},
            "nameStripFile": "synthetic/victim.png",
        },
    }
    raw_missing["layout"] = {"classification": "victim_only_unattributed", "ambiguous": False, "warnings": []}
    adapted_missing = adapt_segmentation_row(raw_missing)
    check(
        adapted_missing["roles"]["killer"] is None
        and adapted_missing["roles"]["assister"] is None
        and adapted_missing["roles"]["victim"]["box"] == [120, 7, 154, 15]
        and "killer_missing" in adapted_missing["unknownFlags"],
        "missing killer/assister preserved as null, victim preserved",
    )

    # Adapting rows list summary counters.
    rows_out, summary = adapt_rows([raw, raw_missing])
    check(
        len(rows_out) == 2
        and summary["multiAssisterRows"] == 1
        and summary["rowsWithUnknownOrAmbiguousFlags"] == 2,
        "batch adapter summary counts multi-assister/unknown rows",
    )

    # Pass-through for rows already in shared input contract.
    passthrough = {
        "schema": INPUT_SCHEMA_ID,
        "schemaVersion": 1,
        "sessionId": "s",
        "frameId": 1,
        "rowId": "r",
        "image": "x.png",
        "roles": {"killer": {"box": [1, 1, 5, 5]}, "assister": None, "victim": {"box": [8, 1, 12, 5]}},
    }
    check(adapted is not None and adapt_segmentation_row(passthrough)["rowId"] == "r", "input-contract passthrough")

    # Harness alias path: adapter output can be normalized by killfeed_ocr_eval.
    try:
        import killfeed_ocr_eval as eval_mod  # type: ignore

        with tempfile.TemporaryDirectory(prefix="ggsc-kf-adapter-") as tmp_str:
            tmp_img = Path(tmp_str) / "roi.png"
            tmp_img.write_bytes(
                base64.b64decode(
                    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR4nGNgYAAAAAMAASsJTYQAAAAASUVORK5CYII="
                )
            )
            norm = eval_mod.normalize_segmentation_row(
                {
                    **adapted,
                    "image": str(tmp_img),
                },
                0,
                Path(tmp_str),
            )
            check(
                norm["roles"]["killer"] is not None
                and norm["roles"]["assister"] is not None
                and "assister2" in norm["roles"]
                and norm["roles"]["assister2"]["box"] == [80, 7, 100, 15]
                and norm["timestampMs"] == 1700000000042,
                "harness normalization keeps killer/assister/assister2/victim distinct",
            )
            raw_with_img = copy.deepcopy(raw)
            raw_with_img["roiCropPath"] = str(tmp_img)
            direct = eval_mod.normalize_segmentation_row(
                raw_with_img, 0, Path(tmp_str)
            )
            check(
                direct["rowId"] == adapted["rowId"]
                and direct["roles"]["assister2"]["box"] == [80, 7, 100, 15]
                and direct["unknownFlags"] == adapted["unknownFlags"],
                "harness auto-adapts raw Stage 2 rows via alias adapter",
            )
    except ImportError:
        check(False, "could import killfeed_ocr_eval for alias integration")

    passed = sum(1 for ok, _ in checks if ok)
    failed = [label for ok, label in checks if not ok]
    print(f"killfeed_ocr_adapter self-test: {passed}/{len(checks)} passed")
    for label in failed:
        print(f"  FAIL: {label}")
    return 1 if failed else 0


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--segmentation", help="Stage 2 rows.jsonl input")
    ap.add_argument("--output", help="Adapted OCR eval input JSONL path")
    ap.add_argument("--summary", help="Optional adapter summary JSON path")
    ap.add_argument("--self-test", action="store_true", help="Run synthetic/redacted adapter self-test")
    args = ap.parse_args(argv)
    if args.self_test:
        return run_self_test()
    if not args.segmentation or not args.output:
        ap.error("--segmentation and --output are required (or use --self-test)")
    try:
        rows = load_rows(Path(args.segmentation))
        adapted, summary = adapt_rows(rows)
        write_jsonl(Path(args.output), adapted)
        if args.summary:
            summary_path = Path(args.summary)
            summary_path.parent.mkdir(parents=True, exist_ok=True)
            summary_path.write_text(json.dumps(summary, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    except AdapterError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2
    print(
        f"killfeed_ocr_adapter: rows={summary['adaptedRows']} "
        f"multiAssisterRows={summary['multiAssisterRows']} "
        f"unknownOrAmbiguousRows={summary['rowsWithUnknownOrAmbiguousFlags']}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
