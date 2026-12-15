#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Builds everything and produces the installer dist/EtherAudio-<version>.pkg
# and the download dist/EtherAudio-<version>.dmg, a disk image that holds the
# pkg, "Read Me.txt", "Uninstall EtherAudio.command" and LICENSE.txt
# (docs/SPEC.md section 11). The version is the workspace version in
# Cargo.toml ([workspace.package] version, e.g. 0.0.2-alpha.6); the app and
# the driver must carry the same CFBundleShortVersionString.
#
#   1. engine   cargo build --release (aarch64 + x86_64 apple-darwin), lipo;
#               the same for the command-line tool (etheraudio, crate ea-cli)
#   2. driver   cmake configure/build of macos/driver into macos/driver/build
#               (also builds DeviceIcon.icns from the icon package)
#   3. app      macos/app/build-app.sh (swiftc, arm64 + x86_64, lipo;
#               Assets.car and AppIcon.icns from the icon package, menu
#               bar template images)
#   4. stage    dist/root.noindex/{Applications,Library/...,usr/local/bin} = the
#               installed layout
#   5. sign     SIGN_ID (Developer ID Application) or ad-hoc "-"
#   6. package  pkgbuild (scripts with ea-cleanup; every bundle installed
#               exactly at its path: not relocatable, no strict bundle id,
#               checked in the built PackageInfo) + productbuild (welcome,
#               license and conclusion pages, app icon background)
#   7. notarize optional: xcrun notarytool submit --wait, xcrun stapler staple,
#               then spctl must accept the pkg as notarized Developer ID
#   8. dmg      make-dmg.sh puts the (stapled) pkg on the disk image; codesign
#               it with a real SIGN_ID; optional: notarize and staple it too,
#               then spctl must accept the dmg and the pkg copy on it
#
# Order with NOTARY_PROFILE: the pkg is notarized and stapled first, so the
# copy on the disk image carries its own ticket (it still installs after it
# is copied off the image, offline); then the disk image is signed,
# notarized and stapled.
#
# Usage: macos/packaging/build.sh [options]
#   --no-pkg        stop after staging and signing dist/root.noindex (for install-dev.sh);
#                   makes no pkg and no dmg
#   --dmg           make the dmg after the pkg (the default; may be given for clarity)
#   --no-dmg        stop after the pkg (and its notarization), no dmg
#   --skip-engine   reuse dist/build.noindex/etheraudiod and dist/build.noindex/etheraudio
#                   from a previous run
#   --skip-driver   reuse the driver bundle already in macos/driver/build
#   --skip-app      reuse dist/build.noindex/EtherAudio.app from a previous run
#   -h, --help      show this help
#
# Environment:
#   SIGN_ID            codesign identity, e.g. "Developer ID Application: Name (TEAMID)".
#                      Default "-" (ad-hoc). Hardened runtime and secure
#                      timestamps are used only with a real identity. A real
#                      identity also signs the dmg; ad-hoc leaves it unsigned.
#   INSTALLER_SIGN_ID  optional "Developer ID Installer: ..." identity for productbuild --sign.
#   NOTARY_PROFILE     optional notarytool keychain profile (xcrun notarytool
#                      store-credentials); requires SIGN_ID and INSTALLER_SIGN_ID.
#                      Notarizes and staples the pkg, then the dmg.
#   DIST_DIR           output directory (default: <repo>/dist).
#   DRIVER_BUILD_DIR   driver CMake build directory (default: macos/driver/build).
#   EA_WARNINGS_AS_ERRORS  ON: the driver's own sources (CMake option of the
#                      same name) and the app's Swift sources are built with
#                      warnings as errors. Default OFF.
#   CARGO_TARGET_DIR   honoured when locating the engine and CLI binaries.

set -euo pipefail

PKG_ID="org.fnlm.etheraudio.pkg"
LABEL="org.fnlm.etheraudio.engine"
# Code signature identifier of the command-line tool. uninstall.sh removes
# /usr/local/bin/etheraudio only when it carries this identifier (or the
# pkg receipt lists it and it has no readable signature), so keep the two
# in step.
CLI_ID="org.fnlm.etheraudio.cli"
MIN_MACOS="15.0"
RUST_TARGETS="aarch64-apple-darwin x86_64-apple-darwin"

PACKAGING_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$PACKAGING_DIR/../.." && pwd)"
DIST_DIR="${DIST_DIR:-$REPO_ROOT/dist}"
# Intermediate products live in *.noindex folders: Spotlight skips them, so
# the build and staging copies of EtherAudio.app do not show up in Launchpad
# or Spotlight next to the installed /Applications/EtherAudio.app.
BUILD_DIR="$DIST_DIR/build.noindex"
ROOT_DIR="$DIST_DIR/root.noindex"
# Launch Services' tool (EA_LSREGISTER replaces it in
# tests/test-launch-services.sh); see ls_forget.
LSREGISTER="${EA_LSREGISTER:-/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister}"
DRIVER_SRC="$REPO_ROOT/macos/driver"
DRIVER_BUILD="${DRIVER_BUILD_DIR:-$DRIVER_SRC/build}"
CARGO_TARGET="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
PLISTBUDDY="${PLISTBUDDY:-/usr/libexec/PlistBuddy}"

