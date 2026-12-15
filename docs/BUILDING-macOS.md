<!--
  This Source Code Form is subject to the terms of the Mozilla Public
  License, v. 2.0. If a copy of the MPL was not distributed with this
  file, You can obtain one at https://mozilla.org/MPL/2.0/.
-->

# Building EtherAudio on macOS

This guide covers the **driver** (`EtherAudio.driver`, an AudioServerPlugIn in
`macos/driver/`): how to build it, install it for testing, read its logs, and
fix common problems. The engine, the app and the installer are built by
`macos/packaging/build.sh` (see `macos/packaging/README.md`). That script
calls the same CMake commands shown here.

Versions in this guide: EtherAudio 0.0.2 (development builds say
`0.0.2-alpha.5`), macOS 15 (Sequoia) or later, Apple silicon or Intel.

What changed for builders in 0.0.2:

- **One version string.** The version comes from `Cargo.toml`
  (`[workspace.package] version`). CMake reads it for the driver, `build.sh`
  reads it for the pkg name (`EtherAudio-0.0.2-alpha.5.pkg`) and checks that
  the app's `Info.plist` carries the same value
  (`macos/packaging/tests/test-versions.sh` checks it on any machine).
- **Icons** come from the icon package, `EtherAudio-Icon-Package/` (as
  delivered, never resized or edited). With Xcode 26 or later, Apple's
  `actool` compiles its Icon Composer file `EtherAudio.icon` into the app's
  `Assets.car` and `AppIcon.icns` and the driver's `DeviceIcon.icns` (shown
  by Audio MIDI Setup), with the rounded macOS shape. With only the command
  line tools, both builds fall back to `iconutil -c icns` on
  `AppIcon.appiconset`, which gives a square icon. See "Icons" below.
- **Warnings.** libASPL's own warnings are silenced (CMake policy CMP0175
  for the fetched project and `-Wno-reorder-init-list` on the libASPL target
  only). Our sources must stay warning-free; `EA_WARNINGS_AS_ERRORS=ON`
  checks that.
- **Channel counts and latency need no reinstall and no rebuild.** The
  device size (1 to 256 outputs and inputs, set separately) and the receive
  buffer are settings. Changing the size restarts the engine by itself (a
  few seconds), and the driver resizes the Core Audio device through a HAL
  configuration change; `killall coreaudiod` is not needed. Changing the
  receive buffer causes a short dropout only. See "Changing the device size
  or latency" in section 3.

## 1. Prerequisites

1. **Xcode Command Line Tools** provide clang, the macOS SDK, `codesign`,
   `lipo`, `pkgbuild` and `git`:

   ```sh
   xcode-select --install
   xcode-select -p          # e.g. /Library/Developer/CommandLineTools
   ```

   A full Xcode also works, and **Xcode 26 or later is needed for the
   layered app and device icon**: only Xcode has `actool`, which compiles
   the Icon Composer file. With the command line tools alone everything
   builds, but the icons fall back to a square without the rounded macOS
   shape (the build prints a note). Build releases with Xcode. If you have
   several, choose one with `sudo xcode-select -s /Applications/Xcode.app`
   (`xcrun --find actool` must then print a path).

2. **CMake 3.20 or later**:

   ```sh
   brew install cmake       # or the .dmg from cmake.org
   cmake --version
   ```

3. **Network access** on the first configure. CMake fetches libASPL v3.1.2
   (MIT) from `https://github.com/gavv/libASPL.git` with `FetchContent`.

4. For the engine and the whole package you also need Rust (`rustup`) with
   both Apple targets:
   `rustup target add aarch64-apple-darwin x86_64-apple-darwin`.

5. **Test tools** (only for the tests, not for building):

   - `shellcheck`, used by `macos/packaging/tests/run-all.sh`:

     ```sh
     brew install shellcheck
     ```

   - **Pillow** for the icon checks (`macos/app/Tests/test_icons.py`, run by
     `macos/app/run-tests.sh`). Homebrew's Python refuses `pip install`
     outside a virtual environment (PEP 668), and `brew install pillow`
     installs it for a different Python version than `python3`, so put it
     in a venv once:

     ```sh
     python3 -m venv ~/.venvs/etheraudio-tools && ~/.venvs/etheraudio-tools/bin/pip install Pillow
     ```

     Then run the tests with that venv first on the `PATH`:

     ```sh
     PATH="$HOME/.venvs/etheraudio-tools/bin:$PATH" macos/app/run-tests.sh
     PATH="$HOME/.venvs/etheraudio-tools/bin:$PATH" macos/packaging/tests/run-all.sh
     ```

     Without Pillow the icon checks print
     `skipped: Pillow not found, see docs/BUILDING-macOS.md` and the other
     tests still run.

