#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Makes the EtherAudio download, a compressed disk image that holds the
# installer pkg and what a volunteer needs next to it. build.sh runs it
# after the pkg (and after notarizing the pkg); it can also run by itself.
#
# Disk image contents (volume name "EtherAudio <version>"):
#   EtherAudio-<version>.pkg       the installer (copied without extended attributes)
#   Read Me.txt                    from dmg/Read Me.txt (lines starting with # removed,
#                                  @VERSION@ and @PKG@ filled in; with --notarized
#                                  the not-notarized section is left out)
#   Uninstall EtherAudio.command   from dmg/; double-click to remove EtherAudio
#   LICENSE.txt                    the repository LICENSE (MPL 2.0)
#   .bundled/uninstall.sh          copy of uninstall.sh, used by the .command when
#                                  the installed one is missing or older (does not
#                                  use ea-cleanup)
#   .bundled/ea-cleanup            copy of scripts/ea-cleanup, the list of what an
#                                  install leaves, which uninstall.sh uses
#   .VolumeIcon.icns               with --icon: the volume icon (custom icon flag
#                                  set on the volume root, no Finder scripting)
#
# The image is built with hdiutil: a read-write HFS+ image from the staged
# folder, attached with -nobrowse only to set the volume icon flag, then
# converted to ULFO (LZFSE, macOS 10.11+) and checked with hdiutil verify.
# hdiutil's output goes to a log that is shown only when a step fails
# (without the deprecation warnings macOS 27 prints for every call).
# Signing and notarizing the image are done by build.sh.
#
# Usage: macos/packaging/make-dmg.sh --pkg PKG --version VERSION --output DMG [options]
#   --pkg PATH        the installer pkg to put on the image
#   --version V       full version, e.g. 0.0.2-alpha.6 (volume name and Read Me)
#   --output PATH     the disk image to write (replaced if it exists)
#   --icon PATH       optional .icns for the volume icon (build.sh passes the app's AppIcon.icns)
#   --notarized       the pkg is notarized (build.sh passes it when NOTARY_PROFILE is set):
#                     the Read Me leaves out how to get past Gatekeeper
#   -h, --help        show this help

set -euo pipefail

PACKAGING_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$PACKAGING_DIR/../.." && pwd)"
DMG_SRC="$PACKAGING_DIR/dmg"
COMMAND_NAME="Uninstall EtherAudio.command"
README_NAME="Read Me.txt"

PKG=""
VERSION=""
OUTPUT=""
ICON=""
NOTARIZED=0

usage() {
    sed -n '/^# Usage:/,/^#   -h, --help/p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
}

die() {
    echo "make-dmg.sh: error: $*" >&2
    exit 1
}

while [ $# -gt 0 ]; do
    case "$1" in
        --pkg) [ $# -ge 2 ] || die "--pkg needs a path"; PKG="$2"; shift ;;
        --version) [ $# -ge 2 ] || die "--version needs a value"; VERSION="$2"; shift ;;
        --output) [ $# -ge 2 ] || die "--output needs a path"; OUTPUT="$2"; shift ;;
        --icon) [ $# -ge 2 ] || die "--icon needs a path"; ICON="$2"; shift ;;
        --notarized) NOTARIZED=1 ;;
        -h|--help) usage; exit 0 ;;
        *) die "unknown option: $1 (see --help)" ;;
    esac
    shift
done

[ "$(uname -s)" = "Darwin" ] || die "disk images are made on macOS (hdiutil)"
command -v hdiutil >/dev/null 2>&1 || die "'hdiutil' not found (it ships with macOS)"
[ -n "$PKG" ] && [ -n "$VERSION" ] && [ -n "$OUTPUT" ] || die "--pkg, --version and --output are required (see --help)"
[ -f "$PKG" ] || die "pkg not found: $PKG"
case "$PKG" in
    *.pkg) ;;
    *) die "not a .pkg: $PKG" ;;
esac
case "$OUTPUT" in
    *.dmg) ;;
    *) die "the output must end in .dmg: $OUTPUT" ;;
esac
if [ -n "$ICON" ] && [ ! -f "$ICON" ]; then
    die "icon not found: $ICON"
fi
for f in "$DMG_SRC/$COMMAND_NAME" "$DMG_SRC/$README_NAME" "$PACKAGING_DIR/uninstall.sh" \
    "$PACKAGING_DIR/scripts/ea-cleanup" "$REPO_ROOT/LICENSE"; do
    [ -f "$f" ] || die "missing $f"
done

VOLNAME="EtherAudio $VERSION"
PKG_NAME="$(basename "$PKG")"
# The Read Me's section for builds that are not notarized sits between
# these two lines of the template.
NN_BEGIN="#if not-notarized"
NN_END="#endif not-notarized"

WORK="$(mktemp -d "${TMPDIR:-/tmp}/etheraudio-dmg.XXXXXX")"
MOUNTED=""
FINISHED=0
# On any failure no image is left at OUTPUT: neither a partial one nor the
# one an earlier run made from an older pkg.
cleanup() {
    if [ -n "$MOUNTED" ]; then
        hdiutil detach "$MOUNTED" -force -quiet 2>/dev/null || true
    fi
    rm -rf "$WORK"
    if [ "$FINISHED" -eq 0 ]; then
        rm -f "$OUTPUT"
    fi
}
trap cleanup EXIT
rm -f "$OUTPUT"