COMPONENT_PKG="EtherAudio-component.pkg"

SIGN_ID="${SIGN_ID:--}"
INSTALLER_SIGN_ID="${INSTALLER_SIGN_ID:-}"
NOTARY_PROFILE="${NOTARY_PROFILE:-}"

MAKE_PKG=1
MAKE_DMG=1
DMG_REQUESTED=0
SKIP_ENGINE=0
SKIP_DRIVER=0
SKIP_APP=0

# Installed locations, relative to the volume root (SPEC section 2).
REL_DRIVER="Library/Audio/Plug-Ins/HAL/EtherAudio.driver"
REL_APP="Applications/EtherAudio.app"
REL_SUPPORT="Library/Application Support/EtherAudio"
REL_ENGINE="$REL_SUPPORT/etheraudiod"
REL_UNINSTALL="$REL_SUPPORT/uninstall.sh"
# The list of what EtherAudio installs, used by uninstall.sh (and by the
# pkg scripts, which carry their own copy).
REL_CLEANUP="$REL_SUPPORT/ea-cleanup"
REL_PLIST="Library/LaunchDaemons/$LABEL.plist"
# The command-line tool. /usr/local/bin is on the default PATH (/etc/paths);
# the payload creates it when a fresh Mac does not have it yet.
REL_CLI="usr/local/bin/etheraudio"

# --- Helpers -----------------------------------------------------------------

# workspace_version CARGO_TOML: prints the [workspace.package] version of the
# workspace manifest (e.g. 0.0.2-alpha.6), the single source of the version
# string (SPEC 1.1). Fails when the section or the key is missing or the
# value does not start with N.N.N. Tested by tests/test-versions.sh.
workspace_version() {
    local v
    v="$(awk '
        /^\[/ { in_pkg = ($0 == "[workspace.package]"); next }
        in_pkg && /^version[ \t]*=/ {
            sub(/^version[ \t]*=[ \t]*"/, ""); sub(/".*$/, ""); print; exit
        }' "$1" 2>/dev/null)"
    case "$v" in
        [0-9]*.[0-9]*.[0-9]*) printf '%s\n' "$v" ;;
        *) return 1 ;;
    esac
}

# bundle_version VERSION: the numeric part used as CFBundleVersion
# ("0.0.2-alpha.6" -> "0.0.2"), as the driver's CMakeLists.txt does.
bundle_version() {
    printf '%s\n' "${1%%[!0-9.]*}"
}

usage() {
    sed -n '/^# Usage:/,/^#   CARGO_TARGET_DIR/p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
}

step() {
    echo
    echo "==> $*"
}

die() {
    echo "build.sh: error: $*" >&2
    exit 1
}

require_tool() {
    command -v "$1" >/dev/null 2>&1 || die "'$1' not found. $2"
}

# require_archs FILE: the Mach-O file must contain both arm64 and x86_64.
require_archs() {
    local archs
    archs=" $(lipo -archs "$1" 2>/dev/null || true) "
    case "$archs" in
        *" arm64 "*) ;;
        *) die "$1 lacks an arm64 slice (has:$archs)" ;;
    esac
    case "$archs" in
        *" x86_64 "*) ;;
        *) die "$1 lacks an x86_64 slice (has:$archs)" ;;
    esac
    echo "    $1:$archs"
}

# plist_value PLIST KEY: prints a top-level value, or nothing.
plist_value() {
    "$PLISTBUDDY" -c "Print :$2" "$1" 2>/dev/null || true
}

# plist_set_bool PLIST KEYPATH VALUE: sets or adds a boolean.
plist_set_bool() {
    "$PLISTBUDDY" -c "Set :$2 $3" "$1" 2>/dev/null \
        || "$PLISTBUDDY" -c "Add :$2 bool $3" "$1"
}

# plist_set_string PLIST KEYPATH VALUE: sets or adds a string.
plist_set_string() {
    "$PLISTBUDDY" -c "Set :$2 $3" "$1" 2>/dev/null \
        || "$PLISTBUDDY" -c "Add :$2 string $3" "$1"
}

# component_plist ROOT OUT: the component property list for pkgbuild
# --component-plist. Starts from pkgbuild --analyze of ROOT and sets, for
# every bundle (and nested bundle) in it:
#   BundleIsRelocatable false     the installer must not look for a copy the
#                                 user moved and update it there;
#   BundleHasStrictIdentifier false   the installer must not refuse a bundle
#                                 with another bundle id at the install path.
#                                 With true (what --analyze gives the app),
#                                 PackageKit decides before preinstall runs
#                                 that it may not replace an EtherAudio.app
#                                 with another id and installs the new app
#                                 beside it, in
#                                 /Applications/EtherAudio.localized (seen
#                                 when 0.0.2-alpha.5 was installed over a
#                                 build with the old bundle id);
#   BundleOverwriteAction upgrade the bundle replaces whatever is there, as
#                                 a whole;
#   BundleIsVersionChecked false  a newer version on disk is replaced too.
# Tested by tests/test-pkg-info.sh.
component_plist() {
    local root="$1" out="$2" n=0
    rm -f "$out"
    pkgbuild --analyze --root "$root" "$out" >/dev/null
    _component_plist_edit "$out" ""
    while "$PLISTBUDDY" -c "Print :$n" "$out" >/dev/null 2>&1; do
        n=$((n + 1))
    done
    [ "$n" -gt 0 ] || die "pkgbuild --analyze found no bundles in $root"
}