## 2. Build the driver

From the repository root:

```sh
cmake -S macos/driver -B macos/driver/build -DCMAKE_BUILD_TYPE=Release
cmake --build macos/driver/build -j
```

The result is `macos/driver/build/EtherAudio.driver`. By default it is a
universal binary (arm64 + x86_64), with deployment target 15.0 and `-O2`.
Check it with:

```sh
lipo -info macos/driver/build/EtherAudio.driver/Contents/MacOS/EtherAudio
#   Architectures in the fat file: ... are: x86_64 arm64
plutil -p macos/driver/build/EtherAudio.driver/Contents/Info.plist
nm -gU macos/driver/build/EtherAudio.driver/Contents/MacOS/EtherAudio
#   ... T _EtherAudio_Create        (the only exported symbol)
```

Run the unit tests (driver core math, rings, seqlock, clock state machine, C
header layout):

```sh
ctest --test-dir macos/driver/build --output-on-failure
```

Run the Rust side of the Mach IPC, including a real request/reply and a shared
mapping round trip:

```sh
cargo test -p ea-core mach_ipc
```

### CMake options

| Option | Default | Meaning |
| --- | --- | --- |
| `CMAKE_OSX_ARCHITECTURES` | `arm64;x86_64` | Use `arm64` alone for a faster local build. |
| `CMAKE_OSX_DEPLOYMENT_TARGET` | `15.0` | Minimum macOS version. |
| `EA_WARNINGS_AS_ERRORS` | `OFF` | `ON` adds `-Werror` to EtherAudio's own targets (not to libASPL). The 0.0.2 Mac check builds once with it on: `cmake -S macos/driver -B macos/driver/build-werror -DEA_WARNINGS_AS_ERRORS=ON && cmake --build macos/driver/build-werror -j`. `build.sh` passes the environment variable of the same name through (and builds the app with `-warnings-as-errors`). |
| `EA_CODESIGN_ID` | empty | Sign the bundle after building: `-` for ad-hoc, or a `Developer ID Application: …` identity (adds the hardened runtime and a secure timestamp). |
| `EA_DRIVER_TRACE` | `OFF` | Build with libASPL tracing, which logs every HAL call. Very verbose. Debugging only. |
| `EA_DRIVER_BUILD_TESTS` | `ON` | Build the unit tests. |
| `EA_LIBASPL_TAG` | `v3.1.2` | The libASPL tag to fetch. Do not change it casually: the driver is checked against this exact API. |
| `EA_ACTOOL` | `xcrun --find actool` | The `actool` for the device icon. Empty (`-DEA_ACTOOL=`) makes the `iconutil` fallback icon. |

A clean build prints no warnings from libASPL. If you see warnings that
mention files under `_deps/libaspl-src`, your CMake predates policy
CMP0175 handling or the build directory is from an older checkout: delete
the build directory and configure again.

Use the default generator (Unix Makefiles) or Ninja (`-G Ninja`). The
**Xcode generator is not supported**, because libASPL's build copies
`compile_commands.json`, which Xcode projects do not produce.

### Icons

The icons come from `EtherAudio-Icon-Package/` (see its `brand-guide.md`).
Its square master is full-bleed (no rounded tile, no margins), as Apple's
Icon Composer expects: the rounded shape is made by macOS or by `actool`,
never by hand.

