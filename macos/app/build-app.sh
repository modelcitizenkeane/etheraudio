#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Builds EtherAudio.app (menu bar app, docs/SPEC.md section 10) with swiftc
# only: no Xcode project, no Swift packages. Compiles one slice per
# architecture (arm64-apple-macos15.0, x86_64-apple-macos15.0), merges them
# with lipo and assembles the bundle:
#
#   EtherAudio.app/Contents/Info.plist
#   EtherAudio.app/Contents/PkgInfo
#   EtherAudio.app/Contents/MacOS/EtherAudio
#   EtherAudio.app/Contents/Resources/LICENSE.txt
#   EtherAudio.app/Contents/Resources/AppIcon.icns         (docs/SPEC.md 12.9)
#   EtherAudio.app/Contents/Resources/StatusIconTemplate.png, @2x.png
#
# AppIcon.icns is made with `iconutil -c icns` from the brand kit's
# EtherAudio-Brand-Kit/AppIcon.appiconset: its PNGs (already named as
# iconutil expects) are copied into a temporary AppIcon.iconset directory,
# without Contents.json. The PNGs are never resized or edited. Without the
# brand kit the app is built without an icon (a warning is printed).
# The status item template images come from Resources/ (made by
# Resources/make-icons.py and committed).
#
# Requires macOS 15+ with the Xcode command line tools (Swift 5.9+).
#
# Usage: macos/app/build-app.sh [options]
#   --output DIR     where to put EtherAudio.app (default: macos/app/build)
#   --arch ARCHS     "universal" (default), "arm64" or "x86_64"
#   --debug          build without optimisation, with debug info
#   --sign ID        codesign identity (default "-": ad-hoc)
#   --no-sign        leave the bundle unsigned (the packaging script signs)
#   --warnings-as-errors  pass -warnings-as-errors to swiftc
#   -h, --help       show this help
#
# Environment: SWIFTC overrides the compiler (default: xcrun swiftc).

set -euo pipefail

APP_NAME="EtherAudio"
MIN_MACOS="15.0"
APP_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$APP_DIR/../.." && pwd)"

OUTPUT_DIR="$APP_DIR/build.noindex"
ARCH_MODE="universal"
CONFIGURATION="release"
SIGN_ID="-"
DO_SIGN=1
WARN_FLAGS=""

usage() {
    sed -n '/^# Usage:/,/^# Environment:/p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
}

die() {
    echo "build-app: error: $*" >&2
    exit 1
}

warn() {
    echo "build-app: warning: $*" >&2
}

