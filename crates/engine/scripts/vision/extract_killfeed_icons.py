#!/usr/bin/env python3
"""Local-only CS2 killfeed icon extractor (offline, Pillow + stdlib only).

Reads the locally installed CS2 `pak01_dir.vpk` directory index and the
matching `pak01_NNN.vpk` archive chunks, extracts compiled panorama SVG icon
resources (`.vsvg_c`) referenced by the death notice / equipment HUD, rasterizes
them with a small deterministic SVG path rasterizer, and writes normalized
grayscale + alpha templates, RGBA previews, scale variants, and a manifest to
a gitignored local cache directory (default `eval/vision/icons/<gamebuild>/`).

Important:
  * Valve-derived assets/pixels are LOCAL-ONLY and must never be committed.
    Only this script, the taxonomy, and synthetic tests are committable.
  * Read-only: the game install is never modified. No network access.
  * No VRF/dotnet/Source2Viewer dependency: `.vsvg_c` DATA blocks carry raw SVG
    XML after a 6-byte header (`<random u32><u16 zero>`), so extraction is a VPK
    directory parse + resource block parse + SVG rasterize.
  * The output layout mirrors the intended Rust runtime cache:
      <cache>/manifest.json
      <cache>/rgba/<rawIconId>.png      (RGBA white/gray shape + alpha)
      <cache>/gray/<rawIconId>.png      (8-bit luminance on black)
      <cache>/alpha/<rawIconId>.png     (8-bit alpha mask)
      <cache>/scales/<rawIconId>_h16.png ... (RGBA scale variants)
    The `manifest.json` top-level/entry core fields are a superset of the
    `gegenschlag-vision icon-check` `IconTemplateManifest` schema (unknown
    extra fields are ignored by serde); `weapon` carries the raw template id.

Examples:
    python3 crates/engine/scripts/vision/extract_killfeed_icons.py --self-test
    python3 crates/engine/scripts/vision/extract_killfeed_icons.py \
        --game-dir "$HOME/.steam/debian-installation/steamapps/common/Counter-Strike Global Offensive/game" \
        --output eval/vision/icons/cs2-2000955
"""
from __future__ import annotations

import argparse
import hashlib
import json
import math
import re
import struct
import sys
import time
import xml.etree.ElementTree as ET
from pathlib import Path

from PIL import Image

EXTRACTOR_ID = "extract-killfeed-icons-v1"
NORMALIZER_ID = "svg-raster-tightcrop-gray-alpha-v1"
TAXONOMY_VERSION = "killfeed-icon-taxonomy-v1"

DEFAULT_GAME_DIR = Path(
    "/home/k0valik/snap/steam/common/.local/share/Steam/steamapps/common/Counter-Strike Global Offensive/game"
)
DEFAULT_OUTPUT = Path(__file__).resolve().parents[4] / "eval" / "vision" / "icons" / "cs2-local"

EQUIPMENT_PREFIX = "panorama/images/icons/equipment/"
DEATHNOTICE_PREFIX = "panorama/images/hud/deathnotice/"
EXTRA_ASSET_PATHS = {
    "ui_plus": "panorama/images/icons/ui/plus.vsvg_c",
    "ui_plus2": "panorama/images/icons/ui/plus2.vsvg_c",
    "hud_honor": "panorama/images/icons/honor.vsvg_c",
}

CANONICAL_HEIGHT = 64
SCALE_VARIANTS = (16, 20, 24, 32, 48)
SUPERSAMPLE = 4

# --- semantic taxonomy -------------------------------------------------------

SHOTGUNS = {"xm1014", "sawedoff", "mag7", "nova"}
SMGS = {"mp9", "mac10", "mp5sd", "ump45", "p90", "bizon", "mp7"}
PISTOLS = {
    "glock",
    "usp_silencer",
    "usp_silencer_off",
    "hkp2000",
    "p2000",
    "fiveseven",
    "tec9",
    "cz75a",
    "deagle",
    "revolver",
    "p250",
    "elite",
    "taser",
}
RIFLES = {
    "ak47",
    "m4a1",
    "m4a1_silencer",
    "m4a1_silencer_off",
    "famas",
    "galilar",
    "aug",
    "sg556",
}
SNIPERS = {"awp", "ssg08", "scar20", "g3sg1"}
HEAVIES = {"m249", "negev"}
GRENADES = {
    "hegrenade",
    "flashbang",
    "smokegrenade",
    "incgrenade",
    "molotov",
    "decoy",
    "firebomb",
    "inferno",
}
UTILITY = {
    "c4",
    "planted_c4",
    "defuser",
    "armor",
    "helmet",
    "kevlar",
    "heavy_armor",
    "assaultsuit",
    "assaultsuit_helmet_only",
    "armor_helmet",
    "healthshot",
    "ammobox",
    "ammobox_threepack",
    "grenadepack",
    "grenadepack2",
    "customplayer",
    "pet",
    "flare0",
    "spray0",
    "clothing_hands",
    "disconnect",
    "dronegun",
    "stomp_damage",
    "movelinear",
    "knifegg",
    "melee",
}
ENVIRONMENT = {"world", "worldent", "trigger_hurt", "prop_exploding_barrel"}

