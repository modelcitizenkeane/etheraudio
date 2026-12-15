#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Builds and runs the app's unit tests (Foundation-only code: status models,
# poll result handling, menu text, control menu logic, API requests, Open at
# Login, single-instance and legacy data migration decisions). Works
# on macOS (Xcode command line tools) and on Linux (swift.org toolchain).
# Set SWIFTC to use a specific compiler.
#
# Also checks (docs/SPEC.md 13.8, 13.9):
#   - no em dash (U+2014) in the app's sources, Info.plist and README;
#   - the menu bar template images are black with alpha only, the icon
#     package's AppIcon.appiconset has all 10 sizes, full-bleed, the
#     package has its Icon Composer file and layers, the old brand kit
#     is gone and the README icon is the rounded one (Tests/test_icons.py; skipped with a message when Python 3
#     with Pillow is missing: see docs/BUILDING-macOS.md, Prerequisites, for
#     the venv).
#
# The Swift tests also decode JSON captured from a real engine
# (Tests/fixtures/engine-*.json, refreshed with Tests/capture-fixtures.sh).
#
# Usage: macos/app/run-tests.sh

set -euo pipefail

APP_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SWIFTC="${SWIFTC:-swiftc}"

if ! command -v "$SWIFTC" >/dev/null 2>&1; then
    echo "error: swiftc not found (install Xcode command line tools, or set SWIFTC)" >&2
    exit 1
fi

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/etheraudio-app-tests.XXXXXX")"
trap 'rm -rf "$WORK_DIR"' EXIT

echo "==> Compiling app unit tests"
"$SWIFTC" -swift-version 5 -O \
    -o "$WORK_DIR/status-tests" \
    "$APP_DIR/Sources/StatusModels.swift" \
    "$APP_DIR/Sources/StatusPresenter.swift" \
    "$APP_DIR/Sources/StatusClient.swift" \
    "$APP_DIR/Sources/LoginItemPolicy.swift" \
    "$APP_DIR/Sources/LegacyMigration.swift" \
    "$APP_DIR/Sources/SingleInstancePolicy.swift" \
    "$APP_DIR/Sources/MenuModel.swift" \
    "$APP_DIR/Sources/APIClient.swift" \
    "$APP_DIR/Tests/main.swift"

echo "==> Running app unit tests"
"$WORK_DIR/status-tests" "$APP_DIR/Tests/fixtures"

echo "==> Checking for em dashes (U+2014)"
EM_DASH="$(printf '\342\200\224')"
if grep -rn -- "$EM_DASH" "$APP_DIR/Sources" "$APP_DIR/Info.plist" "$APP_DIR/README.md" \
        "$APP_DIR/Resources/make-icons.py"; then
    echo "FAIL: em dash found (use a hyphen, a colon or a new sentence)" >&2
    exit 1
fi
echo "no em dashes"

echo "==> Checking icons"
if command -v python3 >/dev/null 2>&1 && python3 -c 'import PIL' >/dev/null 2>&1; then
    python3 "$APP_DIR/Tests/test_icons.py"
else
    echo "skipped: Pillow not found, see docs/BUILDING-macOS.md (Prerequisites: a venv with"
    echo "  Pillow, then run with PATH=\"\$HOME/.venvs/etheraudio-tools/bin:\$PATH\")"
fi
