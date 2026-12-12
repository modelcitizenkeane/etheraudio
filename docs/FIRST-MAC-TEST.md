<!--
  This Source Code Form is subject to the terms of the Mozilla Public
  License, v. 2.0. If a copy of the MPL was not distributed with this
  file, You can obtain one at https://mozilla.org/MPL/2.0/.
-->

# EtherAudio 0.0.1: first Mac test checklist

Work top to bottom. Each stage depends on the one before it. If a step fails,
stop, save what the "If it fails" line asks for, and send it back. Do not
skip ahead: a failure in stage 3 makes every later result meaningless.

Plan about 3 hours for stages 1 to 6b and another hour for stage 7 (Dante).

What has been tested so far, and what has not:

- Tested on Linux: the engine, PTP clock sync, SAP discovery, the web UI,
  the CLI, and the driver's timing math.
- Compiled for macOS but never run: the driver inside Core Audio, the Mach
  shared-memory link, the menu bar app, the installer scripts, code signing.

Stages 2 to 5 are the first time any of that runs. Expect problems there.

## 0. What you need

- [ ] A ministry Mac on macOS 15 or later, with an admin account. Use a
      machine that is not needed for a service in the next few days: the test
      restarts Core Audio, which cuts audio in every app for a moment.
- [ ] About 5 GB of free disk (Xcode tools, Rust, build output).
- [ ] A USB or Thunderbolt Ethernet adapter, cabled to the same switch as
      the Dante gear (needed only for stage 7).
- [ ] Internet access during the build (the build downloads Rust crates and
      libASPL from GitHub).
- [ ] Your GitHub login (the repository is private).

## 1. Install the tools (about 20 minutes)

Open Terminal and run these one at a time.

- [ ] Command Line Tools (includes clang, swiftc, git, codesign):

  ```bash
  xcode-select --install
  ```

- [ ] Homebrew, if the Mac does not have it yet: follow https://brew.sh.
- [ ] CMake and the GitHub CLI:

  ```bash
  brew install cmake gh
  ```

- [ ] Rust, then both Mac targets:

  ```bash
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
  ```

  ```bash
  source "$HOME/.cargo/env"
  ```

  ```bash
  rustup target add aarch64-apple-darwin x86_64-apple-darwin
  ```

- [ ] Check the versions. You need cmake 3.20 or later.

  ```bash
  cmake --version && cargo --version && xcrun swiftc --version
  ```

## 2. Get the code and run the tests (about 15 minutes)

- [ ] Log in to GitHub and clone:

  ```bash
  gh auth login
  ```

  ```bash
  cd ~ && gh repo clone modelcitizenkeane/etheraudio && cd etheraudio
  ```

- [ ] Rust tests. These run the Mach IPC tests for the first time.

  ```bash
  cargo test --workspace
  ```

  Pass: every line ends in `0 failed`. Pay attention to `mach_ipc` tests.
  If it fails: save the full output.

- [ ] Driver unit tests:

  ```bash
  cmake -S macos/driver -B macos/driver/build -DCMAKE_BUILD_TYPE=Release
  ```

  ```bash
  cmake --build macos/driver/build -j && ctest --test-dir macos/driver/build --output-on-failure
  ```

  Pass: `100% tests passed`. This is the first real compile of the Core
  Audio driver code against Apple's SDK. Compiler errors here are likely.
  If it fails: save the full output.

- [ ] App unit tests:

  ```bash
  macos/app/run-tests.sh
  ```

  Pass: `0 failures`.

## 3. Build and install (about 15 minutes)

- [ ] Build everything and install it (asks for your password):

  ```bash
  macos/packaging/install-dev.sh --build
  ```

  This builds the engine, driver and app, signs them ad-hoc, installs them,
  starts the engine under launchd, and restarts Core Audio.
  If it fails: save the full output.

- [ ] The engine runs:

  ```bash
  sudo launchctl print system/church.thebarn.etheraudio.engine | grep -E "state|pid"
  ```

  Pass: `state = running` and a pid.

