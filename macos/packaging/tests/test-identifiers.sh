#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Identifier checks (docs/SPEC.md sections 2 and 11). Every identifier
# starts with org.fnlm.etheraudio; the prefix used before the rename
# (church.thebarn.etheraudio) remains only where an older install is
# cleaned up or migrated, in the tests of that code, and in history:
#   - no file of the repository names the old prefix (or "thebarn" at all)
#     outside the allow-list below; in the allowed documents, only on lines
#     or in sections about the rename or an upgrade;
#   - the places that must agree do: the launchd label (plist file name,
#     Label, build.sh and the pkg scripts), the Mach service name (launchd
#     plist, CMake, the driver's C header, the engine's Rust constant), the
#     driver bundle id (CMake, driver sources, build.sh), the app bundle id
#     (Info.plist, the driver's configuration app, ea-cleanup), the pkg
#     and command-line tool ids (build.sh, ea-cleanup), and the old names
#     in the cleanup code;
#   - the inventory is written once: scripts/ea-cleanup holds every
#     identifier of this and earlier versions, and preinstall, postinstall
#     and uninstall.sh name none outside comments (they use ea-cleanup's).
# Runs anywhere with bash and python3. Lists files with git when the
# repository is a git checkout, else walks the tree (skipping build output).
#
# Usage: macos/packaging/tests/test-identifiers.sh

set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$HERE/../../.." && pwd)"

exec python3 - "$REPO_ROOT" <<'PY'
import os, plistlib, re, subprocess, sys

root = sys.argv[1]
NEW = "org.fnlm.etheraudio"
OLD = "church.thebarn.etheraudio"
failures = 0
checks = 0


def expect(name, ok, message):
    global failures, checks
    checks += 1
    if not ok:
        failures += 1
        print(f"FAIL [{name}]: {message}")


def read(rel):
    with open(os.path.join(root, rel), encoding="utf-8") as f:
        return f.read()


def one(rel, pattern):
    """The first group of the single line of `rel` matching `pattern`."""
    found = re.findall(pattern, read(rel), re.M)
    expect(f"{rel}: {pattern}", len(set(found)) == 1, f"expected one value, found {found}")
    return found[0] if found else None


# --- No old identifier outside the allow-list ------------------------------------------

# Code that cleans up or migrates an older install, and its tests: any line.
ALLOWED_CODE = {
    "macos/packaging/scripts/ea-cleanup",
    "macos/packaging/uninstall.sh",
    "macos/packaging/dmg/Uninstall EtherAudio.command",
    "macos/app/Sources/LegacyMigration.swift",
    "macos/app/Tests/main.swift",
    "macos/packaging/tests/test-upgrade.sh",
    "macos/packaging/tests/test-cleanup.sh",
    "macos/packaging/tests/sandbox.sh",
    "macos/packaging/tests/test-uninstall-prefs.sh",
    "macos/packaging/tests/test-identifiers.sh",
    # Launch Services: test bundles and copies with the old bundle id.
    "macos/packaging/tests/bundles.sh",
    "macos/packaging/tests/test-launch-services.sh",
    # History.
    "CHANGELOG.md",
}
# Documents that describe the upgrade: only on lines that say so, or in a
# section (Markdown heading) about the rename or the upgrade.
ALLOWED_DOCS = {
    "docs/SPEC.md",
    "docs/FIRST-MAC-TEST.md",
    "macos/packaging/README.md",
}
DOC_LINE = re.compile(r"rename|upgrad|older|earlier|before|\bold\b", re.I)
SKIP_DIRS = {".git", "target", "dist", "build", "node_modules"}


def repo_files():
    try:
        out = subprocess.run(["git", "-C", root, "ls-files", "-z"], check=True,
                             capture_output=True).stdout
        return [p for p in out.decode().split("\0") if p]
    except (OSError, subprocess.CalledProcessError):
        files = []
        for d, dirs, names in os.walk(root):
            dirs[:] = [x for x in dirs if x not in SKIP_DIRS and not x.endswith(".noindex")]
            for n in names:
                files.append(os.path.relpath(os.path.join(d, n), root))
        return files


