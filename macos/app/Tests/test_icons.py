#!/usr/bin/env python3
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
"""Icon checks for EtherAudio.app (docs/SPEC.md 12.9, 13.9).

- Resources/StatusIconTemplate.png (18 x 18) and @2x (36 x 36) are template
  images: RGBA, every pixel black (RGB 0), the shape only in the alpha
  channel, with both transparent and opaque pixels.
- EtherAudio-Icon-Package/AppIcon.appiconset has the 10 iconutil sizes, each
  PNG with the stated pixel size and an alpha channel, full-bleed (every
  pixel opaque: the package leaves the rounded shape to macOS and actool),
  and Contents.json lists exactly those files.
- The package has the Icon Composer file EtherAudio.icon (icon.json names
  layer images that exist in its Assets folder), the transparent foreground
  and the opaque background layers, the full-bleed 1024 px master, the
  wordmark, the lockup and brand-guide.md, and none of the files that were
  not to be imported (brand-guide-old.md, README.md, .DS_Store).
- The old brand kit, EtherAudio-Brand-Kit/, is gone.
- docs/images/app-icon-256.png, the README icon (made by
  make-readme-icon.sh from actool's AppIcon.icns), is 256 x 256 RGBA with
  transparent corners (the rounded tile, not the full-bleed square) and an
  opaque centre, and README.md shows it, not a PNG from the icon package.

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
PACKAGE = os.path.join(REPO, "EtherAudio-Icon-Package")
ICONSET = os.path.join(PACKAGE, "AppIcon.appiconset")
OLD_KIT = os.path.join(REPO, "EtherAudio-Brand-Kit")
README_ICON = os.path.join(REPO, "docs", "images", "app-icon-256.png")
README = os.path.join(REPO, "README.md")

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
        check(lo == 255 and hi == 255, f"{name} is full-bleed: every pixel opaque (alpha {lo}..{hi})")
    with open(os.path.join(ICONSET, "Contents.json"), encoding="utf-8") as f:
        contents = json.load(f)
    listed = sorted(i.get("filename", "") for i in contents.get("images", []))
    check(listed == sorted(ICONSET_SIZES), f"Contents.json lists the 10 files (got {listed})")


def check_package():
    check(not os.path.exists(OLD_KIT), "the old brand kit EtherAudio-Brand-Kit/ is gone")
    check(os.path.isdir(PACKAGE), f"{PACKAGE} exists")
    if not os.path.isdir(PACKAGE):
        return
    for name in ("brand-guide.md", "wordmark.svg", "horizontal-lockup.svg",
                 "braided-foreground.png", "icon-background.png", "app-icon-1024.png",
                 "EtherAudio.icon/icon.json"):
        check(os.path.isfile(os.path.join(PACKAGE, name)), f"the icon package has {name}")
    for name in ("brand-guide-old.md", "README.md", ".DS_Store"):
        check(not os.path.exists(os.path.join(PACKAGE, name)), f"{name} was not imported")
    for dirpath, _dirs, files in os.walk(PACKAGE):
        check(".DS_Store" not in files, f"no .DS_Store in {dirpath}")
    # Icon Composer file: every layer image named in icon.json is in Assets/.
    icon_json = os.path.join(PACKAGE, "EtherAudio.icon", "icon.json")
    if os.path.isfile(icon_json):
        with open(icon_json, encoding="utf-8") as f:
            icon = json.load(f)
        layers = [layer for group in icon.get("groups", []) for layer in group.get("layers", [])]
        names = [layer.get("image-name", "") for layer in layers]
        check(names == ["braided-foreground.png"], f"EtherAudio.icon has the braid layer (got {names})")
        for n in names:
            check(os.path.isfile(os.path.join(PACKAGE, "EtherAudio.icon", "Assets", n)),
                  f"EtherAudio.icon/Assets/{n} exists")
        check("fill" in icon, "EtherAudio.icon has a background fill")
    # The layers and the master: 1024 px; foreground transparent at the
    # corners, background and master opaque everywhere.
    for name, opaque in (("braided-foreground.png", False), ("icon-background.png", True),
                         ("app-icon-1024.png", True)):
        path = os.path.join(PACKAGE, name)
        if not os.path.isfile(path):
            continue
        im = Image.open(path)
        check(im.size == (1024, 1024), f"{name} is 1024 x 1024 (got {im.size})")
        alpha = im.convert("RGBA").getchannel("A")
        lo, _hi = alpha.getextrema()
        if opaque:
            check(lo == 255, f"{name} is opaque everywhere (full-bleed)")
        else:
            check(alpha.getpixel((0, 0)) == 0 and alpha.getpixel((1023, 1023)) == 0,
                  f"{name} is transparent at the corners")
    fg = os.path.join(PACKAGE, "braided-foreground.png")
    fg_icon = os.path.join(PACKAGE, "EtherAudio.icon", "Assets", "braided-foreground.png")
    if os.path.isfile(fg) and os.path.isfile(fg_icon):
        with open(fg, "rb") as a, open(fg_icon, "rb") as b:
            check(a.read() == b.read(), "braided-foreground.png is the same file as the .icon layer")
    master = os.path.join(PACKAGE, "app-icon-1024.png")
    biggest = os.path.join(ICONSET, "icon_512x512@2x.png")
    if os.path.isfile(master) and os.path.isfile(biggest):
        with open(master, "rb") as a, open(biggest, "rb") as b:
            check(a.read() == b.read(), "app-icon-1024.png is the icon set's 1024 px file")


def check_readme_icon():
    check(os.path.isfile(README_ICON), "docs/images/app-icon-256.png exists (macos/app/make-readme-icon.sh)")
    if os.path.isfile(README_ICON):
        im = Image.open(README_ICON)
        check(im.size == (256, 256), f"app-icon-256.png is 256 x 256 (got {im.size})")
        check(im.mode == "RGBA", f"app-icon-256.png is RGBA (got {im.mode})")
        alpha = im.convert("RGBA").getchannel("A")
        corners = [alpha.getpixel(p) for p in ((0, 0), (255, 0), (0, 255), (255, 255))]
        check(corners == [0, 0, 0, 0],
              f"app-icon-256.png has transparent corners: the rounded icon, not the square (got {corners})")
        check(alpha.getpixel((128, 128)) == 255, "app-icon-256.png is opaque in the centre")
    with open(README, encoding="utf-8") as f:
        first = f.readline()
    check('src="docs/images/app-icon-256.png"' in first, "README.md shows docs/images/app-icon-256.png at the top")
    with open(README, encoding="utf-8") as f:
        text = f.read()
    check("AppIcon.appiconset/" not in text and "app-icon-1024.png" not in text,
          "README.md does not show a full-bleed square from the icon package")


check_template("StatusIconTemplate.png", 18)
check_template("StatusIconTemplate@2x.png", 36)
check_iconset()
check_package()
check_readme_icon()

print(f"test_icons: {checks} checks, {len(failures)} failures")
sys.exit(1 if failures else 0)
