#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Developer install without a .pkg (docs/SPEC.md section 11). Copies the
# staged, signed build products from dist/root.noindex into place and runs the same
# preinstall/postinstall steps as the installer package: preinstall runs
# scripts/ea-cleanup, which removes everything any EtherAudio version
# installed except the settings (every launchd job, running menu bar app and
# etheraudiod, the app and its stray copies, driver, engine, command-line
# tool, old receipts), or stops, changing nothing, when another program's
# EtherAudio.app or EtherAudio.driver is where these go; then the files are
# installed (the command-line tool to /usr/local/bin/etheraudio, creating
# /usr/local/bin when it is missing)
# and postinstall loads the launchd daemon, restarts coreaudiod, checks the
# result and relaunches the menu bar app. Every step is logged in
# /Library/Logs/EtherAudio/install.log. Files are copied without extended
# attributes, so nothing carries a quarantine flag.
#
# Build the products first with:  macos/packaging/build.sh --no-pkg
# (or pass --build to do it from here).
#
# Usage: macos/packaging/install-dev.sh [options]
#   --build        run build.sh --no-pkg first (as the invoking user)
#   --dist DIR     dist directory holding root.noindex/ (default: <repo>/dist)
#   -h, --help     show this help
#
# Asks for your password via sudo when not run as root.

set -euo pipefail

PACKAGING_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$PACKAGING_DIR/../.." && pwd)"
DIST_DIR="$REPO_ROOT/dist"
DO_BUILD=0

LABEL="org.fnlm.etheraudio.engine"
REL_DRIVER="Library/Audio/Plug-Ins/HAL/EtherAudio.driver"
REL_APP="Applications/EtherAudio.app"
REL_SUPPORT="Library/Application Support/EtherAudio"
REL_ENGINE="$REL_SUPPORT/etheraudiod"
REL_UNINSTALL="$REL_SUPPORT/uninstall.sh"
REL_CLEANUP="$REL_SUPPORT/ea-cleanup"
REL_PLIST="Library/LaunchDaemons/$LABEL.plist"
REL_CLI="usr/local/bin/etheraudio"
# Where the files go: the running system. (tests/test-cleanup.sh runs a copy
# with this line pointing into a temporary folder.)
DEST_ROOT=""
LSREGISTER="/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister"

usage() {
    sed -n '/^# Usage:/,/^#   -h, --help/p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
}

die() {
    echo "install-dev: error: $*" >&2
    exit 1
}

step() {
    echo "==> $*"
}

# ls_forget BUNDLE: Launch Services (the list macOS uses to open an app by
# name) forgets BUNDLE when it is a copy outside /Applications/EtherAudio.app,
# so it is never opened instead of the installed app. Only the test copies
# (DEST_ROOT set) are such copies. Never fails.
ls_forget() {
    [ "$1" != "/$REL_APP" ] || return 0
    [ -x "$LSREGISTER" ] || return 0
    "$LSREGISTER" -u "$1" >/dev/null 2>&1 || true
}

while [ $# -gt 0 ]; do
    case "$1" in
        --build) DO_BUILD=1; shift ;;
        --dist)
            [ $# -ge 2 ] || die "--dist needs a directory"
            DIST_DIR="$2"
            shift 2
            ;;
        -h|--help) usage; exit 0 ;;
        *) die "unknown option: $1 (see --help)" ;;
    esac
done

[ "$(uname -s)" = "Darwin" ] || die "install-dev.sh installs onto macOS only"

if [ "$DO_BUILD" -eq 1 ]; then
    [ "$(id -u)" -ne 0 ] || die "run --build as your normal user, not root (sudo is requested afterwards)"
    step "Building (build.sh --no-pkg)"
    DIST_DIR="$DIST_DIR" /bin/bash "$PACKAGING_DIR/build.sh" --no-pkg
fi

