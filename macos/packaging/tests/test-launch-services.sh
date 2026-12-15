#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Launch Services (the list macOS uses to open an app by name) must know
# only the installed /Applications/EtherAudio.app. A copy left anywhere
# else can be opened instead of it: a proof run once left EtherAudio.app
# copies on the Desktop, and macOS opened an old one during a real upgrade.
# Any system (lsregister is a stand-in), checks:
#   - ls_forget in build-app.sh, build.sh and install-dev.sh runs
#     lsregister -u on a copy and never on /Applications/EtherAudio.app,
#     and does not fail when the tool is missing;
#   - build-app.sh calls it right after the bundle is made and when it is
#     done; build.sh right after staging the app (both copies) and again
#     after signing; install-dev.sh right after copying the app;
#   - the install scripts only read Launch Services (postinstall's
#     lsregister -dump, run as the console user); ea-cleanup and the
#     uninstallers never call it;
#   - bundles.sh: forget_bundles has every .app under a folder forgotten,
#     remove_test_dir also deletes the folder; the listings run-all.sh
#     compares (EtherAudio.app on disk outside Library, the Trash and
#     temporary folders; the EtherAudio apps Launch Services knows that are
#     still on disk) find what they should;
#   - every test that makes an .app (also by unpacking a pkg payload with
#     pkgutil --expand-full) makes it in its temporary folder and deletes
#     that with remove_test_dir (or uses sandbox.sh, which does).
# run-all.sh then checks that the tests left no EtherAudio.app behind.
#
# Usage: macos/packaging/tests/test-launch-services.sh

# Many checks look for literal "$NAME" text in the scripts.
# shellcheck disable=SC2016

set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PACKAGING_DIR="$(cd "$HERE/.." && pwd)"
REPO_ROOT="$(cd "$PACKAGING_DIR/../.." && pwd)"
BUILD_APP="$REPO_ROOT/macos/app/build-app.sh"
BUILD_SH="$PACKAGING_DIR/build.sh"
INSTALL_DEV="$PACKAGING_DIR/install-dev.sh"
# shellcheck source=SCRIPTDIR/bundles.sh
. "$HERE/bundles.sh"

TMP="$(mktemp -d "${TMPDIR:-/tmp}/ea-test-ls.XXXXXX")"
trap 'remove_test_dir "$TMP"' EXIT
TMP="$(cd "$TMP" && pwd)"

failures=0
checks=0
check() {
    checks=$((checks + 1))
    if [ "$2" -ne 0 ]; then
        failures=$((failures + 1))
        echo "FAIL [$1]: $3"
    fi
}
ok() {
    if "$@"; then echo 0; else echo 1; fi
}

# A stand-in lsregister: records its arguments, one call per line.
STUB="$TMP/lsregister"
CALLS="$TMP/calls"
printf '#!/bin/bash\necho "$*" >> "%s"\n' "$CALLS" > "$STUB"
chmod 755 "$STUB"

# line_no FILE FIXED: number of the first line that is exactly FIXED
# (leading spaces ignored), or empty.
line_no() {
    awk -v want="$2" '{ l = $0; sub(/^[ \t]+/, "", l) } l == want { print NR; exit }' "$1"
}
# next_code_line FILE N: number of the first line after N that is not
# blank or a comment.
next_code_line() {
    awk -v n="$2" 'NR > n && $0 !~ /^[ \t]*(#|$)/ { print NR; exit }' "$1"
}

# --- ls_forget in each script -------------------------------------------------------------

for script in "$BUILD_APP" "$BUILD_SH" "$INSTALL_DEV"; do
    name="$(basename "$script")"
    func="$(sed -n '/^ls_forget() {$/,/^}$/p' "$script")"
    check "$name: has ls_forget" "$(ok [ -n "$func" ])" "no ls_forget() in $name"
    [ -n "$func" ] || continue
    : > "$CALLS"
    (
        set -euo pipefail
        # shellcheck disable=SC2034 # used by the evaluated function
        REL_APP="Applications/EtherAudio.app"
        LSREGISTER="$STUB"
        eval "$func"
        ls_forget "/Applications/EtherAudio.app"
        ls_forget "$TMP/dist/build.noindex/EtherAudio.app"
        ls_forget "$TMP/a folder/Applications/EtherAudio.app"
        # shellcheck disable=SC2034 # used by the evaluated function
        LSREGISTER="$TMP/missing"
        ls_forget "$TMP/x/EtherAudio.app"
    ) || check "$name: ls_forget never fails" 1 "ls_forget failed"
    expected="-u $TMP/dist/build.noindex/EtherAudio.app