# stage_iconset SRC DST: copies the PNGs of the asset catalog icon set SRC
# (AppIcon.appiconset) into a fresh iconutil input directory DST
# (AppIcon.iconset), leaving out Contents.json and anything else. Prints the
# number of PNGs copied. Tested by macos/packaging/tests/test-app-build.sh.
stage_iconset() {
    local src="$1" dst="$2" f count=0
    rm -rf "$dst"
    mkdir -p "$dst" || return 1
    for f in "$src"/*.png; do
        [ -f "$f" ] || continue
        cp "$f" "$dst/" || return 1
        count=$((count + 1))
    done
    echo "$count"
}

while [ $# -gt 0 ]; do
    case "$1" in
        --output)
            [ $# -ge 2 ] || die "--output needs a directory"
            OUTPUT_DIR="$2"
            shift 2
            ;;
        --arch)
            [ $# -ge 2 ] || die "--arch needs a value"
            ARCH_MODE="$2"
            shift 2
            ;;
        --debug)
            CONFIGURATION="debug"
            shift
            ;;
        --sign)
            [ $# -ge 2 ] || die "--sign needs an identity"
            SIGN_ID="$2"
            DO_SIGN=1
            shift 2
            ;;
        --no-sign)
            DO_SIGN=0
            shift
            ;;
        --warnings-as-errors)
            WARN_FLAGS="-warnings-as-errors"
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            die "unknown option: $1 (see --help)"
            ;;
    esac
done

case "$ARCH_MODE" in
    universal) ARCHS="arm64 x86_64" ;;
    arm64|x86_64) ARCHS="$ARCH_MODE" ;;
    *) die "--arch must be universal, arm64 or x86_64 (got '$ARCH_MODE')" ;;
esac

[ "$(uname -s)" = "Darwin" ] || die "EtherAudio.app can only be built on macOS"
command -v xcrun >/dev/null 2>&1 || die "xcrun not found; install the Xcode command line tools (xcode-select --install)"

if [ -n "${SWIFTC:-}" ]; then
    SWIFTC_CMD="$SWIFTC"
else
    SWIFTC_CMD="$(xcrun --sdk macosx --find swiftc)" || die "swiftc not found"
fi
SDK_PATH="$(xcrun --sdk macosx --show-sdk-path)" || die "macOS SDK not found"

# Make OUTPUT_DIR absolute (no readlink -f on older macOS).
mkdir -p "$OUTPUT_DIR"
OUTPUT_DIR="$(cd "$OUTPUT_DIR" && pwd)"

OBJ_DIR="$OUTPUT_DIR/obj"
APP_BUNDLE="$OUTPUT_DIR/$APP_NAME.app"

# Collect sources (Sources/*.swift; Tests/ is not part of the app).
SOURCES=()
for f in "$APP_DIR"/Sources/*.swift; do
    [ -f "$f" ] && SOURCES+=("$f")
done
[ "${#SOURCES[@]}" -gt 0 ] || die "no Swift sources found in $APP_DIR/Sources"

if [ "$CONFIGURATION" = "release" ]; then
    OPT_FLAGS="-O -whole-module-optimization"
else
    OPT_FLAGS="-Onone -g -DDEBUG"
fi

echo "==> Building $APP_NAME.app ($CONFIGURATION, $ARCHS) with $("$SWIFTC_CMD" --version 2>&1 | head -n 1)"
rm -rf "$OBJ_DIR"
mkdir -p "$OBJ_DIR"

SLICES=()
for arch in $ARCHS; do
    target="$arch-apple-macos$MIN_MACOS"
    out="$OBJ_DIR/$APP_NAME-$arch"
    echo "--> swiftc -target $target"
    # OPT_FLAGS and WARN_FLAGS are intentionally word-split.
    # shellcheck disable=SC2086
    "$SWIFTC_CMD" \
        -module-name "$APP_NAME" \
        -parse-as-library \
        -swift-version 5 \
        -target "$target" \
        -sdk "$SDK_PATH" \
        $OPT_FLAGS \
        $WARN_FLAGS \
        -framework AppKit \
        -framework WebKit \
        -framework ServiceManagement \
        -o "$out" \
        "${SOURCES[@]}"
    SLICES+=("$out")
done

echo "==> Assembling $APP_BUNDLE"
rm -rf "$APP_BUNDLE"
mkdir -p "$APP_BUNDLE/Contents/MacOS" "$APP_BUNDLE/Contents/Resources"

if [ "${#SLICES[@]}" -gt 1 ]; then
    lipo -create -output "$APP_BUNDLE/Contents/MacOS/$APP_NAME" "${SLICES[@]}"
else
    cp "${SLICES[0]}" "$APP_BUNDLE/Contents/MacOS/$APP_NAME"
fi
chmod 755 "$APP_BUNDLE/Contents/MacOS/$APP_NAME"

cp "$APP_DIR/Info.plist" "$APP_BUNDLE/Contents/Info.plist"
plutil -lint "$APP_BUNDLE/Contents/Info.plist" >/dev/null || die "Info.plist is not a valid property list"
printf 'APPL????' > "$APP_BUNDLE/Contents/PkgInfo"
if [ -f "$REPO_ROOT/LICENSE" ]; then
    cp "$REPO_ROOT/LICENSE" "$APP_BUNDLE/Contents/Resources/LICENSE.txt"
fi

# App icon from the brand kit (SPEC 11, 12.9).
ICONSET_SRC="$REPO_ROOT/EtherAudio-Brand-Kit/AppIcon.appiconset"
if [ -d "$ICONSET_SRC" ]; then
    command -v iconutil >/dev/null 2>&1 || die "iconutil not found (it ships with macOS)"
    ICONSET_TMP="$OBJ_DIR/AppIcon.iconset"
    n_icons="$(stage_iconset "$ICONSET_SRC" "$ICONSET_TMP")" \
        || die "could not copy the icon set into $ICONSET_TMP"
    [ "$n_icons" -eq 10 ] || warn "$ICONSET_SRC has $n_icons PNGs, expected 10"
    iconutil -c icns -o "$APP_BUNDLE/Contents/Resources/AppIcon.icns" "$ICONSET_TMP" \
        || die "iconutil could not build AppIcon.icns from $ICONSET_SRC"
    echo "--> AppIcon.icns from $n_icons PNGs"
else
    warn "$ICONSET_SRC not found; building without an app icon"
fi

# Menu bar template images (Resources/make-icons.py).
for icon in StatusIconTemplate.png StatusIconTemplate@2x.png; do
    if [ -f "$APP_DIR/Resources/$icon" ]; then
        cp "$APP_DIR/Resources/$icon" "$APP_BUNDLE/Contents/Resources/$icon"
    else
        warn "Resources/$icon missing; the menu bar shows the SF Symbol 'infinity' instead"
    fi
done

echo "--> architectures: $(lipo -archs "$APP_BUNDLE/Contents/MacOS/$APP_NAME")"

if [ "$DO_SIGN" -eq 1 ]; then
    echo "==> Signing with identity '$SIGN_ID'"
    if [ "$SIGN_ID" = "-" ]; then
        codesign --force --sign - "$APP_BUNDLE"
    else
        codesign --force --sign "$SIGN_ID" --options runtime --timestamp "$APP_BUNDLE"
    fi
    codesign --verify --strict --verbose=1 "$APP_BUNDLE"
fi

echo "==> Done: $APP_BUNDLE"
