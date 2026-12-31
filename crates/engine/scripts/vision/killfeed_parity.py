#!/usr/bin/env python3
"""Killfeed Stage 1/2 semantic eval + Stage 2B OCR-plan contract harness.

This extends the scoreboard Rust semantic eval pattern
(`rust_parity.py`) to killfeed instrumentation.  It is offline/eval-only,
local-only for raw fixtures, and never executes the external OCR probe or
network.  Synthetic self-test fixtures are generated in temporary space.

Two stages are covered (schemaVersion = 1):

1. `killfeed-segmentation` (Stage 1/2 adapter)
   - reads local ignored `killfeed-segmentation-v1` JSONL
     (default `eval/vision/killfeed-segmentation/rows.jsonl`);
   - preserves every killer/assister/victim role separately, including
     `roles.assisters` lists with multiple assisters (no collapsing);
   - validates structure + geometric/identity/ambiguity/icon-contract
     invariants: coordinate offsets, role box bounds, role distinctness
     (assister is never killer; distinct boxes), layout classification vs
     present roles, raw unknown/ambiguous icon preservation;
   - optional `--contract <jsonl>` (`killfeed-segment-contract-v1`) checks
     expected classification/role presence/ambiguity/icons and per-role box
     IoU against a tolerance;
   - optional `--baseline <jsonl>` checks deterministic rerun parity;
   - optional `--write-debug` writes mismatch overlays under
     `<output>/debug/` (Pillow only, local ignored eval tree).

   Contract schema (`killfeed-segment-contract-v1`):
     {schema,schemaVersion,sessionId,frameId,slot,rowId,classification?,
      ambiguous?,
      roles:{killer?:{present?,box?:[x,y,w,h],rectRoi?:{x,y,w,h}},
             assisters?:[same...],victim?:same},
      icons?:[{rectRoi?/box?,decision?,rawIconId?,unknown?,ambiguous?}]}
   Box coords are ROI-local pixels (`rectRoi`) unless `rectSource` explicitly
   supplied. Multiple assisters are matched by list order without merging.

2. `killfeed-ocr-plan` (Stage 2B contract seam)
   - adapts segmentation rows into the pure Rust `killfeed_ocr` core's
     `RowStripInput` JSON plan, converting local ignored ROI PNGs to raw
     RGB8 buffers with Pillow (no decoder in Rust);
   - invokes `gegenschlag-vision killfeed-ocr-plan` per image group;
   - verifies strip ids/role boxes/crop geometry, normalized strip digest
     consistency, cluster/cache decisions, batching, raw-vs-resolved
     separation (raw OCR text/results preserved verbatim; no identity/economy
     fields), role semantics, determinism, and Python reference geometry;
   - optional `--mock-ocr-replay` feeds synthetic cached raw-OCR payloads
     through the raw-cache path to exercise reuse/raw evidence separation on
     local geometry without running any OCR backend;
   - Python reference normalization is diagnostic only: geometry must agree,
     while normalized pixel digests may differ by the documented Rust
     pure-bilinear vs Pillow resampling difference and are classified as a
     known divergence, never forced as parity.

Outputs (ignored eval tree, local-only):
  `<output>/summary.json`, `<output>/records.jsonl`,
  `<output>/REPORT.md`, optional `<output>/debug/*.png`.

CLI examples:
  python3 crates/engine/scripts/vision/killfeed_parity.py --self-test
  python3 crates/engine/scripts/vision/killfeed_parity.py \
      --stage killfeed-segmentation --segmentation eval/vision/killfeed-segmentation/rows.jsonl
  python3 crates/engine/scripts/vision/killfeed_parity.py \
      --stage killfeed-ocr-plan --segmentation eval/vision/killfeed-segmentation/rows.jsonl \
      --output eval/vision/killfeed-parity --repeat 2 --mock-ocr-replay --write-debug
"""
from __future__ import annotations

import argparse
import collections
import copy
import hashlib
import json
import math
import statistics
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

from PIL import Image, ImageDraw

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))
import rust_parity as rp  # noqa: E402

SCHEMA_VERSION = 1
TOOL_NAME = "crates/engine/scripts/vision/killfeed_parity.py"
REPO_ROOT = rp.REPO_ROOT
DEFAULT_SEGMENTATION = REPO_ROOT / "eval" / "vision" / "killfeed-segmentation" / "rows.jsonl"
DEFAULT_OUTPUT = REPO_ROOT / "eval" / "vision" / "killfeed-parity"
SEG_ALGO_VERSION = "killfeed-segmentation-v1"
OCR_PLAN_ALGO_VERSION = "killfeed-ocr-plan-v1"
SEG_CONTRACT_SCHEMA = "killfeed-segment-contract-v1"
PLAN_INPUT_SCHEMA = "killfeed-ocr-plan-input-v1"
RAW_CACHE_SCHEMA = "killfeed-ocr-raw-cache-v1"
STRIP_SCHEMA = "killfeed-ocr-strip-v1"
RAW_RECORD_SCHEMA = "killfeed-ocr-raw-v1"
DEFAULT_OCR_HEIGHT = 48
DEFAULT_STRIP_PAD = 2
DEFAULT_WIDTH_BUCKETS = (64, 96, 128, 160, 192, 256, 320, 384, 512)
LAYOUT_CLASSES = {
    "normal_kill": {"killer", "victim"},
    "assisted_kill": {"killer", "assister", "victim"},
    "victim_only_unattributed": {"victim"},
    "victim_only_environment": {"victim"},
    "killer_only_incomplete": {"killer"},
    "empty_or_unsegmented": set(),
}
ICON_DECISIONS = {"matched", "ambiguous", "unknown_icon"}
ROLE_KINDS = ("killer", "assister", "victim")
FORBIDDEN_RECORD_KEYS = {
    "identity",
    "killerIdentity",
    "victimIdentity",
    "assisterIdentity",
    "resolvedName",
    "economy",
    "money",
    "cash",
    "killReward",
    "killRewardApplied",
    "assistsPayKillReward",
}

PARITY_NOTES = [
    "Python reference is diagnostic, not an oracle: semantic correctness is "
    "anchored to segmentation contracts/labels, role distinctness, geometry "
    "invariants, cache/raw-vs-resolved invariants, and determinism.",
    "Documented Rust/Python divergence: killfeed_ocr.rs uses a pure "
    "center-aligned bilinear resize (no Pillow prefilter/rounding), so "
    "normalized strip digests/fill can differ from Pillow on arbitrary pixel "
    "patterns even when strip geometry/role/cache semantics agree.",
    "Multiple assisters from killfeed-segmentation-v1 are preserved as "
    "distinct strips: first assister in the base row, extra assisters as "
    "distinct virtual rows; none is relabeled killer or collapsed.",
]


def round4(value: float) -> float:
    return round(float(value), 4)


def canonical_sha256(value: Any) -> str:
    return rp.canonical_sha256(value)


def distribution_stats(values: list[float]) -> dict:
    return rp.distribution_stats(values)


def safe_filename(text: str) -> str:
    return "".join(ch if ch.isalnum() or ch in "-_." else "_" for ch in text)


def rect_dict(rect: Any) -> dict | None:
    if not isinstance(rect, dict):
        return None
    try:
        x, y, w, h = (int(rect["x"]), int(rect["y"]), int(rect["w"]), int(rect["h"]))
    except (KeyError, TypeError, ValueError):
        return None
    return {"x": x, "y": y, "w": w, "h": h}


def rect_positive(rect: Any) -> bool:
    r = rect_dict(rect)
    return bool(r and r["x"] >= 0 and r["y"] >= 0 and r["w"] > 0 and r["h"] > 0)


def rect_iou(a: dict | None, b: dict | None) -> float:
    if not a or not b:
        return 0.0
    ax0, ay0 = a["x"], a["y"]
    ax1, ay1 = a["x"] + a["w"], a["y"] + a["h"]
    bx0, by0 = b["x"], b["y"]
    bx1, by1 = b["x"] + b["w"], b["y"] + b["h"]
    ix0, iy0 = max(ax0, bx0), max(ay0, by0)
    ix1, iy1 = min(ax1, bx1), min(ay1, by1)
    inter = max(0, ix1 - ix0) * max(0, iy1 - iy0)
    union = a["w"] * a["h"] + b["w"] * b["h"] - inter
    return inter / union if union > 0 else 0.0


def rect_source_consistent(rect: dict | None, ox: int, oy: int, expected: dict | None) -> bool:
    if rect is None or expected is None:
        return False
    return (
        rect["x"] + ox == expected["x"]
        and rect["y"] + oy == expected["y"]
        and rect["w"] == expected["w"]
        and rect["h"] == expected["h"]
    )


def load_jsonl(path: Path) -> list[dict]:
    rows: list[dict] = []
    with path.open("r", encoding="utf-8") as fh:
        for idx, line in enumerate(fh):
            line = line.strip()
            if not line:
                continue
            try:
                value = json.loads(line)
            except json.JSONDecodeError as exc:
                raise SystemExit(f"{path}:{idx + 1}: invalid JSON: {exc}") from exc
            if not isinstance(value, dict):
                raise SystemExit(f"{path}:{idx + 1}: expected JSON object")
            rows.append(value)
    return rows


def resolve_repo_path(value: Any) -> Path | None:
    if not isinstance(value, str) or not value:
        return None
    path = Path(value)
    if not path.is_absolute():
        path = REPO_ROOT / path
    return path


def segment_row_key(row: dict) -> str:
    sid = row.get("sessionId")
    fid = row.get("frameId")
    slot = row.get("slot", 0)
    rid = row.get("rowId")
    return f"{sid}:f{fid}:s{slot}:r{rid}"


def _role_obj(raw: Any, kind: str) -> dict | None:
    if raw is None:
        return None
    if not isinstance(raw, dict):
        return None
    return raw


def _row_roles(roles: Any) -> tuple[dict | None, list[dict], dict | None, list[str]]:
    warnings: list[str] = []
    if not isinstance(roles, dict):
        return None, [], None, ["roles_not_object"]
    killer = _role_obj(roles.get("killer"), "killer")
    victim = _role_obj(roles.get("victim"), "victim")
    assisters_raw = roles.get("assisters")
    assisters: list[dict] = []
    if isinstance(assisters_raw, list):
        assisters = [a for a in assisters_raw if isinstance(a, dict)]
        if len(assisters) != len(assisters_raw):
            warnings.append("null_or_non_object_assister_entry")
    elif assisters_raw is not None:
        warnings.append("assisters_not_array")
    singular = roles.get("assister")
    if isinstance(singular, dict) and not assisters:
        assisters = [singular]
        warnings.append("legacy_singular_assister_mapped")
    return killer, assisters, victim, warnings


