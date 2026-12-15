#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Checks the uninstall flows without touching this Mac: copies of
# dmg/Uninstall EtherAudio.command and uninstall.sh get every
# "/Library/..., "/Applications/... and "/usr/local/... path moved into a
# temporary folder,
# and the macOS tools they call (sudo, pkgutil, launchctl, killall, ...)
# are stand-ins that only record their arguments. Runs on Linux and macOS.
#   - the .command: nothing installed and nothing left; only settings and
#     logs left (asks one question, runs the uninstaller with --purge);
#     installed (keep or delete the settings); "no" runs nothing; an older
#     uninstaller without --no-notes is not given it; its own closing notes
#     never mention --purge;
#   - uninstall.sh: keeping the settings keeps its own copy (so --purge can
#     delete them later) but never network-state.json (a cache); nothing kept
#     removes it and the folder, also when network-state.json was there; only
#     leftovers found means no Core Audio restart; --no-notes; the .command
#     prefers an installed uninstaller only when it uses ea-cleanup;
#   - uninstall.sh and /usr/local/bin/etheraudio: removed when its code
#     signature identifier is org.fnlm.etheraudio.cli, or it is not
#     signed and the pkg receipt lists it; kept otherwise (a copy built by
#     hand, even over a receipt that lists the path; another program);
#     /usr/local/bin itself always stays; the tool alone does not restart
#     Core Audio.
#
# Usage: macos/packaging/tests/test-uninstall-flows.sh

set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PACKAGING_DIR="$(cd "$HERE/.." && pwd)"
COMMAND_SRC="$PACKAGING_DIR/dmg/Uninstall EtherAudio.command"
UNINSTALL_SRC="$PACKAGING_DIR/uninstall.sh"
CLEANUP_SRC="$PACKAGING_DIR/scripts/ea-cleanup"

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
# App bundles only in here; Launch Services forgets them before it goes.
# shellcheck source=SCRIPTDIR/bundles.sh
. "$HERE/bundles.sh"
trap 'remove_test_dir "$TMP"' EXIT
TMP="$(cd "$TMP" && pwd)"
ROOT="$TMP/root"
STUBS="$TMP/stubs"
CALLS="$TMP/calls"
mkdir -p "$STUBS"

# move_paths SRC DST: copies a script with its absolute install paths moved
# under $ROOT ("$EA_VOL/... in ea-cleanup) and its process tools replaced by
# the stand-ins.
move_paths() {
    sed -e "s|\"/Library/|\"$ROOT/Library/|g" \
        -e "s|\"/Applications/|\"$ROOT/Applications/|g" \
        -e "s|\"/usr/local/|\"$ROOT/usr/local/|g" \
        -e "s|\"\\\$EA_VOL/|\"$ROOT\$EA_VOL/|g" \
        -e "s|\"/bin/ps\"|\"$STUBS/ps\"|g" \
        -e "s|\"/bin/kill\"|\"$STUBS/kill\"|g" "$1" > "$2"
    # shellcheck disable=SC2016
    if grep -q -e '"/Library/' -e '"/Applications/' -e '"/usr/local/' -e '"/Users/' \
        -e '"\$EA_VOL/' -e '/bin/ps' -e '/bin/kill' "$2"; then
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
stub pkgutil 'if [ "$1" = "--pkgs" ] && [ -n "${EA_STUB_RECEIPTS:-}" ]; then echo "$EA_STUB_RECEIPTS"; fi
if [ "$1" = "--files" ] && [ "$2" = "org.fnlm.etheraudio.pkg" ] && [ -n "${EA_STUB_RECEIPT_FILES:-}" ]; then printf "%s\n" "$EA_STUB_RECEIPT_FILES"; fi'
# codesign --display: a test file whose first line is "signed:ID" reads as
# signed with identifier ID, anything else as not signed.
stub codesign 'if [ "$1" = "--display" ]; then
    f="${!#}"; first="$(head -n 1 "$f" 2>/dev/null)"
    case "$first" in
        signed:*) echo "Executable=$f" >&2; echo "Identifier=${first#signed:}" >&2; echo "Format=Mach-O universal (x86_64 arm64)" >&2 ;;
        *) echo "$f: code object is not signed at all" >&2; exit 1 ;;
    esac
fi'
stub launchctl 'exit 1'
stub pkill 'exit 1'
# No processes run here.
stub ps 'exit 0'
stub kill 'exit 1'
stub killall 'exit 0'
stub stat 'echo volunteer'
stub id 'if [ $# -eq 1 ] && [ "$1" = "-u" ]; then echo 0; else echo 501; fi'
}

