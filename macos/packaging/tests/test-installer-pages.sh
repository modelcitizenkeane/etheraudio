#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Checks the installer pages and the disk image texts, without macOS tools
# (runs on Linux and macOS with bash and python3):
#   - distribution.xml (after build.sh's substitutions) parses and has the
#     welcome, license and conclusion pages and the light and dark
#     background, each naming a file that build.sh stages;
#   - welcome.html and conclusion.html exist, parse, and say what gets
#     installed, that Core Audio restarts and audio stops for a moment,
#     where the menu bar icon is, the etheraudio command and how to
#     uninstall;
#   - the Read Me template and the uninstall .command say what they must,
#     and the Read Me's not-notarized section is marked so make-dmg.sh
#     --notarized can leave it out;
#   - none of these user-facing texts has an em dash (U+2014);
#   - build.sh notarizes the pkg before it makes the dmg, checks both with
#     Gatekeeper (spctl), removes an old dmg with the old pkg, and the dmg
#     options are wired up.
# A missing line in a grep-based check prints a FAIL line (never a silent
# exit through set -e).
#
# Usage: macos/packaging/tests/test-installer-pages.sh

set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PACKAGING_DIR="$(cd "$HERE/.." && pwd)"
BUILD_SH="$PACKAGING_DIR/build.sh"
RES="$PACKAGING_DIR/resources"
README_TEMPLATE="$PACKAGING_DIR/dmg/Read Me.txt"
COMMAND="$PACKAGING_DIR/dmg/Uninstall EtherAudio.command"

failures=0
checks=0

# expect_contains NAME FILE NEEDLE (fixed string)
expect_contains() {
    checks=$((checks + 1))
    if ! grep -qF -- "$3" "$2"; then
        failures=$((failures + 1))
        echo "FAIL [$1]: '$3' not found in $(basename "$2")"
    fi
}

# expect_lacks NAME FILE NEEDLE (fixed string)
expect_lacks() {
    checks=$((checks + 1))
    if grep -qF -- "$3" "$2"; then
        failures=$((failures + 1))
        echo "FAIL [$1]: '$3' found in $(basename "$2")"
    fi
}

# expect_eq NAME ACTUAL EXPECTED
expect_eq() {
    checks=$((checks + 1))
    if [ "$2" != "$3" ]; then
        failures=$((failures + 1))
        echo "FAIL [$1]: got '$2', expected '$3'"
    fi
}

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

# --- distribution.xml ----------------------------------------------------------------

sed -e "s|@VERSION@|1.2.3-test.1|g" \
    -e "s|@PKG_VERSION@|1.2.3|g" \
    -e "s|@PKG_ID@|org.fnlm.etheraudio.pkg|g" \
    -e "s|@COMPONENT_PKG@|EtherAudio-component.pkg|g" \
    "$PACKAGING_DIR/distribution.xml" > "$TMP/distribution.xml"

expect_eq "distribution.xml pages" "$(python3 -c 'import sys, xml.etree.ElementTree as ET
r = ET.parse(sys.argv[1]).getroot()
out = []
for tag in ("welcome", "license", "conclusion", "background", "background-darkAqua"):
    e = r.find(tag)
    out.append("%s=%s" % (tag, "-" if e is None else e.get("file") + ":" + e.get("mime-type")))
print(" ".join(out))' "$TMP/distribution.xml")" \
    "welcome=welcome.html:text/html license=LICENSE.txt:text/plain conclusion=conclusion.html:text/html background=background.tiff:image/tiff background-darkAqua=background.tiff:image/tiff"

expect_eq "background placement" "$(python3 -c 'import sys, xml.etree.ElementTree as ET
r = ET.parse(sys.argv[1]).getroot()
print(" ".join("%s/%s" % (r.find(t).get("alignment"), r.find(t).get("scaling")) for t in ("background", "background-darkAqua")))' "$TMP/distribution.xml")" \
    "bottomleft/none bottomleft/none"