DEATHNOTICE_TAXONOMY = {
    "icon_headshot": {
        "iconClass": "modifier",
        "modifierFlags": ["headshot"],
        "meaning": "headshot kill modifier icon",
    },
    "penetrate": {
        "iconClass": "modifier",
        "modifierFlags": ["penetrated", "wallbang"],
        "meaning": "bullets penetrated an object/wall kill modifier icon",
    },
    "smoke_kill": {
        "iconClass": "modifier",
        "modifierFlags": ["through_smoke"],
        "meaning": "kill through smoke modifier icon",
    },
    "blind_kill": {
        "iconClass": "modifier",
        "modifierFlags": ["attacker_blind", "flashed"],
        "meaning": "killer was blinded/flashed modifier icon",
    },
    "noscope": {
        "iconClass": "modifier",
        "modifierFlags": ["no_scope"],
        "meaning": "no-scope sniper kill modifier icon",
    },
    "inairkill": {
        "iconClass": "modifier",
        "modifierFlags": ["in_air", "airborne"],
        "meaning": "killer was airborne modifier icon",
    },
    "icon_suicide": {
        "iconClass": "death_indicator",
        "modifierFlags": ["suicide"],
        "meaning": "suicide / no-killer death notice indicator",
    },
    "domination": {
        "iconClass": "honor",
        "modifierFlags": ["domination"],
        "meaning": "domination honor callout icon",
    },
    "revenge": {
        "iconClass": "honor",
        "modifierFlags": ["revenge"],
        "meaning": "revenge honor callout icon",
    },
    "smokegrenade_impact": {
        "iconClass": "death_indicator",
        "modifierFlags": ["smoke_grenade_impact"],
        "meaning": "smoke grenade impact death indicator",
    },
    "flashbang_assist": {
        "iconClass": "assist_marker",
        "modifierFlags": ["flash_assist"],
        "meaning": "flashbang assist marker icon (assister evidence, never killer)",
    },
}
EQUIPMENT_TAXONOMY = {
    "flashbang_assist": {
        "iconClass": "assist_marker",
        "modifierFlags": ["flash_assist"],
        "meaning": "flashbang assist marker icon (assister evidence, never killer)",
    }
}


def classify_icon(raw_id: str, source_path: str) -> dict:
    if raw_id in DEATHNOTICE_TAXONOMY:
        base = dict(DEATHNOTICE_TAXONOMY[raw_id])
        return _finish_taxonomy(raw_id, source_path, base)
    if raw_id in EQUIPMENT_TAXONOMY:
        base = dict(EQUIPMENT_TAXONOMY[raw_id])
        base.setdefault("iconClass", "utility")
        return _finish_taxonomy(raw_id, source_path, base)
    if raw_id in ("ui_plus", "ui_plus2"):
        return _finish_taxonomy(
            raw_id,
            source_path,
            {
                "iconClass": "ui_symbol",
                "semanticGroup": "ui_symbol",
                "meaning": "generic UI plus SVG reference; NOT the killfeed row '+' text separator",
                "isWeapon": False,
                "matchInKillfeed": False,
            },
        )
    if raw_id == "hud_honor":
        return _finish_taxonomy(
            raw_id,
            source_path,
            {
                "iconClass": "ui_symbol",
                "semanticGroup": "ui_symbol",
                "meaning": "generic honor SVG reference; not referenced by huddeathnotice death notice layout",
                "isWeapon": False,
                "matchInKillfeed": False,
            },
        )
    if raw_id in ENVIRONMENT:
        base = {
            "iconClass": "environment",
            "semanticGroup": "environment",
            "meaning": "environmental/world death source icon",
            "isWeapon": False,
            "isEnvironment": True,
        }
        return _finish_taxonomy(raw_id, source_path, base)
    if raw_id.startswith("knife") or raw_id == "bayonet":
        return _finish_taxonomy(
            raw_id,
            source_path,
            {
                "iconClass": "weapon",
                "canonicalWeaponId": "knife",
                "semanticGroup": "knife",
                "weaponFamily": "knife",
                "isKnife": True,
                "isWeapon": True,
                "meaning": "knife kill weapon icon (all knife visual variants share knife semantic class)",
            },
        )
    group = None
    if raw_id in RIFLES:
        group = "rifle"
    elif raw_id in SNIPERS:
        group = "sniper"
    elif raw_id in PISTOLS:
        group = "pistol"
    elif raw_id in SMGS:
        group = "smg"
    elif raw_id in SHOTGUNS:
        group = "shotgun"
    elif raw_id in HEAVIES:
        group = "machinegun"
    elif raw_id in GRENADES:
        group = "grenade"
    elif raw_id in UTILITY:
        group = "utility"
    if group is not None:
        meaning = f"CS2 HUD equipment icon ({group})"
        if group == "utility":
            meaning = "CS2 HUD equipment/utility icon"
        return _finish_taxonomy(
            raw_id,
            source_path,
            {
                "iconClass": "weapon" if group not in ("utility",) else "utility",
                "canonicalWeaponId": raw_id if group != "utility" else None,
                "semanticGroup": group,
                "weaponFamily": raw_id if group in ("shotgun", "rifle", "sniper") else group,
                "isKnife": False,
                "isWeapon": group not in ("utility",),
                "meaning": meaning,
            },
        )
    return _finish_taxonomy(
        raw_id,
        source_path,
        {
            "iconClass": "unknown_equipment",
            "semanticGroup": "unknown",
            "isWeapon": False,
            "meaning": "unclassified equipment icon (preserve raw token)",
        },
    )


