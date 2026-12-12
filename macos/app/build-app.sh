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
#
# Requires macOS 15+ with the Xcode command line tools (Swift 5.9+).
#
# Usage: macos/app/build-app.sh [options]
#   --output DIR     where to put EtherAudio.app (default: macos/app/build)
#   --arch ARCHS     "universal" (default), "arm64" or "x86_64"
#   --debug          build without optimisation, with debug info
#   --sign ID        codesign identity (default "-": ad-hoc)
#   --no-sign        leave the bundle unsigned (the packaging script signs)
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

usage() {
    sed -n '/^# Usage:/,/^# Environment:/p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
}

die() {
    echo "build-app: error: $*" >&2
    exit 1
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
    # OPT_FLAGS is intentionally word-split.
    # shellcheck disable=SC2086
    "$SWIFTC_CMD" \
        -module-name "$APP_NAME" \
        -parse-as-library \
        -swift-version 5 \
        -target "$target" \
        -sdk "$SDK_PATH" \
        $OPT_FLAGS \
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
