# EtherAudio 0.0.2 implementation spec

This file is the contract between components. Code must match it. If code and spec disagree, fix the code, or change the spec in the same commit and say why.

Version string everywhere: `0.0.2` (Cargo workspace, `ea_core::VERSION`, driver `kVersion` and CMake project version, app `CFBundleShortVersionString`/`CFBundleVersion`, package `EtherAudio-0.0.2.pkg`). License: MPL-2.0 for everything in this repo except third-party code fetched at build time (libASPL, MIT). Every new source file starts with the MPL-2.0 header used by the existing files.

Text rule: no em dash (U+2014) in any user-facing text: web UI strings, CLI output, menu bar app strings, error messages returned by the API, docs/ROUTING.md. Use a hyphen, a colon or a new sentence. An empty value is shown as `-` or as words ("not set"). A test greps the UI, CLI and app sources for U+2014 (section 13).

## 1. Scope

0.0.1 (verified on a Mac mini, macOS 27.0.1): 64 x 64 virtual soundcard, AES67 send/receive with fixed 1..8 channel transmit streams and contiguous receive ranges, PTP follower/leader, SAP, local API and web UI, menu bar app, installer.

0.0.2 turns the routing into a Dante Controller style channel matrix that does more than Dante Virtual Soundcard plus Dante Controller, and makes the device size and latency settings real:

1. Channel-level routing (section 7.2 to 7.6, 12). Send any set of device outputs under one name; the engine packs them into AES67 streams of at most 8 channels and keeps each channel in its stream when the selection changes. Receive through a crosspoint matrix: any network source channel to any device input, fan-out allowed, one source per input, routes remembered by stable source identity and restored automatically when the source comes back. This Mac's own sends are sources too (local loopback).
2. Selectable channel counts (section 3.3, 9): outputs and inputs set separately, 1..256 each, default 64 x 64, end to end (config, API, web UI, CLI, menu bar app, engine, shared memory, Core Audio device). No reinstall and no Core Audio restart in the normal path: the engine restarts itself (a few seconds) and the driver reconfigures the device through the HAL configuration-change mechanism.
3. Reported latency (section 3.4, 9): the device reports its real input and output delay to Core Audio and updates it when the receive buffer changes.
4. Receive buffer setting (`rx_latency_ms`, 0.25..100 ms) in the web UI, CLI and menu bar app.
5. Underrun counter split: silence at the start of a play timeline is counted as `start_silence`, not as an underrun (section 7.7).
6. Build cleanup: no third-party warnings in the driver build (section 9.6).
7. A routing UI a church volunteer can use (section 12), plus docs/ROUTING.md.

Everything from 0.0.1 keeps working: Mach IPC, the play ring protocol (3.1), PTP, SAP, the API security checks (Host, Origin, Content-Type), interface selection and fallbacks, socket-failure handling.

### 1.1 Platform targets and priorities

