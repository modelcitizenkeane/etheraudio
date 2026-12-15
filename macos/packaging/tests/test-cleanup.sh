#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Every install starts from a clean slate (scripts/ea-cleanup,
# docs/SPEC.md section 11). Runs scripts/preinstall, scripts/postinstall,
# scripts/ea-cleanup, install-dev.sh and uninstall.sh in the sandbox of
# sandbox.sh (paths moved into a temporary folder, macOS tools and
# processes replaced by stand-ins), without root and without touching this
# Mac:
#   - the field report: an app with the old bundle id at /Applications and
#     running, the old daemon loaded with its engine, the new app left in
#     /Applications/EtherAudio.localized by an earlier install, the old
#     driver, plist, receipt and command-line tool, a stray copy of the app
#     elsewhere; after the install exactly one engine runs, from the
#     installed path, under the new label, the app is at
#     /Applications/EtherAudio.app and runs once, the stray copy is named
#     but kept, the settings are kept byte for byte, the engine log is
#     rotated, and every step is in install.log with a timestamp;
#   - postinstall puts a misplaced new app into /Applications, or removes
#     the misplaced copy when /Applications already has it;
#   - a copy one folder below /Applications listed in a receipt goes, a
#     deeper one or another program's app stays;
#   - an etheraudiod started by hand (that ignores SIGTERM) and an orphaned
#     one; both daemon labels loaded; launch agents in the gui domains of
#     two users and in the agent folders (only EtherAudio's go); menu bar
#     apps of two users, one from a translocated copy;
#   - the command-line tool: an old one goes, one built by hand stays;
#   - installing twice changes nothing more (idempotent); ea-cleanup run on
#     its own under set -e, twice;
#   - install-dev.sh does the same as the pkg;
#   - nothing outside the list is removed (settings, other apps and plists,
#     paths with "..", a folder on the way that is a symbolic link: the
#     .localized folder, a receipt-listed folder in /Applications, a user's
#     Library or LaunchAgents; postinstall does not move an app out of such
#     a folder either);
#   - another program's EtherAudio.app or EtherAudio.driver where the
#     install puts EtherAudio's: preinstall stops the pkg install and
#     install-dev.sh before anything changes, and nothing is installed; a
#     symbolic link at either path (even to another program's bundle) is
#     removed, what it points to stays, and the install goes on;
#   - postinstall names the copies of the app that Launch Services knows
#     for the user at the console (lsregister -dump, run as that user, read
#     only), once each, not the installed one, not in the Trash, not gone,
#     not another program's; install-dev.sh has Launch Services forget a
#     copy it puts outside /Applications;
#   - uninstall.sh removes the same things and keeps the settings.
#
# Usage: macos/packaging/tests/test-cleanup.sh

set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=SCRIPTDIR/sandbox.sh
. "$HERE/sandbox.sh"

STRAY="$FAKE_HOME/Desktop/rename-proof/sim/payload/Applications/EtherAudio.app"

# field_report: the Mac mini before the 0.0.2-alpha.5 install, plus the
# .localized copy that install left.
field_report() {
    reset_state
    settings
    app_bundle "$APP" "$OLD.app" "0.0.2-alpha.4"
    echo "only in the old app" > "$APP/Contents/Resources/old-only.txt"
    proc 500 501 "$APP/$APP_EXEC_TAIL"
    app_bundle "$LOCALIZED/EtherAudio.app" "$NEW.app" "0.0.2-alpha.5"
    : > "$LOCALIZED/.DS_Store"
    daemon_plist "$DAEMONS/$OLD.engine.plist" "$OLD.engine" "/Library/Application Support/EtherAudio/etheraudiod"
    echo "old engine" > "$ENGINE"
    proc 600 0 "$ENGINE"
    job "$OLD.engine" 600
    driver_bundle "$DRIVER" "$OLD.driver"
    echo "old uninstaller" > "$SUPPORT/uninstall.sh"
    mkdir -p "$(dirname "$CLI")"
    echo "signed:$OLD.cli" > "$CLI"
    mkdir -p "$LOGS"
    echo "engine log of the old version" > "$LOGS/etheraudiod.log"
    printf '%s\n%s\n' "com.example.other.pkg" "$OLD.pkg" > "$STATE/receipts"
    printf '%s\n' Applications/EtherAudio.app Library/Audio/Plug-Ins/HAL/EtherAudio.driver \
        usr/local/bin/etheraudio > "$STATE/files-$OLD.pkg"
    app_bundle "$STRAY" "$NEW.app" "0.0.2-alpha.4"
    printf '%s\n%s\n' "$STRAY" "$APP" > "$STATE/mdfind"
}

# --- The field report: the pkg over an old-id build ------------------------------------

