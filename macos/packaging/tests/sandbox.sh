#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Sandbox for running the install and uninstall scripts without root and
# without touching this Mac. Sourced by test-upgrade.sh and
# test-cleanup.sh (not a test itself).
#
# - sandbox_copy makes copies of the scripts with every install path moved
#   under $ROOT (a temporary folder whose name has a space, to catch
#   missing quotes): "$EA_VOL/..." (ea-cleanup), "/Library/...",
#   "/Applications/...", "/usr/local/..." (the .command), DEST_ROOT
#   (install-dev.sh), and /bin/ps, /bin/kill and lsregister replaced by
#   stand-ins. It refuses to write a copy that still names a system path,
#   so nothing run from one can reach /Library, /Applications, /usr/local,
#   /Users, /System or a real process.
# - The macOS tools the scripts call are stand-ins in $STUBS, first on PATH.
#   They keep their state in $STATE and record every call in $CALLS:
#     launchctl  loaded jobs per domain (loaded-system, loaded-gui-<uid>);
#                bootstrap starts the plist's program as a process, bootout
#                ends it; print system / gui/<uid> lists the services as
#                launchctl does; print system/<label> shows "pid = N"
#     ps, kill   processes are lines "pid uid path" of $STATE/procs; a pid
#                listed in $STATE/stubborn ignores SIGTERM
#     pkgutil    receipts are lines of $STATE/receipts, files of a receipt
#                lines of $STATE/files-<id>
#     plutil     reads a key of an XML Info.plist; codesign reads
#                "signed:<id>" from the first line of a file
#     mdfind     prints $STATE/mdfind
#     lsregister -dump prints $STATE/lsdump (Launch Services' list of apps)
#     open       starts the app as a process of user 501
#     sudo       runs the command with HOME at the fake home, and refuses a
#                script outside the test folder or a system path
#   and stat (console user alice), id (root, alice = 501), defaults,
#   killall, chown, sleep, uname (Darwin), ditto (cp).
# - HOME is the fake home $ROOT/Users/alice.
# - The test folder is deleted at the end, after Launch Services is told to
#   forget the app bundles in it (bundles.sh).

PACKAGING_DIR="${PACKAGING_DIR:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"
# shellcheck source=SCRIPTDIR/bundles.sh
. "$PACKAGING_DIR/tests/bundles.sh"

