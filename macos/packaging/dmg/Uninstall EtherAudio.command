#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# "Uninstall EtherAudio" on the EtherAudio disk image (make-dmg.sh). A
# volunteer double-clicks it, Terminal opens and runs it. It says what is
# removed, asks to confirm, asks whether to delete the settings and logs too,
# then runs the installed uninstaller
# (/Library/Application Support/EtherAudio/uninstall.sh) with sudo, or the
# copy on the disk image (.bundled/uninstall.sh) when the installed one is
# missing. Nothing is removed unless the answer to the first question is y.
# When EtherAudio itself is gone but settings or logs from an earlier
# uninstall are left, it asks only whether to delete those.
# An installed uninstaller that does not use ea-cleanup (from 0.0.2-alpha.5
# or earlier, or from a build before the identifier rename, prefix
# church.thebarn.etheraudio) does not know everything an install may leave,
# so the copy on the disk image, which uses the same list as every install,
# is used instead of it.
# Tested by tests/test-uninstall-flows.sh (a copy with its paths moved
# into a temporary folder).

set -u

SUPPORT_DIR="/Library/Application Support/EtherAudio"
LOG_DIR="/Library/Logs/EtherAudio"
INSTALLED_UNINSTALLER="/Library/Application Support/EtherAudio/uninstall.sh"
INSTALLED_CLEANUP="/Library/Application Support/EtherAudio/ea-cleanup"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BUNDLED_UNINSTALLER="$HERE/.bundled/uninstall.sh"

# finish CODE: keeps the Terminal window readable until Return is pressed.
finish() {
    echo
    printf "Press Return to close this window. "
    read -r _ || true
    echo
    exit "$1"
}

# ask QUESTION: true when the answer is y or yes.
ask() {
    local answer=""
    printf "%s [y/N] " "$1"
    read -r answer || true
    case "$answer" in
        y|Y|yes|YES|Yes) return 0 ;;
        *) return 1 ;;
    esac
}

echo "Uninstall EtherAudio"
echo "===================="
echo

if [ "$(uname -s)" != "Darwin" ]; then
    echo "This uninstaller is for macOS."
    finish 1
fi

installed=0
for path in \
    "/Applications/EtherAudio.app" \
    "/Applications/EtherAudio.localized/EtherAudio.app" \
    "/Library/Audio/Plug-Ins/HAL/EtherAudio.driver" \
    "/Library/LaunchDaemons/org.fnlm.etheraudio.engine.plist" \
    "/Library/LaunchDaemons/church.thebarn.etheraudio.engine.plist" \
    "/Library/Application Support/EtherAudio/etheraudiod"; do
    if [ -e "$path" ]; then
        installed=1
    fi
done
# Receipts of this and earlier builds. The whole list is read first.
receipts="$(pkgutil --pkgs 2>/dev/null)"
if printf '%s\n' "$receipts" | grep -q '^\(org\.fnlm\|church\.thebarn\)\.etheraudio\.'; then
    installed=1
fi

# Settings and logs that an earlier uninstall kept.
leftovers=()
for path in "$SUPPORT_DIR"/config.json "$SUPPORT_DIR"/config.json.* \
    "$INSTALLED_UNINSTALLER" "$INSTALLED_CLEANUP" "$LOG_DIR"; do
    if [ -e "$path" ]; then
        leftovers+=("$path")
    fi
done

if [ "$installed" -eq 0 ] && [ "${#leftovers[@]}" -eq 0 ]; then
    echo "EtherAudio is not installed on this Mac. Nothing to remove."
    finish 0
fi

# The installed uninstaller matches what is installed when it uses
# ea-cleanup (and has its copy next to it). An older one does not know
# everything an install may leave: then this disk image's own copy is used,
# and the older one only when the disk image has none.
if [ -f "$INSTALLED_UNINSTALLER" ] && [ -f "$INSTALLED_CLEANUP" ] \
    && grep -q 'ea-cleanup' "$INSTALLED_UNINSTALLER" 2>/dev/null; then
    UNINSTALLER="$INSTALLED_UNINSTALLER"
elif [ -f "$BUNDLED_UNINSTALLER" ]; then
    UNINSTALLER="$BUNDLED_UNINSTALLER"
elif [ -f "$INSTALLED_UNINSTALLER" ]; then
    UNINSTALLER="$INSTALLED_UNINSTALLER"
else
    echo "The uninstaller was not found, neither on this Mac nor next to this file."
    echo "Open the EtherAudio disk image again and double-click"
    echo "\"Uninstall EtherAudio\" there."
    finish 1
fi

purge_flag=""
if [ "$installed" -eq 0 ]; then
    echo "EtherAudio is not installed on this Mac, but its settings and logs"
    echo "from an earlier install are still here:"
    for path in "${leftovers[@]}"; do
        echo "  - $path"
    done
    echo
    echo "Deleting them does not interrupt sound on this Mac."
    echo
    if ! ask "Delete the leftover settings and logs?"; then
        echo
        echo "Cancelled. Nothing was removed."
        finish 0
    fi
    purge_flag="--purge"
else
    echo "This removes EtherAudio from this Mac:"
    echo "  - the EtherAudio menu bar app (EtherAudio in Applications)"
    echo "  - the EtherAudio audio device (its Core Audio driver)"
    echo "  - the EtherAudio engine, the background service that sends and"
    echo "    receives the network audio"
    echo "  - the etheraudio command for Terminal"
    echo
    echo "At the end Core Audio restarts, so sound in every app on this Mac stops"
    echo "for a moment. Do not do this during a service, a stream or a recording."
    echo

    if ! ask "Remove EtherAudio now?"; then
        echo
        echo "Cancelled. Nothing was removed."
        finish 0
    fi

    echo
    echo "Your EtherAudio settings (sends, routes, presets, channel count) and its"
    echo "logs can stay on this Mac, so a later reinstall picks them up again."
    if ask "Delete the settings and logs as well?"; then
        purge_flag="--purge"
        echo "Settings and logs will be deleted."
    else
        echo "Settings and logs will be kept."
    fi
fi

echo
echo "macOS now asks for your password (an administrator account's password)."
echo "Nothing shows while you type it. Press Return when done."
echo

args=(--yes)
if [ -n "$purge_flag" ]; then
    args+=(--purge)
fi
# This window prints its own closing notes. An installed uninstaller from an
# older EtherAudio may not know --no-notes, so pass it only when it does.
if grep -q -e '--no-notes' "$UNINSTALLER" 2>/dev/null; then
    args+=(--no-notes)
fi
sudo /bin/bash "$UNINSTALLER" "${args[@]}"
status=$?

echo
if [ "$status" -ne 0 ]; then
    echo "The uninstaller stopped with an error (code $status). Nothing more was done."
    echo "If the password was not accepted, double-click \"Uninstall EtherAudio\" again."
    finish "$status"
fi

if [ "$installed" -eq 0 ]; then
    echo "Done. The EtherAudio settings and logs have been deleted."
    echo "You can eject the EtherAudio disk image."
    finish 0
fi

echo "Done. EtherAudio has been removed. You can eject the EtherAudio disk image."
echo
echo "An \"EtherAudio\" entry may stay under System Settings > General >"
echo "Login Items. It does nothing now and can be removed there."
if [ -z "$purge_flag" ]; then
    echo
    echo "Your settings and logs were kept. To delete them later, double-click"
    echo "\"Uninstall EtherAudio\" again and answer y."
    echo "If you remove the Login Items entry and install EtherAudio again later,"
    echo "open EtherAudio from Applications and turn on Open at Login in its menu."
fi
finish 0