def _finish_taxonomy(raw_id: str, source_path: str, base: dict) -> dict:
    out = {
        "rawIconId": raw_id,
        "sourceAssetPath": source_path,
        "iconClass": base.get("iconClass", "unknown"),
        "canonicalWeaponId": base.get("canonicalWeaponId"),
        "semanticGroup": base.get("semanticGroup"),
        "weaponFamily": base.get("weaponFamily"),
        "modifierFlags": list(base.get("modifierFlags", [])),
        "isKnife": bool(base.get("isKnife", False)),
        "isWeapon": bool(base.get("isWeapon", False)),
        "isModifier": base.get("iconClass") == "modifier",
        "isEnvironment": bool(base.get("isEnvironment", False)),
        "isAssistMarker": base.get("iconClass") == "assist_marker",
        "matchInKillfeed": bool(base.get("matchInKillfeed", base.get("iconClass") not in ("ui_symbol", "unknown_equipment"))),
        "meaning": base.get("meaning", ""),
        # Economy mapping is intentionally versioned/separate; no reward amounts.
        "economyClass": "knife" if base.get("isKnife") else "unassigned",
        "economyRuleVerified": bool(base.get("isKnife")),
        "economyRewardAmount": None,
        "taxonomyVersion": TAXONOMY_VERSION,
    }
    return out


# --- VPK v2 directory / chunk reader -----------------------------------------


class VpkReader:
    """Read-only VPK v2 directory index + chunk archive reader."""

    def __init__(self, game_dir: Path):
        self.game_dir = Path(game_dir)
        self.csgo_dir = self.game_dir / "csgo"
        self.dir_vpk = self.csgo_dir / "pak01_dir.vpk"
        if not self.dir_vpk.is_file():
            raise FileNotFoundError(f"missing CS2 pak01_dir.vpk: {self.dir_vpk}")
        self.entries: dict[str, dict] = {}
        self.dir_sha256 = self._sha256_file(self.dir_vpk)
        self._parse()

    @staticmethod
    def _sha256_file(path: Path) -> str:
        h = hashlib.sha256()
        with open(path, "rb") as f:
            for chunk in iter(lambda: f.read(1 << 20), b""):
                h.update(chunk)
        return h.hexdigest()

    def _parse(self) -> None:
        with open(self.dir_vpk, "rb") as f:
            header = f.read(28)
            if len(header) != 28:
                raise ValueError("truncated VPK header")
            sig, ver, tree_size, _data_size, _amds, _omds, _smds = struct.unpack("<7I", header)
            if sig != 0x55AA1234:
                raise ValueError(f"not a VPK file (sig=0x{sig:08x})")
            if ver not in (1, 2):
                raise ValueError(f"unsupported VPK version {ver}")
            if ver == 1:
                f.seek(12)
                tree_size, _data_size, _amds, _smds = struct.unpack("<4I", f.read(16))
            tree = f.read(tree_size)
        pos = 0

        def cstr() -> str:
            nonlocal pos
            if pos >= len(tree):
                return ""
            end = tree.find(b"\0", pos)
            if end < 0:
                end = len(tree)
            s = tree[pos:end].decode("utf-8", "replace")
            pos = end + 1
            return s

        while True:
            ext = cstr()
            if not ext:
                break
            while True:
                path = cstr()
                if not path:
                    break
                while True:
                    name = cstr()
                    if not name:
                        break
                    if pos + 18 > len(tree):
                        raise ValueError("truncated VPK tree entry")
                    crc, preload, arch, offset, length = struct.unpack_from("<IHHII", tree, pos)
                    pos += 16
                    term = struct.unpack_from("<H", tree, pos)[0]
                    pos += 2
                    if term != 0xFFFF:
                        raise ValueError(f"bad VPK entry terminator 0x{term:04x}")
                    preload_data = b""
                    if preload:
                        preload_data = tree[pos : pos + preload]
                        pos += preload
                    full = f"{path}/{name}.{ext}" if path else f"{name}.{ext}"
                    self.entries[full.lower()] = {
                        "path": full,
                        "crc32": crc,
                        "preload": preload_data,
                        "archive": arch,
                        "offset": offset,
                        "length": length,
                    }

    def read(self, entry_path: str) -> bytes:
        entry = self.entries.get(entry_path.lower())
        if entry is None:
            raise KeyError(f"VPK entry not found: {entry_path}")
        if entry["archive"] == 0x7FFF:
            raise ValueError(f"embedded VPK entries unsupported: {entry_path}")
        if entry["length"] <= 0:
            return entry["preload"]
        chunk_path = self.csgo_dir / f"pak01_{entry['archive']:03d}.vpk"
        if not chunk_path.is_file():
            raise FileNotFoundError(f"missing VPK chunk archive: {chunk_path}")
        with open(chunk_path, "rb") as f:
            f.seek(entry["offset"])
            data = f.read(entry["length"])
        if len(data) != entry["length"]:
            raise ValueError(f"short VPK read for {entry_path}")
        return data


# --- Source 2 resource block + compiled SVG reading --------------------------


def read_vsvg_xml(resource_bytes: bytes) -> str:
    """Return raw SVG XML from a compiled `.vsvg_c` resource buffer."""
    if len(resource_bytes) < 16:
        raise ValueError("resource too small")
    _size, header_ver, _ver, _block_offset, block_count = struct.unpack_from(
        "<IHHII", resource_bytes, 0
    )
    if header_ver != 12:
        raise ValueError(f"unexpected resource header version {header_ver}")
    block_pos = 16
    for _ in range(block_count):
        if block_pos + 12 > len(resource_bytes):
            raise ValueError("truncated resource block table")
        typ = resource_bytes[block_pos : block_pos + 4]
        rel_off, size = struct.unpack_from("<II", resource_bytes, block_pos + 4)
        off = block_pos + 4 + rel_off
        if typ == b"DATA":
            data = resource_bytes[off : off + size]
            # Known compiled SVG DATA payloads start with 4 bytes + u16 0 then
            # raw XML, or directly with `<svg`/`<?xml`.
            xml_at = data.find(b"<?xml")
            svg_at = data.find(b"<svg")
            start = xml_at if xml_at >= 0 else svg_at
            if start < 0:
                raise ValueError("DATA block contains no SVG XML")
            return data[start:].decode("utf-8", "replace")
        block_pos += 12
    raise ValueError("resource has no DATA block")