field_report
out="$(run /bin/bash "$PKG/scripts/preinstall" /tmp/EtherAudio.pkg / /)"
pre_out="$out"
lacks "preinstall: exits 0" "$out" "EXIT="
contains "preinstall: asks the app to quit" "$out" "asking the EtherAudio menu bar app to quit: pid 500, user id 501, $APP/$APP_EXEC_TAIL"
contains "preinstall: app quit politely" "$(cat "$CALLS")" "kill -TERM 500"
lacks "preinstall: no SIGKILL needed" "$(cat "$CALLS")" "kill -KILL 500"
expect "preinstall: old app not running" "$(is [ -z "$(app_procs)" ])" "$(app_procs)"
contains "preinstall: old daemon stopped" "$(cat "$CALLS")" "launchctl bootout system/$OLD.engine"
expect "preinstall: no engine running" "$(is [ -z "$(procs_matching etheraudiod)" ])" "$(procs_matching etheraudiod)"
expect "preinstall: old plist removed" "$(is [ ! -e "$DAEMONS/$OLD.engine.plist" ])" "old plist still there"
expect "preinstall: old app removed" "$(is [ ! -e "$APP" ])" "old app still there"
expect "preinstall: .localized copy and folder removed" "$(is [ ! -e "$LOCALIZED" ])" "$(ls -A "$LOCALIZED" 2>/dev/null)"
expect "preinstall: old driver removed" "$(is [ ! -e "$DRIVER" ])" "driver still there"
expect "preinstall: engine removed" "$(is [ ! -e "$ENGINE" ])" "engine still there"
expect "preinstall: old uninstaller removed" "$(is [ ! -e "$SUPPORT/uninstall.sh" ])" "uninstall.sh still there"
expect "preinstall: old tool removed" "$(is [ ! -e "$CLI" ])" "etheraudio signed with the old id still there"
expect "preinstall: old receipt forgotten" "$(is [ -z "$(grep -xF "$OLD.pkg" "$STATE/receipts" || true)" ])" "$(cat "$STATE/receipts")"
expect "preinstall: other receipt kept" "$(is grep -qxF com.example.other.pkg "$STATE/receipts")" "an unrelated receipt was forgotten"
expect "preinstall: engine log rotated" "$(is [ "$(cat "$LOGS/etheraudiod.log.1" 2>/dev/null)" = "engine log of the old version" ])" "no etheraudiod.log.1"
expect "preinstall: no current engine log" "$(is [ ! -e "$LOGS/etheraudiod.log" ])" "etheraudiod.log still there"
expect "preinstall: stray copy kept" "$(is [ -f "$STRAY/Contents/Info.plist" ])" "the copy on the Desktop was touched"
settings_kept "preinstall"
# Order: jobs, then apps, then stray engines, then files.
bootout_line="$(line_of "launchctl bootout system/$OLD.engine")"
term_line="$(line_of "kill -TERM 500")"
expect "preinstall: daemon stopped before the app is asked" "$(is before "$bootout_line" "$term_line")" "bootout $bootout_line, TERM $term_line"
# The install log: every action, with a timestamp.
expect "install.log written" "$(is [ -s "$LOGS/install.log" ])" "no $LOGS/install.log"
log_text="$(cat "$LOGS/install.log" 2>/dev/null || true)"
bad_lines="$(grep -v -E '^[0-9]{4}-[0-9]{2}-[0-9]{2} [0-9]{2}:[0-9]{2}:[0-9]{2} EtherAudio [a-z-]+: ' "$LOGS/install.log" || true)"
expect "install.log: every line timestamped" "$(is [ -z "$bad_lines" ])" "lines without a timestamp: $bad_lines"
for needle in "stopping launchd job system/$OLD.engine" "removing $APP ($OLD.app)" \
    "removing $LOCALIZED/EtherAudio.app ($NEW.app)" "removing the empty folder $LOCALIZED" \
    "removing $DAEMONS/$OLD.engine.plist (launchd job $OLD.engine)" "removing $DRIVER ($OLD.driver)" \
    "removing $CLI (command-line tool)" "forgetting installer receipt $OLD.pkg" \
    "kept the previous engine log as $LOGS/etheraudiod.log.1" "cleanup done"; do
    contains "install.log: $needle" "$log_text" "$needle"
done
contains "stdout has the same lines" "$pre_out" "EtherAudio preinstall: removing $APP ($OLD.app)"

payload
out="$(run /bin/bash "$PKG/scripts/postinstall" /tmp/EtherAudio.pkg / /)"
new_install_in_place "field report"
settings_kept "field report"
contains "field report: stray copy named" "$out" "note: another copy of EtherAudio ($NEW.app 0.0.2-alpha.4) is at $STRAY; it was left alone"
expect "field report: stray copy kept" "$(is [ -f "$STRAY/Contents/Info.plist" ])" "the copy on the Desktop was removed"
expect "field report: no old file in the app" "$(is [ ! -e "$APP/Contents/Resources/old-only.txt" ])" "a file of the old app survived"
contains "field report: app launched for alice" "$(cat "$CALLS")" "open $APP"
contains "field report: check lines in install.log" "$(cat "$LOGS/install.log")" "EtherAudio postinstall: check: one engine running"
contains "field report: app check" "$out" "check: $APP is $NEW.app $TEST_VERSION"

# Installing again (the installer run twice): the same result, nothing old
# left to remove.
: > "$CALLS"
install_pkg
new_install_in_place "again"
settings_kept "again"
lacks "again: nothing to forget" "$out" "forgetting"
lacks "again: no old label stopped" "$(cat "$CALLS")" "bootout system/$OLD.engine"
contains "again: the running app is quit and started again" "$(cat "$CALLS")" "kill -TERM"

# --- postinstall puts a misplaced app into place ---------------------------------------