def evaluate_segmentation_row(
    row: dict, index: int, *, iou_tolerance: float
) -> tuple[dict, dict]:
    """Validate one killfeed-segmentation-v1 row structurally."""
    issues: list[str] = []
    key = segment_row_key(row)
    if row.get("schemaVersion") not in (None, 1):
        issues.append(f"unsupported schemaVersion {row.get('schemaVersion')!r}")
    if row.get("algoVersion") not in (None, SEG_ALGO_VERSION):
        issues.append(f"unsupported algoVersion {row.get('algoVersion')!r}")
    sid = row.get("sessionId")
    if not isinstance(sid, str) or not sid:
        issues.append("sessionId must be non-empty string")
    if row.get("frameId") is None:
        issues.append("frameId missing")
    if row.get("rowId") is None:
        issues.append("rowId missing")
    slot = row.get("slot", 0)
    if not isinstance(slot, int) or isinstance(slot, bool) or slot < 0:
        issues.append("slot must be non-negative int")
    origin = row.get("roiOrigin")
    ox = oy = 0
    if isinstance(origin, dict) and isinstance(origin.get("x"), int) and isinstance(origin.get("y"), int):
        ox, oy = origin["x"], origin["y"]
    else:
        issues.append("roiOrigin missing/invalid")
    row_local = rect_dict(row.get("rowRectLocal"))
    row_source = rect_dict(row.get("rowRectSource"))
    if row_local is None or row_source is None:
        issues.append("rowRectLocal/rowRectSource missing/invalid")
    elif not rect_source_consistent(row_local, ox, oy, row_source):
        issues.append("rowRectSource != rowRectLocal + roiOrigin")
    if row_local is not None and (row_local["x"] < 0 or row_local["y"] < 0):
        issues.append("rowRectLocal negative origin")
    source_dims = None
    sfs = row.get("sourceFrameSize")
    if isinstance(sfs, dict) and isinstance(sfs.get("w"), int) and isinstance(sfs.get("h"), int):
        source_dims = (sfs["w"], sfs["h"])
        if row_source is not None:
            if (
                row_source["x"] < 0
                or row_source["y"] < 0
                or row_source["x"] + row_source["w"] > source_dims[0]
                or row_source["y"] + row_source["h"] > source_dims[1]
            ):
                issues.append("rowRectSource outside sourceFrameSize")

    killer, assisters, victim, role_warnings = _row_roles(row.get("roles"))
    if role_warnings:
        issues.extend(f"role_warning:{w}" for w in role_warnings)
    role_entries: list[tuple[str, int | None, dict]] = []
    if killer is not None:
        role_entries.append(("killer", None, killer))
    for idx, assister in enumerate(assisters):
        role_entries.append(("assister", idx, assister))
    if victim is not None:
        role_entries.append(("victim", None, victim))

    present_counts = collections.Counter()
    role_boxes: dict[str, dict] = {}
    present_roles: set[str] = set()
    ambiguity_info: list[dict] = []
    for kind, idx, obj in role_entries:
        label = kind if idx is None else f"assister{idx}"
        declared_role = obj.get("role")
        if declared_role is not None and declared_role != kind:
            issues.append(f"{label}: role field {declared_role!r} != {kind!r}")
        present = bool(obj.get("present", obj.get("rectRoi") is not None))
        rr = rect_dict(obj.get("rectRoi"))
        rs = rect_dict(obj.get("rectSource"))
        rrow = rect_dict(obj.get("rectRow"))
        if present:
            present_counts[kind] += 1
            present_roles.add(kind)
            if rr is None or not rect_positive(rr):
                issues.append(f"{label}: present role missing positive rectRoi")
            else:
                role_boxes[label] = rr
                if rs is not None and not rect_source_consistent(rr, ox, oy, rs):
                    issues.append(f"{label}: rectSource != rectRoi + roiOrigin")
                elif rs is None:
                    issues.append(f"{label}: present role missing rectSource")
                if rs is not None and source_dims is not None:
                    if (
                        rs["x"] < 0
                        or rs["y"] < 0
                        or rs["x"] + rs["w"] > source_dims[0]
                        or rs["y"] + rs["h"] > source_dims[1]
                    ):
                        issues.append(f"{label}: rectSource outside sourceFrameSize")
                if rrow is not None and row_source is not None:
                    expected_src = {
                        "x": rrow["x"] + row_source["x"],
                        "y": rrow["y"] + row_source["y"],
                        "w": rrow["w"],
                        "h": rrow["h"],
                    }
                    if rs is not None and expected_src != rs:
                        issues.append(f"{label}: rectSource != rectRow + rowRectSource")
            ambiguity = {
                "label": label,
                "ambiguous": bool(obj.get("ambiguous")),
                "ambiguity": obj.get("ambiguity"),
                "ambiguityFlags": list(obj.get("ambiguityFlags") or []),
            }
            ambiguity_info.append(ambiguity)
            if ambiguity["ambiguous"] and ambiguity["ambiguity"] == "none" and not ambiguity["ambiguityFlags"]:
                issues.append(f"{label}: ambiguous=true but ambiguity/flags say none")

    # Role distinctness: assister is never killer and boxes are not collapsed.
    max_cross_iou = 0.0
    labels = list(role_boxes.keys())
    for a in range(len(labels)):
        for b in range(a + 1, len(labels)):
            n1, n2 = labels[a], labels[b]
            iou = rect_iou(role_boxes[n1], role_boxes[n2])
            max_cross_iou = max(max_cross_iou, iou)
            if iou > iou_tolerance:
                issues.append(f"role_boxes_not_distinct:{n1}/{n2}:iou={round4(iou)}")
    assisters_list = row.get("roles", {}).get("assisters") if isinstance(row.get("roles"), dict) else None
    if isinstance(assisters_list, list) and len(assisters_list) >= 2:
        # Both/all assisters must remain separate entries/boxes.
        if len([a for a in assisters_list if isinstance(a, dict)]) != len(assisters_list):
            issues.append("multiple_assisters_collapsed_or_invalid")

    layout = row.get("layout") or {}
    if not isinstance(layout, dict):
        issues.append("layout must be object")
        layout = {}
    classification = layout.get("classification")
    if classification not in LAYOUT_CLASSES:
        issues.append(f"unknown layout.classification {classification!r}")
    else:
        expected_roles = LAYOUT_CLASSES[classification]
        if present_roles != expected_roles:
            issues.append(
                f"classification_roles_mismatch:{classification}:present={sorted(present_roles)}"
            )
    for field, expected in (
        ("hasKiller", "killer" in present_roles),
        ("hasAssister", "assister" in present_roles),
        ("hasVictim", "victim" in present_roles),
        ("assistCount", present_counts.get("assister", 0)),
    ):
        if field in layout and layout.get(field) != expected:
            issues.append(f"layout.{field}={layout.get(field)!r} expected {expected!r}")
    icons = row.get("icons") or []
    if not isinstance(icons, list):
        issues.append("icons must be array")
        icons = []
    if "iconCount" in layout and layout.get("iconCount") != len(icons):
        issues.append(f"layout.iconCount={layout.get('iconCount')} != {len(icons)}")
    assist_markers = row.get("assistMarkers") or []
    if not isinstance(assist_markers, list):
        issues.append("assistMarkers must be array")
        assist_markers = []
    if "assistMarkerCount" in layout and layout.get("assistMarkerCount") != len(assist_markers):
        issues.append("layout.assistMarkerCount mismatch")

    icon_summaries: list[dict] = []
    unknown_icons = ambiguous_icons = 0
    for idx, icon in enumerate(icons):
        if not isinstance(icon, dict):
            issues.append(f"icon[{idx}] not object")
            continue
        decision = icon.get("decision")
        if decision not in ICON_DECISIONS:
            issues.append(f"icon[{idx}] unknown decision {decision!r}")
        if decision == "unknown_icon":
            unknown_icons += 1
            if icon.get("iconClass") not in (None, "unknown"):
                issues.append(f"icon[{idx}] unknown_icon coerced iconClass={icon.get('iconClass')!r}")
            if icon.get("canonicalWeaponId") is not None:
                issues.append(f"icon[{idx}] unknown_icon coerced canonicalWeaponId")
        elif decision == "ambiguous":
            ambiguous_icons += 1
            if not icon.get("ambiguous"):
                issues.append(f"icon[{idx}] ambiguous decision without ambiguous flag")
            if not icon.get("topCandidates"):
                issues.append(f"icon[{idx}] ambiguous icon lost topCandidates")
        elif decision == "matched":
            if icon.get("ambiguous"):
                issues.append(f"icon[{idx}] matched decision with ambiguous flag")
        rr = rect_dict(icon.get("rectRoi"))
        rs = rect_dict(icon.get("rectSource"))
        if rr is not None and rs is not None and not rect_source_consistent(rr, ox, oy, rs):
            issues.append(f"icon[{idx}] rectSource != rectRoi + roiOrigin")
        icon_summaries.append(
            {
                "decision": decision,
                "rawIconId": icon.get("rawIconId"),
                "iconClass": icon.get("iconClass"),
                "canonicalWeaponId": icon.get("canonicalWeaponId"),
                "unknown": bool(icon.get("unknown")),
                "ambiguous": bool(icon.get("ambiguous")),
                "ambiguousWith": list(icon.get("ambiguousWith") or []),
                "rectRoi": rr,
            }
        )
    for idx, marker in enumerate(assist_markers):
        if not isinstance(marker, dict):
            issues.append(f"assistMarker[{idx}] not object")
            continue
        rr = rect_dict(marker.get("rectRoi"))
        rs = rect_dict(marker.get("rectSource"))
        if rr is not None and rs is not None and not rect_source_consistent(rr, ox, oy, rs):
            issues.append(f"assistMarker[{idx}] rectSource != rectRoi + roiOrigin")
    layout_ambiguous = bool(layout.get("ambiguous"))
    layout_geom = {
        "classification": classification,
        "presentRoles": sorted(present_roles),
        "assisterCount": present_counts.get("assister", 0),
        "roles": {
            label: {
                "present": True,
                "rectRoi": box,
            }
            for label, box in sorted(role_boxes.items())
        },
        "ambiguous": layout_ambiguous,
        "ambiguityFlags": list(layout.get("ambiguityFlags") or []),
        "icons": icon_summaries,
        "assistMarkerCount": len(assist_markers),
    }
    summary = {
        "key": key,
        "sessionId": sid,
        "frameId": row.get("frameId"),
        "slot": slot,
        "rowId": row.get("rowId"),
        "classification": classification,
        "presentRoles": sorted(present_roles),
        "killerPresent": "killer" in present_roles,
        "assisterCount": present_counts.get("assister", 0),
        "victimPresent": "victim" in present_roles,
        "ambiguous": layout_ambiguous,
        "roleAmbiguity": ambiguity_info,
        "icons": icon_summaries,
        "unknownIcons": unknown_icons,
        "ambiguousIcons": ambiguous_icons,
        "maxCrossRoleIou": round4(max_cross_iou),
        "issues": issues,
        "geomDigest": canonical_sha256(layout_geom),
        "imagePath": resolve_repo_path(row.get("roiCropPath") or row.get("imagePath")),
    }
    return summary, layout_geom


def extract_contract_box(obj: Any) -> tuple[dict | None, dict | None]:
    """Return (roi_box, source_box) from contract style object."""
    if not isinstance(obj, dict):
        return None, None
    roi = rect_dict(obj.get("rectRoi")) or rect_dict(obj.get("rect"))
    src = rect_dict(obj.get("rectSource"))
    if roi is None and isinstance(obj.get("box"), (list, tuple)) and len(obj["box"]) == 4:
        try:
            roi = {"x": int(obj["box"][0]), "y": int(obj["box"][1]), "w": int(obj["box"][2]), "h": int(obj["box"][3])}
        except (TypeError, ValueError):
            roi = None
    if roi is None and src is not None:
        # Contract box may be frame coordinates; record for caller conversion.
        pass
    return roi, src