old_word = re.compile(r"thebarn", re.I)
files = repo_files()
expect("file list", len(files) > 50, f"only {len(files)} files found under {root}")
for rel in files:
    path = os.path.join(root, rel)
    expect(f"file name {rel}", not old_word.search(rel), "a file is named after the old prefix")
    if not os.path.isfile(path):
        continue
    try:
        with open(path, encoding="utf-8") as f:
            lines = f.read().split("\n")
    except (UnicodeDecodeError, OSError):
        with open(path, "rb") as f:
            expect(f"binary {rel}", b"thebarn" not in f.read().lower(), "names the old prefix")
        continue
    if rel in ALLOWED_CODE:
        continue
    heading = ""
    for n, line in enumerate(lines, 1):
        if line.startswith("#"):
            heading = line
        if not old_word.search(line):
            continue
        if rel in ALLOWED_DOCS and (DOC_LINE.search(line) or DOC_LINE.search(heading)):
            continue
        expect(f"{rel}:{n}", False, f"old identifier outside the migration code: {line.strip()[:160]}")

# The allow-list names real files (a renamed file must not silently widen it).
for rel in sorted(ALLOWED_CODE | ALLOWED_DOCS):
    expect(f"allow-list {rel}", os.path.isfile(os.path.join(root, rel)), "listed but missing")

# --- Values that must agree --------------------------------------------------------------

P = "macos/packaging/"
plist_rel = P + f"{NEW}.engine.plist"
with open(os.path.join(root, plist_rel), "rb") as f:
    launchd = plistlib.load(f)

label = f"{NEW}.engine"
expect("launchd Label", launchd["Label"] == label, f"Label is {launchd['Label']}")
for rel in ["build.sh", "install-dev.sh"]:
    v = one(P + rel, r'^LABEL="([^"]+)"')
    expect(f"LABEL in {rel}", v == label, f"{v} != {label}")
C = P + "scripts/ea-cleanup"
expect("EA_LABEL in ea-cleanup", one(C, r'^EA_LABEL="([^"]+)"') == label, "EA_LABEL")

mach = f"{NEW}.engine.shm"
expect("launchd MachServices", list(launchd["MachServices"].keys()) == [mach],
       f"MachServices {launchd['MachServices']}")
sources = {
    "CMake": one("macos/driver/CMakeLists.txt", r'^set\(EA_MACH_SERVICE "([^"]+)"\)'),
    "C header": one("macos/driver/include/etheraudio_ipc.h", r'^#define EA_MACH_SERVICE "([^"]+)"'),
    "Rust": one("crates/ea-core/src/mach_ipc.rs", r'^pub const EA_MACH_SERVICE: &str = "([^"]+)";'),
}
for where, v in sources.items():
    expect(f"Mach service ({where})", v == mach, f"{v} != {mach}")
expect("driver Info.plist template", "<string>@EA_MACH_SERVICE@</string>" in read("macos/driver/Info.plist.in"),
       "Info.plist.in does not list @EA_MACH_SERVICE@ under AudioServerPlugIn_MachServices")

driver_id = f"{NEW}.driver"
for where, v in {
    "CMake": one("macos/driver/CMakeLists.txt", r'^set\(EA_DRIVER_BUNDLE_ID "([^"]+)"\)'),
    "kDriverBundleID": one("macos/driver/src/EtherAudioDevice.hpp", r'kDriverBundleID = "([^"]+)"'),
    "kLogSubsystem": one("macos/driver/src/Platform.hpp", r'kLogSubsystem = "([^"]+)"'),
    "icon lookup": one("macos/driver/src/EtherAudioDevice.cpp", r'CFBundleGetBundleWithIdentifier\(CFSTR\("([^"]+)"\)\)'),
    "build.sh": one(P + "build.sh", r'^\[ "\$DRIVER_ID" = "([^"]+)" \]'),
}.items():
    expect(f"driver id ({where})", v == driver_id, f"{v} != {driver_id}")

