// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// DriverCore.hpp - platform-independent core of the EtherAudio driver.
//
// Everything in this header is pure C++17 with no Apple dependency, so it is
// unit tested on Linux (tests/test_driver_core.cpp). The Apple-specific code
// (libASPL device, Mach IPC) only glues these pieces together.
//
// Contents:
//   - ClockAnchor and the media clock math (mirror of crates/ea-core/src/clock.rs)
//   - HAL zero time stamp computation (SPEC 3.2)
//   - seqlock read of the shared clock block (SPEC 3)
//   - header validation, engine liveness and the immutable Mapping (SPEC 3,
//     3.2, 4)
//   - ring index math and ring copy helpers for the IO paths, with the ring
//     stride (channel count) passed explicitly (SPEC 3, 3.1, 9.2)
//   - the play timeline protocol: PlanPlayback / WritePlayback (SPEC 3.1)
//   - PrepareNewMapping: driver-side state of a newly mapped region
//   - host tick <-> ns conversion (mach_timebase_info numer/denom)
//   - classification of the engine's Mach reply status (SPEC 4)
//   - DeviceClock: origin / seed / free-run state machine (SPEC 3.2)
//   - PlaybackWriter: the IO thread's playback path (timeline detection,
//     implausible write filter)
//   - IoWriteOutput / IoReadInput: the IO rule for variable channel counts
//     (SPEC 9.2)
//   - DeviceSettings, SettingsFromHeader, ClampStored, WriteApplied,
//     PreferredChannelLabels / PreferredStereoPair and SettingsSync: what the
//     connector thread applies to the Core Audio device (SPEC 9.3, 9.4)
//
// Real-time safety: every function marked "RT-safe" performs no allocation,
// takes no lock, makes no system call and does not log. They are used on the
// HAL IO thread.

#pragma once

#include "etheraudio_ipc.h"
#include "etheraudio_shm.h"

#include <algorithm>
#include <array>
#include <atomic>
#include <cmath>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <mutex>
#include <vector>

namespace etheraudio {

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// Nominal host ns per media sample at 48 kHz (20833.333...).
constexpr double kNominalNsPerSample = 1e9 / double(EA_SAMPLE_RATE);

/// Bytes of one float32 sample of the device streams (a frame has one per
/// channel; the channel count varies, SPEC 9.2).
constexpr uint32_t kBytesPerSample = sizeof(float);

/// Smallest valid rec_latency_frames: max(12, round(ms x 48)) (SPEC 3.4).
constexpr uint32_t kMinRecLatencyFrames = 12;

/// When the driver rejoins the engine clock of the same instance/epoch after
/// free-running, it keeps the existing origin and seed only if both clocks
/// agree to within this many samples at that instant; otherwise it starts a
/// new timeline (new origin, new seed) so the HAL resynchronises.
constexpr double kRejoinToleranceSamples = 2.0;

// ---------------------------------------------------------------------------
// Integer helpers
// ---------------------------------------------------------------------------

namespace detail {

/// Clamps a signed 128-bit value to [0, UINT64_MAX]. RT-safe.
inline uint64_t ClampU64(__int128 v) noexcept
{
    if (v < 0) {
        return 0;
    }
    if (v > (__int128)UINT64_MAX) {
        return UINT64_MAX;
    }
    return (uint64_t)v;
}

/// Converts a double to a signed 128-bit integer with Rust `as` semantics
/// (truncation toward zero, saturating, NaN -> 0) so the C++ math matches
/// crates/ea-core/src/clock.rs bit for bit. RT-safe.
inline __int128 F64ToI128(double v) noexcept
{
    if (std::isnan(v)) {
        return 0;
    }
    // 2^126 is far beyond any value we produce; saturate well inside range.
    constexpr double kLimit = 85070591730234615865843651857942052864.0; // 2^126
    if (v >= kLimit) {
        return (__int128)1 << 126;
    }
    if (v <= -kLimit) {
        return -((__int128)1 << 126);
    }
    return (__int128)v;
}

} // namespace detail

// ---------------------------------------------------------------------------
// Clock anchor (mirror of ea_core::clock::ClockAnchor)
// ---------------------------------------------------------------------------

/// Linear mapping from host monotonic ns to media sample time:
/// M(h) = sample + (h - hostNs) / nsPerSample.
struct ClockAnchor
{
    uint64_t hostNs = 0;      ///< anchor_host_ns
    uint64_t sample = 0;      ///< anchor_sample
    double nsPerSample = 0.0; ///< ns_per_sample
    uint32_t epoch = 0;       ///< clock_epoch

    /// Anchor at the nominal 48 kHz rate.
    static ClockAnchor Nominal(uint64_t hostNs, uint64_t sample, uint32_t epoch) noexcept
    {
        return ClockAnchor{hostNs, sample, kNominalNsPerSample, epoch};
    }

    /// True if nsPerSample is finite and > 0 (an unpublished, all-zero block
    /// is not valid). RT-safe.
    bool IsValid() const noexcept
    {
        return std::isfinite(nsPerSample) && nsPerSample > 0.0;
    }

    /// Media samples elapsed since the anchor at host time h (negative before
    /// the anchor). RT-safe.
    double SamplesSinceAnchor(uint64_t h) const noexcept
    {
        return double((__int128)h - (__int128)hostNs) / nsPerSample;
    }

    /// floor(M(h)), clamped to [0, UINT64_MAX]. RT-safe.
    uint64_t MediaAtU64(uint64_t h) const noexcept
    {
        const double d = std::floor(SamplesSinceAnchor(h));
        return detail::ClampU64((__int128)sample + detail::F64ToI128(d));
    }

    /// Host ns at which M equals integer sample s (rounded half away from
    /// zero, clamped). RT-safe.
    uint64_t HostAt(uint64_t s) const noexcept
    {
        const double ds = double((__int128)s - (__int128)sample);
        return detail::ClampU64(
            (__int128)hostNs + detail::F64ToI128(std::round(ds * nsPerSample)));
    }

