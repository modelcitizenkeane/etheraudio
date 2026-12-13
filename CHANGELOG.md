# Changelog

Versions follow `MAJOR.MINOR.PATCH` with `-alpha.N` or `-beta.N` for pre-releases. `main` holds the latest tested release; development happens on version branches.

## 0.0.2-alpha.2 (development alpha, branch `v0.0.2`)

First 0.0.2 build after real Mac testing (Mac mini, M4, macOS 27.0.1). Not for service machines.

Tested on the Mac (0.0.2-alpha.1, Part A of docs/FIRST-MAC-TEST.md):
- Driver builds with the macOS 27 SDK under warnings-as-errors, zero warnings; ctest 3/3. App 984 checks, icons 53, packaging tests all pass.
- Upgrade over 0.0.1 migrated 4 sends and 32 routes with names and addresses intact; driver connected and in sync; audio region locked in RAM.
- Channel counts change without restarting Core Audio (128 x 32 in 2.2 s, 64 x 64 in 4.7 s). Receive buffer changes the latency Core Audio reports. 32-channel group routing 1:1, fan-out, appending channels, presets and the routing lock all work.
- Stress: 1,024 channels each way across 4 engines with 0 lost / 0 late; 64 x 64 clean with every core busy; 55,449 API requests with no server error; 17 kinds of malformed packet handled; 50 channel-count changes all resynced in under 3.4 s.
- CPU at 64 x 64 on an idle M4: 20 to 25% of one core (about 28% less than 0.0.1 under the same load, still about 3 times the target). Most of it is waking idle cores 1,000+ times a second; on a busy Mac the same load measured 6.2%.

Changed since alpha.1:
- New setting `allow_local_listeners` (default off): multicast loopback on every send, so other audio apps on the same Mac can receive EtherAudio's streams. macOS delivers multicast to other local processes only this way. Fixes the two-engine test on macOS.
- The load test measures engine CPU on macOS.
- Checklist A8: read lost/late before running `sample`, which itself causes late packets.

Added after the alpha.2 build (branch `packaging-dmg`; in the next 0.0.2 build):
- Download disk image `EtherAudio-<version>.dmg`, made by `build.sh` after the pkg (`--no-dmg` to skip). Volume "EtherAudio <version>" with the brand app icon. It holds the pkg (still the installer), a Read Me (install, getting past Gatekeeper while builds are not notarized, left out of a notarized build, uninstall), "Uninstall EtherAudio" (double-click: says what it removes, asks first, then runs the uninstaller with sudo; when only settings and logs from an earlier uninstall are left, it offers to delete those) and the license. Compressed (ULFO), checked with `hdiutil verify`. A failing `hdiutil` step shows its reason; `build.sh` deletes the old disk image with the old pkg.
- With a real `SIGN_ID` the disk image is signed; with `NOTARY_PROFILE` the pkg is notarized and stapled first, then the disk image, and `build.sh` stops unless Gatekeeper (`spctl`) accepts the pkg, the disk image and the pkg on the disk image as notarized Developer ID.
- `uninstall.sh` keeps its installed copy when it keeps the settings or logs (so `--purge` can delete them later), does not restart Core Audio when only those were left, and has `--no-notes`.
- The installer has a welcome page (what gets installed, Core Audio restarts and sound stops for a moment) and a conclusion page (where the menu bar icon is, how to uninstall), with the brand icon at the bottom left.
- Tests: `test-dmg.sh` (builds and checks test disk images on macOS, skips elsewhere), `test-installer-pages.sh` and `test-uninstall-flows.sh`.

Known, planned for 0.0.3: fewer wake-ups (CPU target), heavy routing churn disturbing other streams, memory growth under churn, lost counter inflated by a misbehaving sender, a list view as an alternative to the grid, and a per-minute late-packet history (routing page, `etheraudio status`, API) so periodic spikes from power saving or a weak network adapter show as a pattern.

New doc: `docs/NETWORK-SETUP.md`, network setup for church audio (adapter, switch settings, clock rules for Dante cards, symptom table).

## 0.0.2-alpha.1 (development alpha, branch `v0.0.2`)

Ready for testing on a Mac (docs/FIRST-MAC-TEST.md, Part A). Not for service machines. Built and tested on Linux only so far; the driver and the menu bar app have not yet run on a Mac in this version.

