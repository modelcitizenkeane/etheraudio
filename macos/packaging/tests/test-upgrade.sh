#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Upgrade from a build before the identifier rename (prefix
# church.thebarn.etheraudio: 0.0.2-alpha.1, alpha.2, the alpha.3 test builds
# and the alpha.4 test builds made before the rename) to the current one
# (org.fnlm.etheraudio), docs/SPEC.md section 11. Runs scripts/preinstall,
# scripts/postinstall, uninstall.sh and the disk image's uninstaller in the
# sandbox of sandbox.sh (paths moved into a temporary folder, macOS tools
# and processes replaced by stand-ins), without touching this Mac:
#   - pkg upgrade onto the running system: the old daemon is booted out and
#     its plist removed before the new one loads; an EtherAudio.app with the
#     old bundle id is removed before the payload (no old file survives);
#     the old driver is replaced; config.json, network-state.json and the
#     backups are kept; the old receipt is forgotten, other receipts are
#     not; running postinstall again changes nothing;
#   - postinstall alone (install-dev.sh after a failed preinstall): the old
#     daemon is booted out before the new one is bootstrapped;
#   - pkg onto another volume: no launchctl and no process touched, the old
#     plist goes, the old receipt is forgotten on that volume;
#   - uninstall.sh over an old install that was never upgraded: the old
#     daemon, plist, receipt and command-line tool (signed with the old
#     identifier) go; with --purge the preferences of both bundle ids and
#     their web data folders go from the console user's home; without it
#     the settings stay;
#   - the disk image's Uninstall EtherAudio.command sees an old install and
#     uses its own uninstaller instead of an installed one from before the
#     rename (or from before ea-cleanup).
# test-cleanup.sh covers the rest of the clean slate.
#
# Usage: macos/packaging/tests/test-upgrade.sh

set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=SCRIPTDIR/sandbox.sh
. "$HERE/sandbox.sh"

# old_install: $ROOT laid out like an alpha.2 install or an alpha.3 test
# build: its daemon loaded and running, its app running, its receipt
# recorded, its preferences and web data in the home.
old_install() {
    reset_state
    settings
    mkdir -p "$FAKE_HOME/Library/WebKit/$OLD.app/WebsiteData/Default" "$LOGS" "$(dirname "$CLI")"
    daemon_plist "$DAEMONS/$OLD.engine.plist" "$OLD.engine" "/Library/Application Support/EtherAudio/etheraudiod"
    app_bundle "$APP" "$OLD.app" "0.0.2-alpha.2"
    echo "only in the old app" > "$APP/Contents/Resources/old-only.txt"
    driver_bundle "$DRIVER" "$OLD.driver"
    echo "old engine" > "$ENGINE"
    proc 600 0 "$ENGINE"
    job "$OLD.engine" 600
    proc 500 501 "$APP/$APP_EXEC_TAIL"
    sandbox_copy "$PACKAGING_DIR/uninstall.sh" "$SUPPORT/uninstall.sh"
    echo "signed:$OLD.cli" > "$CLI"
    echo "log" > "$LOGS/etheraudiod.log"
    printf '%s\n%s\n' "com.example.other.pkg" "$OLD.pkg" > "$STATE/receipts"
    echo "frame" > "$FAKE_HOME/Library/Preferences/$OLD.app.plist"
    echo "salt" > "$FAKE_HOME/Library/WebKit/$OLD.app/WebsiteData/Default/salt"
}

# --- pkg upgrade onto the running system ----------------------------------------------

old_install
out="$(run /bin/bash "$PKG/scripts/preinstall" /tmp/EtherAudio.pkg / /)"
contains "preinstall: old daemon stopped" "$(cat "$CALLS")" "launchctl bootout system/$OLD.engine"
expect "preinstall: old daemon not loaded" "$(is [ -z "$(grep -xF "$OLD.engine" "$STATE/loaded-system" || true)" ])" "still loaded"
expect "preinstall: old plist removed" "$(is [ ! -e "$DAEMONS/$OLD.engine.plist" ])" "old plist still there"
expect "preinstall: old app removed" "$(is [ ! -e "$APP" ])" "app with the old bundle id still there"
expect "preinstall: old driver removed" "$(is [ ! -e "$DRIVER" ])" "old driver still there"
contains "preinstall: app quit" "$(cat "$CALLS")" "kill -TERM 500"
lacks "preinstall: pkill not used" "$(cat "$CALLS")" "pkill"
settings_kept "preinstall"
lacks "preinstall: exits 0" "$out" "EXIT="

