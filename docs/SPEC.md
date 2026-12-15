# EtherAudio 0.0.2 implementation spec

This file is the contract between components. Code must match it. If code and spec disagree, fix the code, or change the spec in the same commit and say why.

Version string everywhere: the workspace version, `0.0.2-alpha.6` on this development branch (1.1): Cargo workspace, `ea_core::VERSION`, driver `kVersion` and `CFBundleShortVersionString`, app `CFBundleShortVersionString`, package `EtherAudio-0.0.2-alpha.6.pkg`. Fields that only take numbers (CMake project version, `CFBundleVersion`) use the numeric part `0.0.2`. License: MPL-2.0 for everything in this repo except third-party code fetched at build time (libASPL, MIT). Every new source file starts with the MPL-2.0 header used by the existing files.

Text rule: no em dash (U+2014) in any user-facing text: web UI strings, CLI output, menu bar app strings, error messages returned by the API, docs/ROUTING.md. Use a hyphen, a colon or a new sentence. An empty value is shown as `-` or as words ("not set"). A test greps the UI, CLI and app sources for U+2014 (section 13).

## 1. Scope

0.0.1 (verified on a Mac mini, macOS 27.0.1): 64 x 64 virtual soundcard, AES67 send/receive with fixed 1..8 channel transmit streams and contiguous receive ranges, PTP follower/leader, SAP, local API and web UI, menu bar app, installer.

0.0.2 turns the routing into a Dante Controller style channel matrix that does more than Dante Virtual Soundcard plus Dante Controller, and makes the device size and latency settings real:

1. Channel-level routing (section 7.2 to 7.6, 12). Send any set of device outputs under one name; the engine packs them into AES67 streams of at most 8 channels and never moves a channel to another stream or position when the selection changes. Receive through a crosspoint matrix: any network source channel to any device input, fan-out allowed, one source per input, routes remembered by stable source identity and restored automatically when the source comes back. This Mac's own sends are sources too (local loopback). Whole devices (for example a 32-channel Dante console announced as four 8-channel flows) route 1:1 in one action.
2. Things Dante Controller has that a church relies on, done at least as well: device names and channel labels for every source (Dante sources included), per-device clock status, named routing presets, a routing lock, and an undo that never overwrites someone else's change (7.5, 7.8, 12).
3. Selectable channel counts (section 3.3, 9): outputs and inputs set separately, 1..256 each, default 64 x 64, end to end (config, API, web UI, CLI, menu bar app, engine, shared memory, Core Audio device). No reinstall and no Core Audio restart in the normal path: the engine restarts itself (a few seconds) and the driver reconfigures the device through the HAL configuration-change mechanism.
4. Reported latency (section 3.4, 9): the device reports its real input and output delay to Core Audio and updates it when the settings change.
5. Receive buffer setting (`rx_latency_ms`) in the web UI, CLI and menu bar app, with the physical minimum explained and diagnosed (3.4, 7.6).
6. Underrun counter split: silence at the start of a play timeline is counted as `start_silence`, not as an underrun (section 7.7).
7. Build cleanup: no third-party warnings in the driver build (section 9.6).
8. A routing UI a church volunteer can use (section 12), docs/ROUTING.md, and the EtherAudio icon package applied to the web UI, the menu bar app, the app icon and the audio device icon (12.9).
9. Network protection (*0.0.2-alpha.5*, section 7.9): a backup IGMP querier and a membership refresh so multicast audio keeps flowing through switches with IGMP snooping but no querier, a Dante priority markings profile, and a network check (adapter, link, querier, markings, firewall, clock and receive health) with plain-words fixes in the API, CLI, web UI and menu bar app.

Everything from 0.0.1 keeps working: Mach IPC, the play ring protocol (3.1), PTP, SAP, the API security checks (Host, Origin, Content-Type), interface selection and fallbacks, socket-failure handling.

### 1.1 Platform targets and priorities