reset_root() {
    rm -rf "$ROOT" "$CALLS" "$TMP/img"
    mkdir -p "$ROOT/Library/Application Support/EtherAudio" "$ROOT/Library/Logs" "$TMP/img/.bundled" \
        "$ROOT/usr/local/bin"
    : > "$CALLS"
    move_paths "$COMMAND_SRC" "$TMP/img/Uninstall EtherAudio.command"
    cp "$UNINSTALL_SRC" "$TMP/img/.bundled/uninstall.sh"
    cp "$CLEANUP_SRC" "$TMP/img/.bundled/ea-cleanup"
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
CLI_DIR="$ROOT/usr/local/bin"
CLI="$CLI_DIR/etheraudio"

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

# A kept installed uninstaller (with its ea-cleanup) is preferred over the
# bundled copy.
reset_root
echo '{}' > "$SUPPORT/config.json"
cp "$UNINSTALL_SRC" "$SUPPORT/uninstall.sh"
cp "$CLEANUP_SRC" "$SUPPORT/ea-cleanup"
out="$(run_command 'y\n\n')"
contains "command: installed uninstaller used" "$(sudo_calls)" "/bin/bash $SUPPORT/uninstall.sh --yes --purge --no-notes"

# Without ea-cleanup next to it (0.0.2-alpha.5 or earlier), the bundled copy.
reset_root
echo '{}' > "$SUPPORT/config.json"
cp "$UNINSTALL_SRC" "$SUPPORT/uninstall.sh"
out="$(run_command 'y\n\n')"
contains "command: older installed uninstaller not used" "$(sudo_calls)" "/bin/bash $TMP/img/.bundled/uninstall.sh --yes --purge --no-notes"

# Only an older installed uninstaller and none on the image: that one.
reset_root
echo '{}' > "$SUPPORT/config.json"
printf '#!/bin/bash\n# uninstall.sh of an older EtherAudio\n' > "$SUPPORT/uninstall.sh"
rm -f "$TMP/img/.bundled/uninstall.sh"
out="$(run_command 'y\n\n')"
contains "command: older uninstaller as the last resort" "$(sudo_calls)" "/bin/bash $SUPPORT/uninstall.sh --yes --purge"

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
move_paths "$CLEANUP_SRC" "$TMP/ea-cleanup"

# run_uninstall ARGS...: runs the moved uninstall.sh as "root" with the stand-ins.
run_uninstall() {
    PATH="$STUBS:$PATH" /bin/bash "$TMP/uninstall.sh" "$@" 2>&1 || true
}

# Installed, keep the settings: its own copy stays with them.
reset_root
mkdir -p "$ROOT/Applications/EtherAudio.app" "$ROOT/Library/Audio/Plug-Ins/HAL/EtherAudio.driver" "$LOGS"
echo engine > "$SUPPORT/etheraudiod"
echo '{}' > "$SUPPORT/config.json"
echo '{}' > "$SUPPORT/network-state.json"
cp "$UNINSTALL_SRC" "$SUPPORT/uninstall.sh"
cp "$CLEANUP_SRC" "$SUPPORT/ea-cleanup"
out="$(run_uninstall --yes)"
expect "uninstall: app removed" "$(is [ ! -e "$ROOT/Applications/EtherAudio.app" ])" "app still there"
expect "uninstall: engine removed" "$(is [ ! -e "$SUPPORT/etheraudiod" ])" "engine still there"
expect "uninstall: config kept" "$(is [ -f "$SUPPORT/config.json" ])" "config.json gone"
expect "uninstall: network state removed" "$(is [ ! -e "$SUPPORT/network-state.json" ])" "network-state.json kept"
lacks "uninstall: network state not listed as kept" "$out" "keeping $SUPPORT/network-state.json"
expect "uninstall: own copy kept" "$(is [ -f "$SUPPORT/uninstall.sh" ])" "uninstall.sh gone although settings were kept"
expect "uninstall: ea-cleanup kept" "$(is [ -f "$SUPPORT/ea-cleanup" ])" "ea-cleanup gone although settings were kept"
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
cp "$CLEANUP_SRC" "$SUPPORT/ea-cleanup"
echo '{}' > "$SUPPORT/network-state.json"
out="$(run_uninstall --yes --no-notes)"
expect "uninstall nothing kept: folder removed" "$(is [ ! -e "$SUPPORT" ])" "support folder still there: $(ls -A "$SUPPORT" 2>/dev/null)"
contains "uninstall nothing kept: coreaudiod restarted" "$(cat "$CALLS")" "killall coreaudiod"

# --- uninstall.sh and the command-line tool -------------------------------------------

# Installed by the pkg or install-dev.sh: signed with EtherAudio's identifier.
reset_root
mkdir -p "$ROOT/Applications/EtherAudio.app"
echo 'signed:org.fnlm.etheraudio.cli' > "$CLI"
echo 'other tool' > "$CLI_DIR/other"
out="$(run_uninstall --yes --no-notes)"
expect "cli ours: removed" "$(is [ ! -e "$CLI" ])" "etheraudio still there"
expect "cli ours: folder kept" "$(is [ -d "$CLI_DIR" ])" "/usr/local/bin removed"
expect "cli ours: other file kept" "$(is [ -f "$CLI_DIR/other" ])" "another file in /usr/local/bin removed"
contains "cli ours: says so" "$out" "removing $CLI"

# Built by hand (a linker signature with another identifier), no receipt: kept.
reset_root
mkdir -p "$ROOT/Applications/EtherAudio.app"
echo 'signed:etheraudio-5f3a9c0d1e2b4a67' > "$CLI"
out="$(run_uninstall --yes --no-notes)"
expect "cli by hand: kept" "$(is [ -f "$CLI" ])" "a hand-built etheraudio was removed"
contains "cli by hand: says so" "$out" "keeping $CLI (not installed by EtherAudio)"

# Another program of that name, not signed at all: kept, even with an
# EtherAudio receipt that does not list it.
reset_root
mkdir -p "$ROOT/Applications/EtherAudio.app"
echo 'someone else' > "$CLI"
: > "$CALLS"
out="$(EA_STUB_RECEIPTS=org.fnlm.etheraudio.pkg \
    EA_STUB_RECEIPT_FILES=$'Applications/EtherAudio.app\nLibrary/Application Support/EtherAudio/etheraudiod' \
    run_uninstall --yes --no-notes)"
expect "cli other: kept" "$(is [ -f "$CLI" ])" "another program named etheraudio was removed"
expect "cli other: content unchanged" "$(is [ "$(cat "$CLI" 2>/dev/null)" = "someone else" ])" "changed"

# Listed in the pkg receipt and no readable signature: removed, and the
# receipt is read before it is forgotten.
reset_root
mkdir -p "$ROOT/Applications/EtherAudio.app"
echo 'unreadable signature' > "$CLI"
: > "$CALLS"
out="$(EA_STUB_RECEIPTS=org.fnlm.etheraudio.pkg \
    EA_STUB_RECEIPT_FILES=$'usr\nusr/local\nusr/local/bin\nusr/local/bin/etheraudio' \
    run_uninstall --yes --no-notes)"
expect "cli receipt: removed" "$(is [ ! -e "$CLI" ])" "etheraudio listed in the receipt still there"
expect "cli receipt: folder kept" "$(is [ -d "$CLI_DIR" ])" "/usr/local/bin removed"
files_line="$(grep -n '^pkgutil --files' "$CALLS" | head -n 1 | cut -d: -f1 || true)"
forget_line="$(grep -n '^pkgutil --forget' "$CALLS" | head -n 1 | cut -d: -f1 || true)"
# before A B: true when both are line numbers and A < B.
before() {
    [ -n "$1" ] && [ -n "$2" ] && [ "$1" -lt "$2" ]
}
expect "cli receipt: read before forget" "$(is before "$files_line" "$forget_line")" \
    "pkgutil --files at line '$files_line', --forget at line '$forget_line'"

# Built by hand and copied over the pkg's tool (FIRST-MAC-TEST once said
# so): kept even though the receipt lists the path, because its signature
# names another identifier.
reset_root
mkdir -p "$ROOT/Applications/EtherAudio.app"
echo 'signed:etheraudio-5f3a9c0d1e2b4a67' > "$CLI"
out="$(EA_STUB_RECEIPTS=org.fnlm.etheraudio.pkg \
    EA_STUB_RECEIPT_FILES=$'usr\nusr/local\nusr/local/bin\nusr/local/bin/etheraudio' \
    run_uninstall --yes --no-notes)"
expect "cli by hand over receipt: kept" "$(is [ -f "$CLI" ])" "a hand-built etheraudio listed in the receipt was removed"
contains "cli by hand over receipt: says so" "$out" "keeping $CLI (not installed by EtherAudio)"

# Only the tool left (EtherAudio itself gone): removed, Core Audio not restarted.
reset_root
echo 'signed:org.fnlm.etheraudio.cli' > "$CLI"
: > "$CALLS"
out="$(run_uninstall --yes --no-notes)"
expect "cli only: removed" "$(is [ ! -e "$CLI" ])" "etheraudio still there"
lacks "cli only: no coreaudiod restart" "$(cat "$CALLS")" "killall"

# No tool at all: nothing said about it, the folder stays.
reset_root
mkdir -p "$ROOT/Applications/EtherAudio.app"
out="$(run_uninstall --yes --no-notes)"
lacks "cli absent: not mentioned" "$out" "$CLI"
expect "cli absent: folder kept" "$(is [ -d "$CLI_DIR" ])" "/usr/local/bin removed"

echo "test-uninstall-flows: $checks checks, $failures failures"
[ "$failures" -eq 0 ]
