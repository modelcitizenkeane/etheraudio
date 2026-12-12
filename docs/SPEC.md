# EtherAudio 0.0.1 alpha — implementation spec

This file is the contract between components. Code must match it. If code and spec disagree, fix the code, or change the spec in the same commit and say why.

Version string everywhere: `0.0.1`. License: MPL-2.0 for everything in this repo except third-party code fetched at build time (libASPL, MIT).

## 1. Scope of 0.0.1

- macOS virtual soundcard "EtherAudio": 64 output channels (apps play into it) and 64 input channels (apps record from it), 48 kHz, float32.
- Background engine `etheraudiod` (Rust) that sends and receives AES67 audio: RTP, L24 (receive L16 and L24), 48 kHz, 1 ms packets, max 8 channels per transmit stream, multicast or unicast destination.
- PTPv2 (IEEE 1588-2008, domain 0, E2E, two-step and one-step masters) follower, with optional leader mode so two EtherAudio Macs work without Dante gear.
- SAP/SDP announce and discovery.
- Local HTTP JSON API plus a web routing UI on `127.0.0.1:47800`. No remote access, no auth in 0.0.1 (pairing and TLS are phase 1).
- Menu bar app `EtherAudio.app` (status + window showing the web UI).
- `.pkg` installer and a no-pkg developer install script.
- Linux: engine runs with POSIX shared memory for tests and development. No Linux audio device yet.

### 1.1 Platform targets and priorities