TMP="$(mktemp -d "${TMPDIR:-/tmp}/ea-test-sandbox.XXXXXX")"
trap 'remove_test_dir "$TMP"' EXIT
TMP="$(cd "$TMP" && pwd)"
ROOT="$TMP/Macintosh HD"
STUBS="$TMP/stubs"
STATE="$TMP/state"
CALLS="$TMP/calls"
FAKE_HOME="$ROOT/Users/alice"
PKG="$TMP/pkg"
mkdir -p "$STUBS" "$STATE" "$ROOT" "$PKG/scripts"
case "$ROOT" in
    "$TMP"/*) ;;
    *) echo "sandbox: \$ROOT is not inside the test folder" >&2; exit 1 ;;
esac
export HOME="$FAKE_HOME"
unset INSTALLER_TEMP EA_EXPECTED_VERSION

NEW="org.fnlm.etheraudio"
OLD="church.thebarn.etheraudio"
TEST_VERSION="0.0.2-test.1"

# Paths the tests that source this file use.
# shellcheck disable=SC2034
{
SUPPORT="$ROOT/Library/Application Support/EtherAudio"
DAEMONS="$ROOT/Library/LaunchDaemons"
AGENTS="$ROOT/Library/LaunchAgents"
APP="$ROOT/Applications/EtherAudio.app"
LOCALIZED="$ROOT/Applications/EtherAudio.localized"
DRIVER="$ROOT/Library/Audio/Plug-Ins/HAL/EtherAudio.driver"
CLI="$ROOT/usr/local/bin/etheraudio"
LOGS="$ROOT/Library/Logs/EtherAudio"
ENGINE="$SUPPORT/etheraudiod"
APP_EXEC_TAIL="Contents/MacOS/EtherAudio"
}

# --- Checks ---------------------------------------------------------------------------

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
sandbox_done() {
    echo "$1: $checks checks, $failures failures"
    [ "$failures" -eq 0 ]
}

# --- Stand-ins ------------------------------------------------------------------------

stub() {
    printf '#!/bin/bash\necho "%s $*" >> "%s"\n%s\n' "$1" "$CALLS" "$2" > "$STUBS/$1"
    chmod 755 "$STUBS/$1"
}
# The stand-ins' bodies run later; $STATE, $ROOT and $FAKE_HOME are baked in now.
# shellcheck disable=SC2016
{
stub uname 'echo Darwin'
stub sleep 'exit 0'
stub chown 'exit 0'
stub killall 'exit 0'
stub pkill 'echo "pkill must not be used" >&2; exit 1'
stub stat 'if [ "$1" = "-f" ] && [ "$2" = "%Su" ]; then cat "'"$STATE"'/console" 2>/dev/null || echo alice; else exit 1; fi'
stub id 'if [ "$1" = "-u" ] && [ $# -eq 1 ]; then echo 0; elif [ "$2" = "alice" ]; then echo 501; elif [ "$2" = "bob" ]; then echo 502; else exit 1; fi'
stub mdfind 'cat "'"$STATE"'/mdfind" 2>/dev/null || true'
stub lsregister 'if [ "$1" = "-dump" ]; then cat "'"$STATE"'/lsdump" 2>/dev/null || true; fi'
stub ditto 'while [ $# -gt 2 ]; do shift; done; mkdir -p "$(dirname "$2")"; cp -R "$1" "$2"'
# Processes: lines "pid uid path" of $STATE/procs.
stub ps 'cat "'"$STATE"'/procs" 2>/dev/null || true'
stub kill 'procs="'"$STATE"'/procs"; sig="$1"; pid="$2"; touch "$procs"
grep -q "^$pid " "$procs" || exit 1
case "$sig" in
    -0) exit 0 ;;
    -TERM) if grep -qxF "$pid" "'"$STATE"'/stubborn" 2>/dev/null; then exit 0; fi ;;
    -KILL) ;;
    *) exit 2 ;;
esac
grep -v "^$pid " "$procs" > "$procs.new" || true; mv "$procs.new" "$procs"'
# open APP: the app starts as a process of user 501.
stub open 'procs="'"$STATE"'/procs"; n="$(cat "'"$STATE"'/nextpid" 2>/dev/null || echo 7000)"
echo "$((n + 1))" > "'"$STATE"'/nextpid"
echo "$n 501 $1/Contents/MacOS/EtherAudio" >> "$procs"'
# launchctl: loaded labels are lines of $STATE/loaded-system and
# $STATE/loaded-gui-<uid>; a running job has its pid in $STATE/pid-<label>.
stub launchctl 'st="'"$STATE"'"; root="'"$ROOT"'"; touch "$st/loaded-system" "$st/procs"
services() {
    printf "%s = {\n\tservices = {\n" "$1"
    while read -r l; do [ -n "$l" ] && printf "\t\t       0      - \t%s\n" "$l"; done < "$2"
    printf "\t}\n\n\tendpoints = {\n\t\t       0x1    M   A   %s.shm\n\t}\n}\n" "com.example.other"
}
alive() { [ -n "$1" ] && grep -q "^$1 " "$st/procs"; }
case "$1" in
    print)
        case "$2" in
            system) services system "$st/loaded-system" ;;
            system/*)
                label="${2#system/}"
                grep -qxF "$label" "$st/loaded-system" || exit 113
                pid="$(cat "$st/pid-$label" 2>/dev/null || true)"
                printf "system/%s = {\n\tstate = running\n" "$label"
                if alive "$pid"; then printf "\tpid = %s\n" "$pid"; fi
                printf "}\n" ;;
            gui/*/*)
                rest="${2#gui/}"; uid="${rest%%/*}"; label="${rest#*/}"
                grep -qxF "$label" "$st/loaded-gui-$uid" 2>/dev/null || exit 113 ;;
            gui/*)
                uid="${2#gui/}"; touch "$st/loaded-gui-$uid"
                services "gui/$uid" "$st/loaded-gui-$uid" ;;
            *) exit 64 ;;
        esac ;;
    bootout)
        case "$2" in
            system/*) label="${2#system/}"; f="$st/loaded-system" ;;
            gui/*/*) rest="${2#gui/}"; uid="${rest%%/*}"; label="${rest#*/}"; f="$st/loaded-gui-$uid" ;;
            *) exit 64 ;;
        esac
        grep -qxF "$label" "$f" 2>/dev/null || exit 3
        grep -vxF "$label" "$f" > "$f.new" || true; mv "$f.new" "$f"
        pid="$(cat "$st/pid-$label" 2>/dev/null || true)"
        if [ -n "$pid" ]; then
            grep -v "^$pid " "$st/procs" > "$st/procs.new" || true; mv "$st/procs.new" "$st/procs"
            rm -f "$st/pid-$label"
        fi ;;
    bootstrap)
        [ "$2" = "system" ] || exit 64
        label="$(awk '"'"'/<key>Label<\/key>/{getline; gsub(/.*<string>|<\/string>.*/, ""); print; exit}'"'"' "$3")"
        prog="$(awk '"'"'/<key>ProgramArguments<\/key>/{getline; getline; gsub(/.*<string>|<\/string>.*/, ""); print; exit}'"'"' "$3")"
        [ -n "$label" ] || exit 5
        if grep -qxF "$label" "$st/loaded-system"; then exit 5; fi
        echo "$label" >> "$st/loaded-system"
        if [ -n "$prog" ]; then
            n="$(cat "$st/nextpid" 2>/dev/null || echo 7000)"; echo "$((n + 1))" > "$st/nextpid"
            echo "$n 0 $root$prog" >> "$st/procs"
            echo "$n" > "$st/pid-$label"
        fi ;;
    enable) exit 0 ;;
    asuser) shift 2; exec "$@" ;;
    *) exit 0 ;;
