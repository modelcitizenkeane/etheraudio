#!/usr/bin/env bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Runs every web UI test (SPEC 13.8) on Linux: syntax checks, static and
# contrast checks, the mocked-API Playwright tests, the axe-core audit, and
# with E2E=1 the real-engine test (build first: cargo build -p ea-engine).
# Needs Node 18+ and Playwright with Chromium; axe-core via $AXE_CORE or
# require.resolve('axe-core') (see harness.js).
#
# Usage: crates/ea-engine/ui/test/run-all.sh        E2E=1 ... also runs e2e-real.js

set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
ui="$(dirname "$here")"

for f in "$ui"/app.js "$ui"/matrix.js "$here"/*.js "$here"/fixtures/*.js; do
  node --check "$f"
done
echo "ok - node --check"

for t in contrast ui-budget ui-matrix ui-tabs ui-status-errors ui-fixes ui-perf ui-axe; do
  node "$here/$t.js"
done
if [ "${E2E:-0}" = "1" ]; then
  node "$here/e2e-real.js"
fi
echo "all UI tests passed"
