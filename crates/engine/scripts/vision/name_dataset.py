#!/usr/bin/env python3
"""Build a local demo-roster/name dataset and aggregate name statistics.

Reads the normalized demo ground truth produced by Stage 0 Track C
(``eval/vision/ground-truth/<demoKey>/``) and writes, under the gitignored
``eval/vision/names/`` tree by default:

  * ``names.jsonl``  -- one record per unique display name/alias with per-demo,
                        per-linked-session and per-round presence and roles.
                        Local-only: contains raw player names/SteamIDs.
  * ``summary.json`` -- aggregate, non-sensitive statistics and implications.
                        Contains NO raw names/SteamIDs, only counts and
                        character-class patterns.
  * ``report.md``    -- human-readable aggregate report derived from
                        ``summary.json`` (also raw-name free).

The script is stdlib-only, makes no network calls and performs no OCR.
Committed tests/fixtures never contain raw names; the synthetic ``--self-test``
uses invented names only.

Examples (from repo root):

    python3 crates/engine/scripts/vision/name_dataset.py
    python3 crates/engine/scripts/vision/name_dataset.py \
        --ground-truth-dir eval/vision/ground-truth \
        --out-dir eval/vision/names
    python3 crates/engine/scripts/vision/name_dataset.py --self-test
"""
from __future__ import annotations

import argparse
import collections
import datetime as dt
import json
import re
import sys
import tempfile
import unicodedata
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[4]
DEFAULT_GROUND_TRUTH_DIR = REPO_ROOT / "eval" / "vision" / "ground-truth"
DEFAULT_OUT_DIR = REPO_ROOT / "eval" / "vision" / "names"

SCHEMA_VERSION = 1
TOOL_NAME = "crates/engine/scripts/vision/name_dataset.py"
NAMES_SCHEMA = "vision-name-dataset-v1"
SUMMARY_SCHEMA = "vision-name-summary-v1"

# Character-class pattern tokens (safe to commit / print: no raw text).
TOKEN_BY_CLASS = {
    "ascii_upper": "U",
    "ascii_lower": "l",
    "ascii_digit": "d",
    "latin_ext": "L",
    "cyrillic": "C",
    "greek": "G",
    "cjk": "J",
    "kana": "K",
    "hangul": "H",
    "space": "_",
    "punct": "P",
    "symbol": "S",
    "emoji": "E",
    "other_number": "n",
    "other": "?",
}

SCRIPT_FAMILY_BY_CLASS = {
    "ascii_upper": "latin",
    "ascii_lower": "latin",
    "latin_ext": "latin",
    "cyrillic": "cyrillic",
    "greek": "greek",
    "cjk": "cjk",
    "kana": "kana",
    "hangul": "hangul",
}

# Leet-speak digit/symbol substitutions used only for pattern detection/folding.
LEET_MAP = {
    "0": "o",
    "1": "i",
    "3": "e",
    "4": "a",
    "5": "s",
    "6": "g",
    "7": "t",
    "8": "b",
    "9": "g",
    "@": "a",
    "$": "s",
    "!": "i",
    "|": "i",
    "+": "t",
}
LEET_DIGITS = set("013456789")

# Common Cyrillic/Greek visual confusables mapped to Latin for collision checks.
# Not a full UTS#39 table; enough to flag mixed-script/lookalike risks.
CONFUSABLE_TO_LATIN = {
    # Cyrillic lowercase/uppercase
    "а": "a", "А": "a", "в": "b", "В": "b", "е": "e", "Е": "e", "ё": "e", "Ё": "e",
    "к": "k", "К": "k", "м": "m", "М": "m", "н": "h", "Н": "h", "о": "o", "О": "o",
    "р": "p", "Р": "p", "с": "c", "С": "c", "т": "t", "Т": "t", "у": "y", "У": "y",
    "х": "x", "Х": "x", "і": "i", "І": "i", "ї": "i", "Ї": "i", "ј": "j", "Ј": "j",
    "ѕ": "s", "Ѕ": "s", "ԁ": "d", "ь": "b", "Ь": "b", "г": "r", "Г": "r",
    "п": "n", "П": "n", "и": "u", "И": "u", "ш": "w", "Ш": "w", "щ": "w", "Щ": "w",
    # Greek common lookalikes
    "α": "a", "Α": "a", "β": "b", "Β": "b", "ε": "e", "Ε": "e", "η": "n", "Η": "h",
    "ι": "i", "Ι": "i", "κ": "k", "Κ": "k", "ν": "v", "Ν": "n", "ο": "o", "Ο": "o",
    "ρ": "p", "Ρ": "p", "τ": "t", "Τ": "t", "υ": "u", "Υ": "u", "χ": "x", "Χ": "x",
}

EMOJI_LIKE_RANGES = (
    (0x1F000, 0x1FAFF),
    (0x2600, 0x27BF),
    (0x2190, 0x21FF),
    (0x2B00, 0x2BFF),
    (0xFE00, 0xFE0F),
)
CLAN_TAG_RE = re.compile(r"^[\[\(\{<].*?[\]\)\}>]")


def iso_now() -> str:
    return dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def is_emoji_like(ch: str) -> bool:
    cp = ord(ch)
    if ch in "\u200d\u20e3\ufe0f":
        return True
    return any(lo <= cp <= hi for lo, hi in EMOJI_LIKE_RANGES)


def char_class(ch: str) -> str:
    """Return a coarse Unicode character class used for statistics."""
    if ch.isspace():
        return "space"
    cp = ord(ch)
    if cp < 128:
        if "a" <= ch <= "z":
            return "ascii_lower"
        if "A" <= ch <= "Z":
            return "ascii_upper"
        if "0" <= ch <= "9":
            return "ascii_digit"
        return "punct"
    if 0x0400 <= cp <= 0x052F:
        return "cyrillic"
    if 0x0370 <= cp <= 0x03FF:
        return "greek"
    if 0x3040 <= cp <= 0x309F or 0x30A0 <= cp <= 0x30FF or 0x31F0 <= cp <= 0x31FF:
        return "kana"
    if 0xAC00 <= cp <= 0xD7AF or 0x1100 <= cp <= 0x11FF or 0x3130 <= cp <= 0x318F:
        return "hangul"
    if 0x4E00 <= cp <= 0x9FFF or 0x3400 <= cp <= 0x4DBF or 0x20000 <= cp <= 0x2A6DF:
        return "cjk"
    if is_emoji_like(ch):
        return "emoji"
    cat = unicodedata.category(ch)
    if cat.startswith("L"):
        name = unicodedata.name(ch, "")
        if "LATIN" in name:
            return "latin_ext"
        return "other"
    if cat.startswith("N"):
        return "other_number"
    if cat.startswith("P"):
        return "punct"
    if cat.startswith("S"):
        return "symbol"
    return "other"


def pattern_for(name: str) -> str:
    return "".join(TOKEN_BY_CLASS.get(char_class(ch), "?") for ch in name)


