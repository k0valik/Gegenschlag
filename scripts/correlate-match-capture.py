#!/usr/bin/env python3
"""Correlate an archived local CS2 GSI/OBS capture with one demo/match.

A GSI session directory can contain menu/wait payloads and, if the app is left running,
more than one match. This tool:

  - scans `payloads.ndjson` and splits map-bearing payloads into logical match runs using
    map/mode + map.phase/round chronology (mirroring the engine's new-session rules);
  - selects the run matching the demo's ground truth (map + round count) when available,
    otherwise the latest complete run;
  - writes the selected raw lines unchanged to `payloads.match.ndjson`, starting from the
    first map-bearing payload (`raw.map` present; map is not None) through gameover —
    warmup/early-match if the session started there, or live round if joined mid-match;
  - updates `match-link.json` with the payload match window and OBS capture coverage,
    including manifest correlation (round/phase/frame timestamps) so late starts or
    retention-evicted early frames are explicit;
  - with `--trim-outside-frames`, removes archived OBS frames/manifest entries that do not
    correlate to the selected match window (pre-match main menu/loading, post-gameover menu
    waiting, map-less or other-match frames) so those screenshots are not retained and the
    economy/vision pipeline never receives them. This updates the archived capture tree only;
    raw `payloads.ndjson` and events are never modified.

This is archive prep only: no OCR, calibration, model evaluation, or test suite is run here.

Usage:
  python3 scripts/correlate-match-capture.py \
    --capture eval/gsi-captures/<sessionId> \
    --demo demos/<match>.dem \
    [--match-link eval/gsi-captures/<sessionId>/match-link.json] \
    [--trim-outside-frames] [--json]
  python3 scripts/correlate-match-capture.py --self-test
"""

from __future__ import annotations

import argparse
import json
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_GT_INDEX = ROOT / "eval" / "vision" / "ground-truth" / "index.json"


def parse_raw(entry: dict) -> dict:
    raw = entry.get("raw")
    if isinstance(raw, str):
        try:
            raw = json.loads(raw)
        except Exception:
            return {}
    return raw if isinstance(raw, dict) else {}


def num_or_none(value):
    if value is None or value == "":
        return None
    try:
        n = int(value)
    except Exception:
        try:
            f = float(value)
            return int(f) if f.is_integer() else None
        except Exception:
            return None
    return n


def map_state(entry: dict):
    raw = parse_raw(entry)
    mp = raw.get("map")
    if not isinstance(mp, dict):
        return None
    name = mp.get("name") if isinstance(mp.get("name"), str) else None
    if not name:
        return None
    mode = mp.get("mode") if isinstance(mp.get("mode"), str) else None
    phase = mp.get("phase") if isinstance(mp.get("phase"), str) else None
    round_num = num_or_none(mp.get("round"))
    team_ct = mp.get("team_ct") if isinstance(mp.get("team_ct"), dict) else {}
    team_t = mp.get("team_t") if isinstance(mp.get("team_t"), dict) else {}
    score = {
        "ct": num_or_none(team_ct.get("score")),
        "t": num_or_none(team_t.get("score")),
    }
    return {"name": name, "mode": mode, "phase": phase, "round": round_num, "score": score}