    /// A continuous re-anchoring at `nowNs` with a new rate (mirror of
    /// ClockAnchor::rebased in Rust): anchored on s = floor(M(now)) at
    /// HostAt(s), so the old and new mapping agree at that point. RT-safe.
    ClockAnchor Rebased(uint64_t nowNs, double newNsPerSample) const noexcept
    {
        const uint64_t s = MediaAtU64(nowNs);
        return ClockAnchor{HostAt(s), s, newNsPerSample, epoch};
    }
};

/// Origin: media_now rounded down to a multiple of period (SPEC 3.2).
/// period must be nonzero. RT-safe.
inline uint64_t ChooseOrigin(uint64_t mediaNow, uint64_t period) noexcept
{
    return mediaNow - mediaNow % period;
}

/// Zero time stamp seed (SPEC 3.2): 1 + clock_epoch + low 32 bits of
/// engine_instance, wrapping. Mirror of ea_core::clock::zero_ts_seed. RT-safe.
inline uint64_t ZeroTsSeed(uint32_t clockEpoch, uint64_t engineInstance) noexcept
{
    return 1u + (uint64_t)clockEpoch + (engineInstance & 0xFFFFFFFFull);
}

/// Result of a zero time stamp computation, in host ns (convert to ticks with
/// HostTimebase before returning it to the HAL).
struct ZeroTimeStamp
{
    double sampleTime = 0.0; ///< device sample time, multiple of the period
    uint64_t hostNs = 0;     ///< host ns at that sample time
    uint64_t seed = 0;
};

/// HAL zero time stamp (SPEC 3.2), bit-exact mirror of
/// ea_core::clock::hal_zero_timestamp:
///
///   x      = (anchor.sample - origin) + (now - anchor.hostNs) / nsPerSample
///   k      = floor(x / period)
///   sample = k * period
///   host   = anchor.hostNs + round((origin + sample - anchor.sample) * nsPerSample)
///
/// Returns {sample, host}. period must be nonzero. RT-safe.
inline void HalZeroTimestamp(const ClockAnchor& anchor,
    uint64_t nowNs,
    uint64_t origin,
    uint64_t period,
    double* outSample,
    uint64_t* outHostNs) noexcept
{
    const double base = double((__int128)anchor.sample - (__int128)origin);
    const double x = base + anchor.SamplesSinceAnchor(nowNs);
    const __int128 k = detail::F64ToI128(std::floor(x / double(period)));
    const __int128 sample = k * (__int128)period;
    const __int128 mediaMinusAnchor = (__int128)origin + sample - (__int128)anchor.sample;
    const __int128 host = (__int128)anchor.hostNs +
                          detail::F64ToI128(std::round(double(mediaMinusAnchor) * anchor.nsPerSample));
    *outSample = double(sample);
    *outHostNs = detail::ClampU64(host);
}

// ---------------------------------------------------------------------------
// Host timebase
// ---------------------------------------------------------------------------

/// mach_timebase_info numer/denom: ns = ticks * numer / denom.
/// Intel Macs: 1/1. Apple silicon: 125/3 (24 MHz ticks).
struct HostTimebase
{
    uint32_t numer = 1;
    uint32_t denom = 1;

    /// RT-safe.
    uint64_t TicksToNs(uint64_t ticks) const noexcept
    {
        return detail::ClampU64((__int128)ticks * numer / denom);
    }

    /// RT-safe. Rounds to the nearest tick.
    uint64_t NsToTicks(uint64_t ns) const noexcept
    {
        const __int128 n = (__int128)ns * denom;
        return detail::ClampU64((n + numer / 2) / numer);
    }
};

// ---------------------------------------------------------------------------
// Shared memory header access
// ---------------------------------------------------------------------------

/// Seqlock read of the clock block (SPEC 3): s1 = load(acquire), retry if odd;
/// read fields (relaxed atomics); acquire fence; s2 = load; retry if s1 != s2.
/// Tries at most 1 + maxRetries times. Returns false if no consistent snapshot
/// was obtained or the published anchor is not valid (nothing published yet);
/// the caller then keeps its last good copy. RT-safe.
inline bool ReadClock(const ea_shm_header_t* h, unsigned maxRetries, ClockAnchor* out) noexcept
{
    for (unsigned attempt = 0; attempt <= maxRetries; attempt++) {
        const uint32_t s1 = h->clock_seq.load(std::memory_order_acquire);
        if (s1 & 1u) {
            continue;
        }
        ClockAnchor a;
        a.epoch = h->clock_epoch.load(std::memory_order_relaxed);
        a.hostNs = h->anchor_host_ns.load(std::memory_order_relaxed);
        a.sample = h->anchor_sample.load(std::memory_order_relaxed);
        const uint64_t bits = h->ns_per_sample_bits.load(std::memory_order_relaxed);
        std::memcpy(&a.nsPerSample, &bits, sizeof(double));
        std::atomic_thread_fence(std::memory_order_acquire);
        const uint32_t s2 = h->clock_seq.load(std::memory_order_relaxed);
        if (s1 == s2) {
            if (!a.IsValid()) {
                return false;
            }
            *out = a;
            return true;
        }
    }
    return false;
}

/// Writer side of the seqlock (used by tests and tools that emulate the
/// engine; the real writer is ea_core::shm::ShmHeader::write_clock).
inline void WriteClock(ea_shm_header_t* h, const ClockAnchor& a) noexcept
{
    const uint32_t s = h->clock_seq.load(std::memory_order_relaxed);
    h->clock_seq.store((s + 1u) | 1u, std::memory_order_relaxed);
    std::atomic_thread_fence(std::memory_order_release);
    h->clock_epoch.store(a.epoch, std::memory_order_relaxed);
    h->anchor_host_ns.store(a.hostNs, std::memory_order_relaxed);
    h->anchor_sample.store(a.sample, std::memory_order_relaxed);
    uint64_t bits;
    std::memcpy(&bits, &a.nsPerSample, sizeof(double));
    h->ns_per_sample_bits.store(bits, std::memory_order_relaxed);
    h->clock_seq.store(((s + 1u) | 1u) + 1u, std::memory_order_release);
}

/// Header validation result.
enum class HeaderStatus
{
    Ok,
    BadMagic,
    BadVersion,
    BadLayout,
    TooSmall,
};

/// Human readable name of a HeaderStatus (static string).
inline const char* HeaderStatusName(HeaderStatus s) noexcept
{
    switch (s) {
    case HeaderStatus::Ok:
        return "ok";
    case HeaderStatus::BadMagic:
        return "bad magic";
    case HeaderStatus::BadVersion:
        return "bad version";
    case HeaderStatus::BadLayout:
        return "layout mismatch";
    case HeaderStatus::TooSmall:
        return "region too small";
    }
    return "unknown";
}

/// True if `ch` is a valid per-direction channel count (1..256). RT-safe.
constexpr bool ChannelsValid(uint32_t ch) noexcept
{
    return ch >= EA_MIN_CHANNELS && ch <= EA_MAX_CHANNELS;
}

/// Validates a mapped header (SPEC 3, same rules as ea_core ShmHeader::
/// validate): magic (acquire), version 2, header size, sample rate,
/// 1 <= P <= 256, 1 <= R <= 256, ring frames, play ring offset 4096, rec ring
/// offset = ea_shm_rec_ring_offset(P), total size = ea_shm_total_size(P, R),
/// engine_instance != 0, and `mappedLen` >= total size. RT-safe.
inline HeaderStatus ValidateHeader(const ea_shm_header_t* h, uint64_t mappedLen) noexcept
{
    if (mappedLen < EA_SHM_HEADER_SIZE) {
        return HeaderStatus::TooSmall;
    }
    if (h->magic.load(std::memory_order_acquire) != EA_SHM_MAGIC) {
        return HeaderStatus::BadMagic;
    }
    if (h->version != EA_SHM_VERSION) {
        return HeaderStatus::BadVersion;
    }
    const uint32_t p = h->channels_play;
    const uint32_t r = h->channels_rec;
    const bool countsOk = ChannelsValid(p) && ChannelsValid(r);
    const bool layoutOk = countsOk && h->header_size == EA_SHM_HEADER_SIZE &&
                          h->sample_rate == EA_SAMPLE_RATE && h->ring_frames == EA_RING_FRAMES &&
                          h->play_ring_offset == EA_PLAY_RING_OFFSET &&
                          h->rec_ring_offset == ea_shm_rec_ring_offset(p) &&
                          h->total_size == ea_shm_total_size(p, r) && h->engine_instance != 0;
    if (!layoutOk) {
        return HeaderStatus::BadLayout;
    }
    if (mappedLen < ea_shm_total_size(p, r)) {
        return HeaderStatus::TooSmall;
    }
    return HeaderStatus::Ok;
}

/// One mapping of the engine's region in this process (SPEC 4, 9.2).
/// Immutable once published: the geometry is read once, at validation.
struct Mapping
{
    void* base = nullptr;        ///< mapped address
    uint64_t size = 0;           ///< mapped size in bytes (>= total size)
    uint64_t instance = 0;       ///< engine_instance read at validation time
    uint32_t channelsPlay = 0;   ///< P: play ring stride (device outputs)
    uint32_t channelsRec = 0;    ///< R: rec ring stride (device inputs)
    uint64_t recRingOffset = 0;  ///< ea_shm_rec_ring_offset(P)

