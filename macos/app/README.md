<!--
  This Source Code Form is subject to the terms of the Mozilla Public
  License, v. 2.0. If a copy of the MPL was not distributed with this
  file, You can obtain one at https://mozilla.org/MPL/2.0/.
-->

# EtherAudio.app (menu bar app)

The menu bar companion of the EtherAudio engine (`docs/SPEC.md` section 10).
It shows the engine status and opens the routing web UI. It does not process
audio. The engine (`etheraudiod`) and the HAL driver keep running when the app
is closed.

- Swift 5.9+, AppKit and WebKit only. No third-party packages and no Xcode
  project: `build-app.sh` compiles with `swiftc`.
- macOS 15.0 or later, universal binary (arm64 + x86_64).
- Bundle id `org.fnlm.etheraudio.app`, version `0.0.2-alpha.5` (the
  workspace version; `CFBundleVersion` `0.0.2`), `LSUIElement` (no Dock
  icon), installed as `/Applications/EtherAudio.app`. App icon from
  `EtherAudio-Icon-Package/EtherAudio.icon`, compiled by `build-app.sh` with
  `actool` into `Assets.car` and `AppIcon.icns` (with only the command line
  tools: `AppIcon.icns` from the icon set with `iconutil`).

## What it does

- Runs once per user. If another copy of EtherAudio.app (same bundle id,
  any folder) is already running, a newly opened copy switches to it (the
  running copy opens its routing window) and quits, so a build folder copy
  such as `~/etheraudio/dist/root/Applications/EtherAudio.app` never adds a
  second menu bar icon. Of two copies started at the same moment, the one
  launched first stays (`SingleInstancePolicy.swift`). A copy that macOS
  starts as a login item while another runs quits without opening the
  routing window.
- On its first launch after the identifier rename of 0.0.2-alpha.5, moves
  its preferences and the routing page's saved data from the bundle id it
  had before, once (`LegacyMigration.swift`, docs/SPEC.md 11).
- Adds a status item with the brand's braid as a template image
  (`Resources/StatusIconTemplate.png` and `@2x`, made by
  `Resources/make-icons.py`; it follows light/dark menu bars), or the
  `infinity` SF Symbol if those files are missing. The icon changes to
  `exclamationmark.triangle` when the engine is unreachable or stopped, when
  it reports an `interface_error` (loopback fallback, configured interface
  missing; shown as a "Network problem:" line), or when a stream reports an
  `error` (its socket could not be created; one menu line per stream). The
  driver state alone never shows a warning. When nothing answers on the API
  port the first menu line reads "Engine not running (check Login Items >
  Allow in the Background)" (see "The engine and Allow in the Background"
  below); when the engine answers badly or too slowly it reads "Engine: not
  reachable" with the reason. The driver refreshes its
  heartbeat at least once a second while it is connected to the engine, and
  on every IO cycle while an app plays or records. The menu shows
  "Driver: running" during IO, "Driver: idle" when connected with no app
  using it, and "Driver: not loaded" when the engine has no live driver.
- Polls `GET http://127.0.0.1:47800/api/v1/status` every 2 s while the menu
  or the routing window is open (and at once when the menu opens), and every
  10 s otherwise, which is enough to keep the menu bar icon current.
  Requests and decoding run on a utility-QoS queue (efficiency cores); the
  menu is updated on the main thread with the finished result, so it never
  blocks.
- Menu:
  - status lines: engine state, version and uptime; PTP clock role, lock,
    grandmaster and offset; driver connection and IO; network interface and
    IP; `Device: 64 outputs, 64 inputs` ("(restarting…)" during a size
    change); `Receive buffer: 5 ms (apps see 6.0 ms in, 6.0 ms out)`;
    sending; `Routes: 22 receiving, 2 waiting for source` (other states only
    when nonzero); "Routing is locked"; a warning when another Mac uses this
    Mac's identity; "Audio device has not picked up the change" when Core
    Audio has been out of step with the engine for 15 s
  - **Open Routing…** (Cmd-R): a window with a `WKWebView` showing
    `http://127.0.0.1:47800/`. Links to other hosts open in the default
    browser. If the engine is down, the window shows a Retry page.
  - **Send from this Mac…**: the routing window on the Send tab.
  - **Lock Routing** (check mark): `PUT /api/v1/lock`.
  - **Presets**: one item per preset (a dry run first: "Load preset Sunday?
    3 routes change."), and **Save Current Routing as Preset…** (asks before
    replacing an existing preset).
  - **Device Channels**: 2 x 2 to 256 x 256 (check mark on the current size;
    the title says "custom: 128 x 32" for other sizes), **Custom…** opens
    Settings. Asks before changing; if routes or sends use channels that
    would disappear, a second alert offers to remove them.
  - **Receive Buffer**: 3, 5 (default), 10, 20, 50 ms, with the trade-off
    note, **Custom…** opens Settings. No confirmation (a short dropout).
  - **Restart Core Audio…**: explains, then runs `killall coreaudiod` with an
    administrator prompt (`NSAppleScript`).
  - **Open in Browser**: the same UI in the default browser.
  - **Open Audio MIDI Setup**
  - **View Log**: `/Library/Logs/EtherAudio/etheraudiod.log` in Console.
  - **Open at Login** (check mark): see below. Greyed out, with the title
    "Open at Login (only from /Applications/EtherAudio.app)", in any copy
    outside `/Applications`.
  - **About EtherAudio**: the standard About panel with the app icon.
  - **Quit EtherAudio**
