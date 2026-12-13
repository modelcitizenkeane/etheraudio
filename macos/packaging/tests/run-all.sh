#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Runs every packaging test (Linux or macOS, bash 3.2+): the test-*.sh
# scripts in this directory, plus `bash -n` on every packaging and app
# script and, when shellcheck is installed, shellcheck on them.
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

SCRIPTS=(
    "$PACKAGING_DIR/build.sh"
    "$PACKAGING_DIR/make-dmg.sh"
    "$PACKAGING_DIR/dmg/Uninstall EtherAudio.command"
    "$PACKAGING_DIR/install-dev.sh"
    "$PACKAGING_DIR/uninstall.sh"
    "$PACKAGING_DIR/scripts/preinstall"
    "$PACKAGING_DIR/scripts/postinstall"
    "$APP_DIR/build-app.sh"
    "$APP_DIR/run-tests.sh"
    "$APP_DIR/Tests/capture-fixtures.sh"
)
for t in "$HERE"/*.sh; do
    SCRIPTS+=("$t")
done

failed=0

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

if [ "$failed" -ne 0 ]; then
    echo "packaging tests: FAILED"
    exit 1
fi
echo "packaging tests: all passed"
