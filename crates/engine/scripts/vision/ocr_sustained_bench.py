#!/usr/bin/env python3
"""Sustained OCR timing/telemetry benchmark on real cropped killfeed ROIs.

Runs the pinned ocr-probe sequentially (one fresh process per crop, because the
probe CLI accepts exactly one image per invocation) over a deterministic,
stratified sequence of real killfeed ROI crops from the Stage 0 vision corpus.
Raw probe JSON is kept under the gitignored ``eval/`` tree; only aggregate
``summary.json`` + ``report.md`` (and raw samples) are written.

Stdlib only. No network, no probe/model changes, no MNN environment overrides.

Examples (from repo root):
  python3 crates/engine/scripts/vision/ocr_sustained_bench.py --dry-run
  python3 crates/engine/scripts/vision/ocr_sustained_bench.py \
      --counts small=40,medium=10,tiny=8 --threads 2 --min-conf 0.15
  python3 crates/engine/scripts/vision/ocr_sustained_bench.py --self-test
"""
from __future__ import annotations

import argparse
import base64
import contextlib
import datetime as dt
import io
import hashlib
import json
import os
import pathlib
import platform
import resource
import shlex
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from typing import Any

SCHEMA_VERSION = 1

ENGINE_ROOT = pathlib.Path(__file__).resolve().parents[2]
REPO_ROOT = ENGINE_ROOT.parents[1]

DEFAULT_PROBE_BIN = REPO_ROOT / "eval/ocr/probe/target/release/ocr-probe"
DEFAULT_MODELS_DIR = REPO_ROOT / "prior-art/ocr-rs/models"
DEFAULT_CORPUS_DIR = REPO_ROOT / "eval/vision/corpus"
DEFAULT_OUT_DIR = REPO_ROOT / "eval/vision/ocr-sustained"

TIER_ORDER = ("small", "medium", "tiny")
DEFAULT_COUNTS = {"small": 40, "medium": 10, "tiny": 8}

SPECIAL_QUOTAS = (
    ("scoreboard_candidate", 0.15, 2, 1),
    ("static", 0.08, 1, 0),
    ("dark", 0.10, 2, 1),
    ("phase_over", 0.08, 1, 1),
    ("phase_freezetime", 0.08, 1, 1),
)


def iso_now() -> str:
    return dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def read_text(path: pathlib.Path) -> str | None:
    try:
        return path.read_text().strip()
    except OSError:
        return None


def read_int(path: pathlib.Path) -> int | None:
    text = read_text(path)
    if text is None:
        return None
    try:
        return int(text.split()[0])
    except (ValueError, IndexError):
        return None


def read_float(path: pathlib.Path) -> float | None:
    text = read_text(path)
    if text is None:
        return None
    try:
        return float(text.split()[0])
    except (ValueError, IndexError):
        return None


def percentile(sorted_vals: list[float], pct: float) -> float:
    if not sorted_vals:
        raise ValueError("empty sample list")
    if len(sorted_vals) == 1:
        return float(sorted_vals[0])
    rank = (len(sorted_vals) - 1) * (pct / 100.0)
    lo = int(rank)
    hi = min(lo + 1, len(sorted_vals) - 1)
    frac = rank - lo
    return sorted_vals[lo] * (1.0 - frac) + sorted_vals[hi] * frac


def stats(values: list[float], digits: int = 2) -> dict[str, Any]:
    vals = [float(v) for v in values if v is not None]
    if not vals:
        return {"count": 0, "min": None, "mean": None, "p50": None, "p95": None, "max": None}
    ordered = sorted(vals)
    return {
        "count": len(vals),
        "min": round(ordered[0], digits),
        "mean": round(statistics.fmean(vals), digits),
        "p50": round(percentile(ordered, 50), digits),
        "p95": round(percentile(ordered, 95), digits),
        "max": round(ordered[-1], digits),
    }


def mean_or_none(values: list[float]) -> float | None:
    return statistics.fmean(values) if values else None


def model_paths(models_dir: pathlib.Path, tier: str) -> dict[str, Any]:
    files = {
        "det": models_dir / f"PP-OCRv6_{tier}_det.mnn",
        "rec": models_dir / f"PP-OCRv6_{tier}_rec.mnn",
        "charset": models_dir / f"ppocr_keys_v6_{tier}.txt",
    }
    missing = [str(p) for p in files.values() if not p.is_file()]
    return {
        "det": str(files["det"]),
        "rec": str(files["rec"]),
        "charset": str(files["charset"]),
        "exists": not missing,
        "missing": missing,
        "sizesBytes": {name: (p.stat().st_size if p.is_file() else None) for name, p in files.items()},
    }


# ---------------------------------------------------------------------------
# Host telemetry (best-effort, stdlib reads of /proc and /sys)
# ---------------------------------------------------------------------------


class HostTelemetry:
    def __init__(self) -> None:
        self.thermal_zones: list[tuple[str, pathlib.Path]] = []
        try:
            for zone in sorted(pathlib.Path("/sys/class/thermal").glob("thermal_zone*")):
                ztype = read_text(zone / "type") or zone.name
                temp = zone / "temp"
                if temp.exists():
                    self.thermal_zones.append((ztype, temp))
        except OSError:
            pass
        self.cooling_devices: list[tuple[str, pathlib.Path, pathlib.Path]] = []
        try:
            for dev in sorted(pathlib.Path("/sys/class/thermal").glob("cooling_device*")):
                ctype = read_text(dev / "type") or dev.name
                state = dev / "cur_state"
                if state.exists():
                    self.cooling_devices.append((dev.name, ctype, state))
        except OSError:
            pass
        self.cpu_dirs: list[pathlib.Path] = []
        try:
            cpus = sorted(
                pathlib.Path("/sys/devices/system/cpu").glob("cpu[0-9]*"),
                key=lambda p: int(p.name[3:]),
            )
            self.cpu_dirs = [p for p in cpus if p.name[3:].isdigit()]
        except OSError:
            pass
        self.has_cpufreq = any((c / "cpufreq/scaling_cur_freq").exists() for c in self.cpu_dirs)
        self.has_throttle = any((c / "thermal_throttle").exists() for c in self.cpu_dirs)

    def static_info(self) -> dict[str, Any]:
        cpu_model = None
        cpuinfo = read_text(pathlib.Path("/proc/cpuinfo"))
        if cpuinfo:
            for line in cpuinfo.splitlines():
                if line.lower().startswith("model name"):
                    cpu_model = line.split(":", 1)[1].strip()
                    break
        mem_total = None
        meminfo = read_text(pathlib.Path("/proc/meminfo"))
        if meminfo:
            for line in meminfo.splitlines():
                if line.startswith("MemTotal:"):
                    mem_total = int(line.split()[1])
                    break
        return {
            "hostname": platform.node(),
            "platform": platform.platform(),
            "kernel": platform.release(),
            "python": platform.python_version(),
            "cpuModel": cpu_model,
            "cpuCount": os.cpu_count(),
            "totalMemoryKb": mem_total,
            "thermalZoneTypes": [name for name, _ in self.thermal_zones],
            "coolingDeviceTypes": {name: ctype for name, ctype, _ in self.cooling_devices},
            "cpufreqAvailable": self.has_cpufreq,
            "thermalThrottleAvailable": self.has_throttle,
        }

    def sample(self, tier: str | None = None) -> dict[str, Any]:
        temps: dict[str, float] = {}
        for name, path in self.thermal_zones:
            value = read_float(path)
            if value is None:
                continue
            temps[name] = round(value / 1000.0 if abs(value) > 200 else value, 1)
        cooling: dict[str, dict[str, Any]] = {}
        for name, ctype, path in self.cooling_devices:
            state = read_int(path)
            if state is not None:
                cooling[name] = {"type": ctype, "state": state}
        freqs: dict[str, int] = {}
        for cpu in self.cpu_dirs:
            value = read_int(cpu / "cpufreq/scaling_cur_freq")
            if value is not None:
                freqs[cpu.name] = value
        throttle: dict[str, int] = {}
        if self.has_throttle:
            core_count = 0
            core_time = 0
            have_core = False
            for cpu in self.cpu_dirs:
                tdir = cpu / "thermal_throttle"
                c = read_int(tdir / "core_throttle_count")
                t = read_int(tdir / "core_throttle_total_time_ms")
                if c is not None:
                    core_count += c
                    have_core = True
                if t is not None:
                    core_time += t
            if have_core:
                throttle["core_throttle_count_sum"] = core_count
                throttle["core_throttle_total_time_ms_sum"] = core_time
            cpu0_dir = self.cpu_dirs[0] / "thermal_throttle" if self.cpu_dirs else None
            if cpu0_dir is not None:
                pkg_count = read_int(cpu0_dir / "package_throttle_count")
                pkg_time = read_int(cpu0_dir / "package_throttle_total_time_ms")
                if pkg_count is not None:
                    throttle["package_throttle_count"] = pkg_count
                if pkg_time is not None:
                    throttle["package_throttle_total_time_ms"] = pkg_time
        loadavg = None
        load_text = read_text(pathlib.Path("/proc/loadavg"))
        if load_text:
            parts = load_text.split()
            if len(parts) >= 3:
                try:
                    loadavg = [float(parts[0]), float(parts[1]), float(parts[2])]
                except ValueError:
                    loadavg = None
        mem: dict[str, int] = {}
        meminfo = read_text(pathlib.Path("/proc/meminfo"))
        if meminfo:
            for line in meminfo.splitlines():
                key, _, rest = line.partition(":")
                if key in ("MemTotal", "MemAvailable", "MemFree"):
                    try:
                        mem[key] = int(rest.split()[0])
                    except (ValueError, IndexError):
                        pass
        return {
            "tier": tier,
            "temperaturesC": temps,
            "cooling": cooling,
            "throttle": throttle,
            "frequenciesKhz": freqs,
            "loadavg": loadavg,
            "memoryKb": mem,
        }