esac'
# sudo -u USER [-H] CMD...: runs CMD with HOME at the fake home. It refuses
# to run a script outside the test folder or one whose install paths were
# not moved, and any command that names a system path.
stub sudo 'while [ $# -gt 0 ]; do case "$1" in -u) shift 2 ;; -H) shift ;; *) break ;; esac; done
case "$1" in /bin/bash|/bin/sh|bash|sh)
    case "$2" in -*|"'"$TMP"'"/*) ;; *) echo "test sudo: refusing to run $2 (outside the test folder)" >&2; exit 97 ;; esac
    if [ -f "$2" ] && grep -q -e "\"/Library/" -e "\"/Applications/" -e "\"/usr/local/" "$2"; then
        echo "test sudo: refusing to run $2 (its install paths were not moved)" >&2; exit 97
    fi ;;
esac
for arg in "$@"; do
    case "$arg" in /Library/*|/Applications/*|/usr/local/*|/System/*|/Users/*) echo "test sudo: refusing system path $arg" >&2; exit 97 ;; esac
done
export HOME="'"$FAKE_HOME"'"
exec "$@"'
# defaults delete DOMAIN: the domain is a plist in the fake home.
stub defaults 'if [ "$1" = "delete" ]; then
    f="'"$FAKE_HOME"'/Library/Preferences/$2.plist"
    [ -f "$f" ] || exit 1
    rm -f "$f"
fi'
# pkgutil [--volume V] --pkgs | --forget ID | --files ID
stub pkgutil 'state="'"$STATE"'/receipts"; touch "$state"
if [ "$1" = "--volume" ]; then shift 2; fi
case "$1" in
    --pkgs) cat "$state" ;;
    --forget) grep -qxF "$2" "$state" || exit 1; grep -vxF "$2" "$state" > "$state.new" || true; mv "$state.new" "$state" ;;
    --files) grep -qxF "$2" "$state" || exit 1; if [ -f "'"$STATE"'/files-$2" ]; then cat "'"$STATE"'/files-$2"; fi ;;
esac'
# plutil -extract KEY raw -o - FILE (XML plists only).
stub plutil 'key="$2"; awk -v k="<key>$key</key>" '"'"'index($0, k) {getline; gsub(/.*<string>|<\/string>.*/, ""); print; found=1; exit} END{exit !found}'"'"' "${!#}"'
# codesign --display: a file whose first line is "signed:ID" is signed with ID.
stub codesign 'if [ "$1" = "--display" ]; then
    f="${!#}"; first="$(head -n 1 "$f" 2>/dev/null)"
    case "$first" in
        signed:*) echo "Identifier=${first#signed:}" >&2 ;;
        *) echo "$f: code object is not signed at all" >&2; exit 1 ;;
    esac
