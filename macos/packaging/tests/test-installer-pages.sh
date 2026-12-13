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
#     where the menu bar icon is and how to uninstall;
#   - the Read Me template and the uninstall .command say what they must;
#   - none of these user-facing texts has an em dash (U+2014);
#   - build.sh notarizes the pkg before it makes the dmg, and the dmg
#     options are wired up.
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
    -e "s|@PKG_ID@|church.thebarn.etheraudio.pkg|g" \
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
    'AppIcon.appiconset/icon_128x128.png' \
    'AppIcon.appiconset/icon_128x128@2x.png' \
    'cp "$REPO_ROOT/LICENSE" "$RESOURCES_STAGE/LICENSE.txt"'; do
    expect_contains "build.sh stages resources" "$BUILD_SH" "$needle"
done
for f in icon_128x128.png icon_128x128@2x.png; do
    checks=$((checks + 1))
    if [ ! -f "$PACKAGING_DIR/../../EtherAudio-Brand-Kit/AppIcon.appiconset/$f" ]; then
        failures=$((failures + 1))
        echo "FAIL [brand kit]: $f missing"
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
expect_contains "welcome: Core Audio restart" "$RES/welcome.html" "Core Audio restarts, so sound in every app on this Mac stops for a moment"
expect_contains "conclusion: menu bar icon" "$RES/conclusion.html" "in the menu bar at the top right of the screen"
expect_contains "conclusion: engine help" "$RES/conclusion.html" "Allow in the Background"
expect_contains "conclusion: uninstall item" "$RES/conclusion.html" "Uninstall EtherAudio"
expect_contains "conclusion: uninstall command" "$RES/conclusion.html" 'sudo "/Library/Application Support/EtherAudio/uninstall.sh"'

# --- Disk image texts -------------------------------------------------------------------

for needle in "@VERSION@" "@PKG@" '/Volumes/@VOLUME@/@PKG@' "Open Anyway" "Privacy & Security" \
    "Core Audio restarts" "Uninstall EtherAudio" "/Library/Application Support/EtherAudio/uninstall.sh" "LICENSE.txt"; do
    expect_contains "Read Me template" "$README_TEMPLATE" "$needle"
done
# Every line of the license header starts with '#' (make-dmg.sh removes them).
expect_eq "Read Me header" "$(sed -n '1,3p' "$README_TEMPLATE" | grep -c '^#')" "3"

# shellcheck disable=SC2016
for needle in \
    'INSTALLED_UNINSTALLER="/Library/Application Support/EtherAudio/uninstall.sh"' \
    'BUNDLED_UNINSTALLER="$HERE/.bundled/uninstall.sh"' \
    'if ! ask "Remove EtherAudio now?"; then' \
    'sudo /bin/bash "$UNINSTALLER" --yes --purge' \
    'sudo /bin/bash "$UNINSTALLER" --yes' \
    "Core Audio restarts"; do
    expect_contains "uninstall command" "$COMMAND" "$needle"
done
# The confirmation comes before the first sudo.
ask_line="$(grep -n 'ask "Remove EtherAudio now?"' "$COMMAND" | head -n 1 | cut -d: -f1)"
sudo_line="$(grep -n '^[[:space:]]*sudo ' "$COMMAND" | head -n 1 | cut -d: -f1)"
checks=$((checks + 1))
if [ -z "$ask_line" ] || [ -z "$sudo_line" ] || [ "$ask_line" -ge "$sudo_line" ]; then
    failures=$((failures + 1))
    echo "FAIL [uninstall command]: confirmation (line $ask_line) must come before sudo (line $sudo_line)"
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
    '"$PACKAGING_DIR/make-dmg.sh"'; do
    expect_contains "build.sh dmg" "$BUILD_SH" "$needle"
done
# shellcheck disable=SC2016
pkg_notarize="$(grep -n '^    notarize "$PRODUCT_PKG"$' "$BUILD_SH" | cut -d: -f1)"
# shellcheck disable=SC2016
make_dmg="$(grep -n 'make-dmg.sh" "${dmg_flags' "$BUILD_SH" | cut -d: -f1)"
# shellcheck disable=SC2016
dmg_sign="$(grep -n 'codesign --force --sign "$SIGN_ID" --timestamp "$PRODUCT_DMG"' "$BUILD_SH" | cut -d: -f1)"
# shellcheck disable=SC2016
dmg_notarize="$(grep -n '^        notarize "$PRODUCT_DMG"$' "$BUILD_SH" | cut -d: -f1)"
checks=$((checks + 1))
if [ -z "$pkg_notarize" ] || [ -z "$make_dmg" ] || [ -z "$dmg_sign" ] || [ -z "$dmg_notarize" ] \
    || [ "$pkg_notarize" -ge "$make_dmg" ] || [ "$make_dmg" -ge "$dmg_sign" ] || [ "$dmg_sign" -ge "$dmg_notarize" ]; then
    failures=$((failures + 1))
    echo "FAIL [order]: expected pkg notarize < make-dmg < dmg codesign < dmg notarize, got lines" \
        "'$pkg_notarize' '$make_dmg' '$dmg_sign' '$dmg_notarize'"
fi

echo "test-installer-pages: $checks checks, $failures failures"
[ "$failures" -eq 0 ]