# _component_plist_edit PLIST PREFIX: edits the bundle dictionaries of the
# array at PREFIX (":" path, "" for the top level) and their ChildBundles.
_component_plist_edit() {
    local plist="$1" prefix="$2" n=0 entry
    while "$PLISTBUDDY" -c "Print :$prefix$n" "$plist" >/dev/null 2>&1; do
        entry="$prefix$n"
        plist_set_bool "$plist" "$entry:BundleIsRelocatable" false
        plist_set_bool "$plist" "$entry:BundleHasStrictIdentifier" false
        plist_set_bool "$plist" "$entry:BundleIsVersionChecked" false
        plist_set_string "$plist" "$entry:BundleOverwriteAction" upgrade
        echo "    $("$PLISTBUDDY" -c "Print :$entry:RootRelativeBundlePath" "$plist" 2>/dev/null): relocatable=false strict-identifier=false overwrite=upgrade"
        if "$PLISTBUDDY" -c "Print :$entry:ChildBundles:0" "$plist" >/dev/null 2>&1; then
            _component_plist_edit "$plist" "$entry:ChildBundles:"
        fi
        n=$((n + 1))
    done
}

# check_package_info PACKAGEINFO BUNDLE_PATH...: the PackageInfo of a built
# component package must list each bundle, relocate none, hold none to a
# strict identifier, and upgrade each. Prints what is wrong and fails.
# Tested by tests/test-pkg-info.sh.
check_package_info() {
    local info="$1" path flat bad=0 section inner
    shift
    flat="$(tr -d '\n' < "$info")"
    for section in relocate strict-identifier; do
        case "$flat" in
            *"<$section/>"*) ;;
            *"<$section>"*"</$section>"*)
                inner="${flat#*<"$section">}"
                inner="${inner%%</"$section">*}"
                case "$inner" in
                    *"<bundle"*)
                        echo "    PackageInfo: <$section> lists bundles" >&2
                        bad=1 ;;
                esac ;;
        esac
    done
    for path in "$@"; do
        case "$flat" in
            *"<bundle path=\"./$path\""*) ;;
            *) echo "    PackageInfo: no bundle ./$path" >&2; bad=1 ;;
        esac
    done
    case "$flat" in
        *"<upgrade-bundle>"*) ;;
        *) echo "    PackageInfo: no <upgrade-bundle> section" >&2; bad=1 ;;
    esac
    [ "$bad" -eq 0 ]
}

# sign PATH [codesign options...]: codesign with SIGN_ID. Hardened runtime and
# a secure timestamp only with a real identity (ad-hoc signatures cannot be
# timestamped and are not notarized anyway).
sign() {
    local path="$1"
    shift
    if [ "$SIGN_ID" = "-" ]; then
        codesign --force --sign - "$@" "$path"
    else
        codesign --force --sign "$SIGN_ID" --options runtime --timestamp "$@" "$path"
    fi
    codesign --verify --strict --verbose=1 "$path"
}

# gatekeeper_note PKG SIGN_ID INSTALLER_SIGN_ID NOTARY_PROFILE: explains how
# to install a pkg that is not notarized on another Mac. Prints nothing for a
# notarized build. Gatekeeper blocks every non-notarized pkg that arrives with
# a quarantine flag (AirDrop, browser, mail), signed or not, and macOS 15
# removed the Control-click > Open override. See README.md, "Installing on
# other Macs". Tested by tests/test-gatekeeper-note.sh.
gatekeeper_note() {
    local pkg_name
    pkg_name="$(basename "$1")"
    [ -z "$4" ] || return 0
    if [ "$2" = "-" ]; then
        echo "    note: contents ad-hoc signed (fine for testing)."
    fi
    if [ -z "$3" ]; then
        echo "    note: installer unsigned and not notarized."
    else
        echo "    note: installer signed but not notarized."
    fi
    echo "    Gatekeeper blocks it on other Macs if it arrives by AirDrop, browser or mail."
    echo "    To install there, use one of:"
    echo "      sudo installer -pkg $pkg_name -target /"
    echo "      xattr -d com.apple.quarantine $pkg_name   (then double-click it)"
    echo "      double-click, then System Settings > Privacy & Security > Open Anyway"
    echo "    Details: macos/packaging/README.md, \"Installing on other Macs\"."
}

# copy_clean SRC DST: copies a file or bundle without resource forks or
# extended attributes (quarantine, Finder info), which break codesign.
copy_clean() {
    rm -rf "$2"
    mkdir -p "$(dirname "$2")"
    ditto --norsrc --noextattr "$1" "$2"
}