| Platform | Minimum | Role |
| --- | --- | --- |
| macOS | 15.0 (Sequoia), universal build: Apple silicon and Intel | Primary. Every ministry computer. Audio and video machines: M1 Pro, 16 GB RAM (performance reference). At least 4 Intel Macs in other roles (Apple's last macOS for Intel is 26, so Intel tops out there). Test machine: Mac mini on macOS 27.0.1. |
| Windows | Windows 10 | Later phase. ASIO driver only (see the blueprint). |
| Linux | Ubuntu 24.04 LTS and its kernel | Later phase. Engine already runs there for tests; no audio device yet. |

Version policy: every macOS release from 15 through the newest is supported, because nobody can confirm which version each ministry Mac runs. Testing covers both ends: the newest (Mac mini on 27) and the floor (macOS 15, in a macOS virtual machine on the Mac mini if no physical Mac runs 15), plus one M1 Pro machine at whatever version it has.

Channel and rate policy: 64 x 64 is the default, not a ceiling. The church's production app opens as many channels as the device offers. Outputs and inputs are set separately, any whole number from 1 to 256 each way (2 x 2 for a laptop, 64 x 64 for the main board, 128 x 32 and so on). The device runs at 48 kHz only, the AES67 and Dante standard; the production app should run at 48 kHz so Core Audio never resamples. On the wire every stream carries at most 8 channels (Dante accepts at most 8 per AES67 flow, and 1 ms of L24 at 48 kHz fits about 10 channels in a 1500-byte MTU); EtherAudio hides this by packing (7.3).

Release marking (README): `main` holds the latest tested release and is tagged (`v0.0.1-alpha.1` today). Development builds say so everywhere a version appears: the 0.0.2 branch sets the workspace version to `0.0.2-alpha.6`, so `etheraudiod --version`, `etheraudio version`, `/api/v1/status` `version`, the routing page header, the menu bar app, the driver's `CFBundleShortVersionString` and the pkg name (`EtherAudio-0.0.2-alpha.6.pkg`) all show `0.0.2-alpha.6`. Tests compare against the workspace version (`env!("CARGO_PKG_VERSION")`), never a literal.

Priority order for 0.0.x: functional cohesion on macOS first. The device must always be present, survive sleep, wake, reboot, cable and network changes, coreaudiod restarts and engine restarts, and work cleanly with the church's own production app (which replaces ProPresenter, OBS and livestream audio). Interoperability with Dante and other AES67 gear stays in the protocol design and is tested after macOS cohesion.

Out of scope for 0.0.2: Windows, WAN profile, Opus, NMOS, redundancy, encryption, sample rates other than 48 kHz, adaptive resampling, remote API access (and therefore remote control of other Macs' routing; each Mac routes its own inputs), summing several sources into one input, per-subscription receive latency, live channel-count change without an engine restart (the design allows it later, 3.3).

### 1.2 Key decisions (and why)

| Decision | Why |
| --- | --- |
| A send is an ordered list of *places* (`slots`); stream k carries places 8(k-1)+1..8k. Removing a channel leaves a silent place; adding a channel always appends. An empty place is filled only when the user explicitly chooses to fill it (7.3). | Receivers (Dante included) subscribe by stream and channel position. Places never move and never silently change content, so a far-end console channel that was deliberately left patched never starts carrying a new signal by itself. Stream names use the full place range ("Stage Mix 9-16") so a growing last stream is never renamed. |
| Each part's SDP depends only on that part (its own places, labels and silent places) plus the send name and the Mac's network name (5.1). | Adding or removing channels at the end, or renaming one output, re-announces only the parts whose audio or labels changed. Dante subscriptions to untouched parts see byte-identical announcements. |
| Stream addresses, ports and session ids are stored per stream (part) and never recomputed. Send ids are never reused (a persistent counter), and the addresses of deleted streams are retired, not handed to the next new stream (7.1, 7.3). | SPEC 7 address-stability rule; Dante subscribes by address and session. A receiver still subscribed to a deleted send must hear silence, never a different send. |
| Routes are stored per input as (source key, source channel). Source keys are stable identities: `ea-<node_id>-<send id>` for EtherAudio Macs, an SDP-origin based key for other gear, with a name-based re-match after an IP change and an automatic re-key when a 0.0.1 sender upgrades. | Survives reboots, DHCP changes, restarts and the 0.0.1 to 0.0.2 upgrade. The node id is random per Mac and saved; duplicates from cloned disks are detected and reported (7.4). |
| The engine subscribes using the last-known SDP even while the source is not announced, but such a *stale* subscription only accepts packets from the remembered sender address, with the announced packet size, from one SSRC, and is not made at all while another sender announces the same address (7.6). | Audio resumes the moment packets arrive, without waiting up to 30 s for the next SAP announcement, and a reused multicast address can never put another device's audio (or misdecoded noise) on an input. |
| A route shows "Receiving" only when audio was actually written to the input in the last second. Packets that arrive but are thrown away as late or early show "Out of time" with the cause (buffer too small, different clock leader). Each device shows whether it follows the same PTP clock as this Mac. | The most common AES67/Dante failure is a clock problem; the matrix must never say "fine" while the input is silent. |
| Shared memory: one region per engine run, rings sized by the counts (stride = channel count), counts fixed for the region's life. A count change restarts the engine, which creates a new region; the driver remaps and reconfigures the Core Audio streams through `RequestDeviceConfigurationChange`. | No cross-process stride change while audio runs (the race-free choice). Memory scales with the counts (8 MiB at 64 x 64, 32 MiB at 256 x 256). The engine-restart and remap paths already exist and are tested. A later live change only has to create a new region in-process (3.3). |
| Latency: device latency 0, device safety offset 48 frames, input stream latency = receive buffer, output stream latency = the playout delay of the receiving device (setting, default 5 ms), all set through libASPL inside one HAL configuration change. Preferred channel layout and stereo pair are answered per direction by the device (9.3). | libASPL 3.1.2 has one device latency, one safety offset and one preferred layout for both scopes, but per-stream latency. AES67 receivers play a frame at its RTP timestamp plus their own latency, so the far end's latency is the real output delay; the time this Mac needs to put a packet on the wire is used up inside that budget, not added to it. |
| The driver remembers its last applied counts and latencies in the HAL plug-in storage (`aspl::Storage`), creates the device in `OnInitialize` with them, and writes what it currently applies into every region it maps (9.3). | The device appears with the right size at boot even before the engine runs, no format change happens at start-up, and the engine always knows whether Core Audio is in step. |
| Local loopback routing uses the normal receive path on our own multicast streams. | One code path; 0.0.1 verified 0 lost / 0 late on this loop. |
| Legacy `/api/v1/tx` and `/api/v1/rx` are removed (410 Gone); 0.0.1 configs migrate automatically, including receive routes from 0.0.1 senders and this Mac's own loop. | One routing model; no two ways to do the same thing; an upgrade never silences an input. |
| On the wire a send stays at most 8 channels per stream, whatever the send size; bandwidth is shown everywhere and large totals or large sends on Wi-Fi need a confirmation (7.3). | Dante interoperability and the 1500-byte MTU. Without IGMP snooping, multicast reaches every switch port; a one-click 256-channel send (about 310 Mbit/s) must never happen by accident. |

## 2. Repository layout and ownership

```
Cargo.toml                 workspace (version 0.0.2-alpha.6, 1.1)
EtherAudio-Icon-Package/   icon package (read-only for builders, 0.0.2-alpha.5; replaces EtherAudio-Brand-Kit/): brand-guide.md (usage rules for the app and how the build makes the icons), EtherAudio.icon/ (Icon Composer file: icon.json + Assets/braided-foreground.png over an automatic Midnight gradient fill), braided-foreground.png (1024, transparent), icon-background.png (1024, opaque), app-icon-1024.png (1024 x 1024 flattened master, full-bleed square: no rounded tile, no margins), AppIcon.appiconset/ (10 macOS sizes, full-bleed, iconutil names, plus Contents.json), wordmark.svg, horizontal-lockup.svg
crates/ea-core/            library: shm layout, clock math, rings, RTP, L24/L16, SDP (+ EtherAudio metadata, Dante i= labels), SAP, PTP, mach IPC (macOS)
crates/ea-engine/          binary `etheraudiod`, plus ui/ (web UI, embedded with include_str!/include_bytes!)
  src/config.rs            config v2 model, defaults, validation, save
  src/migrate.rs           config v1 -> v2 (new)
  src/sends.rs             send places, packing into streams, part names, channel list parsing, bandwidth (new, pure)
  src/sources.rs           source aggregation, identity, matching, re-keying, host grouping, ordering (new, pure)
  src/routing.rs           route operations, presets, receive plan, route states (new, pure)
  src/natsort.rs           natural sort used for every ordered list the API returns (new, pure)
  src/qos.rs               priority markings profiles of `network.qos` (7.9, pure)
  src/igmp.rs              IGMP packets, the backup querier and the membership refresh schedule (7.9, pure, fake time)
  src/igmp_sock.rs         raw IGMP send and receive sockets (7.9)
  src/netinfo.rs           interface facts without root: kind (IOKit), link speed, duplex, MTU, firewall, traffic (7.9)
  src/netcheck.rs          network check findings, PTP history, receive stop tracker (7.9, pure, fake time)
  src/netguard.rs          the `ea-netguard` thread: querier, refresh and network check (7.9)
  ui/index.html, ui/app.js, ui/matrix.js, ui/style.css      web UI (section 12)
  ui/brand/                brand.css, wordmark.svg, symbol-32.png, symbol-64.png, symbol-128.png, make-brand.py (12.9)
  ui/test/                 Node + Playwright tests (13.8)
crates/ea-cli/             binary `etheraudio` (API client + shm test tools)
macos/driver/              AudioServerPlugIn (C++17, libASPL), CMake
macos/app/                 menu bar app (Swift, built with swiftc by script); Resources/ for the status template images and make-icons.py; make-readme-icon.sh (12.9)
macos/packaging/           launchd plist, pkg scripts, build.sh, install-dev.sh, uninstall.sh
docs/                      SPEC.md (this), ROUTING.md (volunteer guide), BUILDING-macOS.md, FIRST-MAC-TEST.md; images/app-icon-256.png (the README icon, made by actool, 12.9)
tools/ptp-leader-sim/      testing tool, not shipped: a drifting PTP leader with selectable Delay_Resp behaviour (multicast, unicast, none, late, one in N) and a receiver that measures EtherAudio's send age; a library the engine tests use plus a binary (`cargo run -p ptp-leader-sim -- --help`)
tests/                     (reserved)
```

Who may change which file during the 0.0.2 build is fixed in section 14.

Bundle and service identifiers:

| Item | Value |
| --- | --- |
| Driver bundle | `EtherAudio.driver`, CFBundleIdentifier `org.fnlm.etheraudio.driver` |
| Driver install path | `/Library/Audio/Plug-Ins/HAL/EtherAudio.driver` |
| App bundle | `/Applications/EtherAudio.app`, id `org.fnlm.etheraudio.app` |
| Engine binary | `/Library/Application Support/EtherAudio/etheraudiod` |
| launchd daemon label | `org.fnlm.etheraudio.engine`, plist `/Library/LaunchDaemons/org.fnlm.etheraudio.engine.plist` |
| Mach service (shm) | `org.fnlm.etheraudio.engine.shm` |
| Config (macOS) | `/Library/Application Support/EtherAudio/config.json` |
| Config (Linux) | `$XDG_CONFIG_HOME/etheraudio/config.json`, else `~/.config/etheraudio/config.json` |
| Logs (macOS) | `/Library/Logs/EtherAudio/etheraudiod.log` (launchd stdout/stderr) |
| Device name / UID | `EtherAudio` / `org.fnlm.etheraudio.device` (model UID `org.fnlm.etheraudio.model`) |
| POSIX shm name (Linux) | `/etheraudio-v2` (override with `--shm-name`) |
| pkg identifier (receipt) | `org.fnlm.etheraudio.pkg` |
| Code signature identifiers | engine `org.fnlm.etheraudio.engine`, command-line tool `org.fnlm.etheraudio.cli` |
| Driver log subsystem | `org.fnlm.etheraudio.driver` (`os_log`) |
| App user defaults domain | `org.fnlm.etheraudio.app`; distributed notification `org.fnlm.etheraudio.app.reopen`; status queue `org.fnlm.etheraudio.status` |

Identifier rename (0.0.2-alpha.5): every identifier above starts with `org.fnlm.etheraudio`, from the domain of Friday Night Light Ministries, Inc., which owns the copyright. Builds before the rename (0.0.2-alpha.1, alpha.2, the test builds called 0.0.2-alpha.3 and the test builds called 0.0.2-alpha.4 made before the rename) used the prefix `church.thebarn.etheraudio` with the same suffixes; alpha.4 test builds made after the rename already use the new prefix. Installing over a build with the old prefix upgrades it in place (section 11). The old prefix appears only in the cleanup and migration code (`scripts/ea-cleanup`, the one inventory of every identifier and path any version installed, which `scripts/preinstall`, `scripts/postinstall` and `uninstall.sh` use; `uninstall.sh` and `Uninstall EtherAudio.command` in comments and checks; `LegacyMigration.swift`), its tests and the CHANGELOG; `macos/packaging/tests/test-identifiers.sh` checks that and that the values that must agree do. The CFPlugIn factory UUID of the driver does not change. Because the device UID changes, apps that had EtherAudio selected (and the Mac's sound settings, Audio MIDI Setup's speaker setup) must choose EtherAudio again once after the upgrade.

## 3. Shared memory (engine ⇄ driver), layout version 2

The engine creates and owns one shared memory region per run. The driver (or any client, e.g. `etheraudio shm tone`) maps it read/write. All integers are native little-endian. Atomics are naturally aligned and accessed with acquire/release ordering as stated. The C mirror is `macos/driver/include/etheraudio_shm.h`; the Rust definition is `ea_core::shm`. A unit test in ea-core asserts every offset below, and a test compares the constants of the two files.

Constants:

```
EA_SHM_MAGIC          = 0x31484145   // bytes "EAH1" (unchanged)
EA_SHM_VERSION        = 2            // was 1
EA_SHM_HEADER_SIZE    = 4096
EA_SAMPLE_RATE        = 48000
EA_MIN_CHANNELS       = 1            // per direction
EA_MAX_CHANNELS       = 256          // per direction (in v1 this was the fixed count 64)
EA_DEFAULT_CHANNELS   = 64
EA_RING_FRAMES        = 16384        // power of two
EA_ZERO_TS_PERIOD     = 16384        // HAL zero timestamp period, frames
EA_MAX_IO_FRAMES      = 6144         // most play ring frames written between two publications of play_written_until
EA_PLAY_VALID_FRAMES  = EA_RING_FRAMES − EA_MAX_IO_FRAMES = 10240
EA_PLAY_WINDOW_CLOSED = 2^64 − 1     // play_valid_from value: no play frame is valid
EA_TX_PATH_FRAMES     = 12           // send lead: packet [S, S+48) leaves at media time S + 12 (0.25 ms); a margin inside the receiver's latency, not reported (3.1, 3.4). Was 96 (one packet + one TX wake) up to 0.0.2-alpha.2
EA_IO_SAFETY_FRAMES   = 48           // device safety offset reported to Core Audio (3.4)
EA_DEFAULT_REC_LATENCY_FRAMES  = 240 // 5 ms
EA_DEFAULT_PLAY_LATENCY_FRAMES = 240 // 5 ms playout delay at the receiving device (3.4)
EA_MAX_LATENCY_FRAMES = 4800         // 100 ms
EA_SHM_MIN_TOTAL_SIZE = 135168       // ea_shm_total_size(1, 1)
EA_SHM_MAX_TOTAL_SIZE = 33558528     // ea_shm_total_size(256, 256)
```

The v1 constants `EA_RING_BYTES`, `EA_REC_RING_OFFSET` and `EA_SHM_TOTAL_SIZE` are removed (the compiler then finds every place that assumed a fixed layout). Geometry is computed from the counts P = channels_play and R = channels_rec, both in 1..256:

```
ring_bytes(ch)        = EA_RING_FRAMES × ch × 4 = 65536 × ch
play_ring_offset      = 4096
rec_ring_offset(P)    = 4096 + 65536 × P          (always 64-byte aligned)
total_size(P, R)      = 4096 + 65536 × (P + R)
```

Rust: `pub const fn ring_bytes(ch: u32) -> usize`, `pub const fn rec_ring_offset(p: u32) -> usize`, `pub const fn total_size(p: u32, r: u32) -> usize` in `ea_core::shm`. C: `static inline uint64_t ea_shm_ring_bytes(uint32_t ch)`, `ea_shm_rec_ring_offset(uint32_t p)`, `ea_shm_total_size(uint32_t p, uint32_t r)` in `etheraudio_shm.h`.

| P x R | rec_ring_offset | total_size |
| --- | --- | --- |
| 1 x 1 | 69,632 | 135,168 |
| 2 x 2 | 135,168 | 266,240 |
| 64 x 64 | 4,198,400 | 8,392,704 (same as v1) |
| 128 x 32 | 8,392,704 | 10,489,856 |
| 256 x 256 | 16,781,312 | 33,558,528 |

Header (offsets in bytes; rows marked *new* are added in v2, everything else keeps its v1 offset and meaning):

| Off | Type | Name | Writer | Meaning |
| --- | --- | --- | --- | --- |
| 0 | atomic u32 | magic | engine | EA_SHM_MAGIC, stored last at init with release |
| 4 | u32 | version | engine | EA_SHM_VERSION = 2 |
| 8 | u32 | header_size | engine | 4096 |
| 12 | u32 | sample_rate | engine | 48000 |
| 16 | u32 | channels_play | engine | P: device output channels (apps play into), 1..256, fixed for the region's life |
| 20 | u32 | channels_rec | engine | R: device input channels (apps record from), 1..256, fixed for the region's life |
| 24 | u32 | ring_frames | engine | EA_RING_FRAMES |
| 28 | u32 | flags | engine | 0 |
| 32 | u64 | play_ring_offset | engine | 4096 |
| 40 | u64 | rec_ring_offset | engine | rec_ring_offset(P) |
| 48 | u64 | total_size | engine | total_size(P, R) |
| 56 | u64 | engine_instance | engine | random nonzero id, new every engine start |
| 64 | atomic u32 | engine_state | engine | 0 stopped, 1 running free-run clock, 2 running PTP-locked |
| 68 | atomic u32 | driver_state | driver | 0 idle, 1 IO running |
| 72 | atomic u64 | engine_heartbeat_ns | engine | host ns, updated ≥ every 100 ms |
| 80 | atomic u64 | driver_heartbeat_ns | driver | host ns, updated at least every 1 s while mapped, and each IO cycle while running |
| 128 | atomic u32 | clock_seq | engine | seqlock counter: odd while writing |
| 132 | u32 | clock_epoch | engine | increments on clock discontinuity (step) |
| 136 | u64 | anchor_host_ns | engine | host monotonic ns at anchor |
| 144 | u64 | anchor_sample | engine | media sample time at anchor |
| 152 | f64 | ns_per_sample | engine | host ns per media sample (nominal 20833.333…) |
| 192 | atomic u64 | play_written_until | driver | see 3.1 |
| 200 | atomic u64 | rec_written_until | engine | one past the highest sample time written into rec ring (release) |
| 208 | atomic u64 | rec_zeroed_until | engine | rec ring frames below this sample time (and ≥ it minus ring_frames) are zeroed or valid |
| 216 | atomic u64 | play_valid_from | driver | see 3.1 |
| 224 | atomic u32 | play_epoch | driver | see 3.1 |
| 228 | atomic u32 | rec_latency_frames | engine | *new*: the receive buffer in frames (`max(12, round(rx_latency_ms × 48))`, 12..4800). Written before magic at init, rewritten (release) whenever `rx_latency_ms` changes, after the new stream table is published |
| 232 | atomic u32 | play_latency_frames | engine | *new*: output stream latency to report, `round(playout_latency_ms × 48)`, 0..4800 (3.4). Written before magic at init, rewritten (release) whenever `playout_latency_ms` changes |
| 236 | atomic u32 | safety_offset_frames | engine | *new*: EA_IO_SAFETY_FRAMES (48). Written at init |
| 240 | atomic u32 | driver_channels_play | driver | *new*: output channel count the Core Audio device currently has (0 = the driver has not written this region yet) |
| 244 | atomic u32 | driver_channels_rec | driver | *new*: input channel count the Core Audio device currently has (0 = not written yet) |
| 248 | atomic u32 | driver_rec_latency_frames | driver | *new*: input stream latency the Core Audio device currently reports (0 = not written yet) |
| 252 | atomic u32 | driver_flags | driver | *new*: bit 0 = the applied settings differ from the region's settings (a configuration change is wanted or in progress); bit 1 = the driver has written fields 240..256 at least once into this region; other bits 0 |
| 256 | atomic u32 | driver_play_latency_frames | driver | *new*: output stream latency the Core Audio device currently reports |
| 260..4095 | | reserved | | zero |

The driver writes 240..256 (values first, then `driver_flags`, all release) into every region it maps, right after it publishes the mapping, and again on every 500 ms connector tick, whether or not a configuration change was needed (9.3). So a freshly restarted engine with unchanged settings sees the driver's state within about 500 ms.

Validation (`ShmHeader::validate` in Rust, `ValidateHeader` in the driver; both sides, same rules): magic (acquire) = EA_SHM_MAGIC, version = 2, header_size = 4096, sample_rate = 48000, 1 ≤ P ≤ 256, 1 ≤ R ≤ 256, ring_frames = 16384, play_ring_offset = 4096, rec_ring_offset = rec_ring_offset(P), total_size = total_size(P, R), engine_instance ≠ 0, mapped length ≥ total_size. `ShmView::from_raw` checks only null, 64-byte alignment and length ≥ EA_SHM_HEADER_SIZE; `validate` checks the rest. `ShmView::init_header(engine_instance, channels_play, channels_rec, rec_latency_frames, play_latency_frames)` (14.2; panics on counts outside 1..256 or a mapping smaller than total_size).

Seqlock: writer increments clock_seq (becomes odd, release), writes 132..159, increments clock_seq (even, release). Reader loops: s1 = load(acquire); if odd retry; read fields; fence acquire; s2 = load; retry if s1 != s2. Readers on real-time threads retry at most 4 times, then use their last good copy.

Rings: float32 interleaved. Frame for media sample time `t` sits at frame index `t & (ring_frames - 1)`; channel `c` (0-based) at float index `frame_index * channels + c`, where `channels` is P for the play ring and R for the rec ring (the stride equals the count; no padding channels). Play ring at play_ring_offset, ring_bytes(P) long; rec ring at rec_ring_offset(P), ring_bytes(R) long.

Host monotonic clock (`host_ns`): macOS `clock_gettime_nsec_np(CLOCK_UPTIME_RAW)` (same timebase as `mach_absolute_time`, converted to ns). Linux `CLOCK_MONOTONIC`. The driver converts ns to host ticks with `mach_timebase_info`.

### 3.1 Timing model

Unchanged from 0.0.1 except that ring sizes and strides follow the counts.

Media sample time `M(host_ns) = anchor_sample + (host_ns − anchor_host_ns) / ns_per_sample`. When PTP-locked, `M = round(ptp_time_ns × 48000 / 1e9)` (AES67 `mediaclk:direct=0`). When free-running, the engine uses `ptp_time_ns := host_ns + (CLOCK_REALTIME − host_ns at engine start) + 37 s` (TAI, matching what leader mode announces, so locking or leading causes no step) and keeps it continuous. RTP timestamp = M mod 2^32.

The engine re-publishes the anchor at least every 100 ms. Small servo corrections change `ns_per_sample` and the anchor smoothly (the new anchor must agree with the previous mapping at the current instant within 1 µs). A step larger than 1 ms increments `clock_epoch`.

Playback (apps → network): Core Audio hands the driver output for device sample time T (meaning "present at T"); the driver writes it into the play ring at media time T + origin (see 3.2). The driver is the only writer of the play ring and of `play_valid_from`, `play_epoch` and `play_written_until`; the engine never writes any of them.

A *play timeline* is a run of driver writes that is contiguous in media time on one clock epoch. The engine sends play frame S as audio only if it lies in the play window of the current timeline; every other frame is sent as silence:

- Engine read rule (TX thread and play meters; `ea_core::shm::ShmHeader::play_window`): load `driver_state`, then `v = play_valid_from`, `e = play_epoch`, `p = play_written_until` (all acquire, in this order). The window is `[max(v, p − EA_PLAY_VALID_FRAMES), p)` if `driver_state == 1`, `v ≠ EA_PLAY_WINDOW_CLOSED` and `e` equals the `clock_epoch` of the anchor the engine computed `M_now` with; otherwise it is empty. After copying frames [lo, …) out of the window the engine issues an acquire fence, then loads `p' = play_written_until` (acquire), then `play_valid_from` and `play_epoch` (`play_window_intact`); if `play_valid_from` or `play_epoch` differs from `v`, `e` (the driver began another timeline meanwhile), or `lo < p' − EA_PLAY_VALID_FRAMES` (the current timeline moved on far enough that its later frames may have overwritten the copied ring slots), the copied frames are discarded and silence is sent.
- Engine send rule (TX thread, `tx::service_stream`): packets cover [S, S+48) with S a multiple of 48. Packet S is sent at its *send instant* `S + EA_TX_PATH_FRAMES` (S + 12, 0.25 ms after its first frame), that is at the first TX wake with `M_now ≥ S + 12`, before its last frame's media time. This is safe because the driver writes ahead: Core Audio hands output to the driver at least the device safety offset (EA_IO_SAFETY_FRAMES = 48) before the frame's time, and in practice one HAL IO buffer more (it writes cycle c's output for [c + buffer + 48, …) during cycle c), so every frame t is in the ring by media time t − 48. All frames of packet S are therefore written by S − 1, 13 frames before the send instant (the engine checks `48 ≤ EA_IO_SAFETY_FRAMES + EA_TX_PATH_FRAMES + 1` at compile time). The only exception: if at the send instant the window is open and `S < play_written_until < S + 48` (the driver is writing this packet right now, later than Core Audio promises), the packet waits one wake and leaves at S + 60, whole, instead of now with a gap. A packet the driver has not reached at all (`play_written_until ≤ S`: an underrun, or a stopped writer), an empty window (silence before a timeline starts; a new timeline begun after the send instant starts at least 48 frames after it, so it never covers the packet) and an idle driver do not wait. A packet one wake past its send instant (`M_now ≥ S + 60`) is sent whatever the window says. Packets sent at or after S + 60, for this reason or because the TX thread was held up, count as `late_sends` (7.7).
- TX wakes follow the media clock: after servicing, the thread sleeps until `anchor.host_at(k × 48 + 12) + 1 ns` for the smallest such instant after `M_now` (`tx::next_wake_host_ns`; clamped to 20 µs..2 ms after now so that no anchor can make it spin or stall), using the anchor it read at this wake. So the wakes land on the send instants at any rate of the media clock against the host clock (a fixed host-time grid, as up to 0.0.2-alpha.2, slides through every phase of the packet grid whenever the media clock is off the host clock, e.g. following a PTP leader 10 ppm away: the send age then swept 1 to 2 ms every 100 s). A stall never queues up wakes: the next wake is always the next send instant after the current time; the stream catches up at most 8 packets per wake (late ones go first, in order) and skips ahead (counted `skipped`) when more than 20 packets behind. When a stream (re)starts (first table, new clock epoch, a step, skip-ahead), it begins with the first packet whose send instant has not passed (S = current packet start if `M_now − S ≤ 12`, else the next one), so the first packet has the same send age too.
- Driver, beginning a timeline at media time T0 on epoch E (`BeginPlayTimeline`, before writing its first frames): `play_valid_from = EA_PLAY_WINDOW_CLOSED` (relaxed), `play_epoch = E` (release), `play_written_until = T0` (release), `play_valid_from = T0` (release), then a release fence. Then it writes the frames and publishes them.
- Driver, publishing frames [a, b) of the current timeline: `play_written_until = max(play_written_until, b)` (release), after the frames are in the ring, then a release fence before it writes any further ring frames. Between two publications it writes at most EA_MAX_IO_FRAMES frames; larger HAL buffers are written and published in chunks.
- The driver begins a new timeline on the first write after StartIO, after a new mapping (engine restart), after the device clock started a new timeline (`clock_epoch` change, new origin), whenever it finds the window closed, and on a write that lies entirely before the start of a timeline that has not started playing yet (`play_valid_from` > M(now) + EA_TX_PACKET_FRAMES − EA_TX_PATH_FRAMES = M(now) + 36: the engine sends packet [S, S+48) at media time S + EA_TX_PATH_FRAMES, so by M(now) it may have sent frames up to M(now) + 36, and a timeline starting at or before that may already be on the wire; such a timeline was begun in the future by a stale HAL cycle still timed on the previous origin, which the driver's bound on plausible write times lets through when the two origins are one EA_ZERO_TS_PERIOD apart; one stray write never ends a timeline that is already playing); `play_epoch` is the epoch of the anchor that origin belongs to. On the same timeline, a write [T, T+n) with `p = play_written_until`: if T = p it is a plain write; if T > p (skipped HAL cycles, an engine-stale period) and `T − p ≤ n` and `T − p + n ≤ EA_MAX_IO_FRAMES`, the gap [p, T) is written as silence together with the frames (the IO callback never zeroes more frames than it copies); any larger gap begins a new timeline at T; if T < p (rewrite) frames below `p − EA_PLAY_VALID_FRAMES` are dropped and the rest written.
- The driver closes the window (`play_valid_from = EA_PLAY_WINDOW_CLOSED`, release) before it sets `driver_state = 1` (StartIO, or a new mapping while IO runs) and after it sets `driver_state = 0` (StopIO).

Why this holds: every frame in the window was written by the current timeline after it began (on that timeline writes are contiguous from `play_valid_from`, and gaps are either zero-filled or start a new timeline), so the engine never sends audio from an earlier IO session, an earlier ring lap, an earlier engine region, or another clock epoch, whatever the size or direction of a clock step. A same-timeline write stays inside [p − EA_PLAY_VALID_FRAMES, p + EA_MAX_IO_FRAMES), a span of exactly ring_frames that also contains the window before and after the write, so it never overwrites a ring slot holding another frame of the window computed from the current `p`. A reader that stalls after reading its window can see later writes lap it (a few IO cycles of the same timeline change neither `play_valid_from` nor `play_epoch`); the re-check of `play_written_until` catches that: every frame written after the driver published `p` lies below `p + EA_MAX_IO_FRAMES`, so the slot it overwrites held a frame below `p − EA_PLAY_VALID_FRAMES`, and the driver's release fence after publishing paired with the engine's acquire fence after copying guarantees that a reader which copied such a frame reloads a `p'` at or after `p` in `play_written_until`'s modification order. On the same timeline that `p'` is ≥ `p` and rejects the copy. It may instead be a lower value stored by a newer timeline (`BeginPlayTimeline` after a quick IO restart or a backward step); because `p'` is loaded with acquire before `play_valid_from` and `play_epoch`, and `BeginPlayTimeline` stores `play_valid_from = EA_PLAY_WINDOW_CLOSED` and the new `play_epoch` before its `play_written_until`, a reader that sees such a `p'` also sees that timeline's `play_valid_from` (or the closed marker) and `play_epoch`, and rejects the copy by the timeline check. A new timeline's first frames may land on slots of the old window; the close-first order of `BeginPlayTimeline` plus the engine's re-check after copying make the engine drop anything it copied across that switch. The window is wider than ring_frames/2 so HAL IO buffers up to 4096 frames, where `play_written_until` runs about two buffers ahead of the frames being sent, are not partly muted. The cost: frames of the old timeline not yet sent at a switch (at most about two IO buffers) are sent as silence. Pairs (`play_valid_from`, `play_epoch`) never repeat within one region (within an epoch each timeline starts later than the previous one, except that a timeline that has not started playing can be replaced by one starting earlier; its frames all lie after M(now) + 36, beyond the newest frame the engine can have sent by M(now), so the engine has sent none of them), which makes the timeline part of the re-check exact. A writer that never sets `play_valid_from`/`play_epoch` (both 0) behaves like one timeline from media time 0 on epoch 0 (only test stand-ins do this). The heartbeat play meters use the same window and re-check. `etheraudio shm tone` follows the same driver rules (it never zero-fills gaps).

Recording (network → apps): an RTP packet with extended timestamp R is written into the rec ring at media time `R + rec_latency_frames` (default 5 ms = 240), each stream channel into the device input channels the routes give it (7.6). The driver reads input for device sample time T from media time T + origin. The engine keeps the "future" half of the rec ring clean: on every RX thread wake it zeroes all frames in `[rec_zeroed_until, M_now + ring_frames/2)` and advances `rec_zeroed_until` (release). A packet whose first frame lands before `M_now` is *late*; one whose end lands after `M_now + rec_latency_frames + RX_EARLY_SLACK_FRAMES` (engine constant 480, 10 ms) is *early*; both are counted and dropped. (0.0.1 allowed early packets up to half the ring ahead. A sender on the same PTP clock is never ahead of `M_now`, so the tighter bound only rejects senders whose clock is wrong, which the route state reports (7.6), and it bounds how far ahead of `M_now` any input can hold audio, which bounds the released-input clearing in 7.6.)

### 3.2 Driver clock and HAL zero timestamps

Unchanged.

- The driver reports device sample times relative to `origin` = the media sample time at first StartIO rounded down to a multiple of EA_ZERO_TS_PERIOD. Device sample time = media − origin. A new origin is chosen when `clock_epoch` or `engine_instance` changes (the zero-timestamp seed increments then).
- GetZeroTimeStamp: compute `m = M(now)`; `k = floor((m − origin) / P)`; sample = k × P; host_ns = anchor_host_ns + (origin + sample − anchor_sample) × ns_per_sample; convert to host ticks. Seed = 1 + clock_epoch + (engine_instance low bits).
- Engine absent (no mapping, or `engine_heartbeat_ns` older than 2 s): driver free-runs on the host clock at the nominal rate from an anchor it captured itself, outputs silence on input, discards output.

### 3.3 Channel counts and the region lifecycle

- The configured counts are `channels.outputs` (P) and `channels.inputs` (R) in the config (7.1). The engine reads the config before it creates the region (it already does) and creates the region with those counts. They never change while the region exists.
- Changing the counts (API `PUT /api/v1/device/channels`, `PUT /api/v1/config`, CLI, menu bar app): the engine validates, saves the config, answers the request (200, `restart_pending: true`), then restarts itself through the existing restart path (main.rs `restart_reason` plus SIGTERM to itself, the same as an interface change), 500 ms after the response so it is delivered. On shutdown it stores `engine_state = 0` (as today) and exits non-zero; launchd (KeepAlive, ThrottleInterval 5) starts it again, and it creates a region with the new counts and a new `engine_instance`. Run by hand (no launchd) the engine exits with the message `channel counts changed; exiting so the engine restarts with N outputs and M inputs` and status 1.
- `Engine::restart_requested()` (an atomic flag) is set when the restart is scheduled, so tests can observe it without the process exiting; in tests (`EngineInfo::exit_on_restart = false`) no signal is raised.
- The driver sees the old region go stale (engine_state 0 / heartbeat older than 2 s), looks up the service again, maps the new region, and reconfigures the Core Audio device to the new counts (9.3). Apps get the standard Core Audio stream format and stream list notifications; most pick up the new size, some need to be restarted (docs/ROUTING.md says so). No `killall coreaudiod` is needed. If the device has not reached the new counts 15 s after the driver connected (`driver.in_sync` false, 7.8), the UI and the menu bar app offer "Restart Core Audio" (10).
- Why not one fixed 256 x 256 layout: every frame row would be 2 KiB whatever the count, so all 32 MiB become resident and every rec-ring zeroing pass touches 256 channels, and the stride would still not let a count change happen without a Core Audio configuration change. A later live change (no engine restart) only needs `EngineShm` to create a second region in-process and set `engine_state = 0` on the old one; the driver side is already the same.

### 3.4 Reported latency

The driver reports (values in frames at 48 kHz):

| Core Audio property | Value | libASPL call |
| --- | --- | --- |
| `kAudioDevicePropertyLatency` (both scopes) | 0 | `DeviceParameters::Latency = 0` |
| `kAudioDevicePropertySafetyOffset` (both scopes) | `safety_offset_frames` = 48 | `Device::SetSafetyOffsetAsync` |
| `kAudioStreamPropertyLatency`, input stream | `rec_latency_frames` (240 at 5 ms) | `Stream::SetLatencyAsync` on the input stream |
| `kAudioStreamPropertyLatency`, output stream | `play_latency_frames` (240 at the default 5 ms) | `Stream::SetLatencyAsync` on the output stream |

Meaning, so the numbers are honest:

- Input: a sound sampled by the remote sender at media time t (AES67 timestamps mark the sampling instant) appears in our input stream at device time t + rec_latency_frames − origin. The input stream latency is exactly the receive buffer. The safety offset of 48 frames (1 ms) is the engine handoff margin: the RX thread writes a packet when it processes it (it polls every 1 ms), so the HAL must not read input frames newer than 1 ms. Apps add latency + safety offset + their IO buffer, so with the default 5 ms buffer they compensate 6 ms plus their buffer.
- Output: the RTP timestamp of a frame is its device time (plus origin), and every AES67 receiver (Dante included) plays a frame at its timestamp plus the receiver's own latency setting. So the real delay from the app's output to the far end's speaker is the receiver's latency, nothing more: the time this Mac needs to put the frame on the wire (the send age below, about 0.3 ms; up to 0.0.2-alpha.2 it was 1 to 2 ms) is used up inside the receiver's budget, not added to it. The output stream latency is therefore the setting `playout_latency_ms` ("Delay at the receiving device", default 5 ms = EtherAudio's default receive buffer; 0..100 ms), which A/V operators set to the latency of the device that plays this Mac's audio. The 48-frame safety offset also applies to output (libASPL has one value for both scopes); there it only makes the HAL write 1 ms earlier, so apps that add it over-compensate output by 1 ms. docs/ROUTING.md states both facts.
- Send age and the receiver latency it needs. The *send age* of a packet is the time it leaves this Mac minus the media time of its RTP timestamp. With the send rule of 3.1 it is `EA_TX_PATH_FRAMES / 48 kHz` = 0.25 ms plus the TX wake latency, the same for every packet at any PTP rate. Budget, from timestamp S to the moment a receiver must have the packet:
  - send lead: 0.25 ms (fixed);
  - TX wake latency (time-constraint thread, macOS): typically 5 to 50 µs, rarely up to about 150 µs on a busy Mac (the engine logs the worst at shutdown as "tx max wake lateness"; 147 µs in a 2-minute run on the Mac mini M4);
  - streams serviced before this one in the same wake: about 2 to 3 µs each (32 streams: under 0.1 ms; "tx max wake" in the load test);
  - network: about 10 µs per 1 Gbit/s switch hop for a full 8-channel packet, more when a port is busy;
  - clock error between this Mac and the PTP leader (PTP phase): software timestamps on macOS give tens of µs either sign (±10 µs typical on loopback); receive timestamps are taken by the kernel after the NIC's own receive latency, which is larger and less steady with USB Ethernet adapters, so the follower runs behind the leader by part of that latency;
  - while a follower has no delay measurement (`delay_missing`, 6) it runs the servo with path delay 0, so it runs **behind** the leader by the whole one-way path delay d (wire, switches, NIC or USB-adapter receive latency; typically 10 to 100 µs on a LAN, more through busy switches). For sends this is a cost: packet S leaves at leader time S + 0.25 ms + d and arrives at about S + 0.25 ms + 2d. It only gains margin for audio this Mac receives.
  So packets should reach a receiver about 0.3 to 0.4 ms after their timestamp, with a spread of about 0.2 ms, plus 2d while `delay_missing`. These figures are from simulation and loopback only: a 10-minute simulation at ±10 ppm with 0 to 100 µs of wake latency gives 250 to 350 µs (`send_age_is_constant_at_any_clock_rate`), and the PTP leader simulator on loopback measured p50 0.3 ms and p99 0.5 ms over 2 minutes at ±20 ppm. Loopback has no switch, no NIC latency and the simulator's own clock, so its p99 is not the arrival time at a Dante device. A receiver needs a latency of at least about 0.5 ms plus its own processing margin plus the network terms above.
  - Dante devices receiving EtherAudio: **not yet measured on Dante gear** (docs/FIRST-MAC-TEST.md, A8c). Expected to work at a Dante latency of 2 ms (about 1.5 ms of margin by the budget above); 1 ms is untested and leaves only about 0.5 ms for wake hiccups, clock error, the path terms and the device's own processing, so it is not recommended. For a first test on a new network use 5 ms, then lower it once A8c-style checks pass. EtherAudio up to 0.0.2-alpha.2 needed at least 3 ms (its send age swept up to 2 ms).
  - EtherAudio receiving EtherAudio: the RX thread wakes on arrival (poll), so a receive buffer of 1 ms already plays this Mac's own send on loopback with no late packets (asserted in `engine_audio`); the setting's minimum rule below stays at p + 2 because the receiver cannot tell a sender's timing, and Dante devices and older EtherAudio builds need it.
- Receive buffer minimum: a sender that sends a 1 ms packet [S, S+48) only once its last frame exists (Dante devices, and EtherAudio up to 0.0.2-alpha.2) sends it at S + 48 at the earliest, plus up to 1 ms TX wake, network transit, and up to 1 ms until our RX thread runs. So a source with packet time p needs `rx_latency_ms ≥ p + 2` (3 ms for every Dante AES67 flow; EtherAudio 0.0.2 from this change on sends 0.25 ms after the timestamp and needs much less, see above, but the rule is kept for every source); below that every packet is late and the input is silent. The config and API keep the range 0.25..100 ms (a future faster RX path and 125 µs sources can use smaller values), but the UI and the menu bar app offer 3, 5 (default), 10, 20 and 50 ms, show a warning under 3 ms, and a route whose packets are thrown away because the buffer is below its source's minimum shows "Out of time" with the message "Receive buffer too small for this source (needs at least N ms)" (7.6).
- libASPL 3.1.2 has one device latency and one safety offset for both directions, so per-direction values go into the stream latencies.

Updates: when `rx_latency_ms` or `playout_latency_ms` changes the engine stores the new header value; the driver's connector thread notices within 500 ms and requests one configuration change (9.3). Core Audio stops IO, applies, restarts IO and notifies listeners of the changed properties: a dropout of well under a second. The UI states this next to the setting.

## 4. Mach IPC (macOS only)

Unchanged message layout; the protocol version is the shm version.

launchd plist declares `MachServices = { "org.fnlm.etheraudio.engine.shm" = true }`. The driver's Info.plist lists the same name under `AudioServerPlugIn_MachServices` (CMake `EA_MACH_SERVICE`), and `etheraudio_ipc.h` and `ea_core::mach_ipc::EA_MACH_SERVICE` define it too; tests compare all four (`constants_match_c_header`, `service_name_matches_launchd_plist_and_cmake`, `test-identifiers.sh`). Before the identifier rename the name was `church.thebarn.etheraudio.engine.shm`; an engine and a driver from either side of the rename do not find each other, which is why the pkg replaces both together.

Engine (Rust, `ea_core::mach_ipc`, `cfg(target_os = "macos")`):
1. Allocate the region with `mach_vm_allocate` (page-aligned, zero-filled), size total_size(P, R) rounded up to the page size, initialise the header, then `mlock` exactly total_size(P, R) bytes so memory pressure cannot page the region out under a real-time thread (the POSIX region on Linux is locked the same way). If `mlock` fails, log one warning and continue. The driver `mlock`s its mapping after validating it, best effort (the coreaudiod helper may refuse; the failure is ignored and not logged).
2. `mach_make_memory_entry_64(mach_task_self(), &size, addr, VM_PROT_READ | VM_PROT_WRITE, &entry, MACH_PORT_NULL)`.
3. `bootstrap_check_in(bootstrap_port, "org.fnlm.etheraudio.engine.shm", &service_port)`. If the check-in fails (engine not started by launchd, e.g. run by hand), log a warning and keep running without driver IPC. Developers test the driver through `install-dev.sh`, which runs the engine under launchd.
4. Serve loop on its own thread: `mach_msg` receive `ea_shm_request_t`; reply with `ea_shm_reply_t` to `msgh_remote_port` using `MACH_MSG_TYPE_MOVE_SEND_ONCE` for the reply header and `MACH_MSG_TYPE_COPY_SEND` for the entry descriptor. A request whose `proto_version` is not EA_SHM_VERSION (2) gets status 2 BAD_VERSION and MACH_PORT_NULL.

Messages (C layout, shared by both sides):

```c
#define EA_MACH_SERVICE      "org.fnlm.etheraudio.engine.shm"
#define EA_MSG_ID_REQUEST    0x45410001
#define EA_MSG_ID_REPLY      0x45410002
typedef struct {
    mach_msg_header_t header;          // msgh_id = EA_MSG_ID_REQUEST, local port = reply port (MAKE_SEND_ONCE)
    uint32_t          proto_version;   // = EA_SHM_VERSION (2)
} ea_shm_request_t;
typedef struct {
    mach_msg_header_t          header; // msgh_id = EA_MSG_ID_REPLY, MACH_MSGH_BITS_COMPLEX
    mach_msg_body_t            body;   // msgh_descriptor_count = 1
    mach_msg_port_descriptor_t entry;  // memory entry send right
    uint64_t                   size;   // total_size of this region
    uint32_t                   shm_version;
    int32_t                    status; // 0 ok, 1 NOT_READY (magic not stored yet), 2 BAD_VERSION; on error the descriptor carries MACH_PORT_NULL
} ea_shm_reply_t;
```

Receivers allocate the message size plus `sizeof(mach_msg_max_trailer_t)` and use a timeout (`MACH_RCV_TIMEOUT`, 2000 ms) on the driver side.

Driver: a non-real-time connector thread does `bootstrap_look_up`, sends the request, receives the reply, checks `EA_SHM_MIN_TOTAL_SIZE ≤ size ≤ EA_SHM_MAX_TOTAL_SIZE` (the 64 MiB `kMaxRegionSize` sanity bound stays), `mach_vm_map`s the entry (`VM_FLAGS_ANYWHERE`, cur/max prot READ|WRITE, `VM_INHERIT_NONE`), validates the header (3) against the mapped size, records P, R, rec_ring_offset in the immutable `Mapping`, then publishes the mapping with an atomic pointer store (release). It retries every 1 s while unmapped, and remaps when `engine_heartbeat_ns` is stale for 2 s or `engine_state` is 0 and the lookup returns a new region. The IO thread only ever does an atomic acquire load of the current mapping pointer. Old mappings are never unmapped while IO is running; they are queued and unmapped after StopIO (bounded leak of at most 32 MiB per engine restart during continuous IO; at most `kMaxRetired` = 8 kept).

An old driver (v1) talking to a v2 engine gets BAD_VERSION and logs "engine protocol version mismatch"; the installer always replaces both.

Linux: the engine creates POSIX shm `/etheraudio-v2` (`shm_open(O_CREAT|O_RDWR, 0660)`, `ftruncate(total_size)`, `mmap`), unlinks and recreates it at start. Clients `shm_open(O_RDWR)`, `fstat` for the size, mmap and validate.

## 5. Network formats (AES67 profile, Dante-compatible)

RTP transmit:
- Version 2, no padding/extension/CSRC, marker 0, payload type 98, random SSRC and initial sequence per stream (from the OS RNG).
- Payload: L24 big-endian, interleaved, 48 frames per packet (1 ms). 1..8 channels per stream (8 ch: 1192 bytes on the wire including IP/UDP/RTP, well under the MTU). Each stream channel carries one send slot (7.3); an empty slot is sent as silence.
- float → L24: clamp to [−1, 1), `round(x × 8388608)` clamped to [−8388608, 8388607].
- UDP destination: the stream's saved address and port (default port 5004). Multicast default range 239.69.0.0/16. Multicast TTL 16 (`IP_MULTICAST_TTL`), `IP_MULTICAST_IF` = selected interface address, loopback on (so local monitoring and local routing work). DSCP per `network.qos` (7.9): AF41 → `IP_TOS = 0x88` by default (profile `aes67`), EF → `0xB8` with the Dante profiles; changed live on the open sockets.

RTP receive:
- Accept L24 and L16, 48 kHz, 1–8 ms or 125/250/333 µs packet times, up to 64 channels per stream. *New in 0.0.2:* a packet is accepted only if its payload is exactly `frames_per_packet × channels × bytes_per_sample` bytes, where `frames_per_packet` comes from the SDP (`a=framecount`, else `round(ptime × 48)`); anything else counts as `malformed`. (0.0.1 accepted any whole number of frames, so a 2-channel packet decoded with an 8-channel SDP became 12 frames of noise.)
- SSRC lock (*new*): a subscription locks on the SSRC of the first accepted packet. A packet with another SSRC is dropped and counted as `foreign`, unless no packet with the locked SSRC was accepted for 200 ms; then the subscription re-locks on the new SSRC and resets its sequence tracker (a sender that restarted picks a new SSRC). Re-locking is counted (`relocks`).
- Sender address filter (*new*): every subscription has an optional expected source address, checked in user space on every packet (`foreign` when it differs): the SDP's `a=source-filter` address if any; else, for a *stale* subscription (made from a stored SDP while the source is not announced, 7.6), the SDP `o=` address when it is a unicast, non-zero IPv4 address. Present (announced) subscriptions without a source-filter accept any sender, as in 0.0.1, because some devices announce an `o=` address that differs from the address they send from. The filter is kept in an atomic of the runtime (`RxRuntime::origin_filter`, 0 = none), not in `RxParams`, so a stale subscription that becomes present keeps its socket and counters and only drops the filter.
- Extend the 32-bit timestamp to 64 bits as the value congruent mod 2^32 closest to `M_now`.
- Join the multicast group on the selected interface (`IP_ADD_MEMBERSHIP`; `IP_ADD_SOURCE_MEMBERSHIP` when the SDP has a source-filter). Multicast streams bind `group:port`, unicast streams bind `0.0.0.0:port`, all with `SO_REUSEADDR` and `SO_REUSEPORT`, and packets are filtered by destination via `IP_PKTINFO` (Linux) / `IP_RECVDSTADDR` (macOS) when several groups share a port. (Unicast datagrams go to only one socket of a reuse group, so a multicast stream's socket must never be bound to the wildcard address.)
- Counters per stream: packets (accepted by the checks above), bytes, lost (sequence gaps), late, early, malformed, foreign, relocks, `written` (packets written into the rec ring), and the host times `last_rx_host_ns` (last accepted packet) and `last_written_host_ns` (last packet written into the rec ring, set only on `PacketOutcome::Written`).

SDP generated for each transmit stream (CRLF line endings). The first block is byte-for-byte the 0.0.1 template; the EtherAudio lines (5.1) follow it:

```
v=0
o=- {session_id} {session_version} IN IP4 {source_ip}
s={stream_name}
c=IN IP4 {dest_ip}/{ttl}            (unicast: c=IN IP4 {dest_ip})
t=0 0
a=clock-domain:PTPv2 0
m=audio {port} RTP/AVP 98
c=IN IP4 {dest_ip}/{ttl}
a=rtpmap:98 L24/48000/{channels}
a=sync-time:0
a=framecount:48
a=ptime:1
a=mediaclk:direct=0
a=ts-refclk:ptp=IEEE1588-2008:{gm_identity_hex_dashed}:0
a=recvonly
a=source-filter: incl IN IP4 {dest_ip} {source_ip}     (multicast only)
a=x-etheraudio-node:...            (5.1)
a=x-etheraudio-group:...
a=x-etheraudio-group-name:...
a=x-etheraudio-labels:...          (only if a label is set)
a=x-etheraudio-unused:...          (only if a slot is empty)
```

`gm_identity_hex_dashed` = 8-byte clock identity as `XX-XX-XX-XX-XX-XX-XX-XX` (uppercase). session_id = `session_id_for(stream id)` (FNV-1a 64 folded to 32 bits, never 0) where the stream id is the part id (7.3); session_version increments when the SDP text changes (existing `sdp_versions` logic, keyed by part id). `stream_name` is the part name (7.3), never empty.

The announced grandmaster follows the PTP role: the followed grandmaster while following, our own identity while leading. While listening (no master) the last announced value is kept (holdover). Until PTP has followed or led once, SAP announcements are held for at most the auto-mode listen period + 1 s (9 s) after PTP starts (measured from when the network interface was selected and the PTP and SAP threads started, not from process start, which may include the start-up wait for an interface); then, or at once when PTP is disabled, our own identity is used.

With PTP off (*decided in 0.0.2-alpha.6*, IEEE 1588-2008 audit) the SDP keeps the PTP form with our own identity, `a=ts-refclk:ptp=IEEE1588-2008:{own identity}:{domain}`, and does not switch to RFC 7273's `a=ts-refclk:local`. AES67-2018 signals the reference clock with the IEEE 1588-2008 form and requires receivers to support only that form, and Dante silently ignores SDP it does not consider well formed (Audinate's sample SDP notes), so a `local` reference could make a Dante device (or another strict AES67 receiver) refuse the stream. The PTP form is still true: the RTP timestamps come from our own clock on the PTP epoch (TAI from CLOCK_REALTIME), named by our own clock identity, exactly as when we lead; a receiver that compares grandmasters sees a clock it cannot reach and treats the stream as another clock domain, which it is. `reference_clock()` (7.4) already treats this state as "no reference" for our own receive warnings.

SDP parser accepts the above plus common Dante/RAVENNA variants: session-level or media-level `c=`, `a=rtpmap` L16/L24, `a=ptime` float, `a=framecount`, `a=ts-refclk`, `a=mediaclk` with offset, `a=source-filter`, `i=`, extra unknown attributes ignored, LF or CRLF. Each `m=` section is evaluated on its own (session-level `c=` and attributes as defaults); the first `m=audio` section with an L16/L24 payload type is used, whatever sections come before it.

`SdpStream` fields the 0.0.2 receive path relies on (existing ones keep their names; A adds only what is missing):

- `frames_per_packet()` (existing method): `framecount` if present, else `round(ptime_ms × 48)`; the receive checks above use it (stored in `RxParams`).
- `ts_refclk_gm: Option<[u8; 8]>` and `ts_refclk_domain: Option<u8>` (existing): the grandmaster of `a=ts-refclk:ptp=IEEE1588-2008:{id}[:{domain}]`; None for other forms (`localmac=`, `ptp=traceable`, missing). The API shows it with `format_gm_identity` (uppercase `XX-XX-…`).
- `origin_username`, `origin_session`, `origin_ip` (existing) and `session_identity()` (existing): the `o=` identity used for keys, matching and re-keying (7.4).
- `info: Option<String>` (existing, `i=`, media level preferred).
- *New* `pub channel_labels: Vec<String>`: parsed from `info` when it has the Dante form `{n} channel: {name}` or `{n} channels: {name}, {name}, ...` where n equals the stream's channel count and exactly n comma-separated names follow (each trimmed, empty allowed, cut to 32 characters, control characters removed). Any other `i=` text gives an empty list. Example (Dante style, to be confirmed with a capture on the Mac, 13.9): `i=2 channels: TxChan 0, TxChan 1`.

### 5.1 EtherAudio SDP metadata

Media-level attributes appended after the last standard line of the generated SDP, in this order. Unknown `a=` attributes are ignored by RFC 4566 conforming receivers (section 5.13 of the RFC), so Dante and other AES67 gear see a plain AES67 stream; the Mac test confirms Dante Controller still lists and subscribes to the streams (13.9).

```
a=x-etheraudio-node:{node_id} {network_name}
a=x-etheraudio-group:{send_id} {part} {first}
a=x-etheraudio-group-name:{send_name}
a=x-etheraudio-labels:{label_1}|{label_2}|...|{label_n}
a=x-etheraudio-unused:{i},{j},...
```

Every value depends only on this part, the send's name and the Mac's network name. In particular no line contains the send's part count or total channel count, so adding or removing channels at the end of a send leaves the SDP text, `session_version` and SAP message hash of every untouched part byte-identical (tested, 13.3). What re-announces which part:

| Change | Parts re-announced |
| --- | --- |
| add outputs (appended) | the last part if it grows, plus new parts |
| remove outputs | the parts that held them (their place becomes silent: `unused` changes) |
| fill an empty place (7.3) | that part |
| rename an output (`channel_names.outputs`) | the parts that carry that output (labels change) |
| rename the send | every part (computed part names `s=` and `group-name` change) |
| change the Mac's network name (`device_name`) | every part of every send |
| change channels per stream, Tidy up | every part (boundaries move; the UI warns) |

- `node_id`: the sender's `node_id` (16 lowercase hex digits, 7.1). `network_name`: the sender's `device_name` (7.1, "Name of this Mac on the network"), control characters replaced by spaces, trimmed, at most 64 characters, may contain spaces (rest of line).
- `send_id`: the send's id (charset `A-Z a-z 0-9 - _ .`). `part`: this stream's 1-based part number. `first`: the send position (1-based place index) of this stream's channel 1 = (part − 1) × channels_per_stream + 1.
- `send_name`: the send's name, rest of line, control characters replaced by spaces.
- `labels`: exactly n = this stream's channel count entries; entry i is the output channel name (7.1 `channel_names.outputs`) of the device output in that place, or empty for an empty place or an unnamed output. Each entry is at most 32 characters and is percent-encoded: `%` (0x25), `|` (0x7C), every byte below 0x20 and 0x7F become `%XX` (uppercase hex); other UTF-8 is literal. The line is omitted when every entry is empty.
- `unused`: comma-separated, ascending 1-based stream channel indexes whose place is empty (sent silent). Omitted when there is none.

Parsing (`ea_core::sdp`): these attributes are read at media level, falling back to session level. `SdpStream` gains `pub ea: Option<EaMeta>`:

```rust
pub struct EaMeta {
    pub node_id: String,        // 16 lowercase hex
    pub host: String,           // the sender's network name
    pub send_id: String,
    pub part: u16,              // 1..=256
    pub first: u16,             // 1-based send position of stream channel 1, 1..=256
    pub send_name: String,
    pub labels: Vec<String>,    // empty, or exactly `channels` entries (decoded)
    pub unused: Vec<u16>,       // 1-based stream channel indexes, ascending
}
```

`ea` is Some only if `x-etheraudio-node` and `x-etheraudio-group` are both present and valid: node id 16 lowercase hex; send id valid; 1 ≤ part ≤ 256; 1 ≤ first and first + channels − 1 ≤ 256. A group-name line missing → `send_name` = send id. A labels line with a different entry count or a bad escape → `labels` empty. An unused line with an index outside 1..channels → `unused` empty. Malformed EtherAudio lines never make the SDP itself fail to parse. `generate()` writes the lines from `ea` when it is Some. Names and labels are cleaned again when shown (`name_from_sdp` rules). Receivers derive a send's channel count from the parts they know (7.4); no released version used another format, so there is no compatibility path.

### 5.2 SAP

SAP (RFC 2974), unchanged rules:
- Send to 239.255.255.255:9875 (TTL 16), every 30 s per stream, plus once immediately on creation; send a deletion message (T bit) on removal and on clean shutdown. One announcement per enabled send part.
- Header: V=1, A=0 (IPv4), R=0, T, E=0, C=0, auth len 0, msg id hash = 16-bit hash of SDP origin line, originating source = interface IPv4, then `application/sdp\0`, then SDP.
- Listen on the same group/port; keep a table of discovered streams keyed by (origin ip, msg id hash); when an announcement arrives whose SDP `o=` username, session id and origin address match an existing entry, it replaces that entry (a new session_version changes the hash, so the old entry must not linger); expire entries after 120 s without an announcement; delete on deletion message. A deletion whose payload has a usable `o=` line (a full SDP or the `o=` line alone) removes only the entry with the same `o=` identity, and only if the deletion's session_version is ≥ the entry's (deleting an older version never removes its replacement). The 16-bit msg id hash is not unique (some senders reuse one value, or 0, for all their sessions), so only a deletion without a usable `o=` line removes by (SAP origin, msg id hash), and never for hash 0. Our own announcements are listed too, flagged `local: true`; received packets never replace or remove those entries (only our announcer does).
- Discovered ids are `{origin_ip}-{sess-id}` for `o=- <digits>`, else `{origin_ip}-h{16 hex digits}` (hash of username and session id), so every `o=` identity gets its own URL-safe id.
- Flood limits: at most 512 remote entries (new sessions beyond that are dropped and counted until entries expire), SDPs up to 4096 bytes, and at most 64 datagrams read per loop iteration so our announcements, expiry and shutdown are never starved.
- New: every change of the discovery table (insert, replace, expire, delete) sets `Engine::routing_dirty` (7.6). Each entry records `last_announce_unix_ms` (wall clock of the last announcement).
- New: a remote announcement whose `x-etheraudio-node` carries our own `node_id` means a cloned disk (Migration Assistant, disk image). The engine sets `status.node_id_conflict = { "other_ip": "…", "other_name": "…" }` (cleared 120 s after the last such announcement) and logs it once per hour; it never changes its node id by itself (receivers have routes to it). The fix is `etheraudio node-id reset` (8) or the Settings button on one of the two Macs (7.8 `POST /api/v1/node-id/regenerate`).

## 6. PTP (ea_core::ptp)

Changed after the first test of 0.0.2-alpha.2 with Dante gear (a follower that never gets a Delay_Resp, Dante Virtual Soundcard on the same ports, two leaders): following without a delay measurement, Delay_Req pacing and matching, holdover, the Sync timeout, the optional interface-address socket pair (`ptp.unicast_replies`), retrying the sockets, the leader-mode and low-priority warnings and the diagnostics in 7.8. Everything else is as in 0.0.1.

*Changed in 0.0.2-alpha.6* after an audit against IEEE 1588-2008 and the AES67-2018 Annex A media profile: every minor version of PTPv2 accepted, receive rules (wrong UDP port, alternateMasterFlag, duplicate or older Announces, a "too big" correctionField), the announced timescale after following another master, configurable leader intervals and announceReceiptTimeout with range checks, a stable fallback clock identity, golden byte vectors for every message EtherAudio sends, and Delay_Req at random intervals (9.5.11.2); beyond the standard, receive timestamps on the host clock, bracketed transmit timestamps, a "locked without delay measurement" state and read-only management answers. The rule: 1588-2008 and the AES67 media profile are the floor; where EtherAudio does better, the improvement stays and is listed in 6.1 with the clause it goes beyond, and it never changes what other devices see on the wire in a non-standard way.

- IEEE 1588-2008 (PTPv2) over UDP/IPv4, multicast 224.0.1.129, event port 319, general port 320, domain 0 (configurable), E2E delay mechanism. We send versionPTP 2, minorVersionPTP 0. On receipt only versionPTP decides: every minorVersionPTP of versionPTP 2 is accepted (*new in alpha.6*; 1588-2008 13.3.1 reserves those bits, reserved fields are ignored on receipt, and 1588-2019 keeps messages of one versionPTP compatible); 2.1 (1588-2019) as before, 2.2 and later too. PTPv1 (versionPTP 1, whatever the high nibble) is rejected.
- Message types: Sync, Delay_Req, Follow_Up, Delay_Resp, Announce; Management (*new in alpha.6*) answered read-only, below. Ignore others (Signaling, Pdelay_*, PTPv1 packets).
- Receive rules (*new in alpha.6*), each counted in `PtpStats::rx_ignored` (`clock.ptp.rx_ignored`, 7.8):
  - An event message (Sync, Delay_Req) that arrives on the general port, or a general message (Announce, Follow_Up, Delay_Resp) on the event port, is dropped. Hardening: Annex D binds senders to those ports, so no compliant device does this, and an event message on port 320 has no meaningful receive timestamp.
  - An Announce with alternateMasterFlag set is ignored (1588-2008 Table 20 and 17.4: EtherAudio does not run the alternate master option, and never sets the flag itself).
  - An Announce with the same sequenceId as the last one counted from that port (a duplicate from a network loop or mirror port), or up to 16 behind it (reordered), is not counted toward qualification and does not overwrite the stored dataset (9.3.2.5 counts distinct Announces). Ids compare mod 2^16 (65535 to 0 is newer). More than 16 behind means the master restarted its counter, and the Announce counts.
  - A correctionField of 0x7FFF FFFF FFFF FFFF ("too big", 13.3.2.7) in a one-step Sync, in either the Sync or the Follow_Up of a two-step pair, or in a Delay_Resp makes that sample unusable: no offset sample, no rate fit, no path delay; the Delay_Req stays outstanding until it expires or a usable reply arrives. (As a number it would be about 39 hours, and three in a row used to step the clock by that much.)
- Software timestamps (1588-2008 7.3.4 allows them):
  - Receive (*changed in alpha.6*): macOS `SO_TIMESTAMP_MONOTONIC`, the kernel's `mach_absolute_time` at the same point of the receive path as `SO_TIMESTAMP`, which is the host clock itself (`host_ns`, SPEC 3): 41.7 ns ticks on Apple silicon instead of 1 µs, and no conversion through CLOCK_REALTIME, so a wall-clock step or NTP slewing never moves a timestamp. `SO_TIMESTAMP` (µs, CLOCK_REALTIME, converted to host_ns with a sampled REALTIME − host offset) is enabled too and used for any packet without the monotonic one, or alone on a kernel that refuses the option. Linux: `SO_TIMESTAMPNS`, converted the same way. Without a kernel timestamp, `host_ns` right after `recvmsg`. `clock.rx_timestamps` (7.8) names the kind of the latest packet: `monotonic`, `realtime` or `user`.
  - Transmit (*changed in alpha.6*): `host_ns` read just before and just after `send_to`; the timestamp is the time after (as before). The engine passes both to `PtpPort::on_tx_timestamp_window`. When the call took over 50 µs (`TX_GAP_FLOOR_NS`) and over 4 times its typical duration (an EWMA of earlier calls, each clipped to the limit so one slow call does not raise it, while a host where every call is slow raises it within a few dozen sends; the first 8 sends only teach it, since the first `send_to` on a socket is slow), the departure time is uncertain by that much. A follower then takes no path delay from that Delay_Req (its Delay_Resp is matched and dropped, not counted as unmatched; only our own measurement changes, nothing on the wire), counted in `PtpStats::tx_timestamp_rejected` (`clock.ptp.tx_timestamp_rejected`). A leader still sends the Follow_Up for that Sync, as 1588-2008 9.5.10 requires for every two-step Sync, with the middle of the bracket as preciseOriginTimestamp: off by at most half the call's duration instead of all of it, and followers see an ordinary Sync and Follow_Up. Counted in `PtpStats::tx_sync_slow` (`clock.ptp.tx_sync_slow`).
- BMCA: dataset comparison per 1588-2008 9.3.4. Different grandmasters (Figure 27): grandmasterPriority1, clockClass, clockAccuracy, offsetScaledLogVariance, grandmasterPriority2, then grandmasterIdentity, lower wins. Same grandmaster (Figure 28): stepsRemoved when they differ by more than 1; when they differ by 1, the identities of the receiver and sender of the farther one decide "better" or "better by topology" (equal is ERROR-1); with equal stepsRemoved the sender port identities, then the receiver port numbers, break the tie (equal is ERROR-2). A table test covers every attribute and branch. Foreign master qualification: 2 distinct Announces (see the receive rules) within 4 of the master's announce intervals; an Announce with stepsRemoved 255 or more is not qualified. Announce receipt timeout: `ptp.announce_receipt_timeout` of the master's announce intervals (*new in alpha.6*: configurable 2..10, default 3, the AES67 default).
- Follower servo: offset = t2 − t1 − mean_path_delay; delay = ((t2 − t1) + (t4 − t3)) / 2 using two-step correction fields. Median-of-5 filter on delay, PI servo on offset (kp 0.7, ki 0.3 per sync, frequency clamp ±500 ppm). Step (increment epoch) only after 3 consecutive samples with |offset| > 1 ms (`step_confirm`); a shorter run is an outlier, typically one Sync held up by a busy host, and is ignored: no step and no frequency change; *new in 0.0.2-alpha.5:* each ignored run that ends in a normal sample counts in `PtpStats::outliers_ignored` (`clock.ptp.outliers_ignored`, 7.8), a run that ends in a step does not (measured before this rule: one 1.5 ms outlier caused a step and a step back 0.1 s later, two audible glitches). Locked when |offset| < 50 µs for 8 consecutive syncs; unlocked after one announceReceiptTimeout (3 announce intervals with no Announce, which also drops the master), after no Sync for max(2 s, 16 sync intervals), or by a step.
- Follower without a path delay (*new*): until the first Delay_Resp is accepted the follower only steps (|offset| > 1 ms on 3 consecutive samples). Once it has had Sync samples from its master for 2 s (`NO_DELAY_GRACE_NS`) without a path delay, it runs the servo with mean_path_delay 0 and logs one warning. It then locks and follows the master's rate; it runs behind the master by the one-way delay d (tens of µs on a LAN: offset = t2 − t1 with d taken as 0 is driven to 0, so local time = master time − d; sends then reach receivers d later, 3.4) instead of the clock running at the host crystal's rate and stepping 1 ms every 1 ms / crystal error (about every 2 minutes at 8 ppm, the Dante dropout). A later accepted Delay_Resp sets the path delay and the servo slews the difference. `delay_missing` (7.8) is reported when following for at least 5 s without any accepted Delay_Resp.
- Delay_Req (*changed in alpha.6*, 1588-2008 9.5.11.2 and 7.7.2.4): after the first Sync sample from the master, Delay_Reqs go at random intervals, each drawn uniformly from 0 to 2^(L+1) s, so the mean is 2^L s, where L is the logMinDelayReqInterval of the master's latest Delay_Resp (0x7F, unspecified, never counts), 0 (one per second on average) until one has said, and never below −3: the cap of 8 per second is kept as an average whatever the master asks for, plus a hard bound of 16 in any 1 s (`MAX_DELAY_REQ_BURST_PER_S`, twice the average, so it practically never holds back the draw at 8 per second). The draws come from a small PRNG (SplitMix64) seeded from the clock identity and port number (as ptp4l seeds its delay timer): two followers draw different sequences, one identity always the same. The requests are not tied to Sync arrival: the timer runs on its own (`next_deadline` includes it), and each request is paired with the latest Sync sample for the path delay. The host interval between them (h3 − h2, up to 2.5 sync intervals, half a sync interval on average) is turned into master time with the master's rate as measured when the request goes (the holdover rate: the long-window average, or the line fitted to the raw Sync samples; the clock's current rate only before either exists), not with the servo's current output. That output carries the proportional phase correction (0.7 × offset per sync interval: 56 ppm for an offset of 10 µs), and scaling by it put (servo rate − master rate) × (h3 − h2) / 2 into every sample, a bias while the servo slews: in the simulator the path delay was about 40 % noisier than with one request per Sync and the clock tracked the leader about 5 % worse (`ptp_path_delay_noise_with_random_delay_req`). The first request goes at a random moment within one sync interval after the first Sync sample (9.5.11.2 only requires it to follow a Sync; random, so followers that start together do not send together, and within one sync interval, so the path delay comes as fast as before). When a Delay_Resp changes L, the next request is drawn from the new L at once. No request goes while the latest Sync sample is more than 2.5 sync intervals old (holdover); they resume with the Syncs. Before alpha.6 one Delay_Req followed every Sync sample (at most one per second until L was known, then at that interval with 10 % slack, at most 8 per second): every follower sent in the millisecond after each Sync, and with logSyncInterval −4 and L = 0 the mean was 0.9375 s, below the minimum. The last 8 outstanding Delay_Reqs are kept by sequence id (each matchable for 8 s), so a reply that arrives after later requests went out (a slow or rate-limiting leader) still completes its measurement. A Delay_Resp from the master addressed to us that matches no outstanding request (unknown or expired id, or a duplicate) is counted in `unmatched_delay_resp`, not dropped silently. The learned interval and the table are reset on a master change.
- Holdover and Sync timeout (*new*): the follower keeps a long-window average of the servo's frequency while locked (a running mean, then an EWMA with a 32 s time constant; it counts once it covers 10 s). Until it does (the first lock time plus 10 s after every master change), the holdover rate is the master's rate fitted directly from the raw Sync samples: a least-squares line of master time t1 against host receive time h2 over all samples from the current master, used once they span 2 s (`RateFit`; independent of the servo and of our own steps, a few ppm after a few seconds with 50 µs of jitter; a sample more than 10 ms off the line, a jump of the master's time, restarts the fit). With neither, the clock keeps its last rate. When two Syncs in a row are missing (2.5 sync intervals without a sample), the clock runs at the holdover rate instead of the servo's last output, whose proportional term carries one jittery sample (hundreds of ppm with software timestamps). The same rate is used when the master is dropped (announce timeout) and when an auto port goes from follower to leader. The average and the fit are reset on a master change. The Sync timeout (max(2 s, 16 sync intervals), counted from the last Sync sample, or from becoming follower if none arrived) no longer requires lock: it always unlocks, logs once per loss ("no Sync from master") and sets `sync_lost` until a Sync arrives again.
- Leader mode (config `ptp.mode`: `follower` | `auto` | `leader`; default `auto`): in `auto`, become leader if no qualified foreign master after 4 announce intervals AND our dataset wins BMCA against any that appear later. Our defaults: priority1 250, clockClass 248, accuracy 0xFE, variance 0xFFFF, priority2 250, so any Dante or dedicated grandmaster wins. Leader sends Announce every 1 s (logAnnounceInterval 0, `ptp.log_announce_interval`), two-step Sync + Follow_Up every 125 ms (logSyncInterval −3), answers Delay_Req with Delay_Resp, telling followers logMinDelayReqInterval −3 (`ptp.log_min_delay_req_interval`). Both are inside the AES67 ranges but not the AES67 defaults (1 and 0); they stay EtherAudio's defaults because they are better (6.1), and the AES67 defaults can be chosen in the config. Our time = free-run media clock (CLOCK_REALTIME-based, TAI offset 37 s): the Announce sets ptpTimescale and currentUtcOffsetValid with currentUtcOffset 37, timeSource INTERNAL_OSCILLATOR (0xA0), never timeTraceable or frequencyTraceable.
- Timescale after following (*new in alpha.6*, 1588-2008 7.2, 8.2.4, 9.4): once the clock has taken a master's time (stepped to it, or a Sync sample already within the 1 ms step threshold of it), it keeps that master's timescale; one or two samples further off (normal at first contact with a master on another timescale) do not count, and a leader then still announces its own TAI free-run time. If it later leads (the master is gone, or got worse), it continues that time without a step and announces that master's ptpTimescale, currentUtcOffset and currentUtcOffsetValid, never timeTraceable or frequencyTraceable (the time went through our oscillator), never leap59 or leap61 (EtherAudio does not execute a leap second), and timeSource INTERNAL_OSCILLATOR. Following a Dante or other AES67 grandmaster (PTP timescale, offset 37) changes nothing; following one on the ARB timescale, the leader no longer claims TAI for ARB time. Changing the mode keeps the clock, so it keeps the timescale too.
- Profile values (*new in alpha.6*, config 7.1, applied without a restart, range-checked when the config is saved or loaded):

  | Setting | EtherAudio default | AES67-2018 Annex A default | Range |
  | --- | --- | --- | --- |
  | `ptp.log_announce_interval` (leader) | 0 (1 s) | 1 (2 s) | 0..4 |
  | `ptp.log_min_delay_req_interval` (leader, sent in Delay_Resp) | −3 (8 per second) | 0 (1 per second) | −3..2 |
  | `ptp.announce_receipt_timeout` | 3 | 3 | 2..10 |

  The AES67 range for logMinDelayReqInterval is −3..5; 1588-2008 7.7.2.4 also requires it to be no more than logSyncInterval + 5, which is 2 with logSyncInterval −3, so 2 is the upper bound. logSyncInterval stays −3 (the AES67 default) and domain 0..127 as before. The auto-mode listen period follows the configured announce interval (max(4 intervals, 8 s): 8 s for 0 and 1, 16 s for 2, up to 64 s for 4). The auto-mode listen period is max(4 announce intervals, 8 s) (8 s = 4 × the AES67 default announce interval of 2 s, so one lost Announce does not make us lead), and an auto port does not start leading while a foreign master that beats our dataset is still announcing (not timed out per its own interval), even if not yet qualified (or no longer qualified). This applies to a follower too: when its master drops out of qualification (late or lost Announces) but has not timed out, the port stays follower in holdover; it leads only after the master times out and the listen period passes, or at once if a still-qualified master starts advertising a dataset worse than ours. Set DSCP on PTP sockets per `network.qos` (7.9: EF 0xB8 on both ports by default; `dante_cs7` uses CS7 0xE0 on the event port), TTL 1.
- Low priority warning (*new*): in `auto` mode a `ptp.priority1` below 128 is accepted but shown as a clock warning (7.8), because it beats a Dante device's default priority1 of 128 and so can make this Mac the leader of a Dante network.
- Leader mode warning (*new*): in `leader` mode foreign masters are tracked but not followed. When a qualified foreign master's dataset beats ours, the port reports it (`PtpPort::leader_conflict`), logs it once ("there are now two leaders"), and the engine shows "Another clock leader is on the network. Set Clock role to Automatic." (7.8, 12.5). It clears when that master times out or the mode changes. The auto defaults stay priority1 250, class 248, priority2 250, domain 0.
- Clock identity (*changed in alpha.6*, 1588-2008 7.5.2.2): EUI-64 from the selected interface's MAC (insert FF FE). When that interface has no MAC (a VPN tunnel), the MAC of another interface of this Mac (the first one that is up), still a 7.5.2.2 identity. On loopback (test engines, the no-network fallback) no MAC is borrowed: PTP never leaves the host there, and several engines on one host would share one identity and drop each other's messages as their own. Else a random identity (locally administered bit set, multicast bit clear) made once, saved as `ptp.fallback_clock_identity` in the config and reused on every start, so the identity (and the `ts-refclk` of an EtherAudio leader) no longer changes on a restart; the log says it is non-standard (not from a MAC; 1588-2019 7.5.2.2.2 allows it).
- Management (*new in alpha.6*, 1588-2008 clause 15, `ptp::mgmt` and `PtpPort`): a management message on the general port, in our domain, with actionField GET, SET or COMMAND, a MANAGEMENT TLV, and a targetPortIdentity that is ours or the all-ones wildcard (clock identity and port number each), is answered; anything else (another domain, another target, the event port, RESPONSE or ACKNOWLEDGE from other clocks, a reserved action, a request without a MANAGEMENT TLV) is ignored and counted in `rx_ignored`, so two EtherAudio Macs never answer each other. GET of NULL_MANAGEMENT, CLOCK_DESCRIPTION, DEFAULT_DATA_SET, CURRENT_DATA_SET, PARENT_DATA_SET, TIME_PROPERTIES_DATA_SET or PORT_DATA_SET gets a RESPONSE with the data (15.5.3): DEFAULT twoStepFlag set and slaveOnly in `follower` mode, numberPorts 1, our priorities, quality, identity and domain (in `follower` mode clockClass 255, the class of a slave-only clock, 7.6.2.4 Table 5; the configured class otherwise); CURRENT stepsRemoved (the master's + 1 while following, else 0), offsetFromMaster and meanPathDelay (scaled ns, 0 unless following); PARENT the master's port identity, priorities, quality and grandmaster identity while following, else our own (with the same clockClass as DEFAULT), with parentStats false and the "not computed" observed variance 0xFFFF and phase change rate 0x7FFFFFFF; TIME_PROPERTIES the master's while following, else what we announce (6, timescale after following); PORT our port identity, portState (LISTENING 4, MASTER 6, UNCALIBRATED 8 while following unlocked, SLAVE 9 locked), logMinDelayReqInterval (the master's once learned while following, else ours), logAnnounceInterval, announceReceiptTimeout, logSyncInterval, delayMechanism E2E, version 2; CLOCK_DESCRIPTION an ordinary clock, "IEEE 802.3", the MAC (when the identity came from one), UDP/IPv4 and the interface address, productDescription "EtherAudio;etheraudiod;", revisionData ";;{version}", userDescription the device name at engine start (at most 128 bytes), profileIdentity 00-0B-5E-00-01-00 (AES67 media profile), padded to an even length. Every other GET, and every SET and COMMAND, gets a MANAGEMENT_ERROR_STATUS TLV: NOT_SUPPORTED for a managementId that 1588-2008 Table 40 defines, NO_SUCH_ID for any other, WRONG_LENGTH for a GET that carries data; a COMMAND's reply has actionField ACKNOWLEDGE, the others RESPONSE. The reply (15.4.1) has our sourcePortIdentity, the request's domain and sequenceId, targetPortIdentity = the requester, startingBoundaryHops = the request's startingBoundaryHops minus its boundaryHops, boundaryHops the same, controlField 4, logMessageInterval 0x7F, and goes multicast on the general port (Annex D). Nothing in a request changes the port: settings change only through the config (7.1). At most 16 replies at once and 16 per second (token bucket); more are counted in `management_rate_limited`, not answered. Counters `rx_management` (requests addressed to us) and `tx_management` (replies).
- Lock state (*new in alpha.6*): `PtpPort::lock_state` and `clock.lock_state` (7.8): `freerun`, `leader`, and while following `acquiring` (not locked), `locked`, `locked_without_delay` (locked on the master's rate with no accepted Delay_Resp, so the servo runs with path delay 0 and the clock is behind the master by the one-way delay; from the moment of lock, where `delay_missing` waits 5 s) or `holdover` (2.5 sync intervals without a Sync sample, or the Sync timeout). `locked` stays a boolean as before and the shared memory engine state stays 2 (PTP locked) in both locked states, so the driver is unchanged.
- Pure logic (parse, serialize, BMCA, servo) is platform-independent and unit tested; sockets live in the engine.
- Sockets (engine, *new*): the event and general ports are bound to 0.0.0.0 with `SO_REUSEADDR` + `SO_REUSEPORT` (joined to 224.0.1.129 on the interface; multicast, unicast, and all sending). macOS hands a unicast datagram only to the oldest wildcard-bound socket of a reuse group, so when another program (Dante Virtual Soundcard) bound 0.0.0.0:319/320 first it takes every unicast PTP datagram sent to this Mac, including unicast Delay_Resps meant for EtherAudio; the follower then has no path delay and relies on the rule above. Config `ptp.unicast_replies` (default false, applied live) also binds both ports to the interface address (unicast only) and the PTP thread polls all four: a socket bound to the interface address is the more specific match and gets every unicast datagram to this Mac on that port whatever the bind order. Multicast never reaches it, so nothing arrives twice. The cost is why it is off by default: the other program then gets **no** unicast PTP while EtherAudio runs (EtherAudio drops what is not its own, PTPv1 included), so Dante Virtual Soundcard on the same Mac loses its unicast delay replies if its leader answers by unicast. Turn it on only when no other PTP program runs on the Mac and the leader answers by unicast. If another program binds the interface address itself, the oldest of those wins again. A failure to bind the interface pair is logged and PTP runs on the wildcard pair.
- Socket retry (*new*): if the wildcard sockets cannot be opened at start (another program holds a port without `SO_REUSEPORT`), PTP is off, the engine free-runs, and the PTP thread tries again every 5 s (`PTP_RETRY_NS`) without a restart. Meanwhile `clock.ptp_enabled` is false and `clock.ptp_error` says why in plain words (for a port in use: "UDP port 319 is in use by another program (Dante Virtual Soundcard?). EtherAudio tries again every 5 seconds, and clock settings apply when it starts."). Clock settings changed meanwhile are kept and applied when the sockets open. `--no-ptp` never retries.
- Test ports (*new*, testing only): `etheraudiod --test-ptp-ports EVENT,GENERAL` uses those UDP ports instead of 319/320 (multicast group unchanged), so test engines and `tools/ptp-leader-sim` never share ports with an installed engine. It is not in the config file and not for production use.

### 6.1 Standards conformance, deliberate choices and extensions (*new in 0.0.2-alpha.6*)

Wire format: every message EtherAudio sends (Announce, two-step Sync, Follow_Up, Delay_Req, Delay_Resp) is checked byte for byte against hand-written vectors laid out per 1588-2008 Tables 18 to 30, with EtherAudio's defaults and with the AES67 defaults, and each vector parses back to the same bytes (`ptp::port` tests `golden_*`). Transport is Annex D (224.0.1.129, event 319, general 320, TTL 1; 224.0.0.107 is never used, correct for E2E); DSCP per AES67 by default (7.9).

Defaults that differ from the AES67 defaults, inside the profile ranges, kept because they are better (both configurable, 6):

| Value | Clause | Why EtherAudio's default is better |
| --- | --- | --- |
| Leader logAnnounceInterval 0 (AES67 default 1) | AES67-2018 Annex A (range 0..4); 1588-2008 7.7.2.2 | A follower notices a lost leader after 3 s instead of 6 s, so failover is faster. Faster Announces never trip a follower's timeout, and followers time out by the leader's advertised interval. On a mixed AES67 domain choose 1 to keep the domain uniform (7.7.2.2). |
| Leader logMinDelayReqInterval −3 (AES67 default 0) | AES67-2018 Annex A; 1588-2008 7.7.2.4, 9.5.12 | Followers may measure the path delay 8 times a second, so the median-of-5 delay filter settles in under a second and tracks changes. The cost is more Delay_Req and Delay_Resp traffic to a software-timestamped leader; with many followers choose 0. |

Deliberate choices that 1588-2008 allows:

| Choice | Clause |
| --- | --- |
| priority1 = priority2 = 250 and clockClass 248 by default, so Dante or a dedicated grandmaster always wins; 0..255 configurable, warning below 128 in auto mode | 7.6.2.2, 7.6.2.3, AES67 Annex A |
| Port states collapsed into Listening / Follower / Leader; PRE_MASTER skipped (qualification timeout N = 0 for M1/M2); PASSIVE unreachable for one port with class 248 | 9.2.5, 9.2.6.10 |
| Follower mode is a slave-only clock and reports clockClass 255 with slaveOnly set in management answers (DEFAULT_DATA_SET, and PARENT_DATA_SET while it names our own clock) instead of 248; a slave-only port sends no Announce and its state decision never compares our dataset, so nothing else changes | 7.6.2.4 Table 5, 9.2.2 |
| Software timestamps (receive on the host clock, `SO_TIMESTAMP_MONOTONIC`, with `SO_TIMESTAMP` as fallback; transmit read before and after `send_to`, the time after used) rather than hardware timestamps, which macOS does not offer | 7.3.4 |
| Opt-in DSCP profiles `dante` (audio and clock EF) and `dante_cs7` (clock event CS7); the default stays `aes67`. Note: `dante` puts clock and audio in one class, so the clock gets no priority over audio; use it only when the switch is set up for that | AES67 DSCP values are configurable defaults |
| Management: read-only GET of the data sets listed in 6; settings change only through the config, so SET and COMMAND are refused with NOT_SUPPORTED. The 1588 default profile's full list (Annex J.3.2: USER_DESCRIPTION, PRIORITY1/2, DOMAIN, the interval ids, ENABLE_PORT and DISABLE_PORT) is not offered; whether the AES67 media profile carries that requirement over is still to be checked against the profile text | clause 15, J.3.2 |

Extensions: behaviour 1588-2008 does not define, beyond the standard, none of which changes what other devices see on the wire:

| Extension | Clause it goes beyond |
| --- | --- |
| Leader mode (opt-in, not the default) forces MASTER even when a better master is qualified, with a warning ("two leaders") | 9.3.3 state decision |
| Following without a path delay: after 2 s without an accepted Delay_Resp the servo runs with meanPathDelay 0 (better than free-running); Delay_Reqs keep going; reported as its own lock state, `locked_without_delay` (*alpha.6*) | 11.3 |
| Auto mode waits max(4 own announce intervals, 8 s) before leading, re-listens after a parent timeout, and does not lead while a better master is still announcing even if not (yet, or no longer) qualified: stricter than Figure 23, failover as fallback grandmaster a few seconds slower | 9.2.6.10, Figure 23 |
| Qualification window and receipt timeout measured in the foreign master's advertised announce interval, not our portDS value: the same in a uniform domain, more tolerant otherwise | 7.7.3.1, 7.7.2.2, 9.2.6.11 |
| Holdover after 2.5 missing sync intervals, Sync timeout max(2 s, 16 sync intervals), a step only after 3 samples over 1 ms | local clock recovery, not specified |
| Announces naming our own clock as grandmaster are dropped before the table (same outcome as Figure 28) | 9.3.4 |
| Messages on the wrong UDP port dropped (receive rules, 6) | Annex D binds senders only |
| Duplicate Announces detected, and a counter restart (more than 16 behind) accepted at once | 9.3.2.5 |
| Leader timescale follows where the time came from, leap flags never passed on | 7.2, 8.2.4 |
| Fallback clock identity saved and reused, another interface's MAC preferred | 7.5.2.2 |
| Delay_Req: the 8 per second cap kept as an average (L never below −3) with a hard bound of 16 in any second; the first request at a random moment within one sync interval of the first Sync, so the path delay comes as fast as before; none during holdover | 9.5.11.2 (only the interval distribution is specified) |
| Receive timestamps on the host clock (`SO_TIMESTAMP_MONOTONIC`): finer than 1 µs and immune to wall-clock steps and slewing | 7.3.4 (any timestamp source allowed; no precision set) |
| Transmit timestamps bracketed: a slow `send_to` gives no path delay from that Delay_Req (our own measurement only), and a slow Sync's Follow_Up, which always goes (9.5.10), carries the middle of the bracket, so its error is at most half the call's duration | 7.3.4 (no precision set) |
| Read-only management responder, rate limited, never changing state | clause 15 (refusing an action is allowed: 15.5.4, NOT_SUPPORTED) |

Done in alpha.6: Delay_Req at random intervals (9.5.11.2, audit F1) and management answers (clause 15, audit F10, read-only). Still open from the audit: a live check against a Dante device in AES67 mode and a ptp4l grandmaster with a capture (audit plan step 12).

## 7. Engine (`etheraudiod`)

CLI: `etheraudiod [--config PATH] [--interface NAME] [--api-bind ADDR] [--shm-name NAME] [--no-ptp] [--log-level LEVEL] [--version]`, plus `--test-ptp-ports EVENT,GENERAL` for tests only (6).

Threads:

| Thread | Priority | Job |
| --- | --- | --- |
| tx | real-time (macOS: `thread_policy_set` TIME_CONSTRAINT, period 1 ms; Linux: SCHED_FIFO 70 if permitted, else normal) | wake each 1 ms on an absolute deadline; for every enabled send stream send all due packets |
| rx | real-time | poll all subscribed sockets (1 ms timeout), write samples into the rec ring through each stream's channel map, zero future rec frames, clear released inputs, update counters |
| ptp | normal (default QoS: its receive timestamps are software timestamps) | PTP follower/leader, publishes clock anchor ≥ every 100 ms; while the PTP sockets cannot be opened, publishes the free-run clock and retries every 5 s (6) |
| sap | normal; macOS: utility QoS (efficiency cores) | announce + discovery |
| api | normal; macOS: utility QoS | HTTP server (tiny_http), config changes, RCU reclaim, failed-stream retry, routing refresh (7.6) |
| mach (macOS) | utility QoS | shm IPC server |
| heartbeat | normal; macOS: utility QoS | engine_heartbeat_ns every 50 ms, meters |
| netwatch | normal; macOS: utility QoS | interface checks, restart on interface change |

Real-time rules (tx, rx): no allocation, no locks, no logging, no syscalls other than socket send/recv/poll and clock reads. Streams and channel maps are preallocated; config and routing changes publish a new immutable stream table through an atomic pointer swap (RCU style: old table freed by the api thread after a 100 ms grace period). Counters are atomics.

### 7.1 Config file, version 2

JSON, created with defaults if missing, written atomically via temp file + rename (fsync). Example (a migrated 0.0.1 file plus a 20-channel send, some routes and a preset):

```json
{
  "version": 2,
  "node_id": "3f9c2a1b7d4e6f80",
  "device_name": "foh-mac",
  "channels": { "outputs": 64, "inputs": 64 },
  "interface": "",
  "rx_latency_ms": 5.0,
  "playout_latency_ms": 5.0,
  "ptp": { "mode": "auto", "domain": 0, "priority1": 250, "priority2": 250,
           "unicast_replies": false, "log_announce_interval": 0,
           "log_min_delay_req_interval": -3, "announce_receipt_timeout": 3,
           "fallback_clock_identity": "" },
  "network": { "qos": "aes67", "igmp_querier": "auto", "igmp_refresh": true },
  "api": { "bind": "127.0.0.1:47800" },
  "routing_locked": false,
  "allow_local_listeners": false,
  "next_send_seq": 3,
  "channel_names": {
    "outputs": { "1": "Kick", "2": "Snare" },
    "inputs": { "17": "Stage L", "18": "Stage R" }
  },
  "sends": [
    {
      "id": "tx-1", "name": "foh-mac", "enabled": true,
      "channels_per_stream": 8, "port": 5004,
      "slots": [1, 2, 3, 4, 5, 6, 7, 8],
      "streams": [
        { "part": 1, "id": "tx-1", "name": "foh-mac 1-8", "dest": "239.69.20.1", "port": 5004 }
      ]
    },
    {
      "id": "send-2", "name": "Stage Mix", "enabled": true,
      "channels_per_stream": 8, "port": 5004,
      "slots": [1, 2, null, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20],
      "streams": [
        { "part": 1, "id": "send-2.1", "name": null, "dest": "239.69.20.2", "port": 5004 },
        { "part": 2, "id": "send-2.2", "name": null, "dest": "239.69.20.3", "port": 5004 },
        { "part": 3, "id": "send-2.3", "name": null, "dest": "239.69.20.4", "port": 5004 }
      ]
    }
  ],
  "retired_streams": [
    { "id": "send-1.1", "dest": "239.69.20.5", "port": 5004, "retired_unix_ms": 1765500000000 }
  ],
  "sources": [
    {
      "key": "ea-9b0e4d2c1a7f3e65-send-1", "kind": "etheraudio",
      "name": "Band", "label": null, "host": "stage-mac",
      "node_id": "9b0e4d2c1a7f3e65", "send_id": "send-1",
      "origin_ip": "192.168.1.31", "session": null,
      "channels": 16, "labels": ["Kick", "Snare"], "channel_labels": { "16": "Click" },
      "unused": [], "manual": false, "last_seen_unix_ms": 1765500000000,
      "streams": [
        { "part": 1, "sdp": "v=0\r\n..." },
        { "part": 2, "sdp": "v=0\r\n..." }
      ]
    }
  ],
  "host_labels": { "ip-192.168.1.40": "Yamaha CL5 (FOH)" },
  "routes": [
    { "input": 1, "source": "ea-9b0e4d2c1a7f3e65-send-1", "channel": 1 },
    { "input": 2, "source": "ea-9b0e4d2c1a7f3e65-send-1", "channel": 2 }
  ],
  "presets": [
    { "name": "Sunday", "saved_unix_ms": 1765500000000,
      "routes": [ { "input": 1, "source": "ea-9b0e4d2c1a7f3e65-send-1", "channel": 1 } ] }
  ]
}
```

Fields (missing fields take defaults; unknown fields are rejected by `PUT /api/v1/config` with 400 and ignored with a warning when loading a file):

| Field | Type | Default | Rules |
| --- | --- | --- | --- |
| `version` | int | 2 | 2. A file or PUT body with `version` 1 (or no `version` and a `tx_streams`/`rx_streams` key) is migrated (7.2) |
| `node_id` | string | random | 16 lowercase hex digits from the OS RNG, generated when missing or invalid at load and then saved. Changes only through `POST /api/v1/node-id/regenerate` (7.8); `PUT /api/v1/config` may not change it (400) |
| `device_name` | string | short hostname | "Name of this Mac on the network": 1..64 characters, one line, trimmed. Announced in `x-etheraudio-node` (5.1), shown as this Mac's device label on other Macs, used as the default name of the first send. The Core Audio device name stays `EtherAudio`. Default: the short hostname (`gethostname` up to the first `.`, cleaned), else `EtherAudio` |
| `channels.outputs`, `channels.inputs` | int | 64, 64 | 1..256 each |
| `interface` | string | `""` | as 0.0.1 |
| `rx_latency_ms` | number | 5.0 | 0.25..100; `rec_latency_frames = max(12, round(ms × 48))`. Values below 3 are accepted with a warning (3.4) |
| `playout_latency_ms` | number | 5.0 | 0..100; `play_latency_frames = round(ms × 48)` (3.4) |
| `ptp`, `api` | object | | as 0.0.1, plus `ptp.unicast_replies` (*new*, bool, default false, applied live): also bind the PTP ports on the interface address to get unicast replies whatever the bind order; it then takes all unicast PTP sent to this Mac, so leave it off while Dante Virtual Soundcard runs (6). *New in 0.0.2-alpha.6* (6, applied live, missing in older files: defaults, file not rewritten): `ptp.log_announce_interval` (0..4, default 0; AES67 default 1), `ptp.log_min_delay_req_interval` (−3..2, default −3; AES67 default 0), `ptp.announce_receipt_timeout` (2..10, default 3); out of range is invalid. `ptp.fallback_clock_identity` (string, default empty): written by the engine when the Mac has no usable MAC address, a locally administered identity like `02-1D-C1-FF-FE-12-34-56`; anything else is invalid |
| `network` | object | | *new in 0.0.2-alpha.5*, all applied live without a restart (7.9): `qos` string `aes67` (default), `dante` or `dante_cs7`, the priority markings; `igmp_querier` string `auto` (default), `off` or `on`, the backup IGMP querier; `igmp_refresh` bool (default true), the membership refresh. A bad value is a 400 ("network.qos must be aes67, dante or dante_cs7 (got ...)"). A file without `network`, or with only some keys, loads with the defaults and is not rewritten |
| `routing_locked` | bool | false | 7.8 lock |
| `allow_local_listeners` | bool | false | Turn on multicast loopback for every send, so other audio apps on this Mac (another engine, a DAW, an AES67 app) can receive EtherAudio's streams. macOS delivers multicast to other local processes only through loopback. Off by default to save the per-packet local copy; streams this engine receives itself get loopback either way. Shown in status and settings. |
| `next_send_seq` | int | 1 | ≥ 1. Source of new send ids (7.3); only ever increases |
| `channel_names.outputs`, `channel_names.inputs` | object | `{}` | keys decimal channel numbers `"1"`.. up to the count, no leading zeros; values 1..32 characters, one line, no control characters, trimmed. Empty strings are removed on save |
| `sends` | array | see initial | ≤ 64 sends, ≤ 256 streams in total across all sends; 7.3 |
| `retired_streams` | array | `[]` | ≤ 64 entries `{ id, dest, port, retired_unix_ms }`, oldest first; 7.3 |
| `sources` | array | `[]` | remembered sources, ≤ 512; 7.4 |
| `host_labels` | object | `{}` | ≤ 512 entries, key = `host_key` (7.4), value 1..64 characters, one line |
| `routes` | array | `[]` | ≤ `channels.inputs` entries; 7.5 |
| `presets` | array | `[]` | ≤ 32 presets `{ name, saved_unix_ms, routes }`; name 1..64 characters, one line, unique case-insensitively; `routes` as `routes` (input bounds checked when applied, not when stored); 7.5 |

Send object:

| Field | Type | Rules |
| --- | --- | --- |
| `id` | string | 1..64 of `A-Z a-z 0-9 - _ .`, unique among sends (send ids and stream ids are separate namespaces: a migrated send `tx-1` keeps a stream `tx-1`). New sends get `send-{next_send_seq}` (7.3); an id is never reused |
| `name` | string | 1..100 characters, one line, not blank, unique among this Mac's sends (case-insensitive, after trimming), so no two parts ever announce the same `s=` |
| `enabled` | bool | default true |
| `channels_per_stream` | int | 1..8, default 8 |
| `port` | int | default port for streams created later, 1..65535, not 319/320/9875, default 5004 |
| `slots` | array of int or null | the send's places: length 1..256; ints are device outputs 1..`channels.outputs`, no duplicates within the send; the last entry is not null; at least one int |
| `streams` | array | exactly ceil(len(slots) / channels_per_stream) entries, `part` = 1, 2, … in order |
| `streams[].id` | string | stream id, same charset, unique among the streams of all sends and the `retired_streams` ids; session id = `session_id_for(id)` |
| `streams[].name` | string or null | null = computed name (7.3); else 1..128 characters, one line |
| `streams[].dest` | string | IPv4; `""` only until the automatic address is assigned (SPEC 0.0.1 dest rule below) |
| `streams[].port` | int | 1..65535, not 319/320/9875 |

No two streams (of any sends) may use the same (dest, port). Stream addresses follow the 0.0.1 rules for unicast/multicast and reserved groups.

`dest` empty at creation = auto `239.69.{ip_octet4}.{n}`, where n is the lowest value 1..254 not used by another send stream's resolved destination, not the `dest` of a `retired_streams` entry (a stream re-created with the id of a retired entry takes that entry's dest and port back instead, if no other stream uses them, and the entry is removed), and, when the address is saved, not announced (SAP, any port) as the destination of a discovered stream of another sender (if only such groups are left, the lowest of them is used). The engine resolves it once, when the stream is created (or when the config is first loaded), and saves the concrete address in the config, so deleting other streams never moves a stream's address. Dante receivers subscribe by address, so it must stay stable. Exception: while the engine runs on an automatically chosen interface that is only a fallback (loopback, or any interface used because the configured one was not usable), empty destinations are resolved in memory and not saved. Whether that is the case is decided on every config change from the configured name in effect for the new config, so pinning the interface in use or clearing the setting while running on a non-loopback interface ends the exception, and that same change saves the destinations: the addresses the streams use at that moment, not re-resolved (a stream that already sits on an announced group keeps its address and the status warns about it); only streams added in the same change skip announced groups. Hosts whose addresses share the last octet (common on link-local 169.254/16 networks) can still end up on one group (the SAP table is empty right after start, and announcements arrive every 30 s): the status reports `warning` on an enabled send stream while a discovered stream of another sender announces the same dest and port. The engine never moves a saved address by itself (receivers are subscribed to it); the user sets another `dest`. More than 254 automatic streams on one host is a 400 ("no free automatic multicast address; set an address").

Initial config (no file): defaults, a fresh `node_id`, `next_send_seq` 2, and one send `{ "id": "send-1", "name": "{device_name}", "slots": [1..8], "streams": [{ "part": 1, "id": "send-1.1", "name": null, "dest": "", "port": 5004 }] }`, announced as `{device_name} 1-8` like 0.0.1.

`interface` empty = first non-loopback, up, IPv4 interface, ranked: wired-style names (en*/eth*/enp*) with multicast that are not wireless, then wireless ones with such names, then any with multicast, then any. Wireless is taken from the OS interface type, not the name, because on macOS Wi-Fi is `en0` like Ethernet: macOS SystemConfiguration (`SCNetworkInterfaceCopyAll`, type `kSCNetworkInterfaceTypeIEEE80211`), Linux `/sys/class/net/<name>/wireless` or `phy80211`. At start the engine waits up to 30 s for such an interface (launchd starts it before DHCP is done) and only then falls back to loopback, with a warning in the status (`interface_error`). A configured interface (config or `--interface`) is waited for the same way: up to 30 s for it to exist with IPv4 (a link-local-only Dante NIC self-assigns 169.254.x only after the DHCP timeout, often after Wi-Fi has an address), and only then the engine falls back to automatic selection (and, if nothing else is usable either, to loopback), with a warning in the status. While running, the engine checks the interface every 3 s and exits with status 1 (launchd restarts it) when the selected interface vanished or its IPv4 address changed, or, unless the configured name names the selected interface, when a better interface appeared (a real one while on loopback, a wired non-wireless one while on a wireless or non-wired one, or the configured one). The configured interface is read from the current config on every check (unless `--interface` overrides it), so changing `interface` through the API or `etheraudio interface set|auto` restarts the engine when the new setting names another available interface or, when it is cleared to automatic, automatic selection would now pick another interface than the one in use (the "better only" rule above applies only to changes of the network, not of the setting), and setting it to the interface in use pins that interface, however it was chosen at start. `interface_error` is computed on each status request from the configured name in effect now, so clearing or correcting the setting clears a stale warning without a restart.

An existing config file that cannot be parsed or validated (after migration) is renamed to `config.json.bad-<unix seconds>` and replaced by the initial config, so the API always comes up.

### 7.2 Migration from 0.0.1

`migrate::v1_to_v2(v1: &serde_json::Value, hostname: &str) -> Result<(Config, Vec<String> /* notes for the log */), ConfigError>`, used when loading a file and for `PUT /api/v1/config` bodies with version 1. `hostname` is the short hostname. Rules:

1. Copy `interface`, `rx_latency_ms`, `ptp`, `api`. `device_name` = the v1 value unless it is blank or `EtherAudio` (the 0.0.1 default), else `hostname`. `channels` = 64 x 64. `playout_latency_ms` = 5. Generate `node_id`.
2. Each `tx_streams[i]` T becomes a send with `id` = T.id, `enabled` = T.enabled, `channels_per_stream` = 8, `port` = T.port, `slots` = [T.first_channel ..= T.first_channel + T.channels − 1], and one stream `{ part: 1, id: T.id, name: N, dest: T.dest, port: T.port }`, where N = T.name if not blank, else `{hostname} {first}-{last}` (the name 0.0.1 announced). Keeping the stream id keeps the SDP session id; keeping the explicit name N keeps the announced `s=`; keeping dest and port keeps the address. Dante subscriptions to 0.0.1 streams therefore survive the upgrade (the SDP gains the 5.1 lines and a new session_version).
   The send `name` is N with one trailing ` {a}-{b}` (space, number, hyphen, number) removed, then trimmed and cut to 100 characters; if that leaves nothing, `hostname`. If the name is already used by an earlier migrated send, ` 2`, ` 3`, … is appended (send names are unique). So the default 0.0.1 stream "foh-mac 1-8" becomes send "foh-mac" whose part 1 keeps the explicit name "foh-mac 1-8", and adding outputs 9-16 later creates part 2 named "foh-mac 9-16".
3. `next_send_seq` = 1 + the largest n of any migrated send id of the form `send-{n}`, at least 1.
4. Each `rx_streams[i]` S (enabled or not) whose SDP passes `parse_rx_sdp` becomes a route source:
   a. *This Mac's own loop:* if the SDP's `o=` session id equals `session_id_for(T.id)` of a migrated tx stream T, and the SDP's destination address and port equal T.dest and T.port, the source is the local send: key `ea-{node_id}-{T.id}`, stream channel c = send position c. No remembered source is created (local sends need none, 7.5). This is the owner's verified 0.0.1 loop test (TX outputs 1-8 to RX inputs 9-16): after migration it is a route from "This Mac / foh-mac" and it follows later edits of that send.
   b. otherwise a remembered source (7.4) with `manual: true`, `label` = S.name if it differs from the cleaned SDP name else null, `streams: [{ part: 1, sdp: S.sdp }]`, key per 7.4 (an EtherAudio SDP gets its `ea-` key; 0.0.1 SDPs have no metadata and get an `aes67-` key). Two rx streams with the same key merge into one source. When the sending Mac upgrades too, the re-key rule of 7.4 turns such an `aes67-` source into the sender's `ea-` source and keeps the routes.
5. For each enabled S, in list order, routes `{ input: S.first_channel + i, source: key, channel: i + 1 }` for i in 0..channels. A later stream that covers an input already routed replaces that route and adds a note ("input 12 was used by two receive streams; the later one wins").
6. Unparsable rx SDPs are dropped with a note. The result is validated; on failure the whole file goes the `.bad-` way.
7. Before writing the migrated file, the original is copied to `config.json.v1-backup` (or `config.json.v1-backup-<unix seconds>` if that exists). The notes are logged at info level.

### 7.3 Sends: places, streams and packing (`sends.rs`, pure)

A send S has `slots[0..n)`, its *places* (each a device output or empty), and `cps = channels_per_stream`. It is announced as `parts = ceil(n / cps)` streams. Stream (part) k, 1-based, carries places `[(k−1)·cps, min(k·cps, n))`; its channel count is that length (every part but the last has exactly cps channels); stream channel i (1-based) is place (k−1)·cps + i; an empty place is sent as silence. The *send position* of a place is its 1-based index; receivers address send channels by position.

Part name: `streams[k].name` if set, else `"{send name} {a}-{b}"` with a = (k−1)·cps + 1 and b = k·cps (the full capacity, so the last part keeps its name while it fills up: "Stage Mix 17-24" even when it carries 4 channels). The numbers count places in the send, not output numbers; for a send created from outputs 1-32 they are the same, and the Send tab shows the outputs each part carries next to its name (12.3, docs/ROUTING.md). Names are cut to 128 characters.

Send ids: `create` takes no id. The new send gets `send-{next_send_seq}`; if that id is taken (migrated ids), the counter is increased until it is free; then `next_send_seq` = n + 1 and is saved with the send. Ids are never reused, so part ids `{send id}.{k}`, session ids and SAP identities of a deleted send never come back for another send.

Operations (each followed by *reconcile*):

- `create(name, outputs)`: outputs deduplicated keeping the first occurrence, in the given order; slots = outputs. `name` must be unique among this Mac's sends (400 "There is already a send called Stage Mix.").
- `add(outputs)`: every output not already in the send is appended, in the given order. Empty places stay empty. (The first 0.0.2 draft filled the lowest empty place first; that silently put a new signal on a far-end channel that was deliberately left silent, so it is not done.)
- `place(position, output)`: puts `output` into the empty place `position` (1-based). Fails with 400 if the place is not empty ("Place 5 of Stage Mix already carries output 12."), does not exist, or the output is already in the send. This is the only way an empty place gets content; the UI asks first ("Put Output 40 in empty place 5? Devices receiving Stage Mix 1-8 channel 5 will hear it.").
- `remove(outputs)`: every place holding one of them becomes empty; then trailing empty places are removed. If no output is left the operation fails (400, "A send needs at least one channel. Delete the send instead.").
- `set_slots(slots)`: replaces the list (validated as 7.1); used by the API for exact layouts and reordering.
- `set_channels_per_stream(cps)`: places unchanged; part boundaries move (receivers of parts after the first may need re-routing; the UI warns).
- `compact()`: places = the non-empty places in order (the UI calls this "Tidy up" and warns that receivers may need re-routing).
- `rename(name)`: unique as in `create`. Re-announces every part (5.1).

Reconcile: needed = ceil(n / cps). Parts 1..min(old, needed) keep their id, name, dest and port. Missing parts are created with id `"{send id}.{k}"` (if another stream or a retired entry other than its own has it, `"{send id}.{k}-{m}"` with the smallest free m ≥ 2), name null, dest `""` (resolved by the dest rule on apply, which gives a re-created part its retired address back), port = the send's `port`. Parts above `needed` are removed: their SAP deletion is sent and `{ id, dest, port, retired_unix_ms }` is appended to `retired_streams` (the oldest entries beyond 64 are dropped). Deleting a send retires all its parts the same way, and removes the routes of this Mac that use the send as a local source (the delete response and the UI confirmation give their number).

Stability guarantees (tested, 13.3): an `add` never changes the content (output or empty) of any existing place, never changes the id, dest, port or name of an existing part, never changes the SDP text of a part other than the last existing one (and only when it grows), and only adds parts. A `remove` never changes the output carried by any remaining place; it only changes the parts that held the removed outputs and shrinks or removes trailing parts. A `place` changes exactly one part.

Channel list text (API, CLI, UI): items separated by commas, each `N` or `A-B` (A ≤ B), spaces ignored, 1-based, at most 256 resulting channels, each within 1..count; duplicates keep the first occurrence. Errors: "'{item}' is not a channel number or range", "channel {n} is outside 1..{count}". `format_channel_list(slots)` prints the non-empty places' outputs in place order with ascending runs merged ("1-8, 10, 12-16").

Bandwidth: per stream (54 + 144 × channels) bytes × 1000 packets/s × 8 bit (Ethernet + IP + UDP + RTP headers plus 48 frames × 3 bytes per channel); 8 channels ≈ 9.6 Mbit/s, so 256 channels ≈ 310 Mbit/s. `bandwidth_mbps` is reported per stream, per send and in total (enabled sends only), rounded to 0.1.

Guard rails (API 7.8, UI 12.3, CLI 8): a `POST /api/v1/sends` or `PATCH /api/v1/sends/{id}` that increases the total transmit bandwidth is answered with 409 and `"confirm": "bandwidth"` when the new total exceeds 100 Mbit/s, or with `"confirm": "wireless"` when the selected interface is wireless (7.1 detection) and the changed send would carry more than 16 channels, unless the request carries `"confirm": true`. The message explains the risk in plain words ("This sends about 155 Mbit/s of audio. Without IGMP snooping on the network switches, this reaches every device on the network. Continue?" / "This Mac is on Wi-Fi. Sending more than 16 channels over Wi-Fi will drop out and can disturb the whole wireless network."). Loopback is not gated (nothing leaves the Mac). `PUT /api/v1/config` (expert restore path) is not gated.

Real-time table entry:

```rust
pub struct TxEntry {
    pub rt: Arc<TxRuntime>,   // reused by stream id: SSRC and sequence continue across edits
    pub dest: SockAddr,
    pub channels: usize,      // 1..=8
    pub slots: [i16; 8],      // play ring channel (0-based) per stream channel; −1 = silent
}
```

`ea_core::l24::encode_l24_from_ring_slots(ring, start, frames, slots: &[i16], out)` encodes frame by frame, writing zero for −1 (RT-safe, no allocation).

### 7.4 Sources and identity (`sources.rs`, pure)

A *source* is something the matrix shows as one block of channels: an EtherAudio send (any number of channels, spread over its parts) or one plain AES67 stream (Dante flow, other gear; 1..64 channels). Source channel c is the send position c (EtherAudio) or stream channel c (AES67).

Keys (strings, URL-safe, stable once assigned):
- EtherAudio: `ea-{node_id}-{send_id}`, from the SDP metadata (5.1), or from our own config for local sends. The IP address is not part of it.
- AES67: `aes67-{h}` where h = 16 lowercase hex digits of FNV-1a 64 over `username \0 session \0 origin_ip` of the SDP `o=` line. The same stream always gives the same key, remembered or not. Once remembered, the key is kept even if the origin changes (see matching). If a different remembered source already has the computed key, `-2`, `-3`, … is appended.

Remembered source (config `sources[]`):

| Field | Meaning |
| --- | --- |
| `key`, `kind` | `etheraudio` or `aes67` |
| `name` | last seen display name: EtherAudio send name, or the cleaned AES67 `s=` |
| `label` | user-given name or null; shown instead of `name` when set |
| `host` | EtherAudio: sender's network name. AES67: automatic host label (below) |
| `node_id`, `send_id` | EtherAudio only, else null |
| `origin_ip` | last seen `o=` address |
| `session` | AES67 only: `"{username} {session id}"` of the `o=` line, else null |
| `channels` | last derived channel count (below) |
| `labels` | channel labels from the sender: EtherAudio per-position labels, AES67 labels parsed from a Dante-style `i=` (5); length ≤ channels, `""` for none |
| `channel_labels` | user labels `{ "3": "Snare" }` (keys 1..channels, values 1..32 characters). A user label wins over the sender's label |
| `unused` | EtherAudio: positions that are empty places at the sender; AES67: `[]` |
| `manual` | true for sources added by SDP (API `POST /api/v1/sources`) or migrated from 0.0.1: never pruned |
| `last_seen_unix_ms` | wall clock when a part of it was last present; written at most every 10 min while present (no disk churn), and when it goes absent |
| `streams` | last known SDP text per part: `[{ part, sdp }]`; AES67 has exactly part 1 |

Channel count of an EtherAudio source: the largest `first + channels − 1` over its present parts and (for a remembered source) its stored parts. A SAP deletion of a part removes that stored part unless a route uses one of its channels (then it is kept and those routes show "Waiting for source"). An AES67 source has the stream's channel count.

Live source list (`build_sources`), recomputed whenever discovery, config or subscription state changes (cheap; at most a few thousand channels). Steps in this order:

1. Local sends: every send of our own config becomes an EtherAudio source with key `ea-{our node_id}-{send id}`, `local: true`, present iff the send is enabled, streams from our own generated SDPs (`Engine::tx_sdp`). Local SAP entries (`local: true` in discovery) are ignored (same data). Local sources are never stored in `sources[]`.
2. Re-key upgraded senders: for every local part and every remote discovered stream with valid `ea` metadata, take its `o=` identity (`"{username} {session id}"`, origin address). If a remembered `aes67` source R has that `session` and `origin_ip`, R was this stream before its sender upgraded from 0.0.1 (stream ids, and therefore session ids, are kept by migration 7.2). R is re-keyed to the stream's `ea-` key K: every route and every preset route `(R, c)` becomes `(K, first + c − 1)` (`first` of that part); R's `label` and `channel_labels` (shifted the same way) move to K's remembered entry, which is created from the present data if K is remote and not yet remembered (`manual` = R.manual); for a local K they are dropped. R is removed, the config saved, and the engine logs "Source {name} on {ip} upgraded to EtherAudio; {n} routes kept". Tested with the 0.0.1 loop config as fixture (13.2, 13.4).
3. Each remote discovered stream with valid `ea` metadata contributes part `ea.part` to the source `ea-{node_id}-{send_id}`; labels and unused positions are assembled from all present parts (position `first + i − 1`). If two present streams claim the same (node id, send id, part) from different origin addresses (a cloned Mac, 5.2), the one whose origin equals the remembered `origin_ip` wins, else the numerically lowest address; the source and its host get `warning`: "Two Macs announce this source (192.168.1.31 and 192.168.1.32). One of them was probably copied from the other; run 'etheraudio node-id reset' on one of them."
4. Each remote discovered stream without metadata is an AES67 source, matched to a remembered source in this order:
   a. a remembered AES67 source with the same `session` and `origin_ip`;
   b. otherwise, if exactly one remembered AES67 source with the same cleaned name and the same channel count is not matched by any present stream under rule a: that source (the device got a new address after DHCP or a reboot); its `origin_ip`, `session` and SDP are updated in the config and the engine logs "source {name} moved to {ip}";
   c. otherwise an unremembered source with the computed key.
5. Remembered sources not matched by any present stream are listed with `present: false` (state "waiting for source"), using their stored data.

Host grouping (`host_key`, host label): local sources `local` / "This Mac ({device_name})"; EtherAudio sources `ea-{node_id}` / the sender's network name; AES67 sources `ip-{origin_ip}` / the longest common prefix of the names of all AES67 sources at that origin with trailing spaces, `:` and `-` removed, if it is at least 3 characters, else the origin IP. A `host_labels` entry for the host key replaces the automatic label (except for `local`, whose label always follows `device_name`). An AES67 host key follows the device's address; if a Dante device gets a new address, its user label has to be set again (docs/ROUTING.md says so; a stable Dante device identity needs Dante's own protocols, out of scope).

Clock comparison (per source, `clock`): our reference grandmaster is the followed grandmaster while PTP is following and locked, our own identity while leading, else none. `same` if the source's `ts_refclk_gm` (5) equals the reference and its `ts_refclk_domain` is absent or equals our domain; `different` if both are known and differ; `unknown` otherwise (no reference, no PTP refclk in the SDP, PTP disabled). Local sources are `same`. A host's `clock` is `different` if any present source of it is different, else `same` if any is same, else `unknown`.

Order (one function, used for `GET /api/v1/sources`, the matrix, the CLI and `map_host`; the UI never re-sorts): hosts: `local` first, then by host label with `natsort::cmp`, ties by host key; sources within a host: by display name (label, else name) with `natsort::cmp`, ties by key. Absent remembered sources sort by the same rule, so a source going absent or coming back never moves other columns. `natsort::cmp(a, b)`: split each string into maximal runs of ASCII digits and of other characters; compare run by run: two digit runs by numeric value (leading zeros ignored; then the shorter run first), two other runs by their Unicode lowercase form (Rust `str::to_lowercase`, compared as strings), a digit run before an other run; if all runs are equal, the shorter list first, then byte order of the original strings. So "CL5 : 2" < "CL5 : 10" and "Band" < "band 2".

Updating remembered data: when a present stream matched to a remembered source carries a different SDP for the fields that matter for receiving (address, port, channel count, encoding, payload type, packet time, source filter, timestamp offset) or a different name, labels, unused list or channel count, the stored copy is updated and the config saved (at most once per 10 s per source; a pending update is saved by the next change or the next 10 s tick). Plain session-version changes do not cause a save.

Remembering and forgetting:
- Routing a channel of an unremembered present source (set, map, map_host, PUT routes, preset apply), or giving it a label or channel label, remembers it (copying its present parts' SDPs).
- Pruning (on every config apply and on an hourly tick): a remembered source is removed only if `manual` is false, no route and no preset refers to it, it has no `label` and no `channel_labels`, it is not present, and `last_seen_unix_ms` is more than 24 h ago. So clearing the last route of a waiting source keeps its column (and Undo works).
- `DELETE /api/v1/sources/{key}` ("Forget") removes it at once with its routes; presets keep their routes to it (shown as missing when applied).
- Tombstones: the engine keeps the last 32 removed remembered sources (pruned or forgotten) in memory for 10 min. A route operation or preset apply that names a tombstoned key restores the source first.

### 7.5 Routes, presets and the lock

`routes[]`: `{ "input": i, "source": key, "channel": c }`, at most one per input (fan-out = several inputs naming the same source channel). Validation: 1 ≤ i ≤ `channels.inputs`; `source` is the key of a remembered source or of a local send (`ea-{our node_id}-{send id}` of an existing send); 1 ≤ c ≤ that source's channel count. Routes are kept when their source is absent or shrank (they show "waiting for source"). When `node_id` is regenerated, routes and presets naming local keys are rewritten to the new node id.

Route operations (`routing.rs`), applied in order on a copy, all or nothing (`POST /api/v1/routes/batch`):

| Op | JSON | Effect |
| --- | --- | --- |
| set | `{ "op": "set", "input": i, "source": k, "channel": c }` | input i takes source k channel c (replaces what it had) |
| clear | `{ "op": "clear", "input": i, "count": n }` | inputs i..i+n−1 lose their routes (`count` default 1; unrouted inputs are fine) |
| map | `{ "op": "map", "source": k, "first_channel": c, "first_input": i, "count": n }` | 1:1: channel c+j → input i+j for j in 0..m, m = min(n, channels − c + 1, inputs − i + 1); `first_channel` default 1, `count` default "as many as fit". Empty places (unused positions) are routed too (silent), so positions line up |
| map_host | `{ "op": "map_host", "host": h, "first_input": i, "sources"?: [k, …] }` | the host's sources (present and remembered, in the 7.4 order; or only those listed in `sources`, in the given order) one after the other: each source's channels 1..channels → the next inputs, starting at i, until the inputs run out. Local host: only its enabled (present) sends |
| clear_source | `{ "op": "clear_source", "source": k }` | removes every route from k |
| clear_all | `{ "op": "clear_all" }` | removes every route |

`set`, `map` and `map_host` accept keys of present unremembered sources (they become remembered) and tombstoned keys (restored); anything else is 400 (`ops[2]: no source "x"`). Channel and input bounds use the source's current channel count and the configured input count.

Truncation is reported, never silent: the batch result has `notes`, one per `map`/`map_host` op that did not route everything it was asked for, for example "Routed 32 of 64 channels: this Mac has only 64 inputs." and `"mapped": [ { "source", "first_channel", "first_input", "count" } ]` per op (in op order, one entry per source for `map_host`), so the UI can announce exactly what happened.

Every route mutation (`PUT /api/v1/routes`, batch, preset apply, send delete with local routes, source forget, channel-count prune) returns `before`: for every input whose route changed, `{ "input", "source": key or null, "channel": c or null }` as it was before. The UI undoes by sending the inverse ops (`set` for a non-null entry, `clear` for a null one) built from `before`, never a full snapshot.

Concurrency: the engine keeps `config_revision` = `"{engine_instance as 16 hex}-{n}"`, where n starts at 0 and increments on every applied change that a user could have made or that changes what a route means: routes, sends, channel names, labels, host labels, presets, the lock, device settings, remembering, forgetting, pruning or re-keying a source (from any client or from the engine itself). Background refreshes of stored SDP text, names or `last_seen_unix_ms` of remembered sources do not increment it, so they never cause a 409. Every mutating endpoint accepts an optional `"if_revision"`; when given and not equal to the current value the request is refused with 409 `{ "error": "Routing was changed somewhere else (another window, the menu bar or the command line). The screen has been refreshed; please check and try again.", "config_revision": "…" }` and nothing is applied. The UI sends `if_revision` on every matrix, preset and undo action; the CLI does not.

Presets (`routing.rs`, pure): a preset is a named copy of `routes`. Save: `routes` copied as they are now (sources referenced by a preset are never pruned). Apply: a preview (dry run) and an apply that replace all routes with the preset's, skipping routes whose input is above the current input count or whose source is neither remembered, local nor tombstoned (`missing` in the result). Result: `{ "added", "removed", "replaced", "unchanged", "missing": [ { "input", "source", "channel" } ] }` counts plus `before` (apply only).

Lock: while `routing_locked` is true the engine refuses with 423 `{ "error": "Routing is locked. Unlock it in Settings or from the EtherAudio menu." }` every request that changes audio: `PUT /api/v1/config`, `PUT /api/v1/device/channels`, `PUT /api/v1/device/latency`, every `POST`/`PATCH`/`DELETE` under `/api/v1/sends`, `POST /api/v1/sources`, `DELETE /api/v1/sources/{key}`, `PUT /api/v1/routes`, `POST /api/v1/routes/batch`, `POST /api/v1/presets/{name}/apply`, `POST /api/v1/node-id/regenerate`. Still allowed: every GET, `PUT /api/v1/lock`, channel names, host labels, `PATCH /api/v1/sources/{key}` (labels), saving and deleting presets. The lock prevents accidental clicks during a service; it is not security (anyone at the Mac can unlock it, as in Dante Controller without a device lock PIN).

### 7.6 Receive plan and real-time receive path

`routing::plan(config, sources, discovery) -> Plan` (pure):

1. For each route (input i, key K, channel c): find the source. Find the part carrying c: AES67 part 1, stream channel c; EtherAudio: the part k whose [first, first + channels − 1] (from the present SDP if present, else the stored SDP) contains c, stream channel c − first + 1; if no SDP of the source covers c, the route is *unplaced* (state waiting).
2. Group placed routes by (K, k) into subscriptions with id `"{K}#{k}"`, SDP = the present SDP if the part is present, else the stored one (a *stale* subscription). Each subscription has a channel map: for each stream channel j, the inputs it feeds.
3. A stale subscription is not created when a present discovered stream from another origin address announces the same destination address and port (another device took over the address, for example a re-created Dante flow). Its routes stay `waiting` with the warning "Another device now uses this source's network address. Waiting for {source} to come back." A stale subscription gets the sender address filter of 5 (`origin_filter` = the SDP's source-filter address, else its `o=` address).
4. At most 256 subscriptions (`MAX_RX_STREAMS`). If more are needed, subscriptions beyond 256 in key order are not created and their routes get state `error` "too many network streams (256)".
5. An SDP that fails `parse_rx_sdp` (unsupported format) makes the routes of that subscription `error` with the parse message.

Applying a plan (`Engine::refresh_routing`, on the api thread; called after every config change, and every 500 ms from the api loop when `routing_dirty` is set; route states are computed on request and need no re-plan):
- A subscription whose `RxParams` equal those of the existing runtime with the same id reuses that runtime (no new socket, counters keep counting, no glitch for the other channels of that stream); its `origin_filter` atomic is updated (release) to the new plan's value. Otherwise a new runtime is created (socket, join), its backlog discarded as in 0.0.1. Runtimes no longer planned are dropped after the table that used them is retired (leaving the group).
- Socket failures are recorded per subscription and retried every 5 s, as 0.0.1 streams.
- The new `StreamTable` is published with `generation` = previous + 1.

Real-time structures:

```rust
pub struct ChannelMap {
    /// Stream channel j (0-based) feeds rec channels dsts[starts[j]..starts[j+1]].
    pub starts: Box<[u16]>,   // len = stream channels + 1
    pub dsts: Box<[u16]>,     // 0-based rec ring channels, each < channels_rec
}
pub struct RxEntry { pub rt: Arc<RxRuntime>, pub map: ChannelMap }
pub struct StreamTable {
    pub generation: u64,
    pub tx: Vec<TxEntry>,
    pub rx: Vec<RxEntry>,            // ≤ 256, in pollfd order
    pub rx_latency_samples: u64,
    pub channels_play: usize,        // P (ring stride)
    pub channels_rec: usize,         // R (ring stride)
    pub released_inputs: Box<[u16]>, // 0-based rec channels whose route was removed or changed by this table
}
```

`RxRuntime` gains `origin_filter: AtomicU32` (IPv4 in host order, 0 = none), `frames_per_packet: u32` (from the SDP, immutable), the SSRC lock state (owned by the rx thread like the sequence tracker) and the counters of 5.

`ea_core::l24::decode_to_ring_mapped(payload, encoding, channels, ring, at, starts, dsts)` decodes each sample once and stores it into every destination of its channel; channels with no destination are skipped (RT-safe). Inputs that no stream writes stay zero through the rec ring maintenance.

Released inputs: when the rx thread first reads a table whose `generation` differs from the last it saw, it zeroes the channels in `released_inputs` over `[M_now, min(rec_written_until, M_now + rec_latency_frames + RX_EARLY_SLACK_FRAMES + 48))` before processing packets, so an input whose source changed or was removed does not play up to one receive buffer of the old source. Because early packets are rejected beyond that bound (3.1), no released input holds audio further ahead. Cost: at most channels × (rec_latency_frames + 528) stores once per routing change; at the default 5 ms that is under 200,000 stores for 256 inputs (well under 1 ms), and at the 100 ms maximum it can take about one wake, which the 100 ms buffer absorbs.

Poll array: fixed `[pollfd; 256]`. After `poll` the rx thread re-reads the table; if its `generation` equals the one the pollfds were built from, entry i belongs to pollfd i; otherwise it matches by fd (as 0.0.1). (macOS has no `recvmmsg`; with many subscriptions this is one `recv` per packet. The load test of 13.5 measures the cost; kqueue and batching are later work.)

Route state (per route, computed on request from the plan and the runtime counters; `now` = host ns). The api thread samples every subscription's counters (packets, late, early, written) every 500 ms into a ring of the last 5 samples (non-RT), so ratios cover the last 2 s. Evaluated in this order, the first match wins:

| State | Condition | Message (`error` field, else null) |
| --- | --- | --- |
| `error` | the subscription has a socket error, an unsupported SDP, or the 256-stream limit | the error |
| `receiving` | a packet was written into the rec ring within the last 1 s (`last_written_host_ns`), and over the last 2 s at most half the packets were late or early (or fewer than 20 packets arrived) | null |
| `out_of_time` | a packet was accepted within the last 1 s, but none was written within 1 s, or more than half of at least 20 packets in the last 2 s were late or early | if `rx_latency_ms` < the source's packet time + 2 ms: "Receive buffer too small for this source (needs at least {p + 2} ms)."; else if the source's `clock` is `different`: "This source follows a different clock leader. Put both devices on the same PTP clock (for Dante: AES67 mode on, same clock)."; else "Audio arrives, but too late or too early to play. Check the network clock." |
| `waiting` | the source or the part carrying the channel is not present, or the route is unplaced, or its stale subscription was not created (step 3) | null (`warning` may be set) |
| `connecting` | subscribed less than 3 s ago | null |
| `no_audio` | the stream is announced (present), subscribed for at least 3 s, no packet accepted within the last 1 s | null |

Each route also has `warning` (string or null): step 3's message, the node-id conflict message of 7.4, "Packets from another sender are being ignored." when `foreign` grew in the last 2 s, or (*new*, "partly late") for a `receiving` route when more than 2 % of at least 50 packets in the last 2 s were late or early: "Some audio from this source arrives too late or too early to play ({n}% of packets). Raise the receive buffer, or check the network clock and the switch." (`out_of_time` still needs more than half.) Otherwise, for a `receiving` route whose source's SDP `ts-refclk` names another grandmaster or domain than ours (`clock` "different", 7.4) (*new*): "This source follows a different clock leader than this Mac. It plays for now, but may crackle or drop out. Put both devices on the same PTP clock (for Dante: AES67 mode on, same clock)." The status `rx` entry of a subscription carries the source's warning, else its routes' warning.

### 7.7 Transmit counters

Per send stream: `packets`, `bytes`, `underruns`, `start_silence`, `skipped`, `send_errors`, `late_sends`. `late_sends` (*new*) counts packets sent one TX wake (1 ms) or more after their send instant (3.1): the TX thread was held up, or the driver had written only part of the packet at its send instant. Each such packet reached the receiver about 1 ms later than usual, which a Dante device at 1 ms latency plays as a dropout. For a packet [s, s+48) built while `driver_state == 1` (packets while the driver is idle count in neither):

- window empty (closed marker, epoch mismatch): `start_silence` (a play timeline is about to begin);
- otherwise let the missing frames be those of [s, s+48) outside the copied range; if any missing frame is ≥ the window's `valid_from`: `underruns` (a real gap while playing); else if any frame is missing: `start_silence` (only frames before the timeline started are silent);
- the re-check after copying fails: if `play_valid_from` or `play_epoch` changed (a new timeline began): `start_silence`; if the copy was lapped: `underruns`.

So underruns mean real gaps during steady playback; starting and restarting playback only moves `start_silence`. `build_tx_packet` returns `(len, PacketFill)` with `enum PacketFill { Full, StartSilence, Underrun }`.

### 7.8 HTTP API

JSON, UTF-8. Errors `{ "error": "message" }` (plus the extra fields named below) with 4xx/5xx; messages are plain sentences a volunteer can read, without em dashes. Requests other than GET/HEAD are rejected with 403 if they carry an `Origin` that is not `http://` plus an allowed Host, and with 415 if they have a body without `Content-Type: application/json`. Every request must carry `Host: 127.0.0.1:port` or `localhost:port` (403 otherwise). Body limit 1 MiB. Responses carry `Cache-Control: no-store`, `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`; UI responses also `Content-Security-Policy: default-src 'self'; img-src 'self' data:; style-src 'self'; script-src 'self'; connect-src 'self'; frame-ancestors 'none'` (the UI uses no inline scripts or `style=` attributes; JS sets styles through the CSSOM).

Common request fields: every mutating body may carry `"if_revision"` (7.5). Status codes used: 400 invalid, 404 unknown send/part/source/host/preset, 405 wrong method, 409 conflict (channel-count conflicts, `if_revision` mismatch, `confirm` needed, duplicate preset), 410 removed endpoint, 415 content type, 423 locked, 403 Host/Origin.

| Method | Path | Body → result |
| --- | --- | --- |
| GET | `/api/v1/status` | status (below) |
| GET | `/api/v1/config` | config v2 JSON |
| PUT | `/api/v1/config` | full config (v2, or v1 which is migrated) → validated, applied, saved; returns config. A change of `channels` schedules the restart (3.3). 423 while locked |
| GET | `/api/v1/interfaces` | as 0.0.1 |
| GET | `/api/v1/network` | the network settings, markings, IGMP state and network check (7.9) |
| PUT | `/api/v1/network` | `{ "qos"?, "igmp_querier"?, "igmp_refresh"? }` (at least one; 400 "Give qos, igmp_querier or igmp_refresh." otherwise) → saved, applied at once, returns the GET body. Not a routing change: allowed while routing is locked (7.9) |
| GET | `/api/v1/discovered` | as 0.0.1, each entry plus `ea` (EaMeta as JSON or null), `source_key`, `refclk_gm` (formatted string or null), `channel_labels` |
| GET | `/api/v1/device` | device (below) |
| PUT | `/api/v1/device/channels` | `{ "outputs": P, "inputs": R, "prune"?: false }` → 200 device, or 409 conflicts |
| PUT | `/api/v1/device/latency` | `{ "rx_latency_ms"?: x, "playout_latency_ms"?: y }` (at least one) → 200 device |
| GET | `/api/v1/channel-names` | `{ "outputs": {"1": "Kick"}, "inputs": {...} }` |
| PUT | `/api/v1/channel-names` | `{ "outputs"?: {...}, "inputs"?: {...} }` merged into the stored names (`""` deletes) → the full names |
| GET | `/api/v1/sends` | `{ "sends": [send], "total_bandwidth_mbps": x }` |
| POST | `/api/v1/sends` | `{ "name", "outputs": [1,2] or "1-32", "channels_per_stream"?: 8, "port"?: 5004, "enabled"?: true, "confirm"?: false }` → 201 send, or 409 with `"confirm": "bandwidth"` or `"wireless"` and `"bandwidth_mbps"` (7.3) |
| GET | `/api/v1/sends/{id}` | send |
| PATCH | `/api/v1/sends/{id}` | `{ "name"?, "enabled"?, "add_outputs"?, "remove_outputs"?, "place"?: [ { "position": 5, "output": 40 } ], "slots"?, "channels_per_stream"?, "port"?, "confirm"? }` → send. `slots` may not be combined with add/remove/place. Applied in the order name, enabled, port, remove, add, place, slots, channels_per_stream |
| POST | `/api/v1/sends/{id}/compact` | no body or `{}` → send |
| PATCH | `/api/v1/sends/{id}/streams/{part}` | `{ "name"?: string or null, "dest"?: "239.69.20.9", "port"?: 5006 }` → send |
| DELETE | `/api/v1/sends/{id}` | 200 `{ "removed_routes": n, "before": [...] }` |
| GET | `/api/v1/sources` | `[source]` (7.4 order) |
| POST | `/api/v1/sources` | `{ "sdp": "...", "label"?: "..." }` → 201 source (remembered, `manual: true`) |
| PATCH | `/api/v1/sources/{key}` | `{ "label"?: string or null, "manual"?: bool, "channel_labels"?: { "3": "Snare", "4": "" } }` (merged; `""` deletes) → source. Works on present unremembered sources too (remembers them) |
| DELETE | `/api/v1/sources/{key}` | 200 `{ "before": [...] }`; forgets the source and removes its routes (tombstoned, 7.4) |
| PATCH | `/api/v1/hosts/{host_key}` | `{ "label": string or null }` → host object (as in the matrix). `local` → 400 ("Change this Mac's name in Settings.") |
| GET | `/api/v1/routes` | `{ "inputs": R, "config_revision", "routes": [ { "input", "source", "channel", "state", "error", "warning" } ] }` sorted by input |
| PUT | `/api/v1/routes` | `{ "routes": [ { "input", "source", "channel" } ] }` → replaces all; result as GET plus `before` |
| POST | `/api/v1/routes/batch` | `{ "ops": [ ... ] }` (7.5) → result as GET plus `"changed": n` (routes added, replaced or removed), `before`, `mapped`, `notes` |
| GET | `/api/v1/presets` | `{ "presets": [ { "name", "saved_unix_ms", "routes": n } ] }` (by name, natsort) |
| POST | `/api/v1/presets` | `{ "name", "replace"?: false }` → 201 preset summary; 409 if the name exists and `replace` is not true |
| POST | `/api/v1/presets/{name}/apply` | `{ "dry_run"?: false }` → the 7.5 result (`dry_run` true changes nothing) |
| DELETE | `/api/v1/presets/{name}` | 204 |
| GET | `/api/v1/lock` | `{ "locked": bool }` |
| PUT | `/api/v1/lock` | `{ "locked": bool }` → `{ "locked": bool }` |
| POST | `/api/v1/node-id/regenerate` | `{ "confirm": true }` → `{ "node_id": "…" }`; local route keys rewritten; all sends re-announced (other Macs see new sources; their routes to this Mac must be redone, the UI says so) |
| GET | `/api/v1/matrix` | everything the matrix UI needs in one call (below) |
| GET | `/api/v1/meters` | `{ play: [dBFS × P], rec: [dBFS × R] }` peak over last 100 ms, floor −120 |
| any | `/api/v1/tx…`, `/api/v1/rx…` | 410 `{ "error": "This endpoint was removed in 0.0.2. Use /api/v1/sends and /api/v1/routes." }` |
| GET | `/`, `/index.html`, `/app.js`, `/matrix.js`, `/style.css`, `/brand/brand.css`, `/brand/wordmark.svg`, `/brand/symbol-32.png`, `/brand/symbol-64.png`, `/brand/symbol-128.png` | web UI (12); exactly these files, embedded from `crates/ea-engine/ui/` with these names; types `text/html`, `text/javascript`, `text/css`, `image/svg+xml`, `image/png` (all with `; charset=utf-8` except PNG) |

Unknown fields in request bodies are 400 (`deny_unknown_fields`). Ids, keys, host keys and preset names in paths are percent-decoded. A key or name that contains `/` cannot be addressed in a path; preset names may not contain `/`.

Status (`GET /api/v1/status`):

```json
{
  "version": "0.0.2-alpha.6", "hostname": "foh-mac", "device_name": "foh-mac", "node_id": "3f9c2a1b7d4e6f80",
  "node_id_conflict": null,
  "interface": "en0", "ip": "192.168.1.20", "interface_error": null, "interface_wireless": false,
  "engine_state": 2, "sample_rate": 48000,
  "channels_play": 64, "channels_rec": 64,
  "channels_configured": { "outputs": 64, "inputs": 64 },
  "restart_pending": false,
  "rx_latency_ms": 5.0, "playout_latency_ms": 5.0,
  "latency": { "input_frames": 240, "output_frames": 240, "safety_offset_frames": 48 },
  "routing_locked": false, "config_revision": "5c1e0a9f3b2d4e61-12",
  "uptime_s": 12, "discovered_dropped": 0,
  "clock": { "mode": "auto", "role": "follower", "locked": true, "lock_state": "locked", "ptp_enabled": true, "ptp_error": null,
             "identity": "...", "gm_identity": "...", "master_ip": "192.168.1.5",
             "offset_ns": 120, "mean_path_delay_ns": 4100, "freq_ppm": 8.125, "epoch": 0, "media_steps": 0,
             "ptp": { "rx_announce": 60, "rx_sync": 480, "rx_follow_up": 480, "tx_delay_req": 60,
                      "rx_delay_resp": 60, "delay_samples": 60, "delay_rejected": 0, "unmatched_delay_resp": 0,
                      "sync_samples": 480, "steps": 1, "master_changes": 1, "tx_sync": 0, "rx_delay_req": 0,
                      "rx_ignored": 0, "tx_timestamp_rejected": 0, "tx_sync_slow": 0, "rx_management": 0, "tx_management": 0,
                      "management_rate_limited": 0 },
             "rx_timestamps": "monotonic", "delay_missing": false, "sync_lost": false,
             "foreign_masters": [ { "port_identity": "00-1D-C1-FF-FE-12-34-56/1", "gm_identity": "00-1D-C1-FF-FE-12-34-56",
                                    "priority1": 128, "clock_class": 248, "priority2": 128, "ip": "192.168.1.5", "qualified": true } ],
             "other_leader": null, "warnings": [] },
  "driver": { "connected": true, "io_running": true, "channels_play": 64, "channels_rec": 64,
              "rec_latency_frames": 240, "play_latency_frames": 240, "updating": false, "in_sync": true },
  "tx_bandwidth_mbps": 9.6,
  "tx": [ { "id": "tx-1", "send": "tx-1", "part": 1, "name": "foh-mac 1-8", "enabled": true,
            "error": null, "warning": null, "dest": "239.69.20.1", "port": 5004, "channels": 8,
            "outputs": [1, 2, 3, 4, 5, 6, 7, 8], "bandwidth_mbps": 9.6,
            "packets": 0, "bytes": 0, "underruns": 0, "start_silence": 0, "skipped": 0, "send_errors": 0,
            "late_sends": 0 } ],
  "rx": [ { "id": "ea-9b0e4d2c1a7f3e65-send-1#1", "source": "ea-9b0e4d2c1a7f3e65-send-1", "part": 1,
            "name": "Band 1-8", "enabled": true, "error": null, "warning": null, "stale": false,
            "channels": 8, "inputs": [1, 2],
            "dest": "239.69.31.1", "port": 5004, "origin_ip": "192.168.1.31", "state": "receiving",
            "packets": 0, "bytes": 0, "written": 0, "lost": 0, "late": 0, "early": 0, "malformed": 0,
            "foreign": 0, "relocks": 0, "receiving": true } ],
  "routes": { "total": 2, "receiving": 2, "out_of_time": 0, "connecting": 0, "no_audio": 0, "waiting": 0, "error": 0 },
  "igmp": { "raw_socket": "ok", "raw_socket_error": null, "router_alert": true, "queries_heard": 12, "reports_heard": 40,
            "multicast_audio": true, "send_errors": 0, "last_send_error": null,
            "link": { "active": true, "speed_mbps": 1000, "duplex": "full", "mtu": 1500 },
            "querier": { "mode": "auto", "state": "other_querier", "off_reason": null, "text": "Another IGMP querier is active: 192.168.1.1 (IGMPv2).", "...": "7.9" },
            "refresh": { "state": "not_needed", "text": "Not needed: another IGMP querier is active and macOS answers it.", "groups": ["239.69.31.1"], "...": "7.9" } },
  "network_check": { "state": "checked", "warnings": [], "worst": "info", "qos": "aes67",
                     "querier": "other_querier", "refresh": "not_needed", "checked_s_ago": 4 }
}
```

`igmp` and `network_check` (*new in 0.0.2-alpha.5*, 7.9): `igmp` is the IGMP object of `GET /api/v1/network`. `network_check.warnings` holds the worst findings that are marked to surface, at most 3, worst first, each the finding's title and fix as one plain sentence pair; `worst` is the severity of the worst finding (`ok`, `info`, `warn`, `bad`); `state` is `starting` (and the other fields null, `warnings` empty) until the first check has run. The web UI shows the warnings in a banner (12.1), the menu bar app as "Network warning" lines (10), `etheraudio status` as "Network warning:" lines (8). `clock.ptp.outliers_ignored` counts the late clock messages ignored (6). `clock.ptp.rx_ignored` (*new in 0.0.2-alpha.6*) counts valid PTP messages that were not used: another domain, a type EtherAudio ignores, not from or for this port's master, and the receive rules of 6 (wrong UDP port, alternateMasterFlag, duplicate or older Announce, "too big" correctionField).

`clock` (*extended*): `lock_state` (*new in 0.0.2-alpha.6*) is `freerun`, `leader`, `acquiring`, `locked`, `locked_without_delay` or `holdover` (6; `locked` stays true in both locked states); `rx_timestamps` (*alpha.6*) the kind of the latest PTP receive timestamp, `monotonic`, `realtime`, `user` or `none` (6); `ptp.tx_timestamp_rejected` (*alpha.6*) Delay_Req transmit timestamps not used because `send_to` took too long, `ptp.tx_sync_slow` (*alpha.6*) leader Syncs whose `send_to` took too long (their Follow_Up carries the middle of the send), `ptp.rx_management`, `ptp.tx_management` and `ptp.management_rate_limited` (*alpha.6*) the management requests addressed to this Mac, the replies and the requests over the rate limit (6); `ptp_error` is why PTP is off (null while on); `master_ip` the followed master's address (null unless following); `freq_ppm` the PTP clock's rate against the host clock; `epoch` the shm clock epoch and `media_steps` how many times the published media clock stepped since start; `ptp` the PTP port counters (`unmatched_delay_resp` and `steps` as in 6); `delay_missing` and `sync_lost` as in 6; `foreign_masters` every clock leader heard (qualified or not); `other_leader` (leader mode) the better leader that makes two leaders, else null; `warnings` plain sentences, in this order and only those that apply: "PTP is off: {ptp_error}" (alone when PTP is off), "Another clock leader is on the network. Set Clock role to Automatic.", in `auto` mode with `ptp.priority1` below 128 (it would beat a Dante device's default of 128) "Clock priority 1 is set to {p}, below 128, so this Mac may take over as clock leader from Dante devices. Use 250 unless every device is EtherAudio.", and for a follower either "The network clock leader stopped sending time messages. This Mac keeps the last measured rate until they come back." (`sync_lost`) or "Following the network clock leader, but no delay measurement yet. The leader does not answer this Mac's delay requests, so the clock follows its rate but may run behind it by the network delay." (`delay_missing`). Receive timing problems are per stream (the "partly late" route warning of 7.6).

`channels_play`/`channels_rec` are the running region's counts; `channels_configured` the saved ones; `restart_pending` true between a count change and the restart. `node_id_conflict` is null or `{ "other_ip", "other_name" }` (5.2). `driver.*` comes from header fields 240..256: `connected` = the driver heartbeat (80) is younger than 2 s and `driver_flags` bit 1 is set; `channels_*`, `rec_latency_frames`, `play_latency_frames` = the driver's fields; `updating` = `driver_flags` bit 0. `driver.in_sync` = `connected` and `driver_channels_play` = P and `driver_channels_rec` = R and `driver_rec_latency_frames` = `rec_latency_frames` and `driver_play_latency_frames` = `play_latency_frames` and not `updating`; nothing else feeds it (an engine restart with unchanged settings is in sync within about 500 ms, tested in 13.5 and 13.7). `tx` lists every part of every send (`enabled` = the send's flag). `rx` lists subscriptions (`stale` = made from a stored SDP). `routes` counts routes by state. `error` and `warning` are strings or null.

Device (`GET /api/v1/device`):

```json
{
  "outputs": 64, "inputs": 64,
  "running": { "outputs": 64, "inputs": 64 },
  "restart_pending": false,
  "rx_latency_ms": 5.0, "playout_latency_ms": 5.0,
  "latency": { "input_frames": 240, "output_frames": 240, "safety_offset_frames": 48,
               "input_ms": 6.0, "output_ms": 6.0 },
  "core_audio": { "connected": true, "outputs": 64, "inputs": 64, "input_latency_frames": 240,
                  "output_latency_frames": 240, "updating": false, "in_sync": true },
  "warning": null,
  "limits": { "channels_min": 1, "channels_max": 256, "rx_latency_ms_min": 0.25,
              "rx_latency_ms_recommended_min": 3, "rx_latency_ms_max": 100,
              "playout_latency_ms_min": 0, "playout_latency_ms_max": 100 }
}
```

`input_ms` = (input_frames + safety_offset_frames) / 48 and `output_ms` = (output_frames + safety_offset_frames) / 48: what apps add before their own buffer, rounded to 0.1.

`PUT /api/v1/device/channels`: both counts 1..256 (400 otherwise). If unchanged: 200 without restart. If smaller counts would leave routes to inputs above R, send places holding outputs above P, or channel names above the counts, and `prune` is not true: 409

```json
{ "error": "Some routes and sends use channels that would no longer exist.",
  "conflicts": { "routes": [65, 66], "send_outputs": [ { "send": "send-2", "outputs": [70, 71] } ],
                 "names": { "outputs": 2, "inputs": 0 } } }
```

With `prune: true` those routes are removed, those places emptied (then trailing empties trimmed; a send left with no outputs is deleted) and those names dropped, then the change is applied. Success: 200 device with `restart_pending: true`, and the restart is scheduled (3.3). Presets keep routes to inputs above R (skipped when applied).

`PUT /api/v1/device/latency`: `rx_latency_ms` finite, 0.25..100 (400: "The receive buffer must be between 0.25 and 100 ms."); `playout_latency_ms` finite, 0..100 (400: "The delay at the receiving device must be between 0 and 100 ms."). Applied live (new stream table, header fields), saved. A value of `rx_latency_ms` below 3 is accepted; the response's device JSON then has `"warning": "Below 3 ms, audio from EtherAudio Macs and Dante devices cannot arrive in time and those inputs stay silent."` (null otherwise).

Send JSON:

```json
{ "id": "send-2", "name": "Stage Mix", "enabled": true, "channels_per_stream": 8, "port": 5004,
  "slots": [1, 2, null, 4, 5, 6, 7, 8, 9, 10],
  "outputs": "1-2, 4-10", "channel_count": 9, "empty_places": [3], "bandwidth_mbps": 15.1,
  "local_source_key": "ea-3f9c2a1b7d4e6f80-send-2",
  "streams": [ { "part": 1, "id": "send-2.1", "name": "Stage Mix 1-8", "custom_name": false,
                 "first": 1, "channels": 8, "dest": "239.69.20.2", "port": 5004,
                 "outputs": [1, 2, null, 4, 5, 6, 7, 8], "outputs_text": "1-2, 4-8", "bandwidth_mbps": 9.6,
                 "sdp": "v=0\r\n...",
                 "packets": 0, "underruns": 0, "start_silence": 0, "skipped": 0, "send_errors": 0,
                 "late_sends": 0, "error": null, "warning": null } ] }
```

Source JSON (`/api/v1/sources`, `/api/v1/matrix`):

```json
{ "key": "ea-9b0e4d2c1a7f3e65-send-1", "kind": "etheraudio", "name": "Band", "label": null,
  "display_name": "Band", "host": "stage-mac", "host_key": "ea-9b0e4d2c1a7f3e65", "local": false,
  "present": true, "remembered": true, "manual": false,
  "state": "receiving", "clock": "same", "warning": null,
  "origin_ip": "192.168.1.31", "last_seen_unix_ms": 1765500000000,
  "packet_time_ms": 1.0, "min_rx_latency_ms": 3.0,
  "channels": 16,
  "channel_info": [ { "channel": 1, "label": "Kick", "label_source": "sender", "unused": false, "available": true } ],
  "streams": [ { "part": 1, "name": "Band 1-8", "first": 1, "channels": 8, "dest": "239.69.31.1",
                 "port": 5004, "present": true, "subscribed": true, "state": "receiving" } ] }
```

- `display_name` = `label` if set, else `name`. `channel_info` has exactly `channels` entries; `label` = user channel label, else the sender's label, else `""`; `label_source` = `"user"`, `"sender"` or null; `available` is false when no known SDP covers the channel.
- `state` of a source: the most severe state among its routes in the order error, out_of_time, no_audio, waiting, connecting, receiving; without routes `waiting` if not present, else `available`.
- `last_seen_unix_ms` is null for local sources and never-seen manual sources; it is the time of the last announcement (or the stored value while absent). The UI formats it ("last seen 3 min ago") itself.
- `min_rx_latency_ms` = packet time + 2 (3.4).

Matrix (`GET /api/v1/matrix`):

```json
{ "revision": "9f2c4e1a0b3d5c7e", "config_revision": "5c1e0a9f3b2d4e61-12",
  "routing_locked": false, "device_name": "foh-mac",
  "rx_latency_ms": 5.0,
  "inputs": [ { "input": 1, "name": "", "route": null },
              { "input": 2, "name": "FOH L", "route": { "source": "ea-…", "channel": 2,
                "state": "receiving", "error": null, "warning": null } } ],
  "hosts": [ { "key": "local", "label": "This Mac (foh-mac)", "auto_label": "This Mac (foh-mac)",
               "custom_label": false, "local": true, "clock": "same", "warning": null,
               "sources": ["ea-3f9c2a1b7d4e6f80-tx-1"] } ],
  "sources": [ "source objects as above, hosts' order, then sources' order" ] }
```

`inputs` has length R. `hosts[].sources` lists keys in 7.4 order; `sources` lists every source once in the same overall order. `revision` = FNV-1a 64 (16 hex digits) of the response body serialized without the `revision` field and without every `last_seen_unix_ms` field; it changes only when something the matrix shows changes (structure, names, labels, routes, states, clock, warnings, lock), so two calls 2 s apart with nothing changed return the same value (13.6). The UI skips redrawing when it is unchanged.

Validation messages (examples, exact wording is free but plain): "Input 300 does not exist. This Mac has 64 inputs.", "Stage Mix has 32 channels; channel 40 does not exist.", "Output 70 does not exist. This Mac has 64 outputs.", "Another stream already sends to 239.69.20.1:5004.".

Socket failures: the config held by the engine is always the user's. A send stream or subscription whose socket cannot be created is left out, reported as `error` in `/api/v1/status` and on the affected routes, and retried every 5 s; the others keep running. An API request fails (5xx, nothing applied or saved) only if a send stream it added or changed cannot get its socket; receive subscriptions never fail a request (their routes show `error`).

### 7.9 Network protection and the network check (*new in 0.0.2-alpha.5*)

Why: on a field test (X32 Compact with X-DANTE in AES67 mode, a NETGEAR GS908E, a MacBook) audio dropped. Besides the clock and send timing fixes made after the same test (3.1, 3.4, 6), ordinary switches need help: a switch with IGMP snooping but no querier forgets multicast memberships after a few minutes (often about 260 s) and cuts the audio, and a switch set up for Dante prioritises Dante's markings, not AES67's. Everything here runs in the `ea-netguard` thread (utility class, not real time); the real-time send, receive and driver paths are unchanged.

Priority markings (`network.qos`, `qos.rs`):

| Profile | Audio (RTP) | PTP event (319) | PTP general (320) |
| --- | --- | --- | --- |
| `aes67` (default, as 0.0.2-alpha.2 and earlier) | AF41, DSCP 34, `IP_TOS` 0x88 | EF, 46, 0xB8 | EF, 46, 0xB8 |
| `dante` | EF, 46, 0xB8 | EF, 46, 0xB8 | EF, 46, 0xB8 |
| `dante_cs7` | EF, 46, 0xB8 | CS7, 56, 0xE0 | EF, 46, 0xB8 |

What Dante devices send in AES67 mode depends on their firmware. Shure ("QoS In Depth") lists Dante firmware 4.x as AF41 (34) for AES67 audio and EF (46) for the PTPv2 clock: that is `aes67`. Dante firmware 3.x marks AES67 audio EF and the clock CS7 (56), as Audinate's own QoS table does (EF audio, CS7 "time critical PTP events") and as Q-SYS lists "Audinate AES67 mode" (PTPv2 56, audio 46): that is `dante_cs7`. `dante` (EF for everything) copies no documented Dante marking; it is for a switch set up to give EF top priority (many "Dante" switch presets) without using CS7, the class switches most often police or re-mark from an ordinary port. So the default stays right for current Dante firmware, and the capture of what the Dante device really marks (FIRST-MAC-TEST A10.3) decides. The SAP socket stays unmarked and IGMP uses 0xC0 (internetwork control). A change is applied at once to every open audio and PTP socket (including the `ptp.unicast_replies` pair) and to every socket opened later; nothing restarts and no leader selection runs. `GET /api/v1/network` `qos.socket_tos` reads the value back from each socket with `getsockopt` (the socket setting, not proof of what is on the wire).

Backup IGMP querier (`network.igmp_querier`, `igmp.rs`, `igmp_sock.rs`):

- Two raw IGMP sockets on the selected interface: a send socket bound to the interface address (TTL 1, multicast loopback off, TOS 0xC0, IP Router Alert option), and a receive socket bound to 0.0.0.0 that keeps only datagrams from the selected interface. `IP_HDRINCL` is never used. Raw sockets need root: the installed engine runs as root under launchd; a test engine or an engine that cannot open them reports `raw_socket` "unavailable" with a plain reason, logs one warning, and sends no IGMP at all (no crash). If the kernel refuses the Router Alert option, no IGMP is sent either.
- Queries: an IGMPv2-compatible general query to 224.0.0.1 (max response 10 s) every 60 s, after two startup queries 15 s apart. 60 s is shorter than the membership timeout of common snooping switches (about 260 s at the RFC defaults, less on some) with room for two lost queries; the 125 s RFC default leaves a switch with a shorter timeout cutting audio.
- Election (RFC 2236 / 3376): EtherAudio listens for 130 s plus 0 to 10 s of jitter before it becomes querier (listening while idle counts); any query heard meanwhile keeps it from querying. Once querying, the plain RFC election decides: a query from a lower address stops it at once; a query from a higher address (a router included) does not, because that querier has already heard EtherAudio's lower address and stopped, and yielding back would leave the network without a querier. Instead, in `auto` mode, a querier that is not an EtherAudio Mac keeps EtherAudio from stepping in again for 24 hours (below). Another querier is assumed present for its own interval from its QQIC, else 255 s (the RFC default; 130 s would be too short for a 125 s querier). Queries from 0.0.0.0 (some switches) count as a querier only after two of them at least 20 s apart within 300 s; a single one still starts the listen period again, so a switch querying every 125 s is confirmed before EtherAudio would step in (some switches stop for good once they hear a querier that has an address).
- `auto` (default) steps in only while EtherAudio sends or receives multicast audio, on a wired interface (never Wi-Fi), at 1 Gbit/s or faster and not half duplex (a link whose speed is not reported counts as too slow), and not when a querier that is not an EtherAudio Mac was heard on this interface and network in the last 24 hours (remembered in `network-state.json` next to the config file with the interface and the subnet, so it survives restarts; a laptop moved to another network starts afresh). An EtherAudio Mac is one whose SAP announcements carry EtherAudio's lines; a querier first taken for a foreign one (its first query came before its first announcement) is forgotten, on disk too, as soon as it is recognised (checked every 5 s and on each of its queries). Known limit: a Mac that only receives announces nothing, so its queries count as a foreign querier. It also stops after 5 minutes as querier with at least 3 queries sent and nothing heard from any other device (`cannot_hear`). `on` queries whenever the raw sockets work, even on Wi-Fi, and only reports `cannot_confirm`. `off` never queries.

Membership refresh (`network.igmp_refresh`): unsolicited IGMPv2 membership reports for EtherAudio's joined groups (the receive groups, 224.0.1.129 while PTP runs, 239.255.255.255 while SAP is open), sent through the same raw socket: a new group at +1 s and +3 s, then every 60 s ± 5 s. It runs only after a full listen period without a querier, or while EtherAudio is the querier (then 11 s after each query, outside the response window); it pauses while another querier is present, because macOS answers that querier itself. It never sends a leave and never leaves and rejoins a group (a leave can make a switch prune the port). Without the raw socket, the status says that refresh is unavailable. While EtherAudio is the querier the reports run even with `igmp_refresh` false (`refresh.state` `active`, and the text says the setting is off): the send socket has multicast loopback off, so this Mac's kernel never hears EtherAudio's own queries and these reports are the only answers for this Mac's groups.

Network check (`netinfo.rs`, `netcheck.rs`): every second the thread checks what it knows and keeps a list of findings, each `{ id, severity, title, fix, surface }`, sorted worst first (`bad`, `warn`, `info`, `ok`). It reads the interface facts every 30 s (kind from IOKit: built-in Ethernet, Thunderbolt or PCIe, USB adapter with vendor, product, ids, USB speed and hubs, Wi-Fi, bridge, virtual, loopback; link speed and duplex from the media word, else the controller, else the interface; MTU; energy saving when reported), the traffic counters every 2 s (10 s average), and the macOS application firewall (`socketfilterfw` by absolute path, no root) at start, every 10 minutes and when `GET /api/v1/network` asks, at most once a minute. Findings:

- Interface: `wifi` (bad while sending or receiving multicast), `virtual_iface`, `loopback` (info), `link_down`, `link_speed_low` (below 1 Gbit/s; bad when traffic is over half the link), `link_speed_unknown`, `half_duplex`, `eee_on` (info), `mtu_small`, `usb_adapter` (info), `usb_ecm` (warn: the adapter uses the CDC-ECM driver, from the driver name `…ECM…` or Realtek 0bda:8153; on the banner only when more than 5 clock messages an hour were ignored as late), `usb_ncm` (ok: CDC-NCM, from `…NCM…` or Realtek 0bda:8156; no finding when the model is unknown), `usb2_port` (slowest USB link in the chain at 480 Mbit/s or less: warn on a link known to run at 1 Gbit/s or more, info "may be slower" when the link speed is not reported), `usb_hub`.
- IGMP: `igmp_unavailable`, `querier_present`, `querier_backup`, `querier_unconfirmed`, `querier_load` (receiving over 30 % of the link while querier, counting all traffic: part of it may be the multicast every querier gets; no live number in the title, since it is surfaced), `querier_listening`, `querier_missing`, `refresh_active`, `refresh_off`.
- Markings: `qos_profile` (ok, names the profile and DSCPs, both clock values when they differ).
- Firewall: `firewall_off`, `firewall_on`, `firewall_may_block`, `firewall_blocks` (etheraudiod blocked, or "block all incoming connections"), `firewall_unknown` (never bad). `engine_allowed` is true only when `socketfilterfw --listapps` lists etheraudiod with "Allow incoming connections" (`--getappblocked` says "is permitted" for any path that is not blocked, even one that does not exist), false when it is blocked, else null. With the firewall on and no rule, `firewall_on` (info) only when the engine is signed with a developer certificate (`engine_signed`, from `codesign --display`) and signed software is allowed automatically; otherwise `firewall_may_block` (warn, surfaced). Alpha builds are ad hoc signed, so on a Mac with the firewall on they warn until etheraudiod is set to Allow incoming connections.
- Clock, from a per-minute history of the last hour: `ptp_outliers` (info above 5, warn above 60 late clock messages ignored per hour), `ptp_steps` (steps after the first minute of a lock), `ptp_delay_missing`, `ptp_other_leader`, `ptp_two_leaders` (more than one qualified leader whose last Announce is within the receipt timeout, for 10 s: a handover is not reported), `ptp_sync_stops`, `sources_other_leader` (routed sources on another clock leader).
- Receive: `rx_stopped` (warn) for a routed stream that stopped while its source is still announced ("while it was still announced"), or still routed when added by SDP ("while it was still routed (its source was added by SDP)", `added_by_sdp` in the stop); a new receive socket for the same subscription (its SDP changed) starts a new run and is not a stop; `rx_stopped_snooping` (bad, worded "may be") when it stopped 90 to 330 s after it started, the typical snooping timeout. A stream that comes back is kept as recovered with the gap; a stop whose source then went away is left out. At most 20 stops for 24 hours.

`GET /api/v1/network`:

```json
{ "settings": { "qos": "aes67", "igmp_querier": "auto", "igmp_refresh": true },
  "qos": { "profile": "aes67", "label": "AES67 (default)", "audio_dscp": 34, "ptp_event_dscp": 46, "ptp_general_dscp": 46,
           "socket_tos": { "audio": [ { "stream": "send-1.1", "tos": 136 } ], "ptp_event": 184, "ptp_general": 184,
                           "ptp_event_unicast": null, "ptp_general_unicast": null } },
  "igmp": { "raw_socket": "ok", "querier": { "mode": "auto", "state": "querier", "text": "No other IGMP querier was heard. EtherAudio is the backup querier (one query every 60 s).",
            "queries_sent": 14, "interval_s": 60, "...": "" }, "refresh": { "state": "active", "groups": ["239.69.31.1", "224.0.1.129"], "...": "" }, "...": "" },
  "checked_s_ago": 1,
  "interface": { "name": "en7", "ip": "192.168.1.20", "kind": "usb", "kind_text": "USB Ethernet adapter",
                 "usb": { "vendor": "Realtek", "product": "USB 10/100/1000 LAN", "vendor_id": "0bda", "product_id": "8153",
                          "speed_mbps": 5000, "speed_text": "USB 3 (5 Gbit/s)", "slowest_mbps": 5000, "hubs": 0 },
                 "driver": "AppleUserECM", "controller": null, "link_active": true, "speed_mbps": 1000, "speed_source": "media",
                 "duplex": "full", "flow_control": false, "eee": null, "mtu": 1500, "wireless": false },
  "traffic": { "rx_mbps": 9.6, "tx_mbps": 4.8 },
  "firewall": { "state": "on", "engine_allowed": true, "allow_signed": true, "engine_signed": false, "checked_s_ago": 30 },
  "ptp": { "enabled": true, "outliers_ignored": 2, "steps": 0, "window_min": 60, "delay_missing": false, "sync_lost": false,
           "other_leader": false, "leaders": [], "sync_stops": [] },
  "receive": { "stops": [ { "subscription": "…#1", "name": "Band 1-8", "group": "239.69.31.1", "at_unix_ms": 1765500000000,
                            "s_ago": 40, "after_start_s": 262, "stopped_for_s": null, "recovered": false,
                            "source_gone": false, "added_by_sdp": false, "snooping_timed": true } ] },
  "findings": [ { "id": "rx_stopped_snooping", "severity": "bad", "title": "…", "fix": "…", "surface": true } ] }
```

`igmp` also has `router_alert`, `queries_heard`, `reports_heard`, `multicast_audio`, `send_errors`, `last_send_error`, `link`, and in `querier` `off_reason`, `other` (`ip`, `label`, `version`, `last_heard_s_ago`, `interval_s`, `etheraudio`), `other_querier_seen`, `last_query_s_ago`, `listen_left_s`, `querier_for_s`, `cannot_confirm`; in `refresh` `text`, `reports_sent`, `last_refresh_s_ago`, `interval_s`. `querier.state` is `starting`, `listening`, `querier`, `other_querier` or `off`; `refresh.state` is `active`, `listening`, `not_needed`, `off`, `unavailable`, `loopback` or `idle`. Before the first check `checked_s_ago`, `interface`, `traffic`, `firewall`, `ptp` and `receive` are null and `findings` is empty. All text is plain words without em dashes.

Not yet verified on real hardware (FIRST-MAC-TEST A10): that macOS delivers other devices' IGMP to the raw receive socket, Router Alert on the wire, that a NETGEAR switch accepts the v2 reports, the markings on the wire, the firewall outputs other than off, and the snooping stop timing on a GS908E. Linux paths are not compiled in this release.

## 8. CLI (`etheraudio`)

```
etheraudio status
etheraudio device                                  # counts (configured, running, Core Audio), latency, in sync
etheraudio device channels OUTPUTS INPUTS [--prune] [--yes]
etheraudio device name [TEXT]                      # show or set the name of this Mac on the network
etheraudio latency                                 # receive buffer, playout delay, the latency apps see
etheraudio latency set MS                          # receive buffer
etheraudio latency playout MS                      # delay at the receiving device (output latency)
etheraudio names [outputs|inputs]
etheraudio name output|input N TEXT                # "" clears
etheraudio sends
etheraudio send add NAME CHANNELS [--per-stream K] [--port P] [--disabled] [--yes]   # CHANNELS like 1-32,40
etheraudio send add-channels ID CHANNELS [--yes]   # appended at the end
etheraudio send fill ID POSITION OUTPUT [--yes]    # put an output into an empty place
etheraudio send remove-channels ID CHANNELS
etheraudio send rename ID NAME
etheraudio send enable|disable ID
etheraudio send compact ID [--yes]
etheraudio send per-stream ID K [--yes]           # channels per network stream (1-8); later parts may need re-routing
etheraudio send stream ID PART [--dest IP] [--port P] [--name TEXT | --auto-name]
etheraudio send rm ID [--yes]
etheraudio sources                                 # key, host, name, channels, state, clock
etheraudio source add --sdp-file F [--label L]
etheraudio source label SOURCE TEXT                # "" clears
etheraudio source channel-label SOURCE N TEXT      # "" clears
etheraudio source rm SOURCE [--yes]
etheraudio host label HOST TEXT                    # HOST = host key or current label; "" clears
etheraudio routes                                  # every input: source and channel, state
etheraudio route INPUT SOURCE CHANNEL              # SOURCE = key, or a unique source display name
etheraudio route map SOURCE[:FIRST] INPUT [--count N]
etheraudio route map-host HOST INPUT               # all sources of a device, in order
etheraudio route clear INPUT[-LAST]
etheraudio route clear-source SOURCE               # every route from one source
etheraudio route clear-all --yes
etheraudio presets
etheraudio preset save NAME [--replace]
etheraudio preset load NAME [--yes]                # prints the preview, asks unless --yes
etheraudio preset rm NAME
etheraudio lock | etheraudio unlock
etheraudio node-id reset --yes
etheraudio streams                                 # SAP-discovered streams (as 0.0.1, plus EtherAudio send info)
etheraudio interface
etheraudio interface set NAME | etheraudio interface auto
etheraudio network                                 # markings, querier, refresh, adapter, link, firewall, clock, receive, findings (7.9)
etheraudio network qos aes67|dante|dante_cs7       # priority markings, applied at once
etheraudio network querier auto|on|off             # backup IGMP querier
etheraudio network refresh on|off                  # membership refresh
etheraudio shm tone [--channel 1] [--freq 1000] [--level -12] [--duration S]
etheraudio shm meter [--duration S] [--interval-ms MS]
etheraudio version
```

- `status` (*extended*) also prints, after the clock line, the leader address, the rate in ppm and the clock step count; a `PTP:` line with the counters (sync, follow-up, delay requests sent, delay replies and unmatched, delay measurements and rejected, steps) while PTP is on; one line per clock leader seen; every clock warning as `Warning: …`; and each received stream's `warning`.
- `status` (*0.0.2-alpha.5*) also prints, after the clock lines, "Network: querier …, refresh …, markings … (details: etheraudio network)" and one "Network warning: …" line per `network_check.warnings` entry; the PTP line shows the late messages ignored.
- `network` prints the markings (and a "not set on: …" line when a socket's read-back value differs from the profile), the querier and refresh in plain words, then Adapter, Link, Traffic, Firewall, Clock and Receive lines and every finding with its severity and fix. `network qos|querier|refresh` sends `PUT /api/v1/network` and prints "Applied at once, no restart."; the Dante profiles add "Audio is now marked DSCP 46, for a switch that gives DSCP 46 top priority. Dante devices with current firmware use the AES67 markings in AES67 mode, so keep aes67 unless the switch is set up for Dante." A bad value exits 2 with the usage text.
- `device channels` prints what will happen ("EtherAudio will restart and the audio device will change to 32 outputs and 8 inputs. Apps using EtherAudio may need to be restarted.") and asks for confirmation unless `--yes`; on 409 it lists the conflicts and suggests `--prune`.
- `latency` prints `Receive buffer: 5 ms (240 frames). Delay at the receiving device: 5 ms. Apps see input 6.0 ms, output 6.0 ms, plus their own buffer.` and the one-line trade-off "Larger survives a busier network; smaller cuts delay. EtherAudio and Dante sources need at least 3 ms." `latency set` below 3 prints the API warning.
- On a 409 with `confirm` (bandwidth, wireless) the CLI prints the message and asks; `--yes` answers yes (resends with `"confirm": true`). On 423 it prints the message and exits 3.
- `route`, `source` and `host` arguments resolve a key first, then a unique display name or label (case-insensitive); an ambiguous name lists the candidates and exits 2.
- `route map` and `route map-host` print the `notes` of the result (truncation).
- Removed commands (`tx add`, `tx rm`, `rx add`, `rx rm`) print "removed in 0.0.2: use 'etheraudio send add' and 'etheraudio route'" and exit 2.
- `shm tone` and `shm meter` read P and R from the header; `--channel` must be 1..P.
- `--api URL` overrides `http://127.0.0.1:47800`; `--shm-name` for Linux (default `/etheraudio-v2`). Human-readable output prints every string from the engine with control characters and Unicode bidirectional overrides replaced by `?`; `--json` prints the API JSON.

## 9. macOS driver (AudioServerPlugIn)

### 9.1 Build and object graph

- C++17, libASPL (MIT) fetched by CMake FetchContent at tag v3.1.2, universal (arm64 + x86_64) CFPlugin bundle, deployment target macOS 15.0.
- `CreateDriver()` creates the context, an `aspl::Storage` (`std::make_shared<aspl::Storage>(context)`), the plug-in, the `EngineLink` and `aspl::Driver(context, plugin, storage)`, and registers the `InitHandler`. It does not create the device.
- `InitHandler::OnInitialize()` (host and storage are available then; libASPL sets `Context::Host` before calling it): reads the stored settings (9.4), creates the `EtherAudioDevice` with them, adds the output and input streams (`AddStreamAsync(StreamParameters)`, keeping the returned `std::shared_ptr<aspl::Stream>`s), calls `plugin->AddDevice(device)` (libASPL notifies the HAL of the new device list), registers the device as the link's listener, then `link->Start()`.
- One device "EtherAudio": output stream P_dev channels, input stream R_dev channels, float32 packed native-endian 48 kHz only, no volume/mute controls. Device UID per section 2. `ZeroTimeStampPeriod` = 16384. `DeviceParameters::ChannelCount` = the stored output count (only a fallback; the preferred layout and stereo pair are answered per direction, 9.3).
- Device icon (12.9): `DeviceParameters::IconURL` = the absolute URL string of `DeviceIcon.icns` in the driver bundle's Resources, found in `OnInitialize` with `CFBundleGetBundleWithIdentifier(CFSTR("org.fnlm.etheraudio.driver"))`, `CFBundleCopyResourceURL(bundle, CFSTR("DeviceIcon"), CFSTR("icns"), nullptr)`, `CFURLCopyAbsoluteURL` (the resource URL can be relative to the bundle URL) and `CFURLGetString` (libASPL turns the string back into a CFURL with `CFURLCreateWithBytes`, so it must be a full `file://` URL). Empty string when the file is missing. CMake builds `DeviceIcon.icns` from `EtherAudio-Icon-Package/` with `cmake/make-device-icon.cmake`: `actool` on `EtherAudio.icon` when Xcode 26 or later is installed (the rounded icon, the same file as the app's `AppIcon.icns`, 12.9), otherwise `iconutil -c icns` on the PNGs of `AppIcon.appiconset` (copied into a temporary `DeviceIcon.iconset` directory in the build tree, without `Contents.json`, a square icon) when that directory exists, and copies it into `EtherAudio.driver/Contents/Resources/`; without the package the bundle has no icon and the build still succeeds.
- Overrides GetZeroTimeStampImpl per 3.2, StartIOImpl/StopIOImpl (driver_state), and implements an IORequestHandler: OnWriteMixedOutput → play ring, OnReadClientInput → rec ring (silence if unmapped, engine stale or counts not in sync).
- No allocation, locks, logging or IPC on the IO path.
- Info.plist: CFPlugInFactories / CFPlugInTypes with the fixed factory UUID, `AudioServerPlugIn_MachServices` = [EA_MACH_SERVICE].

### 9.2 IO with variable channel counts

- `Mapping` gains `channelsPlay`, `channelsRec`, `recRingOffset`, read at validation (immutable).
- The device keeps `std::atomic<uint32_t> ioChannelsPlay_, ioChannelsRec_` = the channel counts of the current Core Audio stream formats. They are written only inside the configuration-change function (9.3), while the HAL has IO stopped, and read (relaxed) on the IO thread.
- Every ring helper in DriverCore.hpp (`RingWrite`, `RingZero`, `RingRead`, `PlaybackWriter`, `ReadRecord`) takes the channel count (stride) and ring base explicitly; `kBytesPerFrame` is removed.
- IO rule: a mapping is used for output only if `m->channelsPlay == ioChannelsPlay_`, and for input only if `m->channelsRec == ioChannelsRec_`; otherwise output is discarded and input is silence (the device is being reconfigured). The HAL passes `bytesCount` for its own format: frames = bytesCount / (ioChannels × 4).

### 9.3 Applying counts and latency

`struct DeviceSettings { uint32_t play, rec, recLatency, playLatency, safetyOffset; }`. Pure helpers in DriverCore.hpp (Linux-tested):

- `DeviceSettings SettingsFromHeader(const ea_shm_header_t*, const Mapping&, const DeviceSettings& applied)`: counts from the mapping; `recLatency` from 228 (valid 12..4800), `playLatency` from 232 (valid 0..4800), `safetyOffset` from 236 (valid 0..4800), all acquire; a value outside its range keeps `applied`'s value.
- `DeviceSettings ClampStored(int64_t play, int64_t rec, int64_t recLatency, int64_t playLatency)`: out-of-range or missing (−1) → 64, 64, 240, 240; safetyOffset 48.
- `void WriteApplied(ea_shm_header_t*, const DeviceSettings& applied, bool differs)`: stores 240, 244, 248, 256 (release), then `driver_flags` = bit 1 | (differs ? bit 0 : 0) (release).
- `std::vector<uint32_t> PreferredChannelLabels(uint32_t n)`: n = 1 → { kAudioChannelLabel_Mono (42) }; n = 2 → { Left (1), Right (2) }; n > 2 → { Discrete_0 + i } for i in 0..n (Discrete_0 = 0x10000, `kAudioChannelLabel_Discrete_0` in CoreAudioBaseTypes.h; a static_assert in the Mac build checks the constants). `std::array<uint32_t, 2> PreferredStereoPair(uint32_t n)`: {1, 2}, or {1, 1} when n = 1.

The connector thread (non-real-time), right after it publishes a new mapping and then on every 500 ms tick: computes `desired = SettingsFromHeader(...)`, calls `WriteApplied(header, applied, desired != applied)` (so every region, including one created by an engine restart with unchanged settings, reports the driver's state within 500 ms, and `driver_flags` bit 0 is clear exactly when nothing needs to change), and if `desired != applied` and no change is pending, calls `device->RequestSettings(desired)`, which calls `aspl::Device::RequestConfigurationChange(func)` once with a function that, running inside the HAL's `PerformDeviceConfigurationChange` (nested libASPL `*Async` setters apply in place there, `writeMutex_` is recursive), does for each stream:

```
fmt = float32 packed native-endian, 48000 Hz, mChannelsPerFrame = count, mBytesPerFrame = mBytesPerPacket = count × 4, mFramesPerPacket = 1, mBitsPerChannel = 32
ranged = AudioStreamRangedDescription{ fmt, {48000, 48000} }
stream->SetAvailablePhysicalFormatsAsync({ranged});   // first, so the next call passes CheckPhysicalFormat
stream->SetAvailableVirtualFormatsAsync({ranged});
stream->SetPhysicalFormatAsync(fmt);
stream->SetVirtualFormatAsync(fmt);
stream->SetLatencyAsync(latency);                     // input: recLatency, output: playLatency
```

then `SetSafetyOffsetAsync(safetyOffset)`, stores `ioChannelsPlay_`/`ioChannelsRec_`, and records `applied = desired`. On its next tick the connector thread sees `desired == applied`, writes the fields with bit 0 clear, writes the settings to storage (9.4) and, if the counts changed, calls `NotifyPropertiesChanged({kAudioDevicePropertyPreferredChannelLayout, kAudioDevicePropertyPreferredChannelsForStereo}, scope)` for `kAudioObjectPropertyScopeInput` and `kAudioObjectPropertyScopeOutput` (public `aspl::Object` API). If the HAL aborts the change (`AbortConfigurationChange`), the pending flag is cleared on the next tick after 2 s and the request is retried. These are all libASPL 3.1.2 public APIs (`include/aspl/Device.hpp`, `include/aspl/Stream.hpp`, `include/aspl/Object.hpp`).

Per-direction preferred layout (libASPL 3.1.2 answers `kAudioDevicePropertyPreferredChannelLayout` and `kAudioDevicePropertyPreferredChannelsForStereo` with one unscoped value, `Device::GetPreferredChannelLayout()` / `GetPreferredChannelsForStereo()`, which would report a 128-channel layout on a 32-channel input): `EtherAudioDevice` overrides `GetPropertyDataSize` and `GetPropertyData` (`HasProperty` stays as libASPL has it) (virtual in `aspl::Object`, overridden by `aspl::Device`) for exactly these two selectors and calls `aspl::Device`'s implementation for everything else. For scope Output it uses `ioChannelsPlay_`, for Input `ioChannelsRec_`: the layout is an `AudioChannelLayout` with `mChannelLayoutTag = kAudioChannelLayoutTag_UseChannelDescriptions`, `mChannelBitmap = 0`, `mNumberChannelDescriptions = n`, descriptions with `PreferredChannelLabels(n)`, flags 0 and coordinates 0; size `offsetof(AudioChannelLayout, mChannelDescriptions) + n × sizeof(AudioChannelDescription)`; an `inDataSize` smaller than the size gives `kAudioHardwareBadPropertySizeError`. The stereo pair is `PreferredStereoPair(n)` as two `UInt32`. Global scope is not answered (libASPL's `HasProperty` already says false for it).

The HAL stops IO, performs the change, restarts IO and notifies clients ("When PerformDeviceConfigurationChange() returns, the host will figure out what changed and restart any outstanding IO", AudioServerPlugIn.h). A latency-only change therefore costs a short dropout; the UI says so.

### 9.4 Stored settings

Keys in the plug-in storage (`aspl::Storage`, persisted by Core Audio across restarts and reboots): `ChannelsPlay`, `ChannelsRec`, `RecLatencyFrames`, `PlayLatencyFrames` (`ReadInt`/`WriteInt`). Read once in `OnInitialize` through `ClampStored`; written by the connector thread after each applied change. So the device comes up at boot with the last size even before the engine runs, and no configuration change happens at start-up unless the engine's settings differ.

### 9.5 Engine absent

Unchanged: the device keeps its last applied settings, free-runs, outputs silence on input, discards output.

### 9.6 Build warnings

Third-party warnings are silenced only for libASPL; our sources stay warning-free:

```cmake
if(POLICY CMP0175)
  set(CMAKE_POLICY_DEFAULT_CMP0175 OLD)   # libASPL's add_custom_command calls predate CMP0175; OLD keeps their behaviour
endif()
FetchContent_MakeAvailable(libASPL)
target_compile_options(libASPL PRIVATE -Wno-reorder-init-list)
```

New option `EA_WARNINGS_AS_ERRORS` (default OFF) adds `-Werror` to `EA_WARNINGS` (our targets only); the Mac build check runs once with it ON (13.9).

## 10. macOS app

- `EtherAudio.app`, LSUIElement (menu bar only), Swift + AppKit + WebKit, macOS 15+. Info.plist `NSAppTransportSecurity` → `NSAllowsLocalNetworking = true`; `CFBundleIconFile` = `AppIcon`, and in the built bundle `CFBundleIconName` = `AppIcon` when `actool` made `Assets.car` (12.9).
- Polls `/api/v1/status` every 2 s while the menu or the routing window is open, otherwise every 10 s (enough for the icon), with the requests and decoding on a utility-QoS queue (efficiency cores); shows a warning symbol when the engine is unreachable. Decoding stays lenient (unknown and missing fields fall back to defaults; the new fields are decoded, `first_channel` is optional, a 0.0.1 status still decodes).
- Status item image: `StatusIconTemplate.png` / `@2x` (template image, 12.9) from Resources when present, else the current SF Symbol. A lock badge is not drawn on the icon; the lock shows in the menu.
- Menu, top to bottom:
  - "EtherAudio {version}" (disabled; "EtherAudio 0.0.2-alpha.6" on this branch), status lines (engine, clock, driver; the clock line reads "PTP off (this Mac's own clock)" when `clock.ptp_enabled` is false, and *0.0.2-alpha.6* "PTP locked, no delay measurement · GM …" when `clock.lock_state` is `locked_without_delay`), plus, right after the clock line, one line per `clock.warnings` entry, "Clock warning: " and the warning, cut to its first sentence when longer than 80 characters (for example "Clock warning: PTP is off: UDP port 319 is in use by another program (Dante Virtual Soundcard?)."; text only, the icon does not change), the network line and the network problem line, then (*0.0.2-alpha.5*) one line per `network_check.warnings` entry (at most 3), "Network warning: " and the warning, cut to its first sentence when longer than 80 characters (for example "Network warning: Audio from \"Band 1-8\" stopped 4 min 22 s after it started, while it was still announced."; text only, the icon does not change; the routing window's Status tab has the whole text and the fix), then `Device: 64 outputs, 64 inputs` (with "(restarting…)" while `restart_pending`), `Receive buffer: 5 ms (apps see 6.0 ms in, 6.0 ms out)`, `Routes: 22 receiving, 2 waiting for source` (only when there are routes; the `out_of_time`, `no_audio`, `waiting` and `error` counts only when nonzero, as "2 out of time", "1 no audio", "2 waiting for source", "1 error"), a line "Routing is locked" when `routing_locked`, a warning line when `node_id_conflict` is set ("Another Mac uses this Mac's EtherAudio identity. See Settings."), and a warning line when `driver.connected` and not `driver.in_sync` for 15 s: "Audio device has not picked up the change".
  - "Open Routing…" (⌘R, opens the window at `#receive`), "Send from this Mac…" (opens `#send`).
  - "Lock Routing" (check mark when locked): toggles `PUT /api/v1/lock`. Unlocking needs no confirmation; locking none either.
  - "Presets" submenu: one item per preset (`GET /api/v1/presets`, fetched when the menu opens), then separator, "Save Current Routing as Preset…" (NSAlert with a text field; `POST /api/v1/presets`; on 409 asks "Replace preset Sunday?" and resends with `replace: true`). Choosing a preset runs a dry run and shows "Load preset Sunday? 12 routes change, 3 are removed, 2 sources are missing." [Load] [Cancel], then applies (423 shown as an alert).
  - "Device Channels" submenu: `2 x 2`, `8 x 8`, `16 x 16`, `32 x 32`, `64 x 64 (default)`, `128 x 128`, `256 x 256`, separator, `Custom…` (opens `#settings`). The item matching the configured counts has a check mark. Choosing one shows an NSAlert: "Change EtherAudio to N outputs and M inputs? EtherAudio restarts and the audio device changes size. Audio stops for a few seconds. Apps using EtherAudio may need to be restarted." [Change] [Cancel]; then `PUT /api/v1/device/channels`. On 409 a second alert lists the conflicts ("12 routes and 2 send channels use channels that would no longer exist.") with [Remove Them and Change] (resend with `prune: true`) and [Cancel].
  - "Receive Buffer" submenu: `3 ms`, `5 ms (default)`, `10 ms`, `20 ms`, `50 ms`, separator, `Custom…` (opens `#settings`), check mark on the current value (none when it is a custom value; the title then reads "Receive Buffer (custom: 7.5 ms)"); the menu shows the note "Larger survives a busier network; smaller cuts delay." as a disabled item. Choosing one sends `PUT /api/v1/device/latency` (no confirmation; the dropout is short).
  - "Restart Core Audio…": NSAlert explaining "This restarts the macOS audio system. All apps lose audio for a few seconds. You will be asked for an administrator password.", then runs `/usr/bin/killall coreaudiod` through `NSAppleScript` with `do shell script "/usr/bin/killall coreaudiod" with administrator privileges`; errors (cancelled password prompt) are shown in an alert.
  - "Open in Browser", "Open Audio MIDI Setup", "View Log", open at login, "Quit EtherAudio" (unchanged).
- API calls from the app send `Content-Type: application/json` and no `Origin`; errors from the engine (`error` field) are shown verbatim in an alert (423 included).
- About panel (`NSApp.orderFrontStandardAboutPanel`) uses the app icon and shows "EtherAudio {version}", the copyright line ("Copyright © 2026 Friday Night Light Ministries, Inc.") and "MPL-2.0".

## 11. Packaging

- `macos/packaging/build.sh`: builds the engine universal binary (cargo, two targets + lipo), the driver (cmake, which also builds `DeviceIcon.icns`, 9.1), the app (swiftc, two arches + lipo; `build-app.sh` compiles `EtherAudio-Icon-Package/EtherAudio.icon` with `actool` into `Assets.car` and `AppIcon.icns` and sets `CFBundleIconName` and `CFBundleIconFile` = `AppIcon` from actool's partial Info.plist, or without actool copies the PNGs of `AppIcon.appiconset` into a temporary `AppIcon.iconset` directory and runs `iconutil -c icns` on it (12.9); it copies `StatusIconTemplate*.png` into the bundle's Resources), stages `/Library/Audio/Plug-Ins/HAL/EtherAudio.driver`, `/Applications/EtherAudio.app`, `/Library/Application Support/EtherAudio/etheraudiod`, `/Library/LaunchDaemons/...plist`, `/usr/local/bin/etheraudio` (the CLI, universal, signed with identifier `org.fnlm.etheraudio.cli`; the payload creates `/usr/local/bin` when missing, and pre/postinstall keep the owner and mode of an existing one), signs (`SIGN_ID` env: Developer ID Application identity; default ad-hoc `-`), builds `EtherAudio-0.0.2-alpha.6.pkg` (package identifier `org.fnlm.etheraudio.pkg`) with pkgbuild + productbuild (`INSTALLER_SIGN_ID` optional; the component property list, made from `pkgbuild --analyze`, sets `BundleHasStrictIdentifier` false, `BundleIsRelocatable` false, `BundleOverwriteAction` upgrade and `BundleIsVersionChecked` false for the app and the driver, and the build stops unless the built `PackageInfo` has empty `<relocate/>` and `<strict-identifier/>`; the scripts are preinstall, postinstall, `ea-cleanup` and `ea-version`, the version), notarizes and staples when `NOTARY_PROFILE` is set (`xcrun notarytool submit --keychain-profile`).
- Clean slate (*0.0.2-alpha.6*): every install starts from nothing but the settings. `macos/packaging/scripts/ea-cleanup` is the one inventory of everything any version installed (from the history of `macos/packaging` since 0.0.1): launchd labels `org.fnlm.etheraudio.engine` and `church.thebarn.etheraudio.engine` and any other label with either prefix (system domain, gui domain of every logged-in user, `/Library/LaunchDaemons`, `/Library/LaunchAgents`, `/Users/*/Library/LaunchAgents`), their Mach services `<label>.shm`, the app at `/Applications/EtherAudio.app`, at `/Applications/EtherAudio.localized/EtherAudio.app` and one folder below `/Applications` where an EtherAudio receipt lists it (bundle ids of both prefixes; another program's `EtherAudio.app` one folder below `/Applications` is kept), every running menu bar app (executable `.../EtherAudio.app/Contents/MacOS/EtherAudio`, any path, any user), the driver, the engine binary and any `etheraudiod` process, `uninstall.sh` and `ea-cleanup` in the support folder, `/usr/local/bin/etheraudio` when it is EtherAudio's, the receipts of both prefixes. preinstall runs it (`install-dev.sh` runs preinstall), in this order: boot out every EtherAudio launchd job and wait up to 10 s each; quit every menu bar app (SIGTERM, SIGKILL after 5 s) and wait; stop any `etheraudiod` still running (SIGTERM, SIGKILL after 10 s) and wait; remove the plists, the app and its copies, the driver, the engine, the uninstallers, the command-line tool; rotate `etheraudiod.log` to `.1` (5 kept); forget every EtherAudio receipt except `org.fnlm.etheraudio.pkg`. `config.json`, `config.json.v1-backup*`, `config.json.bad-*` and `network-state.json` are never touched, and every removal goes through one allow-list of those paths; a path where a folder on the way is a symbolic link (a user's `Library` or `LaunchAgents`, `EtherAudio.localized`, a folder in `/Applications`) is not removed but logged as a warning, and the removal runs inside the checked folder (`ea_real_dir`, `cd -P`), so root never follows a link out of the list (postinstall moves a misplaced app the same way). Before any of this, preinstall stops the install (exit 1, nothing changed, "error: ... belongs to another program" in the log) when a bundle whose id is not EtherAudio's is at `/Applications/EtherAudio.app` or at the driver path, because the package replaces whatever bundle is there; `install-dev.sh` stops the same way. A symbolic link at either path is removed by the cleanup whatever it points to (what it points to stays), so the payload never goes through it. A hand-built `/usr/local/bin/etheraudio` is not removed by the cleanup, and the install puts EtherAudio's in its place (logged); an uninstall keeps it. Idempotent, safe under `set -e`, every path quoted, every action logged with a timestamp to stdout (the installer's `/var/log/install.log`) and appended to `/Library/Logs/EtherAudio/install.log` (moved to `install.log.1` past 1 MB). On a target volume other than the running system only files and receipts are handled. Tests: `tests/test-cleanup.sh`, `tests/test-upgrade.sh` (sandboxed: paths moved into a temporary folder, `launchctl`, `ps`, `kill`, `pkgutil` and the rest replaced by stand-ins), `tests/test-pkg-info.sh`.
- Why (field report, 0.0.2-alpha.5 installed with the disk image over an alpha.4 test build with the old identifiers): PackageKit logged "Ignoring on-disk component at /Applications/EtherAudio.app since identifier (church.thebarn.etheraudio.app) does not match package (org.fnlm.etheraudio.app)" and "Applications/EtherAudio.app relocated to Applications/EtherAudio.localized/EtherAudio.app" before preinstall ran, because `pkgbuild --analyze` had marked the app `BundleHasStrictIdentifier` (`man pkgbuild`: "Require identical bundle identifiers at install path?"); `BundleIsRelocatable` was already false. preinstall then removed the old app, so `/Applications` had none, postinstall did not launch the app, and opening EtherAudio by name started an alpha.4 test copy kept outside `/Applications`.
- postinstall: fixes permissions; if the new app is not at `/Applications/EtherAudio.app` but at `EtherAudio.localized` or another receipt-listed copy, moves it there (or removes the copy when `/Applications` already has the new app); removes any other EtherAudio plist and receipt that came back; boots out every EtherAudio launchd job and stops any `etheraudiod` still running, `launchctl bootstrap system <plist>`, `killall coreaudiod` (not `launchctl kickstart`, blocked since macOS 14.4); then checks and logs ("check:" lines): exactly one `etheraudiod`, at the installed path, the pid launchd reports for `org.fnlm.etheraudio.engine`; no other EtherAudio launchd job (system and gui domains) and no other EtherAudio plist; the app at `/Applications/EtherAudio.app` with bundle id `org.fnlm.etheraudio.app` and this version (`ea-version`, or `EA_EXPECTED_VERSION` from `install-dev.sh`); no copy left where installers put one; no EtherAudio receipt but `org.fnlm.etheraudio.pkg` (written after postinstall). Copies of the app that Spotlight finds elsewhere (not in the Trash or `*.noindex`) are named in the log, not removed; so are (*0.0.2-alpha.6*) the EtherAudio apps that Launch Services (the per-user list macOS uses to open an app by name) knows for the console user outside `/Applications/EtherAudio.app` and the Trash, still on disk, each copy named once ("note: macOS knows another copy of EtherAudio ... at ..."). Launch Services is only read: `launchctl asuser <uid> sudo -u <user> lsregister -dump`, the records whose `identifier` is an EtherAudio app id; root cannot edit a user's list. Finally it quits any menu bar app still running and launches the installed one for the console user. launchd keeps an "enabled" override for the old label (`launchctl print-disabled system`); no `launchctl` command deletes one and the entry does nothing without a plist, so it is left. The engine migrates a 0.0.1 config on its first start (7.2).
- `install-dev.sh`: same result without a pkg (sudo), for test builds (no quarantine flag): runs preinstall, installs the staged files (`ea-cleanup` too), runs postinstall with the staged app's version.
- Launch Services (*0.0.2-alpha.6*): only `/Applications/EtherAudio.app` may be on the list macOS uses to open an app by name (a test copy left on the Desktop was opened instead of the installed app during a real upgrade). `build-app.sh`, `build.sh` and `install-dev.sh` run `lsregister -u` (`/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister`) on every EtherAudio.app they make anywhere but `/Applications/EtherAudio.app`, right after making it (`ls_forget`; `build-app.sh` and `build.sh` again after signing). The tests make app bundles only in temporary folders, which they delete at the end after `lsregister -u` on every bundle in them (`tests/bundles.sh`, `remove_test_dir`); `tests/run-all.sh` fails when the tests left a new EtherAudio.app on disk outside temporary folders or a new one that Launch Services knows. Tests: `tests/test-launch-services.sh`, `tests/test-cleanup.sh`, `tests/test-app-build.sh`.
- Upgrade over a build before the identifier rename (section 2; old prefix `church.thebarn.etheraudio`), by installing the new pkg (or `install-dev.sh`) over it:
  1. preinstall (the clean slate above) boots out the new label and the old label `church.thebarn.etheraudio.engine` when loaded (waiting up to 10 s each), quits every menu bar app, deletes `/Library/LaunchDaemons/church.thebarn.etheraudio.engine.plist` (the payload does not replace it, it has another name), removes the driver bundle and the app (old or new bundle id, and a copy in `EtherAudio.localized`), so no file of the old bundle merges into the new one, and forgets every `church.thebarn.etheraudio.*` receipt.
  2. The payload lays down the new driver, app, engine, CLI and `org.fnlm.etheraudio.engine.plist` at the same paths. `/Library/Application Support/EtherAudio` (`config.json`, `network-state.json`, the `config.json.v1-backup*` and `config.json.bad-*` files) is never touched, so routes, sends, presets and channel counts survive.
  3. postinstall deletes the old plist again if present, forgets any `church.thebarn.etheraudio.*` receipt left (`pkgutil --volume <target> --forget`), boots out the old label again if it is still loaded, and only then bootstraps the new plist; then restarts coreaudiod, checks and launches the app as above. Installing onto another volume does the file steps only.
  4. The app, on its first launch under the new bundle id (`LegacyMigration.swift`, once, recorded by `LegacyDataMigrated` in the new domain): copies every key of the old defaults domain `church.thebarn.etheraudio.app` that the new domain lacks (routing window frame and anything else AppKit stored); translates Open at Login (a recorded `LoginItemRegisteredPath` means it was on, so nothing is copied and the launch policy registers the new id; `LoginItemDefaultApplied` without a path means the user turned it off, so the flag is copied and it stays off); copies `~/Library/WebKit/church.thebarn.etheraudio.app` (the routing page's `localStorage`, which devices are collapsed) to the new id's folder when that does not exist. The old domain and folder are left for an older build; `uninstall.sh --purge` deletes them.
  5. Login items: macOS keeps login items and background items per bundle id (Background Task Management). No public API lets the new app remove the registration of the old id, and root cannot change another user's login items. The old daemon's "Allow in the Background" item goes when its plist is deleted. An old "Open at Login" entry named EtherAudio may stay in System Settings > General > Login Items next to the new one; it was not observed whether macOS still starts the app through it (FIRST-MAC-TEST A2b, the upgrade check). If it does, the second copy quits at once without opening the routing window (`SingleInstancePolicy.shouldShowRunningCopy`: a launch with `keyAELaunchedAsLogInItem` stays quiet). The one manual step, when two EtherAudio entries are listed: remove both with the minus button, then turn on Open at Login in the EtherAudio menu.
  6. Core Audio keeps the driver's stored settings per plug-in bundle id (`Plug-In.<bundle id>` in coreaudiod's settings), so the new driver starts with the defaults of 9.4 (64 x 64) until the engine sends the configured counts, which causes one configuration change at the first start after the upgrade. Settings that Core Audio and apps keep per device UID (selected device, the Mac's default output, Audio MIDI Setup's speaker setup) do not carry over: choose EtherAudio again.
  7. Going back (downgrade) is not handled by any script: a pkg or `install-dev.sh` from before the rename boots out and bootstraps only `church.thebarn.etheraudio.engine`, so installed over this version it leaves `org.fnlm.etheraudio.engine` running next to the old daemon (both `RunAtLoad` and `KeepAlive`, same `config.json`, same API and AES67 ports, both loaded again at every boot), and the old `uninstall.sh` does not know the new label. The old scripts cannot change, so the documented way back (disk image Read Me, packaging README, FIRST-MAC-TEST A2b) is: run this version's uninstaller without `--purge` (it removes both names and keeps the settings), then install the older pkg; afterwards `pgrep -l etheraudiod` lists one process.
- `uninstall.sh`: removes with the same inventory as an install (`ea-cleanup --uninstall` semantics: every launchd job, menu bar app and `etheraudiod`, the app and its copies, driver, engine, plists, command-line tool when it is EtherAudio's, every EtherAudio receipt), so it also removes what a build before the identifier rename left (old label booted out, old plist, `church.thebarn.etheraudio.*` receipts, a CLI signed `church.thebarn.etheraudio.cli` or listed in the old receipt, and with `--purge` the defaults domains and `~/Library/WebKit`, `Caches` and `HTTPStorages` folders of both app bundle ids for the console user). It finds `ea-cleanup` next to itself (installed copy, disk image `.bundled/`) or in `scripts/` (repository), and keeps both copies when it keeps settings or logs. The disk image's `Uninstall EtherAudio.command` treats the old plist or receipt or a `.localized` copy as installed and uses an installed uninstaller only when it uses `ea-cleanup` (has it next to it); otherwise its own copy. It removes all installed files (`/usr/local/bin/etheraudio` only when its signature identifier is `org.fnlm.etheraudio.cli`, or it has no readable signature and the pkg receipt lists it; a file signed with another identifier, such as a copy built by hand (the linker signs it as `etheraudio-<hash>`), is kept even when the receipt lists the path; never the folder; config backups included only with `--purge`, as today for the config; without `--purge` its own installed copy stays while config or logs are kept, so `--purge` can delete them later; `network-state.json`, the engine's cache of a querier heard on the network (7.9), is always removed, never kept), boots out the daemon, restarts coreaudiod (not when only kept config and logs were found).
- launchd plist: unchanged (`RunAtLoad`, `KeepAlive`, `ThrottleInterval` 5, `ProcessType = Interactive`, `MachServices`, stdout/stderr to the log path, `ProgramArguments` = engine path + `--config` path).
- docs/FIRST-MAC-TEST.md gets a 0.0.2 section with the checks of 13.9. docs/BUILDING-macOS.md documents the new build steps (icons), `EA_WARNINGS_AS_ERRORS`, and that a channel-count change needs no reinstall.
- Installer background (`productbuild --resources`, a `background` entry in the distribution file, bottom left, light and dark): `background.tiff`, made by `tiffutil -cathidpicheck` from the `icon_128x128.png` and `icon_128x128@2x.png` members of the staged app's `AppIcon.icns` (`iconutil -c iconset`), so it is the rounded icon actool made. The disk image's volume icon is the same `AppIcon.icns` (`make-dmg.sh --icon`).

## 12. Web UI

Served by the engine at `http://127.0.0.1:47800/`, shown in the app window and in browsers. Dependency-free (no frameworks, no CDN, no web fonts), embedded in the engine binary. Budget: `index.html + app.js + matrix.js + style.css` at most 205,000 bytes uncompressed (test 13.8; 200,000 before 0.0.2-alpha.5, raised for its network protection cards and banner); the served `brand/` files (7.8 list) at most 100,000 bytes more. Works in the app's WKWebView (macOS 15+ Safari engine) and current Chrome/Firefox/Safari. Text sizes in rem; the layout works from a 640 x 400 window to full screen. The UI renders lists in the order the API returns them and never re-sorts sources or hosts.

### 12.1 Structure

- Header (a Midnight brand band in light and dark mode, 12.9): logo slot (`<a class="brand" href="#receive"><img class="brand-symbol" src="/brand/symbol-32.png" srcset="/brand/symbol-64.png 2x" alt="" width="32" height="32"><img class="brand-wordmark" src="/brand/wordmark.svg" alt="EtherAudio" height="40"></a>`; below 720 px window width the wordmark is hidden and the symbol gets `alt="EtherAudio"`), "on {device_name}", status pills (Clock, Audio device, Network) with plain words ("Clock: locked to Dante leader"; *0.0.2-alpha.6* "Clock: locked to network leader, no delay measurement", amber, when `clock.lock_state` is `locked_without_delay`; "Audio device: in use, 64 out / 64 in", "Network: en0 192.168.1.20"), a padlock button showing the lock state ("Routing unlocked" / "Routing locked", toggles `PUT /api/v1/lock`), and banners for engine unreachable, interface warning, Wi-Fi in use ("This Mac sends and receives audio over Wi-Fi. Use a wired connection for more than a few channels."), node-id conflict, clock warnings (`b-clock`: the `clock.warnings` sentences of 7.8 as text, shown while there are any, for example "PTP is off: UDP port 319 is in use by another program (Dante Virtual Soundcard?). …"), network check warnings (`b-net`, *0.0.2-alpha.5*: the `network_check.warnings` sentences of 7.8 as text, shown while there are any; they also turn the Network pill amber and are added to its tooltip), restart in progress ("EtherAudio is restarting to change the channel count. This takes a few seconds."), and device not in sync (with the hint to use "Restart Core Audio" in the menu bar app).
- Tabs (`role="tablist"`, URL hash): **Receive into this Mac** (`#receive`, default), **Send from this Mac** (`#send`), **Presets** (`#presets`), **Settings** (`#settings`), **Status** (`#status`). Arrow keys move between tabs.
- Polling: `/api/v1/matrix` and `/api/v1/status` every 1 s (skip redraw when `revision` is unchanged), `/api/v1/meters` every 200 ms only for visible meters, `/api/v1/sends` on the Send tab every 2 s. Mutations update the screen from the response immediately, and send `if_revision` = the last `config_revision` seen; on 409 for a revision mismatch the UI reloads the matrix and shows the message in a toast; on 423 it shows the lock message and reloads the lock state.
- While locked, the matrix and the Send tab are read-only: cells are not activatable (`aria-disabled="true"` on the cell buttons), editing buttons are disabled, and a bar above the grid says "Routing is locked. [Unlock]".

### 12.2 Receive tab: the matrix

Layout (Dante Controller convention, so Dante users feel at home): **columns are network sources (who sends), rows are this Mac's inputs (who receives)**.

- Toolbar: search box (placeholder "Search channels, sources or devices", `/` focuses it), a device chip row ("Show: All · This Mac · stage-mac · Yamaha CL5 (FOH) · …", single choice, in API host order, scrolls horizontally), toggles "Only routed inputs", "Only sources in use" and "Show this Mac's own sends" (on by default), buttons "Route 1:1…", "Clear…", "Undo", and a compact legend.
- Column header, three levels, sticky at the top: device (host label with a pencil to rename it, `PATCH /api/v1/hosts/{key}`; a clock badge: "Same clock" check or "Different clock" warning with tooltip, nothing for unknown; a warning icon with the host `warning` as tooltip), then source (display name, with badges "Waiting for source" when not present, "Added by SDP" for manual, and a menu button), then channels. Channel headers use vertical text (`writing-mode: vertical-rl` with a 180 degree rotation so it reads bottom to top), at most 7.5rem tall, showing "3 Snare" (number, then label; empty places "3 (empty)"), cut with an ellipsis, the full text in `title` and in the accessible name. Device and source headers have collapse/expand buttons (`aria-expanded`). A collapsed source is one column; a collapsed device is one column.
- Collapse defaults: state is kept in `localStorage` (key `ea.collapsed`, a map from host key or source key to true/false). Without a stored state: if all sources together have at most 64 channels, everything is expanded; otherwise devices that carry at least one route to this Mac are expanded and the others collapsed. A device seen for the first time follows the same rule (collapsed when the total is above 64 and it carries no route).
- Row header, sticky at the left: "In 9", the input name (click the pencil or double-click to rename, Enter saves, Escape cancels; `PUT /api/v1/channel-names`), a small level meter, and the current source as a button ("Band 3 Snare", or "Choose source" when not routed). The button opens the *source picker* for that input: a dialog with a search field and a list (`role="listbox"`) of every source channel grouped by device and source ("stage-mac / Band / 3 Snare"), plus "No source"; Enter or a click routes and closes. This works the same for keyboard, screen reader and mouse users and is the quickest way to reach a channel far to the right.
- Cells: each cell is `role="gridcell"` containing one `<button>` with `aria-pressed` (true when routed) and an `aria-label` ("Input 9 FOH L, Band channel 3 Snare, routed, receiving"). A cell (input r, source channel c) shows the route state when r is routed from c: receiving = filled check mark; connecting = check mark with a spinner ring; out of time = check mark with an exclamation mark in a circle, tooltip with the route's `error` text ("Receive buffer too small for this source (needs at least 3 ms)."); waiting = hollow check mark with a clock icon and the tooltip "Waiting for source: Band on stage-mac (last seen 3 min ago)"; no audio = check mark with a warning triangle, tooltip "Connected but no audio is arriving. Check the network."; error = red cross, tooltip with the error. A route `warning` adds a small dot and the text to the tooltip. States never rely on colour alone. In a row that is routed, the other cells show a faint dash so the user sees the input is taken. A collapsed column's cell shows a dot (all its routes fine) or the worst state icon when any channel of the group feeds that row; it reads "3 inputs from Band" to screen readers.
- Click an empty cell: route that source channel to that input (replacing the input's previous source). Click a routed cell: clear that input. Both apply at once (`POST /api/v1/routes/batch`), the live region announces the result ("Input 9 now receives Band channel 1 Kick"), and Undo can revert.
- Shift+click a cell (r, c), or Shift+Enter on it: route 1:1 from there (`map` op): channel c → input r, c+1 → r+1, … until the source's channels or the inputs run out. If the inputs run out first, the live region and a toast say so from the result's `notes` ("Routed 32 of 64 channels: this Mac has only 64 inputs."). (Shift+click in the Send tab's output picker selects a range; that is a different place with its own hint text.)
- Drag: press on a cell and move. Nothing happens until the pointer has moved 4 CSS px (below that it is a click). Then the drag follows the pointer by whole cells from the start cell (r0, c0), with a live preview and a text line under the toolbar:
  - down and right (at least one row and one column): a diagonal 1:1 of length max(rows, columns) + 1, clipped at the end of the start source (a drag never spans sources) and at the last input. Preview "Band 1-8 to inputs 9-16".
  - straight down (rows ≥ 1, less than one column sideways): fan-out of channel c0 to inputs r0..r. Preview "Band 1 Kick to inputs 9-14".
  - up, left, or sideways only: no action ("Release to cancel").
  - Release applies; Escape cancels. Near an edge of the grid viewport (within 32 px) the grid scrolls in that direction at (32 − distance) / 32 × 24 px per animation frame, so long drags work in the virtualized grid. Drags cannot start on collapsed columns.
- Click a collapsed source cell: popover "Route Band 1-16 to inputs 9-24?" [Route] [Cancel] (`map`). Click a collapsed device cell: popover listing the plan from a `map_host` dry computation done in the UI from the matrix data in API order ("CL5 : 1 to inputs 1-8, CL5 : 2 to inputs 9-16, CL5 : 3 to inputs 17-24, CL5 : 4 to inputs 25-32") [Route] [Cancel] (`map_host`).
- Any action that replaces or removes more than one existing route asks first: "This replaces 5 existing routes." [Continue] [Cancel]. Single-cell actions never ask.
- "Route 1:1…" dialog: sources (a checklist grouped by device, several can be ticked; ticking a device ticks its sources), first input (default the lowest unrouted input), and for a single source also first channel (default 1) and count (default all); live preview text ("CL5 : 1 to inputs 1-8, CL5 : 2 to inputs 9-16 … replaces 2 routes"; truncation stated). Several sources are sent as one `map_host` op with `sources` listed (same host) or as consecutive `map` ops (mixed hosts) in one batch. "Clear…" dialog: "Inputs from … to …", "All inputs from a source", "All routes" (the last confirms with "Clear all 48 routes?").
- Undo: up to 20 entries for this page; each entry is the inverse ops built from the mutation's `before` (7.5). "Undo" and Cmd/Ctrl+Z (only while focus is not in a text field, `input`, `textarea` or `contenteditable`) send them with `if_revision` = the revision returned by that mutation; on 409 the entry is dropped and a toast says "Routing was changed somewhere else, so Undo is not available."
- Search filters columns (source, device, channel label) and rows (input number or name) case-insensitively; matched channels' groups expand temporarily; "No matches" text when nothing matches. "Only sources in use" hides sources with no route to this Mac. The device chips show one device (or all).
- Layout stability: a matrix update that changes the column set or order, the row set, or collapse state is held back while the pointer is over the grid, a drag is in progress, a popover or dialog is open, or keyboard focus is in the grid; a chip "New sources available. Update" appears instead, and the update is applied when the user clicks it or 2 s after none of these conditions holds. Updates that only change states, labels or meters apply at once. Focus is kept by identity (input, source key, channel), not by position.
- Empty state (no sources): "No network sources yet. Sources appear here when other EtherAudio Macs, or Dante and AES67 devices, announce audio on this network. Check that this Mac is on the audio network. Dante devices must have AES67 turned on and an AES67 multicast flow created in Dante Controller (see the routing guide)." and a link "Add a source from an SDP file" (opens a dialog that pastes SDP text, `POST /api/v1/sources`).
- Source menu (button on the source header): "Route 1:1 from input…", "Rename (label)", "Name channels…" (a dialog with one text field per channel, prefilled with the current label, the sender's label as placeholder; `PATCH /api/v1/sources/{key}` with `channel_labels`), "Forget source" (only remembered, not local: "Forget Band? Its 16 routes are removed."), "Show details" (addresses, packet time, minimum receive buffer, clock leader, SDP). The channel header also has the pencil to edit one channel label.
- Performance: rows and columns are virtualized (only visible cells plus a margin of 8 are in the DOM), so 256 inputs x 1,024 source channels scroll smoothly; a full redraw of the visible part takes under 50 ms on an M1 (test 13.8 measures under 200 ms in headless Chromium).

### 12.3 Send tab

- One card per send: name (rename inline), an on/off switch ("Sending" / "Off"), summary "Outputs 1-32 · 32 channels · 4 network streams · about 38.6 Mbit/s", the streams table (name, the outputs it carries in words ("Outputs 1-2, 4-8; place 3 silent"), address:port, status: Sending / Error / Warning text), and buttons "Edit channels", "Advanced", "Delete" (confirm: "Delete Stage Mix? Receivers lose these 32 channels." plus "3 routes on this Mac use it and are removed." when the send has local routes). Above the cards: "Total sent from this Mac: about 48.2 Mbit/s".
- "New send" dialog: Name (default: `device_name` for the first send, else "Send N" with the smallest N not used as a name); channel picker: the Mac's outputs as a grid of toggle buttons (number, name, live meter; click toggles, Shift+click selects a range, keyboard: arrows and Space), a text field accepting "1-32, 40" kept in sync with the grid, quick buttons "1-8", "1-16", "1-32", "1-64", "All", "None"; preview: "Sent as 4 network streams: Stage Mix 1-8, Stage Mix 9-16, Stage Mix 17-24, Stage Mix 25-32 (about 38.6 Mbit/s)" and the note "Dante and AES67 devices receive at most 8 channels per stream, so EtherAudio splits sends automatically." Create. A 409 with `confirm` shows the API message in a dialog [Send anyway] [Cancel] and resends with `confirm: true`.
- "Edit channels": the same picker with the current selection. Added outputs always go at the end ("New channels are added at the end, so everything already being received stays where it is"). Removed outputs become silent places ("so the other channels do not move"). The preview lists every place whose content changes ("Place 3 (Stage Mix 1-8 channel 3): Output 3 becomes silent", "Place 33 (new stream Stage Mix 33-40): Output 40"). Empty places are listed under "Empty places" with a "Fill…" button each, which asks "Put Output N in empty place 5? Devices receiving Stage Mix 1-8 channel 5 will hear it." and sends `place`.
- "Advanced": channels per stream (1-8, warns that receivers of later streams may need re-routing), "Tidy up" (compact, same warning), per-stream name, address and port.
- Output names can be edited in the picker (pencil per output) and appear on receivers as channel labels.

### 12.4 Presets tab

A list of presets (name, saved date, route count) with "Load…", "Replace with current routing", "Delete", and a "Save current routing as…" button. "Load…" shows the dry-run result ("12 routes change, 3 are removed, 2 sources are missing: Band (stage-mac), CL5 : 3") with [Load] [Cancel]. Loading is undoable like any route change.

### 12.5 Settings tab

- Name of this Mac on the network (`device_name`), with the note "Other Macs show your sends under this name."
- Device channels: two number fields (Outputs, Inputs, 1-256) with the presets of 10, [Apply]; confirmation as in 10; 409 handled with the conflicts list and "Remove them and apply". While restarting a banner shows progress, and when done "The audio device now has N outputs and M inputs."
- Receive buffer: number field in ms (0.25-100, step 0.25) plus preset buttons 3, 5, 10, 20, 50, [Apply], the note "Larger survives a busier network; smaller cuts delay. EtherAudio and Dante sources need at least 3 ms. Changing it interrupts audio for a moment.", a warning under 3 ms, and the latency apps see ("Apps see 6.0 ms input and 6.0 ms output delay, plus their own buffer.").
- Delay at the receiving device (`playout_latency_ms`, 0-100, step 0.25): "Set this to the latency of the device that plays this Mac's audio (for another EtherAudio Mac: its receive buffer; for a Dante device: its latency setting), so apps can line up audio and video."
- Lock routing (switch, same as the header padlock).
- Network interface and clock (as 0.0.1; the "Always lead" option reads "Always lead (only when every device is EtherAudio)"; the clock facts add the leader address and one "Warning" line per `clock.warnings` entry, and a clock warning turns the header clock pill amber and shows the clock warning banner of 12.1), channel names tables (inputs and outputs, editable), sources added by SDP (list with Forget).
- Network protection (*0.0.2-alpha.5*, 7.9): "Priority markings" select (AES67 (default) / Dante / Dante, clock events CS7), "Backup IGMP querier" select (Automatic (when the network has none) / Always / Off), a switch "Keep multicast subscriptions alive" (`igmp_refresh`), [Save], and the note "Leave this at AES67 unless your switch is set up for Dante. Dante devices with current firmware use the AES67 markings in AES67 mode. The Dante settings mark audio DSCP 46, for a switch that gives DSCP 46 top priority. The querier and the refresh keep multicast audio flowing through switches that have IGMP snooping but no querier. Applied at once." Saving sends `PUT /api/v1/network` with the three values (allowed while routing is locked) and shows an error as text under the card.
- EtherAudio identity: node id shown under "Advanced", with "Make a new identity…" (confirm: "Other Macs will see this Mac's sends as new sources and their routes to this Mac must be set up again. Do this only on a Mac that was copied from another one."); shown prominently when `node_id_conflict` is set.

### 12.6 Status tab

The 0.0.1 channel map and meters (sized to the counts) and counter tables: per send stream (packets, underruns, start silence, skipped, send errors, bandwidth), per received stream (packets, written, lost, late, early, malformed, ignored = foreign, state, "stale" marker; the state cell shows "Error: …" or else "Warning: …" when the stream has one, for example the "partly late" warning of 7.6, as the send table does), with short explanations ("Underruns: gaps while playing. Start silence: normal when playback starts. Late or early: audio that arrived out of time, usually a clock problem or a receive buffer that is too small. Ignored: packets from another sender on the same address.").

Network check card (*0.0.2-alpha.5*, 7.9), between the received streams and the Engine facts: `GET /api/v1/network` every 5 s while the Status tab shows. Facts: Adapter (interface name, kind, USB vendor, product and USB speed), Link ("1 Gbit/s, full duplex, MTU 1500", or "down", "speed not reported"), Querier and Refresh (the engine's `text`), Markings ("AES67 (default), audio DSCP 34, clock DSCP 46"; with `dante_cs7` "clock DSCP 56 (timing messages) and 46 (others)"), Firewall ("off", "on, allows EtherAudio", "on, blocks EtherAudio", "blocks all incoming connections", "unknown"). Then every finding in the engine's order (worst first): "Problem", "Warning", "Note" or "OK" (problem and warning in the bad and warn colours) and the title followed by the fix, as text.

### 12.7 Accessibility (WCAG 2.1 AA)

- The matrix is `role="grid"` with `aria-rowcount`/`aria-colcount` (virtualized) and `aria-rowindex`/`aria-colindex` on rendered rows and cells; each cell is a `gridcell` with one `<button aria-pressed>` (no `aria-pressed` or `aria-selected` on the gridcell itself); a roving tabindex on the buttons. Column headers are `columnheader`, row headers `rowheader`.
- Keyboard: arrows move, Home/End to row ends, Ctrl+Home/End to corners, PageUp/PageDown by a screen, Space or Enter toggles, Shift+Enter routes 1:1 from the cell, Delete or Backspace clears the focused row's route, `-`/`+` collapse/expand the focused column's source, Cmd/Ctrl+Z undo (only outside text fields), Escape cancels drag or closes a dialog. Dialogs are `<dialog>` with focus kept inside and returned on close. The source picker of each row header is the non-grid way to route.
- A polite live region announces route changes, truncation notes and errors. Visible focus ring (3:1 against neighbours). Text contrast at least 4.5:1, icons and cell borders at least 3:1, in light and dark (`prefers-color-scheme`). `prefers-reduced-motion` disables spinners' motion. Hit targets at least 24 x 24 CSS px (cells are 28 px).

### 12.8 Words

Plain labels everywhere: "Send from this Mac", "Receive into this Mac", "Input", "Output", "Source", "Device", "Place", "Waiting for source", "No audio arriving", "Out of time", "Presets", "Lock routing". Technical terms (multicast, SDP, AES67, PTP) only under "Advanced" and "Show details", and in the Dante hints. No em dashes.

### 12.9 Brand

The icon package is `EtherAudio-Icon-Package/` (section 2; in 0.0.2-alpha.5 it replaced the first brand kit, `EtherAudio-Brand-Kit/`, which is removed), and `EtherAudio-Icon-Package/brand-guide.md` is the authority on where each asset appears in the app. The icon is two layers: the transparent braid `braided-foreground.png` over a midnight background. `EtherAudio.icon` is the Icon Composer file (the braid layer over an automatic gradient fill from Midnight); `app-icon-1024.png` and `AppIcon.appiconset/` (finished PNGs from 16 to 1024 px, made by the designer) are the flattened full-bleed squares: no rounded tile and no margins, by design, because macOS (26 and later) or `actool` (for earlier systems) applies the shape. Icons come only from these files; builders never redraw, resize by hand, mask or regenerate them. Sizes and renderings that Apple's tools (`actool`, `iconutil`) make from them are allowed. `icon-background.png` and `braided-foreground.png` outside the `.icon` are source layers and are not read by the build. `wordmark.svg` is "Ether" in Ether white, "Audio" in the signal gradient, as SVG text in Avenir Next. `horizontal-lockup.svg` references `app-icon-1024.png` by relative `href`, which browsers do not load inside an SVG used as an image, so the UI does not use it. Rules from the guide that bind the builders: use the symbol alone for the app icon and small surfaces; the wordmark for the product name in larger UI and never narrower than 180 px (below that, the symbol alone); clear space of about one ribbon width; full colour on dark surfaces; on light surfaces put the mark on a deep Midnight tile.

Palette (from the guide): Midnight `#080B1D`, Ether white `#F5F7FF`, Signal teal `#36D8D2`, Signal blue `#238CFF`, Signal violet `#7776FF`, Signal magenta `#D45AF2`, Signal amber `#FFAB50`. Measured contrast: teal 11.1:1 and blue 5.8:1 on Midnight; blue 3.1:1 and violet 3.4:1 on Ether white (too low for text). So light mode uses darker derived tones for text-bearing accents.

Web UI (builder C):
- Colours are CSS custom properties in `style.css` (`--bg`, `--panel`, `--panel-2`, `--line`, `--fg`, `--fg-2`, `--fg-3`, `--accent`, `--accent-ink`, `--focus`, `--ok`, `--warn`, `--bad`, `--lead`, meter colours, `--brand-band` (header background), `--brand-band-fg`, `--brand-gradient`, `--brand-font`) with light and dark sets. `style.css` keeps neutral defaults; `/brand/brand.css`, loaded after it, sets the brand values:
  - dark: `--bg` Midnight `#080B1D`, `--panel` `#10152E`, `--fg` Ether white `#F5F7FF`, `--accent` teal `#36D8D2`, `--accent-ink` Midnight, `--focus` teal, `--warn` amber `#FFAB50`;
  - light: `--bg` Ether white, `--panel` `#FFFFFF`, `--fg` Midnight, `--accent` `#0A62D0` (derived dark signal blue, 5.4:1 on Ether white; white text on it 5.7:1), `--accent-ink` `#FFFFFF`, `--focus` `#5452E0` (derived violet), `--warn` `#9A5A00`;
  - both: `--brand-band` Midnight, `--brand-band-fg` Ether white, `--brand-gradient` `linear-gradient(90deg, #36D8D2 0%, #7776FF 48%, #D45AF2 76%, #FFAB50 100%)` used only as a 3 px rule under the header band (decoration, never information), `--brand-font` `"Avenir Next", Avenir, -apple-system, BlinkMacSystemFont, "Helvetica Neue", sans-serif` for headings and the header only (body text stays the system font). `--ok` and `--bad` stay semantic (green, red) with checked contrast.
- `/brand/wordmark.svg` = the package's `wordmark.svg` unchanged except: the empty `<rect>` and `role`/`aria-label` attributes may stay; no scripts or event attributes (13.8 checks). Shown 40 px tall in the header (about 185 px wide, above the 180 px minimum).
- `/brand/symbol-32.png`, `symbol-64.png`, `symbol-128.png`: byte-for-byte copies of the package's `AppIcon.appiconset/icon_32x32.png`, `icon_32x32@2x.png` and `icon_128x128.png`. They are full-bleed squares, so `brand.css` rounds `.brand-symbol` with `border-radius: 22.5%` (close to the macOS icon shape); the favicon stays square. Copied by `crates/ea-engine/ui/brand/make-brand.py` (Python 3, run by hand, committed together with its output; it also checks sizes and the alpha channel; the engine build does not run it). The 64 px file is also the favicon (`<link rel="icon" href="/brand/symbol-64.png" type="image/png">`).
- The engine embeds exactly the files listed in 7.8. When the icon package changes, only these files and `brand.css` change.

App and driver (builder D produces, builder A consumes the iconset read-only):
- App icon: with Xcode 26 or later, `build-app.sh` copies `EtherAudio.icon` unchanged to a temporary `AppIcon.icon` and runs `xcrun actool <tmp>/AppIcon.icon --compile <out> --app-icon AppIcon --standalone-icon-behavior all --platform macosx --minimum-deployment-target 15.0 --output-partial-info-plist <tmp>/partial.plist` (absolute paths: actool runs as a service). It puts `Assets.car` (layered icon, plus flattened renderings for macOS 15) and `AppIcon.icns` (all 10 sizes with the rounded tile, margins and shadow) into Resources and sets `CFBundleIconName` and `CFBundleIconFile` = `AppIcon` from the partial Info.plist. Without actool (command line tools only), or when actool fails (an Xcode older than 26 cannot read `.icon`), it prints a note and builds `AppIcon.icns` with `iconutil -c icns` from `AppIcon.appiconset/` (its file names already follow `iconutil`; only `Contents.json` is left out): a square with sharp corners, acceptable only for development builds. `ACTOOL` overrides the tool, `ACTOOL=none` forces the fallback. No committed copy of the icon exists under `macos/app`.
- README icon: `docs/images/app-icon-256.png`, the 256 px member (`icon_128x128@2x.png`) of the `AppIcon.icns` that `actool` makes, taken out unchanged with `iconutil -c iconset`. Markdown viewers cannot round an image with CSS and the package's PNGs are full-bleed squares, so the README shows Apple's rounded rendering instead (the brand guide: never present the full-bleed square as the app icon). Made by `macos/app/make-readme-icon.sh` (reuses `compile_icon` from `build-app.sh`; needs Xcode 26 or later and stops without it), run by hand when the icon package changes and committed. `macos/packaging/tests/test-app-build.sh` checks that the committed file is byte for byte what actool makes now; `test_icons.py` checks its size, rounded (transparent) corners and that README.md shows it.
- `macos/app/Resources/StatusIconTemplate.png` (18 x 18) and `StatusIconTemplate@2x.png` (36 x 36): a template image (black with alpha only) of the braid: a lemniscate (figure eight lying down) drawn as two crossing ribbons with a gap at the crossing to suggest over-under, stroke 1.6 pt, generated from its parametric curve by `macos/app/Resources/make-icons.py` (Pillow); both committed. Until it exists the app falls back to the SF Symbol `infinity` (brand guide), not `waveform`.
- Driver: `DeviceIcon.icns` (9.1), shown by Audio MIDI Setup for the EtherAudio device: the driver's CMake runs `cmake/make-device-icon.cmake`, which runs the same `actool` command (found with `xcrun --find actool` at configure time, cache variable `EA_ACTOOL`) and keeps the generated `.icns`, the same file as the app's `AppIcon.icns`; without actool it uses `iconutil` on `AppIcon.appiconset` and prints a note. CMake needs no Xcode.

## 13. Tests

Every part ships with tests; nothing merges with a failing test. "Linux" tests run in the container (`cargo test`, `ctest`, `run-tests.sh`, Node/Playwright); "Mac" checks are done by the owner and listed in FIRST-MAC-TEST.md. The owner of each test is the builder who owns its file (14).

### 13.1 ea-core (A)
- shm v2: every header offset of section 3 (new ones included: 228..256), constants, `rec_ring_offset`/`total_size` for the five table rows, validation rejects counts 0 and 257, wrong rec offset, wrong total, mapping smaller than total, version 1; rings of P and R channels do not overlap and end at total_size; the C header and Rust constants agree (extended `play_constants_match_c_header`). `init_header` with (1,1), (64,64), (256,256), writing 228/232/236 before magic.
- l24: `encode_l24_from_ring_slots` with −1 slots and ring wrap; `decode_to_ring_mapped` with fan-out (one channel to three inputs), skipped channels, L16 and L24, wrap; both allocation-free (no Vec in the functions).
- SDP: exact text of a generated stream with all five EtherAudio lines and with labels/unused omitted; the group line has the form `{send_id} {part} {first}`; labels percent-encoding round trip (`|`, `%`, control characters, multi-byte UTF-8); malformed EtherAudio lines yield `ea: None` or empty labels/unused without failing the parse; `frames_per_packet()` from framecount and from ptime (1, 0.125, 0.333 ms); Dante-style `i=2 channels: TxChan 0, TxChan 1` gives two labels, a count mismatch or free text gives none; a Dante-style SDP and every 0.0.1 parser test still pass unchanged.
- Mach: request/reply layout tests unchanged; BAD_VERSION for proto_version 1.
- PTP (`tests/ptp_sim.rs`, `ptp::port` unit tests): a two-step leader at +10 ppm that never answers Delay_Req: lock within 10 s, then no step and no loss of lock over 10 simulated minutes, rate within 1 ppm, `delay_missing`, about 1 Delay_Req per second; Delay_Resp 200 ms late: path delay learned within 30 µs, nothing unmatched; one answer in 8: locks and learns the delay; answers 9 s late: counted unmatched, still locked; one Delay_Req per second while the interval is unspecified; holdover after losing a +40 ppm leader with ±50 µs jitter: under 0.5 ms drift in 100 s (four seeds); Sync timeout reported without lock and with no Sync at all; leader mode reports a better foreign master, not a worse one, and clears on timeout; an unknown Delay_Resp sequence id is counted. *New in 0.0.2-alpha.6* (IEEE 1588-2008 audit, 6 and 6.1): golden byte vectors for Announce, two-step Sync, Follow_Up, Delay_Req and Delay_Resp with EtherAudio's defaults and with the AES67 defaults (Announce logMessageInterval 0x00 or 0x01, Delay_Resp 0xFD or 0x00), each parsed back byte for byte; a BMCA table test with a row for every Figure 27 attribute and every Figure 28 branch (ERROR-1, ERROR-2 included); a qualification table (one Announce, two in the window, two outside it, the same sequenceId twice, an older id, rollover 65535 to 0, a counter restart, 2 s intervals); a duplicate or older Announce never overwrites the stored dataset; an alternateMasterFlag Announce never makes a parent; minorVersionPTP 1, 2 and 15 accepted, PTPv1 rejected, 2.0 always sent; "too big" correctionField in a one-step Sync, a two-step Sync, a Follow_Up and a Delay_Resp is ignored and five in a row never step; messages on the wrong UDP port are dropped; ARB timescale continuity (port test and `ptp_timescale_continuity_after_arb_master` in ptp_sim: free-run leads with 0x000C and offset 37, after an ARB master with flags 0 and offset 0, no step back); profile ranges and the configured announceReceiptTimeout; `clock::choose_clock_identity` and the engine test `clock_identity_without_mac_is_saved_and_reused` (two starts with no MAC give the same identity, logged as non-standard). Delay_Req timing (audit F1, `ptp::port` tests `delay_req_*`, run event by event at the port's own deadlines): over 10,000 requests every interval is within 0..2^(L+1) s, the mean within 2 % of 2^L (3.5 standard deviations of the sample mean) and each quarter of the range holds a quarter of the draws, for L = −3, 0 and 2; with logSyncInterval −4 and L = 0 the mean is 1 s and the time from the latest Sync is spread evenly over the sync interval (8 bins, each 9 to 16 %); a master asking for L = −7 gets a mean of 125 ms and never more than 16 in 1 s; one identity draws the same sequence, two identities different ones; no request while Syncs are missing, and they resume; in ptp_sim (`ptp_two_followers_do_not_send_delay_req_together`) two followers of one leader send in the same millisecond less than 1 time in 20 and less than 1 request in 10 goes within 2 ms of a Sync (the 0.0.2-alpha.5 pacing: 480 of 480 together); the simulator's request counts are checked against the mean with bounds of about 3.5 standard deviations; `ptp_path_delay_noise_with_random_delay_req` (the setup of the tracking test, 4 seeds, 120 s, ±20 µs jitter): path delay mean within 2 µs of 250 µs, standard deviation under 5.5 µs and clock error rms under 12.3 µs (scaling the request's host interval by the servo's output gave 6.3 µs and 12.4 µs). Beyond the standard: a slow Sync `send_to` (300 µs against a usual 5 µs) still gets its Follow_Up (9.5.10), carrying the middle of the send, and is counted in `tx_sync_slow`, 40 µs and usual sends carry the time after the send, the first send only teaches, a host where every send is slow is learned within 60 sends, every Sync has a Follow_Up; a slow Delay_Req send gives no path delay and its reply is not unmatched; `lock_state` from free-run and leader through acquiring, locked without delay, locked and holdover; management (`management_*`, requests laid out by hand as `pmc -4 -b 0` sends them): GET DEFAULT_DATA_SET answered byte for byte, clockClass 255 with slaveOnly in `follower` mode (DEFAULT and PARENT naming our own clock) and the configured 248 in `auto`, NULL_MANAGEMENT, CURRENT, PARENT, TIME_PROPERTIES, PORT and CLOCK_DESCRIPTION fields as leader and follower; SET PRIORITY1, SET DOMAIN, SET of a data set, COMMAND ENABLE_PORT and DISABLE_PORT, GET PRIORITY1, an unknown id and a GET with data refused with NOT_SUPPORTED, NO_SUCH_ID or WRONG_LENGTH (ACKNOWLEDGE for COMMAND); another clock, port or domain, RESPONSE, ACKNOWLEDGE, a reserved action and the event port not answered; config, role, epoch, parent, clock and counters unchanged; 16 replies at once, 16 more a second later. `ptp::mgmt` tests parse and re-serialize a pmc GET and check the reply fields of 15.4.1, the error TLV and truncation; `net` test `monotonic_rx_timestamps_on_the_host_clock` (macOS, loopback): `SO_TIMESTAMP_MONOTONIC` delivered, between the send and the read, finer than 1 µs and within 50 µs of the `SO_TIMESTAMP` fallback.

### 13.2 Config and migration (B)
- v1 → v2: the 0.0.1 default file (one tx stream) gives send `tx-1` named "{hostname}" with stream id `tx-1`, explicit part name "{hostname} 1-8", same dest/port, same `session_id_for`; adding outputs 9-16 to it gives part 2 named "{hostname} 9-16"; a stream named "foh-mac 9-16" gives send "foh-mac" (or "foh-mac 2" if taken); a blank-name tx stream gets the frozen computed name; `device_name` "EtherAudio" becomes the hostname; `next_send_seq` after `send-7` is 8.
- The owner's 0.0.1 loop config as fixture (TX `tx-1` outputs 1-8 on 239.69.x.1:5004, RX stream with that stream's own SDP on inputs 9-16): migrates to routes 9..16 from `ea-{node}-tx-1` channels 1..8, no remembered source.
- rx streams from another 0.0.1 sender become manual `aes67-` sources and routes; overlapping rx ranges (later wins, note); disabled rx stream (source kept, no routes); unparsable rx SDP dropped; backup file written once; loading the migrated file again changes nothing. `PUT /api/v1/config` with a v1 body migrates.
- v2 validation: one test per rule of 7.1 and 7.5 (counts, names, send name uniqueness, slots duplicates and range, trailing null, streams count and order, duplicate stream ids including retired ids, (dest, port) clash, reserved ports and groups, route input/channel bounds, unknown source key, local send keys accepted, node_id format, 64 sends / 256 streams / 32 presets / 512 host labels limits, latency ranges). *New in 0.0.2-alpha.6:* the PTP profile values of 6 (EtherAudio's and the AES67 defaults accepted, each bound with its exact message, a file without them keeps the defaults and is not rewritten) and `ptp.fallback_clock_identity` (empty or a locally administered identity).

### 13.3 Sends and packing (B)
- create 1-32 → 4 parts named "X 1-8" … "X 25-32" with ids `{send}.1..4`; add 33-40 → part 5 added, parts 1-4 unchanged (id, dest, port, name, and their SDP text, session_version and SAP msg id hash byte-identical); add 41 → part 6; remove 3 → place 3 empty, part 1 still 8 channels with `unused` [3], parts 2-6 SDP unchanged; add 50 → appended as place 42 (place 3 stays empty); `place(3, 51)` → place 3 carries 51 and only part 1 changes; `place` on a non-empty place → 400; remove 41 and 42 → part 6 removed (SAP deletion, retired entry); remove everything → 400; renaming an output changes only the parts carrying it; cps 8 → 4 repack keeps part 1..n ids/dests; compact; custom part name kept across edits; property test (random add/remove/place sequences): no existing place ever changes its content except through `place`, no existing part ever changes id/dest/port.
- Send ids: create, delete, create → ids `send-2`, `send-3` (never `send-2` again); the deleted send's dests are not given to the new send's parts; a part re-created with a retired id gets its old dest back; 65 retirements keep the newest 64.
- Bandwidth: 8 channels 9.6, 32 channels 38.6, totals; the 100 Mbit/s and wireless gates return 409 with `confirm`, pass with `confirm: true`, and never trigger on loopback or on a change that lowers the total.
- Channel list parser and formatter (valid and invalid inputs, messages).

### 13.4 Sources, routes and the receive plan (B)
- Aggregation: two parts of one EtherAudio send form one source; channel count from parts (no total in the SDP); local sends appear without SAP; AES67 stream becomes a source with Dante `i=` labels; user channel labels win over sender labels; host grouping, host labels and `device_name` as host label.
- Order: hosts and sources follow `natsort::cmp` ("CL5 : 2" before "CL5 : 10", local first); a source going absent keeps its index; `natsort::cmp` unit tests (digits, leading zeros, case, ties).
- Matching: same identity; IP change re-match by name and channel count (unique only); ambiguous names do not match; collision suffix.
- Re-key: a remembered `aes67-` source from a 0.0.1 sender plus a present stream with the same `o=` and EtherAudio metadata (part 2, first 9) → routes `(aes67, c)` become `(ea, 8 + c)`, presets too, label kept, config saved, one log line; the same for a local part.
- Node conflict: two present streams with the same node, send and part from two addresses → the remembered origin wins, warning on source and host.
- Pruning: clearing the last route of a waiting source keeps it; it is pruned only after 24 h absent with no label, preset or route; a forgotten source is tombstoned and a `set` within 10 min restores it.
- Route ops: each op including `map_host` (4 Dante-style 8-channel flows from one IP, named "CL5 : 1" … "CL5 : 4", routed to inputs 1-32 in one op; `sources` subset; truncation note when inputs run out), bounds, `map` clipping and notes, all-or-nothing on an error in a later op, fan-out, `before` lists exactly the changed inputs, inverse ops restore the previous routes, `if_revision` mismatch → 409 and nothing applied.
- Presets: save, apply (dry run changes nothing; apply returns counts and `before`), missing sources skipped, inputs above the count skipped, sources referenced by presets not pruned.
- Lock: every endpoint of the 7.5 list returns 423 while locked; the allowed ones work.
- Plan: routes over 3 sources → expected subscriptions and channel maps; unplaced routes; >256 subscriptions → error state; waiting source uses stored SDP with `origin_filter` = its `o=` address; a stale subscription is not created when another origin announces the same dest:port (warning); updated announcement with a new address re-subscribes; a route change on a subscribed stream reuses the same `Arc<RxRuntime>` (pointer equality) and keeps its counters; a stale subscription becoming present keeps its runtime and clears the filter.
- Route states over time with a fake clock and fake counters: receiving (written recently), out_of_time (accepted but not written; and late ratio > 50 % with ≥ 20 packets) with each of the three messages (buffer too small, different clock, generic), waiting, connecting, no_audio, error, and the evaluation order.
- Clock comparison: same, different (other GM), different (other domain), unknown (no refclk, not locked, PTP off), local same; host aggregation.
- Matrix revision: two builds 2 s apart with only `last_seen_unix_ms` changed give the same revision; a state change gives a new one.

### 13.5 Engine real time and integration (Linux, loopback) (B)
- Counter classification (7.7): timeline beginning mid-packet → start_silence; closed window while running → start_silence; a gap during steady play → underrun; new timeline during the copy → start_silence; lapped copy → underrun; driver idle → neither.
- Send timing (3.1, 3.4; `tx.rs` unit tests): send instants on the media grid and the wake host time at −1000..+1000 ppm (and the 20 µs / 2 ms clamps); a 10-minute simulation per rate, anchor +10 ppm and −10 ppm off the host clock, re-published every 100 ms with ±0.5 ppm noise, 0 to 100 µs wake latency: send age spread under 0.3 ms, mean within 5 µs of 0.25 ms + 50 µs, never before the send instant, every packet sent once, no late sends; the same simulation on a fixed 1 ms host grid sweeps (spread over 0.9 ms), so the test catches the old schedule; a restart begins with the first packet whose send instant has not passed; a packet partly written at its send instant waits one wake (`late_sends`), one not reached at all and an overdue one do not.
- Receive checks: a stale 8-channel SDP subscription on a group where a 2-channel sender sends from another address gives silence on the routed inputs and `foreign` counts; the same from the right address but 2-channel packets gives silence and `malformed` counts; a second SSRC interleaved with the locked one is dropped (`foreign`); after the locked SSRC stops for 200 ms the new one is accepted (`relocks` 1).
- Loopback audio test (extends `engine_audio.rs`): config 16 outputs x 40 inputs; send "Test" with outputs 1-16 (2 parts) on 127.0.0.1-reachable groups; a fake driver (`shm tone` logic) writes a distinct tone per output; routes: Test channel 3 → input 40, channel 1 → inputs 2 and 3 (fan-out), channels 9-16 → inputs 21-28 (map); verify the per-input tones in the rec ring, silence on unrouted inputs, 0 lost/late after warm-up, route states `receiving`; remove a route → that input goes silent within the receive buffer.
- Receive buffer too small: the same loop with `rx_latency_ms` 1 → the API warns, but the engine's own send still plays (`receiving`; it leaves 0.25 ms after its timestamps); back to 5 ms → `receiving`. In the stale subscription test, a sender whose packets leave 2 ms after their timestamp into a 1 ms buffer → every packet late, route `out_of_time` with "Receive buffer too small for this source (needs at least 3 ms)."
- Released inputs: changing input 5's source zeroes channel 5 over [M_now, M_now + rec_latency + 528) and nothing beyond; early packets beyond `M_now + rec_latency + 480` are counted early.
- Region geometry: engine started with 8 x 4 → header counts, total_size 790,528 (4096 + 65536 × 12), meters lengths 8 and 4, `channels_play` 8 in status.
- `rx_latency_ms` / `playout_latency_ms` change → header 228/232 updated, new table published.
- PTP (`engine_ptp.rs`, all on loopback with `--test-ptp-ports` and per-test ports, with `tools/ptp-leader-sim` as the leader): two engines lock (leader and follower); an engine follows a +10 ppm leader that never answers Delay_Req (locked, `delay_missing`, `lock_state` `locked_without_delay` (*alpha.6*), warning, counters, foreign master, no steps, about 1 Delay_Req per second: 1 to 12 in 5 s, where 8 per second would give 40); a unicast Delay_Resp reaches the engine although an older wildcard socket holds both ports (and that socket gets none); a port held without `SO_REUSEPORT` gives `ptp_enabled` false with the reason, a mode change is kept, and PTP starts within 5 s of the port being freed with the new mode; leader mode warns about a better leader and clears; `--no-ptp` explains itself; *alpha.6*: a pmc-style GET DEFAULT_DATA_SET sent to the PTP group on the engine's test general port gets a RESPONSE with its identity and priority1 250, a SET PRIORITY1 gets NOT_SUPPORTED and the config keeps 250, the status counts both, says `lock_state` `leader` and (macOS) `rx_timestamps` `monotonic`. The engine unit test `interface_socket_gets_unicast_whatever_the_bind_order` checks the socket rule of 6 directly.
- Driver state: a fake driver that writes 240..256 and `driver_flags` bit 1 on each new region (as 9.3) → `in_sync` true within 1 s after an engine restart with unchanged counts, and no change requested; with bit 0 set → `updating` true, `in_sync` false.
- Channel change: `PUT /api/v1/device/channels` → 200, saved config, `restart_requested()` true, `restart_pending` in status; unchanged counts → no restart; shrink with conflicts → 409 with the lists; with prune → routes/places/names removed.
- Network protection (*0.0.2-alpha.5*, 7.9): unit tests with fake time for IGMP packets and parsing (checksum, v1/v2/v3 queries, IHL offset), every querier off reason, the election cases (lower address, switch reboot race, 0.0.0.0 rule, the 24-hour sighting and its restart), `cannot_hear`, the refresh windows and that only v2 reports are ever built (no leave); raw socket options through a trait (Router Alert refused fails closed; without root the plain "needs the system service" reason); the markings of every profile on tx, unicast, multicast and PTP sockets, changed live; the network check catalogue, worst-first order with at most 3 surfaced, no em dash and a full stop on every text, the PTP history and the receive stop tracker; IOKit and `socketfilterfw` parsing from captured fixtures. Integration on loopback: `igmp_status_and_settings` (raw socket unavailable with its reason and one warning, groups listed, settings applied live and saved, 400 cases), `qos_markings_apply_live` (IP_TOS read back from the real sockets after each live change, a send added later, while locked), `network_check_api` (interface, firewall, findings order, a stream added by SDP that stops gives a surfaced `rx_stopped` warning and then recovers), and in `engine_ptp` markings changed while PTP is off are applied when the port opens.
- Load test (`#[ignore]` by default, run in CI and by builders before hand-over with `cargo test -- --ignored load_`): 32 send parts (256 outputs) and 32 receive subscriptions on loopback for 20 s. Pass: 0 lost and 0 late after a 2 s warm-up. Reported (printed, not asserted): engine CPU time / wall time (getrusage), max rx and tx wake duration, max tx wake lateness. The numbers go into the builder's hand-over report and FIRST-MAC-TEST records the Mac measurement; no CPU target is claimed before it is measured.

### 13.6 API (B)
- Every endpoint of 7.8: success shape (field names exactly as specified), 400/404/405/409/410/415/423/403 cases; Host and Origin guards and Content-Type rule on every new mutating endpoint; `deny_unknown_fields`; percent-decoded keys with dots; `revision` unchanged for two calls 2 s apart with no change and different after a change; `config_revision` increments on every change and carries the engine instance; CSP and other headers on UI files; exactly the 7.8 UI file list is served with the listed content types; `brand/wordmark.svg` served as `image/svg+xml`, PNGs as `image/png`.

### 13.7 Driver (Linux unit tests, `ctest`) (A)
- C header v2 static asserts and offsets (test_shm_header.c), including 256; `ValidateHeader` cases as 13.1; ring helpers with strides 1, 2, 64, 256 and wrap; `PlaybackWriter`/`ReadRecord` with P ≠ R; IO refusal when counts differ from `ioChannels`; `SettingsFromHeader` (ranges, 0 play latency valid, invalid values keep applied) and `ClampStored`; `WriteApplied` writes values before flags and sets bit 1 always, bit 0 only when differing (a region with unchanged settings ends with bit 0 clear after the first tick: the in-sync-after-restart case); `PreferredChannelLabels` for 1, 2, 3, 32, 256 and `PreferredStereoPair` for 1 and 2; existing play-ring tests pass with P = 64 and P = 3.
- Clean build check: the Linux test targets build with `-Werror`.

### 13.8 Web UI (Node + Playwright, mocked API like `ui-status-errors.js`) (C)
- Fixtures follow 7.8 exactly (C keeps them in `ui/test/fixtures/`); they include: this Mac's send, one EtherAudio Mac with 32 channels and labels, four Dante-style 8-channel AES67 flows from one IP ("CL5 : 1" … "CL5 : 4") with `i=` labels, one waiting remembered source, one `out_of_time` route with a "different clock" source.
- Matrix: render; click routes and the right batch request (with `if_revision`) is sent; click on a routed cell clears; Shift+click maps 1:1 to the end of the source and announces truncation from `notes`; drag diagonal of 4; vertical drag = fan-out of 4; a 3 px move is a click; drag autoscroll moves the viewport; collapse/expand and the collapsed source and device popovers (device: one `map_host` op routing the four CL5 flows to inputs 1-32 in one action); "Route 1:1…" with several sources; confirmation appears only when replacing more than one route; Undo sends inverse ops from `before`, and a 409 drops the entry with the toast; Cmd/Ctrl+Z in the search box does not undo routes; search filters rows and columns; device chips and "Only sources in use"; layout updates are deferred while hovering the grid and the chip appears; collapse defaults for a fixture above 64 channels; source picker from the row header routes an input; host rename and channel label rename send the right PATCH; lock state makes the grid read-only and 423 shows the message.
- ARIA: grid roles, `aria-pressed` on the cell buttons and never on gridcells, `aria-label` text, live region text, row header picker is a button; waiting/no audio/out of time/error icons and tooltips.
- Send tab: create with "1-32" → preview lists 4 streams; Edit channels preview for an added output (appended) and a removed one (silent place); "Fill…" flow sends `place`; bandwidth 409 → confirmation dialog → resend with `confirm: true`. Presets tab: save, dry run text, load. Settings: channel change flow with 409 and prune; latency validation message and the under-3-ms warning; playout field; device name.
- Performance: fixture with 256 inputs and 20 hosts with 128 sources x 8 channels renders the first screen in under 200 ms, keeps fewer than 3,000 cells in the DOM, and with the collapse defaults shows at least the device headers of all 20 hosts readable (each header's first 12 characters visible, checked through bounding boxes).
- Budget: the four UI files total ≤ 205,000 bytes; served brand files ≤ 100,000 bytes and byte-for-byte copies of the icon package; `brand.css` rounds `.brand-symbol`; no external URLs (`http://`/`https://` outside comments and the SVG `xmlns`), no inline `<script>` content or `style=` attributes, no `<script` or `on…=` in SVGs, no U+2014 anywhere in UI files, CLI sources and Swift sources.
- Contrast: a script computes WCAG contrast for the text/background and icon/background variable pairs in light and dark, with `style.css` alone and with `brand/brand.css` applied, and fails below 4.5:1 (text) or 3:1 (icons, focus ring); the header band pair (Ether white on Midnight) is included.
- Network protection (*0.0.2-alpha.5*, `ui-status-errors.js`): the network warning banner and amber Network pill (warnings as text, non-strings skipped, cleared on `starting` and with an older engine); the Network protection card sends `PUT /api/v1/network` with the three values, also while routing is locked, and shows a 400 as text; the Network check card shows adapter, link, querier, refresh, markings and firewall facts and the findings with their severity words and colours, as text. The mock (`mock-api.js`) implements GET and PUT network with the engine's 400 rules and `network_check` in status.
- `e2e-real.js` against a real engine on Linux: create a send, route it to inputs through the matrix, see "Receiving"; set the receive buffer to 1 ms and see "Out of time" with the buffer message; back to 5 ms.

### 13.9 App and Mac checks (D)
- Swift tests (`run-tests.sh`): decoding the v2 status (and a 0.0.1 status still decodes); presenter lines for device size, receive buffer, routes (including out of time counts), lock, node-id conflict and the not-in-sync warning; preset list and check-mark logic for channels and receive buffer (custom value case); 409 conflict text; presets submenu dry-run text; (*0.0.2-alpha.5*) `network_check` decoding (a non-string warning skipped, an older engine without it) and the "Network warning" lines after the network line, cut to the first sentence, at most 3, against hand-written JSON and a status captured from a loopback engine whose SDP-added stream stops (`Tests/capture-network-fixture.sh`, API port 47913).
- Icons: the template images are black with alpha only; `EtherAudio-Icon-Package/AppIcon.appiconset` has all 10 sizes, full-bleed (every pixel opaque); the package has `EtherAudio.icon` (its layer image present), the layers and the master, and not the files left out on import (`brand-guide-old.md`, the designer's `README.md`, `.DS_Store`); `EtherAudio-Brand-Kit/` is gone (`Tests/test_icons.py`, run from `run-tests.sh` when Pillow is available, skipped otherwise). `macos/packaging/tests/test-app-build.sh` (on a Mac with Xcode 26 or later) compiles the `.icon` with `compile_icon` and builds the app once for arm64: the bundle has `Assets.car`, `AppIcon.icns` and `CFBundleIconName` = `AppIcon`; a second build with `ACTOOL=none` has only the iconutil `AppIcon.icns` and prints the note. The driver's ctest runs the device icon script with and without actool.
- Mac (owner, FIRST-MAC-TEST.md 0.0.2, each item recorded as passed, failed or measured):
  1. Build all with `EA_WARNINGS_AS_ERRORS=ON` and no libASPL warnings.
  2. Upgrade install over 0.0.1 keeps the old send (Dante still subscribed) and the old receive routes: the 0.0.1 loop (outputs 1-8 to inputs 9-16) shows as a route from "This Mac" in state Receiving; a route from another 0.0.1 Mac keeps working before and after that Mac is upgraded.
  3. Audio MIDI Setup shows 64/64 and the EtherAudio device icon; the app icon and menu bar icon look right in light and dark menu bars.
  4. Change to 128 x 32 from the menu bar app: engine restarts, Audio MIDI Setup shows 128 out / 32 in without restarting coreaudiod, "Configure Speakers" offers 128 output and 32 input channels, `etheraudio device` shows in sync; change back; restart the engine (`sudo launchctl kickstart -k system/org.fnlm.etheraudio.engine`) with unchanged counts: no "has not picked up the change" warning and no dropout beyond the restart.
  5. Receive buffer 5 → 10 ms: `etheraudio device` shows Core Audio input latency 480, a short dropout only. Set 1 ms: routed inputs show "Out of time" with the buffer message.
  6. A 32-channel send appears in Dante Controller as 4 AES67 flows named "… 1-8" to "… 25-32" and a Dante device can subscribe; with a Dante device subscribed to part 1, add 8 channels to the send: no dropout on part 1 (Dante Controller shows no re-subscription).
  7. Capture a Dante AES67 SDP (`etheraudio streams --json`), check that its channel names appear in the matrix, and hand the capture to the developers as a parser test fixture (it confirms or corrects the `i=` format of 5).
  8. Route four Dante flows of one device to inputs 1-32 by clicking the collapsed device; route another Mac's send; unplug and replug the cable and reboot the sender: routes return to "Receiving" by themselves. Put the Dante device on another clock leader (or PTP off): its column shows "Different clock" and the routes "Out of time".
  9. Local loopback route plays. Start and stop playback 10 times: `underruns` stays 0 and `start_silence` grows.
  10. Presets: save, change routes, load; lock routing and check that the grid and the CLI refuse changes.
  11. Measure engine CPU (Activity Monitor or `top -pid`) at 64 x 64 with the default send and 8 routes, and at 256 x 256 with 32 send parts and 32 received streams, on the M1 Pro and the Mac mini; record the numbers (no pass mark in 0.0.2). Note whether the switches do IGMP snooping.

## 14. Build split for 0.0.2

Four builders work in parallel. The interfaces between them are: the shm layout and C header (3, 9), the `ea_core` Rust APIs listed below, the JSON of 7.8 and the CLI of 8, the UI file list of 7.8, and the icon files of 12.9. Nobody invents a field, endpoint, file name or constant that is not in this spec; if one is missing, the builder stops and reports it (the architect updates the spec), or, if it is private to the builder's own files, keeps it private.

### 14.1 Build ownership

A builder edits only the files it owns. Reading anything is fine. New files go only under the owner's paths.

| Builder | Owns (may create, change, delete) | Must not touch |
| --- | --- | --- |
| A: core and driver | `crates/ea-core/**` (shm v2 incl. new header fields and accessors, `mach_ipc` version 2, `l24` slot and mapped functions, SDP: `EaMeta` new form, `channel_labels` from Dante `i=`, SAP unchanged), `macos/driver/**` (C header v2, `DriverCore.hpp` helpers of 9.2/9.3, `EtherAudioDevice` channel counts, latencies, per-scope layout and stereo pair, `WriteApplied` on every mapping and tick, storage keys, device icon, CMake warnings and `EA_WARNINGS_AS_ERRORS`, driver README and tests), root `Cargo.toml` and `Cargo.lock` (version 0.0.2; no new crates.io dependencies for anyone in 0.0.2) | engine, CLI, UI, app, packaging, docs |
| B: engine and CLI | `crates/ea-engine/src/**`, `crates/ea-engine/tests/**`, `crates/ea-engine/Cargo.toml`, `crates/ea-cli/**` (config v2, migration, sends, sources, natsort, routing, presets, lock, plan, rx/tx changes incl. receive checks and route states, SAP and node-id conflict, status, device and latency, restart, every HTTP endpoint and the embedding of the 7.8 UI file list, CLI) | `crates/ea-engine/ui/**` (reads it only through `include_str!`/`include_bytes!` of the listed names), `ea-core`, driver, app, packaging, docs |
| C: web UI | `crates/ea-engine/ui/**`: `index.html`, `app.js`, `matrix.js`, `style.css`, `brand/**` (incl. `make-brand.py` and its output), `test/**` (Playwright and Node tests, fixtures, contrast script, `e2e-real.js`) | engine Rust code (if an endpoint behaves differently from 7.8, C reports it; B fixes it), everything else |
| D: app, packaging, Mac docs | `macos/app/**` (Swift sources and tests, `build-app.sh`, `run-tests.sh`, Info.plist, `Resources/**` incl. `make-icons.py`, `StatusIconTemplate*.png`), `macos/packaging/**`, `docs/BUILDING-macOS.md`, `docs/FIRST-MAC-TEST.md` | driver, engine, UI |
| Architect (not a builder) | `docs/SPEC.md`, `docs/ROUTING.md`, `EtherAudio-Icon-Package/` (as delivered, never edited; `brand-guide.md` is the architect's) | |

Shared read-only inputs: `EtherAudio-Icon-Package/**` (C and D derive files from it); `EtherAudio-Icon-Package/EtherAudio.icon` and `AppIcon.appiconset` (A's CMake and D's build-app.sh read them, guarded by `if(EXISTS)`); the engine's UI files (B embeds them by the fixed names; until C lands, B embeds the existing 0.0.1 files under the new names or small placeholders so `cargo build` works, and the 7.8 tests for UI files check names, types and headers, not content).

### 14.2 `ea_core` APIs that B uses (A provides exactly these)

```rust
// ea_core::shm
pub const EA_SHM_VERSION: u32 = 2; // and every constant of section 3
pub const fn ring_bytes(ch: u32) -> usize;
pub const fn rec_ring_offset(p: u32) -> usize;
pub const fn total_size(p: u32, r: u32) -> usize;
impl ShmView {
    // replaces init_header(&mut self, engine_instance); zero-fills total_size(p, r) bytes,
    // writes 228/232/236 before magic; panics on counts outside 1..=256 or a short mapping
    pub fn init_header(&mut self, engine_instance: u64, channels_play: u32, channels_rec: u32,
                       rec_latency_frames: u32, play_latency_frames: u32);
}
impl ShmHeader {
    pub fn set_rec_latency_frames(&self, v: u32);  pub fn rec_latency_frames(&self) -> u32;
    pub fn set_play_latency_frames(&self, v: u32); pub fn play_latency_frames(&self) -> u32;
    pub fn safety_offset_frames(&self) -> u32;
    pub fn driver_report(&self) -> DriverReport;    // acquire loads of 240..256 and 80
}
pub struct DriverReport { pub channels_play: u32, pub channels_rec: u32, pub rec_latency_frames: u32,
                          pub play_latency_frames: u32, pub flags: u32, pub heartbeat_ns: u64 }
pub const DRIVER_FLAG_CHANGE_PENDING: u32 = 1; pub const DRIVER_FLAG_REPORTED: u32 = 2;
// posix: PosixShm::create(name, engine_instance, channels_play, channels_rec, rec_latency_frames, play_latency_frames)
// ea_core::l24
pub fn encode_l24_from_ring_slots(ring: &Ring<'_>, start: u64, frames: usize, slots: &[i16], out: &mut [u8]) -> Result<usize, PayloadError>;
pub fn decode_to_ring_mapped(payload: &[u8], encoding: Encoding, channels: usize, ring: &Ring<'_>, at: u64,
                             starts: &[u16], dsts: &[u16]) -> Result<usize, PayloadError>; // returns frames
// ea_core::sdp
pub struct EaMeta { /* 5.1 */ }   // SdpStream.ea: Option<EaMeta>; SdpStream.channel_labels: Vec<String> (5)
```

The exact existing names (`Ring`, `Encoding`, `PayloadError`, `ShmView`, `ShmHeader`) are those in the current crate; where an existing function already does one of these jobs A extends it rather than adding a second one, and keeps the names above as the public entry points. Until A lands, B codes against these signatures with local stubs in a private module that is deleted at merge.

### 14.3 Order and hand-over

- All four start at once from this spec. Merge order: A, then B, then C and D (C and D are independent of each other).
- Each builder runs the whole Linux test suite (`cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` for host and both Apple targets with `cargo check`, `ctest` in the driver test build, `macos/app/run-tests.sh` with `$SWIFTC`, the UI Node/Playwright tests) before handing over, and reports what passed, what could not be run here (anything that needs macOS), and every place where the spec was unclear.
- After the merge, one integration pass runs `e2e-real.js` against the merged engine and the 13.5 load test, then the owner runs FIRST-MAC-TEST.md.