| Platform | Minimum | Role |
| --- | --- | --- |
| macOS | 15.0 (Sequoia), universal build: Apple silicon and Intel | Primary. Every ministry computer. Audio and video machines: M1 Pro, 16 GB RAM (performance reference). At least 4 Intel Macs in other roles (Apple's last macOS for Intel is 26, so Intel tops out there). Test machine: Mac mini on macOS 27.0.1. |
| Windows | Windows 10 | Later phase. ASIO driver only (see the blueprint). |
| Linux | Ubuntu 24.04 LTS and its kernel | Later phase. Engine already runs there for tests; no audio device yet. |

Version policy: every macOS release from 15 through the newest is supported, because nobody can confirm which version each ministry Mac runs. Testing covers both ends: the newest (Mac mini on 27) and the floor (macOS 15, in a macOS virtual machine on the Mac mini if no physical Mac runs 15), plus one M1 Pro machine at whatever version it has.

Channel and rate policy: 64 x 64 is the default, not a ceiling. The church's production app opens as many channels as the device offers. Outputs and inputs are set separately, any whole number from 1 to 256 each way (2 x 2 for a laptop, 64 x 64 for the main board, 128 x 32 and so on). The device runs at 48 kHz only, the AES67 and Dante standard; the production app should run at 48 kHz so Core Audio never resamples. On the wire every stream carries at most 8 channels (Dante accepts at most 8 per AES67 flow, and 1 ms of L24 at 48 kHz fits about 10 channels in a 1500-byte MTU); EtherAudio hides this by packing (7.3).

Priority order for 0.0.x: functional cohesion on macOS first. The device must always be present, survive sleep, wake, reboot, cable and network changes, coreaudiod restarts and engine restarts, and work cleanly with the church's own production app (which replaces ProPresenter, OBS and livestream audio). Interoperability with Dante and other AES67 gear stays in the protocol design and is tested after macOS cohesion.

Out of scope for 0.0.2: Windows, WAN profile, Opus, NMOS, redundancy, encryption, sample rates other than 48 kHz, adaptive resampling, remote API access, summing several sources into one input, live channel-count change without an engine restart (the design allows it later, 3.3).

### 1.2 Key decisions (and why)

| Decision | Why |
| --- | --- |
| A send is an ordered list of *slots*; stream k carries slots 8(k-1)+1..8k. Removing a channel leaves a silent slot, adding fills the lowest silent slot first, then appends. | Receivers (Dante included) subscribe by stream and channel position. Slots never move, so existing subscriptions never move. Stream names use the full slot range ("Stage Mix 9-16") so a growing last stream is never renamed. |
| Stream addresses, ports and session ids are stored per stream (part) and never recomputed. | SPEC 7 address-stability rule; Dante subscribes by address and session. |
| Routes are stored per input as (source key, source channel). Source keys are stable identities: `ea-<node_id>-<send id>` for EtherAudio Macs, an SDP-origin based key for other gear, with a name-based re-match after an IP change. | Survives reboots, DHCP changes and restarts. The node id is random per Mac and saved, so a Mac's sends keep their identity whatever its address. |
| The engine subscribes using the last-known SDP even while the source is not announced. | Audio resumes the moment packets arrive, without waiting up to 30 s for the next SAP announcement. Joining an idle group costs nothing. |
| Shared memory: one region per engine run, rings sized by the counts (stride = channel count), counts fixed for the region's life. A count change restarts the engine, which creates a new region; the driver remaps and reconfigures the Core Audio streams through `RequestDeviceConfigurationChange`. | No cross-process stride change while audio runs (the race-free choice). Memory scales with the counts (8 MiB at 64 x 64, 32 MiB at 256 x 256). The engine-restart and remap paths already exist and are tested. A later live change only has to create a new region in-process (3.3). |
| Latency: device latency 0, device safety offset 48 frames, input stream latency = receive buffer, output stream latency 96 frames, all set through libASPL `SetLatencyAsync`/`SetSafetyOffsetAsync` inside one HAL configuration change. | libASPL 3.1.2 has one device latency and one safety offset for both scopes (`Device::GetLatency()`, `GetSafetyOffset()` take no scope) but per-stream latency (`Stream::SetLatencyAsync`), which is direction specific. Apple requires latency and format changes to go through the configuration-change mechanism. |
| The driver remembers its last applied counts and latency in the HAL plug-in storage (`aspl::Storage`) and creates the device in `OnInitialize` with them. | The device appears with the right size at boot even before the engine runs, and no format change happens at start-up. |
| Local loopback routing uses the normal receive path on our own multicast streams. | One code path; 0.0.1 verified 0 lost / 0 late on this loop. |
| Legacy `/api/v1/tx` and `/api/v1/rx` are removed (410 Gone); 0.0.1 configs migrate automatically. | One routing model; no two ways to do the same thing. |

## 2. Repository layout and ownership

```
Cargo.toml                 workspace
crates/ea-core/            library: shm layout, clock math, rings, RTP, L24/L16, SDP (+ EtherAudio metadata), SAP, PTP, mach IPC (macOS)
crates/ea-engine/          binary `etheraudiod`, plus ui/ (web UI, embedded with include_str!/include_bytes!)
  src/config.rs            config v2 model, defaults, validation, save
  src/migrate.rs           config v1 -> v2 (new)
  src/sends.rs             send slots, packing into streams, part names, channel list parsing (new, pure)
  src/sources.rs           source aggregation, identity, matching, remembered sources (new, pure)
  src/routing.rs           route operations, receive plan, route states (new, pure)
  ui/index.html, ui/app.js, ui/matrix.js, ui/style.css, ui/brand/   web UI (section 12)
crates/ea-cli/             binary `etheraudio` (API client + shm test tools)
macos/driver/              AudioServerPlugIn (C++17, libASPL), CMake
macos/app/                 menu bar app (Swift, built with swiftc by script); Resources/ for icons
macos/packaging/           launchd plist, pkg scripts, build.sh, install-dev.sh, uninstall.sh
assets/brand/              brand kit as delivered (EtherAudio-brand-kit), source of the UI and app brand files (12.8)
docs/                      SPEC.md (this), ROUTING.md (volunteer guide), BUILDING-macOS.md, FIRST-MAC-TEST.md
tests/                     (reserved)
```

Bundle and service identifiers:

| Item | Value |
| --- | --- |
| Driver bundle | `EtherAudio.driver`, CFBundleIdentifier `church.thebarn.etheraudio.driver` |
| Driver install path | `/Library/Audio/Plug-Ins/HAL/EtherAudio.driver` |
| App bundle | `/Applications/EtherAudio.app`, id `church.thebarn.etheraudio.app` |
| Engine binary | `/Library/Application Support/EtherAudio/etheraudiod` |
| launchd daemon label | `church.thebarn.etheraudio.engine`, plist `/Library/LaunchDaemons/church.thebarn.etheraudio.engine.plist` |
| Mach service (shm) | `church.thebarn.etheraudio.engine.shm` |
| Config (macOS) | `/Library/Application Support/EtherAudio/config.json` |
| Config (Linux) | `$XDG_CONFIG_HOME/etheraudio/config.json`, else `~/.config/etheraudio/config.json` |
| Logs (macOS) | `/Library/Logs/EtherAudio/etheraudiod.log` (launchd stdout/stderr) |
| Device name / UID | `EtherAudio` / `church.thebarn.etheraudio.device` |
| POSIX shm name (Linux) | `/etheraudio-v2` (override with `--shm-name`) |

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
EA_TX_PATH_FRAMES     = 96           // output stream latency reported to Core Audio (3.4)
EA_IO_SAFETY_FRAMES   = 48           // device safety offset reported to Core Audio (3.4)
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
| 228 | atomic u32 | rec_latency_frames | engine | *new*: the receive buffer in frames (`round(rx_latency_ms × 48)`, 12..4800). Written at init, rewritten (release) whenever `rx_latency_ms` changes, after the new stream table is published |
| 232 | atomic u32 | play_latency_frames | engine | *new*: EA_TX_PATH_FRAMES (96). Written at init |
| 236 | atomic u32 | safety_offset_frames | engine | *new*: EA_IO_SAFETY_FRAMES (48). Written at init |
| 240 | atomic u32 | driver_channels_play | driver | *new*: output channel count the Core Audio device currently has (0 = not reported) |
| 244 | atomic u32 | driver_channels_rec | driver | *new*: input channel count the Core Audio device currently has (0 = not reported) |
| 248 | atomic u32 | driver_rec_latency_frames | driver | *new*: input stream latency the Core Audio device currently reports (0 = not reported) |
| 252 | atomic u32 | driver_flags | driver | *new*: bit 0 = a configuration change is requested and not yet performed; other bits 0 |
| 256..4095 | | reserved | | zero |

Validation (`ShmHeader::validate` in Rust, `ValidateHeader` in the driver; both sides, same rules): magic (acquire) = EA_SHM_MAGIC, version = 2, header_size = 4096, sample_rate = 48000, 1 ≤ P ≤ 256, 1 ≤ R ≤ 256, ring_frames = 16384, play_ring_offset = 4096, rec_ring_offset = rec_ring_offset(P), total_size = total_size(P, R), engine_instance ≠ 0, mapped length ≥ total_size. `ShmView::from_raw` checks only null, 64-byte alignment and length ≥ EA_SHM_HEADER_SIZE; `validate` checks the rest. `ShmView::init_header(engine_instance, channels_play, channels_rec)` (panics on counts outside 1..256 or a mapping smaller than total_size).

Seqlock: writer increments clock_seq (becomes odd, release), writes 132..159, increments clock_seq (even, release). Reader loops: s1 = load(acquire); if odd retry; read fields; fence acquire; s2 = load; retry if s1 != s2. Readers on real-time threads retry at most 4 times, then use their last good copy.

Rings: float32 interleaved. Frame for media sample time `t` sits at frame index `t & (ring_frames - 1)`; channel `c` (0-based) at float index `frame_index * channels + c`, where `channels` is P for the play ring and R for the rec ring (the stride equals the count; no padding channels). Play ring at play_ring_offset, ring_bytes(P) long; rec ring at rec_ring_offset(P), ring_bytes(R) long.

Host monotonic clock (`host_ns`): macOS `clock_gettime_nsec_np(CLOCK_UPTIME_RAW)` (same timebase as `mach_absolute_time`, converted to ns). Linux `CLOCK_MONOTONIC`. The driver converts ns to host ticks with `mach_timebase_info`.

### 3.1 Timing model

Unchanged from 0.0.1 except that ring sizes and strides follow the counts.

Media sample time `M(host_ns) = anchor_sample + (host_ns − anchor_host_ns) / ns_per_sample`. When PTP-locked, `M = round(ptp_time_ns × 48000 / 1e9)` (AES67 `mediaclk:direct=0`). When free-running, the engine uses `ptp_time_ns := host_ns + (CLOCK_REALTIME − host_ns at engine start) + 37 s` (TAI, matching what leader mode announces, so locking or leading causes no step) and keeps it continuous. RTP timestamp = M mod 2^32.

The engine re-publishes the anchor at least every 100 ms. Small servo corrections change `ns_per_sample` and the anchor smoothly (the new anchor must agree with the previous mapping at the current instant within 1 µs). A step larger than 1 ms increments `clock_epoch`.

Playback (apps → network): Core Audio hands the driver output for device sample time T (meaning "present at T"); the driver writes it into the play ring at media time T + origin (see 3.2). The driver is the only writer of the play ring and of `play_valid_from`, `play_epoch` and `play_written_until`; the engine never writes any of them.

A *play timeline* is a run of driver writes that is contiguous in media time on one clock epoch. The engine sends play frame S as audio only if it lies in the play window of the current timeline; every other frame is sent as silence:

- Engine read rule (TX thread and play meters; `ea_core::shm::ShmHeader::play_window`): load `driver_state`, then `v = play_valid_from`, `e = play_epoch`, `p = play_written_until` (all acquire, in this order). The window is `[max(v, p − EA_PLAY_VALID_FRAMES), p)` if `driver_state == 1`, `v ≠ EA_PLAY_WINDOW_CLOSED` and `e` equals the `clock_epoch` of the anchor the engine computed `M_now` with; otherwise it is empty. After copying frames [lo, …) out of the window the engine issues an acquire fence, then loads `p' = play_written_until` (acquire), then `play_valid_from` and `play_epoch` (`play_window_intact`); if `play_valid_from` or `play_epoch` differs from `v`, `e` (the driver began another timeline meanwhile), or `lo < p' − EA_PLAY_VALID_FRAMES` (the current timeline moved on far enough that its later frames may have overwritten the copied ring slots), the copied frames are discarded and silence is sent. The TX thread sends a packet covering [S, S+48) once `M_now ≥ S + 48`.
- Driver, beginning a timeline at media time T0 on epoch E (`BeginPlayTimeline`, before writing its first frames): `play_valid_from = EA_PLAY_WINDOW_CLOSED` (relaxed), `play_epoch = E` (release), `play_written_until = T0` (release), `play_valid_from = T0` (release), then a release fence. Then it writes the frames and publishes them.
- Driver, publishing frames [a, b) of the current timeline: `play_written_until = max(play_written_until, b)` (release), after the frames are in the ring, then a release fence before it writes any further ring frames. Between two publications it writes at most EA_MAX_IO_FRAMES frames; larger HAL buffers are written and published in chunks.
- The driver begins a new timeline on the first write after StartIO, after a new mapping (engine restart), after the device clock started a new timeline (`clock_epoch` change, new origin), whenever it finds the window closed, and on a write that lies entirely before the start of a timeline that has not started playing yet (`play_valid_from` > M(now); such a timeline was begun in the future by a stale HAL cycle still timed on the previous origin, which the driver's bound on plausible write times lets through when the two origins are one EA_ZERO_TS_PERIOD apart; one stray write never ends a timeline that is already playing); `play_epoch` is the epoch of the anchor that origin belongs to. On the same timeline, a write [T, T+n) with `p = play_written_until`: if T = p it is a plain write; if T > p (skipped HAL cycles, an engine-stale period) and `T − p ≤ n` and `T − p + n ≤ EA_MAX_IO_FRAMES`, the gap [p, T) is written as silence together with the frames (the IO callback never zeroes more frames than it copies); any larger gap begins a new timeline at T; if T < p (rewrite) frames below `p − EA_PLAY_VALID_FRAMES` are dropped and the rest written.
- The driver closes the window (`play_valid_from = EA_PLAY_WINDOW_CLOSED`, release) before it sets `driver_state = 1` (StartIO, or a new mapping while IO runs) and after it sets `driver_state = 0` (StopIO).

Why this holds: every frame in the window was written by the current timeline after it began (on that timeline writes are contiguous from `play_valid_from`, and gaps are either zero-filled or start a new timeline), so the engine never sends audio from an earlier IO session, an earlier ring lap, an earlier engine region, or another clock epoch, whatever the size or direction of a clock step. A same-timeline write stays inside [p − EA_PLAY_VALID_FRAMES, p + EA_MAX_IO_FRAMES), a span of exactly ring_frames that also contains the window before and after the write, so it never overwrites a ring slot holding another frame of the window computed from the current `p`. A reader that stalls after reading its window can see later writes lap it (a few IO cycles of the same timeline change neither `play_valid_from` nor `play_epoch`); the re-check of `play_written_until` catches that: every frame written after the driver published `p` lies below `p + EA_MAX_IO_FRAMES`, so the slot it overwrites held a frame below `p − EA_PLAY_VALID_FRAMES`, and the driver's release fence after publishing paired with the engine's acquire fence after copying guarantees that a reader which copied such a frame reloads a `p'` at or after `p` in `play_written_until`'s modification order. On the same timeline that `p'` is ≥ `p` and rejects the copy. It may instead be a lower value stored by a newer timeline (`BeginPlayTimeline` after a quick IO restart or a backward step); because `p'` is loaded with acquire before `play_valid_from` and `play_epoch`, and `BeginPlayTimeline` stores `play_valid_from = EA_PLAY_WINDOW_CLOSED` and the new `play_epoch` before its `play_written_until`, a reader that sees such a `p'` also sees that timeline's `play_valid_from` (or the closed marker) and `play_epoch`, and rejects the copy by the timeline check. A new timeline's first frames may land on slots of the old window; the close-first order of `BeginPlayTimeline` plus the engine's re-check after copying make the engine drop anything it copied across that switch. The window is wider than ring_frames/2 so HAL IO buffers up to 4096 frames, where `play_written_until` runs about two buffers ahead of the frames being sent, are not partly muted. The cost: frames of the old timeline not yet sent at a switch (at most about two IO buffers) are sent as silence. Pairs (`play_valid_from`, `play_epoch`) never repeat within one region (within an epoch each timeline starts later than the previous one, except that a timeline that has not started playing can be replaced by one starting earlier; its frames all lie after M(now), so the engine has sent none of them), which makes the timeline part of the re-check exact. A writer that never sets `play_valid_from`/`play_epoch` (both 0) behaves like one timeline from media time 0 on epoch 0 (only test stand-ins do this). The heartbeat play meters use the same window and re-check. `etheraudio shm tone` follows the same driver rules (it never zero-fills gaps).

Recording (network → apps): an RTP packet with extended timestamp R is written into the rec ring at media time `R + rec_latency_frames` (default 5 ms = 240), each stream channel into the device input channels the routes give it (7.6). The driver reads input for device sample time T from media time T + origin. The engine keeps the "future" half of the rec ring clean: on every RX thread wake it zeroes all frames in `[rec_zeroed_until, M_now + ring_frames/2)` and advances `rec_zeroed_until` (release). Packets landing at or after `M_now + ring_frames/2` or before `M_now` are counted as late/early and dropped.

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
| `kAudioStreamPropertyLatency`, output stream | `play_latency_frames` = 96 | `Stream::SetLatencyAsync` on the output stream |

Meaning, so the numbers are honest:

- Input: a sound sampled by the remote sender at media time t (AES67 timestamps mark the sampling instant) appears in our input stream at device time t + rec_latency_frames − origin. The input stream latency is exactly the receive buffer. The safety offset of 48 frames (1 ms) is the engine handoff margin: the RX thread writes a packet when it processes it (it polls every 1 ms), so the HAL must not read input frames newer than 1 ms. Apps add latency + safety offset + their IO buffer, so with the default 5 ms buffer they compensate 6 ms plus their buffer.
- Output: frames for device time T go out in the packet covering T once the media clock passes the packet end, that is up to one packet (48 frames) plus one TX wake (48 frames) after T, so 96 frames is the delay this Mac adds before the audio is on the wire. The far end plays the audio at its own configured latency after the RTP timestamp; that receiver setting cannot be known here and is not included (docs/ROUTING.md tells A/V operators to add the receiving device's latency).
- libASPL 3.1.2 has one device latency and one safety offset for both directions, so per-direction values go into the stream latencies. The same 48-frame safety offset on output only makes the HAL write 1 ms earlier, which also gives the TX thread margin.

Updates: when `rx_latency_ms` changes the engine stores the new `rec_latency_frames`; the driver's connector thread notices within 500 ms and requests one configuration change (9.3). Core Audio stops IO, applies, restarts IO and notifies listeners of the changed properties: a dropout of well under a second. The UI states this next to the setting.

## 4. Mach IPC (macOS only)

Unchanged message layout; the protocol version is the shm version.

launchd plist declares `MachServices = { "church.thebarn.etheraudio.engine.shm" = true }`. The driver's Info.plist lists the same name under `AudioServerPlugIn_MachServices`.

Engine (Rust, `ea_core::mach_ipc`, `cfg(target_os = "macos")`):
1. Allocate the region with `mach_vm_allocate` (page-aligned, zero-filled), size total_size(P, R) rounded up to the page size, initialise the header.
2. `mach_make_memory_entry_64(mach_task_self(), &size, addr, VM_PROT_READ | VM_PROT_WRITE, &entry, MACH_PORT_NULL)`.
3. `bootstrap_check_in(bootstrap_port, "church.thebarn.etheraudio.engine.shm", &service_port)`. If the check-in fails (engine not started by launchd, e.g. run by hand), log a warning and keep running without driver IPC. Developers test the driver through `install-dev.sh`, which runs the engine under launchd.
4. Serve loop on its own thread: `mach_msg` receive `ea_shm_request_t`; reply with `ea_shm_reply_t` to `msgh_remote_port` using `MACH_MSG_TYPE_MOVE_SEND_ONCE` for the reply header and `MACH_MSG_TYPE_COPY_SEND` for the entry descriptor. A request whose `proto_version` is not EA_SHM_VERSION (2) gets status 2 BAD_VERSION and MACH_PORT_NULL.

Messages (C layout, shared by both sides):

```c
#define EA_MACH_SERVICE      "church.thebarn.etheraudio.engine.shm"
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
- UDP destination: the stream's saved address and port (default port 5004). Multicast default range 239.69.0.0/16. Multicast TTL 16 (`IP_MULTICAST_TTL`), `IP_MULTICAST_IF` = selected interface address, loopback on (so local monitoring and local routing work). DSCP AF41 → `IP_TOS = 0x88`.

RTP receive:
- Accept L24 and L16, 48 kHz, 1–8 ms or 125/250/333 µs packet times (frames = payload_len / (channels × bytes_per_sample)), up to 64 channels per stream.
- Extend the 32-bit timestamp to 64 bits as the value congruent mod 2^32 closest to `M_now`.
- Join the multicast group on the selected interface (`IP_ADD_MEMBERSHIP`; `IP_ADD_SOURCE_MEMBERSHIP` when the SDP has a source-filter). Multicast streams bind `group:port`, unicast streams bind `0.0.0.0:port`, all with `SO_REUSEADDR` and `SO_REUSEPORT`, and packets are filtered by destination via `IP_PKTINFO` (Linux) / `IP_RECVDSTADDR` (macOS) when several groups share a port. (Unicast datagrams go to only one socket of a reuse group, so a multicast stream's socket must never be bound to the wildcard address.)
- Counters per stream: packets, bytes, lost (sequence gaps), late, early, malformed.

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

SDP parser accepts the above plus common Dante/RAVENNA variants: session-level or media-level `c=`, `a=rtpmap` L16/L24, `a=ptime` float, `a=framecount`, `a=ts-refclk`, `a=mediaclk` with offset, `a=source-filter`, `i=`, extra unknown attributes ignored, LF or CRLF. Each `m=` section is evaluated on its own (session-level `c=` and attributes as defaults); the first `m=audio` section with an L16/L24 payload type is used, whatever sections come before it.

### 5.1 EtherAudio SDP metadata

Media-level attributes appended after the last standard line of the generated SDP, in this order. Unknown `a=` attributes are ignored by RFC 4566 conforming receivers (section 5.13 of the RFC), so Dante and other AES67 gear see a plain AES67 stream; the Mac test confirms Dante Controller still lists and subscribes to the streams (13.9).

```
a=x-etheraudio-node:{node_id} {host}
a=x-etheraudio-group:{send_id} {part}/{parts} {first} {total}
a=x-etheraudio-group-name:{send_name}
a=x-etheraudio-labels:{label_1}|{label_2}|...|{label_n}
a=x-etheraudio-unused:{i},{j},...
```

- `node_id`: the sender's `node_id` (16 lowercase hex digits, 7.1). `host`: the sender's short hostname, control characters replaced by spaces, trimmed, at most 64 characters, may contain spaces (rest of line).
- `send_id`: the send's id (charset `A-Z a-z 0-9 - _ .`). `part`/`parts`: this stream's 1-based part number and the send's part count. `first`: the send position (1-based slot index) of this stream's channel 1 = (part − 1) × channels_per_stream + 1. `total`: the send's slot count (1..256).
- `send_name`: the send's name, rest of line, control characters replaced by spaces.
- `labels`: exactly n = this stream's channel count entries; entry i is the output channel name (7.1 `channel_names.outputs`) of the device output in that slot, or empty for an empty slot or an unnamed output. Each entry is at most 32 characters and is percent-encoded: `%` (0x25), `|` (0x7C), every byte below 0x20 and 0x7F become `%XX` (uppercase hex); other UTF-8 is literal. The line is omitted when every entry is empty.
- `unused`: comma-separated, ascending 1-based stream channel indexes whose slot is empty (sent silent). Omitted when there is none.

Parsing (`ea_core::sdp`): these attributes are read at media level, falling back to session level. `SdpStream` gains `pub ea: Option<EaMeta>`:

```rust
pub struct EaMeta {
    pub node_id: String,        // 16 lowercase hex
    pub host: String,
    pub send_id: String,
    pub part: u16,              // 1..=parts
    pub parts: u16,             // 1..=256
    pub first: u16,             // 1-based send position of stream channel 1
    pub total: u16,             // 1..=256
    pub send_name: String,
    pub labels: Vec<String>,    // empty, or exactly `channels` entries (decoded)
    pub unused: Vec<u16>,       // 1-based stream channel indexes, ascending
}
```

`ea` is Some only if `x-etheraudio-node` and `x-etheraudio-group` are both present and valid: node id 16 lowercase hex; send id valid; 1 ≤ part ≤ parts ≤ 256; first ≥ 1; first + channels − 1 ≤ total ≤ 256. A group-name line missing → `send_name` = send id. A labels line with a different entry count or a bad escape → `labels` empty. An unused line with an index outside 1..channels → `unused` empty. Malformed EtherAudio lines never make the SDP itself fail to parse. `generate()` writes the lines from `ea` when it is Some. Names and labels are cleaned again when shown (`name_from_sdp` rules).

### 5.2 SAP

SAP (RFC 2974), unchanged rules:
- Send to 239.255.255.255:9875 (TTL 16), every 30 s per stream, plus once immediately on creation; send a deletion message (T bit) on removal and on clean shutdown. One announcement per enabled send part.
- Header: V=1, A=0 (IPv4), R=0, T, E=0, C=0, auth len 0, msg id hash = 16-bit hash of SDP origin line, originating source = interface IPv4, then `application/sdp\0`, then SDP.
- Listen on the same group/port; keep a table of discovered streams keyed by (origin ip, msg id hash); when an announcement arrives whose SDP `o=` username, session id and origin address match an existing entry, it replaces that entry (a new session_version changes the hash, so the old entry must not linger); expire entries after 120 s without an announcement; delete on deletion message. A deletion whose payload has a usable `o=` line (a full SDP or the `o=` line alone) removes only the entry with the same `o=` identity, and only if the deletion's session_version is ≥ the entry's (deleting an older version never removes its replacement). The 16-bit msg id hash is not unique (some senders reuse one value, or 0, for all their sessions), so only a deletion without a usable `o=` line removes by (SAP origin, msg id hash), and never for hash 0. Our own announcements are listed too, flagged `local: true`; received packets never replace or remove those entries (only our announcer does).
- Discovered ids are `{origin_ip}-{sess-id}` for `o=- <digits>`, else `{origin_ip}-h{16 hex digits}` (hash of username and session id), so every `o=` identity gets its own URL-safe id.
- Flood limits: at most 512 remote entries (new sessions beyond that are dropped and counted until entries expire), SDPs up to 4096 bytes, and at most 64 datagrams read per loop iteration so our announcements, expiry and shutdown are never starved.
- New: every change of the discovery table (insert, replace, expire, delete) sets `Engine::routing_dirty` (7.6).

## 6. PTP (ea_core::ptp)

Unchanged.

- IEEE 1588-2008 (PTPv2) over UDP/IPv4, multicast 224.0.1.129, event port 319, general port 320, domain 0 (configurable), E2E delay mechanism. Also accept PTPv2.1 (1588-2019) messages (versionPTP minor 1).
- Message types: Sync, Delay_Req, Follow_Up, Delay_Resp, Announce. Ignore others (incl. Management, Signaling, PTPv1 packets).
- Software timestamps: Linux `SO_TIMESTAMPNS` (CLOCK_REALTIME → converted to host_ns using a sampled REALTIME−MONOTONIC offset); macOS `SO_TIMESTAMP` (µs) similarly converted. If no kernel timestamp is available, use `host_ns` immediately after recv.
- BMCA: dataset comparison per 1588 9.3.4 (priority1, clockClass, clockAccuracy, offsetScaledLogVariance, priority2, clockIdentity, then stepsRemoved). Foreign master qualification: 2 Announces within 4 announce intervals. Announce timeout 3 intervals.
- Follower servo: offset = t2 − t1 − mean_path_delay; delay = ((t2 − t1) + (t4 − t3)) / 2 using two-step correction fields. Median-of-5 filter on delay, PI servo on offset (kp 0.7, ki 0.3 per sync, frequency clamp ±500 ppm). Step if |offset| > 1 ms (increment epoch). Locked when |offset| < 50 µs for 8 consecutive syncs; unlocked after one announceReceiptTimeout (3 announce intervals with no Announce, which also drops the master), after no Sync for max(2 s, 16 sync intervals), or when |offset| > 1 ms.
- Leader mode (config `ptp.mode`: `follower` | `auto` | `leader`; default `auto`): in `auto`, become leader if no qualified foreign master after 4 announce intervals AND our dataset wins BMCA against any that appear later. Our defaults: priority1 250, clockClass 248, accuracy 0xFE, variance 0xFFFF, priority2 250, so any Dante or dedicated grandmaster wins. Leader sends Announce every 1 s (logAnnounceInterval 0), two-step Sync + Follow_Up every 125 ms (logSyncInterval −3), answers Delay_Req with Delay_Resp. Our time = free-run media clock (CLOCK_REALTIME-based, TAI offset 37 s, currentUtcOffsetValid set). The auto-mode listen period is max(4 announce intervals, 8 s) (8 s = 4 × the AES67 default announce interval of 2 s, so one lost Announce does not make us lead), and an auto port does not start leading while a foreign master that beats our dataset is still announcing (not timed out per its own interval), even if not yet qualified (or no longer qualified). This applies to a follower too: when its master drops out of qualification (late or lost Announces) but has not timed out, the port stays follower in holdover; it leads only after the master times out and the listen period passes, or at once if a still-qualified master starts advertising a dataset worse than ours. Set DSCP EF (0xB8) on PTP sockets, TTL 1.
- Clock identity: EUI-64 from the interface MAC (insert FF FE), or random if unavailable.
- Pure logic (parse, serialize, BMCA, servo) is platform-independent and unit tested; sockets live in the engine.

## 7. Engine (`etheraudiod`)

CLI: `etheraudiod [--config PATH] [--interface NAME] [--api-bind ADDR] [--shm-name NAME] [--no-ptp] [--log-level LEVEL] [--version]`.

Threads:

| Thread | Priority | Job |
| --- | --- | --- |
| tx | real-time (macOS: `thread_policy_set` TIME_CONSTRAINT, period 1 ms; Linux: SCHED_FIFO 70 if permitted, else normal) | wake each 1 ms on an absolute deadline; for every enabled send stream send all due packets |
| rx | real-time | poll all subscribed sockets (1 ms timeout), write samples into the rec ring through each stream's channel map, zero future rec frames, clear released inputs, update counters |
| ptp | normal | PTP follower/leader, publishes clock anchor ≥ every 100 ms |
| sap | normal | announce + discovery |
| api | normal | HTTP server (tiny_http), config changes, RCU reclaim, failed-stream retry, routing refresh (7.6) |
| mach (macOS) | normal | shm IPC server |
| heartbeat | normal | engine_heartbeat_ns every 50 ms, meters |
| netwatch | normal | interface checks, restart on interface change |

Real-time rules (tx, rx): no allocation, no locks, no logging, no syscalls other than socket send/recv/poll and clock reads. Streams and channel maps are preallocated; config and routing changes publish a new immutable stream table through an atomic pointer swap (RCU style: old table freed by the api thread after a 100 ms grace period). Counters are atomics.

### 7.1 Config file, version 2

JSON, created with defaults if missing, written atomically via temp file + rename (fsync). Example (a migrated 0.0.1 file plus a 32-channel send and some routes):

```json
{
  "version": 2,
  "node_id": "3f9c2a1b7d4e6f80",
  "device_name": "EtherAudio",
  "channels": { "outputs": 64, "inputs": 64 },
  "interface": "",
  "rx_latency_ms": 5.0,
  "ptp": { "mode": "auto", "domain": 0, "priority1": 250, "priority2": 250 },
  "api": { "bind": "127.0.0.1:47800" },
  "channel_names": {
    "outputs": { "1": "Kick", "2": "Snare" },
    "inputs": { "17": "Stage L", "18": "Stage R" }
  },
  "sends": [
    {
      "id": "tx-1", "name": "foh-mac 1-8", "enabled": true,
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
  "sources": [
    {
      "key": "ea-9b0e4d2c1a7f3e65-send-1", "kind": "etheraudio",
      "name": "Band", "label": null, "host": "stage-mac",
      "node_id": "9b0e4d2c1a7f3e65", "send_id": "send-1",
      "origin_ip": "192.168.1.31", "session": null,
      "channels": 16, "labels": ["Kick", "Snare"], "unused": [],
      "manual": false,
      "streams": [
        { "part": 1, "sdp": "v=0\r\n..." },
        { "part": 2, "sdp": "v=0\r\n..." }
      ]
    }
  ],
  "routes": [
    { "input": 1, "source": "ea-9b0e4d2c1a7f3e65-send-1", "channel": 1 },
    { "input": 2, "source": "ea-9b0e4d2c1a7f3e65-send-1", "channel": 2 }
  ]
}
```

Fields (missing fields take defaults; unknown fields are rejected by `PUT /api/v1/config` with 400 and ignored with a warning when loading a file):

| Field | Type | Default | Rules |
| --- | --- | --- | --- |
| `version` | int | 2 | 2. A file or PUT body with `version` 1 (or no `version` and a `tx_streams`/`rx_streams` key) is migrated (7.2) |
| `node_id` | string | random | 16 lowercase hex digits from the OS RNG, generated when missing or invalid at load and then saved; never changes afterwards. `PUT /api/v1/config` may not change it (400) |
| `device_name` | string | `EtherAudio` | 1..64 characters (informational; the Core Audio device name stays `EtherAudio`) |
| `channels.outputs`, `channels.inputs` | int | 64, 64 | 1..256 each |
| `interface` | string | `""` | as 0.0.1 |
| `rx_latency_ms` | number | 5.0 | 0.25..100; `rec_latency_frames = max(1, round(ms × 48))` (12..4800) |
| `ptp`, `api` | object | | as 0.0.1 |
| `channel_names.outputs`, `channel_names.inputs` | object | `{}` | keys decimal channel numbers `"1"`.. up to the count, no leading zeros; values 1..32 characters, one line, no control characters, trimmed. Empty strings are removed on save |
| `sends` | array | see initial | ≤ 64 sends, ≤ 256 streams in total across all sends; 7.3 |
| `sources` | array | `[]` | remembered sources, ≤ 512; 7.4 |
| `routes` | array | `[]` | ≤ `channels.inputs` entries; 7.5 |

Send object:

| Field | Type | Rules |
| --- | --- | --- |
| `id` | string | 1..64 of `A-Z a-z 0-9 - _ .`, unique among sends (send ids and stream ids are separate namespaces: a migrated send `tx-1` keeps a stream `tx-1`) |
| `name` | string | 1..100 characters, one line, not blank (files with a blank name from migration are fixed by migration) |
| `enabled` | bool | default true |
| `channels_per_stream` | int | 1..8, default 8 |
| `port` | int | default port for streams created later, 1..65535, not 319/320/9875, default 5004 |
| `slots` | array of int or null | length 1..256; ints are device outputs 1..`channels.outputs`, no duplicates within the send; the last entry is not null; at least one int |
| `streams` | array | exactly ceil(len(slots) / channels_per_stream) entries, `part` = 1, 2, … in order |
| `streams[].id` | string | stream id, same charset, unique among the streams of all sends; session id = `session_id_for(id)` |
| `streams[].name` | string or null | null = computed name (7.3); else 1..128 characters, one line |
| `streams[].dest` | string | IPv4; `""` only until the automatic address is assigned (SPEC 0.0.1 dest rule below) |
| `streams[].port` | int | 1..65535, not 319/320/9875 |

No two streams (of any sends) may use the same (dest, port). Stream addresses follow the 0.0.1 rules for unicast/multicast and reserved groups.

`dest` empty at creation = auto `239.69.{ip_octet4}.{n}`, where n is the lowest value 1..254 not used by another send stream's resolved destination and, when the address is saved, not announced (SAP, any port) as the destination of a discovered stream of another sender (if only such groups are left, the lowest of them is used). The engine resolves it once, when the stream is created (or when the config is first loaded), and saves the concrete address in the config, so deleting other streams never moves a stream's address. Dante receivers subscribe by address, so it must stay stable. Exception: while the engine runs on an automatically chosen interface that is only a fallback (loopback, or any interface used because the configured one was not usable), empty destinations are resolved in memory and not saved. Whether that is the case is decided on every config change from the configured name in effect for the new config, so pinning the interface in use or clearing the setting while running on a non-loopback interface ends the exception, and that same change saves the destinations: the addresses the streams use at that moment, not re-resolved (a stream that already sits on an announced group keeps its address and the status warns about it); only streams added in the same change skip announced groups. Hosts whose addresses share the last octet (common on link-local 169.254/16 networks) can still end up on one group (the SAP table is empty right after start, and announcements arrive every 30 s): the status reports `warning` on an enabled send stream while a discovered stream of another sender announces the same dest and port. The engine never moves a saved address by itself (receivers are subscribed to it); the user sets another `dest`. More than 254 automatic streams on one host is a 400 ("no free automatic multicast address; set an address").

Initial config (no file): defaults, a fresh `node_id`, and one send `{ "id": "send-1", "name": "{hostname}", "slots": [1..8], "streams": [{ "part": 1, "id": "send-1.1", "name": null, "dest": "", "port": 5004 }] }`, announced as `{hostname} 1-8` like 0.0.1.

`interface` empty = first non-loopback, up, IPv4 interface, ranked: wired-style names (en*/eth*/enp*) with multicast that are not wireless, then wireless ones with such names, then any with multicast, then any. Wireless is taken from the OS interface type, not the name, because on macOS Wi-Fi is `en0` like Ethernet: macOS SystemConfiguration (`SCNetworkInterfaceCopyAll`, type `kSCNetworkInterfaceTypeIEEE80211`), Linux `/sys/class/net/<name>/wireless` or `phy80211`. At start the engine waits up to 30 s for such an interface (launchd starts it before DHCP is done) and only then falls back to loopback, with a warning in the status (`interface_error`). A configured interface (config or `--interface`) is waited for the same way: up to 30 s for it to exist with IPv4 (a link-local-only Dante NIC self-assigns 169.254.x only after the DHCP timeout, often after Wi-Fi has an address), and only then the engine falls back to automatic selection (and, if nothing else is usable either, to loopback), with a warning in the status. While running, the engine checks the interface every 3 s and exits with status 1 (launchd restarts it) when the selected interface vanished or its IPv4 address changed, or, unless the configured name names the selected interface, when a better interface appeared (a real one while on loopback, a wired non-wireless one while on a wireless or non-wired one, or the configured one). The configured interface is read from the current config on every check (unless `--interface` overrides it), so changing `interface` through the API or `etheraudio interface set|auto` restarts the engine when the new setting names another available interface or, when it is cleared to automatic, automatic selection would now pick another interface than the one in use (the "better only" rule above applies only to changes of the network, not of the setting), and setting it to the interface in use pins that interface, however it was chosen at start. `interface_error` is computed on each status request from the configured name in effect now, so clearing or correcting the setting clears a stale warning without a restart.

An existing config file that cannot be parsed or validated (after migration) is renamed to `config.json.bad-<unix seconds>` and replaced by the initial config, so the API always comes up.

### 7.2 Migration from 0.0.1

`migrate::v1_to_v2(v1: &serde_json::Value, hostname: &str) -> Result<(Config, Vec<String> /* notes for the log */), ConfigError>`, used when loading a file and for `PUT /api/v1/config` bodies with version 1. Rules:

1. Copy `device_name`, `interface`, `rx_latency_ms`, `ptp`, `api`. `channels` = 64 x 64. Generate `node_id`.
2. Each `tx_streams[i]` T becomes a send with `id` = T.id, `enabled` = T.enabled, `channels_per_stream` = 8, `port` = T.port, `slots` = [T.first_channel ..= T.first_channel + T.channels − 1], and one stream `{ part: 1, id: T.id, name: N, dest: T.dest, port: T.port }`, where N = T.name if not blank, else `{hostname} {first}-{last}` (the name 0.0.1 announced). The send `name` = N cut to 100 characters. Keeping the stream id keeps the SDP session id; keeping the explicit name keeps the announced `s=`; keeping dest and port keeps the address. Dante subscriptions to 0.0.1 streams therefore survive the upgrade (the SDP gains the 5.1 lines and a new session_version).
3. Each `rx_streams[i]` S (enabled or not) whose SDP passes `parse_rx_sdp` becomes a remembered source (7.4) with `manual: true`, `label` = S.name if it differs from the cleaned SDP name else null, `streams: [{ part: 1, sdp: S.sdp }]`, key per 7.4 (an EtherAudio SDP gets its `ea-` key; 0.0.1 SDPs have no metadata and get an `aes67-` key). Two rx streams with the same key merge into one source.
4. For each enabled S, in list order, routes `{ input: S.first_channel + i, source: key, channel: i + 1 }` for i in 0..channels. A later stream that covers an input already routed replaces that route and adds a note ("input 12 was used by two receive streams; the later one wins").
5. Unparsable rx SDPs are dropped with a note. The result is validated; on failure the whole file goes the `.bad-` way.
6. Before writing the migrated file, the original is copied to `config.json.v1-backup` (or `config.json.v1-backup-<unix seconds>` if that exists). The notes are logged at info level.

### 7.3 Sends: slots, streams and packing (`sends.rs`, pure)

A send S has `slots[0..n)` (each a device output or empty) and `cps = channels_per_stream`. It is announced as `parts = ceil(n / cps)` streams. Stream (part) k, 1-based, carries slots `[(k−1)·cps, min(k·cps, n))`; its channel count is that length (every part but the last has exactly cps channels); stream channel i (1-based) is slot (k−1)·cps + i − 1; an empty slot is sent as silence. The *send position* of a slot is its 1-based index; receivers address send channels by position.

Part name: `streams[k].name` if set, else `"{send name} {a}-{b}"` with a = (k−1)·cps + 1 and b = k·cps (the full capacity, so the last part keeps its name while it fills up: "Stage Mix 17-24" even when it carries 4 channels). Names are cut to 128 characters.

Operations (each followed by *reconcile*):

- `create(name, outputs)`: outputs deduplicated keeping the first occurrence, in the given order; slots = outputs.
- `add(outputs)`: for each output not already in the send, in the given order: put it in the lowest-index empty slot if there is one, else append it.
- `remove(outputs)`: every slot holding one of them becomes empty; then trailing empty slots are removed. If no output is left the operation fails (400, "A send needs at least one channel. Delete the send instead.").
- `set_slots(slots)`: replaces the list (validated as 7.1); used by the API for exact layouts and reordering.
- `set_channels_per_stream(cps)`: slots unchanged; part boundaries move (receivers of parts after the first may need re-routing; the UI warns).
- `compact()`: slots = the non-empty slots in order (the UI calls this "Tidy up" and warns that receivers may need re-routing).

Reconcile: needed = ceil(n / cps). Parts 1..min(old, needed) keep their id, name, dest and port. Missing parts are created with id `"{send id}.{k}"` (if another stream has it, `"{send id}.{k}-{m}"` with the smallest free m ≥ 2), name null, dest `""` (resolved by the dest rule on apply), port = the send's `port`. Parts above `needed` are removed (their SAP deletion is sent).

Stability guarantees (tested, 13.3): an `add` never changes the output carried by any existing slot, never changes the id, dest, port or name of an existing part, and only changes the channel count of the last part (when it appends into it) or adds parts. A `remove` never changes the output carried by any remaining slot; it only shrinks or removes trailing parts.

Channel list text (API, CLI, UI): items separated by commas, each `N` or `A-B` (A ≤ B), spaces ignored, 1-based, at most 256 resulting channels, each within 1..count; duplicates keep the first occurrence. Errors: "'{item}' is not a channel number or range", "channel {n} is outside 1..{count}". `format_channel_list(slots)` prints the non-empty slots' outputs in slot order with ascending runs merged ("1-8, 10, 12-16").

Bandwidth estimate shown by the UI and API: per stream (54 + 144 × channels) bytes × 1000 packets/s × 8 bit (Ethernet + IP + UDP + RTP headers plus 48 frames × 3 bytes per channel); 8 channels ≈ 9.6 Mbit/s.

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
- EtherAudio: `ea-{node_id}-{send_id}`, from the SDP metadata (5.1). The IP address is not part of it.
- AES67: `aes67-{h}` where h = 16 lowercase hex digits of FNV-1a 64 over `username \0 session \0 origin_ip` of the SDP `o=` line, computed when the source is first remembered and then kept even if the origin changes (see matching). On a collision with an existing remembered key, append `-2`, `-3`, ….

Remembered source (config `sources[]`):

| Field | Meaning |
| --- | --- |
| `key`, `kind` | `etheraudio` or `aes67` |
| `name` | last seen display name: EtherAudio send name, or the cleaned AES67 `s=` |
| `label` | user-given name or null; shown instead of `name` when set |
| `host` | EtherAudio: sender hostname. AES67: host label (below) |
| `node_id`, `send_id` | EtherAudio only, else null |
| `origin_ip` | last seen `o=` address |
| `session` | AES67 only: `"{username} {session id}"` of the `o=` line, else null |
| `channels` | EtherAudio: last seen `total`; AES67: stream channels |
| `labels` | EtherAudio: per-position labels (length ≤ channels, `""` for none); AES67: `[]` |
| `unused` | EtherAudio: positions that are empty slots at the sender; AES67: `[]` |
| `manual` | true for sources added by SDP (API `POST /api/v1/sources`) or migrated from 0.0.1: kept even without routes |
| `streams` | last known SDP text per part: `[{ part, sdp }]`; AES67 has exactly part 1 |

Live source list (`build_sources`), recomputed whenever discovery, config or subscription state changes (cheap; at most a few thousand channels):

1. Local sends: every send of our own config becomes an EtherAudio source with key `ea-{our node_id}-{send id}`, `local: true`, present iff the send is enabled, streams from our own generated SDPs (`Engine::tx_sdp`). Local SAP entries (`local: true` in discovery) are ignored here (same data).
2. Each remote discovered stream with valid `ea` metadata contributes part `ea.part` to the source `ea-{node_id}-{send_id}`; channels = the `total` of the most recently seen part; labels and unused positions are assembled from all present parts (position `first + i − 1`).
3. Each remote discovered stream without metadata is an AES67 source, matched to a remembered source in this order:
   a. a remembered AES67 source with the same `session` and `origin_ip`;
   b. otherwise, if exactly one remembered AES67 source with the same cleaned name and the same channel count is not matched by any present stream under rule a: that source (the device got a new address after DHCP or a reboot); its `origin_ip`, `session` and SDP are updated in the config and the engine logs "source {name} moved to {ip}";
   c. otherwise a new, unremembered source with a fresh key.
4. Remembered sources not matched by any present stream are listed with `present: false` (state "waiting for source"), using their stored data.

Host grouping (`host_key`, `host` label): local sources `local` / "This Mac ({hostname})"; EtherAudio sources `ea-{node_id}` / sender hostname; AES67 sources `ip-{origin_ip}` / the longest common prefix of the names of all AES67 sources at that origin with trailing spaces, `:` and `-` removed, if it is at least 3 characters, else the origin IP.

Updating remembered data: when a present stream matched to a remembered source carries a different SDP for the fields that matter for receiving (address, port, channel count, encoding, payload type, packet time, source filter, timestamp offset) or a different name, labels, unused list or total, the stored copy is updated and the config saved (at most once per 10 s per source; a pending update is saved by the next change or the next 10 s tick). Plain session-version changes do not cause a save.

Pruning: on every config apply, remembered sources with no route and `manual: false` are removed. Routing a channel of an unremembered source remembers it (copying its present parts' SDPs).

### 7.5 Routes

`routes[]`: `{ "input": i, "source": key, "channel": c }`, at most one per input (fan-out = several inputs naming the same source channel). Validation: 1 ≤ i ≤ `channels.inputs`; `source` is the key of a remembered source; 1 ≤ c ≤ that source's `channels`. Routes are kept when their source is absent or shrank (they show "waiting for source").

Route operations (`routing.rs`), applied in order on a copy, all or nothing (`POST /api/v1/routes/batch`):

| Op | JSON | Effect |
| --- | --- | --- |
| set | `{ "op": "set", "input": i, "source": k, "channel": c }` | input i takes source k channel c (replaces what it had) |
| clear | `{ "op": "clear", "input": i, "count": n }` | inputs i..i+n−1 lose their routes (`count` default 1; unrouted inputs are fine) |
| map | `{ "op": "map", "source": k, "first_channel": c, "first_input": i, "count": n }` | 1:1: channel c+j → input i+j for j in 0..m, m = min(n, channels − c + 1, inputs − i + 1); `first_channel` default 1, `count` default "as many as fit". Empty slots (unused positions) are routed too (silent), so positions line up |
| clear_source | `{ "op": "clear_source", "source": k }` | removes every route from k |
| clear_all | `{ "op": "clear_all" }` | removes every route |

`set` and `map` accept the key of a present but unremembered source (it becomes remembered) or of a remembered one; anything else is 400 (`ops[2]: no source "x"`). Channel and input bounds use the source's current `channels` and the configured input count.

### 7.6 Receive plan and real-time receive path

`routing::plan(config, sources) -> Plan` (pure):

1. For each route (input i, key K, channel c): find the source. Find the part carrying c: AES67 part 1, stream channel c; EtherAudio: the part k whose [first, first + channels − 1] (from the present SDP if present, else the stored SDP) contains c, stream channel c − first + 1; if no SDP of the source covers c, the route is *unplaced* (state waiting).
2. Group placed routes by (K, k) into subscriptions with id `"{K}#{k}"`, SDP = the present SDP if the part is present, else the stored one. Each subscription has a channel map: for each stream channel j, the inputs it feeds.
3. At most 256 subscriptions (`MAX_RX_STREAMS`). If more are needed, subscriptions beyond 256 in key order are not created and their routes get state `error` "too many network streams (256)".
4. An SDP that fails `parse_rx_sdp` (unsupported format) makes the routes of that subscription `error` with the parse message.

Applying a plan (`Engine::refresh_routing`, on the api thread; called after every config change, and every 500 ms from the api loop when `routing_dirty` is set; route states are computed on request and need no re-plan):
- A subscription whose `RxParams` equal those of the existing runtime with the same id reuses that runtime (no new socket, counters keep counting, no glitch for the other channels of that stream). Otherwise a new runtime is created (socket, join), its backlog discarded as in 0.0.1. Runtimes no longer planned are dropped after the table that used them is retired (leaving the group).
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

`ea_core::l24::decode_to_ring_mapped(payload, encoding, channels, ring, at, starts, dsts)` decodes each sample once and stores it into every destination of its channel; channels with no destination are skipped (RT-safe). Inputs that no stream writes stay zero through the rec ring maintenance.

Released inputs: when the rx thread first reads a table whose `generation` differs from the last it saw, it zeroes the channels in `released_inputs` over `[M_now, min(rec_written_until, M_now + ring_frames/2))` before processing packets, so an input whose source changed or was removed does not play up to one receive buffer of the old source (bounded: at most 256 channels × 8192 frames, typically one receive buffer, once per change).

Poll array: fixed `[pollfd; 256]`. After `poll` the rx thread re-reads the table; if its `generation` equals the one the pollfds were built from, entry i belongs to pollfd i; otherwise it matches by fd (as 0.0.1).

Route state (per route, computed on request from the plan and the runtime counters; `now` = host ns):

| State | Condition |
| --- | --- |
| `receiving` | its subscription received a packet within the last 1 s |
| `connecting` | subscribed less than 3 s ago, no packet yet |
| `no_audio` | the stream is announced (present) but no packet within the last 1 s, subscribed for at least 3 s |
| `waiting` | the source or the part carrying the channel is not present, or the route is unplaced, and no packet within the last 1 s |
| `error` | the subscription has a socket error, an unsupported SDP, or the 256-stream limit; `error` holds the message |

### 7.7 Transmit counters

Per send stream: `packets`, `bytes`, `underruns`, `start_silence`, `skipped`, `send_errors`. For a packet [s, s+48) built while `driver_state == 1` (packets while the driver is idle count in neither):

- window empty (closed marker, epoch mismatch): `start_silence` (a play timeline is about to begin);
- otherwise let the missing frames be those of [s, s+48) outside the copied range; if any missing frame is ≥ the window's `valid_from`: `underruns` (a real gap while playing); else if any frame is missing: `start_silence` (only frames before the timeline started are silent);
- the re-check after copying fails: if `play_valid_from` or `play_epoch` changed (a new timeline began): `start_silence`; if the copy was lapped: `underruns`.

So underruns mean real gaps during steady playback; starting and restarting playback only moves `start_silence`. `build_tx_packet` returns `(len, PacketFill)` with `enum PacketFill { Full, StartSilence, Underrun }`.

### 7.8 HTTP API

JSON, UTF-8. Errors `{ "error": "message" }` with 4xx/5xx; messages are plain sentences a volunteer can read. Requests other than GET/HEAD are rejected with 403 if they carry an `Origin` that is not `http://` plus an allowed Host, and with 415 if they have a body without `Content-Type: application/json`. Every request must carry `Host: 127.0.0.1:port` or `localhost:port` (403 otherwise). Body limit 1 MiB. Responses carry `Cache-Control: no-store`, `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`; UI responses also `Content-Security-Policy: default-src 'self'; img-src 'self' data:; style-src 'self'; script-src 'self'; connect-src 'self'; frame-ancestors 'none'` (the UI uses no inline scripts or `style=` attributes; JS sets styles through the CSSOM).

| Method | Path | Body → result |
| --- | --- | --- |
| GET | `/api/v1/status` | status (below) |
| GET | `/api/v1/config` | config v2 JSON |
| PUT | `/api/v1/config` | full config (v2, or v1 which is migrated) → validated, applied, saved; returns config. A change of `channels` schedules the restart (3.3) |
| GET | `/api/v1/interfaces` | as 0.0.1 |
| GET | `/api/v1/discovered` | as 0.0.1, each entry plus `ea` (EaMeta as JSON or null) and `source_key` |
| GET | `/api/v1/device` | device (below) |
| PUT | `/api/v1/device/channels` | `{ "outputs": P, "inputs": R, "prune": false }` → 200 device, or 409 conflicts |
| PUT | `/api/v1/device/latency` | `{ "rx_latency_ms": x }` → 200 device |
| GET | `/api/v1/channel-names` | `{ "outputs": {"1": "Kick"}, "inputs": {...} }` |
| PUT | `/api/v1/channel-names` | `{ "outputs"?: {...}, "inputs"?: {...} }` merged into the stored names (`""` deletes) → the full names |
| GET | `/api/v1/sends` | `[send]` |
| POST | `/api/v1/sends` | `{ "name", "outputs": [1,2] or "1-32", "channels_per_stream"?: 8, "port"?: 5004, "enabled"?: true }` → 201 send |
| GET | `/api/v1/sends/{id}` | send |
| PATCH | `/api/v1/sends/{id}` | `{ "name"?, "enabled"?, "add_outputs"?, "remove_outputs"?, "slots"?, "channels_per_stream"?, "port"? }` → send. `slots` may not be combined with add/remove. Applied in the order name, enabled, port, remove, add, slots, channels_per_stream |
| POST | `/api/v1/sends/{id}/compact` | no body → send |
| PATCH | `/api/v1/sends/{id}/streams/{part}` | `{ "name"?: string or null, "dest"?: "239.69.20.9", "port"?: 5006 }` → send |
| DELETE | `/api/v1/sends/{id}` | 204 |
| GET | `/api/v1/sources` | `[source]` (live list, 7.4 order) |
| POST | `/api/v1/sources` | `{ "sdp": "...", "label"?: "..." }` → 201 source (remembered, `manual: true`) |
| PATCH | `/api/v1/sources/{key}` | `{ "label"?: string or null, "manual"?: bool }` → source |
| DELETE | `/api/v1/sources/{key}` | 204; forgets the source and removes its routes |
| GET | `/api/v1/routes` | `{ "inputs": R, "routes": [ { "input", "source", "channel", "state", "error" } ] }` sorted by input |
| PUT | `/api/v1/routes` | `{ "routes": [ { "input", "source", "channel" } ] }` → replaces all; result as GET |
| POST | `/api/v1/routes/batch` | `{ "ops": [ ... ] }` (7.5) → result as GET plus `"changed": n` (routes added, replaced or removed) |
| GET | `/api/v1/matrix` | everything the matrix UI needs in one call (below) |
| GET | `/api/v1/meters` | `{ play: [dBFS × P], rec: [dBFS × R] }` peak over last 100 ms, floor −120 |
| any | `/api/v1/tx…`, `/api/v1/rx…` | 410 `{ "error": "This endpoint was removed in 0.0.2. Use /api/v1/sends and /api/v1/routes." }` |
| GET | `/`, `/index.html`, `/app.js`, `/matrix.js`, `/style.css`, `/brand.css`, `/brand/logo.svg`, `/brand/favicon.svg` | web UI (12) |

Unknown fields in request bodies are 400 (`deny_unknown_fields`). Ids and keys in paths are percent-decoded. 404 for unknown sends, parts and sources.

Status (`GET /api/v1/status`):

```json
{
  "version": "0.0.2", "hostname": "foh-mac", "node_id": "3f9c2a1b7d4e6f80",
  "interface": "en0", "ip": "192.168.1.20", "interface_error": null,
  "engine_state": 2, "sample_rate": 48000,
  "channels_play": 64, "channels_rec": 64,
  "channels_configured": { "outputs": 64, "inputs": 64 },
  "restart_pending": false,
  "rx_latency_ms": 5.0,
  "latency": { "input_frames": 240, "output_frames": 96, "safety_offset_frames": 48 },
  "uptime_s": 12, "discovered_dropped": 0,
  "clock": { "mode": "auto", "role": "follower", "locked": true, "ptp_enabled": true, "identity": "...", "gm_identity": "...", "offset_ns": 120, "mean_path_delay_ns": 4100, "epoch": 0 },
  "driver": { "connected": true, "io_running": true, "channels_play": 64, "channels_rec": 64,
              "rec_latency_frames": 240, "updating": false, "in_sync": true },
  "tx": [ { "id": "send-1.1", "send": "send-1", "part": 1, "name": "foh-mac 1-8", "enabled": true,
            "error": null, "warning": null, "dest": "239.69.20.1", "port": 5004, "channels": 8,
            "outputs": [1, 2, 3, 4, 5, 6, 7, 8],
            "packets": 0, "bytes": 0, "underruns": 0, "start_silence": 0, "skipped": 0, "send_errors": 0 } ],
  "rx": [ { "id": "ea-9b0e4d2c1a7f3e65-send-1#1", "source": "ea-9b0e4d2c1a7f3e65-send-1", "part": 1,
            "name": "Band 1-8", "enabled": true, "error": null, "channels": 8, "inputs": [1, 2],
            "dest": "239.69.31.1", "port": 5004, "origin_ip": "192.168.1.31", "state": "receiving",
            "packets": 0, "bytes": 0, "lost": 0, "late": 0, "early": 0, "malformed": 0, "receiving": true } ],
  "routes": { "total": 2, "receiving": 2, "connecting": 0, "no_audio": 0, "waiting": 0, "error": 0 }
}
```

`channels_play`/`channels_rec` are the running region's counts; `channels_configured` the saved ones; `restart_pending` true between a count change and the restart. `driver.channels_*`, `rec_latency_frames` and `updating` come from the header fields 240..252 (0/false when the driver never wrote them). `driver.in_sync` = connected and the driver's counts equal the region's and its latency equals `rec_latency_frames` and not updating. `tx` lists every part of every send (`enabled` = the send's flag). `rx` lists subscriptions. `error` and `warning` are strings or null.

Device (`GET /api/v1/device`):

```json
{
  "outputs": 64, "inputs": 64,
  "running": { "outputs": 64, "inputs": 64 },
  "restart_pending": false,
  "rx_latency_ms": 5.0,
  "latency": { "input_frames": 240, "output_frames": 96, "safety_offset_frames": 48,
               "input_ms": 6.0, "output_ms": 3.0 },
  "core_audio": { "connected": true, "outputs": 64, "inputs": 64, "input_latency_frames": 240,
                  "updating": false, "in_sync": true },
  "limits": { "channels_min": 1, "channels_max": 256, "rx_latency_ms_min": 0.25, "rx_latency_ms_max": 100 }
}
```

`input_ms` = (input_frames + safety_offset_frames) / 48 and `output_ms` = (output_frames + safety_offset_frames) / 48: what apps add before their own buffer.

`PUT /api/v1/device/channels`: both counts 1..256 (400 otherwise). If unchanged: 200 without restart. If smaller counts would leave routes to inputs above R, send slots holding outputs above P, or channel names above the counts, and `prune` is not true: 409

```json
{ "error": "Some routes and sends use channels that would no longer exist.",
  "conflicts": { "routes": [65, 66], "send_outputs": [ { "send": "send-2", "outputs": [70, 71] } ],
                 "names": { "outputs": 2, "inputs": 0 } } }
```

With `prune: true` those routes are removed, those slots emptied (then trailing empties trimmed; a send left with no outputs is deleted) and those names dropped, then the change is applied. Success: 200 device with `restart_pending: true`, and the restart is scheduled (3.3).

`PUT /api/v1/device/latency`: `rx_latency_ms` finite, 0.25..100 (400: "The receive buffer must be between 0.25 and 100 ms."). Applied live (new stream table, header field), saved.

Send JSON:

```json
{ "id": "send-2", "name": "Stage Mix", "enabled": true, "channels_per_stream": 8, "port": 5004,
  "slots": [1, 2, null, 4, 5, 6, 7, 8, 9, 10],
  "outputs": "1-2, 4-10", "channel_count": 9, "bandwidth_mbps": 15.1,
  "streams": [ { "part": 1, "id": "send-2.1", "name": "Stage Mix 1-8", "custom_name": false,
                 "first": 1, "channels": 8, "dest": "239.69.20.2", "port": 5004,
                 "outputs": [1, 2, null, 4, 5, 6, 7, 8], "sdp": "v=0\r\n...",
                 "packets": 0, "underruns": 0, "start_silence": 0, "skipped": 0, "send_errors": 0,
                 "error": null, "warning": null } ] }
```

Source JSON (`/api/v1/sources`, `/api/v1/matrix`):

```json
{ "key": "ea-9b0e4d2c1a7f3e65-send-1", "kind": "etheraudio", "name": "Band", "label": null,
  "host": "stage-mac", "host_key": "ea-9b0e4d2c1a7f3e65", "local": false,
  "present": true, "remembered": true, "manual": false,
  "state": "receiving", "origin_ip": "192.168.1.31", "last_seen_s": 2.1,
  "channels": 16,
  "channel_info": [ { "channel": 1, "label": "Kick", "unused": false, "available": true } ],
  "streams": [ { "part": 1, "name": "Band 1-8", "first": 1, "channels": 8, "dest": "239.69.31.1",
                 "port": 5004, "present": true, "subscribed": true, "state": "receiving" } ] }
```

`state` of a source: `receiving` if any of its subscriptions receives, `waiting` if remembered and not present, else `available`. `available` of a channel is false when no known SDP covers it. `last_seen_s` null for local sources and never-seen manual sources.

Matrix (`GET /api/v1/matrix`): `{ "revision": "16 hex", "inputs": [ { "input": 1, "name": "", "route": null | { "source", "channel", "state", "error" } } ] (length R), "hosts": [ { "key": "local", "label": "This Mac (foh-mac)", "local": true, "sources": ["ea-…"] } ], "sources": [source] }`. `revision` = FNV-1a 64 of the response body without the revision field, so the UI can skip redrawing when nothing changed.

Validation messages (examples, exact wording is free but plain): "Input 300 does not exist. This Mac has 64 inputs.", "Stage Mix has 32 channels; channel 40 does not exist.", "Output 70 does not exist. This Mac has 64 outputs.", "Another stream already sends to 239.69.20.1:5004.".

Socket failures: the config held by the engine is always the user's. A send stream or subscription whose socket cannot be created is left out, reported as `error` in `/api/v1/status` and on the affected routes, and retried every 5 s; the others keep running. An API request fails (5xx, nothing applied or saved) only if a send stream it added or changed cannot get its socket; receive subscriptions never fail a request (their routes show `error`).

## 8. CLI (`etheraudio`)

```
etheraudio status
etheraudio device                                  # counts (configured, running, Core Audio), latency
etheraudio device channels OUTPUTS INPUTS [--prune] [--yes]
etheraudio latency                                 # receive buffer and the latency apps see
etheraudio latency set MS
etheraudio names [outputs|inputs]
etheraudio name output|input N TEXT                # "" clears
etheraudio sends
etheraudio send add NAME CHANNELS [--per-stream K] [--port P] [--disabled]   # CHANNELS like 1-32,40
etheraudio send add-channels ID CHANNELS
etheraudio send remove-channels ID CHANNELS
etheraudio send rename ID NAME
etheraudio send enable|disable ID
etheraudio send compact ID [--yes]
etheraudio send rm ID
etheraudio sources                                 # matrix sources: key, host, name, channels, state
etheraudio source add --sdp-file F [--label L]
etheraudio source rm KEY
etheraudio routes                                  # every input: source and channel, state
etheraudio route INPUT SOURCE CHANNEL              # SOURCE = key, or a unique source name or label
etheraudio route map SOURCE[:FIRST] INPUT [--count N]
etheraudio route clear INPUT[-LAST]
etheraudio route clear-all --yes
etheraudio streams                                 # SAP-discovered streams (as 0.0.1, plus EtherAudio send info)
etheraudio interface
etheraudio interface set NAME | etheraudio interface auto
etheraudio shm tone [--channel 1] [--freq 1000] [--level -12] [--duration S]
etheraudio shm meter [--duration S] [--interval-ms MS]
etheraudio version
```

- `device channels` prints what will happen ("EtherAudio will restart and the audio device will change to 32 outputs and 8 inputs. Apps using EtherAudio may need to be restarted.") and asks for confirmation unless `--yes`; on 409 it lists the conflicts and suggests `--prune`.
- `latency` prints `Receive buffer: 5 ms (240 frames). Apps see input 6.0 ms, output 3.0 ms, plus their own buffer.` and the one-line trade-off "Larger survives a busier network; smaller cuts delay."
- Removed commands (`tx add`, `tx rm`, `rx add`, `rx rm`) print "removed in 0.0.2: use 'etheraudio send add' and 'etheraudio route'" and exit 2.
- `shm tone` and `shm meter` read P and R from the header; `--channel` must be 1..P.
- `--api URL` overrides `http://127.0.0.1:47800`; `--shm-name` for Linux (default `/etheraudio-v2`). Human-readable output prints every string from the engine with control characters and Unicode bidirectional overrides replaced by `?`; `--json` prints the API JSON.

## 9. macOS driver (AudioServerPlugIn)

### 9.1 Build and object graph

- C++17, libASPL (MIT) fetched by CMake FetchContent at tag v3.1.2, universal (arm64 + x86_64) CFPlugin bundle, deployment target macOS 15.0.
- `CreateDriver()` creates the context, an `aspl::Storage` (`std::make_shared<aspl::Storage>(context)`), the plug-in, the `EngineLink` and `aspl::Driver(context, plugin, storage)`, and registers the `InitHandler`. It does not create the device.
- `InitHandler::OnInitialize()` (host and storage are available then; libASPL sets `Context::Host` before calling it): reads the stored settings (9.4), creates the `EtherAudioDevice` with them, adds the output and input streams (`AddStreamAsync(StreamParameters)`, keeping the returned `std::shared_ptr<aspl::Stream>`s), calls `plugin->AddDevice(device)` (libASPL notifies the HAL of the new device list), registers the device as the link's listener, then `link->Start()`.
- One device "EtherAudio": output stream P_dev channels, input stream R_dev channels, float32 packed native-endian 48 kHz only, no volume/mute controls. Device UID per section 2. `ZeroTimeStampPeriod` = 16384. `DeviceParameters::ChannelCount` = the stored output count (libASPL derives the preferred channel layout from it).
- Overrides GetZeroTimeStampImpl per 3.2, StartIOImpl/StopIOImpl (driver_state), and implements an IORequestHandler: OnWriteMixedOutput → play ring, OnReadClientInput → rec ring (silence if unmapped, engine stale or counts not in sync).
- No allocation, locks, logging or IPC on the IO path.
- Info.plist: CFPlugInFactories / CFPlugInTypes with the fixed factory UUID, `AudioServerPlugIn_MachServices` = [EA_MACH_SERVICE].

### 9.2 IO with variable channel counts

- `Mapping` gains `channelsPlay`, `channelsRec`, `recRingOffset`, read at validation (immutable).
- The device keeps `std::atomic<uint32_t> ioChannelsPlay_, ioChannelsRec_` = the channel counts of the current Core Audio stream formats. They are written only inside the configuration-change function (9.3), while the HAL has IO stopped, and read (relaxed) on the IO thread.
- Every ring helper in DriverCore.hpp (`RingWrite`, `RingZero`, `RingRead`, `PlaybackWriter`, `ReadRecord`) takes the channel count (stride) and ring base explicitly; `kBytesPerFrame` is removed.
- IO rule: a mapping is used for output only if `m->channelsPlay == ioChannelsPlay_`, and for input only if `m->channelsRec == ioChannelsRec_`; otherwise output is discarded and input is silence (the device is being reconfigured). The HAL passes `bytesCount` for its own format: frames = bytesCount / (ioChannels × 4).

### 9.3 Applying counts and latency

`struct DeviceSettings { uint32_t play, rec, recLatency, playLatency, safetyOffset; }`. Pure helpers in DriverCore.hpp (Linux-tested): `DeviceSettings SettingsFromHeader(const ea_shm_header_t*, const Mapping&)` (counts from the mapping, latencies from 228..236 with acquire; a value outside its valid range, for example 0 from a misbehaving engine, keeps the currently applied value), `DeviceSettings ClampStored(int64_t play, int64_t rec, int64_t recLatency)` (out-of-range or missing → 64, 64, 240; playLatency 96; safetyOffset 48).

The connector thread (non-real-time) compares `SettingsFromHeader` with the device's applied settings after every successful mapping and on every 500 ms heartbeat tick. If they differ and no change is pending, it sets `driver_flags` bit 0 and calls `device->RequestSettings(desired)`, which calls `aspl::Device::RequestConfigurationChange(func)` once with a function that, running inside the HAL's `PerformDeviceConfigurationChange` (nested libASPL `*Async` setters apply in place there, `writeMutex_` is recursive), does for each stream:

```
fmt = float32 packed native-endian, 48000 Hz, mChannelsPerFrame = count, mBytesPerFrame = mBytesPerPacket = count × 4, mFramesPerPacket = 1, mBitsPerChannel = 32
ranged = AudioStreamRangedDescription{ fmt, {48000, 48000} }
stream->SetAvailablePhysicalFormatsAsync({ranged});   // first, so the next call passes CheckPhysicalFormat
stream->SetAvailableVirtualFormatsAsync({ranged});
stream->SetPhysicalFormatAsync(fmt);
stream->SetVirtualFormatAsync(fmt);
stream->SetLatencyAsync(latency);                     // input: recLatency, output: playLatency
```

then `SetSafetyOffsetAsync(safetyOffset)`, `SetPreferredChannelCountAsync(play)`, stores `ioChannelsPlay_`/`ioChannelsRec_`, and records the applied settings. Afterwards the connector thread (on its next tick) writes `driver_channels_play`, `driver_channels_rec`, `driver_rec_latency_frames` (release) into the current header, clears `driver_flags` bit 0, and writes the settings to storage (9.4). If the HAL aborts the change (`AbortConfigurationChange`), the pending flag is cleared on the next tick after 2 s and the request is retried. These are all libASPL 3.1.2 public APIs (`include/aspl/Device.hpp`, `include/aspl/Stream.hpp`).

The HAL stops IO, performs the change, restarts IO and notifies clients ("When PerformDeviceConfigurationChange() returns, the host will figure out what changed and restart any outstanding IO", AudioServerPlugIn.h). A latency-only change therefore costs a short dropout; the UI says so.

### 9.4 Stored settings

Keys in the plug-in storage (`aspl::Storage`, persisted by Core Audio across restarts and reboots): `ChannelsPlay`, `ChannelsRec`, `RecLatencyFrames` (`ReadInt`/`WriteInt`). Read once in `OnInitialize` through `ClampStored`; written by the connector thread after each applied change. So the device comes up at boot with the last size even before the engine runs, and no configuration change happens at start-up unless the engine's settings differ.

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

- `EtherAudio.app`, LSUIElement (menu bar only), Swift + AppKit + WebKit, macOS 15+. Info.plist `NSAppTransportSecurity` → `NSAllowsLocalNetworking = true`; `CFBundleIconFile` = `AppIcon` (12.8).
- Polls `/api/v1/status` every 2 s; shows a warning symbol when the engine is unreachable. Decoding stays lenient (unknown and missing fields fall back to defaults; the new `tx`/`rx` fields are decoded, `first_channel` is optional).
- Status item image: `StatusIconTemplate.png` (template image) from Resources when present, else the current symbol.
- Menu, top to bottom:
  - "EtherAudio 0.0.2" (disabled), status lines (engine, clock, driver), plus: `Device: 64 outputs, 64 inputs` (with "(restarting…)" while `restart_pending`), `Receive buffer: 5 ms (apps see 6.0 ms in, 3.0 ms out)`, `Routes: 22 receiving, 2 waiting for source` (only when there are routes; "waiting" and "error" counts only when nonzero), and a warning line when `driver.connected` and not `driver.in_sync` for 15 s: "Audio device has not picked up the change".
  - "Open Routing…" (⌘R, opens the window at `#receive`), "Send from this Mac…" (opens `#send`).
  - "Device Channels" submenu: `2 x 2`, `8 x 8`, `16 x 16`, `32 x 32`, `64 x 64 (default)`, `128 x 128`, `256 x 256`, separator, `Custom…` (opens `#settings`). The item matching the configured counts has a check mark. Choosing one shows an NSAlert: "Change EtherAudio to N outputs and M inputs? EtherAudio restarts and the audio device changes size. Audio stops for a few seconds. Apps using EtherAudio may need to be restarted." [Change] [Cancel]; then `PUT /api/v1/device/channels`. On 409 a second alert lists the conflicts ("12 routes and 2 send channels use channels that would no longer exist.") with [Remove Them and Change] (resend with `prune: true`) and [Cancel].
  - "Receive Buffer" submenu: `1 ms`, `2 ms`, `5 ms (default)`, `10 ms`, `20 ms`, `50 ms`, separator, `Custom…` (opens `#settings`), check mark on the current value; the menu shows the note "Larger survives a busier network; smaller cuts delay." as a disabled item. Choosing one sends `PUT /api/v1/device/latency` (no confirmation; the dropout is short).
  - "Restart Core Audio…": NSAlert explaining "This restarts the macOS audio system. All apps lose audio for a few seconds. You will be asked for an administrator password.", then runs `/usr/bin/killall coreaudiod` through `NSAppleScript` with `do shell script "/usr/bin/killall coreaudiod" with administrator privileges`; errors (cancelled password prompt) are shown in an alert.
  - "Open in Browser", "Open Audio MIDI Setup", "View Log", open at login, "Quit EtherAudio" (unchanged).
- API calls from the app send `Content-Type: application/json` and no `Origin`; errors from the engine (`error` field) are shown verbatim in an alert.

## 11. Packaging

- `macos/packaging/build.sh`: builds the engine universal binary (cargo, two targets + lipo), the driver (cmake), the app (swiftc, two arches + lipo, plus `Resources/` copied into the bundle when present), stages `/Library/Audio/Plug-Ins/HAL/EtherAudio.driver`, `/Applications/EtherAudio.app`, `/Library/Application Support/EtherAudio/etheraudiod`, `/Library/LaunchDaemons/...plist`, signs (`SIGN_ID` env: Developer ID Application identity; default ad-hoc `-`), builds `EtherAudio-0.0.2.pkg` (package identifier `church.thebarn.etheraudio.pkg`) with pkgbuild + productbuild (`INSTALLER_SIGN_ID` optional), notarizes and staples when `NOTARY_PROFILE` is set (`xcrun notarytool submit --keychain-profile`).
- postinstall: `launchctl bootout` old daemon if loaded, `launchctl bootstrap system <plist>`, `killall coreaudiod` (not `launchctl kickstart`, blocked since macOS 14.4). The engine migrates a 0.0.1 config on its first start (7.2).
- `install-dev.sh`: same result without a pkg (sudo), for test builds (no quarantine flag).
- `uninstall.sh`: removes all installed files (config backups included only with `--purge`, as today for the config), boots out the daemon, restarts coreaudiod.
- launchd plist: unchanged (`RunAtLoad`, `KeepAlive`, `ThrottleInterval` 5, `ProcessType = Interactive`, `MachServices`, stdout/stderr to the log path, `ProgramArguments` = engine path + `--config` path).
- docs/FIRST-MAC-TEST.md gets a 0.0.2 section with the checks of 13.9.

## 12. Web UI

Served by the engine at `http://127.0.0.1:47800/`, shown in the app window and in browsers. Dependency-free (no frameworks, no CDN, no web fonts), embedded in the engine binary. Budget: `index.html + app.js + matrix.js + style.css` at most 200,000 bytes uncompressed (test 13.8); brand files at most 100,000 bytes more. Works in the app's WKWebView (macOS 15+ Safari engine) and current Chrome/Firefox/Safari. Text sizes in rem; the layout works from a 640 x 400 window to full screen.

### 12.1 Structure

- Header: logo slot (`<img class="brand-logo" src="/brand/logo.svg" alt="EtherAudio" height="28">`), "EtherAudio on {hostname}", status pills (Clock, Audio device, Network) with plain words ("Clock: locked to Dante leader", "Audio device: in use, 64 out / 64 in", "Network: en0 192.168.1.20"), banners for engine unreachable, interface warning, restart in progress ("EtherAudio is restarting to change the channel count. This takes a few seconds."), and device not in sync (with the hint to use "Restart Core Audio" in the menu bar app).
- Tabs (`role="tablist"`, URL hash): **Receive into this Mac** (`#receive`, default), **Send from this Mac** (`#send`), **Settings** (`#settings`), **Status** (`#status`). Arrow keys move between tabs.
- Polling: `/api/v1/matrix` and `/api/v1/status` every 1 s (skip redraw when `revision` is unchanged), `/api/v1/meters` every 200 ms only for visible meters, `/api/v1/sends` on the Send tab every 2 s. Mutations update the screen from the response immediately.

### 12.2 Receive tab: the matrix

Layout (Dante Controller convention, so Dante users feel at home): **columns are network sources (who sends), rows are this Mac's inputs (who receives)**.

- Toolbar: search box (placeholder "Search channels, sources or devices", `/` focuses it), filters "Only routed inputs" and "Show this Mac's own sends" (on by default), buttons "Route 1:1…", "Clear…", "Undo", and a compact legend.
- Column header, three levels, sticky at the top: device (host group, 7.4 order: This Mac first), then source (EtherAudio send name or AES67 stream name, with a badge "Waiting for source" when not present, "Added by SDP" for manual), then channels (number and label, for example "3 Snare"; empty slots shown as "3 (empty)"). Device and source headers have collapse/expand buttons (`aria-expanded`). A collapsed source is one column; a collapsed device is one column. Collapse state is kept in `localStorage` (key `ea.collapsed`).
- Row header, sticky at the left: "In 9", the input name (click the pencil or double-click to rename, Enter saves, Escape cancels; saves through `PUT /api/v1/channel-names`), a small level meter, and the current source in words ("Band 3 Snare", or "-" when not routed).
- Cells: a cell (input r, source channel c) shows the route state when r is routed from c: receiving = filled check mark; connecting = check mark with a spinner ring; waiting = hollow check mark with a clock icon and the tooltip "Waiting for source: Band on stage-mac (last seen 3 min ago)"; no audio = check mark with a warning triangle, tooltip "Connected but no audio is arriving. Check the network."; error = red cross, tooltip with the error. States never rely on colour alone. In a row that is routed, the other cells show a faint dash so the user sees the input is taken. A collapsed column's cell shows a dot (all its routes fine) or the worst state icon when any channel of the group feeds that row; it reads "3 inputs from Band" to screen readers.
- Click an empty cell: route that source channel to that input (replacing the input's previous source). Click a routed cell: clear that input. Both apply at once (`POST /api/v1/routes/batch`), the live region announces the result ("Input 9 now receives Band channel 1 Kick"), and Undo can revert.
- Shift+click a cell (r, c), or Shift+Enter on it: route 1:1 from there: channel c → input r, c+1 → r+1, … until the source's channels or the inputs run out (`map` op).
- Drag: press on a cell and drag down and right; a diagonal preview from the start cell to the length max(rows dragged, columns dragged) + 1 is shown (clipped at the end of that source and at the last input); release applies the 1:1 routes; Escape or dragging up or left cancels.
- Click a collapsed source or device cell: "Route Band 1-16 to inputs 9-24?" popover with [Route] [Cancel] (1:1 from the first channel of the group to that row).
- Any action that replaces or removes more than one existing route asks first: "This replaces 5 existing routes." [Continue] [Cancel]. Single-cell actions never ask.
- "Route 1:1…" dialog: source (select, grouped by device), first channel (default 1), first input (default the lowest unrouted input), count (default all), live preview text ("Band 1-16 to inputs 9-24, replaces 2 routes"). "Clear…" dialog: "Inputs from … to …", "All inputs from a source", "All routes" (the last confirms with "Clear all 48 routes?").
- Undo: the UI keeps up to 20 inverse operation lists for this page; "Undo" and Cmd/Ctrl+Z apply the last one (`PUT /api/v1/routes` with the previous routes).
- Search filters columns (source, device, channel label) and rows (input number or name) case-insensitively; matched channels' groups expand temporarily; "No matches" text when nothing matches.
- Empty state (no sources): "No network sources yet. Sources appear here when other EtherAudio Macs or Dante or AES67 devices announce audio on this network. Check that this Mac is on the audio network." and a link "Add a source from an SDP file" (opens a dialog that pastes SDP text, `POST /api/v1/sources`).
- Source menu (button on the source header): "Route 1:1 from input…", "Rename (label)", "Forget source" (only remembered ones; "Forget Band? Its 16 routes are removed."), "Show details" (addresses, SDP).
- Performance: rows and columns are virtualized (only visible cells plus a margin of 8 are in the DOM), so 256 inputs x 1,024 source channels scroll smoothly; a full redraw of the visible part takes under 50 ms on an M1 (test 13.8 measures under 200 ms in headless Chromium).

### 12.3 Send tab

- One card per send: name (rename inline), an on/off switch ("Sending" / "Off"), summary "Outputs 1-32 · 32 channels · 4 network streams · about 39 Mbit/s", the streams table (name, address:port, channels with output numbers, status: Sending / Error / Warning text), and buttons "Edit channels", "Advanced", "Delete" (confirm: "Delete Stage Mix? Receivers lose these 32 channels.").
- "New send" dialog: Name (default: the hostname for the first send, else "Send N"); channel picker: the Mac's outputs as a grid of toggle buttons (number, name, live meter; click toggles, Shift+click selects a range, keyboard: arrows and Space), a text field accepting "1-32, 40" kept in sync with the grid, quick buttons "1-8", "1-16", "1-32", "1-64", "All", "None"; preview: "Sent as 4 network streams: Stage Mix 1-8, Stage Mix 9-16, Stage Mix 17-24, Stage Mix 25-32 (about 39 Mbit/s)" and the note "Dante and AES67 devices receive at most 8 channels per stream, so EtherAudio splits sends automatically." Create.
- "Edit channels": the same picker with the current selection and a preview of what changes: added channels ("fill empty places first, then go at the end, so receivers stay connected"), removed channels ("become silent places so the other channels do not move"). "Advanced": channels per stream (1-8, warns that receivers of later streams may need re-routing), "Tidy up" (compact, same warning), per-stream name, address and port.
- Output names can be edited in the picker (pencil per output) and appear on receivers as channel labels.

### 12.4 Settings tab

- Device channels: two number fields (Outputs, Inputs, 1-256) with the presets of 10, [Apply]; confirmation as in 10; 409 handled with the conflicts list and "Remove them and apply". While restarting a banner shows progress, and when done "The audio device now has N outputs and M inputs."
- Receive buffer: number field in ms (0.25-100, step 0.25) with [Apply], the note "Larger survives a busier network; smaller cuts delay. Changing it interrupts audio for a moment.", and the latency apps see ("Apps see 6.0 ms input and 3.0 ms output delay, plus their own buffer. For video sync at a Dante device, also add that device's latency.").
- Network interface and clock (as 0.0.1), channel names tables (inputs and outputs, editable), sources added by SDP (list with Forget).

### 12.5 Status tab

The 0.0.1 channel map and meters (sized to the counts) and counter tables: per send stream (packets, underruns, start silence, skipped, send errors), per received stream (packets, lost, late, early, malformed, state), with short explanations ("Underruns: gaps while playing. Start silence: normal when playback starts.").

### 12.6 Accessibility (WCAG 2.1 AA)

- The matrix is `role="grid"` with `aria-rowcount`/`aria-colcount` (virtualized) and `aria-rowindex`/`aria-colindex` on rendered cells, a roving tabindex, `aria-label` on each cell ("Input 9 FOH L, Band channel 3 Snare, routed, receiving") and `aria-pressed`.
- Keyboard: arrows move, Home/End to row ends, Ctrl+Home/End to corners, PageUp/PageDown by a screen, Space or Enter toggles, Shift+Enter routes 1:1 from the cell, Delete or Backspace clears the focused row's route, `-`/`+` collapse/expand the focused column's source, Cmd/Ctrl+Z undo, Escape cancels drag or closes a dialog. Dialogs are `<dialog>` with focus kept inside and returned on close.
- A polite live region announces route changes and errors. Visible focus ring (3:1 against neighbours). Text contrast at least 4.5:1, icons and cell borders at least 3:1, in light and dark (`prefers-color-scheme`). `prefers-reduced-motion` disables spinners' motion. Hit targets at least 24 x 24 CSS px (cells are 28 px).

### 12.7 Words

Plain labels everywhere: "Send from this Mac", "Receive into this Mac", "Input", "Output", "Source", "Waiting for source", "No audio arriving". Technical terms (multicast, SDP, AES67) only under "Advanced" and "Show details". No em dashes.

### 12.8 Brand slot

- Colours are CSS custom properties in `style.css` (`--bg`, `--panel`, `--panel-2`, `--line`, `--fg`, `--fg-2`, `--fg-3`, `--accent`, `--accent-ink`, `--focus`, `--ok`, `--warn`, `--bad`, `--lead`, meter colours, plus `--brand-font` defaulting to the system font) with light and dark sets. `/brand.css` is loaded after `style.css` and only overrides these variables (light and dark); the built-in default is an empty file.
- One logo slot: `/brand/logo.svg` (height 28 px in the header, width auto). `/brand/favicon.svg` is the page icon. Defaults are the current EtherAudio mark.
- Files live in `crates/ea-engine/ui/brand/` (`brand.css`, `logo.svg`, `favicon.svg`) and are embedded with `include_str!`; SVGs are served as `image/svg+xml` and must not contain scripts (a test checks for `<script` and `on…=` attributes).
- App: `macos/app/Resources/AppIcon.icns` and `StatusIconTemplate.png` / `StatusIconTemplate@2x.png` (18 x 18 pt template: black with alpha).
- Source of these files: the brand kit (`EtherAudio-brand-kit`), committed under `assets/brand/EtherAudio-brand-kit/` as delivered; the UI and app files above are derived from it (SVG logo, colour values into `brand.css` with contrast checked by 13.8, icns built with `iconutil` on the Mac). As of this spec the kit is not in the repository or the build container; until it is, the defaults above ship and nothing else changes when it arrives.

## 13. Tests

Every part ships with tests; nothing merges with a failing test. "Linux" tests run in the container (`cargo test`, `ctest`, `run-tests.sh`, Node/Playwright); "Mac" checks are done by the owner and listed in FIRST-MAC-TEST.md.

### 13.1 ea-core
- shm v2: every header offset of section 3 (new ones included), constants, `rec_ring_offset`/`total_size` for the five table rows, validation rejects counts 0 and 257, wrong rec offset, wrong total, mapping smaller than total, version 1; rings of P and R channels do not overlap and end at total_size; the C header and Rust constants agree (extended `play_constants_match_c_header`). `init_header` with (1,1), (64,64), (256,256).
- l24: `encode_l24_from_ring_slots` with −1 slots and ring wrap; `decode_to_ring_mapped` with fan-out (one channel to three inputs), skipped channels, L16 and L24, wrap; both allocation-free (no Vec in the functions).
- SDP: exact text of a generated stream with all five EtherAudio lines and with labels/unused omitted; labels percent-encoding round trip (`|`, `%`, control characters, multi-byte UTF-8); malformed EtherAudio lines yield `ea: None` or empty labels/unused without failing the parse; a Dante-style SDP and every 0.0.1 parser test still pass unchanged.
- Mach: request/reply layout tests unchanged; BAD_VERSION for proto_version 1.

### 13.2 Config and migration
- v1 → v2: the 0.0.1 default file (one tx stream) gives send `tx-1` with stream id `tx-1`, same dest/port, name "{hostname} 1-8", same `session_id_for`; a blank-name tx stream gets the frozen computed name; rx streams become manual sources and routes; overlapping rx ranges (later wins, note); disabled rx stream (source kept, no routes); unparsable rx SDP dropped; backup file written once; loading the migrated file again changes nothing. `PUT /api/v1/config` with a v1 body migrates.
- v2 validation: one test per rule of 7.1 and 7.5 (counts, names, slots duplicates and range, trailing null, streams count and order, duplicate stream ids, (dest, port) clash, reserved ports and groups, route input/channel bounds, unknown source key, node_id format, 64 sends / 256 streams limits).

### 13.3 Sends and packing
- create 1-32 → 4 parts named "X 1-8" … "X 25-32" with ids `{send}.1..4`; add 33-40 → part 5 added, parts 1-4 unchanged (id, dest, port, name); add 41 → part 6; remove 3 → slot 3 empty, part 1 still 8 channels with `unused` [3]; add 50 → fills slot 3; remove 41 → part 6 removed (SAP deletion); remove everything → 400; cps 8 → 4 repack keeps part 1..n ids/dests; compact; custom part name kept across edits; property test (random add/remove sequences): no existing slot ever changes its output, no existing part ever changes id/dest/port.
- Channel list parser and formatter (valid and invalid inputs, messages).

### 13.4 Sources, routes and the receive plan
- Aggregation: two parts of one EtherAudio send form one source with total and labels; local sends appear without SAP; AES67 stream becomes a source; host grouping and labels.
- Matching: same identity; IP change re-match by name and channel count (unique only); ambiguous names do not match; collision suffix.
- Route ops: each op, bounds, `map` clipping, all-or-nothing on an error in a later op, fan-out.
- Plan: routes over 3 sources → expected subscriptions and channel maps; unplaced routes; >256 subscriptions → error state; waiting source uses stored SDP; updated announcement with a new address re-subscribes; a route change on a subscribed stream reuses the same `Arc<RxRuntime>` (pointer equality) and keeps its counters.
- Route states over time with a fake clock (receiving, connecting, no_audio, waiting, error).
- Released inputs: changing input 5's source zeroes channel 5 ahead of now in the rec ring.

### 13.5 Engine real time and integration (Linux, loopback)
- Counter classification (7.7): timeline beginning mid-packet → start_silence; closed window while running → start_silence; a gap during steady play → underrun; new timeline during the copy → start_silence; lapped copy → underrun; driver idle → neither.
- Loopback audio test (extends `engine_audio.rs`): config 16 outputs x 40 inputs; send "Test" with outputs 1-16 (2 parts) on 127.0.0.1-reachable groups; a fake driver (`shm tone` logic) writes a distinct tone per output; routes: Test channel 3 → input 40, channel 1 → inputs 2 and 3 (fan-out), channels 9-16 → inputs 21-28 (map); verify the per-input tones in the rec ring, silence on unrouted inputs, 0 lost/late after warm-up; remove a route → that input goes silent within the receive buffer.
- Region geometry: engine started with 8 x 4 → header counts, total_size 790,528 (4096 + 65536 × 12), meters lengths 8 and 4, `channels_play` 8 in status.
- `rx_latency_ms` change → header `rec_latency_frames` updated, new table published.
- Channel change: `PUT /api/v1/device/channels` → 200, saved config, `restart_requested()` true, `restart_pending` in status; unchanged counts → no restart; shrink with conflicts → 409 with the lists; with prune → routes/slots/names removed.

### 13.6 API
- Every endpoint of 7.8: success shape (field names exactly as specified), 400/404/405/409/410/415/403 cases; Host and Origin guards and Content-Type rule on every new mutating endpoint; `deny_unknown_fields`; percent-decoded keys with dots; `revision` stable for identical state and different after a change; CSP and other headers on UI files; brand SVG served with `image/svg+xml`.

### 13.7 Driver (Linux unit tests, `ctest`)
- C header v2 static asserts and offsets (test_shm_header.c); `ValidateHeader` cases as 13.1; ring helpers with strides 1, 2, 64, 256 and wrap; `PlaybackWriter`/`ReadRecord` with P ≠ R; IO refusal when counts differ from `ioChannels`; `SettingsFromHeader` and `ClampStored` (ranges, zero values keep current); existing play-ring tests pass with P = 64 and P = 3.
- Clean build check: the Linux test targets build with `-Werror`.

### 13.8 Web UI (Node + Playwright, mocked API like `ui-status-errors.js`)
- Matrix render from a fixture (this Mac's send, one EtherAudio Mac with 32 channels, one Dante-style AES67 stream, one waiting remembered source); click routes and the right batch request is sent; click on a routed cell clears; Shift+click maps 1:1 to the end of the source; drag diagonal of 4; collapse/expand and the collapsed cell click popover; confirmation appears only when replacing more than one route; Undo restores; search filters rows and columns; keyboard navigation (arrows, Space, Shift+Enter, Delete) and `aria-label`/`aria-pressed` values; live region text; waiting/no audio/error icons and tooltips.
- Send tab: create with "1-32" → preview lists 4 streams; edit preview texts; Settings: channel change flow with 409 and prune; latency validation message.
- Performance: fixture with 256 inputs and 128 sources x 8 channels renders the first screen in under 200 ms and keeps fewer than 3,000 cells in the DOM.
- Budget: the four UI files total ≤ 200,000 bytes; brand files ≤ 100,000 bytes; no external URLs (`http://`/`https://` outside comments), no inline `<script>` content or `style=` attributes, no U+2014 anywhere in UI files, CLI sources and Swift sources.
- Contrast: a script computes WCAG contrast for the text/background and icon/background variable pairs in light and dark (and with `brand.css` applied) and fails below 4.5:1 (text) or 3:1 (icons, focus ring).
- `e2e-real.js` against a real engine on Linux: create a send, route it to inputs through the matrix, see "Receiving".

### 13.9 App and Mac checks
- Swift tests (`run-tests.sh`): decoding the v2 status (and a 0.0.1 status still decodes); presenter lines for device size, receive buffer, routes and the not-in-sync warning; preset list and check-mark logic; 409 conflict text.
- Mac (owner, FIRST-MAC-TEST.md 0.0.2): build all with `EA_WARNINGS_AS_ERRORS=ON` and no libASPL warnings; upgrade install over 0.0.1 keeps the old send (Dante still subscribed) and old receive routes; Audio MIDI Setup shows 64/64; change to 128 x 32 from the menu bar app: engine restarts, Audio MIDI Setup shows 128 out / 32 in without restarting coreaudiod, `etheraudio device` shows `in_sync`; change back; change the receive buffer 5 → 10 ms: `etheraudio device` shows Core Audio input latency 480 and a short dropout only; a 32-channel send appears in Dante Controller as 4 AES67 flows named "… 1-8" to "… 25-32" and a Dante device can subscribe; route a Dante flow and another Mac's send through the matrix, unplug and replug the cable and reboot the sender: routes return to "Receiving" by themselves; local loopback route plays; start and stop playback 10 times: `underruns` stays 0 and `start_silence` grows; 256 x 256 runs with an M1 Pro at under 10 % CPU for the engine with 32 send streams and 32 received streams.

## 14. Build split for 0.0.2

Four parallel builders, one area each; the JSON shapes of 7.8 and the structures in 3, 5.1, 7.3 and 7.6 are the interfaces between them.

| Builder | Owns | Depends on |
| --- | --- | --- |
| A: core and driver | `ea-core` (shm v2, mach version, l24 slot/mapped functions, SDP metadata), `macos/driver/**`, version bumps, packaging and FIRST-MAC-TEST.md 0.0.2 section | spec only |
| B: engine | `ea-engine/src/**` (config v2, migration, sends, sources, routing, tx/rx, SAP, status, device and latency, restart, all HTTP endpoints), engine tests | A's `ea-core` APIs as specified (stub them locally until A lands) |
| C: clients | `ea-cli/**`, `macos/app/**` | the JSON of 7.8 (test against fixtures) |
| D: web UI | `ea-engine/ui/**` (including brand slot and UI tests), docs/ROUTING.md screenshots if any | the JSON of 7.8 (mocked API); B embeds the files (`include_str!` list of 7.8) |

Merge order: A, B, then C and D. Each builder runs the whole Linux test suite before handing over.
