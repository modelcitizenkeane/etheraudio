#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# One run of the clock acceptance test (docs/FIRST-MAC-TEST.md, A8d): a
# test engine follows ptp-leader-sim, a drifting clock leader, and the
# simulator measures the send age of the engine's audio packets.
#
# Everything stays on loopback (lo0) and away from an installed EtherAudio:
# test PTP ports 31951/32051 (never 319/320), API port 47861, audio on
# 239.69.88.1:45004, its own shm name and a throw-away config.
#
# Usage: tools/ptp-leader-sim/acceptance-run.sh RESP PPM [SECONDS [OFFSET_MS]]
#   RESP       multicast | unicast | none   (how the leader answers delay requests)
#   PPM        leader clock rate against this Mac, e.g. 20 or -20
#   SECONDS    measured time after a 15 s lock-in (default 600)
#   OFFSET_MS  leader time against this Mac's TAI (default 250). A real
#              Dante leader is never within 1 ms of it, so the engine steps
#              its clock once at the first lock: "clock steps 1" is expected.
# Needs: cargo build --release -p ea-engine -p ptp-leader-sim

set -euo pipefail

RESP="${1:?usage: acceptance-run.sh RESP PPM [SECONDS]}"
PPM="${2:?usage: acceptance-run.sh RESP PPM [SECONDS]}"
SECS="${3:-600}"
OFFSET_MS="${4:-250}"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
ENGINE="$ROOT/target/release/etheraudiod"
SIM="$ROOT/target/release/ptp-leader-sim"
API=47861
RTP=45004
PORTS=31951,32051
case "$(uname -s)" in
    Darwin) LO=lo0 ;;
    *) LO=lo ;;
esac

for b in "$ENGINE" "$SIM"; do
    [ -x "$b" ] || { echo "acceptance-run: $b not found; run cargo build --release -p ea-engine -p ptp-leader-sim" >&2; exit 1; }
done

WORK="$(mktemp -d "${TMPDIR:-/tmp}/ea-acceptance.XXXXXX")"
EPID=""
# shellcheck disable=SC2329 # invoked by the EXIT trap
cleanup() {
    if [ -n "$EPID" ] && kill -0 "$EPID" 2>/dev/null; then
        kill -TERM "$EPID" 2>/dev/null || true
        wait "$EPID" 2>/dev/null || true
    fi
}
trap cleanup EXIT

cat >"$WORK/config.json" <<EOF
{ "version": 2, "device_name": "acceptance", "interface": "$LO", "rx_latency_ms": 5.0,
  "allow_local_listeners": true,
  "api": { "bind": "127.0.0.1:$API" },
  "ptp": { "mode": "auto", "domain": 0, "priority1": 250, "priority2": 250 },
  "sends": [ { "id": "s1", "name": "Acceptance", "enabled": true, "channels_per_stream": 8, "port": $RTP,
     "slots": [1, 2, 3, 4, 5, 6, 7, 8],
     "streams": [ { "part": 1, "id": "s1.1", "name": null, "dest": "239.69.88.1", "port": $RTP } ] } ] }
EOF

echo "acceptance-run: resp $RESP, ppm $PPM, offset $OFFSET_MS ms, $SECS s measured; files in $WORK"
"$ENGINE" --config "$WORK/config.json" --interface "$LO" --shm-name /ea-acceptance \
    --test-ptp-ports "$PORTS" --log-level info >"$WORK/engine.log" 2>&1 &
EPID=$!
"$SIM" --iface-ip 127.0.0.1 --ports "$PORTS" --ppm "$PPM" --offset-ms "$OFFSET_MS" --resp "$RESP" \
    --receive "239.69.88.1:$RTP" --receive-after 15 --api "127.0.0.1:$API" \
    --duration $((SECS + 15)) --report-s 60 | tee "$WORK/sim.txt"
# The engine's own view: packets it sent late (a held-up tx thread) and
# clock steps. Late packets in the simulator's report with "sent late 0"
# here were delayed on the receiving side (the simulator is not a
# real-time thread).
curl -s "http://127.0.0.1:$API/api/v1/status" | python3 -c 'import json, sys
s = json.load(sys.stdin)
print("engine: sent late %d, clock steps %d (1 expected with an offset: the step at the first lock)" % (sum(t.get("late_sends", 0) for t in s["tx"]), s["clock"]["media_steps"]))' || true
kill -TERM "$EPID" 2>/dev/null || true
wait "$EPID" 2>/dev/null || true
EPID=""
echo "engine log:"
grep -E "rt: tx|stepped|stepping|PTP disabled" "$WORK/engine.log" || true
