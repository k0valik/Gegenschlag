#!/usr/bin/env python3
"""Stage 0 scoreboard OCR scan/parse over the local scoreboard ROI candidates.

Early, opportunistic validation of the pinned OCR probe + model-free
`gegenschlag-vision segment --kind scoreboard` parser on the Stage 0
scoreboard candidates.  Runs the external pinned probe over each candidate
scoreboard ROI crop, saves raw probe JSON, passes it (with crop offset/geometry)
to `gegenschlag-vision`, saves parsed extraction JSON, and writes a local
summary of detection/parse/identity/field/metrics.

Stdlib only.  No network, no GUI, no probe/model changes.  Raw names and crops
stay under the gitignored `eval/` tree; nothing here is committed.

Typical local use (from repo root, on the validation laptop):

    python3 crates/engine/scripts/vision/scoreboard_scan.py \
        --corpus eval/vision/corpus \
        --ground-truth eval/vision/ground-truth \
        --out eval/vision/scoreboard-scan

    # default tier is medium (preferred accuracy); tiny|small|medium selectable
    python3 crates/engine/scripts/vision/scoreboard_scan.py --tier medium --reuse-ocr
    python3 crates/engine/scripts/vision/scoreboard_scan.py --tier small --reuse-ocr

    # compare existing per-tier outputs without re-running OCR
    python3 crates/engine/scripts/vision/scoreboard_scan.py --compare small,medium

    # single image smoke
    python3 crates/engine/scripts/vision/scoreboard_scan.py \
        --candidates eval/vision/corpus/scoreboard_candidates.jsonl \
        --limit 1 --no-roster

Outputs (gitignored):
    eval/vision/scoreboard-scan/raw/<tier>/<session>/frame-XXXXXXXX.json
    eval/vision/scoreboard-scan/parsed/<tier>/<session>/frame-XXXXXXXX.json
    eval/vision/scoreboard-scan/rosters/<session>.json           (derived GT)
    eval/vision/scoreboard-scan/summary-<tier>.json
"""
from __future__ import annotations

import argparse
import json
import re
import statistics
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[4]
DEFAULT_CORPUS = REPO_ROOT / "eval" / "vision" / "corpus"
DEFAULT_GT = REPO_ROOT / "eval" / "vision" / "ground-truth"
DEFAULT_OUT = REPO_ROOT / "eval" / "vision" / "scoreboard-scan"
DEFAULT_PROBE = REPO_ROOT / "eval" / "ocr" / "probe" / "target" / "release" / "ocr-probe"
DEFAULT_MODELS = REPO_ROOT / "prior-art" / "ocr-rs" / "models"

SCHEMA_VERSION = 1
TOOL_NAME = "crates/engine/scripts/vision/scoreboard_scan.py"

# Fallback geometry for the Stage 0 1280x720 scoreboard ROI crops.
DEFAULT_FRAME_W = 1280
DEFAULT_FRAME_H = 720
DEFAULT_ROI = {"x": 206, "y": 173, "w": 872, "h": 367}

FIELD_NAMES = (
    "money",
    "kills",
    "deaths",
    "assists",
    "hsPercent",
    "damage",
    "equipmentValue",
)

TIERS = ("tiny", "small", "medium")


def repo_relative(path: Path) -> str:
    try:
        return str(path.resolve().relative_to(REPO_ROOT.resolve()))
    except ValueError:
        return str(path.resolve())


def load_jsonl(path: Path) -> list[dict[str, Any]]:
    out: list[dict[str, Any]] = []
    if not path.is_file():
        return out
    for line in path.read_text().splitlines():
        line = line.strip()
        if line:
            out.append(json.loads(line))
    return out


def loose_norm(text: str) -> str:
    """OCR-tolerant comparison normalization (mirrors vision-validation.py)."""
    out = []
    for ch in (text or "").lower():
        if ch in " _-[]()|.,:;'\"/\\·♥•-":
            continue
        if ch == "0":
            ch = "o"
        elif ch in ("1", "l", "i"):
            ch = "1"
        elif ch == "5":
            ch = "s"
        elif ch == "8":
            ch = "b"
        out.append(ch)
    return "".join(out)


def text_matches_roster_name(text: str | None, roster_names: list[str]) -> str | None:
    """Loose OCR text -> ground-truth roster name match (substring tolerant)."""
    if not text:
        return None
    norm = loose_norm(text)
    if not norm:
        return None
    for name in roster_names:
        rn = loose_norm(name)
        if not rn:
            continue
        if norm == rn or (len(rn) >= 3 and rn in norm):
            return name
    return None


def find_cli(explicit: str | None) -> Path:
    if explicit:
        return Path(explicit)
    for candidate in (
        REPO_ROOT / "target" / "release" / "gegenschlag-vision",
        REPO_ROOT / "target" / "debug" / "gegenschlag-vision",
    ):
        if candidate.is_file():
            return candidate
    return REPO_ROOT / "target" / "release" / "gegenschlag-vision"


def derive_roster_map(
    candidates: list[dict[str, Any]],
    frames_by_key: dict[tuple[str, int], dict[str, Any]],
    ground_truth_dir: Path,
    roster_out_dir: Path,
    enabled: bool,
) -> dict[str, dict[str, Any]]:
    """Derive a local per-session roster from ground-truth demo metadata.

    Returns {sessionId: {"path": Path|None, "names": [...], "steamids": set,
    "demoKey": ...}}.  Raw names stay in the gitignored out dir.
    """
    sessions: dict[str, dict[str, Any]] = {}
    for cand in candidates:
        sid = cand["sessionId"]
        if sid in sessions:
            continue
        frame = frames_by_key.get((sid, cand["frameId"]), {})
        demo = (
            (frame.get("matchLink") or {}).get("demo")
            or frame.get("demo")
            or ""
        )
        demo_key = Path(demo).stem if demo else ""
        info: dict[str, Any] = {
            "path": None,
            "names": [],
            "steamids": set(),
            "demoKey": demo_key,
            "error": None,
        }
        sessions[sid] = info
        if not enabled or not demo_key:
            continue
        meta_path = ground_truth_dir / demo_key / "meta.json"
        if not meta_path.is_file():
            info["error"] = f"missing ground-truth meta: {meta_path}"
            continue
        try:
            meta = json.loads(meta_path.read_text())
        except Exception as exc:  # noqa: BLE001
            info["error"] = f"invalid ground-truth meta: {exc}"
            continue
        roster = meta.get("roster") or []
        players = []
        for entry in roster:
            name = entry.get("name")
            steamid = entry.get("steamid") or entry.get("steamId")
            if not name:
                continue
            info["names"].append(name)
            if steamid:
                info["steamids"].add(steamid)
            item: dict[str, Any] = {"name": name}
            if steamid:
                item["steamId"] = steamid
            aliases = [a for a in (entry.get("aliases") or []) if a and a != name]
            if aliases:
                item["aliases"] = aliases
            players.append(item)
        if not players:
            info["error"] = f"ground-truth meta has empty roster: {meta_path}"
            continue
        roster_path = roster_out_dir / f"{sid}.json"
        roster_path.parent.mkdir(parents=True, exist_ok=True)
        roster_path.write_text(
            json.dumps({"players": players}, indent=2, sort_keys=True) + "\n"
        )
        info["path"] = roster_path
    return sessions


