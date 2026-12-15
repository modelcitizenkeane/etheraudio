#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Checks that the installer and install-dev.sh install the command-line tool
# (crate ea-cli, binary etheraudio) at /usr/local/bin/etheraudio:
#   - build.sh builds it for both Apple targets, joins them with lipo,
#     checks both slices, stages it at usr/local/bin/etheraudio with mode
#     0755 and signs it with the identifier that ea-cleanup (the list
#     uninstall.sh and every install use) looks for;
#     install-dev.sh installs it and creates /usr/local/bin when missing
#     (any system);
#   - preinstall records the owner and mode of an existing usr/local and
#     usr/local/bin and postinstall puts them back after the installer
#     changed them; a folder the installer created keeps 0755. Run against
#     a temporary folder as the target volume, so nothing on this Mac is
#     touched (macOS only);
#   - the staged tool in dist/root.noindex: a universal (arm64 + x86_64)
#     executable, mode 0755, signed with org.fnlm.etheraudio.cli,
#     prints the workspace version; and the payload of
#     dist/EtherAudio-<version>.pkg (pkgutil --expand-full) has it,
#     universal, root:wheel 0755, under root:wheel 0755 folders (macOS
#     only). Each is skipped with a note when it is missing or older than
#     the files it is made from; EA_CHECK_DIST=1 checks anyway,
#     EA_CHECK_DIST=0 never.
# Nothing is installed or removed.
#
# Usage: macos/packaging/tests/test-cli-install.sh

set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PACKAGING_DIR="$(cd "$HERE/.." && pwd)"
REPO_ROOT="$(cd "$PACKAGING_DIR/../.." && pwd)"
BUILD_SH="$PACKAGING_DIR/build.sh"
INSTALL_DEV="$PACKAGING_DIR/install-dev.sh"
CLEANUP="$PACKAGING_DIR/scripts/ea-cleanup"
PREINSTALL="$PACKAGING_DIR/scripts/preinstall"
POSTINSTALL="$PACKAGING_DIR/scripts/postinstall"
DIST_DIR="${DIST_DIR:-$REPO_ROOT/dist}"
CLI_ID="org.fnlm.etheraudio.cli"

failures=0
checks=0

# expect NAME CONDITION-RESULT MESSAGE: CONDITION-RESULT is 0 for pass.
expect() {
    checks=$((checks + 1))
    if [ "$2" -ne 0 ]; then
        failures=$((failures + 1))
        echo "FAIL [$1]: $3"
    fi
}

# is TEST...: prints 0 when the test command succeeds, else 1 (for expect).
is() {
    if "$@"; then echo 0; else echo 1; fi
}

# expect_line NAME FILE LINE: FILE has LINE (fixed string, whole line
# after leading spaces).
expect_line() {
    local rc=0
    # No grep -q: it stops reading early, and with pipefail sed then fails.
    sed 's/^[[:space:]]*//' "$2" | grep -xF -- "$3" >/dev/null || rc=1
    expect "$1" "$rc" "$(basename "$2") lacks the line: $3"
}

# contains NAME TEXT NEEDLE
contains() {
    local rc=0
    case "$2" in *"$3"*) ;; *) rc=1 ;; esac
    expect "$1" "$rc" "missing '$3' in:
$2"
}

# --- build.sh, install-dev.sh, uninstall.sh (any system) -------------------------------

