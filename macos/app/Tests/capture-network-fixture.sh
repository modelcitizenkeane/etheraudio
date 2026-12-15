#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Captures Tests/fixtures/engine-status-network-warnings.json: the status of
# a real engine whose network check reports a receive stream that stopped
# (docs/SPEC.md 7.9, finding rx_stopped), so the Swift tests check the
# menu's "Network warning" line against what etheraudiod actually sends.
#
# Everything stays on this machine and away from an installed EtherAudio:
# the engine uses loopback (lo0 on macOS, lo on Linux), no PTP, API port
# 47913 and its own shm name. The source is added by SDP as unicast to
# 127.0.0.1 on a free port; this script sends it 2 s of silent RTP and then
# stops. Needs a built engine (cargo build -p ea-engine), curl and python3.
#
# Usage: macos/app/Tests/capture-network-fixture.sh [path/to/etheraudiod]

set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$HERE/../../.." && pwd)"
ENGINE="${1:-$REPO_ROOT/target/debug/etheraudiod}"
OUT="$HERE/fixtures/engine-status-network-warnings.json"
PORT=47913
API="http://127.0.0.1:$PORT/api/v1"
CT="Content-Type: application/json"
case "$(uname -s)" in
    Darwin) LO=lo0 ;;
    *) LO=lo ;;
esac

[ -x "$ENGINE" ] || { echo "capture: $ENGINE not found; run cargo build -p ea-engine" >&2; exit 1; }

WORK="$(mktemp -d "${TMPDIR:-/tmp}/etheraudio-capture-net.XXXXXX")"
ENGINE_PID=""
# shellcheck disable=SC2329 # invoked by the EXIT trap
cleanup() {
    if [ -n "$ENGINE_PID" ] && kill -0 "$ENGINE_PID" 2>/dev/null; then
        kill "$ENGINE_PID" 2>/dev/null || true
        wait "$ENGINE_PID" 2>/dev/null || true
    fi
    rm -rf "$WORK"
}
trap cleanup EXIT

cat >"$WORK/config.json" <<EOF
{ "version": 2, "device_name": "capture-mac", "interface": "$LO", "rx_latency_ms": 5.0,
  "ptp": { "mode": "auto", "domain": 0, "priority1": 250, "priority2": 250 }, "sends": [] }
EOF

"$ENGINE" --config "$WORK/config.json" --interface "$LO" --api-bind "127.0.0.1:$PORT" \
    --shm-name /etheraudio-capture-net --no-ptp >"$WORK/engine.log" 2>&1 &
ENGINE_PID=$!

for _ in $(seq 1 50); do
    curl -sf "$API/status" >/dev/null 2>&1 && break
    sleep 0.2
done
curl -sf "$API/status" >/dev/null || { cat "$WORK/engine.log" >&2; exit 1; }

# A free UDP port for the source.
RTP_PORT="$(python3 -c 'import socket
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.bind(("127.0.0.1", 0))
print(s.getsockname()[1])')"

SDP="v=0\r\no=- 4243 1 IN IP4 127.0.0.1\r\ns=Desk\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=audio $RTP_PORT RTP/AVP 98\r\na=rtpmap:98 L24/48000/2\r\na=ptime:1\r\n"
KEY="$(curl -sf -X POST -H "$CT" -d "{\"sdp\":\"$SDP\"}" "$API/sources" | python3 -c 'import json, sys
print(json.load(sys.stdin)["key"])')"
curl -sf -X POST -H "$CT" \
    -d "{\"ops\":[{\"op\":\"set\",\"input\":1,\"source\":\"$KEY\",\"channel\":1}]}" \
    "$API/routes/batch" >/dev/null

# 2 s of silent L24 stereo, 1 ms packets, then nothing.
python3 - "$RTP_PORT" <<'PY'
import socket, struct, sys, time
port = int(sys.argv[1])
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
payload = bytes(2 * 48 * 3)
t0 = time.monotonic()
seq = 0
while time.monotonic() - t0 < 2.0:
    hdr = struct.pack("!BBHII", 0x80, 98, seq & 0xFFFF, (seq * 48) & 0xFFFFFFFF, 99)
    s.sendto(hdr + payload, ("127.0.0.1", port))
    seq += 1
    time.sleep(0.001)
PY

for _ in $(seq 1 100); do
    if curl -sf "$API/status" 2>/dev/null | python3 -c 'import json, sys
n = json.load(sys.stdin)["network_check"]
sys.exit(0 if n["state"] == "checked" and n["warnings"] else 1)' 2>/dev/null; then
        curl -sf "$API/status" | python3 -c 'import json, sys
d = json.load(sys.stdin)
d["_http_status"] = 200
json.dump(d, sys.stdout, indent=2, sort_keys=True)
sys.stdout.write("\n")' >"$OUT"
        echo "    fixtures/engine-status-network-warnings.json"
        exit 0
    fi
    sleep 0.2
done
echo "capture: the engine never reported the stopped stream" >&2
cat "$WORK/engine.log" >&2
exit 1