-u $TMP/a folder/Applications/EtherAudio.app"
    check "$name: forgets copies, not the installed app" "$(ok [ "$(cat "$CALLS")" = "$expected" ])" \
        "calls: $(cat "$CALLS")"
    # The tool's path, absolute and fixed (build-app.sh and build.sh may take
    # EA_LSREGISTER for their tests; install-dev.sh, run as root, may not).
    case "$name" in
        install-dev.sh)
            check "$name: fixed tool path" \
                "$(ok grep -qxF "LSREGISTER=\"$LSREGISTER_PATH\"" "$script")" "LSREGISTER is not $LSREGISTER_PATH"
            ;;
        *)
            check "$name: tool path" \
                "$(ok grep -qxF "LSREGISTER=\"\${EA_LSREGISTER:-$LSREGISTER_PATH}\"" "$script")" "LSREGISTER is not $LSREGISTER_PATH"
            ;;
    esac
done

# --- Where they call it -----------------------------------------------------------------

# build-app.sh: right after the bundle's Info.plist and PkgInfo are written,
# and again before "Done".
n="$(line_no "$BUILD_APP" "printf 'APPL????' > \"\$APP_BUNDLE/Contents/PkgInfo\"")"
check "build-app.sh: PkgInfo line" "$(ok [ -n "$n" ])" "PkgInfo line not found"
if [ -n "$n" ]; then
    m="$(next_code_line "$BUILD_APP" "$n")"
    check "build-app.sh: forgets the bundle as soon as it exists" \
        "$(ok [ "$(sed -n "${m}p" "$BUILD_APP")" = 'ls_forget "$APP_BUNDLE"' ])" "line $m: $(sed -n "${m}p" "$BUILD_APP")"
fi
done_line="$(line_no "$BUILD_APP" 'echo "==> Done: $APP_BUNDLE"')"
last_forget="$(grep -n '^ls_forget "\$APP_BUNDLE"$' "$BUILD_APP" | tail -n 1 | cut -d: -f1)"
check "build-app.sh: forgets it again when done" \
    "$(ok [ -n "$done_line" ] && [ -n "$last_forget" ] && [ "$last_forget" -lt "$done_line" ] && [ "$last_forget" != "$m" ])" \
    "last ls_forget at line $last_forget, Done at $done_line"

# build.sh: both copies right after staging, and again after signing.
n="$(line_no "$BUILD_SH" 'copy_clean "$APP_OUT" "$ROOT_DIR/$REL_APP"')"
check "build.sh: staging line" "$(ok [ -n "$n" ])" "staging line not found"
if [ -n "$n" ]; then
    check "build.sh: forgets the build copy right after staging" \
        "$(ok [ "$(sed -n "$((n + 1))p" "$BUILD_SH")" = 'ls_forget "$APP_OUT"' ])" "line $((n + 1)): $(sed -n "$((n + 1))p" "$BUILD_SH")"
    check "build.sh: forgets the staged copy right after staging" \
        "$(ok [ "$(sed -n "$((n + 2))p" "$BUILD_SH")" = 'ls_forget "$ROOT_DIR/$REL_APP"' ])" "line $((n + 2)): $(sed -n "$((n + 2))p" "$BUILD_SH")"
fi
sign_line="$(line_no "$BUILD_SH" 'sign "$ROOT_DIR/$REL_APP"')"
after_sign="$(awk -v s="${sign_line:-0}" 'NR > s && /^ls_forget "\$ROOT_DIR\/\$REL_APP"$/ { print NR; exit }' "$BUILD_SH")"
check "build.sh: forgets the staged copy again after signing" "$(ok [ -n "$sign_line" ] && [ -n "$after_sign" ])" \
    "no ls_forget after sign (sign at line $sign_line)"