def build_match_runs(payload_lines: list[str]) -> list[dict]:
    """Split payload lines into logical match runs (map-bearing only)."""
    runs = []
    cur = None
    last_phase = None

    def start_run(idx, seq, received_ms, state):
        return {
            "map": state["name"],
            "mode": state["mode"],
            "line_indices": [],
            "seq_start": seq,
            "seq_end": seq,
            "received_start": received_ms,
            "received_end": received_ms,
            "start_phase": state["phase"],
            "last_phase": state["phase"],
            "max_round": state["round"] or 0,
            "start_round": state["round"] or 0,
            "had_gameover": state["phase"] == "gameover",
            "saw_live": state["phase"] == "live",
            "live_start_ms": received_ms if state["phase"] == "live" else None,
            "last_score": state["score"],
        }

    for idx, line in enumerate(payload_lines):
        if not line.strip():
            continue
        try:
            entry = json.loads(line)
        except Exception:
            continue
        state = map_state(entry)
        if state is None:
            # Menu / waiting payloads are outside any match run; never let them mutate a run.
            continue
        seq = num_or_none(entry.get("seq"))
        received = num_or_none(entry.get("receivedAtMs")) or 0
        if cur is None:
            cur = start_run(idx, seq, received, state)
            last_phase = state["phase"]
        else:
            boundary = False
            if state["name"] != cur["map"]:
                boundary = True
            elif state["mode"] and cur["mode"] and state["mode"] != cur["mode"]:
                boundary = True
            elif cur["had_gameover"] and state["phase"] != "gameover":
                boundary = True
            elif last_phase == "warmup" and state["phase"] == "live" and cur["saw_live"]:
                boundary = True
            elif cur["max_round"] > 1 and state["round"] is not None and state["round"] + 1 < cur["max_round"]:
                boundary = True
            if boundary:
                runs.append(cur)
                cur = start_run(idx, seq, received, state)
                last_phase = state["phase"]
            else:
                last_phase = state["phase"]
        cur["line_indices"].append(idx)
        cur["seq_end"] = seq if seq is not None else cur["seq_end"]
        cur["received_end"] = received
        cur["last_phase"] = state["phase"]
        if state["round"] is not None:
            cur["max_round"] = max(cur["max_round"], state["round"])
        if state["phase"] == "gameover":
            cur["had_gameover"] = True
        if state["phase"] == "live":
            cur["saw_live"] = True
            if cur["live_start_ms"] is None:
                cur["live_start_ms"] = received
        if state["score"]["ct"] is not None or state["score"]["t"] is not None:
            cur["last_score"] = state["score"]
        cur["start_phase"] = cur["start_phase"] or state["phase"]

    if cur is not None:
        runs.append(cur)
    return runs


def load_ground_truth(demo_path: Path, gt_index: Path):
    if not gt_index.is_file():
        return None
    try:
        data = json.loads(gt_index.read_text(encoding="utf-8"))
    except Exception:
        return None
    demo_name = demo_path.name
    for entry in data.get("demos", []):
        if entry.get("demo") == demo_name or entry.get("demoKey") == demo_path.stem:
            return {
                "map": entry.get("map"),
                "mode": entry.get("mode"),
                "rounds": (entry.get("counts") or {}).get("rounds"),
                "demo": demo_name,
            }
    return None


def choose_run(runs: list[dict], gt: dict | None):
    if not runs:
        return None
    candidates = runs
    if gt:
        by_map = [r for r in candidates if gt.get("map") and r["map"] == gt["map"]]
        if by_map:
            candidates = by_map
        if gt.get("mode"):
            by_mode = [r for r in candidates if not r["mode"] or r["mode"] == gt["mode"]]
            if by_mode:
                candidates = by_mode
        expected_rounds = gt.get("rounds")
        if expected_rounds:
            def score(run):
                return (
                    0 if run["had_gameover"] else 1,
                    abs((run["max_round"] or 0) - int(expected_rounds)),
                    -run["seq_start"] if run["seq_start"] is not None else 0,
                )
            candidates = sorted(candidates, key=score)
            return candidates[0]
    complete = [r for r in candidates if r["had_gameover"]]
    pool = complete or candidates
    return sorted(pool, key=lambda r: r["seq_end"] if r["seq_end"] is not None else -1)[-1]


def frame_in_match_window(frame: dict, match_window: dict) -> tuple[bool, str | None]:
    """Decision for whether one manifest frame belongs to the selected match window."""
    corr = frame.get("correlation") if isinstance(frame.get("correlation"), dict) else {}
    flags = corr.get("flags") if isinstance(corr.get("flags"), list) else []
    if "map_removed" in flags:
        return False, "map_removed"
    if "map" in corr and corr.get("map") is None:
        return False, "map_missing"
    start_seq = num_or_none(match_window.get("startSeq"))
    end_seq = num_or_none(match_window.get("endSeq"))
    seq = num_or_none(corr.get("payloadSeq"))
    if start_seq is not None and end_seq is not None and seq is not None:
        if seq < start_seq:
            return False, "payload_before_match_window"
        if seq > end_seq:
            return False, "payload_after_match_window"
        return True, None
    start_ms = num_or_none(match_window.get("startReceivedAtMs"))
    end_ms = num_or_none(match_window.get("endReceivedAtMs"))
    captured = num_or_none(frame.get("capturedAtMs"))
    if start_ms is not None and end_ms is not None and captured is not None:
        if captured < start_ms:
            return False, "timestamp_before_match_window"
        if captured > end_ms:
            return False, "timestamp_after_match_window"
        return True, None
    # Legacy manifests without correlation/timestamp data cannot be classified; keep.
    return True, None


