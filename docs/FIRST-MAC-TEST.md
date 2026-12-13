<!--
  This Source Code Form is subject to the terms of the Mozilla Public
  License, v. 2.0. If a copy of the MPL was not distributed with this
  file, You can obtain one at https://mozilla.org/MPL/2.0/.
-->

# EtherAudio: first Mac test checklists

Part A is the 0.0.2 check, to run now. Part B is the 0.0.1 checklist, which
passed on the Mac mini; it stays here for first installs on other Macs.
"Troubleshooting", between them, covers both.

Record every Part A item as **passed**, **failed** or **measured** (with the
number) in the table at the end of Part A (A9).

## Part A. 0.0.2 checks (about 3 hours, plus 1 hour with Dante)

What 0.0.2 changes, and what has been tested so far:

- New: channel-level routing (a crosspoint matrix, like Dante Controller),
  sends of any size packed into 8-channel streams, device size 1 to 256
  outputs and inputs set separately, a receive buffer setting, latency
  reported to Core Audio, presets, a routing lock, the brand icons, and the
  `start silence` counter (silence when playback starts is no longer counted
  as an underrun).
- From the 0.0.1 Mac mini test: the menu bar app runs one copy at a time
  (opening a second copy switches to the running one), only
  `/Applications/EtherAudio.app` can register Open at Login, and the menu
  says "Engine not running (check Login Items > Allow in the Background)"
  when the engine is not running.
- Tested on Linux: the engine, the routing, the API, the CLI, the web UI,
  the driver's settings logic (unit tests), the menu bar app's logic (unit
  tests against JSON captured from the real engine), and the packaging
  scripts' logic.
- Never run on a Mac yet: the driver's channel-count and latency changes
  inside Core Audio, the device icon, the app icon, the new menus, the
  upgrade from 0.0.1. Expect problems in A3 to A6 first.

Work top to bottom. Use the Mac mini with 0.0.1 still installed (A2 checks
the upgrade). Keep a Terminal open in the `etheraudio` folder.

### A1. Get the code, run the tests, build with warnings as errors (about 30 minutes)

- [ ] Update the checkout to the 0.0.2 branch:

  ```bash
  cd ~/etheraudio && git fetch && git checkout v0.0.2 && git pull
  ```

- [ ] Test tools, once per Mac (docs/BUILDING-macOS.md, Prerequisites,
      item 5). shellcheck for the packaging tests, and Pillow for the icon
      checks in a venv (Homebrew's Python refuses a plain `pip install`, and
      `brew install pillow` targets a different Python version):

  ```bash
  brew install shellcheck
  ```

  ```bash
  python3 -m venv ~/.venvs/etheraudio-tools && ~/.venvs/etheraudio-tools/bin/pip install Pillow
  ```

  Pass: both finish without errors. Use
  `PATH="$HOME/.venvs/etheraudio-tools/bin:$PATH"` in front of the app and
  packaging tests below. If you see `skipped: Pillow not found` there, the
  venv is not on the `PATH`.

- [ ] Before the upgrade, keep a copy of the 0.0.1 state (for A2):

  ```bash
  etheraudio status --json > ~/Desktop/ea-001-status.json; sudo cp "/Library/Application Support/EtherAudio/config.json" ~/Desktop/ea-001-config.json
  ```

- [ ] Rust tests, then the load test (prints CPU and wake times; record
      them):

  ```bash
  cargo test --workspace
  ```

  ```bash
  cargo test --release -p ea-engine --test engine_load -- --ignored --nocapture load_
  ```

  Pass: every line ends in `0 failed`; the load test reports 0 lost and 0
  late. Record the printed CPU time / wall time and the max rx and tx wake.