def run_probe(
    *,
    probe_bin: Path,
    models_dir: Path,
    tier: str,
    image: Path,
    raw_path: Path,
    threads: int,
    min_conf: float,
    timeout_s: float,
    reuse: bool,
) -> dict[str, Any]:
    raw_path.parent.mkdir(parents=True, exist_ok=True)
    if reuse and raw_path.is_file():
        try:
            raw = json.loads(raw_path.read_text())
        except Exception as exc:  # noqa: BLE001
            return {"error": f"invalid reused OCR JSON: {exc}", "wallMs": 0.0}
        elapsed_ms = raw.get("total_elapsed_ms") or 0.0
        return {
            "error": None,
            "wallMs": float(elapsed_ms),
            "reused": True,
            "probeElapsedMs": raw.get("total_elapsed_ms"),
            "resultCount": raw.get("result_count", len(raw.get("results") or raw.get("tokens") or [])),
            "peakRssKb": (raw.get("proc_stats_after") or {}).get("peak_rss_kb"),
        }
    det = models_dir / f"PP-OCRv6_{tier}_det.mnn"
    rec = models_dir / f"PP-OCRv6_{tier}_rec.mnn"
    charset = models_dir / f"ppocr_keys_v6_{tier}.txt"
    for p in (det, rec, charset):
        if not p.is_file():
            return {"error": f"missing model/charset: {p}", "wallMs": 0.0}
    cmd = [
        str(probe_bin),
        str(det),
        str(rec),
        str(charset),
        str(image),
        "--threads",
        str(threads),
        "--min-conf",
        str(min_conf),
        "--warmup",
        "0",
        "--runs",
        "1",
        "--json-out",
        str(raw_path),
    ]
    start = time.perf_counter()
    try:
        proc = subprocess.run(
            cmd, text=True, capture_output=True, timeout=timeout_s
        )
    except subprocess.TimeoutExpired:
        return {"error": f"probe timeout after {timeout_s}s", "wallMs": (time.perf_counter() - start) * 1000}
    except OSError as exc:
        return {"error": f"probe exec failed: {exc}", "wallMs": (time.perf_counter() - start) * 1000}
    wall_ms = (time.perf_counter() - start) * 1000
    if proc.returncode != 0:
        return {
            "error": f"probe exit {proc.returncode}: {(proc.stderr or proc.stdout).strip()[:400]}",
            "wallMs": wall_ms,
        }
    if not raw_path.is_file():
        return {"error": "probe produced no JSON output", "wallMs": wall_ms}
    try:
        raw = json.loads(raw_path.read_text())
    except Exception as exc:  # noqa: BLE001
        return {"error": f"invalid probe JSON: {exc}", "wallMs": wall_ms}
    return {
        "error": None,
        "wallMs": wall_ms,
        "reused": False,
        "probeElapsedMs": raw.get("total_elapsed_ms"),
        "resultCount": raw.get(
            "result_count", len(raw.get("results") or raw.get("tokens") or [])
        ),
        "peakRssKb": (raw.get("proc_stats_after") or {}).get("peak_rss_kb"),
    }


def run_cli(
    *,
    cli_bin: Path,
    raw_path: Path,
    parsed_path: Path,
    frame_w: int,
    frame_h: int,
    roi: dict[str, int],
    roster_path: Path | None,
    timeout_s: float,
    parser_min_token_conf: float | None,
) -> dict[str, Any]:
    if not cli_bin.is_file():
        return {"error": f"missing gegenschlag-vision CLI: {cli_bin}", "wallMs": 0.0}
    cmd = [
        str(cli_bin),
        "segment",
        "--kind",
        "scoreboard",
        "--ocr",
        str(raw_path),
        "--width",
        str(frame_w),
        "--height",
        str(frame_h),
        "--ocr-offset",
        f"{int(roi['x'])},{int(roi['y'])}",
        "--compact",
    ]
    if roster_path is not None:
        cmd += ["--roster", str(roster_path)]
    if parser_min_token_conf is not None:
        cmd += ["--min-token-conf", str(parser_min_token_conf)]
    start = time.perf_counter()
    try:
        proc = subprocess.run(cmd, text=True, capture_output=True, timeout=timeout_s)
    except subprocess.TimeoutExpired:
        return {"error": f"cli timeout after {timeout_s}s", "wallMs": (time.perf_counter() - start) * 1000}
    except OSError as exc:
        return {"error": f"cli exec failed: {exc}", "wallMs": (time.perf_counter() - start) * 1000}
    wall_ms = (time.perf_counter() - start) * 1000
    if proc.returncode != 0:
        return {
            "error": f"cli exit {proc.returncode}: {(proc.stderr or proc.stdout).strip()[:400]}",
            "wallMs": wall_ms,
        }
    try:
        parsed = json.loads(proc.stdout)
    except Exception as exc:  # noqa: BLE001
        return {"error": f"invalid cli JSON: {exc}", "wallMs": wall_ms}
    parsed_path.parent.mkdir(parents=True, exist_ok=True)
    parsed_path.write_text(json.dumps(parsed, indent=2, sort_keys=True) + "\n")
    return {"error": None, "wallMs": wall_ms, "parsed": parsed}


def extract_rows(scoreboard: dict[str, Any] | None) -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    if not scoreboard:
        return rows
    for team_idx, team in enumerate(scoreboard.get("teams") or []):
        side = team.get("side")
        for row in team.get("players") or []:
            identity = row.get("identity")
            resolved = None
            if identity:
                resolved = {
                    "status": identity.get("status"),
                    "key": identity.get("key"),
                    "steamId": identity.get("steamId"),
                    "canonicalName": identity.get("canonicalName"),
                    "confidence": identity.get("confidence"),
                    "tier": identity.get("tier"),
                    "reason": identity.get("reason"),
                }
            rows.append(
                {
                    "teamIndex": team_idx,
                    "side": side,
                    "rowV": row.get("rowV"),
                    "nameText": row.get("nameText"),
                    "fieldsFound": row.get("fieldsFound"),
                    "confidence": row.get("confidence"),
                    "money": row.get("money"),
                    "kills": row.get("kills"),
                    "deaths": row.get("deaths"),
                    "assists": row.get("assists"),
                    "hsPercent": row.get("hsPercent"),
                    "damage": row.get("damage"),
                    "equipmentValue": row.get("equipmentValue"),
                    "resolved": resolved,
                    "warnings": row.get("warnings") or [],
                }
            )
    return rows


