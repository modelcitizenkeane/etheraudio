#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Removes EtherAudio from this Mac (docs/SPEC.md section 11): stops and
# unloads the engine daemon, quits the menu bar app, deletes the driver, app,
# engine and launchd plist, deletes the command-line tool
# /usr/local/bin/etheraudio when it is EtherAudio's (never the folder),
# forgets the installer receipts and restarts coreaudiod. The configuration (/Library/Application Support/EtherAudio/
# config.json, plus the config.json.v1-backup* copy the 0.0.2 engine makes
# when it migrates a 0.0.1 file and any config.json.bad-* files) and the
# engine log are kept unless --purge is given; --purge also deletes the
# app's preferences of the user logged in at the console. When settings or
# logs are kept, the installed copy of this script is kept with them, so
# running it again with --purge deletes them later. Core Audio is restarted
# only when EtherAudio itself was found (not when only kept settings and
# logs are left). network-state.json (the engine's memory of another IGMP
# querier on the network, a cache rather than a setting) is always removed.
#
# Also removes what builds before the identifier rename left (prefix
# church.thebarn.etheraudio, docs/SPEC.md section 11): their launch daemon
# label and plist, installer receipt, command-line tool signature and app
# preferences, so it uninstalls an older EtherAudio as well as this one.
#
# Installed copy: /Library/Application Support/EtherAudio/uninstall.sh
#
# Usage: uninstall.sh [options]
#   --purge        also delete the configuration (and its backups), the logs
#                  and the console user's app preferences
#   -y, --yes      do not ask for confirmation
#   --no-notes     leave out the closing notes about Login Items (the disk
#                  image's "Uninstall EtherAudio" prints its own)
#   -h, --help     show this help
#
# Asks for your password via sudo when not run as root.

set -euo pipefail

LABEL="org.fnlm.etheraudio.engine"
# Before the rename (0.0.2-alpha.1, alpha.2, the test builds alpha.3 and the
# alpha.4 test builds made before the rename).
OLD_LABEL="church.thebarn.etheraudio.engine"
DRIVER="/Library/Audio/Plug-Ins/HAL/EtherAudio.driver"
APP="/Applications/EtherAudio.app"
SUPPORT_DIR="/Library/Application Support/EtherAudio"
ENGINE="$SUPPORT_DIR/etheraudiod"
SELF_COPY="$SUPPORT_DIR/uninstall.sh"
CONFIG="$SUPPORT_DIR/config.json"
# The engine's cache of a querier heard on the network (SPEC 7.9): never kept.
NET_STATE="$SUPPORT_DIR/network-state.json"
PLIST="/Library/LaunchDaemons/$LABEL.plist"
OLD_PLIST="/Library/LaunchDaemons/$OLD_LABEL.plist"
LOG_DIR="/Library/Logs/EtherAudio"
CLI="/usr/local/bin/etheraudio"
# build.sh signs the command-line tool with this identifier.
CLI_ID="org.fnlm.etheraudio.cli"
PKG_ID="org.fnlm.etheraudio.pkg"
# The same before the rename.
OLD_CLI_ID="church.thebarn.etheraudio.cli"
OLD_PKG_ID="church.thebarn.etheraudio.pkg"
# The menu bar app's bundle ids: its preferences domains and data folders.
APP_IDS="org.fnlm.etheraudio.app church.thebarn.etheraudio.app"
# Installer receipts of this and earlier builds.
RECEIPT_PATTERN='^\(org\.fnlm\|church\.thebarn\)\.etheraudio\.'

PURGE=0
ASSUME_YES=0
NOTES=1
# Set to 1 when any part of EtherAudio (not just kept settings) is found.
FOUND=0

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
        --no-notes) NOTES=0 ;;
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
    again=(--yes)
    [ "$PURGE" -eq 0 ] || again+=(--purge)
    [ "$NOTES" -eq 1 ] || again+=(--no-notes)
    exec sudo /bin/bash "${BASH_SOURCE[0]}" "${again[@]}"
fi

# --- From here on we are root. --------------------------------------------------

# Engine daemon (and the one of a build before the rename).
daemon_found=0
for label in "$LABEL" "$OLD_LABEL"; do
    if launchctl print "system/$label" >/dev/null 2>&1; then
        FOUND=1
        daemon_found=1
        log "Stopping engine daemon $label"
        launchctl bootout "system/$label" 2>/dev/null || warn "launchctl bootout $label failed"
        i=0
        while [ "$i" -lt 20 ] && launchctl print "system/$label" >/dev/null 2>&1; do
            sleep 0.5
            i=$((i + 1))
        done
    fi
done
if [ "$daemon_found" -eq 0 ]; then
    log "Engine daemon not loaded"
fi

# Menu bar app.
if pkill -x EtherAudio >/dev/null 2>&1; then
    FOUND=1
    log "Quit EtherAudio.app"
fi