def script_profile(name: str) -> list[str]:
    families = []
    for ch in name:
        fam = SCRIPT_FAMILY_BY_CLASS.get(char_class(ch))
        if fam and fam not in families:
            families.append(fam)
    order = {fam: i for i, fam in enumerate(
        ("latin", "cyrillic", "greek", "cjk", "kana", "hangul")
    )}
    families.sort(key=lambda f: order.get(f, 99))
    return families


def case_style(name: str) -> str:
    letters = [ch for ch in name if ch.isalpha()]
    if not letters:
        return "no_letters"
    if all(ch.islower() for ch in letters):
        return "lower"
    if all(ch.isupper() for ch in letters):
        return "upper"
    return "mixed"


def fold_confusable(name: str) -> str:
    """Fold leet/homoglyphs/case/punctuation into a Latin-ish comparison key."""
    out = []
    for ch in name:
        if ch.isspace():
            continue
        low = ch.lower()
        if low in LEET_MAP:
            out.append(LEET_MAP[low])
        elif ch in CONFUSABLE_TO_LATIN:
            out.append(CONFUSABLE_TO_LATIN[ch])
        elif low in CONFUSABLE_TO_LATIN:
            out.append(CONFUSABLE_TO_LATIN[low])
        elif ch.isalnum():
            out.append(low)
    return "".join(out)


def analyze_name_pattern(name: str) -> dict:
    cls_seq = [char_class(ch) for ch in name]
    families = script_profile(name)
    tokens = "".join(TOKEN_BY_CLASS.get(c, "?") for c in cls_seq)

    ascii_alpha = sum(1 for c in cls_seq if c in ("ascii_upper", "ascii_lower"))
    ascii_digit = sum(1 for c in cls_seq if c == "ascii_digit")
    latin_ext = sum(1 for c in cls_seq if c == "latin_ext")
    cyrillic = sum(1 for c in cls_seq if c == "cyrillic")
    greek = sum(1 for c in cls_seq if c == "greek")
    cjk = sum(1 for c in cls_seq if c == "cjk")
    kana = sum(1 for c in cls_seq if c == "kana")
    hangul = sum(1 for c in cls_seq if c == "hangul")
    spaces = sum(1 for c in cls_seq if c == "space")
    punct = sum(1 for c in cls_seq if c == "punct")
    symbols = sum(1 for c in cls_seq if c == "symbol")
    emoji = sum(1 for c in cls_seq if c == "emoji")

    cyrillic_homoglyphs = sum(1 for ch in name if ch in CONFUSABLE_TO_LATIN and char_class(ch) == "cyrillic")
    greek_homoglyphs = sum(1 for ch in name if ch in CONFUSABLE_TO_LATIN and char_class(ch) == "greek")

    digit_alpha_adjacent = any(
        cls_seq[i] == "ascii_digit" and (
            (i > 0 and cls_seq[i - 1] in ("ascii_upper", "ascii_lower")) or
            (i + 1 < len(cls_seq) and cls_seq[i + 1] in ("ascii_upper", "ascii_lower"))
        )
        for i in range(len(cls_seq))
    )
    has_leet_digit = any(ch in LEET_DIGITS for ch in name)
    # L33t-like: at least one leet digit mixed with ASCII letters, and folding
    # leaves a mostly alpha token.
    folded_leet = "".join(LEET_MAP.get(ch.lower(), ch) for ch in name)
    leet_like = bool(
        has_leet_digit
        and ascii_digit > 0
        and (ascii_alpha > 0 or latin_ext > 0)
        and all(
            ch.isalpha() or ch in " -_."
            for ch in folded_leet
        )
    )

    max_run = 1
    run = 1
    for i in range(1, len(name)):
        if name[i] == name[i - 1]:
            run += 1
            max_run = max(max_run, run)
        else:
            run = 1

    flags = []
    if spaces:
        flags.append("whitespace")
    if name != name.strip() or "  " in name:
        flags.append("irregular_whitespace")
    if CLAN_TAG_RE.match(name) or any(sep in name for sep in ("|", "//", "[", "]", "{", "}", "<", ">")):
        flags.append("clan_tag_or_separator")
    if ascii_digit:
        flags.append("digits")
    if digit_alpha_adjacent:
        flags.append("digits_adjacent_alpha")
    if has_leet_digit and ascii_digit:
        flags.append("leet_digits")
    if leet_like:
        flags.append("leet_like")
    if cyrillic:
        flags.append("cyrillic")
    if greek:
        flags.append("greek")
    if cjk:
        flags.append("cjk")
    if kana:
        flags.append("kana")
    if hangul:
        flags.append("hangul")
    if latin_ext:
        flags.append("latin_ext")
    if cyrillic_homoglyphs or greek_homoglyphs:
        flags.append("homoglyph_chars")
    if len(families) > 1:
        flags.append("mixed_script")
    if "latin" in families and any(f != "latin" for f in families):
        flags.append("mixed_latin_nonlatin")
    if emoji:
        flags.append("emoji")
    if symbols:
        flags.append("symbols")
    if punct:
        flags.append("punctuation")
    if len(name) >= 20:
        flags.append("long")
    if max_run >= 4:
        flags.append("repeated_char_run")
    if not any(ord(ch) < 128 for ch in name):
        flags.append("non_ascii_only")

    return {
        "pattern": tokens,
        "length": len(name),
        "codepointLength": len(name),
        "utf8Bytes": len(name.encode("utf-8")),
        "scriptProfile": families,
        "mixedScript": len(families) > 1,
        "caseStyle": case_style(name),
        "flags": flags,
        "classCounts": {
            "asciiAlpha": ascii_alpha,
            "asciiDigit": ascii_digit,
            "latinExt": latin_ext,
            "cyrillic": cyrillic,
            "greek": greek,
            "cjk": cjk,
            "kana": kana,
            "hangul": hangul,
            "space": spaces,
            "punct": punct,
            "symbol": symbols,
            "emoji": emoji,
        },
        "leetLike": leet_like,
        "digitAlphaAdjacent": digit_alpha_adjacent,
        "confusableFold": fold_confusable(name),
        "casefold": name.casefold(),
    }


def percentile(sorted_vals: list[float], q: float) -> float:
    if not sorted_vals:
        return 0.0
    if len(sorted_vals) == 1:
        return float(sorted_vals[0])
    idx = (len(sorted_vals) - 1) * q
    lo = int(idx)
    hi = min(lo + 1, len(sorted_vals) - 1)
    frac = idx - lo
    return sorted_vals[lo] * (1 - frac) + sorted_vals[hi] * frac


def length_stats(lengths: list[int]) -> dict:
    if not lengths:
        return {"min": 0, "max": 0, "mean": 0.0, "p25": 0, "median": 0, "p75": 0, "p90": 0, "p95": 0}
    s = sorted(lengths)
    return {
        "min": s[0],
        "max": s[-1],
        "mean": round(sum(s) / len(s), 2),
        "p25": round(percentile(s, 0.25)),
        "median": round(percentile(s, 0.5)),
        "p75": round(percentile(s, 0.75)),
        "p90": round(percentile(s, 0.90)),
        "p95": round(percentile(s, 0.95)),
    }