    ea_shm_header_t* Header() const noexcept
    {
        return static_cast<ea_shm_header_t*>(base);
    }

    /// Base of the play ring (P channels). RT-safe.
    float* PlayRingBase() const noexcept
    {
        return reinterpret_cast<float*>(static_cast<uint8_t*>(base) + EA_PLAY_RING_OFFSET);
    }

    /// Base of the rec ring (R channels). RT-safe.
    float* RecRingBase() const noexcept
    {
        return reinterpret_cast<float*>(static_cast<uint8_t*>(base) + recRingOffset);
    }
};

/// Validates the region mapped at `base` (`size` bytes) and, if it is
/// valid, fills `out` with its immutable description (SPEC 4: "records P, R,
/// rec_ring_offset in the immutable Mapping"). `out` is untouched on error.
/// Non-real-time use (connector thread), but RT-safe.
inline HeaderStatus DescribeMapping(void* base, uint64_t size, Mapping* out) noexcept
{
    const auto* h = static_cast<const ea_shm_header_t*>(base);
    const HeaderStatus hs = ValidateHeader(h, size);
    if (hs != HeaderStatus::Ok) {
        return hs;
    }
    out->base = base;
    out->size = size;
    out->instance = h->engine_instance;
    out->channelsPlay = h->channels_play;
    out->channelsRec = h->channels_rec;
    out->recRingOffset = ea_shm_rec_ring_offset(h->channels_play);
    return HeaderStatus::Ok;
}

/// Sanity bounds for the region size in a Mach reply (SPEC 4): at least
/// EA_SHM_MIN_TOTAL_SIZE, at most EA_SHM_MAX_TOTAL_SIZE, and never more than
/// `maxRegionSize` (the 64 MiB kMaxRegionSize bound). RT-safe.
constexpr bool ReplySizePlausible(uint64_t size, uint64_t maxRegionSize) noexcept
{
    return size >= EA_SHM_MIN_TOTAL_SIZE && size <= EA_SHM_MAX_TOTAL_SIZE && size <= maxRegionSize;
}

/// True if the engine is running and its heartbeat is at most
/// EA_ENGINE_STALE_NS old at nowNs (SPEC 3.2). RT-safe.
inline bool EngineAlive(const ea_shm_header_t* h, uint64_t nowNs) noexcept
{
    if (h->engine_state.load(std::memory_order_acquire) == EA_ENGINE_STATE_STOPPED) {
        return false;
    }
    const uint64_t hb = h->engine_heartbeat_ns.load(std::memory_order_acquire);
    const uint64_t age = nowNs > hb ? nowNs - hb : 0;
    return age <= EA_ENGINE_STALE_NS;
}

/// Stores max(current, v) with release ordering (lock-free CAS loop; the
/// driver is the only writer, so it normally succeeds first time). RT-safe.
inline void StoreMaxRelease(std::atomic<uint64_t>& a, uint64_t v) noexcept
{
    uint64_t cur = a.load(std::memory_order_relaxed);
    while (cur < v &&
           !a.compare_exchange_weak(
               cur, v, std::memory_order_release, std::memory_order_relaxed)) {
    }
}

// ---------------------------------------------------------------------------
// Rings (SPEC 3): float32 interleaved, frame for media time t at index
// t & (ring_frames - 1), channel c at float index frame_index * channels + c.
// ---------------------------------------------------------------------------

/// Frame index of media sample time t in a ring of `ringFrames` (power of two).
/// RT-safe.
constexpr uint32_t RingFrameIndex(uint64_t t, uint32_t ringFrames) noexcept
{
    return uint32_t(t & uint64_t(ringFrames - 1u));
}

/// Base of the play ring in a region starting at `base`. RT-safe.
inline float* PlayRing(void* base) noexcept
{
    return reinterpret_cast<float*>(static_cast<uint8_t*>(base) + EA_PLAY_RING_OFFSET);
}

/// Base of the rec ring in a region starting at `base` whose play ring has
/// `channelsPlay` channels (SPEC 3: rec_ring_offset(P)). RT-safe.
inline float* RecRing(void* base, uint32_t channelsPlay) noexcept
{
    return reinterpret_cast<float*>(
        static_cast<uint8_t*>(base) + ea_shm_rec_ring_offset(channelsPlay));
}

/// Copies `frames` interleaved frames of `channels` channels (the ring
/// stride) into `ring` starting at media time t, wrapping at the end. At most
/// EA_RING_FRAMES frames are written (the last ones win). RT-safe.
inline void RingWrite(
    float* ring, uint32_t channels, uint64_t t, const float* src, uint32_t frames) noexcept
{
    if (frames > EA_RING_FRAMES) {
        src += size_t(frames - EA_RING_FRAMES) * channels;
        t += frames - EA_RING_FRAMES;
        frames = EA_RING_FRAMES;
    }
    const size_t frameBytes = size_t(channels) * kBytesPerSample;
    const uint32_t idx = RingFrameIndex(t, EA_RING_FRAMES);
    const uint32_t first = std::min<uint32_t>(frames, EA_RING_FRAMES - idx);
    std::memcpy(ring + size_t(idx) * channels, src, size_t(first) * frameBytes);
    if (first < frames) {
        std::memcpy(ring, src + size_t(first) * channels, size_t(frames - first) * frameBytes);
    }
}

/// Sets `frames` frames of a ring of `channels` channels starting at media
/// time t to silence, wrapping at the end. At most EA_RING_FRAMES frames are
/// cleared. RT-safe.
inline void RingZero(float* ring, uint32_t channels, uint64_t t, uint64_t frames) noexcept
{
    if (frames == 0) {
        return;
    }
    const size_t frameBytes = size_t(channels) * kBytesPerSample;
    const uint32_t n = uint32_t(std::min<uint64_t>(frames, EA_RING_FRAMES));
    const uint32_t idx = RingFrameIndex(t, EA_RING_FRAMES);
    const uint32_t first = std::min<uint32_t>(n, EA_RING_FRAMES - idx);
    std::memset(ring + size_t(idx) * channels, 0, size_t(first) * frameBytes);
    if (first < n) {
        std::memset(ring, 0, size_t(n - first) * frameBytes);
    }
}

/// Copies `frames` interleaved frames of `channels` channels out of `ring`
/// starting at media time t, wrapping. frames must be <= EA_RING_FRAMES.
/// RT-safe.
inline void RingRead(
    const float* ring, uint32_t channels, uint64_t t, float* dst, uint32_t frames) noexcept
{
    const size_t frameBytes = size_t(channels) * kBytesPerSample;
    const uint32_t idx = RingFrameIndex(t, EA_RING_FRAMES);
    const uint32_t first = std::min<uint32_t>(frames, EA_RING_FRAMES - idx);
    std::memcpy(dst, ring + size_t(idx) * channels, size_t(first) * frameBytes);
    if (first < frames) {
        std::memcpy(dst + size_t(first) * channels, ring, size_t(frames - first) * frameBytes);
    }
}

/// Converts a HAL device sample time to a media sample time:
/// media = origin + deviceSampleTime (SPEC 3.2). Returns false if the result
/// would be negative or not finite. RT-safe.
inline bool DeviceToMedia(uint64_t origin, double deviceSampleTime, uint64_t* outMedia) noexcept
{
    if (!std::isfinite(deviceSampleTime)) {
        return false;
    }
    const __int128 m =
        (__int128)origin + detail::F64ToI128(std::floor(deviceSampleTime + 0.5));
    if (m < 0 || m > (__int128)UINT64_MAX) {
        return false;
    }
    *outMedia = (uint64_t)m;
    return true;
}

// ---------------------------------------------------------------------------
// Playback: the play timeline protocol (SPEC 3.1)
//
// The driver is the only writer of the play ring. The engine sends play
// frame S as audio only if driver_state == 1, play_epoch equals the clock
// epoch it uses, and
//     max(play_valid_from, play_written_until - EA_PLAY_VALID_FRAMES)
//         <= S < play_written_until.
// So every frame in that window must have been written by the current play
// timeline: a run of writes that is contiguous in media time on one clock
// epoch. Anything that breaks the run (StartIO, new mapping, new device
// clock timeline, a gap the write cannot fill cheaply) starts a new
// timeline, which moves play_valid_from to the new write and so drops every
// older frame from the window without touching the ring.
// ---------------------------------------------------------------------------

/// Closes the engine's play window (play_valid_from = EA_PLAY_WINDOW_CLOSED,
/// release): the engine sends silence until the next play timeline begins.
/// Called before driver_state becomes 1 and when IO stops. RT-safe.
inline void ClosePlayWindow(ea_shm_header_t* h) noexcept
{
    h->play_valid_from.store(EA_PLAY_WINDOW_CLOSED, std::memory_order_release);
}

/// Prepares a region the driver has just mapped, before the IO thread can
/// see it (EngineLink::Publish; SPEC 3, 3.1): closes its play window (a
/// previous driver process may have left its window open), refreshes
/// driver_heartbeat_ns and sets driver_state to this process's IO state. A
/// driver process that died during IO (coreaudiod crash or kill) never ran
/// StopIO, so driver_state = 1 may still be in the engine's region; writing
/// IDLE here clears it as soon as a new driver process connects while no IO
/// runs. The window is closed before driver_state can become 1. Not used on
/// the IO thread, but RT-safe.
inline void PrepareNewMapping(ea_shm_header_t* h, bool ioRunning, uint64_t nowNs) noexcept
{
    ClosePlayWindow(h);
    h->driver_heartbeat_ns.store(nowNs, std::memory_order_release);
    h->driver_state.store(ioRunning ? EA_DRIVER_STATE_IO_RUNNING : EA_DRIVER_STATE_IDLE,
        std::memory_order_release);
}

/// Begins a play timeline at media time `start` on clock epoch `epoch`
/// (SPEC 3.1, before its first frames are written). The order matters: the
/// window is closed first, so an engine that reads the new start can never
/// pair it with the old epoch or the old play_written_until, and the release
/// fence orders these stores before the ring writes that follow, so an
/// engine that copied any of the new frames sees the new start when it
/// re-checks play_valid_from. RT-safe.
inline void BeginPlayTimeline(ea_shm_header_t* h, uint64_t start, uint32_t epoch) noexcept
{
    h->play_valid_from.store(EA_PLAY_WINDOW_CLOSED, std::memory_order_relaxed);
    h->play_epoch.store(epoch, std::memory_order_release);
    h->play_written_until.store(start, std::memory_order_release);
    h->play_valid_from.store(start, std::memory_order_release);
    std::atomic_thread_fence(std::memory_order_release);
}

/// Publishes frames written on the current play timeline (SPEC 3.1):
/// play_written_until = max(play_written_until, end) (release), then a
/// release fence before any further ring frames are written. The fence is
/// required: a release store (or release CAS) orders only the accesses
/// before it, so without the fence the next frames' ring stores could become
/// visible before the new play_written_until on arm64, and an engine reader
/// that copied such a lapped frame could reload the older value and accept
/// it in play_window_intact. Mirrors ea_core ShmHeader::
/// publish_play_written_until. Every publication of play_written_until on a
/// running timeline must go through this function. RT-safe (one CAS and one
/// `dmb ish` on arm64; no instruction on x86).
inline void PublishPlayWrittenUntil(ea_shm_header_t* h, uint64_t end) noexcept
{
    StoreMaxRelease(h->play_written_until, end);
    std::atomic_thread_fence(std::memory_order_release);
}

/// What one playback write of at most EA_MAX_IO_FRAMES frames does.
struct PlaybackPlan
{
    /// Begin a new play timeline at `writeFrom` before writing.
    bool newTimeline = false;
    /// Frames [zeroFrom, writeFrom) are written as silence (a small gap
    /// left by a skipped HAL cycle; never more frames than the write copies).
    uint64_t zeroFrom = 0;
    /// First frame copied from the source; source frames before it are
    /// dropped (older than the engine's window, so never sent).
    uint64_t writeFrom = 0;
    /// One past the last frame written.
    uint64_t end = 0;
};

/// Plans a playback write of `frames` (1..EA_MAX_IO_FRAMES) frames at media
/// time `mediaStart`, given the current play_valid_from and
/// play_written_until and whether the caller knows this is the first write
/// of a new device timeline (SPEC 3.1). Pure, RT-safe.
///
///   - new timeline requested, or the window is closed: new play timeline.
///   - contiguous (mediaStart == p): plain write.
///   - gap g = mediaStart - p > 0: if g <= frames and g + frames <=
///     EA_MAX_IO_FRAMES the gap is zeroed as part of this write (so a single
///     skipped HAL cycle costs no more than the copy); otherwise a new play
///     timeline starts at mediaStart (the frames of the old one that are not
///     sent yet become silence, never stale audio).
///   - overlap (mediaStart < p): rewrite on the same timeline; frames older
///     than p - EA_PLAY_VALID_FRAMES are dropped, because writing them could
///     alias ring slots the engine is reading.
inline PlaybackPlan PlanPlayback(uint64_t validFrom,
    uint64_t writtenUntil,
    uint64_t mediaStart,
    uint32_t frames,
    bool newTimeline) noexcept
{
    PlaybackPlan plan;
    plan.end = mediaStart + frames;
    plan.zeroFrom = mediaStart;
    plan.writeFrom = mediaStart;
    if (newTimeline || validFrom == EA_PLAY_WINDOW_CLOSED) {
        plan.newTimeline = true;
        return plan;
    }
    if (mediaStart > writtenUntil) {
        const uint64_t gap = mediaStart - writtenUntil;
        if (gap <= frames && gap + frames <= EA_MAX_IO_FRAMES) {
            plan.zeroFrom = writtenUntil;
        } else {
            plan.newTimeline = true;
        }
        return plan;
    }
    const uint64_t floor =
        writtenUntil > EA_PLAY_VALID_FRAMES ? writtenUntil - EA_PLAY_VALID_FRAMES : 0;
    plan.writeFrom = std::min(std::max(mediaStart, floor), plan.end);
    plan.zeroFrom = plan.writeFrom;
    return plan;
}

/// Playback (SPEC 3.1): writes `frames` frames of `channels` channels for
/// media time mediaStart on clock epoch `epoch` into the play ring `ring`
/// (stride `channels`) of the region whose header is `h`, and publishes them
/// (PublishPlayWrittenUntil: max(...), release, then a release fence).
///
/// `newTimeline` must be true for the first write after the device clock
/// started a new timeline (StartIO, new origin after a clock step, or
/// engine change): a new play timeline then begins at mediaStart, which
/// drops every frame written before from the engine's window (StartIO,
/// clock steps of any size and direction, a new engine region). Writes of
/// more than EA_MAX_IO_FRAMES frames are split into chunks that are each
/// published before the next is written.
///
/// RT-safe. Cost: copying the HAL buffer, plus zeroing a gap of at most as
/// many frames as are copied. No other ring memory is touched.
inline void WritePlayback(ea_shm_header_t* h,
    float* ring,
    uint32_t channels,
    uint64_t mediaStart,
    const float* src,
    uint32_t frames,
    bool newTimeline,
    uint32_t epoch) noexcept
{
    while (frames > 0) {
        const uint32_t n = std::min<uint32_t>(frames, EA_MAX_IO_FRAMES);
        // The driver is the only writer of these fields: relaxed is enough.
        const PlaybackPlan plan = PlanPlayback(
            h->play_valid_from.load(std::memory_order_relaxed),
            h->play_written_until.load(std::memory_order_relaxed),
            mediaStart,
            n,
            newTimeline);
        if (plan.newTimeline) {
            BeginPlayTimeline(h, mediaStart, epoch);
        }
        RingZero(ring, channels, plan.zeroFrom, plan.writeFrom - plan.zeroFrom);
        if (plan.end > plan.writeFrom) {
            RingWrite(ring,
                channels,
                plan.writeFrom,
                src + size_t(plan.writeFrom - mediaStart) * channels,
                uint32_t(plan.end - plan.writeFrom));
            // Release CAS plus release fence (SPEC 3.1 lap check).
            PublishPlayWrittenUntil(h, plan.end);
        }
        mediaStart += n;
        src += size_t(n) * channels;
        frames -= n;
        newTimeline = false;
    }
}

/// Recording (SPEC 3.1): fills `frames` frames of `channels` channels for
/// media time mediaStart from the rec ring `ring` (stride `channels`) of the
/// region whose header is `h`. Only frames t with
/// rec_zeroed_until - ring_frames <= t < rec_zeroed_until (zeroed-or-valid,
/// acquire) are copied; all others are set to silence. Returns the number of
/// frames copied from the ring. RT-safe.
inline uint32_t ReadRecord(const ea_shm_header_t* h,
    const float* ring,
    uint32_t channels,
    uint64_t mediaStart,
    float* dst,
    uint32_t frames) noexcept
{
    const size_t frameBytes = size_t(channels) * kBytesPerSample;
    const uint64_t z = h->rec_zeroed_until.load(std::memory_order_acquire);
    const uint64_t lo = z > EA_RING_FRAMES ? z - EA_RING_FRAMES : 0;
    const uint64_t hi = z;
    const uint64_t reqLo = mediaStart;
    const uint64_t reqHi = mediaStart + frames;

    const uint64_t cLo = std::max(lo, reqLo);
    const uint64_t cHi = std::min(hi, reqHi);
    if (cLo >= cHi) {
        std::memset(dst, 0, size_t(frames) * frameBytes);
        return 0;
    }
    const uint32_t lead = uint32_t(cLo - reqLo);
    const uint32_t count = uint32_t(cHi - cLo);
    const uint32_t tail = frames - lead - count;
    if (lead) {
        std::memset(dst, 0, size_t(lead) * frameBytes);
    }
    RingRead(ring, channels, cLo, dst + size_t(lead) * channels, count);
    if (tail) {
        std::memset(dst + size_t(lead + count) * channels, 0, size_t(tail) * frameBytes);
    }
    return count;
}

// ---------------------------------------------------------------------------
// Mach reply status (SPEC 4)
// ---------------------------------------------------------------------------

/// What the driver makes of a well-formed ea_shm_reply_t.
enum class ShmReplyVerdict
{
    Ok,         ///< status 0, version matches, entry is a valid send right: map it
    NotReady,   ///< status 1: engine header not initialised yet, retry later
    BadVersion, ///< status 2: engine does not speak our protocol version
    Malformed,  ///< anything else (unknown status, right on error, bad version)
};

/// Classifies the status fields of an ea_shm_reply_t (SPEC 4: 0 ok,
/// 1 NOT_READY, 2 BAD_VERSION; on error the descriptor carries
/// MACH_PORT_NULL). `entryValid` is MACH_PORT_VALID(entry.name). Every
/// verdict other than Ok means the caller destroys the message's rights.
inline ShmReplyVerdict ClassifyShmReply(int32_t status, uint32_t shmVersion, bool entryValid) noexcept
{
    switch (status) {
    case EA_SHM_STATUS_OK:
        return entryValid && shmVersion == EA_SHM_VERSION ? ShmReplyVerdict::Ok
                                                          : ShmReplyVerdict::Malformed;
    case EA_SHM_STATUS_NOT_READY:
        return entryValid ? ShmReplyVerdict::Malformed : ShmReplyVerdict::NotReady;
    case EA_SHM_STATUS_BAD_VERSION:
        return entryValid ? ShmReplyVerdict::Malformed : ShmReplyVerdict::BadVersion;
    default:
        return ShmReplyVerdict::Malformed;
    }
}

// ---------------------------------------------------------------------------
// DeviceClock (SPEC 3.2)
// ---------------------------------------------------------------------------

/// What the driver currently observes of the engine clock.
struct EngineClockObservation
{
    /// True if a mapping exists, the engine is alive and `anchor` is a valid
    /// (current or last good) engine anchor.
    bool live = false;
    /// engine_instance of the mapping (only meaningful if live).
    uint64_t instance = 0;
    /// Engine anchor (only meaningful if live).
    ClockAnchor anchor;
};

/// The driver's device clock: maps device sample time to media time through
/// `origin`, and produces HAL zero time stamps.
///
/// Timelines: a timeline is identified by (engine_instance, clock_epoch);
/// instance 0 denotes the driver's own free-run timeline (used before the
/// engine was ever seen). A new timeline gets a new origin
/// (ChooseOrigin(M(now), period)) and a new seed.
///
/// Engine absent: the driver free-runs at the nominal rate from an anchor it
/// captures itself. If it was following the engine, the free-run anchor is
/// placed on the engine's current zero time stamp boundary, so the engine
/// timeline continues seamlessly (same origin, seed and current stamp). When the
/// same engine instance/epoch comes back it is rejoined seamlessly if both
/// clocks agree within kRejoinToleranceSamples, otherwise a new timeline is
/// started and a driver-local reseed counter is added to the SPEC seed so the
/// seed is guaranteed to change.
///
/// Not thread-safe: all calls happen on the HAL IO path, which libASPL
/// serialises (Device::StartIO, StopIO, GetZeroTimeStamp and DoIOOperation all
/// lock Device::ioMutex_). All methods are RT-safe.
class DeviceClock
{
public:
    explicit DeviceClock(uint32_t period = EA_ZERO_TS_PERIOD) noexcept
        : period_(period)
    {
    }

