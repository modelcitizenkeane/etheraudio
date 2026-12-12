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

Versions in this guide: EtherAudio 0.0.1, macOS 15 (Sequoia) or later, Apple
silicon or Intel.

## 1. Prerequisites

1. **Xcode Command Line Tools** provide clang, the macOS SDK, `codesign`,
   `lipo`, `pkgbuild` and `git`:

   ```sh
   xcode-select --install
   xcode-select -p          # e.g. /Library/Developer/CommandLineTools
   ```

   A full Xcode also works. If you have several, choose one with
   `sudo xcode-select -s /Applications/Xcode.app`.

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
| `EA_CODESIGN_ID` | empty | Sign the bundle after building: `-` for ad-hoc, or a `Developer ID Application: …` identity (adds the hardened runtime and a secure timestamp). |
| `EA_DRIVER_TRACE` | `OFF` | Build with libASPL tracing, which logs every HAL call. Very verbose. Debugging only. |
| `EA_DRIVER_BUILD_TESTS` | `ON` | Build the unit tests. |
| `EA_LIBASPL_TAG` | `v3.1.2` | The libASPL tag to fetch. Do not change it casually: the driver is checked against this exact API. |

Use the default generator (Unix Makefiles) or Ninja (`-G Ninja`). The
**Xcode generator is not supported**, because libASPL's build copies
`compile_commands.json`, which Xcode projects do not produce.

## 3. Install for testing

The driver gets audio only when the engine `etheraudiod` runs under launchd,
because it receives the shared memory through the launchd Mach service
`church.thebarn.etheraudio.engine.shm`. The simplest complete developer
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
  with 64 inputs and 64 outputs at 48,000 Hz.
- `system_profiler SPAudioDataType | grep -A6 EtherAudio`
- With the engine running, `etheraudio status` reports `driver.connected`.
  While an app plays to or records from the device, it also reports
  `driver.io_running`.
- The meters in the web UI (http://127.0.0.1:47800/) move while an app plays
  into EtherAudio. `etheraudio shm tone` and `shm meter` do not work against
  the installed engine on macOS: it shares memory with the driver over Mach
  IPC, and those tools use POSIX shared memory (Linux, or debug builds run
  with `--shm-name`).

To uninstall everything, run `macos/packaging/uninstall.sh`. To remove only
the driver: `sudo rm -rf /Library/Audio/Plug-Ins/HAL/EtherAudio.driver && sudo killall coreaudiod`.

## 4. Logs

The driver logs to the unified log, subsystem
`church.thebarn.etheraudio.driver`. It logs only from non-real-time threads:
start and stop of IO, engine connect and reconnect, and errors.

```sh
# live
log stream --level info --predicate 'subsystem == "church.thebarn.etheraudio.driver"'
# last 30 minutes
log show --last 30m --info --predicate 'subsystem == "church.thebarn.etheraudio.driver"'
```

In **Console.app**, start streaming (or open the log archive) and search
`subsystem:church.thebarn.etheraudio.driver`. On current macOS versions,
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
| `driver: EtherAudio 0.0.1 initialised` | The HAL loaded and initialised the plug-in. |
| `engine link: connected to engine region, instance …` | Shared memory is mapped. Audio can flow. |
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
   `sudo launchctl print system/church.thebarn.etheraudio.engine | head -20`.
   An engine started by hand from a terminal cannot check in the Mach
   service, so the driver never connects. It free-runs: input is silent and
   output is discarded. Use `install-dev.sh`.
2. Look for `engine link:` messages in the driver log (see above).
   - `service not found`: the daemon plist is not loaded, or its
     `MachServices` key does not contain `church.thebarn.etheraudio.engine.shm`.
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
   - A sandbox denial (`deny(1) mach-lookup church.thebarn.etheraudio.engine.shm`)
     means the driver's Info.plist lacks `AudioServerPlugIn_MachServices`.
     Rebuild from this tree.
3. Is a TX stream configured and enabled? Check `etheraudio status` or the
   web UI at http://127.0.0.1:47800/.

**Glitches or drift**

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