def summarize_temperatures(samples: list[dict[str, Any]]) -> dict[str, Any]:
    per_zone: dict[str, list[float]] = {}
    for sample in samples:
        for zone, val in (sample.get("temperaturesC") or {}).items():
            per_zone.setdefault(zone, []).append(float(val))
    summary: dict[str, Any] = {}
    for zone, vals in sorted(per_zone.items()):
        summary[zone] = {
            "start": round(vals[0], 1),
            "end": round(vals[-1], 1),
            "min": round(min(vals), 1),
            "max": round(max(vals), 1),
            "mean": round(statistics.fmean(vals), 1),
            "samples": len(vals),
        }
    return summary


def summarize_throttle(samples: list[dict[str, Any]]) -> dict[str, Any]:
    keys = ("core_throttle_count_sum", "core_throttle_total_time_ms_sum",
            "package_throttle_count", "package_throttle_total_time_ms")
    out: dict[str, Any] = {}
    for key in keys:
        vals = [s["throttle"][key] for s in samples if key in (s.get("throttle") or {})]
        if not vals:
            continue
        out[key] = {
            "start": vals[0],
            "end": vals[-1],
            "delta": vals[-1] - vals[0],
            "max": max(vals),
            "available": True,
        }
    if not out:
        out["available"] = False
    return out


def summarize_frequencies(samples: list[dict[str, Any]]) -> dict[str, Any]:
    all_vals: list[float] = []
    per_cpu_vals: dict[str, list[float]] = {}
    per_sample_mean: list[float] = []
    for sample in samples:
        freqs = sample.get("frequenciesKhz") or {}
        if not freqs:
            continue
        vals = [float(v) for v in freqs.values()]
        all_vals.extend(vals)
        per_sample_mean.append(statistics.fmean(vals))
        for cpu, val in freqs.items():
            per_cpu_vals.setdefault(cpu, []).append(float(val))
    if not all_vals:
        return {"available": False}
    return {
        "available": True,
        "unit": "kHz",
        "min": round(min(all_vals), 0),
        "max": round(max(all_vals), 0),
        "mean": round(statistics.fmean(all_vals), 0),
        "startMean": round(per_sample_mean[0], 0),
        "endMean": round(per_sample_mean[-1], 0),
        "perCpu": {
            cpu: {
                "min": round(min(vals), 0),
                "max": round(max(vals), 0),
                "mean": round(statistics.fmean(vals), 0),
                "start": round(vals[0], 0),
                "end": round(vals[-1], 0),
            }
            for cpu, vals in sorted(per_cpu_vals.items())
        },
    }


def summarize_load_and_memory(samples: list[dict[str, Any]]) -> dict[str, Any]:
    loads = [s["loadavg"] for s in samples if s.get("loadavg")]
    mem_avail = [s["memoryKb"]["MemAvailable"] for s in samples if "MemAvailable" in (s.get("memoryKb") or {})]
    mem_free = [s["memoryKb"]["MemFree"] for s in samples if "MemFree" in (s.get("memoryKb") or {})]
    mem_total = next(
        (s["memoryKb"]["MemTotal"] for s in samples if "MemTotal" in (s.get("memoryKb") or {})),
        None,
    )
    return {
        "loadavg": {
            "start": loads[0] if loads else None,
            "end": loads[-1] if loads else None,
            "max1m": round(max(l[0] for l in loads), 2) if loads else None,
            "max5m": round(max(l[1] for l in loads), 2) if loads else None,
        },
        "memoryKb": {
            "total": mem_total,
            "availableStart": mem_avail[0] if mem_avail else None,
            "availableMin": min(mem_avail) if mem_avail else None,
            "availableEnd": mem_avail[-1] if mem_avail else None,
            "freeStart": mem_free[0] if mem_free else None,
            "freeEnd": mem_free[-1] if mem_free else None,
        },
    }


def summarize_telemetry(samples: list[dict[str, Any]]) -> dict[str, Any]:
    return {
        "sampleCount": len(samples),
        "temperaturesC": summarize_temperatures(samples),
        "throttle": summarize_throttle(samples),
        "frequenciesKhz": summarize_frequencies(samples),
        **summarize_load_and_memory(samples),
    }


# ---------------------------------------------------------------------------
# Deterministic stratified sequence selection
# ---------------------------------------------------------------------------


def signature_luminance(row: dict[str, Any]) -> float | None:
    sig = ((row.get("signatures") or {}).get("killfeed") or {})
    data = sig.get("data")
    if not isinstance(data, str):
        return None
    try:
        raw = base64.b64decode(data)
    except Exception:
        return None
    if not raw:
        return None
    return round(sum(raw) / len(raw), 2)


def deterministic_key(row: dict[str, Any]) -> str:
    ident = f"{row.get('sessionId')}:{row.get('frameId')}:{row.get('roiCrops', {}).get('killfeed', '')}"
    return hashlib.sha256(ident.encode("utf-8")).hexdigest()