def demo_sessions(meta: dict) -> list[dict]:
    links = meta.get("links") or {}
    sessions = []
    for s in links.get("syntheticSessions") or []:
        sid = s.get("fixture") or s.get("sessionId") or ""
        sessions.append({
            "kind": "synthetic",
            "id": str(sid).replace("sessions/", ""),
            "map": s.get("map"),
            "mode": s.get("mode"),
            "rounds": s.get("rounds"),
        })
    for c in links.get("captures") or []:
        sessions.append({
            "kind": "capture",
            "id": c.get("sessionId") or c.get("id") or "",
            "map": c.get("map"),
            "mode": c.get("mode"),
            "rounds": c.get("roundsSeen"),
        })
    return sessions


def load_demo_names(demo_dir: Path) -> tuple[dict, list[dict]]:
    """Load one ground-truth demo and return (meta, name->presence records)."""
    meta = json.loads((demo_dir / "meta.json").read_text(encoding="utf-8"))
    roster = meta.get("roster") or []
    demo_key = meta.get("demoKey") or demo_dir.name
    sessions = demo_sessions(meta)

    pres: dict[str, dict] = {}

    def get_entry(name: str) -> dict:
        return pres.setdefault(name, {
            "sources": set(),
            "roundsBySource": collections.defaultdict(set),
            "roles": collections.Counter(),
            "steamids": set(),
            "ticks": [],
            "roster": False,
            "aliases": set(),
            "rosterEntries": 0,
        })

    for player in roster:
        names = []
        canonical = player.get("name")
        aliases = player.get("aliases") or []
        if canonical:
            names.append(canonical)
        for alias in aliases:
            if alias and alias not in names:
                names.append(alias)
        steamid = player.get("steamid")
        for name in names:
            ent = get_entry(name)
            ent["sources"].add("roster")
            ent["roster"] = True
            ent["rosterEntries"] += 1
            if steamid:
                ent["steamids"].add(steamid)
                ent["aliases"].add(canonical or name)

    def add_event(name: str | None, column: str, round_num, tick, steamid=None, role=None):
        if not name:
            return
        ent = get_entry(name)
        ent["sources"].add(column)
        if round_num is not None:
            ent["roundsBySource"][column].add(round_num)
        if role:
            ent["roles"][role] += 1
        if tick is not None:
            ent["ticks"].append(tick)
        if steamid:
            ent["steamids"].add(steamid)

    pt_path = demo_dir / "player-team.jsonl"
    if pt_path.exists():
        for line in pt_path.read_text(encoding="utf-8").splitlines():
            if not line.strip():
                continue
            ev = json.loads(line)
            add_event(ev.get("name"), "playerTeam", ev.get("round"), ev.get("tick"),
                      ev.get("steamid"), "playerTeam")

    kills_path = demo_dir / "kills.jsonl"
    if kills_path.exists():
        for line in kills_path.read_text(encoding="utf-8").splitlines():
            if not line.strip():
                continue
            ev = json.loads(line)
            rd = ev.get("round")
            tick = ev.get("tick")
            for role, key in (("attacker", "attacker"), ("victim", "victim"), ("assister", "assister")):
                sub = ev.get(key) or {}
                add_event(sub.get("name"), "kills", rd, tick, sub.get("steamid"), role)

    snaps_path = demo_dir / "snapshots.jsonl"
    if snaps_path.exists():
        for line in snaps_path.read_text(encoding="utf-8").splitlines():
            if not line.strip():
                continue
            ev = json.loads(line)
            add_event(ev.get("name"), "snapshots", ev.get("round"), ev.get("tick"),
                      ev.get("steamid"), "snapshot")

    records = []
    for name in sorted(pres):
        ent = pres[name]
        rounds = set()
        for rs in ent["roundsBySource"].values():
            rounds.update(rs)
        ticks = ent["ticks"]
        rounds_by_source = {
            src: sorted(r for r in vals if r is not None)
            for src, vals in sorted(ent["roundsBySource"].items())
        }
        roles = dict(sorted(ent["roles"].items()))
        appearances = sum(roles.values())
        records.append({
            "name": name,
            "presence": {
                "demoKey": demo_key,
                "map": meta.get("map"),
                "sessions": [f"{s['kind']}:{s['id']}" for s in sessions],
                "sessionCount": len(sessions),
                "rounds": sorted(r for r in rounds if r is not None),
                "roundCount": len(rounds),
                "roundsBySource": rounds_by_source,
                "sources": sorted(ent["sources"]),
                "roles": roles,
                "appearances": appearances,
                "roster": ent["roster"],
                "rosterEntries": ent["rosterEntries"],
                "steamids": sorted(ent["steamids"]),
                "canonicalAliases": sorted(ent["aliases"]),
                "firstTick": min(ticks) if ticks else None,
                "lastTick": max(ticks) if ticks else None,
            },
        })
    return meta, records