# ls_forget BUNDLE: Launch Services (the list macOS uses to open an app by
# name) forgets BUNDLE, so that a build or staging copy is never opened
# instead of the installed /Applications/EtherAudio.app (which it never
# forgets). Called right after each copy is made. Never fails.
ls_forget() {
    [ "$1" != "/Applications/EtherAudio.app" ] || return 0
    [ -x "$LSREGISTER" ] || return 0
    "$LSREGISTER" -u "$1" >/dev/null 2>&1 || true
}

# notarize FILE: submits a pkg or dmg with notarytool (waits for the result),
# stops unless the status is Accepted, then staples the ticket to FILE.
notarize() {
    local notary_out compact
    step "Notarizing $(basename "$1") with keychain profile '$NOTARY_PROFILE' (this can take minutes)"
    notary_out="$(xcrun notarytool submit "$1" \
        --keychain-profile "$NOTARY_PROFILE" --wait --output-format json)" \
        || die "notarytool submit failed for $1"
    echo "$notary_out"
    compact="$(printf '%s' "$notary_out" | tr -d ' \t\r\n')"
    case "$compact" in
        *'"status":"Accepted"'*) ;;
        *) die "notarization of $(basename "$1") was not accepted; inspect with: xcrun notarytool log <id> --keychain-profile '$NOTARY_PROFILE'" ;;
    esac
    xcrun stapler staple "$1"
    xcrun stapler validate "$1"
}

# gatekeeper_accepted SPCTL_OUTPUT: true when the output of `spctl --assess
# -vv` says the file is accepted as notarized Developer ID, which is what a
# volunteer's Mac checks. Tested by tests/test-gatekeeper-note.sh.
gatekeeper_accepted() {
    case "$1" in
        *": accepted"*) ;;
        *) return 1 ;;
    esac
    case "$1" in
        *"source=Notarized Developer ID"*) return 0 ;;
        *) return 1 ;;
    esac
}

# assess_gatekeeper FILE SPCTL_OPTIONS...: runs the Gatekeeper assessment
# (stapler validate only shows that a ticket is attached) and stops the
# build unless FILE is accepted as notarized Developer ID.
assess_gatekeeper() {
    local file="$1" out
    shift
    out="$(spctl --assess -vv "$@" "$file" 2>&1 || true)"
    printf '%s\n' "$out" | sed 's/^/    /'
    gatekeeper_accepted "$out" \
        || die "Gatekeeper does not accept $(basename "$file") as notarized Developer ID (spctl --assess -vv $*)"
}

# check_pkg_on_dmg: attaches the finished disk image read-only and checks
# that the pkg on it is the stapled one in dist/ and that Gatekeeper
# accepts that copy too.
check_pkg_on_dmg() {
    local mnt copy out problem=""
    mnt="$(mktemp -d "${TMPDIR:-/tmp}/etheraudio-dmg-check.XXXXXX")"
    if ! hdiutil attach -readonly -nobrowse -noautoopen -mountpoint "$mnt" "$PRODUCT_DMG" >/dev/null 2>&1; then
        rmdir "$mnt" 2>/dev/null || true
        die "could not attach $PRODUCT_DMG to check the pkg on it"
    fi
    copy="$mnt/$(basename "$PRODUCT_PKG")"
    step "Checking the pkg on the disk image"
    if ! cmp -s "$copy" "$PRODUCT_PKG"; then
        problem="the pkg on the disk image differs from $PRODUCT_PKG"
    elif ! pkgutil --check-signature "$copy"; then
        problem="pkgutil --check-signature failed for the pkg on the disk image"
    elif ! xcrun stapler validate "$copy"; then
        problem="the pkg on the disk image has no stapled ticket"
    else
        out="$(spctl --assess -vv --type install "$copy" 2>&1 || true)"
        printf '%s\n' "$out" | sed 's/^/    /'
        gatekeeper_accepted "$out" \
            || problem="Gatekeeper does not accept the pkg on the disk image as notarized Developer ID"
    fi
    hdiutil detach "$mnt" -quiet 2>/dev/null || hdiutil detach "$mnt" -force -quiet 2>/dev/null || true
    rmdir "$mnt" 2>/dev/null || true
    [ -z "$problem" ] || die "$problem"
}

# --- Version -------------------------------------------------------------------

VERSION="$(workspace_version "$REPO_ROOT/Cargo.toml")" \
    || die "could not read [workspace.package] version from $REPO_ROOT/Cargo.toml"
PRODUCT_PKG="$DIST_DIR/EtherAudio-$VERSION.pkg"
PRODUCT_DMG="$DIST_DIR/EtherAudio-$VERSION.dmg"
# Installer receipts and pkg-ref versions are compared numerically; use
# N.N.N there and the full string (with -alpha.1) in names and titles.
PKG_VERSION="$(bundle_version "$VERSION")"

case "${EA_WARNINGS_AS_ERRORS:-OFF}" in
    ON|on|1|YES|yes|TRUE|true) WARNINGS_AS_ERRORS=ON ;;
    OFF|off|0|NO|no|FALSE|false|"") WARNINGS_AS_ERRORS=OFF ;;
    *) die "EA_WARNINGS_AS_ERRORS must be ON or OFF (got '${EA_WARNINGS_AS_ERRORS}')" ;;