# Literal $ in the expected lines.
# shellcheck disable=SC2016
{
expect_line "build.sh: identifier" "$BUILD_SH" "CLI_ID=\"$CLI_ID\""
expect_line "ea-cleanup: identifier" "$CLEANUP" "EA_CLI_ID=\"$CLI_ID\""
expect_line "ea-cleanup: path" "$CLEANUP" 'EA_CLI="$EA_VOL/usr/local/bin/etheraudio"'
expect_line "build.sh: staged path" "$BUILD_SH" 'REL_CLI="usr/local/bin/etheraudio"'
expect_line "build.sh: cargo" "$BUILD_SH" '-p ea-engine --bin etheraudiod -p ea-cli --bin etheraudio --target "$t"'
expect_line "build.sh: slice" "$BUILD_SH" 'slice="$CARGO_TARGET/$t/release/etheraudio"'
expect_line "build.sh: lipo" "$BUILD_SH" 'lipo -create -output "$CLI_OUT" "${cli_slices[@]}"'
expect_line "build.sh: both slices" "$BUILD_SH" 'require_archs "$CLI_OUT"'
expect_line "build.sh: stage" "$BUILD_SH" 'copy_clean "$CLI_OUT" "$ROOT_DIR/$REL_CLI"'
expect_line "build.sh: mode" "$BUILD_SH" 'chmod 755 "$ROOT_DIR/$REL_ENGINE" "$ROOT_DIR/$REL_UNINSTALL" "$ROOT_DIR/$REL_CLEANUP" "$ROOT_DIR/$REL_CLI"'
expect_line "build.sh: sign" "$BUILD_SH" 'sign "$ROOT_DIR/$REL_CLI" --identifier "$CLI_ID"'
expect_line "install-dev.sh: path" "$INSTALL_DEV" 'REL_CLI="usr/local/bin/etheraudio"'
expect_line "install-dev.sh: required" "$INSTALL_DEV" 'for rel in "$REL_DRIVER" "$REL_APP" "$REL_ENGINE" "$REL_PLIST" "$REL_CLI"; do'
expect_line "install-dev.sh: installs" "$INSTALL_DEV" 'install_item "$REL_CLI" root:wheel'
expect_line "install-dev.sh: creates the folder" "$INSTALL_DEV" 'mkdir -p "$DEST_ROOT/$(dirname "$REL_CLI")"'
expect_line "install-dev.sh: mode" "$INSTALL_DEV" 'chmod 755 "$DEST_ROOT/$REL_ENGINE" "$DEST_ROOT/$REL_CLI"'
expect_line "install-dev.sh: the running system" "$INSTALL_DEV" 'DEST_ROOT=""'
# The sign() helper adds the hardened runtime for a real identity.
expect_line "build.sh: hardened runtime" "$BUILD_SH" \
    'codesign --force --sign "$SIGN_ID" --options runtime --timestamp "$@" "$path"'
}
# (test-uninstall-flows.sh runs uninstall.sh and checks that the folder stays.)

if [ "$(uname -s)" != "Darwin" ]; then
    echo "skipped: the folder-mode and staged-tool checks need macOS"
    echo "test-cli-install: $checks checks, $failures failures"
    [ "$failures" -eq 0 ]
    exit
fi

# The pkg payload check unpacks EtherAudio.app (pkgutil --expand-full), so
# the folder is deleted with remove_test_dir (bundles.sh).
# shellcheck source=SCRIPTDIR/bundles.sh
. "$HERE/bundles.sh"
TMP="$(mktemp -d "${TMPDIR:-/tmp}/ea-test-cli.XXXXXX")"
trap 'remove_test_dir "$TMP"' EXIT
TMP="$(cd "$TMP" && pwd)"

# --- preinstall and postinstall keep the folders' owner and mode ------------------------