- [ ] The engine answers:

  ```bash
  curl -s http://127.0.0.1:47800/api/v1/status
  ```

  Pass: JSON that starts with `{"version":"0.0.1"`. If it fails: send
  `/Library/Logs/EtherAudio/etheraudiod.log`.

- [ ] Build the CLI (the installer does not include it yet):

  ```bash
  cargo build --release -p ea-cli && sudo mkdir -p /usr/local/bin && sudo cp target/release/etheraudio /usr/local/bin/
  ```

  ```bash
  etheraudio status
  ```

## 4. Is the driver loaded? (the biggest unknown)

- [ ] Open Audio MIDI Setup:

  ```bash
  open -a "Audio MIDI Setup"
  ```

  Pass: a device named **EtherAudio** with 64 inputs and 64 outputs at
  48,000 Hz.

- [ ] If it is missing, check in this order:

  ```bash
  codesign -vvv /Library/Audio/Plug-Ins/HAL/EtherAudio.driver
  ```

  ```bash
  log show --last 10m --predicate 'process == "coreaudiod" OR process CONTAINS "Core Audio Driver" OR sender CONTAINS "Core-Audio-Driver-Service"' | grep -i -E "etheraudio|error|sign"
  ```

  An ad-hoc signature has never been tested with Core Audio on Apple
  silicon. If the log shows a code signing error, the fix is to sign with
  the church's Apple Developer account (see stage 8). Send the log output.

- [ ] The driver connected to the engine:

  ```bash
  log show --last 10m --info --predicate 'subsystem == "church.thebarn.etheraudio.driver"'
  ```

  Pass: `engine link: connected to engine region`.

- [ ] `etheraudio status` shows `Driver: connected yes, IO running no`.

## 5. Menu bar app and web UI

- [ ] A waveform icon is in the menu bar (no warning triangle). If not, open
      it once with `open /Applications/EtherAudio.app`.
- [ ] The menu shows the engine as running, the clock as free-run, and
      "Driver: idle".
- [ ] "Open Routing…" opens the routing window. The page loads with no
      error banner.
- [ ] Quit the app, log out and back in. The icon comes back (Open at Login).

## 6. Audio on one Mac, no network gear (about 20 minutes)

This sends audio out of the driver, over the network stack, and back in.

- [ ] In the routing window, add a **transmit** stream: name `Test`,
      channels 1 to 8. Leave the destination empty (automatic). It gets an
      address like `239.69.x.1`.
- [ ] Under network streams, `Test` appears, marked as local. Subscribe to
      it as a **receive** stream on input channels 9 to 16.
- [ ] Set the Mac's output to EtherAudio: System Settings > Sound > Output >
      EtherAudio.
- [ ] Play music (Music app, YouTube, anything).
- [ ] Pass, in the routing window meters:
  - Play channels 1 and 2 move (the driver is sending audio to the engine).
  - Rec channels 9 and 10 move the same way (the engine received its own
    stream and handed it back to the driver).
  - `etheraudio status` shows `IO running yes`, the TX stream with rising
    `packets` and `underruns` near 0, and the RX stream `receiving` with
    `lost` and `late` at or near 0.
- [ ] Record channels 9 and 10 in QuickTime Player (File > New Audio
      Recording, choose EtherAudio as the input) or any DAW. Listen back.
      Pass: clean audio, no clicks or dropouts over 5 minutes.
- [ ] Leave the music playing for 30 minutes. Then check Activity Monitor:
      `etheraudiod` should use a few percent CPU and its memory should not
      grow. Run `etheraudio status` again and note `lost`, `late` and
      `underruns`.
- [ ] Set the Mac's output back to the speakers when done.

## 6b. Daily-use checks on macOS (about 45 minutes)

These matter more than Dante right now. Keep the stage 6 loop running (music
into EtherAudio, `Test` stream received back on inputs 9 to 16) and watch the
routing window meters after each step. Pass for every step: audio comes back
by itself within about 10 seconds, with no reinstall, no restart of
EtherAudio and no reselecting the device in any app.

- [ ] Your production app: choose EtherAudio as its output and input. Note
      the sample rate and buffer size it uses. Pass: it opens the device with
      no error, plays out on channels 1 and 2, and records inputs 9 and 10
      cleanly. EtherAudio runs at 48 kHz only; if the app runs at another
      rate, Core Audio converts it, and we want to know that.
