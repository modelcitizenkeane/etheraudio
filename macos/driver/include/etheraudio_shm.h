/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

/*
 * etheraudio_shm.h - engine <-> driver shared memory layout, version 2
 * (docs/SPEC.md §3).
 *
 * This is the C mirror of the Rust definition in crates/ea-core/src/shm.rs.
 * Both sides assert every offset at compile time; if you change one, change
 * the other and the SPEC in the same commit.
 *
 * Pure C11 (stdint.h, stdatomic.h) with no platform dependencies, so it can
 * be compile-checked anywhere. It is also usable from C++17: there the atomic
 * fields are std::atomic<T> (same size, alignment and lock-free
 * representation as the C11 _Atomic(T) on every supported target; this is
 * asserted below).
 *
 * Memory model notes:
 *  - Fields written once by the engine at initialisation are plain integers.
 *    `magic` is written last with release ordering; readers load it with
 *    acquire ordering before trusting any other field.
 *  - Fields marked "atomic" in the SPEC are atomics here. The clock block
 *    (clock_epoch .. ns_per_sample) is protected by the clock_seq seqlock. To
 *    avoid data races on the reader side those fields are atomics too, read
 *    with relaxed ordering between the two acquire loads of clock_seq.
 *    `ns_per_sample` is an IEEE-754 binary64 stored in a 64-bit atomic
 *    (`ns_per_sample_bits`); convert with memcpy.
 *  - The rings are plain float32 arrays shared across processes; each side
 *    only reads frames the other side has published through the
 *    *_written_until / rec_zeroed_until counters (release/acquire). The play
 *    ring has a single writer (the driver); the engine never writes it. The
 *    engine's play window is play_valid_from / play_epoch /
 *    play_written_until, read as described in SPEC §3.1.
 *  - Version 2: the channel counts P (channels_play) and R (channels_rec)
 *    are 1..256 each and fixed for the life of a region; the ring strides
 *    equal the counts (see ea_shm_total_size). The engine publishes the
 *    latencies the device should report (228..239); the driver reports
 *    what the Core Audio device currently has (240..259): values first,
 *    then driver_flags, all with release ordering.
 */

#ifndef ETHERAUDIO_SHM_H
#define ETHERAUDIO_SHM_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
#include <atomic>
#define EA_ATOMIC(T) std::atomic<T>
#else
#include <stdatomic.h>
#define EA_ATOMIC(T) _Atomic(T)
#endif

/* ---- Constants (SPEC §3) ---------------------------------------------- */

/** Magic number, bytes "EAH1" in little-endian memory order (unchanged). */
#define EA_SHM_MAGIC 0x31484145u
/** Layout version (1 in 0.0.1). */
#define EA_SHM_VERSION 2u
/** Header size in bytes; the play ring starts here. */
#define EA_SHM_HEADER_SIZE 4096u
/** Device and network sample rate in Hz. */
#define EA_SAMPLE_RATE 48000u
/** Fewest channels per direction. */
#define EA_MIN_CHANNELS 1u
/** Most channels per direction (in v1 this was the fixed count 64). */
#define EA_MAX_CHANNELS 256u
/** Default channel count per direction. */
#define EA_DEFAULT_CHANNELS 64u
/** Ring length in frames (power of two). */
#define EA_RING_FRAMES 16384u
/** HAL zero time stamp period in frames. */
#define EA_ZERO_TS_PERIOD 16384u
/** Most frames the driver writes into the play ring between two publications
 *  of play_written_until (SPEC 3.1); larger HAL buffers are written in chunks. */
#define EA_MAX_IO_FRAMES 6144u
/** The engine reads play frame S only if S >= play_written_until minus this
 *  (SPEC 3.1): EA_RING_FRAMES - EA_MAX_IO_FRAMES = 10240. */
#define EA_PLAY_VALID_FRAMES (EA_RING_FRAMES - EA_MAX_IO_FRAMES)
/** play_valid_from value meaning "no play frame is valid" (SPEC 3.1). */
#define EA_PLAY_WINDOW_CLOSED UINT64_MAX
/** Send lead: the engine sends packet [S, S+48) at media time
 *  S + EA_TX_PATH_FRAMES (0.25 ms). A margin inside the receiver's latency,
 *  not reported (SPEC 3.1, 3.4). */