def normalize_warning(text: str) -> str:
    text = re.sub(r"row v=\d+(?:\.\d+)?", "row v=<v>", text)
    text = re.sub(r"only \d+ player rows parsed", "only N player rows parsed", text)
    text = re.sub(r"only \d+/\d+ fields parsed", "only N/M fields parsed", text)
    text = re.sub(r"OCR team score \d+ differs from round-history half-wins sum \d+", "OCR team score differs from round-history sum", text)
    return text


def summarize_scan(
    frame_records: list[dict[str, Any]],
    *,
    tier: str,
    roster_info: dict[str, dict[str, Any]],
    args: dict[str, Any],
) -> dict[str, Any]:
    totals: dict[str, Any] = {
        "frames": len(frame_records),
        "byLabel": {},
        "probeErrors": 0,
        "cliErrors": 0,
        "probeWallMsTotal": 0.0,
        "cliWallMsTotal": 0.0,
        "probePeakRssKbMax": 0,
        "probePeakRssKbMean": 0.0,
        "probePeakRssKbSamples": 0,
        "rows": 0,
        "detected": 0,
        "teamsParsed": 0,
        "rowsComplete10": 0,
        "warnings": {},
        "fieldsPresent": {f: 0 for f in FIELD_NAMES},
        "fieldCoverageFrames": {f: 0 for f in FIELD_NAMES},
        "identityStatus": {},
        "rawTextRosterMatched": 0,
        "resolvedToGtRoster": 0,
        "rawTextResolvedAny": 0,
        "distinctRawRosterPlayers": 0,
        "distinctResolvedGtPlayers": 0,
        "header": {
            "mode": 0,
            "map": 0,
            "timer": 0,
            "columns": 0,
            "halfWins": 0,
            "roundHistoryLabels": 0,
        },
        "teamSides": {"CT": 0, "T": 0, "other": 0},
        "teamScoresPresent": 0,
        "teamScoreDerivedWarnings": 0,
    }
    by_label: dict[str, dict[str, Any]] = {}
    for rec in frame_records:
        label = rec.get("label") or "unknown"
        bucket = by_label.setdefault(
            label,
            {
                "frames": 0,
                "framesWithRows": 0,
                "detected": 0,
                "rows": 0,
                "rawTextRosterMatched": 0,
                "resolvedRows": 0,
            },
        )
        bucket["frames"] += 1
        if rec.get("probeError"):
            totals["probeErrors"] += 1
        if rec.get("cliError"):
            totals["cliErrors"] += 1
        totals["probeWallMsTotal"] += rec.get("probeWallMs") or 0.0
        totals["cliWallMsTotal"] += rec.get("cliWallMs") or 0.0
        rss = rec.get("probePeakRssKb")
        if isinstance(rss, (int, float)) and rss > 0:
            totals["probePeakRssKbSamples"] += 1
            totals["probePeakRssKbMax"] = max(totals["probePeakRssKbMax"], int(rss))
            totals["probePeakRssKbMean"] += float(rss)
        if rec.get("detected"):
            totals["detected"] += 1
            bucket["detected"] += 1
        rows = rec.get("rows") or []
        totals["rows"] += len(rows)
        bucket["rows"] += len(rows)
        if rows:
            bucket["framesWithRows"] += 1
        if len(rows) == 10:
            totals["rowsComplete10"] += 1
        if rec.get("teams"):
            totals["teamsParsed"] += 1
        for team in rec.get("teams") or []:
            side = team.get("side")
            if side in ("CT", "T"):
                totals["teamSides"][side] += 1
            else:
                totals["teamSides"]["other"] += 1
            if team.get("score") is not None:
                totals["teamScoresPresent"] += 1
            for w in team.get("teamWarnings") or team.get("warnings") or []:
                if "derived from round-history" in w:
                    totals["teamScoreDerivedWarnings"] += 1
        header = rec.get("header") or {}
        if header.get("mode"):
            totals["header"]["mode"] += 1
        if header.get("map"):
            totals["header"]["map"] += 1
        if header.get("timer"):
            totals["header"]["timer"] += 1
        if header.get("columns"):
            totals["header"]["columns"] += 1
        if header.get("halfWins"):
            totals["header"]["halfWins"] += 1
        if header.get("roundHistoryLabels"):
            totals["header"]["roundHistoryLabels"] += 1
        present_in_frame: set[str] = set()
        gt_names = (roster_info.get(rec["sessionId"]) or {}).get("names") or []
        gt_steamids = (roster_info.get(rec["sessionId"]) or {}).get("steamids") or set()
        matched_raw_players: set[str] = set()
        matched_resolved_players: set[str] = set()
        for row in rows:
            for field in FIELD_NAMES:
                if row.get(field) is not None:
                    totals["fieldsPresent"][field] += 1
                    present_in_frame.add(field)
            raw_match = text_matches_roster_name(row.get("nameText"), gt_names)
            if raw_match:
                totals["rawTextRosterMatched"] += 1
                bucket["rawTextRosterMatched"] += 1
                matched_raw_players.add(raw_match)
            resolved = row.get("resolved")
            status = resolved.get("status") if resolved else "none"
            totals["identityStatus"][status] = totals["identityStatus"].get(status, 0) + 1
            if resolved and resolved.get("status") == "resolved":
                bucket["resolvedRows"] += 1
                key = resolved.get("steamId") or resolved.get("key")
                if gt_steamids and key in gt_steamids:
                    totals["resolvedToGtRoster"] += 1
                    canonical = resolved.get("canonicalName")
                    if canonical:
                        matched_resolved_players.add(canonical)
                if raw_match:
                    totals["rawTextResolvedAny"] += 1
            for w in row.get("warnings") or []:
                nw = normalize_warning(w)
                totals["warnings"][nw] = totals["warnings"].get(nw, 0) + 1
        for field in present_in_frame:
            totals["fieldCoverageFrames"][field] += 1
        totals["distinctRawRosterPlayers"] += len(matched_raw_players)
        totals["distinctResolvedGtPlayers"] += len(matched_resolved_players)
        for w in rec.get("warnings") or []:
            nw = normalize_warning(w)
            totals["warnings"][nw] = totals["warnings"].get(nw, 0) + 1

    frames_n = max(1, len(frame_records))
    rows_n = max(1, totals["rows"])
    totals["byLabel"] = by_label
    if totals["probePeakRssKbSamples"]:
        totals["probePeakRssKbMean"] = round(
            totals["probePeakRssKbMean"] / totals["probePeakRssKbSamples"], 1
        )
    totals["probeWallMsMean"] = round(totals["probeWallMsTotal"] / frames_n, 1)
    totals["cliWallMsMean"] = round(totals["cliWallMsTotal"] / frames_n, 2)
    totals["rowsMeanPerFrame"] = round(totals["rows"] / frames_n, 2)
    totals["fieldsPresentFractionOfRows"] = {
        f: round(v / rows_n, 3) for f, v in totals["fieldsPresent"].items()
    }
    totals["warnings"] = dict(
        sorted(totals["warnings"].items(), key=lambda kv: (-kv[1], kv[0]))
    )
    return {
        "schemaVersion": SCHEMA_VERSION,
        "generatedAt": datetime.now(timezone.utc).isoformat(),
        "tool": TOOL_NAME,
        "tier": tier,
        "args": args,
        "totals": totals,
        "rosters": {
            sid: {
                "demoKey": info.get("demoKey"),
                "playerCount": len(info.get("names") or []),
                "error": info.get("error"),
            }
            for sid, info in roster_info.items()
        },
        "frames": frame_records,
    }


