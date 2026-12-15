#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Upgrade from a build before the identifier rename (prefix
# church.thebarn.etheraudio: 0.0.2-alpha.1, alpha.2, the alpha.3 test builds
# and the alpha.4 test builds made before the rename) to the current one
# (org.fnlm.etheraudio),
# docs/SPEC.md section 11.
# Runs scripts/preinstall, scripts/postinstall and uninstall.sh against a
# temporary folder laid out like an old install, without touching this Mac:
# copies of the scripts get their install paths moved into that folder, and
# the macOS tools they call (launchctl, pkgutil, sudo, defaults, plutil,
# codesign, ...) are stand-ins that keep their state in files there (which
# daemons are loaded, which receipts exist) and record every call.
#   - pkg upgrade onto the running system: the old daemon is booted out and
#     its plist removed before the new one loads; an EtherAudio.app with the
#     old bundle id is removed before the payload (no old file survives);
#     the old driver is replaced; config.json, network-state.json and the
#     backups are kept; the old receipt is forgotten, other receipts are
#     not; running postinstall again changes nothing;
#   - postinstall alone (install-dev.sh after a failed preinstall): the old
#     daemon is booted out before the new one is bootstrapped;
#   - pkg onto another volume: no launchctl, the old plist goes, the old
#     receipt is forgotten on that volume;
#   - uninstall.sh over an old install that was never upgraded: the old
#     daemon, plist, receipt and command-line tool (signed with the old
#     identifier) go; with --purge the preferences of both bundle ids and
#     their web data folders go from the console user's home; without it
#     the settings stay;
#   - the disk image's Uninstall EtherAudio.command sees an old install and
#     uses its own uninstaller instead of an installed one from before the
#     rename.
#
# Usage: macos/packaging/tests/test-upgrade.sh

set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PACKAGING_DIR="$(cd "$HERE/.." && pwd)"

OLD="church.thebarn.etheraudio"
NEW="org.fnlm.etheraudio"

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
is() {
    if "$@"; then echo 0; else echo 1; fi
}
contains() {
    local rc=0
    case "$2" in *"$3"*) ;; *) rc=1 ;; esac
    expect "$1" "$rc" "missing '$3' in:
$2"
}
lacks() {
    local rc=0
    case "$2" in *"$3"*) rc=1 ;; esac
    expect "$1" "$rc" "unexpected '$3' in:
$2"
}
# line_of PATTERN: first line number of a call matching PATTERN (grep -F), or "".
line_of() {
    grep -n -F -- "$1" "$CALLS" | head -n 1 | cut -d: -f1 || true
}
before() {
    [ -n "$1" ] && [ -n "$2" ] && [ "$1" -lt "$2" ]
}

TMP="$(mktemp -d "${TMPDIR:-/tmp}/ea-test-upgrade.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT
TMP="$(cd "$TMP" && pwd)"
ROOT="$TMP/root"
STUBS="$TMP/stubs"
STATE="$TMP/state"
CALLS="$TMP/calls"
FAKE_HOME="$TMP/home/alice"
mkdir -p "$STUBS" "$STATE"

# Every per-user path the scripts reach goes through the stand-ins below,
# which use $FAKE_HOME. HOME points there too, so nothing can reach the
# real home folder (which may hold a real EtherAudio's preferences).
export HOME="$FAKE_HOME"
unset INSTALLER_TEMP

SUPPORT="$ROOT/Library/Application Support/EtherAudio"
DAEMONS="$ROOT/Library/LaunchDaemons"
APP="$ROOT/Applications/EtherAudio.app"
DRIVER="$ROOT/Library/Audio/Plug-Ins/HAL/EtherAudio.driver"
CLI="$ROOT/usr/local/bin/etheraudio"

# --- Stand-ins ------------------------------------------------------------------------

