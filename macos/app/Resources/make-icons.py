#!/usr/bin/env python3
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
"""Draws the menu bar template images of EtherAudio.app (docs/SPEC.md 12.9).

StatusIconTemplate.png (18 x 18) and StatusIconTemplate@2x.png (36 x 36):
the braid of the icon package as a template image, black with alpha only, so
macOS tints it for light and dark menu bars. The braid is a lemniscate (a
figure eight lying down) drawn as two crossing ribbons: the ribbon that
passes over at the crossing is drawn last, after a gap has been cut into the
ribbon below it, which suggests over-under. Stroke 1.6 pt.

The curve is the lemniscate of Gerono, x = A cos t, y = B sin t cos t, which
crosses itself at the centre for t = pi/2 and t = 3pi/2.

Run by hand (Python 3 with Pillow) and commit the output together with this
script. The app build only copies the PNGs:

    python3 macos/app/Resources/make-icons.py
"""

import math
import os
import sys

try:
    from PIL import Image, ImageDraw
except ImportError:  # pragma: no cover
    sys.exit("make-icons.py needs Pillow: python3 -m pip install Pillow")

HERE = os.path.dirname(os.path.abspath(__file__))

POINTS = 18          # icon size in points
STROKE_PT = 1.6      # ribbon width in points
GAP_PT = 1.0         # clear space each side of the upper ribbon at the crossing
HALF_WIDTH_PT = 7.6  # A: half the width of the figure eight
HEIGHT_PT = 9.6      # 2 * B / 2: total height of the figure eight (|y| <= B / 2)
SUPERSAMPLE = 8      # drawn this many times larger, then reduced (antialiasing)
STEPS = 720          # segments along the whole curve

# The upper ribbon passes the crossing around t = pi/2; it is drawn from
# OVER_START to OVER_END. The gap is cut only around the crossing itself
# (CUT_HALF), so the ends of the upper ribbon join the rest of the curve
# without a notch.
OVER_HALF = 0.75
CUT_HALF = 0.35


def curve(t, scale):
    """Point of the lemniscate at parameter t, in pixels of the canvas."""
    a = HALF_WIDTH_PT * scale
    b = HEIGHT_PT * scale  # y = b sin t cos t ranges over [-b/2, b/2]
    centre = POINTS * scale / 2.0
    return (centre + a * math.cos(t), centre - b * math.sin(t) * math.cos(t))


def polyline(t0, t1, scale):
    n = max(2, int(STEPS * (t1 - t0) / (2 * math.pi)))
    return [curve(t0 + (t1 - t0) * i / n, scale) for i in range(n + 1)]


def stroke(draw, points, width, fill):
    """A round-capped, round-joined polyline."""
    draw.line(points, fill=fill, width=int(round(width)), joint="curve")
    r = width / 2.0
    for x, y in (points[0], points[-1]):
        draw.ellipse((x - r, y - r, x + r, y + r), fill=fill)


def render(scale):
    """Returns the template image at `scale` pixels per point."""
    big = scale * SUPERSAMPLE
    size = POINTS * big
    # Draw coverage into an 8-bit mask; the image is black with this alpha.
    mask = Image.new("L", (size, size), 0)
    draw = ImageDraw.Draw(mask)
    width = STROKE_PT * big
    mid = math.pi / 2

    # Lower ribbon: the whole curve except the upper ribbon's part.
    under = polyline(mid + OVER_HALF, mid - OVER_HALF + 2 * math.pi, big)
    stroke(draw, under, width, 255)
    # Cut the gap: clear a band along the upper ribbon at the crossing.
    cut = polyline(mid - CUT_HALF, mid + CUT_HALF, big)
    stroke(draw, cut, width + 2 * GAP_PT * big, 0)
    # Upper ribbon.
    over = polyline(mid - OVER_HALF, mid + OVER_HALF, big)
    stroke(draw, over, width, 255)

    alpha = mask.resize((POINTS * scale, POINTS * scale), Image.LANCZOS)
    image = Image.new("RGBA", alpha.size, (0, 0, 0, 0))
    image.putalpha(alpha)
    return image


def main():
    for scale, name in ((1, "StatusIconTemplate.png"), (2, "StatusIconTemplate@2x.png")):
        path = os.path.join(HERE, name)
        render(scale).save(path, optimize=True)
        print("wrote", path)


if __name__ == "__main__":
    main()
