#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Checks the disk image that make-dmg.sh makes (macOS only; on other
# systems it prints a skip line and passes):
#   - a test image made from a stand-in pkg and the icon package icon, in a
#     temporary folder: hdiutil verify, ULFO format, volume name
#     "EtherAudio <version>", exactly the four visible items, the hidden
#     uninstaller copy and volume icon (custom icon flag set), the Read Me
#     filled in (with the Gatekeeper steps), LICENSE.txt and the bundled
#     uninstall.sh and ea-cleanup identical to the repository's, the
#     .command executable
#     and its "no" answer removing nothing;
#   - a second test image made with --notarized: its Read Me has no
#     Gatekeeper workarounds;
#   - a failing hdiutil step shows hdiutil's reason and leaves no image;
#   - the same checks on dist/EtherAudio-<version>.dmg when a build made
#     one, plus its pkg identical to dist/EtherAudio-<version>.pkg. The dist
#     image is skipped (with a note) when it is older than one of the files
#     it is made from, i.e. those were edited after the last build.sh;
#     EA_CHECK_DIST_DMG=1 checks it anyway, EA_CHECK_DIST_DMG=0 never.
# Images are attached read-only with -nobrowse at a temporary mount point
# and always detached. An image that is already open (e.g. double-clicked
# in Finder) is checked where it is and left open. Nothing is installed or
# removed.
#
# Usage: macos/packaging/tests/test-dmg.sh

set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PACKAGING_DIR="$(cd "$HERE/.." && pwd)"
REPO_ROOT="$(cd "$PACKAGING_DIR/../.." && pwd)"
BUILD_SH="$PACKAGING_DIR/build.sh"

if [ "$(uname -s)" != "Darwin" ] || ! command -v hdiutil >/dev/null 2>&1; then
    echo "skipped: the disk image checks need macOS (hdiutil)"
    exit 0
fi

func="$(sed -n '/^workspace_version() {$/,/^}$/p' "$BUILD_SH")"
[ -n "$func" ] || { echo "FAIL: workspace_version not found in build.sh" >&2; exit 1; }
eval "$func"
VERSION="$(workspace_version "$REPO_ROOT/Cargo.toml")"

failures=0
checks=0

fail() {
    failures=$((failures + 1))
    echo "FAIL [$1]: $2"
}

# expect NAME CONDITION-RESULT MESSAGE: counts a check; CONDITION-RESULT is 0 for pass.
expect() {
    checks=$((checks + 1))
    if [ "$2" -ne 0 ]; then
        fail "$1" "$3"
    fi
}

TMP="$(mktemp -d "${TMPDIR:-/tmp}/ea-test-dmg.XXXXXX")"
MNT=""
cleanup() {
    if [ -n "$MNT" ]; then
        hdiutil detach "$MNT" -force -quiet 2>/dev/null || true
    fi
    rm -rf "$TMP"
}
trap cleanup EXIT

# mounted_at DMG: prints where DMG is mounted if it is already attached
# (hdiutil refuses a second attach), else nothing.
mounted_at() {
    local real
    real="$(cd "$(dirname "$1")" && pwd -P)/$(basename "$1")"
    hdiutil info 2>/dev/null | awk -F '\t' -v want="$real" '
        /^=+$/ { cur = ""; next }
        /^image-path[ \t]*: / { cur = $0; sub(/^image-path[ \t]*: /, "", cur); next }
        cur == want && /^\/dev\// && NF >= 3 && $NF != "" { print $NF; exit }'
}