def load_corpus_pool(corpus_dir: pathlib.Path) -> tuple[list[dict[str, Any]], dict[str, Any]]:
    frames_path = corpus_dir / "frames.jsonl"
    if not frames_path.is_file():
        raise SystemExit(f"missing corpus metadata: {frames_path}")
    rows: list[dict[str, Any]] = []
    skipped_missing = 0
    for line in frames_path.read_text().splitlines():
        if not line.strip():
            continue
        row = json.loads(line)
        rel_crop = ((row.get("roiCrops") or {}).get("killfeed"))
        if not rel_crop:
            skipped_missing += 1
            continue
        crop_path = corpus_dir / rel_crop
        if not crop_path.is_file():
            skipped_missing += 1
            continue
        row["_cropAbs"] = str(crop_path.resolve())
        row["_cropRel"] = rel_crop
        row["_luminance"] = signature_luminance(row)
        row["_key"] = deterministic_key(row)
        rows.append(row)
    rep_rows = [r for r in rows if r.get("representative")]
    pool = rep_rows if len(rep_rows) >= 8 else rows
    if not pool:
        raise SystemExit(f"no usable killfeed crops found under {corpus_dir}")
    lums = sorted(r["_luminance"] for r in pool if r.get("_luminance") is not None)
    dark_cutoff = None
    if lums:
        p10 = lums[max(0, min(len(lums) - 1, int(len(lums) * 0.10) - 1 if len(lums) >= 10 else 0))]
        if p10 < 120.0:
            dark_cutoff = round(min(p10, 60.0), 2)
    for row in pool:
        cats: list[str] = []
        if row.get("scoreboardTag") == "candidate":
            cats.append("scoreboard_candidate")
        if row.get("activityTag") == "static" or "static" in (row.get("tags") or []):
            cats.append("static")
        lum = row.get("_luminance")
        if dark_cutoff is not None and lum is not None and lum <= dark_cutoff:
            cats.append("dark")
        if row.get("roundPhase") == "over":
            cats.append("phase_over")
        if row.get("roundPhase") == "freezetime":
            cats.append("phase_freezetime")
        row["_categories"] = cats
    meta = {
        "framesFile": str(frames_path),
        "rowsWithCrops": len(rows),
        "skippedRowsMissingCrops": skipped_missing,
        "representativeRows": len(rep_rows),
        "poolSize": len(pool),
        "usingRepresentatives": bool(rep_rows and len(rep_rows) >= 8),
        "darkLuminanceCutoff": dark_cutoff,
        "poolCategoryCounts": category_counts(pool),
    }
    return pool, meta


def category_counts(items: list[dict[str, Any]]) -> dict[str, Any]:
    sessions: dict[str, int] = {}
    rounds: dict[str, int] = {}
    phases: dict[str, int] = {}
    activity: dict[str, int] = {}
    scoreboard: dict[str, int] = {}
    categories: dict[str, int] = {}
    for item in items:
        sessions[item.get("sessionId", "?")] = sessions.get(item.get("sessionId", "?"), 0) + 1
        round_key = f"{item.get('sessionId', '?')[-6:]}:r{item.get('round')}"
        rounds[round_key] = rounds.get(round_key, 0) + 1
        phase = str(item.get("roundPhase"))
        phases[phase] = phases.get(phase, 0) + 1
        act = str(item.get("activityTag"))
        activity[act] = activity.get(act, 0) + 1
        sb = str(item.get("scoreboardTag"))
        scoreboard[sb] = scoreboard.get(sb, 0) + 1
        for cat in item.get("categories") or []:
            categories[cat] = categories.get(cat, 0) + 1
    return {
        "sessions": dict(sorted(sessions.items())),
        "rounds": dict(sorted(rounds.items())),
        "roundPhases": dict(sorted(phases.items())),
        "activityTags": dict(sorted(activity.items())),
        "scoreboardTags": dict(sorted(scoreboard.items())),
        "categories": dict(sorted(categories.items())),
    }


def quota_for(count: int, fraction: float, minimum: int, min_count_for_quota: int) -> int:
    if count < min_count_for_quota:
        return 0
    base = max(1, int(round(count * fraction)))
    if count >= 12:
        base = max(minimum, base)
    return min(count, base)