# hd VERB ARGS...: runs `hdiutil VERB ARGS` with its output in a log. When
# it fails, prints the log without the deprecation warnings and stops, so
# the reason (e.g. "create failed - No such file or directory") is shown.
hd() {
    if ! hdiutil "$@" >"$WORK/hdiutil.log" 2>&1; then
        grep -v "is deprecated" "$WORK/hdiutil.log" >&2 || true
        die "hdiutil $1 failed"
    fi
}

# detach MOUNTPOINT: Spotlight or fseventsd can hold the volume for a moment.
detach() {
    local i=0
    while [ "$i" -lt 5 ]; do
        if hdiutil detach "$1" -quiet 2>/dev/null; then
            return 0
        fi
        sleep 1
        i=$((i + 1))
    done
    hd detach "$1" -force
}

# --- Stage -----------------------------------------------------------------------

STAGE="$WORK/stage"
mkdir -p "$STAGE/.bundled"
umask 022

ditto --norsrc --noextattr "$PKG" "$STAGE/$PKG_NAME"
cp "$DMG_SRC/$COMMAND_NAME" "$STAGE/$COMMAND_NAME"
cp "$REPO_ROOT/LICENSE" "$STAGE/LICENSE.txt"
cp "$PACKAGING_DIR/uninstall.sh" "$STAGE/.bundled/uninstall.sh"
cp "$PACKAGING_DIR/scripts/ea-cleanup" "$STAGE/.bundled/ea-cleanup"
# The template's comment lines (license header, section markers) start with '#'.
[ "$(grep -c -x -e "$NN_BEGIN" -e "$NN_END" "$DMG_SRC/$README_NAME")" -eq 2 ] \
    || die "$README_NAME needs one '$NN_BEGIN' and one '$NN_END' line"
if [ "$NOTARIZED" -eq 1 ]; then
    sed -e "/^$NN_BEGIN\$/,/^$NN_END\$/d" "$DMG_SRC/$README_NAME"
else
    cat "$DMG_SRC/$README_NAME"
fi | sed -e '/^#/d' \
    -e "s|@VERSION@|$VERSION|g" \
    -e "s|@PKG@|$PKG_NAME|g" \
    > "$STAGE/$README_NAME"
if grep -q '@[A-Z_]*@' "$STAGE/$README_NAME"; then
    die "placeholder left in $README_NAME"
fi
if [ -n "$ICON" ]; then
    cp "$ICON" "$STAGE/.VolumeIcon.icns"
fi

chmod 644 "$STAGE/$PKG_NAME" "$STAGE/LICENSE.txt" "$STAGE/$README_NAME"
chmod 755 "$STAGE/$COMMAND_NAME" "$STAGE/.bundled/uninstall.sh" "$STAGE/.bundled/ea-cleanup"
chmod 755 "$STAGE/.bundled"
if [ -n "$ICON" ]; then
    chmod 644 "$STAGE/.VolumeIcon.icns"
fi
xattr -cr "$STAGE" 2>/dev/null || true

# --- Image -------------------------------------------------------------------------

echo "--> hdiutil create \"$VOLNAME\" (read-write, HFS+)"
hd create -volname "$VOLNAME" -srcfolder "$STAGE" -fs HFS+ \
    -format UDRW -ov "$WORK/rw.dmg"

if [ -n "$ICON" ]; then
    # Finder shows .VolumeIcon.icns only when the volume root has the custom
    # icon flag (kHasCustomIcon, 0x0400 in the Finder flags at byte 8 of
    # com.apple.FinderInfo). hdiutil create -srcfolder does not carry the
    # source folder's FinderInfo over, so set it on the mounted volume.
    # Plain xattr: no SetFile (deprecated) and no Finder scripting.
    echo "--> setting the volume icon"
    mkdir -p "$WORK/mnt"
    hd attach -readwrite -nobrowse -noautoopen -noverify \
        -mountpoint "$WORK/mnt" "$WORK/rw.dmg"
    MOUNTED="$WORK/mnt"
    xattr -wx com.apple.FinderInfo \
        0000000000000000040000000000000000000000000000000000000000000000 "$WORK/mnt"
    rm -rf "$WORK/mnt/.fseventsd" "$WORK/mnt/.Trashes" 2>/dev/null || true
    detach "$WORK/mnt"
    MOUNTED=""
fi

echo "--> hdiutil convert (ULFO)"
mkdir -p "$(dirname "$OUTPUT")"
hd convert "$WORK/rw.dmg" -format ULFO -o "$OUTPUT"

echo "--> hdiutil verify"
hd verify "$OUTPUT"
FINISHED=1
echo "    $OUTPUT"
echo "    volume \"$VOLNAME\": $PKG_NAME, $README_NAME, $COMMAND_NAME, LICENSE.txt"
if [ "$NOTARIZED" -eq 1 ]; then
    echo "    Read Me for a notarized build (no Gatekeeper workarounds)"
fi
if [ -z "$ICON" ]; then
    echo "    note: no --icon given, the volume has the standard disk icon"
fi