payload
: > "$CALLS"
out="$(run /bin/bash "$PKG/scripts/postinstall" /tmp/EtherAudio.pkg / /)"
lacks "postinstall: exits 0" "$out" "EXIT="
lacks "postinstall: no warning" "$out" "warning"
expect "postinstall: old receipt forgotten" "$(is [ -z "$(grep -xF "$OLD.pkg" "$STATE/receipts" || true)" ])" "old receipt still recorded"
expect "postinstall: other receipt kept" "$(is grep -qxF com.example.other.pkg "$STATE/receipts")" "an unrelated receipt was forgotten"
contains "postinstall: new daemon loaded" "$(cat "$CALLS")" "launchctl bootstrap system $DAEMONS/$NEW.engine.plist"
expect "postinstall: only the new daemon loaded" "$(is [ "$(cat "$STATE/loaded-system")" = "$NEW.engine" ])" "loaded: $(cat "$STATE/loaded-system")"
expect "postinstall: no old plist" "$(is [ ! -e "$DAEMONS/$OLD.engine.plist" ])" "old plist back"
expect "postinstall: new plist" "$(is [ -f "$DAEMONS/$NEW.engine.plist" ])" "new plist missing"
expect "postinstall: no old file in the app" "$(is [ ! -e "$APP/Contents/Resources/old-only.txt" ])" "a file of the old app survived"
contains "postinstall: Core Audio restarted" "$(cat "$CALLS")" "killall coreaudiod"
contains "postinstall: app launched for the console user" "$(cat "$CALLS")" "open $APP"
new_install_in_place "postinstall"
settings_kept "postinstall"

# Again (the installer run twice, or install-dev.sh): nothing more to clean up.
: > "$CALLS"
out="$(run /bin/bash "$PKG/scripts/postinstall" /tmp/EtherAudio.pkg / /)"
lacks "postinstall again: exits 0" "$out" "EXIT="
lacks "postinstall again: no forget" "$(cat "$CALLS")" "--forget"
lacks "postinstall again: old label not touched" "$(cat "$CALLS")" "bootout system/$OLD.engine"
new_install_in_place "postinstall again"
settings_kept "postinstall again"

# --- postinstall alone, old daemon still loaded ---------------------------------------

old_install
payload
: > "$CALLS"
out="$(run /bin/bash "$PKG/scripts/postinstall" /tmp/EtherAudio.pkg / /)"
bootout_line="$(line_of "launchctl bootout system/$OLD.engine")"
bootstrap_line="$(line_of "launchctl bootstrap system")"
expect "postinstall alone: old daemon out before the new one loads" "$(is before "$bootout_line" "$bootstrap_line")" \
    "bootout at line '$bootout_line', bootstrap at line '$bootstrap_line'"
expect "postinstall alone: old plist removed" "$(is [ ! -e "$DAEMONS/$OLD.engine.plist" ])" "old plist still there"
expect "postinstall alone: only the new daemon loaded" "$(is [ "$(cat "$STATE/loaded-system")" = "$NEW.engine" ])" "loaded: $(cat "$STATE/loaded-system")"
expect "postinstall alone: old receipt forgotten" "$(is [ -z "$(grep -xF "$OLD.pkg" "$STATE/receipts" || true)" ])" "old receipt still recorded"
expect "postinstall alone: one engine" "$(is [ "$(procs_matching etheraudiod | grep -c .)" -eq 1 ])" "$(procs_matching etheraudiod)"

# --- pkg onto another volume ----------------------------------------------------------

# The real scripts (not moved): the target volume is the test folder.
old_install
mkdir -p "$TMP/vol-scripts"
for f in preinstall postinstall ea-cleanup; do
    cp "$PACKAGING_DIR/scripts/$f" "$TMP/vol-scripts/$f"
done
out="$(run /bin/bash "$TMP/vol-scripts/preinstall" /tmp/EtherAudio.pkg "$ROOT" "$ROOT")"
payload
out="$out$(run /bin/bash "$TMP/vol-scripts/postinstall" /tmp/EtherAudio.pkg "$ROOT" "$ROOT")"
lacks "other volume: no launchctl" "$(cat "$CALLS")" "launchctl"
lacks "other volume: no process touched" "$(cat "$CALLS")" "kill"
expect "other volume: old daemon still 'loaded' on this Mac" "$(is grep -qxF "$OLD.engine" "$STATE/loaded-system")" "the running system's jobs were touched"
expect "other volume: old plist removed" "$(is [ ! -e "$DAEMONS/$OLD.engine.plist" ])" "old plist still there"
contains "other volume: receipt forgotten there" "$(cat "$CALLS")" "pkgutil --volume $ROOT --forget $OLD.pkg"
contains "other volume: says so" "$out" "services start when that system boots"
contains "other volume: logged there" "$(cat "$LOGS/install.log")" "EtherAudio preinstall: volume $ROOT is not the running system"
settings_kept "other volume"

# --- uninstall.sh over an old install that was never upgraded --------------------------

