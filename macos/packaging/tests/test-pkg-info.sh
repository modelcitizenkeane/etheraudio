#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# The installer must put every bundle exactly at its path (docs/SPEC.md
# section 11). When 0.0.2-alpha.5 was installed over a build with the old
# bundle id, PackageKit logged "Ignoring on-disk component at
# /Applications/EtherAudio.app since identifier ... does not match" and
# "Applications/EtherAudio.app relocated to
# Applications/EtherAudio.localized/EtherAudio.app" before preinstall ran:
# pkgbuild --analyze marks an app BundleHasStrictIdentifier, and the
# PackageInfo of that pkg listed the app under <strict-identifier>.
# build.sh's component_plist turns that off (and keeps every bundle not
# relocatable), and check_package_info checks the built package.
#   - with pkgbuild on a small test root (a stand-in app and driver):
#     the plist from --analyze alone gives the app a strict identifier and
#     check_package_info refuses it; the plist from component_plist gives
#     a PackageInfo with empty <relocate/> and <strict-identifier/>, both
#     bundles under <upgrade-bundle>, and check_package_info accepts it;
#   - check_package_info on PackageInfo texts (any system);
#   - dist/EtherAudio-<version>.pkg when a build made it and it is newer
#     than build.sh and the scripts: the same PackageInfo checks, and its
#     scripts hold preinstall, postinstall, ea-cleanup (as in the
#     repository) and ea-version (the version); the payload holds
#     ea-cleanup next to uninstall.sh. EA_CHECK_DIST=1 checks it anyway,
#     EA_CHECK_DIST=0 never.
# pkgbuild, pkgutil and PlistBuddy run only on macOS; elsewhere those parts
# are skipped. Nothing is installed.
#
# Usage: macos/packaging/tests/test-pkg-info.sh

set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PACKAGING_DIR="$(cd "$HERE/.." && pwd)"
REPO_ROOT="$(cd "$PACKAGING_DIR/../.." && pwd)"
BUILD_SH="$PACKAGING_DIR/build.sh"
DIST_DIR="${DIST_DIR:-$REPO_ROOT/dist}"
PLISTBUDDY="${PLISTBUDDY:-/usr/libexec/PlistBuddy}"

die() {
    echo "die: $*" >&2
    return 1
}
for name in plist_set_bool plist_set_string component_plist _component_plist_edit check_package_info workspace_version; do
    func="$(sed -n "/^$name() {\$/,/^}\$/p" "$BUILD_SH")"
    [ -n "$func" ] || { echo "FAIL: $name not found in build.sh" >&2; exit 1; }
    eval "$func"
done
# shellcheck disable=SC2016
grep -q '^component_plist "\$ROOT_DIR" "\$COMPONENT_PLIST"$' "$BUILD_SH" \
    || { echo "FAIL: build.sh does not use component_plist for the pkg" >&2; exit 1; }
# shellcheck disable=SC2016
grep -q '^check_package_info "\$EXPANDED/PackageInfo" "\$REL_APP" "\$REL_DRIVER" \\$' "$BUILD_SH" \
    || { echo "FAIL: build.sh does not check the built PackageInfo" >&2; exit 1; }

failures=0
checks=0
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
# fails CMD...: true when CMD fails.
fails() {
    if "$@"; then return 1; fi
    return 0
}

TMP="$(mktemp -d "${TMPDIR:-/tmp}/ea-test-pkginfo.XXXXXX")"
# App bundles only in here; Launch Services forgets them before it goes.
# shellcheck source=SCRIPTDIR/bundles.sh
. "$HERE/bundles.sh"
trap 'remove_test_dir "$TMP"' EXIT

APP_REL="Applications/EtherAudio.app"
DRIVER_REL="Library/Audio/Plug-Ins/HAL/EtherAudio.driver"

# --- check_package_info on texts -----------------------------------------------------