- Errors from the engine (for example "Routing is locked…") are shown
  verbatim in an alert. API calls send `Content-Type: application/json` and
  no `Origin` header.
- `Info.plist` sets `NSAppTransportSecurity` → `NSAllowsLocalNetworking`, so
  plain HTTP to 127.0.0.1 is allowed.

## Layout

| File | Purpose |
| --- | --- |
| `Sources/EtherAudioApp.swift` | `@main` entry point; accessory activation policy |
| `Sources/AppDelegate.swift` | status item, menu, actions, hidden main menu (Edit/Window shortcuts) |
| `Sources/StatusClient.swift` | status poller (2 s while open, 10 s in the background), URLSession on a utility queue, result → main thread |
| `Sources/StatusModels.swift` | Codable models for `/api/v1/status` (SPEC 7), lenient decoding |
| `Sources/StatusPresenter.swift` | pure status → menu text/icon mapping (unit tested) |
| `Sources/RoutingWindowController.swift` | routing window with `WKWebView` |
| `Sources/SystemActions.swift` | open Audio MIDI Setup, the log file, the browser; Restart Core Audio; About panel; alerts |
| `Sources/APIClient.swift` | API calls for the control menus (lock, presets, channels, receive buffer), request bodies and answers (unit tested) |
| `Sources/MenuModel.swift` | pure logic of the control menus: presets, check marks, alert texts, the 15 s sync watch (unit tested) |
| `Sources/LoginItemController.swift`, `LoginItemPolicy.swift` | Open at Login (SMAppService); the policy is unit tested |
| `Sources/LegacyMigration.swift` | one-time move of preferences and routing window data from the bundle id before the rename; unit tested |
| `Sources/SingleInstanceGuard.swift`, `SingleInstancePolicy.swift` | one copy at a time (NSRunningApplication); the policy is unit tested |
| `Resources/` | menu bar template images and `make-icons.py` |
| `Tests/fixtures/`, `Tests/capture-fixtures.sh`, `Tests/capture-clock-fixture.sh`, `Tests/capture-network-fixture.sh` | JSON captured from a real engine, decoded by the tests; the scripts refresh it (the second one the clock warning capture, on loopback with test PTP ports; the third one a network check warning, a loopback stream that stops) |
| `Info.plist` | bundle metadata |
| `build-app.sh` | builds `EtherAudio.app` |
| `make-readme-icon.sh` | makes `docs/images/app-icon-256.png`, the rounded README icon, from actool's `AppIcon.icns` (run by hand when the icon package changes; Xcode 26 or later) |
| `Tests/main.swift`, `run-tests.sh` | unit tests for the Foundation-only code (`run-tests.sh` also checks for em dashes and runs `Tests/test_icons.py`) |

## Build

Requires the Xcode command line tools (`xcode-select --install`), which
provide `swiftc`, `lipo`, `plutil` and `codesign`.

```sh
macos/app/build-app.sh                  # universal, release, ad-hoc signed
macos/app/build-app.sh --arch arm64     # one architecture (faster)
macos/app/build-app.sh --debug          # -Onone -g
macos/app/build-app.sh --output /tmp/x  # put EtherAudio.app elsewhere
macos/app/build-app.sh --no-sign        # used by macos/packaging/build.sh
```

The result is `macos/app/build.noindex/EtherAudio.app`. Each slice is compiled with
`swiftc -parse-as-library -target <arch>-apple-macos15.0`, then merged with
`lipo`.

The release package (`macos/packaging/build.sh`) builds the app the same way
and signs it together with the engine and driver.

## Run

```sh
open macos/app/build.noindex/EtherAudio.app
# or, to see stdout/stderr:
macos/app/build.noindex/EtherAudio.app/Contents/MacOS/EtherAudio
```

