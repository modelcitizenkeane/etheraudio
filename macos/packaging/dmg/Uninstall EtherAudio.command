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

set -u

INSTALLED_UNINSTALLER="/Library/Application Support/EtherAudio/uninstall.sh"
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
    "/Library/Audio/Plug-Ins/HAL/EtherAudio.driver" \
    "/Library/LaunchDaemons/church.thebarn.etheraudio.engine.plist" \
    "/Library/Application Support/EtherAudio/etheraudiod"; do
    if [ -e "$path" ]; then
        installed=1
    fi
done
if pkgutil --pkgs 2>/dev/null | grep -q '^church\.thebarn\.etheraudio\.'; then
    installed=1
fi
if [ "$installed" -eq 0 ]; then
    echo "EtherAudio is not installed on this Mac. Nothing to remove."
    finish 0
fi

if [ -f "$INSTALLED_UNINSTALLER" ]; then
    UNINSTALLER="$INSTALLED_UNINSTALLER"
elif [ -f "$BUNDLED_UNINSTALLER" ]; then
    UNINSTALLER="$BUNDLED_UNINSTALLER"
else
    echo "The uninstaller was not found, neither on this Mac nor next to this file."
    echo "Open the EtherAudio disk image again and double-click"
    echo "\"Uninstall EtherAudio\" there."
    finish 1
fi

echo "This removes EtherAudio from this Mac:"
echo "  - the EtherAudio menu bar app (EtherAudio in Applications)"
echo "  - the EtherAudio audio device (its Core Audio driver)"
echo "  - the EtherAudio engine, the background service that sends and"
echo "    receives the network audio"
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
purge_flag=""
if ask "Delete the settings and logs as well?"; then
    purge_flag="--purge"
    echo "Settings and logs will be deleted."
else
    echo "Settings and logs will be kept."
fi

echo
echo "macOS now asks for your password (an administrator account's password)."
echo "Nothing shows while you type it. Press Return when done."
echo

if [ -n "$purge_flag" ]; then
    sudo /bin/bash "$UNINSTALLER" --yes --purge
else
    sudo /bin/bash "$UNINSTALLER" --yes
fi
status=$?

echo
if [ "$status" -eq 0 ]; then
    echo "Done. EtherAudio has been removed. You can eject the EtherAudio disk image."
else
    echo "The uninstaller stopped with an error (code $status). Nothing more was done."
    echo "If the password was not accepted, double-click \"Uninstall EtherAudio\" again."
fi
finish "$status"