    /// Forgets the current timeline; the next Update() chooses a fresh origin.
    /// Called at the first StartIO (SPEC 3.2: origin = media time at first
    /// StartIO rounded down to a multiple of the period).
    void Reset() noexcept
    {
        haveTimeline_ = false;
        live_ = false;
    }

    /// Updates the timeline from an engine observation at host time nowNs and
    /// returns the zero time stamp (host time in ns).
    ZeroTimeStamp Update(uint64_t nowNs, const EngineClockObservation& eng) noexcept
    {
        if (eng.live) {
            bool same = haveTimeline_ && eng.instance == instance_ && eng.anchor.epoch == epoch_;
            if (same && !live_) {
                // Rejoining the engine clock after free-running.
                const double drift =
                    double((__int128)eng.anchor.sample - (__int128)anchor_.sample) +
                    eng.anchor.SamplesSinceAnchor(nowNs) - anchor_.SamplesSinceAnchor(nowNs);
                if (!(std::fabs(drift) <= kRejoinToleranceSamples)) {
                    same = false;
                    reseed_++;
                }
            }
            if (!same) {
                origin_ = ChooseOrigin(eng.anchor.MediaAtU64(nowNs), period_);
                instance_ = eng.instance;
                epoch_ = eng.anchor.epoch;
                haveTimeline_ = true;
                generation_++;
            }
            anchor_ = eng.anchor;
            live_ = true;
        } else {
            if (!haveTimeline_) {
                // Never saw the engine: own free-run timeline from media 0.
                anchor_ = ClockAnchor::Nominal(nowNs, 0, 0);
                instance_ = 0;
                epoch_ = 0;
                origin_ = 0;
                haveTimeline_ = true;
                generation_++;
            } else if (live_) {
                // Engine just went away: continue its timeline at the nominal
                // rate, anchored on the current zero time stamp boundary so
                // the stamp the HAL last saw stays exactly the same.
                double s = 0;
                uint64_t h = 0;
                HalZeroTimestamp(anchor_, nowNs, origin_, period_, &s, &h);
                const __int128 boundary = (__int128)origin_ + detail::F64ToI128(s);
                if (boundary >= 0 && h <= nowNs) {
                    anchor_ = ClockAnchor{h, (uint64_t)boundary, kNominalNsPerSample, epoch_};
                } else {
                    anchor_ = anchor_.Rebased(nowNs, kNominalNsPerSample);
                }
            }
            live_ = false;
        }

        ZeroTimeStamp ts;
        HalZeroTimestamp(anchor_, nowNs, origin_, period_, &ts.sampleTime, &ts.hostNs);
        ts.seed = ZeroTsSeed(epoch_, instance_) + reseed_;
        return ts;
    }