def scan(args: argparse.Namespace) -> dict[str, Any]:
    corpus = Path(args.corpus)
    out_dir = Path(args.out)
    ground_truth_dir = Path(args.ground_truth)
    roster_out_dir = out_dir / "rosters"

    candidates = load_jsonl(Path(args.candidates))
    labels = {
        (r["sessionId"], int(r["frameId"])): r
        for r in load_jsonl(corpus / "scoreboard_labels.jsonl")
    }
    frames = {
        (r["sessionId"], int(r["frameId"])): r
        for r in load_jsonl(corpus / "frames.jsonl")
    }
    if args.session:
        candidates = [c for c in candidates if c["sessionId"] in args.session]
    if args.limit:
        candidates = candidates[: args.limit]

    roster_info = derive_roster_map(
        candidates,
        frames,
        ground_truth_dir,
        roster_out_dir,
        enabled=not args.no_roster,
    )
    probe_bin = Path(args.probe_bin)
    cli_bin = find_cli(args.cli_bin)
    models_dir = Path(args.models_dir)

    frame_records: list[dict[str, Any]] = []
    for idx, cand in enumerate(candidates):
        sid = cand["sessionId"]
        fid = int(cand["frameId"])
        frame_meta = frames.get((sid, fid), {})
        label_meta = labels.get((sid, fid), {})
        seed_label = cand.get("seedLabel") or label_meta.get("label") or "unknown"
        roi_box = (
            (frame_meta.get("roiBoxes") or {}).get("scoreboard")
            or DEFAULT_ROI
        )
        # roiBoxes.scoreboard includes x/y/w/h plus normalized/reference fields.
        roi = {
            "x": int(roi_box.get("x", DEFAULT_ROI["x"])),
            "y": int(roi_box.get("y", DEFAULT_ROI["y"])),
            "w": int(roi_box.get("w", DEFAULT_ROI["w"])),
            "h": int(roi_box.get("h", DEFAULT_ROI["h"])),
        }
        frame_w = int(frame_meta.get("width") or DEFAULT_FRAME_W)
        frame_h = int(frame_meta.get("height") or DEFAULT_FRAME_H)
        image = corpus / (cand.get("roiCrops", {}).get("scoreboard") or "")
        if not cand.get("roiCrops", {}).get("scoreboard") or not image.is_file():
            image = corpus / "rois" / "scoreboard" / sid / f"frame-{fid:08d}.png"
        raw_path = out_dir / "raw" / args.tier / sid / f"frame-{fid:08d}.json"
        parsed_path = out_dir / "parsed" / args.tier / sid / f"frame-{fid:08d}.json"
        print(
            f"[{idx + 1}/{len(candidates)}] {sid} frame-{fid:08d} ({seed_label})",
            file=sys.stderr,
            flush=True,
        )
        rec: dict[str, Any] = {
            "rank": cand.get("rank"),
            "sessionId": sid,
            "frameId": fid,
            "label": seed_label,
            "round": frame_meta.get("round"),
            "roundPhase": frame_meta.get("roundPhase"),
            "map": frame_meta.get("map"),
            "image": repo_relative(image),
            "roi": roi,
            "frameWidth": frame_w,
            "frameHeight": frame_h,
            "probeError": None,
            "cliError": None,
            "probeWallMs": 0.0,
            "cliWallMs": 0.0,
            "detected": False,
            "detection": None,
            "header": {},
            "teams": [],
            "rows": [],
            "warnings": [],
            "assumptions": [],
            "conflicts": [],
        }
        if not image.is_file():
            rec["probeError"] = f"missing crop: {repo_relative(image)}"
            frame_records.append(rec)
            continue
        probe_res = run_probe(
            probe_bin=probe_bin,
            models_dir=models_dir,
            tier=args.tier,
            image=image,
            raw_path=raw_path,
            threads=args.threads,
            min_conf=args.min_conf,
            timeout_s=args.probe_timeout,
            reuse=args.reuse_ocr,
        )
        rec["probeWallMs"] = round(probe_res.get("wallMs", 0.0), 2)
        rec["probeReused"] = probe_res.get("reused", False)
        rec["probeReportedMs"] = probe_res.get("probeElapsedMs")
        rec["resultCount"] = probe_res.get("resultCount")
        rec["probePeakRssKb"] = probe_res.get("peakRssKb")
        if probe_res.get("error"):
            rec["probeError"] = probe_res["error"]
            frame_records.append(rec)
            continue
        roster_path = (roster_info.get(sid) or {}).get("path")
        cli_res = run_cli(
            cli_bin=cli_bin,
            raw_path=raw_path,
            parsed_path=parsed_path,
            frame_w=frame_w,
            frame_h=frame_h,
            roi=roi,
            roster_path=roster_path,
            timeout_s=args.cli_timeout,
            parser_min_token_conf=args.parser_min_token_conf,
        )
        rec["cliWallMs"] = round(cli_res.get("wallMs", 0.0), 2)
        if cli_res.get("error"):
            rec["cliError"] = cli_res["error"]
            frame_records.append(rec)
            continue
        parsed = cli_res["parsed"]
        sb = parsed.get("scoreboard") or {}
        detection = sb.get("detection") or {}
        rec["detected"] = bool(detection.get("detected"))
        rec["detection"] = {
            "detected": bool(detection.get("detected")),
            "score": detection.get("score"),
            "confidence": detection.get("confidence"),
            "evidence": detection.get("evidence") or [],
        }
        header = sb.get("header") or {}
        rec["header"] = {
            "mode": header.get("mode"),
            "map": header.get("map"),
            "timer": header.get("timer"),
            "columns": header.get("columns") or [],
            "auxTokens": header.get("auxTokens") or [],
            "lossBonus": header.get("lossBonus"),
            "roundHistoryLabels": header.get("roundHistoryLabels") or [],
            "halfWins": header.get("halfWins"),
        }
        rec["columns"] = sb.get("columns") or {}
        rec["teams"] = [
            {
                "teamIndex": ti,
                "side": team.get("side"),
                "name": team.get("name"),
                "score": team.get("score"),
                "alive": team.get("alive"),
                "aliveTotal": team.get("aliveTotal"),
                "rowCount": len(team.get("players") or []),
                "teamWarnings": team.get("warnings") or [],
            }
            for ti, team in enumerate(sb.get("teams") or [])
        ]
        rec["rows"] = extract_rows(sb)
        rec["warnings"] = sb.get("warnings") or []
        rec["assumptions"] = sb.get("assumptions") or []
        conflicts: list[str] = []
        for team in rec["teams"]:
            for w in team.get("teamWarnings") or []:
                if "differs" in w or "missing" in w or "not parsed" in w:
                    conflicts.append(w)
        rec["conflicts"] = conflicts
        rec["inputTokens"] = parsed.get("inputTokens")
        rec["parsed"] = repo_relative(parsed_path)
        rec["raw"] = repo_relative(raw_path)
        frame_records.append(rec)

    summary = summarize_scan(
        frame_records,
        tier=args.tier,
        roster_info=roster_info,
        args={
            "corpus": repo_relative(corpus),
            "tier": args.tier,
            "threads": args.threads,
            "minConf": args.min_conf,
            "parserMinTokenConf": args.parser_min_token_conf,
            "roster": not args.no_roster,
            "reuseOcr": args.reuse_ocr,
            "probe": repo_relative(probe_bin),
            "cli": repo_relative(cli_bin),
        },
    )
    out_dir.mkdir(parents=True, exist_ok=True)
    summary_path = (
        Path(args.summary_out)
        if args.summary_out
        else out_dir / f"summary-{args.tier}.json"
    )
    summary_path.parent.mkdir(parents=True, exist_ok=True)
    summary_path.write_text(json.dumps(summary, indent=2, sort_keys=True) + "\n")
    print(f"summary: {repo_relative(summary_path)}", file=sys.stderr)
    return summary