old_install
out="$(run /bin/bash "$PKG/uninstall.sh" --yes --no-notes)"
lacks "uninstall old: exits 0" "$out" "EXIT="
contains "uninstall old: daemon stopped" "$(cat "$CALLS")" "launchctl bootout system/$OLD.engine"
expect "uninstall old: plist removed" "$(is [ ! -e "$DAEMONS/$OLD.engine.plist" ])" "old plist still there"
expect "uninstall old: app removed" "$(is [ ! -e "$APP" ])" "app still there"
expect "uninstall old: driver removed" "$(is [ ! -e "$DRIVER" ])" "driver still there"
expect "uninstall old: tool removed" "$(is [ ! -e "$CLI" ])" "etheraudio signed with the old identifier still there"
expect "uninstall old: app quit" "$(is [ -z "$(app_procs)" ])" "$(app_procs)"
expect "uninstall old: receipt forgotten" "$(is [ -z "$(grep -xF "$OLD.pkg" "$STATE/receipts" || true)" ])" "old receipt still recorded"
expect "uninstall old: other receipt kept" "$(is grep -qxF com.example.other.pkg "$STATE/receipts")" "an unrelated receipt was forgotten"
expect "uninstall old: config kept" "$(is [ -f "$SUPPORT/config.json" ])" "config.json gone without --purge"
expect "uninstall old: prefs kept" "$(is [ -f "$FAKE_HOME/Library/Preferences/$OLD.app.plist" ])" "preferences gone without --purge"
contains "uninstall old: Core Audio restarted" "$(cat "$CALLS")" "killall coreaudiod"

# Later, --purge: the settings, and the preferences and web data of both ids.
echo "frame" > "$FAKE_HOME/Library/Preferences/$NEW.app.plist"
mkdir -p "$FAKE_HOME/Library/WebKit/$NEW.app" "$FAKE_HOME/Library/Caches/$OLD.app" "$FAKE_HOME/Library/HTTPStorages/$NEW.app"
mkdir -p "$FAKE_HOME/Library/WebKit/com.example.other"
: > "$CALLS"
out="$(run /bin/bash "$PKG/uninstall.sh" --yes --purge --no-notes)"
expect "uninstall purge: support folder removed" "$(is [ ! -e "$SUPPORT" ])" "support folder still there"
expect "uninstall purge: logs removed" "$(is [ ! -e "$LOGS" ])" "log folder still there"
for id in "$OLD.app" "$NEW.app"; do
    expect "uninstall purge: prefs $id" "$(is [ ! -e "$FAKE_HOME/Library/Preferences/$id.plist" ])" "preferences of $id still there"
    for dir in WebKit Caches HTTPStorages; do
        expect "uninstall purge: $dir/$id" "$(is [ ! -e "$FAKE_HOME/Library/$dir/$id" ])" "$dir/$id still there"
    done
done
expect "uninstall purge: other apps' data kept" "$(is [ -d "$FAKE_HOME/Library/WebKit/com.example.other" ])" "another app's WebKit folder was removed"
contains "uninstall purge: says so" "$out" "deleted the app preferences of alice ($OLD.app)"

# --- The disk image's Uninstall EtherAudio.command over an old install -----------------

old_install
# Only the old plist and receipt say it is installed.
rm -rf "$APP" "$DRIVER" "$ENGINE"
# The installed uninstaller is one from before the rename.
printf '#!/bin/bash\n# uninstall.sh of an older EtherAudio\nLABEL="%s.engine"\n# --no-notes\n' "$OLD" > "$SUPPORT/uninstall.sh"
out="$(printf 'y\nn\n\n' | PATH="$STUBS:$PATH" /bin/bash "$TMP/img/Uninstall EtherAudio.command" 2>&1 || true)"
contains "command: old install seen" "$out" "This removes EtherAudio from this Mac"
contains "command: own uninstaller used" "$(grep '^sudo ' "$CALLS" || true)" "sudo /bin/bash $TMP/img/.bundled/uninstall.sh --yes --no-notes"
expect "command: old plist removed in the test folder" "$(is [ ! -e "$DAEMONS/$OLD.engine.plist" ])" "the bundled uninstaller did not remove the old plist under $ROOT"
lacks "command: no refused call" "$out" "test sudo: refusing"

# An installed uninstaller of 0.0.2-alpha.5 (knows the new names, not
# ea-cleanup): the disk image's own copy is used too.
old_install
printf '#!/bin/bash\n# uninstall.sh of 0.0.2-alpha.5\nLABEL="%s.engine"\n# --no-notes\n' "$NEW" > "$SUPPORT/uninstall.sh"
: > "$CALLS"
out="$(printf 'y\nn\n\n' | PATH="$STUBS:$PATH" /bin/bash "$TMP/img/Uninstall EtherAudio.command" 2>&1 || true)"
contains "command: alpha.5 uninstaller replaced" "$(grep '^sudo ' "$CALLS" || true)" "sudo /bin/bash $TMP/img/.bundled/uninstall.sh"

# Only the old receipt left (no files): still installed.
old_install
rm -rf "$APP" "$DRIVER" "$SUPPORT" "$DAEMONS/$OLD.engine.plist" "$LOGS"
out="$(printf 'n\n\n' | PATH="$STUBS:$PATH" /bin/bash "$TMP/img/Uninstall EtherAudio.command" 2>&1 || true)"
contains "command: old receipt alone counts" "$out" "Remove EtherAudio now?"

# --- install-dev.sh runs the same scripts ----------------------------------------------

# shellcheck disable=SC2016
for script in preinstall postinstall; do
    expect "install-dev runs $script" "$(is grep -q "\"\$PACKAGING_DIR/scripts/$script\"" "$PACKAGING_DIR/install-dev.sh")" \
        "install-dev.sh does not run scripts/$script"
done

sandbox_done test-upgrade
