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

## Part A. 0.0.2 checks (about 4 hours, plus 2 hours with Dante)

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
- New in 0.0.2-alpha.5, after the first test with a Behringer X32 and an
  X-DANTE card: EtherAudio follows a Dante clock leader that does not
  answer its delay requests, shares the clock ports with Dante Virtual
  Soundcard and retries them when they are busy, sends every packet
  0.25 ms after its timestamp (Dante devices are expected to work at
  2 ms latency; A8c checks it), shows clock warnings (routing page banner, Settings, menu bar, `etheraudio
  status`) and a "partly late" warning on routes. The installer now
  installs the `etheraudio` command. A8c tests this with real Dante gear;
  A8d is the clock simulator run on the Mac mini alone.
- Also new in 0.0.2-alpha.5 (network protection, docs/SPEC.md 7.9): a backup
  IGMP querier and membership refresh for switches with IGMP snooping but
  no querier, a Dante priority markings profile, and a network check
  (`etheraudio network`, the routing page's Status tab, network warnings
  in the banner, the menu bar and `etheraudio status`). Tested only on
  loopback without root: no IGMP packet has been sent or received for
  real yet, and the markings have not been seen on the wire. A10 checks
  them on the installed engine with tcpdump.
- Never run on a Mac yet: the driver's channel-count and latency changes
  inside Core Audio, the device icon, the app icon, the new menus, the
  upgrade from 0.0.1. Expect problems in A3 to A6 first.

- Also in 0.0.2-alpha.5: every identifier now starts with
  `org.fnlm.etheraudio` (it was `church.thebarn.etheraudio` before the
  rename): the app and driver bundle ids, the engine's launch daemon
  (`org.fnlm.etheraudio.engine`), the Mach service, the audio device's UID
  and the installer receipt. Installing over an older 0.0.2 build moves
  everything over. Apps must choose EtherAudio again once, because the
  device UID changed. A2b checks the upgrade on the Mac mini.
- New in 0.0.2-alpha.6: every install starts from a clean slate. The
  installer stops and removes what any earlier EtherAudio left (launch
  daemons, running menu bar apps and engines, stray copies of the app,
  old receipts), keeps the settings, checks the result and writes every
  step to `/Library/Logs/EtherAudio/install.log`. A2c checks it.

Work top to bottom. Use the Mac mini with 0.0.1 still installed (A2 checks
the upgrade). If the Mac has an earlier 0.0.2 build instead (the Mac mini
had a test build called 0.0.2-alpha.4, made before the rename, with the old
identifiers, and now has 0.0.2-alpha.5), do A2b in place of A2's install
step. Do A2c in any case. Keep a Terminal open in the `etheraudio` folder.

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

  This also installs the new command-line tool at
  `/usr/local/bin/etheraudio` (the 0.0.1 one does not know the new
  commands), replacing a copy put there by hand.

  Pass: `etheraudio version` and `curl -s http://127.0.0.1:47800/api/v1/status | head -c 60`
  both show `0.0.2-alpha.6`, and `which etheraudio` shows
  `/usr/local/bin/etheraudio`.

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

### A2b. Upgrade over a build with the old identifiers (identifier rename, about 30 minutes, needs sudo)

The Mac mini has a build from before the rename (currently a test build
called 0.0.2-alpha.4, with the old identifiers; 0.0.2-alpha.1, alpha.2 and
the alpha.3 test builds are the same for this check), which uses
`church.thebarn.etheraudio...`. Check which one:
`defaults read /Applications/EtherAudio.app/Contents/Info.plist CFBundleIdentifier`
prints `church.thebarn.etheraudio.app`. This checks that installing the new pkg
over it moves everything to `org.fnlm.etheraudio...` and keeps the
settings. Do it with the pkg (that is the path volunteers take), not with
`install-dev.sh`. Keep the output: add `| tee -a ~/Desktop/ea-upgrade.txt`
to the commands, or paste them into that file.

Before the install, with the old build still running:

- [ ] In the routing window (menu bar > Open Routing…), collapse one
      device and expand another, and move the window somewhere easy to
      recognise. Note which apps use EtherAudio (System Settings > Sound,
      your DAW or OBS, Audio MIDI Setup's speaker setup).

- [ ] Record the old state:

  ```bash
  etheraudio sends > ~/Desktop/ea-before-sends.txt; etheraudio routes > ~/Desktop/ea-before-routes.txt; etheraudio device > ~/Desktop/ea-before-device.txt
  ```

  ```bash
  sudo launchctl print system/church.thebarn.etheraudio.engine | grep -E "state|pid"; pkgutil --pkgs | grep -i etheraudio; defaults read church.thebarn.etheraudio.app
  ```

  ```bash
  sudo sfltool dumpbtm > ~/Desktop/ea-btm-before.txt; grep -n -i -B2 -A12 etheraudio ~/Desktop/ea-btm-before.txt | head -n 80
  ```

  Pass: the old engine is running, the receipt `church.thebarn.etheraudio.pkg`
  is listed, and the old app preferences show `LoginItemRegisteredPath`.
  The `sfltool` output lists the old login item and the old background
  item; keep the file.

Install (A1 built the pkg; if not, `EA_WARNINGS_AS_ERRORS=ON macos/packaging/build.sh` first):

- [ ] `sudo installer -pkg dist/EtherAudio-0.0.2-alpha.6.pkg -target /`

  Pass: "The install was successful." Sound stops for a moment (Core
  Audio restarts) and the menu bar icon comes back by itself.

After the install:

- [ ] The old launch daemon is gone and the new one runs:

  ```bash
  sudo launchctl print system/church.thebarn.etheraudio.engine 2>&1 | head -n 2; sudo launchctl print system/org.fnlm.etheraudio.engine | grep -E "state|pid"; ls /Library/LaunchDaemons | grep -i etheraudio
  ```

  Pass: the old label says "Could not find service"; the new one is
  `state = running` with a pid; only `org.fnlm.etheraudio.engine.plist`
  is listed.

- [ ] One installer receipt, the new one:

  ```bash
  pkgutil --pkgs | grep -i etheraudio; grep -i "EtherAudio p" /var/log/install.log | tail -n 30
  ```

  Pass: only `org.fnlm.etheraudio.pkg`. The install log shows
  "stopping launchd job system/church.thebarn.etheraudio.engine", "removing
  /Library/LaunchDaemons/church.thebarn.etheraudio.engine.plist", "removing
  /Applications/EtherAudio.app (church.thebarn.etheraudio.app)", "forgetting
  installer receipt church.thebarn.etheraudio.pkg" and "check: everything is
  in place", and no warning (A2c has the full list of checks).

- [ ] Settings kept, driver and engine connected (the Mach service name
      matches on both sides):

  ```bash
  etheraudio sends | diff ~/Desktop/ea-before-sends.txt -; etheraudio routes | diff ~/Desktop/ea-before-routes.txt -; etheraudio status | grep -i -E "driver|device"
  ```

  Pass: no difference in sends and routes (counters and "last seen" times
  may differ), the driver is connected and in sync. `etheraudio device`
  shows the same counts as `~/Desktop/ea-before-device.txt` (the device may
  show 64 x 64 for a few seconds after the install, then the saved counts).

- [ ] The app moved its preferences once:

  ```bash
  defaults read org.fnlm.etheraudio.app; log show --last 10m --predicate 'process == "EtherAudio"' | grep -i "moved settings\|routing window data\|login item"
  ```

  Pass: `LegacyDataMigrated = 1`, the window frame and
  `LoginItemRegisteredPath = "/Applications/EtherAudio.app"`. The log
  shows "moved settings from church.thebarn.etheraudio.app". The routing
  window opens where you left it, with the same devices collapsed, and the
  menu shows Open at Login checked.

- [ ] Choose EtherAudio again where it was used: System Settings > Sound
      (output and input), your DAW or OBS, Audio MIDI Setup's speaker
      setup. Pass: EtherAudio is listed once in each, and audio plays
      after choosing it. (Apps remember the device by its UID, which
      changed; this is the expected one-time step.)

- [ ] Login items and background items:

  ```bash
  sudo sfltool dumpbtm > ~/Desktop/ea-btm-after.txt; grep -n -i -B2 -A12 etheraudio ~/Desktop/ea-btm-after.txt | head -n 120
  ```

  Then open System Settings > General > Login Items. Record: how many
  "EtherAudio" entries are under Open at Login, whether `sfltool` still
  lists an item with identifier `church.thebarn.etheraudio.app`, and
  whether "etheraudiod" is listed once under Allow in the Background
  (with `org.fnlm.etheraudio.engine`, the old daemon item gone).

- [ ] Log out and back in (or restart). Pass: one EtherAudio icon in the
      menu bar and the routing window does not open by itself. Then:

  ```bash
  log show --last 10m --predicate 'process == "EtherAudio"' | grep -i "another copy\|login item"
  ```

  If it shows "started as a login item while another copy runs", both
  entries start the app: note it in A9.

- [ ] If two EtherAudio entries were listed under Open at Login: select
      each and click the minus button, then turn on Open at Login in the
      EtherAudio menu, log out and back in. Pass: one entry, one icon after
      login. Record whether this manual step was needed.

- [ ] One engine runs:

  ```bash
  pgrep -l etheraudiod; ls /Library/LaunchDaemons | grep -i etheraudio
  ```

  Pass: one `etheraudiod` process and one plist
  (`org.fnlm.etheraudio.engine.plist`). Repeat this check after any later
  reinstall.

- [ ] Going back to an older build, if this upgrade goes wrong: do **not**
      install the older pkg over this one. Older pkgs know only the old
      names and would leave two engines running (both start at every boot
      and fight over the same ports). First run this version's **Uninstall
      EtherAudio** from its disk image (answer no to "Delete the settings
      and logs as well?"), then install the older pkg, then check
      `pgrep -l etheraudiod` lists one process. Note it in A9.

### A2c. Clean-slate upgrade check (new in 0.0.2-alpha.6, about 45 minutes, needs sudo)

Every install now removes what earlier versions left and keeps only the
settings (packaging README, "What an install cleans up (this and earlier
versions)"). Installing
0.0.2-alpha.5 over a test build with the old identifiers had left the new
app in `/Applications/EtherAudio.localized` and an older test copy running.
Check it twice: over 0.0.2-alpha.5 (what the Mac mini has now) and over a
build with the old identifiers. Use the disk image both times (that is the
path volunteers take). Keep the output in `~/Desktop/ea-clean-slate.txt`.

Before each install, with the old version running (menu bar icon there):

- [ ] Record the state:

  ```bash
  pgrep -lf etheraudiod; pgrep -lf 'EtherAudio.app/Contents/MacOS/EtherAudio'; ls -d /Applications/EtherAudio*; pkgutil --pkgs | grep -i etheraudio
  ```

  ```bash
  etheraudio sends > ~/Desktop/ea-before-sends.txt; etheraudio routes > ~/Desktop/ea-before-routes.txt
  ```

Install: open `dist/EtherAudio-0.0.2-alpha.6.dmg` and double-click the pkg
in it. Do not quit the menu bar app first.

After each install:

- [ ] Processes: exactly one engine, from the installed path, under the new
      label, and one menu bar app, from `/Applications`:

  ```bash
  pgrep -lf etheraudiod; sudo launchctl print system/org.fnlm.etheraudio.engine | grep -E "state|pid"; pgrep -lf 'EtherAudio.app/Contents/MacOS/EtherAudio'
  ```

  Pass: one `etheraudiod` line, `/Library/Application Support/EtherAudio/etheraudiod`,
  with the pid launchctl shows (`state = running`); one app line,
  `/Applications/EtherAudio.app/Contents/MacOS/EtherAudio`. The menu's
  first line and About say 0.0.2-alpha.6.

- [ ] launchd: no other EtherAudio job, in the system or your own domain:

  ```bash
  sudo launchctl print system | grep -i etheraudio; launchctl print gui/$(id -u) | grep -i etheraudio; ls /Library/LaunchDaemons /Library/LaunchAgents ~/Library/LaunchAgents | grep -i etheraudio
  ```

  Pass: the system domain lists `org.fnlm.etheraudio.engine` and its
  endpoint `org.fnlm.etheraudio.engine.shm` only; your domain lists only
  the app's own `application.org.fnlm.etheraudio.app...` line; the only
  plist is `org.fnlm.etheraudio.engine.plist`.
  `sudo launchctl print-disabled system | grep -i etheraudio` may still
  show `"church.thebarn.etheraudio.engine" => enabled`: harmless, launchd
  keeps that entry and has no command to delete it.

- [ ] Applications and receipts:

  ```bash
  ls -d /Applications/EtherAudio*; defaults read /Applications/EtherAudio.app/Contents/Info.plist CFBundleIdentifier; defaults read /Applications/EtherAudio.app/Contents/Info.plist CFBundleShortVersionString; pkgutil --pkgs | grep -i etheraudio
  ```

  Pass: only `/Applications/EtherAudio.app` (no `EtherAudio.localized`),
  `org.fnlm.etheraudio.app`, `0.0.2-alpha.6`, only the receipt
  `org.fnlm.etheraudio.pkg`.

- [ ] The install log:

  ```bash
  cat /Library/Logs/EtherAudio/install.log; ls /Library/Logs/EtherAudio; grep 'EtherAudio p' /var/log/install.log | tail -n 60
  ```

  Pass: every line starts with the date and time. preinstall lists what it
  stopped and removed ("stopping launchd job ...", "asking the EtherAudio
  menu bar app to quit ...", "removing /Applications/EtherAudio.app ...",
  "cleanup done"); postinstall ends with "check: one engine running ...",
  "check: everything is in place" and "launching EtherAudio.app for ...",
  with no warning. `etheraudiod.log.1` holds the previous engine's log.
  A "note: another copy of EtherAudio ... is at ..." line (found by
  Spotlight) or "note: macOS knows another copy of EtherAudio ... at ..."
  (found in Launch Services, the list macOS uses to open an app by name)
  names a copy outside `/Applications` (for example an old test copy on the
  Desktop): move it to the Trash unless you need it. Record these notes in
  A9.

- [ ] Settings kept:

  ```bash
  etheraudio sends | diff ~/Desktop/ea-before-sends.txt -; etheraudio routes | diff ~/Desktop/ea-before-routes.txt -
  ```

  Pass: no difference (counters and "last seen" times may differ).

First run: over 0.0.2-alpha.5, as installed now. Then the second run:

- [ ] Put a build with the old identifiers on: a pkg whose `Distribution`
      names `church.thebarn.etheraudio.pkg`
      (`pkgutil --expand <pkg> /tmp/ea-old && grep pkg-ref /tmp/ea-old/Distribution`),
      for example 0.0.2-alpha.2 built from git:

  ```bash
  git -C ~/etheraudio-net worktree add /tmp/ea-alpha2 de2e585 && /tmp/ea-alpha2/macos/packaging/build.sh
  ```

  Going back takes this version's uninstaller first ("Going back to an
  older version" in the packaging README): double-click **Uninstall
  EtherAudio** on the alpha.6 disk image and answer no to "Delete the
  settings and logs as well?", then
  `sudo installer -pkg /tmp/ea-alpha2/dist/EtherAudio-0.0.2-alpha.2.pkg -target /`.
  Pass: `defaults read /Applications/EtherAudio.app/Contents/Info.plist CFBundleIdentifier`
  prints `church.thebarn.etheraudio.app` and its menu bar app runs.

- [ ] Recreate what the field report found, a copy an installer put
      beside the app:

  ```bash
  sudo ditto /Applications/EtherAudio.app /Applications/EtherAudio.localized/EtherAudio.app
  ```

- [ ] Record the state and install alpha.6 from the disk image as above,
      with the old menu bar app running. Then all the checks above. Pass
      also: the install log shows "stopping launchd job
      system/church.thebarn.etheraudio.engine", "asking the EtherAudio menu
      bar app to quit" with the old app's path, "removing
      /Applications/EtherAudio.localized/EtherAudio.app" and "forgetting
      installer receipt church.thebarn.etheraudio.pkg". Choose EtherAudio
      again where it was used (A2b). Afterwards
      `git -C ~/etheraudio-net worktree remove /tmp/ea-alpha2`.

### A3. Icons and the menu bar app (spec item 3)

What the icon should look like (new icon package in 0.0.2-alpha.5): the
colour braid (a figure eight lying down, teal to violet to amber) on a
dark midnight-blue gradient, in the rounded square that macOS gives every
app icon, with a little margin and a soft shadow around it, like the other
apps in the Dock. There must be no dark bars at the left and right edges
(the old icon had them), and no sharp square corners. Sharp corners mean
the build fell back to `iconutil` (no Xcode 26 or later): `build.sh` then
printed "note: actool not found" or "actool could not compile"; note it and
rebuild with Xcode. On macOS 26 or later the icon also follows the dark
and tinted icon styles (System Settings > Appearance, icon style).

- [ ] Audio MIDI Setup (`open -a "Audio MIDI Setup"`): **EtherAudio** shows
      64 outputs and 64 inputs at 48,000 Hz, with the EtherAudio icon (not
      the generic one) as described above.
- [ ] The build used actool (the staged copy that A2 left):
      `plutil -extract CFBundleIconName raw dist/root.noindex/Applications/EtherAudio.app/Contents/Info.plist`
      prints `AppIcon`, and
      `ls dist/root.noindex/Applications/EtherAudio.app/Contents/Resources/`
      lists `Assets.car` and `AppIcon.icns`.
- [ ] `/Applications/EtherAudio.app` shows the EtherAudio icon (as described
      above) in Finder (also in Get Info and Quick Look) and in "About
      EtherAudio" (menu bar menu), which reads "EtherAudio",
      "0.0.2-alpha.6", the copyright line for Friday Night Light Ministries, Inc. and MPL-2.0.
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
  with its check mark. Opening the staged copy put it on macOS's list of
  apps (Launch Services); take it off again, so that opening EtherAudio by
  name never starts it:

  ```bash
  /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -u "$PWD/dist/root.noindex/Applications/EtherAudio.app"
  ```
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
      `sudo launchctl kickstart -k system/org.fnlm.etheraudio.engine`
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
  sudo launchctl kickstart -k system/org.fnlm.etheraudio.engine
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

  It ends with `download for other Macs: .../dist/EtherAudio-0.0.2-alpha.6.dmg`.
- [ ] Send `dist/EtherAudio-0.0.2-alpha.6.dmg` to the other Mac by AirDrop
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
      Audio MIDI Setup. In a new Terminal window, `etheraudio status`
      works (the installer put the command in `/usr/local/bin`, and made
      that folder if the Mac had none).
- [ ] Double-click Uninstall EtherAudio on the disk image. Answer `n`: it
      says "Nothing was removed." Double-click it again, answer `y`, then
      press Return to keep the settings, and enter the password. The menu
      bar icon, `/Applications/EtherAudio.app`, the EtherAudio device
      in Audio MIDI Setup and `/usr/local/bin/etheraudio` are gone, and
      `/usr/local/bin` itself is still there.
- [ ] Double-click Uninstall EtherAudio once more. It lists the kept
      settings and logs and asks only "Delete the leftover settings and
      logs?". Answer `y` and enter the password. Sound on the Mac does not
      stop, and `/Library/Application Support/EtherAudio` and
      `/Library/Logs/EtherAudio` are gone.

### A8c. With a real Dante device (X32 or Wing with a Dante card, about 1 hour)

This is the setup of the first field test: audio from EtherAudio into a
console's Dante card (X32 with X-DANTE, or Wing with WING-DANTE) in AES67
mode, through a switch. Use a MacBook or the Mac mini with 0.0.2-alpha.5 or later
installed, wired (not Wi-Fi). Dante Virtual Soundcard may stay installed;
one item below checks it.

- [ ] Network first, per docs/NETWORK-SETUP.md: on the switch, IGMP
      snooping with a querier (or snooping off on a small audio-only
      switch), **Block Unknown Multicast off** on NETGEAR Plus switches
      such as the GS908E, Energy Efficient Ethernet off. Record the switch
      model and these three settings.
- [ ] Dante Controller, the card: AES67 mode on (Device View > AES67
      Config, reboot the card), "Enable Sync to External" on (the card
      follows the console), and **Latency 5 ms** for now (Device View >
      Latency). Record the card's firmware version, its latency as found
      (often 1 ms), and the device Dante Controller shows as clock leader.
- [ ] EtherAudio Settings: Clock role **Automatic**; Delay at the
      receiving device 5 ms (`etheraudio latency playout 5`).
- [ ] Clock. Within about 30 seconds the routing page's clock pill says
      "Clock: locked to network leader" and there is no amber clock banner,
      or only "Following the network clock leader, but no delay measurement
      yet" (some Dante leaders never answer; audio still stays in step).
      Then:

  ```bash
  etheraudio status | tee ~/Desktop/ea-dante-clock.txt
  ```

  Pass: the clock is a follower and locked, the leader address is the
  Dante leader's, and "delay requests sent" grows. "clock steps" is
  normally **1**: the Dante leader's time is never within 1 ms of this
  Mac's own, so EtherAudio steps its clock once when it first locks.
  Write the number down; it must not grow after this. Record whether
  "delay replies" and "delay measurements" stay at 0.
- [ ] EtherAudio to Dante at 5 ms: subscribe the card's inputs to an
      EtherAudio send in Dante Controller and play music for 5 minutes.
      Pass: clean, no static, no dropout. If not, stop here and send the
      files listed at the end of this section; 2 ms will not do better.
- [ ] EtherAudio to Dante at 2 ms: set the card's latency to **2 ms** and
      EtherAudio's Delay at the receiving device to 2 ms (`etheraudio
      latency playout 2`). Play music for **20 minutes**. Pass: clean the
      whole time, no static, no dropout. Afterwards, `etheraudio status`:
      "clock steps" the same number as written down above (no step after
      the first lock) and "sent late" not shown (or only a handful).
- [ ] Latency margin: set the card's latency to **1 ms** for 5 minutes.
      Record whether it stays clean. This is untested, and the result
      decides what docs/NETWORK-SETUP.md says about 1 ms. Then put the
      card back to 2 ms if the 2 ms run passed, else 5 ms.
- [ ] Dante to EtherAudio: an AES67 multicast flow from the card, routed
      to 2 inputs, receive buffer 5 ms, 10 minutes. Pass: clean, the route
      stays "Receiving" with no "arrives too late or too early" warning.
- [ ] Warnings show and clear. Each takes a minute; check the routing page
      banner, Settings > Clock and the menu bar menu ("Clock warning: ...")
      every time:
  - Clock role "Always lead (only when every device is EtherAudio)": the
    banner says "Another clock leader is on the network. Set Clock role to
    Automatic." Set it back to Automatic: the banner goes away.
  - Unplug the Dante leader's cable for 10 seconds: "The network clock
    leader stopped sending time messages." Plug it back: EtherAudio locks
    again by itself and the banner clears. Record whether the audio came
    back without touching anything.
- [ ] Dante Virtual Soundcard on the same Mac: start DVS, then restart only
      the EtherAudio engine
      (`sudo launchctl kickstart -k system/org.fnlm.etheraudio.engine`).
      Pass: EtherAudio still locks to the Dante leader (the "no delay
      measurement yet" warning may show: DVS opened the ports first and
      may get the leader's unicast answers), **and** Dante Controller
      still shows DVS as synced to the leader (Clock Status tab), so
      EtherAudio does not disturb DVS. Leave the config setting
      `ptp.unicast_replies` off (the default) for this. If instead the
      banner says "PTP is off: UDP port 319 is in use by another program",
      record that, quit DVS, and check that EtherAudio locks within about
      10 seconds without a restart.
- [ ] If anything above failed: send `~/Desktop/ea-dante-clock.txt`, the
      output of `curl -s http://127.0.0.1:47800/api/v1/status` taken right
      at a dropout, and `/Library/Logs/EtherAudio/etheraudiod.log`.

### A8d. Clock simulator acceptance run (Mac mini alone, about 45 minutes)

This proves the clock fixes without Dante gear. `tools/ptp-leader-sim`
plays a Dante-like clock leader whose clock runs 20 ppm fast or slow
against the Mac, and it measures when EtherAudio's audio packets arrive.
Everything runs on loopback with test ports, a test API port (47861) and a
throw-away config, so the installed EtherAudio keeps running untouched.
Do not run the simulator on 319/320 or on a real network interface.

- [ ] Build once:

  ```bash
  cargo build --release -p ea-engine -p ptp-leader-sim
  ```

- [ ] Four runs of 10 minutes each (`tools/ptp-leader-sim/acceptance-run.sh
      RESP PPM`). `none` is the Dante leader that never answers delay
      requests; `unicast` is the leader whose answers Dante Virtual
      Soundcard could take (here the engine opens the ports first, so it
      gets them). The simulated leader's time starts 250 ms away from the
      Mac's own, as a real Dante leader's does, so the engine steps its
      clock once when it first locks:

  ```bash
  for run in "multicast 20" "multicast -20" "unicast 20" "none -20"; do
    tools/ptp-leader-sim/acceptance-run.sh $run 600 | tee -a ~/Desktop/ea-acceptance.txt
  done
  ```

  Each run prints a report every minute, a "final:" report, then the
  engine's own counts and log lines. Pass, for each run:
  - final report: `role "follower" locked true` and `epoch changes 0`;
  - `offset` within plus or minus 100,000 ns (100 µs); with `none`, the
    warning "Following the network clock leader, but no delay measurement
    yet" is expected, with the others no warning;
  - send age p50 and p99 between 0.25 and 0.6 ms;
  - `engine: sent late 0, clock steps 1`, and the "engine log:" lines
    show exactly one "ptp: stepping clock" and one "clock: stepped" line
    (by about 250 ms, the first lock, within the first 15 seconds) and no
    other;
  - late at 2 ms and at 3 ms: each under 0.1%. The simulator's own
    receiver is not a real-time thread, so on a Mac doing other work a few
    single packets can arrive late at the simulator (a large "max") while
    the engine reports "sent late 0". A late fraction that grows from one
    minute's report to the next is a failure.

  Measured on the Mac mini (M4) with 45-second runs while building this
  checklist: `none 20` p50 0.4 ms, p99 0.4 ms, late at 2 ms 0.01%;
  `unicast -20` p50 0.3, p99 0.4, late at 2 ms 0.02% (single packets up
  to 7.8 ms late at the simulator); `multicast 20` (30 s) p50 0.3, p99 0.4,
  max 0.68 ms, nothing late, sent late 0. All locked with no clock
  steps (those runs started the leader at the Mac's own time; the
  250 ms start and its one step were added afterwards and are covered by
  the engine test `one_step_at_first_lock_then_none`).
- [ ] A short run while the Mac is busy (for example during the A8 load
      test or a big Xcode build): `tools/ptp-leader-sim/acceptance-run.sh
      multicast 20 120`. Record the late percentages at 1 and 2 ms.

### A10. Network protection (new in 0.0.2-alpha.5, about 1 hour, needs sudo)

Run this on the installed engine (it runs as root, which the IGMP
sockets need), wired, after A2 installed 0.0.2-alpha.6. `en0` below is
the Mac mini's built-in port; on a MacBook use the adapter's name
(`etheraudio interface`). tcpdump shows only what this Mac sends and
receives. Keep the output: add `| tee -a ~/Desktop/ea-network.txt` to the
`etheraudio` and `tcpdump` commands below, or paste it into that file.

A10.1 Network check

- [ ] `etheraudio network`. Pass: the Adapter line names the port
      (Mac mini: "Built-in Ethernet", Broadcom; a USB adapter: its maker,
      model and USB speed, and how many hubs are in between); Link "1000
      Mbit/s, full duplex, MTU 1500"; Querier and Refresh lines in plain
      words; Markings "aes67"; Firewall matches System Settings, Network,
      Firewall; Findings sorted worst first, each with a fix.
- [ ] `etheraudio --json network | grep -E '"raw_socket"|"router_alert"'`.
      Pass: `"raw_socket": "ok"` and `"router_alert": true`. If it says
      "unavailable", copy the `raw_socket_error` line: the querier and the
      refresh cannot work on this Mac.
- [ ] The routing page, Status tab, Network check card shows the same
      facts and findings. `etheraudio status` has a "Network: querier ...,
      refresh ..., markings aes67" line.
- [ ] Firewall: turn the macOS firewall on (System Settings, Network,
      Firewall). Within a minute (open the Status tab, or run `etheraudio
      network`) the Firewall line says "on", and because this alpha is
      not signed with a developer certificate, a "Network warning: The
      macOS firewall is on and may block EtherAudio..." line appears (the
      routing page banner, the menu bar menu and `etheraudio status`).
      Record whether audio from the X-DANTE still arrives and whether
      macOS asked anything. Then in Options add etheraudiod (in
      /Library/Application Support/EtherAudio) with **Allow incoming
      connections**: within a minute the line says "on, allows
      EtherAudio" and the warning clears. In Options turn on **Block all incoming connections**: within a
      minute an amber network banner appears in the routing page, the
      Network pill turns amber, the menu bar menu shows a "Network
      warning: The macOS firewall blocks all incoming connections..."
      line and `etheraudio status` a "Network warning:" line. Turn the
      option and the firewall back to how they were: the warnings clear
      within about a minute.

A10.2 Querier and refresh in a capture

Have audio running: a send enabled (EtherAudio sends multicast) or a
route receiving a multicast source.

- [ ] Network **with** a querier (the switch's querier on, or a router
      that queries):

  ```bash
  sudo tcpdump -i en0 -n -v igmp -c 40
  ```

  Pass: queries from the switch's address arrive (`igmp query v2` or
  `v3`), and none come from this Mac's address. `etheraudio network`:
  Querier "Another IGMP querier is active: ...", Refresh "Not needed".
  Reports from this Mac (answers to the switch, sent by macOS) are normal.