# The installer put the new app beside an app with another bundle id that
# it found at /Applications/EtherAudio.app (what happened with alpha.5).
reset_state
settings
payload "$LOCALIZED/EtherAudio.app"
app_bundle "$APP" "$OLD.app" "0.0.2-alpha.4"
echo "$NEW.pkg" > "$STATE/receipts"
out="$(run /bin/bash "$PKG/scripts/postinstall" /tmp/EtherAudio.pkg / /)"
contains "misplaced: moved" "$out" "the new app was put at $LOCALIZED/EtherAudio.app; moving it to $APP"
new_install_in_place "misplaced"
settings_kept "misplaced"

# /Applications already has the new app: the copy beside it goes.
reset_state
payload
app_bundle "$LOCALIZED/EtherAudio.app" "$NEW.app" "0.0.2-alpha.5"
mkdir -p "$LOCALIZED/.localized"
out="$(run /bin/bash "$PKG/scripts/postinstall" /tmp/EtherAudio.pkg / /)"
contains "stray .localized: removed" "$out" "removing $LOCALIZED/EtherAudio.app ($NEW.app)"
new_install_in_place "stray .localized"

# A .localized folder that holds something else is kept (the app in it goes).
reset_state
payload
app_bundle "$LOCALIZED/EtherAudio.app" "$NEW.app" "0.0.2-alpha.5"
echo "notes" > "$LOCALIZED/my notes.txt"
out="$(run /bin/bash "$PKG/scripts/postinstall" /tmp/EtherAudio.pkg / /)"
expect "busy .localized: app removed" "$(is [ ! -e "$LOCALIZED/EtherAudio.app" ])" "app still there"
expect "busy .localized: folder kept" "$(is [ -f "$LOCALIZED/my notes.txt" ])" "a file that is not EtherAudio's was removed"
contains "busy .localized: says so" "$out" "keeping $LOCALIZED (it holds my notes.txt)"

# --- Copies listed in a receipt ------------------------------------------------------

reset_state
settings
TOOLS="$ROOT/Applications/Audio Tools"
app_bundle "$TOOLS/EtherAudio.app" "$NEW.app" "0.0.2-alpha.5"
app_bundle "$TOOLS/Other.app" "com.example.other" "1.0"
app_bundle "$ROOT/Applications/A/B/EtherAudio.app" "$NEW.app" "0.0.2-alpha.5"
app_bundle "$ROOT/Applications/Look Alike/EtherAudio.app" "com.example.lookalike" "1.0"
echo "$NEW.pkg" > "$STATE/receipts"
printf '%s\n' "./Applications/Audio Tools/EtherAudio.app" "Applications/Audio Tools/EtherAudio.app/Contents" \
    "Applications/A/B/EtherAudio.app" "Applications/Look Alike/EtherAudio.app" > "$STATE/files-$NEW.pkg"
out="$(run /bin/bash "$PKG/scripts/preinstall" /tmp/EtherAudio.pkg / /)"
expect "receipt copy: removed" "$(is [ ! -e "$TOOLS/EtherAudio.app" ])" "the copy the receipt lists is still there"
expect "receipt copy: other app kept" "$(is [ -d "$TOOLS/Other.app" ])" "another app in that folder was removed"
expect "receipt copy: deeper copy kept" "$(is [ -d "$ROOT/Applications/A/B/EtherAudio.app" ])" "a copy two folders down was removed"
expect "receipt copy: look-alike kept" "$(is [ -d "$ROOT/Applications/Look Alike/EtherAudio.app" ])" "another program's EtherAudio.app was removed"
contains "receipt copy: look-alike named" "$out" "keeping $ROOT/Applications/Look Alike/EtherAudio.app (bundle id 'com.example.lookalike' is not EtherAudio's)"
expect "receipt copy: current receipt kept for the installer" "$(is grep -qxF "$NEW.pkg" "$STATE/receipts")" "$(cat "$STATE/receipts")"
settings_kept "receipt copy"

# --- Engines and launchd jobs ------------------------------------------------------------

reset_state
settings
payload
proc 610 0 "$ENGINE"
job "$NEW.engine" 610
proc 620 0 "$ROOT/Library/Application Support/EtherAudio/etheraudiod"
daemon_plist "$DAEMONS/$OLD.engine.plist" "$OLD.engine" "/Library/Application Support/EtherAudio/etheraudiod"
job "$OLD.engine" 620
HAND="$FAKE_HOME/src/etheraudio/target/debug/etheraudiod"
proc 900 501 "$HAND"
echo 900 > "$STATE/stubborn"
proc 910 0 "$ENGINE"
out="$(run /bin/bash "$PKG/scripts/preinstall" /tmp/EtherAudio.pkg / /)"
calls="$(cat "$CALLS")"
contains "both labels: new stopped" "$calls" "launchctl bootout system/$NEW.engine"
contains "both labels: old stopped" "$calls" "launchctl bootout system/$OLD.engine"
contains "hand-started: asked" "$out" "asking etheraudiod (not started by launchd) to quit: pid 900, user id 501, $HAND"
contains "hand-started: then stopped" "$out" "pid 900 did not quit within 10 s; stopping it"
term_line="$(line_of "kill -TERM 900")"
kill_line="$(line_of "kill -KILL 900")"
expect "hand-started: SIGTERM before SIGKILL" "$(is before "$term_line" "$kill_line")" "TERM $term_line, KILL $kill_line"
contains "orphan: stopped" "$out" "pid 910, user id 0, $ENGINE"
lacks "orphan: SIGTERM was enough" "$calls" "kill -KILL 910"
expect "engines: none left" "$(is [ -z "$(procs_matching etheraudiod)" ])" "$(procs_matching etheraudiod)"
bootout_line="$(line_of "launchctl bootout system/$OLD.engine")"
expect "engines: stray ones after the jobs" "$(is before "$bootout_line" "$term_line")" "bootout $bootout_line, TERM $term_line"
payload
out="$(run /bin/bash "$PKG/scripts/postinstall" /tmp/EtherAudio.pkg / /)"
new_install_in_place "engines"
settings_kept "engines"