    /// True if the last Update() followed the live engine clock.
    bool EngineLive() const noexcept
    {
        return haveTimeline_ && live_;
    }

    /// engine_instance of the current timeline (0 = own free-run timeline).
    uint64_t Instance() const noexcept
    {
        return instance_;
    }

    /// clock_epoch of the current timeline.
    uint32_t Epoch() const noexcept
    {
        return epoch_;
    }

    /// Media sample time of device sample time 0.
    uint64_t Origin() const noexcept
    {
        return origin_;
    }

    /// Anchor in use (engine anchor or own free-run anchor).
    const ClockAnchor& Anchor() const noexcept
    {
        return anchor_;
    }

    /// True once a timeline exists.
    bool HasTimeline() const noexcept
    {
        return haveTimeline_;
    }

    /// Increments every time a new timeline (new origin) is started.
    uint64_t Generation() const noexcept
    {
        return generation_;
    }

private:
    uint32_t period_;
    bool haveTimeline_ = false;
    bool live_ = false;
    uint64_t instance_ = 0;
    uint32_t epoch_ = 0;
    uint64_t origin_ = 0;
    uint64_t reseed_ = 0;
    uint64_t generation_ = 0;
    ClockAnchor anchor_;
};

// ---------------------------------------------------------------------------
// Playback path of the IO thread (EtherAudioDevice::OnWriteMixedOutput)
// ---------------------------------------------------------------------------

/// True if a playback write starting at media time `media` is plausible at
/// media time `mediaNow` (the engine's M(now)): not more than
/// EA_PLAY_VALID_FRAMES in the past and not more than EA_RING_FRAMES in the
/// future. Core Audio hands output a little ahead of the time it is
/// presented (at most a few IO buffers), so a write outside these bounds
/// carries a sample time that does not belong to the current device
/// timeline, e.g. one HAL cycle still timed on the previous timeline right
/// after a new origin was chosen: its media time is then off by
/// (new origin - old origin), about as long as IO had run. Starting a play
/// timeline there would mute every correctly timed write until real time
/// caught up with it. The bound cannot catch such a write when the origins
/// are only one EA_ZERO_TS_PERIOD apart (the stale write then lands up to
/// EA_RING_FRAMES ahead of M(now)); PlaybackWriter::Write handles that case
/// by abandoning a play timeline that has not started yet. RT-safe.
/// Frames past M(now) the engine may already have sent: it sends packet
/// [S, S + EA_TX_PACKET_FRAMES) at media time S + EA_TX_PATH_FRAMES
/// (SPEC 3.1).
constexpr uint64_t kTxSentAheadFrames = EA_TX_PACKET_FRAMES - EA_TX_PATH_FRAMES;

inline bool PlayWriteTimePlausible(uint64_t media, uint64_t mediaNow) noexcept
{
    const uint64_t lo = mediaNow > EA_PLAY_VALID_FRAMES ? mediaNow - EA_PLAY_VALID_FRAMES : 0;
    const uint64_t hi =
        mediaNow <= UINT64_MAX - EA_RING_FRAMES ? mediaNow + EA_RING_FRAMES : UINT64_MAX;
    return media >= lo && media <= hi;
}

/// IO-thread state of the playback path: maps a HAL output buffer to media
/// time through the device clock, drops implausibly timed writes, and starts
/// a new play timeline on the first write of a new device timeline or
/// mapping (SPEC 3.1), or on a write that lies entirely before a play
/// timeline which has not started playing yet (none of its frames can have
/// been sent: vf > M(now) + kTxSentAheadFrames). Not thread-safe: used only on
/// the HAL IO path (and in StartIO, which libASPL serialises with it).
/// RT-safe.
class PlaybackWriter
{
public:
    /// The next write begins a new play timeline (first StartIO).
    void Reset() noexcept
    {
        mapping_ = nullptr;
    }

