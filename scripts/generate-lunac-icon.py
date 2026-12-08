#!/usr/bin/env python3
"""Generate the Lunac app/tray icon set from the master artwork.

Source: D:\\Downs\\downthemall\\HWW3iWbaUAA2yJm.jpg (girl with black cats).
The artwork is center-cropped to a square, given 18% rounded corners with
transparent corners, then rasterized into the multi-resolution ICO/PNG files
consumed by Electron, electron-builder and the Rust resource scripts.

Usage (from the repository root):
    python scripts/generate-lunac-icon.py [--source PATH] [--repo-root PATH]
"""

from __future__ import annotations

import argparse
from pathlib import Path

from PIL import Image, ImageDraw

DEFAULT_SOURCE = Path(r"D:\Downs\downthemall\HWW3iWbaUAA2yJm.jpg")
ICO_SIZES = (16, 24, 32, 48, 64, 128, 256)
CORNER_RADIUS_RATIO = 0.18
MASTER_SIZE = 1024
SUPERSAMPLE = 4


def build_master(source: Path) -> Image.Image:
    image = Image.open(source).convert("RGB")
    width, height = image.size
    side = min(width, height)
    left = (width - side) // 2
    top = (height - side) // 2
    image = image.crop((left, top, left + side, top + side))
    image = image.resize((MASTER_SIZE, MASTER_SIZE), Image.Resampling.LANCZOS)

    radius = int(MASTER_SIZE * CORNER_RADIUS_RATIO)
    big = MASTER_SIZE * SUPERSAMPLE
    mask = Image.new("L", (big, big), 0)
    draw = ImageDraw.Draw(mask)
    draw.rounded_rectangle(
        (0, 0, big - 1, big - 1),
        radius=radius * SUPERSAMPLE,
        fill=255,
    )
    mask = mask.resize((MASTER_SIZE, MASTER_SIZE), Image.Resampling.LANCZOS)
    image.putalpha(mask)
    return image


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, default=DEFAULT_SOURCE)
    parser.add_argument(
        "--repo-root",
        type=Path,
        default=Path(__file__).resolve().parent.parent,
    )
    args = parser.parse_args()

    if not args.source.is_file():
        raise SystemExit(f"source artwork not found: {args.source}")

    root = args.repo_root.resolve()
    app = root / "app-electron"
    master = build_master(args.source)

    png_targets = {
        app / "build" / "icon.png": 512,
        app / "assets" / "tray_icon.png": 64,
        app / "public" / "tray_icon.png": 64,
        app / "src" / "renderer" / "assets" / "tray_icon.png": 64,
    }
    for target, size in png_targets.items():
        target.parent.mkdir(parents=True, exist_ok=True)
        master.resize((size, size), Image.Resampling.LANCZOS).save(target, "PNG")
        print(f"wrote {target.relative_to(root)} ({size}x{size})")

    for target in (app / "build" / "icon.ico", app / "assets" / "app_icon.ico"):
        target.parent.mkdir(parents=True, exist_ok=True)
        master.resize((256, 256), Image.Resampling.LANCZOS).save(
            target,
            format="ICO",
            sizes=[(size, size) for size in ICO_SIZES],
        )
        print(f"wrote {target.relative_to(root)} (ICO {', '.join(map(str, ICO_SIZES))})")


if __name__ == "__main__":
    main()