def self_test() -> None:
    """Pure self-test without probe/models/CLI/corpus files."""
    assert loose_norm("COUNTER- Wini420") == "counterw1n142o"
    assert text_matches_roster_name("TERRORISTS philippol0rd", ["philippol0rd", "KoLT"]) == "philippol0rd"
    assert text_matches_roster_name("wini420", ["Wini420"]) == "Wini420"
    assert text_matches_roster_name("xyz", ["KoLT"]) is None
    assert normalize_warning("row v=0.27: only 6/7 fields parsed") == "row v=<v>: only N/M fields parsed"
    assert normalize_warning("only 9 player rows parsed; scoreboard may be partial/occluded") == "only N player rows parsed; scoreboard may be partial/occluded"
    # Synthetic frame records through summarize_scan.
    rec_ok = {
        "sessionId": "s1",
        "frameId": 1,
        "label": "positive",
        "detected": True,
        "probeWallMs": 10.0,
        "cliWallMs": 2.0,
        "header": {"mode": "Competitive", "timer": "1:20", "columns": ["Kills"]},
        "teams": [{"side": "CT", "score": 5, "teamWarnings": []}],
        "rows": [
            {
                "nameText": "alpha_one",
                "fieldsFound": 6,
                "kills": 10,
                "deaths": 5,
                "assists": 2,
                "hsPercent": 50.0,
                "damage": 1234,
                "money": None,
                "equipmentValue": None,
                "resolved": {
                    "status": "resolved",
                    "key": "765",
                    "steamId": "765",
                    "canonicalName": "alpha_one",
                },
                "warnings": ["money column missing"],
            }
        ],
        "warnings": ["row v=0.27: money column missing"],
        "assumptions": [],
    }
    rec_miss = {
        "sessionId": "s1",
        "frameId": 2,
        "label": "negative",
        "detected": False,
        "probeWallMs": 10.0,
        "cliWallMs": 2.0,
        "teams": [],
        "rows": [],
        "warnings": [],
        "assumptions": [],
    }
    roster_info = {"s1": {"names": ["alpha_one"], "steamids": {"765"}}}
    summary = summarize_scan([rec_ok, rec_miss], tier="small", roster_info=roster_info, args={})
    t = summary["totals"]
    assert t["frames"] == 2
    assert t["detected"] == 1
    assert t["rows"] == 1
    assert t["fieldsPresent"]["kills"] == 1
    assert t["fieldsPresent"]["money"] == 0
    assert t["identityStatus"]["resolved"] == 1
    assert t["resolvedToGtRoster"] == 1
    assert t["warnings"]["row v=<v>: money column missing"] == 1
    assert t["warnings"]["money column missing"] == 1
    assert t["byLabel"]["positive"]["detected"] == 1
    assert t["byLabel"]["negative"]["detected"] == 0
    # Default tier decision: medium preferred, all three tiers remain selectable.
    assert parse_args(["--self-test"]).tier == "medium"
    assert set(TIERS) == {"tiny", "small", "medium"}
    print("self-test ok")


def _load_tier_frame(
    out_dir: Path, tier: str, sid: str, fid: int
) -> tuple[dict[str, Any] | None, dict[str, Any] | None, dict[str, Any] | None]:
    raw_path = out_dir / "raw" / tier / sid / f"frame-{fid:08d}.json"
    parsed_path = out_dir / "parsed" / tier / sid / f"frame-{fid:08d}.json"
    raw = json.loads(raw_path.read_text()) if raw_path.is_file() else None
    parsed = json.loads(parsed_path.read_text()) if parsed_path.is_file() else None
    summary_path = out_dir / f"summary-{tier}.json"
    summary = json.loads(summary_path.read_text()) if summary_path.is_file() else None
    rec = None
    if summary:
        for item in summary.get("frames") or []:
            if item.get("sessionId") == sid and int(item.get("frameId", -1)) == fid:
                rec = item
                break
    return raw, parsed, rec


def _raw_token_texts(raw: dict[str, Any] | None) -> list[str]:
    if not raw:
        return []
    items = raw.get("results") or raw.get("tokens") or []
    out = []
    for item in items:
        if isinstance(item, dict) and item.get("text") is not None:
            out.append(str(item["text"]))
    return out


def _multiset_diff(a: list[str], b: list[str]) -> tuple[list[str], list[str]]:
    from collections import Counter

    ca, cb = Counter(a), Counter(b)
    only_a = sorted((ca - cb).elements())
    only_b = sorted((cb - ca).elements())
    return only_a, only_b