| Platform | Minimum | Role |
| --- | --- | --- |
| macOS | 15.0 (Sequoia), universal build: Apple silicon and Intel | Primary. Every ministry computer. Audio and video machines: M1 Pro, 16 GB RAM (performance reference). At least 4 Intel Macs in other roles (Apple's last macOS for Intel is 26, so Intel tops out there). Test machine: Mac mini on macOS 27.0.1. |
| Windows | Windows 10 | Later phase. ASIO driver only (see the blueprint). |
| Linux | Ubuntu 24.04 LTS and its kernel | Later phase. Engine already runs there for tests; no audio device yet. |

Version policy: every macOS release from 15 through the newest is supported, because nobody can confirm which version each ministry Mac runs. Testing covers both ends: the newest (Mac mini on 27) and the floor (macOS 15, in a macOS virtual machine on the Mac mini if no physical Mac runs 15), plus one M1 Pro machine at whatever version it has.

Channel and rate policy: 64 x 64 is the floor, not a ceiling. The church's production app opens as many channels as the device offers. 0.0.1 ships fixed at 64 x 64. 0.0.2 makes the device channel count selectable, with outputs and inputs set separately, any whole number from 1 to 256 each way (so 2 x 2 for a laptop, 64 x 64 for the main board, 128 x 32 and so on), default 64 x 64. The setting is end to end: config file, API, web UI, CLI, menu bar app, engine, shared memory and the Core Audio device all use the same counts, and routing ranges are validated against them. A change applies without reinstalling; restarting Core Audio is acceptable in 0.0.2, a live change is preferred if it proves glitch-free. Shared memory scales with the counts (about 4 MB per 64 channels per direction), and transmit streams stay at up to 8 channels each per AES67. The device runs at 48 kHz only, the AES67 and Dante standard; the production app should run at 48 kHz so Core Audio never resamples.

0.0.2 work list (built on a branch, merged after the first Mac test passes stages 2 to 4 on main):

1. Selectable channel counts, as above.
2. Reported latency. The driver reports its real delay to Core Audio so apps can align audio with video: input latency = the receive buffer (`rx_latency_ms`, default 5 ms = 240 frames) plus the engine's handoff margin; output latency = the transmit path (about 1 to 2 ms: up to one 48-frame packet plus the TX wake). Safety offsets reflect what the driver actually needs. When `rx_latency_ms` changes, the driver updates the device and stream latency properties and Core Audio notifies apps, with no reinstall.
3. Receive buffer setting everywhere. `rx_latency_ms` (0.25 to 100 ms) is editable in the routing page, the CLI (`etheraudio latency set MS`) and shown in the menu bar app, with a short note on the trade-off: larger survives a busier network, smaller cuts delay.

Priority order for 0.0.x: functional cohesion on macOS first. The device must always be present, survive sleep, wake, reboot, cable and network changes, coreaudiod restarts and engine restarts, and work cleanly with the church's own production app (which replaces ProPresenter, OBS and livestream audio). Interoperability with Dante and other AES67 gear stays in the protocol design but is tested after macOS cohesion.

Out of scope for 0.0.1: Windows, WAN profile, Opus, NMOS, redundancy, encryption, sample rates other than 48 kHz, adaptive resampling.

## 2. Repository layout and ownership

```
Cargo.toml                 workspace
crates/ea-core/            library: shm layout, clock math, rings, RTP, L24/L16, SDP, SAP, PTP, mach IPC (macOS)
crates/ea-engine/          binary `etheraudiod`, plus ui/ (web UI, embedded with include_str!)
crates/ea-cli/             binary `etheraudio` (API client + shm test tools)
macos/driver/              AudioServerPlugIn (C++17, libASPL), CMake
macos/app/                 menu bar app (Swift, built with swiftc by script)
macos/packaging/           launchd plist, pkg scripts, build.sh, install-dev.sh, uninstall.sh
docs/                      SPEC.md (this), BUILDING-macOS.md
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
| POSIX shm name (Linux) | `/etheraudio-v1` (override with `--shm-name`) |

## 3. Shared memory (engine ⇄ driver)

The engine creates and owns one shared memory region. The driver (or any client, e.g. `etheraudio shm tone`) maps it read/write. All integers are native little-endian. Atomics are naturally aligned and accessed with acquire/release ordering as stated. The C mirror is `macos/driver/include/etheraudio_shm.h`; the Rust definition is `ea_core::shm`. A unit test in ea-core asserts every offset below.

Constants:

```
EA_SHM_MAGIC        = 0x31484145   // bytes "EAH1"
EA_SHM_VERSION      = 1
EA_SHM_HEADER_SIZE  = 4096
EA_SAMPLE_RATE      = 48000
EA_MAX_CHANNELS     = 64
EA_RING_FRAMES      = 16384        // power of two
EA_ZERO_TS_PERIOD   = 16384        // HAL zero timestamp period, frames
EA_MAX_IO_FRAMES    = 6144         // most play ring frames written between two publications of play_written_until
EA_PLAY_VALID_FRAMES = EA_RING_FRAMES − EA_MAX_IO_FRAMES = 10240
EA_PLAY_WINDOW_CLOSED = 2^64 − 1   // play_valid_from value: no play frame is valid
```

Both sides take these from `etheraudio_shm.h` / `ea_core::shm`; a test in ea-core checks that the two agree.

Header (offsets in bytes):

| Off | Type | Name | Writer | Meaning |
| --- | --- | --- | --- | --- |
| 0 | u32 | magic | engine | EA_SHM_MAGIC |
| 4 | u32 | version | engine | EA_SHM_VERSION |
| 8 | u32 | header_size | engine | 4096 |
| 12 | u32 | sample_rate | engine | 48000 |
| 16 | u32 | channels_play | engine | channels apps play into (device output) = 64 |
| 20 | u32 | channels_rec | engine | channels apps record from (device input) = 64 |
| 24 | u32 | ring_frames | engine | EA_RING_FRAMES |
| 28 | u32 | flags | engine | 0 |
| 32 | u64 | play_ring_offset | engine | byte offset of play ring from region start (= 4096) |
| 40 | u64 | rec_ring_offset | engine | byte offset of rec ring |
| 48 | u64 | total_size | engine | total region bytes |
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
| 192 | atomic u64 | play_written_until | driver | one past the highest sample time written by the current play timeline (release; see 3.1) |
| 200 | atomic u64 | rec_written_until | engine | one past the highest sample time written into rec ring (release) |
| 208 | atomic u64 | rec_zeroed_until | engine | rec ring frames below this sample time (and ≥ it minus ring_frames) are zeroed or valid |
| 216 | atomic u64 | play_valid_from | driver | first sample time of the current play timeline, or EA_PLAY_WINDOW_CLOSED (see 3.1) |
| 224 | atomic u32 | play_epoch | driver | `clock_epoch` the current play timeline is written on (see 3.1) |
| 228..4095 | | reserved | | zero |

Seqlock: writer increments clock_seq (becomes odd, release), writes 132..159, increments clock_seq (even, release). Reader loops: s1 = load(acquire); if odd retry; read fields; fence acquire; s2 = load; retry if s1 != s2. Readers on real-time threads retry at most 4 times, then use their last good copy.

Rings: float32 interleaved. Frame for media sample time `t` sits at frame index `t & (ring_frames - 1)`; channel `c` (0-based) at float index `frame_index * channels + c`. Play ring size = ring_frames × channels_play × 4 bytes. Rec ring follows the play ring, 64-byte aligned. total_size = 4096 + 2 × 16384 × 64 × 4 = 8,392,704.

Host monotonic clock (`host_ns`): macOS `clock_gettime_nsec_np(CLOCK_UPTIME_RAW)` (same timebase as `mach_absolute_time`, converted to ns). Linux `CLOCK_MONOTONIC`. The driver converts ns to host ticks with `mach_timebase_info`.

### 3.1 Timing model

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

Recording (network → apps): an RTP packet with extended timestamp R is written into the rec ring at media time `R + rx_latency_samples` (default 5 ms = 240). The driver reads input for device sample time T from media time T + origin. The engine keeps the "future" half of the rec ring clean: on every RX thread wake it zeroes all frames in `[rec_zeroed_until, M_now + ring_frames/2)` and advances `rec_zeroed_until` (release). Packets landing at or after `M_now + ring_frames/2` or before `M_now` are counted as late/early and dropped.

### 3.2 Driver clock and HAL zero timestamps

- The driver reports device sample times relative to `origin` = the media sample time at first StartIO rounded down to a multiple of EA_ZERO_TS_PERIOD. Device sample time = media − origin. A new origin is chosen when `clock_epoch` or `engine_instance` changes (the zero-timestamp seed increments then).
- GetZeroTimeStamp: compute `m = M(now)`; `k = floor((m − origin) / P)`; sample = k × P; host_ns = anchor_host_ns + (origin + sample − anchor_sample) × ns_per_sample; convert to host ticks. Seed = 1 + clock_epoch + (engine_instance low bits).
- Engine absent (no mapping, or `engine_heartbeat_ns` older than 2 s): driver free-runs on the host clock at the nominal rate from an anchor it captured itself, outputs silence on input, discards output.

## 4. Mach IPC (macOS only)

launchd plist declares `MachServices = { "church.thebarn.etheraudio.engine.shm" = true }`. The driver's Info.plist lists the same name under `AudioServerPlugIn_MachServices`.

Engine (Rust, `ea_core::mach_ipc`, `cfg(target_os = "macos")`):
1. Allocate the region with `mach_vm_allocate` (page-aligned, zero-filled), initialise the header.
2. `mach_make_memory_entry_64(mach_task_self(), &size, addr, VM_PROT_READ | VM_PROT_WRITE, &entry, MACH_PORT_NULL)`.
3. `bootstrap_check_in(bootstrap_port, "church.thebarn.etheraudio.engine.shm", &service_port)`. If the check-in fails (engine not started by launchd, e.g. run by hand), log a warning and keep running without driver IPC. Developers test the driver through `install-dev.sh`, which runs the engine under launchd.
4. Serve loop on its own thread: `mach_msg` receive `ea_shm_request_t`; reply with `ea_shm_reply_t` to `msgh_remote_port` using `MACH_MSG_TYPE_MOVE_SEND_ONCE` for the reply header and `MACH_MSG_TYPE_COPY_SEND` for the entry descriptor.

Messages (C layout, shared by both sides):

```c
#define EA_MACH_SERVICE      "church.thebarn.etheraudio.engine.shm"
#define EA_MSG_ID_REQUEST    0x45410001
#define EA_MSG_ID_REPLY      0x45410002
typedef struct {
    mach_msg_header_t header;          // msgh_id = EA_MSG_ID_REQUEST, local port = reply port (MAKE_SEND_ONCE)
    uint32_t          proto_version;   // = EA_SHM_VERSION
} ea_shm_request_t;
typedef struct {
    mach_msg_header_t          header; // msgh_id = EA_MSG_ID_REPLY, MACH_MSGH_BITS_COMPLEX
    mach_msg_body_t            body;   // msgh_descriptor_count = 1
    mach_msg_port_descriptor_t entry;  // memory entry send right
    uint64_t                   size;   // total_size
    uint32_t                   shm_version;
    int32_t                    status; // 0 ok, 1 NOT_READY (magic not stored yet), 2 BAD_VERSION; on error the descriptor carries MACH_PORT_NULL
} ea_shm_reply_t;
```

Receivers allocate the message size plus `sizeof(mach_msg_max_trailer_t)` and use a timeout (`MACH_RCV_TIMEOUT`, 2000 ms) on the driver side.

Driver: a non-real-time connector thread (or dispatch queue) does `bootstrap_look_up`, sends the request, receives the reply, `mach_vm_map`s the entry (`VM_FLAGS_ANYWHERE`, cur/max prot READ|WRITE, `VM_INHERIT_NONE`), validates magic/version/size, then publishes the mapping with an atomic pointer store (release). It retries every 1 s while unmapped, and remaps when `engine_heartbeat_ns` is stale for 2 s and the lookup returns a new region. The IO thread only ever does an atomic acquire load of the current mapping pointer. Old mappings are never unmapped while IO is running; they are queued and unmapped after StopIO (bounded leak of 8 MB per engine restart during continuous IO is acceptable in 0.0.1).

Linux: the engine creates POSIX shm `/etheraudio-v1` (`shm_open(O_CREAT|O_RDWR, 0660)`, `ftruncate`, `mmap`), unlinks and recreates it at start. Clients `shm_open(O_RDWR)` and mmap.

## 5. Network formats (AES67 profile, Dante-compatible)

RTP transmit:
- Version 2, no padding/extension/CSRC, marker 0, payload type 98, random SSRC and initial sequence per stream (from the OS RNG).
- Payload: L24 big-endian, interleaved, 48 frames per packet (1 ms). Max 8 channels per stream.
- float → L24: clamp to [−1, 1), `round(x × 8388608)` clamped to [−8388608, 8388607].
- UDP destination: configured address and port (default port 5004). Multicast default range 239.69.0.0/16. Multicast TTL 16 (`IP_MULTICAST_TTL`), `IP_MULTICAST_IF` = selected interface address, loopback on (so local monitoring works). DSCP AF41 → `IP_TOS = 0x88`.

RTP receive:
- Accept L24 and L16, 48 kHz, 1–8 ms or 125/250/333 µs packet times (frames = payload_len / (channels × bytes_per_sample)), up to 64 channels per stream.
- Extend the 32-bit timestamp to 64 bits as the value congruent mod 2^32 closest to `M_now`.
- Join the multicast group on the selected interface (`IP_ADD_MEMBERSHIP`; `IP_ADD_SOURCE_MEMBERSHIP` when the SDP has a source-filter). Multicast streams bind `group:port`, unicast streams bind `0.0.0.0:port`, all with `SO_REUSEADDR` and `SO_REUSEPORT`, and packets are filtered by destination via `IP_PKTINFO` (Linux) / `IP_RECVDSTADDR` (macOS) when several groups share a port. (Unicast datagrams go to only one socket of a reuse group, so a multicast stream's socket must never be bound to the wildcard address.)
- Counters per stream: packets, bytes, lost (sequence gaps), late, early, malformed.

SDP generated for each transmit stream (CRLF line endings):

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
```

`gm_identity_hex_dashed` = 8-byte clock identity as `XX-XX-XX-XX-XX-XX-XX-XX` (uppercase). session_id = hash of stream id; session_version increments on change. `stream_name` is never empty (RFC 4566): a blank configured name is announced as `{hostname} {first}-{last}`.

The announced grandmaster follows the PTP role: the followed grandmaster while following, our own identity while leading. While listening (no master) the last announced value is kept (holdover). Until PTP has followed or led once, SAP announcements are held for at most the auto-mode listen period + 1 s (9 s) after PTP starts (measured from when the network interface was selected and the PTP and SAP threads started, not from process start, which may include the start-up wait for an interface); then, or at once when PTP is disabled, our own identity is used.

SDP parser accepts the above plus common Dante/RAVENNA variants: session-level or media-level `c=`, `a=rtpmap` L16/L24, `a=ptime` float, `a=framecount`, `a=ts-refclk`, `a=mediaclk` with offset, `a=source-filter`, `i=`, extra unknown attributes ignored, LF or CRLF. Each `m=` section is evaluated on its own (session-level `c=` and attributes as defaults); the first `m=audio` section with an L16/L24 payload type is used, whatever sections come before it.

SAP (RFC 2974):
- Send to 239.255.255.255:9875 (TTL 16), every 30 s per stream, plus once immediately on creation; send a deletion message (T bit) on removal and on clean shutdown.
- Header: V=1, A=0 (IPv4), R=0, T, E=0, C=0, auth len 0, msg id hash = 16-bit hash of SDP origin line, originating source = interface IPv4, then `application/sdp\0`, then SDP.
- Listen on the same group/port; keep a table of discovered streams keyed by (origin ip, msg id hash); when an announcement arrives whose SDP `o=` username, session id and origin address match an existing entry, it replaces that entry (a new session_version changes the hash, so the old entry must not linger); expire entries after 120 s without an announcement; delete on deletion message. A deletion whose payload has a usable `o=` line (a full SDP or the `o=` line alone) removes only the entry with the same `o=` identity, and only if the deletion's session_version is ≥ the entry's (deleting an older version never removes its replacement). The 16-bit msg id hash is not unique (some senders reuse one value, or 0, for all their sessions), so only a deletion without a usable `o=` line removes by (SAP origin, msg id hash), and never for hash 0. Our own announcements are listed too, flagged `local: true`; received packets never replace or remove those entries (only our announcer does).
- Discovered ids are `{origin_ip}-{sess-id}` for `o=- <digits>`, else `{origin_ip}-h{16 hex digits}` (hash of username and session id), so every `o=` identity gets its own URL-safe id.
- Flood limits: at most 512 remote entries (new sessions beyond that are dropped and counted until entries expire), SDPs up to 4096 bytes, and at most 64 datagrams read per loop iteration so our announcements, expiry and shutdown are never starved.

## 6. PTP (ea_core::ptp)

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
| tx | real-time (macOS: `thread_policy_set` TIME_CONSTRAINT, period 1 ms; Linux: SCHED_FIFO 70 if permitted, else normal) | wake each 1 ms on an absolute deadline; for every enabled TX stream send all due packets |
| rx | real-time | poll all RX sockets (1 ms timeout), write samples into rec ring, zero future rec frames, update counters |
| ptp | normal | PTP follower/leader, publishes clock anchor ≥ every 100 ms |
| sap | normal | announce + discovery |
| api | normal | HTTP server (tiny_http), config changes |
| mach (macOS) | normal | shm IPC server |
| heartbeat | normal | engine_heartbeat_ns every 50 ms, meters |

Real-time rules (tx, rx): no allocation, no locks, no logging, no syscalls other than socket send/recv/poll and clock reads. Streams are preallocated; config changes publish a new immutable stream table through an atomic pointer swap (RCU style: old table freed by the api thread after a 100 ms grace period). Counters are atomics.

Config file (JSON, created with defaults if missing; written atomically via temp file + rename):

```json
{
  "version": 1,
  "device_name": "EtherAudio",
  "interface": "",
  "rx_latency_ms": 5.0,
  "ptp": { "mode": "auto", "domain": 0, "priority1": 250, "priority2": 250 },
  "api": { "bind": "127.0.0.1:47800" },
  "tx_streams": [
    { "id": "tx-1", "name": "{hostname} 1-8", "enabled": true, "first_channel": 1, "channels": 8,
      "dest": "", "port": 5004 }
  ],
  "rx_streams": []
}
```

- `interface` empty = first non-loopback, up, IPv4 interface, ranked: wired-style names (en*/eth*/enp*) with multicast that are not wireless, then wireless ones with such names, then any with multicast, then any. Wireless is taken from the OS interface type, not the name, because on macOS Wi-Fi is `en0` like Ethernet: macOS SystemConfiguration (`SCNetworkInterfaceCopyAll`, type `kSCNetworkInterfaceTypeIEEE80211`), Linux `/sys/class/net/<name>/wireless` or `phy80211`. At start the engine waits up to 30 s for such an interface (launchd starts it before DHCP is done) and only then falls back to loopback, with a warning in the status (`interface_error`). A configured interface (config or `--interface`) is waited for the same way: up to 30 s for it to exist with IPv4 (a link-local-only Dante NIC self-assigns 169.254.x only after the DHCP timeout, often after Wi-Fi has an address), and only then the engine falls back to automatic selection (and, if nothing else is usable either, to loopback), with a warning in the status. While running, the engine checks the interface every 3 s and exits with status 1 (launchd restarts it) when the selected interface vanished or its IPv4 address changed, or, unless the configured name names the selected interface, when a better interface appeared (a real one while on loopback, a wired non-wireless one while on a wireless or non-wired one, or the configured one). The configured interface is read from the current config on every check (unless `--interface` overrides it), so changing `interface` through the API or `etheraudio interface set|auto` restarts the engine when the new setting names another available interface or, when it is cleared to automatic, automatic selection would now pick another interface than the one in use (the "better only" rule above applies only to changes of the network, not of the setting), and setting it to the interface in use pins that interface, however it was chosen at start. `interface_error` is computed on each status request from the configured name in effect now, so clearing or correcting the setting clears a stale warning without a restart.
- An existing config file that cannot be parsed or validated is renamed to `config.json.bad-<unix seconds>` and replaced by the defaults, so the API always comes up.
- `dest` empty at creation = auto `239.69.{ip_octet4}.{n}`, where n is the lowest value 1..254 not used by another TX stream's resolved destination and, when the address is saved, not announced (SAP, any port) as the destination of a discovered stream of another sender (if only such groups are left, the lowest of them is used). The engine resolves it once, when the stream is created (or when the config is first loaded), and saves the concrete address in the config, so deleting other streams never moves a stream's address. Dante receivers subscribe by address, so it must stay stable. Exception: while the engine runs on an automatically chosen interface that is only a fallback (loopback, or any interface used because the configured one was not usable), empty destinations are resolved in memory and not saved. Whether that is the case is decided on every config change from the configured name in effect for the new config, so pinning the interface in use or clearing the setting while running on a non-loopback interface ends the exception, and that same change saves the destinations: the addresses the streams use at that moment, not re-resolved (a stream that already sits on an announced group keeps its address and the status warns about it); only streams added in the same change skip announced groups. Hosts whose addresses share the last octet (common on link-local 169.254/16 networks) can still end up on one group (the SAP table is empty right after start, and announcements arrive every 30 s): the status reports `warning` on an enabled TX stream while a discovered stream of another sender announces the same dest and port. The engine never moves a saved address by itself (receivers are subscribed to it); the user sets another `dest`.
- `first_channel` is 1-based. TX channels read play ring channels first_channel..first_channel+channels−1. RX streams write rec ring channels starting at first_channel.
- rx stream: `{ "id", "name", "enabled", "first_channel", "sdp" }`.

HTTP API (JSON, UTF-8; errors `{ "error": "message" }` with 4xx/5xx; requests other than GET/HEAD are rejected with 403 if they carry an `Origin` that is not `http://` plus an allowed Host (see Validation), and with 415 if they have a body without `Content-Type: application/json`):

| Method | Path | Body / result |
| --- | --- | --- |
| GET | `/api/v1/status` | `{ version, hostname, interface, ip, interface_error, engine_state (number: 0 stopped, 1 free-run, 2 PTP-locked), sample_rate, channels_play, channels_rec, uptime_s, discovered_dropped, clock: { mode, role: "follower"|"leader"|"freerun", locked, ptp_enabled, identity, gm_identity, offset_ns, mean_path_delay_ns, epoch }, driver: { connected, io_running }, tx: [ {id, name, enabled, error, warning, dest, port, channels, first_channel, packets, bytes, underruns, skipped, send_errors} ], rx: [ {id, name, enabled, error, first_channel, channels, source, packets, bytes, lost, late, early, malformed, receiving} ] }`; `interface_error`, `error` and `warning` are strings or null |
| GET | `/api/v1/config` | config JSON |
| PUT | `/api/v1/config` | full config JSON → validated, applied, saved; returns config |
| GET | `/api/v1/interfaces` | `[ { name, ip, up, loopback, multicast, wireless, selected } ]` interfaces with an IPv4 address, OS order; `selected` = the one in use |
| GET | `/api/v1/discovered` | `[ { id, name, origin_ip, dest, port, channels, encoding, sample_rate, ptime_ms, local, last_seen_s, sdp } ]`; `name` is the SDP `s=` with control characters replaced by spaces, trimmed, at most 128 characters (`sdp` is the raw text) |
| POST | `/api/v1/tx` | `{ name, first_channel, channels, dest?, port? }` → created stream |
| PATCH | `/api/v1/tx/{id}` | partial update (name, enabled, first_channel, channels, dest, port) |
| DELETE | `/api/v1/tx/{id}` | 204 |
| POST | `/api/v1/rx` | `{ first_channel, discovered_id? , sdp?, name? }` → created stream |
| PATCH | `/api/v1/rx/{id}` | partial update (name, enabled, first_channel) |
| DELETE | `/api/v1/rx/{id}` | 204 |
| GET | `/api/v1/meters` | `{ play: [dBFS × channels_play], rec: [dBFS × channels_rec] }` peak over last 100 ms, floor −120 |
| GET | `/`, `/app.js`, `/style.css` | web UI |

Validation: channel ranges inside 1..64, TX channels 1..8, ids unique, addresses valid IPv4, port 1..65535. Names at most 128 characters on one line; a TX name set through the API must not be blank; a name taken from a discovered SDP is shortened to 128 characters, not rejected. No two TX streams may use the same (dest, port). Streams may not use UDP ports 319, 320 or 9875, the SAP groups 239.255.255.255 and 224.2.127.254, the PTP groups 224.0.1.129–132, 224.0.0.0/24 or 240.0.0.0/4. `api.bind` must be `127.0.0.1:port` (the API rejects changing it to anything but the default), and a changed `interface` must exist with IPv4. The API binds 127.0.0.1 only in 0.0.1 and rejects requests whose Host header is not `127.0.0.1:port` or `localhost:port` (DNS-rebinding guard).

Socket failures: the config held by the engine is always the user's. A stream whose socket cannot be created (port in use, failed join) is left out, reported as `error` on its entry in `/api/v1/status` (null otherwise), and retried every 5 s; the other streams keep running. An API request fails (5xx, nothing applied or saved) only if the stream it added or changed cannot get its socket.

## 8. CLI (`etheraudio`)

```
etheraudio status
etheraudio streams                     # discovered
etheraudio tx add --name N --first-channel 1 --channels 8 [--dest IP] [--port P]
etheraudio tx rm ID
etheraudio rx add (--discovered ID | --sdp-file F) --first-channel 1
etheraudio rx rm ID
etheraudio interface                   # configured, in use and available interfaces
etheraudio interface set NAME          # or: etheraudio interface auto (PUT config; the engine restarts to use it)
etheraudio shm tone [--channel 1] [--freq 1000] [--level -12]   # fake driver: writes a sine into the play ring and keeps driver_state=1
etheraudio shm meter                                           # prints rec ring peaks
```

`--api URL` overrides `http://127.0.0.1:47800`; `--shm-name` for Linux. Human-readable output prints every string from the engine with control characters and Unicode bidirectional overrides replaced by `?` (stream names come from any host on the LAN through SAP and must not reach the terminal as escape sequences); `--json` output is JSON-escaped.

## 9. macOS driver (AudioServerPlugIn)

- C++17, libASPL (MIT) fetched by CMake FetchContent at a pinned tag, built as a universal (arm64 + x86_64) CFPlugin bundle, deployment target macOS 15.0.
- One device "EtherAudio": output stream 64 ch, input stream 64 ch, float32 48 kHz only, no volume/mute controls in 0.0.1. Device UID per section 2. `ZeroTimeStampPeriod` = 16384. Safety offsets 0, latency 0 (engine adds network latency).
- Overrides GetZeroTimeStampImpl per 3.2, StartIOImpl/StopIOImpl (driver_state), and implements an IORequestHandler: OnWriteMixedOutput → play ring, OnReadClientInput → rec ring (silence if unmapped or engine stale).
- No allocation, locks, logging or IPC on the IO path.
- Info.plist: CFPlugInFactories / CFPlugInTypes with a fixed factory UUID, `AudioServerPlugIn_MachServices` = [EA_MACH_SERVICE].

## 10. macOS app

- `EtherAudio.app`, LSUIElement (menu bar only), Swift + AppKit + WebKit, macOS 15+.
- Menu: status line (engine running / clock locked / driver IO), "Open Routing…" (window with WKWebView on http://127.0.0.1:47800/), "Open in Browser", "Open Audio MIDI Setup", "View Log", "Quit".
- Polls `/api/v1/status` every 2 s; shows a warning symbol when the engine is unreachable.
- Info.plist: `NSAppTransportSecurity` → `NSAllowsLocalNetworking = true`.

## 11. Packaging

- `macos/packaging/build.sh`: builds the engine universal binary (cargo, two targets + lipo), the driver (cmake), the app (swiftc, two arches + lipo), stages `/Library/Audio/Plug-Ins/HAL/EtherAudio.driver`, `/Applications/EtherAudio.app`, `/Library/Application Support/EtherAudio/etheraudiod`, `/Library/LaunchDaemons/...plist`, signs (`SIGN_ID` env: Developer ID Application identity; default ad-hoc `-`), builds `EtherAudio-0.0.1.pkg` (package identifier `church.thebarn.etheraudio.pkg`) with pkgbuild + productbuild (`INSTALLER_SIGN_ID` optional), notarizes and staples when `NOTARY_PROFILE` is set (`xcrun notarytool submit --keychain-profile`).
- postinstall: `launchctl bootout` old daemon if loaded, `launchctl bootstrap system <plist>`, `killall coreaudiod` (not `launchctl kickstart`, blocked since macOS 14.4).
- `install-dev.sh`: same result without a pkg (sudo), for test builds (no quarantine flag).
- `uninstall.sh`: removes all installed files, boots out the daemon, restarts coreaudiod.
- launchd plist: `RunAtLoad`, `KeepAlive`, `ProcessType = Interactive`, `MachServices`, stdout/stderr to the log path, `ProgramArguments` = engine path + `--config` path.
