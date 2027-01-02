#!/usr/bin/env python3
"""Canonical 1080p-equivalent evaluation-frame normalization (no OCR needed).

Policy (`cs2-evaluation-1080p-v1`): uniformly scale the source frame to fit
inside a 1920x1080 canvas while preserving aspect ratio, center it, and pad the
remaining canvas with black. 16:9 sources (720p/1080p/1440p/4K) fill the canvas
exactly; wider sources (ultrawide) get top/bottom letterbox bars; narrower
sources (4:3) get left/right pillarbox bars. No cropping, stretching, OCR, or
model execution is performed.

This is the offline Pillow implementation of the pure geometry plan mirrored by
`crates/engine/src/core/vision/resolution.rs`. Evaluation scripts such as
`corpus_catalog.py --evaluation-resolution canonical-1080p` use these helpers.
Raw frames/captures remain local/gitignored.

Examples (run from repo root):

    python3 crates/engine/scripts/vision/frame_normalization.py --self-test
    python3 crates/engine/scripts/vision/frame_normalization.py \
        --image frame.png --out eval/vision/canonical/frame-00000139.png --json
"""
from __future__ import annotations

import argparse
import hashlib
import json
import sys
import tempfile
from pathlib import Path

from PIL import Image

CANONICAL_WIDTH = 1920
CANONICAL_HEIGHT = 1080
CANONICAL_EVALUATION_WIDTH = CANONICAL_WIDTH
CANONICAL_EVALUATION_HEIGHT = CANONICAL_HEIGHT
NORMALIZATION_VERSION = "cs2-evaluation-1080p-v1"
EVALUATION_NORMALIZATION_VERSION = NORMALIZATION_VERSION
LEGACY_STAGE0_WIDTH = 1280
LEGACY_STAGE0_HEIGHT = 720
PADDING_COLOR = (0, 0, 0)
POLICY = "fit_contain_center_black_pad"
TOOL_NAME = "crates/engine/scripts/vision/frame_normalization.py"