#define EA_TX_PATH_FRAMES 12u
/** Frames per AES67 packet the engine sends (1 ms at 48 kHz). By media
 *  time M the engine may have sent frames up to
 *  M + EA_TX_PACKET_FRAMES - EA_TX_PATH_FRAMES (SPEC 3.1). */
#define EA_TX_PACKET_FRAMES 48u
/** Device safety offset reported to Core Audio (SPEC 3.4). */
#define EA_IO_SAFETY_FRAMES 48u
/** Default receive buffer: 5 ms. */
#define EA_DEFAULT_REC_LATENCY_FRAMES 240u
/** Default playout delay at the receiving device: 5 ms (SPEC 3.4). */
#define EA_DEFAULT_PLAY_LATENCY_FRAMES 240u
/** Largest latency value in the header: 100 ms. */
#define EA_MAX_LATENCY_FRAMES 4800u
/** ea_shm_total_size(1, 1). */
#define EA_SHM_MIN_TOTAL_SIZE 135168u
/** ea_shm_total_size(256, 256). */
#define EA_SHM_MAX_TOTAL_SIZE 33558528u

/** Byte offset of the play ring from the region start. */
#define EA_PLAY_RING_OFFSET ((uint64_t)EA_SHM_HEADER_SIZE)

/** driver_flags bit 0: the settings the driver applied differ from the
 *  region's settings (a configuration change is wanted or in progress). */
#define EA_DRIVER_FLAG_CHANGE_PENDING 1u
/** driver_flags bit 1: the driver has written fields 240..259 at least once
 *  into this region. */
#define EA_DRIVER_FLAG_REPORTED 2u

/** engine_state values. */
#define EA_ENGINE_STATE_STOPPED 0u
#define EA_ENGINE_STATE_FREERUN 1u
#define EA_ENGINE_STATE_PTP_LOCKED 2u

/** driver_state values. */
#define EA_DRIVER_STATE_IDLE 0u
#define EA_DRIVER_STATE_IO_RUNNING 1u

/** Readers on real-time threads retry the seqlock at most this many times. */
#define EA_SEQLOCK_RT_MAX_RETRIES 4u
/** The engine counts as absent if its heartbeat is older than this. */
#define EA_ENGINE_STALE_NS 2000000000ull

/* ---- Header (SPEC §3 table) ------------------------------------------- */

/**
 * The 4096-byte shared memory header. Never copy it by value; always access
 * it in place through a pointer into the mapped region.
 */