esac

# --- Arguments -----------------------------------------------------------------

while [ $# -gt 0 ]; do
    case "$1" in
        --no-pkg) MAKE_PKG=0 ;;
        --dmg) MAKE_DMG=1; DMG_REQUESTED=1 ;;
        --no-dmg) MAKE_DMG=0 ;;
        --skip-engine) SKIP_ENGINE=1 ;;
        --skip-driver) SKIP_DRIVER=1 ;;
        --skip-app) SKIP_APP=1 ;;
        -h|--help) usage; exit 0 ;;
        *) die "unknown option: $1 (see --help)" ;;
    esac
    shift
done

if [ "$MAKE_PKG" -eq 0 ]; then
    [ "$DMG_REQUESTED" -eq 0 ] || die "--dmg needs the pkg; it cannot be combined with --no-pkg"
    MAKE_DMG=0
fi

# --- Preflight -----------------------------------------------------------------

[ "$(uname -s)" = "Darwin" ] || die "the macOS build must run on macOS"
require_tool xcrun "Install the Xcode command line tools: xcode-select --install"
require_tool lipo "Install the Xcode command line tools: xcode-select --install"
require_tool codesign "Install the Xcode command line tools: xcode-select --install"
require_tool ditto "This script needs macOS."
[ -x "$PLISTBUDDY" ] || die "$PLISTBUDDY not found"
if [ "$SKIP_ENGINE" -eq 0 ]; then
    require_tool cargo "Install Rust from https://rustup.rs"
fi
if [ "$SKIP_DRIVER" -eq 0 ]; then
    require_tool cmake "Install CMake (e.g. brew install cmake)"
fi
if [ "$MAKE_PKG" -eq 1 ]; then
    require_tool pkgbuild "Install the Xcode command line tools."
    require_tool productbuild "Install the Xcode command line tools."
    require_tool tiffutil "It ships with macOS (/usr/bin/tiffutil)."
fi
if [ "$MAKE_DMG" -eq 1 ]; then
    require_tool hdiutil "It ships with macOS (/usr/bin/hdiutil)."
fi

if [ -n "$NOTARY_PROFILE" ] && [ "$MAKE_PKG" -eq 1 ]; then
    [ "$SIGN_ID" != "-" ] || die "NOTARY_PROFILE is set but SIGN_ID is ad-hoc; notarization needs a Developer ID Application identity"
    [ -n "$INSTALLER_SIGN_ID" ] || die "NOTARY_PROFILE is set but INSTALLER_SIGN_ID is empty; notarization needs a signed installer"
    require_tool spctl "It ships with macOS (/usr/sbin/spctl)."
fi

JOBS="$(sysctl -n hw.ncpu 2>/dev/null || echo 4)"
export MACOSX_DEPLOYMENT_TARGET="$MIN_MACOS"

echo "EtherAudio $VERSION macOS build"
echo "    repo:      $REPO_ROOT"
echo "    output:    $DIST_DIR"
echo "    sign id:   $SIGN_ID"
echo "    installer: ${INSTALLER_SIGN_ID:-(unsigned)}"
echo "    notarize:  ${NOTARY_PROFILE:-(no)}"
echo "    dmg:       $([ "$MAKE_DMG" -eq 1 ] && echo yes || echo no)"
echo "    warnings as errors: $WARNINGS_AS_ERRORS"

# Builds before 0.0.1-fix used dist/build and dist/root, which Spotlight and
# Launch Services picked up as extra copies of EtherAudio.app. Forget and
# remove them.
for legacy in "$DIST_DIR/build" "$DIST_DIR/root"; do
    if [ -d "$legacy" ]; then
        find "$legacy" -name '*.app' -type d -prune -exec "$LSREGISTER" -u {} \; 2>/dev/null || true
        rm -rf "$legacy"
    fi
done
mkdir -p "$BUILD_DIR"

# --- 1. Engine -----------------------------------------------------------------

ENGINE_OUT="$BUILD_DIR/etheraudiod"
CLI_OUT="$BUILD_DIR/etheraudio"
if [ "$SKIP_ENGINE" -eq 0 ]; then
    step "Building engine (etheraudiod) and command-line tool (etheraudio) for $RUST_TARGETS"
    if command -v rustup >/dev/null 2>&1; then
        installed_targets="$(rustup target list --installed 2>/dev/null || true)"
        for t in $RUST_TARGETS; do
            case $'\n'"$installed_targets"$'\n' in
                *$'\n'"$t"$'\n'*) ;;
                *) die "Rust target $t is not installed. Run: rustup target add $t" ;;
            esac
        done
    fi
    slices=()
    cli_slices=()
    for t in $RUST_TARGETS; do
        echo "--> cargo build --release --target $t"
        cargo build --manifest-path "$REPO_ROOT/Cargo.toml" --release \
            -p ea-engine --bin etheraudiod -p ea-cli --bin etheraudio --target "$t"
        slice="$CARGO_TARGET/$t/release/etheraudiod"
        [ -f "$slice" ] || die "cargo did not produce $slice"
        slices+=("$slice")
        slice="$CARGO_TARGET/$t/release/etheraudio"
        [ -f "$slice" ] || die "cargo did not produce $slice"
        cli_slices+=("$slice")
    done
    lipo -create -output "$ENGINE_OUT" "${slices[@]}"
    lipo -create -output "$CLI_OUT" "${cli_slices[@]}"