# --- deterministic minimal SVG rasterizer ------------------------------------


PATH_RE = re.compile(r"([MmLlHhVvCcSsQqTtAaZz])|([-+]?(?:\d*\.\d+|\d+\.?)(?:[eE][-+]?\d+)?)")


def _parse_path(d: str) -> list[list[tuple[float, float]]]:
    tokens: list = []
    for m in PATH_RE.finditer(d):
        if m.group(1):
            tokens.append(m.group(1))
        else:
            tokens.append(float(m.group(2)))
    i = 0
    cmd = None
    x = y = 0.0
    sx = sy = 0.0
    lcx = lcy = None
    last_cmd = None
    subpaths: list[list[tuple[float, float]]] = []
    cur: list[tuple[float, float]] = []

    def flush() -> None:
        nonlocal cur
        if cur:
            subpaths.append(cur)
            cur = []

    while i < len(tokens):
        t = tokens[i]
        if isinstance(t, str):
            cmd = t
            i += 1
        if cmd is None:
            break
        try:
            if cmd == "M" or cmd == "m":
                flush()
                x0, y0 = tokens[i], tokens[i + 1]
                i += 2
                if cmd == "m":
                    x += x0
                    y += y0
                else:
                    x, y = x0, y0
                sx, sy = x, y
                cur.append((x, y))
                last_cmd = "M"
                cmd = "l" if cmd == "m" else "L"
                lcx = lcy = None
            elif cmd == "L" or cmd == "l":
                x0, y0 = tokens[i], tokens[i + 1]
                i += 2
                if cmd == "l":
                    x += x0
                    y += y0
                else:
                    x, y = x0, y0
                cur.append((x, y))
                lcx = lcy = None
                last_cmd = "L"
            elif cmd == "H" or cmd == "h":
                x0 = tokens[i]
                i += 1
                x = x + x0 if cmd == "h" else x0
                cur.append((x, y))
                lcx = lcy = None
                last_cmd = "L"
            elif cmd == "V" or cmd == "v":
                y0 = tokens[i]
                i += 1
                y = y + y0 if cmd == "v" else y0
                cur.append((x, y))
                lcx = lcy = None
                last_cmd = "L"
            elif cmd == "C" or cmd == "c":
                p = tokens[i : i + 6]
                i += 6
                if cmd == "c":
                    x1, y1 = x + p[0], y + p[1]
                    x2, y2 = x + p[2], y + p[3]
                    x3, y3 = x + p[4], y + p[5]
                else:
                    x1, y1, x2, y2, x3, y3 = p
                for k in range(1, 17):
                    tt = k / 16.0
                    mt = 1.0 - tt
                    bx = mt**3 * x + 3 * mt * mt * tt * x1 + 3 * mt * tt * tt * x2 + tt**3 * x3
                    by = mt**3 * y + 3 * mt * mt * tt * y1 + 3 * mt * tt * tt * y2 + tt**3 * y3
                    cur.append((bx, by))
                lcx, lcy = x2, y2
                x, y = x3, y3
                last_cmd = "C"
            elif cmd == "S" or cmd == "s":
                p = tokens[i : i + 4]
                i += 4
                if cmd == "s":
                    x2, y2 = x + p[0], y + p[1]
                    x3, y3 = x + p[2], y + p[3]
                else:
                    x2, y2, x3, y3 = p
                if last_cmd in ("C", "S") and lcx is not None:
                    x1, y1 = 2 * x - lcx, 2 * y - lcy
                else:
                    x1, y1 = x, y
                for k in range(1, 17):
                    tt = k / 16.0
                    mt = 1.0 - tt
                    bx = mt**3 * x + 3 * mt * mt * tt * x1 + 3 * mt * tt * tt * x2 + tt**3 * x3
                    by = mt**3 * y + 3 * mt * mt * tt * y1 + 3 * mt * tt * tt * y2 + tt**3 * y3
                    cur.append((bx, by))
                lcx, lcy = x2, y2
                x, y = x3, y3
                last_cmd = "S"
            elif cmd == "Z" or cmd == "z":
                if cur:
                    if (x, y) != (sx, sy):
                        cur.append((sx, sy))
                    flush()
                x, y = sx, sy
                lcx = lcy = None
                last_cmd = "Z"
                cmd = None
                continue
            else:
                raise ValueError(f"unsupported SVG path command {cmd!r}")
        except (IndexError, TypeError):
            raise ValueError(f"malformed SVG path near token {i}")
    flush()
    return subpaths


def _mat_mul(a, b):
    a1, b1, c1, d1, e1, f1 = a
    a2, b2, c2, d2, e2, f2 = b
    return (
        a1 * a2 + c1 * b2,
        b1 * a2 + d1 * b2,
        a1 * c2 + c1 * d2,
        b1 * c2 + d1 * d2,
        a1 * e2 + c1 * f2 + e1,
        b1 * e2 + d1 * f2 + f1,
    )


def _parse_transform(s: str):
    if not s:
        return (1.0, 0, 0, 1.0, 0, 0)
    res = (1.0, 0, 0, 1.0, 0, 0)
    for m in re.finditer(r"(matrix|translate|scale|rotate)\s*\(([^)]*)\)", s):
        kind = m.group(1)
        vals = [float(v) for v in re.split(r"[,\s]+", m.group(2).strip()) if v]
        if kind == "matrix":
            t = tuple(vals)
        elif kind == "translate":
            t = (1.0, 0, 0, 1.0, vals[0], vals[1] if len(vals) > 1 else 0.0)
        elif kind == "scale":
            t = (vals[0], 0, 0, vals[1] if len(vals) > 1 else vals[0], 0, 0)
        else:
            a = math.radians(vals[0])
            ca, sa = math.cos(a), math.sin(a)
            t = (ca, sa, -sa, ca, 0, 0)
            if len(vals) >= 3:
                cx, cy = vals[1], vals[2]
                t = _mat_mul((1.0, 0, 0, 1.0, cx, cy), _mat_mul(t, (1.0, 0, 0, 1.0, -cx, -cy)))
        res = _mat_mul(res, t)
    return res