# check_dmg LABEL DMG VERSION PKG_NAME EXPECT_ICON(1/0) GATEKEEPER_STEPS(yes/no/any)
check_dmg() {
    local label="$1" dmg="$2" version="$3" pkg_name="$4" want_icon="$5" gk="$6"
    local rc listing expected volname finfo out mnt own=1

    rc=0; hdiutil verify -quiet "$dmg" >/dev/null 2>&1 || rc=1
    expect "$label: verify" "$rc" "hdiutil verify failed"

    case "$(hdiutil imageinfo "$dmg" 2>/dev/null | sed -n 's/^Format: //p')" in
        ULFO|UDZO) rc=0 ;;
        *) rc=1 ;;
    esac
    expect "$label: format" "$rc" "not a compressed (ULFO or UDZO) image"

    mnt="$(mounted_at "$dmg")"
    if [ -n "$mnt" ]; then
        own=0
        echo "note: $dmg is already open at $mnt; checking it there and leaving it open"
    else
        mnt="$TMP/mnt-$label"
        mkdir -p "$mnt"
        if ! hdiutil attach -quiet -readonly -nobrowse -noautoopen -mountpoint "$mnt" "$dmg" 2>/dev/null; then
            checks=$((checks + 1))
            fail "$label: attach" "could not attach $dmg"
            return
        fi
        MNT="$mnt"
    fi

    volname="$(diskutil info -plist "$mnt" | plutil -extract VolumeName raw -o - - 2>/dev/null || true)"
    rc=0; [ "$volname" = "EtherAudio $version" ] || rc=1
    expect "$label: volume name" "$rc" "got '$volname', expected 'EtherAudio $version'"

    listing="$(cd "$mnt" && find . -maxdepth 1 -not -name '.*' -print | sed 's|^\./||' | LC_ALL=C sort)"
    expected="$(printf '%s\n' "$pkg_name" "LICENSE.txt" "Read Me.txt" "Uninstall EtherAudio.command" | LC_ALL=C sort)"
    rc=0; [ "$listing" = "$expected" ] || rc=1
    expect "$label: visible items" "$rc" "got:
$listing
expected:
$expected"

    rc=0; [ -x "$mnt/Uninstall EtherAudio.command" ] || rc=1
    expect "$label: command executable" "$rc" "Uninstall EtherAudio.command is not executable"
    rc=0; cmp -s "$mnt/Uninstall EtherAudio.command" "$PACKAGING_DIR/dmg/Uninstall EtherAudio.command" || rc=1
    expect "$label: command content" "$rc" "differs from macos/packaging/dmg"
    rc=0; cmp -s "$mnt/.bundled/uninstall.sh" "$PACKAGING_DIR/uninstall.sh" || rc=1
    expect "$label: bundled uninstall.sh" "$rc" "missing or differs from macos/packaging/uninstall.sh"
    rc=0; cmp -s "$mnt/.bundled/ea-cleanup" "$PACKAGING_DIR/scripts/ea-cleanup" || rc=1
    expect "$label: bundled ea-cleanup" "$rc" "missing or differs from macos/packaging/scripts/ea-cleanup"
    rc=0; cmp -s "$mnt/LICENSE.txt" "$REPO_ROOT/LICENSE" || rc=1
    expect "$label: LICENSE.txt" "$rc" "missing or differs from LICENSE"

    rc=0
    grep -q "^EtherAudio $version\$" "$mnt/Read Me.txt" || rc=1
    grep -qF "$pkg_name" "$mnt/Read Me.txt" || rc=1
    grep -qF "Uninstall EtherAudio" "$mnt/Read Me.txt" || rc=1
    expect "$label: Read Me filled in" "$rc" "version, pkg name or uninstall step missing"
    case "$gk" in
        yes)
            rc=0
            grep -qF "not yet signed and notarized" "$mnt/Read Me.txt" || rc=1
            grep -qF "sudo installer -target / -pkg" "$mnt/Read Me.txt" || rc=1
            grep -qxF "   Then drag $pkg_name" "$mnt/Read Me.txt" || rc=1
            expect "$label: Read Me Gatekeeper steps" "$rc" "the not-notarized section is missing or incomplete"
            ;;
        no)
            rc=0
            grep -qF "not yet signed" "$mnt/Read Me.txt" && rc=1
            grep -qF "sudo installer" "$mnt/Read Me.txt" && rc=1
            grep -qF "NOT OPENED" "$mnt/Read Me.txt" && rc=1
            expect "$label: Read Me without Gatekeeper steps" "$rc" "a notarized build's Read Me still has the not-notarized section"
            ;;
    esac
    if [ -n "${DIST_PKG_FOR_CMP:-}" ]; then
        rc=0; cmp -s "$mnt/$pkg_name" "$DIST_PKG_FOR_CMP" || rc=1
        expect "$label: pkg" "$rc" "the pkg on the image differs from $DIST_PKG_FOR_CMP (an image from an older build?)"
    fi
    rc=0
    grep -q '@[A-Z_]*@' "$mnt/Read Me.txt" && rc=1
    grep -q '^#' "$mnt/Read Me.txt" && rc=1
    LC_ALL=C grep -q $'\xe2\x80\x94' "$mnt/Read Me.txt" && rc=1
    expect "$label: Read Me clean" "$rc" "placeholder, template comment or em dash left"

    if [ "$want_icon" -eq 1 ]; then
        rc=0; [ -s "$mnt/.VolumeIcon.icns" ] || rc=1
        expect "$label: volume icon file" "$rc" ".VolumeIcon.icns missing"
        finfo="$(xattr -px com.apple.FinderInfo "$mnt" 2>/dev/null | tr -d ' \n' || true)"
        case "$finfo" in
            # byte 8 = 0x04: kHasCustomIcon
            ????????????????04*) rc=0 ;;
            *) rc=1 ;;
        esac
        expect "$label: custom icon flag" "$rc" "FinderInfo of the volume root is '$finfo'"
    fi

    # Answering "no" to the first question (or EtherAudio not installed on
    # this Mac) must end without running anything.
    out="$(printf 'n\n\n\n' | /bin/bash "$mnt/Uninstall EtherAudio.command" 2>&1 || true)"
    case "$out" in
        *"Nothing was removed."*|*"is not installed on this Mac"*) rc=0 ;;
        *) rc=1 ;;
    esac
    expect "$label: command answers no" "$rc" "unexpected output:
