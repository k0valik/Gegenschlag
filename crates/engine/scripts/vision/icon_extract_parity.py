#!/usr/bin/env python3
"""Local-only semantic pixel/metadata parity check for icon extraction caches.

Compares a Python-extracted icon cache (`extract_killfeed_icons.py`) with a
Rust-extracted cache (`gegenschlag-vision icon-extract` / `icon-cache-ensure`)
under ignored local eval/cache directories. No Valve assets or derived pixels
are committed; this script only compares local generated outputs and prints
semantic parity metrics.

PNG file-byte hashes differ by encoder (Pillow vs Rust stored-deflate PNG
writer); comparison therefore focuses on decoded pixel content, geometry,
taxonomy, template metadata, scale variants and provenance/semantics. Manifest
file-hash fields are validated against their own files separately, not against
the other extractor's PNG encoding.

Example:
  python3 crates/engine/scripts/vision/icon_extract_parity.py --self-test
  python3 crates/engine/scripts/vision/icon_extract_parity.py \
    --python-dir eval/vision/icons/cs2-2000955 \
    --rust-dir eval/vision/icons-rust/cs2-2000955 \
    --output eval/vision/killfeed-parity/icon-extraction-rust.json
"""
from __future__ import annotations

import argparse
import hashlib
import json
import sys
import tempfile
from pathlib import Path

from PIL import Image

TOP_FIELDS = (
    "format",
    "game",
    "extractor",
    "sourceVpkHash",
    "sourceVpkPath",
    "sourceVpkChunkCount",
    "gameBuild",
    "licenseNote",
    "normalizer",
    "canonicalHeight",
    "scaleVariantHeights",
    "taxonomyVersion",
    "classCounts",
    "knifeGrouping",
    "shotgunDistinction",
    "skippedEmptyAssets",
    "failures",
    "notes",
)
TEMPLATE_HASH_FIELDS = {"sha256", "rgbaSha256", "alphaSha256", "sha256Gray", "sha256Rgba"}
VARIANT_HASH_FIELDS = {"sha256"}
TAX_HASH_FIELDS = {"sha256Gray", "sha256Rgba"}


def strip_keys(value, keys):
    if isinstance(value, dict):
        return {k: strip_keys(v, keys) for k, v in value.items() if k not in keys}
    if isinstance(value, list):
        return [strip_keys(v, keys) for v in value]
    return value


def image_bytes(path: Path, mode: str):
    with Image.open(path) as im:
        conv = im.convert(mode)
        return conv.size, conv.tobytes()


def verify_self_hashes(root: Path, manifest: dict) -> list[str]:
    issues = []
    for t in manifest.get("templates") or []:
        checks = [
            (t.get("file"), t.get("sha256")),
            (t.get("rgbaFile"), t.get("rgbaSha256")),
            (t.get("alphaFile"), t.get("alphaSha256")),
        ] + [(v.get("file"), v.get("sha256")) for v in t.get("scaleVariants") or []]
        for rel, expected in checks:
            if not isinstance(rel, str) or not rel:
                issues.append(f"{t.get('rawIconId')}: missing relative file")
                continue
            p = root / rel
            if not p.is_file():
                issues.append(f"{t.get('rawIconId')}: missing file {rel}")
                continue
            got = hashlib.sha256(p.read_bytes()).hexdigest()
            if got != expected:
                issues.append(f"{t.get('rawIconId')}: self hash mismatch {rel}")
    return issues