def _apply_tf(tf, p):
    a, b, c, d, e, f = tf
    x, y = p
    return (a * x + c * y + e, b * x + d * y + f)


def _fill_mask(polys, width: int, height: int, rule: str) -> bytearray:
    mask = bytearray(width * height)
    edges = []
    for poly in polys:
        n = len(poly)
        if n < 2:
            continue
        for i in range(n):
            x0, y0 = poly[i]
            x1, y1 = poly[(i + 1) % n]
            if y0 == y1:
                continue
            if y0 < y1:
                edges.append((y0, y1, x0, (x1 - x0) / (y1 - y0), 1))
            else:
                edges.append((y1, y0, x1, (x0 - x1) / (y0 - y1), -1))
    if not edges:
        return mask
    ymin = max(0, int(math.floor(min(e[0] for e in edges))))
    ymax = min(height - 1, int(math.ceil(max(e[1] for e in edges))))
    for y in range(ymin, ymax + 1):
        yc = y + 0.5
        xs = [
            (x0 + (yc - y0) * slope, dirn)
            for y0, y1, x0, slope, dirn in edges
            if y0 <= yc < y1
        ]
        if not xs:
            continue
        xs.sort()
        row = y * width
        if rule == "evenodd":
            for k in range(0, len(xs) - 1, 2):
                xa, xb = xs[k][0], xs[k + 1][0]
                ia = max(0, int(math.ceil(xa - 0.5)))
                ib = min(width - 1, int(math.floor(xb - 0.5)))
                if ib >= ia:
                    mask[row + ia : row + ib + 1] = b"\x01" * (ib - ia + 1)
        else:
            wind = 0
            start = None
            for x, dirn in xs:
                prev = wind
                wind += dirn
                if prev == 0 and wind != 0:
                    start = x
                elif prev != 0 and wind == 0 and start is not None:
                    ia = max(0, int(math.ceil(start - 0.5)))
                    ib = min(width - 1, int(math.floor(x - 0.5)))
                    if ib >= ia:
                        mask[row + ia : row + ib + 1] = b"\x01" * (ib - ia + 1)
                    start = None
    return mask


def _parse_fill_luma(fill: str | None) -> float:
    if not fill or fill == "none":
        return 255.0
    fill = fill.strip()
    if fill.startswith("#"):
        h = fill[1:]
        if len(h) == 3:
            h = "".join(c * 2 for c in h)
        if len(h) >= 6:
            try:
                r, g, b = int(h[0:2], 16), int(h[2:4], 16), int(h[4:6], 16)
                return (r * 299 + g * 587 + b * 114) / 1000.0
            except ValueError:
                return 255.0
    if fill.startswith("url("):
        return 255.0
    if fill == "white":
        return 255.0
    return 255.0


def rasterize_svg(xml_text: str, target_height: int, supersample: int = SUPERSAMPLE) -> Image.Image:
    """Rasterize an SVG text to a tightly-cropped RGBA image (height = target)."""
    idx = xml_text.find("<svg")
    if idx < 0:
        raise ValueError("no <svg> element")
    root = ET.fromstring(xml_text[idx:])
    vb = root.attrib.get("viewBox")
    if vb:
        nums = [float(v) for v in re.split(r"[,\s]+", vb.strip()) if v]
        vx, vy, vw, vh = nums
    else:
        vx = vy = 0.0
        vw = float(re.sub(r"px", "", root.attrib.get("width", "32")))
        vh = float(re.sub(r"px", "", root.attrib.get("height", "32")))
    if vw <= 0 or vh <= 0:
        raise ValueError("invalid SVG viewBox")
    out_h = target_height
    out_w = max(1, int(round(vw * out_h / vh)))
    W, H = out_w * supersample, out_h * supersample

    def to_px(p):
        x, y = p
        return ((x - vx) * W / vw, (y - vy) * H / vh)

    # Accumulate source-over composites per shape in output-resolution float
    # buffers: RGB is fill luminance (white/gray), A is coverage.
    acc_rgb = [0.0] * (out_w * out_h)
    acc_a = [0.0] * (out_w * out_h)
    skipped: list[str] = []

    def composite_mask(mask: bytearray, luma: float, opacity: float) -> None:
        im = Image.new("L", (W, H), 0)
        im.putdata([255 if v else 0 for v in mask])
        cover = im.resize((out_w, out_h), Image.LANCZOS)
        cov = list(cover.get_flattened_data() if hasattr(cover, "get_flattened_data") else cover.getdata())
        for i, c in enumerate(cov):
            if c == 0:
                continue
            sa = (c / 255.0) * max(0.0, min(1.0, opacity))
            if sa <= 0.0:
                continue
            srgb = luma
            da = acc_a[i]
            out_a = sa + da * (1.0 - sa)
            if out_a > 0:
                acc_rgb[i] = (srgb * sa + acc_rgb[i] * da * (1.0 - sa)) / out_a
                acc_a[i] = out_a

    def walk(el, tf, opacity: float) -> None:
        tag = el.tag.split("}")[-1]
        mytf = _mat_mul(tf, _parse_transform(el.attrib.get("transform", "")))
        op = opacity * float(el.attrib.get("opacity", "1"))
        if tag in ("svg", "g"):
            for ch in el:
                walk(ch, mytf, op)
            return
        fill = el.attrib.get("fill", "#000000")
        if fill == "none":
            if el.attrib.get("stroke") not in (None, "none"):
                skipped.append("stroke_only_path")
            return
        luma = _parse_fill_luma(fill)
        if tag == "path":
            polys = []
            for sub in _parse_path(el.attrib.get("d", "")):
                polys.append([to_px(_apply_tf(mytf, p)) for p in sub])
            rule = el.attrib.get("fill-rule", "nonzero")
            mask = _fill_mask(polys, W, H, rule)
        elif tag == "polygon":
            pts = [float(v) for v in re.split(r"[,\s]+", el.attrib.get("points", "").strip()) if v]
            poly = [to_px(_apply_tf(mytf, (pts[i], pts[i + 1]))) for i in range(0, len(pts), 2)]
            mask = _fill_mask([poly], W, H, "nonzero")
        elif tag == "rect":
            x = float(el.attrib.get("x", "0"))
            y = float(el.attrib.get("y", "0"))
            w = float(el.attrib.get("width", "0"))
            h = float(el.attrib.get("height", "0"))
            corners = [(x, y), (x + w, y), (x + w, y + h), (x, y + h)]
            poly = [to_px(_apply_tf(mytf, p)) for p in corners]
            mask = _fill_mask([poly], W, H, "nonzero")
        else:
            return
        composite_mask(mask, luma, op)

    walk(root, (1.0, 0, 0, 1.0, 0, 0), 1.0)
    pixels = []
    for i in range(out_w * out_h):
        a = max(0.0, min(1.0, acc_a[i]))
        rgb = 255.0 if acc_rgb[i] <= 0.0 else acc_rgb[i]
        pixels.append((int(round(rgb)), int(round(rgb)), int(round(rgb)), int(round(a * 255))))
    rgba = Image.new("RGBA", (out_w, out_h))
    rgba.putdata(pixels)
    # Tight crop non-transparent pixels.
    bbox = rgba.getchannel("A").getbbox()
    if bbox is None:
        raise ValueError("SVG rendered fully transparent")
    cropped = rgba.crop(bbox)
    return cropped