    /// Writes `frames` frames of `channels` channels of `src` for HAL
    /// device sample time `deviceSampleTime` into the play ring `ring`
    /// (stride `channels`) of the region whose header is `h`. `mapping`
    /// identifies the region (a new value begins a new play timeline);
    /// `clock` must follow that region's live engine
    /// (EtherAudioDevice::IoMapping checked it). Returns false if the write
    /// was discarded (time not representable, or implausible: see
    /// PlayWriteTimePlausible). A discarded write does not consume the "new
    /// timeline" state, so the next plausible write still begins a new play
    /// timeline. RT-safe.
    bool Write(ea_shm_header_t* h,
        float* ring,
        uint32_t channels,
        const void* mapping,
        const DeviceClock& clock,
        uint64_t nowNs,
        double deviceSampleTime,
        const float* src,
        uint32_t frames) noexcept
    {
        uint64_t media = 0;
        if (!DeviceToMedia(clock.Origin(), deviceSampleTime, &media)) {
            return false;
        }
        const uint64_t mediaNow = clock.Anchor().MediaAtU64(nowNs);
        if (!PlayWriteTimePlausible(media, mediaNow)) {
            implausible_.fetch_add(1, std::memory_order_relaxed);
            return false;
        }
        // A play timeline that has not started playing and that this write
        // lies entirely before was started by a mistimed write (a stale HAL
        // cycle that passed the plausibility bound): on that timeline this
        // write could never enter the engine's window, and neither could
        // any correctly timed write until real time reached vf. Begin a new
        // play timeline here instead. "Started playing" follows the
        // engine's send rule: packet [S, S+48) leaves at media time
        // S + EA_TX_PATH_FRAMES, so by M(now) the engine may have sent
        // frames up to M(now) + kTxSentAheadFrames. A timeline with vf at or
        // below that may already be on the wire, so one stray old write can
        // never tear it down. The driver is the only writer: relaxed is
        // enough.
        const uint64_t vf = h->play_valid_from.load(std::memory_order_relaxed);
        const bool futureTimelineSkipped = vf != EA_PLAY_WINDOW_CLOSED &&
                                           vf > mediaNow + kTxSentAheadFrames &&
                                           media + uint64_t(frames) <= vf;
        const bool newTimeline = generation_ != clock.Generation() || mapping_ != mapping ||
                                 futureTimelineSkipped;
        generation_ = clock.Generation();
        mapping_ = mapping;
        WritePlayback(h, ring, channels, media, src, frames, newTimeline, clock.Epoch());
        return true;
    }