def compare_caches(pyroot: Path, rsroot: Path) -> dict:
    pymanifest = json.loads((pyroot / "manifest.json").read_text(encoding="utf-8"))
    rsmanifest = json.loads((rsroot / "manifest.json").read_text(encoding="utf-8"))
    issues: list[str] = []
    top_diffs = {}
    for key in TOP_FIELDS:
        if pymanifest.get(key) != rsmanifest.get(key):
            top_diffs[key] = {"python": pymanifest.get(key), "rust": rsmanifest.get(key)}
            issues.append(f"top-level field mismatch: {key}")
    extra_keys = sorted(set(rsmanifest) - set(pymanifest))
    if set(pymanifest) - set(rsmanifest):
        issues.append(f"top-level missing keys: {sorted(set(pymanifest) - set(rsmanifest))}")

    py_tax = pymanifest.get("taxonomy") or {}
    rs_tax = rsmanifest.get("taxonomy") or {}
    if set(py_tax) != set(rs_tax):
        issues.append("taxonomy raw id sets differ")
    taxonomy_diffs = []
    for tid in sorted(set(py_tax) & set(rs_tax)):
        a = strip_keys(py_tax[tid], TAX_HASH_FIELDS)
        b = strip_keys(rs_tax[tid], TAX_HASH_FIELDS)
        if a != b:
            taxonomy_diffs.append(tid)
            issues.append(f"taxonomy mismatch: {tid}")

    pyt = {t.get("rawIconId"): t for t in pymanifest.get("templates") or []}
    rst = {t.get("rawIconId"): t for t in rsmanifest.get("templates") or []}
    if list(pyt) != list(rst):
        issues.append("template raw id order/set differs")
    meta_diffs = []
    variant_diffs = []
    for tid in sorted(set(pyt) & set(rst)):
        a = strip_keys(pyt[tid], TEMPLATE_HASH_FIELDS)
        b = strip_keys(rst[tid], TEMPLATE_HASH_FIELDS)
        # scale variants carry per-file hashes; compare metadata only
        a["scaleVariants"] = strip_keys(a.get("scaleVariants") or [], VARIANT_HASH_FIELDS)
        b["scaleVariants"] = strip_keys(b.get("scaleVariants") or [], VARIANT_HASH_FIELDS)
        if a != b:
            meta_diffs.append(tid)
            issues.append(f"template metadata mismatch: {tid}")
        av = strip_keys(pyt[tid].get("scaleVariants") or [], VARIANT_HASH_FIELDS)
        bv = strip_keys(rst[tid].get("scaleVariants") or [], VARIANT_HASH_FIELDS)
        if av != bv:
            variant_diffs.append(tid)

    pixel_diff_files = []
    pixel_diff_channels = 0
    max_channel_delta = 0
    for tid in sorted(set(pyt) & set(rst)):
        a = pyt[tid]
        b = rst[tid]
        checks = [
            ("rgba", a.get("rgbaFile"), b.get("rgbaFile"), "RGBA"),
            ("gray", a.get("file"), b.get("file"), "L"),
            ("alpha", a.get("alphaFile"), b.get("alphaFile"), "L"),
        ]
        for label, rel_a, rel_b, mode in checks:
            sa, ba = image_bytes(pyroot / rel_a, mode)
            sb, bb = image_bytes(rsroot / rel_b, mode)
            if sa != sb or ba != bb:
                pixel_diff_files.append(f"{tid}:{label}")
                if sa == sb:
                    diffs = [abs(x - y) for x, y in zip(ba, bb) if x != y]
                    pixel_diff_channels += len(diffs)
                    max_channel_delta = max(max_channel_delta, max(diffs, default=0))
                else:
                    pixel_diff_channels += max(sa[0] * sa[1], sb[0] * sb[1]) * (4 if mode == "RGBA" else 1)
                    max_channel_delta = 255
                issues.append(f"pixel mismatch: {tid}:{label} sizes {sa} vs {sb}")
        for va, vb in zip(a.get("scaleVariants") or [], b.get("scaleVariants") or []):
            sa, ba = image_bytes(pyroot / va["file"], "RGBA")
            sb, bb = image_bytes(rsroot / vb["file"], "RGBA")
            if sa != sb or ba != bb:
                pixel_diff_files.append(f"{tid}:scale_h{va['height']}")
                if sa == sb:
                    diffs = [abs(x - y) for x, y in zip(ba, bb) if x != y]
                    pixel_diff_channels += len(diffs)
                    max_channel_delta = max(max_channel_delta, max(diffs, default=0))
                else:
                    pixel_diff_channels += max(sa[0] * sa[1], sb[0] * sb[1]) * 4
                    max_channel_delta = 255
                issues.append(f"pixel mismatch: {tid}:scale_h{va['height']} sizes {sa} vs {sb}")

    issues.extend(f"python:{x}" for x in verify_self_hashes(pyroot, pymanifest))
    issues.extend(f"rust:{x}" for x in verify_self_hashes(rsroot, rsmanifest))
    return {
        "schemaVersion": 1,
        "pythonDir": str(pyroot),
        "rustDir": str(rsroot),
        "templatesPython": len(pymanifest.get("templates") or []),
        "templatesRust": len(rsmanifest.get("templates") or []),
        "topLevelExtraRustKeys": extra_keys,
        "topLevelDiffs": top_diffs,
        "taxonomyDiffs": taxonomy_diffs,
        "templateMetaDiffs": meta_diffs,
        "variantMetaDiffs": variant_diffs,
        "pixelDiffFiles": pixel_diff_files[:50],
        "pixelDiffFileCount": len(pixel_diff_files),
        "pixelDiffChannels": pixel_diff_channels,
        "maxChannelDelta": max_channel_delta,
        "pngFileBytesEncodingHashesDiffer": True,
        "semanticPixelParity": not issues,
        "issues": issues[:100],
        "status": {"ok": not issues, "failureCount": len(issues)},
    }