Without a running engine the icon shows a warning triangle and the menu says
"Engine not running (check Login Items > Allow in the Background)". To run
an engine by hand for UI work:

```sh
cargo run -p ea-engine --bin etheraudiod -- --no-ptp
```

(The driver only connects to an engine started by launchd; see
`macos/packaging/install-dev.sh`.)

A build folder copy does not run next to the installed one: if
`/Applications/EtherAudio.app` is running, opening the build copy only
brings up the installed copy's routing window. Quit EtherAudio from its menu
first to try a build. Its **Open at Login** item is greyed out (see Notes).

## Tests

```sh
macos/app/run-tests.sh
```

Compiles the Foundation-only sources (`StatusModels.swift`,
`StatusPresenter.swift`, `StatusClient.swift`, `LoginItemPolicy.swift`,
`SingleInstancePolicy.swift`, `MenuModel.swift`, `APIClient.swift`) and
`Tests/main.swift` into a small test executable (no XCTest needed). It
also works on Linux with a swift.org toolchain (`SWIFTC=/path/to/swiftc`).
The AppKit/WebKit files need macOS to compile.

## Notes

- The status models decode leniently: unknown or missing fields fall back to
  defaults, and `engine_state` is accepted as a number (0 stopped, 1 running
  free-run, 2 running PTP-locked) or a string.
- The app keeps no state of its own except the routing window frame (user
  defaults, key `NSWindow Frame EtherAudioRoutingWindow`) and the Open at
  Login flag below.
- Open at Login: on its first launch from `/Applications/EtherAudio.app`
  (the installer launches it once for the logged-in user) the app registers
  itself as a login item with `SMAppService.mainApp` (ServiceManagement,
  macOS 13+), so the menu bar icon comes back after a reboot or logout. It
  records this in user defaults (key `LoginItemDefaultApplied`) and never
  registers again on its own, so turning **Open at Login** off in the menu,
  or turning EtherAudio off in System Settings → General → Login Items,
  sticks. If macOS needs approval, the menu item shows a dash and opens
  that Login Items page. Login items are per user: other accounts on the
  Mac get one the first time they open the app themselves.
- Only `/Applications/EtherAudio.app` ever registers. `SMAppService.mainApp`
  registers the bundle that is running, so a copy in a build folder that
  registered would be the one macOS starts at login (0.0.1 allowed that from
  the menu; the Mac mini test found a copy running from
  `~/etheraudio/dist/root/Applications`). Every other copy shows the menu
  item greyed out as "Open at Login (only from /Applications/EtherAudio.app)"
  and never calls `register()` or `unregister()`. Each registration stores
  the registering copy's path (key `LoginItemRegisteredPath`). When the
  installed copy starts and finds the login item on but registered by
  another copy, or with no path stored (every build before 0.0.2), it
  unregisters and registers again from `/Applications`, once. If that
  second registration fails, the next launch tries again.
- The engine and Allow in the Background: macOS lists the engine,
  `etheraudiod`, under System Settings → General → Login Items (Login Items
  & Extensions on some macOS versions), in the list headed Allow in the
  Background (Background App Activity on newer versions). Keep it switched
  on. If it is off, launchd does not run the engine: the EtherAudio device
  stays in Audio MIDI Setup but is silent and sends nothing, and the menu
  says "Engine not running (check Login Items > Allow in the Background)".
  Switch it back on; if the menu does not show the engine running within
  about 10 seconds, run
  `sudo launchctl kickstart -k system/org.fnlm.etheraudio.engine`.
  EtherAudio (this app) is listed on the same page under Open at Login.
  0.0.1 had no app icon, so its entries show a blank icon; 0.0.2 has
  `AppIcon.icns`.
- `uninstall.sh` runs as root and cannot remove a user's login item, but
  once the app is deleted the entry has nothing to launch and does nothing;
  it can be removed under System Settings → General → Login Items.
  `uninstall.sh --purge` also deletes the app's user defaults (including
  `LoginItemDefaultApplied`) of the user logged in at the console, so a
  later reinstall registers the login item again. Without `--purge`, or for
  other accounts, the flag stays and a reinstall does not register again:
  turn on **Open at Login** in the menu.
- Upgrading from the first 0.0.1 alpha build: that build's README said to
  add EtherAudio under System Settings → General → Login Items by hand. Such
  an entry is most likely separate from the `SMAppService.mainApp` item the
  app now registers (not yet checked on a Mac), and the **Open at Login**
  menu item only controls the latter, so remove the hand-added entry in
  System Settings; otherwise EtherAudio may be listed twice and keep opening
  at login after Open at Login is turned off.