# run_script SCRIPT VOLUME [INSTALLER_TEMP]: runs a pkg script against a
# temporary target volume (never "/": then the scripts stop the daemon).
run_script() {
    case "$2" in
        "$TMP"/*) ;;
        *) echo "FAIL: refusing to run $(basename "$1") with target volume '$2'" >&2; exit 1 ;;
    esac
    if [ $# -ge 3 ]; then
        INSTALLER_TEMP="$3" /bin/bash "$1" "$TMP/pkg" "/" "$2/" 2>&1 || true
    else
        env -u INSTALLER_TEMP /bin/bash "$1" "$TMP/pkg" "/" "$2/" 2>&1 || true
    fi
}

mode_of() {
    stat -f '%Lp' "$1"
}

# Existing /usr/local/bin with mode 0775 (as Homebrew on Intel leaves it);
# the installer lays down the payload's 0755.
VOL="$TMP/vol1"
SCRATCH="$TMP/scratch1"
mkdir -p "$VOL/usr/local/bin" "$SCRATCH"
chmod 755 "$VOL/usr/local"
chmod 775 "$VOL/usr/local/bin"
out="$(run_script "$PREINSTALL" "$VOL" "$SCRATCH")"
expect "preinstall records" "$(is [ -s "$SCRATCH/etheraudio-dir-modes" ])" "nothing recorded: $out"
chmod 755 "$VOL/usr/local/bin"
printf 'tool\n' > "$VOL/usr/local/bin/etheraudio"
chmod 755 "$VOL/usr/local/bin/etheraudio"
out="$(run_script "$POSTINSTALL" "$VOL" "$SCRATCH")"
expect "postinstall puts the mode back" "$(is [ "$(mode_of "$VOL/usr/local/bin")" = 775 ])" \
    "usr/local/bin has mode $(mode_of "$VOL/usr/local/bin"): $out"
expect "postinstall leaves usr/local" "$(is [ "$(mode_of "$VOL/usr/local")" = 755 ])" \
    "usr/local has mode $(mode_of "$VOL/usr/local")"
expect "postinstall cleans up" "$(is [ ! -e "$SCRATCH/etheraudio-dir-modes" ])" "record left behind"
expect "postinstall keeps the tool" "$(is [ "$(mode_of "$VOL/usr/local/bin/etheraudio")" = 755 ])" \
    "etheraudio has mode $(mode_of "$VOL/usr/local/bin/etheraudio")"
contains "postinstall says so" "$out" "putting back owner"

# No /usr/local/bin before: the one the installer creates keeps 0755.
VOL="$TMP/vol2"
SCRATCH="$TMP/scratch2"
mkdir -p "$VOL/usr/local" "$SCRATCH"
out="$(run_script "$PREINSTALL" "$VOL" "$SCRATCH")"
mkdir -p "$VOL/usr/local/bin"
chmod 755 "$VOL/usr/local/bin"
out="$(run_script "$POSTINSTALL" "$VOL" "$SCRATCH")"
expect "new folder stays 0755" "$(is [ "$(mode_of "$VOL/usr/local/bin")" = 755 ])" \
    "usr/local/bin has mode $(mode_of "$VOL/usr/local/bin"): $out"

# Unchanged folders: nothing to put back.
VOL="$TMP/vol3"
SCRATCH="$TMP/scratch3"
mkdir -p "$VOL/usr/local/bin" "$SCRATCH"
chmod 755 "$VOL/usr/local" "$VOL/usr/local/bin"
run_script "$PREINSTALL" "$VOL" "$SCRATCH" >/dev/null
out="$(run_script "$POSTINSTALL" "$VOL" "$SCRATCH")"
case "$out" in
    *"putting back"*) expect "unchanged folders" 1 "postinstall changed folders: $out" ;;
    *) expect "unchanged folders" 0 "" ;;
esac

# Without INSTALLER_TEMP (install-dev.sh): no record, no error.
VOL="$TMP/vol4"
mkdir -p "$VOL/usr/local/bin"
chmod 775 "$VOL/usr/local/bin"
run_script "$PREINSTALL" "$VOL" >/dev/null
run_script "$POSTINSTALL" "$VOL" >/dev/null
expect "no INSTALLER_TEMP" "$(is [ "$(mode_of "$VOL/usr/local/bin")" = 775 ])" \
    "usr/local/bin has mode $(mode_of "$VOL/usr/local/bin")"

# --- The staged tool and the pkg payload ----------------------------------------------

func="$(sed -n '/^workspace_version() {$/,/^}$/p' "$BUILD_SH")"
[ -n "$func" ] || { echo "FAIL: workspace_version not found in build.sh" >&2; exit 1; }
eval "$func"
VERSION="$(workspace_version "$REPO_ROOT/Cargo.toml")"

# fresh FILE: true when FILE exists and is newer than what it is made from
# (EA_CHECK_DIST=1: whenever it exists; EA_CHECK_DIST=0: never).
fresh() {
    local src
    [ -e "$1" ] || return 1
    case "${EA_CHECK_DIST:-}" in
        1) return 0 ;;
        0) return 1 ;;
    esac
    for src in "$BUILD_SH" "$PREINSTALL" "$POSTINSTALL" "$CLEANUP" "$REPO_ROOT/Cargo.toml" "$REPO_ROOT/Cargo.lock" \
        "$REPO_ROOT"/crates/ea-cli/src/*.rs "$REPO_ROOT"/crates/ea-core/src/*.rs; do
        if [ -e "$src" ] && [ "$src" -nt "$1" ]; then
            return 1
        fi
    done
    return 0
}

is_exec() {
    [ -f "$1" ] && [ -x "$1" ]
}

# check_binary NAME FILE: universal, executable, mode 0755.
check_binary() {
    local archs
    archs=" $(lipo -archs "$2" 2>/dev/null || true) "
    contains "$1 arm64" "$archs" " arm64 "
    contains "$1 x86_64" "$archs" " x86_64 "
    expect "$1 executable" "$(is is_exec "$2")" "not an executable file"
    expect "$1 mode" "$(is [ "$(mode_of "$2")" = 755 ])" "mode $(mode_of "$2")"
}

STAGED="$DIST_DIR/root.noindex/usr/local/bin/etheraudio"
if fresh "$STAGED"; then
    check_binary "staged" "$STAGED"
    sig="$(codesign --display --verbose=1 "$STAGED" 2>&1 || true)"
    contains "staged identifier" "$sig" "Identifier=$CLI_ID"
    expect "staged signature" "$(is codesign --verify --strict "$STAGED")" "codesign --verify failed"
    out="$("$STAGED" version 2>&1 || true)"
    expect "staged version" "$(is [ "$out" = "etheraudio $VERSION" ])" "prints '$out', expected 'etheraudio $VERSION'"
else
    echo "    note: $STAGED missing or older than its sources; build.sh makes it (EA_CHECK_DIST=1 checks it anyway)"
fi

PKG="$DIST_DIR/EtherAudio-$VERSION.pkg"
if fresh "$PKG"; then
    pkgutil --expand-full "$PKG" "$TMP/pkg-expanded" >/dev/null \
        || { echo "FAIL: pkgutil --expand-full $PKG" >&2; exit 1; }
    comp="$TMP/pkg-expanded/EtherAudio-component.pkg"
    payload_cli="$comp/Payload/usr/local/bin/etheraudio"
    expect "pkg payload has the tool" "$(is [ -f "$payload_cli" ])" "usr/local/bin/etheraudio missing in the payload"
    if [ -f "$payload_cli" ]; then
        check_binary "pkg payload" "$payload_cli"
        sig="$(codesign --display --verbose=1 "$payload_cli" 2>&1 || true)"
        contains "pkg payload identifier" "$sig" "Identifier=$CLI_ID"
    fi
    # lsbom pads the mode column; compare with single spaces.
    bom="$(lsbom -p fMUG "$comp/Bom" 2>/dev/null | tr -s ' \t' '  ' || true)"
    for line in \
        "./usr drwxr-xr-x root wheel" \
        "./usr/local drwxr-xr-x root wheel" \
        "./usr/local/bin drwxr-xr-x root wheel" \
        "./usr/local/bin/etheraudio -rwxr-xr-x root wheel"; do
        checks=$((checks + 1))
        if ! grep -qxF -- "$line" <<< "$bom"; then
            failures=$((failures + 1))
            echo "FAIL [pkg bill of materials]: lacks '$line'; has: $(grep '^\./usr' <<< "$bom" | tr '\n' ';')"
        fi
    done
else
    echo "    note: $PKG missing or older than its sources; build.sh makes it (EA_CHECK_DIST=1 checks it anyway)"
fi

echo "test-cli-install: $checks checks, $failures failures"
[ "$failures" -eq 0 ]