def _write_synthetic_cache(root: Path, icon_class: str = "weapon") -> None:
    from PIL import Image

    for sub in ("gray", "alpha", "rgba", "scales"):
        (root / sub).mkdir(parents=True, exist_ok=True)
    gray = Image.new("L", (4, 4))
    gray.putdata([(x * 17 + y * 29) % 256 for y in range(4) for x in range(4)])
    alpha = Image.new("L", (4, 4), 255)
    rgba = Image.merge(
        "RGBA",
        (gray, gray, gray, alpha),
    )
    scale = rgba.resize((2, 2), Image.Resampling.LANCZOS)
    gray.save(root / "gray" / "toy.png")
    alpha.save(root / "alpha" / "toy.png")
    rgba.save(root / "rgba" / "toy.png")
    scale.save(root / "scales" / "toy_h8.png")

    def sha(rel: str) -> str:
        return hashlib.sha256((root / rel).read_bytes()).hexdigest()

    template = {
        "weapon": "toy",
        "rawIconId": "toy",
        "file": "gray/toy.png",
        "sha256": sha("gray/toy.png"),
        "width": 4,
        "height": 4,
        "source": "synthetic-self-test",
        "iconClass": icon_class,
        "canonicalWeaponId": "toy",
        "semanticGroup": "rifle",
        "weaponFamily": "toy",
        "modifierFlags": [],
        "isKnife": False,
        "isWeapon": True,
        "isModifier": False,
        "isEnvironment": False,
        "isAssistMarker": False,
        "matchInKillfeed": True,
        "meaning": "synthetic",
        "economyClass": "unassigned",
        "economyRuleVerified": False,
        "economyRewardAmount": None,
        "taxonomyVersion": "killfeed-icon-taxonomy-v1",
        "contentHeightRatio": 1.0,
        "sourceVpkPath": "/synthetic/pak01_dir.vpk",
        "sourceAssetPath": "panorama/images/icons/equipment/toy.vsvg_c",
        "extractionMethod": "synthetic",
        "rgbaFile": "rgba/toy.png",
        "rgbaSha256": sha("rgba/toy.png"),
        "alphaFile": "alpha/toy.png",
        "alphaSha256": sha("alpha/toy.png"),
        "scaleVariants": [
            {
                "height": 8,
                "width": 8,
                "file": "scales/toy_h8.png",
                "sha256": sha("scales/toy_h8.png"),
            }
        ],
    }
    tax = {
        "rawIconId": "toy",
        "sourceAssetPath": template["sourceAssetPath"],
        "iconClass": icon_class,
        "canonicalWeaponId": "toy",
        "semanticGroup": "rifle",
        "weaponFamily": "toy",
        "modifierFlags": [],
        "isKnife": False,
        "isWeapon": True,
        "isModifier": False,
        "isEnvironment": False,
        "isAssistMarker": False,
        "matchInKillfeed": True,
        "meaning": "synthetic",
        "economyClass": "unassigned",
        "economyRuleVerified": False,
        "economyRewardAmount": None,
        "taxonomyVersion": "killfeed-icon-taxonomy-v1",
        "sha256Gray": template["sha256"],
        "sha256Rgba": template["rgbaSha256"],
        "width": 4,
        "height": 4,
    }
    manifest = {
        "format": 1,
        "game": "cs2-local-build-synthetic",
        "extractor": "extract-killfeed-icons-v1+svg-raster-tightcrop-gray-alpha-v1",
        "sourceVpkHash": "0" * 64,
        "sourceVpkPath": "/synthetic/pak01_dir.vpk",
        "sourceVpkChunkCount": 1,
        "gameBuild": {"clientVersion": "synthetic", "steamInfPresent": False},
        "extractedAtMs": 1,
        "licenseNote": "synthetic local-only",
        "normalizer": "svg-raster-tightcrop-gray-alpha-v1",
        "canonicalHeight": 64,
        "scaleVariantHeights": [16, 20, 24, 32, 48],
        "taxonomyVersion": "killfeed-icon-taxonomy-v1",
        "taxonomy": {"toy": tax},
        "classCounts": {"weapon": 1},
        "knifeGrouping": {"canonicalWeaponId": "knife", "rawIds": [], "note": "synthetic"},
        "shotgunDistinction": {"rawIds": [], "note": "synthetic"},
        "templates": [template],
        "failures": [],
        "skippedEmptyAssets": [],
        "notes": ["synthetic"],
    }
    (root / "manifest.json").write_text(json.dumps(manifest, sort_keys=True), encoding="utf-8")