- [ ] Sleep the Mac (Apple menu > Sleep), wait 1 minute, wake it.
- [ ] Unplug the network cable for 10 seconds, plug it back in.
- [ ] Restart the engine:

  ```bash
  sudo launchctl kickstart -k system/church.thebarn.etheraudio.engine
  ```

- [ ] Restart Core Audio (audio in all apps cuts out for a moment):

  ```bash
  sudo killall coreaudiod
  ```

- [ ] Quit and reopen your production app.
- [ ] Restart the Mac. After login, without touching anything: EtherAudio is
      in Audio MIDI Setup, the menu bar icon is back, and `etheraudio status`
      shows the engine running and the TX stream still configured.

For any step that fails, write down which step, what you heard, and how long
until it recovered (or that it never did), then run the section 9 commands.

## 7. With the Dante network (about 1 hour, after 6b passes)

Do this on the Ethernet adapter, not Wi-Fi.

- [ ] Find the adapter's name (en5, en7, ...): System Settings > Network,
      or run `networksetup -listallhardwareports`. Then pin it:

  ```bash
  etheraudio interface set en7
  ```

  Pass: `etheraudio status` shows that interface and its IP.

- [ ] Switch settings, before you blame EtherAudio for dropouts: IGMP
      snooping on with a querier, and Energy Efficient Ethernet (EEE) off on
      the ports the Mac and Dante gear use.
- [ ] In Dante Controller, pick one Dante device that supports AES67
      (Brooklyn II/3, Ultimo X, many newer devices). Device View > AES67
      Config (menu names vary a little by Dante Controller version): turn
      AES67 mode on and reboot the device.
- [ ] Clock. Pass: `etheraudio status` shows `role follower, locked yes`,
      and the GM is the Dante clock leader. Locking takes up to about 30
      seconds. If it stays unlocked, send `etheraudio status --json` and the
      engine log.
- [ ] Dante to EtherAudio: in Dante Controller, create a multicast flow on
      the Dante device (Device View > Transmit > Create Multicast Flow) and
      tick AES67. Within about 30 seconds it shows under network streams in
      the routing window. Subscribe to it on input channels 17 to 24 and
      record them. Pass: clean audio.
- [ ] EtherAudio to Dante: your `Test` stream from stage 6 should appear in
      Dante Controller's routing grid as an AES67 transmitter. Route its
      channels 1 and 2 to a Dante receiver and play music on the Mac. Pass:
      clean audio at the Dante device.
- [ ] Unplug the Dante clock leader's cable for 10 seconds, then plug it back
      in. EtherAudio should drop the lock and re-lock without needing a
      restart. Note whether the audio comes back.

## 8. If the driver will not load ad-hoc signed

Sign with the church's Apple Developer account. Do this on the build Mac only,
with the certificate in that Mac's keychain. Never paste the certificate,
its password or an app-specific password into chat, email or the repository.

- [ ] In Xcode (Settings > Accounts), sign in with the church's Apple ID and
      create a "Developer ID Application" certificate (or "Apple
      Development" for testing on this Mac only).
- [ ] Find the identity name:

  ```bash
  security find-identity -v -p codesigning
  ```

- [ ] Rebuild and reinstall with it:

  ```bash
  SIGN_ID="Developer ID Application: <name from the list above>" macos/packaging/install-dev.sh --build
  ```

## 9. What to send back

For each stage: pass or fail, and for any failure the output the step asked
for. Always include:

```bash
etheraudio status --json > ~/Desktop/ea-status.json
```

```bash
log show --last 1h --info --predicate 'subsystem == "church.thebarn.etheraudio.driver"' > ~/Desktop/ea-driver.log
```

```bash
cp /Library/Logs/EtherAudio/etheraudiod.log ~/Desktop/
```

Before you send the logs anywhere, look through them once. They contain the
Mac's host name and IP addresses but no passwords.

## 10. Remove everything (if needed)

```bash
sudo "/Library/Application Support/EtherAudio/uninstall.sh" --purge
```