$out"
    case "$out" in
        *"Nothing was removed."*)
            rc=0
            case "$out" in *"menu bar app"*"audio device"*"engine"*"Core Audio restarts"*) ;; *) rc=1 ;; esac
            expect "$label: command explains" "$rc" "does not list what it removes"
            ;;
    esac

    if [ "$own" -eq 1 ]; then
        hdiutil detach "$mnt" -quiet 2>/dev/null || hdiutil detach "$mnt" -force -quiet
        MNT=""
    fi
}

# --- Test image from a stand-in pkg -----------------------------------------------

TEST_VERSION="9.8.7-test.1"
TEST_PKG="$TMP/EtherAudio-$TEST_VERSION.pkg"
printf 'stand-in for the installer\n' > "$TEST_PKG"

ICON_ARGS=()
want_icon=0
if command -v iconutil >/dev/null 2>&1; then
    mkdir -p "$TMP/AppIcon.iconset"
    cp "$REPO_ROOT/EtherAudio-Icon-Package/AppIcon.appiconset/"icon_*.png "$TMP/AppIcon.iconset/"
    if iconutil -c icns -o "$TMP/AppIcon.icns" "$TMP/AppIcon.iconset" 2>/dev/null; then
        ICON_ARGS=(--icon "$TMP/AppIcon.icns")
        want_icon=1
    fi
fi
[ "$want_icon" -eq 1 ] || echo "note: iconutil unavailable, test image made without a volume icon"

if /bin/bash "$PACKAGING_DIR/make-dmg.sh" --pkg "$TEST_PKG" --version "$TEST_VERSION" \
    --output "$TMP/out/EtherAudio-$TEST_VERSION.dmg" ${ICON_ARGS[@]+"${ICON_ARGS[@]}"} >"$TMP/make-dmg.log" 2>&1; then
    check_dmg test "$TMP/out/EtherAudio-$TEST_VERSION.dmg" "$TEST_VERSION" "EtherAudio-$TEST_VERSION.pkg" "$want_icon" yes
else
    checks=$((checks + 1))
    fail "make-dmg" "make-dmg.sh failed:"
    cat "$TMP/make-dmg.log"
fi

