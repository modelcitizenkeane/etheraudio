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
| `build.sh` | builds engine, driver and app, stages, signs, makes `dist/EtherAudio-<version>.pkg` (version from `Cargo.toml`, e.g. `0.0.2-alpha.2`) and the download `dist/EtherAudio-<version>.dmg` |
| `make-dmg.sh` | puts the pkg, Read Me, uninstaller and license on the disk image (run by `build.sh`) |
| `dmg/Read Me.txt` | template for the Read Me on the disk image (install, Gatekeeper, uninstall) |
| `dmg/Uninstall EtherAudio.command` | the double-click uninstaller on the disk image |
| `install-dev.sh` | installs the staged build without a pkg (developer machines) |
| `uninstall.sh` | removes EtherAudio (also installed to `/Library/Application Support/EtherAudio/uninstall.sh`) |
| `church.thebarn.etheraudio.engine.plist` | launchd daemon for `etheraudiod` |
| `distribution.xml` | productbuild distribution (title, welcome, MPL license and conclusion pages, brand icon background, macOS 15+, arm64/x86_64) |
| `resources/welcome.html`, `resources/conclusion.html` | the installer's first and last pages |
| `scripts/preinstall` | stops the old daemon and app, removes the old driver bundle |
| `scripts/postinstall` | fixes permissions, creates the log dir, loads the daemon, restarts coreaudiod, launches the app |
| `tests/` | `run-all.sh` runs `bash -n`, shellcheck (when installed) and every `test-*.sh`; runs on Linux and macOS |

## Installed layout

```
/Library/Audio/Plug-Ins/HAL/EtherAudio.driver
/Applications/EtherAudio.app
/Library/Application Support/EtherAudio/etheraudiod
/Library/Application Support/EtherAudio/uninstall.sh
/Library/Application Support/EtherAudio/config.json     (created by the engine)
/Library/Application Support/EtherAudio/config.json.v1-backup  (0.0.1 config, when the engine migrated it)
/Library/LaunchDaemons/church.thebarn.etheraudio.engine.plist
/Library/Logs/EtherAudio/etheraudiod.log                (launchd stdout/stderr)
```

## Release package

```sh
macos/packaging/build.sh
```

Steps: `cargo build --release` for both Apple targets + `lipo`; CMake
configure/build of `macos/driver` into `macos/driver/build` (universal,
deployment target 15.0); `macos/app/build-app.sh`; staging into `dist/root.noindex`;
`codesign`; `pkgbuild` (scripts, every bundle non-relocatable) and
`productbuild`; then the disk image (see "Download disk image" below).
Output: `dist/EtherAudio-0.0.2-alpha.2.pkg` and
`dist/EtherAudio-0.0.2-alpha.2.dmg` on the 0.0.2 branch. The version is read from `Cargo.toml` (`[workspace.package]
version`); `build.sh` stops if the app's or the driver's
`CFBundleShortVersionString` differs. Installer receipts use the numeric
part (`0.0.2`). The driver build makes `DeviceIcon.icns` and the app build
makes `AppIcon.icns`, both from `EtherAudio-Brand-Kit/AppIcon.appiconset`
with `iconutil` (see docs/BUILDING-macOS.md, "Icons").

The installer shows a welcome page (what gets installed, that Core Audio
restarts and sound stops for a moment), the MPL license, and a conclusion
page (where the menu bar icon is, the Allow in the Background switch, how
to uninstall). Its background is the brand kit's 128-point app icon
(`icon_128x128.png` with `icon_128x128@2x.png` for Retina, combined
unchanged into one TIFF with `tiffutil` at build time) at the bottom left,
under the list of steps, in light and dark mode.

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

Partial rebuilds: `--skip-engine`, `--skip-driver`, `--skip-app` reuse the
previous outputs.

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
| `Uninstall EtherAudio.command` | double-click: Terminal opens, it lists what it removes, asks to confirm and whether to delete the settings and logs, then runs the installed `uninstall.sh` with sudo (or the copy on the image, `.bundled/uninstall.sh`, if the installed one is missing). When EtherAudio is gone but settings or logs kept by an earlier uninstall are left, it lists them and asks only whether to delete them (`uninstall.sh --purge`, no Core Audio restart). It prints its own closing notes, in plain words, and passes `--no-notes` to an uninstaller that knows it |
| `LICENSE.txt` | the MPL 2.0 license |

The volume icon is the app's `AppIcon.icns` (made from the brand kit by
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
hdiutil verify dist/EtherAudio-0.0.2-alpha.2.dmg
mkdir -p /tmp/ea-dmg && hdiutil attach -readonly -nobrowse -mountpoint /tmp/ea-dmg dist/EtherAudio-0.0.2-alpha.2.dmg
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

