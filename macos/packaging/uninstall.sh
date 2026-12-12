#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Removes EtherAudio from this Mac (docs/SPEC.md section 11): stops and
# unloads the engine daemon, quits the menu bar app, deletes the driver, app,
# engine and launchd plist, forgets the installer receipts and restarts
# coreaudiod. The configuration (/Library/Application Support/EtherAudio/
# config.json, plus the config.json.v1-backup* copy the 0.0.2 engine makes
# when it migrates a 0.0.1 file and any config.json.bad-* files) and the
# engine log are kept unless --purge is given; --purge also deletes the
# app's preferences of the user logged in at the console.
#
# Installed copy: /Library/Application Support/EtherAudio/uninstall.sh
#
# Usage: uninstall.sh [options]
#   --purge        also delete the configuration (and its backups), the logs
#                  and the console user's app preferences
#   -y, --yes      do not ask for confirmation
#   -h, --help     show this help
#
# Asks for your password via sudo when not run as root.

set -euo pipefail

LABEL="church.thebarn.etheraudio.engine"
DRIVER="/Library/Audio/Plug-Ins/HAL/EtherAudio.driver"
APP="/Applications/EtherAudio.app"
SUPPORT_DIR="/Library/Application Support/EtherAudio"
ENGINE="$SUPPORT_DIR/etheraudiod"
SELF_COPY="$SUPPORT_DIR/uninstall.sh"
CONFIG="$SUPPORT_DIR/config.json"
PLIST="/Library/LaunchDaemons/$LABEL.plist"
LOG_DIR="/Library/Logs/EtherAudio"

PURGE=0
ASSUME_YES=0

usage() {
    sed -n '/^# Usage:/,/^#   -h, --help/p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
}

die() {
    echo "uninstall: error: $*" >&2
    exit 1
}

log() {
    echo "==> $*"
}

warn() {
    echo "uninstall: warning: $*" >&2
}

while [ $# -gt 0 ]; do
    case "$1" in
        --purge) PURGE=1 ;;
        -y|--yes) ASSUME_YES=1 ;;
        -h|--help) usage; exit 0 ;;
        *) die "unknown option: $1 (see --help)" ;;
    esac
    shift
done

[ "$(uname -s)" = "Darwin" ] || die "this uninstaller is for macOS"

if [ "$ASSUME_YES" -eq 0 ] && [ -t 0 ]; then
    if [ "$PURGE" -eq 1 ]; then
        echo "This removes EtherAudio, including its configuration and logs."
    else
        echo "This removes EtherAudio. The configuration and logs are kept (use --purge to delete them)."
    fi
    printf "Continue? [y/N] "
    answer=""
    read -r answer || true
    case "$answer" in
        y|Y|yes|YES|Yes) ;;
        *) echo "Cancelled."; exit 1 ;;
    esac
fi

if [ "$(id -u)" -ne 0 ]; then
    log "Re-running with sudo"
    if [ "$PURGE" -eq 1 ]; then
        exec sudo /bin/bash "${BASH_SOURCE[0]}" --yes --purge
    else
        exec sudo /bin/bash "${BASH_SOURCE[0]}" --yes
    fi
fi

# --- From here on we are root. --------------------------------------------------

# Engine daemon.
if launchctl print "system/$LABEL" >/dev/null 2>&1; then
    log "Stopping engine daemon $LABEL"
    launchctl bootout "system/$LABEL" 2>/dev/null || warn "launchctl bootout failed"
    i=0
    while [ "$i" -lt 20 ] && launchctl print "system/$LABEL" >/dev/null 2>&1; do
        sleep 0.5
        i=$((i + 1))
    done
else
    log "Engine daemon not loaded"
fi

# Menu bar app.
if pkill -x EtherAudio >/dev/null 2>&1; then
    log "Quit EtherAudio.app"
fi

# forget_app_prefs: deletes the app's preferences domain
# (church.thebarn.etheraudio.app: routing window frame,
# LoginItemDefaultApplied and LoginItemRegisteredPath) of the user logged in
# at the console, so a later reinstall registers the login item again on
# first launch. Goes through
# `defaults` as that user (cfprefsd caches the domain, so the plist must not
# simply be deleted). $USER and $UID are root here, so the console user is
# looked up as in postinstall. Other accounts keep their preferences. Never
# fails (set -e): `defaults delete` exits non-zero if the domain is absent.
forget_app_prefs() {
    local user uid
    user="$(stat -f %Su /dev/console 2>/dev/null || true)"
    if [ -z "$user" ] || [ "$user" = "root" ] || [ "$user" = "loginwindow" ]; then
        echo "    no user logged in at the console: app preferences kept"
        return 0
    fi
    uid="$(id -u "$user" 2>/dev/null || true)"
    if [ -z "$uid" ]; then
        return 0
    fi
    if launchctl asuser "$uid" sudo -u "$user" \
        defaults delete church.thebarn.etheraudio.app >/dev/null 2>&1; then
        echo "    deleted the app preferences of $user"
    fi
    return 0
}

# remove PATH: deletes a file or directory if present.
remove() {
    if [ -e "$1" ] || [ -L "$1" ]; then
        echo "    removing $1"
        rm -rf "$1" || warn "could not remove $1"
    fi
}

log "Removing files"
remove "$PLIST"
remove "$DRIVER"
remove "$APP"
remove "$ENGINE"
# Deleting the running script is safe: bash keeps the open file.
remove "$SELF_COPY"

if [ "$PURGE" -eq 1 ]; then
    remove "$SUPPORT_DIR"
    remove "$LOG_DIR"
    forget_app_prefs
else
    if [ -f "$CONFIG" ]; then
        echo "    keeping $CONFIG"
    fi
    for backup in "$CONFIG".v1-backup* "$CONFIG".bad-*; do
        [ -e "$backup" ] && echo "    keeping $backup"
    done
    if [ -d "$LOG_DIR" ]; then
        echo "    keeping $LOG_DIR"
    fi
    # Remove the support directory only if nothing (e.g. config) is left.
    rmdir "$SUPPORT_DIR" 2>/dev/null || true
fi

# Installer receipts (church.thebarn.etheraudio.*).
receipts="$(pkgutil --pkgs 2>/dev/null | grep '^church\.thebarn\.etheraudio\.' || true)"
if [ -n "$receipts" ]; then
    log "Forgetting installer receipts"
    while IFS= read -r pkg; do
        [ -n "$pkg" ] || continue
        pkgutil --forget "$pkg" >/dev/null || warn "pkgutil --forget $pkg failed"
        echo "    forgot $pkg"
    done <<EOF
$receipts
EOF
fi

# Core Audio drops the device once it reloads without the plug-in.
log "Restarting coreaudiod"
killall coreaudiod 2>/dev/null || warn "coreaudiod was not running"

log "EtherAudio has been removed."

# The app registers itself as a per-user login item (SMAppService). Root
# cannot remove another user's login item; without the app it launches
# nothing.
echo "    Note: an \"EtherAudio\" entry may remain under System Settings > General >"
echo "    Login Items. It does nothing now and can be removed there."
if [ "$PURGE" -eq 0 ]; then
    # Without --purge the app's preferences stay, including the record that
    # Open at Login was already set up: a reinstall then does not register
    # the login item again by itself.
    echo "    If you remove it and reinstall later, turn on Open at Login in the"
    echo "    EtherAudio menu (or uninstall with --purge)."
fi