- [ ] Network **without** a querier (on the GS908E: IGMP snooping on, no
      querier; or turn the switch's querier off). Restart the engine so it
      listens afresh, and delete the remembered sighting of the switch's
      querier first, or EtherAudio stays off for 24 hours on purpose:

  ```bash
  sudo rm -f "/Library/Application Support/EtherAudio/network-state.json"; sudo launchctl kickstart -k system/org.fnlm.etheraudio.engine
  ```

  ```bash
  sudo tcpdump -i en0 -n -v igmp
  ```

  Pass, within about 2 minutes 30 seconds: two `igmp query v2` from this
  Mac's address to 224.0.0.1, 15 s apart, then one every 60 s; each shows
  `ttl 1` and `options (RA)` (Router Alert). About 11 s after each query,
  `igmp v2 report` from this Mac for each group it receives (239.69.x.x),
  224.0.1.129 (clock) and 239.255.255.255 (announcements). There is never
  an `igmp leave`. `etheraudio network`: Querier "No other IGMP querier
  was heard. EtherAudio is the backup querier", Refresh active. Stop
  tcpdump with Ctrl-C.
- [ ] `etheraudio network querier off`: the queries stop at once (no new
      query from this Mac for 2 minutes); the reports go on every 60 s.
      `etheraudio network querier auto` brings the queries back after the
      listen time.
- [ ] Turn the switch's querier back on. Pass: if the switch's address
      is lower than the Mac's, EtherAudio stops querying at its first
      query; if it is higher, the switch stops querying instead (the
      usual IGMP rule). Record which happened. Either way there is
      exactly one querier.
- [ ] The snooping test that matters (GS908E, X-DANTE in AES67 mode, as
      in A8c; switch querier off, snooping on, Block Unknown Multicast
      off): route a Dante flow to EtherAudio and play for 15 minutes.
      Pass: it never stops. Then `etheraudio network querier off` and
      `etheraudio network refresh off` and play 10 more minutes: record
      whether it stops (and after how long), and whether the network
      check then shows "Audio from ... stopped ... after it started ...
      That may be a switch that forgets multicast". Turn both back on
      (`querier auto`, `refresh on`): it plays again within about 2
      minutes. If the stream never stops with both off, this switch keeps
      memberships without a querier; record that.

A10.3 Priority markings in a capture

- [ ] Audio, default markings (a send to 239.69.x.x running):

  ```bash
  sudo tcpdump -i en0 -n -v -c 5 'udp and src host '"$(ipconfig getifaddr en0)"' and dst net 239.69.0.0/16'
  ```

  Pass: each line shows `tos 0x88`.
- [ ] `etheraudio network qos dante`, then the same capture. Pass: `tos
      0xb8`, with no restart and no dropout heard.
- [ ] Clock packets from this Mac (as follower it sends delay requests on
      port 319):

  ```bash
  sudo tcpdump -i en0 -n -v -c 6 'src host '"$(ipconfig getifaddr en0)"' and (udp port 319 or udp port 320)'
  ```

  Pass: `tos 0xb8`. Then `etheraudio network qos dante_cs7` and capture
  again: port 319 shows `tos 0xe0`, port 320 (if any) `tos 0xb8`.
- [ ] What the Dante device itself marks (with the X-DANTE in the A8c
      setup): `sudo tcpdump -i en0 -n -v -c 10 'src host X.X.X.X'` with the
      card's address. Record the `tos` of its audio (port 5004 or its
      flow's port) and of its clock packets (319 and 320), and the card's
      Dante firmware version (Dante Controller, Device View, Status). Audio
      `0x88` with clock `0xb8` (Dante firmware 4.x) matches `aes67`; audio
      `0xb8` with clock `0xe0` (3.x) matches `dante_cs7`. No documented
      Dante firmware sends what `dante` does (all `0xb8`).
- [ ] Set the markings back: `etheraudio network qos aes67` (or keep the
      profile that matches, if the switch is set up for Dante).

### A9. Results

Copy this table into your reply and fill it in.

| Item | Result (passed / failed / measured) | Notes |
| --- | --- | --- |
| A1 tests, load test numbers | | |
| A1 driver build, warnings as errors, libASPL warnings | | |
| A2 upgrade: send kept, loop route Receiving | | |
| A2b upgrade over the old-identifier build: old daemon, plist and receipt gone; settings, window frame, collapse choices and Open at Login kept | | |
| A2b apps had to choose EtherAudio again (which); device counts right after the install | | |
| A2b login items: EtherAudio entries before/after, old item still in sfltool, manual step needed, routing window opened at login | | |
| A2c clean slate over alpha.5 and over an old-identifier build: one engine from the installed path, one app from /Applications, no .localized, one plist, one receipt, install.log "everything is in place", settings kept, other copies named | | |
| A3 icons (device, app: braid on midnight, rounded, no side bars; menu bar light/dark), menu | | |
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
| A8c Dante: switch model and IGMP / Block Unknown Multicast / EEE settings; card firmware; clock leader | | |
| A8c Dante: clock locked, delay replies and measurements (0 or growing), clock steps at lock (normally 1) and after 20 minutes (unchanged) | | |
| A8c Dante: latency found on the card; 5 minutes at 5 ms clean; 20 minutes at 2 ms clean; 1 ms clean? | | |
| A8c Dante to EtherAudio 10 minutes; warnings show and clear; DVS on the same Mac | | |
| A8d simulator: epoch changes, offset, send age p50/p99, late at 2 and 3 ms, per run | | |
| A10.1 network check: adapter, link, firewall lines right; raw_socket ok; firewall warning shows and clears (banner, menu, status) | | |
| A10.2 with a querier: none from this Mac; without: queries with ttl 1 and RA, reports, no leave; querier off stops them | | |
| A10.2 switch querier back on: who stopped (EtherAudio or the switch) | | |
| A10.2 GS908E: stream with querier auto 15 min clean; with querier and refresh off, stopped after (time) or never | | |
| A10.3 markings: audio 0x88, then 0xb8 with dante; clock 0xb8, 0xe0 on 319 with dante_cs7; what the X-DANTE marks (audio, 319, 320) | | |

Send back with the table: `~/Desktop/ea-cmake.log`,
`~/Desktop/ea-driver-build.log`, `~/Desktop/ea-dante-streams.json`,
`~/Desktop/ea-sample-32x32.txt` (and `~/Desktop/ea-32x32.trace` if you
recorded one), `~/Desktop/ea-dante-clock.txt`, `~/Desktop/ea-acceptance.txt`,
`~/Desktop/ea-network.txt`, `~/Desktop/ea-upgrade.txt`,
`~/Desktop/ea-btm-before.txt` and `~/Desktop/ea-btm-after.txt`,
and the section B9 files (status JSON, driver log, engine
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
sudo launchctl kickstart -k system/org.fnlm.etheraudio.engine
```

```bash
sudo launchctl print system/org.fnlm.etheraudio.engine | grep -E "state|pid"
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
  sudo launchctl print system/org.fnlm.etheraudio.engine | grep -E "state|pid"
  ```

  Pass: `state = running` and a pid.

- [ ] The engine answers:

  ```bash
  curl -s http://127.0.0.1:47800/api/v1/status
  ```

  Pass: JSON that includes `"version":"` and the version you built
  (0.0.1, or 0.0.2-alpha.6 for the 0.0.2 branch). If it fails: send
  `/Library/Logs/EtherAudio/etheraudiod.log`.

- [ ] The command-line tool (installed by the step above and by the
      installer; do not build or copy it by hand, which would replace the
      signed copy):

  ```bash
  which etheraudio && etheraudio status
  ```

  Pass: `/usr/local/bin/etheraudio`, then the status. If `which` prints
  nothing: send the output of `ls -l /usr/local/bin` and
  `pkgutil --files org.fnlm.etheraudio.pkg | grep etheraudio$`.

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
  log show --last 10m --info --predicate 'subsystem == "org.fnlm.etheraudio.driver"'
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
  sudo launchctl kickstart -k system/org.fnlm.etheraudio.engine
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
log show --last 1h --info --predicate 'subsystem == "org.fnlm.etheraudio.driver"' > ~/Desktop/ea-driver.log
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
