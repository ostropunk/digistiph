#!/usr/bin/env python3
"""Makes packaging/mac/Digistiph.icns, the icon of the Mac app, from the drawing in data/icons. Run it when that has
changed. Needs rsvg-convert."""
import re
import struct
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DRAWING = (ROOT / "data/icons/io.github.ostropunk.Digistiph.svg").read_text()
# The name of each picture in an .icns file, and its size in pixels.
PICTURES = {"ic11": 32, "ic12": 64, "ic07": 128, "ic13": 256, "ic08": 256, "ic14": 512, "ic09": 512, "ic10": 1024}
# On a Mac, icons have some room around them: the tile takes 824 of 1024 pixels. In the drawing it takes 116 of 128.
SIDE = 116 * 1024 / 824
DRAWING_WITH_ROOM = re.sub(r'viewBox="[^"]*"', f'viewBox="{64 - SIDE / 2:.2f} {64 - SIDE / 2:.2f} {SIDE:.2f} {SIDE:.2f}"', DRAWING)


def make_png(pixels):
    command = ["rsvg-convert", "-w", str(pixels), "-h", str(pixels)]
    return subprocess.run(command, input=DRAWING_WITH_ROOM.encode(), capture_output=True, check=True).stdout


pngs = {name: make_png(pixels) for name, pixels in PICTURES.items()}
parts = b"".join(name.encode() + struct.pack(">I", len(png) + 8) + png for name, png in pngs.items())
(ROOT / "packaging/mac/Digistiph.icns").write_bytes(b"icns" + struct.pack(">I", len(parts) + 8) + parts)