info() {
    printf '<pkg-info relocatable="false">\n<bundle path="./%s" id="a"/>\n<bundle path="./%s" id="d"/>\n<upgrade-bundle><bundle id="a"/></upgrade-bundle>\n%s\n%s\n</pkg-info>\n' \
        "$APP_REL" "$DRIVER_REL" "$1" "$2" > "$TMP/PackageInfo"
}
info '<strict-identifier/>' '<relocate/>'
expect "text: clean" "$(is check_package_info "$TMP/PackageInfo" "$APP_REL" "$DRIVER_REL" 2>/dev/null)" "refused a clean PackageInfo"
info '<strict-identifier>
        <bundle id="org.fnlm.etheraudio.app"/>
    </strict-identifier>' '<relocate/>'
expect "text: strict app" "$(is fails check_package_info "$TMP/PackageInfo" "$APP_REL" "$DRIVER_REL" 2>/dev/null)" "accepted a strict identifier"
info '<strict-identifier/>' '<relocate>
        <bundle id="org.fnlm.etheraudio.driver"/>
    </relocate>'
expect "text: relocatable driver" "$(is fails check_package_info "$TMP/PackageInfo" "$APP_REL" "$DRIVER_REL" 2>/dev/null)" "accepted a relocatable bundle"
info '<strict-identifier/>' '<relocate/>'
expect "text: missing bundle" "$(is fails check_package_info "$TMP/PackageInfo" "$APP_REL" "Library/Other.driver" 2>/dev/null)" "accepted a PackageInfo without the bundle"

# --- pkgbuild on a test root --------------------------------------------------------------

if [ "$(uname -s)" != "Darwin" ] || ! command -v pkgbuild >/dev/null 2>&1 || [ ! -x "$PLISTBUDDY" ]; then
    echo "skipped: pkgbuild checks need macOS"
    echo "test-pkg-info: $checks checks, $failures failures"
    [ "$failures" -eq 0 ]
    exit
fi

ROOT="$TMP/root"
bundle() {
    mkdir -p "$ROOT/$1/Contents/MacOS"
    /usr/bin/plutil -create xml1 "$ROOT/$1/Contents/Info.plist"
    /usr/bin/plutil -insert CFBundleIdentifier -string "$2" "$ROOT/$1/Contents/Info.plist"
    /usr/bin/plutil -insert CFBundleExecutable -string EtherAudio "$ROOT/$1/Contents/Info.plist"
    /usr/bin/plutil -insert CFBundlePackageType -string "$3" "$ROOT/$1/Contents/Info.plist"
    /usr/bin/plutil -insert CFBundleShortVersionString -string 0.0.2-test "$ROOT/$1/Contents/Info.plist"
    /usr/bin/plutil -insert CFBundleVersion -string 0.0.2 "$ROOT/$1/Contents/Info.plist"
    printf '#!/bin/sh\n' > "$ROOT/$1/Contents/MacOS/EtherAudio"
    chmod 755 "$ROOT/$1/Contents/MacOS/EtherAudio"
}
bundle "$APP_REL" org.fnlm.etheraudio.app APPL
bundle "$DRIVER_REL" org.fnlm.etheraudio.driver BNDL

# build_and_expand PLIST NAME: builds a component pkg with PLIST, prints the
# path of its expanded PackageInfo.
build_and_expand() {
    # pkgbuild may print "write: Permission denied" noise in a sandboxed
    # shell; its output is shown only when it fails.
    if ! pkgbuild --root "$ROOT" --component-plist "$1" --identifier org.fnlm.etheraudio.test \
        --version 0.0.2 --install-location / --quiet "$TMP/$2.pkg" > "$TMP/$2.log" 2>&1; then
        cat "$TMP/$2.log" >&2
        echo "FAIL: pkgbuild $2" >&2
        exit 1
    fi
    pkgutil --expand "$TMP/$2.pkg" "$TMP/$2.expanded"
    printf '%s\n' "$TMP/$2.expanded/PackageInfo"
}

# What --analyze alone gives (0.0.2-alpha.5 and earlier did not turn off
# the strict identifier).
pkgbuild --analyze --root "$ROOT" "$TMP/analyzed.plist" >/dev/null
info_file="$(build_and_expand "$TMP/analyzed.plist" analyzed)"
expect "--analyze alone: app strict" "$(is grep -q '<strict-identifier>' "$info_file")" "$(cat "$info_file")"
expect "--analyze alone: refused" "$(is fails check_package_info "$info_file" "$APP_REL" "$DRIVER_REL" 2>/dev/null)" \
    "check_package_info accepted: $(cat "$info_file")"