stub() {
    printf '#!/bin/bash\necho "%s $*" >> "%s"\n%s\n' "$1" "$CALLS" "$2" > "$STUBS/$1"
    chmod 755 "$STUBS/$1"
}
# The stand-ins' bodies run later; $STATE and $FAKE_HOME are baked in now.
# shellcheck disable=SC2016
{
stub uname 'echo Darwin'
stub sleep 'exit 0'
stub chown 'exit 0'
stub killall 'exit 0'
stub pkill 'exit 0'
stub open 'exit 0'
stub stat 'if [ "$1" = "-f" ] && [ "$2" = "%Su" ]; then echo alice; else exit 1; fi'
stub id 'if [ "$1" = "-u" ] && [ $# -eq 1 ]; then echo 0; else echo 501; fi'
# launchctl: loaded labels are lines of $STATE/loaded.
stub launchctl 'state="'"$STATE"'/loaded"; touch "$state"
case "$1" in
    print) grep -qxF "${2#system/}" "$state" ;;
    bootout) grep -vxF "${2#system/}" "$state" > "$state.new" || true; mv "$state.new" "$state" ;;
    bootstrap)
        label="$(awk '"'"'/<key>Label<\/key>/{getline; gsub(/.*<string>|<\/string>.*/, ""); print; exit}'"'"' "$3")"
        [ -n "$label" ] || exit 5
        echo "$label" >> "$state" ;;
    enable) exit 0 ;;
    asuser) shift 2; exec "$@" ;;
    *) exit 0 ;;
esac'
# sudo -u USER [-H] CMD...: runs CMD with HOME at the fake home. It refuses
# to run a script outside the test folder or one whose install paths were
# not moved (see move_paths), and any command that names a system path, so
# nothing run through it can act on this Mac.
stub sudo 'while [ $# -gt 0 ]; do case "$1" in -u) shift 2 ;; -H) shift ;; *) break ;; esac; done
case "$1" in /bin/bash|/bin/sh|bash|sh)
    case "$2" in -*|"'"$TMP"'"/*) ;; *) echo "test sudo: refusing to run $2 (outside the test folder)" >&2; exit 97 ;; esac
    if [ -f "$2" ] && grep -q -e "\"/Library/" -e "\"/Applications/" -e "\"/usr/local/" "$2"; then
        echo "test sudo: refusing to run $2 (its install paths were not moved)" >&2; exit 97
    fi ;;
esac
for arg in "$@"; do
    case "$arg" in /Library/*|/Applications/*|/usr/local/*|/System/*) echo "test sudo: refusing system path $arg" >&2; exit 97 ;; esac
done
export HOME="'"$FAKE_HOME"'"
exec "$@"'
# defaults delete DOMAIN: the domain is a plist in the fake home.
stub defaults 'if [ "$1" = "delete" ]; then
    f="'"$FAKE_HOME"'/Library/Preferences/$2.plist"
    [ -f "$f" ] || exit 1
    rm -f "$f"
fi'
# pkgutil [--volume V] --pkgs | --forget ID | --files ID: receipts are lines of $STATE/receipts.
stub pkgutil 'state="'"$STATE"'/receipts"; touch "$state"
if [ "$1" = "--volume" ]; then shift 2; fi
case "$1" in
    --pkgs) cat "$state" ;;
    --forget) grep -qxF "$2" "$state" || exit 1; grep -vxF "$2" "$state" > "$state.new" || true; mv "$state.new" "$state" ;;
    --files) grep -qxF "$2" "$state" || exit 1; if [ -f "'"$STATE"'/files-$2" ]; then cat "'"$STATE"'/files-$2"; fi ;;
esac'
# plutil -extract CFBundleIdentifier raw -o - FILE (XML plists only).
stub plutil 'awk '"'"'/<key>CFBundleIdentifier<\/key>/{getline; gsub(/.*<string>|<\/string>.*/, ""); print; found=1; exit} END{exit !found}'"'"' "${!#}"'
# codesign --display: a file whose first line is "signed:ID" is signed with ID.
stub codesign 'if [ "$1" = "--display" ]; then
    f="${!#}"; first="$(head -n 1 "$f" 2>/dev/null)"
    case "$first" in
        signed:*) echo "Identifier=${first#signed:}" >&2 ;;
        *) echo "$f: code object is not signed at all" >&2; exit 1 ;;
    esac
fi'
}

run() {
    PATH="$STUBS:$PATH" "$@" 2>&1 || echo "EXIT=$?"
}

# move_target SRC DST: a pre/postinstall copy whose "$TARGET_VOLUME/..."
# paths live under $ROOT (so "/" as the target volume means $ROOT).
move_target() {
    sed -e "s|\"\\\$TARGET_VOLUME/|\"$ROOT\$TARGET_VOLUME/|g" "$1" > "$2"
    # shellcheck disable=SC2016
    if grep -q -e '"\$TARGET_VOLUME/' -e '"/Library/' -e '"/Applications/' -e '"/usr/local/' "$2"; then
        echo "FAIL: a path in $(basename "$1") was not moved; stopping before running it" >&2
        exit 1
    fi
}
# move_paths SRC DST: as in test-uninstall-flows.sh.
move_paths() {
    sed -e "s|\"/Library/|\"$ROOT/Library/|g" \
        -e "s|\"/Applications/|\"$ROOT/Applications/|g" \
        -e "s|\"/usr/local/|\"$ROOT/usr/local/|g" "$1" > "$2"
    if grep -q -e '"/Library/' -e '"/Applications/' -e '"/usr/local/' "$2"; then
        echo "FAIL: a path in $(basename "$1") was not moved; stopping before running it" >&2
        exit 1
    fi
}
move_target "$PACKAGING_DIR/scripts/preinstall" "$TMP/preinstall"
move_target "$PACKAGING_DIR/scripts/postinstall" "$TMP/postinstall"
move_paths "$PACKAGING_DIR/uninstall.sh" "$TMP/uninstall.sh"