def pick_evenly(pool: list[Any], k: int) -> list[Any]:
    if k <= 0:
        return []
    if k >= len(pool):
        return list(pool)
    if k == 1:
        return [pool[len(pool) // 2]]
    indices = sorted({int(round(i * (len(pool) - 1) / (k - 1))) for i in range(k)})
    for idx in range(len(pool)):
        if len(indices) >= k:
            break
        if idx not in indices:
            indices.append(idx)
    return [pool[idx] for idx in sorted(indices)[:k]]


def build_master_sequence(pool: list[dict[str, Any]], count: int) -> list[dict[str, Any]]:
    if count <= 0:
        return []
    target = min(count, len(pool))
    picked: list[dict[str, Any]] = []
    picked_keys: set[str] = set()
    for cat, fraction, minimum, min_count in SPECIAL_QUOTAS:
        quota = quota_for(target, fraction, minimum, min_count)
        if quota <= 0:
            continue
        candidates = sorted(
            (r for r in pool if cat in r.get("_categories", []) and r["_key"] not in picked_keys),
            key=lambda r: r["_key"],
        )
        for row in candidates[:quota]:
            if len(picked) >= target:
                break
            picked.append(row)
            picked_keys.add(row["_key"])
    # Round-robin across session/round strata to guarantee broad coverage.
    groups: dict[tuple[str, Any], list[dict[str, Any]]] = {}
    for row in pool:
        if row["_key"] in picked_keys:
            continue
        groups.setdefault((str(row.get("sessionId")), row.get("round")), []).append(row)
    ordered_groups = []
    for gkey in sorted(groups):
        ordered_groups.append(sorted(groups[gkey], key=lambda r: r["_key"]))
    cursor = 0
    while len(picked) < target and ordered_groups:
        progressed = False
        for group in ordered_groups:
            if cursor < len(group):
                row = group[cursor]
                if len(picked) >= target:
                    break
                picked.append(row)
                picked_keys.add(row["_key"])
                progressed = True
        cursor += 1
        if not progressed:
            break
    # Deterministic mixed order (hash order) so categories are spread across the sequence.
    picked.sort(key=lambda r: r["_key"])
    return picked


def subset_sequence(master: list[dict[str, Any]], count: int) -> list[dict[str, Any]]:
    if count <= 0 or not master:
        return []
    if count >= len(master):
        return list(master)
    selected: set[int] = set()
    for cat, fraction, minimum, min_count in SPECIAL_QUOTAS:
        quota = quota_for(count, fraction, minimum, min_count)
        if quota <= 0 or len(selected) >= count:
            continue
        remaining_slots = count - len(selected)
        taken = 0
        for idx, row in enumerate(master):
            if taken >= min(quota, remaining_slots):
                break
            if idx in selected:
                continue
            if cat in row.get("_categories", []):
                selected.add(idx)
                taken += 1
    remaining_indices = [i for i in range(len(master)) if i not in selected]
    need = count - len(selected)
    if need > 0 and remaining_indices:
        pool = [master[i] for i in remaining_indices]
        chosen = pick_evenly(pool, min(need, len(pool)))
        for row in chosen:
            selected.add(master.index(row))
    return [master[i] for i in sorted(selected)]


def public_item(row: dict[str, Any]) -> dict[str, Any]:
    return {
        "key": row["_key"],
        "cropPath": row["_cropRel"],
        "sessionId": row.get("sessionId"),
        "frameId": row.get("frameId"),
        "round": row.get("round"),
        "roundPhase": row.get("roundPhase"),
        "map": row.get("map"),
        "activityTag": row.get("activityTag"),
        "scoreboardTag": row.get("scoreboardTag"),
        "tags": row.get("tags") or [],
        "categories": row.get("_categories") or [],
        "luminance": row.get("_luminance"),
    }


# ---------------------------------------------------------------------------
# Execution and aggregation
# ---------------------------------------------------------------------------


def probe_cmd(probe_bin: pathlib.Path, models: dict[str, Any], crop: str, args: argparse.Namespace,
              raw_path: pathlib.Path) -> list[str]:
    return [
        str(probe_bin),
        models["det"],
        models["rec"],
        models["charset"],
        crop,
        "--mode",
        args.mode,
        "--threads",
        str(args.threads),
        "--min-conf",
        str(args.min_conf),
        "--warmup",
        str(args.warmup),
        "--runs",
        str(args.runs),
        "--json-out",
        str(raw_path),
    ]


def run_one_item(
    item: dict[str, Any],
    index: int,
    tier: str,
    probe_bin: pathlib.Path,
    models: dict[str, Any],
    args: argparse.Namespace,
    raw_dir: pathlib.Path,
) -> dict[str, Any]:
    raw_name = f"{index:02d}-{str(item.get('sessionId', ''))[-6:]}-frame-{int(item.get('frameId', 0)):07d}.json"
    raw_path = raw_dir / tier / raw_name
    raw_path.parent.mkdir(parents=True, exist_ok=True)
    if raw_path.exists():
        raw_path.unlink()
    cmd = probe_cmd(probe_bin, models, item["_cropAbs"], args, raw_path)
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    t0 = time.monotonic()
    timed_out = False
    returncode: int | None = None
    stdout = ""
    stderr = ""
    try:
        proc = subprocess.run(
            cmd,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            timeout=args.timeout_s,
        )
        returncode = proc.returncode
        stdout = proc.stdout or ""
        stderr = proc.stderr or ""
    except subprocess.TimeoutExpired as exc:
        timed_out = True
        stdout = exc.stdout.decode("utf-8", "replace") if isinstance(exc.stdout, bytes) else (exc.stdout or "")
        stderr = exc.stderr.decode("utf-8", "replace") if isinstance(exc.stderr, bytes) else (exc.stderr or "")
    except OSError as exc:
        stderr = str(exc)
    wall_ms = (time.monotonic() - t0) * 1000.0
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    child_user_ms = (after.ru_utime - before.ru_utime) * 1000.0
    child_sys_ms = (after.ru_stime - before.ru_stime) * 1000.0

    raw: dict[str, Any] | None = None
    parse_error = None
    if returncode == 0 and raw_path.is_file():
        try:
            raw = json.loads(raw_path.read_text())
        except Exception as exc:  # noqa: BLE001
            parse_error = str(exc)
    if timed_out:
        status = "timeout"
    elif returncode != 0:
        status = "error"
    elif raw is None:
        status = "error"
    else:
        status = "ok"

    probe_info: dict[str, Any] = {}
    if raw is not None:
        proc_after = raw.get("proc_stats_after") or {}
        total_elapsed_ms = raw.get("total_elapsed_ms")
        load_ms = raw.get("load_ms")
        infer_ms = raw.get("cold_run_ms")
        results = raw.get("results") or []
        probe_info = {
            "loadMs": round(float(load_ms), 3) if isinstance(load_ms, (int, float)) else None,
            "inferMs": round(float(infer_ms), 3) if isinstance(infer_ms, (int, float)) else None,
            "totalElapsedMs": round(float(total_elapsed_ms), 3) if isinstance(total_elapsed_ms, (int, float)) else None,
            "preProbeOverheadMs": (
                round(wall_ms - float(total_elapsed_ms), 3)
                if isinstance(total_elapsed_ms, (int, float)) else None
            ),
            "resultCount": raw.get("result_count", len(results)),
            "peakRssKb": proc_after.get("peak_rss_kb"),
            "threadsObserved": proc_after.get("threads"),
            "probeCpuUserMs": round(float(proc_after.get("cpu_user_s") or 0.0) * 1000.0, 3),
            "probeCpuSysMs": round(float(proc_after.get("cpu_sys_s") or 0.0) * 1000.0, 3),
            "texts": [
                {
                    "text": str(r.get("text", "")),
                    "confidence": round(float(r.get("confidence", 0.0)), 4),
                }
                for r in results[:20]
            ],
        }
        version = raw.get("version")
        mnn_version = raw.get("mnn_version")
    else:
        version = None
        mnn_version = None

    error = None
    if status != "ok":
        error = (parse_error or stderr or stdout or "").strip()[-800:]
        if not error:
            error = f"probe exited with code {returncode}"

    record = {
        "index": index,
        "tier": tier,
        "cropPath": item["_cropRel"],
        "sessionId": item.get("sessionId"),
        "frameId": item.get("frameId"),
        "round": item.get("round"),
        "roundPhase": item.get("roundPhase"),
        "map": item.get("map"),
        "activityTag": item.get("activityTag"),
        "scoreboardTag": item.get("scoreboardTag"),
        "tags": item.get("tags") or [],
        "categories": item.get("_categories") or [],
        "luminance": item.get("_luminance"),
        "status": status,
        "returncode": returncode,
        "timedOut": timed_out,
        "wallMs": round(wall_ms, 3),
        "childUserMs": round(child_user_ms, 3),
        "childSysMs": round(child_sys_ms, 3),
        "probe": probe_info,
        "probeVersion": version,
        "mnnVersion": mnn_version,
        "rawJson": str(raw_path.relative_to(args.out_dir_path)) if raw is not None else None,
        "error": error,
    }
    return record


def drift(values: list[float], digits: int = 2) -> dict[str, Any]:
    vals = [float(v) for v in values if v is not None]
    n = len(vals)
    if n < 2:
        return {"windowItems": 0, "earlyMean": None, "lateMean": None, "delta": None, "deltaPct": None}
    k = max(1, n // 4)
    early = vals[:k]
    late = vals[-k:]
    early_mean = statistics.fmean(early)
    late_mean = statistics.fmean(late)
    delta = late_mean - early_mean
    return {
        "windowItems": k,
        "earlyMean": round(early_mean, digits),
        "lateMean": round(late_mean, digits),
        "delta": round(delta, digits),
        "deltaPct": round(delta / early_mean * 100.0, 2) if early_mean else None,
        "earlyP50": round(statistics.median(early), digits),
        "lateP50": round(statistics.median(late), digits),
        "firstHalfMean": round(statistics.fmean(vals[: n // 2]), digits),
        "secondHalfMean": round(statistics.fmean(vals[n // 2 :]), digits),
    }


def summarize_tier(tier: str, items: list[dict[str, Any]]) -> dict[str, Any]:
    ok = [it for it in items if it["status"] == "ok"]
    failed = [it for it in items if it["status"] != "ok"]
    timeouts = [it for it in items if it["status"] == "timeout"]
    wall_ms = [it["wallMs"] for it in ok]
    load_ms = [it["probe"].get("loadMs") for it in ok if it["probe"].get("loadMs") is not None]
    infer_ms = [it["probe"].get("inferMs") for it in ok if it["probe"].get("inferMs") is not None]
    total_elapsed_ms = [it["probe"].get("totalElapsedMs") for it in ok if it["probe"].get("totalElapsedMs") is not None]
    overhead_ms = [it["probe"].get("preProbeOverheadMs") for it in ok if it["probe"].get("preProbeOverheadMs") is not None]
    child_user_ms = [it["childUserMs"] for it in ok]
    child_sys_ms = [it["childSysMs"] for it in ok]
    result_counts = [int(it["probe"].get("resultCount") or 0) for it in ok]
    rss_values = [int(it["probe"]["peakRssKb"]) for it in ok if it["probe"].get("peakRssKb") is not None]
    total_wall_s = sum(it["wallMs"] for it in items) / 1000.0
    total_probe_s = sum(total_elapsed_ms) / 1000.0 if total_elapsed_ms else None
    throughput = (len(items) / total_wall_s * 60.0) if total_wall_s > 0 else None

    rss_summary = {
        "firstKb": rss_values[0] if rss_values else None,
        "lastKb": rss_values[-1] if rss_values else None,
        "growthKb": (rss_values[-1] - rss_values[0]) if len(rss_values) >= 2 else None,
        "firstHalfMeanKb": round(statistics.fmean(rss_values[: max(1, len(rss_values) // 2)]), 1) if rss_values else None,
        "secondHalfMeanKb": round(statistics.fmean(rss_values[len(rss_values) // 2 :]), 1) if len(rss_values) >= 2 else None,
        "maxKb": max(rss_values) if rss_values else None,
        "minKb": min(rss_values) if rss_values else None,
        "stats": stats(rss_values, digits=1),
    }

    return {
        "count": len(items),
        "ok": len(ok),
        "failed": len(failed),
        "timeouts": len(timeouts),
        "totalWallS": round(total_wall_s, 3),
        "totalProbeElapsedS": round(total_probe_s, 3) if total_probe_s is not None else None,
        "throughputCropsPerMin": round(throughput, 2) if throughput is not None else None,
        "latency": {
            "wallMs": stats(wall_ms),
            "loadMs": stats(load_ms),
            "inferMs": stats(infer_ms),
            "probeTotalElapsedMs": stats(total_elapsed_ms),
            "preProbeOverheadMs": stats(overhead_ms),
            "childUserMs": stats(child_user_ms),
            "childSysMs": stats(child_sys_ms),
        },
        "resultCount": {
            "total": sum(result_counts),
            "mean": round(statistics.fmean(result_counts), 2) if result_counts else None,
            "min": min(result_counts) if result_counts else None,
            "max": max(result_counts) if result_counts else None,
            "zeroResultItems": sum(1 for v in result_counts if v == 0),
            "stats": stats([float(v) for v in result_counts], digits=2),
        },
        "peakRssKb": rss_summary,
        "drift": {
            "wallMs": drift(wall_ms),
            "loadMs": drift(load_ms),
            "inferMs": drift(infer_ms),
            "probeTotalElapsedMs": drift(total_elapsed_ms),
            "peakRssKb": drift([float(v) for v in rss_values], digits=1),
        },
        "coverage": category_counts(items),
        "failures": [
            {"index": it["index"], "cropPath": it["cropPath"], "status": it["status"], "error": it["error"]}
            for it in failed
        ],
        "slowestItems": [
            {
                "index": it["index"],
                "cropPath": it["cropPath"],
                "wallMs": it["wallMs"],
                "loadMs": it["probe"].get("loadMs"),
                "inferMs": it["probe"].get("inferMs"),
                "status": it["status"],
            }
            for it in sorted(items, key=lambda x: x["wallMs"], reverse=True)[:5]
        ],
    }


def collect_versions(items_by_tier: dict[str, list[dict[str, Any]]]) -> dict[str, Any]:
    for items in items_by_tier.values():
        for it in items:
            if it.get("probeVersion") or it.get("mnnVersion"):
                return {"ocrRsVersion": it.get("probeVersion"), "mnnVersion": it.get("mnnVersion")}
    return {"ocrRsVersion": None, "mnnVersion": None}


def write_json(path: pathlib.Path, value: Any) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value, indent=2, sort_keys=False) + "\n")


def write_jsonl(path: pathlib.Path, rows: list[dict[str, Any]]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w") as fh:
        for row in rows:
            fh.write(json.dumps(row, sort_keys=False) + "\n")


def fmt_ms(value: Any) -> str:
    if value is None:
        return "-"
    return f"{float(value):.1f}"


def fmt_num(value: Any, digits: int = 1) -> str:
    if value is None:
        return "-"
    return f"{float(value):.{digits}f}"


def build_report(summary: dict[str, Any]) -> str:
    host = summary["host"]
    cfg = summary["config"]
    lines: list[str] = []
    lines.append("# Sustained OCR benchmark report")
    lines.append("")
    lines.append(f"- Generated: {summary['generatedAt']}")
    lines.append(f"- Host: `{host.get('hostname')}` — {host.get('cpuModel')} ({host.get('cpuCount')} CPUs), "
                 f"{host.get('totalMemoryKb')} kB RAM, kernel `{host.get('kernel')}`")
    lines.append(f"- Probe: `{summary['run']['probeBin']}` "
                 f"(ocr-rs `{summary['probe'].get('ocrRsVersion')}`, MNN `{summary['probe'].get('mnnVersion')}`)")
    lines.append(f"- Config: mode={cfg['mode']}, threads={cfg['threads']}, min_conf={cfg['minConf']}, "
                 f"warmup={cfg['warmup']}, runs={cfg['runs']}, tiers={cfg['tiers']}, counts={cfg['counts']}")
    lines.append(f"- Selection: {summary['selection']['masterCount']} crops from "
                 f"{summary['selection']['poolSize']} representative pool frames "
                 f"(dark cutoff luminance ≤ {summary['selection']['darkLuminanceCutoff']})")
    lines.append("")
    lines.append("## Results by tier")
    lines.append("")
    lines.append("| tier | crops | ok/fail | total wall s | crops/min | wall mean/p50/p95/max ms | load mean ms | overhead mean ms | infer mean/p50/p95/max ms | results mean | peak RSS kB | RSS first→last kB |")
    lines.append("|---|---:|---:|---:|---:|---|---:|---:|---|---:|---:|---:|")
    for tier in cfg["tiers"]:
        t = summary["tiers"].get(tier)
        if not t:
            continue
        lat = t["latency"]
        lines.append(
            f"| {tier} | {t['count']} | {t['ok']}/{t['failed']} | {t['totalWallS']:.2f} | "
            f"{fmt_num(t['throughputCropsPerMin'], 2)} | "
            f"{fmt_ms(lat['wallMs']['mean'])} / {fmt_ms(lat['wallMs']['p50'])} / "
            f"{fmt_ms(lat['wallMs']['p95'])} / {fmt_ms(lat['wallMs']['max'])} | "
            f"{fmt_ms(lat['loadMs']['mean'])} | "
            f"{fmt_ms(lat['preProbeOverheadMs']['mean'])} | "
            f"{fmt_ms(lat['inferMs']['mean'])} / {fmt_ms(lat['inferMs']['p50'])} / "
            f"{fmt_ms(lat['inferMs']['p95'])} / {fmt_ms(lat['inferMs']['max'])} | "
            f"{fmt_num(t['resultCount']['mean'], 2)} | "
            f"{t['peakRssKb']['maxKb'] if t['peakRssKb']['maxKb'] is not None else '-'} | "
            f"{t['peakRssKb']['firstKb'] if t['peakRssKb']['firstKb'] is not None else '-'}→"
            f"{t['peakRssKb']['lastKb'] if t['peakRssKb']['lastKb'] is not None else '-'} |"
        )
    lines.append("")
    lines.append("Note: `overhead` is wall time outside probe-reported model load + inference (process startup + image decode).")
    lines.append("RSS is per-invocation peak RSS (VmHWM); it scales with the number of detected text boxes, so compare quartile/half means rather than a single first→last delta.")
    lines.append("")
    lines.append("## Early vs late drift (first/last quartile) and RSS trend")
    lines.append("")
    lines.append("| tier | wall early→late ms (% Δ) | infer early→late ms (% Δ) | load early→late ms (% Δ) | RSS first→last kB (half means) |")
    lines.append("|---|---|---|---|---|")
    for tier in cfg["tiers"]:
        t = summary["tiers"].get(tier)
        if not t:
            continue
        d = t["drift"]
        rss = t["peakRssKb"]

        def drift_cell(key: str) -> str:
            x = d.get(key) or {}
            if x.get("earlyMean") is None:
                return "-"
            pct = x.get("deltaPct")
            pct_s = f"{pct:+.1f}%" if pct is not None else "-"
            return f"{fmt_ms(x['earlyMean'])}→{fmt_ms(x['lateMean'])} ({pct_s})"

        lines.append(
            f"| {tier} | {drift_cell('wallMs')} | {drift_cell('inferMs')} | {drift_cell('loadMs')} | "
            f"{rss['firstKb'] if rss['firstKb'] is not None else '-'}→{rss['lastKb'] if rss['lastKb'] is not None else '-'} "
            f"({rss['firstHalfMeanKb']} / {rss['secondHalfMeanKb']}) |"
        )
    lines.append("")
    lines.append("## Host telemetry")
    lines.append("")
    tel = summary["telemetry"]
    temps = tel.get("temperaturesC") or {}
    if temps:
        parts = [f"{zone} {v['start']}→{v['end']}°C (max {v['max']})" for zone, v in temps.items()]
        lines.append(f"- Temperatures: " + "; ".join(parts))
    else:
        lines.append("- Temperatures: unavailable")
    thr = tel.get("throttle") or {}
    if thr.get("available") is False:
        lines.append("- Thermal throttle counters: unavailable")
    else:
        parts = []
        for key, val in thr.items():
            if isinstance(val, dict):
                parts.append(f"{key} {val['start']}→{val['end']} (Δ{val['delta']}, max {val['max']})")
        lines.append("- Thermal throttle counters: " + ("; ".join(parts) if parts else "unavailable"))
    freq = tel.get("frequenciesKhz") or {}
    if freq.get("available"):
        lines.append(
            f"- CPU frequency: start mean {freq['startMean'] / 1e6:.2f} GHz → end mean "
            f"{freq['endMean'] / 1e6:.2f} GHz, min/mean/max "
            f"{freq['min'] / 1e6:.2f}/{freq['mean'] / 1e6:.2f}/{freq['max'] / 1e6:.2f} GHz"
        )
    else:
        lines.append("- CPU frequency: unavailable")
    load = tel.get("loadavg") or {}
    lines.append(f"- Load average: start {load.get('start')} → end {load.get('end')} (max 1m {load.get('max1m')})")
    mem = tel.get("memoryKb") or {}
    lines.append(f"- Host memory available kB: start {mem.get('availableStart')} → end {mem.get('availableEnd')} "
                 f"(min {mem.get('availableMin')}, total {mem.get('total')})")
    lines.append("")
    lines.append("## Sequence coverage")
    lines.append("")
    lines.append("| tier | sessions | round phases | scoreboard tags | categories |")
    lines.append("|---|---|---|---|---|")
    for tier in cfg["tiers"]:
        t = summary["tiers"].get(tier)
        if not t:
            continue
        cov = t["coverage"]
        lines.append(
            f"| {tier} | {cov['sessions']} | {cov['roundPhases']} | {cov['scoreboardTags']} | {cov['categories']} |"
        )
    failures = [
        (tier, fail)
        for tier in cfg["tiers"]
        for fail in (summary["tiers"].get(tier, {}).get("failures") or [])
    ]
    if failures:
        lines.append("")
        lines.append("## Failures")
        lines.append("")
        for tier, fail in failures:
            lines.append(f"- {tier} #{fail['index']} `{fail['cropPath']}`: {fail['status']}: {fail['error']}")
    lines.append("")
    lines.append("## Limitations")
    lines.append("")
    for item in summary.get("limitations", []):
        lines.append(f"- {item}")
    lines.append("")
    lines.append(f"Artifacts: `summary.json`, `report.md`, `items.jsonl`, `telemetry.jsonl`, `raw/<tier>/*.json`.")
    lines.append(f"Command: `{summary['run']['command']}`")
    lines.append("")
    return "\n".join(lines)


def repo_head() -> str | None:
    try:
        out = subprocess.run(
            ["git", "rev-parse", "--short", "HEAD"],
            cwd=REPO_ROOT,
            capture_output=True,
            text=True,
            timeout=5,
            check=False,
        )
        return out.stdout.strip() or None
    except Exception:
        return None


def parse_counts(raw: str, tiers: list[str]) -> dict[str, int]:
    counts = dict(DEFAULT_COUNTS)
    if raw:
        counts = {}
        for part in raw.split(","):
            part = part.strip()
            if not part:
                continue
            if "=" not in part:
                raise SystemExit(f"invalid --counts entry '{part}' (expected tier=count)")
            tier, val = part.split("=", 1)
            tier = tier.strip()
            try:
                counts[tier] = int(val)
            except ValueError:
                raise SystemExit(f"invalid count for tier '{tier}': {val}") from None
    for tier in tiers:
        counts.setdefault(tier, DEFAULT_COUNTS.get(tier, 10))
    for tier, val in counts.items():
        if val < 0:
            raise SystemExit(f"negative count for tier '{tier}'")
    return {t: counts[t] for t in tiers}


def build_arg_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(
        description="Sustained OCR timing/telemetry benchmark over real killfeed ROI crops.",
    )
    p.add_argument("--probe-bin", default=str(DEFAULT_PROBE_BIN))
    p.add_argument("--models-dir", default=str(DEFAULT_MODELS_DIR))
    p.add_argument("--corpus-dir", default=str(DEFAULT_CORPUS_DIR))
    p.add_argument("--out-dir", default=str(DEFAULT_OUT_DIR))
    p.add_argument("--tiers", default="small,medium,tiny",
                   help="comma-separated model tiers to run (default: small,medium,tiny)")
    p.add_argument("--counts", default="",
                   help="per-tier crop counts, e.g. small=40,medium=10,tiny=8")
    p.add_argument("--threads", type=int, default=2)
    p.add_argument("--min-conf", type=float, default=0.15)
    p.add_argument("--mode", default="engine", choices=["engine", "stages"])
    p.add_argument("--warmup", type=int, default=0)
    p.add_argument("--runs", type=int, default=1)
    p.add_argument("--timeout-s", type=float, default=120.0)
    p.add_argument("--dry-run", action="store_true", help="print deterministic selection plan without running probe")
    p.add_argument("--self-test", action="store_true", help="run fast synthetic self-test (no probe/models needed)")
    return p


def run_benchmark(args: argparse.Namespace) -> dict[str, Any]:
    if args.self_test:
        return self_test()
    tiers = [t.strip() for t in args.tiers.split(",") if t.strip()]
    unknown = [t for t in tiers if t not in TIER_ORDER]
    if unknown:
        raise SystemExit(f"unknown tier(s): {', '.join(unknown)} (known: {', '.join(TIER_ORDER)})")
    if not tiers:
        raise SystemExit("no tiers selected")
    counts = parse_counts(args.counts, tiers)
    probe_bin = pathlib.Path(args.probe_bin).expanduser().resolve()
    models_dir = pathlib.Path(args.models_dir).expanduser().resolve()
    corpus_dir = pathlib.Path(args.corpus_dir).expanduser().resolve()
    out_dir = pathlib.Path(args.out_dir).expanduser().resolve()
    args.out_dir_path = out_dir
    args.repo_root = REPO_ROOT

    pool, corpus_meta = load_corpus_pool(corpus_dir)
    master_count = max(counts.values()) if counts else 0
    master = build_master_sequence(pool, master_count)
    tier_sequences = {tier: subset_sequence(master, counts[tier]) for tier in tiers}
    models_by_tier = {tier: model_paths(models_dir, tier) for tier in tiers}

    plan = {
        "probeBin": str(probe_bin),
        "probeExists": probe_bin.is_file() and os.access(probe_bin, os.X_OK),
        "modelsDir": str(models_dir),
        "models": models_by_tier,
        "corpus": corpus_meta,
        "counts": counts,
        "masterCount": len(master),
        "masterSequence": [public_item(row) for row in master],
        "tierSequences": {
            tier: [public_item(row) for row in items] for tier, items in tier_sequences.items()
        },
        "tierCoverage": {tier: category_counts([public_item(row) for row in items])
                         for tier, items in tier_sequences.items()},
    }

    if args.dry_run:
        print(json.dumps(plan, indent=2))
        print(f"\n[dry-run] master {len(master)} crops; " +
              ", ".join(f"{t}={len(tier_sequences[t])}" for t in tiers) +
              f"; probe={'ok' if plan['probeExists'] else 'MISSING'}")
        return plan

    if not plan["probeExists"]:
        raise SystemExit(f"probe binary not found/executable: {probe_bin}")
    missing_models = {t: m["missing"] for t, m in models_by_tier.items() if not m["exists"]}
    if missing_models:
        raise SystemExit(f"missing model/charset files: {missing_models}")
    if master_count == 0:
        raise SystemExit("selected sequence is empty")
    for tier in tiers:
        if not tier_sequences[tier]:
            raise SystemExit(f"selected sequence for tier {tier} is empty")

    out_dir.mkdir(parents=True, exist_ok=True)
    raw_root = out_dir / "raw"
    if raw_root.exists():
        shutil.rmtree(raw_root)
    raw_root.mkdir(parents=True, exist_ok=True)

    telemetry = HostTelemetry()
    host_info = telemetry.static_info()
    host_info["repoHead"] = repo_head()
    run_id = dt.datetime.now(dt.timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    command = shlex.join([sys.executable, *sys.argv])
    telemetry_samples: list[dict[str, Any]] = []
    pending_sample = telemetry.sample(tier=None)
    pending_sample["_stage"] = "before"
    telemetry_samples.append(pending_sample)

    all_items: list[dict[str, Any]] = []
    items_by_tier: dict[str, list[dict[str, Any]]] = {}
    started = time.monotonic()
    for tier in tiers:
        models = models_by_tier[tier]
        tier_items: list[dict[str, Any]] = []
        for idx, item in enumerate(tier_sequences[tier]):
            record = run_one_item(item, idx, tier, probe_bin, models, args, raw_root)
            tier_items.append(record)
            all_items.append(record)
            sample = telemetry.sample(tier=tier)
            sample["afterIndex"] = idx
            sample["itemWallMs"] = record["wallMs"]
            sample["itemStatus"] = record["status"]
            telemetry_samples.append(sample)
            # Keep the live output terse; full detail is in items.jsonl/summary.json.
            status = "ok" if record["status"] == "ok" else record["status"]
            print(
                f"[{tier} {idx + 1}/{len(tier_sequences[tier])}] {status} "
                f"wall={record['wallMs']:.1f}ms "
                f"load={record['probe'].get('loadMs')} infer={record['probe'].get('inferMs')} "
                f"results={record['probe'].get('resultCount')}",
                file=sys.stderr,
                flush=True,
            )
        items_by_tier[tier] = tier_items
    total_run_s = time.monotonic() - started

    end_sample = telemetry.sample(tier=None)
    end_sample["_stage"] = "after"
    telemetry_samples.append(end_sample)

    tier_summaries = {tier: summarize_tier(tier, items_by_tier[tier]) for tier in tiers}
    for tier in tiers:
        tier_samples = [s for s in telemetry_samples if s.get("tier") == tier and "afterIndex" in s]
        tier_summaries[tier]["telemetry"] = summarize_telemetry(tier_samples)
    versions = collect_versions(items_by_tier)
    overall_telemetry = summarize_telemetry(telemetry_samples)

    summary: dict[str, Any] = {
        "schemaVersion": SCHEMA_VERSION,
        "generatedAt": iso_now(),
        "run": {
            "runId": run_id,
            "command": command,
            "outDir": str(out_dir),
            "corpusDir": str(corpus_dir),
            "modelsDir": str(models_dir),
            "probeBin": str(probe_bin),
            "probeSizeBytes": probe_bin.stat().st_size if probe_bin.is_file() else None,
            "hostname": host_info.get("hostname"),
            "repoHead": host_info.get("repoHead"),
            "totalRunS": round(total_run_s, 3),
        },
        "config": {
            "tiers": tiers,
            "counts": counts,
            "threads": args.threads,
            "minConf": args.min_conf,
            "mode": args.mode,
            "warmup": args.warmup,
            "runs": args.runs,
            "timeoutS": args.timeout_s,
        },
        "host": host_info,
        "probe": {
            "path": str(probe_bin),
            **versions,
        },
        "models": models_by_tier,
        "selection": {
            **corpus_meta,
            "masterCount": len(master),
            "tierCounts": {tier: len(tier_sequences[tier]) for tier in tiers},
            "tierCoverage": plan["tierCoverage"],
            "masterSequence": plan["masterSequence"],
        },
        "tiers": tier_summaries,
        "telemetry": overall_telemetry,
        "limitations": [
            "ocr-probe handles exactly one image per process; each crop pays process startup, image decode, and model load per invocation. The reported wallMs includes that overhead and is not persistent-engine per-crop latency; loadMs is reported separately and inferMs is the single probe run.",
            "Sequence selection is deterministic from Stage 0 corpus metadata/representatives; native model prompts/settings are fixed to mode/threads/min_conf and no MNN environment overrides were applied.",
            "Telemetry is best-effort /proc and /sys sampling after each item; missing kernel paths are reported as unavailable and throttle counters are read from CPU0 package fields plus summed core fields.",
            "Per-invocation peak RSS varies with detected text-box count; quartile/half means are the meaningful trend, not the first-vs-last delta.",
            "Raw probe JSON and items stay under gitignored eval/ and are not committed.",
        ],
        "artifacts": {
            "summary": "summary.json",
            "report": "report.md",
            "items": "items.jsonl",
            "telemetry": "telemetry.jsonl",
            "rawDir": "raw",
        },
    }

    # Internal sample fields are kept in telemetry.jsonl for later inspection.
    public_telemetry = []
    for sample in telemetry_samples:
        clean = dict(sample)
        clean.pop("_stage", None)
        public_telemetry.append(clean)

    write_json(out_dir / "summary.json", summary)
    write_jsonl(out_dir / "items.jsonl", all_items)
    write_jsonl(out_dir / "telemetry.jsonl", public_telemetry)
    (out_dir / "report.md").write_text(build_report(summary))

    print(f"wrote {out_dir / 'summary.json'}", file=sys.stderr)
    print(f"wrote {out_dir / 'report.md'}", file=sys.stderr)
    return summary


# ---------------------------------------------------------------------------
# Fast synthetic self-test
# ---------------------------------------------------------------------------


def self_test() -> dict[str, Any]:
    """Exercise selection determinism, pipeline, telemetry, and stats on synthetic data."""
    with tempfile.TemporaryDirectory(prefix="ocr-sustained-selftest-") as tmp:
        tmp_path = pathlib.Path(tmp)
        corpus = tmp_path / "corpus"
        crops_dir = corpus / "rois/killfeed/sess"
        crops_dir.mkdir(parents=True)
        frames = []
        # 16 synthetic frames across 2 sessions, 2 rounds, phases/tags/luminance variants.
        lum_values = [5, 10, 15, 20, 30, 40, 50, 60, 80, 100, 120, 140, 160, 180, 200, 220]
        for i in range(16):
            session = "session-a" if i < 8 else "session-b"
            round_no = 1 if i % 4 < 2 else 2
            phase = ["live", "freezetime", "over", "live"][i % 4]
            crop_rel = f"rois/killfeed/sess/frame-{i:02d}.png"
            (corpus / crop_rel).write_bytes(b"fakepng")
            sig_bytes = bytes([lum_values[i]] * 16)
            frames.append({
                "sessionId": session,
                "frameId": i + 1,
                "round": round_no,
                "roundPhase": phase,
                "map": "de_test",
                "activityTag": "static" if i in (2, 11) else "active",
                "scoreboardTag": "candidate" if i in (1, 9) else "non_candidate",
                "tags": ["static"] if i in (2, 11) else ["active"],
                "representative": True,
                "roiCrops": {"killfeed": crop_rel},
                "signatures": {"killfeed": {
                    "size": 4,
                    "encoding": "base64:u8-gray",
                    "data": base64.b64encode(sig_bytes).decode("ascii"),
                }},
            })
        # Add a missing-crop row that must be skipped.
        frames.append({
            "sessionId": "session-a",
            "frameId": 99,
            "round": 1,
            "roundPhase": "live",
            "representative": True,
            "roiCrops": {"killfeed": "rois/killfeed/sess/missing.png"},
            "signatures": {"killfeed": {"data": base64.b64encode(b"\x80" * 16).decode()}},
        })
        (corpus / "frames.jsonl").write_text("\n".join(json.dumps(r) for r in frames) + "\n")

        models = tmp_path / "models"
        models.mkdir()
        for tier in TIER_ORDER:
            for suffix in ("det.mnn", "rec.mnn"):
                (models / f"PP-OCRv6_{tier}_{suffix}").write_bytes(b"model")
            (models / f"ppocr_keys_v6_{tier}.txt").write_text("keys")

        fake_probe = tmp_path / "fake-probe.py"
        fake_probe.write_text(
            "#!/usr/bin/env python3\n"
            "import json, sys, time\n"
            "from pathlib import Path\n"
            "args = sys.argv[1:]\n"
            "image = args[3]\n"
            "out = None\n"
            "if '--json-out' in args:\n"
            "    out = args[args.index('--json-out') + 1]\n"
            "time.sleep(0.001)\n"
            "doc = {\n"
            "  'version': 'test-ocr-rs', 'mnn_version': 'test-mnn',\n"
            "  'load_ms': 10.0, 'cold_run_ms': 5.0, 'total_elapsed_ms': 15.0,\n"
            "  'result_count': 1,\n"
            "  'results': [{'text': Path(image).stem, 'confidence': 0.9}],\n"
            "  'proc_stats_after': {'peak_rss_kb': 4096, 'threads': 3,\n"
            "      'cpu_user_s': 0.004, 'cpu_sys_s': 0.002},\n"
            "}\n"
            "Path(out).parent.mkdir(parents=True, exist_ok=True)\n"
            "Path(out).write_text(json.dumps(doc))\n"
            "print('wrote ' + out)\n"
        )
        fake_probe.chmod(0o755)

        # Selection determinism and stratification checks.
        pool, meta = load_corpus_pool(corpus)
        assert meta["poolSize"] == 16 and meta["skippedRowsMissingCrops"] == 1, meta
        master_a = build_master_sequence(pool, 12)
        master_b = build_master_sequence(pool, 12)
        keys_a = [r["_key"] for r in master_a]
        keys_b = [r["_key"] for r in master_b]
        assert keys_a == keys_b, "selection is not deterministic"
        assert len(master_a) == 12, len(master_a)
        sessions = {r["sessionId"] for r in master_a}
        assert sessions == {"session-a", "session-b"}, sessions
        assert any("scoreboard_candidate" in r["_categories"] for r in master_a)
        assert any("dark" in r["_categories"] for r in master_a)
        subset = subset_sequence(master_a, 6)
        assert len(subset) == 6
        assert [r["_key"] for r in subset] == [r["_key"] for r in subset_sequence(master_a, 6)]
        assert {r["_key"] for r in subset}.issubset(set(keys_a))

        out_dir = tmp_path / "out"
        argv = [
            "--probe-bin", str(fake_probe),
            "--models-dir", str(models),
            "--corpus-dir", str(corpus),
            "--out-dir", str(out_dir),
            "--tiers", "small,medium,tiny",
            "--counts", "small=8,medium=4,tiny=4",
            "--threads", "2",
            "--min-conf", "0.15",
        ]
        args = build_arg_parser().parse_args(argv)
        summary = run_benchmark(args)
        assert (out_dir / "summary.json").is_file()
        assert (out_dir / "report.md").is_file()
        assert (out_dir / "items.jsonl").is_file()
        assert (out_dir / "telemetry.jsonl").is_file()
        assert summary["selection"]["masterCount"] == 8
        assert summary["selection"]["tierCounts"] == {"small": 8, "medium": 4, "tiny": 4}
        for tier, expected_count in (("small", 8), ("medium", 4), ("tiny", 4)):
            t = summary["tiers"][tier]
            assert t["count"] == expected_count and t["ok"] == expected_count, (tier, t["count"], t["ok"])
            assert t["latency"]["wallMs"]["p50"] is not None
            assert t["latency"]["inferMs"]["mean"] == 5.0, t["latency"]["inferMs"]
            assert t["drift"]["wallMs"]["windowItems"] >= 1
            assert t["coverage"]["sessions"].keys() == {"session-a", "session-b"}
        assert summary["probe"]["ocrRsVersion"] == "test-ocr-rs"
        report = (out_dir / "report.md").read_text()
        assert "Results by tier" in report and "Limitations" in report
        items = [json.loads(line) for line in (out_dir / "items.jsonl").read_text().splitlines()]
        assert len(items) == 16  # 8 + 4 + 4
        assert all(it["status"] == "ok" for it in items)

        # Dry-run must not create output artifacts.
        dry_out = tmp_path / "dry-out"
        dry_args = build_arg_parser().parse_args(argv + [
            "--out-dir", str(dry_out), "--dry-run",
        ])
        with contextlib.redirect_stdout(io.StringIO()):
            dry_plan = run_benchmark(dry_args)
        assert dry_plan["masterCount"] == 8 and not dry_out.exists()

        print("[self-test] ok", file=sys.stderr)
        return summary


def main() -> None:
    parser = build_arg_parser()
    args = parser.parse_args()
    try:
        run_benchmark(args)
    except BrokenPipeError:
        pass


if __name__ == "__main__":
    main()
