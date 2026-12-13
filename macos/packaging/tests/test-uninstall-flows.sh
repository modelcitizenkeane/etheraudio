#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Checks the uninstall flows without touching this Mac: copies of
# dmg/Uninstall EtherAudio.command and uninstall.sh get every
# "/Library/... and "/Applications/... path moved into a temporary folder,
# and the macOS tools they call (sudo, pkgutil, launchctl, killall, ...)
# are stand-ins that only record their arguments. Runs on Linux and macOS.
#   - the .command: nothing installed and nothing left; only settings and
#     logs left (asks one question, runs the uninstaller with --purge);
#     installed (keep or delete the settings); "no" runs nothing; an older
#     uninstaller without --no-notes is not given it; its own closing notes
#     never mention --purge;
#   - uninstall.sh: keeping the settings keeps its own copy (so --purge can
#     delete them later); nothing kept removes it and the folder; only
#     leftovers found means no Core Audio restart; --no-notes.
#
# Usage: macos/packaging/tests/test-uninstall-flows.sh

set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PACKAGING_DIR="$(cd "$HERE/.." && pwd)"
COMMAND_SRC="$PACKAGING_DIR/dmg/Uninstall EtherAudio.command"
UNINSTALL_SRC="$PACKAGING_DIR/uninstall.sh"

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

# contains NAME TEXT NEEDLE / lacks NAME TEXT NEEDLE
contains() {
    local rc=0
    case "$2" in *"$3"*) ;; *) rc=1 ;; esac
    expect "$1" "$rc" "missing '$3' in:
$2"
}
# is TEST...: prints 0 when the test command succeeds, else 1 (for expect).
is() {
    if "$@"; then echo 0; else echo 1; fi
}
lacks() {
    local rc=0
    case "$2" in *"$3"*) rc=1 ;; esac
    expect "$1" "$rc" "unexpected '$3' in:
$2"
}

TMP="$(mktemp -d "${TMPDIR:-/tmp}/ea-test-uninstall.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT
TMP="$(cd "$TMP" && pwd)"
ROOT="$TMP/root"
STUBS="$TMP/stubs"
CALLS="$TMP/calls"
mkdir -p "$STUBS"

# move_paths SRC DST: copies a script with its absolute install paths moved under $ROOT.
move_paths() {
    sed -e "s|\"/Library/|\"$ROOT/Library/|g" \
        -e "s|\"/Applications/|\"$ROOT/Applications/|g" "$1" > "$2"
    if grep -q -e '"/Library/' -e '"/Applications/' "$2"; then
        echo "FAIL: a path in $(basename "$1") was not moved; stopping before running it" >&2
        exit 1
    fi
}

# Stand-ins. Each records "name args" in $CALLS.
stub() {
    printf '#!/bin/bash\necho "%s $*" >> "%s"\n%s\n' "$1" "$CALLS" "$2" > "$STUBS/$1"
    chmod 755 "$STUBS/$1"
}
# The stand-ins' bodies are run later, not expanded here.
# shellcheck disable=SC2016
{
stub uname 'echo Darwin'
stub sudo 'exit 0'
stub pkgutil 'if [ "$1" = "--pkgs" ] && [ -n "${EA_STUB_RECEIPTS:-}" ]; then echo "$EA_STUB_RECEIPTS"; fi'
stub launchctl 'exit 1'
stub pkill 'exit 1'
stub killall 'exit 0'
stub stat 'echo volunteer'
stub id 'if [ $# -eq 1 ] && [ "$1" = "-u" ]; then echo 0; else echo 501; fi'
}

reset_root() {
    rm -rf "$ROOT" "$CALLS" "$TMP/img"
    mkdir -p "$ROOT/Library/Application Support/EtherAudio" "$ROOT/Library/Logs" "$TMP/img/.bundled"
    : > "$CALLS"
    move_paths "$COMMAND_SRC" "$TMP/img/Uninstall EtherAudio.command"
    cp "$UNINSTALL_SRC" "$TMP/img/.bundled/uninstall.sh"
}

# run_command ANSWERS: runs the moved .command with the given answers (one per line).
run_command() {
    printf '%b' "$1" | PATH="$STUBS:$PATH" /bin/bash "$TMP/img/Uninstall EtherAudio.command" 2>&1 || true
}

sudo_calls() {
    grep '^sudo ' "$CALLS" || true
}

SUPPORT="$ROOT/Library/Application Support/EtherAudio"
LOGS="$ROOT/Library/Logs/EtherAudio"

# --- The .command ------------------------------------------------------------------

reset_root
rmdir "$SUPPORT"
out="$(run_command '\n')"
contains "command: nothing at all" "$out" "is not installed on this Mac. Nothing to remove."
expect "command: nothing at all, no sudo" "$(is [ -z "$(sudo_calls)" ])" "sudo ran: $(sudo_calls)"

# Only what an earlier uninstall kept: one question, purge.
reset_root
echo '{}' > "$SUPPORT/config.json"
mkdir -p "$LOGS"
out="$(run_command 'n\n\n')"
contains "command: leftovers listed" "$out" "$SUPPORT/config.json"
contains "command: leftovers listed" "$out" "$LOGS"
contains "command: leftovers question" "$out" "Delete the leftover settings and logs?"
contains "command: leftovers no" "$out" "Nothing was removed."
lacks "command: leftovers no restart warning" "$out" "Core Audio restarts"
expect "command: leftovers no, no sudo" "$(is [ -z "$(sudo_calls)" ])" "sudo ran: $(sudo_calls)"

