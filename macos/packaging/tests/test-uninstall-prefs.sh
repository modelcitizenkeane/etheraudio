#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Regression test for uninstall.sh's forget_app_prefs (used by --purge): it
# must delete the app's preferences domains, current
# (org.fnlm.etheraudio.app) and from before the identifier rename
# (church.thebarn.etheraudio.app), and their routing window data folders, as
# the user logged in at the console (not as root, which $USER/$UID name
# under sudo), do nothing when nobody is logged in, and never fail under
# set -e. Runs anywhere with bash (no macOS tools): the function is
# extracted from uninstall.sh and the EA_APP_IDS line (the list of bundle
# ids) from scripts/ea-cleanup, and evaluated with stand-ins for stat, id
# and launchctl.
#
# Usage: macos/packaging/tests/test-uninstall-prefs.sh

# Must pass under macOS's /bin/bash 3.2 as well as bash 5: no bash 4+
# features (inherit_errexit, mapfile, ...).
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
UNINSTALL_SH="$HERE/../uninstall.sh"

func="$(sed -n '/^forget_app_prefs() {$/,/^}$/p' "$UNINSTALL_SH")"
[ -n "$func" ] || { echo "FAIL: forget_app_prefs not found in uninstall.sh" >&2; exit 1; }
eval "$func"
ids_line="$(grep '^EA_APP_IDS=' "$HERE/../scripts/ea-cleanup")"
[ -n "$ids_line" ] || { echo "FAIL: EA_APP_IDS not found in scripts/ea-cleanup" >&2; exit 1; }
eval "$ids_line"

# --purge must call it.
grep -q '^    forget_app_prefs$' "$UNINSTALL_SH" \
    || { echo "FAIL: uninstall.sh --purge does not call forget_app_prefs" >&2; exit 1; }

failures=0
checks=0
CALLS=""
STUB_CONSOLE=""
STUB_UID=""
STUB_LAUNCHCTL_STATUS=0

# Stand-ins for the macOS tools the function uses.
# shellcheck disable=SC2317
stat() { [ -n "$STUB_CONSOLE" ] && echo "$STUB_CONSOLE"; return 0; }
# shellcheck disable=SC2317
id() { [ -n "$STUB_UID" ] && echo "$STUB_UID"; return 0; }
# shellcheck disable=SC2317
launchctl() { CALLS="${CALLS}launchctl $*;"; return "$STUB_LAUNCHCTL_STATUS"; }

TMPOUT="$(mktemp)"
trap 'rm -f "$TMPOUT"' EXIT

# call_with_errexit FUNC: runs FUNC in the current shell, not in a command
# substitution, so set -e covers every command in it on any bash version (a
# substitution drops set -e before bash 4.4's inherit_errexit, which bash
# 3.2 lacks). A failing command in FUNC aborts the test. Output goes to
# $TMPOUT; variables FUNC sets (CALLS) stay visible here.
call_with_errexit() {
    "$1" >"$TMPOUT"
}

# run CONSOLE_USER UID LAUNCHCTL_STATUS: runs forget_app_prefs with set -e
# active (a failure aborts the test); sets OUT, which ends with the calls.
run() {
    STUB_CONSOLE="$1"
    STUB_UID="$2"
    STUB_LAUNCHCTL_STATUS="$3"
    CALLS=""
    call_with_errexit forget_app_prefs
    OUT="$(cat "$TMPOUT"; echo "CALLS=$CALLS")"
}

# Self-check of the harness: a function with a failing command must abort
# under call_with_errexit, or a "never fail under set -e" regression in
# forget_app_prefs would pass unnoticed.
# shellcheck disable=SC2317
canary_fails() { false; echo "after false"; return 0; }
set +e
(set -e; call_with_errexit canary_fails; exit 0)
canary_rc=$?
set -e
if [ "$canary_rc" -eq 0 ]; then
    echo "FAIL: harness does not stop at a failing command (set -e not in effect)" >&2
    exit 1
fi

# expect NAME CONDITION_RESULT MESSAGE
expect() {
    checks=$((checks + 1))
    if [ "$2" != "yes" ]; then
        failures=$((failures + 1))
        echo "FAIL [$1]: $3"
        echo "$OUT"
    fi
}

contains() { case "$1" in *"$2"*) echo yes ;; *) echo no ;; esac; }
lacks() { case "$1" in *"$2"*) echo no ;; *) echo yes ;; esac; }

run alice 501 0
expect "console user" "$(contains "$OUT" "launchctl asuser 501 sudo -u alice defaults delete org.fnlm.etheraudio.app;")" \
    "expected defaults delete as alice"
expect "console user, old domain" "$(contains "$OUT" "launchctl asuser 501 sudo -u alice defaults delete church.thebarn.etheraudio.app;")" \
    "expected defaults delete of the domain from before the rename"
expect "console user message" "$(contains "$OUT" "deleted the app preferences of alice (org.fnlm.etheraudio.app)")" "missing message"
expect "console user message, old" "$(contains "$OUT" "deleted the app preferences of alice (church.thebarn.etheraudio.app)")" "missing message"
for app_id in org.fnlm.etheraudio.app church.thebarn.etheraudio.app; do
    expect "web data $app_id" "$(contains "$OUT" "launchctl asuser 501 sudo -H -u alice /bin/sh -c")" \
        "expected the web data to be removed as alice"
    expect "web data $app_id" "$(contains "$OUT" "/Library/WebKit/\$1\" \"\$HOME/Library/Caches/\$1\" \"\$HOME/Library/HTTPStorages/\$1\" sh $app_id;")" \
        "expected WebKit, Caches and HTTPStorages of $app_id"
done

run alice 501 1
expect "domain absent" "$(contains "$OUT" "launchctl asuser 501")" "expected an attempt"
expect "domain absent quiet" "$(lacks "$OUT" "deleted the app preferences")" \
    "must not claim deletion when defaults failed"

for who in root loginwindow ""; do
    run "$who" 0 0
    expect "nobody logged in ($who)" "$(contains "$OUT" "app preferences kept")" "missing message"
    expect "nobody logged in ($who) no call" "$(lacks "$OUT" "launchctl")" \
        "must not run defaults for '$who'"
done

run bob "" 0
expect "unknown uid" "$(lacks "$OUT" "launchctl")" "must not run without a uid"

if [ "$failures" -ne 0 ]; then
    echo "test-uninstall-prefs: $failures of $checks checks FAILED"
    exit 1
fi
echo "test-uninstall-prefs: all $checks checks passed"
