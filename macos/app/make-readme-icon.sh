#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Makes docs/images/app-icon-256.png, the icon at the top of README.md
# (docs/SPEC.md 12.9). The icon package's PNGs are full-bleed squares, and
# Markdown viewers such as GitHub cannot round an image with CSS, so the
# README shows the rounded icon that Apple's actool renders for macOS 15:
# EtherAudio.icon is compiled exactly as build-app.sh compiles the app icon
# (its compile_icon function is reused, not copied), and the 256 px member
# of the resulting AppIcon.icns (icon_128x128@2x.png) is taken out with
# `iconutil -c iconset`, unchanged. Nothing is drawn or resized here.
#
# Run by hand on a Mac with Xcode 26 or later when EtherAudio-Icon-Package/
# changes, then commit the output. Without actool it stops: the iconutil
# fallback would only give the square again.
# macos/packaging/tests/test-app-build.sh checks that the committed file
# matches what actool makes now.
#
# Usage: macos/app/make-readme-icon.sh

set -euo pipefail

APP_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$APP_DIR/../.." && pwd)"
BUILD_APP="$APP_DIR/build-app.sh"
ICON_SRC="$REPO_ROOT/EtherAudio-Icon-Package/EtherAudio.icon"
OUT="$REPO_ROOT/docs/images/app-icon-256.png"

die() { echo "error: $*" >&2; exit 1; }

[ "$(uname -s)" = "Darwin" ] || die "this script needs macOS (actool and iconutil)"
[ -d "$ICON_SRC" ] || die "$ICON_SRC not found"

for name in find_actool compile_icon; do
    func="$(sed -n "/^$name() {\$/,/^}\$/p" "$BUILD_APP")"
    [ -n "$func" ] || die "$name not found in $BUILD_APP"
    eval "$func"
done
MIN_MACOS="$(sed -n 's/^MIN_MACOS="\([0-9.]*\)"$/\1/p' "$BUILD_APP")"
[ -n "$MIN_MACOS" ] || die "MIN_MACOS not found in $BUILD_APP"

ACTOOL_PATH="$(find_actool)"
[ -n "$ACTOOL_PATH" ] || die "actool not found: install Xcode 26 or later (the command line tools alone have no actool)"

WORK="$(mktemp -d "${TMPDIR:-/tmp}/etheraudio-readme-icon.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

compile_icon "$ACTOOL_PATH" "$ICON_SRC" AppIcon "$WORK/icon" "$MIN_MACOS" \
    || die "actool could not compile $ICON_SRC (Xcode 26 or later is needed for .icon files)"
iconutil -c iconset -o "$WORK/AppIcon.iconset" "$WORK/icon/out/AppIcon.icns" \
    || die "iconutil could not open the AppIcon.icns that actool made"
SRC="$WORK/AppIcon.iconset/icon_128x128@2x.png"
[ -s "$SRC" ] || die "AppIcon.icns has no icon_128x128@2x.png"
w="$(sips -g pixelWidth "$SRC" | awk '/pixelWidth/ {print $2}')"
h="$(sips -g pixelHeight "$SRC" | awk '/pixelHeight/ {print $2}')"
[ "$w" = 256 ] && [ "$h" = 256 ] || die "icon_128x128@2x.png is ${w}x${h}, expected 256x256"

mkdir -p "$(dirname "$OUT")"
cp "$SRC" "$OUT"
echo "docs/images/app-icon-256.png: 256x256, $(wc -c < "$OUT" | tr -d ' ') bytes (actool, macOS $MIN_MACOS and later)"
