#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Checks of macos/app/build-app.sh (docs/SPEC.md 11, 12.9). Any system:
#   - stage_iconset copies exactly the PNGs of the icon package's
#     AppIcon.appiconset into a fresh AppIcon.iconset (no Contents.json, no
#     leftovers from an earlier run, bytes unchanged: icons are never
#     resized or edited) and prints the count, 10 for the package;
#   - the package's file names are the ones iconutil expects;
#   - find_actool honours ACTOOL (ACTOOL=none means no actool);
#   - --help prints the usage and an unknown option fails;
#   - on a system other than macOS the script stops with a clear message
#     before compiling anything;
#   - the bundle gets the menu bar template images from Resources/;
#   - the old brand kit, EtherAudio-Brand-Kit/, is gone.
# macOS only:
#   - with actool (Xcode 26 or later), compile_icon turns EtherAudio.icon
#     into Assets.car, AppIcon.icns (10 sizes) and a partial Info.plist with
#     CFBundleIconName = AppIcon, also from a relative path; a failing actool
#     makes it return non-zero;
#   - the committed README icon, docs/images/app-icon-256.png, is byte for
#     byte the 256 px member of that AppIcon.icns (else run
#     macos/app/make-readme-icon.sh; a newer Xcode can also change it);
#   - a real build (arm64, debug, unsigned, a few seconds) gives an app
#     with Assets.car, AppIcon.icns, CFBundleIconFile and CFBundleIconName
#     = AppIcon when actool is available, and with ACTOOL=none an app with
#     only the iconutil AppIcon.icns, no CFBundleIconName, and a note;
#     build-app.sh has Launch Services forget the built app right after it
#     is made and again when it is done (lsregister -u, a stand-in here).
#     EA_TEST_SKIP_APP_BUILD=1 skips the two builds. Every app is built in
#     a temporary folder, which is deleted at the end (bundles.sh).
#
# Usage: macos/packaging/tests/test-app-build.sh

set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$HERE/../../.." && pwd)"
BUILD_APP="$REPO_ROOT/macos/app/build-app.sh"
PACKAGE="$REPO_ROOT/EtherAudio-Icon-Package"
KIT="$PACKAGE/AppIcon.appiconset"

for name in stage_iconset find_actool compile_icon; do
    func="$(sed -n "/^$name() {\$/,/^}\$/p" "$BUILD_APP")"
    [ -n "$func" ] || { echo "FAIL: $name not found in build-app.sh" >&2; exit 1; }
    eval "$func"
done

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
# App bundles only in here; Launch Services forgets them before it goes.
# shellcheck source=SCRIPTDIR/bundles.sh
. "$HERE/bundles.sh"
trap 'remove_test_dir "$TMP"' EXIT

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

# --- The icon package ------------------------------------------------------------

check "old brand kit gone" "$(ok [ ! -e "$REPO_ROOT/EtherAudio-Brand-Kit" ])" \
    "EtherAudio-Brand-Kit/ still exists"
check "icon package .icon" "$(ok [ -f "$PACKAGE/EtherAudio.icon/icon.json" ])" \
    "EtherAudio-Icon-Package/EtherAudio.icon/icon.json missing"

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
    echo "note: $KIT not found; icon set checks skipped"
fi

# --- find_actool ------------------------------------------------------------------

check "ACTOOL=none" "$(ok [ -z "$(ACTOOL=none find_actool)" ])" "ACTOOL=none still found an actool"
check "ACTOOL=path" "$(ok [ "$(ACTOOL=/opt/x/actool find_actool)" = "/opt/x/actool" ])" \
    "ACTOOL was not used"

# --- compile_icon with the real actool (macOS with Xcode 26 or later) -------------

REAL_ACTOOL=""
if [ "$(uname -s)" = "Darwin" ]; then
    REAL_ACTOOL="$(ACTOOL='' find_actool)"
fi
if [ -n "$REAL_ACTOOL" ] && [ -d "$PACKAGE/EtherAudio.icon" ]; then
    if compile_icon "$REAL_ACTOOL" "$PACKAGE/EtherAudio.icon" AppIcon "$TMP/icon" 15.0 2>"$TMP/icon.log"; then
        rc=0
    else
        rc=1
        cat "$TMP/icon.log"
    fi
    check "actool compiles EtherAudio.icon" "$rc" "compile_icon failed"
    check "actool Assets.car" "$(ok [ -s "$TMP/icon/out/Assets.car" ])" "no Assets.car"
    check "actool AppIcon.icns" "$(ok [ -s "$TMP/icon/out/AppIcon.icns" ])" "no AppIcon.icns"
    check "actool CFBundleIconName" \
        "$(ok [ "$(plutil -extract CFBundleIconName raw "$TMP/icon/partial.plist" 2>/dev/null)" = "AppIcon" ])" \
        "partial Info.plist lacks CFBundleIconName = AppIcon"
    check "actool CFBundleIconFile" \
        "$(ok [ "$(plutil -extract CFBundleIconFile raw "$TMP/icon/partial.plist" 2>/dev/null)" = "AppIcon" ])" \
        "partial Info.plist lacks CFBundleIconFile = AppIcon"
    check "the .icon copy is unchanged" "$(ok diff -r "$PACKAGE/EtherAudio.icon" "$TMP/icon/src/AppIcon.icon")" \
        "the staged AppIcon.icon differs from EtherAudio.icon"
    if iconutil -c iconset -o "$TMP/icon/members.iconset" "$TMP/icon/out/AppIcon.icns" 2>/dev/null; then
        n="$(find "$TMP/icon/members.iconset" -name 'icon_*.png' | wc -l | tr -d ' ')"
    else
        n=0
    fi
    check "actool icns has 10 sizes" "$(ok [ "$n" = "10" ])" "expected 10 members, got $n"
    check "README icon is current" \
        "$(ok cmp -s "$TMP/icon/members.iconset/icon_128x128@2x.png" "$REPO_ROOT/docs/images/app-icon-256.png")" \
        "docs/images/app-icon-256.png is not what actool makes now: run macos/app/make-readme-icon.sh and commit it"
    # A relative work directory (actool itself needs absolute paths).
    if (cd "$TMP" && compile_icon "$REAL_ACTOOL" "$PACKAGE/EtherAudio.icon" AppIcon rel 15.0 2>/dev/null); then
        rc=0
    else
        rc=1
    fi
    check "compile_icon relative path" "$rc" "compile_icon failed with a relative work directory"
    check "relative path output" "$(ok [ -s "$TMP/rel/out/Assets.car" ])" "no Assets.car in $TMP/rel/out"
    if compile_icon /usr/bin/false "$PACKAGE/EtherAudio.icon" AppIcon "$TMP/bad" 15.0 2>/dev/null; then
        rc=1
    else
        rc=0
    fi
    check "failing actool" "$rc" "compile_icon succeeded with a failing actool"