# build.sh stages every resource that distribution.xml names.
# (Literal $ in the patterns.)
# shellcheck disable=SC2016
for needle in \
    'for page in welcome.html conclusion.html; do' \
    '"$PACKAGING_DIR/resources/$page" > "$RESOURCES_STAGE/$page"' \
    '-out "$RESOURCES_STAGE/background.tiff"' \
    'APP_ICNS="$ROOT_DIR/$REL_APP/Contents/Resources/AppIcon.icns"' \
    'iconutil -c iconset -o "$BG_ICONSET" "$APP_ICNS"' \
    '"$BG_ICONSET/icon_128x128.png"' \
    '"$BG_ICONSET/icon_128x128@2x.png"' \
    'cp "$REPO_ROOT/LICENSE" "$RESOURCES_STAGE/LICENSE.txt"'; do
    expect_contains "build.sh stages resources" "$BUILD_SH" "$needle"
done
# The background comes out of the app's AppIcon.icns, which the app build
# makes from the icon package (actool, or iconutil on the icon set).
for f in EtherAudio.icon/icon.json AppIcon.appiconset/icon_128x128.png AppIcon.appiconset/icon_128x128@2x.png; do
    checks=$((checks + 1))
    if [ ! -f "$PACKAGING_DIR/../../EtherAudio-Icon-Package/$f" ]; then
        failures=$((failures + 1))
        echo "FAIL [icon package]: $f missing"
    fi
done

# --- Installer pages ----------------------------------------------------------------

for page in welcome.html conclusion.html; do
    checks=$((checks + 1))
    if ! python3 -c 'import sys
from html.parser import HTMLParser
p = HTMLParser()
with open(sys.argv[1], encoding="utf-8") as f:
    p.feed(f.read())
p.close()' "$RES/$page"; then
        failures=$((failures + 1))
        echo "FAIL [$page]: does not parse"
    fi
    expect_contains "$page version" "$RES/$page" "@VERSION@"
    expect_contains "$page dark mode" "$RES/$page" "prefers-color-scheme: dark"
done

expect_contains "welcome: app" "$RES/welcome.html" "menu bar app, in Applications"
expect_contains "welcome: driver" "$RES/welcome.html" "audio device (a Core Audio driver)"
expect_contains "welcome: engine" "$RES/welcome.html" "background service"
expect_contains "welcome: uninstaller" "$RES/welcome.html" "an uninstaller"
expect_contains "welcome: command" "$RES/welcome.html" "<code>etheraudio</code> command for Terminal"
expect_contains "welcome: Core Audio restart" "$RES/welcome.html" "Core Audio restarts, so sound in every app on this Mac stops for a moment"
expect_contains "welcome: clean slate" "$RES/welcome.html" "Installing cleans up earlier versions of EtherAudio and keeps your settings."
expect_contains "conclusion: menu bar icon" "$RES/conclusion.html" "in the menu bar at the top right of the screen"
expect_contains "conclusion: engine help" "$RES/conclusion.html" "Allow in the Background"
expect_contains "conclusion: uninstall item" "$RES/conclusion.html" "Uninstall EtherAudio"
expect_contains "conclusion: uninstall command" "$RES/conclusion.html" 'sudo "/Library/Application Support/EtherAudio/uninstall.sh"'
expect_contains "conclusion: command" "$RES/conclusion.html" "<code>etheraudio status</code>"
expect_contains "conclusion: login fallback" "$RES/conclusion.html" "If it does not, open EtherAudio from Applications and turn on <b>Open at Login</b>"
expect_contains "conclusion: upgrade note" "$RES/conclusion.html" "choose EtherAudio again in Sound settings and in each app that used it"
expect_contains "conclusion: upgrade note covers the builds before the rename" "$RES/conclusion.html" "(0.0.1, 0.0.2-alpha.1 or alpha.2, or the test builds called 0.0.2-alpha.3 and 0.0.2-alpha.4)"
expect_contains "conclusion: upgrade note allows for an alpha.4 with the new name" "$RES/conclusion.html" "Where EtherAudio is still chosen, there is nothing to change"
expect_contains "conclusion: nothing to change over alpha.5" "$RES/conclusion.html" "Installed over 0.0.2-alpha.5 or later: nothing changes in Sound settings or in your apps."
expect_contains "conclusion: the rename came with alpha.5" "$RES/conclusion.html" "The audio device got a new internal name in 0.0.2-alpha.5."
expect_lacks "conclusion: no claim that every earlier version needs it" "$RES/conclusion.html" "any earlier version"

# --- Disk image texts -------------------------------------------------------------------