# forget_app_prefs: for each of the app's bundle ids ($APP_IDS, current
# and before the rename), deletes the preferences domain (routing window
# frame, LoginItemDefaultApplied, LoginItemRegisteredPath,
# LegacyDataMigrated) and the routing window's web data
# (~/Library/WebKit/<id>, ~/Library/Caches/<id>, ~/Library/HTTPStorages/<id>)
# of the user logged in at the console, so a later reinstall registers the
# login item again on first launch. Goes through `defaults` as that user
# (cfprefsd caches the domain, so the plist must not simply be deleted).
# $USER and $UID are root here, so the console user is looked up as in
# postinstall. Other accounts keep their preferences. Never fails (set -e):
# `defaults delete` exits non-zero if the domain is absent.
forget_app_prefs() {
    local user uid id
    user="$(stat -f %Su /dev/console 2>/dev/null || true)"
    if [ -z "$user" ] || [ "$user" = "root" ] || [ "$user" = "loginwindow" ]; then
        echo "    no user logged in at the console: app preferences kept"
        return 0
    fi
    uid="$(id -u "$user" 2>/dev/null || true)"
    if [ -z "$uid" ]; then
        return 0
    fi
    for id in $APP_IDS; do
        if launchctl asuser "$uid" sudo -u "$user" \
            defaults delete "$id" >/dev/null 2>&1; then
            echo "    deleted the app preferences of $user ($id)"
        fi
        # As the user, in the user's own home (-H sets HOME to it). The
        # single quotes are intended: that shell expands $HOME and $1.
        # shellcheck disable=SC2016
        launchctl asuser "$uid" sudo -H -u "$user" /bin/sh -c \
            'rm -rf "$HOME/Library/WebKit/$1" "$HOME/Library/Caches/$1" "$HOME/Library/HTTPStorages/$1"' \
            sh "$id" >/dev/null 2>&1 || true
    done
    return 0
}

# remove PATH: deletes a file or directory if present.
remove() {
    if [ -e "$1" ] || [ -L "$1" ]; then
        echo "    removing $1"
        rm -rf "$1" || warn "could not remove $1"
    fi
}

# cli_is_ours: true when $CLI is the command-line tool EtherAudio installed:
# its code signature carries $CLI_ID or, from a build before the rename,
# $OLD_CLI_ID (build.sh signs it so, pkg and install-dev.sh alike), or it
# has no readable signature and an installer receipt ($PKG_ID or
# $OLD_PKG_ID) lists it. A file signed with any other identifier (a copy built by
# hand, which the linker signs as etheraudio-<hash>, or another program) is
# left alone even when the receipt lists the path: the receipt says what the
# pkg once put there, not what is there now.
cli_is_ours() {
    local info files
    info="$(codesign --display --verbose=1 "$CLI" 2>&1 || true)"
    case $'\n'"$info"$'\n' in
        *$'\n'"Identifier=$CLI_ID"$'\n'*) return 0 ;;
        *$'\n'"Identifier=$OLD_CLI_ID"$'\n'*) return 0 ;;
        *$'\n'"Identifier="*) return 1 ;;
    esac
    # Read the whole list first: grep -q stopping early would make pkgutil
    # fail (pipefail).
    local pkg
    for pkg in "$PKG_ID" "$OLD_PKG_ID"; do
        files="$(pkgutil --files "$pkg" 2>/dev/null || true)"
        case $'\n'"$files"$'\n' in
            *$'\n''usr/local/bin/etheraudio'$'\n'*) return 0 ;;
        esac
    done
    return 1
}

log "Removing files"
for path in "$PLIST" "$OLD_PLIST" "$DRIVER" "$APP" "$ENGINE"; do
    if [ -e "$path" ] || [ -L "$path" ]; then
        FOUND=1
    fi
done
remove "$PLIST"
remove "$OLD_PLIST"
remove "$DRIVER"
remove "$APP"
remove "$ENGINE"
# Not counted as found: on its own it needs no Core Audio restart. Checked
# before the receipts are forgotten below.
if [ -f "$CLI" ] || [ -L "$CLI" ]; then
    if cli_is_ours; then
        remove "$CLI"
    else
        echo "    keeping $CLI (not installed by EtherAudio)"
    fi
fi

if [ "$PURGE" -eq 1 ]; then
    # Deleting the running script is safe: bash keeps the open file.
    remove "$SUPPORT_DIR"
    remove "$LOG_DIR"
    forget_app_prefs
else
    remove "$NET_STATE"
    remove "$NET_STATE.tmp"
    kept=0
    if [ -f "$CONFIG" ]; then
        echo "    keeping $CONFIG"
        kept=1
    fi
    for backup in "$CONFIG".v1-backup* "$CONFIG".bad-*; do
        if [ -e "$backup" ]; then
            echo "    keeping $backup"
            kept=1
        fi
    done
    if [ -d "$LOG_DIR" ]; then
        echo "    keeping $LOG_DIR"
        kept=1
    fi
    if [ "$kept" -eq 1 ] && [ -f "$SELF_COPY" ]; then
        # Kept with the settings, so they can be deleted later with --purge.
        echo "    keeping $SELF_COPY (it can delete the kept files later)"
    else
        remove "$SELF_COPY"
        # Remove the support directory only if nothing is left in it.
        rmdir "$SUPPORT_DIR" 2>/dev/null || true
    fi
fi

# Installer receipts (org.fnlm.etheraudio.*, and church.thebarn.etheraudio.*
# from before the rename). Read the whole list first (pipefail).
receipts="$(pkgutil --pkgs 2>/dev/null || true)"
receipts="$(printf '%s\n' "$receipts" | grep "$RECEIPT_PATTERN" || true)"
if [ -n "$receipts" ]; then
    FOUND=1
    log "Forgetting installer receipts"
    while IFS= read -r pkg; do
        [ -n "$pkg" ] || continue
        pkgutil --forget "$pkg" >/dev/null || warn "pkgutil --forget $pkg failed"
        echo "    forgot $pkg"
    done <<EOF
$receipts
EOF
fi

# Core Audio drops the device once it reloads without the plug-in. When
# only kept settings and logs were left, there is no device to drop, so
# sound on this Mac is not interrupted.
if [ "$FOUND" -eq 1 ]; then
    log "Restarting coreaudiod"
    killall coreaudiod 2>/dev/null || warn "coreaudiod was not running"
    log "EtherAudio has been removed."
else
    log "EtherAudio itself was not installed; Core Audio was not restarted."
fi

[ "$NOTES" -eq 1 ] || exit 0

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