# app_plist ID: a minimal XML Info.plist.
app_plist() {
    printf '<?xml version="1.0" encoding="UTF-8"?>\n<plist version="1.0">\n<dict>\n\t<key>CFBundleIdentifier</key>\n\t<string>%s</string>\n</dict>\n</plist>\n' "$1"
}
daemon_plist() {
    printf '<plist version="1.0">\n<dict>\n\t<key>Label</key>\n\t<string>%s</string>\n</dict>\n</plist>\n' "$1"
}

# old_install: $ROOT laid out like an alpha.2 install or an alpha.3 test build, its daemon
# loaded, its receipt recorded, its preferences and web data in the home.
old_install() {
    rm -rf "$ROOT" "$STATE" "$FAKE_HOME" "$TMP/img"
    mkdir -p "$STATE" "$DAEMONS" "$SUPPORT" "$APP/Contents/Resources" "$DRIVER/Contents/MacOS" \
        "$ROOT/usr/local/bin" "$ROOT/Library/Logs/EtherAudio" \
        "$FAKE_HOME/Library/Preferences" "$FAKE_HOME/Library/WebKit/$OLD.app/WebsiteData/Default"
    : > "$CALLS"
    daemon_plist "$OLD.engine" > "$DAEMONS/$OLD.engine.plist"
    app_plist "$OLD.app" > "$APP/Contents/Info.plist"
    echo "only in the old app" > "$APP/Contents/Resources/old-only.txt"
    echo "old driver" > "$DRIVER/Contents/MacOS/EtherAudio"
    echo "old engine" > "$SUPPORT/etheraudiod"
    echo '{"version":2}' > "$SUPPORT/config.json"
    echo '{"version":1}' > "$SUPPORT/config.json.v1-backup"
    echo '{}' > "$SUPPORT/network-state.json"
    move_paths "$PACKAGING_DIR/uninstall.sh" "$SUPPORT/uninstall.sh"
    echo "signed:$OLD.cli" > "$CLI"
    echo "log" > "$ROOT/Library/Logs/EtherAudio/etheraudiod.log"
    echo "$OLD.engine" > "$STATE/loaded"
    printf '%s\n%s\n' "com.example.other.pkg" "$OLD.pkg" > "$STATE/receipts"
    echo "frame" > "$FAKE_HOME/Library/Preferences/$OLD.app.plist"
    echo "salt" > "$FAKE_HOME/Library/WebKit/$OLD.app/WebsiteData/Default/salt"
}

# payload: what the installer lays down between preinstall and postinstall.
payload() {
    mkdir -p "$APP/Contents/MacOS" "$DRIVER/Contents/MacOS" "$DAEMONS"
    app_plist "$NEW.app" > "$APP/Contents/Info.plist"
    echo "new app" > "$APP/Contents/MacOS/EtherAudio"
    echo "new driver" > "$DRIVER/Contents/MacOS/EtherAudio"
    cp "$PACKAGING_DIR/$NEW.engine.plist" "$DAEMONS/$NEW.engine.plist"
    echo "new engine" > "$SUPPORT/etheraudiod"
    echo "signed:$NEW.cli" > "$CLI"
}

settings_kept() {
    expect "$1: config.json kept" "$(is [ "$(cat "$SUPPORT/config.json" 2>/dev/null)" = '{"version":2}' ])" "config.json changed or gone"
    expect "$1: backup kept" "$(is [ -f "$SUPPORT/config.json.v1-backup" ])" "config.json.v1-backup gone"
    expect "$1: network state kept" "$(is [ -f "$SUPPORT/network-state.json" ])" "network-state.json gone"
}

# --- pkg upgrade onto the running system ----------------------------------------------