- [ ] Driver with warnings as errors (spec item 1). Use a fresh build folder:

  ```bash
  cmake -S macos/driver -B macos/driver/build-werror -DCMAKE_BUILD_TYPE=Release -DEA_WARNINGS_AS_ERRORS=ON 2>&1 | tee ~/Desktop/ea-cmake.log
  ```

  ```bash
  cmake --build macos/driver/build-werror -j 2>&1 | tee ~/Desktop/ea-driver-build.log; ctest --test-dir macos/driver/build-werror --output-on-failure
  ```

  Pass: the build succeeds and `100% tests passed`. Then list every warning:

  ```bash
  grep -i -n "warning" ~/Desktop/ea-cmake.log ~/Desktop/ea-driver-build.log
  ```

  Pass: no line from the compiler (`warning:` with a file name, for example
  under `_deps/libaspl-src`) and no CMake policy warning (CMP0175). Git
  messages during the libASPL download do not count. If anything else is
  listed: send both log files.

- [ ] App and packaging tests:

  ```bash
  export PATH="$HOME/.venvs/etheraudio-tools/bin:$PATH"; macos/app/run-tests.sh && macos/packaging/tests/run-all.sh
  ```

  Pass: `0 failures`, the icon checks run (no `skipped: Pillow not found`
  line), shellcheck runs (no `skipped: shellcheck not installed` line) and
  `packaging tests: all passed`.

### A2. Upgrade install over 0.0.1 (spec item 2)

- [ ] Build with warnings as errors and install (asks for your password):

  ```bash
  EA_WARNINGS_AS_ERRORS=ON macos/packaging/install-dev.sh --build
  ```

  Then install the new CLI (the 0.0.1 one does not know the new commands):

  ```bash
  cargo build --release -p ea-cli && sudo cp target/release/etheraudio /usr/local/bin/ && etheraudio version
  ```

  Pass: `etheraudio version` and `curl -s http://127.0.0.1:47800/api/v1/status | head -c 60`
  both show `0.0.2-alpha.2`.

- [ ] The old config was migrated and backed up:

  ```bash
  ls "/Library/Application Support/EtherAudio/"; grep -i -E "migrat|v1" /Library/Logs/EtherAudio/etheraudiod.log | tail -n 20
  ```

  Pass: `config.json.v1-backup` exists, and the log lists the migration
  notes.

- [ ] The old send kept its name and address (Dante subscriptions survive):

  ```bash
  etheraudio sends
  ```

  Pass: a send named after this Mac whose stream is still called
  "`<name>` 1-8" with the same `239.69.x.1:5004` address as in
  `~/Desktop/ea-001-status.json`.