def _frame_tier_metrics(
    parsed: dict[str, Any] | None,
    roster_names: list[str],
    gt_steamids: set[str],
    warnings_override: list[str] | None = None,
) -> dict[str, Any]:
    sb = (parsed or {}).get("scoreboard") or {}
    detection = sb.get("detection") or {}
    header = sb.get("header") or {}
    rows = extract_rows(sb)
    fields = {f: 0 for f in FIELD_NAMES}
    fields_total = 0
    raw_match_names: list[str] = []
    resolved_gt_names: list[str] = []
    identity_status: dict[str, int] = {}
    for row in rows:
        for f in FIELD_NAMES:
            if row.get(f) is not None:
                fields[f] += 1
                fields_total += 1
        rm = text_matches_roster_name(row.get("nameText"), roster_names)
        if rm:
            raw_match_names.append(rm)
        resolved = row.get("resolved")
        status = resolved.get("status") if resolved else "none"
        identity_status[status] = identity_status.get(status, 0) + 1
        if resolved and resolved.get("status") == "resolved":
            key = resolved.get("steamId") or resolved.get("key")
            if gt_steamids and key in gt_steamids:
                resolved_gt_names.append(resolved.get("canonicalName") or key)
    teams = sb.get("teams") or []
    team_scores = [t.get("score") for t in teams]
    derived_score_warnings = sum(
        1
        for t in teams
        for w in (t.get("warnings") or [])
        if "derived from round-history" in w
    )
    score_conflicts = sum(
        1
        for t in teams
        for w in (t.get("warnings") or [])
        if "differs from round-history" in w
    )
    warnings = warnings_override if warnings_override is not None else (sb.get("warnings") or [])
    return {
        "detected": bool(detection.get("detected")),
        "detectionScore": detection.get("score"),
        "detectionEvidence": detection.get("evidence") or [],
        "mode": header.get("mode"),
        "map": header.get("map"),
        "timer": header.get("timer"),
        "columns": header.get("columns") or [],
        "halfWins": header.get("halfWins"),
        "teamScores": team_scores,
        "teamScoresPresent": sum(1 for v in team_scores if v is not None),
        "teamDerivedScoreWarnings": derived_score_warnings,
        "teamScoreConflicts": score_conflicts,
        "teamScoreWarnings": sum(
            1
            for t in teams
            for w in (t.get("warnings") or [])
            if "team score" in w
        ),
        "rowCount": len(rows),
        "rows": [
            {
                "side": r.get("side"),
                "rowV": r.get("rowV"),
                "nameText": r.get("nameText"),
                "fieldsFound": r.get("fieldsFound"),
                "confidence": r.get("confidence"),
                "money": r.get("money"),
                "kills": r.get("kills"),
                "deaths": r.get("deaths"),
                "assists": r.get("assists"),
                "hsPercent": r.get("hsPercent"),
                "damage": r.get("damage"),
                "equipmentValue": r.get("equipmentValue"),
                "identityStatus": (r.get("resolved") or {}).get("status") if r.get("resolved") else None,
                "identityCanonical": (r.get("resolved") or {}).get("canonicalName") if r.get("resolved") else None,
            }
            for r in rows
        ],
        "fields": fields,
        "fieldsTotal": fields_total,
        "rawRosterMatches": len(raw_match_names),
        "distinctRawRosterMatches": len(set(raw_match_names)),
        "resolvedGtRows": len(resolved_gt_names),
        "distinctResolvedGtPlayers": len(set(resolved_gt_names)),
        "identityStatus": identity_status,
        "warningCount": len(warnings),
        "warnings": warnings,
    }


def _compare_frame_diffs(
    sid: str,
    fid: int,
    label: str,
    raw_a: dict[str, Any] | None,
    parsed_a: dict[str, Any] | None,
    raw_b: dict[str, Any] | None,
    parsed_b: dict[str, Any] | None,
    roster_names: list[str],
    gt_steamids: set[str],
) -> dict[str, Any]:
    ma = _frame_tier_metrics(parsed_a, roster_names, gt_steamids)
    mb = _frame_tier_metrics(parsed_b, roster_names, gt_steamids)
    texts_a = _raw_token_texts(raw_a)
    texts_b = _raw_token_texts(raw_b)
    only_a, only_b = _multiset_diff(texts_a, texts_b)
    fixes: list[str] = []
    regressions: list[str] = []
    if not ma["detected"] and mb["detected"]:
        (fixes if label == "positive" else regressions).append("detection added")
    elif ma["detected"] and not mb["detected"]:
        (regressions if label == "positive" else fixes).append("detection removed")
    ra, rb = ma["rowCount"], mb["rowCount"]
    if ra != rb:
        da = abs(ra - 10)
        db = abs(rb - 10)
        if db < da:
            fixes.append(f"row count closer to 10 ({ra}->{rb})")
        elif db > da:
            regressions.append(f"row count further from 10 ({ra}->{rb})")
    if mb["rawRosterMatches"] > ma["rawRosterMatches"]:
        fixes.append(f"raw roster matches +{mb['rawRosterMatches'] - ma['rawRosterMatches']}")
    elif mb["rawRosterMatches"] < ma["rawRosterMatches"]:
        regressions.append(f"raw roster matches {mb['rawRosterMatches'] - ma['rawRosterMatches']}")
    if mb["resolvedGtRows"] > ma["resolvedGtRows"]:
        fixes.append(f"resolved GT rows +{mb['resolvedGtRows'] - ma['resolvedGtRows']}")
    elif mb["resolvedGtRows"] < ma["resolvedGtRows"]:
        regressions.append(f"resolved GT rows {mb['resolvedGtRows'] - ma['resolvedGtRows']}")
    if mb["fieldsTotal"] > ma["fieldsTotal"]:
        fixes.append(f"fields parsed +{mb['fieldsTotal'] - ma['fieldsTotal']}")
    elif mb["fieldsTotal"] < ma["fieldsTotal"]:
        regressions.append(f"fields parsed {mb['fieldsTotal'] - ma['fieldsTotal']}")
    for field in FIELD_NAMES:
        fa, fb = ma["fields"][field], mb["fields"][field]
        if fb > fa:
            fixes.append(f"{field} rows +{fb - fa}")
        elif fb < fa:
            regressions.append(f"{field} rows {fb - fa}")
    da, db = ma["teamScoresPresent"], mb["teamScoresPresent"]
    if db > da:
        fixes.append(f"team scores present +{db - da}")
    elif db < da:
        regressions.append(f"team scores present {db - da}")
    ca, cb = ma["teamScoreConflicts"], mb["teamScoreConflicts"]
    if cb < ca:
        fixes.append(f"team score conflicts -{ca - cb}")
    elif cb > ca:
        regressions.append(f"team score conflicts +{cb - ca}")
    for hf in ("mode", "timer", "map"):
        va, vb = ma[hf], mb[hf]
        if va and not vb:
            regressions.append(f"header {hf} lost ({va!r}->{vb!r})")
        elif not va and vb:
            fixes.append(f"header {hf} gained ({vb!r})")
        elif va and vb and va != vb:
            fixes.append(f"header {hf} changed ({va!r}->{vb!r}) [check]")
    raw_texts_a = set(texts_a)
    raw_texts_b = set(texts_b)
    return {
        "sessionId": sid,
        "frameId": fid,
        "label": label,
        "warningDelta": mb["warningCount"] - ma["warningCount"],
        "tierA": ma,
        "tierB": mb,
        "rawOcr": {
            "tokenCountA": len(texts_a),
            "tokenCountB": len(texts_b),
            "sharedTokenTexts": len(raw_texts_a & raw_texts_b),
            "onlyInA": only_a[:40],
            "onlyInB": only_b[:40],
            "onlyInACount": len(only_a),
            "onlyInBCount": len(only_b),
        },
        "rowNameChanges": [
            {
                "rowIndex": i,
                "nameA": (ra_row or {}).get("nameText"),
                "nameB": (rb_row or {}).get("nameText"),
            }
            for i, (ra_row, rb_row) in enumerate(zip(ma["rows"], mb["rows"]))
            if (ra_row or {}).get("nameText") != (rb_row or {}).get("nameText")
        ][:20],
        "numericChanges": [
            {
                "rowIndex": i,
                "nameA": (ra_row or {}).get("nameText"),
                "nameB": (rb_row or {}).get("nameText"),
                "changes": {
                    f: {"A": ra_row.get(f), "B": rb_row.get(f)}
                    for f in FIELD_NAMES
                    if ra_row.get(f) != rb_row.get(f)
                },
            }
            for i, (ra_row, rb_row) in enumerate(zip(ma["rows"], mb["rows"]))
            if any(ra_row.get(f) != rb_row.get(f) for f in FIELD_NAMES)
        ][:20],
        "fixes": fixes,
        "regressions": regressions,
        "net": "fixed" if fixes and not regressions else "regressed" if regressions and not fixes else "mixed" if fixes and regressions else "same",
    }