    /// Number of writes dropped as implausibly timed (diagnostics; may be
    /// read from any thread).
    uint64_t ImplausibleWrites() const noexcept
    {
        return implausible_.load(std::memory_order_relaxed);
    }

private:
    // DeviceClock::Generation() and mapping of the last playback write, to
    // detect the first write of a new timeline.
    uint64_t generation_ = 0;
    const void* mapping_ = nullptr;
    std::atomic<uint64_t> implausible_{0};
};

// ---------------------------------------------------------------------------
// IO with variable channel counts (SPEC 9.2)
// ---------------------------------------------------------------------------

/// The output half of the SPEC 9.2 IO rule: the mapping is used for output
/// only if its play ring stride equals `ioChannels`, the channel count of
/// the device's current output stream format; otherwise (no mapping, device
/// being reconfigured) the output is discarded. The HAL passes `bytesCount`
/// for its own format: frames = bytesCount / (ioChannels x 4). Returns true
/// if the buffer was written into the play ring. RT-safe.
inline bool IoWriteOutput(PlaybackWriter& player,
    const Mapping* m,
    uint32_t ioChannels,
    const DeviceClock& clock,
    uint64_t nowNs,
    double deviceSampleTime,
    const void* bytes,
    uint32_t bytesCount) noexcept
{
    if (!m || ioChannels == 0 || m->channelsPlay != ioChannels) {
        return false;
    }
    const uint32_t frames = bytesCount / (ioChannels * kBytesPerSample);
    if (frames == 0) {
        return false;
    }
    return player.Write(m->Header(),
        m->PlayRingBase(),
        ioChannels,
        m,
        clock,
        nowNs,
        deviceSampleTime,
        static_cast<const float*>(bytes),
        frames);
}

/// The input half of the SPEC 9.2 IO rule: the mapping is used for input
/// only if its rec ring stride equals `ioChannels`, the channel count of the
/// device's current input stream format; otherwise (no mapping, device being
/// reconfigured, time not representable) the whole buffer is silence. Any
/// trailing partial frame is zeroed. Returns the frames copied from the
/// ring. RT-safe.
inline uint32_t IoReadInput(const Mapping* m,
    uint32_t ioChannels,
    const DeviceClock& clock,
    double deviceSampleTime,
    void* bytes,
    uint32_t bytesCount) noexcept
{
    uint64_t media = 0;
    if (!m || ioChannels == 0 || m->channelsRec != ioChannels ||
        !DeviceToMedia(clock.Origin(), deviceSampleTime, &media)) {
        std::memset(bytes, 0, bytesCount);
        return 0;
    }
    const uint32_t frameBytes = ioChannels * kBytesPerSample;
    const uint32_t frames = bytesCount / frameBytes;
    const uint32_t copied = ReadRecord(
        m->Header(), m->RecRingBase(), ioChannels, media, static_cast<float*>(bytes), frames);
    const uint32_t used = frames * frameBytes;
    if (used < bytesCount) {
        std::memset(static_cast<uint8_t*>(bytes) + used, 0, bytesCount - used);
    }
    return copied;
}

// ---------------------------------------------------------------------------
// Device settings: counts and latencies applied to Core Audio (SPEC 9.3, 9.4)
// ---------------------------------------------------------------------------

/// What the Core Audio device has (or should have): stream channel counts,
/// stream latencies and the device safety offset, in frames at 48 kHz.
struct DeviceSettings
{
    uint32_t play = EA_DEFAULT_CHANNELS;                     ///< output stream channels
    uint32_t rec = EA_DEFAULT_CHANNELS;                      ///< input stream channels
    uint32_t recLatency = EA_DEFAULT_REC_LATENCY_FRAMES;     ///< input stream latency
    uint32_t playLatency = EA_DEFAULT_PLAY_LATENCY_FRAMES;   ///< output stream latency
    uint32_t safetyOffset = EA_IO_SAFETY_FRAMES;             ///< device safety offset

    bool operator==(const DeviceSettings& o) const noexcept
    {
        return play == o.play && rec == o.rec && recLatency == o.recLatency &&
               playLatency == o.playLatency && safetyOffset == o.safetyOffset;
    }

    bool operator!=(const DeviceSettings& o) const noexcept
    {
        return !(*this == o);
    }

