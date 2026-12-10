#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Builds and runs the app's unit tests (Foundation-only code: status models,
# poll result handling, menu text). Works on macOS (Xcode command line tools)
# and on Linux (swift.org toolchain). Set SWIFTC to use a specific compiler.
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
    "$APP_DIR/Tests/main.swift"

echo "==> Running app unit tests"
"$WORK_DIR/status-tests"
