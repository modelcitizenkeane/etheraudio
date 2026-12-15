#!/usr/bin/env python3
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
"""Copies the icon package files the web UI serves (SPEC 12.9).

Run by hand from anywhere when EtherAudio-Icon-Package/ changes, then commit
the output together with this script. The engine build does not run it.

- symbol-32.png, symbol-64.png, symbol-128.png: byte-for-byte copies of
  AppIcon.appiconset/icon_32x32.png, icon_32x32@2x.png, icon_128x128.png.
  The PNG header is checked: size and an alpha channel (colour type 6).
  These are full-bleed squares; brand.css rounds them where they are shown.
- wordmark.svg: the kit's wordmark.svg unchanged, after checking that it has
  no script element and no event attributes.
"""

import re
import shutil
import struct
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
KIT = HERE.parents[3] / "EtherAudio-Icon-Package"

PNGS = [
    ("icon_32x32.png", "symbol-32.png", 32),
    ("icon_32x32@2x.png", "symbol-64.png", 64),
    ("icon_128x128.png", "symbol-128.png", 128),
]


def png_info(data):
    if data[:8] != b"\x89PNG\r\n\x1a\n" or data[12:16] != b"IHDR":
        raise ValueError("not a PNG")
    w, h, depth, colour = struct.unpack(">IIBB", data[16:26])
    return w, h, depth, colour


def main():
    if not KIT.is_dir():
        sys.exit(f"icon package not found: {KIT}")
    for src_name, dst_name, size in PNGS:
        src = KIT / "AppIcon.appiconset" / src_name
        data = src.read_bytes()
        w, h, depth, colour = png_info(data)
        if (w, h) != (size, size):
            sys.exit(f"{src}: {w}x{h}, expected {size}x{size}")
        if colour != 6:
            sys.exit(f"{src}: PNG colour type {colour}, expected 6 (RGBA)")
        shutil.copyfile(src, HERE / dst_name)
        print(f"{dst_name}: {size}x{size} RGBA, {len(data)} bytes")
    svg = (KIT / "wordmark.svg").read_text(encoding="utf-8")
    if re.search(r"<script", svg, re.I) or re.search(r"\son[a-z]+\s*=", svg, re.I):
        sys.exit("wordmark.svg contains a script or an event attribute")
    (HERE / "wordmark.svg").write_text(svg, encoding="utf-8")
    print(f"wordmark.svg: {len(svg.encode())} bytes")


if __name__ == "__main__":
    main()
