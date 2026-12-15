<!--
  This Source Code Form is subject to the terms of the Mozilla Public
  License, v. 2.0. If a copy of the MPL was not distributed with this
  file, You can obtain one at https://mozilla.org/MPL/2.0/.
-->

# EtherAudio macOS packaging

Scripts and metadata that build, install and remove EtherAudio on macOS
(`docs/SPEC.md` section 11). Everything here runs on macOS 15+ with the Xcode
command line tools, Rust (`rustup target add aarch64-apple-darwin
x86_64-apple-darwin`) and CMake.

| File | Purpose |
| --- | --- |
| `build.sh` | builds engine, driver and app, stages, signs, makes `dist/EtherAudio-<version>.pkg` (version from `Cargo.toml`, e.g. `0.0.2-alpha.6`) and the download `dist/EtherAudio-<version>.dmg` |
| `make-dmg.sh` | puts the pkg, Read Me, uninstaller and license on the disk image (run by `build.sh`) |
| `dmg/Read Me.txt` | template for the Read Me on the disk image (install, Gatekeeper, uninstall) |
| `dmg/Uninstall EtherAudio.command` | the double-click uninstaller on the disk image |
| `install-dev.sh` | installs the staged build without a pkg (developer machines) |
| `uninstall.sh` | removes EtherAudio with the same list as an install (also installed to `/Library/Application Support/EtherAudio/uninstall.sh`) |
| `org.fnlm.etheraudio.engine.plist` | launchd daemon for `etheraudiod` |
| `distribution.xml` | productbuild distribution (title, welcome, MPL license and conclusion pages, app icon background, macOS 15+, arm64/x86_64) |
| `resources/welcome.html`, `resources/conclusion.html` | the installer's first and last pages |
| `scripts/ea-cleanup` | the one list of everything any EtherAudio version installed, and the code that removes it (see "What an install cleans up (this and earlier versions)"); also installed next to `uninstall.sh` and put on the disk image |
| `scripts/preinstall` | runs `ea-cleanup` (every install starts from a clean slate, settings kept), records the owner and mode of an existing `/usr/local` and `/usr/local/bin` |
| `scripts/postinstall` | fixes permissions (and puts back what preinstall recorded), moves a misplaced new app into `/Applications`, loads the daemon, restarts coreaudiod, checks the result, launches the app |
| `tests/` | `run-all.sh` runs `bash -n`, shellcheck (when installed) and every `test-*.sh`; runs on Linux and macOS; `sandbox.sh` is the shared sandbox of `test-cleanup.sh` and `test-upgrade.sh` |

## Installed layout

```
/Library/Audio/Plug-Ins/HAL/EtherAudio.driver
/Applications/EtherAudio.app
/Library/Application Support/EtherAudio/etheraudiod
/Library/Application Support/EtherAudio/uninstall.sh
/Library/Application Support/EtherAudio/ea-cleanup      (the list uninstall.sh uses)
/Library/Application Support/EtherAudio/config.json     (created by the engine)
/Library/Application Support/EtherAudio/config.json.v1-backup  (0.0.1 config, when the engine migrated it)
/Library/LaunchDaemons/org.fnlm.etheraudio.engine.plist
/Library/Logs/EtherAudio/etheraudiod.log                (launchd stdout/stderr; earlier ones .1 to .5)
/Library/Logs/EtherAudio/install.log                    (what each install and uninstall did)
/usr/local/bin/etheraudio                               (command-line tool)
```

The command-line tool (`crates/ea-cli`) is a universal binary, root:wheel
0755, signed like the engine (identifier `org.fnlm.etheraudio.cli`,
hardened runtime with a real `SIGN_ID`). `/usr/local/bin` is on the default
`PATH` (`/etc/paths`), so `etheraudio` works in any new Terminal window.
Some fresh Macs have no `/usr/local/bin`; the pkg payload then creates it
(root:wheel 0755). Where it exists (Homebrew on Intel Macs owns it),
preinstall records its owner and mode and postinstall puts them back if the
installer changed them.

## What an install cleans up (this and earlier versions)

Every install, from the pkg or with `install-dev.sh`, starts from a clean
slate and keeps only the settings. `scripts/preinstall` runs
`scripts/ea-cleanup`, the one list of everything any EtherAudio version
installed (built from the history of this folder since 0.0.1; builds up to
the 0.0.2-alpha.4 test builds made before the identifier rename used the
prefix `church.thebarn.etheraudio`, later ones `org.fnlm.etheraudio`, with
the same suffixes). The uninstallers use the same list, so an upgrade and an
uninstall remove the same things.