| Icon | Made by | Where it ends up |
| --- | --- | --- |
| `Assets.car`, `AppIcon.icns` | `macos/app/build-app.sh`: `xcrun actool` on a copy of `EtherAudio.icon` named `AppIcon.icon` (`--app-icon AppIcon --standalone-icon-behavior all --platform macosx --minimum-deployment-target 15.0 --output-partial-info-plist`), in `build.noindex/obj/icon` | `EtherAudio.app/Contents/Resources/`, with `CFBundleIconName` and `CFBundleIconFile` = `AppIcon` from the partial Info.plist: Finder, Dock, About panel. `AppIcon.icns` has all 10 sizes with the rounded tile, margins and shadow |
| `DeviceIcon.icns` | the driver's CMake build (`cmake/make-device-icon.cmake` runs the same `actool` command in `build/DeviceIcon.work` and keeps the `.icns`) | `EtherAudio.driver/Contents/Resources/`, shown by Audio MIDI Setup for the EtherAudio device |
| `StatusIconTemplate.png`, `@2x` | committed in `macos/app/Resources/` (made by `make-icons.py` with Pillow; run it only when the design changes) | the menu bar icon (a template image: macOS tints it for light and dark menu bars) |

Without `actool` (command line tools only, or an Xcode older than 26, which
cannot read `.icon` files) both builds print a note and make the `.icns`
with `iconutil -c icns` from `AppIcon.appiconset` instead (its 10 PNGs are
already named the way `iconutil` expects; `Contents.json` is left out). The
app then has no `Assets.car` and no `CFBundleIconName`, and the icon is a
square with sharp corners. `ACTOOL=none macos/app/build-app.sh` and
`-DEA_ACTOOL=` make that fallback on purpose.

Without the icon package both builds still succeed, with a warning, and the
bundles have no icon. Check the result with
`ls macos/driver/build/EtherAudio.driver/Contents/Resources/` and
`ls dist/build.noindex/EtherAudio.app/Contents/Resources/`.

### Build the app alone

```sh
macos/app/build-app.sh                 # universal, ad-hoc signed, into macos/app/build.noindex
macos/app/build-app.sh --arch arm64 --warnings-as-errors
SWIFTC="$(xcrun --find swiftc)" macos/app/run-tests.sh   # the app's unit tests (also run on Linux)
```

The app runs one copy at a time: while `/Applications/EtherAudio.app` runs,
opening `macos/app/build.noindex/EtherAudio.app` only brings up the running
copy's routing window. Quit EtherAudio from its menu first to try a build.
A copy outside `/Applications` never registers itself as a login item; its
**Open at Login** item is greyed out.

### Tests that need no Mac

These run on any machine with bash and python3 (the developers run them on
Linux before every hand-over):

```sh
macos/packaging/tests/run-all.sh       # bash -n, shellcheck (if installed), version, icon and script tests
                                       # (on a Mac also an arm64 test build of the app, with and without actool)
macos/app/run-tests.sh                 # Swift unit tests, needs swiftc; icon checks need Pillow
```

On a Mac, prefix both with `PATH="$HOME/.venvs/etheraudio-tools/bin:$PATH"`
so the icon checks find Pillow (Prerequisites, item 5).

`macos/app/Tests/capture-fixtures.sh` refreshes the JSON the Swift tests
decode from a real engine (`cargo build -p ea-engine` first).
`macos/app/Tests/capture-clock-fixture.sh` refreshes the clock warning
capture: an engine following `tools/ptp-leader-sim`, both on loopback with
test ports, so it is safe next to an installed EtherAudio (`cargo build -p
ea-engine -p ptp-leader-sim` first).
`macos/app/Tests/capture-network-fixture.sh` refreshes the network
warning capture: a loopback engine (API port 47913, no PTP) receiving a
stream added by SDP that stops after 2 s (`cargo build -p ea-engine`
first).

## 3. Install for testing

The driver gets audio only when the engine `etheraudiod` runs under launchd,
because it receives the shared memory through the launchd Mach service
`org.fnlm.etheraudio.engine.shm`. The simplest complete developer
install is:

```sh
macos/packaging/build.sh --no-pkg     # builds engine, driver and app into dist/root.noindex
macos/packaging/install-dev.sh        # sudo: installs files, loads the daemon, restarts coreaudiod
```

To install **only the driver** you built above (for example, while iterating
on driver code with the engine already installed):

```sh
sudo rm -rf /Library/Audio/Plug-Ins/HAL/EtherAudio.driver
sudo cp -R macos/driver/build/EtherAudio.driver /Library/Audio/Plug-Ins/HAL/
sudo chown -R root:wheel /Library/Audio/Plug-Ins/HAL/EtherAudio.driver
sudo codesign --force --sign - /Library/Audio/Plug-Ins/HAL/EtherAudio.driver   # ad-hoc; skip if already signed
sudo killall coreaudiod
```