check "build.sh: no other lsregister call than -u" \
    "$(ok [ -z "$(grep -n '"\$LSREGISTER" -' "$BUILD_SH" | grep -v -- '"\$LSREGISTER" -u ' || true)" ])" \
    "$(grep -n '"\$LSREGISTER" -' "$BUILD_SH")"

# install-dev.sh: right after the app is copied.
n="$(line_no "$INSTALL_DEV" 'install_item "$REL_APP" root:admin')"
check "install-dev.sh: app line" "$(ok [ -n "$n" ])" "install_item for the app not found"
if [ -n "$n" ]; then
    check "install-dev.sh: forgets a copy outside /Applications right after copying it" \
        "$(ok [ "$(sed -n "$((n + 1))p" "$INSTALL_DEV")" = 'ls_forget "$DEST_ROOT/$REL_APP"' ])" \
        "line $((n + 1)): $(sed -n "$((n + 1))p" "$INSTALL_DEV")"
fi

# --- The install scripts only read ------------------------------------------------------

for f in "$PACKAGING_DIR/scripts/postinstall" "$PACKAGING_DIR/scripts/preinstall" "$PACKAGING_DIR/scripts/ea-cleanup" \
    "$PACKAGING_DIR/uninstall.sh" "$PACKAGING_DIR/dmg/Uninstall EtherAudio.command"; do
    uses="$(grep -n '"\$EA_LSREGISTER" -' "$f" | grep -v -- '"\$EA_LSREGISTER" -dump' || true)"
    check "$(basename "$f"): Launch Services only read" "$(ok [ -z "$uses" ])" "$uses"
    # shellcheck disable=SC2016
    other="$(grep -n 'lsregister' "$f" | grep -v -e 'EA_LSREGISTER' -e '^[0-9]*: *#' || true)"
    check "$(basename "$f"): lsregister only through EA_LSREGISTER" "$(ok [ -z "$other" ])" "$other"
done
check "postinstall reads as the console user" \
    "$(ok grep -qF 'launchctl asuser "$CONSOLE_UID" sudo -u "$CONSOLE_USER" "$EA_LSREGISTER" -dump' "$PACKAGING_DIR/scripts/postinstall")" \
    "postinstall does not run lsregister -dump as the console user"
check "ea-cleanup: tool path" "$(ok grep -qxF "EA_LSREGISTER=\"$LSREGISTER_PATH\"" "$PACKAGING_DIR/scripts/ea-cleanup")" \
    "EA_LSREGISTER is not $LSREGISTER_PATH"

# --- bundles.sh ---------------------------------------------------------------------------

mkdir -p "$TMP/t/one/EtherAudio.app/Contents/Resources/Inner.app" "$TMP/t/two words/Other.app" "$TMP/t/plain"
: > "$CALLS"
(
    LSREGISTER_PATH="$STUB"
    forget_bundles "$TMP/t"
    forget_bundles "$TMP/not-there"
)
check "forget_bundles: every .app, outermost only" \
    "$(ok [ "$(LC_ALL=C sort "$CALLS")" = "$(printf '%s\n' "-u $TMP/t/one/EtherAudio.app" "-u $TMP/t/two words/Other.app" | LC_ALL=C sort)" ])" \
    "calls: $(cat "$CALLS")"
: > "$CALLS"
(
    LSREGISTER_PATH="$STUB"
    remove_test_dir "$TMP/t"
)
check "remove_test_dir: forgets" "$(ok grep -qxF -- "-u $TMP/t/one/EtherAudio.app" "$CALLS")" "calls: $(cat "$CALLS")"
check "remove_test_dir: deletes" "$(ok [ ! -e "$TMP/t" ])" "$TMP/t still there"
(
    LSREGISTER_PATH="$TMP/missing"
    mkdir -p "$TMP/u/EtherAudio.app"
    remove_test_dir "$TMP/u"
) || check "remove_test_dir without lsregister" 1 "failed"
check "remove_test_dir without lsregister: deletes" "$(ok [ ! -e "$TMP/u" ])" "$TMP/u still there"

