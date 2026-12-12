#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Checks of macos/app/build-app.sh that run without macOS (docs/SPEC.md 11,
# 12.9):
#   - stage_iconset copies exactly the PNGs of the brand kit's
#     AppIcon.appiconset into a fresh AppIcon.iconset (no Contents.json, no
#     leftovers from an earlier run, bytes unchanged: icons are never
#     resized or edited) and prints the count, 10 for the kit;
#   - the kit's file names are the ones iconutil expects;
#   - --help prints the usage and an unknown option fails;
#   - on a system other than macOS the script stops with a clear message
#     before compiling anything;
#   - the bundle gets the menu bar template images from Resources/.
#
# Usage: macos/packaging/tests/test-app-build.sh

set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$HERE/../../.." && pwd)"
BUILD_APP="$REPO_ROOT/macos/app/build-app.sh"
KIT="$REPO_ROOT/EtherAudio-Brand-Kit/AppIcon.appiconset"

func="$(sed -n '/^stage_iconset() {$/,/^}$/p' "$BUILD_APP")"
[ -n "$func" ] || { echo "FAIL: stage_iconset not found in build-app.sh" >&2; exit 1; }
eval "$func"

failures=0
checks=0

# check NAME CONDITION_STATUS MESSAGE: CONDITION_STATUS is 0 for pass.
check() {
    checks=$((checks + 1))
    if [ "$2" -ne 0 ]; then
        failures=$((failures + 1))
        echo "FAIL [$1]: $3"
    fi
}

# ok CMD...: prints 0 when CMD succeeds, else 1 (for check).
ok() {
    if "$@"; then echo 0; else echo 1; fi
}

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

# --- stage_iconset on a fixture ----------------------------------------------------

mkdir -p "$TMP/src.appiconset"
printf 'a' > "$TMP/src.appiconset/icon_16x16.png"
printf 'bb' > "$TMP/src.appiconset/icon_16x16@2x.png"
printf '{}' > "$TMP/src.appiconset/Contents.json"
printf 'x' > "$TMP/src.appiconset/notes.txt"
mkdir -p "$TMP/out.iconset"
printf 'old' > "$TMP/out.iconset/stale.png"

n="$(stage_iconset "$TMP/src.appiconset" "$TMP/out.iconset")"
check "fixture count" "$(ok [ "$n" = "2" ])" "expected 2, got '$n'"
check "no Contents.json" "$(ok [ ! -e "$TMP/out.iconset/Contents.json" ])" "Contents.json was copied"
check "no other files" "$(ok [ ! -e "$TMP/out.iconset/notes.txt" ])" "notes.txt was copied"
check "stale removed" "$(ok [ ! -e "$TMP/out.iconset/stale.png" ])" "an old file survived"
check "bytes kept" "$(ok cmp -s "$TMP/src.appiconset/icon_16x16@2x.png" "$TMP/out.iconset/icon_16x16@2x.png")" \
    "PNG content changed"

mkdir -p "$TMP/empty.appiconset"
n="$(stage_iconset "$TMP/empty.appiconset" "$TMP/empty.iconset")"
check "empty set" "$(ok [ "$n" = "0" ])" "expected 0, got '$n'"

# --- The brand kit ---------------------------------------------------------------

if [ -d "$KIT" ]; then
    n="$(stage_iconset "$KIT" "$TMP/AppIcon.iconset")"
    check "kit count" "$(ok [ "$n" = "10" ])" "expected 10 PNGs, got '$n'"
    for size in 16 32 128 256 512; do
        for f in "icon_${size}x${size}.png" "icon_${size}x${size}@2x.png"; do
            check "kit $f" "$(ok [ -f "$TMP/AppIcon.iconset/$f" ])" "$f missing (iconutil name)"
            check "kit $f same bytes" "$(ok cmp -s "$KIT/$f" "$TMP/AppIcon.iconset/$f")" \
                "$f differs from the kit"
        done
    done
    check "kit no Contents.json" "$(ok [ ! -e "$TMP/AppIcon.iconset/Contents.json" ])" \
        "Contents.json copied from the kit"
else
    echo "note: $KIT not found; kit checks skipped"
fi

# --- Command line -----------------------------------------------------------------

set +e
out="$(/bin/bash "$BUILD_APP" --help 2>&1)"; rc=$?
set -e
check "--help status" "$rc" "--help exited $rc"
case "$out" in
    *"--warnings-as-errors"*"--no-sign"*|*"--no-sign"*"--warnings-as-errors"*) rc=0 ;;
    *) rc=1 ;;
esac
check "--help text" "$rc" "usage lacks --no-sign or --warnings-as-errors: $out"

set +e
out="$(/bin/bash "$BUILD_APP" --frobnicate 2>&1)"; rc=$?
set -e
check "unknown option" "$(ok [ "$rc" -ne 0 ])" "unknown option accepted"

if [ "$(uname -s)" != "Darwin" ]; then
    set +e
    out="$(/bin/bash "$BUILD_APP" --output "$TMP/build" 2>&1)"; rc=$?
    set -e
    check "non-macOS refuses" "$(ok [ "$rc" -ne 0 ])" "build-app.sh did not stop on $(uname -s)"
    case "$out" in *"only be built on macOS"*) rc=0 ;; *) rc=1 ;; esac
    check "non-macOS message" "$rc" "unexpected message: $out"
    check "non-macOS no bundle" "$(ok [ ! -e "$TMP/build/EtherAudio.app" ])" "a bundle was created"
fi

# --- Resources --------------------------------------------------------------------

for icon in StatusIconTemplate.png StatusIconTemplate@2x.png; do
    check "resource $icon" "$(ok [ -f "$REPO_ROOT/macos/app/Resources/$icon" ])" "missing"
    check "build-app copies $icon" "$(ok grep -q "$icon" "$BUILD_APP")" "not referenced"
done
check "iconutil used" "$(ok grep -q 'iconutil -c icns' "$BUILD_APP")" \
    "build-app.sh does not run iconutil -c icns"
check "AppIcon.icns in Resources" "$(ok grep -q 'Contents/Resources/AppIcon.icns' "$BUILD_APP")" \
    "AppIcon.icns not placed in Resources"

echo "test-app-build: $checks checks, $failures failures"
[ "$failures" -eq 0 ]