`coreaudiod` restarts by itself within a second or two and loads the
plug-in. Do not use `launchctl kickstart` for this: since macOS 14.4 that
command is blocked for coreaudiod.

Check the result:

- **Audio MIDI Setup** (`open -a "Audio MIDI Setup"`) lists **EtherAudio**
  with the EtherAudio icon, at 48,000 Hz, with the configured number of
  inputs and outputs (64 and 64 unless you changed them).
- `system_profiler SPAudioDataType | grep -A6 EtherAudio`
- With the engine running, `etheraudio device` shows the configured, running
  and Core Audio counts and latencies, and `etheraudio status` shows
  `Driver:  connected yes, in use …, in sync yes`. "In use" is yes while an
  app plays to or records from the device.
- The meters in the web UI (http://127.0.0.1:47800/) move while an app plays
  into EtherAudio. `etheraudio shm tone` and `shm meter` do not work against
  the installed engine on macOS: it shares memory with the driver over Mach
  IPC, and those tools use POSIX shared memory (Linux, or debug builds run
  with `--shm-name`).

### Changing the device size or latency

No reinstall, no rebuild:

```sh
etheraudio device channels 128 32       # asks, then the engine restarts (a few seconds)
etheraudio device                       # Core Audio: 128 outputs, 32 inputs ... in sync
etheraudio latency set 10               # receive buffer 10 ms: a short dropout only
etheraudio latency                      # what apps see
```

The menu bar app (Device Channels, Receive Buffer) and the web UI
(Settings) do the same. The driver remembers the last size and latencies in
the HAL plug-in storage, so the device comes up with the right size after a
reboot, before the engine runs. If the device does not pick up a change
within 15 seconds, the menu shows "Audio device has not picked up the
change" and offers "Restart Core Audio…" (an administrator prompt, then
`killall coreaudiod`).

To uninstall everything, run `macos/packaging/uninstall.sh`. To remove only
the driver: `sudo rm -rf /Library/Audio/Plug-Ins/HAL/EtherAudio.driver && sudo killall coreaudiod`.

## 4. Logs

The driver logs to the unified log, subsystem
`org.fnlm.etheraudio.driver`. It logs only from non-real-time threads:
start and stop of IO, engine connect and reconnect, and errors.

```sh
# live
log stream --level info --predicate 'subsystem == "org.fnlm.etheraudio.driver"'
# last 30 minutes
log show --last 30m --info --predicate 'subsystem == "org.fnlm.etheraudio.driver"'
```

In **Console.app**, start streaming (or open the log archive) and search
`subsystem:org.fnlm.etheraudio.driver`. On current macOS versions,
third-party HAL plug-ins run in a separate helper process. On macOS 27 its
log lines show the sender `com.apple.audio.Core-Audio-Driver-Service.helper`
with the tag `(EtherAudio)`; Activity Monitor may list it as
`Core Audio Driver (EtherAudio.driver)`. Searching for it, or for
`coreaudiod`, also shows the HAL's own messages about loading the plug-in:

```sh
log stream --predicate 'process == "coreaudiod" OR process CONTAINS "Core Audio Driver" OR sender CONTAINS "Core-Audio-Driver-Service"'
```

Typical driver messages:

| Message | Meaning |
| --- | --- |
| `driver: EtherAudio 0.0.2-alpha.5 initialised: 64 outputs x 64 inputs, input latency 240, output latency 240 frames, icon file://…` | The HAL loaded and initialised the plug-in with the stored size and latencies. `icon` is empty when the bundle has no `DeviceIcon.icns`. |
| `engine link: connected to engine region, instance …, 64 outputs x 64 inputs, … bytes` | Shared memory is mapped. Audio can flow. |
| `device: requesting 128 outputs x 32 inputs, … (now 64 x 64)` | The engine's settings differ from the device; the driver asked Core Audio for a configuration change. |
| `device: now 128 outputs x 32 inputs, input latency …` | Core Audio applied the change. Apps see a new stream format. |
| `device: configuration change incomplete (…); will retry` | Core Audio did not apply the whole change; the driver tries again. If it repeats, use "Restart Core Audio…" in the menu. |
| `engine link: cannot connect to engine: service not found …` | The engine is not loaded by launchd (see Troubleshooting). Retries every second. |
| `engine link: switched to new engine region` | The engine restarted. The driver remapped the region. |
| `device: IO started (engine clock, origin …)` / `(free-run, engine absent …)` | An app started IO on the device. |

