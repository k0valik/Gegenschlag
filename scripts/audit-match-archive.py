#!/usr/bin/env python3
"""Read-only anomaly report for an archived CS2 GSI/OBS match capture.

This is archive sanity/diagnostics only: no OCR, demo parsing, calibration, evaluation, or raw-file
rewrites. It compares the archived raw payloads, derived events, capture manifest, and the
session-scoped slice of the app log, then writes a derived archive-audit.json report.

Usage:
  python3 scripts/audit-match-archive.py --capture eval/gsi-captures/<sessionId> [--json]
  python3 scripts/audit-match-archive.py --self-test

Warnings are actionable review flags, not proof of corruption. In particular, events.ndjson uses
the runtime's normalized effective round and can retain the last map after a map-less payload;
payloads.ndjson remains the raw source of truth.
"""

from __future__ import annotations

import argparse
import bisect
import collections
import datetime as dt
import json
import math
import re
import statistics
import sys
import tempfile
from pathlib import Path

SCHEMA_VERSION = 1
REQUEST_RE = re.compile(
    r'^\[([^]]+)\].*obs-websocket request send request="GetSourceScreenshot" '
    r'request_id="gegenschlag-(\d+)"'
)
OK_RE = re.compile(r'obs-websocket request ok request="GetSourceScreenshot" request_id="gegenschlag-(\d+)"')
FAILED_RE = re.compile(r'obs-websocket request failed request="GetSourceScreenshot" request_id="gegenschlag-(\d+)"')


def read_json(path: Path):
    return json.loads(path.read_text(encoding="utf-8"))


def read_ndjson(path: Path) -> list[dict]:
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]


def raw_payload(entry: dict) -> dict:
    raw = entry.get("raw")
    if isinstance(raw, str):
        raw = json.loads(raw)
    return raw if isinstance(raw, dict) else {}


def percentile(values: list[int], fraction: float) -> float | None:
    if not values:
        return None
    ordered = sorted(values)
    return ordered[max(0, math.ceil(len(ordered) * fraction) - 1)]


def gaps(values: list[int]) -> list[int]:
    return [b - a for a, b in zip(values, values[1:])]


def match_requests(request_times: list[int], frame_times: list[int], tolerance_ms: int = 10):
    """Greedily pair ordered timestamps; return (matched pairs, unmatched requests, unmatched frames)."""
    pairs = []
    used = set()
    j = 0
    for frame_index, frame_time in enumerate(frame_times):
        while j < len(request_times) and request_times[j] < frame_time - tolerance_ms:
            j += 1
        if j < len(request_times) and abs(request_times[j] - frame_time) <= tolerance_ms:
            pairs.append((frame_index, j))
            used.add(j)
            j += 1
    return (
        pairs,
        [i for i in range(len(request_times)) if i not in used],
        [i for i in range(len(frame_times)) if i not in {f for f, _ in pairs}],
    )