# A hand-started engine that appears between preinstall and postinstall is
# stopped before the daemon loads.
proc 920 501 "$HAND"
: > "$CALLS"
out="$(run /bin/bash "$PKG/scripts/postinstall" /tmp/EtherAudio.pkg / /)"
new_install_in_place "engine started meanwhile"
term_line="$(line_of "kill -TERM 920")"
bootstrap_line="$(line_of "launchctl bootstrap system")"
expect "engine started meanwhile: stopped before the daemon loads" "$(is before "$term_line" "$bootstrap_line")" \
    "TERM $term_line, bootstrap $bootstrap_line"

# --- Agents and apps of two users -------------------------------------------------------

reset_state
settings
proc 402 502 /System/Library/CoreServices/loginwindow.app/Contents/MacOS/loginwindow
printf '%s\n' "$NEW.helper" com.example.agent > "$STATE/loaded-gui-501"
printf '%s\n' "$OLD.engine" > "$STATE/loaded-gui-502"
daemon_plist "$FAKE_HOME/Library/LaunchAgents/$NEW.helper.plist" "$NEW.helper" /usr/bin/true
daemon_plist "$FAKE_HOME/Library/LaunchAgents/com.example.agent.plist" com.example.agent /usr/bin/true
daemon_plist "$ROOT/Users/bob/Library/LaunchAgents/$OLD.engine.plist" "$OLD.engine" /usr/bin/true
daemon_plist "$AGENTS/$OLD.helper.plist" "$OLD.helper" /usr/bin/true
daemon_plist "$AGENTS/com.example.agent2.plist" com.example.agent2 /usr/bin/true
daemon_plist "$DAEMONS/com.example.daemon.plist" com.example.daemon /usr/bin/true
echo "com.example.daemon" >> "$STATE/loaded-system"
app_bundle "$APP" "$NEW.app" "0.0.2-alpha.5"
proc 510 502 "$APP/$APP_EXEC_TAIL"
TRANSLOCATED="$ROOT/private/var/folders/xy/T/AppTranslocation/1234/d/EtherAudio.app"
proc 511 501 "$TRANSLOCATED/$APP_EXEC_TAIL"
proc 512 501 "$ROOT/Applications/Some Other.app/Contents/MacOS/EtherAudio Helper"
out="$(run /bin/bash "$PKG/scripts/preinstall" /tmp/EtherAudio.pkg / /)"
calls="$(cat "$CALLS")"
contains "agents: alice's EtherAudio agent stopped" "$calls" "launchctl bootout gui/501/$NEW.helper"
contains "agents: bob's EtherAudio agent stopped" "$calls" "launchctl bootout gui/502/$OLD.engine"
lacks "agents: other agent left running" "$calls" "bootout gui/501/com.example.agent"
lacks "agents: other daemon left running" "$calls" "bootout system/com.example.daemon"
for f in "$FAKE_HOME/Library/LaunchAgents/$NEW.helper.plist" "$ROOT/Users/bob/Library/LaunchAgents/$OLD.engine.plist" \
    "$AGENTS/$OLD.helper.plist"; do
    expect "agents: $(basename "$f") removed" "$(is [ ! -e "$f" ])" "$f still there"
done
for f in "$FAKE_HOME/Library/LaunchAgents/com.example.agent.plist" "$AGENTS/com.example.agent2.plist" \
    "$DAEMONS/com.example.daemon.plist"; do
    expect "agents: $(basename "$f") kept" "$(is [ -f "$f" ])" "$f was removed"
done
contains "apps: bob's app quit" "$out" "pid 510, user id 502"
contains "apps: translocated copy quit" "$out" "pid 511, user id 501, $TRANSLOCATED/$APP_EXEC_TAIL"
expect "apps: none of ours left" "$(is [ -z "$(app_procs)" ])" "$(app_procs)"
expect "apps: another program left running" "$(is [ -n "$(procs_matching "EtherAudio Helper")" ])" "a process that is not EtherAudio's was stopped"
payload
out="$(run /bin/bash "$PKG/scripts/postinstall" /tmp/EtherAudio.pkg / /)"
new_install_in_place "two users"
settings_kept "two users"

# --- The command-line tool ------------------------------------------------------------