else
    echo "note: no actool (Xcode 26 or later) or not macOS; actool checks skipped"
fi

# --- A real build (macOS) --------------------------------------------------------

if [ "$(uname -s)" = "Darwin" ] && [ "${EA_TEST_SKIP_APP_BUILD:-0}" != "1" ]; then
    # A stand-in for lsregister records what build-app.sh asks of Launch
    # Services (the test folder's trap has the real one forget the bundles).
    printf '#!/bin/bash\necho "$*" >> "%s"\n' "$TMP/lsregister.calls" > "$TMP/lsregister"
    chmod 755 "$TMP/lsregister"
    : > "$TMP/lsregister.calls"
    if [ -n "$REAL_ACTOOL" ]; then
        if EA_LSREGISTER="$TMP/lsregister" /bin/bash "$BUILD_APP" --arch arm64 --debug --no-sign --output "$TMP/build" \
            >"$TMP/build.log" 2>&1; then
            rc=0
        else
            rc=1
            cat "$TMP/build.log"
        fi
        check "build with actool" "$rc" "build-app.sh failed"
        check "Launch Services forgets the built app, when made and when done" \
            "$(ok [ "$(grep -cxF -- "-u $TMP/build/EtherAudio.app" "$TMP/lsregister.calls")" -eq 2 ])" \
            "lsregister calls: $(cat "$TMP/lsregister.calls")"
        check "Launch Services: nothing but -u" "$(ok [ -z "$(grep -v '^-u ' "$TMP/lsregister.calls" || true)" ])" \
            "lsregister calls: $(cat "$TMP/lsregister.calls")"
        res="$TMP/build/EtherAudio.app/Contents/Resources"
        plist="$TMP/build/EtherAudio.app/Contents/Info.plist"
        check "built app Assets.car" "$(ok [ -s "$res/Assets.car" ])" "no Assets.car in the built app"
        check "built app AppIcon.icns" "$(ok [ -s "$res/AppIcon.icns" ])" "no AppIcon.icns in the built app"
        check "built app CFBundleIconName" \
            "$(ok [ "$(plutil -extract CFBundleIconName raw "$plist" 2>/dev/null)" = "AppIcon" ])" \
            "the built app's Info.plist lacks CFBundleIconName = AppIcon"
        check "built app CFBundleIconFile" \
            "$(ok [ "$(plutil -extract CFBundleIconFile raw "$plist" 2>/dev/null)" = "AppIcon" ])" \
            "the built app's Info.plist lacks CFBundleIconFile = AppIcon"
        check "built app Info.plist valid" "$(ok plutil -lint -s "$plist")" "Info.plist does not lint"
    fi
    if ACTOOL=none /bin/bash "$BUILD_APP" --arch arm64 --debug --no-sign --output "$TMP/build-fallback" \
        >"$TMP/build-fallback.log" 2>&1; then
        rc=0
    else
        rc=1
        cat "$TMP/build-fallback.log"
    fi
    check "fallback build" "$rc" "build-app.sh with ACTOOL=none failed"
    res="$TMP/build-fallback/EtherAudio.app/Contents/Resources"
    plist="$TMP/build-fallback/EtherAudio.app/Contents/Info.plist"
    check "fallback AppIcon.icns" "$(ok [ -s "$res/AppIcon.icns" ])" "no AppIcon.icns"
    check "fallback no Assets.car" "$(ok [ ! -e "$res/Assets.car" ])" "Assets.car without actool"
    check "fallback no CFBundleIconName" \
        "$(ok [ -z "$(plutil -extract CFBundleIconName raw "$plist" 2>/dev/null)" ])" \
        "CFBundleIconName set without actool"
    check "fallback note" "$(ok grep -q 'note: actool not found' "$TMP/build-fallback.log")" \
        "no note about the missing actool"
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
check "iconutil fallback" "$(ok grep -q 'iconutil -c icns' "$BUILD_APP")" \
    "build-app.sh does not run iconutil -c icns"
# shellcheck disable=SC2016 # a literal $min in build-app.sh
check "actool for macOS 15" "$(ok grep -q -- '--minimum-deployment-target "$min"' "$BUILD_APP")" \
    "build-app.sh does not pass the deployment target to actool"
check "AppIcon.icns in Resources" "$(ok grep -q 'RES_DIR/AppIcon.icns' "$BUILD_APP")" \
    "AppIcon.icns not placed in Resources"

echo "test-app-build: $checks checks, $failures failures"
[ "$failures" -eq 0 ]