def _round_half_up_ratio(numerator: int, denominator: int) -> int:
    return (int(numerator) + int(denominator) // 2) // int(denominator)


def plan_for_size(source_width: int, source_height: int) -> dict:
    """Return the deterministic normalization plan for a source frame size."""
    width = int(source_width)
    height = int(source_height)
    if width <= 0 or height <= 0:
        raise ValueError("source frame dimensions must be positive")
    if width * CANONICAL_HEIGHT >= height * CANONICAL_WIDTH:
        content_width = CANONICAL_WIDTH
        content_height = max(
            1,
            min(
                CANONICAL_HEIGHT,
                _round_half_up_ratio(height * CANONICAL_WIDTH, width),
            ),
        )
    else:
        content_height = CANONICAL_HEIGHT
        content_width = max(
            1,
            min(
                CANONICAL_WIDTH,
                _round_half_up_ratio(width * CANONICAL_HEIGHT, height),
            ),
        )
    offset_x = (CANONICAL_WIDTH - content_width) // 2
    offset_y = (CANONICAL_HEIGHT - content_height) // 2
    return {
        "version": NORMALIZATION_VERSION,
        "sourceWidth": width,
        "sourceHeight": height,
        "canvasWidth": CANONICAL_WIDTH,
        "canvasHeight": CANONICAL_HEIGHT,
        "contentWidth": content_width,
        "contentHeight": content_height,
        "offsetX": offset_x,
        "offsetY": offset_y,
        "paddingColor": list(PADDING_COLOR),
        "policy": POLICY,
    }


def is_legacy_stage0_source(plan: dict) -> bool:
    return (
        int(plan["sourceWidth"]) == LEGACY_STAGE0_WIDTH
        and int(plan["sourceHeight"]) == LEGACY_STAGE0_HEIGHT
    )


def map_source_rect_to_canonical(plan: dict, rect: dict) -> dict:
    """Map a source pixel rectangle into the canonical evaluation canvas."""
    sw = int(plan["sourceWidth"])
    sh = int(plan["sourceHeight"])
    cw = int(plan["contentWidth"])
    ch = int(plan["contentHeight"])
    canvas_w = int(plan["canvasWidth"])
    canvas_h = int(plan["canvasHeight"])
    ox = int(plan["offsetX"])
    oy = int(plan["offsetY"])

    def map_x(x: int) -> int:
        x = max(0, min(int(x), sw))
        return min(canvas_w, ox + _round_half_up_ratio(x * cw, sw))

    def map_y(y: int) -> int:
        y = max(0, min(int(y), sh))
        return min(canvas_h, oy + _round_half_up_ratio(y * ch, sh))

    x0 = min(map_x(rect["x"]), canvas_w - 1)
    y0 = min(map_y(rect["y"]), canvas_h - 1)
    x1 = max(x0 + 1, min(map_x(int(rect["x"]) + int(rect["w"])), canvas_w))
    y1 = max(y0 + 1, min(map_y(int(rect["y"]) + int(rect["h"])), canvas_h))
    return {
        "x": x0,
        "y": y0,
        "w": x1 - x0,
        "h": y1 - y0,
        "right": x1,
        "bottom": y1,
    }


def normalize_image(
    image: Image.Image,
    resample: Image.Resampling = Image.Resampling.LANCZOS,
) -> tuple[Image.Image, dict]:
    """Normalize a decoded image to the canonical 1920x1080 evaluation canvas."""
    plan = plan_for_size(*image.size)
    rgb = image.convert("RGB") if image.mode != "RGB" else image
    content = rgb
    target = (int(plan["contentWidth"]), int(plan["contentHeight"]))
    if content.size != target:
        content = content.resize(target, resample)
    canvas = Image.new("RGB", (CANONICAL_WIDTH, CANONICAL_HEIGHT), PADDING_COLOR)
    canvas.paste(content, (int(plan["offsetX"]), int(plan["offsetY"])))
    return canvas, plan


def normalize_image_path(
    path: Path,
    resample: Image.Resampling = Image.Resampling.LANCZOS,
) -> tuple[Image.Image, dict, dict]:
    with Image.open(path) as opened:
        source_format = opened.format
        source_size = opened.size
        normalized, plan = normalize_image(opened, resample=resample)
    metadata = {
        "tool": TOOL_NAME,
        "sourcePath": str(path),
        "sourceFormat": source_format,
        "sourceSize": {"width": source_size[0], "height": source_size[1]},
        "evaluationNormalization": plan,
        "legacyStage0Source": is_legacy_stage0_source(plan),
        "resampling": "lanczos",
        "noOcr": True,
        "networkUsed": False,
    }
    return normalized, plan, metadata


def save_normalized_path(
    input_path: Path,
    output_path: Path,
    resample: Image.Resampling = Image.Resampling.LANCZOS,
) -> dict:
    normalized, _plan, metadata = normalize_image_path(input_path, resample=resample)
    output_path.parent.mkdir(parents=True, exist_ok=True)
    suffix = output_path.suffix.lower()
    if suffix in (".jpg", ".jpeg"):
        normalized.save(output_path, format="JPEG", quality=92)
    elif suffix == ".webp":
        normalized.save(output_path, format="WEBP", lossless=True)
    else:
        normalized.save(output_path, format="PNG", compress_level=1)
    data = output_path.read_bytes()
    metadata.update(
        {
            "outputPath": str(output_path),
            "outputSize": {
                "width": normalized.width,
                "height": normalized.height,
            },
            "outputSha256": hashlib.sha256(data).hexdigest(),
            "outputBytes": len(data),
        }
    )
    return metadata


def run_self_test() -> int:
    checks = 0

    def check(condition: bool, message: str) -> None:
        nonlocal checks
        if not condition:
            raise AssertionError(message)
        checks += 1

    expected = {
        (2560, 1440): (1920, 1080, 0, 0),
        (3840, 2160): (1920, 1080, 0, 0),
        (1280, 720): (1920, 1080, 0, 0),
        (1920, 1080): (1920, 1080, 0, 0),
        (3440, 1440): (1920, 804, 0, 138),
        (2560, 1080): (1920, 810, 0, 135),
        (1024, 768): (1440, 1080, 240, 0),
    }
    for (sw, sh), (cw, ch, ox, oy) in expected.items():
        plan = plan_for_size(sw, sh)
        check(
            plan["version"] == NORMALIZATION_VERSION
            and plan["canvasWidth"] == CANONICAL_WIDTH
            and plan["canvasHeight"] == CANONICAL_HEIGHT
            and plan["contentWidth"] == cw
            and plan["contentHeight"] == ch
            and plan["offsetX"] == ox
            and plan["offsetY"] == oy
            and plan["paddingColor"] == [0, 0, 0],
            f"unexpected normalization plan for {sw}x{sh}: {plan}",
        )
    check(is_legacy_stage0_source(plan_for_size(1280, 720)), "720p legacy marker missing")
    check(
        not is_legacy_stage0_source(plan_for_size(2560, 1440)),
        "1440p should not be marked legacy",
    )

    # Source 720p ROI maps onto canonical content geometry.
    p720 = plan_for_size(1280, 720)
    check(
        map_source_rect_to_canonical(
            p720, {"x": 871, "y": 37, "w": 409, "h": 184}
        )
        == {"x": 1307, "y": 56, "w": 613, "h": 276, "right": 1920, "bottom": 332},
        "720p ROI mapping mismatch",
    )
    pultra = plan_for_size(3440, 1440)
    check(
        map_source_rect_to_canonical(
            pultra, {"x": 0, "y": 0, "w": 3440, "h": 1440}
        )
        == {"x": 0, "y": 138, "w": 1920, "h": 804, "right": 1920, "bottom": 942},
        "ultrawide full-frame mapping mismatch",
    )

    # Pixel-level canonicalization: preserve aspect, fill content, black pad.
    for sw, sh, cw, ch, ox, oy in [
        (2560, 1440, 1920, 1080, 0, 0),
        (1280, 720, 1920, 1080, 0, 0),
        (3440, 1440, 1920, 804, 0, 138),
        (1024, 768, 1440, 1080, 240, 0),
    ]:
        # Solid non-black source so normalized content is distinguishable from
        # the black padding bars.
        source = Image.new("RGB", (sw, sh), (40, 90, 180))
        normalized, plan = normalize_image(source)
        check(normalized.size == (CANONICAL_WIDTH, CANONICAL_HEIGHT), "canvas size mismatch")
        check(
            (plan["contentWidth"], plan["contentHeight"]) == (cw, ch)
            and (plan["offsetX"], plan["offsetY"]) == (ox, oy),
            f"plan mismatch for {sw}x{sh}",
        )
        if ox > 0:
            check(normalized.getpixel((ox - 1, CANONICAL_HEIGHT // 2)) == (0, 0, 0), "left pad not black")
        if oy > 0:
            check(normalized.getpixel((CANONICAL_WIDTH // 2, oy - 1)) == (0, 0, 0), "top pad not black")
        check(
            normalized.getpixel((ox + cw // 2, oy + ch // 2))[2] > 0,
            "content center unexpectedly black",
        )
        again, _ = normalize_image(source)
        check(normalized.tobytes() == again.tobytes(), "normalization must be deterministic")

    with tempfile.TemporaryDirectory(prefix="gegenschlag-frame-norm-selftest-") as temp_name:
        temp = Path(temp_name)
        input_path = temp / "frame.png"
        output_path = temp / "normalized.png"
        Image.new("RGB", (2560, 1440), (20, 40, 60)).save(input_path, format="PNG")
        meta = save_normalized_path(input_path, output_path)
        check(output_path.is_file(), "normalized output file missing")
        check(
            meta["evaluationNormalization"]["canvasWidth"] == CANONICAL_WIDTH
            and meta["outputSize"] == {"width": CANONICAL_WIDTH, "height": CANONICAL_HEIGHT},
            "CLI metadata mismatch",
        )
        meta2 = save_normalized_path(input_path, temp / "normalized2.png")
        check(
            meta["outputSha256"] == meta2["outputSha256"],
            "normalized PNG output must be deterministic",
        )

    print(f"self-test OK ({checks} checks)")
    return 0


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Normalize a captured frame to the canonical 1920x1080 evaluation canvas (no OCR)."
    )
    parser.add_argument("--image", type=Path, help="source frame image path")
    parser.add_argument("--out", type=Path, help="output normalized image path")
    parser.add_argument("--json", action="store_true", help="print normalization metadata JSON")
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="run deterministic synthetic self-tests and exit",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    if args.self_test:
        return run_self_test()
    if args.image is None or args.out is None:
        print("error: --image and --out are required unless --self-test is used", file=sys.stderr)
        return 2
    metadata = save_normalized_path(args.image, args.out)
    if args.json:
        print(json.dumps(metadata, indent=2))
    else:
        plan = metadata["evaluationNormalization"]
        print(
            f"{args.image} -> {args.out} ({plan['sourceWidth']}x{plan['sourceHeight']}"
            f" -> {plan['canvasWidth']}x{plan['canvasHeight']},"
            f" content {plan['contentWidth']}x{plan['contentHeight']} at"
            f" {plan['offsetX']},{plan['offsetY']})"
        )
    return 0


if __name__ == "__main__":
    sys.exit(main())