def build_dataset(ground_truth_dir: Path) -> tuple[list[dict], dict]:
    demo_dirs = sorted(
        p for p in ground_truth_dir.iterdir()
        if p.is_dir() and (p / "meta.json").exists()
    )
    name_records: dict[str, dict] = {}
    all_demos = []
    roster_slots = 0
    roster_canonical_entries = 0
    roster_alias_entries = 0
    roster_alternate_aliases = 0
    roster_multi_alias_players = 0
    steamids = set()
    within_demo_duplicates = []
    demo_session_ids = set()
    synthetic_session_count = 0
    capture_session_count = 0
    linked_demos = 0
    events_counts = collections.Counter()

    for demo_dir in demo_dirs:
        meta, records = load_demo_names(demo_dir)
        demo_key = meta.get("demoKey") or demo_dir.name
        all_demos.append(demo_key)
        roster = meta.get("roster") or []
        roster_slots += len(roster)
        seen_in_demo = collections.Counter()
        for player in roster:
            steamids.add(str(player.get("steamid")))
            canonical = player.get("name")
            aliases = player.get("aliases") or []
            roster_canonical_entries += 1 if canonical else 0
            roster_alias_entries += len(aliases)
            if len(aliases) > 1:
                roster_multi_alias_players += 1
            for alias in aliases:
                if alias != canonical:
                    roster_alternate_aliases += 1
            if canonical:
                seen_in_demo[canonical] += 1
        for name, count in seen_in_demo.items():
            if count > 1:
                within_demo_duplicates.append({
                    "demoKey": demo_key,
                    "count": count,
                    "pattern": pattern_for(name),
                    "length": len(name),
                })
        sessions = demo_sessions(meta)
        if sessions:
            linked_demos += 1
        for s in sessions:
            demo_session_ids.add(f"{s['kind']}:{s['id']}")
            if s["kind"] == "synthetic":
                synthetic_session_count += 1
            elif s["kind"] == "capture":
                capture_session_count += 1

        for rec in records:
            name = rec["name"]
            pres = rec["presence"]
            for role, count in pres["roles"].items():
                events_counts[role] += count
            agg = name_records.get(name)
            if agg is None:
                analysis = analyze_name_pattern(name)
                agg = {
                    "name": name,
                    "analysis": analysis,
                    "demos": [],
                    "steamids": set(),
                    "sessions": set(),
                    "roleTotals": collections.Counter(),
                    "totalAppearances": 0,
                    "totalRounds": 0,
                }
                name_records[name] = agg
            agg["demos"].append(pres)
            agg["steamids"].update(pres.get("steamids") or [])
            agg["sessions"].update(pres.get("sessions") or [])
            for role, count in pres["roles"].items():
                agg["roleTotals"][role] += count
            agg["totalAppearances"] += pres["appearances"]
            agg["totalRounds"] += pres["roundCount"]

    jsonl_records = []
    for name in sorted(name_records):
        agg = name_records[name]
        analysis = agg["analysis"]
        demos = sorted(agg["demos"], key=lambda d: d["demoKey"])
        session_ids = sorted(agg["sessions"])
        jsonl_records.append({
            "schema": NAMES_SCHEMA,
            "name": name,
            "analysis": {
                "pattern": analysis["pattern"],
                "length": analysis["length"],
                "utf8Bytes": analysis["utf8Bytes"],
                "scriptProfile": analysis["scriptProfile"],
                "mixedScript": analysis["mixedScript"],
                "caseStyle": analysis["caseStyle"],
                "flags": analysis["flags"],
                "classCounts": analysis["classCounts"],
            },
            "demoCount": len(demos),
            "sessionCount": len(session_ids),
            "sessions": session_ids,
            "roundCount": agg["totalRounds"],
            "totalAppearances": agg["totalAppearances"],
            "roleTotals": dict(sorted(agg["roleTotals"].items())),
            "steamids": sorted(agg["steamids"]),
            "demos": demos,
        })

    summary = build_summary(
        demo_dirs=demo_dirs,
        name_records=name_records,
        all_demos=all_demos,
        roster_slots=roster_slots,
        roster_canonical_entries=roster_canonical_entries,
        roster_alias_entries=roster_alias_entries,
        roster_alternate_aliases=roster_alternate_aliases,
        roster_multi_alias_players=roster_multi_alias_players,
        steamids=steamids,
        within_demo_duplicates=within_demo_duplicates,
        demo_session_ids=demo_session_ids,
        synthetic_session_count=synthetic_session_count,
        capture_session_count=capture_session_count,
        linked_demos=linked_demos,
        events_counts=events_counts,
    )
    return jsonl_records, summary