| What | Where |
| --- | --- |
| launchd jobs | `org.fnlm.etheraudio.engine` and `church.thebarn.etheraudio.engine` (`/Library/LaunchDaemons/<label>.plist`). No version installed a launch agent, but any job or plist whose label starts with either prefix goes: system domain, the gui domain of every logged-in user, `/Library/LaunchAgents`, `/Users/*/Library/LaunchAgents` |
| Mach services | `<label>.shm`, registered by the daemon, gone with it |
| app | `/Applications/EtherAudio.app` (bundle ids `org.fnlm.etheraudio.app`, `church.thebarn.etheraudio.app`), `/Applications/EtherAudio.localized/EtherAudio.app` (where an earlier installer put the new app, see below) and any other copy one folder below `/Applications` that an EtherAudio receipt lists |
| running menu bar apps | every process whose executable is `.../EtherAudio.app/Contents/MacOS/EtherAudio`, any bundle id, any location (a copy elsewhere, a translocated copy, a deleted bundle), any user |
| driver | `/Library/Audio/Plug-Ins/HAL/EtherAudio.driver` |
| engine | `/Library/Application Support/EtherAudio/etheraudiod`, and any `etheraudiod` process still running once the jobs are stopped (started by hand, or left over) |
| uninstallers | `uninstall.sh` and `ea-cleanup` in `/Library/Application Support/EtherAudio` (the install puts in new ones) |
| command-line tool | `/usr/local/bin/etheraudio`, only when it is EtherAudio's (signed `org.fnlm.etheraudio.cli` or `church.thebarn.etheraudio.cli`, or not signed and listed in an EtherAudio receipt); never the folder |
| receipts | every receipt whose id starts with either prefix, except `org.fnlm.etheraudio.pkg`, which the installer writes again |
| logs | kept; `etheraudiod.log` becomes `etheraudiod.log.1` (up to 5 older ones are kept) |
| settings | never touched: `config.json`, `config.json.v1-backup*`, `config.json.bad-*`, `network-state.json` |

Order: stop every EtherAudio launchd job and wait (up to 10 s each); quit
every running menu bar app (SIGTERM, which closes it as Quit does; SIGKILL
if it is still there after 5 s) and wait; stop any `etheraudiod` still
running (SIGTERM, SIGKILL after 10 s) and wait; remove the plists, the app
and its copies (only bundles with an EtherAudio bundle id), the driver, the
engine, the uninstallers and the command-line tool; rotate the engine log;
forget the old receipts. Every removal goes through one allow-list
(`ea_allowed`): the paths above and nothing else. A path where a folder on
the way is a symbolic link (a user's `Library` or `LaunchAgents`, the
`EtherAudio.localized` folder, a folder in `/Applications`) is not removed
but named in the log as a warning, and the removal itself runs inside the
checked folder (`ea_real_dir`), so root never follows a link out of the
list. On another volume (installing onto a disk that is not the running
system) only the files and receipts are handled.

Another program's bundle where EtherAudio's goes: the package replaces
whatever bundle is at `/Applications/EtherAudio.app` and at the driver
path (see below), so before the cleanup preinstall checks both. When one
holds a bundle whose id is not EtherAudio's, preinstall logs "error: ...
belongs to another program ... Nothing was removed or installed" and exits
1: the installer stops before the payload and says the installation
failed, and nothing is changed. `install-dev.sh` stops the same way. A
bundle there without a readable `Info.plist` counts as a broken EtherAudio
and is replaced. A symbolic link at either path is removed whatever it
points to (what it points to stays), so the payload never goes through it
into another program's bundle. A copy of another program elsewhere (one folder below
`/Applications`) is kept and named in the log. A `/usr/local/bin/etheraudio`
that EtherAudio did not install (one built by hand) is not removed by the
cleanup, and the install then puts EtherAudio's in its place (the log says
so); an uninstall keeps it.

Then the payload goes in, and `scripts/postinstall`:
- moves the new app into `/Applications/EtherAudio.app` if it landed
  beside it (or removes such a copy when `/Applications` already has the
  new app), and removes the empty `EtherAudio.localized` folder;
- stops whatever EtherAudio job or `etheraudiod` came back meanwhile, loads
  the daemon and restarts coreaudiod;