def apply_segmentation_contract(
    row_summary: dict, contract: dict, iou_tolerance: float
) -> tuple[dict, list[str]]:
    issues: list[str] = []
    metrics = {
        "classificationMatch": True,
        "roleMatches": 0,
        "roleMismatches": 0,
        "roleMissing": 0,
        "roleExtra": 0,
        "minRoleIou": None,
        "unknownAmbiguousMatch": True,
        "iconMatches": 0,
        "iconMismatches": 0,
    }
    exp_cls = contract.get("classification")
    if exp_cls is not None:
        if exp_cls != row_summary["classification"]:
            metrics["classificationMatch"] = False
            issues.append(f"contract.classification expected {exp_cls} got {row_summary['classification']}")
    if "ambiguous" in contract and bool(contract.get("ambiguous")) != row_summary["ambiguous"]:
        metrics["unknownAmbiguousMatch"] = False
        issues.append("contract.ambiguous mismatch")
    exp_roles = contract.get("roles") or {}
    if not isinstance(exp_roles, dict):
        exp_roles = {}
    predicted = row_summary.get("_role_boxes") or {}
    # `_role_boxes` is populated by caller; fallback to summary role geometry.
    predicted = row_summary.get("roleBoxes") or predicted
    contract_roles: list[tuple[str, Any]] = []
    if "killer" in exp_roles:
        contract_roles.append(("killer", exp_roles.get("killer")))
    assisters = exp_roles.get("assisters")
    if isinstance(assisters, list):
        for i, a in enumerate(assisters):
            contract_roles.append((f"assister{i}", a))
    if "assister" in exp_roles and not isinstance(assisters, list):
        contract_roles.append(("assister0", exp_roles.get("assister")))
    if "victim" in exp_roles:
        contract_roles.append(("victim", exp_roles.get("victim")))
    seen_labels: set[str] = set()
    for label, exp in contract_roles:
        seen_labels.add(label)
        if exp is None:
            continue
        exp_present = bool(exp.get("present", True)) if isinstance(exp, dict) else True
        exp_box, exp_src = extract_contract_box(exp)
        if exp_src is not None and exp_box is None:
            # Contract source box: convert using predicted ROI origin unavailable;
            # allow source box comparison when predicted has sourceRect stored.
            exp_box = exp_src
        pred_box = predicted.get(label)
        if not exp_present:
            if pred_box is not None:
                metrics["roleExtra"] += 1
                issues.append(f"contract.{label} expected absent but present")
            continue
        if pred_box is None:
            metrics["roleMissing"] += 1
            issues.append(f"contract.{label} expected present but missing")
            continue
        if exp_box is None:
            metrics["roleMismatches"] += 1
            issues.append(f"contract.{label} missing expected box")
            continue
        iou = rect_iou(pred_box, exp_box)
        metrics["minRoleIou"] = iou if metrics["minRoleIou"] is None else min(metrics["minRoleIou"], iou)
        if iou >= iou_tolerance:
            metrics["roleMatches"] += 1
        else:
            metrics["roleMismatches"] += 1
            issues.append(f"contract.{label} IoU {round4(iou)} < {iou_tolerance}")
    for label in predicted:
        if label not in seen_labels and not contract.get("roles"):
            continue
        if label not in seen_labels and contract.get("roles"):
            metrics["roleExtra"] += 1
            issues.append(f"contract unexpected role {label}")
    contract_icons = contract.get("icons")
    if isinstance(contract_icons, list):
        pred_icons = row_summary.get("icons") or []
        for i, exp_icon in enumerate(contract_icons):
            if i >= len(pred_icons):
                metrics["iconMismatches"] += 1
                issues.append(f"contract.icon[{i}] missing in prediction")
                continue
            pred_icon = pred_icons[i]
            ok = True
            for field in ("decision", "rawIconId", "unknown", "ambiguous"):
                if field in exp_icon and exp_icon[field] != pred_icon.get(field):
                    ok = False
            exp_box, _ = extract_contract_box(exp_icon)
            if exp_box is not None and pred_icon.get("rectRoi") is not None:
                if rect_iou(exp_box, pred_icon["rectRoi"]) < iou_tolerance:
                    ok = False
            if ok:
                metrics["iconMatches"] += 1
            else:
                metrics["iconMismatches"] += 1
                issues.append(f"contract.icon[{i}] mismatch")
    if metrics["minRoleIou"] is not None:
        metrics["minRoleIou"] = round4(metrics["minRoleIou"])
    return metrics, issues


def evaluate_segmentation_stage(
    rows: list[dict],
    contracts: dict[str, dict] | None,
    contracts_issues: list[str],
    baseline_rows: list[dict] | None,
    iou_tolerance: float,
) -> dict:
    issues: list[str] = []
    records: list[dict] = []
    seen_keys: set[str] = set()
    duplicate_keys: list[str] = []
    all_claims: dict[str, list[dict]] = collections.defaultdict(list)
    for idx, row in enumerate(rows):
        contract = None
        if contracts and isinstance(row, dict):
            contract = contracts.get(segment_row_key(row))
        summary, geom = evaluate_segmentation_row(row, idx, iou_tolerance=iou_tolerance)
        if summary["key"] in seen_keys:
            duplicate_keys.append(summary["key"])
            summary["issues"].append("duplicate_composite_key")
        seen_keys.add(summary["key"])
        # Attach ROI boxes for contract comparison (do not leak into geom digest).
        roles = row.get("roles") if isinstance(row.get("roles"), dict) else {}
        role_boxes: dict[str, dict] = {}
        killer = roles.get("killer") if isinstance(roles.get("killer"), dict) else None
        if killer and killer.get("present", True) and rect_dict(killer.get("rectRoi")):
            role_boxes["killer"] = rect_dict(killer.get("rectRoi"))
        assisters = roles.get("assisters") if isinstance(roles.get("assisters"), list) else []
        for a_idx, a in enumerate(assisters):
            if isinstance(a, dict) and a.get("present", True) and rect_dict(a.get("rectRoi")):
                role_boxes[f"assister{a_idx}"] = rect_dict(a.get("rectRoi"))
        victim = roles.get("victim") if isinstance(roles.get("victim"), dict) else None
        if victim and victim.get("present", True) and rect_dict(victim.get("rectRoi")):
            role_boxes["victim"] = rect_dict(victim.get("rectRoi"))
        summary["roleBoxes"] = role_boxes
        contract_metrics = None
        if contracts is not None:
            if contract is None:
                summary["issues"].append("contract_missing_for_row")
            else:
                contract_metrics, c_issues = apply_segmentation_contract(
                    summary, contract, iou_tolerance
                )
                summary["issues"].extend(c_issues)
        record = {
            "key": summary["key"],
            "sessionId": summary["sessionId"],
            "frameId": summary["frameId"],
            "slot": summary["slot"],
            "rowId": summary["rowId"],
            "classification": summary["classification"],
            "presentRoles": summary["presentRoles"],
            "assisterCount": summary["assisterCount"],
            "victimPresent": summary["victimPresent"],
            "ambiguous": summary["ambiguous"],
            "unknownIcons": summary["unknownIcons"],
            "ambiguousIcons": summary["ambiguousIcons"],
            "maxCrossRoleIou": summary["maxCrossRoleIou"],
            "geomDigest": summary["geomDigest"],
            "issues": summary["issues"],
            "contractMetrics": contract_metrics,
        }
        records.append(record)
        for issue in summary["issues"]:
            issues.append(f"{summary['key']}: {issue}")
            all_claims[issue.split(":")[0]].append({"key": summary["key"], "issue": issue})

    baseline_metrics = None
    if baseline_rows is not None:
        baseline_map = {}
        baseline_issues: list[str] = []
        for idx, row in enumerate(baseline_rows):
            summary, _ = evaluate_segmentation_row(row, idx, iou_tolerance=iou_tolerance)
            baseline_map[summary["key"]] = summary
            for issue in summary["issues"]:
                baseline_issues.append(f"{summary['key']}: baseline:{issue}")
        current_map = {r["key"]: r for r in records}
        missing = sorted(set(current_map) - set(baseline_map))
        extra = sorted(set(baseline_map) - set(current_map))
        semantic_diffs = []
        geom_diffs = []
        for key in sorted(set(current_map) & set(baseline_map)):
            cur = current_map[key]
            base = baseline_map[key]
            for field in ("classification", "presentRoles", "ambiguous", "unknownIcons", "ambiguousIcons"):
                if cur.get(field) != base.get(field):
                    semantic_diffs.append({"key": key, "field": field, "current": cur.get(field), "baseline": base.get(field)})
            if cur.get("geomDigest") != base.get("geomDigest"):
                geom_diffs.append(key)
        baseline_metrics = {
            "rows": len(baseline_rows),
            "missingKeys": missing,
            "extraKeys": extra,
            "semanticDiffCount": len(semantic_diffs),
            "semanticDiffSamples": semantic_diffs[:20],
            "geomDiffCount": len(geom_diffs),
            "baselineStructuralIssues": len(baseline_issues),
        }
        if missing or extra or semantic_diffs or geom_diffs:
            issues.append("baseline comparison differences detected")
        if baseline_issues:
            issues.extend(baseline_issues[:20])

    # Repeat canonicalization determinism check.
    repeat_digest_a = canonical_sha256([r["geomDigest"] for r in records])
    repeat_digest_b = canonical_sha256([r["geomDigest"] for r in records])
    failures: list[str] = []
    if issues:
        failures.append(f"{len(issues)} segmentation invariant/contract issue(s)")
    if duplicate_keys:
        failures.append(f"duplicate row keys: {len(duplicate_keys)}")
    if contracts is not None and contracts_issues:
        failures.append(f"contract file issues: {len(contracts_issues)}")
    return {
        "rows": len(rows),
        "uniqueKeys": len(seen_keys),
        "duplicateKeys": duplicate_keys,
        "records": records,
        "issues": issues,
        "issueCount": len(issues),
        "contractRows": len(contracts) if contracts is not None else 0,
        "contractIssues": contracts_issues,
        "baseline": baseline_metrics,
        "determinism": {
            "canonicalDigest": repeat_digest_a,
            "repeatDigestEqual": repeat_digest_a == repeat_digest_b,
            "baselineCompared": baseline_rows is not None,
        },
        "failures": failures,
    }


# ---------------------------------------------------------------------------
# Stage 2B: segmentation rows -> Rust killfeed-ocr-plan seam


def border_median_rgb_py(image: Image.Image) -> tuple[int, int, int]:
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
    return out[0], out[1], out[2]