fi'
}

# run SCRIPT ARGS...: runs a sandboxed script with the stand-ins; prints its
# output and "EXIT=<code>" when it fails.
run() {
    PATH="$STUBS:$PATH" "$@" 2>&1 || echo "EXIT=$?"
}

# sandbox_copy SRC DST: a copy of SRC whose install paths live under $ROOT
# and whose process tools are the stand-ins. Stops the test if anything in
# it could still reach this Mac.
sandbox_copy() {
    sed -e "s|\"\\\$EA_VOL/|\"$ROOT\$EA_VOL/|g" \
        -e "s|\"/Library/|\"$ROOT/Library/|g" \
        -e "s|\"/Applications/|\"$ROOT/Applications/|g" \
        -e "s|\"/usr/local/|\"$ROOT/usr/local/|g" \
        -e "s|^DEST_ROOT=\"\"\$|DEST_ROOT=\"$ROOT\"|" \
        -e "s|\"/bin/ps\"|\"$STUBS/ps\"|g" \
        -e "s|\"/bin/kill\"|\"$STUBS/kill\"|g" \
        -e "s|\"$LSREGISTER_PATH\"|\"$STUBS/lsregister\"|g" "$1" > "$2"
    chmod 755 "$2"
    # shellcheck disable=SC2016
    if grep -q -e '"/Library/' -e '"/Applications/' -e '"/usr/local/' -e '"/Users/' -e '"/System/' \
        -e '"\$EA_VOL/' -e '/bin/ps' -e '/bin/kill' -e '^DEST_ROOT=""' "$2"; then
        echo "FAIL: $(basename "$1") still names a system path after moving; stopping before running it" >&2
        exit 1
    fi
}

# sandbox_scripts: the pkg's scripts folder ($PKG/scripts, with ea-version as
# build.sh writes it), uninstall.sh and install-dev.sh in $PKG, the disk
# image's uninstaller with its bundled copies in $TMP/img.
sandbox_scripts() {
    local f
    for f in preinstall postinstall ea-cleanup; do
        sandbox_copy "$PACKAGING_DIR/scripts/$f" "$PKG/scripts/$f"
    done
    printf '%s\n' "$TEST_VERSION" > "$PKG/scripts/ea-version"
    sandbox_copy "$PACKAGING_DIR/uninstall.sh" "$PKG/uninstall.sh"
    sandbox_copy "$PACKAGING_DIR/install-dev.sh" "$PKG/install-dev.sh"
    rm -rf "$TMP/img"
    mkdir -p "$TMP/img/.bundled"
    sandbox_copy "$PACKAGING_DIR/dmg/Uninstall EtherAudio.command" "$TMP/img/Uninstall EtherAudio.command"
    sandbox_copy "$PACKAGING_DIR/uninstall.sh" "$TMP/img/.bundled/uninstall.sh"
    sandbox_copy "$PACKAGING_DIR/scripts/ea-cleanup" "$TMP/img/.bundled/ea-cleanup"
}
sandbox_scripts