- checks and logs, as "check:" lines: exactly one `etheraudiod`, from the
  installed path, under `org.fnlm.etheraudio.engine`; no other EtherAudio
  launchd job loaded and no other EtherAudio plist; `/Applications/EtherAudio.app`
  with bundle id `org.fnlm.etheraudio.app` and this version (`ea-version`
  in the pkg's scripts, written by `build.sh`); no other copy where
  installers put one; no EtherAudio receipt but `org.fnlm.etheraudio.pkg`.
  It ends with "check: everything is in place" or the number of problems;
- names, without removing them, other copies of EtherAudio.app that
  Spotlight knows (outside the Trash and `*.noindex` build folders), then
  those that Launch Services (the list macOS uses to open an app by name,
  one per user) knows for the user at the console, outside the Trash
  ("note: macOS knows another copy of EtherAudio ... at ..."): opening
  "EtherAudio" by name may start such a copy. Launch Services is only
  read (`lsregister -dump`, run as that user with `launchctl asuser`):
  root sees only its own list and cannot change a user's;
- quits any menu bar app still running and starts the installed one for
  the user at the console.

Every step is written with the time to `/Library/Logs/EtherAudio/install.log`
(kept by uninstalls without `--purge`; moved to `install.log.1` when it
passes 1 MB) and, through the installer, to `/var/log/install.log`:

```sh
cat /Library/Logs/EtherAudio/install.log
grep 'EtherAudio' /var/log/install.log | tail -n 80
```

Why the app once landed in `/Applications/EtherAudio.localized`: installing
0.0.2-alpha.5 over a test build with the old bundle id, PackageKit logged
"Ignoring on-disk component at /Applications/EtherAudio.app since
identifier (church.thebarn.etheraudio.app) does not match package
(org.fnlm.etheraudio.app)" and "Applications/EtherAudio.app relocated to
Applications/EtherAudio.localized/EtherAudio.app", both before preinstall
ran (so removing the old app in preinstall came too late). `pkgbuild
--analyze` marks an app `BundleHasStrictIdentifier` ("Require identical
bundle identifiers at install path?", `man pkgbuild`), and that pkg's
`PackageInfo` listed the app under `<strict-identifier>`.
`BundleIsRelocatable` was already false (`<relocate/>` empty; the man page
says it defaults to false for packages built on macOS 27). `build.sh` now
sets, for the app and the driver, `BundleHasStrictIdentifier` false,
`BundleIsRelocatable` false, `BundleOverwriteAction` `upgrade` ("the bundle
in the package atomically replaces any version on disk") and
`BundleIsVersionChecked` false (`component_plist`), and stops unless the
built `PackageInfo` has empty `<relocate/>` and `<strict-identifier/>`
(`check_package_info`, `tests/test-pkg-info.sh`).

launchd keeps an override entry for every label ever enabled, so `sudo
launchctl print-disabled system` still lists
`"church.thebarn.etheraudio.engine" => enabled` after an upgrade. It is
harmless: it only says the label is not switched off, and with no plist
nothing runs under it. `launchctl` can switch a label on or off but has no
command that deletes the entry, and launchd's own database is not edited
by hand, so the entry stays.

## Release package

```sh
macos/packaging/build.sh
```

Steps: `cargo build --release` of the engine and the command-line tool
for both Apple targets + `lipo`; CMake
configure/build of `macos/driver` into `macos/driver/build` (universal,
deployment target 15.0); `macos/app/build-app.sh`; staging into `dist/root.noindex`;
`codesign`; `pkgbuild` (scripts with `ea-cleanup` and `ea-version`; every
bundle installed exactly at its path, see "What an install cleans up (this
and earlier versions)") and `productbuild`; then the disk image (see
"Download disk image" below).
Launch Services must know only the installed `/Applications/EtherAudio.app`
(a copy it knows elsewhere can be opened instead, which once happened
during an upgrade), so `build-app.sh`, `build.sh` and `install-dev.sh` run
`lsregister -u` on every EtherAudio.app they make outside it, right after
making it (`ls_forget`); `build-app.sh` and `build.sh` again after signing.
Output: `dist/EtherAudio-0.0.2-alpha.6.pkg` and
`dist/EtherAudio-0.0.2-alpha.6.dmg` on the 0.0.2 branch. The version is read from `Cargo.toml` (`[workspace.package]
version`); `build.sh` stops if the app's or the driver's
`CFBundleShortVersionString` differs. Installer receipts use the numeric
part (`0.0.2`). The icons come from `EtherAudio-Icon-Package/`: with Xcode
26 or later, `actool` compiles its Icon Composer file `EtherAudio.icon` into
the app's `Assets.car` and `AppIcon.icns` and the driver's
`DeviceIcon.icns`, all with the rounded macOS shape; with only the command
line tools both builds fall back to `iconutil` on `AppIcon.appiconset` (a
square icon) and say so (see docs/BUILDING-macOS.md, "Icons"). Build
releases with Xcode installed.

The installer shows a welcome page (what gets installed, that Core Audio
restarts and sound stops for a moment), the MPL license, and a conclusion
page (where the menu bar icon is, the Allow in the Background switch, how
to uninstall). Its background is the app's icon at 128 points (the
`icon_128x128.png` and `icon_128x128@2x.png` members of the app's
`AppIcon.icns`, taken out with `iconutil -c iconset` and combined unchanged
into one TIFF with `tiffutil` at build time), so it is the same rounded icon
Finder shows, at the bottom left, under the list of steps, in light and dark
mode.

Upgrading from 0.0.1 needs nothing special: install over it. The engine
migrates the 0.0.1 config on its first start (sends keep their names,
addresses and session ids, so Dante subscriptions survive; receive streams
become routes) and keeps the original as `config.json.v1-backup`.

Changing the device size (outputs and inputs, 1 to 256 each) or the
receive buffer needs no reinstall: use the menu bar app, the web UI
(Settings) or `etheraudio device channels` / `etheraudio latency set`.

Signing and notarization are controlled by environment variables:

| Variable | Meaning |
| --- | --- |
| `SIGN_ID` | codesign identity for the engine, driver and app, e.g. `Developer ID Application: Name (TEAMID)`. Default `-` (ad-hoc). Hardened runtime (`--options runtime`) and `--timestamp` are added only for a real identity. |
| `INSTALLER_SIGN_ID` | optional `Developer ID Installer: …` identity for `productbuild --sign`. |
| `NOTARY_PROFILE` | optional keychain profile created with `xcrun notarytool store-credentials`. Submits with `notarytool submit --wait`, checks the status is `Accepted`, then staples. Needs both identities above. |
| `DIST_DIR` | output directory (default `dist/`). |
| `EA_WARNINGS_AS_ERRORS` | `ON`: the driver's own sources are built with `-Werror` (CMake option of the same name) and the app with `swiftc -warnings-as-errors`. Default `OFF`. libASPL's warnings are silenced in its own target either way. |

Example of a fully signed and notarized build:

```sh
SIGN_ID="Developer ID Application: Example (ABCDE12345)" \
INSTALLER_SIGN_ID="Developer ID Installer: Example (ABCDE12345)" \
NOTARY_PROFILE=etheraudio-notary \
macos/packaging/build.sh
```

Ad-hoc builds install fine on the machine that built them. For other Macs,
see "Installing on other Macs" below. `build.sh` prints a short reminder whenever the pkg is
not notarized.

Partial rebuilds: `--skip-engine` (engine and command-line tool),
`--skip-driver`, `--skip-app` reuse the previous outputs.

## Download disk image

The pkg stays the installer: the driver and the launch daemon go to root
locations, which only an installer can do. The disk image is what people
download. `build.sh` always makes it after the pkg (`--dmg` says so
explicitly; `--no-dmg` stops after the pkg; `--no-pkg` makes neither, as
before, and `--dmg --no-pkg` is refused).

`dist/EtherAudio-<version>.dmg`, volume name `EtherAudio <version>`:

| Item | What it is |
| --- | --- |
| `EtherAudio-<version>.pkg` | the installer, byte for byte the one in `dist/` |
| `Read Me.txt` | how to install, what Gatekeeper says while builds are not notarized and how to get past it (this section, between `#if not-notarized` and `#endif not-notarized` in `dmg/Read Me.txt`, is left out when `NOTARY_PROFILE` is set: `build.sh` passes `make-dmg.sh --notarized`), how to uninstall |
| `Uninstall EtherAudio.command` | double-click: Terminal opens, it lists what it removes, asks to confirm and whether to delete the settings and logs, then runs the installed `uninstall.sh` with sudo when it uses `ea-cleanup` (has it next to it), otherwise the copy on the image, `.bundled/uninstall.sh` with `.bundled/ea-cleanup` (installed one missing, or from 0.0.2-alpha.5 or earlier). When EtherAudio is gone but settings or logs kept by an earlier uninstall are left, it lists them and asks only whether to delete them (`uninstall.sh --purge`, no Core Audio restart). It prints its own closing notes, in plain words, and passes `--no-notes` to an uninstaller that knows it |
| `LICENSE.txt` | the MPL 2.0 license |

The volume icon is the app's `AppIcon.icns` (made from the icon package by
the app build) as `.VolumeIcon.icns`, with the custom icon flag set on the
volume root through the `com.apple.FinderInfo` extended attribute. No Finder
scripting, `SetFile` or AppleScript is used, so nothing asks for permission
and nothing depends on deprecated tools. The Finder window layout (icon
positions, background picture) is left at the defaults for the same reason.