typedef struct ea_shm_header {
    EA_ATOMIC(uint32_t) magic;          /*   0 engine: EA_SHM_MAGIC (release, last) */
    uint32_t version;                   /*   4 engine: EA_SHM_VERSION */
    uint32_t header_size;               /*   8 engine: 4096 */
    uint32_t sample_rate;               /*  12 engine: 48000 */
    uint32_t channels_play;             /*  16 engine: P, device output channels, 1..256 */
    uint32_t channels_rec;              /*  20 engine: R, device input channels, 1..256 */
    uint32_t ring_frames;               /*  24 engine: EA_RING_FRAMES */
    uint32_t flags;                     /*  28 engine: 0 */
    uint64_t play_ring_offset;          /*  32 engine: 4096 */
    uint64_t rec_ring_offset;           /*  40 engine: ea_shm_rec_ring_offset(P) */
    uint64_t total_size;                /*  48 engine: ea_shm_total_size(P, R) */
    uint64_t engine_instance;           /*  56 engine: random nonzero id per start */
    EA_ATOMIC(uint32_t) engine_state;   /*  64 engine: EA_ENGINE_STATE_* */
    EA_ATOMIC(uint32_t) driver_state;   /*  68 driver: EA_DRIVER_STATE_* */
    EA_ATOMIC(uint64_t) engine_heartbeat_ns; /* 72 engine: host ns, >= every 100 ms */
    EA_ATOMIC(uint64_t) driver_heartbeat_ns; /* 80 driver: host ns, <= 1 s while mapped, each IO cycle */
    uint8_t _pad0[40];                  /*  88..127 */
    EA_ATOMIC(uint32_t) clock_seq;      /* 128 engine: seqlock, odd while writing */
    EA_ATOMIC(uint32_t) clock_epoch;    /* 132 engine: ++ on clock step (seqlock) */
    EA_ATOMIC(uint64_t) anchor_host_ns; /* 136 engine: host ns at anchor (seqlock) */
    EA_ATOMIC(uint64_t) anchor_sample;  /* 144 engine: media sample at anchor (seqlock) */
    EA_ATOMIC(uint64_t) ns_per_sample_bits; /* 152 engine: f64 bits (seqlock) */
    uint8_t _pad1[32];                  /* 160..191 */
    EA_ATOMIC(uint64_t) play_written_until; /* 192 driver: one past highest written (release, SPEC §3.1) */
    EA_ATOMIC(uint64_t) rec_written_until;  /* 200 engine: one past highest written (release) */
    EA_ATOMIC(uint64_t) rec_zeroed_until;   /* 208 engine: see SPEC §3 (release) */
    EA_ATOMIC(uint64_t) play_valid_from;    /* 216 driver: start of the play timeline (SPEC §3.1) */
    EA_ATOMIC(uint32_t) play_epoch;         /* 224 driver: clock_epoch of the play timeline */
    EA_ATOMIC(uint32_t) rec_latency_frames;   /* 228 engine: receive buffer, 12..4800 (SPEC 3.4) */
    EA_ATOMIC(uint32_t) play_latency_frames;  /* 232 engine: output stream latency, 0..4800 */
    EA_ATOMIC(uint32_t) safety_offset_frames; /* 236 engine: EA_IO_SAFETY_FRAMES */
    EA_ATOMIC(uint32_t) driver_channels_play; /* 240 driver: output channels of the device (0 = not written) */
    EA_ATOMIC(uint32_t) driver_channels_rec;  /* 244 driver: input channels of the device (0 = not written) */
    EA_ATOMIC(uint32_t) driver_rec_latency_frames;  /* 248 driver: input stream latency reported */
    EA_ATOMIC(uint32_t) driver_flags;               /* 252 driver: EA_DRIVER_FLAG_* (written last) */
    EA_ATOMIC(uint32_t) driver_play_latency_frames; /* 256 driver: output stream latency reported */
    uint8_t _reserved[EA_SHM_HEADER_SIZE - 260]; /* 260..4095: zero */
} ea_shm_header_t;

/* ---- Geometry (SPEC 3) -------------------------------------------------- */

/* Rings are float32 interleaved with a stride equal to the channel count:
 * the play ring (P channels) at EA_PLAY_RING_OFFSET, the rec ring (R
 * channels) right after it. Counts are fixed for the life of a region. */

/** Bytes of one ring of `ch` channels: EA_RING_FRAMES x ch x 4 = 65536 x ch. */
static inline uint64_t ea_shm_ring_bytes(uint32_t ch)
{
    return (uint64_t)EA_RING_FRAMES * (uint64_t)ch * 4u;
}

/** Byte offset of the rec ring for P play channels (always 64-byte aligned). */
static inline uint64_t ea_shm_rec_ring_offset(uint32_t p)
{
    return (uint64_t)EA_SHM_HEADER_SIZE + ea_shm_ring_bytes(p);
}

/** Total region size for P play and R rec channels. */
static inline uint64_t ea_shm_total_size(uint32_t p, uint32_t r)
{
    return ea_shm_rec_ring_offset(p) + ea_shm_ring_bytes(r);
}

/* ---- Layout assertions -------------------------------------------------- */

#ifdef __cplusplus
#define EA_STATIC_ASSERT(cond, msg) static_assert(cond, msg)
#define EA_ALIGNOF(T) alignof(T)
#else
#define EA_STATIC_ASSERT(cond, msg) _Static_assert(cond, msg)
#define EA_ALIGNOF(T) _Alignof(T)
#endif

EA_STATIC_ASSERT(sizeof(EA_ATOMIC(uint32_t)) == 4, "atomic u32 must be 4 bytes");
EA_STATIC_ASSERT(sizeof(EA_ATOMIC(uint64_t)) == 8, "atomic u64 must be 8 bytes");
EA_STATIC_ASSERT(EA_ALIGNOF(EA_ATOMIC(uint64_t)) == 8 || sizeof(void*) < 8,
    "atomic u64 must be naturally aligned");