# --- Fixtures -------------------------------------------------------------------------

# app_bundle PATH ID VERSION: a minimal app bundle.
app_bundle() {
    mkdir -p "$1/Contents/MacOS" "$1/Contents/Resources"
    printf '<?xml version="1.0" encoding="UTF-8"?>\n<plist version="1.0">\n<dict>\n\t<key>CFBundleIdentifier</key>\n\t<string>%s</string>\n\t<key>CFBundleShortVersionString</key>\n\t<string>%s</string>\n</dict>\n</plist>\n' "$2" "$3" > "$1/Contents/Info.plist"
    echo "app $2 $3" > "$1/Contents/MacOS/EtherAudio"
}
# driver_bundle PATH ID
driver_bundle() {
    mkdir -p "$1/Contents/MacOS"
    printf '<?xml version="1.0" encoding="UTF-8"?>\n<plist version="1.0">\n<dict>\n\t<key>CFBundleIdentifier</key>\n\t<string>%s</string>\n</dict>\n</plist>\n' "$2" > "$1/Contents/Info.plist"
    echo "driver $2" > "$1/Contents/MacOS/EtherAudio"
}
# daemon_plist FILE LABEL PROGRAM
daemon_plist() {
    mkdir -p "$(dirname "$1")"
    printf '<plist version="1.0">\n<dict>\n\t<key>Label</key>\n\t<string>%s</string>\n\t<key>ProgramArguments</key>\n\t<array>\n\t\t<string>%s</string>\n\t</array>\n</dict>\n</plist>\n' "$2" "$3" > "$1"
}
# proc PID UID PATH: a running process.
proc() {
    echo "$1 $2 $3" >> "$STATE/procs"
}
procs_matching() {
    grep -F -- "$1" "$STATE/procs" || true
}
# ea_plists: names of the EtherAudio plists in /Library/LaunchDaemons.
ea_plists() {
    local f
    for f in "$DAEMONS"/*etheraudio*.plist; do
        [ -e "$f" ] && printf '%s\n' "${f##*/}"
    done
    return 0
}
# app_procs: running EtherAudio menu bar apps (any copy).
app_procs() {
    grep -E '/EtherAudio\.app/Contents/MacOS/EtherAudio$' "$STATE/procs" || true
}
# job LABEL PID: a loaded system job whose process is PID (already a proc).
job() {
    echo "$1" >> "$STATE/loaded-system"
    if [ -n "${2:-}" ]; then echo "$2" > "$STATE/pid-$1"; fi
}

# settings: the files an install must keep byte for byte, with a reference
# copy in $TMP/settings-ref.
settings() {
    mkdir -p "$SUPPORT" "$TMP/settings-ref"
    printf '{"version":2,"sends":[{"name":"Stage Mix"}],"note":"caf\xc3\xa9 \\u00e9"}\n' > "$SUPPORT/config.json"
    printf '{"version":1}\n' > "$SUPPORT/config.json.v1-backup"
    printf 'not json\n' > "$SUPPORT/config.json.bad-1765000000"
    printf '{"queriers":{"192.168.1.0/24":1765000000}}\n' > "$SUPPORT/network-state.json"
    rm -rf "$TMP/settings-ref"
    mkdir -p "$TMP/settings-ref"
    cp -p "$SUPPORT"/config.json "$SUPPORT"/config.json.v1-backup "$SUPPORT"/config.json.bad-1765000000 \
        "$SUPPORT"/network-state.json "$TMP/settings-ref/"
}
# settings_kept NAME: every settings file is still there, byte for byte.
settings_kept() {
    local f rc
    for f in config.json config.json.v1-backup config.json.bad-1765000000 network-state.json; do
        rc=0
        cmp -s "$TMP/settings-ref/$f" "$SUPPORT/$f" || rc=1
        expect "$1: $f kept byte for byte" "$rc" "$f changed or gone"
    done
}