`make-dmg.sh` builds it with `hdiutil`: a read-write HFS+ image from a staged
folder, attached with `-nobrowse` (it never shows in Finder) only to set the
icon flag, converted to ULFO (LZFSE compression, macOS 10.11 and later) and
checked with `hdiutil verify`. On macOS 27 `hdiutil` prints deprecation
warnings that point to `diskutil image`; `make-dmg.sh` keeps `hdiutil`,
which works on every supported macOS from 15 on. Its output goes to a log
that is shown, without those warnings, only when a step fails, followed by
`make-dmg.sh: error: hdiutil <step> failed`. A failed run leaves no image
behind, and `build.sh` deletes the previous pkg and disk image of the same
version before it makes the new pkg, so `dist/` never holds a disk image
with an older pkg on it.

To look inside without Finder:

```sh
hdiutil verify dist/EtherAudio-0.0.2-alpha.6.dmg
mkdir -p /tmp/ea-dmg && hdiutil attach -readonly -nobrowse -mountpoint /tmp/ea-dmg dist/EtherAudio-0.0.2-alpha.6.dmg
ls -la /tmp/ea-dmg
hdiutil detach /tmp/ea-dmg
```

## Signing and notarization order

| Step | Ad-hoc build (default) | With `SIGN_ID` | With `INSTALLER_SIGN_ID` | With `NOTARY_PROFILE` |
| --- | --- | --- | --- | --- |
| 1. engine, driver, app | ad-hoc `codesign` | Developer ID Application, hardened runtime, timestamp | | |
| 2. pkg | unsigned | | Developer ID Installer (`productbuild --sign`) | notarized, ticket stapled to the pkg |
| 3. dmg | unsigned | `codesign` with the same Developer ID Application identity, timestamp | | notarized, ticket stapled to the dmg |