reset_state
mkdir -p "$(dirname "$CLI")"
echo "signed:$OLD.cli" > "$CLI"
out="$(run /bin/bash "$PKG/scripts/preinstall" /tmp/EtherAudio.pkg / /)"
expect "tool: old one removed" "$(is [ ! -e "$CLI" ])" "etheraudio signed $OLD.cli still there"
echo "signed:etheraudio-5f3a9c0d1e2b4a67" > "$CLI"
out="$(run /bin/bash "$PKG/scripts/preinstall" /tmp/EtherAudio.pkg / /)"
expect "tool: built by hand kept" "$(is [ -f "$CLI" ])" "a hand-built etheraudio was removed"
contains "tool: says the install replaces it" "$out" "not removing $CLI (not installed by EtherAudio); the install replaces it with EtherAudio's etheraudio command"
lacks "tool: does not claim to keep it" "$out" "keeping $CLI"

# --- ea-cleanup on its own, under set -e, twice --------------------------------------------

field_report
out="$(run /bin/bash "$PKG/scripts/ea-cleanup" --upgrade)"
lacks "ea-cleanup: exits 0" "$out" "EXIT="
contains "ea-cleanup: done" "$out" "EtherAudio ea-cleanup: cleanup done"
expect "ea-cleanup: app gone" "$(is [ ! -e "$APP" ])" "app still there"
settings_kept "ea-cleanup"
out="$(run /bin/bash "$PKG/scripts/ea-cleanup" --upgrade)"
lacks "ea-cleanup again: exits 0" "$out" "EXIT="
lacks "ea-cleanup again: nothing to remove" "$out" "removing"
lacks "ea-cleanup again: nothing to stop" "$out" "asking"
lacks "ea-cleanup again: no warning" "$out" "warning"
settings_kept "ea-cleanup again"
out="$(run /bin/bash "$PKG/scripts/ea-cleanup" --bogus)"
contains "ea-cleanup: unknown option" "$out" "unknown option: --bogus"

# --- install-dev.sh ---------------------------------------------------------------------

field_report
DIST="$TMP/dist"
STAGED="$DIST/root.noindex"
rm -rf "$DIST"
app_bundle "$STAGED/Applications/EtherAudio.app" "$NEW.app" "$TEST_VERSION"
driver_bundle "$STAGED/Library/Audio/Plug-Ins/HAL/EtherAudio.driver" "$NEW.driver"
mkdir -p "$STAGED/Library/Application Support/EtherAudio" "$STAGED/Library/LaunchDaemons" "$STAGED/usr/local/bin"
echo "new engine" > "$STAGED/Library/Application Support/EtherAudio/etheraudiod"
cp "$PACKAGING_DIR/uninstall.sh" "$STAGED/Library/Application Support/EtherAudio/uninstall.sh"
cp "$PACKAGING_DIR/scripts/ea-cleanup" "$STAGED/Library/Application Support/EtherAudio/ea-cleanup"
cp "$PACKAGING_DIR/$NEW.engine.plist" "$STAGED/Library/LaunchDaemons/$NEW.engine.plist"
echo "signed:$NEW.cli" > "$STAGED/usr/local/bin/etheraudio"
# The pkg's ea-version is not there for install-dev.sh: it passes the version.
rm -f "$PKG/scripts/ea-version"
out="$(run /bin/bash "$PKG/install-dev.sh" --dist "$DIST")"
printf '%s\n' "$TEST_VERSION" > "$PKG/scripts/ea-version"
new_install_in_place "install-dev"
settings_kept "install-dev"
contains "install-dev: cleaned up" "$out" "removing $LOCALIZED/EtherAudio.app ($NEW.app)"
contains "install-dev: version checked" "$out" "check: $APP is $NEW.app $TEST_VERSION"
expect "install-dev: ea-cleanup installed" "$(is [ -f "$SUPPORT/ea-cleanup" ])" "no $SUPPORT/ea-cleanup"
expect "install-dev: old receipt forgotten" "$(is [ -z "$(grep -xF "$OLD.pkg" "$STATE/receipts" || true)" ])" "$(cat "$STATE/receipts")"
# Here the app went into the test folder, not /Applications: install-dev.sh
# has Launch Services forget that copy at once.
contains "install-dev: Launch Services forgets a copy outside /Applications" "$(cat "$CALLS")" "lsregister -u $APP"

# --- Copies Launch Services knows ---------------------------------------------------------