def compare_tiers(args: argparse.Namespace) -> dict[str, Any]:
    tiers = [t.strip() for t in args.compare.split(",") if t.strip()]
    if len(tiers) != 2:
        raise SystemExit("--compare expects two comma-separated tiers, e.g. small,medium")
    tier_a, tier_b = tiers
    out_dir = Path(args.out)
    corpus = Path(args.corpus)
    candidates = load_jsonl(Path(args.candidates))
    if args.session:
        candidates = [c for c in candidates if c["sessionId"] in args.session]
    if args.limit:
        candidates = candidates[: args.limit]
    labels = {
        (r["sessionId"], int(r["frameId"])): r
        for r in load_jsonl(corpus / "scoreboard_labels.jsonl")
    }
    frames = {
        (r["sessionId"], int(r["frameId"])): r
        for r in load_jsonl(corpus / "frames.jsonl")
    }
    roster_info = derive_roster_map(
        candidates,
        frames,
        Path(args.ground_truth),
        out_dir / "rosters",
        enabled=not args.no_roster,
    )
    per_frame: list[dict[str, Any]] = []
    tier_totals: dict[str, dict[str, Any]] = {
        tier_a: {"frames": 0, "detected": 0, "rows": 0, "fieldsTotal": 0, "rawRosterMatches": 0, "resolvedGtRows": 0, "warnings": 0, "tokens": 0},
        tier_b: {"frames": 0, "detected": 0, "rows": 0, "fieldsTotal": 0, "rawRosterMatches": 0, "resolvedGtRows": 0, "warnings": 0, "tokens": 0},
    }
    category_counts: dict[str, int] = {}
    net_counts = {"fixed": 0, "regressed": 0, "mixed": 0, "same": 0}
    for cand in candidates:
        sid = cand["sessionId"]
        fid = int(cand["frameId"])
        label = cand.get("seedLabel") or labels.get((sid, fid), {}).get("label") or "unknown"
        roster_names = (roster_info.get(sid) or {}).get("names") or []
        gt_steamids = (roster_info.get(sid) or {}).get("steamids") or set()
        raw_a, parsed_a, _ = _load_tier_frame(out_dir, tier_a, sid, fid)
        raw_b, parsed_b, _ = _load_tier_frame(out_dir, tier_b, sid, fid)
        diff = _compare_frame_diffs(sid, fid, label, raw_a, parsed_a, raw_b, parsed_b, roster_names, gt_steamids)
        per_frame.append(diff)
        for tier, raw, parsed in ((tier_a, raw_a, parsed_a), (tier_b, raw_b, parsed_b)):
            metrics = _frame_tier_metrics(parsed, roster_names, gt_steamids)
            t = tier_totals[tier]
            t["frames"] += 1
            t["detected"] += int(metrics["detected"])
            t["rows"] += metrics["rowCount"]
            t["fieldsTotal"] += metrics["fieldsTotal"]
            t["rawRosterMatches"] += metrics["rawRosterMatches"]
            t["resolvedGtRows"] += metrics["resolvedGtRows"]
            t["warnings"] += metrics["warningCount"]
            t["tokens"] += len(_raw_token_texts(raw))
        net_counts[diff["net"]] += 1
        for msg in diff["fixes"]:
            key = re.sub(r"\(.*?\)", "(...)", msg)
            key = re.sub(r"[+-]?\d+", "N", key)
            category_counts[f"fix: {key}"] = category_counts.get(f"fix: {key}", 0) + 1
        for msg in diff["regressions"]:
            key = re.sub(r"\(.*?\)", "(...)", msg)
            key = re.sub(r"[+-]?\d+", "N", key)
            category_counts[f"regression: {key}"] = category_counts.get(f"regression: {key}", 0) + 1
    summaries = {}
    for tier in (tier_a, tier_b):
        sp = out_dir / f"summary-{tier}.json"
        if sp.is_file():
            s = json.loads(sp.read_text())
            t = s.get("totals") or {}
            summaries[tier] = {
                "probeWallMsMean": t.get("probeWallMsMean"),
                "probeWallMsTotal": t.get("probeWallMsTotal"),
                "probePeakRssKbMax": t.get("probePeakRssKbMax"),
                "probePeakRssKbMean": t.get("probePeakRssKbMean"),
                "cliWallMsMean": t.get("cliWallMsMean"),
                "detectedByLabel": {
                    lbl: b.get("detected") for lbl, b in (t.get("byLabel") or {}).items()
                },
                "rowsComplete10": t.get("rowsComplete10"),
                "identityStatus": t.get("identityStatus"),
                "fieldsPresent": t.get("fieldsPresent"),
                "rawTextRosterMatched": t.get("rawTextRosterMatched"),
                "resolvedToGtRoster": t.get("resolvedToGtRoster"),
                "probeErrors": t.get("probeErrors"),
                "cliErrors": t.get("cliErrors"),
            }
    result = {
        "schemaVersion": SCHEMA_VERSION,
        "generatedAt": datetime.now(timezone.utc).isoformat(),
        "tool": TOOL_NAME,
        "compare": [tier_a, tier_b],
        "totals": tier_totals,
        "summaries": summaries,
        "netCounts": net_counts,
        "changeCategories": dict(sorted(category_counts.items(), key=lambda kv: (-kv[1], kv[0]))),
        "frames": per_frame,
    }
    json_path = out_dir / f"compare-{tier_a}-vs-{tier_b}.json"
    json_path.write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")
    md_lines = [
        f"# Scoreboard OCR tier comparison: {tier_a} vs {tier_b}",
        "",
        f"Generated: {result['generatedAt']}",
        "",
        "## Totals",
        "",
        f"| metric | {tier_a} | {tier_b} |",
        "|---|---|---|",
    ]
    for metric in ("frames", "detected", "rows", "fieldsTotal", "rawRosterMatches", "resolvedGtRows", "warnings", "tokens"):
        md_lines.append(f"| {metric} | {tier_totals[tier_a][metric]} | {tier_totals[tier_b][metric]} |")
    if summaries:
        for metric in ("probeWallMsMean", "probePeakRssKbMax", "probePeakRssKbMean", "cliWallMsMean", "rowsComplete10"):
            md_lines.append(
                f"| {metric} | {summaries.get(tier_a, {}).get(metric)} | {summaries.get(tier_b, {}).get(metric)} |"
            )
    md_lines += ["", f"Net frame outcomes: `{net_counts}`", "", "## Top change categories", ""]
    for cat, count in list(result["changeCategories"].items())[:25]:
        md_lines.append(f"- {count}x {cat}")
    md_lines += [
        "",
        "## Per-frame summary",
        "",
        f"| frame | label | net | rows {tier_a}->{tier_b} | raw roster match | resolved GT | fields | warn delta | fixes | regressions |",
        "|---|---|---|---|---|---|---|---|---|---|",
    ]
    for d in per_frame:
        a, b = d["tierA"], d["tierB"]
        md_lines.append(
            f"| {d['frameId']} ({d['sessionId'][-6:]}) | {d['label']} | {d['net']} | {a['rowCount']}->{b['rowCount']} | "
            f"{a['rawRosterMatches']}->{b['rawRosterMatches']} | {a['resolvedGtRows']}->{b['resolvedGtRows']} | "
            f"{a['fieldsTotal']}->{b['fieldsTotal']} | {d['warningDelta']:+d} | {'; '.join(d['fixes']) or '-'} | {'; '.join(d['regressions']) or '-'} |"
        )
    md_lines += ["", "### Numeric field value changes (same-position rows)", ""]
    for d in per_frame:
        if d["numericChanges"]:
            md_lines.append(f"- frame {d['frameId']} ({d['sessionId'][-6:]}):")
            for nc in d["numericChanges"]:
                ch = ", ".join(f"{k} {v['A']}->{v['B']}" for k, v in nc["changes"].items())
                md_lines.append(f"  - row {nc['rowIndex']} {nc['nameA']!r}->{nc['nameB']!r}: {ch}")
    md_path = out_dir / f"compare-{tier_a}-vs-{tier_b}.md"
    md_path.write_text("\n".join(md_lines) + "\n")
    print(f"comparison: {repo_relative(json_path)} , {repo_relative(md_path)}", file=sys.stderr)
    return result