def save_template_variants(icon_id: str, rgba: Image.Image, out_dir: Path) -> dict:
    rgba_dir = out_dir / "rgba"
    gray_dir = out_dir / "gray"
    alpha_dir = out_dir / "alpha"
    scales_dir = out_dir / "scales"
    for d in (rgba_dir, gray_dir, alpha_dir, scales_dir):
        d.mkdir(parents=True, exist_ok=True)
    rgba_path = rgba_dir / f"{icon_id}.png"
    rgba.save(rgba_path, format="PNG", optimize=True)
    # Grayscale luminance on black + separate alpha.
    r, g, b, a = rgba.split()
    lum = Image.merge("RGB", (r, g, b)).convert("L")
    # Grayscale template = shape luminance premultiplied by alpha on black
    # (transparent background is 0; alpha mask saved separately).
    lum_px = list(lum.get_flattened_data() if hasattr(lum, "get_flattened_data") else lum.getdata())
    a_px = list(a.get_flattened_data() if hasattr(a, "get_flattened_data") else a.getdata())
    gray_on_black = Image.new("L", rgba.size)
    gray_on_black.putdata([int(round(lum_px[i] * a_px[i] / 255.0)) for i in range(len(lum_px))])
    gray_on_black.save(gray_dir / f"{icon_id}.png", format="PNG", optimize=True)
    a.save(alpha_dir / f"{icon_id}.png", format="PNG", optimize=True)
    variants = []
    for h in SCALE_VARIANTS:
        w = max(1, int(round(rgba.width * h / rgba.height)))
        scaled = rgba.resize((w, h), Image.LANCZOS)
        rel = f"scales/{icon_id}_h{h}.png"
        scaled.save(out_dir / rel, format="PNG", optimize=True)
        variants.append(
            {
                "height": h,
                "width": w,
                "file": rel,
                "sha256": _sha256_bytes((out_dir / rel).read_bytes()),
            }
        )
    return {
        "rgbaFile": f"rgba/{icon_id}.png",
        "rgbaSha256": _sha256_bytes(rgba_path.read_bytes()),
        "grayFile": f"gray/{icon_id}.png",
        "graySha256": _sha256_bytes((gray_dir / f"{icon_id}.png").read_bytes()),
        "alphaFile": f"alpha/{icon_id}.png",
        "alphaSha256": _sha256_bytes((alpha_dir / f"{icon_id}.png").read_bytes()),
        "scaleVariants": variants,
    }


def _sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def discover_icon_assets(vpk: VpkReader) -> list[tuple[str, str]]:
    assets: list[tuple[str, str]] = []
    for path in sorted(vpk.entries):
        orig = vpk.entries[path]["path"]
        if not orig.endswith(".vsvg_c"):
            continue
        low = orig.lower()
        if low.startswith(EQUIPMENT_PREFIX) or low.startswith(DEATHNOTICE_PREFIX):
            stem = Path(orig).name[: -len(".vsvg_c")]
            assets.append((stem, orig))
    for icon_id, path in EXTRA_ASSET_PATHS.items():
        if path.lower() in vpk.entries:
            assets.append((icon_id, vpk.entries[path.lower()]["path"]))
    return assets


