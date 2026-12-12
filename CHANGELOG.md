# Changelog

Versions follow `MAJOR.MINOR.PATCH` with `-alpha.N` or `-beta.N` for pre-releases. `main` holds the latest tested release; development happens on version branches.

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