for needle in "@VERSION@" "@PKG@" "sudo installer -target / -pkg" "drag @PKG@" \
    "Open Anyway" "Privacy & Security" "Core Audio restarts" "Uninstall EtherAudio" \
    "\"Uninstall EtherAudio\" again: it offers to delete what is left" "/Library/Application Support/EtherAudio/uninstall.sh" \
    "turn on Open at Login" "LICENSE.txt" "   etheraudio status" \
    "UPGRADING FROM AN EARLIER VERSION" "test builds called 0.0.2-alpha.3 and 0.0.2-alpha.4" \
    "Where EtherAudio is still chosen, there is" \
    "Installing over 0.0.2-alpha.5 or later changes nothing in Sound settings" \
    "got a new internal name in 0.0.2-alpha.5" \
    "choose EtherAudio again in" "lists EtherAudio twice" \
    "GOING BACK TO AN OLDER VERSION" "two EtherAudio engines running" \
    "\"Delete the settings and logs as well?\", answer no" \
    "Installing cleans up earlier versions of EtherAudio and keeps your settings."; do
    expect_contains "Read Me template" "$README_TEMPLATE" "$needle"
done
expect_lacks "Read Me template: no claim that every earlier version needs it" "$README_TEMPLATE" "any earlier version"
# The Read Me does not depend on where macOS mounts the image ("... 1" when
# a volume of that name is already mounted).
checks=$((checks + 1))
if grep -q '/Volumes/' "$README_TEMPLATE"; then
    failures=$((failures + 1))
    echo "FAIL [Read Me template]: names a /Volumes path"
fi
# The not-notarized section: one begin and one end marker, in that order,
# around the Gatekeeper workarounds; the uninstall part stays outside.
nn_begin="$(grep -n -x '#if not-notarized' "$README_TEMPLATE" | cut -d: -f1 || true)"
nn_end="$(grep -n -x '#endif not-notarized' "$README_TEMPLATE" | cut -d: -f1 || true)"
not_signed="$(grep -n 'not yet signed and notarized' "$README_TEMPLATE" | cut -d: -f1 || true)"
installer_cmd="$(grep -n 'sudo installer -target / -pkg' "$README_TEMPLATE" | cut -d: -f1 || true)"
uninstall_head="$(grep -n -x 'UNINSTALL' "$README_TEMPLATE" | cut -d: -f1 || true)"
checks=$((checks + 1))
ok=1
case "$nn_begin|$nn_end|$not_signed|$installer_cmd|$uninstall_head" in
    *[!0-9\|]*|\|*|*\||*\|\|*) ;;  # a marker is missing or repeated
    *) if [ "$nn_begin" -lt "$not_signed" ] && [ "$installer_cmd" -lt "$nn_end" ] \
           && [ "$nn_end" -lt "$uninstall_head" ]; then ok=0; fi ;;
esac
if [ "$ok" -ne 0 ]; then
    failures=$((failures + 1))
    echo "FAIL [Read Me template]: expected one '#if not-notarized' ... '#endif not-notarized' section" \
        "around the Gatekeeper steps, before UNINSTALL; got lines '$nn_begin' '$not_signed' '$installer_cmd' '$nn_end' '$uninstall_head'"
fi
# Every line of the license header starts with '#' (make-dmg.sh removes them).
expect_eq "Read Me header" "$(sed -n '1,3p' "$README_TEMPLATE" | grep -c '^#')" "3"

# shellcheck disable=SC2016
for needle in \
    'INSTALLED_UNINSTALLER="/Library/Application Support/EtherAudio/uninstall.sh"' \
    'BUNDLED_UNINSTALLER="$HERE/.bundled/uninstall.sh"' \
    'if ! ask "Remove EtherAudio now?"; then' \
    'if ! ask "Delete the leftover settings and logs?"; then' \
    'if ask "Delete the settings and logs as well?"; then' \
    'sudo /bin/bash "$UNINSTALLER" "${args[@]}"' \
    'args+=(--no-notes)' \
    "the etheraudio command for Terminal" \
    "Core Audio restarts"; do
    expect_contains "uninstall command" "$COMMAND" "$needle"