# lsdump_record PATH ID: one app record as lsregister -dump prints it.
lsdump_record() {
    printf '%s\n' "--------------------------------------------------------------------------------" \
        "bundle id:                  EtherAudio (0x54f8)" \
        "path:                       $1 (0x88a8)" \
        "directory:                  ${1%/*}" \
        "name:                       EtherAudio" \
        "identifier:                 $2" \
        "version:                    0.0.2 ({length = 32})"
}
LS_COPY="$FAKE_HOME/Desktop/ea-stress/proof run/EtherAudio.app"
LS_BOTH="$FAKE_HOME/Downloads/EtherAudio.app"
LS_TRASHED="$FAKE_HOME/.Trash/EtherAudio.app"
LS_GONE="$FAKE_HOME/Desktop/deleted/EtherAudio.app"
LS_OTHER="$ROOT/Applications/Other Tools/EtherAudio.app"
ls_mac() {
    reset_state
    settings
    app_bundle "$LS_COPY" "$NEW.app" "0.0.2-alpha.5"
    app_bundle "$LS_BOTH" "$OLD.app" "0.0.2-alpha.2"
    app_bundle "$LS_TRASHED" "$NEW.app" "0.0.2-alpha.4"
    app_bundle "$LS_OTHER" com.example.lookalike 1.0
    printf '%s\n' "$LS_BOTH" > "$STATE/mdfind"
    {
        echo "Checking data integrity..."
        lsdump_record "$APP" "$NEW.app"
        lsdump_record "$LS_COPY" "$NEW.app"
        lsdump_record "$LS_BOTH" "$OLD.app"
        lsdump_record "$LS_TRASHED" "$NEW.app"
        lsdump_record "$LS_GONE" "$NEW.app"
        lsdump_record "$LS_OTHER" com.example.lookalike
        printf '%s\n' "--------------------------------------------------------------------------------" \
            "claim id:                   Folder (0x1234)" "path:                       $LS_COPY/Contents"
    } > "$STATE/lsdump"
}
ls_mac
install_pkg
new_install_in_place "Launch Services"
contains "Launch Services: read as the console user" "$(cat "$CALLS")" "launchctl asuser 501 sudo -u alice $STUBS/lsregister -dump"
expect "Launch Services: only read" "$(is [ -z "$(grep '^lsregister ' "$CALLS" | grep -vxF 'lsregister -dump' || true)" ])" \
    "$(grep '^lsregister ' "$CALLS")"
contains "Launch Services: copy named" "$out" "note: macOS knows another copy of EtherAudio ($NEW.app 0.0.2-alpha.5) at $LS_COPY (Launch Services of alice) and may open it when EtherAudio is opened by name; it was left alone."
expect "Launch Services: a copy Spotlight also found is named once" "$(is [ "$(printf '%s\n' "$out" | grep -c -F "$LS_BOTH")" -eq 1 ])" \
    "$(printf '%s\n' "$out" | grep -F "$LS_BOTH")"
contains "Launch Services: that one by Spotlight" "$out" "note: another copy of EtherAudio ($OLD.app 0.0.2-alpha.2) is at $LS_BOTH; it was left alone"
for not_named in "$LS_TRASHED" "$LS_GONE" "$LS_OTHER" "at $APP" "$LS_COPY/Contents"; do
    lacks "Launch Services: not named: $not_named" "$out" "$not_named"
done
expect "Launch Services: copies kept" "$(is [ -d "$LS_COPY" ] && [ -d "$LS_BOTH" ] && [ -d "$LS_TRASHED" ] && [ -d "$LS_OTHER" ])" "a copy was removed"

# Nobody at the console: nobody's list to read.
ls_mac
echo loginwindow > "$STATE/console"
install_pkg
lacks "Launch Services: no console user, not read" "$(cat "$CALLS")" "lsregister"
lacks "Launch Services: no console user, nothing named" "$out" "macOS knows"

# --- Nothing outside the list ---------------------------------------------------------

reset_state
settings
app_bundle "$ROOT/Applications/Other.app" com.example.other 1.0
daemon_plist "$DAEMONS/com.example.daemon.plist" com.example.daemon /usr/bin/true
app_bundle "$APP" com.example.lookalike 1.0
# Each call in its own shell that sources the sandboxed ea-cleanup.
refuse() {
    PATH="$STUBS:$PATH" /bin/bash -c '. "$1"; ea_set_target /; ea_remove "$2"' sh "$PKG/scripts/ea-cleanup" "$1" 2>&1 || true
}
for victim in "$SUPPORT/config.json" "$SUPPORT/network-state.json" "$SUPPORT" "$LOGS" \
    "$ROOT/Applications/Other.app" "$DAEMONS/com.example.daemon.plist" \
    "$ROOT/Applications/../Applications/EtherAudio.app" "$ROOT/Applications" "$ROOT/Library/LaunchDaemons"; do
    out="$(refuse "$victim")"
    contains "refused: $victim" "$out" "not removing $victim"
done
expect "refused: other app kept" "$(is [ -d "$ROOT/Applications/Other.app" ])" "removed"
expect "refused: other plist kept" "$(is [ -f "$DAEMONS/com.example.daemon.plist" ])" "removed"
settings_kept "refused"
out="$(run /bin/bash "$PKG/scripts/ea-cleanup" --upgrade)"
expect "look-alike at /Applications kept" "$(is grep -q com.example.lookalike "$APP/Contents/Info.plist")" "another program's EtherAudio.app was removed"
contains "look-alike named" "$out" "keeping $APP (bundle id 'com.example.lookalike' is not EtherAudio's)"

# --- Folders on the way that are symbolic links ------------------------------------------