old_install
out="$(run /bin/bash "$TMP/preinstall" /tmp/EtherAudio.pkg / /)"
contains "preinstall: old daemon stopped" "$(cat "$CALLS")" "launchctl bootout system/$OLD.engine"
expect "preinstall: old daemon not loaded" "$(is [ -z "$(grep -xF "$OLD.engine" "$STATE/loaded" || true)" ])" "still loaded"
expect "preinstall: old plist removed" "$(is [ ! -e "$DAEMONS/$OLD.engine.plist" ])" "old plist still there"
expect "preinstall: old app removed" "$(is [ ! -e "$APP" ])" "app with the old bundle id still there"
expect "preinstall: old driver removed" "$(is [ ! -e "$DRIVER" ])" "old driver still there"
contains "preinstall: app quit" "$(cat "$CALLS")" "pkill -x EtherAudio"
settings_kept "preinstall"
lacks "preinstall: exits 0" "$out" "EXIT="

payload
: > "$CALLS"
out="$(run /bin/bash "$TMP/postinstall" /tmp/EtherAudio.pkg / /)"
lacks "postinstall: exits 0" "$out" "EXIT="
lacks "postinstall: no warning" "$out" "warning"
expect "postinstall: old receipt forgotten" "$(is [ -z "$(grep -xF "$OLD.pkg" "$STATE/receipts" || true)" ])" "old receipt still recorded"
expect "postinstall: other receipt kept" "$(is grep -qxF com.example.other.pkg "$STATE/receipts")" "an unrelated receipt was forgotten"
contains "postinstall: new daemon loaded" "$(cat "$CALLS")" "launchctl bootstrap system $DAEMONS/$NEW.engine.plist"
expect "postinstall: only the new daemon loaded" "$(is [ "$(cat "$STATE/loaded")" = "$NEW.engine" ])" "loaded: $(cat "$STATE/loaded")"
expect "postinstall: no old plist" "$(is [ ! -e "$DAEMONS/$OLD.engine.plist" ])" "old plist back"
expect "postinstall: new plist" "$(is [ -f "$DAEMONS/$NEW.engine.plist" ])" "new plist missing"
expect "postinstall: no old file in the app" "$(is [ ! -e "$APP/Contents/Resources/old-only.txt" ])" "a file of the old app survived"
contains "postinstall: Core Audio restarted" "$(cat "$CALLS")" "killall coreaudiod"
contains "postinstall: app launched for the console user" "$(cat "$CALLS")" "open $APP"
settings_kept "postinstall"

# Again (the installer run twice, or install-dev.sh): nothing more to clean up.
: > "$CALLS"
out="$(run /bin/bash "$TMP/postinstall" /tmp/EtherAudio.pkg / /)"
lacks "postinstall again: exits 0" "$out" "EXIT="
lacks "postinstall again: no forget" "$(cat "$CALLS")" "--forget"
lacks "postinstall again: old label not touched" "$(cat "$CALLS")" "bootout system/$OLD.engine"
expect "postinstall again: new daemon loaded once" "$(is [ "$(cat "$STATE/loaded")" = "$NEW.engine" ])" "loaded: $(cat "$STATE/loaded")"
settings_kept "postinstall again"

# --- postinstall alone, old daemon still loaded ---------------------------------------

old_install
payload
out="$(run /bin/bash "$TMP/postinstall" /tmp/EtherAudio.pkg / /)"
bootout_line="$(line_of "launchctl bootout system/$OLD.engine")"
bootstrap_line="$(line_of "launchctl bootstrap system")"
expect "postinstall alone: old daemon out before the new one loads" "$(is before "$bootout_line" "$bootstrap_line")" \
    "bootout at line '$bootout_line', bootstrap at line '$bootstrap_line'"
expect "postinstall alone: old plist removed" "$(is [ ! -e "$DAEMONS/$OLD.engine.plist" ])" "old plist still there"
expect "postinstall alone: only the new daemon loaded" "$(is [ "$(cat "$STATE/loaded")" = "$NEW.engine" ])" "loaded: $(cat "$STATE/loaded")"
expect "postinstall alone: old receipt forgotten" "$(is [ -z "$(grep -xF "$OLD.pkg" "$STATE/receipts" || true)" ])" "old receipt still recorded"

# --- An app with the current bundle id is left to the installer -------------------------

old_install
app_plist "$NEW.app" > "$APP/Contents/Info.plist"
out="$(run /bin/bash "$TMP/preinstall" /tmp/EtherAudio.pkg / /)"
expect "preinstall: current app not removed" "$(is [ -f "$APP/Contents/Info.plist" ])" "an app with the current bundle id was removed"