# reset_state: an empty Mac (no files, nothing loaded or running), alice at
# the console with a login session.
reset_state() {
    rm -rf "$ROOT" "$STATE"
    mkdir -p "$ROOT" "$STATE" "$FAKE_HOME/Library/Preferences"
    : > "$CALLS"
    : > "$STATE/procs"
    : > "$STATE/loaded-system"
    : > "$STATE/receipts"
    echo 7000 > "$STATE/nextpid"
    echo alice > "$STATE/console"
    proc 400 501 /System/Library/CoreServices/loginwindow.app/Contents/MacOS/loginwindow
    proc 401 0 /usr/sbin/coreaudiod
}

# payload [APP_PATH]: what the installer lays down between preinstall and
# postinstall (the app at APP_PATH, default /Applications/EtherAudio.app).
payload() {
    local app="${1:-$APP}"
    app_bundle "$app" "$NEW.app" "$TEST_VERSION"
    driver_bundle "$DRIVER" "$NEW.driver"
    mkdir -p "$DAEMONS" "$SUPPORT" "$(dirname "$CLI")"
    cp "$PACKAGING_DIR/$NEW.engine.plist" "$DAEMONS/$NEW.engine.plist"
    echo "new engine" > "$ENGINE"
    cp "$PKG/uninstall.sh" "$SUPPORT/uninstall.sh"
    cp "$PKG/scripts/ea-cleanup" "$SUPPORT/ea-cleanup"
    echo "signed:$NEW.cli" > "$CLI"
}

# install_pkg [APP_PATH]: preinstall, payload, postinstall as the installer
# runs them onto the running system. Output in $out. As with the installer,
# a preinstall that fails ends the install: no payload, no postinstall.
install_pkg() {
    out="$(run /bin/bash "$PKG/scripts/preinstall" /tmp/EtherAudio.pkg / /)"
    case "$out" in
        *EXIT=*) return 0 ;;
    esac
    payload "${1:-$APP}"
    out="$out
$(run /bin/bash "$PKG/scripts/postinstall" /tmp/EtherAudio.pkg / /)"
}

# new_install_in_place NAME: the checks every install must pass.
new_install_in_place() {
    local engines
    engines="$(procs_matching etheraudiod)"
    expect "$1: one engine" "$(is [ "$(printf '%s\n' "$engines" | grep -c .)" -eq 1 ])" "engines: $engines"
    contains "$1: engine from the installed path" "$engines" "0 $ENGINE"
    expect "$1: only the new label loaded" "$(is [ "$(grep etheraudio "$STATE/loaded-system" || true)" = "$NEW.engine" ])" \
        "loaded: $(tr '\n' ' ' < "$STATE/loaded-system")"
    expect "$1: app in /Applications" "$(is grep -q "$NEW.app" "$APP/Contents/Info.plist")" "no new app at $APP"
    expect "$1: no .localized copy" "$(is [ ! -e "$LOCALIZED" ])" "$LOCALIZED still there"
    expect "$1: only the current plist" "$(is [ "$(ea_plists)" = "$NEW.engine.plist" ])" "plists: $(ea_plists)"
    expect "$1: no old receipt" "$(is [ -z "$(grep "^$OLD" "$STATE/receipts" || true)" ])" "receipts: $(cat "$STATE/receipts")"
    expect "$1: app running once" "$(is [ "$(app_procs | grep -c .)" -eq 1 ])" "apps: $(app_procs)"
    contains "$1: the running app is the installed one" "$(app_procs)" "$APP/$APP_EXEC_TAIL"
    contains "$1: checks pass" "$out" "check: everything is in place"
    lacks "$1: no warning" "$out" "warning"
    lacks "$1: exits 0" "$out" "EXIT="
}