Engine logs are in `/Library/Logs/EtherAudio/etheraudiod.log`.

## 5. Troubleshooting

**The device does not appear**

1. The bundle must be exactly `/Library/Audio/Plug-Ins/HAL/EtherAudio.driver`,
   owned by `root:wheel`, and not world-writable.
2. Check the signature: `codesign -vvv /Library/Audio/Plug-Ins/HAL/EtherAudio.driver`.
   On Apple silicon unsigned code does not load at all; sign it at least
   ad-hoc (`codesign --force --sign - …`).
3. Remove quarantine flags from downloaded builds:
   `sudo xattr -dr com.apple.quarantine /Library/Audio/Plug-Ins/HAL/EtherAudio.driver`.
4. Check the architecture: `lipo -info …/Contents/MacOS/EtherAudio` must
   include your Mac's architecture.
5. Restart coreaudiod (`sudo killall coreaudiod`) and watch
   `log stream --predicate 'process == "coreaudiod"'` for load errors, for
   example a missing factory function or a code signature error.
6. Check that `Contents/Info.plist` contains `CFPlugInFactories` →
   `0F05E42C-4E7C-4DCD-97DA-3C1459AB0BEA = EtherAudio_Create`, and
   `CFPlugInTypes` → `443ABAB8-E7B3-491A-B985-BEB9187030DB`.

**The device appears, but there is silence or nothing reaches the network**

1. Is the engine running under launchd?
   `sudo launchctl print system/org.fnlm.etheraudio.engine | head -20`.
   An engine started by hand from a terminal cannot check in the Mach
   service, so the driver never connects. It free-runs: input is silent and
   output is discarded. Use `install-dev.sh`.
   If the menu bar app says "Engine not running (check Login Items > Allow
   in the Background)": `etheraudiod` is switched off under System Settings
   > General > Login Items (Login Items & Extensions on some versions), in
   the Allow in the Background (Background App Activity) list, and launchd
   does not run it. Switch it on; if the engine does not start within about
   10 seconds, `sudo launchctl kickstart -k system/org.fnlm.etheraudio.engine`.
2. Look for `engine link:` messages in the driver log (see above).
   - `service not found`: the daemon plist is not loaded, or its
     `MachServices` key does not contain `org.fnlm.etheraudio.engine.shm`.
   - `no reply from engine`: the engine is hung or still starting. Check its
     log.
   - `engine not ready`: the engine answered before it finished setting up
     its shared memory. The driver retries every second; if it persists,
     check the engine log.
   - `engine protocol version mismatch`: the engine and the driver are from
     different builds. Reinstall both.
   - `malformed reply`: the engine's reply broke the protocol (for example
     an error status with a memory entry attached). Reinstall both from the
     same build.
   - A sandbox denial (`deny(1) mach-lookup org.fnlm.etheraudio.engine.shm`)
     means the driver's Info.plist lacks `AudioServerPlugIn_MachServices`.
     Rebuild from this tree.
3. Is a TX stream configured and enabled? Check `etheraudio status` or the
   web UI at http://127.0.0.1:47800/.

**Glitches or drift**

- `etheraudio status` lists `underruns` and `start silence` per send stream.
  Start silence grows each time an app starts playback (the first packet is
  partly silent) and is normal. Underruns are gaps while playing.
- The device runs at 48 kHz only. Apps that open it at another rate are
  resampled by Core Audio.
- The zero time stamps follow the engine's PTP-disciplined clock. After a
  clock step (PTP re-lock), the driver picks a new time line, and Core Audio
  may glitch once. This is expected.

**Build problems**

- `FetchContent` fails: the first configure needs network access to
  github.com, and git must work (`git --version`).
- `No CMAKE_CXX_COMPILER could be found` or a missing SDK: install or reset
  the Command Line Tools (`sudo xcode-select --reset`, then
  `xcode-select --install`).
- Errors mentioning `compile_commands.json`: you used the Xcode generator.
  Configure again with the default generator or `-G Ninja` in a new build
  directory.
- Errors after you change the libASPL tag: delete the build directory. The
  driver is written against v3.1.2.
