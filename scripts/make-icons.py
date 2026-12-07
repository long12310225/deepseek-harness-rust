#!/usr/bin/env python3
"""Regenerate the desktop icon set from the vendored client icon.

The vendored frontend is the source of truth for the DeepSeek Harness mark, so
the desktop bundles reuse its 512 px app icon instead of carrying a separate
drawing. Requires Pillow.

    python3 scripts/make-icons.py
"""
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parent.parent
SOURCE = ROOT / "vendor" / "dsh-frontend" / "dist" / "icon-512.png"
TARGET = ROOT / "desktop" / "src-tauri" / "icons"

source = Image.open(SOURCE).convert("RGBA")
if source.size != (512, 512):
    source = source.resize((512, 512), Image.LANCZOS)
source.save(TARGET / "icon.png")
for name, size in [("32x32.png", 32), ("128x128.png", 128), ("128x128@2x.png", 256)]:
    source.resize((size, size), Image.LANCZOS).save(TARGET / name)
source.save(
    TARGET / "icon.ico",
    sizes=[(16, 16), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)],
)