def build_summary(
    *,
    demo_dirs: list[Path],
    name_records: dict[str, dict],
    all_demos: list[str],
    roster_slots: int,
    roster_canonical_entries: int,
    roster_alias_entries: int,
    roster_alternate_aliases: int,
    roster_multi_alias_players: int,
    steamids: set[str],
    within_demo_duplicates: list[dict],
    demo_session_ids: set[str],
    synthetic_session_count: int,
    capture_session_count: int,
    linked_demos: int,
    events_counts: collections.Counter,
) -> dict:
    names = sorted(name_records)
    analyses = {name: name_records[name]["analysis"] for name in names}
    lengths = [analyses[n]["length"] for n in names]

    across_demo_distribution = collections.Counter(len(name_records[n]["demos"]) for n in names)
    names_in_multiple_demos = sum(1 for n in names if len(name_records[n]["demos"]) > 1)
    max_demo_count = max((len(name_records[n]["demos"]) for n in names), default=0)

    casefold_groups = collections.defaultdict(set)
    confusable_groups = collections.defaultdict(set)
    for name in names:
        casefold_groups[analyses[name]["casefold"]].add(name)
        confusable_groups[analyses[name]["confusableFold"]].add(name)
    casefold_collisions = [sorted(g) for g in casefold_groups.values() if len(g) > 1]
    confusable_collisions = [sorted(g) for g in confusable_groups.values() if len(g) > 1]

    same_demo_casefold = []
    for demo in all_demos:
        per_demo = collections.defaultdict(set)
        for name in names:
            if any(d["demoKey"] == demo for d in name_records[name]["demos"]):
                per_demo[analyses[name]["casefold"]].add(name)
        for group in per_demo.values():
            if len(group) > 1:
                same_demo_casefold.append(sorted(group))

    duplicates = {
        "rosterSlots": roster_slots,
        "uniqueCanonicalDisplayStrings": len(names),
        "withinDemoDuplicateNames": {
            "groups": len(within_demo_duplicates),
            "extraSlots": sum(d["count"] - 1 for d in within_demo_duplicates),
            "examples": [
                {"demoIndex": sorted(all_demos).index(d["demoKey"]) + 1,
                 "pattern": d["pattern"], "length": d["length"], "count": d["count"]}
                for d in within_demo_duplicates[:20]
            ],
        },
        "acrossDemoRepeatedNames": {
            "namesInMultipleDemos": names_in_multiple_demos,
            "maxDemoOccurrences": max_demo_count,
            "demoCountDistribution": {str(k): v for k, v in sorted(across_demo_distribution.items())},
        },
        "casefoldCollisions": {
            "groups": len(casefold_collisions),
            "namesInvolved": sum(len(g) for g in casefold_collisions),
            "sameDemoGroups": len(same_demo_casefold),
            "patternExamples": [
                [pattern_for(n) for n in g] for g in casefold_collisions[:15]
            ],
        },
        "confusableFoldCollisions": {
            "definition": "casefold + leet digit/symbol mapping + common Cyrillic/Greek Latin-lookalike mapping + punctuation stripped",
            "groups": len(confusable_collisions),
            "namesInvolved": sum(len(g) for g in confusable_collisions),
            "patternExamples": [
                [{"pattern": pattern_for(n), "length": len(n)} for n in g]
                for g in confusable_collisions[:15]
            ],
        },
        "aliases": {
            "rosterCanonicalEntries": roster_canonical_entries,
            "rosterAliasEntries": roster_alias_entries,
            "alternateAliasesDifferentFromCanonical": roster_alternate_aliases,
            "playersWithMoreThanOneAlias": roster_multi_alias_players,
            "uniqueNameOrAliasStrings": len(names),
        },
    }

    buckets = collections.Counter()
    for l in lengths:
        if l <= 4:
            buckets["1-4"] += 1
        elif l <= 8:
            buckets["5-8"] += 1
        elif l <= 12:
            buckets["9-12"] += 1
        elif l <= 16:
            buckets["13-16"] += 1
        elif l <= 24:
            buckets["17-24"] += 1
        else:
            buckets["25+"] += 1
    length_summary = {
        **length_stats(lengths),
        "histogram": {k: buckets[k] for k in ("1-4", "5-8", "9-12", "13-16", "17-24", "25+")},
        "over16Chars": sum(1 for l in lengths if l > 16),
        "over20Chars": sum(1 for l in lengths if l >= 20),
        "utf8BytesMax": max((analyses[n]["utf8Bytes"] for n in names), default=0),
    }

    class_presence = collections.Counter()
    class_chars = collections.Counter()
    script_profile_counts = collections.Counter()
    for name in names:
        a = analyses[name]
        for cls, count in a["classCounts"].items():
            if count:
                class_presence[cls] += 1
                class_chars[cls] += count
        script_profile_counts["+".join(a["scriptProfile"]) or "no_script"] += 1

    flag_counts = collections.Counter()
    for name in names:
        for flag in analyses[name]["flags"]:
            flag_counts[flag] += 1

    whitespace_stats = {
        "namesWithSpace": flag_counts["whitespace"],
        "leadingOrTrailingOrRepeatedSpace": flag_counts["irregular_whitespace"],
        "namesWithDigits": flag_counts["digits"],
        "namesWithPunctuation": flag_counts["punctuation"],
        "namesWithSymbols": flag_counts["symbols"],
        "namesWithEmoji": flag_counts["emoji"],
        "namesWithClanTagOrSeparator": flag_counts["clan_tag_or_separator"],
        "namesWithNonAscii": sum(1 for n in names if not n.isascii()),
        "namesAsciiOnly": sum(1 for n in names if n.isascii()),
        "namesNonAsciiOnly": flag_counts["non_ascii_only"],
        "namesWithLatinExt": flag_counts["latin_ext"],
    }

    mixed_script_count = flag_counts["mixed_script"]
    mixed_latin_nonlatin = flag_counts["mixed_latin_nonlatin"]
    script_counts = {
        "latinOnly": sum(1 for n in names if analyses[n]["scriptProfile"] == ["latin"]),
        "cyrillicPresent": flag_counts["cyrillic"],
        "cyrillicOnly": sum(1 for n in names if analyses[n]["scriptProfile"] == ["cyrillic"]),
        "greekPresent": flag_counts["greek"],
        "cjkPresent": flag_counts["cjk"],
        "kanaPresent": flag_counts["kana"],
        "hangulPresent": flag_counts["hangul"],
        "latinExtPresent": flag_counts["latin_ext"],
        "mixedScriptAny": mixed_script_count,
        "mixedLatinNonLatin": mixed_latin_nonlatin,
        "scriptProfiles": dict(sorted(script_profile_counts.items())),
        "classPresenceCounts": dict(sorted(class_presence.items())),
        "classCharacterTotals": dict(sorted(class_chars.items())),
    }

    l33t_stats = {
        "namesWithDigits": flag_counts["digits"],
        "namesWithDigitAlphaAdjacent": flag_counts["digits_adjacent_alpha"],
        "namesWithLeetDigits": flag_counts["leet_digits"],
        "namesLeetLike": flag_counts["leet_like"],
        "namesWithHomoglyphChars": flag_counts["homoglyph_chars"],
        "namesWithRepeatedCharRun4Plus": flag_counts["repeated_char_run"],
        "caseStyles": dict(sorted(collections.Counter(analyses[n]["caseStyle"] for n in names).items())),
        "confusableCollisionGroups": len(confusable_collisions),
        "casefoldCollisionGroups": len(casefold_collisions),
    }

    priority = [
        "mixed_latin_nonlatin", "cyrillic", "cjk", "kana", "hangul", "greek",
        "emoji", "symbols", "whitespace", "irregular_whitespace",
        "clan_tag_or_separator", "leet_like", "leet_digits", "latin_ext",
        "mixed_script", "long", "repeated_char_run", "digits",
    ]
    difficult_candidates = []
    for name in names:
        a = analyses[name]
        flags = set(a["flags"])
        if not any(f in flags for f in priority):
            continue
        reasons = [f for f in priority if f in flags]
        score = len(reasons) * 10 + (1 if not name.isascii() else 0) + min(len(name), 24) / 24.0
        difficult_candidates.append((score, name, a, reasons))
    difficult_candidates.sort(key=lambda t: (-t[0], t[2]["pattern"], t[0]))
    difficult_examples = []
    seen_patterns = set()
    for score, name, a, reasons in difficult_candidates:
        sig = (a["pattern"], tuple(a["scriptProfile"]), tuple(reasons))
        if sig in seen_patterns and len(difficult_examples) >= 12:
            continue
        seen_patterns.add(sig)
        difficult_examples.append({
            "id": f"ex{len(difficult_examples) + 1:02d}",
            "pattern": a["pattern"],
            "length": a["length"],
            "utf8Bytes": a["utf8Bytes"],
            "scriptProfile": a["scriptProfile"],
            "reasons": reasons,
        })
        if len(difficult_examples) >= 30:
            break

    total_names = len(names)

    def pct(count: int) -> str:
        if total_names == 0:
            return "0.0%"
        return f"{100.0 * count / total_names:.1f}%"

    non_ascii = whitespace_stats["namesWithNonAscii"]
    clean_ascii_alpha = sum(
        1 for n in names
        if n.isascii() and all(ch.isalpha() for ch in n)
    )
    script_sensitive = sum(
        1 for n in names
        if analyses[n]["scriptProfile"] and any(s != "latin" for s in analyses[n]["scriptProfile"])
    )
    l33t_or_digits = sum(1 for n in names if "digits" in analyses[n]["flags"])
    spacing_or_clan = sum(
        1 for n in names
        if any(f in analyses[n]["flags"] for f in ("whitespace", "clan_tag_or_separator", "irregular_whitespace"))
    )
    symbol_or_emoji = sum(
        1 for n in names
        if any(f in analyses[n]["flags"] for f in ("emoji", "symbols", "punctuation"))
    )
    cjk_kana_hangul = sum(
        1 for n in names
        if any(f in analyses[n]["flags"] for f in ("cjk", "kana", "hangul"))
    )
    ascii_mixed_case = sum(
        1 for n in names
        if analyses[n]["caseStyle"] == "mixed" and analyses[n]["scriptProfile"] == ["latin"]
    )
    implications = {
        "ppOcrV6Small": {
            "cleanAsciiAlphaNames": clean_ascii_alpha,
            "cleanAsciiAlphaShare": pct(clean_ascii_alpha),
            "namesWithDigitsOrLeet": l33t_or_digits,
            "namesWithDigitsOrLeetShare": pct(l33t_or_digits),
            "namesWithSpacingOrClanTags": spacing_or_clan,
            "namesWithSpacingOrClanTagsShare": pct(spacing_or_clan),
            "namesWithPunctuationSymbolsEmoji": symbol_or_emoji,
            "namesWithPunctuationSymbolsEmojiShare": pct(symbol_or_emoji),
            "summary": (
                f"PP-OCRv6 small is the primary baseline for clean ASCII/Latin names "
                f"({clean_ascii_alpha}/{total_names}, {pct(clean_ascii_alpha)}), but "
                f"{l33t_or_digits} names contain digits/l33t ({pct(l33t_or_digits)}), "
                f"{spacing_or_clan} contain spacing/clan-tag separators ({pct(spacing_or_clan)}), "
                f"and {symbol_or_emoji} contain punctuation/symbols/emoji ({pct(symbol_or_emoji)}). "
                "Keep raw OCR text separate from player resolution and score exact/CER per name."
            ),
            "recommendation": [
                "Start with PP-OCRv6 small on cluster representatives (not every frame).",
                "Normalize/validate whitespace and clan-tag separators after OCR, never before visual clustering.",
                "Treat l33t/digit-heavy and symbol-heavy reads as low-trust candidates; keep raw output and cluster image.",
                "Do not force a roster fuzzy match when OCR text is nonsense; preserving the name image is valid.",
            ],
        },
        "nonLatinScripts": {
            "nonAsciiNames": non_ascii,
            "nonAsciiShare": pct(non_ascii),
            "cyrillicNames": flag_counts["cyrillic"],
            "cjkKanaHangulNames": cjk_kana_hangul,
            "greekNames": flag_counts["greek"],
            "latinExtNames": flag_counts["latin_ext"],
            "mixedScriptNames": mixed_script_count,
            "mixedLatinNonLatinNames": mixed_latin_nonlatin,
            "scriptSensitiveNames": script_sensitive,
            "summary": (
                f"{non_ascii}/{total_names} names ({pct(non_ascii)}) are non-ASCII; "
                f"{flag_counts['cyrillic']} contain Cyrillic, "
                f"{cjk_kana_hangul} contain CJK/Kana/Hangul, "
                f"{flag_counts['latin_ext']} Latin-extended, and {mixed_script_count} are mixed-script. "
                "The default PP-OCRv6 small charset cannot reliably cover all of these."
            ),
            "recommendation": [
                "Dual-run a pinned Cyrillic recognizer only on new cluster representatives flagged as Cyrillic/non-ASCII or low-confidence, keeping both raw readings and script evidence.",
                "Never choose between Latin and Cyrillic readings by confidence alone: Cyrillic names have Latin lookalikes that PP-OCRv6 can output with high confidence.",
                "Defer custom combined-charset training until dual-run + clustering measurements show it is needed.",
            ],
        },
        "syntheticFixtures": {
            "mustCover": {
                "asciiMixedCase": ascii_mixed_case,
                "digitsAndLeet": l33t_or_digits,
                "spacesAndClanTags": spacing_or_clan,
                "punctuationSymbolsEmoji": symbol_or_emoji,
                "cyrillic": flag_counts["cyrillic"],
                "cjkKanaHangul": cjk_kana_hangul,
                "mixedScript": mixed_script_count,
                "longNames": flag_counts["long"],
                "nearIdenticalCollisionGroups": len(confusable_collisions) + len(casefold_collisions),
            },
            "recommendation": [
                "Generate redacted/synthetic fixtures with invented names covering: ASCII mixed case; digits/l33t; spaces and clan tags; punctuation/symbols/emoji-like glyphs; pure Cyrillic and Latin/Cyrillic lookalike pairs; CJK/Kana/Hangul; long names; near-identical one-glyph pairs.",
                "Render each synthetic name under multiple team colors, light/dark backgrounds, outline widths, paddings, row/border styles, side styles, and small shift/scale/compression/noise variations.",
                "Keep committed fixtures synthetic only; use local raw-name dataset (names.jsonl) only for offline calibration and never commit it.",
            ],
        },
        "nameClustering": {
            "summary": (
                "Cluster recurring killfeed name images first and OCR only new cluster representatives. "
                "Near-identical/copied names must remain ambiguous until roster/team/side constraints resolve them; "
                "exact duplicate visual images cannot be separated by pixels alone."
            ),
            "recommendation": [
                "Compare normalized glyph patches independent of color/background/row style; preserve contrast polarity and outline-safe extraction.",
                "Keep top candidate scores and an ambiguity margin; unresolved items should not be force-merged or force-created.",
                "Record threshold tradeoffs and re-measure on real Stage 1 name crops before setting production thresholds.",
            ],
        },
    }

    session_kind_counts = collections.Counter()
    for sid in demo_session_ids:
        session_kind_counts[sid.split(":", 1)[0]] += 1
    overview = {
        "demoCount": len(all_demos),
        "demos": all_demos,
        "linkedDemos": linked_demos,
        "linkedSessions": {
            "unique": len(demo_session_ids),
            "syntheticLinks": synthetic_session_count,
            "captureLinks": capture_session_count,
            "byKind": dict(sorted(session_kind_counts.items())),
        },
        "rosterSlots": roster_slots,
        "uniqueSteamIds": len(steamids),
        "uniqueNamesOrAliases": len(names),
        "eventRoleTotals": dict(sorted(events_counts.items())),
        "namesObservedInEvents": sum(1 for n in names if name_records[n]["totalAppearances"] > 0),
        "namesRosterOnly": sum(1 for n in names if name_records[n]["totalAppearances"] == 0),
    }

    return {
        "schema": SUMMARY_SCHEMA,
        "schemaVersion": SCHEMA_VERSION,
        "generatedAt": iso_now(),
        "tool": TOOL_NAME,
        "groundTruthDir": "eval/vision/ground-truth",
        "rawNamesHeldLocallyIn": "eval/vision/names/names.jsonl",
        "rawNamesIncluded": False,
        "overview": overview,
        "lengths": length_summary,
        "charactersAndScripts": {
            **script_counts,
            "whitespaceAndSymbols": whitespace_stats,
            "flagCounts": dict(sorted(flag_counts.items())),
        },
        "duplicates": duplicates,
        "l33tAndConfusables": l33t_stats,
        "difficultExamples": difficult_examples,
        "implications": implications,
        "notes": [
            "All names.jsonl data is local-only under gitignored eval/; this summary contains patterns/counts only.",
            "Aliases are extracted from roster aliases; when aliases equal canonical names they still count as alias entries.",
            "Rounds per name are the union of rounds observed in kills/player-team/snapshots (roster-only names have empty rounds).",
            "Script/confusable folds are lightweight heuristics for planning, not a Unicode security library.",
        ],
    }


