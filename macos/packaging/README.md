<!--
  This Source Code Form is subject to the terms of the Mozilla Public
  License, v. 2.0. If a copy of the MPL was not distributed with this
  file, You can obtain one at https://mozilla.org/MPL/2.0/.
-->

# EtherAudio macOS packaging

Scripts and metadata that build, install and remove EtherAudio on macOS
(`docs/SPEC.md` section 11). Everything here runs on macOS 13+ with the Xcode
command line tools, Rust (`rustup target add aarch64-apple-darwin
x86_64-apple-darwin`) and CMake.

| File | Purpose |
| --- | --- |
| `build.sh` | builds engine, driver and app, stages, signs, makes `dist/EtherAudio-0.0.1.pkg` |
| `install-dev.sh` | installs the staged build without a pkg (developer machines) |
| `uninstall.sh` | removes EtherAudio (also installed to `/Library/Application Support/EtherAudio/uninstall.sh`) |
| `church.thebarn.etheraudio.engine.plist` | launchd daemon for `etheraudiod` |
| `distribution.xml` | productbuild distribution (title, MPL license, macOS 13+, arm64/x86_64) |
| `scripts/preinstall` | stops the old daemon and app, removes the old driver bundle |
| `scripts/postinstall` | fixes permissions, creates the log dir, loads the daemon, restarts coreaudiod, launches the app |

## Installed layout

```
/Library/Audio/Plug-Ins/HAL/EtherAudio.driver
/Applications/EtherAudio.app
/Library/Application Support/EtherAudio/etheraudiod
/Library/Application Support/EtherAudio/uninstall.sh
/Library/Application Support/EtherAudio/config.json     (created by the engine)
/Library/LaunchDaemons/church.thebarn.etheraudio.engine.plist
/Library/Logs/EtherAudio/etheraudiod.log                (launchd stdout/stderr)
```

## Release package

```sh
macos/packaging/build.sh
```

Steps: `cargo build --release` for both Apple targets + `lipo`; CMake
configure/build of `macos/driver` into `macos/driver/build` (universal,
deployment target 13.0); `macos/app/build-app.sh`; staging into `dist/root`;
`codesign`; `pkgbuild` (scripts, every bundle non-relocatable) and
`productbuild`. Output: `dist/EtherAudio-0.0.1.pkg`.

Signing and notarization are controlled by environment variables:

| Variable | Meaning |
| --- | --- |
| `SIGN_ID` | codesign identity for the engine, driver and app, e.g. `Developer ID Application: Name (TEAMID)`. Default `-` (ad-hoc). Hardened runtime (`--options runtime`) and `--timestamp` are added only for a real identity. |
| `INSTALLER_SIGN_ID` | optional `Developer ID Installer: …` identity for `productbuild --sign`. |
| `NOTARY_PROFILE` | optional keychain profile created with `xcrun notarytool store-credentials`. Submits with `notarytool submit --wait`, checks the status is `Accepted`, then staples. Needs both identities above. |
| `DIST_DIR` | output directory (default `dist/`). |

Example of a fully signed and notarized build:

```sh
SIGN_ID="Developer ID Application: Example (ABCDE12345)" \
INSTALLER_SIGN_ID="Developer ID Installer: Example (ABCDE12345)" \
NOTARY_PROFILE=etheraudio-notary \
macos/packaging/build.sh
```

Ad-hoc builds install fine on the machine that built them. On other Macs
Gatekeeper blocks an unsigned installer.

Partial rebuilds: `--skip-engine`, `--skip-driver`, `--skip-app` reuse the
previous outputs.

## Developer install (no pkg)

```sh
macos/packaging/build.sh --no-pkg      # build, stage and sign dist/root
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

```sh
sudo "/Library/Application Support/EtherAudio/uninstall.sh"            # keeps config and logs
sudo "/Library/Application Support/EtherAudio/uninstall.sh" --purge    # removes everything
```

The script unloads the daemon, quits the app, deletes the installed files,
runs `pkgutil --forget` for every `church.thebarn.etheraudio.*` receipt and
restarts coreaudiod.

## Troubleshooting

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
