#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Regression test for build.sh's gatekeeper_note: every pkg that is not
# notarized (ad-hoc, Developer ID signed contents with an unsigned installer,
# or a signed but not notarized installer) must print the install procedure
# for other Macs; a notarized build prints nothing. Also checks
# gatekeeper_accepted, which reads `spctl --assess -vv` output after
# notarization. Runs anywhere with bash (no macOS tools): the functions are
# extracted from build.sh and evaluated.
#
# Usage: macos/packaging/tests/test-gatekeeper-note.sh

set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BUILD_SH="$HERE/../build.sh"

func="$(sed -n '/^gatekeeper_note() {$/,/^}$/p' "$BUILD_SH")"
[ -n "$func" ] || { echo "FAIL: gatekeeper_note not found in build.sh" >&2; exit 1; }
eval "$func"
func="$(sed -n '/^gatekeeper_accepted() {$/,/^}$/p' "$BUILD_SH")"
[ -n "$func" ] || { echo "FAIL: gatekeeper_accepted not found in build.sh" >&2; exit 1; }
eval "$func"

failures=0
checks=0

# expect_contains NAME OUTPUT NEEDLE
expect_contains() {
    checks=$((checks + 1))
    case "$2" in
        *"$3"*) ;;
        *) failures=$((failures + 1)); echo "FAIL [$1]: missing '$3' in:"; echo "$2" ;;
    esac
}

# expect_absent NAME OUTPUT NEEDLE
expect_absent() {
    checks=$((checks + 1))
    case "$2" in
        *"$3"*) failures=$((failures + 1)); echo "FAIL [$1]: unexpected '$3' in:"; echo "$2" ;;
        *) ;;
    esac
}

PKG="/some/dist/EtherAudio-0.0.2-alpha.6.pkg"
DEV_APP="Developer ID Application: Example (ABCDE12345)"
DEV_INST="Developer ID Installer: Example (ABCDE12345)"

procedure_present() {
    expect_contains "$1" "$2" "sudo installer -pkg EtherAudio-0.0.2-alpha.6.pkg -target /"
    expect_contains "$1" "$2" "xattr -d com.apple.quarantine EtherAudio-0.0.2-alpha.6.pkg"
    expect_contains "$1" "$2" "Privacy & Security > Open Anyway"
    expect_contains "$1" "$2" "Installing on other Macs"
    expect_absent "$1" "$2" "/some/dist"
}

out="$(gatekeeper_note "$PKG" "-" "" "")"
procedure_present "ad-hoc, unsigned installer" "$out"
expect_contains "ad-hoc, unsigned installer" "$out" "ad-hoc signed"
expect_contains "ad-hoc, unsigned installer" "$out" "installer unsigned and not notarized"

# The case the old build.sh missed: real SIGN_ID, empty INSTALLER_SIGN_ID.
out="$(gatekeeper_note "$PKG" "$DEV_APP" "" "")"
procedure_present "Developer ID contents, unsigned installer" "$out"
expect_absent "Developer ID contents, unsigned installer" "$out" "ad-hoc"
expect_contains "Developer ID contents, unsigned installer" "$out" "installer unsigned and not notarized"

out="$(gatekeeper_note "$PKG" "$DEV_APP" "$DEV_INST" "")"
procedure_present "signed, not notarized" "$out"
expect_contains "signed, not notarized" "$out" "installer signed but not notarized"

out="$(gatekeeper_note "$PKG" "$DEV_APP" "$DEV_INST" "etheraudio-notary")"
checks=$((checks + 1))
if [ -n "$out" ]; then
    failures=$((failures + 1))
    echo "FAIL [notarized]: expected no output, got:"
    echo "$out"
fi

# gatekeeper_accepted: only "accepted" with source=Notarized Developer ID.
# expect_accept NAME WANT(0 accept / 1 reject) SPCTL_OUTPUT
expect_accept() {
    local got=0
    gatekeeper_accepted "$3" || got=1
    checks=$((checks + 1))
    if [ "$got" -ne "$2" ]; then
        failures=$((failures + 1))
        echo "FAIL [gatekeeper_accepted: $1]: expected $2, got $got for:"
        echo "$3"
    fi
}
expect_accept "notarized pkg" 0 "dist/EtherAudio-1.0.0.pkg: accepted
source=Notarized Developer ID
origin=Developer ID Installer: Example (ABCDE12345)"
expect_accept "notarized dmg" 0 "dist/EtherAudio-1.0.0.dmg: accepted
source=Notarized Developer ID
origin=Developer ID Application: Example (ABCDE12345)"
expect_accept "signed, not notarized" 1 "dist/EtherAudio-1.0.0.pkg: accepted
source=Developer ID
origin=Developer ID Installer: Example (ABCDE12345)"
expect_accept "unsigned pkg" 1 "dist/EtherAudio-0.0.2-alpha.6.pkg: rejected
source=no usable signature"
expect_accept "ad-hoc dmg" 1 "dist/EtherAudio-0.0.2-alpha.6.dmg: rejected"
expect_accept "rejected but notarized source" 1 "x.dmg: rejected
source=Notarized Developer ID"
expect_accept "no output" 1 ""

echo "$checks checks, $failures failures"
[ "$failures" -eq 0 ]