The order matters: the pkg is notarized and stapled before it goes on the
disk image, so the copy on the image carries its own ticket and still
installs without a prompt after someone copies it off the image, even
offline. Then the image is signed, notarized and stapled, so the download
itself opens without a warning.

With `NOTARY_PROFILE`, `build.sh` then checks what a volunteer's Mac will
check, and stops unless each says `accepted` with `source=Notarized
Developer ID` (`xcrun stapler validate` alone only shows that a ticket is
attached, and `codesign --verify` says nothing about Gatekeeper):

- after the pkg is stapled: `spctl --assess -vv --type install` on the pkg;
- after the disk image is stapled: `spctl --assess -vv --type open
  --context context:primary-signature` on the disk image;
- then it attaches the disk image read-only and checks the pkg on it: the
  same bytes as `dist/`'s pkg, `pkgutil --check-signature`, `xcrun stapler
  validate` and `spctl --assess -vv --type install`.

What still needs an Apple Developer ID (a paid Apple Developer Program
membership): the two certificates, "Developer ID
Application" (code and disk image) and "Developer ID Installer" (pkg), in
the keychain of the Mac that builds, and a notarytool keychain profile
(`xcrun notarytool store-credentials etheraudio-notary --apple-id ...
--team-id ...` with an app-specific password). None of these are in this
repository and none should be. Until then every build is ad-hoc signed and
not notarized: it installs fine on the Mac that built it, and other Macs
need the steps in "Installing on other Macs" (also in the Read Me on the
disk image).

Tests for the disk image and the installer pages:
`tests/test-dmg.sh` (macOS only, skips elsewhere) makes a test image from a
stand-in pkg, attaches it read-only and checks the volume name, the items,
the volume icon flag, the Read Me and that answering "no" in the uninstaller
removes nothing; a second test image made with `--notarized` must have no
Gatekeeper workarounds in its Read Me, and a failing `hdiutil` step must
show its reason and leave no image. It checks `dist/EtherAudio-<version>.dmg`
the same way (and that its pkg is `dist/`'s pkg) when a build made one,
unless the image is older than a file it is made from (then it prints a
note and skips it until the next `build.sh`; `EA_CHECK_DIST_DMG=1` checks it
anyway, `EA_CHECK_DIST_DMG=0` never). An image that is already open, for
example double-clicked in Finder, is checked where it is and left open.
`tests/test-installer-pages.sh` (any OS) checks `distribution.xml`, the
welcome and conclusion pages, the disk image texts and the order of
notarization and Gatekeeper checks in `build.sh`.
`tests/test-uninstall-flows.sh` (any OS) runs copies of the `.command` and
`uninstall.sh` with their paths moved into a temporary folder and the macOS
tools replaced by stand-ins: nothing installed, only leftovers, keep or
delete the settings, an older uninstaller without `--no-notes`, and
`uninstall.sh` keeping its own copy only with kept settings.

`tests/test-cleanup.sh` (any OS) runs copies of `scripts/preinstall`,
`scripts/postinstall`, `scripts/ea-cleanup`, `install-dev.sh` and
`uninstall.sh` in the sandbox of `tests/sandbox.sh`: every install path
moved into a temporary folder (its name has a space, to catch missing
quotes), the macOS tools (`launchctl` with system and gui domains, `ps`,
`kill`, `pkgutil`, `mdfind`, ...) replaced by stand-ins that keep their
state in files; a copy that still names a system path, `/bin/ps`,
`/bin/kill` or `lsregister` is refused before it runs. It checks the field report's case
(app with the old bundle id running, old daemon loaded, a
`.localized` copy, old driver, plist, receipt and tool, a stray copy
elsewhere), a misplaced new app, receipt-listed copies, a hand-started
engine that ignores SIGTERM, both labels loaded, agents and apps of two
users, the command-line tool, installing twice, `ea-cleanup` on its own,
`install-dev.sh`, that settings stay byte for byte, that nothing outside
the list is removed (also not through a folder that is a symbolic link),
that the pkg install and `install-dev.sh` stop without changing anything
over another program's `EtherAudio.app` or `EtherAudio.driver`, that a
link at either path is removed and the bundle it points to kept, that
postinstall names the copies Launch Services knows (and only reads it),
and that `uninstall.sh` removes the same things.
`tests/test-launch-services.sh` (any OS) checks `ls_forget` in
`build-app.sh`, `build.sh` and `install-dev.sh` (never the installed app)
and where they call it, that the install scripts only read Launch
Services, and that every test that makes an app bundle makes it in a
temporary folder and deletes that with `remove_test_dir`
(`tests/bundles.sh`, which also has Launch Services forget the bundles
first). After all tests, `tests/run-all.sh` fails if they left a new
EtherAudio.app on disk outside temporary folders, or one that Launch
Services knows.
`tests/test-upgrade.sh` (any OS, same sandbox) checks the upgrade from a
build before the identifier rename (old daemon loaded, old plist, old
receipt, old app bundle id, old preferences and web data in a stand-in home
folder): what is removed, kept and created (see the next section).
`tests/test-pkg-info.sh` builds a small component package with
`component_plist` (macOS) and checks its `PackageInfo`, shows that
`pkgbuild --analyze` alone gives the app a strict identifier, and checks
`dist/EtherAudio-<version>.pkg` (scripts, `ea-version`, payload) when a
build made it.
`tests/test-identifiers.sh` (any OS) checks that no file names the prefix
from before the rename outside the cleanup and migration code, its tests
and the CHANGELOG, and that the label, Mach service name, bundle ids, pkg
and signature identifiers agree everywhere they are written.

Tests (bash and python3, run on any OS; `tests/run-all.sh` runs them all):
`tests/test-gatekeeper-note.sh` checks the not-notarized reminder that
`build.sh` prints; `tests/test-uninstall-prefs.sh` checks how
`uninstall.sh --purge` deletes the app preferences; `tests/test-versions.sh`
checks the version reading, the app `Info.plist` and launchd plist, and the
`distribution.xml` substitution; `tests/test-app-build.sh` checks how
`build-app.sh` compiles the icon package with `actool` (Assets.car,
AppIcon.icns, `CFBundleIconName` in a real arm64 test build) and stages the
icon set for the `iconutil` fallback, that the old brand kit is gone, that
Launch Services forgets the test build right after it is made and when it
is done, and that it stops cleanly on a system other than macOS.

## Installing on other Macs (pkg not notarized)

The Read Me on the disk image has the short version of this for
volunteers. On the image, the pkg is on a read-only volume, so method 2
below works only after copying the pkg off the image (to the Desktop, for
example); methods 1 and 3 work from the image as it is. For method 1 the
Read Me has the volunteer type `sudo installer -target / -pkg ` and drag
the pkg from the disk image window into Terminal, which fills in the real
path: when a volume with the same name is already mounted, macOS mounts
the image at `/Volumes/EtherAudio <version> 1`, so a fixed path could
install from the wrong copy. The same "Open Anyway" step applies if macOS
blocks `Uninstall EtherAudio`.

Gatekeeper blocks any pkg that is not notarized (unsigned, or signed with a
Developer ID Installer identity but not notarized) when it carries the
quarantine flag. AirDrop, web browsers and mail add that flag. Double-clicking
it then shows "EtherAudio-0.0.2-alpha.6.pkg" Not Opened with only Done and Move to
Trash. Since macOS 15 (Sequoia), Control-click > Open no longer bypasses
this. Use one of these, as an administrator on the target Mac:

1. **Command line (simplest):** in Terminal, in the folder with the pkg:

   ```sh
   sudo installer -pkg EtherAudio-0.0.2-alpha.6.pkg -target /
   ```

   The `installer` tool installs without the Gatekeeper prompt.

2. **Remove the quarantine flag, then double-click:**

   ```sh
   xattr -d com.apple.quarantine EtherAudio-0.0.2-alpha.6.pkg
   ```

   ("No such xattr" means the file was not quarantined; just open it.)

3. **System Settings:** double-click the pkg and click Done in the "Not
   Opened" dialog. Then open System Settings > Privacy & Security, scroll to
   the Security section, click **Open Anyway** next to the message about
   EtherAudio-0.0.2-alpha.6.pkg and authenticate. The button appears only after a
   blocked attempt and only for a limited time; if it is gone, double-click
   the pkg again.

4. **Copy it by USB stick** (Finder copy from the stick): this normally adds
   no quarantine flag, so the pkg opens with a double-click. Check with
   `xattr -l EtherAudio-0.0.2-alpha.6.pkg` if in doubt.

Files installed by the pkg are not quarantined, so the ad-hoc signed app and
engine then run. Whether coreaudiod loads an ad-hoc signed HAL plug-in on
every macOS version has not been verified yet; if the EtherAudio device does
not appear in Audio MIDI Setup after installing, check
`log stream --predicate 'process == "coreaudiod"'` for code signing errors.
A Developer ID signed and notarized build (see the example above) avoids all
of this.

## Developer install (no pkg)

```sh
macos/packaging/build.sh --no-pkg      # build, stage and sign dist/root.noindex
macos/packaging/install-dev.sh         # asks for sudo
# or both at once:
macos/packaging/install-dev.sh --build
```

`install-dev.sh` runs `scripts/preinstall` (so `ea-cleanup` cleans up as
for the pkg), copies the staged files without extended attributes (so no
quarantine flag), and runs `scripts/postinstall` with the staged app's
version to check against. The result is the same as installing the pkg,
including `/Library/Logs/EtherAudio/install.log`.

The engine must run under launchd for the driver to reach it: launchd owns
the Mach service `org.fnlm.etheraudio.engine.shm`, and the engine
checks in with `bootstrap_check_in`. An engine started by hand runs without
driver IPC.

## Upgrading from builds before the identifier rename

0.0.2-alpha.1, 0.0.2-alpha.2, the test builds called 0.0.2-alpha.3 and the
test builds called 0.0.2-alpha.4 that were made before the rename used the
old prefix `church.thebarn.etheraudio` (bundle ids, launchd label and plist name,
Mach service, device UID, receipt, signature identifiers, the app's
preferences domain). Every identifier now starts with `org.fnlm.etheraudio`
(`docs/SPEC.md` sections 2 and 11). Installing the new pkg (or running
`install-dev.sh`) over an old install upgrades it (an alpha.4 test build
made after the rename already has the new identifiers, so installing over it
is an ordinary upgrade: the steps below find nothing old to remove and the
notes after them do not apply):

1. preinstall (`ea-cleanup`, see "What an install cleans up (this and
   earlier versions)") stops both the old
   (`church.thebarn.etheraudio.engine`) and the new daemon, quits every
   running menu bar app (old or new bundle id), deletes the old plist
   (`/Library/LaunchDaemons/church.thebarn.etheraudio.engine.plist`), removes
   the app (and a copy in `/Applications/EtherAudio.localized`), the driver,
   the engine and an old command-line tool, and forgets the old
   `church.thebarn.etheraudio.pkg` receipt.
2. The installer lays down the new files at the same paths (the package
   lets it replace an app with another bundle id). Settings in
   `/Library/Application Support/EtherAudio` (`config.json`,
   `network-state.json`, the backups) are not touched.
3. postinstall makes sure no old plist, job or receipt came back, loads the
   new daemon, restarts coreaudiod, checks the result and opens the app.
4. The app, on its first launch, moves its preferences from the old domain
   (window frame; Open at Login stays on if it was on, off if it was turned
   off in the menu) and copies the routing page's saved data (which devices
   are collapsed). It does this once (`LegacyDataMigrated`).

What the upgrade cannot carry over:
- The audio device's UID changes, so every app that used EtherAudio, the
  Mac's sound output setting and Audio MIDI Setup's speaker setup must have
  EtherAudio chosen again, once.
- macOS keeps login items per bundle id and offers no way for the new app to
  remove the old one. System Settings > General > Login Items may list
  "EtherAudio" twice under Open at Login. If it does, select each EtherAudio
  entry and click the minus button, then turn on **Open at Login** in the
  EtherAudio menu. (Should both entries start the app, the second copy quits
  at once without opening the routing window.) The old daemon's entry under
  Allow in the Background goes away with its plist.
- The driver's last channel counts are kept by Core Audio per bundle id, so
  the device starts at 64 x 64 once and then takes the counts from
  `config.json` when the engine connects (one configuration change).

`uninstall.sh` and the disk image's **Uninstall EtherAudio** remove the old
names too (same list as an install, and with `--purge` the preferences and
web data of both app bundle ids).

### Going back to an older version

A pkg with the old identifiers (0.0.2-alpha.1, alpha.2, a test build called
0.0.2-alpha.3, or a test build called 0.0.2-alpha.4 made before the rename), or
`install-dev.sh` from an old checkout, does not know the new names. (An alpha.4
test pkg made after the rename has the new names and goes back like any other
version; `pkgutil --expand` on it shows `org.fnlm.etheraudio.pkg` in its
`Distribution`.) Its preinstall boots out only `church.thebarn.etheraudio.engine`
and its postinstall bootstraps that label, so `org.fnlm.etheraudio.engine`
keeps running next to it. Both daemons are `RunAtLoad` and `KeepAlive`,
read the same `config.json` and try to bind `127.0.0.1:47800` and the AES67
ports, and both plists load again at every boot. The old `uninstall.sh`
that the older pkg installs does not remove the new label either. The old
scripts cannot be changed, so going back takes two steps:

1. Run this version's uninstaller and keep the settings: **Uninstall
   EtherAudio** on this version's disk image (answer no to "Delete the
   settings and logs as well?"), or
   `sudo "/Library/Application Support/EtherAudio/uninstall.sh"` while this
   version is installed. It removes both the old and the new names.
2. Install the older pkg.

Check afterwards that one engine runs: `pgrep -l etheraudiod` lists one
process, and `ls /Library/LaunchDaemons | grep -i etheraudio` lists one
plist. If two are listed, run the uninstaller of this version (from its disk
image) and install again.

## Uninstall

From the disk image: double-click **Uninstall EtherAudio** (see "Download
disk image" above). Or in Terminal:

```sh
sudo "/Library/Application Support/EtherAudio/uninstall.sh"            # keeps config and logs
sudo "/Library/Application Support/EtherAudio/uninstall.sh" --purge    # also config, logs, app preferences
```

The script removes what an install cleans up (`ea-cleanup`, the same list;
see "What an install cleans up (this and earlier versions)"): it stops
every EtherAudio launchd job, quits every running menu bar app, stops any
`etheraudiod` still running,
deletes the installed files and the copies of the app, deletes
`/usr/local/bin/etheraudio` only when it is EtherAudio's (its code
signature identifier is `org.fnlm.etheraudio.cli` or the one from before
the rename, or it has no readable signature and an EtherAudio receipt lists
it; a copy built by hand, which the linker signs with another identifier,
or another program of that name is kept even when the receipt lists the
path, and the folder always stays), runs `pkgutil --forget` for every
`org.fnlm.etheraudio.*` receipt (and every
`church.thebarn.etheraudio.*` receipt of an older build) and restarts
coreaudiod. Each step is
logged in `/Library/Logs/EtherAudio/install.log` when that folder is kept.
Without `--purge`, when it keeps the configuration or the logs it also
keeps its own installed copies (`uninstall.sh` and `ea-cleanup`), so the
command above with `--purge` can delete them later; with nothing to keep it
removes them and the folder. From the repository, `sudo
macos/packaging/uninstall.sh` finds `scripts/ea-cleanup` itself. When only kept files are left (EtherAudio itself is gone), it
does not restart coreaudiod. `--no-notes` leaves out the closing notes
about Login Items (the disk image's uninstaller prints its own).
`--purge` also deletes
`/Library/Application Support/EtherAudio` (configuration), `/Library/Logs/EtherAudio`
and the app's preferences (`defaults` domain `org.fnlm.etheraudio.app`:
routing window frame, the Open at Login first-launch flag, the path of
the copy that registered the login item and the migration flag; also the
old domain from before the rename) and its routing window data
(`~/Library/WebKit`, `~/Library/Caches` and `~/Library/HTTPStorages` folders
named after either bundle id) of the user
logged in at the console. Other accounts keep their app preferences; remove
them with `defaults delete org.fnlm.etheraudio.app` as that user.

The app's "Open at Login" entry is a per-user login item that root cannot
remove; with the app gone it does nothing, and it can be removed under
System Settings > General > Login Items. The app registers that item only
on its first launch for a user, only from `/Applications/EtherAudio.app`
(a copy in a build folder never registers, and its menu item is greyed
out), and remembers that it did in its preferences. After an uninstall without `--purge` (or for another account),
a reinstall therefore does not create the login item again: turn on
**Open at Login** in the EtherAudio menu.

Upgrading from the first 0.0.1 alpha build: its app README said to add
EtherAudio under System Settings > General > Login Items by hand. The app
now adds its own entry, so remove the hand-added one there; otherwise
EtherAudio may be listed twice and keep opening at login after **Open at
Login** is turned off in the menu (the menu only controls its own entry).

## Troubleshooting

What the last install or uninstall did, step by step, with the time:
`cat /Library/Logs/EtherAudio/install.log`. Its "check:" lines say whether
one engine runs from the installed path and whether the app, the launchd
jobs and the receipts are as they should be.

macOS lists the engine, `etheraudiod`, under System Settings > General >
Login Items (Login Items & Extensions on some versions), in the Allow in the
Background (Background App Activity) list. If it is switched off, launchd
does not run the engine, the EtherAudio device is silent, and the menu bar
app says "Engine not running (check Login Items > Allow in the Background)".
Keep it on. After switching it back on, start the engine with
`sudo launchctl kickstart -k system/org.fnlm.etheraudio.engine` if it
does not start by itself within about 10 seconds.

```sh
sudo launchctl print system/org.fnlm.etheraudio.engine | head -n 40
tail -f /Library/Logs/EtherAudio/etheraudiod.log
curl -s http://127.0.0.1:47800/api/v1/status
system_profiler SPAudioDataType | grep -A3 EtherAudio
log stream --predicate 'process == "coreaudiod"' --level debug | grep -i etheraudio
```

coreaudiod is restarted with `killall coreaudiod`, because
`launchctl kickstart` on it is blocked since macOS 14.4. Audio in all apps
stops for a moment when it restarts.