- [ ] The 0.0.1 loop (outputs 1-8 sent, received on inputs 9-16) is now a
      route from This Mac. Play music into EtherAudio (System Settings >
      Sound > Output > EtherAudio), then:

  ```bash
  etheraudio routes | sed -n 9,16p
  ```

  Pass: inputs 9 to 16 show `This Mac` (or the Mac's name) channels 1 to 8,
  state `receiving`. In the routing window (menu bar > Open Routing…), the
  Receive tab shows the same 8 crosspoints filled.

- [ ] If another Mac still runs 0.0.1 and this Mac received from it: its
      routes still play now, and still play after that Mac is upgraded too
      (they switch to the new identity by themselves).

### A3. Icons and the menu bar app (spec item 3)

- [ ] Audio MIDI Setup (`open -a "Audio MIDI Setup"`): **EtherAudio** shows
      64 outputs and 64 inputs at 48,000 Hz, with the EtherAudio icon (not
      the generic one).
- [ ] `/Applications/EtherAudio.app` shows the EtherAudio icon in Finder and
      in "About EtherAudio" (menu bar menu), which reads "EtherAudio",
      "0.0.2-alpha.2" and mentions The Barn Church and MPL-2.0.
- [ ] The menu bar icon is the braid (a figure eight lying down), not a
      waveform or a warning triangle. Check it in a light and a dark menu
      bar (System Settings > Appearance: Light, then Dark) and when the menu
      is open (highlighted).
- [ ] The menu shows, under the version: Engine, Clock, Driver lines, then
      `Device: 64 outputs, 64 inputs`,
      `Receive buffer: 5 ms (apps see 6.0 ms in, 6.0 ms out)` and a
      `Routes: …` line. It has: Open Routing… (Cmd-R), Send from this Mac…,
      Lock Routing, Presets, Device Channels, Receive Buffer, Restart Core
      Audio…, Open in Browser, Open Audio MIDI Setup, View Log, Open at
      Login, About EtherAudio, Quit EtherAudio.
- [ ] "Send from this Mac…" opens the routing window on the Send tab;
      "Device Channels > Custom…" opens it on Settings.
- [ ] One copy at a time. With the installed app running, open the staged
      copy that the A2 build left in the build folder:

  ```bash
  open dist/root.noindex/Applications/EtherAudio.app; sleep 3; pgrep -lf "EtherAudio.app/Contents/MacOS/EtherAudio"
  ```

  Pass: no second icon appears in the menu bar, the routing window of the
  running app opens, and `pgrep` lists one process, under `/Applications`.
- [ ] Open at Login only from `/Applications`. Quit EtherAudio (menu bar >
      Quit EtherAudio), then open the staged copy on its own:

  ```bash
  open dist/root.noindex/Applications/EtherAudio.app
  ```

  Pass: its menu shows "Open at Login (only from
  /Applications/EtherAudio.app)" greyed out. Quit it, then
  `open /Applications/EtherAudio.app`: "Open at Login" is available again,
  with its check mark.
- [ ] System Settings > General > Login Items (Login Items & Extensions on
      some macOS versions). Pass: under Open at Login, EtherAudio is listed
      once, with the EtherAudio icon (0.0.1 showed a blank icon). Under Allow
      in the Background (Background App Activity), `etheraudiod` is switched
      on. The first 0.0.2 launch moves a login item that 0.0.1 registered;
      note it if macOS showed a "Background Items Added" notice then.
- [ ] Engine not running. With no audio playing, switch `etheraudiod` off
      under Allow in the Background. Pass: within a few seconds the menu bar
      icon becomes a warning triangle and the menu says "Engine not running
      (check Login Items > Allow in the Background)". Switch it back on.
      Pass: within about 10 seconds the menu shows the engine running. If it
      does not, run
      `sudo launchctl kickstart -k system/church.thebarn.etheraudio.engine`
      and note that it was needed.

### A4. Channel counts (spec item 4)

- [ ] Menu bar > Device Channels shows a check mark on `64 x 64 (default)`.
      Open Audio MIDI Setup next to it.
- [ ] Choose a custom size from Terminal (the menu has only square presets):

  ```bash
  etheraudio device channels 128 32
  ```

  Answer `y`. Pass, within about 10 seconds and **without** restarting
  coreaudiod: the menu shows `Device: 128 outputs, 32 inputs` (it says
  "restarting…" for a few seconds first) and the submenu title reads
  `Device Channels (custom: 128 x 32)`; Audio MIDI Setup shows 128 output
  and 32 input channels; "Configure Speakers…" offers 128 output and 32
  input channels; and

  ```bash
  etheraudio device
  ```

  shows `Core Audio: 128 outputs, 32 inputs, …` and `In sync:    yes`.
  Record how long the change took. (If routes, send channels or channel
  names use inputs above 32 or outputs above 128, the command lists them
  and stops; run it again with `--prune` to remove them, or choose larger
  counts.)
- [ ] Back to the default from the menu bar: Device Channels > `64 x 64
      (default)` > Change. Pass: same as above with 64 and 64.
- [ ] Restart the engine with unchanged counts:

  ```bash
  sudo launchctl kickstart -k system/church.thebarn.etheraudio.engine
  ```

  Pass: no "Audio device has not picked up the change" line in the menu
  (watch it for 30 seconds), and no dropout beyond the restart itself in
  playing audio.