def compress_frame_id_ranges(frame_ids: list[int]) -> list[list[int]]:
    ids = sorted({int(frame_id) for frame_id in frame_ids if frame_id is not None})
    ranges = []
    for frame_id in ids:
        if ranges and frame_id == ranges[-1][1] + 1:
            ranges[-1][1] = frame_id
        else:
            ranges.append([frame_id, frame_id])
    return ranges


def trim_outside_frames(
    capture_dir: Path,
    manifest_path: Path,
    manifest: dict,
    frames: list[dict],
    matched_frames: list[dict],
    outside_reasons: dict[int, str],
    link: dict,
) -> dict:
    """Remove archived frames outside the selected match window and update manifest."""
    frames_dir = (capture_dir / "capture" / "frames").resolve()
    matched_ids = {frame.get("frameId") for frame in matched_frames}
    outside = [frame for frame in frames if frame.get("frameId") not in matched_ids]
    if not outside:
        return link.get("captureTrim") or {
            "enabled": True,
            "framesBefore": len(frames),
            "retainedFrames": len(matched_frames),
            "trimmedFrames": 0,
            "trimmedFrameIdRanges": [],
            "trimmedBytes": 0,
            "outsideReasons": {},
            "criteria": (
                "retain only frames correlated to the selected match payload window "
                "(map present, payloadSeq within matchWindow.startSeq..endSeq, not map_removed)"
            ),
            "purpose": (
                "Prevent economy/vision pipelines from consuming out-of-match/menu/loading/"
                "post-gameover screenshots; trimmed frames are not retained in the archive."
            ),
        }

    trimmed_frame_ids: list[int] = []
    trimmed_bytes = 0
    reason_counts: dict[str, int] = {}
    for frame in outside:
        frame_id = int(frame.get("frameId"))
        reason = outside_reasons.get(frame_id) or "outside_match_window"
        trimmed_frame_ids.append(frame_id)
        reason_counts[reason] = reason_counts.get(reason, 0) + 1
        rel_path = frame.get("filePath")
        if not rel_path:
            continue
        frame_path = (capture_dir / str(rel_path)).resolve()
        try:
            frame_path.relative_to(frames_dir)
        except ValueError as error:
            raise RuntimeError(
                f"refusing to trim frame outside capture/frames: {frame_path}"
            ) from error
        if frame_path.is_file():
            trimmed_bytes += frame_path.stat().st_size
            frame_path.unlink()

    manifest["frames"] = matched_frames
    manifest_path.write_text(
        json.dumps(manifest, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
    )
    trim_info = {
        "enabled": True,
        "framesBefore": len(frames),
        "retainedFrames": len(matched_frames),
        "trimmedFrames": len(trimmed_frame_ids),
        "trimmedFrameIdRanges": compress_frame_id_ranges(trimmed_frame_ids),
        "trimmedBytes": trimmed_bytes,
        "outsideReasons": reason_counts,
        "criteria": (
            "retain only frames correlated to the selected match payload window "
            "(map present, payloadSeq within matchWindow.startSeq..endSeq, not map_removed)"
        ),
        "purpose": (
            "Prevent economy/vision pipelines from consuming out-of-match/menu/loading/"
            "post-gameover screenshots; trimmed frames are not retained in the archive."
        ),
    }
    link["captureTrim"] = trim_info
    return trim_info


def correlate_capture(
    capture_dir: Path,
    demo_path: Path | None,
    gt_index: Path,
    trim_outside: bool = False,
):
    capture_dir = capture_dir.resolve()
    payloads_path = capture_dir / "payloads.ndjson"
    manifest_path = capture_dir / "capture" / "manifest.json"
    match_link_path = capture_dir / "match-link.json"
    if not payloads_path.is_file():
        raise FileNotFoundError(f"missing {payloads_path}")
    payload_lines = payloads_path.read_text(encoding="utf-8").splitlines()
    runs = build_match_runs(payload_lines)
    if not runs:
        raise ValueError("no map-bearing payload runs found")
    gt = load_ground_truth(demo_path, gt_index) if demo_path else None
    selected = choose_run(runs, gt)
    if selected is None:
        raise ValueError("could not select a match run")

    match_indices = selected["line_indices"]
    # Start when the map exists (`raw.map` present, usually warmup) and keep contiguous
    # match payloads through gameover. Map-less loading/client payloads are optional and
    # not needed; post-gameover waiting stays in raw only.
    selected_run_index = runs.index(selected)
    indices = match_indices
    match_payload_path = capture_dir / "payloads.match.ndjson"
    match_payload_path.write_text(
        "\n".join(payload_lines[i] for i in indices) + ("\n" if indices else ""),
        encoding="utf-8",
    )

    manifest = {}
    if manifest_path.is_file():
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    frames = manifest.get("frames") or []
    start_seq = selected["seq_start"]
    end_seq = selected["seq_end"]
    start_ms = selected["received_start"]
    end_ms = selected["received_end"]
    window_for_frames = {
        "startSeq": start_seq,
        "endSeq": end_seq,
        "startReceivedAtMs": start_ms,
        "endReceivedAtMs": end_ms,
    }
    matched_frames = []
    outside_reasons: dict[int, str] = {}
    for frame in frames:
        in_window, reason = frame_in_match_window(frame, window_for_frames)
        if in_window:
            matched_frames.append(frame)
        else:
            outside_reasons[int(frame.get("frameId"))] = reason or "outside_match_window"

    def frame_round_phase(frame):
        corr = frame.get("correlation") if isinstance(frame.get("correlation"), dict) else {}
        return corr.get("round"), corr.get("roundPhase"), corr.get("mapPhase")

    coverage = None
    if matched_frames:
        first = matched_frames[0]
        last = matched_frames[-1]
        first_round, first_rphase, first_mphase = frame_round_phase(first)
        last_round, last_rphase, last_mphase = frame_round_phase(last)
        first_ms = num_or_none(first.get("capturedAtMs"))
        last_ms = num_or_none(last.get("capturedAtMs"))
        offset = None
        if selected.get("live_start_ms") is not None and first_ms is not None:
            offset = first_ms - selected["live_start_ms"]
        covers_warmup_start = first_mphase == "warmup" or first_rphase == "warmup"
        covers_start = bool(
            covers_warmup_start
            or (first_round is not None and int(first_round) <= 1 and offset is not None and offset <= 15000)
        )
        notes = []
        if not covers_start:
            notes.append(
                "retained capture does not cover match start "
                f"(first frame mapPhase={first_mphase}, round={first_round}, phase={first_rphase}; "
                "late start or frame retention eviction)"
            )
        if last_mphase == "gameover" or last_round is not None:
            start_span = (
                f"round {first_round}" if first_round is not None else f"mapPhase {first_mphase}"
            )
            notes.append(
                f"retained frames span {start_span}..round {last_round} "
                f"({first_rphase}..{last_rphase}, last mapPhase={last_mphase})"
            )
        coverage = {
            "sessionFrames": len(frames),
            "matchedFrames": len(matched_frames),
            "firstFrameId": first.get("frameId"),
            "lastFrameId": last.get("frameId"),
            "firstCapturedAtMs": first_ms,
            "lastCapturedAtMs": last_ms,
            "firstRound": first_round,
            "firstRoundPhase": first_rphase,
            "firstMapPhase": first_mphase,
            "lastRound": last_round,
            "lastRoundPhase": last_rphase,
            "lastMapPhase": last_mphase,
            "firstFrameOffsetFromLiveMs": offset,
            "coverMatchStart": covers_start,
            "note": "; ".join(notes) if notes else "retained frames cover the match start.",
        }

    first_seq = num_or_none(json.loads(payload_lines[indices[0]]).get("seq")) if indices else None
    last_seq = num_or_none(json.loads(payload_lines[indices[-1]]).get("seq")) if indices else None
    first_ms = num_or_none(json.loads(payload_lines[indices[0]]).get("receivedAtMs")) if indices else None
    last_ms = num_or_none(json.loads(payload_lines[indices[-1]]).get("receivedAtMs")) if indices else None
    match_window = {
        "payloadsFile": "payloads.match.ndjson",
        "startSeq": first_seq,
        "endSeq": last_seq,
        "startLine": indices[0] + 1 if indices else None,
        "endLine": indices[-1] + 1 if indices else None,
        "startReceivedAtMs": first_ms,
        "endReceivedAtMs": last_ms,
        "matchedPayloadCount": len(indices),
        "rawPayloadCount": len(payload_lines),
        "rawPayloadCountAtLastCorrelation": len(payload_lines),
        "excludedBefore": indices[0] if indices else 0,
        "excludedAfter": max(0, len(payload_lines) - indices[-1] - 1) if indices else len(payload_lines),
        "map": selected["map"],
        "mode": selected["mode"],
        "startPhase": selected["start_phase"],
        "endPhase": selected["last_phase"],
        "liveStartAtMs": selected.get("live_start_ms"),
        "maxRound": selected["max_round"],
        "startRound": selected["start_round"],
        "runsInRawPayloads": len(runs),
        "selectedRunIndex": selected_run_index,
    }

    link = {}
    if match_link_path.is_file():
        link = json.loads(match_link_path.read_text(encoding="utf-8"))
    if demo_path:
        try:
            demo_rel = str(demo_path.resolve().relative_to(ROOT))
        except Exception:
            demo_rel = str(demo_path)
        link["demo"] = demo_rel
    link.setdefault("map", selected["map"])
    link.setdefault("mode", selected["mode"])
    if selected.get("last_score") and (
        selected["last_score"].get("ct") is not None or selected["last_score"].get("t") is not None
    ):
        link["score"] = selected["last_score"]
    link["payloadsFile"] = "payloads.match.ndjson"
    link["matchWindow"] = match_window
    if frames:
        link["captureFrames"] = coverage["matchedFrames"] if coverage else 0
        link["captureFrameRange"] = [frames[0].get("frameId"), frames[-1].get("frameId")]
    if coverage:
        link["captureCoverage"] = coverage
    trim_info = None
    if trim_outside and frames:
        if not matched_frames:
            raise ValueError(
                "refusing to trim outside frames: no retained frames match the selected match window"
            )
        trim_info = trim_outside_frames(
            capture_dir,
            manifest_path,
            manifest,
            frames,
            matched_frames,
            outside_reasons,
            link,
        )
        if matched_frames:
            link["captureFrames"] = len(matched_frames)
            link["captureFrameRange"] = [
                matched_frames[0].get("frameId"),
                matched_frames[-1].get("frameId"),
            ]
    note_parts = ["Local-only archive under gitignored eval/ and demos/; not committed."]
    if selected["start_phase"] == "warmup":
        start_desc = "starts at map/warmup (map present)"
    else:
        start_desc = (
            f"starts at map-present payload phase={selected['start_phase']} "
            f"map.round={selected['start_round']} (joined mid-match)"
        )
    note_parts.append(
        f"Match payload slice: seq {first_seq}..{last_seq} "
        f"({len(indices)}/{len(payload_lines)} raw lines) in payloads.match.ndjson; "
        f"{start_desc}, post-gameover waiting and map-less loading excluded."
    )
    if coverage:
        note_parts.append(coverage["note"] + ".")
    if trim_info and trim_info.get("trimmedFrames"):
        note_parts.append(
            f"Trimmed {trim_info['trimmedFrames']} outside-match frame(s) "
            f"({trim_info['trimmedBytes']} bytes) from archived capture/manifest."
        )
    link["note"] = " ".join(note_parts)
    match_link_path.write_text(json.dumps(link, indent=2) + "\n", encoding="utf-8")

    return {
        "captureDir": str(capture_dir),
        "matchPayloads": str(match_payload_path),
        "matchWindow": match_window,
        "captureCoverage": coverage,
        "matchLink": str(match_link_path),
        "captureTrim": trim_info,
        "groundTruth": gt,
        "runs": [
            {
                "map": r["map"],
                "mode": r["mode"],
                "seq": [r["seq_start"], r["seq_end"]],
                "startPhase": r["start_phase"],
                "lastPhase": r["last_phase"],
                "maxRound": r["max_round"],
                "payloads": len(r["line_indices"]),
            }
            for r in runs
        ],
    }


def self_test() -> int:
    checks = []

    def check(cond, label):
        checks.append((bool(cond), label))
        if not cond:
            print(f"FAIL {label}")

    def line(seq, received, map_name, phase, round_num, ct=0, t=0):
        raw = {
            "map": {
                "name": map_name,
                "mode": "competitive",
                "phase": phase,
                "round": round_num,
                "team_ct": {"score": ct},
                "team_t": {"score": t},
            }
        }
        return json.dumps({"seq": seq, "receivedAtMs": received, "raw": raw})

    lines = [
        line(1, 1000, "de_nuke", "warmup", 0),
        line(2, 2000, "de_nuke", "live", 0),
        line(3, 3000, "de_nuke", "gameover", 1, 1, 0),
        line(4, 4000, "de_nuke", "gameover", 1, 1, 0),
        line(5, 5000, "de_nuke", "live", 0),
        line(6, 6000, "de_nuke", "gameover", 2, 2, 0),
        json.dumps({"seq": 7, "receivedAtMs": 7000, "raw": {}}),
    ]
    runs = build_match_runs(lines)
    check(len(runs) == 2, "splits two same-map matches + menu tail")
    check(runs[0]["line_indices"] == [0, 1, 2, 3], "first run excludes next match")
    check(runs[1]["line_indices"] == [4, 5], "second run starts at new warmup/live")
    check(choose_run(runs, {"map": "de_nuke", "rounds": 1})["line_indices"] == [0, 1, 2, 3], "gt round count selects first")
    check(choose_run(runs, {"map": "de_nuke", "rounds": 2})["line_indices"] == [4, 5], "gt round count selects second")
    check(choose_run(runs, None)["line_indices"] == [4, 5], "no gt selects latest complete")
    loading_lines = [json.dumps({"seq": 1, "receivedAtMs": 500, "raw": {}}), lines[0]]
    loading_runs = build_match_runs(loading_lines)
    check(loading_runs[0]["line_indices"] == [1], "map-less loading payload excluded; map warmup starts run")
    with tempfile.TemporaryDirectory() as tmp:
        cap = Path(tmp) / "cap"
        (cap / "capture").mkdir(parents=True)
        (cap / "payloads.ndjson").write_text("\n".join(lines) + "\n", encoding="utf-8")
        (cap / "capture" / "manifest.json").write_text(
            json.dumps({"frames": [{"frameId": 9, "capturedAtMs": 2500, "correlation": {"payloadSeq": 2}}]}),
            encoding="utf-8",
        )
        (cap / "match-link.json").write_text(json.dumps({"sessionId": "test"}), encoding="utf-8")
        result = correlate_capture(cap, None, Path(tmp) / "none.json")
        check(result["matchWindow"]["startSeq"] == 5, "selected latest run in temp capture")
        check(Path(cap / "payloads.match.ndjson").is_file(), "writes match payload slice")
        written = json.loads((cap / "match-link.json").read_text(encoding="utf-8"))
        check(written["payloadsFile"] == "payloads.match.ndjson", "match-link records match payload file")
    # Warmup-first frame counts as covering match start; late live frame does not.
    match_lines = [
        line(1, 1000, "de_nuke", "warmup", 0),
        line(2, 2000, "de_nuke", "live", 0),
        line(3, 3000, "de_nuke", "live", 1, 1, 0),
        line(4, 6000, "de_nuke", "gameover", 2, 2, 0),
    ]
    with tempfile.TemporaryDirectory() as tmp:
        cap = Path(tmp) / "cap"
        (cap / "capture").mkdir(parents=True)
        (cap / "payloads.ndjson").write_text("\n".join(match_lines) + "\n", encoding="utf-8")
        (cap / "match-link.json").write_text(json.dumps({"sessionId": "test", "map": "de_nuke", "mode": "competitive"}), encoding="utf-8")
        (cap / "capture" / "manifest.json").write_text(
            json.dumps(
                {
                    "frames": [
                        {
                            "frameId": 1,
                            "capturedAtMs": 1500,
                            "correlation": {
                                "payloadSeq": 1,
                                "round": None,
                                "roundPhase": None,
                                "mapPhase": "warmup",
                            },
                        },
                        {
                            "frameId": 2,
                            "capturedAtMs": 3500,
                            "correlation": {
                                "payloadSeq": 3,
                                "round": 1,
                                "roundPhase": "freezetime",
                                "mapPhase": "live",
                            },
                        },
                    ]
                }
            ),
            encoding="utf-8",
        )
        warmup_cov = correlate_capture(cap, None, Path(tmp) / "none.json")["captureCoverage"]
        check(warmup_cov["coverMatchStart"] is True, "warmup-first retained frame covers match start")
        check(warmup_cov["firstRound"] is None and warmup_cov["firstMapPhase"] == "warmup", "warmup frame keeps None round")
        # Replace with a frame that starts late at round 2 / live; must not claim match start.
        (cap / "capture" / "manifest.json").write_text(
            json.dumps(
                {
                    "frames": [
                        {
                            "frameId": 1,
                            "capturedAtMs": 4500,
                            "correlation": {
                                "payloadSeq": 3,
                                "round": 2,
                                "roundPhase": "live",
                                "mapPhase": "live",
                            },
                        }
                    ]
                }
            ),
            encoding="utf-8",
        )
        late_cov = correlate_capture(cap, None, Path(tmp) / "none.json")["captureCoverage"]
        check(late_cov["coverMatchStart"] is False, "late live frame does not cover match start")
    # Trim mode removes pre-match/menu/map-less/post-gameover frames and rewrites manifest.
    with tempfile.TemporaryDirectory() as tmp:
        cap = Path(tmp) / "cap"
        frames_dir = cap / "capture" / "frames"
        frames_dir.mkdir(parents=True)
        lines = [
            line(1, 1000, "de_nuke", "warmup", 0),
            line(2, 2000, "de_nuke", "live", 0),
            line(3, 3000, "de_nuke", "gameover", 1, 1, 0),
            json.dumps({"seq": 4, "receivedAtMs": 4000, "raw": {}}),
        ]
        (cap / "payloads.ndjson").write_text("\n".join(lines) + "\n", encoding="utf-8")
        (cap / "match-link.json").write_text(
            json.dumps({"sessionId": "trim-test", "map": "de_nuke", "mode": "competitive"}),
            encoding="utf-8",
        )
        frame_meta = [
            (10, 1500, {"payloadSeq": 1, "map": "de_nuke", "mapPhase": "warmup", "round": None, "roundPhase": None, "flags": []}),
            (11, 2500, {"payloadSeq": 2, "map": "de_nuke", "mapPhase": "live", "round": 1, "roundPhase": "live", "flags": []}),
            (12, 3500, {"payloadSeq": 3, "map": "de_nuke", "mapPhase": "gameover", "round": 1, "roundPhase": "freezetime", "flags": ["gameover"]}),
            (13, 4500, {"payloadSeq": 4, "map": "de_nuke", "mapPhase": "gameover", "round": 1, "roundPhase": "freezetime", "flags": ["gameover", "menu", "map_removed"]}),
            (14, 500, {"payloadSeq": 0, "map": None, "mapPhase": None, "round": None, "roundPhase": None, "flags": ["menu"]}),
            (15, 4800, {"payloadSeq": 4, "map": "de_nuke", "mapPhase": "gameover", "round": 1, "roundPhase": "freezetime", "flags": ["gameover"]}),
        ]
        manifest_frames = []
        for frame_id, captured, corr in frame_meta:
            rel = f"capture/frames/frame-{frame_id:08d}.jpg"
            (cap / rel).write_bytes(b"x" * (100 + frame_id))
            manifest_frames.append(
                {"frameId": frame_id, "capturedAtMs": captured, "filePath": rel, "correlation": corr}
            )
        (cap / "capture" / "manifest.json").write_text(
            json.dumps({"sessionId": "trim-test", "frames": manifest_frames}), encoding="utf-8"
        )
        result = correlate_capture(cap, None, Path(tmp) / "none.json", trim_outside=True)
        trim = result["captureTrim"]
        check(trim["framesBefore"] == 6 and trim["retainedFrames"] == 3, "trim retains only match frames")
        check(trim["trimmedFrames"] == 3 and trim["trimmedFrameIdRanges"] == [[13, 15]], "trim id ranges wrong")
        check(
            trim["outsideReasons"].get("map_removed") == 1
            and trim["outsideReasons"].get("map_missing") == 1
            and trim["outsideReasons"].get("payload_after_match_window") == 1,
            "trim outside reasons wrong",
        )
        manifest_after = json.loads((cap / "capture" / "manifest.json").read_text(encoding="utf-8"))
        check([f["frameId"] for f in manifest_after["frames"]] == [10, 11, 12], "trim manifest frames wrong")
        check((cap / "capture" / "frames" / "frame-00000010.jpg").is_file(), "trim removed retained frame")
        for removed_id in (13, 14, 15):
            check(
                not (cap / "capture" / "frames" / f"frame-{removed_id:08d}.jpg").exists(),
                f"trim failed to remove frame {removed_id}",
            )
        link_after = json.loads((cap / "match-link.json").read_text(encoding="utf-8"))
        check(link_after["captureFrames"] == 3 and link_after["captureFrameRange"] == [10, 12], "trim link frame count wrong")
        check(link_after["captureTrim"]["trimmedFrames"] == 3, "match-link missing trim summary")
    ok = all(flag for flag, _ in checks)
    print(f"correlate-match-capture self-test: {sum(1 for f, _ in checks if f)}/{len(checks)} checks")
    return 0 if ok else 1


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--capture", help="archived capture session directory under eval/gsi-captures/")
    ap.add_argument("--demo", help="demo path used to select map/round match (e.g. demos/match730_....dem)")
    ap.add_argument("--match-link", help="override match-link path (default <capture>/match-link.json)")
    ap.add_argument("--gt-index", default=str(DEFAULT_GT_INDEX), help=argparse.SUPPRESS)
    ap.add_argument(
        "--trim-outside-frames",
        action="store_true",
        help=(
            "remove archived capture frames/manifest entries outside the selected match window "
            "(pre-match/menu/map-less/post-gameover/other-match); payloads are untouched"
        ),
    )
    ap.add_argument("--self-test", action="store_true")
    ap.add_argument("--json", action="store_true")
    args = ap.parse_args(argv)
    if args.self_test:
        return self_test()
    if not args.capture:
        ap.error("--capture is required (or use --self-test)")
    capture = Path(args.capture)
    if not capture.is_absolute():
        capture = ROOT / capture
    demo = Path(args.demo) if args.demo else None
    if demo is not None and not demo.is_absolute():
        demo = ROOT / demo
    try:
        result = correlate_capture(
            capture, demo, Path(args.gt_index), trim_outside=args.trim_outside_frames
        )
    except Exception as error:
        print(f"correlate-match-capture: {error}", file=sys.stderr)
        return 2
    if args.match_link:
        # The helper always updates <capture>/match-link.json; validate a caller override
        # points at the same target rather than silently diverging.
        target = Path(args.match_link)
        if not target.is_absolute():
            target = ROOT / target
        if target.resolve() != (capture / "match-link.json").resolve():
            print("correlate-match-capture: --match-link must be <capture>/match-link.json", file=sys.stderr)
            return 2
    if args.json:
        print(json.dumps(result, indent=2))
    else:
        mw = result["matchWindow"]
        print(
            f"matched {mw['matchedPayloadCount']}/{mw['rawPayloadCount']} payload lines "
            f"seq {mw['startSeq']}..{mw['endSeq']} ({mw['map']}, {mw['maxRound']} rounds) "
            f"-> {mw['payloadsFile']}"
        )
        cov = result.get("captureCoverage")
        if cov:
            print(
                f"capture frames {cov['matchedFrames']}/{cov['sessionFrames']} "
                f"round {cov['firstRound']}..{cov['lastRound']} coverStart={cov['coverMatchStart']}: {cov['note']}"
            )
        trim = result.get("captureTrim")
        if trim:
            print(
                f"capture trim: retained {trim['retainedFrames']}/{trim['framesBefore']}, "
                f"trimmed {trim['trimmedFrames']} frame(s) "
                f"({trim['trimmedBytes']} bytes)"
            )
        if result.get("groundTruth"):
            print(f"ground truth: {result['groundTruth']}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