Routing (Dante Controller style):
- Sends: any set of device outputs under one name, any size. The engine packs them into AES67 streams of up to 8 channels (Dante's limit and the 1500-byte MTU), with stream names that use the place range ("Stage Mix 9-16"). Removing an output leaves a silent place, adding one appends, so no channel ever moves to another stream or position by itself; `compact` and `fill` do that only on request. Channels per stream (1 to 8), per-stream address, port and name can be set. Stream addresses, ports and session ids are stored and never reused.
- Receive matrix: any network source channel to any device input, fan-out allowed, one source per input. Whole devices route 1:1 in one action (a 32-channel console announced as four 8-channel flows). Routes are kept by stable source identity and come back by themselves when the source returns, also after an IP change. This Mac's own sends are sources too (local loopback; multicast loop is on only while such a route exists).
- A remembered source that is not announced is subscribed at once, but only accepts packets from its remembered sender, size and SSRC.
- Route states: Receiving only when audio was written to the input in the last second; "Out of time" with the cause (receive buffer too small, different clock leader); per-device clock status.
- Device names and channel labels for every source (Dante `i=` labels included), named presets, a routing lock, undo that refuses to overwrite someone else's change (revision check), bandwidth shown everywhere with a confirmation for large sends or sends on Wi-Fi, and detection of two Macs with the same EtherAudio identity (cloned disks).
- 0.0.1 configs migrate automatically, including receive routes from 0.0.1 senders and this Mac's own loop. The old `/api/v1/tx` and `/api/v1/rx` endpoints answer 410 Gone.
- New routing page (matrix, send editor, settings) with the brand applied, CLI commands for all of it (`etheraudio send ...`, `route ...`, `preset ...`, `source ...`, `host ...`), and docs/ROUTING.md for volunteers.

Device and latency:
- Device size 1 to 256 outputs and inputs, set separately (default 64 x 64), from the routing page, CLI and menu bar app. The engine restarts itself and the driver reconfigures the Core Audio device (no reinstall, no Core Audio restart in the normal path); the driver remembers the last size and latency across reboots.
- The driver reports its real input and output latency to Core Audio and updates it on change. Receive buffer (`rx_latency_ms`, 0.25 to 100 ms, 3 ms minimum for EtherAudio and Dante sources) and playout delay settings.
- Silence at the start of playback is counted as `start_silence`, not as an underrun.

Performance and macOS behaviour:
- The engine locks the shared audio region in RAM (exactly its size: 8 MiB at 64 x 64), so memory pressure from video apps cannot page it out under a real-time thread; the driver does the same when the coreaudiod helper allows it. A failure is logged once and the engine continues.
- Non-real-time engine threads (SAP, API, network watch, heartbeat, Mach shared-memory server) run at the utility QoS class so macOS can put them on the efficiency cores; the send and receive threads keep their time-constraint policy.
- Send sockets are connected to their destination (no route lookup per packet); the network interface list is cached instead of being read from SystemConfiguration on every status request.
- The menu bar app polls every 2 s only while its menu or the routing window is open, otherwise every 10 s for the icon, on a utility-QoS queue.

Menu bar app and packaging:
- App icon (AppIcon.icns from the brand kit), audio device icon (DeviceIcon.icns), menu bar template image (SF Symbol `infinity` as fallback).
- Device Channels, Receive Buffer, Presets, Lock Routing and Restart Core Audio menus; status lines for device size, latency, routes and a not-in-sync warning.
- One copy at a time (a second copy hands over to the running one); only `/Applications/EtherAudio.app` registers Open at Login; "Engine not running (check Login Items > Allow in the Background)" when the engine is down.
- Version `0.0.2-alpha.1` everywhere (engine, CLI, API, routing page, app, driver, `EtherAudio-0.0.2-alpha.1.pkg`).
- Driver build has no third-party warnings; `EA_WARNINGS_AS_ERRORS` option.
- Tests: macOS fixes from the Mac mini run (POSIX shm page rounding, loopback aliases); the icon checks print a clear skip message when Pillow is missing (docs/BUILDING-macOS.md explains the venv).

## 0.0.1-alpha.1 (tag `v0.0.1-alpha.1`, branch `main`)

First alpha.
- Core Audio driver (64 x 64, 48 kHz) with Mach shared-memory link to the engine.
- `etheraudiod` engine: AES67 send and receive (L24/L16, 1 ms), PTPv2 follower and leader, SAP/SDP discovery, local HTTP API and web routing page.
- `etheraudio` command-line tool.
- Menu bar app with Open at Login.
- Installer scripts (pkg and developer install), uninstaller.
- Tested on a Mac mini (Apple silicon, macOS 27.0.1): all tests pass, driver loads, engine connects, loop audio with 0 lost and 0 late packets.
- Minimum macOS 15.
- Brand kit added (`EtherAudio-Brand-Kit/`).