def render_report(summary: dict) -> str:
    ov = summary["overview"]
    lengths = summary["lengths"]
    chars = summary["charactersAndScripts"]
    dup = summary["duplicates"]
    l33t = summary["l33tAndConfusables"]
    imp = summary["implications"]
    lines = []
    lines.append("# Vision name dataset report (aggregate, raw-name free)")
    lines.append("")
    lines.append(f"- Generated: `{summary['generatedAt']}`")
    lines.append(f"- Tool: `{summary['tool']}`")
    lines.append(f"- Ground truth: `{summary['groundTruthDir']}`")
    lines.append(f"- Raw names/SteamIDs kept only in local ignored `{summary['rawNamesHeldLocallyIn']}`")
    lines.append("")
    lines.append("## Overview")
    lines.append("")
    lines.append(f"- Demos: **{ov['demoCount']}** (linked to sessions: {ov['linkedDemos']})")
    lines.append(f"- Unique linked sessions: **{ov['linkedSessions']['unique']}** "
                 f"(synthetic links {ov['linkedSessions']['syntheticLinks']}, capture links {ov['linkedSessions']['captureLinks']})")
    lines.append(f"- Roster slots: **{ov['rosterSlots']}**; unique SteamIDs: **{ov['uniqueSteamIds']}**")
    lines.append(f"- Unique display names/aliases: **{ov['uniqueNamesOrAliases']}** "
                 f"(observed in events {ov['namesObservedInEvents']}, roster-only {ov['namesRosterOnly']})")
    lines.append(f"- Event roles counted: {ov['eventRoleTotals']}")
    lines.append("")
    lines.append("## Lengths")
    lines.append("")
    lines.append(f"- min/median/mean/p90/p95/max: "
                 f"{lengths['min']} / {lengths['median']} / {lengths['mean']} / "
                 f"{lengths['p90']} / {lengths['p95']} / {lengths['max']} codepoints")
    lines.append(f"- >16 chars: {lengths['over16Chars']}; >=20 chars: {lengths['over20Chars']}; "
                 f"max UTF-8 bytes: {lengths['utf8BytesMax']}")
    lines.append(f"- Histogram: {lengths['histogram']}")
    lines.append("")
    lines.append("## Duplicates / collisions")
    lines.append("")
    wd = dup["withinDemoDuplicateNames"]
    ad = dup["acrossDemoRepeatedNames"]
    cf = dup["casefoldCollisions"]
    cfc = dup["confusableFoldCollisions"]
    lines.append(f"- Within-demo duplicate roster names: {wd['groups']} groups, {wd['extraSlots']} extra slots")
    lines.append(f"- Names appearing in multiple demos: {ad['namesInMultipleDemos']} "
                 f"(max demos per name {ad['maxDemoOccurrences']})")
    lines.append(f"- Casefold collisions: {cf['groups']} groups ({cf['namesInvolved']} names), "
                 f"same-demo groups: {cf['sameDemoGroups']}")
    lines.append(f"- Confusable-fold collisions (case+leet+homoglyph+punct-stripped): "
                 f"{cfc['groups']} groups ({cfc['namesInvolved']} names)")
    lines.append(f"- Aliases: {dup['aliases']['rosterAliasEntries']} alias entries, "
                 f"{dup['aliases']['alternateAliasesDifferentFromCanonical']} alternate, "
                 f"{dup['aliases']['playersWithMoreThanOneAlias']} players with >1 alias")
    lines.append("")
    lines.append("## Characters / scripts")
    lines.append("")
    ws = chars["whitespaceAndSymbols"]
    lines.append(f"- ASCII-only: {ws['namesAsciiOnly']}; non-ASCII: {ws['namesWithNonAscii']} "
                 f"({imp['nonLatinScripts']['nonAsciiShare']}); non-ASCII-only: {ws['namesNonAsciiOnly']}")
    lines.append(f"- Latin-only script profile: {chars['latinOnly']}; mixed-script: {chars['mixedScriptAny']} "
                 f"(Latin+non-Latin: {chars['mixedLatinNonLatin']})")
    lines.append(f"- Cyrillic-containing: {chars['cyrillicPresent']} (Cyrillic-only {chars['cyrillicOnly']}); "
                 f"Greek: {chars['greekPresent']}; CJK: {chars['cjkPresent']}; Kana: {chars['kanaPresent']}; "
                 f"Hangul: {chars['hangulPresent']}; Latin-ext: {chars['latinExtPresent']}")
    lines.append(f"- Spaces: {ws['namesWithSpace']}; irregular whitespace: {ws['leadingOrTrailingOrRepeatedSpace']}; "
                 f"clan-tag/separator: {ws['namesWithClanTagOrSeparator']}")
    lines.append(f"- Digits: {ws['namesWithDigits']}; punctuation: {ws['namesWithPunctuation']}; "
                 f"symbols: {ws['namesWithSymbols']}; emoji-like: {ws['namesWithEmoji']}")
    lines.append(f"- Script profiles: {chars['scriptProfiles']}")
    lines.append("")
    lines.append("## L33t / confusables")
    lines.append("")
    lines.append(f"- Leet digits present: {l33t['namesWithLeetDigits']}; leet-like: {l33t['namesLeetLike']}; "
                 f"digit/alpha adjacent: {l33t['namesWithDigitAlphaAdjacent']}")
    lines.append(f"- Homoglyph characters: {l33t['namesWithHomoglyphChars']}; "
                 f"case styles: {l33t['caseStyles']}")
    lines.append(f"- Collision groups: casefold {l33t['casefoldCollisionGroups']}, "
                 f"confusable fold {l33t['confusableCollisionGroups']}")
    lines.append("")
    lines.append("## Difficult pattern-only examples")
    lines.append("")
    lines.append("Pattern tokens: `U`=ASCII upper, `l`=ASCII lower, `d`=digit, `L`=Latin-ext, "
                 "`C`=Cyrillic, `G`=Greek, `J`=CJK, `K`=Kana, `H`=Hangul, `_`=space, "
                 "`P`=punct, `S`=symbol, `E`=emoji-like. No raw names are printed.")
    lines.append("")
    lines.append("| id | pattern | len | script profile | reasons |")
    lines.append("|---|---|---:|---|---|")
    for ex in summary["difficultExamples"]:
        lines.append(f"| {ex['id']} | `{ex['pattern']}` | {ex['length']} | "
                     f"{'+'.join(ex['scriptProfile']) or '-'} | {', '.join(ex['reasons'])} |")
    lines.append("")
    lines.append("## Implications for Stage 2")
    lines.append("")
    for key in ("ppOcrV6Small", "nonLatinScripts", "syntheticFixtures", "nameClustering"):
        block = imp[key]
        lines.append(f"### {key}")
        lines.append("")
        if "summary" in block:
            lines.append(block["summary"])
            lines.append("")
        for rec in block.get("recommendation", []):
            lines.append(f"- {rec}")
        lines.append("")
    lines.append("## Notes / limitations")
    lines.append("")
    for note in summary["notes"]:
        lines.append(f"- {note}")
    lines.append("")
    return "\n".join(lines)