- [ ] Your production app: with it open on EtherAudio, change to `32 x 32`
      and back. Note whether it follows the new size by itself or needs a
      restart (both are acceptable; we want to know which).
- [ ] Reboot. Pass: after login Audio MIDI Setup shows the last size you
      chose, before you open any app.

### A5. Latency and the receive buffer (spec item 5)

- [ ] Menu bar > Receive Buffer shows a check mark on `5 ms (default)` and
      the note "Larger survives a busier network; smaller cuts delay."
- [ ] With music playing through the loop of A2, choose `10 ms`. Pass: a
      short dropout only (under a second); then

  ```bash
  etheraudio device; etheraudio latency
  ```

  shows Core Audio `input latency 480 frames` and "Apps see input 11.0 ms".
  The menu line reads `Receive buffer: 10 ms (apps see 11.0 ms in, 6.0 ms out)`.
- [ ] In your production app or a DAW that shows device latency, the input
      latency of EtherAudio changes with the setting (record what it shows
      at 5 and 10 ms).
- [ ] Set 1 ms:

  ```bash
  etheraudio latency set 1
  ```

  Pass: it warns that below 3 ms EtherAudio and Dante audio cannot arrive in
  time; within a few seconds the routed inputs show "Out of time" in the
  Receive tab with "Receive buffer too small for this source (needs at least
  3 ms)", and the menu's Routes line counts them as "out of time". Then
  choose `5 ms (default)` in the menu: routes go back to Receiving.
- [ ] Settings tab of the routing window: the receive buffer field, the
      presets 3, 5, 10, 20 and 50, the trade-off note, and "Delay at the
      receiving device" are there.

### A6. Routing 32 channels (spec items 6 to 8)

- [ ] Send 32 channels from this Mac. In the routing window, Send tab, make a
      new send named `Stage Mix` with outputs `1-32` (or
      `etheraudio send add "Stage Mix" 1-32`). Pass: it shows 4 streams
      named "Stage Mix 1-8" to "Stage Mix 25-32" and about 38.6 Mbit/s.
- [ ] Route it back into this Mac (local loopback): in the Receive tab,
      find "Stage Mix" under This Mac, then Shift+click the crosspoint of
      its channel 1 and input 33 (or `etheraudio route map "Stage Mix" 33 --count 32`).
      Pass: inputs 33 to 64 fill diagonally and show Receiving; with
      outputs 1-32 playing, record a few of inputs 33-64 and listen.
- [ ] Single clicks: route Stage Mix channel 5 to input 1 and also to input
      2 (fan-out). Click input 1's crosspoint again: it clears. Undo
      (Cmd-Z, outside a text field) brings it back.
- [ ] Add 8 channels to the send (`etheraudio send add-channels <id> 33-40`;
      the id is in `etheraudio sends`). Pass: a 5th stream "Stage Mix
      33-40" appears; streams 1-4 keep their names and addresses; audio on
      inputs 33-64 does not drop out.