: > "$CALLS"
out="$(run_command 'y\n\n')"
contains "command: leftovers yes" "$out" "The EtherAudio settings and logs have been deleted."
contains "command: leftovers purge" "$(sudo_calls)" "/bin/bash $TMP/img/.bundled/uninstall.sh --yes --purge --no-notes"

# A kept installed uninstaller is preferred over the bundled copy.
reset_root
echo '{}' > "$SUPPORT/config.json"
cp "$UNINSTALL_SRC" "$SUPPORT/uninstall.sh"
out="$(run_command 'y\n\n')"
contains "command: installed uninstaller used" "$(sudo_calls)" "/bin/bash $SUPPORT/uninstall.sh --yes --purge --no-notes"

# Installed: "no" runs nothing.
reset_root
mkdir -p "$ROOT/Applications/EtherAudio.app" "$ROOT/Library/Audio/Plug-Ins/HAL/EtherAudio.driver"
out="$(run_command 'n\n\n')"
contains "command: installed no" "$out" "Nothing was removed."
contains "command: installed explains" "$out" "Core Audio restarts"
expect "command: installed no, no sudo" "$(is [ -z "$(sudo_calls)" ])" "sudo ran: $(sudo_calls)"

# Installed, keep the settings.
: > "$CALLS"
out="$(run_command 'y\nn\n\n')"
contains "command: keep" "$(sudo_calls)" "/bin/bash $TMP/img/.bundled/uninstall.sh --yes --no-notes"
lacks "command: keep, no purge" "$(sudo_calls)" "--purge"
contains "command: keep note" "$out" "double-click"
contains "command: keep note" "$out" "Uninstall EtherAudio\" again and answer y."
contains "command: keep note" "$out" "turn on Open at Login in its menu"
lacks "command: no flags shown" "$out" "--purge"

# Installed, delete the settings.
: > "$CALLS"
out="$(run_command 'y\ny\n\n')"
contains "command: purge" "$(sudo_calls)" "/bin/bash $TMP/img/.bundled/uninstall.sh --yes --purge --no-notes"
lacks "command: purge, no keep note" "$out" "were kept"

# An older uninstaller without --no-notes does not get it.
printf '#!/bin/bash\n# uninstall.sh of an older EtherAudio\n' > "$TMP/img/.bundled/uninstall.sh"
: > "$CALLS"
out="$(run_command 'y\nn\n\n')"
contains "command: older uninstaller" "$(sudo_calls)" "/bin/bash $TMP/img/.bundled/uninstall.sh --yes"
lacks "command: older uninstaller, no --no-notes" "$(sudo_calls)" "--no-notes"

# --- uninstall.sh --------------------------------------------------------------------

move_paths "$UNINSTALL_SRC" "$TMP/uninstall.sh"

# run_uninstall ARGS...: runs the moved uninstall.sh as "root" with the stand-ins.
run_uninstall() {
    PATH="$STUBS:$PATH" /bin/bash "$TMP/uninstall.sh" "$@" 2>&1 || true
}

# Installed, keep the settings: its own copy stays with them.
reset_root
mkdir -p "$ROOT/Applications/EtherAudio.app" "$ROOT/Library/Audio/Plug-Ins/HAL/EtherAudio.driver" "$LOGS"
echo engine > "$SUPPORT/etheraudiod"
echo '{}' > "$SUPPORT/config.json"
cp "$UNINSTALL_SRC" "$SUPPORT/uninstall.sh"
out="$(run_uninstall --yes)"
expect "uninstall: app removed" "$(is [ ! -e "$ROOT/Applications/EtherAudio.app" ])" "app still there"
expect "uninstall: engine removed" "$(is [ ! -e "$SUPPORT/etheraudiod" ])" "engine still there"
expect "uninstall: config kept" "$(is [ -f "$SUPPORT/config.json" ])" "config.json gone"
expect "uninstall: own copy kept" "$(is [ -f "$SUPPORT/uninstall.sh" ])" "uninstall.sh gone although settings were kept"
contains "uninstall: coreaudiod restarted" "$(cat "$CALLS")" "killall coreaudiod"
contains "uninstall: notes" "$out" "Login Items"

# Later, --purge with only the leftovers: all gone, no Core Audio restart.
: > "$CALLS"
out="$(run_uninstall --yes --purge --no-notes)"
expect "uninstall purge: support folder removed" "$(is [ ! -e "$SUPPORT" ])" "support folder still there"
expect "uninstall purge: logs removed" "$(is [ ! -e "$LOGS" ])" "logs still there"
lacks "uninstall purge: no coreaudiod restart" "$(cat "$CALLS")" "killall"
contains "uninstall purge: says so" "$out" "Core Audio was not restarted"
lacks "uninstall purge: --no-notes" "$out" "Login Items"

# Installed, nothing to keep: its own copy and the folder go.
reset_root
mkdir -p "$ROOT/Applications/EtherAudio.app"
cp "$UNINSTALL_SRC" "$SUPPORT/uninstall.sh"
out="$(run_uninstall --yes --no-notes)"
expect "uninstall nothing kept: folder removed" "$(is [ ! -e "$SUPPORT" ])" "support folder still there: $(ls -A "$SUPPORT" 2>/dev/null)"
contains "uninstall nothing kept: coreaudiod restarted" "$(cat "$CALLS")" "killall coreaudiod"

echo "test-uninstall-flows: $checks checks, $failures failures"
[ "$failures" -eq 0 ]