out="$(component_plist "$ROOT" "$TMP/components.plist")"
for rel in "$APP_REL" "$DRIVER_REL"; do
    case "$out" in
        *"$rel: relocatable=false strict-identifier=false overwrite=upgrade"*) rc=0 ;;
        *) rc=1 ;;
    esac
    expect "component_plist: $rel" "$rc" "not reported: $out"
done
n=0
while "$PLISTBUDDY" -c "Print :$n" "$TMP/components.plist" >/dev/null 2>&1; do
    for key in BundleIsRelocatable BundleHasStrictIdentifier BundleIsVersionChecked; do
        v="$("$PLISTBUDDY" -c "Print :$n:$key" "$TMP/components.plist" 2>/dev/null || true)"
        expect "plist $n $key" "$(is [ "$v" = false ])" "is '$v'"
    done
    v="$("$PLISTBUDDY" -c "Print :$n:BundleOverwriteAction" "$TMP/components.plist" 2>/dev/null || true)"
    expect "plist $n BundleOverwriteAction" "$(is [ "$v" = upgrade ])" "is '$v'"
    n=$((n + 1))
done
expect "plist: both bundles" "$(is [ "$n" -eq 2 ])" "$n entries"
info_file="$(build_and_expand "$TMP/components.plist" fixed)"
flat="$(tr -d '\n' < "$info_file")"
for needle in '<strict-identifier/>' '<relocate/>' '<bundle id="org.fnlm.etheraudio.app"/>' '<bundle id="org.fnlm.etheraudio.driver"/>'; do
    case "$flat" in *"$needle"*) rc=0 ;; *) rc=1 ;; esac
    expect "PackageInfo has $needle" "$rc" "$(cat "$info_file")"
done
expect "PackageInfo accepted" "$(is check_package_info "$info_file" "$APP_REL" "$DRIVER_REL")" "$(cat "$info_file")"

# --- The built pkg -----------------------------------------------------------------------

VERSION="$(workspace_version "$REPO_ROOT/Cargo.toml")"
PKG="$DIST_DIR/EtherAudio-$VERSION.pkg"
fresh() {
    local src
    [ -e "$1" ] || return 1
    case "${EA_CHECK_DIST:-}" in
        1) return 0 ;;
        0) return 1 ;;
    esac
    for src in "$BUILD_SH" "$PACKAGING_DIR"/scripts/* "$PACKAGING_DIR/uninstall.sh"; do
        if [ "$src" -nt "$1" ]; then
            return 1
        fi
    done
    return 0
}
if fresh "$PKG"; then
    pkgutil --expand "$PKG" "$TMP/dist.expanded"
    comp="$TMP/dist.expanded/EtherAudio-component.pkg"
    expect "dist: PackageInfo" "$(is check_package_info "$comp/PackageInfo" "$APP_REL" "$DRIVER_REL")" "$(cat "$comp/PackageInfo")"
    for f in preinstall postinstall ea-cleanup; do
        expect "dist: Scripts/$f" "$(is cmp -s "$comp/Scripts/$f" "$PACKAGING_DIR/scripts/$f")" "missing or not the repository's"
    done
    expect "dist: Scripts/ea-version" "$(is [ "$(cat "$comp/Scripts/ea-version" 2>/dev/null)" = "$VERSION" ])" \
        "'$(cat "$comp/Scripts/ea-version" 2>/dev/null)' != $VERSION"
    bom="$(lsbom -s "$comp/Bom" 2>/dev/null || true)"
    for path in "./Library/Application Support/EtherAudio/ea-cleanup" "./Library/Application Support/EtherAudio/uninstall.sh"; do
        case $'\n'"$bom"$'\n' in *$'\n'"$path"$'\n'*) rc=0 ;; *) rc=1 ;; esac
        expect "dist: payload $path" "$rc" "not in the payload"
    done
else
    echo "    note: $PKG missing or older than build.sh or the scripts; build.sh makes it (EA_CHECK_DIST=1 checks it anyway)"
fi

echo "test-pkg-info: $checks checks, $failures failures"
[ "$failures" -eq 0 ]