def run_self_test() -> int:
    checks = []

    def check(cond: bool, label: str):
        checks.append((bool(cond), label))

    with tempfile.TemporaryDirectory(prefix="ggsc-name-dataset-") as tmp:
        root = Path(tmp) / "ground-truth"
        fixtures = [
            (
                "synthetic_demo_a",
                [
                    {"steamid": "1001", "name": "Kestrel7", "aliases": ["Kestrel7", "KestrelAlt"], "team": "T"},
                    {"steamid": "1002", "name": "Kestrel7", "aliases": ["Kestrel7"], "team": "CT"},
                    {"steamid": "1003", "name": "Zz Cyrillic\u0422\u0435\u0441\u0442", "aliases": ["Zz Cyrillic\u0422\u0435\u0441\u0442"], "team": "T"},
                ],
                {
                    "kills": [
                        {"tick": 10, "round": 1, "attacker": {"steamid": "1001", "name": "Kestrel7"},
                         "victim": {"steamid": "1003", "name": "Zz Cyrillic\u0422\u0435\u0441\u0442"}, "assister": {}},
                        {"tick": 20, "round": 2, "attacker": {"steamid": "1003", "name": "Zz Cyrillic\u0422\u0435\u0441\u0442"},
                         "victim": {"steamid": "1002", "name": "Kestrel7"}, "assister": {}},
                    ],
                    "snapshots": [
                        {"tick": 11, "round": 1, "steamid": "1001", "name": "Kestrel7"},
                    ],
                    "playerTeam": [
                        {"tick": 1, "round": 1, "steamid": "1002", "name": "KestrelAlt"},
                    ],
                },
            ),
            (
                "synthetic_demo_b",
                [
                    {"steamid": "1004", "name": "[CLN] Space Cadet", "aliases": ["[CLN] Space Cadet"], "team": "T"},
                    {"steamid": "1005", "name": "l33tN4me", "aliases": ["l33tN4me"], "team": "CT"},
                    {"steamid": "1006", "name": "Kestrel7", "aliases": ["Kestrel7"], "team": "CT"},
                ],
                {
                    "kills": [
                        {"tick": 5, "round": 1, "attacker": {"steamid": "1004", "name": "[CLN] Space Cadet"},
                         "victim": {"steamid": "1005", "name": "l33tN4me"}, "assister": {}},
                    ],
                    "snapshots": [
                        {"tick": 6, "round": 1, "steamid": "1006", "name": "Kestrel7"},
                    ],
                },
            ),
        ]
        for idx, (demo_key, roster, events) in enumerate(fixtures):
            d = root / demo_key
            d.mkdir(parents=True)
            meta = {
                "schema": "vision-demo-groundtruth-meta-v1",
                "demoKey": demo_key,
                "map": "de_test",
                "roster": roster,
                "links": {
                    "syntheticSessions": [{"fixture": f"sessions/synthetic-{demo_key}", "map": "de_test"}],
                    "captures": ([{"sessionId": "capture-test-a"}] if idx == 0 else []),
                },
            }
            (d / "meta.json").write_text(json.dumps(meta), encoding="utf-8")
            (d / "rounds.json").write_text(json.dumps({"rounds": []}), encoding="utf-8")
            if events.get("kills"):
                (d / "kills.jsonl").write_text("\n".join(json.dumps(e) for e in events["kills"]), encoding="utf-8")
            if events.get("snapshots"):
                (d / "snapshots.jsonl").write_text("\n".join(json.dumps(e) for e in events["snapshots"]), encoding="utf-8")
            if events.get("playerTeam"):
                (d / "player-team.jsonl").write_text("\n".join(json.dumps(e) for e in events["playerTeam"]), encoding="utf-8")

        records, summary = build_dataset(root)
        report = render_report(summary)
        by_name = {r["name"]: r for r in records}

        check(len(records) == 5, "synthetic dataset extracts unique names/aliases")
        check("KestrelAlt" in by_name and by_name["KestrelAlt"]["demoCount"] == 1,
              "alternate roster alias extracted")
        check(by_name["Kestrel7"]["demoCount"] == 2, "shared name across demos aggregated")
        check(by_name["Kestrel7"]["roundCount"] == 3, "per-demo rounds aggregated for shared name")
        check(summary["overview"]["demoCount"] == 2, "demo count")
        check(summary["overview"]["linkedSessions"]["unique"] == 3, "linked session ids counted")
        check(summary["duplicates"]["withinDemoDuplicateNames"]["groups"] == 1,
              "within-demo duplicate name detected")
        check(summary["overview"]["uniqueNamesOrAliases"] == 5, "unique alias/name strings")
        check(summary["charactersAndScripts"]["cyrillicPresent"] == 1, "Cyrillic detected")
        check(summary["charactersAndScripts"]["mixedScriptAny"] == 1, "mixed-script Cyrillic+Latin detected")
        check(summary["charactersAndScripts"]["whitespaceAndSymbols"]["namesWithClanTagOrSeparator"] == 1,
              "clan tag/separator detected")
        check(summary["l33tAndConfusables"]["namesWithDigits"] == 2, "digit names counted")
        check(any("leet_like" in rec["analysis"]["flags"] for rec in records),
              "l33t-like detection exercised")
        dumped = json.dumps(summary, ensure_ascii=False) + report
        for raw in by_name:
            check(raw not in dumped, f"raw name redacted from summary/report ({len(raw)} chars)")
        check(all("demos" in r and r["demos"] and "rounds" in r["demos"][0] for r in records), "per-demo presence present")
        sample = by_name["Kestrel7"]["demos"][0]
        check("roundsBySource" in sample and "sessions" in sample, "per-source rounds/sessions present")

    failed = [label for ok, label in checks if not ok]
    print(f"name_dataset self-test: {len(checks) - len(failed)}/{len(checks)} passed")
    for label in failed:
        print(f"  FAIL: {label}")
    return 1 if failed else 0


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    ap = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    ap.add_argument("--ground-truth-dir", type=Path, default=DEFAULT_GROUND_TRUTH_DIR,
                    help="Stage 0 Track C ground-truth dir (default: eval/vision/ground-truth)")
    ap.add_argument("--out-dir", type=Path, default=DEFAULT_OUT_DIR,
                    help="Output dir under gitignored eval/ (default: eval/vision/names)")
    ap.add_argument("--self-test", action="store_true", help="Run deterministic synthetic self-test")
    return ap.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    if args.self_test:
        return run_self_test()
    if not args.ground_truth_dir.exists():
        print(f"error: ground-truth dir not found: {args.ground_truth_dir}", file=sys.stderr)
        return 2
    args.out_dir.mkdir(parents=True, exist_ok=True)
    records, summary = build_dataset(args.ground_truth_dir)
    report = render_report(summary)

    names_path = args.out_dir / "names.jsonl"
    with names_path.open("w", encoding="utf-8") as fh:
        for rec in records:
            fh.write(json.dumps(rec, ensure_ascii=False) + "\n")
    (args.out_dir / "summary.json").write_text(
        json.dumps(summary, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    (args.out_dir / "report.md").write_text(report, encoding="utf-8")

    print(f"wrote {len(records)} name records -> {names_path}")
    print(f"wrote {args.out_dir / 'summary.json'}")
    print(f"wrote {args.out_dir / 'report.md'}")
    print(
        "unique names/aliases={uniqueNamesOrAliases} demos={demoCount} "
        "within-demo-dup-groups={dup} across-demo-repeat={repeat}".format(
            uniqueNamesOrAliases=summary["overview"]["uniqueNamesOrAliases"],
            demoCount=summary["overview"]["demoCount"],
            dup=summary["duplicates"]["withinDemoDuplicateNames"]["groups"],
            repeat=summary["duplicates"]["acrossDemoRepeatedNames"]["namesInMultipleDemos"],
        )
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