[ -d "$DIST_DIR" ] || die "dist directory $DIST_DIR does not exist; run macos/packaging/build.sh --no-pkg first"
DIST_DIR="$(cd "$DIST_DIR" && pwd)"
ROOT_DIR="$DIST_DIR/root.noindex"

for rel in "$REL_DRIVER" "$REL_APP" "$REL_ENGINE" "$REL_PLIST" "$REL_CLI"; do
    [ -e "$ROOT_DIR/$rel" ] || die "$ROOT_DIR/$rel is missing; run macos/packaging/build.sh --no-pkg first"
done

if [ "$(id -u)" -ne 0 ]; then
    step "Re-running with sudo"
    exec sudo /bin/bash "${BASH_SOURCE[0]}" --dist "$DIST_DIR"
fi

# --- From here on we are root. --------------------------------------------------

# postinstall checks the installed app against this version.
EA_EXPECTED_VERSION="$(plutil -extract CFBundleShortVersionString raw -o - "$ROOT_DIR/$REL_APP/Contents/Info.plist" 2>/dev/null || true)"
export EA_EXPECTED_VERSION

step "Cleaning up every earlier EtherAudio (settings are kept)"
# preinstall stops, changing nothing, when another program's bundle is at
# /Applications/EtherAudio.app or at the driver path, which install_item
# would replace.
/bin/bash "$PACKAGING_DIR/scripts/preinstall" "$DIST_DIR" "/" "/" \
    || die "preinstall stopped the install (see the error above); nothing was installed"

# install_item REL OWNER: replaces /REL with $ROOT_DIR/REL.
install_item() {
    local rel="$1" owner="$2"
    local dest="$DEST_ROOT/$rel"
    echo "    /$rel"
    rm -rf "$dest"
    mkdir -p "$(dirname "$dest")"
    # No resource forks or extended attributes: no quarantine flag.
    ditto --norsrc --noextattr "$ROOT_DIR/$rel" "$dest"
    chown -R "$owner" "$dest"
    chmod -R go-w "$dest"
}

step "Installing files"
install_item "$REL_DRIVER" root:wheel
install_item "$REL_APP" root:admin
ls_forget "$DEST_ROOT/$REL_APP"
install_item "$REL_ENGINE" root:wheel
if [ -e "$ROOT_DIR/$REL_UNINSTALL" ]; then
    install_item "$REL_UNINSTALL" root:wheel
fi
if [ -e "$ROOT_DIR/$REL_CLEANUP" ]; then
    install_item "$REL_CLEANUP" root:wheel
fi
install_item "$REL_PLIST" root:wheel
# /usr/local/bin is on the default PATH (/etc/paths) but missing on some
# fresh Macs. An existing one keeps its owner and mode (Homebrew on Intel
# Macs owns it).
if [ ! -d "$DEST_ROOT/$(dirname "$REL_CLI")" ]; then
    mkdir -p "$DEST_ROOT/$(dirname "$REL_CLI")"
    chown root:wheel "$DEST_ROOT/$(dirname "$REL_CLI")"
    chmod 755 "$DEST_ROOT/$(dirname "$REL_CLI")"
fi
install_item "$REL_CLI" root:wheel
chmod 644 "$DEST_ROOT/$REL_PLIST"
chmod 755 "$DEST_ROOT/$REL_ENGINE" "$DEST_ROOT/$REL_CLI"

step "Starting engine and restarting Core Audio"
/bin/bash "$PACKAGING_DIR/scripts/postinstall" "$DIST_DIR" "/" "/"

echo
step "Installed. Useful commands:"
echo "    sudo launchctl print system/$LABEL | head -n 30"
echo "    cat /Library/Logs/EtherAudio/install.log    # what this install cleaned up and checked"
echo "    tail -f /Library/Logs/EtherAudio/etheraudiod.log"
echo "    etheraudio status"
echo "    curl -s http://127.0.0.1:47800/api/v1/status"
echo "    sudo \"/$REL_UNINSTALL\"    # uninstall"