done
# (The Read Me's "GOING BACK" steps quote "Delete the settings and logs as
# well?", checked above in both files.)
# Both confirmations come before the first sudo.
for question in 'ask "Remove EtherAudio now?"' 'ask "Delete the leftover settings and logs?"'; do
    ask_line="$(grep -n -F "$question" "$COMMAND" | head -n 1 | cut -d: -f1 || true)"
    sudo_line="$(grep -n '^[[:space:]]*sudo ' "$COMMAND" | head -n 1 | cut -d: -f1 || true)"
    checks=$((checks + 1))
    if [ -z "$ask_line" ] || [ -z "$sudo_line" ] || [ "$ask_line" -ge "$sudo_line" ]; then
        failures=$((failures + 1))
        echo "FAIL [uninstall command]: confirmation '$question' (line $ask_line) must come before sudo (line $sudo_line)"
    fi
done
# The volunteer never sees a command-line flag in the window's own text.
checks=$((checks + 1))
if grep -n '^[[:space:]]*echo .*--' "$COMMAND"; then
    failures=$((failures + 1))
    echo "FAIL [uninstall command]: an echo shows a command-line option"
fi

# --- No em dashes in user-facing text ---------------------------------------------------

for f in "$RES/welcome.html" "$RES/conclusion.html" "$README_TEMPLATE" "$COMMAND" \
    "$PACKAGING_DIR/make-dmg.sh" "$PACKAGING_DIR/distribution.xml"; do
    checks=$((checks + 1))
    if LC_ALL=C grep -q $'\xe2\x80\x94' "$f"; then
        failures=$((failures + 1))
        echo "FAIL [em dash]: $(basename "$f")"
    fi
done

# --- build.sh: dmg options and the notarization order ----------------------------------

# shellcheck disable=SC2016
for needle in \
    'PRODUCT_DMG="$DIST_DIR/EtherAudio-$VERSION.dmg"' \
    '--dmg) MAKE_DMG=1; DMG_REQUESTED=1 ;;' \
    '--no-dmg) MAKE_DMG=0 ;;' \
    '"$PACKAGING_DIR/make-dmg.sh"' \
    'rm -f "$PRODUCT_PKG" "$PRODUCT_DMG"' \
    'dmg_flags+=(--notarized)' \
    'require_tool spctl'; do
    expect_contains "build.sh dmg" "$BUILD_SH" "$needle"
done
# line_of PATTERN: first line of build.sh matching the extended regex, or empty.
line_of() {
    grep -n -E -e "$1" "$BUILD_SH" | head -n 1 | cut -d: -f1 || true
}
# shellcheck disable=SC2016
pkg_notarize="$(line_of '^    notarize "\$PRODUCT_PKG"$')"
# shellcheck disable=SC2016
pkg_assess="$(line_of '^    assess_gatekeeper "\$PRODUCT_PKG" --type install$')"
# shellcheck disable=SC2016
dmg_notarized_flag="$(line_of '^        dmg_flags\+=\(--notarized\)$')"
# shellcheck disable=SC2016
make_dmg="$(line_of 'make-dmg.sh" "\$\{dmg_flags')"
# shellcheck disable=SC2016
dmg_sign="$(line_of 'codesign --force --sign "\$SIGN_ID" --timestamp "\$PRODUCT_DMG"')"
# shellcheck disable=SC2016
dmg_notarize="$(line_of '^        notarize "\$PRODUCT_DMG"$')"
# shellcheck disable=SC2016
dmg_assess="$(line_of '^        assess_gatekeeper "\$PRODUCT_DMG" --type open --context context:primary-signature$')"
pkg_on_dmg="$(line_of '^        check_pkg_on_dmg$')"
order="$pkg_notarize $pkg_assess $dmg_notarized_flag $make_dmg $dmg_sign $dmg_notarize $dmg_assess $pkg_on_dmg"
checks=$((checks + 1))
ok=0
prev=0
for n in $order; do
    if [ "$n" -le "$prev" ]; then ok=1; fi
    prev="$n"
done
[ "$(echo "$order" | wc -w | tr -d ' ')" -eq 8 ] || ok=1
if [ "$ok" -ne 0 ]; then
    failures=$((failures + 1))
    echo "FAIL [order]: expected pkg notarize < pkg spctl < --notarized flag < make-dmg < dmg codesign" \
        "< dmg notarize < dmg spctl < pkg-on-dmg check, got lines" \
        "'$pkg_notarize' '$pkg_assess' '$dmg_notarized_flag' '$make_dmg' '$dmg_sign' '$dmg_notarize' '$dmg_assess' '$pkg_on_dmg'"
fi

echo "test-installer-pages: $checks checks, $failures failures"
[ "$failures" -eq 0 ]
