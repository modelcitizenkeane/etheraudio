#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Captures the JSON the app decodes from a real engine into
# Tests/fixtures/engine-*.json, so the Swift tests (Tests/main.swift,
# "Real engine captures") check the app against what etheraudiod actually
# sends, not only against hand-written examples of docs/SPEC.md 7.8.
# Run it again after an API change and commit the files.
#
# Works on Linux and macOS. Needs a built engine (cargo build -p ea-engine),
# curl and python3. The engine runs with a throw-away config on
# 127.0.0.1:47911 (no PTP, its own shm name, loopback only: lo0 on macOS,
# lo on Linux, so its streams and announcements never reach a real network
# or an installed EtherAudio) and exits at the end (the channel-count
# change makes it restart itself, which by hand means exit).
#
# Usage: macos/app/Tests/capture-fixtures.sh [path/to/etheraudiod]

set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$HERE/../../.." && pwd)"
ENGINE="${1:-$REPO_ROOT/target/debug/etheraudiod}"
OUT="$HERE/fixtures"
PORT=47911
API="http://127.0.0.1:$PORT/api/v1"
CT="Content-Type: application/json"
case "$(uname -s)" in
    Darwin) LO=lo0 ;;
    *) LO=lo ;;
esac

[ -x "$ENGINE" ] || { echo "capture: $ENGINE not found; run cargo build -p ea-engine" >&2; exit 1; }

WORK="$(mktemp -d "${TMPDIR:-/tmp}/etheraudio-capture.XXXXXX")"
ENGINE_PID=""
cleanup() {
    if [ -n "$ENGINE_PID" ] && kill -0 "$ENGINE_PID" 2>/dev/null; then
        kill "$ENGINE_PID" 2>/dev/null || true
        wait "$ENGINE_PID" 2>/dev/null || true
    fi
    rm -rf "$WORK"
}
trap cleanup EXIT

"$ENGINE" --config "$WORK/config.json" --api-bind "127.0.0.1:$PORT" \
    --interface "$LO" --shm-name /etheraudio-capture --no-ptp >"$WORK/engine.log" 2>&1 &
ENGINE_PID=$!

for _ in $(seq 1 50); do
    curl -sf "$API/status" >/dev/null 2>&1 && break
    sleep 0.2
done
curl -sf "$API/status" >/dev/null || { cat "$WORK/engine.log" >&2; exit 1; }

# save NAME: pretty-prints stdin into fixtures/engine-NAME.json.
save() {
    python3 -c 'import json, sys
json.dump(json.load(sys.stdin), sys.stdout, indent=2, sort_keys=True)
sys.stdout.write("\n")' > "$OUT/engine-$1.json"
    echo "    fixtures/engine-$1.json"
}

# call NAME METHOD PATH [BODY]: one request; the body is saved, with the
# HTTP status as "_http_status" (not part of the API, read by the tests).
call() {
    local name="$1" method="$2" path="$3" body="${4:-}" resp code
    if [ -n "$body" ]; then
        resp="$(curl -s -X "$method" -H "$CT" -d "$body" -w '\n%{http_code}' "$API/$path")"
    else
        resp="$(curl -s -X "$method" -w '\n%{http_code}' "$API/$path")"
    fi
    code="${resp##*$'\n'}"
    resp="${resp%$'\n'*}"
    if [ -z "$name" ]; then
        return 0
    fi
    printf '%s' "$resp" | python3 -c 'import json, sys
d = json.load(sys.stdin)
d["_http_status"] = int(sys.argv[1])
json.dump(d, sys.stdout)' "$code" | save "$name"
}

echo "==> capturing from $ENGINE"
mkdir -p "$OUT"
call status-default GET status
call "" POST sends '{"name":"Stage Mix","outputs":"1-32"}'
KEY="$(curl -s "$API/sends" | python3 -c 'import json, sys
print([s for s in json.load(sys.stdin)["sends"] if s["name"] == "Stage Mix"][0]["local_source_key"])')"
call "" POST routes/batch "{\"ops\":[{\"op\":\"map\",\"source\":\"$KEY\",\"first_channel\":1,\"first_input\":33,\"count\":32}]}"
sleep 3
call status-routes GET status
call preset-saved POST presets '{"name":"Sunday"}'
call preset-exists POST presets '{"name":"Sunday"}'
call "" POST routes/batch '{"ops":[{"op":"clear","input":33,"count":3}]}'
call presets GET presets
call preset-dry-run POST presets/Sunday/apply '{"dry_run":true}'
call channels-conflict PUT device/channels '{"outputs":16,"inputs":16}'
call device-custom-buffer PUT device/latency '{"rx_latency_ms":7.5}'
call status-custom-buffer GET status
call lock-on PUT lock '{"locked":true}'
call locked-apply POST presets/Sunday/apply '{}'
call status-locked GET status
call "" PUT lock '{"locked":false}'
call "" PUT device/latency '{"rx_latency_ms":5}'
call device-restart PUT device/channels '{"outputs":128,"inputs":32,"prune":true}'
call status-restart-pending GET status
echo "==> done"