fi
[ -f "$ENGINE_OUT" ] || die "$ENGINE_OUT not found (run without --skip-engine)"
require_archs "$ENGINE_OUT"
[ -f "$CLI_OUT" ] || die "$CLI_OUT not found (run without --skip-engine)"
require_archs "$CLI_OUT"

# --- 2. Driver -----------------------------------------------------------------

if [ "$SKIP_DRIVER" -eq 0 ]; then
    step "Building driver (macos/driver -> macos/driver/build)"
    [ -f "$DRIVER_SRC/CMakeLists.txt" ] || die "$DRIVER_SRC/CMakeLists.txt not found"
    cmake -S "$DRIVER_SRC" -B "$DRIVER_BUILD" \
        -DCMAKE_BUILD_TYPE=Release \
        "-DCMAKE_OSX_ARCHITECTURES=arm64;x86_64" \
        -DCMAKE_OSX_DEPLOYMENT_TARGET="$MIN_MACOS" \
        -DEA_WARNINGS_AS_ERRORS="$WARNINGS_AS_ERRORS"
    cmake --build "$DRIVER_BUILD" --config Release --parallel "$JOBS"
fi

# Locate the bundle the driver build produced (its exact subdirectory depends
# on the generator), ignoring copies inside fetched dependencies.
found_drivers="$(find "$DRIVER_BUILD" -type d -name EtherAudio.driver -not -path '*/_deps/*' -prune 2>/dev/null || true)"
[ -n "$found_drivers" ] || die "no EtherAudio.driver found under $DRIVER_BUILD (run without --skip-driver)"
DRIVER_OUT="$(printf '%s\n' "$found_drivers" | sed -n '1p')"
if [ "$DRIVER_OUT" != "$found_drivers" ]; then
    echo "    note: several EtherAudio.driver bundles found; using $DRIVER_OUT"
fi
DRIVER_ID="$(plist_value "$DRIVER_OUT/Contents/Info.plist" CFBundleIdentifier)"
DRIVER_EXE="$(plist_value "$DRIVER_OUT/Contents/Info.plist" CFBundleExecutable)"
[ "$DRIVER_ID" = "org.fnlm.etheraudio.driver" ] \
    || die "driver CFBundleIdentifier is '$DRIVER_ID', expected org.fnlm.etheraudio.driver"
[ -n "$DRIVER_EXE" ] && [ -f "$DRIVER_OUT/Contents/MacOS/$DRIVER_EXE" ] \
    || die "driver executable '$DRIVER_EXE' missing in $DRIVER_OUT/Contents/MacOS"
require_archs "$DRIVER_OUT/Contents/MacOS/$DRIVER_EXE"
DRIVER_VERSION="$(plist_value "$DRIVER_OUT/Contents/Info.plist" CFBundleShortVersionString)"
[ "$DRIVER_VERSION" = "$VERSION" ] \
    || die "driver version is '$DRIVER_VERSION', expected $VERSION (rebuild without --skip-driver)"

# --- 3. App --------------------------------------------------------------------

APP_OUT="$BUILD_DIR/EtherAudio.app"
if [ "$SKIP_APP" -eq 0 ]; then
    step "Building EtherAudio.app"
    app_flags=(--output "$BUILD_DIR" --no-sign)
    if [ "$WARNINGS_AS_ERRORS" = "ON" ]; then
        app_flags+=(--warnings-as-errors)
    fi
    /bin/bash "$REPO_ROOT/macos/app/build-app.sh" "${app_flags[@]}"
fi
[ -d "$APP_OUT" ] || die "$APP_OUT not found (run without --skip-app)"
APP_VERSION="$(plist_value "$APP_OUT/Contents/Info.plist" CFBundleShortVersionString)"
[ "$APP_VERSION" = "$VERSION" ] || die "app version is '$APP_VERSION', expected $VERSION (update macos/app/Info.plist)"
APP_BUNDLE_VERSION="$(plist_value "$APP_OUT/Contents/Info.plist" CFBundleVersion)"
[ "$APP_BUNDLE_VERSION" = "$(bundle_version "$VERSION")" ] \
    || die "app CFBundleVersion is '$APP_BUNDLE_VERSION', expected $(bundle_version "$VERSION")"
require_archs "$APP_OUT/Contents/MacOS/EtherAudio"

# --- 4. Stage ------------------------------------------------------------------

step "Staging install layout in $ROOT_DIR"
umask 022
rm -rf "$ROOT_DIR"
mkdir -p "$ROOT_DIR"