# A user (or anyone who can write there) puts a link where a folder of the
# list should be. Root must not follow it: what the link points to stays.
reset_state
settings
DESK="$TMP/desk"
ELSEWHERE="$TMP/elsewhere"
BOBLIB="$TMP/bob-library"
rm -rf "$DESK" "$ELSEWHERE" "$BOBLIB"
app_bundle "$DESK/EtherAudio.app" "$NEW.app" "0.0.2-alpha.5"
mkdir -p "$ROOT/Applications"
ln -s "$DESK" "$LOCALIZED"
app_bundle "$ELSEWHERE/tools/EtherAudio.app" "$NEW.app" "0.0.2-alpha.5"
ln -s "$ELSEWHERE/tools" "$ROOT/Applications/Linked Tools"
echo "$NEW.pkg" > "$STATE/receipts"
printf '%s\n' "Applications/Linked Tools/EtherAudio.app" > "$STATE/files-$NEW.pkg"
mkdir -p "$ROOT/Users/bob/Library" "$ELSEWHERE/agents"
daemon_plist "$ELSEWHERE/agents/$NEW.x.plist" "$NEW.x" /usr/bin/true
ln -s "$ELSEWHERE/agents" "$ROOT/Users/bob/Library/LaunchAgents"
mkdir -p "$ROOT/Users/carol" "$BOBLIB/LaunchAgents"
daemon_plist "$BOBLIB/LaunchAgents/$OLD.engine.plist" "$OLD.engine" /usr/bin/true
ln -s "$BOBLIB" "$ROOT/Users/carol/Library"
out="$(run /bin/bash "$PKG/scripts/ea-cleanup" --upgrade)"
lacks "links: exits 0" "$out" "EXIT="
expect "links: app behind the .localized link kept" "$(is [ -f "$DESK/EtherAudio.app/Contents/Info.plist" ])" "removed through $LOCALIZED"
expect "links: app behind a receipt folder link kept" "$(is [ -f "$ELSEWHERE/tools/EtherAudio.app/Contents/Info.plist" ])" "removed through Linked Tools"
expect "links: plist behind a LaunchAgents link kept" "$(is [ -f "$ELSEWHERE/agents/$NEW.x.plist" ])" "removed through bob's LaunchAgents"
expect "links: plist behind a Library link kept" "$(is [ -f "$BOBLIB/LaunchAgents/$OLD.engine.plist" ])" "removed through carol's Library"
expect "links: the links themselves kept" "$(is [ -L "$LOCALIZED" ] && [ -L "$ROOT/Applications/Linked Tools" ] && [ -L "$ROOT/Users/bob/Library/LaunchAgents" ] && [ -L "$ROOT/Users/carol/Library" ])" "a link was removed"
for named in "$LOCALIZED/EtherAudio.app" "$ROOT/Applications/Linked Tools/EtherAudio.app" \
    "$ROOT/Users/bob/Library/LaunchAgents/$NEW.x.plist" "$ROOT/Users/carol/Library/LaunchAgents/$OLD.engine.plist"; do
    contains "links: named" "$out" "not removing $named (a folder on its path is a symbolic link)"
done
lacks "links: nothing removed" "$out" "EtherAudio ea-cleanup: removing"
settings_kept "links"

# postinstall does not move the new app out of a folder reached through a
# link, even when /Applications has none.
reset_state
payload "$DESK/EtherAudio.app"
mkdir -p "$ROOT/Applications"
ln -s "$DESK" "$LOCALIZED"
out="$(run /bin/bash "$PKG/scripts/postinstall" /tmp/EtherAudio.pkg / /)"
lacks "links: postinstall exits 0" "$out" "EXIT="
contains "links: postinstall does not move it" "$out" "not moving $LOCALIZED/EtherAudio.app to $APP (a folder on its path is a symbolic link)"
expect "links: postinstall left the app where the link points" "$(is [ -f "$DESK/EtherAudio.app/Contents/Info.plist" ])" "moved or removed through $LOCALIZED"
expect "links: postinstall put nothing at /Applications" "$(is [ ! -e "$APP" ])" "an app was moved to $APP"

# --- Another program's bundle where EtherAudio's goes ------------------------------------

# The pkg replaces whatever bundle is at these paths, so preinstall stops
# the install first, before it changes anything.
lookalike_mac() {
    reset_state
    settings
    app_bundle "$APP" com.example.lookalike 1.0
    daemon_plist "$DAEMONS/$OLD.engine.plist" "$OLD.engine" "/Library/Application Support/EtherAudio/etheraudiod"
    echo "old engine" > "$ENGINE"
    proc 600 0 "$ENGINE"
    job "$OLD.engine" 600
    printf '%s\n' "$OLD.pkg" > "$STATE/receipts"
}
lookalike_mac
: > "$CALLS"
install_pkg
contains "look-alike app: preinstall fails" "$out" "EXIT=1"
contains "look-alike app: says why" "$out" "error: $APP belongs to another program (bundle id 'com.example.lookalike'), and installing EtherAudio would replace it. Nothing was removed or installed."
expect "look-alike app: kept" "$(is grep -q com.example.lookalike "$APP/Contents/Info.plist")" "another program's EtherAudio.app was replaced"
expect "look-alike app: nothing installed" "$(is [ ! -e "$DRIVER" ] && [ ! -e "$DAEMONS/$NEW.engine.plist" ] && [ ! -e "$CLI" ])" "the payload went in"
expect "look-alike app: old EtherAudio untouched" "$(is [ -f "$DAEMONS/$OLD.engine.plist" ] && [ -f "$ENGINE" ] && grep -qxF "$OLD.pkg" "$STATE/receipts")" "the cleanup ran"
lacks "look-alike app: no job stopped" "$(cat "$CALLS")" "bootout"
lacks "look-alike app: no postinstall" "$out" "EtherAudio postinstall"
settings_kept "look-alike app"

