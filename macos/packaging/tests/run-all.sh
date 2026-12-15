#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Runs every packaging test (Linux or macOS, bash 3.2+): the test-*.sh
# scripts in this directory (sandbox.sh is their shared sandbox, not a
# test), plus `bash -n` on every packaging and app script and, when it is
# installed, shellcheck on them.
# Then it checks that the tests left no app bundle behind (bundles.sh): no
# new EtherAudio.app on disk outside temporary folders, and (macOS) no new
# copy that Launch Services knows. A build in another checkout running at
# the same time can trip this check; run the tests again once it is done.
# test-dmg.sh builds and attaches small test disk images on macOS and
# skips on other systems; it checks dist/EtherAudio-<version>.dmg only when
# that is newer than the files it is made from (EA_CHECK_DIST_DMG=1 checks
# it anyway, EA_CHECK_DIST_DMG=0 never).
#
# Usage: macos/packaging/tests/run-all.sh

set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PACKAGING_DIR="$(cd "$HERE/.." && pwd)"
APP_DIR="$(cd "$PACKAGING_DIR/../app" && pwd)"
REPO_ROOT="$(cd "$PACKAGING_DIR/../.." && pwd)"
# shellcheck source=SCRIPTDIR/bundles.sh
. "$HERE/bundles.sh"

SCRIPTS=(
    "$PACKAGING_DIR/build.sh"
    "$PACKAGING_DIR/make-dmg.sh"
    "$PACKAGING_DIR/dmg/Uninstall EtherAudio.command"
    "$PACKAGING_DIR/install-dev.sh"
    "$PACKAGING_DIR/uninstall.sh"
    "$PACKAGING_DIR/scripts/preinstall"
    "$PACKAGING_DIR/scripts/postinstall"
    "$PACKAGING_DIR/scripts/ea-cleanup"
    "$APP_DIR/build-app.sh"
    "$APP_DIR/run-tests.sh"
    "$APP_DIR/Tests/capture-fixtures.sh"
)
for t in "$HERE"/*.sh; do
    SCRIPTS+=("$t")
done

failed=0

# What is there before the tests, so that only what they leave is reported.
copies_before="$(ea_app_copies_on_disk "$REPO_ROOT")"
registered_before="$(ea_app_copies_registered)"

echo "==> bash -n"
for s in "${SCRIPTS[@]}"; do
    if ! bash -n "$s"; then
        echo "FAIL: bash -n $s"
        failed=1
    fi
done

echo "==> shellcheck"
if command -v shellcheck >/dev/null 2>&1; then
    if ! shellcheck -x "${SCRIPTS[@]}"; then
        echo "FAIL: shellcheck"
        failed=1
    fi
else
    echo "skipped: shellcheck not installed (brew install shellcheck, see docs/BUILDING-macOS.md)"
fi

for t in "$HERE"/test-*.sh; do
    echo "==> $(basename "$t")"
    if ! /bin/bash "$t"; then
        echo "FAIL: $(basename "$t")"
        failed=1
    fi
done

echo "==> no app bundle left behind"
# new_lines BEFORE AFTER: the lines of AFTER that are not in BEFORE.
new_lines() {
    printf '%s\n' "$2" | grep -vxF -e "" -f <(printf '%s\n' "$1") || true
}
left="$(new_lines "$copies_before" "$(ea_app_copies_on_disk "$REPO_ROOT")")"
if [ -n "$left" ]; then
    echo "FAIL: the tests left EtherAudio.app outside a temporary folder:"
    printf '    %s\n' "$left"
    failed=1
fi
left="$(new_lines "$registered_before" "$(ea_app_copies_registered)")"
if [ -n "$left" ]; then
    echo "FAIL: Launch Services now knows an EtherAudio.app the tests made:"
    printf '    %s\n' "$left"
    failed=1
fi
[ "$failed" -ne 0 ] || echo "none"

if [ "$failed" -ne 0 ]; then
    echo "packaging tests: FAILED"
    exit 1
fi
echo "packaging tests: all passed"