# The listings run-all.sh compares before and after the tests.
FH="$TMP/home"
mkdir -p "$FH/Library/Caches/EtherAudio.app" "$FH/.Trash/EtherAudio.app" \
    "$FH/Desktop/ea stress/EtherAudio.app/Contents/Inner/EtherAudio.app" "$FH/Desktop/Other.app"
found="$(HOME="$FH" ea_app_copies_on_disk "$TMP/no-repo" | grep -F "$FH" || true)"
check "on disk: a copy in the home folder, not in Library or the Trash" \
    "$(ok [ "$found" = "$FH/Desktop/ea stress/EtherAudio.app" ])" "found: $found"
REPO_OUT="$TMP/repo"
mkdir -p "$REPO_OUT/dist/build.noindex/EtherAudio.app"
found="$(HOME="$FH" ea_app_copies_on_disk "$REPO_OUT" | grep -F "$REPO_OUT" || true)"
check "on disk: a repository outside the home folder is searched" \
    "$(ok [ "$found" = "$REPO_OUT/dist/build.noindex/EtherAudio.app" ])" "found: $found"
mkdir -p "$TMP/reg/EtherAudio.app" "$TMP/reg/Renamed.app" "$TMP/reg/Other.app"
{
    printf '%s\n' "--------------------------------------------------------------------------------" \
        "path:                       $TMP/reg/EtherAudio.app (0x10)" "identifier:                 com.example.lookalike"
    printf '%s\n' "--------------------------------------------------------------------------------" \
        "path:                       $TMP/reg/Renamed.app (0x11)" "identifier:                 church.thebarn.etheraudio.app"
    printf '%s\n' "--------------------------------------------------------------------------------" \
        "path:                       $TMP/reg/Other.app (0x12)" "identifier:                 com.example.other"
    printf '%s\n' "--------------------------------------------------------------------------------" \
        "path:                       $TMP/reg/Gone/EtherAudio.app (0x13)" "identifier:                 org.fnlm.etheraudio.app"
} > "$TMP/dump"
printf '#!/bin/bash\n[ "$1" = -dump ] && cat "%s"\n' "$TMP/dump" > "$TMP/lsregister-dump"
chmod 755 "$TMP/lsregister-dump"
found="$(LSREGISTER_PATH="$TMP/lsregister-dump" ea_app_copies_registered)"
check "registered: EtherAudio by name or id, still on disk" \
    "$(ok [ "$found" = "$(printf '%s\n' "$TMP/reg/EtherAudio.app" "$TMP/reg/Renamed.app" | LC_ALL=C sort)" ])" "found: $found"

# --- Every test that makes an .app cleans up ------------------------------------------------

# A test makes an app bundle when it builds one, uses the sandbox's
# app_bundle or bundle helpers, makes a folder named *.app, or unpacks a
# pkg payload (pkgutil --expand-full, which writes EtherAudio.app).
for t in "$HERE"/test-*.sh "$REPO_ROOT"/macos/app/run-tests.sh "$REPO_ROOT"/macos/app/Tests/*.sh; do
    [ -f "$t" ] || continue
    name="${t#"$REPO_ROOT"/}"
    if grep -qE 'build-app\.sh"? |"\$BUILD_APP"|mkdir -p [^#]*\.app|^bundle "|app_bundle "|/build\.sh"? |pkgutil --expand-full' "$t" \
        && ! grep -qE '^\. "\$HERE/sandbox\.sh"' "$t"; then
        check "$name: makes an .app in a temporary folder and deletes it" \
            "$(ok grep -qE "^trap 'remove_test_dir \"\\\$[A-Z_]+\"' EXIT\$" "$t")" \
            "it makes an app bundle but its EXIT trap is not remove_test_dir"
        # The folder comes from mktemp.
        check "$name: the folder is temporary" "$(ok grep -qE '^[A-Z_]+="\$\(mktemp -d' "$t")" "no mktemp -d folder"
    fi
done
check "sandbox.sh: temporary folder deleted with remove_test_dir" \
    "$(ok grep -qxF "trap 'remove_test_dir \"\$TMP\"' EXIT" "$HERE/sandbox.sh")" "sandbox.sh trap is not remove_test_dir"

echo "test-launch-services: $checks checks, $failures failures"
[ "$failures" -eq 0 ]