#ifdef __cplusplus
static_assert(std::atomic<uint32_t>::is_always_lock_free, "u32 atomics must be lock free");
static_assert(std::atomic<uint64_t>::is_always_lock_free, "u64 atomics must be lock free");
#else
EA_STATIC_ASSERT(ATOMIC_INT_LOCK_FREE == 2, "u32 atomics must be lock free");
EA_STATIC_ASSERT(ATOMIC_LLONG_LOCK_FREE == 2, "u64 atomics must be lock free");
#endif

EA_STATIC_ASSERT(offsetof(ea_shm_header_t, magic) == 0, "magic");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, version) == 4, "version");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, header_size) == 8, "header_size");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, sample_rate) == 12, "sample_rate");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, channels_play) == 16, "channels_play");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, channels_rec) == 20, "channels_rec");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, ring_frames) == 24, "ring_frames");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, flags) == 28, "flags");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, play_ring_offset) == 32, "play_ring_offset");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, rec_ring_offset) == 40, "rec_ring_offset");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, total_size) == 48, "total_size");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, engine_instance) == 56, "engine_instance");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, engine_state) == 64, "engine_state");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, driver_state) == 68, "driver_state");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, engine_heartbeat_ns) == 72, "engine_heartbeat_ns");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, driver_heartbeat_ns) == 80, "driver_heartbeat_ns");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, clock_seq) == 128, "clock_seq");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, clock_epoch) == 132, "clock_epoch");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, anchor_host_ns) == 136, "anchor_host_ns");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, anchor_sample) == 144, "anchor_sample");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, ns_per_sample_bits) == 152, "ns_per_sample");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, play_written_until) == 192, "play_written_until");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, rec_written_until) == 200, "rec_written_until");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, rec_zeroed_until) == 208, "rec_zeroed_until");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, play_valid_from) == 216, "play_valid_from");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, play_epoch) == 224, "play_epoch");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, rec_latency_frames) == 228, "rec_latency_frames");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, play_latency_frames) == 232, "play_latency_frames");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, safety_offset_frames) == 236, "safety_offset_frames");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, driver_channels_play) == 240, "driver_channels_play");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, driver_channels_rec) == 244, "driver_channels_rec");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, driver_rec_latency_frames) == 248, "driver_rec_latency_frames");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, driver_flags) == 252, "driver_flags");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, driver_play_latency_frames) == 256, "driver_play_latency_frames");
EA_STATIC_ASSERT(offsetof(ea_shm_header_t, _reserved) == 260, "reserved");
EA_STATIC_ASSERT(sizeof(ea_shm_header_t) == EA_SHM_HEADER_SIZE, "header size");

EA_STATIC_ASSERT((EA_RING_FRAMES & (EA_RING_FRAMES - 1u)) == 0, "ring_frames power of two");
EA_STATIC_ASSERT(EA_PLAY_RING_OFFSET == 4096u, "play ring offset");
EA_STATIC_ASSERT((uint64_t)EA_RING_FRAMES * 4u == 65536u, "ring bytes per channel");
EA_STATIC_ASSERT((65536u % 64u) == 0 && (EA_SHM_HEADER_SIZE % 64u) == 0, "rec ring 64-byte aligned");
EA_STATIC_ASSERT(EA_SHM_MIN_TOTAL_SIZE == 4096u + 65536u * (1u + 1u), "min total size");
EA_STATIC_ASSERT(EA_SHM_MAX_TOTAL_SIZE == 4096u + 65536u * (256u + 256u), "max total size");
EA_STATIC_ASSERT(EA_MIN_CHANNELS == 1u && EA_MAX_CHANNELS == 256u, "channel range");
EA_STATIC_ASSERT(EA_PLAY_VALID_FRAMES == 10240u, "play valid frames");
EA_STATIC_ASSERT(EA_MAX_IO_FRAMES + EA_PLAY_VALID_FRAMES == EA_RING_FRAMES, "play window");
EA_STATIC_ASSERT(EA_DEFAULT_REC_LATENCY_FRAMES <= EA_MAX_LATENCY_FRAMES, "rec latency default");
EA_STATIC_ASSERT(EA_DEFAULT_PLAY_LATENCY_FRAMES <= EA_MAX_LATENCY_FRAMES, "play latency default");

#endif /* ETHERAUDIO_SHM_H */
