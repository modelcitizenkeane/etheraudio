# Changelog

Versions follow `MAJOR.MINOR.PATCH` with `-alpha.N` or `-beta.N` for pre-releases. `main` holds the latest tested release; development happens on version branches.

## 0.0.2 (development alpha, branch `v0.0.2`)

In progress. Planned:
- Channel-level routing like Dante Controller: send any set of outputs as a named group, packed into Dante-compatible streams of up to 8 channels automatically; receive with a crosspoint matrix, fan-out, bulk 1:1 routing, and automatic reconnect.
- Selectable channel counts, 1 to 256 each way, outputs and inputs set separately.
- The driver reports its real latency to Core Audio.
- Receive buffer setting in the routing page, CLI and menu bar app.
- Underrun counter ignores silence at playback start.
- Brand applied: app icon, driver icon, menu bar symbol, routing page.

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