def read_game_build(game_dir: Path) -> dict:
    info = {}
    for rel in ("csgo/steam.inf",):
        p = game_dir / rel
        if p.is_file():
            try:
                for line in p.read_text(errors="replace").splitlines():
                    if "=" in line:
                        k, v = line.split("=", 1)
                        info[k.strip()] = v.strip()
            except OSError:
                pass
    return {
        "clientVersion": info.get("ClientVersion"),
        "patchVersion": info.get("PatchVersion"),
        "sourceRevision": info.get("SourceRevision"),
        "versionDate": info.get("VersionDate"),
        "steamInfPresent": bool(info),
    }


def extract_all(game_dir: Path, output: Path, max_icons: int | None = None) -> dict:
    vpk = VpkReader(game_dir)
    build = read_game_build(game_dir)
    assets = discover_icon_assets(vpk)
    if max_icons:
        assets = assets[:max_icons]
    output.mkdir(parents=True, exist_ok=True)
    templates = []
    taxonomy = {}
    class_counts: dict[str, int] = {}
    failures = []
    empty_assets = []
    for icon_id, source_path in assets:
        try:
            raw = vpk.read(source_path)
            xml = read_vsvg_xml(raw)
            if "<path" not in xml and "<rect" not in xml and "<polygon" not in xml:
                empty_assets.append({"rawIconId": icon_id, "sourceAssetPath": source_path, "reason": "empty_svg_placeholder"})
                continue
            rgba = rasterize_svg(xml, CANONICAL_HEIGHT)
            content_height_ratio = rgba.height / float(CANONICAL_HEIGHT)
            if rgba.height != CANONICAL_HEIGHT:
                norm_w = max(1, int(round(rgba.width * CANONICAL_HEIGHT / rgba.height)))
                rgba = rgba.resize((norm_w, CANONICAL_HEIGHT), Image.LANCZOS)
            files = save_template_variants(icon_id, rgba, output)
            tax = classify_icon(icon_id, source_path)
            entry = {
                "weapon": icon_id,  # Rust manifest field compatibility (raw template id)
                "rawIconId": icon_id,
                "file": files["grayFile"],
                "sha256": files["graySha256"],
                "width": rgba.width,
                "height": rgba.height,
                "source": f"{source_path} (vsvg_c DATA SVG; {NORMALIZER_ID})",
                "iconClass": tax["iconClass"],
                "canonicalWeaponId": tax["canonicalWeaponId"],
                "semanticGroup": tax["semanticGroup"],
                "weaponFamily": tax["weaponFamily"],
                "modifierFlags": tax["modifierFlags"],
                "isKnife": tax["isKnife"],
                "isWeapon": tax["isWeapon"],
                "isModifier": tax["isModifier"],
                "isEnvironment": tax["isEnvironment"],
                "isAssistMarker": tax["isAssistMarker"],
                "matchInKillfeed": tax["matchInKillfeed"],
                "meaning": tax["meaning"],
                "economyClass": tax["economyClass"],
                "economyRuleVerified": tax["economyRuleVerified"],
                "economyRewardAmount": tax["economyRewardAmount"],
                "taxonomyVersion": TAXONOMY_VERSION,
                "contentHeightRatio": round(content_height_ratio, 6),
                "sourceVpkPath": str(vpk.dir_vpk),
                "sourceAssetPath": source_path,
                "extractionMethod": f"vpk-dir+resource-DATA-svg-xml+{NORMALIZER_ID}",
                "rgbaFile": files["rgbaFile"],
                "rgbaSha256": files["rgbaSha256"],
                "alphaFile": files["alphaFile"],
                "alphaSha256": files["alphaSha256"],
                "scaleVariants": files["scaleVariants"],
            }
            templates.append(entry)
            tax_entry = dict(tax)
            tax_entry["sha256Gray"] = files["graySha256"]
            tax_entry["sha256Rgba"] = files["rgbaSha256"]
            tax_entry["width"] = rgba.width
            tax_entry["height"] = rgba.height
            taxonomy[icon_id] = tax_entry
            class_counts[tax["iconClass"]] = class_counts.get(tax["iconClass"], 0) + 1
        except Exception as exc:  # noqa: BLE001 - report per-asset failure, continue
            failures.append({"rawIconId": icon_id, "sourceAssetPath": source_path, "error": str(exc)})
    manifest = {
        "format": 1,
        "game": f"cs2-local-build-{build.get('clientVersion') or 'unknown'}",
        "extractor": f"{EXTRACTOR_ID}+{NORMALIZER_ID}",
        "sourceVpkHash": vpk.dir_sha256,
        "sourceVpkPath": str(vpk.dir_vpk),
        "sourceVpkChunkCount": len(list(vpk.csgo_dir.glob("pak01_[0-9][0-9][0-9].vpk"))),
        "gameBuild": build,
        "extractedAtMs": int(time.time() * 1000),
        "licenseNote": (
            "Valve-derived CS2 HUD icon assets extracted from a locally installed CS2 VPK. "
            "LOCAL-ONLY / GITIGNORED: do not commit, redistribute, or bundle these derived "
            "assets without an explicit licensing policy decision. Regenerate locally from the "
            "installed game; only extractor code/taxonomy/synthetic fixtures are committed."
        ),
        "normalizer": NORMALIZER_ID,
        "canonicalHeight": CANONICAL_HEIGHT,
        "scaleVariantHeights": list(SCALE_VARIANTS),
        "taxonomyVersion": TAXONOMY_VERSION,
        "taxonomy": taxonomy,
        "classCounts": class_counts,
        "knifeGrouping": {
            "canonicalWeaponId": "knife",
            "rawIds": sorted(t["rawIconId"] for t in templates if t.get("isKnife")),
            "note": "All knife visual variants map to canonical 'knife' class; raw variant preserved, variant ambiguity is not a weapon conflict.",
        },
        "shotgunDistinction": {
            "rawIds": sorted(t["rawIconId"] for t in templates if t.get("semanticGroup") == "shotgun"),
            "note": "Shotguns are kept as distinct raw weapon ids (no blind collapse); economy grouping lives outside the matcher/taxonomy-v1.",
        },
        "templates": templates,
        "failures": failures,
        "skippedEmptyAssets": empty_assets,
        "notes": [
            "Manifest is a superset of `gegenschlag-vision icon-check` schema; `weapon` carries rawIconId.",
            "No dedicated '+' assist SVG is referenced by huddeathnotice.vxml; the row '+' separator is a font glyph, handled as a separate assist_marker role token by killfeed_segment.py.",
            "flashbang_assist.vsvg_c exists in equipment/deathnotice refs and is classified as assist_marker, never a weapon/killer.",
            "Compiled .vsvg_c DATA blocks contain raw SVG XML after a 6-byte header; no VRF/Source2Viewer/dotnet is required for this asset class.",
        ],
    }
    manifest_path = output / "manifest.json"
    manifest_path.write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n")
    return manifest