copy_clean "$DRIVER_OUT" "$ROOT_DIR/$REL_DRIVER"
copy_clean "$APP_OUT" "$ROOT_DIR/$REL_APP"
ls_forget "$APP_OUT"
ls_forget "$ROOT_DIR/$REL_APP"
copy_clean "$ENGINE_OUT" "$ROOT_DIR/$REL_ENGINE"
copy_clean "$CLI_OUT" "$ROOT_DIR/$REL_CLI"
copy_clean "$PACKAGING_DIR/uninstall.sh" "$ROOT_DIR/$REL_UNINSTALL"
copy_clean "$PACKAGING_DIR/scripts/ea-cleanup" "$ROOT_DIR/$REL_CLEANUP"
copy_clean "$PACKAGING_DIR/$LABEL.plist" "$ROOT_DIR/$REL_PLIST"

plutil -lint "$ROOT_DIR/$REL_PLIST" >/dev/null || die "$REL_PLIST is not a valid property list"
chmod 755 "$ROOT_DIR/$REL_ENGINE" "$ROOT_DIR/$REL_UNINSTALL" "$ROOT_DIR/$REL_CLEANUP" "$ROOT_DIR/$REL_CLI"
chmod 644 "$ROOT_DIR/$REL_PLIST"
# Directories as on a stock system (/Applications is root:admin 0775;
# usr, usr/local and usr/local/bin are root:wheel 0755). pkgbuild
# --ownership recommended makes everything root-owned in the payload.
find "$ROOT_DIR" -type d -exec chmod 755 {} +
chmod 775 "$ROOT_DIR/Applications"
chmod -R go-w "$ROOT_DIR/$REL_DRIVER" "$ROOT_DIR/$REL_APP"
xattr -cr "$ROOT_DIR" 2>/dev/null || true

# --- 5. Sign -------------------------------------------------------------------

step "Signing (identity: $SIGN_ID)"
# Inside-out: standalone binary and bundles; each bundle signature covers its
# own main executable and Info.plist.
sign "$ROOT_DIR/$REL_ENGINE" --identifier "$LABEL"
sign "$ROOT_DIR/$REL_CLI" --identifier "$CLI_ID"
sign "$ROOT_DIR/$REL_DRIVER"
sign "$ROOT_DIR/$REL_APP"

# Again after signing: Launch Services must not treat the build and
# staging copies as apps (the installed copy in /Applications is the only
# one users should see).
ls_forget "$APP_OUT"
ls_forget "$ROOT_DIR/$REL_APP"

if [ "$MAKE_PKG" -eq 0 ]; then
    step "Done (no pkg). Staged and signed tree: $ROOT_DIR"
    echo "    Install it with: sudo $PACKAGING_DIR/install-dev.sh"
    exit 0
fi

# --- 6. Package ----------------------------------------------------------------

step "Building component package"
SCRIPTS_STAGE="$BUILD_DIR/scripts"
rm -rf "$SCRIPTS_STAGE"
mkdir -p "$SCRIPTS_STAGE"
# preinstall and postinstall source ea-cleanup next to them; postinstall
# checks the installed app against ea-version.
cp "$PACKAGING_DIR/scripts/preinstall" "$PACKAGING_DIR/scripts/postinstall" \
    "$PACKAGING_DIR/scripts/ea-cleanup" "$SCRIPTS_STAGE/"
printf '%s\n' "$VERSION" > "$SCRIPTS_STAGE/ea-version"
chmod 755 "$SCRIPTS_STAGE/preinstall" "$SCRIPTS_STAGE/postinstall" "$SCRIPTS_STAGE/ea-cleanup"
chmod 644 "$SCRIPTS_STAGE/ea-version"

# Component plist: every bundle is installed exactly at its path, replacing
# whatever is there (see component_plist).
COMPONENT_PLIST="$BUILD_DIR/components.plist"
component_plist "$ROOT_DIR" "$COMPONENT_PLIST"

rm -f "$BUILD_DIR/$COMPONENT_PKG"
pkgbuild \
    --root "$ROOT_DIR" \
    --component-plist "$COMPONENT_PLIST" \
    --scripts "$SCRIPTS_STAGE" \
    --identifier "$PKG_ID" \
    --version "$PKG_VERSION" \
    --install-location / \
    --ownership recommended \
    "$BUILD_DIR/$COMPONENT_PKG"

# What the installer will do with the bundles, as the built package says.
EXPANDED="$BUILD_DIR/component.expanded"
rm -rf "$EXPANDED"
pkgutil --expand "$BUILD_DIR/$COMPONENT_PKG" "$EXPANDED"
check_package_info "$EXPANDED/PackageInfo" "$REL_APP" "$REL_DRIVER" \
    || die "the component package would not install every bundle exactly at its path (see above)"
for f in preinstall postinstall ea-cleanup ea-version; do
    [ -f "$EXPANDED/Scripts/$f" ] || die "the component package lacks Scripts/$f"
done
echo "    PackageInfo: no bundle relocatable, none with a strict identifier; scripts with ea-cleanup"
rm -rf "$EXPANDED"

step "Building product archive"
RESOURCES_STAGE="$BUILD_DIR/resources"
rm -rf "$RESOURCES_STAGE"
mkdir -p "$RESOURCES_STAGE"
cp "$REPO_ROOT/LICENSE" "$RESOURCES_STAGE/LICENSE.txt"
for page in welcome.html conclusion.html; do
    sed -e "s|@VERSION@|$VERSION|g" "$PACKAGING_DIR/resources/$page" > "$RESOURCES_STAGE/$page"
