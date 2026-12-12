#!/usr/bin/env python3
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
"""Icon checks for EtherAudio.app (docs/SPEC.md 12.9, 13.9).

- Resources/StatusIconTemplate.png (18 x 18) and @2x (36 x 36) are template
  images: RGBA, every pixel black (RGB 0), the shape only in the alpha
  channel, with both transparent and opaque pixels.
- EtherAudio-Brand-Kit/AppIcon.appiconset has the 10 iconutil sizes, each
  PNG with the stated pixel size and an alpha channel (transparent outside
  the tile), and Contents.json lists exactly those files.

Needs Python 3 with Pillow; run from run-tests.sh. Exits non-zero on
failure.
"""

import json
import os
import sys

try:
    from PIL import Image
except ImportError:
    print("skipped: Pillow not found, see docs/BUILDING-macOS.md (Prerequisites: "
          "python3 -m venv ~/.venvs/etheraudio-tools && "
          "~/.venvs/etheraudio-tools/bin/pip install Pillow, then run with "
          "PATH=\"$HOME/.venvs/etheraudio-tools/bin:$PATH\")")
    sys.exit(0)

HERE = os.path.dirname(os.path.abspath(__file__))
APP_DIR = os.path.dirname(HERE)
REPO = os.path.dirname(os.path.dirname(APP_DIR))
ICONSET = os.path.join(REPO, "EtherAudio-Brand-Kit", "AppIcon.appiconset")

# iconutil names and pixel sizes of a complete macOS icon set.
ICONSET_SIZES = {
    "icon_16x16.png": 16, "icon_16x16@2x.png": 32,
    "icon_32x32.png": 32, "icon_32x32@2x.png": 64,
    "icon_128x128.png": 128, "icon_128x128@2x.png": 256,
    "icon_256x256.png": 256, "icon_256x256@2x.png": 512,
    "icon_512x512.png": 512, "icon_512x512@2x.png": 1024,
}

failures = []
checks = 0


def check(cond, message):
    global checks
    checks += 1
    if not cond:
        failures.append(message)
        print("FAIL:", message)


def check_template(name, size):
    path = os.path.join(APP_DIR, "Resources", name)
    check(os.path.isfile(path), f"{name} exists")
    if not os.path.isfile(path):
        return
    im = Image.open(path)
    check(im.mode == "RGBA", f"{name} is RGBA (got {im.mode})")
    check(im.size == (size, size), f"{name} is {size} x {size} (got {im.size})")
    im = im.convert("RGBA")
    raw = im.tobytes()
    pixels = [tuple(raw[i:i + 4]) for i in range(0, len(raw), 4)]
    check(all(r == 0 and g == 0 and b == 0 for r, g, b, _ in pixels),
          f"{name}: every pixel is black (template images carry the shape in alpha only)")
    alphas = [a for _, _, _, a in pixels]
    check(min(alphas) == 0, f"{name} has transparent pixels")
    check(max(alphas) >= 250, f"{name} has opaque pixels")
    covered = sum(1 for a in alphas if a >= 128)
    check(covered >= len(alphas) // 20, f"{name}: the shape covers enough pixels ({covered})")
    # A figure eight lying down: wider than tall, centred.
    box = im.getchannel("A").point(lambda a: 255 if a >= 128 else 0).getbbox()
    check(box is not None, f"{name}: shape found")
    if box:
        w, h = box[2] - box[0], box[3] - box[1]
        check(w > h, f"{name}: the braid lies on its side ({w} x {h})")
        cx2, cy2 = box[0] + box[2], box[1] + box[3]
        check(abs(cx2 - size) <= 2 and abs(cy2 - size) <= 2, f"{name}: the braid is centred ({box})")


def check_iconset():
    check(os.path.isdir(ICONSET), f"{ICONSET} exists")
    if not os.path.isdir(ICONSET):
        return
    pngs = sorted(f for f in os.listdir(ICONSET) if f.endswith(".png"))
    check(pngs == sorted(ICONSET_SIZES), f"the icon set has the 10 iconutil files (got {pngs})")
    for name, px in ICONSET_SIZES.items():
        path = os.path.join(ICONSET, name)
        if not os.path.isfile(path):
            check(False, f"{name} exists")
            continue
        im = Image.open(path)
        check(im.size == (px, px), f"{name} is {px} x {px} (got {im.size})")
        check(im.mode in ("RGBA", "LA") or "transparency" in im.info,
              f"{name} has an alpha channel (got {im.mode})")
        alpha = im.convert("RGBA").getchannel("A")
        lo, hi = alpha.getextrema()
        check(lo == 0 and hi == 255, f"{name} is transparent outside the tile and opaque inside")
    with open(os.path.join(ICONSET, "Contents.json"), encoding="utf-8") as f:
        contents = json.load(f)
    listed = sorted(i.get("filename", "") for i in contents.get("images", []))
    check(listed == sorted(ICONSET_SIZES), f"Contents.json lists the 10 files (got {listed})")


check_template("StatusIconTemplate.png", 18)
check_template("StatusIconTemplate@2x.png", 36)
check_iconset()

print(f"test_icons: {checks} checks, {len(failures)} failures")
sys.exit(1 if failures else 0)