Tests (bash and python3, run on any OS; `tests/run-all.sh` runs them all):
`tests/test-gatekeeper-note.sh` checks the not-notarized reminder that
`build.sh` prints; `tests/test-uninstall-prefs.sh` checks how
`uninstall.sh --purge` deletes the app preferences; `tests/test-versions.sh`
checks the version reading, the app `Info.plist` and launchd plist, and the
`distribution.xml` substitution; `tests/test-app-build.sh` checks how
`build-app.sh` stages the brand kit icons for `iconutil` and that it stops
cleanly on a system other than macOS.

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
it then shows "EtherAudio-0.0.2-alpha.2.pkg" Not Opened with only Done and Move to
Trash. Since macOS 15 (Sequoia), Control-click > Open no longer bypasses
this. Use one of these, as an administrator on the target Mac:

1. **Command line (simplest):** in Terminal, in the folder with the pkg:

   ```sh
   sudo installer -pkg EtherAudio-0.0.2-alpha.2.pkg -target /
   ```

   The `installer` tool installs without the Gatekeeper prompt.

2. **Remove the quarantine flag, then double-click:**

   ```sh
   xattr -d com.apple.quarantine EtherAudio-0.0.2-alpha.2.pkg
   ```

   ("No such xattr" means the file was not quarantined; just open it.)

3. **System Settings:** double-click the pkg and click Done in the "Not
   Opened" dialog. Then open System Settings > Privacy & Security, scroll to
   the Security section, click **Open Anyway** next to the message about
   EtherAudio-0.0.2-alpha.2.pkg and authenticate. The button appears only after a
   blocked attempt and only for a limited time; if it is gone, double-click
   the pkg again.

4. **Copy it by USB stick** (Finder copy from the stick): this normally adds
   no quarantine flag, so the pkg opens with a double-click. Check with
   `xattr -l EtherAudio-0.0.2-alpha.2.pkg` if in doubt.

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

`install-dev.sh` runs `scripts/preinstall`, copies the staged files without
extended attributes (so no quarantine flag), and runs `scripts/postinstall`.
The result is the same as installing the pkg.

The engine must run under launchd for the driver to reach it: launchd owns
the Mach service `church.thebarn.etheraudio.engine.shm`, and the engine
checks in with `bootstrap_check_in`. An engine started by hand runs without
driver IPC.

## Uninstall

From the disk image: double-click **Uninstall EtherAudio** (see "Download
disk image" above). Or in Terminal:

```sh
sudo "/Library/Application Support/EtherAudio/uninstall.sh"            # keeps config and logs
sudo "/Library/Application Support/EtherAudio/uninstall.sh" --purge    # also config, logs, app preferences
```

The script unloads the daemon, quits the app, deletes the installed files,
runs `pkgutil --forget` for every `church.thebarn.etheraudio.*` receipt and
restarts coreaudiod. Without `--purge`, when it keeps the configuration or
the logs it also keeps its own installed copy, so the command above with
`--purge` can delete them later; with nothing to keep it removes itself and
the folder. When only kept files are left (EtherAudio itself is gone), it
does not restart coreaudiod. `--no-notes` leaves out the closing notes
about Login Items (the disk image's uninstaller prints its own).
`--purge` also deletes
`/Library/Application Support/EtherAudio` (configuration), `/Library/Logs/EtherAudio`
and the app's preferences (`defaults` domain `church.thebarn.etheraudio.app`:
routing window frame, the Open at Login first-launch flag and the path of
the copy that registered the login item) of the user
logged in at the console. Other accounts keep their app preferences; remove
them with `defaults delete church.thebarn.etheraudio.app` as that user.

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

macOS lists the engine, `etheraudiod`, under System Settings > General >
Login Items (Login Items & Extensions on some versions), in the Allow in the
Background (Background App Activity) list. If it is switched off, launchd
does not run the engine, the EtherAudio device is silent, and the menu bar
app says "Engine not running (check Login Items > Allow in the Background)".
Keep it on. After switching it back on, start the engine with
`sudo launchctl kickstart -k system/church.thebarn.etheraudio.engine` if it
does not start by itself within about 10 seconds.

```sh
sudo launchctl print system/church.thebarn.etheraudio.engine | head -n 40
tail -f /Library/Logs/EtherAudio/etheraudiod.log
curl -s http://127.0.0.1:47800/api/v1/status
system_profiler SPAudioDataType | grep -A3 EtherAudio
log stream --predicate 'process == "coreaudiod"' --level debug | grep -i etheraudio
```

coreaudiod is restarted with `killall coreaudiod`, because
`launchctl kickstart` on it is blocked since macOS 14.4. Audio in all apps
stops for a moment when it restarts.