    /// True if both have the same stream channel counts.
    bool SameCounts(const DeviceSettings& o) const noexcept
    {
        return play == o.play && rec == o.rec;
    }
};

/// The settings a region asks for (SPEC 9.3): counts from the mapping
/// (validated, immutable); recLatency from header 228 (valid 12..4800),
/// playLatency from 232 (valid 0..4800), safetyOffset from 236 (valid
/// 0..4800), all acquire. A value outside its range keeps `applied`'s value.
/// RT-safe (used on the connector thread).
inline DeviceSettings SettingsFromHeader(
    const ea_shm_header_t* h, const Mapping& m, const DeviceSettings& applied) noexcept
{
    DeviceSettings d = applied;
    d.play = m.channelsPlay;
    d.rec = m.channelsRec;
    const uint32_t rl = h->rec_latency_frames.load(std::memory_order_acquire);
    const uint32_t pl = h->play_latency_frames.load(std::memory_order_acquire);
    const uint32_t so = h->safety_offset_frames.load(std::memory_order_acquire);
    if (rl >= kMinRecLatencyFrames && rl <= EA_MAX_LATENCY_FRAMES) {
        d.recLatency = rl;
    }
    if (pl <= EA_MAX_LATENCY_FRAMES) {
        d.playLatency = pl;
    }
    if (so <= EA_MAX_LATENCY_FRAMES) {
        d.safetyOffset = so;
    }
    return d;
}

/// The settings to create the device with, from the plug-in storage values
/// (SPEC 9.4; -1 = missing). A count outside 1..256 becomes 64, a receive
/// latency outside 12..4800 and a play latency outside 0..4800 become 240;
/// the safety offset is always EA_IO_SAFETY_FRAMES. RT-safe.
inline DeviceSettings ClampStored(
    int64_t play, int64_t rec, int64_t recLatency, int64_t playLatency) noexcept
{
    DeviceSettings d;
    const auto inRange = [](int64_t v, int64_t lo, int64_t hi) { return v >= lo && v <= hi; };
    d.play = inRange(play, EA_MIN_CHANNELS, EA_MAX_CHANNELS) ? uint32_t(play) : EA_DEFAULT_CHANNELS;
    d.rec = inRange(rec, EA_MIN_CHANNELS, EA_MAX_CHANNELS) ? uint32_t(rec) : EA_DEFAULT_CHANNELS;
    d.recLatency = inRange(recLatency, kMinRecLatencyFrames, EA_MAX_LATENCY_FRAMES)
                       ? uint32_t(recLatency)
                       : EA_DEFAULT_REC_LATENCY_FRAMES;
    d.playLatency = inRange(playLatency, 0, EA_MAX_LATENCY_FRAMES) ? uint32_t(playLatency)
                                                                   : EA_DEFAULT_PLAY_LATENCY_FRAMES;
    d.safetyOffset = EA_IO_SAFETY_FRAMES;
    return d;
}

/// Reports what the Core Audio device currently has into a region (SPEC 3,
/// 9.3): 240, 244, 248 and 256 first, then driver_flags = REPORTED |
/// (differs ? CHANGE_PENDING : 0), all release, so a reader that sees the
/// flags also sees the values written before them. RT-safe.
inline void WriteApplied(ea_shm_header_t* h, const DeviceSettings& applied, bool differs) noexcept
{
    h->driver_channels_play.store(applied.play, std::memory_order_release);
    h->driver_channels_rec.store(applied.rec, std::memory_order_release);
    h->driver_rec_latency_frames.store(applied.recLatency, std::memory_order_release);
    h->driver_play_latency_frames.store(applied.playLatency, std::memory_order_release);
    h->driver_flags.store(
        EA_DRIVER_FLAG_REPORTED | (differs ? EA_DRIVER_FLAG_CHANGE_PENDING : 0u),
        std::memory_order_release);
}

/// Core Audio channel labels (CoreAudioBaseTypes.h; the Mac build checks
/// them with static_asserts in EtherAudioDevice.cpp).
constexpr uint32_t kChannelLabelLeft = 1;        ///< kAudioChannelLabel_Left
constexpr uint32_t kChannelLabelRight = 2;       ///< kAudioChannelLabel_Right
constexpr uint32_t kChannelLabelMono = 42;       ///< kAudioChannelLabel_Mono
constexpr uint32_t kChannelLabelDiscrete0 = 1u << 16; ///< kAudioChannelLabel_Discrete_0

/// Labels of the preferred channel layout of one direction with n channels
/// (SPEC 9.3): Mono for 1, Left/Right for 2, Discrete_0 + i otherwise.
/// Allocates (control thread only).
inline std::vector<uint32_t> PreferredChannelLabels(uint32_t n)
{
    if (n == 1) {
        return {kChannelLabelMono};
    }
    if (n == 2) {
        return {kChannelLabelLeft, kChannelLabelRight};
    }
    std::vector<uint32_t> v(n);
    for (uint32_t i = 0; i < n; i++) {
        v[i] = kChannelLabelDiscrete0 + i;
    }
    return v;
}

/// Preferred stereo pair of one direction with n channels (SPEC 9.3):
/// channels 1 and 2, or 1 and 1 for a mono stream. RT-safe.
inline std::array<uint32_t, 2> PreferredStereoPair(uint32_t n) noexcept
{
    if (n <= 1) {
        return {1, 1};
    }
    return {1, 2};
}

/// The connector thread's half of SPEC 9.3, without Core Audio: decides on
/// every tick what to report into the region and whether to request a
/// configuration change, persist the applied settings or notify the
/// per-direction layout properties. The device glue (EtherAudioDevice)
/// performs those actions and calls MarkApplied() from inside the HAL's
/// configuration change.
///
/// Thread safety: Tick() runs on the connector thread, MarkApplied() on the
/// HAL thread that performs the configuration change (or in place on the
/// connector thread); both are non-real-time. An internal mutex guards the
/// state; it is never held while the caller talks to the HAL.
class SettingsSync
{
public:
    /// A pending request is given up (and retried) after this long: the HAL
    /// may abort a configuration change without telling us.
    static constexpr uint64_t kRetryAfterNs = 2000000000ull;

    /// What the caller must do after a tick.
    struct Actions
    {
        /// Request a configuration change to `desired`.
        bool requestChange = false;
        DeviceSettings desired;
        /// Write `applied` to the plug-in storage (SPEC 9.4).
        bool persist = false;
        /// The counts changed: notify kAudioDevicePropertyPreferredChannelLayout
        /// and ...PreferredChannelsForStereo for both scopes.
        bool notifyLayout = false;
        /// The settings the device has.
        DeviceSettings applied;
    };

    /// `initial` is what the device was created with (from storage), so it
    /// counts as applied and persisted.
    explicit SettingsSync(const DeviceSettings& initial) noexcept
        : applied_(initial)
        , persisted_(initial)
    {
    }

    /// One connector tick for the current mapping (right after a new
    /// mapping is published, then every 500 ms): computes the desired
    /// settings, reports the applied ones into the region (WriteApplied, bit
    /// 0 set exactly when they differ), and decides the actions.
    Actions Tick(ea_shm_header_t* h, const Mapping& m, uint64_t nowNs)
    {
        std::lock_guard<std::mutex> lock(mutex_);
        Actions a;
        const DeviceSettings desired = SettingsFromHeader(h, m, applied_);
        const bool differs = desired != applied_;
        WriteApplied(h, applied_, differs);
        if (differs) {
            if (pending_ && nowNs - pendingSinceNs_ >= kRetryAfterNs) {
                pending_ = false; // aborted or never performed: retry
            }
            if (!pending_) {
                pending_ = true;
                pendingSinceNs_ = nowNs;
                a.requestChange = true;
                a.desired = desired;
            }
        } else {
            pending_ = false;
            if (applied_ != persisted_) {
                a.persist = true;
                a.notifyLayout = !applied_.SameCounts(persisted_);
                persisted_ = applied_;
            }
        }
        a.applied = applied_;
        return a;
    }

    /// Records that the device now has `s` (called at the end of the
    /// configuration change function).
    void MarkApplied(const DeviceSettings& s)
    {
        std::lock_guard<std::mutex> lock(mutex_);
        applied_ = s;
        pending_ = false;
    }

    /// The settings the device has.
    DeviceSettings Applied() const
    {
        std::lock_guard<std::mutex> lock(mutex_);
        return applied_;
    }

    /// True while a requested change has not been applied (and not timed
    /// out).
    bool Pending() const
    {
        std::lock_guard<std::mutex> lock(mutex_);
        return pending_;
    }

private:
    mutable std::mutex mutex_;
    DeviceSettings applied_;
    DeviceSettings persisted_;
    bool pending_ = false;
    uint64_t pendingSinceNs_ = 0;
};

} // namespace etheraudio