lookalike_mac
rm -rf "$APP"
driver_bundle "$DRIVER" com.example.otherdriver
install_pkg
contains "look-alike driver: preinstall fails" "$out" "EXIT=1"
contains "look-alike driver: says why" "$out" "error: $DRIVER belongs to another program (bundle id 'com.example.otherdriver')"
expect "look-alike driver: kept" "$(is grep -q com.example.otherdriver "$DRIVER/Contents/Info.plist")" "another program's EtherAudio.driver was replaced"
expect "look-alike driver: nothing installed" "$(is [ ! -e "$APP" ] && [ ! -e "$DAEMONS/$NEW.engine.plist" ])" "the payload went in"

# install-dev.sh stops the same way, before it copies anything.
lookalike_mac
out="$(run /bin/bash "$PKG/install-dev.sh" --dist "$DIST")"
contains "look-alike install-dev: stops" "$out" "preinstall stopped the install (see the error above); nothing was installed"
contains "look-alike install-dev: says why" "$out" "error: $APP belongs to another program"
expect "look-alike install-dev: app kept" "$(is grep -q com.example.lookalike "$APP/Contents/Info.plist")" "install-dev.sh replaced another program's EtherAudio.app"
expect "look-alike install-dev: nothing installed" "$(is [ ! -e "$DRIVER" ] && [ ! -e "$DAEMONS/$NEW.engine.plist" ] && [ ! -e "$CLI" ])" "install-dev.sh copied files"

# A bundle without a readable Info.plist, or with an EtherAudio bundle id,
# is EtherAudio's (a broken or older copy): the install goes on.
reset_state
mkdir -p "$APP/Contents"
driver_bundle "$DRIVER" "$OLD.driver"
install_pkg
new_install_in_place "broken app and old driver"

# A symbolic link at the app or the driver path, even to another program's
# bundle: the cleanup removes the link (what it points to stays), so the
# payload goes into a real folder there and never through the link.
reset_state
OTHER_DRIVER="${DRIVER%/*}/Other.driver"
driver_bundle "$OTHER_DRIVER" com.example.otherdriver
ln -s Other.driver "$DRIVER"
app_bundle "$ROOT/Applications/Other.app" com.example.other 1.0
ln -s Other.app "$APP"
install_pkg
new_install_in_place "links at the install paths"
contains "links at the install paths: driver link removed" "$out" "removing $DRIVER (a link)"
contains "links at the install paths: app link removed" "$out" "removing $APP (a link)"
expect "links at the install paths: other driver kept" \
    "$(is grep -q com.example.otherdriver "$OTHER_DRIVER/Contents/Info.plist")" "another program's driver was replaced"
expect "links at the install paths: other app kept" \
    "$(is grep -q com.example.other "$ROOT/Applications/Other.app/Contents/Info.plist")" "another program's app was replaced"
expect "links at the install paths: real folders now" \
    "$(is [ -d "$DRIVER" ] && [ ! -L "$DRIVER" ] && [ -d "$APP" ] && [ ! -L "$APP" ])" "a link is still there"

# --- uninstall.sh removes the same things -------------------------------------------------

field_report
printf '%s\n' "$NEW.helper" > "$STATE/loaded-gui-501"
daemon_plist "$FAKE_HOME/Library/LaunchAgents/$NEW.helper.plist" "$NEW.helper" /usr/bin/true
proc 900 501 "$HAND"
cp "$PKG/uninstall.sh" "$SUPPORT/uninstall.sh"
cp "$PKG/scripts/ea-cleanup" "$SUPPORT/ea-cleanup"
out="$(run /bin/bash "$SUPPORT/uninstall.sh" --yes --no-notes)"
lacks "uninstall: exits 0" "$out" "EXIT="
for gone in "$APP" "$LOCALIZED" "$DRIVER" "$ENGINE" "$DAEMONS/$OLD.engine.plist" "$CLI" \
    "$FAKE_HOME/Library/LaunchAgents/$NEW.helper.plist" "$SUPPORT/network-state.json"; do
    expect "uninstall: $gone removed" "$(is [ ! -e "$gone" ])" "still there"
done
expect "uninstall: nothing running" "$(is [ -z "$(procs_matching etheraudiod)$(app_procs)" ])" "$(cat "$STATE/procs")"
expect "uninstall: nothing loaded" "$(is [ -z "$(cat "$STATE/loaded-system" "$STATE/loaded-gui-501")" ])" "$(cat "$STATE/loaded-system" "$STATE/loaded-gui-501")"
expect "uninstall: no EtherAudio receipt" "$(is [ -z "$(grep etheraudio "$STATE/receipts" || true)" ])" "$(cat "$STATE/receipts")"
for kept in config.json config.json.v1-backup config.json.bad-1765000000; do
    expect "uninstall: $kept kept" "$(is cmp -s "$TMP/settings-ref/$kept" "$SUPPORT/$kept")" "changed or gone"
done
expect "uninstall: own copies kept with the settings" "$(is [ -f "$SUPPORT/uninstall.sh" ] && [ -f "$SUPPORT/ea-cleanup" ])" "$(ls -A "$SUPPORT")"
expect "uninstall: stray copy kept" "$(is [ -d "$STRAY" ])" "the copy on the Desktop was removed"
contains "uninstall: Core Audio restarted" "$(cat "$CALLS")" "killall coreaudiod"
contains "uninstall: logged" "$(cat "$LOGS/install.log")" "EtherAudio uninstall: removing $APP ($OLD.app)"

sandbox_done test-cleanup