# --- pkg onto another volume ----------------------------------------------------------

old_install
out="$(run /bin/bash "$PACKAGING_DIR/scripts/preinstall" /tmp/EtherAudio.pkg "$ROOT" "$ROOT")"
payload
out="$out$(run /bin/bash "$PACKAGING_DIR/scripts/postinstall" /tmp/EtherAudio.pkg "$ROOT" "$ROOT")"
lacks "other volume: no launchctl" "$(cat "$CALLS")" "launchctl"
expect "other volume: old plist removed" "$(is [ ! -e "$DAEMONS/$OLD.engine.plist" ])" "old plist still there"
contains "other volume: receipt forgotten there" "$(cat "$CALLS")" "pkgutil --volume $ROOT --forget $OLD.pkg"
contains "other volume: says so" "$out" "services start when that system boots"
settings_kept "other volume"

# --- uninstall.sh over an old install that was never upgraded --------------------------

old_install
out="$(run /bin/bash "$TMP/uninstall.sh" --yes --no-notes)"
lacks "uninstall old: exits 0" "$out" "EXIT="
contains "uninstall old: daemon stopped" "$(cat "$CALLS")" "launchctl bootout system/$OLD.engine"
expect "uninstall old: plist removed" "$(is [ ! -e "$DAEMONS/$OLD.engine.plist" ])" "old plist still there"
expect "uninstall old: app removed" "$(is [ ! -e "$APP" ])" "app still there"
expect "uninstall old: driver removed" "$(is [ ! -e "$DRIVER" ])" "driver still there"
expect "uninstall old: tool removed" "$(is [ ! -e "$CLI" ])" "etheraudio signed with the old identifier still there"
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
out="$(run /bin/bash "$TMP/uninstall.sh" --yes --purge --no-notes)"
expect "uninstall purge: support folder removed" "$(is [ ! -e "$SUPPORT" ])" "support folder still there"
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
mkdir -p "$TMP/img/.bundled"
move_paths "$PACKAGING_DIR/dmg/Uninstall EtherAudio.command" "$TMP/img/Uninstall EtherAudio.command"
move_paths "$PACKAGING_DIR/uninstall.sh" "$TMP/img/.bundled/uninstall.sh"
# Only the old plist and receipt say it is installed.
rm -rf "$APP" "$DRIVER" "$SUPPORT/etheraudiod"
# The installed uninstaller is one from before the rename.
printf '#!/bin/bash\n# uninstall.sh of an older EtherAudio\nLABEL="%s.engine"\n# --no-notes\n' "$OLD" > "$SUPPORT/uninstall.sh"
out="$(printf 'y\nn\n\n' | PATH="$STUBS:$PATH" /bin/bash "$TMP/img/Uninstall EtherAudio.command" 2>&1 || true)"
contains "command: old install seen" "$out" "This removes EtherAudio from this Mac"
contains "command: own uninstaller used" "$(grep '^sudo ' "$CALLS" || true)" "sudo /bin/bash $TMP/img/.bundled/uninstall.sh --yes --no-notes"
expect "command: old plist removed in the test folder" "$(is [ ! -e "$DAEMONS/$OLD.engine.plist" ])" "the bundled uninstaller did not remove the old plist under $ROOT"
lacks "command: no refused call" "$out" "test sudo: refusing"
# Only the old receipt left (no files): still installed.
old_install
mkdir -p "$TMP/img/.bundled"
move_paths "$PACKAGING_DIR/dmg/Uninstall EtherAudio.command" "$TMP/img/Uninstall EtherAudio.command"
move_paths "$PACKAGING_DIR/uninstall.sh" "$TMP/img/.bundled/uninstall.sh"
rm -rf "$APP" "$DRIVER" "$SUPPORT" "$DAEMONS/$OLD.engine.plist" "$ROOT/Library/Logs/EtherAudio"
out="$(printf 'n\n\n' | PATH="$STUBS:$PATH" /bin/bash "$TMP/img/Uninstall EtherAudio.command" 2>&1 || true)"
contains "command: old receipt alone counts" "$out" "Remove EtherAudio now?"

# --- install-dev.sh runs the same scripts ----------------------------------------------

# shellcheck disable=SC2016
for script in preinstall postinstall; do
    expect "install-dev runs $script" "$(is grep -q "\"\$PACKAGING_DIR/scripts/$script\"" "$PACKAGING_DIR/install-dev.sh")" \
        "install-dev.sh does not run scripts/$script"
done

echo "test-upgrade: $checks checks, $failures failures"
[ "$failures" -eq 0 ]