def audit(capture_dir: Path) -> dict:
    findings = []
    metrics = {}

    def flag(severity: str, code: str, message: str, **details):
        findings.append({"severity": severity, "code": code, "message": message, "details": details})

    def error(code: str, message: str, **details):
        flag("error", code, message, **details)

    def warn(code: str, message: str, **details):
        flag("warning", code, message, **details)

    def info(code: str, message: str, **details):
        flag("info", code, message, **details)

    link_path = capture_dir / "match-link.json"
    link = read_json(link_path) if link_path.exists() else None
    if link is None:
        error("missing_match_link", "match-link.json is missing; correlate the capture first")
    elif link.get("sessionId") != capture_dir.name:
        error("session_id_mismatch", "match-link sessionId does not match the archive directory",
              archived=link.get("sessionId"), directory=capture_dir.name)

    related_links = [link] if link else []
    siblings = []
    if link and link.get("demo"):
        for candidate in capture_dir.parent.glob("*/match-link.json"):
            if candidate.parent == capture_dir:
                continue
            try:
                other = read_json(candidate)
            except (OSError, ValueError):
                continue
            if other.get("demo") == link.get("demo"):
                related_links.append(other)
                siblings.append({
                    "sessionId": other.get("sessionId"),
                    "coverMatchStart": (other.get("captureCoverage") or {}).get("coverMatchStart"),
                    "maxRound": (other.get("matchWindow") or {}).get("maxRound"),
                    "score": other.get("score"),
                })
        if siblings:
            metrics["splitSessions"] = siblings
            info("split_match_archive", "This demo is archived across multiple session fragments; "
                 "interpret rounds/coverage per fragment", siblings=siblings)

    manifest_path = capture_dir / "capture" / "manifest.json"
    frames = []
    requested = []
    if not manifest_path.exists():
        info("no_capture_manifest", "No OBS capture manifest is present")
    else:
        manifest = read_json(manifest_path)
        frames = manifest.get("frames", [])
        metrics["frames"] = len(frames)
        frame_ids = [f.get("frameId") for f in frames]
        if link:
            if link.get("captureFrames") != len(frames):
                warn("capture_count_metadata", "match-link captureFrames differs from the manifest",
                     linkCount=link.get("captureFrames"), manifestCount=len(frames))
            actual_range = [frame_ids[0], frame_ids[-1]] if frame_ids else None
            if link.get("captureFrameRange") != actual_range:
                warn("capture_range_metadata", "match-link captureFrameRange differs from manifest frame IDs",
                     linkRange=link.get("captureFrameRange"), manifestRange=actual_range)
            coverage = link.get("captureCoverage") or {}
            if coverage.get("coverMatchStart") is False:
                if any(s.get("coverMatchStart") is True for s in siblings):
                    info("split_match_capture", "This fragment starts mid-match, but a sibling fragment "
                         "covers match start", siblings=siblings)
                else:
                    warn("partial_match_capture", "Capture does not cover match start; retain the coverage caveat",
                         firstRound=coverage.get("firstRound"), firstMapPhase=coverage.get("firstMapPhase"))
        if frame_ids != list(range(1, len(frames) + 1)):
            warn("frame_ids_noncontiguous", "OBS frame IDs are missing, duplicated, or out of order",
                 frameIds=frame_ids)
        missing_files = []
        bad_sizes = []
        for frame in frames:
            path = capture_dir / frame.get("filePath", "")
            if not path.exists():
                missing_files.append(frame.get("frameId"))
            elif frame.get("bytes") is not None and path.stat().st_size != frame["bytes"]:
                bad_sizes.append(frame.get("frameId"))
        if missing_files:
            error("missing_frame_files", "Manifest references missing screenshot files", frameIds=missing_files)
        if bad_sizes:
            error("frame_size_mismatch", "Screenshot sizes differ from manifest bytes", frameIds=bad_sizes)

        captured = [f.get("capturedAtMs") for f in frames]
        requested = [f.get("requestedAtMs") for f in frames]
        if captured and all(isinstance(t, int) for t in captured):
            capture_gaps = gaps(captured)
            if any(g < 0 for g in capture_gaps):
                warn("capture_time_nonmonotonic", "Screenshot capturedAtMs timestamps go backwards")
            elif capture_gaps:
                median_gap = statistics.median(capture_gaps)
                metrics["captureGapMs"] = {
                    "median": median_gap, "p95": percentile(capture_gaps, 0.95), "max": max(capture_gaps)
                }
                if max(capture_gaps) > 5000 or max(capture_gaps) > 3 * max(1, median_gap):
                    warn("capture_gap_outlier", "Screenshot cadence has a gap over 5s or 3x its median",
                         medianMs=median_gap, maxMs=max(capture_gaps))

        correlations = [f.get("correlation") for f in frames]
        present = [c for c in correlations if isinstance(c, dict)]
        metrics["correlation"] = {
            "total": len(frames), "missing": len(correlations) - len(present),
            "withinTolerance": sum(c.get("withinTolerance") is True for c in present),
            "outsideTolerance": sum(c.get("matchQuality") == "outside_tolerance" for c in present),
            "stale": sum("stale" in (c.get("flags") or []) for c in present),
            "boundaryAmbiguous": sum(c.get("boundaryAmbiguous") is True for c in present),
        }
        if metrics["correlation"]["missing"]:
            warn("missing_frame_correlation", "Some OBS frames have no GSI correlation",
                 frames=metrics["correlation"]["missing"])
        profile = []
        for key, label, threshold in (
            ("outsideTolerance", "outside_tolerance", 0.90),
            ("stale", "stale", 0.35),
            ("boundaryAmbiguous", "boundary_ambiguous", 0.15),
        ):
            count = metrics["correlation"][key]
            if present and count / len(present) > threshold:
                warn("correlation_outlier", f"Unusually many frames are marked {label}; timing is approximate",
                     frames=count, total=len(present), fraction=round(count / len(present), 4))
            elif count:
                profile.append({"flag": label, "frames": count, "fraction": round(count / len(present), 4)})
        if profile:
            info("coarse_correlation_profile", "Sparse GSI produces approximate frame timing; compare "
                 "these rates with prior archives for regressions", profile=profile)
        ages = [c.get("deltaMs") for c in present if isinstance(c.get("deltaMs"), int)]
        if ages:
            metrics["correlation"]["anchorAgeMs"] = {
                "median": statistics.median(ages), "p95": percentile(ages, 0.95), "max": max(ages)
            }
            if percentile(ages, 0.95) > 20000 or max(ages) > 30000:
                warn("correlation_anchor_age", "Frame-to-GSI anchor age is high; do not treat it as frame-exact",
                     p95Ms=percentile(ages, 0.95), maxMs=max(ages))
            elif percentile(ages, 0.95) > 5000 or max(ages) > 15000:
                info("coarse_anchor_age", "Frame-to-GSI anchor age reflects sparse GSI rather than frame-exact timing",
                     p95Ms=percentile(ages, 0.95), maxMs=max(ages))
        seqs = [c.get("payloadSeq") for c in present]
        if any(not isinstance(s, int) for s in seqs) or any(a > b for a, b in zip(seqs, seqs[1:])):
            warn("correlation_sequence_order", "Frame correlation payloadSeq values are missing or non-monotonic")

    payload_path = capture_dir / "payloads.ndjson"
    if not payload_path.exists():
        error("missing_raw_payloads", "payloads.ndjson is missing")
    payloads = read_ndjson(payload_path) if payload_path.exists() else []
    metrics["rawPayloads"] = len(payloads)
    seqs = [p.get("seq") for p in payloads]
    if seqs != list(range(1, len(payloads) + 1)):
        warn("payload_sequence_gap", "Raw payload sequence is missing, duplicated, or out of order")
    meta_path = capture_dir / "meta.json"
    meta = read_json(meta_path) if meta_path.exists() else None
    if meta is not None:
        if meta.get("sessionId") != capture_dir.name:
            error("meta_session_id_mismatch", "meta.json sessionId does not match the archive directory")
        if meta.get("payloadCount") != len(payloads):
            warn("payload_count_mismatch", "meta.json payloadCount differs from archived raw payload lines",
                 metaCount=meta.get("payloadCount"), rawCount=len(payloads))
        if link:
            for meta_key, link_key in (("mapName", "map"), ("mode", "mode"), ("roundsSeen", "roundsSeen")):
                if meta.get(meta_key) != link.get(link_key):
                    warn("session_metadata_mismatch", f"match-link {link_key} differs from meta.json {meta_key}",
                         metaValue=meta.get(meta_key), linkValue=link.get(link_key))
            final_map = next((raw_payload(p).get("map") for p in reversed(payloads)
                              if isinstance(raw_payload(p).get("map"), dict)), {})
            final_ct_map = final_map.get("team_ct") if isinstance(final_map.get("team_ct"), dict) else {}
            final_t_map = final_map.get("team_t") if isinstance(final_map.get("team_t"), dict) else {}
            final_ct = final_ct_map.get("score")
            final_t = final_t_map.get("score")
            linked_score = link.get("score") or {}
            if final_ct is not None and final_t is not None and (
                linked_score.get("ct") != final_ct or linked_score.get("t") != final_t
            ):
                error("score_metadata_mismatch", "match-link score differs from the final raw GSI score",
                      linkScore=linked_score, rawScore={"ct": final_ct, "t": final_t})

    if link and link.get("demo"):
        gt_index_path = capture_dir.parent.parent / "vision" / "ground-truth" / "index.json"
        if gt_index_path.exists():
            gt_index = read_json(gt_index_path)
            demo_name = Path(link["demo"]).name
            gt = next((entry for entry in gt_index.get("demos", [])
                       if Path(entry.get("demo", "")).name == demo_name), None)
            if gt is None:
                info("ground_truth_missing", "No extracted ground-truth record matches the linked demo",
                     demo=demo_name)
            else:
                metrics["demoGroundTruth"] = {
                    "map": gt.get("map"), "mode": gt.get("mode"), "rounds": (gt.get("counts") or {}).get("rounds"),
                    "health": (gt.get("health") or {}).get("level"),
                }
                for key in ("map", "mode"):
                    demo_value = gt.get(key)
                    if demo_value in (None, ""):
                        info("demo_metadata_unavailable",
                             f"Extracted demo ground truth has no {key}; cross-check skipped",
                             demo=demo_name, field=key)
                    elif demo_value != link.get(key):
                        error("demo_metadata_mismatch", f"Linked demo {key} differs from match-link",
                              demoValue=demo_value, linkValue=link.get(key))
                if gt.get("status") != "ok" or (gt.get("health") or {}).get("level") not in (None, "ok"):
                    warn("demo_ground_truth_health", "Extracted demo ground truth reports a health issue",
                         status=gt.get("status"), health=gt.get("health"), warnings=gt.get("warnings"))
                rounds_output = (gt.get("outputs") or {}).get("rounds")
                if rounds_output:
                    rounds_data = read_json(gt_index_path.parent / rounds_output)
                    demo_rounds = rounds_data.get("rounds", [])
                    final_scores = demo_rounds[-1].get("postScores") if demo_rounds else None
                    expected_rounds = (gt.get("counts") or {}).get("rounds")
                    if siblings:
                        final_score = {"ct": (final_scores or {}).get("CT"), "t": (final_scores or {}).get("T")}
                        if final_score["ct"] is not None and not any(
                            (item.get("score") or {}).get("ct") == final_score["ct"] and
                            (item.get("score") or {}).get("t") == final_score["t"] for item in related_links
                        ):
                            warn("split_demo_score_mismatch", "No split fragment records the demo's final score",
                                 demoScore=final_score)
                        max_rounds = [item.get("maxRound") for item in siblings]
                        max_rounds.append((link.get("matchWindow") or {}).get("maxRound"))
                        if expected_rounds is not None and max((r or 0) for r in max_rounds) != expected_rounds:
                            warn("split_demo_round_mismatch", "Split fragments do not reach the demo's final round",
                                 demoRounds=expected_rounds, fragmentMaxRounds=max_rounds)
                    else:
                        if expected_rounds is not None and link.get("roundsSeen") != expected_rounds:
                            warn("demo_round_mismatch", "match-link roundsSeen differs from extracted demo rounds",
                                 demoRounds=expected_rounds, linkRounds=link.get("roundsSeen"))
                        linked_score = link.get("score") or {}
                        if final_scores and (linked_score.get("ct") != final_scores.get("CT") or
                                             linked_score.get("t") != final_scores.get("T")):
                            error("demo_score_mismatch", "match-link score differs from extracted demo final score",
                                  demoScore=final_scores, linkScore=linked_score)
    match_path = capture_dir / "payloads.match.ndjson"
    match_entries = read_ndjson(match_path) if match_path.exists() else []
    raw_receipt_times = [p.get("receivedAtMs") for p in payloads]
    if raw_receipt_times and all(isinstance(t, int) for t in raw_receipt_times):
        if any(g < 0 for g in gaps(raw_receipt_times)):
            warn("payload_time_nonmonotonic", "GSI receivedAtMs timestamps go backwards")
    gap_payloads = match_entries or payloads
    gap_scope = "match" if match_entries else "raw_session"
    receipt_times = [p.get("receivedAtMs") for p in gap_payloads]
    if receipt_times and all(isinstance(t, int) for t in receipt_times):
        payload_gaps = gaps(receipt_times)
        if payload_gaps:
            metrics["payloadGapMs"] = {
                "scope": gap_scope, "payloadCount": len(gap_payloads),
                "median": statistics.median(payload_gaps), "p95": percentile(payload_gaps, 0.95),
                "max": max(payload_gaps),
            }
            if max(payload_gaps) > 30000:
                warn("payload_gap_outlier", f"{gap_scope} GSI payload receipt has a gap over 30s; "
                     "nearby frame timing may be stale",
                     p95Ms=percentile(payload_gaps, 0.95), maxMs=max(payload_gaps))
            elif max(payload_gaps) > 10000:
                info("sparse_payload_gap", f"{gap_scope} GSI payload receipt has a gap over 10s; "
                     "this is common in live CS2",
                     p95Ms=percentile(payload_gaps, 0.95), maxMs=max(payload_gaps))

    if match_path.exists():
        raw_lines = payload_path.read_text(encoding="utf-8").splitlines()
        match_lines = match_path.read_text(encoding="utf-8").splitlines()
        window = (link or {}).get("matchWindow") or {}
        start = max(0, int(window.get("startLine", 1)) - 1)
        end = int(window.get("endLine", len(raw_lines)))
        metrics["matchPayloads"] = len(match_lines)
        metrics["matchWindow"] = {key: window.get(key) for key in (
            "startSeq", "endSeq", "startLine", "endLine", "matchedPayloadCount", "rawPayloadCount",
            "excludedBefore", "excludedAfter", "startPhase", "endPhase", "maxRound", "startRound",
        )}
        if match_lines != raw_lines[start:end]:
            error("match_payload_slice_mismatch", "payloads.match.ndjson is not the unchanged raw match slice")

    events_path = capture_dir / "events.ndjson"
    if events_path.exists():
        events = read_ndjson(events_path)
        received = {e.get("seq"): e for e in events if e.get("type") == "payload.received"}
        round_differences = []
        map_differences = []
        map_phase_differences = []
        map_less_retained = []
        score_omissions = 0
        for payload in payloads:
            event = received.get(payload.get("seq"))
            if event is None:
                continue
            raw = raw_payload(payload)
            raw_map = raw.get("map") if isinstance(raw.get("map"), dict) else {}
            raw_name = raw_map.get("name")
            raw_ct = raw_map.get("team_ct") if isinstance(raw_map.get("team_ct"), dict) else {}
            raw_t = raw_map.get("team_t") if isinstance(raw_map.get("team_t"), dict) else {}
            if raw_name and event.get("map") != raw_name:
                map_differences.append(payload.get("seq"))
            if raw_name and event.get("mapPhase") != raw_map.get("phase"):
                map_phase_differences.append(payload.get("seq"))
            if not raw_name and event.get("map") is not None:
                map_less_retained.append(payload.get("seq"))
            if raw_map.get("round") != event.get("round"):
                round_differences.append(payload.get("seq"))
            if ("score" in raw_ct or "score" in raw_t) and (
                event.get("ctScore") is None or event.get("tScore") is None
            ):
                score_omissions += 1
        metrics["eventComparison"] = {
            "payloadReceivedEvents": len(received), "roundDifferences": len(round_differences),
            "mapDifferences": len(map_differences), "mapPhaseDifferences": len(map_phase_differences),
            "mapLessRetainedMap": len(map_less_retained),
            "scoreOmissions": score_omissions,
            "duplicateGameoverEvents": max(0, sum(e.get("type") == "match.gameover" for e in events) - 1),
        }
        if map_differences:
            warn("event_map_difference", "Derived payload.received map differs from a raw map-bearing payload",
                 sequences=map_differences[:20])
        if map_phase_differences:
            warn("event_map_phase_difference", "Derived payload.received mapPhase differs from raw map.phase",
                 sequences=map_phase_differences[:20])
        if round_differences or score_omissions or map_less_retained:
            info("derived_event_view", "Derived events are not a raw payload mirror: effective round can be "
                 "1-based/advanced, scores may be omitted, and the last map can survive map-less payloads",
                 **metrics["eventComparison"])

    log_path = capture_dir / "gegenschlag.log"
    if log_path.exists() and requested and all(isinstance(t, int) for t in requested):
        total_requests = 0
        session_requests = []
        session_request_ids = set()
        ok_ids = set()
        failed_ids = set()
        start = min(requested) - 1000
        end = max(f.get("responseAtMs", f.get("capturedAtMs", 0)) for f in frames) + 1000
        for line in log_path.read_text(encoding="utf-8", errors="replace").splitlines():
            prefix = re.match(r"^\[([^]]+)\]", line)
            if not prefix:
                continue
            timestamp = int(dt.datetime.fromisoformat(prefix.group(1).replace("Z", "+00:00")).timestamp() * 1000)
            in_window = start <= timestamp <= end
            send = REQUEST_RE.search(line)
            if send:
                total_requests += 1
                if in_window:
                    session_requests.append(timestamp)
                    session_request_ids.add(send.group(2))
                continue
            ok = OK_RE.search(line)
            failed = FAILED_RE.search(line)
            if ok and in_window:
                ok_ids.add(ok.group(1))
            if failed and in_window:
                failed_ids.add(failed.group(1))
        failed_ids.intersection_update(session_request_ids)
        ok_ids.intersection_update(session_request_ids)
        metrics["obsLog"] = {
            "appLifetimeRequests": total_requests, "sessionRequests": len(session_requests),
            "sessionFailedRequests": len(failed_ids), "sessionAcknowledgedRequests": len(ok_ids),
        }
        info("app_log_scope", "gegenschlag.log is app-lifetime, not session-scoped; audit uses the capture time window",
             appLifetimeRequests=total_requests, sessionRequests=len(session_requests))
        if session_requests:
            _, unmatched_requests, unmatched_frames = match_requests(session_requests, requested)
            metrics["obsLog"]["unmatchedRequests"] = len(unmatched_requests)
            metrics["obsLog"]["unmatchedFrames"] = len(unmatched_frames)
            if unmatched_requests or unmatched_frames:
                warn("obs_request_frame_mismatch", "OBS request timestamps and manifest frames do not pair exactly",
                     unmatchedRequests=len(unmatched_requests), unmatchedFrames=len(unmatched_frames))
            if failed_ids:
                warn("obs_request_failures", "OBS screenshot requests failed in the log", count=len(failed_ids))

    severity_rank = {"error": 3, "warning": 2, "info": 1}
    status = "ok"
    if any(f["severity"] == "error" for f in findings):
        status = "errors"
    elif any(f["severity"] == "warning" for f in findings):
        status = "attention"
    return {
        "schemaVersion": SCHEMA_VERSION,
        "generatedAt": dt.datetime.now(dt.timezone.utc).isoformat(),
        "captureDir": str(capture_dir),
        "status": status,
        "findingCount": sum(f["severity"] != "info" for f in findings),
        "findings": sorted(findings, key=lambda f: -severity_rank[f["severity"]]),
        "metrics": metrics,
    }


