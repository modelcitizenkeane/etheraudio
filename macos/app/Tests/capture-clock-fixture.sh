#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Captures Tests/fixtures/engine-status-clock-warnings.json: the status of a
# real engine that follows a clock leader which never answers its delay
# requests (the Dante case of docs/SPEC.md 6), so the Swift tests check the
# menu's clock warning line against what etheraudiod actually sends.
#
# Everything stays on this machine and away from an installed EtherAudio:
# the engine and tools/ptp-leader-sim use loopback (lo0 on macOS, lo on
# Linux), test PTP ports 31919/32019 (never 319/320), API port 47912 and
# their own shm name. Needs a built engine and simulator
# (cargo build -p ea-engine -p ptp-leader-sim), curl and python3.
#
# Usage: macos/app/Tests/capture-clock-fixture.sh [target dir, default target/debug]

set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$HERE/../../.." && pwd)"
BIN="${1:-$REPO_ROOT/target/debug}"
ENGINE="$BIN/etheraudiod"
SIM="$BIN/ptp-leader-sim"
OUT="$HERE/fixtures/engine-status-clock-warnings.json"
PORT=47912
PTP_PORTS=31919,32019
API="http://127.0.0.1:$PORT/api/v1"
case "$(uname -s)" in
    Darwin) LO=lo0 ;;
    *) LO=lo ;;
esac

for b in "$ENGINE" "$SIM"; do
    [ -x "$b" ] || { echo "capture: $b not found; run cargo build -p ea-engine -p ptp-leader-sim" >&2; exit 1; }
done

WORK="$(mktemp -d "${TMPDIR:-/tmp}/etheraudio-capture-clock.XXXXXX")"
PIDS=()
# shellcheck disable=SC2329 # invoked by the EXIT trap
cleanup() {
    for p in "${PIDS[@]}"; do
        kill "$p" 2>/dev/null || true
        wait "$p" 2>/dev/null || true
    done
    rm -rf "$WORK"
}
trap cleanup EXIT

cat >"$WORK/config.json" <<EOF
{ "version": 2, "device_name": "capture-mac", "interface": "$LO", "rx_latency_ms": 5.0,
  "ptp": { "mode": "auto", "domain": 0, "priority1": 250, "priority2": 250 }, "sends": [] }
EOF

"$ENGINE" --config "$WORK/config.json" --interface "$LO" --api-bind "127.0.0.1:$PORT" \
    --shm-name /etheraudio-capture-clock --test-ptp-ports "$PTP_PORTS" \
    >"$WORK/engine.log" 2>&1 &
PIDS+=($!)
"$SIM" --iface-ip 127.0.0.1 --ports "$PTP_PORTS" --ppm 10 --resp none --duration 60 \
    --report-s 60 >"$WORK/sim.log" 2>&1 &
PIDS+=($!)

# Wait until the engine has followed the simulator for about 20 s (160
# Syncs) and reports the missing delay measurement (from 5 s on).
for _ in $(seq 1 200); do
    if curl -sf "$API/status" 2>/dev/null | python3 -c 'import json, sys
c = json.load(sys.stdin)["clock"]
ok = c["role"] == "follower" and c["delay_missing"] and c["warnings"] and c["ptp"]["sync_samples"] >= 160
sys.exit(0 if ok else 1)' 2>/dev/null; then
        curl -sf "$API/status" | python3 -c 'import json, sys
d = json.load(sys.stdin)
d["_http_status"] = 200
json.dump(d, sys.stdout, indent=2, sort_keys=True)
sys.stdout.write("\n")' >"$OUT"
        echo "    fixtures/engine-status-clock-warnings.json"
        exit 0
    fi
    sleep 0.2
done
echo "capture: the engine never reported the missing delay measurement" >&2
cat "$WORK/engine.log" "$WORK/sim.log" >&2
exit 1