# The same with --notarized (no icon, to keep it quick).
if /bin/bash "$PACKAGING_DIR/make-dmg.sh" --pkg "$TEST_PKG" --version "$TEST_VERSION" --notarized \
    --output "$TMP/out-notarized/EtherAudio-$TEST_VERSION.dmg" >"$TMP/make-dmg-n.log" 2>&1; then
    check_dmg notarized "$TMP/out-notarized/EtherAudio-$TEST_VERSION.dmg" "$TEST_VERSION" "EtherAudio-$TEST_VERSION.pkg" 0 no
else
    checks=$((checks + 1))
    fail "make-dmg --notarized" "make-dmg.sh failed:"
    cat "$TMP/make-dmg-n.log"
fi

# A failing hdiutil step (here: convert into a folder it cannot write)
# stops with hdiutil's own reason, without the deprecation warnings, and
# leaves no image.
mkdir -p "$TMP/readonly"
chmod 555 "$TMP/readonly"
rc=0
out="$(/bin/bash "$PACKAGING_DIR/make-dmg.sh" --pkg "$TEST_PKG" --version "$TEST_VERSION" \
    --output "$TMP/readonly/x.dmg" 2>&1)" && rc=1
case "$out" in
    *"hdiutil convert failed"*) ;;
    *) rc=1 ;;
esac
case "$out" in
    *"hdiutil: convert"*|*"convert failed -"*) ;;
    *) rc=1 ;;
esac
case "$out" in
    *"is deprecated"*) rc=1 ;;
esac
[ ! -e "$TMP/readonly/x.dmg" ] || rc=1
expect "make-dmg error shown" "$rc" "expected hdiutil's reason and no image, got:
$out"
chmod 755 "$TMP/readonly"

# Bad arguments are refused.
checks=$((checks + 1))
if /bin/bash "$PACKAGING_DIR/make-dmg.sh" --pkg "$TMP/missing.pkg" --version 1.0.0 \
    --output "$TMP/x.dmg" >/dev/null 2>&1; then
    fail "make-dmg missing pkg" "expected failure"
fi
checks=$((checks + 1))
if /bin/bash "$PACKAGING_DIR/make-dmg.sh" --pkg "$TEST_PKG" --version 1.0.0 \
    --output "$TMP/x.img" >/dev/null 2>&1; then
    fail "make-dmg output name" "expected failure for an output not ending in .dmg"
fi

# --- The built image, when there is one ------------------------------------------------

DIST_DMG="${DIST_DIR:-$REPO_ROOT/dist}/EtherAudio-$VERSION.dmg"
DIST_PKG="${DIST_DIR:-$REPO_ROOT/dist}/EtherAudio-$VERSION.pkg"
# newer_sources: the files the dist image is made from that changed after it.
newer_sources() {
    find "$PACKAGING_DIR/make-dmg.sh" "$PACKAGING_DIR/uninstall.sh" "$PACKAGING_DIR/scripts" "$PACKAGING_DIR/dmg" \
        "$REPO_ROOT/LICENSE" -type f -newer "$DIST_DMG" 2>/dev/null || true
}
if [ ! -f "$DIST_DMG" ]; then
    echo "note: $DIST_DMG not built yet (macos/packaging/build.sh); checked the test images only"
elif [ "${EA_CHECK_DIST_DMG:-}" = "0" ]; then
    echo "note: EA_CHECK_DIST_DMG=0, $DIST_DMG not checked"
elif [ "${EA_CHECK_DIST_DMG:-}" != "1" ] && [ -n "$(newer_sources)" ]; then
    echo "note: $DIST_DMG is older than these files, so it is not checked"
    echo "      (run macos/packaging/build.sh, or EA_CHECK_DIST_DMG=1 to check it anyway):"
    newer_sources | sed "s|^$REPO_ROOT/|        |"
else
    echo "checking $DIST_DMG"
    if [ -f "$DIST_PKG" ]; then
        DIST_PKG_FOR_CMP="$DIST_PKG"
    fi
    check_dmg dist "$DIST_DMG" "$VERSION" "EtherAudio-$VERSION.pkg" 1 any
    DIST_PKG_FOR_CMP=""
fi

echo "test-dmg: $checks checks, $failures failures"
[ "$failures" -eq 0 ]
