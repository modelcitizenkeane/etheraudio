#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# App bundles made by the tests (sourced by sandbox.sh, the tests that make
# an .app and run-all.sh; not a test itself).
#
# Rule: a test makes an .app only inside its temporary folder, and deletes
# that folder when it ends. Before deleting it, the test tells Launch
# Services (the list macOS uses to open an app by name) to forget every
# .app in it, so no test copy is ever opened in place of the installed
# EtherAudio. (A proof run once left EtherAudio.app copies on the Desktop,
# and macOS opened an old one during a real upgrade.)
#
# run-all.sh checks the rule: after the tests, no new EtherAudio.app is on
# disk outside temporary folders and Launch Services knows no new copy.

LSREGISTER_PATH="/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister"

# forget_bundles DIR: Launch Services forgets every .app under DIR (macOS
# only; does nothing elsewhere or when DIR is gone).
forget_bundles() {
    local b
    [ -x "$LSREGISTER_PATH" ] && [ -d "$1" ] || return 0
    find "$1" -name '*.app' -type d -prune -print 2>/dev/null | while IFS= read -r b; do
        "$LSREGISTER_PATH" -u "$b" >/dev/null 2>&1 || true
    done
    return 0
}

# remove_test_dir DIR: forget_bundles DIR, then delete DIR (the EXIT trap of
# every test that makes an .app).
remove_test_dir() {
    [ -n "$1" ] || return 0
    forget_bundles "$1"
    rm -rf "$1"
}

# ea_app_copies_on_disk: every EtherAudio.app on disk outside temporary
# folders, one path per line, sorted: in the home folder (not ~/Library or
# the Trash), /Users/Shared, the repository and /Applications (any copy but
# /Applications/EtherAudio.app). Temporary folders ($TMPDIR, /tmp,
# /private/var/folders) are not searched.
ea_app_copies_on_disk() {
    local repo="${1:-}" roots=()
    [ -n "${HOME:-}" ] && [ -d "$HOME" ] && roots+=("$HOME")
    [ -d /Users/Shared ] && roots+=(/Users/Shared)
    if [ -n "$repo" ] && [ -d "$repo" ]; then
        case "$repo/" in
            "${HOME:-/nonexistent}"/*) ;;
            *) roots+=("$repo") ;;
        esac
    fi
    {
        if [ "${#roots[@]}" -gt 0 ]; then
            find "${roots[@]}" \( -path "${HOME:-/nonexistent}/Library" -o -path "${HOME:-/nonexistent}/.Trash" \) -prune \
                -o -name EtherAudio.app -type d -prune -print 2>/dev/null || true
        fi
        if [ -d /Applications ]; then
            find /Applications -maxdepth 3 -name EtherAudio.app -type d -prune -print 2>/dev/null \
                | grep -vxF /Applications/EtherAudio.app || true
        fi
    } | LC_ALL=C sort -u
}

# ea_app_copies_registered: the EtherAudio apps Launch Services knows for
# this user that are still on disk, one path per line, sorted (macOS only;
# read-only, lsregister -dump).
ea_app_copies_registered() {
    [ -x "$LSREGISTER_PATH" ] || return 0
    "$LSREGISTER_PATH" -dump 2>/dev/null | awk '
        function flush() {
            if (path != "" && (id == "org.fnlm.etheraudio.app" || id == "church.thebarn.etheraudio.app" || path ~ /\/EtherAudio\.app$/))
                print path
            path = ""; id = ""
        }
        /^--------------------/ { flush(); next }
        /^path:/ { path = $0; sub(/^path:[ \t]*/, "", path); sub(/ \(0x[0-9a-fA-F]+\)$/, "", path); next }
        /^identifier:/ { id = $0; sub(/^identifier:[ \t]*/, "", id); next }
        END { flush() }' | while IFS= read -r p; do
        [ -d "$p" ] && printf '%s\n' "$p"
    done | LC_ALL=C sort -u
    return 0
}
