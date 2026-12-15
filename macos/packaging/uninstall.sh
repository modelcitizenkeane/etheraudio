#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Removes EtherAudio from this Mac (docs/SPEC.md section 11), using the
# same list as every install (ea-cleanup, next to this script; in the
# repository scripts/ea-cleanup): stops every EtherAudio launchd job (the
# engine daemon of this and earlier versions, in the system domain and each
# logged-in user's gui domain), quits every running EtherAudio menu bar
# app, stops any etheraudiod still running, deletes the launchd plists, the
# app (and a copy an earlier installer put in
# /Applications/EtherAudio.localized), the driver and the engine, deletes the
# command-line tool /usr/local/bin/etheraudio when it is EtherAudio's (never
# the folder), forgets every EtherAudio installer receipt and restarts
# coreaudiod. It also removes what builds before the identifier rename
# left (prefix church.thebarn.etheraudio), so it uninstalls an older
# EtherAudio as well as this one.
#
# The configuration (/Library/Application Support/EtherAudio/config.json,
# plus the config.json.v1-backup* copy the 0.0.2 engine makes when it
# migrates a 0.0.1 file and any config.json.bad-* files) and the logs are
# kept unless --purge is given; --purge also deletes the app's preferences
# of the user logged in at the console. When settings or logs are kept, the
# installed copies of this script and ea-cleanup are kept with them, so
# running it again with --purge deletes them later. Core Audio is restarted
# only when EtherAudio itself was found (not when only kept settings and
# logs are left). network-state.json (the engine's memory of another IGMP
# querier on the network, a cache rather than a setting) is always removed.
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

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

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

# The list of what EtherAudio installs, and the code that removes it: next
# to this script (installed copy, disk image), or in scripts/ (repository).
CLEANUP=""
for candidate in "$HERE/ea-cleanup" "$HERE/scripts/ea-cleanup"; do
    if [ -f "$candidate" ]; then
        CLEANUP="$candidate"
        break
    fi
done
[ -n "$CLEANUP" ] || die "ea-cleanup was not found next to ${BASH_SOURCE[0]}; use the uninstaller on the EtherAudio disk image"
# shellcheck source=SCRIPTDIR/scripts/ea-cleanup
. "$CLEANUP"
EA_NAME="uninstall"
ea_set_target /

CONFIG="$EA_SUPPORT/config.json"
# The engine's cache of a querier heard on the network (SPEC 7.9): never kept.
NET_STATE="$EA_SUPPORT/network-state.json"

# forget_app_prefs: for each of the app's bundle ids ($EA_APP_IDS, current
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
    for id in $EA_APP_IDS; do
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

# remove PATH: deletes a file or directory if present (the settings and
# logs with --purge, which ea-cleanup never touches).
remove() {
    if [ -e "$1" ] || [ -L "$1" ]; then
        echo "    removing $1"
        rm -rf "$1" || warn "could not remove $1"
    fi
}

# Everything EtherAudio installed, as an install would clean it up, and
# every receipt. uninstall.sh and ea-cleanup themselves are kept or removed
# below.
ea_cleanup uninstall
FOUND="$EA_FOUND"

if [ "$PURGE" -eq 1 ]; then
    # Deleting the running script is safe: bash keeps the open file.
    remove "$EA_SUPPORT"
    remove "$EA_LOG_DIR"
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
    if [ -d "$EA_LOG_DIR" ]; then
        echo "    keeping $EA_LOG_DIR"
        kept=1
    fi
    if [ "$kept" -eq 1 ] && [ -f "$EA_UNINSTALLER" ]; then
        # Kept with the settings, so they can be deleted later with --purge.
        echo "    keeping $EA_UNINSTALLER and $EA_CLEANUP (they can delete the kept files later)"
    else
        remove "$EA_UNINSTALLER"
        remove "$EA_CLEANUP"
        # Remove the support directory only if nothing is left in it.
        rmdir "$EA_SUPPORT" 2>/dev/null || true
    fi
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