done
# Installer background: the app's icon at 128 points and its Retina size,
# in one TIFF (distribution.xml places it bottom left). Both come unchanged
# out of the app's AppIcon.icns (iconutil -c iconset): with Xcode that is
# the rounded icon actool made from EtherAudio-Icon-Package/EtherAudio.icon,
# the same one Finder shows; without it, the iconutil fallback.
APP_ICNS="$ROOT_DIR/$REL_APP/Contents/Resources/AppIcon.icns"
[ -f "$APP_ICNS" ] || die "$APP_ICNS not found; the installer background is made from it (is EtherAudio-Icon-Package/ missing?)"
BG_ICONSET="$BUILD_DIR/background.iconset"
rm -rf "$BG_ICONSET"
iconutil -c iconset -o "$BG_ICONSET" "$APP_ICNS" \
    || die "iconutil could not read $APP_ICNS"
tiffutil -cathidpicheck \
    "$BG_ICONSET/icon_128x128.png" \
    "$BG_ICONSET/icon_128x128@2x.png" \
    -out "$RESOURCES_STAGE/background.tiff" >/dev/null \
    || die "tiffutil could not make the installer background from $APP_ICNS"
sed -e "s|@VERSION@|$VERSION|g" \
    -e "s|@PKG_VERSION@|$PKG_VERSION|g" \
    -e "s|@PKG_ID@|$PKG_ID|g" \
    -e "s|@COMPONENT_PKG@|$COMPONENT_PKG|g" \
    "$PACKAGING_DIR/distribution.xml" > "$BUILD_DIR/distribution.xml"

# The old disk image of this version goes too: it holds the old pkg, and
# with --no-dmg or a failed notarization nothing would replace it.
rm -f "$PRODUCT_PKG" "$PRODUCT_DMG"
if [ -n "$INSTALLER_SIGN_ID" ]; then
    productbuild \
        --distribution "$BUILD_DIR/distribution.xml" \
        --resources "$RESOURCES_STAGE" \
        --package-path "$BUILD_DIR" \
        --sign "$INSTALLER_SIGN_ID" \
        --timestamp \
        "$PRODUCT_PKG"
    pkgutil --check-signature "$PRODUCT_PKG"
else
    productbuild \
        --distribution "$BUILD_DIR/distribution.xml" \
        --resources "$RESOURCES_STAGE" \
        --package-path "$BUILD_DIR" \
        "$PRODUCT_PKG"
fi

# --- 7. Notarize ---------------------------------------------------------------

# The pkg first: the copy that goes on the disk image must already carry
# its stapled ticket.
if [ -n "$NOTARY_PROFILE" ]; then
    notarize "$PRODUCT_PKG"
    assess_gatekeeper "$PRODUCT_PKG" --type install
fi

# --- 8. Disk image -------------------------------------------------------------

if [ "$MAKE_DMG" -eq 1 ]; then
    step "Building disk image $(basename "$PRODUCT_DMG")"
    VOLUME_ICON="$ROOT_DIR/$REL_APP/Contents/Resources/AppIcon.icns"
    dmg_flags=(--pkg "$PRODUCT_PKG" --version "$VERSION" --output "$PRODUCT_DMG")
    if [ -n "$NOTARY_PROFILE" ]; then
        # The Read Me then leaves out how to get past Gatekeeper.
        dmg_flags+=(--notarized)
    fi
    if [ -f "$VOLUME_ICON" ]; then
        dmg_flags+=(--icon "$VOLUME_ICON")
    else
        echo "    note: $VOLUME_ICON not found; the disk image gets the standard icon"
    fi
    /bin/bash "$PACKAGING_DIR/make-dmg.sh" "${dmg_flags[@]}"
    if [ "$SIGN_ID" != "-" ]; then
        # A disk image is signed with the Developer ID Application identity
        # (no hardened runtime: that applies to executables only).
        codesign --force --sign "$SIGN_ID" --timestamp "$PRODUCT_DMG"
        codesign --verify --strict --verbose=1 "$PRODUCT_DMG"
    else
        echo "    note: ad-hoc build, disk image not signed"
    fi
    if [ -n "$NOTARY_PROFILE" ]; then
        notarize "$PRODUCT_DMG"
        assess_gatekeeper "$PRODUCT_DMG" --type open --context context:primary-signature
        check_pkg_on_dmg
    fi
fi

step "Done: $PRODUCT_PKG"
ls -l "$PRODUCT_PKG"
shasum -a 256 "$PRODUCT_PKG"
if [ "$MAKE_DMG" -eq 1 ]; then
    echo "    download for other Macs: $PRODUCT_DMG"
    ls -l "$PRODUCT_DMG"
    shasum -a 256 "$PRODUCT_DMG"
fi
gatekeeper_note "$PRODUCT_PKG" "$SIGN_ID" "$INSTALLER_SIGN_ID" "$NOTARY_PROFILE"