- [ ] With the Dante network (after A7's network setup): Dante Controller
      lists the 4 (or 5) Stage Mix flows as AES67 transmitters; subscribe a
      Dante device to "Stage Mix 1-8", then add channels again: no dropout
      on the Dante device and no re-subscription in Dante Controller.
- [ ] Route a Dante device's flows: if one device announces several AES67
      flows (for example a console's "CL5 : 1" to "CL5 : 4"), collapse its
      device header in the Receive tab, click it, and route all of them to
      inputs 1-32 in one action. Pass: channel names from Dante appear in
      the matrix (if they do not, note it and send the capture below).
- [ ] Collapse choices survive a restart of the app. In the Receive tab,
      expand one device that is collapsed (or collapse one that is
      expanded), note which one, then quit EtherAudio from its menu and
      open it again from /Applications. Open Routing. Pass: the device
      keeps the collapse state you chose. Repeat once after a reboot.
- [ ] Capture the Dante SDP for the developers (it confirms the channel-name
      format): `etheraudio streams --json > ~/Desktop/ea-dante-streams.json`.
- [ ] Unplug the network cable for 10 seconds and plug it back; reboot a
      sender (another Mac or the Dante device). Pass: routes show "Waiting
      for source" while it is gone and return to Receiving by themselves.
- [ ] Put the Dante device on another clock leader (or turn PTP off on it):
      its column shows "Different clock" and its routes "Out of time".

### A7. Playback start and stop, presets, lock (spec items 9 and 10)

- [ ] Note the counters, then start and stop playback 10 times (any app,
      a few seconds each), then look again:

  ```bash
  etheraudio status | grep -E "underruns|start silence"
  ```

  Pass: `underruns` stays 0 on every send stream; `start silence` grows.
- [ ] Presets: menu bar > Presets > Save Current Routing as Preset…, name
      `Sunday`. Change a few routes. Presets > Sunday: the question says how
      many routes change ("Load preset Sunday? 3 routes change."); Load.
      Pass: the routes are back. Saving `Sunday` again asks "Replace preset
      Sunday?".
- [ ] Lock: menu bar > Lock Routing (check mark appears, the menu shows
      "Routing is locked"). Pass: the matrix is read-only, `etheraudio route
      clear 1` refuses with "Routing is locked…" (exit code 3), and Receive
      Buffer or Device Channels changes from the menu show the same message.
      Unlock from the menu.
- [ ] Restart Core Audio… (menu bar): the explanation, then the password
      prompt; Cancel shows "The password prompt was cancelled, so Core Audio
      was not restarted."; with the password, audio stops for a few seconds
      and comes back by itself.

### A8. Load: engine CPU with top and sample (spec item 11)

Measure on the Mac mini and on one M1 Pro. Note whether the switch does
IGMP snooping: without it, the 256-channel send below (about 318 Mbit/s of
multicast) reaches every port, so do this on a test switch, not during a
service.

- [ ] 32 x 32 loop, the same test as on 0.0.1 (then: 21 to 27% of one core
      and 12 MB; `ea-tx` was the busiest thread, mostly in `sendto`). Set
      the size and send outputs 1-32 back to inputs 1-32 (this replaces the
      A2 loop; A8's clean-up puts 64 x 64 back):

  ```bash
  etheraudio device channels 32 32 --prune --yes; sleep 15; etheraudio send add Loop32 1-32 --yes && etheraudio route map Loop32 1 --count 32
  ```

  The default 8-channel send keeps running too, so the engine sends 5
  streams and receives 4. Play music into EtherAudio, wait 30 seconds,
  check `etheraudio status | head -n 8` (`Routes: 32 total, 32 receiving`),
  then measure with top:

  ```bash
  top -l 7 -s 5 -pid "$(pgrep -x etheraudiod)" -stats pid,command,cpu,th,mem | grep etheraudiod
  ```

  Ignore the first line. Record the CPU % of the other lines and the
  memory. Write down the lost and late counters now (`etheraudio status`):
  `sample` pauses the engine's threads while it records, which by itself
  adds a few hundred late packets (measured on the Mac mini: 360 late from
  a 5 second sample, none from `top`). Late counts read after a sample are
  not a real result. Then take a 10 second sample (the engine runs as root,
  hence `sudo`):

  ```bash
  sudo sample etheraudiod 10 -mayDie -file ~/Desktop/ea-sample-32x32.txt
  ```

  In the file, the call tree of each thread starts with a line naming it
  (`ea-tx`, `ea-rx`, `ea-api`, …) after its sample count. Record those
  counts for `ea-tx`, `ea-rx` and `ea-api`. `sample` takes a sample every
  millisecond, the same period as the engine's sending, so the split
  between threads is only a rough guide. If Xcode (not only the command
  line tools) is installed, also record a Time Profiler trace, which does
  not have that problem, and send it with the sample:

  ```bash
  sudo xcrun xctrace record --template "Time Profiler" --attach "$(pgrep -x etheraudiod)" --time-limit 10s --output ~/Desktop/ea-32x32.trace
  ```

  Clean up: `etheraudio send rm <id of Loop32> --yes` (id from
  `etheraudio sends`), `etheraudio device channels 64 64 --prune --yes`,
  then put the A2 loop back (`etheraudio route map "<send name>" 9 --count 8`,
  with the name of this Mac's default send from `etheraudio sends`).
- [ ] Memory lock and efficiency cores (new in 0.0.2-alpha.2). The engine
      locks the shared audio region in RAM and runs its non-audio threads at
      the utility QoS class:

  ```bash
  grep -E "locked in RAM|could not lock" /Library/Logs/EtherAudio/etheraudiod.log | tail -n 3
  ```

  Pass: a line `shared audio region locked in RAM (8392704 bytes)` at
  64 x 64 (the size follows the device size: 33554432 bytes at
  256 x 256). If it says `could not lock`, record the message. Then record
  the engine's resident memory (`top` below, column `mem`) and compare it
  with 0.0.1's 12 MB: it should be about 8 MB higher at 64 x 64, because
  the whole region is now resident.
- [ ] Default load: 64 x 64, the default send, and 8 routes (the A2 loop).
      With music playing:

  ```bash
  top -l 7 -s 5 -pid "$(pgrep -x etheraudiod)" -stats pid,command,cpu,th,mem | grep etheraudiod
  ```

  Ignore the first line (top's first sample has no CPU figure). Record the
  CPU % of the other lines and the memory.
- [ ] Heavy load: 256 x 256, a 256-channel send (32 streams) received back
      on all 256 inputs (32 received streams):

  ```bash
  etheraudio device channels 256 256 --prune --yes; sleep 15; etheraudio device
  ```

  ```bash
  etheraudio send add Load 1-256 --yes && etheraudio route map Load 1 --count 256
  ```

  Wait 30 seconds, check `etheraudio status | head -n 8` (`Routes: 256
  total, 256 receiving`), then run the same `top` command with music
  playing and record CPU % and memory. Also record
  `ps -o time,etime -p "$(pgrep -x etheraudiod)"` (CPU time and wall time).
- [ ] Clean up: `etheraudio send rm <id of Load> --yes` (id from
      `etheraudio sends`), `etheraudio device channels 64 64 --prune --yes`.

### A8b. Install from the disk image on another Mac (when one is available, about 20 minutes)

Skip this until a second Mac is free. It checks the download as a
volunteer gets it. Do not use a service machine.

- [ ] On the Mac mini, build the pkg and the disk image:

  ```sh
  macos/packaging/build.sh
  ```

  It ends with `download for other Macs: .../dist/EtherAudio-0.0.2-alpha.2.dmg`.
- [ ] Send `dist/EtherAudio-0.0.2-alpha.2.dmg` to the other Mac by AirDrop
      or a download link (not a USB stick), so macOS treats it like a real
      download.
- [ ] On the other Mac, double-click the disk image. The window shows four
      items: the pkg, Read Me, Uninstall EtherAudio and LICENSE. The disk
      on the desktop and in the Finder sidebar has the EtherAudio icon.
- [ ] Open Read Me and follow it. Double-click the pkg; if macOS says it
      was "Not Opened", use the Read Me's "Open Anyway" steps. Record what
      macOS showed.
- [ ] In the installer: the first page is the EtherAudio welcome page, then
      the license, and after installing the page that says where the menu
      bar icon is. The EtherAudio icon sits at the bottom left, under the
      list of steps, and does not cover any text. Check light and dark mode
      (System Settings > Appearance) if you can.
- [ ] After the install: the EtherAudio icon is in the menu bar, the menu
      does not say "Engine not running", and the EtherAudio device is in
      Audio MIDI Setup.
- [ ] Double-click Uninstall EtherAudio on the disk image. Answer `n`: it
      says "Nothing was removed." Double-click it again, answer `y`, then
      press Return to keep the settings, and enter the password. The menu
      bar icon, `/Applications/EtherAudio.app` and the EtherAudio device
      in Audio MIDI Setup are gone.
- [ ] Double-click Uninstall EtherAudio once more. It lists the kept
      settings and logs and asks only "Delete the leftover settings and
      logs?". Answer `y` and enter the password. Sound on the Mac does not
      stop, and `/Library/Application Support/EtherAudio` and
      `/Library/Logs/EtherAudio` are gone.

### A9. Results

Copy this table into your reply and fill it in.

| Item | Result (passed / failed / measured) | Notes |
| --- | --- | --- |
| A1 tests, load test numbers | | |
| A1 driver build, warnings as errors, libASPL warnings | | |
| A2 upgrade: send kept, loop route Receiving | | |
| A3 icons (device, app, menu bar light/dark), menu | | |
| A4 128 x 32 without restarting coreaudiod, time taken | | |
| A4 engine restart, no "not picked up" warning | | |
| A4 production app follows size change | | |
| A5 10 ms: input latency 480, dropout length | | |
| A5 1 ms: Out of time with the buffer message | | |
| A6 32-channel send, 1:1 drag, fan-out, add channels | | |
| A6 Dante: flows, subscription kept, names, clock | | |
| A6 reconnect after cable and sender reboot | | |
| A6 collapse choices kept after quitting the app and after a reboot | | |
| A7 underruns 0, start silence grows | | |
| A7 presets, lock, Restart Core Audio | | |
| A3 one copy at a time; Open at Login greyed out outside /Applications | | |
| A3 Login Items: one EtherAudio with icon; Allow in the Background off shows "Engine not running", back on recovers | | |
| A8 32 x 32 loop: top CPU / memory; sample counts ea-tx, ea-rx, ea-api | | |
| A8 CPU / memory at 64 x 64 (Mac mini, M1 Pro) | | |
| A8 CPU / memory at 256 x 256 (Mac mini, M1 Pro) | | |
| A8 IGMP snooping on the switch? | | |
| A8b other Mac: disk image icon and items, Gatekeeper message, installer pages, uninstall | | |

Send back with the table: `~/Desktop/ea-cmake.log`,
`~/Desktop/ea-driver-build.log`, `~/Desktop/ea-dante-streams.json`,
`~/Desktop/ea-sample-32x32.txt` (and `~/Desktop/ea-32x32.trace` if you
recorded one), and the section B9 files (status JSON, driver log, engine
log).

## Troubleshooting

**The menu says "Engine not running (check Login Items > Allow in the
Background)", or the EtherAudio device is silent**

macOS lists the engine, `etheraudiod`, under System Settings > General >
Login Items (Login Items & Extensions on some macOS versions), in the list
headed Allow in the Background (Background App Activity on newer versions).
If it is switched off, launchd does not run the engine: the EtherAudio
device is still in Audio MIDI Setup, but it is silent and sends nothing.
Keep it switched on. After switching it back on, the menu should show the
engine running within about 10 seconds; if not:

```bash
sudo launchctl kickstart -k system/church.thebarn.etheraudio.engine
```

```bash
sudo launchctl print system/church.thebarn.etheraudio.engine | grep -E "state|pid"
```

Pass: `state = running` and a pid. If it still does not run, send
`/Library/Logs/EtherAudio/etheraudiod.log`.

**Two EtherAudio icons in the menu bar (0.0.1)**

0.0.1 could run a second copy, for example
`~/etheraudio/dist/root/Applications/EtherAudio.app` from an older build
folder, opened from Finder or Spotlight. Quit both (menu > Quit
EtherAudio), then open `/Applications/EtherAudio.app`. 0.0.2 runs one copy
at a time: a copy opened while another runs switches to the running one
and quits. 0.0.2 builds delete the old `dist/root` folder.

**"Open at Login" is greyed out**

That copy does not run from `/Applications`. Only
`/Applications/EtherAudio.app` can open at login, so a build folder copy
never starts instead of it. Quit it and open `/Applications/EtherAudio.app`.

**EtherAudio has a blank icon, or is listed twice, under Login Items**

0.0.1 had no app icon, so its entries show a blank icon; 0.0.2 adds one.
The first launch of 0.0.2 from `/Applications` registers the login item
again from there. If EtherAudio is still listed twice under Open at Login,
one entry was most likely added by hand (the first 0.0.1 alpha README said
to): remove the extra one with the minus button, then check that **Open at
Login** in the EtherAudio menu has its check mark.

## Part B. 0.0.1 checklist (passed)

Passed on the Mac mini (Apple silicon, macOS 27.0.1): every Rust, driver and
app test, the install, the driver in Core Audio (64 x 64, 48 kHz), the Mach
link to the engine, and the loop test (outputs 1-8 sent, received on inputs
9-16, 0 lost and 0 late over 160,000 packets). Kept for reference and for
first installs on other Macs; Part A replaces its stages 6 and 7 for 0.0.2.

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

### B0. What you need

- [ ] A ministry Mac on macOS 15 or later, with an admin account. Use a
      machine that is not needed for a service in the next few days: the test
      restarts Core Audio, which cuts audio in every app for a moment.
- [ ] About 5 GB of free disk (Xcode tools, Rust, build output).
- [ ] A USB or Thunderbolt Ethernet adapter, cabled to the same switch as
      the Dante gear (needed only for stage 7).
- [ ] Internet access during the build (the build downloads Rust crates and
      libASPL from GitHub).
- [ ] Your GitHub login (the repository is private).

### B1. Install the tools (about 20 minutes)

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

### B2. Get the code and run the tests (about 15 minutes)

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

### B3. Build and install (about 15 minutes)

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

  Pass: JSON that includes `"version":"` and the version you built
  (0.0.1, or 0.0.2-alpha.2 for the 0.0.2 branch). If it fails: send
  `/Library/Logs/EtherAudio/etheraudiod.log`.

- [ ] Build the CLI (the installer does not include it yet):

  ```bash
  cargo build --release -p ea-cli && sudo mkdir -p /usr/local/bin && sudo cp target/release/etheraudio /usr/local/bin/
  ```

  ```bash
  etheraudio status
  ```

### B4. Is the driver loaded? (the biggest unknown)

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

- [ ] `etheraudio status` shows `Driver: connected yes, IO running no` (0.0.2: `Driver:  connected yes, in use no, in sync yes`).

### B5. Menu bar app and web UI

- [ ] The EtherAudio icon (0.0.1: a waveform; 0.0.2: the braid, a figure
      eight lying down) is in the menu bar (no warning triangle). If not, open
      it once with `open /Applications/EtherAudio.app`.
- [ ] The menu shows the engine as running, the clock as free-run, and
      "Driver: idle".
- [ ] "Open Routing…" opens the routing window. The page loads with no
      error banner.
- [ ] Quit the app, log out and back in. The icon comes back (Open at Login).

### B6. Audio on one Mac, no network gear (about 20 minutes)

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

### B6b. Daily-use checks on macOS (about 45 minutes)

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

### B7. With the Dante network (about 1 hour, after 6b passes)

Set the network up per `docs/NETWORK-SETUP.md` first (switch EEE off, IGMP snooping with one querier, the console's Dante card on "Enable Sync to External").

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

### B8. If the driver will not load ad-hoc signed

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

### B9. What to send back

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

### B10. Remove everything (if needed)

```bash
sudo "/Library/Application Support/EtherAudio/uninstall.sh" --purge
```