def run_self_test() -> int:
    checks: list[tuple[str, bool, str]] = []

    def check(name: str, ok: bool, detail: str = "") -> None:
        checks.append((name, bool(ok), detail))

    from PIL import Image

    with tempfile.TemporaryDirectory(prefix="ggsc-icon-parity-") as td_str:
        td = Path(td_str)
        pyroot = td / "py"
        rsroot = td / "rs"
        _write_synthetic_cache(pyroot)
        _write_synthetic_cache(rsroot)
        ok_res = compare_caches(pyroot, rsroot)
        check("synthetic caches match", ok_res["status"]["ok"], str(ok_res["issues"]))
        # Re-encoding a PNG with identical pixels but different bytes passes
        # (file hashes updated in the manifest), proving pixel-level compare.
        rgba_path = rsroot / "rgba" / "toy.png"
        with Image.open(rgba_path) as opened:
            opened.convert("RGBA").save(rgba_path, format="PNG", compress_level=1)
        manifest_path = rsroot / "manifest.json"
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        new_hash = hashlib.sha256(rgba_path.read_bytes()).hexdigest()
        manifest["templates"][0]["rgbaSha256"] = new_hash
        manifest["taxonomy"]["toy"]["sha256Rgba"] = new_hash
        manifest_path.write_text(json.dumps(manifest, sort_keys=True), encoding="utf-8")
        recode_res = compare_caches(pyroot, rsroot)
        check(
            "different PNG encoding with identical pixels passes",
            recode_res["status"]["ok"] and recode_res["pixelDiffFileCount"] == 0,
            str(recode_res["issues"]),
        )
        # Pixel mutation is caught.
        with Image.open(rgba_path) as opened:
            im = opened.convert("RGBA")
        pix = im.load()
        pix[0, 0] = (255, 0, 0, 255)
        im.save(rgba_path, format="PNG")
        manifest["templates"][0]["rgbaSha256"] = hashlib.sha256(rgba_path.read_bytes()).hexdigest()
        manifest["taxonomy"]["toy"]["sha256Rgba"] = manifest["templates"][0]["rgbaSha256"]
        manifest_path.write_text(json.dumps(manifest, sort_keys=True), encoding="utf-8")
        bad_pix = compare_caches(pyroot, rsroot)
        check(
            "pixel mutation detected",
            not bad_pix["status"]["ok"] and "toy:rgba" in bad_pix["pixelDiffFiles"],
            str(bad_pix["issues"]),
        )
        # Taxonomy mutation is caught.
        _write_synthetic_cache(rsroot, icon_class="utility")
        bad_tax = compare_caches(pyroot, rsroot)
        check(
            "taxonomy mutation detected",
            not bad_tax["status"]["ok"] and bool(bad_tax["taxonomyDiffs"]),
            str(bad_tax["issues"]),
        )
    failures = [c for c in checks if not c[1]]
    for name, ok, detail in checks:
        print(f"  [{'PASS' if ok else 'FAIL'}] {name}" + (f" ({detail})" if not ok and detail else ""))
    if failures:
        print(f"self-test FAILED: {len(failures)}/{len(checks)}", file=sys.stderr)
        return 1
    print(f"self-test OK: {len(checks)} checks")
    return 0


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--self-test", action="store_true")
    ap.add_argument("--python-dir", type=Path, default=None)
    ap.add_argument("--rust-dir", type=Path, default=None)
    ap.add_argument("--output", type=Path, default=None)
    ap.add_argument("--compact", action="store_true")
    args = ap.parse_args(argv)
    if args.self_test:
        return run_self_test()
    if args.python_dir is None or args.rust_dir is None:
        ap.error("--python-dir and --rust-dir are required unless --self-test is used")
    result = compare_caches(args.python_dir, args.rust_dir)
    text = json.dumps(result, indent=None if args.compact else 2, sort_keys=True)
    if args.output is not None:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(text + "\n", encoding="utf-8")
    print(text)
    return 0 if result["status"]["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