def parse_args(argv: list[str]) -> argparse.Namespace:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--corpus", default=str(DEFAULT_CORPUS))
    ap.add_argument("--ground-truth", default=str(DEFAULT_GT))
    ap.add_argument("--candidates", default=None, help="candidates JSONL (default <corpus>/scoreboard_candidates.jsonl)")
    ap.add_argument("--out", default=str(DEFAULT_OUT))
    ap.add_argument("--probe-bin", default=str(DEFAULT_PROBE))
    ap.add_argument("--models-dir", default=str(DEFAULT_MODELS))
    ap.add_argument("--cli-bin", default=None, help="gegenschlag-vision binary (default auto release/debug)")
    ap.add_argument("--tier", default="medium", choices=TIERS, help="OCR model tier (default: medium; tiny|small|medium selectable)")
    ap.add_argument("--threads", type=int, default=2)
    ap.add_argument("--min-conf", type=float, default=0.15)
    ap.add_argument("--parser-min-token-conf", type=float, default=None, help="optional --min-token-conf passed to CLI (default: parser 0.30)")
    ap.add_argument("--no-roster", action="store_true", help="do not derive local per-session ground-truth rosters")
    ap.add_argument("--reuse-ocr", action="store_true", help="reuse existing raw probe JSON when present")
    ap.add_argument("--session", action="append", default=None, help="filter session id (repeatable)")
    ap.add_argument("--limit", type=int, default=None)
    ap.add_argument("--summary-out", default=None)
    ap.add_argument("--probe-timeout", type=float, default=120.0)
    ap.add_argument("--cli-timeout", type=float, default=60.0)
    ap.add_argument("--compare", default=None, help="compare existing tier outputs, e.g. small,medium (skips OCR scan)")
    ap.add_argument("--self-test", action="store_true")
    args = ap.parse_args(argv)
    if args.candidates is None:
        args.candidates = str(Path(args.corpus) / "scoreboard_candidates.jsonl")
    return args


def main(argv: list[str]) -> int:
    args = parse_args(argv)
    if args.self_test:
        self_test()
        return 0
    if args.compare:
        comparison = compare_tiers(args)
        print(json.dumps({"netCounts": comparison["netCounts"], "totals": comparison["totals"], "summaries": comparison["summaries"]}, indent=2, sort_keys=True))
        return 0
    summary = scan(args)
    totals = summary["totals"]
    print(
        json.dumps(
            {
                "frames": totals["frames"],
                "detected": totals["detected"],
                "teamsParsed": totals["teamsParsed"],
                "rows": totals["rows"],
                "rowsComplete10": totals["rowsComplete10"],
                "identityStatus": totals["identityStatus"],
                "probeErrors": totals["probeErrors"],
                "cliErrors": totals["cliErrors"],
                "probeWallMsMean": totals["probeWallMsMean"],
                "probePeakRssKbMax": totals["probePeakRssKbMax"],
                "byLabel": totals["byLabel"],
            },
            indent=2,
            sort_keys=True,
        )
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