# --- self-test (synthetic SVG only, no game/Valve data) ----------------------


def self_test() -> int:
    checks = 0
    svg = (
        '<svg xmlns="http://www.w3.org/2000/svg" width="32" height="20" viewBox="0 0 32 20">'
        '<rect x="2" y="2" width="28" height="16" fill="#FFFFFF"/>'
        '<path fill="#FFFFFF" fill-rule="evenodd" d="M8 6 H24 V14 H8 Z M12 9 H20 V11 H12 Z"/>'
        "</svg>"
    )
    im = rasterize_svg(svg, 40)
    assert im.mode == "RGBA" and im.height > 0 and im.width > 0, "rasterize failed"
    a = im.getchannel("A")
    assert a.getbbox() == (0, 0, im.width, im.height), "not tightly cropped"
    assert im.tobytes() == rasterize_svg(svg, 40).tobytes(), "non-deterministic raster"
    checks += 3
    # Taxonomy invariants.
    k1 = classify_icon("knife_karambit", EQUIPMENT_PREFIX + "knife_karambit.vsvg_c")
    k2 = classify_icon("knife_m9_bayonet", EQUIPMENT_PREFIX + "knife_m9_bayonet.vsvg_c")
    assert k1["isKnife"] and k2["isKnife"]
    assert k1["canonicalWeaponId"] == k2["canonicalWeaponId"] == "knife"
    assert k1["rawIconId"] != k2["rawIconId"]
    sg1 = classify_icon("sawedoff", EQUIPMENT_PREFIX + "sawedoff.vsvg_c")
    sg2 = classify_icon("xm1014", EQUIPMENT_PREFIX + "xm1014.vsvg_c")
    assert sg1["semanticGroup"] == sg2["semanticGroup"] == "shotgun"
    assert sg1["canonicalWeaponId"] == "sawedoff" and sg2["canonicalWeaponId"] == "xm1014"
    hs = classify_icon("icon_headshot", DEATHNOTICE_PREFIX + "icon_headshot.vsvg_c")
    assert hs["isModifier"] and "headshot" in hs["modifierFlags"] and not hs["isWeapon"]
    fa = classify_icon("flashbang_assist", DEATHNOTICE_PREFIX + "flashbang_assist.vsvg_c")
    assert fa["isAssistMarker"] and not fa["isWeapon"]
    env = classify_icon("world", EQUIPMENT_PREFIX + "world.vsvg_c")
    assert env["isEnvironment"] and not env["isWeapon"]
    assert all(
        x["economyRewardAmount"] is None
        for x in (k1, k2, sg1, sg2, hs, fa, env)
    ), "no hardcoded reward amounts"
    checks += 7
    # Resource block parse test with synthetic DATA block.
    xml = b'<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect width="4" height="4" fill="#fff"/></svg>'
    data = b"\x11\x22\x33\x44\x00\x00" + xml
    head_len = 16 + 12
    rel = head_len - 20
    resource = struct.pack("<IHHII", head_len + len(data), 12, 2, 8, 1)
    resource += b"DATA" + struct.pack("<II", rel, len(data)) + data
    got = read_vsvg_xml(resource)
    assert "<svg" in got and "rect" in got
    checks += 1
    print(f"extract_killfeed_icons self-test: {checks} checks passed")
    return 0


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--game-dir", default=str(DEFAULT_GAME_DIR))
    ap.add_argument("--output", default=str(DEFAULT_OUTPUT))
    ap.add_argument("--self-test", action="store_true")
    ap.add_argument("--max-icons", type=int, default=None)
    args = ap.parse_args(argv)
    if args.self_test:
        return self_test()
    try:
        manifest = extract_all(Path(args.game_dir), Path(args.output), args.max_icons)
    except Exception as exc:  # noqa: BLE001
        print(json.dumps({"error": str(exc)}, indent=2), file=sys.stderr)
        return 2
    print(
        json.dumps(
            {
                "output": str(Path(args.output) / "manifest.json"),
                "game": manifest["game"],
                "sourceVpkHash": manifest["sourceVpkHash"],
                "templates": len(manifest["templates"]),
                "failures": len(manifest["failures"]),
                "skippedEmptyAssets": len(manifest.get("skippedEmptyAssets", [])),
                "classCounts": manifest["classCounts"],
                "knifeRawIds": len(manifest["knifeGrouping"]["rawIds"]),
                "shotgunRawIds": manifest["shotgunDistinction"]["rawIds"],
            },
            indent=2,
            sort_keys=True,
        )
    )
    return 0 if not manifest["failures"] else 1


if __name__ == "__main__":
    sys.exit(main())