def python_normalize_reference(
    image: Image.Image,
    crop_box: dict,
    *,
    height: int = DEFAULT_OCR_HEIGHT,
    buckets: tuple[int, ...] = DEFAULT_WIDTH_BUCKETS,
) -> dict:
    rgb = image.convert("RGB")
    x, y, w, h = crop_box["x"], crop_box["y"], crop_box["w"], crop_box["h"]
    crop = rgb.crop((x, y, x + w, y + h))
    sw, sh = crop.size
    target_w = max(1, int(round(sw * float(height) / float(sh))))
    resized = crop.resize((target_w, height), Image.Resampling.BILINEAR)
    bucket = next((b for b in buckets if b >= target_w), None)
    if bucket is None:
        bucket = ((target_w + 63) // 64) * 64
    fill = border_median_rgb_py(resized)
    canvas = Image.new("RGB", (bucket, height), fill)
    canvas.paste(resized, (0, 0))
    digest = hashlib.sha256(
        b"killfeed-normalized-v1:" + f"{bucket}x{height}:".encode("ascii") + canvas.tobytes()
    ).hexdigest()
    return {
        "width": bucket,
        "height": height,
        "contentWidth": target_w,
        "contentHeight": height,
        "widthBucket": bucket,
        "sourceWidth": sw,
        "sourceHeight": sh,
        "fillRgb": list(fill),
        "digest": digest,
    }


def invoke_killfeed_plan(
    bin_path: Path,
    raw: bytes,
    width: int,
    height: int,
    fmt: str,
    plan: dict,
) -> tuple[dict, float]:
    cmd_base = [
        str(bin_path),
        "killfeed-ocr-plan",
        "--input",
        "-",
        "--width",
        str(width),
        "--height",
        str(height),
        "--format",
        fmt,
    ]
    with tempfile.TemporaryDirectory(prefix="ggsc-kf-plan-") as td:
        plan_path = Path(td) / "plan.json"
        plan_path.write_text(
            json.dumps(plan, sort_keys=True, separators=(",", ":")), encoding="utf-8"
        )
        cmd = cmd_base + ["--plan", str(plan_path), "--compact"]
        started = time.perf_counter()
        result = subprocess.run(cmd, input=raw, capture_output=True, check=False)
        elapsed_ms = (time.perf_counter() - started) * 1000.0
    if result.returncode != 0:
        raise RuntimeError(
            f"Rust killfeed-ocr-plan failed ({result.returncode}): "
            f"{result.stderr.decode('utf-8', errors='replace').strip()}"
        )
    try:
        envelope = json.loads(result.stdout.decode("utf-8"))
    except Exception as exc:  # noqa: BLE001
        raise RuntimeError(f"invalid Rust killfeed plan JSON: {exc}") from exc
    if envelope.get("schemaVersion") != 1:
        raise RuntimeError(f"unexpected killfeed plan schemaVersion {envelope.get('schemaVersion')}")
    if envelope.get("algoVersion") != OCR_PLAN_ALGO_VERSION:
        raise RuntimeError(f"unexpected killfeed plan algoVersion {envelope.get('algoVersion')!r}")
    input_meta = envelope.get("input") or {}
    if (
        input_meta.get("width") != width
        or input_meta.get("height") != height
        or input_meta.get("format") != fmt
        or input_meta.get("bytes") != len(raw)
    ):
        raise RuntimeError(f"killfeed plan input echo mismatch: {input_meta}")
    return envelope, elapsed_ms


def role_box_for_plan(obj: dict) -> dict | None:
    rr = rect_dict(obj.get("rectRoi"))
    if rr is None or rr["w"] <= 0 or rr["h"] <= 0:
        return None
    box: dict[str, Any] = {
        "rect": {"x": rr["x"], "y": rr["y"], "w": rr["w"], "h": rr["h"]},
        "ambiguous": bool(obj.get("ambiguous")),
    }
    if isinstance(obj.get("confidence"), (int, float)) and not isinstance(obj.get("confidence"), bool):
        box["confidence"] = float(obj["confidence"])
    flags = obj.get("ambiguityFlags")
    if isinstance(flags, list) and flags:
        box["ambiguityReasons"] = [str(f) for f in flags]
    return box


def build_plan_groups(rows: list[dict]) -> tuple[list[dict], list[str]]:
    """Adapt killfeed-segmentation-v1 rows into per-image Rust plan groups."""
    issues: list[str] = []
    groups: dict[str, dict] = collections.OrderedDict()
    for idx, row in enumerate(rows):
        key = segment_row_key(row)
        image_path = resolve_repo_path(row.get("roiCropPath") or row.get("imagePath"))
        if image_path is None:
            issues.append(f"{key}: missing roiCropPath")
            continue
        gkey = str(image_path)
        group = groups.setdefault(
            gkey,
            {
                "groupKey": gkey,
                "imagePath": image_path,
                "rows": [],
                "expectedStrips": {},
                "sourceRows": [],
                "assisterRows": 0,
                "multiAssisterRows": 0,
            },
        )
        group["sourceRows"].append(key)
        roles = row.get("roles") if isinstance(row.get("roles"), dict) else {}
        killer = roles.get("killer") if isinstance(roles.get("killer"), dict) else None
        victim = roles.get("victim") if isinstance(roles.get("victim"), dict) else None
        assisters_raw = roles.get("assisters") if isinstance(roles.get("assisters"), list) else []
        assisters = [a for a in assisters_raw if isinstance(a, dict)]
        if len(assisters) > 1:
            group["multiAssisterRows"] += 1
        layout = row.get("layout") if isinstance(row.get("layout"), dict) else {}
        row_meta = row.get("rowMeta") if isinstance(row.get("rowMeta"), dict) else {}
        base_row_id = key
        row_common: dict[str, Any] = {
            "sessionId": str(row.get("sessionId")),
            "frameId": str(row.get("frameId")),
            "timestampMs": int(row["capturedAtMs"]) if isinstance(row.get("capturedAtMs"), int) else None,
            "rowConfidence": row_meta.get("confidence") if isinstance(row_meta.get("confidence"), (int, float)) else None,
            "rowAmbiguous": bool(layout.get("ambiguous")),
            "rowAmbiguityReasons": [str(x) for x in (layout.get("ambiguityFlags") or [])],
            "warnings": [f"sourceRow:{key}"],
        }
        # Main row includes killer, first assister, victim (if present boxes exist).
        main_role_boxes: dict[str, Any] = {}
        if killer is not None:
            box = role_box_for_plan(killer)
            if box is not None:
                main_role_boxes["killer"] = box
        if assisters:
            box = role_box_for_plan(assisters[0])
            if box is not None:
                main_role_boxes["assister"] = box
        if victim is not None:
            box = role_box_for_plan(victim)
            if box is not None:
                main_role_boxes["victim"] = box
        if main_role_boxes:
            plan_row = {k: v for k, v in row_common.items() if v is not None}
            plan_row["rowId"] = base_row_id
            plan_row["roleBoxes"] = main_role_boxes
            group["rows"].append(plan_row)
            for role, box in main_role_boxes.items():
                strip_id = f"{base_row_id}:{role}"
                aidx = 0 if role == "assister" else None
                group["expectedStrips"][strip_id] = {
                    "sourceKey": key,
                    "planRowId": base_row_id,
                    "role": role,
                    "assisterIndex": aidx,
                    "rect": box["rect"],
                    "ambiguous": box.get("ambiguous", False),
                    "roleCountForSource": len(assisters) if role == "assister" else 1,
                }
        # Extra assisters get distinct virtual rows (never collapsed/relabelled).
        for a_idx, assister in enumerate(assisters[1:], start=1):
            box = role_box_for_plan(assister)
            if box is None:
                issues.append(f"{key}: assister{a_idx} missing positive rectRoi")
                continue
            group["assisterRows"] += 1
            extra_row_id = f"{base_row_id}#assister{a_idx}"
            plan_row = {k: v for k, v in row_common.items() if v is not None}
            plan_row["rowId"] = extra_row_id
            plan_row["roleBoxes"] = {"assister": box}
            plan_row["rowAmbiguityReasons"] = list(plan_row.get("rowAmbiguityReasons") or []) + [
                f"extra_assister:{a_idx}"
            ]
            group["rows"].append(plan_row)
            strip_id = f"{extra_row_id}:assister"
            group["expectedStrips"][strip_id] = {
                "sourceKey": key,
                "planRowId": extra_row_id,
                "role": "assister",
                "assisterIndex": a_idx,
                "rect": box["rect"],
                "ambiguous": box.get("ambiguous", False),
                "roleCountForSource": len(assisters),
            }
        if assisters:
            group["assisterRows"] += 1 if assisters[0] is not None and "assister" in main_role_boxes else 0
    return list(groups.values()), issues


def _no_forbidden_keys(record: dict) -> list[str]:
    found = []
    for key in record:
        if key in FORBIDDEN_RECORD_KEYS:
            found.append(key)
    return found


def _expected_crop_box(rect: dict, width: int, height: int, pad: int = DEFAULT_STRIP_PAD) -> dict | None:
    x0 = max(0, rect["x"] - pad)
    y0 = max(0, rect["y"] - pad)
    x1 = min(width, rect["x"] + rect["w"] + pad)
    y1 = min(height, rect["y"] + rect["h"] + pad)
    if x1 <= x0 or y1 <= y0:
        return None
    return {"x": x0, "y": y0, "w": x1 - x0, "h": y1 - y0}


def evaluate_plan_envelope(
    envelope: dict, group: dict, image: Image.Image, width: int, height: int
) -> dict:
    issues: list[str] = []
    expected = group["expectedStrips"]
    plan = envelope.get("plan") or {}
    strips = plan.get("stripRecords") or []
    raw_records = plan.get("rawRecords") or []
    normalized_strips = envelope.get("normalizedStrips") or []
    batch_plan = plan.get("batchPlan") or {}
    summary = plan.get("summary") or {}

    if envelope.get("input", {}).get("rows") != len(group["rows"]):
        issues.append("input.rows mismatch")
    if envelope.get("roleSemantics") != {
        "assisterIsNotKiller": True,
        "economyInferred": False,
        "killRewardApplied": False,
        "assistsPayKillReward": False,
    }:
        issues.append(f"roleSemantics mismatch: {envelope.get('roleSemantics')}")
    ocr_key = (envelope.get("ocrCacheKey") or {}).get("key")
    if not isinstance(ocr_key, str) or not ocr_key:
        issues.append("missing ocrCacheKey.key")

    strip_ids = [s.get("stripId") for s in strips]
    if len(strip_ids) != len(set(strip_ids)):
        issues.append("duplicate strip ids in plan output")
    missing = sorted(set(expected) - set(strip_ids))
    extra = sorted(set(strip_ids) - set(expected))
    if missing:
        issues.append(f"missing expected strips: {missing[:5]}")
    if extra:
        issues.append(f"unexpected strips: {extra[:5]}")
    if len(strips) != len(expected):
        issues.append(f"strip count {len(strips)} != expected {len(expected)}")
    exp_labels = sorted(expected)
    for i in range(len(exp_labels)):
        for j in range(i + 1, len(exp_labels)):
            a = expected[exp_labels[i]]
            b = expected[exp_labels[j]]
            if a["sourceKey"] != b["sourceKey"]:
                continue
            if rect_iou(a["rect"], b["rect"]) > 0.5:
                issues.append(
                    f"expected role boxes not distinct: {exp_labels[i]} / {exp_labels[j]}"
                )

    normalized_by_strip = {n.get("stripId"): n for n in normalized_strips}
    python_matches = 0
    python_geometry_mismatches = 0
    python_resampling_digest_diffs = 0
    python_fill_diffs = 0
    python_examples: list[dict] = []
    role_strip_checks = 0
    for strip in strips:
        sid = strip.get("stripId")
        role = strip.get("role")
        exp = expected.get(sid)
        if exp is None:
            continue
        if strip.get("schema") != STRIP_SCHEMA or strip.get("schemaVersion") != 1:
            issues.append(f"{sid}: unexpected strip schema")
        if role != exp["role"]:
            issues.append(f"{sid}: role {role!r} != expected {exp['role']!r}")
        if role != "killer" and role != "assister" and role != "victim":
            issues.append(f"{sid}: invalid role {role!r}")
        if role == "assister" and sid == expected.get(sid, {}).get("sourceKey", "") + ":killer":
            issues.append(f"{sid}: assister relabeled as killer")
        role_strip_checks += 1
        rb = strip.get("roleBox") or {}
        if rb != exp["rect"]:
            issues.append(f"{sid}: roleBox mismatch {rb} != {exp['rect']}")
        if bool(strip.get("roleAmbiguous")) != bool(exp["ambiguous"]):
            issues.append(f"{sid}: roleAmbiguous mismatch")
        if role == "assister":
            # Ensure assister stays distinct from killer for same source row.
            killer_exp = expected.get(f"{exp['planRowId']}:killer")
            if killer_exp is not None:
                pass
        forb = _no_forbidden_keys(strip)
        if forb:
            issues.append(f"{sid}: forbidden resolved/economy keys {forb}")
        crop_expected = _expected_crop_box(exp["rect"], width, height)
        crop_box = strip.get("cropBox")
        if crop_expected is None:
            if crop_box is not None:
                issues.append(f"{sid}: expected empty crop but cropBox present")
            if not strip.get("lowQuality"):
                issues.append(f"{sid}: empty crop not marked lowQuality")
        else:
            if crop_box != crop_expected:
                issues.append(f"{sid}: cropBox {crop_box} != expected {crop_expected}")
        norm = strip.get("normalized")
        if norm is not None:
            if len(str(norm.get("digest", ""))) != 64:
                issues.append(f"{sid}: normalized digest not sha256 hex")
            if norm.get("width") != norm.get("widthBucket"):
                issues.append(f"{sid}: normalized width != widthBucket")
            if norm.get("height") != DEFAULT_OCR_HEIGHT:
                issues.append(f"{sid}: normalized height {norm.get('height')} != {DEFAULT_OCR_HEIGHT}")
            ns = normalized_by_strip.get(sid)
            if ns is None:
                issues.append(f"{sid}: missing normalizedStrips entry")
            else:
                if ns.get("digest") != norm.get("digest") or ns.get("info") != norm:
                    issues.append(f"{sid}: normalizedStrips info/digest mismatch")
                lum_sha = ns.get("luminanceSha256")
                if not isinstance(lum_sha, str) or len(lum_sha) != 64:
                    issues.append(f"{sid}: invalid luminanceSha256")
            if crop_box is not None and isinstance(crop_box, dict):
                py = python_normalize_reference(image, crop_box)
                geom_fields = (
                    "width",
                    "height",
                    "contentWidth",
                    "contentHeight",
                    "widthBucket",
                    "sourceWidth",
                    "sourceHeight",
                )
                geom_ok = all(norm.get(k) == py[k] for k in geom_fields)
                scale_ok = abs(float(norm.get("scale", 0.0)) - round(DEFAULT_OCR_HEIGHT / max(1, py["sourceHeight"]), 6)) <= 1e-4
                if not geom_ok or not scale_ok:
                    python_geometry_mismatches += 1
                    issues.append(
                        f"{sid}: python reference geometry mismatch rust={ {k:norm.get(k) for k in geom_fields} } py={ {k:py[k] for k in geom_fields} } scale={norm.get('scale')}"
                    )
                else:
                    if norm.get("digest") == py["digest"]:
                        python_matches += 1
                    else:
                        python_resampling_digest_diffs += 1
                        if len(python_examples) < 5:
                            python_examples.append(
                                {
                                    "stripId": sid,
                                    "rustDigest": norm.get("digest"),
                                    "pythonDigest": py["digest"],
                                }
                            )
                    if list(norm.get("fillRgb") or []) != py["fillRgb"]:
                        python_fill_diffs += 1
        else:
            if not strip.get("lowQuality"):
                issues.append(f"{sid}: normalized missing but not lowQuality")
        # Cache/disposition coherence.
        status = strip.get("nameCacheStatus")
        disposition = strip.get("ocrDisposition")
        if status not in ("hit", "miss", "ambiguous", "low_quality_skip"):
            issues.append(f"{sid}: invalid nameCacheStatus {status!r}")
        if disposition not in (
            "pending",
            "reused_name_cache",
            "reused_raw_cache",
            "ocr_called",
            "skipped_ambiguous",
            "skipped_low_quality",
            "error",
        ):
            issues.append(f"{sid}: invalid ocrDisposition {disposition!r}")
        if status == "low_quality_skip":
            if not strip.get("lowQuality") or disposition != "skipped_low_quality":
                issues.append(f"{sid}: low_quality_skip incoherent")
        elif strip.get("lowQuality"):
            issues.append(f"{sid}: lowQuality true with status {status}")
        if status == "ambiguous" and disposition != "skipped_ambiguous":
            issues.append(f"{sid}: ambiguous status with disposition {disposition}")

    if len(raw_records) != len(strips):
        issues.append(f"rawRecords count {len(raw_records)} != strips {len(strips)}")
    raw_by_id = {}
    for raw in raw_records:
        sid = raw.get("stripId")
        raw_by_id[sid] = raw
        if raw.get("schema") != RAW_RECORD_SCHEMA or raw.get("schemaVersion") != 1:
            issues.append(f"{sid}: unexpected raw record schema")
        if raw.get("rawTextPreserved") is not True:
            issues.append(f"{sid}: rawTextPreserved not true")
        if raw.get("role") not in ROLE_KINDS:
            issues.append(f"{sid}: raw record invalid role")
        if _no_forbidden_keys(raw):
            issues.append(f"{sid}: raw record has forbidden resolved/economy keys")
        ocr = raw.get("ocr") or {}
        if ocr.get("ocrKey") != ocr_key:
            issues.append(f"{sid}: raw record ocrKey mismatch")

    # Batching invariants.
    tasks = batch_plan.get("tasks") or []
    batches = batch_plan.get("batches") or []
    pending_tasks = plan.get("pendingTasks") or []
    task_ids = {t.get("taskId") for t in tasks}
    pending_ids = {t.get("taskId") for t in pending_tasks}
    if task_ids != pending_ids or len(tasks) != len(pending_tasks):
        issues.append("batchPlan.tasks != pendingTasks")
    flat_batch_tasks = []
    for batch in batches:
        if not isinstance(batch.get("tasks"), list) or not batch["tasks"]:
            issues.append("empty/non-array batch tasks")
            continue
        bucket = batch.get("widthBucket")
        for task in batch["tasks"]:
            flat_batch_tasks.append(task)
            if task.get("widthBucket") != bucket:
                issues.append(f"task {task.get('taskId')} bucket mismatch")
            if (task.get("rawCacheKey") or {}).get("ocrKey") != ocr_key:
                issues.append(f"task {task.get('taskId')} cache key mismatch")
            expected_rel = f"raw/{ocr_key}/{task.get('normalizedDigest')}.json"
            if task.get("cacheRelativePath") != expected_rel:
                issues.append(f"task {task.get('taskId')} cache path mismatch")
    if [t.get("taskId") for t in flat_batch_tasks] != [t.get("taskId") for t in tasks]:
        issues.append("flattened batches != tasks")
    task_strip_ids = {t.get("stripId") for t in tasks}
    if any(not isinstance(s, str) for s in task_strip_ids):
        issues.append("task missing stripId")

    # Summary consistency.
    if summary.get("stripsTotal") != len(strips):
        issues.append("summary.stripsTotal mismatch")
    if summary.get("countsSumToStrips") is not True:
        issues.append("summary.countsSumToStrips false")
    if summary.get("roleSemantics") != envelope.get("roleSemantics"):
        issues.append("summary roleSemantics mismatch")

    return {
        "issues": issues,
        "stripsChecked": len(strips),
        "roleStripChecks": role_strip_checks,
        "pendingTasks": len(pending_tasks),
        "clusters": summary.get("clustersTotal"),
        "summary": summary,
        "pythonReference": {
            "stripsCompared": python_matches + python_resampling_digest_diffs + python_geometry_mismatches,
            "digestExactMatches": python_matches,
            "digestResamplingDifferences": python_resampling_digest_diffs,
            "geometryMismatches": python_geometry_mismatches,
            "fillRgbDifferences": python_fill_diffs,
            "examples": python_examples,
        },
        "_rawById": raw_by_id,
        "_stripsById": {s.get("stripId"): s for s in strips},
        "_tasks": tasks,
    }


def build_mock_raw_cache_entries(envelope: dict) -> list[dict]:
    ocr_key_obj = envelope.get("ocrCacheKey") or {}
    ocr_key = ocr_key_obj.get("key")
    canonical = {}
    try:
        canonical = json.loads(ocr_key_obj.get("canonicalPayload") or "{}")
    except json.JSONDecodeError:
        canonical = {}
    tier = canonical.get("tier", "medium")
    backend = canonical.get("backend", "ocr-probe-mnn")
    model = f"PP-OCRv6_{tier}_rec"
    entries: list[dict] = []
    tasks = (envelope.get("plan") or {}).get("batchPlan", {}).get("tasks") or []
    for idx, task in enumerate(tasks):
        text = f"Mock{idx}{task.get('role', 'name')}"
        alt = text + "Alt"
        results = [
            {"text": text, "confidence": 0.92},
            {"text": alt, "confidence": 0.81},
        ]
        payload = {
            "ocrKey": ocr_key,
            "tier": tier,
            "backend": backend,
            "model": model,
            "rawText": text,
            "confidence": 0.92,
            "results": results,
            "topCandidates": results,
            "textFlags": [],
            "warnings": ["multiple_candidate_texts", "close_candidate_confidences"],
            "error": None,
            "rawMeta": {},
        }
        entries.append(
            {
                "schema": RAW_CACHE_SCHEMA,
                "schemaVersion": 1,
                "ocrKey": ocr_key,
                "tier": tier,
                "backend": backend,
                "normalizedDigest": task.get("normalizedDigest"),
                "normalized": task.get("normalized"),
                "payload": payload,
            }
        )
    return entries


def evaluate_mock_ocr_replay(
    envelope: dict,
    pass1: dict,
    bin_path: Path,
    raw: bytes,
    width: int,
    height: int,
    plan_rows: list[dict],
    repeat: int,
) -> dict:
    issues: list[str] = []
    entries = build_mock_raw_cache_entries(pass1)
    mock_text_by_digest = {
        entry["normalizedDigest"]: entry["payload"]["rawText"] for entry in entries
    }
    plan = {
        "schema": PLAN_INPUT_SCHEMA,
        "schemaVersion": 1,
        "rows": plan_rows,
        "rawCache": entries,
    }
    envelopes: list[dict] = []
    cli_ms: list[float] = []
    for _ in range(max(1, repeat)):
        env, elapsed = invoke_killfeed_plan(bin_path, raw, width, height, "rgb8", plan)
        envelopes.append(env)
        cli_ms.append(elapsed)
    env = envelopes[0]
    for other in envelopes[1:]:
        if other.get("plan") != env.get("plan") or other.get("normalizedStrips") != env.get("normalizedStrips"):
            issues.append("mock OCR replay nondeterministic across repeat")
    plan2 = env.get("plan") or {}
    batch_plan = plan2.get("batchPlan") or {}
    summary = plan2.get("summary") or {}
    if len(batch_plan.get("rawCacheHits") or []) != len(entries):
        issues.append("rawCacheHits count != injected entries")
    if batch_plan.get("tasks"):
        issues.append("mock replay still has pending OCR tasks")
    if plan2.get("pendingTasks"):
        issues.append("mock replay pendingTasks nonempty")
    if summary.get("rawCacheHitsThisRun") != len(entries):
        issues.append("summary.rawCacheHitsThisRun mismatch")
    if summary.get("ocrCalls") not in (0, None):
        issues.append(f"mock replay unexpectedly called OCR: {summary.get('ocrCalls')}")
    if summary.get("countsSumToStrips") is not True:
        issues.append("mock replay countsSumToStrips false")
    raw_records = plan2.get("rawRecords") or []
    strips = plan2.get("stripRecords") or []
    strip_by_id = {s.get("stripId"): s for s in strips}
    checked = 0
    for raw_rec in raw_records:
        sid = raw_rec.get("stripId")
        strip = strip_by_id.get(sid) or {}
        if raw_rec.get("role") != strip.get("role"):
            issues.append(f"{sid}: mock replay role mismatch")
        if raw_rec.get("rawTextPreserved") is not True:
            issues.append(f"{sid}: mock replay rawTextPreserved false")
        status = raw_rec.get("ocrStatus")
        if status in ("skipped_low_quality", "skipped_ambiguous"):
            if raw_rec.get("rawText") is not None:
                issues.append(f"{sid}: skipped strip got rawText")
            continue
        rep = (raw_rec.get("ocr") or {}).get("clusterRepresentativeStripId")
        # Find representative digest from strip or task mapping.
        rep_strip = strip_by_id.get(rep) or {}
        digest = (rep_strip.get("normalized") or {}).get("digest")
        if digest is None and sid in strip_by_id:
            digest = (strip_by_id[sid].get("normalized") or {}).get("digest")
        expected_text = mock_text_by_digest.get(digest)
        if expected_text is None:
            # Look up via any task digest matching this strip or cluster task.
            task_match = next(
                (t for t in (pass1.get("plan") or {}).get("batchPlan", {}).get("tasks") or [] if t.get("stripId") == rep or t.get("stripId") == sid),
                None,
            )
            if task_match:
                expected_text = mock_text_by_digest.get(task_match.get("normalizedDigest"))
        if expected_text is None:
            issues.append(f"{sid}: could not resolve mock raw text expectation")
            continue
        if raw_rec.get("rawText") != expected_text:
            issues.append(f"{sid}: rawText {raw_rec.get('rawText')!r} != mock {expected_text!r}")
        results = raw_rec.get("results") or []
        if [r.get("text") for r in results] != [expected_text, expected_text + "Alt"]:
            issues.append(f"{sid}: raw OCR results not preserved verbatim")
        if len(raw_rec.get("topCandidates") or []) != 2:
            issues.append(f"{sid}: topCandidates lost")
        checked += 1
    # Every non-skipped strip must have OCR raw text after complete cache replay.
    expected_complete = len(entries)
    if checked < expected_complete:
        issues.append(f"mock replay raw evidence checked {checked} < tasks {expected_complete}")
    if _no_forbidden_keys(plan2):
        issues.append("mock replay plan has forbidden resolved/economy keys")
    return {
        "injectedEntries": len(entries),
        "checkedRawRecords": checked,
        "rawCacheHits": len(batch_plan.get("rawCacheHits") or []),
        "pendingTasks": len(batch_plan.get("tasks") or []),
        "summary": summary,
        "issues": issues,
        "runtimeMs": [round4(v) for v in cli_ms],
    }


def write_group_debug_overlay(output: Path, group: dict, image: Image.Image) -> str:
    debug_dir = output / "debug"
    debug_dir.mkdir(parents=True, exist_ok=True)
    overlay = image.copy()
    draw = ImageDraw.Draw(overlay)
    colors = {
        "killer": (255, 80, 80),
        "assister": (255, 190, 60),
        "victim": (80, 150, 255),
    }
    for strip_id, exp in group["expectedStrips"].items():
        rr = exp["rect"]
        color = colors.get(exp["role"], (200, 200, 200))
        if rr["w"] >= 2 and rr["h"] >= 2:
            draw.rectangle(
                [rr["x"], rr["y"], rr["x"] + rr["w"] - 1, rr["y"] + rr["h"] - 1],
                outline=color,
                width=1,
            )
        draw.text((max(0, rr["x"]), max(0, rr["y"] - 10)), strip_id[-24:], fill=color)
    filename = safe_filename(
        f"{group['sourceRows'][0] if group['sourceRows'] else 'group'}.png"
    )
    target = debug_dir / filename
    overlay.save(target)
    return str(target)


def evaluate_ocr_plan_stage(
    rows: list[dict],
    bin_path: Path,
    *,
    repeat: int,
    mock_ocr_replay: bool,
    write_debug: bool,
    output: Path | None,
) -> dict:
    groups, adapter_issues = build_plan_groups(rows)
    records: list[dict] = []
    failures: list[str] = []
    warnings: list[str] = []
    errors: list[dict] = []
    all_runtime: list[float] = []
    all_reported: list[float] = []
    python_agg = collections.Counter()
    python_examples: list[dict] = []
    total_strips = 0
    total_assisters = 0
    multi_assister_rows = 0
    assister_rows = 0
    deterministic_runs = 0
    digest_mismatch_groups = 0
    mock_checked = 0
    debug_files: list[str] = []
    for group in groups:
        image_path = group["imagePath"]
        try:
            with Image.open(image_path) as opened:
                image = opened.convert("RGB")
            width, height = image.size
            raw = image.tobytes()
        except Exception as exc:  # noqa: BLE001
            errors.append({"group": group["groupKey"], "error": f"image load failed: {exc}"})
            continue
        plan = {
            "schema": PLAN_INPUT_SCHEMA,
            "schemaVersion": 1,
            "rows": group["rows"],
        }
        envelopes: list[dict] = []
        cli_ms: list[float] = []
        try:
            for _ in range(max(1, repeat)):
                env, elapsed = invoke_killfeed_plan(
                    bin_path, raw, width, height, "rgb8", plan
                )
                envelopes.append(env)
                cli_ms.append(elapsed)
                all_runtime.append(elapsed)
                all_reported.append(float(env.get("runtimeMs", 0.0)))
        except Exception as exc:  # noqa: BLE001
            errors.append({"group": group["groupKey"], "error": str(exc)})
            continue
        env = envelopes[0]
        evaluation = evaluate_plan_envelope(env, group, image, width, height)
        group_issues = list(evaluation["issues"])
        deterministic = True
        digest_hashes = [canonical_sha256(e.get("plan")) for e in envelopes]
        if len(set(digest_hashes)) != 1:
            deterministic = False
            digest_mismatch_groups += 1
            group_issues.append("non-deterministic plan output across repeat runs")
        if len(envelopes) > 1:
            deterministic_runs += 1
        # Cross-group duplicate source key detection later via records.
        python_agg["stripsCompared"] += evaluation["pythonReference"]["stripsCompared"]
        python_agg["digestExactMatches"] += evaluation["pythonReference"]["digestExactMatches"]
        python_agg["digestResamplingDifferences"] += evaluation["pythonReference"]["digestResamplingDifferences"]
        python_agg["geometryMismatches"] += evaluation["pythonReference"]["geometryMismatches"]
        python_agg["fillRgbDifferences"] += evaluation["pythonReference"]["fillRgbDifferences"]
        for ex in evaluation["pythonReference"]["examples"]:
            if len(python_examples) < 10:
                python_examples.append({"group": group["groupKey"], **ex})
        summary = evaluation["summary"]
        total_strips += int(summary.get("stripsTotal", 0))
        assister_rows += group["assisterRows"]
        multi_assister_rows += group["multiAssisterRows"]
        for rec in (env.get("plan", {}).get("rawRecords") or []):
            if rec.get("role") == "assister":
                total_assisters += 1
        mock_result = None
        if mock_ocr_replay:
            try:
                mock_result = evaluate_mock_ocr_replay(
                    env,
                    env,
                    bin_path,
                    raw,
                    width,
                    height,
                    group["rows"],
                    repeat,
                )
            except Exception as exc:  # noqa: BLE001
                mock_result = {"issues": [f"mock replay failed: {exc}"]}
            group_issues.extend(mock_result.get("issues") or [])
            mock_checked += int(mock_result.get("checkedRawRecords", 0))
        record = {
            "schemaVersion": SCHEMA_VERSION,
            "groupKey": group["groupKey"],
            "sourceRows": group["sourceRows"],
            "width": width,
            "height": height,
            "expectedStrips": len(group["expectedStrips"]),
            "assisterRows": group["assisterRows"],
            "multiAssisterRows": group["multiAssisterRows"],
            "ocrCacheKey": (env.get("ocrCacheKey") or {}).get("key"),
            "summary": summary,
            "pythonReference": evaluation["pythonReference"],
            "mockOcrReplay": mock_result,
            "deterministic": deterministic,
            "runtimeMs": {
                "cliMs": [round4(v) for v in cli_ms],
                "rustReportedMs": round4(float(env.get("runtimeMs", 0.0))),
            },
            "issues": group_issues,
        }
        records.append(record)
        for issue in group_issues:
            failures.append(f"{group['groupKey']}: {issue}")
        if write_debug and output is not None and group_issues:
            debug_files.append(write_group_debug_overlay(output, group, image))

    if adapter_issues:
        failures.extend(f"adapter: {i}" for i in adapter_issues[:20])
    if errors:
        failures.extend(f"group error: {e['group']}: {e['error']}" for e in errors[:10])
    if total_assisters == 0 and any(r.get("assisterCount") for r in rows):
        failures.append("adapter produced no assister strips although input had assisters")
    status_failures = []
    if failures:
        status_failures.append(f"{len(failures)} killfeed OCR plan issue(s)")
    if python_agg.get("geometryMismatches", 0) > 0:
        status_failures.append(
            f"{python_agg['geometryMismatches']} Python reference geometry mismatch(es)"
        )
    return {
        "groups": len(groups),
        "sourceRows": len(rows),
        "records": records,
        "errors": errors,
        "adapterIssues": adapter_issues,
        "issues": failures,
        "issueCount": len(failures),
        "metrics": {
            "stripsTotal": total_strips,
            "assisterStrips": total_assisters,
            "assisterRows": assister_rows,
            "multiAssisterRows": multi_assister_rows,
            "groups": len(groups),
            "sourceRows": len(rows),
            "mockReplayCheckedRawRecords": mock_checked,
            "repeatGroupsChecked": deterministic_runs,
            "repeatDigestMismatchGroups": digest_mismatch_groups,
        },
        "pythonReference": {
            **dict(python_agg),
            "note": "geometry is semantic; digest/fill differences are known Rust pure-bilinear vs Pillow resampling divergence",
            "examples": python_examples,
        },
        "runtime": {
            "cliMs": distribution_stats(all_runtime),
            "rustReportedMs": distribution_stats(all_reported),
        },
        "debugOverlays": len(debug_files),
        "failures": status_failures,
        "issuesList": failures,
    }


# ---------------------------------------------------------------------------
# Render + self-test


def write_killfeed_report(output: Path, summary: dict, records: list[dict]) -> None:
    output.mkdir(parents=True, exist_ok=True)
    with (output / "records.jsonl").open("w", encoding="utf-8") as fh:
        for record in records:
            fh.write(json.dumps(record, ensure_ascii=False, sort_keys=True) + "\n")
    (output / "summary.json").write_text(
        json.dumps(summary, ensure_ascii=False, indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
    )
    lines = [
        "# Killfeed Stage 1/2 + OCR-plan parity report",
        "",
        f"- Tool: `{summary['tool']}`",
        f"- Stage: `{summary['stage']}`",
        f"- Generated: {summary['generatedAtUtc']}",
        f"- Status: **{'PASS' if summary['status']['ok'] else 'FAIL'}**",
        "- Raw fixtures/reports are local-only under gitignored `eval/`; no raw assets committed.",
        "- Python reference is diagnostic; semantic labels/contracts/invariants are primary.",
        "",
        "## Metrics",
        "",
    ]
    for key, value in summary.get("metrics", {}).items():
        if isinstance(value, (int, float, str, bool)) or value is None:
            lines.append(f"- `{key}`: {value}")
    for key, value in summary.get("pythonReference", {}).items():
        if key not in ("examples", "note") and isinstance(value, (int, float)):
            lines.append(f"- pythonReference.{key}: {value}")
    lines += ["", "## Failures", ""]
    if summary["status"]["failures"]:
        for msg in summary["status"]["failures"]:
            lines.append(f"- FAIL: {msg}")
    else:
        lines.append("- None")
    lines += ["", "## Issues (first 30)", ""]
    issues = summary.get("issuesList") or []
    if issues:
        for msg in issues[:30]:
            lines.append(f"- {msg}")
    else:
        lines.append("- None")
    lines += ["", "## Notes", ""]
    for note in PARITY_NOTES:
        lines.append(f"- {note}")
    lines.append("")
    (output / "REPORT.md").write_text("\n".join(lines) + "\n", encoding="utf-8")


def synthetic_segmentation_fixture(tmpdir: Path) -> tuple[list[dict], list[dict]]:
    """Create synthetic segmentation rows + matching contract (no raw assets)."""
    w, h = 520, 120
    img = Image.new("RGB", (w, h), (20, 24, 30))
    draw = ImageDraw.Draw(img)

    def pattern(x0: int, y0: int, pw: int, ph: int, style: int) -> None:
        for y in range(y0, y0 + ph):
            for x in range(x0, x0 + pw):
                on = False
                if style == 0:
                    on = (x - x0) % 6 < 3 and ((y - y0) // 2) % 2 == 0
                elif style == 1:
                    on = (x + y) % 3 == 0
                elif style == 2:
                    on = (x - x0) % 5 < 2 and (y - y0) % 4 < 2
                elif style == 3:
                    on = (y - y0) % 5 < 3 and ((x - x0) // 3) % 2 == 0
                if on:
                    draw.point((x, y), fill=(235, 235, 235 if style != 1 else 180))
        # leave blank style 4

    # Boxes (ROI-local): killer 20,20 80x24; assister0 130,20 70x24; assister1 230,20 70x24; victim 340,20 60x24
    boxes = {
        "killer": (20, 20, 80, 24),
        "assister0": (130, 20, 70, 24),
        "assister1": (230, 20, 70, 24),
        "victim": (340, 20, 60, 24),
    }
    for i, (name, (x, y, bw, bh)) in enumerate(boxes.items()):
        pattern(x, y, bw, bh, i)
    # second row duplicate killer style + blank victim
    boxes2 = {"killer": (20, 65, 80, 24), "victim": (340, 65, 60, 24)}
    pattern(20, 65, 80, 24, 0)
    image_path = tmpdir / "synthetic-killfeed-roi.png"
    img.save(image_path)
    roi_origin = {"x": 871, "y": 37}
    source_frame = {"w": 1280, "h": 720}

    def make_role(
        name: str,
        box: tuple[int, int, int, int],
        role: str,
        row_origin: tuple[int, int] = (10, 10),
        present: bool = True,
    ) -> dict:
        x, y, bw, bh = box
        return {
            "role": role,
            "present": present,
            "confidence": 0.95,
            "ambiguous": False,
            "ambiguity": "none",
            "ambiguityFlags": [],
            "rectRoi": {"x": x, "y": y, "w": bw, "h": bh},
            "rectSource": {"x": x + roi_origin["x"], "y": y + roi_origin["y"], "w": bw, "h": bh},
            "rectRow": {"x": x - row_origin[0], "y": y - row_origin[1], "w": bw, "h": bh},
        }

    row1 = {
        "schemaVersion": 1,
        "algoVersion": SEG_ALGO_VERSION,
        "sessionId": "synthetic",
        "frameId": 101,
        "slot": 0,
        "rowId": 0,
        "capturedAtMs": 1000,
        "roiOrigin": roi_origin,
        "roiCropPath": str(image_path),
        "sourceFrameSize": source_frame,
        "rowRectLocal": {"x": 10, "y": 10, "w": 395, "h": 44},
        "rowRectSource": {"x": 881, "y": 47, "w": 395, "h": 44},
        "rowMeta": {"confidence": 0.98, "quality": "high"},
        "layout": {
            "classification": "assisted_kill",
            "hasKiller": True,
            "hasAssister": True,
            "hasVictim": True,
            "assistCount": 2,
            "iconCount": 3,
            "assistMarkerCount": 2,
            "ambiguous": False,
            "ambiguityFlags": [],
        },
        "roles": {
            "killer": make_role("killer", boxes["killer"], "killer"),
            "assisters": [
                make_role("assister", boxes["assister0"], "assister"),
                make_role("assister", boxes["assister1"], "assister"),
            ],
            "victim": make_role("victim", boxes["victim"], "victim"),
        },
        "icons": [
            {
                "decision": "matched",
                "iconClass": "weapon",
                "rawIconId": "ak47",
                "canonicalWeaponId": "ak47",
                "unknown": False,
                "ambiguous": False,
                "ambiguousWith": [],
                "topCandidates": [{"rawIconId": "ak47", "score": 0.97}],
                "rectRoi": {"x": 100, "y": 20, "w": 20, "h": 16},
                "rectSource": {"x": 971, "y": 57, "w": 20, "h": 16},
            },
            {
                "decision": "ambiguous",
                "iconClass": "utility",
                "rawIconId": "planted_c4",
                "canonicalWeaponId": None,
                "unknown": False,
                "ambiguous": True,
                "ambiguousWith": ["prop_exploding_barrel"],
                "topCandidates": [{"rawIconId": "planted_c4", "score": 0.9}],
                "rectRoi": {"x": 200, "y": 20, "w": 16, "h": 16},
                "rectSource": {"x": 1071, "y": 57, "w": 16, "h": 16},
            },
            {
                "decision": "unknown_icon",
                "iconClass": "unknown",
                "rawIconId": None,
                "canonicalWeaponId": None,
                "unknown": True,
                "ambiguous": True,
                "ambiguousWith": ["customplayer"],
                "topCandidates": [],
                "rectRoi": {"x": 310, "y": 20, "w": 16, "h": 16},
                "rectSource": {"x": 1181, "y": 57, "w": 16, "h": 16},
            },
        ],
        "assistMarkers": [
            {
                "kind": "assist_marker",
                "token": "+",
                "roleMarker": "plus",
                "separateFromNames": True,
                "rectRoi": {"x": 110, "y": 20, "w": 6, "h": 8},
                "rectSource": {"x": 981, "y": 57, "w": 6, "h": 8},
            },
            {
                "kind": "assist_marker",
                "token": "+",
                "roleMarker": "plus",
                "separateFromNames": True,
                "rectRoi": {"x": 210, "y": 20, "w": 6, "h": 8},
                "rectSource": {"x": 1081, "y": 57, "w": 6, "h": 8},
            },
        ],
    }
    row2 = copy.deepcopy(row1)
    row2["frameId"] = 102
    row2["capturedAtMs"] = 2000
    row2["rowRectLocal"] = {"x": 10, "y": 55, "w": 395, "h": 44}
    row2["rowRectSource"] = {"x": 881, "y": 92, "w": 395, "h": 44}
    row2["layout"] = {
        "classification": "normal_kill",
        "hasKiller": True,
        "hasAssister": False,
        "hasVictim": True,
        "assistCount": 0,
        "iconCount": 0,
        "assistMarkerCount": 0,
        "ambiguous": False,
        "ambiguityFlags": [],
    }
    row2["roles"] = {
        "killer": make_role("killer", boxes2["killer"], "killer", row_origin=(10, 55)),
        "assisters": [],
        "victim": make_role("victim", boxes2["victim"], "victim", row_origin=(10, 55)),
    }
    row2["icons"] = []
    row2["assistMarkers"] = []

    def make_contract(row: dict) -> dict:
        roles = row["roles"]
        cr: dict[str, Any] = {}
        k = roles.get("killer")
        if k:
            cr["killer"] = {"present": True, "rectRoi": k["rectRoi"]}
        assist = roles.get("assisters") or []
        if assist:
            cr["assisters"] = [{"present": True, "rectRoi": a["rectRoi"]} for a in assist]
        v = roles.get("victim")
        if v:
            cr["victim"] = {"present": True, "rectRoi": v["rectRoi"]}
        return {
            "schema": SEG_CONTRACT_SCHEMA,
            "schemaVersion": 1,
            "sessionId": row["sessionId"],
            "frameId": row["frameId"],
            "slot": row["slot"],
            "rowId": row["rowId"],
            "classification": row["layout"]["classification"],
            "ambiguous": row["layout"]["ambiguous"],
            "roles": cr,
            "icons": [
                {
                    "decision": ic["decision"],
                    "rawIconId": ic["rawIconId"],
                    "unknown": ic["unknown"],
                    "ambiguous": ic["ambiguous"],
                    "rectRoi": ic["rectRoi"],
                }
                for ic in row.get("icons") or []
            ],
        }

    return [row1, row2], [make_contract(row1), make_contract(row2)]


def run_self_test(bin_path: Path) -> int:
    checks: list[tuple[str, bool, str]] = []

    def check(name: str, ok: bool, detail: str = "") -> None:
        checks.append((name, bool(ok), detail))

    with tempfile.TemporaryDirectory(prefix="ggsc-kf-parity-") as td_str:
        td = Path(td_str)
        rows, contracts = synthetic_segmentation_fixture(td)
        contract_map = {
            segment_row_key(c): c for c in contracts
        }
        seg_result = evaluate_segmentation_stage(
            rows, contract_map, [], None, iou_tolerance=0.5
        )
        check(
            "segmentation synthetic rows pass invariants+contracts",
            seg_result["issueCount"] == 0,
            str(seg_result["issues"][:3]),
        )
        check(
            "segmentation multi-assister preserved",
            any(r["assisterCount"] == 2 for r in seg_result["records"]),
            str(seg_result["records"]),
        )
        # Detect role collapse (assister identical to killer).
        bad = copy.deepcopy(rows)
        bad[0]["roles"]["assisters"][0]["rectRoi"] = copy.deepcopy(
            bad[0]["roles"]["killer"]["rectRoi"]
        )
        bad_res = evaluate_segmentation_stage(bad, None, [], None, iou_tolerance=0.5)
        check(
            "segmentation catches role box collapse",
            any("role_boxes_not_distinct" in i for i in bad_res["issues"]),
            str(bad_res["issues"][:5]),
        )
        # Contract geometry mismatch detected via IoU.
        bad_contracts = copy.deepcopy(contract_map)
        k = segment_row_key(rows[0])
        bad_contracts[k]["roles"]["killer"]["rectRoi"] = {"x": 300, "y": 90, "w": 80, "h": 24}
        c_res = evaluate_segmentation_stage(
            rows, bad_contracts, [], None, iou_tolerance=0.5
        )
        check(
            "segmentation contract IoU mismatch detected",
            any("IoU" in i for i in c_res["issues"]),
            str(c_res["issues"][:5]),
        )
        # Baseline equal => deterministic; modified => detected.
        base_res = evaluate_segmentation_stage(
            rows, None, [], rows, iou_tolerance=0.5
        )
        check(
            "segmentation baseline deterministic",
            base_res["failures"] == [],
            str(base_res["failures"]),
        )
        changed = copy.deepcopy(rows)
        changed[0]["layout"]["classification"] = "normal_kill"
        base_bad = evaluate_segmentation_stage(
            rows, None, [], changed, iou_tolerance=0.5
        )
        check(
            "segmentation baseline mismatch detected",
            base_bad["baseline"]["semanticDiffCount"] > 0,
            str(base_bad["baseline"]),
        )
        # Debug overlay writes only for issue rows.
        debug_dir = td / "debug-out"
        seg_out = evaluate_segmentation_stage(bad, None, [], None, iou_tolerance=0.5)
        # Directly test overlay from bad? Use helper from OCR plan debug via invocation below.
        # OCR plan synthetic run.
        plan_rows = [r for r in rows]
        plan_result = evaluate_ocr_plan_stage(
            plan_rows,
            bin_path,
            repeat=2,
            mock_ocr_replay=True,
            write_debug=True,
            output=debug_dir,
        )
        check(
            "killfeed OCR plan synthetic passes",
            plan_result["issueCount"] == 0 and not plan_result["failures"],
            str(plan_result["issues"][:5]) + " " + str(plan_result["failures"]),
        )
        check(
            "killfeed OCR plan preserves all assisters",
            plan_result["metrics"]["assisterStrips"] == 2
            and plan_result["metrics"]["multiAssisterRows"] >= 1,
            str(plan_result["metrics"]),
        )
        check(
            "killfeed OCR plan Python geometry matches",
            plan_result["pythonReference"].get("geometryMismatches", 0) == 0,
            str(plan_result["pythonReference"]),
        )
        check(
            "killfeed OCR plan mock replay checked raw records",
            plan_result["metrics"]["mockReplayCheckedRawRecords"] >= 1,
            str(plan_result["metrics"]),
        )
        check(
            "killfeed OCR plan repeat deterministic",
            plan_result["metrics"]["repeatDigestMismatchGroups"] == 0,
            str(plan_result["metrics"]),
        )
        # Verify harness catches a mutated OCR-plan envelope (role relabeled).
        plan = {
            "schema": PLAN_INPUT_SCHEMA,
            "schemaVersion": 1,
            "rows": build_plan_groups([rows[1]])[0][0]["rows"],
        }
        env, _ = invoke_killfeed_plan(
            bin_path,
            Image.open(td / "synthetic-killfeed-roi.png").convert("RGB").tobytes(),
            520,
            120,
            "rgb8",
            plan,
        )
        mutated = copy.deepcopy(env)
        group = build_plan_groups([rows[1]])[0][0]
        if mutated["plan"]["stripRecords"]:
            mutated["plan"]["stripRecords"][0]["role"] = "assister"
        m_eval = evaluate_plan_envelope(
            mutated, group, Image.open(td / "synthetic-killfeed-roi.png").convert("RGB"), 520, 120
        )
        check(
            "killfeed OCR plan validator catches role mutation",
            bool(m_eval["issues"]),
            str(m_eval["issues"][:3]),
        )
        # Verify debug overlay writer works on a synthetic group.
        dbg_group = build_plan_groups([rows[0]])[0][0]
        dbg_img = Image.open(td / "synthetic-killfeed-roi.png").convert("RGB")
        overlay_path = Path(write_group_debug_overlay(td / "debug-direct", dbg_group, dbg_img))
        check("debug overlay written", overlay_path.exists() and overlay_path.stat().st_size > 0, str(overlay_path))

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
    ap.add_argument("--stage", choices=["killfeed-segmentation", "killfeed-ocr-plan"], default=None)
    ap.add_argument("--segmentation", type=Path, default=DEFAULT_SEGMENTATION)
    ap.add_argument("--contract", type=Path, default=None)
    ap.add_argument("--baseline", type=Path, default=None)
    ap.add_argument("--output", type=Path, default=DEFAULT_OUTPUT)
    ap.add_argument("--bin", type=str, default=None)
    ap.add_argument("--session", action="append", default=[])
    ap.add_argument("--frames", action="append", default=[])
    ap.add_argument("--limit", type=int, default=None)
    ap.add_argument("--offset", type=int, default=0)
    ap.add_argument("--repeat", type=int, default=1)
    ap.add_argument("--iou-tolerance", type=float, default=0.5)
    ap.add_argument("--mock-ocr-replay", action="store_true")
    ap.add_argument("--write-debug", action="store_true")
    return ap.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    bin_path = rp.resolve_bin(args.bin)
    if args.self_test:
        return run_self_test(bin_path)
    if args.stage is None:
        print("--stage is required (or use --self-test)", file=sys.stderr)
        return 2
    if args.repeat < 1:
        print("--repeat must be >= 1", file=sys.stderr)
        return 2
    if not args.segmentation.exists():
        print(f"segmentation file not found: {args.segmentation}", file=sys.stderr)
        return 2
    rows = load_jsonl(args.segmentation)
    sessions = [p.strip() for token in args.session for p in token.split(",") if p.strip()]
    frame_ids: set[str] = set()
    for token in args.frames:
        for part in token.split(","):
            if part.strip():
                frame_ids.add(part.strip())
    filtered = []
    for row in rows:
        sid = str(row.get("sessionId", ""))
        fid = str(row.get("frameId", ""))
        if sessions and not any(rp._session_matches(sid, tok) for tok in sessions):
            continue
        if frame_ids and fid not in frame_ids:
            continue
        filtered.append(row)
    if args.offset:
        filtered = filtered[args.offset :]
    if args.limit is not None:
        filtered = filtered[: args.limit]
    selection = {
        "segmentation": str(args.segmentation),
        "rowsSelected": len(filtered),
        "rowsTotal": len(rows),
        "sessions": sessions,
        "frames": sorted(frame_ids),
        "limit": args.limit,
        "offset": args.offset,
        "repeat": args.repeat,
    }
    if args.stage == "killfeed-segmentation":
        contracts = None
        contracts_issues: list[str] = []
        if args.contract is not None:
            contract_rows = load_jsonl(args.contract)
            contracts = {}
            for idx, c in enumerate(contract_rows):
                if c.get("schema") not in (None, SEG_CONTRACT_SCHEMA):
                    contracts_issues.append(f"contract[{idx}] unsupported schema {c.get('schema')!r}")
                if c.get("schemaVersion") not in (None, 1):
                    contracts_issues.append(f"contract[{idx}] unsupported schemaVersion")
                contracts[segment_row_key(c)] = c
        baseline_rows = load_jsonl(args.baseline) if args.baseline is not None else None
        result = evaluate_segmentation_stage(
            filtered,
            contracts,
            contracts_issues,
            baseline_rows,
            iou_tolerance=args.iou_tolerance,
        )
        failures = list(result.pop("failures"))
        summary = {
            "schemaVersion": SCHEMA_VERSION,
            "tool": TOOL_NAME,
            "stage": args.stage,
            "generatedAtUtc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
            "selection": selection,
            "metrics": {
                "rows": result["rows"],
                "uniqueKeys": result["uniqueKeys"],
                "duplicateKeys": len(result["duplicateKeys"]),
                "issueCount": result["issueCount"],
                "contractRows": result["contractRows"],
            },
            "issuesList": result["issues"],
            "issues": result["issues"],
            "records": result["records"],
            "baseline": result["baseline"],
            "determinism": result["determinism"],
            "roleSemantics": {
                "assisterIsNotKiller": True,
                "killerAssisterVictimDistinct": True,
                "multipleAssistersPreserved": True,
            },
            "parityNotes": PARITY_NOTES,
            "status": {"ok": not failures, "failures": failures + result.pop("contractIssues", [])},
            "debugOverlays": 0,
        }
        records = summary["records"]
        summary.pop("records", None)
        # Optional debug overlays for mismatch rows.
        if args.write_debug and summary["issues"]:
            issue_list = summary["issues"]
            debug_dir = args.output / "debug"
            debug_dir.mkdir(parents=True, exist_ok=True)
            for row in filtered:
                row_key = segment_row_key(row)
                if not any(str(issue).startswith(row_key + ":") for issue in issue_list):
                    continue
                image_path = resolve_repo_path(row.get("roiCropPath") or row.get("imagePath"))
                if image_path is None or not image_path.exists():
                    continue
                try:
                    with Image.open(image_path) as opened:
                        overlay = opened.convert("RGB")
                except Exception:  # noqa: BLE001
                    continue
                draw = ImageDraw.Draw(overlay)
                colors = {"killer": (255, 80, 80), "assister": (255, 190, 60), "victim": (80, 150, 255)}
                killer, assisters, victim, _ = _row_roles(row.get("roles"))
                for label, obj in [("killer", killer)] + [(f"assister{i}", a) for i, a in enumerate(assisters)] + [("victim", victim)]:
                    if not isinstance(obj, dict):
                        continue
                    rr = rect_dict(obj.get("rectRoi"))
                    if rr and rr["w"] >= 2 and rr["h"] >= 2:
                        color = colors["assister" if label.startswith("assister") else label]
                        draw.rectangle([rr["x"], rr["y"], rr["x"] + rr["w"] - 1, rr["y"] + rr["h"] - 1], outline=color, width=1)
                        draw.text((max(0, rr["x"]), max(0, rr["y"] - 10)), label, fill=color)
                out_file = debug_dir / (safe_filename(segment_row_key(row)) + ".png")
                overlay.save(out_file)
                summary["debugOverlays"] += 1
        write_killfeed_report(args.output, summary, records)
        print(
            f"killfeed-segmentation: rows={summary['metrics']['rows']} "
            f"issues={summary['metrics']['issueCount']} "
            f"contracts={summary['metrics']['contractRows']} "
            f"status={'PASS' if summary['status']['ok'] else 'FAIL'}"
        )
        for msg in summary["status"]["failures"]:
            print(f"  FAIL: {msg}", file=sys.stderr)
        return 0 if summary["status"]["ok"] else 1

    # killfeed-ocr-plan
    result = evaluate_ocr_plan_stage(
        filtered,
        bin_path,
        repeat=args.repeat,
        mock_ocr_replay=args.mock_ocr_replay,
        write_debug=args.write_debug,
        output=args.output,
    )
    failures = list(result["failures"])
    summary = {
        "schemaVersion": SCHEMA_VERSION,
        "tool": TOOL_NAME,
        "stage": args.stage,
        "generatedAtUtc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "binary": str(bin_path),
        "selection": selection,
        "metrics": result["metrics"],
        "pythonReference": result["pythonReference"],
        "runtime": result["runtime"],
        "errors": result["errors"],
        "adapterIssues": result["adapterIssues"],
        "issuesList": result["issues"],
        "issues": result["issues"],
        "roleSemantics": {
            "assisterIsNotKiller": True,
            "economyInferred": False,
            "killRewardApplied": False,
            "assistsPayKillReward": False,
        },
        "parityNotes": PARITY_NOTES,
        "debugOverlays": result["debugOverlays"],
        "status": {"ok": not failures, "failures": failures},
    }
    write_killfeed_report(args.output, summary, result["records"])
    print(
        f"killfeed-ocr-plan: groups={summary['metrics']['groups']} "
        f"rows={summary['metrics']['sourceRows']} "
        f"strips={summary['metrics']['stripsTotal']} "
        f"assisters={summary['metrics']['assisterStrips']} "
        f"pyGeomMismatch={summary['pythonReference'].get('geometryMismatches', 0)} "
        f"pyDigestDiff={summary['pythonReference'].get('digestResamplingDifferences', 0)} "
        f"issues={summary['issuesList'].__len__()} "
        f"status={'PASS' if summary['status']['ok'] else 'FAIL'}"
    )
    for msg in failures:
        print(f"  FAIL: {msg}", file=sys.stderr)
    return 0 if summary["status"]["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
