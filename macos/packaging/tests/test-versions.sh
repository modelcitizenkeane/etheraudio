#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Version checks for the macOS build (docs/SPEC.md 1.1, 11). The workspace
# version in Cargo.toml is the single source of the version string:
#   - build.sh's workspace_version reads [workspace.package] version (and
#     only that key: dependency versions and other sections are ignored);
#   - bundle_version gives its numeric part (CFBundleVersion, pkg receipts);
#   - macos/app/Info.plist carries exactly that version
#     (CFBundleShortVersionString = full, CFBundleVersion = numeric) and
#     parses as a property list;
#   - the pkg name and distribution.xml substitutions use it.
# Runs anywhere with bash and python3 (no macOS tools): the functions are
# extracted from build.sh and evaluated.
#
# Usage: macos/packaging/tests/test-versions.sh

set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PACKAGING_DIR="$(cd "$HERE/.." && pwd)"
REPO_ROOT="$(cd "$PACKAGING_DIR/../.." && pwd)"
BUILD_SH="$PACKAGING_DIR/build.sh"
APP_PLIST="$REPO_ROOT/macos/app/Info.plist"

for name in workspace_version bundle_version; do
    func="$(sed -n "/^$name() {\$/,/^}\$/p" "$BUILD_SH")"
    [ -n "$func" ] || { echo "FAIL: $name not found in build.sh" >&2; exit 1; }
    eval "$func"
done

failures=0
checks=0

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

# --- workspace_version on fixtures ----------------------------------------------

cat > "$TMP/a.toml" <<'TOML'
[workspace]
resolver = "2"
members = ["a"]

[workspace.package]
edition = "2021"
version = "1.2.3-beta.4"
license = "MPL-2.0"

[workspace.dependencies]
serde = { version = "1", features = ["derive"] }
TOML
expect_eq "fixture with suffix" "$(workspace_version "$TMP/a.toml")" "1.2.3-beta.4"

cat > "$TMP/b.toml" <<'TOML'
[package]
version = "9.9.9"

[workspace.package]
version="0.1.0"
TOML
expect_eq "other section first, no spaces" "$(workspace_version "$TMP/b.toml")" "0.1.0"

cat > "$TMP/c.toml" <<'TOML'
[workspace.dependencies]
version = "1.0.0"
TOML
checks=$((checks + 1))
if workspace_version "$TMP/c.toml" >/dev/null; then
    failures=$((failures + 1)); echo "FAIL [no workspace.package]: expected failure"
fi

cat > "$TMP/d.toml" <<'TOML'
[workspace.package]
version = "abc"
TOML
checks=$((checks + 1))
if workspace_version "$TMP/d.toml" >/dev/null; then
    failures=$((failures + 1)); echo "FAIL [not N.N.N]: expected failure"
fi

checks=$((checks + 1))
if workspace_version "$TMP/missing.toml" >/dev/null; then
    failures=$((failures + 1)); echo "FAIL [missing file]: expected failure"
fi

expect_eq "bundle_version suffix" "$(bundle_version 0.0.2-alpha.1)" "0.0.2"
expect_eq "bundle_version plain" "$(bundle_version 1.10.0)" "1.10.0"

# --- The real files ---------------------------------------------------------------

VERSION="$(workspace_version "$REPO_ROOT/Cargo.toml")"
NUMERIC="$(bundle_version "$VERSION")"
echo "workspace version: $VERSION (numeric $NUMERIC)"

# Info.plist must parse (plistlib is what plutil -lint checks on macOS) and
# carry the workspace version.
read_plist() {
    python3 -c 'import plistlib, sys
with open(sys.argv[1], "rb") as f:
    d = plistlib.load(f)
print(d.get(sys.argv[2], ""))' "$1" "$2"
}
expect_eq "app CFBundleShortVersionString" "$(read_plist "$APP_PLIST" CFBundleShortVersionString)" "$VERSION"
expect_eq "app CFBundleVersion" "$(read_plist "$APP_PLIST" CFBundleVersion)" "$NUMERIC"
expect_eq "app CFBundleIconFile" "$(read_plist "$APP_PLIST" CFBundleIconFile)" "AppIcon"
expect_eq "app CFBundleIdentifier" "$(read_plist "$APP_PLIST" CFBundleIdentifier)" "church.thebarn.etheraudio.app"
expect_eq "app LSMinimumSystemVersion" "$(read_plist "$APP_PLIST" LSMinimumSystemVersion)" "15.0"
expect_eq "app LSUIElement" "$(read_plist "$APP_PLIST" LSUIElement)" "True"
expect_eq "app local networking" "$(python3 -c 'import plistlib, sys
with open(sys.argv[1], "rb") as f:
    d = plistlib.load(f)
print(d.get("NSAppTransportSecurity", {}).get("NSAllowsLocalNetworking"))' "$APP_PLIST")" "True"

# The launchd plist parses and is unchanged in substance (SPEC 11).
LAUNCHD_PLIST="$PACKAGING_DIR/church.thebarn.etheraudio.engine.plist"
expect_eq "launchd plist" "$(python3 -c 'import plistlib, sys
with open(sys.argv[1], "rb") as f:
    d = plistlib.load(f)
print(d["Label"], d["RunAtLoad"], d["KeepAlive"], d["ThrottleInterval"], d["ProcessType"],
      sorted(d["MachServices"].items()), d["ProgramArguments"][0])' "$LAUNCHD_PLIST")" \
    "church.thebarn.etheraudio.engine True True 5 Interactive [('church.thebarn.etheraudio.engine.shm', True)] /Library/Application Support/EtherAudio/etheraudiod"

# build.sh names the pkg after the full version and substitutes the
# distribution file the way the build does. (Literal $ in the patterns.)
# shellcheck disable=SC2016
grep -q 'PRODUCT_PKG="$DIST_DIR/EtherAudio-$VERSION.pkg"' "$BUILD_SH" \
    || { checks=$((checks + 1)); failures=$((failures + 1)); echo "FAIL [pkg name]: build.sh does not name the pkg EtherAudio-\$VERSION.pkg"; }
# shellcheck disable=SC2016
grep -q -- '--version "$PKG_VERSION"' "$BUILD_SH" \
    || { checks=$((checks + 1)); failures=$((failures + 1)); echo "FAIL [pkgbuild version]: build.sh must pass the numeric version to pkgbuild"; }
sed -e "s|@VERSION@|$VERSION|g" \
    -e "s|@PKG_VERSION@|$NUMERIC|g" \
    -e "s|@PKG_ID@|church.thebarn.etheraudio.pkg|g" \
    -e "s|@COMPONENT_PKG@|EtherAudio-component.pkg|g" \
    "$PACKAGING_DIR/distribution.xml" > "$TMP/distribution.xml"
expect_eq "distribution.xml" "$(python3 -c 'import sys, xml.etree.ElementTree as ET
r = ET.parse(sys.argv[1]).getroot()
ref = [p for p in r.iter("pkg-ref") if p.text][0]
print(r.find("title").text, ref.get("version"), ref.text)' "$TMP/distribution.xml")" \
    "EtherAudio $VERSION $NUMERIC #EtherAudio-component.pkg"
checks=$((checks + 1))
if grep -q '@[A-Z_]*@' "$TMP/distribution.xml"; then
    failures=$((failures + 1)); echo "FAIL [distribution.xml]: placeholder left after substitution"
fi

echo "test-versions: $checks checks, $failures failures"
[ "$failures" -eq 0 ]