def self_test() -> int:
    checks = []

    def check(condition, label):
        checks.append((bool(condition), label))

    check(percentile([1, 2, 3, 4], 0.95) == 4, "p95 selects the upper bound")
    check(gaps([10, 15, 21]) == [5, 6], "timestamp gaps")
    pairs, requests, frames = match_requests([1000, 3000, 5000], [1001, 2999, 5011])
    check(len(pairs) == 2 and len(requests) == 1 and len(frames) == 1, "timestamp pairing with 10ms tolerance")
    pairs, requests, frames = match_requests([1000, 2000, 3000], [1006, 2001, 3001])
    check(len(pairs) == 3 and not requests and not frames, "ordered request/frame pairing")
    raw = {"map": {"round": 7, "team_ct": {"score": 3}, "team_t": {"score": 4}}}
    check(raw_payload({"raw": raw})["map"]["round"] == 7, "raw object payload")
    check(raw_payload({"raw": json.dumps(raw)})["map"]["round"] == 7, "serialized raw payload")
    with tempfile.TemporaryDirectory() as tmp:
        capture = Path(tmp) / "20270101T000000000Z-test"
        capture.mkdir()
        (capture / "meta.json").write_text(json.dumps({
            "sessionId": capture.name, "mapName": "de_inferno", "mode": "competitive",
            "roundsSeen": 0, "payloadCount": 1,
        }), encoding="utf-8")
        (capture / "match-link.json").write_text(json.dumps({
            "sessionId": capture.name, "map": "de_inferno", "mode": "competitive", "roundsSeen": 0,
        }), encoding="utf-8")
        (capture / "payloads.ndjson").write_text(json.dumps({
            "seq": 1, "receivedAtMs": 1000, "raw": {"map": {"name": "de_inferno", "phase": "warmup"}},
        }) + "\n", encoding="utf-8")
        report = audit(capture)
        check(report["status"] == "ok" and
              "no_capture_manifest" in {f["code"] for f in report["findings"]},
              "capture without OBS manifest is handled")
    with tempfile.TemporaryDirectory() as tmp:
        capture = Path(tmp) / "eval" / "gsi-captures" / "20270101T000000000Z-test"
        capture.mkdir(parents=True)
        (capture / "meta.json").write_text(json.dumps({
            "sessionId": capture.name, "mapName": "de_inferno", "mode": "competitive",
            "roundsSeen": 1, "payloadCount": 0,
        }), encoding="utf-8")
        (capture / "match-link.json").write_text(json.dumps({
            "sessionId": capture.name, "map": "de_inferno", "mode": "competitive", "roundsSeen": 1,
            "demo": "demos/demo.dem", "score": {"ct": 13, "t": 4},
        }), encoding="utf-8")
        (capture / "payloads.ndjson").write_text("", encoding="utf-8")
        gt_dir = Path(tmp) / "eval" / "vision" / "ground-truth"
        gt_dir.mkdir(parents=True)
        gt_entry = {
            "demo": "demo.dem", "map": "de_inferno", "mode": None, "status": "ok",
            "counts": {"rounds": 1}, "health": {"level": "ok"},
            "outputs": {"rounds": "rounds.json"},
        }
        (gt_dir / "index.json").write_text(json.dumps({"demos": [gt_entry]}), encoding="utf-8")
        (gt_dir / "rounds.json").write_text(json.dumps({
            "rounds": [{"postScores": {"CT": 13, "T": 4}}],
        }), encoding="utf-8")
        report = audit(capture)
        codes = {f["code"] for f in report["findings"]}
        check(report["status"] == "ok" and "demo_metadata_unavailable" in codes and
              "demo_metadata_mismatch" not in codes,
              "missing demo mode is unavailable metadata rather than a mismatch")
        gt_entry["mode"] = "wingman"
        (gt_dir / "index.json").write_text(json.dumps({"demos": [gt_entry]}), encoding="utf-8")
        report = audit(capture)
        check(report["status"] == "errors" and
              "demo_metadata_mismatch" in {f["code"] for f in report["findings"]},
              "present but conflicting demo mode remains an error")
    with tempfile.TemporaryDirectory() as tmp:
        capture = Path(tmp) / "20270101T000000000Z-test"
        capture.mkdir()
        (capture / "meta.json").write_text(json.dumps({
            "sessionId": capture.name, "mapName": "de_inferno", "mode": "competitive",
            "roundsSeen": 1, "payloadCount": 3,
        }), encoding="utf-8")
        (capture / "match-link.json").write_text(json.dumps({
            "sessionId": capture.name, "map": "de_inferno", "mode": "competitive", "roundsSeen": 1,
            "matchWindow": {"startLine": 1, "endLine": 2},
        }), encoding="utf-8")
        rows = [
            {"seq": 1, "receivedAtMs": 1000, "raw": {}},
            {"seq": 2, "receivedAtMs": 16000, "raw": {}},
            {"seq": 3, "receivedAtMs": 61000, "raw": {}},
        ]
        raw_text = "".join(json.dumps(row) + "\n" for row in rows)
        (capture / "payloads.ndjson").write_text(raw_text, encoding="utf-8")
        (capture / "payloads.match.ndjson").write_text(
            "".join(json.dumps(row) + "\n" for row in rows[:2]), encoding="utf-8")
        report = audit(capture)
        codes = {f["code"] for f in report["findings"]}
        check(report["status"] == "ok" and "payload_gap_outlier" not in codes and
              report["metrics"]["payloadGapMs"]["scope"] == "match" and
              report["metrics"]["payloadGapMs"]["max"] == 15000,
              "payload gap audit uses the match window instead of post-game payloads")
    for ok, label in checks:
        print(f"{'ok' if ok else 'not ok'} - {label}")
    print(f"audit-match-archive self-test: {sum(ok for ok, _ in checks)}/{len(checks)} checks")
    return 0 if all(ok for ok, _ in checks) else 1


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--capture", type=Path, help="archived session directory")
    parser.add_argument("--json", action="store_true", help="print JSON instead of a human summary")
    parser.add_argument("--self-test", action="store_true", help="run built-in helper checks")
    args = parser.parse_args(argv)
    if args.self_test:
        return self_test()
    if not args.capture:
        parser.error("--capture is required unless --self-test is used")
    try:
        report = audit(args.capture)
        output = json.dumps(report, indent=2) + "\n"
        (args.capture / "archive-audit.json").write_text(output, encoding="utf-8")
    except (OSError, ValueError, KeyError, TypeError) as exc:
        print(f"audit-match-archive: {exc}", file=sys.stderr)
        return 2
    if args.json:
        print(output, end="")
    else:
        print(f"Archive audit: {report['status']} ({report['findingCount']} warning/error findings)")
        print(f"Report: {args.capture / 'archive-audit.json'}")
        for finding in report["findings"]:
            print(f"[{finding['severity']}] {finding['code']}: {finding['message']}")
    return 1 if report["status"] == "errors" else 0


if __name__ == "__main__":
    raise SystemExit(main())