expect("device UID", one("macos/driver/src/EtherAudioDevice.hpp", r'kDeviceUID = "([^"]+)"') == f"{NEW}.device", "kDeviceUID")
expect("model UID", one("macos/driver/src/EtherAudioDevice.hpp", r'kModelUID = "([^"]+)"') == f"{NEW}.model", "kModelUID")

app_id = f"{NEW}.app"
with open(os.path.join(root, "macos/app/Info.plist"), "rb") as f:
    info = plistlib.load(f)
expect("app Info.plist", info["CFBundleIdentifier"] == app_id, info["CFBundleIdentifier"])
expect("driver's configuration app", one("macos/driver/src/EtherAudioDevice.hpp", r'kAppBundleID = "([^"]+)"') == app_id, "kAppBundleID")
app_ids = one(C, r'^EA_APP_IDS="([^"]+)"')
expect("ea-cleanup EA_APP_IDS", app_ids == f"{app_id} {OLD}.app", f"EA_APP_IDS={app_ids}")
expect("ea-cleanup EA_APP_ID", one(C, r'^EA_APP_ID="([^"]+)"') == app_id, "EA_APP_ID")
reopen = one("macos/app/Sources/SingleInstancePolicy.swift", r'reopenNotificationName = "([^"]+)"')
expect("reopen notification", reopen == f"{app_id}.reopen", reopen)
expect("status queue", one("macos/app/Sources/StatusClient.swift", r'queue\.name = "([^"]+)"') == f"{NEW}.status", "queue name")

for name, value in [("PKG_ID", f"{NEW}.pkg"), ("CLI_ID", f"{NEW}.cli")]:
    v = one(P + "build.sh", rf'^{name}="([^"]+)"')
    expect(f"{name} in build.sh", v == value, f"{v} != {value}")
    v = one(C, rf'^EA_{name}="([^"]+)"')
    expect(f"EA_{name} in ea-cleanup", v == value, f"{v} != {value}")
expect("distribution organization", "<organization>org.fnlm</organization>" in read(P + "distribution.xml"),
       "distribution.xml organization")

# The inventory of this and earlier versions, in ea-cleanup.
for name, value in [
    ("EA_PREFIX", NEW),
    ("EA_OLD_PREFIX", OLD),
    ("EA_OLD_LABEL", f"{OLD}.engine"),
    ("EA_LABELS", f"{NEW}.engine {OLD}.engine"),
    ("EA_MACH_SERVICES", f"{mach} {OLD}.engine.shm"),
    ("EA_DRIVER_IDS", f"{driver_id} {OLD}.driver"),
    ("EA_PKG_IDS", f"{NEW}.pkg {OLD}.pkg"),
    ("EA_CLI_IDS", f"{NEW}.cli {OLD}.cli"),
]:
    v = one(C, rf'^{name}="([^"]+)"')
    expect(f"{name} in ea-cleanup", v == value, f"{v} != {value}")
# Written once: the scripts that use the inventory name no identifier
# outside comments.
ident = re.compile(r"(org\.fnlm|church\.thebarn)\.etheraudio")
for rel in ["scripts/preinstall", "scripts/postinstall", "uninstall.sh"]:
    for n, line in enumerate(read(P + rel).split("\n"), 1):
        if ident.search(line) and not line.lstrip().startswith("#"):
            expect(f"{rel}:{n}", False, f"names an identifier instead of using ea-cleanup's: {line.strip()[:160]}")
expect("legacy app id (Swift)",
       one("macos/app/Sources/LegacyMigration.swift", r'legacyBundleID = "([^"]+)"') == f"{OLD}.app", "legacyBundleID")
command = read(P + "dmg/Uninstall EtherAudio.command")
for needle in [f"/Library/LaunchDaemons/{NEW}.engine.plist", f"/Library/LaunchDaemons/{OLD}.engine.plist"]:
    expect(f"command checks {needle}", needle in command, "missing")

print(f"test-identifiers: {checks} checks, {failures} failures")
sys.exit(1 if failures else 0)
PY
