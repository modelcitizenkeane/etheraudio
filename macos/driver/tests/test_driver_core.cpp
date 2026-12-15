// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Unit tests for the platform-independent driver core (src/DriverCore.hpp).
// Runs on Linux and macOS:
//
//   clang++ -std=c++17 -O2 -Wall -Wextra -pthread -Iinclude -Isrc
//       tests/test_driver_core.cpp -o /tmp/test_driver_core
//   /tmp/test_driver_core
//
// or through CTest (see CMakeLists.txt, option EA_DRIVER_BUILD_TESTS).

#include "DriverCore.hpp"

#include <algorithm>
#include <array>
#include <atomic>
#include <cinttypes>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <memory>
#include <thread>
#include <vector>

using namespace etheraudio;

namespace {

int g_failures = 0;
int g_checks = 0;

#define CHECK(cond)                                                                      \
    do {                                                                                 \
        g_checks++;                                                                      \
        if (!(cond)) {                                                                   \
            g_failures++;                                                                \
            std::fprintf(stderr, "%s:%d: CHECK failed: %s\n", __FILE__, __LINE__, #cond); \
        }                                                                                \
    } while (0)

#define CHECK_EQ_U64(a, b)                                                               \
    do {                                                                                 \
        g_checks++;                                                                      \
        const uint64_t va_ = (uint64_t)(a), vb_ = (uint64_t)(b);                         \
        if (va_ != vb_) {                                                                \
            g_failures++;                                                                \
            std::fprintf(stderr,                                                         \
                "%s:%d: CHECK_EQ failed: %s (%" PRIu64 ") != %s (%" PRIu64 ")\n",        \
                __FILE__,                                                                \
                __LINE__,                                                                \
                #a,                                                                      \
                va_,                                                                     \
                #b,                                                                      \
                vb_);                                                                    \
        }                                                                                \
    } while (0)

/// Channel counts of the regions the play/rec tests create. main() runs those
/// tests for several shapes (SPEC 13.7: P = 64 and P = 3, P != R).
uint32_t g_play = 64;
uint32_t g_rec = 64;

/// A heap-allocated, 64-byte aligned, zeroed fake shared memory region with an
/// initialised v2 header, as the engine would create it.
struct FakeRegion
{
    void* base = nullptr;
    uint32_t play = 0;
    uint32_t rec = 0;
    uint64_t size = 0;

    explicit FakeRegion(uint32_t p = g_play, uint32_t r = g_rec)
        : play(p)
        , rec(r)
        , size(ea_shm_total_size(p, r))
    {
        base = std::aligned_alloc(64, size_t(size));
        if (!base) {
            std::abort();
        }
        std::memset(base, 0, size_t(size));
        auto* h = header();
        h->version = EA_SHM_VERSION;
        h->header_size = EA_SHM_HEADER_SIZE;
        h->sample_rate = EA_SAMPLE_RATE;
        h->channels_play = p;
        h->channels_rec = r;
        h->ring_frames = EA_RING_FRAMES;
        h->flags = 0;
        h->play_ring_offset = EA_PLAY_RING_OFFSET;
        h->rec_ring_offset = ea_shm_rec_ring_offset(p);
        h->total_size = ea_shm_total_size(p, r);
        h->engine_instance = 0x1122334455667788ull;
        h->rec_latency_frames.store(EA_DEFAULT_REC_LATENCY_FRAMES);
        h->play_latency_frames.store(EA_DEFAULT_PLAY_LATENCY_FRAMES);
        h->safety_offset_frames.store(EA_IO_SAFETY_FRAMES);
        h->magic.store(EA_SHM_MAGIC, std::memory_order_release);
    }

    ~FakeRegion()
    {
        std::free(base);
    }

    FakeRegion(const FakeRegion&) = delete;
    FakeRegion& operator=(const FakeRegion&) = delete;

    ea_shm_header_t* header()
    {
        return static_cast<ea_shm_header_t*>(base);
    }

    float* playRing()
    {
        return PlayRing(base);
    }

    float* recRing()
    {
        return RecRing(base, play);
    }
};

// --------------------------------------------------------------------------

void TestLayout()
{
    CHECK_EQ_U64(sizeof(ea_shm_header_t), 4096);
    CHECK_EQ_U64(offsetof(ea_shm_header_t, clock_seq), 128);
    CHECK_EQ_U64(offsetof(ea_shm_header_t, ns_per_sample_bits), 152);
    CHECK_EQ_U64(offsetof(ea_shm_header_t, play_written_until), 192);
    CHECK_EQ_U64(offsetof(ea_shm_header_t, rec_zeroed_until), 208);
    CHECK_EQ_U64(offsetof(ea_shm_header_t, rec_latency_frames), 228);
    CHECK_EQ_U64(offsetof(ea_shm_header_t, play_latency_frames), 232);
    CHECK_EQ_U64(offsetof(ea_shm_header_t, safety_offset_frames), 236);
    CHECK_EQ_U64(offsetof(ea_shm_header_t, driver_channels_play), 240);
    CHECK_EQ_U64(offsetof(ea_shm_header_t, driver_channels_rec), 244);
    CHECK_EQ_U64(offsetof(ea_shm_header_t, driver_rec_latency_frames), 248);
    CHECK_EQ_U64(offsetof(ea_shm_header_t, driver_flags), 252);
    CHECK_EQ_U64(offsetof(ea_shm_header_t, driver_play_latency_frames), 256);
    CHECK_EQ_U64(EA_SHM_VERSION, 2);
    CHECK_EQ_U64(EA_MAX_CHANNELS, 256);
    // SPEC 3 geometry table.
    CHECK_EQ_U64(ea_shm_ring_bytes(1), 65536);
    CHECK_EQ_U64(ea_shm_rec_ring_offset(1), 69632);
    CHECK_EQ_U64(ea_shm_total_size(1, 1), 135168);
    CHECK_EQ_U64(ea_shm_total_size(1, 1), EA_SHM_MIN_TOTAL_SIZE);
    CHECK_EQ_U64(ea_shm_rec_ring_offset(2), 135168);
    CHECK_EQ_U64(ea_shm_total_size(2, 2), 266240);
    CHECK_EQ_U64(ea_shm_rec_ring_offset(64), 4198400);
    CHECK_EQ_U64(ea_shm_total_size(64, 64), 8392704);
    CHECK_EQ_U64(ea_shm_rec_ring_offset(128), 8392704);
    CHECK_EQ_U64(ea_shm_total_size(128, 32), 10489856);
    CHECK_EQ_U64(ea_shm_rec_ring_offset(256), 16781312);
    CHECK_EQ_U64(ea_shm_total_size(256, 256), 33558528);
    CHECK_EQ_U64(ea_shm_total_size(256, 256), EA_SHM_MAX_TOTAL_SIZE);
    for (uint32_t p = 1; p <= 256; p++) {
        CHECK_EQ_U64(ea_shm_rec_ring_offset(p) % 64, 0);
    }
    CHECK_EQ_U64(kBytesPerSample, 4);
    // "EAH1" in little-endian memory order.
    const uint32_t magic = EA_SHM_MAGIC;
    unsigned char b[4];
    std::memcpy(b, &magic, 4);
    CHECK(b[0] == 'E' && b[1] == 'A' && b[2] == 'H' && b[3] == '1');
}

struct Vector
{
    ClockAnchor anchor;
    uint64_t now;
    uint64_t origin;
    double sample;
    uint64_t host;
    uint64_t media;
    uint64_t hostAtMedia;
};

const Vector kVectors[] = {
#include "zero_ts_vectors.inc"
};

void TestRustVectors()
{
    for (const auto& v : kVectors) {
        double s = -1;
        uint64_t h = 0;
        HalZeroTimestamp(v.anchor, v.now, v.origin, EA_ZERO_TS_PERIOD, &s, &h);
        CHECK(s == v.sample);
        CHECK_EQ_U64(h, v.host);
        CHECK_EQ_U64(v.anchor.MediaAtU64(v.now), v.media);
        CHECK_EQ_U64(v.anchor.HostAt(v.media), v.hostAtMedia);
    }
    CHECK(sizeof(kVectors) / sizeof(kVectors[0]) >= 48);
    CHECK_EQ_U64(ZeroTsSeed(3, 0xDEADBEEF12345678ull), 305419900ull);
    CHECK_EQ_U64(ZeroTsSeed(UINT32_MAX, UINT64_MAX), 8589934591ull);
    CHECK_EQ_U64(ZeroTsSeed(0, 0), 1);
}

void TestAnchorMath()
{
    const auto a = ClockAnchor::Nominal(1000000000ull, 48000, 0);
    CHECK(a.IsValid());
    CHECK(!ClockAnchor{}.IsValid());
    CHECK(!(ClockAnchor{0, 0, NAN, 0}.IsValid()));
    CHECK_EQ_U64(a.MediaAtU64(1000000000ull), 48000);
    CHECK_EQ_U64(a.MediaAtU64(2000000000ull), 96000);
    CHECK_EQ_U64(a.MediaAtU64(1000020833ull), 48000);
    CHECK_EQ_U64(a.MediaAtU64(1000020834ull), 48001);
    CHECK_EQ_U64(a.MediaAtU64(999999999ull), 47999);
    CHECK_EQ_U64(a.HostAt(96000), 2000000000ull);
    CHECK_EQ_U64(a.HostAt(0), 0);
    CHECK_EQ_U64(ClockAnchor::Nominal(1000000000ull, 10, 0).MediaAtU64(0), 0);

    // Rebased keeps continuity within one sample period.
    const ClockAnchor r = a.Rebased(1500000000ull, kNominalNsPerSample * (1 + 400e-6));
    CHECK(r.hostNs <= 1500000000ull && 1500000000ull - r.hostNs < 20834);
    CHECK_EQ_U64(r.sample, a.MediaAtU64(1500000000ull));
    CHECK_EQ_U64(r.hostNs, a.HostAt(r.sample));

    CHECK_EQ_U64(ChooseOrigin(0, 16384), 0);
    CHECK_EQ_U64(ChooseOrigin(16383, 16384), 0);
    CHECK_EQ_U64(ChooseOrigin(16384, 16384), 16384);
    CHECK_EQ_U64(ChooseOrigin(84783052800123ull, 16384), 84783052800123ull / 16384 * 16384);
}

void TestZeroTimestampInvariants()
{
    // For many "now" values the zero time stamp is the most recent period
    // boundary: host <= now < host + period duration, and the sample time is a
    // multiple of the period.
    const ClockAnchor a{7777777777ull, 84783052812345ull, kNominalNsPerSample * (1 - 37e-6), 4};
    const uint64_t origin = ChooseOrigin(a.MediaAtU64(a.hostNs), EA_ZERO_TS_PERIOD);
    const double periodNs = EA_ZERO_TS_PERIOD * a.nsPerSample;
    double lastSample = -1;
    for (uint64_t dn = 0; dn < 20000000000ull; dn += 97654321ull) {
        const uint64_t now = a.hostNs + dn;
        double s;
        uint64_t h;
        HalZeroTimestamp(a, now, origin, EA_ZERO_TS_PERIOD, &s, &h);
        CHECK(std::fmod(s, double(EA_ZERO_TS_PERIOD)) == 0.0);
        CHECK(h <= now + 1);
        CHECK(double(now - std::min(now, h)) < periodNs + 1.0);
        CHECK(s >= lastSample);
        lastSample = s;
    }
}

void TestHostTimebase()
{
    const HostTimebase intel{1, 1};
    CHECK_EQ_U64(intel.TicksToNs(123456789), 123456789);
    CHECK_EQ_U64(intel.NsToTicks(123456789), 123456789);

    const HostTimebase as{125, 3}; // Apple silicon, 24 MHz
    CHECK_EQ_U64(as.TicksToNs(24000000), 1000000000ull);
    CHECK_EQ_U64(as.NsToTicks(1000000000ull), 24000000);
    CHECK_EQ_U64(as.NsToTicks(41), 1);  // 0.984 ticks rounds to 1
    CHECK_EQ_U64(as.NsToTicks(20), 0);  // 0.48 ticks rounds to 0
    // 100 days of uptime: no overflow.
    const uint64_t ns = 100ull * 86400 * 1000000000ull;
    CHECK_EQ_U64(as.TicksToNs(as.NsToTicks(ns)), ns);
    for (uint64_t t = 1; t < (1ull << 50); t = t * 3 + 7) {
        const uint64_t back = as.NsToTicks(as.TicksToNs(t));
        CHECK(back == t);
    }
}

void TestSeqlock()
{
    FakeRegion r;
    auto* h = r.header();
    ClockAnchor out;
    // Nothing published: invalid.
    CHECK(!ReadClock(h, EA_SEQLOCK_RT_MAX_RETRIES, &out));

    const ClockAnchor a{123, 456, 20833.5, 9};
    WriteClock(h, a);
    CHECK_EQ_U64(h->clock_seq.load() & 1u, 0);
    CHECK(ReadClock(h, EA_SEQLOCK_RT_MAX_RETRIES, &out));
    CHECK_EQ_U64(out.hostNs, 123);
    CHECK_EQ_U64(out.sample, 456);
    CHECK(out.nsPerSample == 20833.5);
    CHECK_EQ_U64(out.epoch, 9);

    // Writer stuck mid-update (odd): the reader gives up after its retries.
    h->clock_seq.fetch_add(1);
    ClockAnchor untouched{1, 2, 3.0, 4};
    CHECK(!ReadClock(h, EA_SEQLOCK_RT_MAX_RETRIES, &untouched));
    CHECK_EQ_U64(untouched.hostNs, 1);
    h->clock_seq.fetch_add(1);
    CHECK(ReadClock(h, 0, &out));

    // Concurrent writer: the reader must never observe a torn snapshot. The
    // writer keeps the invariants sample = 2 * hostNs + 1, epoch = low bits of
    // hostNs, nsPerSample = hostNs + 0.25.
    WriteClock(h, ClockAnchor{0, 1, 0.25, 0}); // satisfies the invariants below
    std::atomic<bool> stop{false};
    std::thread writer([&] {
        for (uint64_t i = 1; !stop.load(std::memory_order_relaxed); i++) {
            WriteClock(h, ClockAnchor{i, 2 * i + 1, double(i) + 0.25, uint32_t(i)});
        }
    });
    uint64_t ok = 0, lastHost = 0;
    bool monotonic = true, consistent = true;
    for (int i = 0; i < 2000000; i++) {
        ClockAnchor s;
        if (ReadClock(h, EA_SEQLOCK_RT_MAX_RETRIES, &s)) {
            ok++;
            if (s.sample != 2 * s.hostNs + 1 || s.epoch != uint32_t(s.hostNs) ||
                s.nsPerSample != double(s.hostNs) + 0.25) {
                consistent = false;
            }
            if (s.hostNs < lastHost) {
                monotonic = false;
            }
            lastHost = s.hostNs;
        }
    }
    stop = true;
    writer.join();
    CHECK(consistent);
    CHECK(monotonic);
    CHECK(ok > 0);
}

void TestValidateAndAlive()
{
    {
        FakeRegion r(64, 64);
        const uint64_t total = ea_shm_total_size(64, 64);
        CHECK(ValidateHeader(r.header(), total) == HeaderStatus::Ok);
        CHECK(ValidateHeader(r.header(), total + 16384) == HeaderStatus::Ok);
        CHECK(ValidateHeader(r.header(), total - 1) == HeaderStatus::TooSmall);
        CHECK(ValidateHeader(r.header(), 100) == HeaderStatus::TooSmall);
        r.header()->version = 1; // a 0.0.1 engine
        CHECK(ValidateHeader(r.header(), total) == HeaderStatus::BadVersion);
        r.header()->version = 3;
        CHECK(ValidateHeader(r.header(), total) == HeaderStatus::BadVersion);
        r.header()->version = 2;
        r.header()->ring_frames = 8192;
        CHECK(ValidateHeader(r.header(), total) == HeaderStatus::BadLayout);
        r.header()->ring_frames = EA_RING_FRAMES;
        r.header()->engine_instance = 0;
        CHECK(ValidateHeader(r.header(), total) == HeaderStatus::BadLayout);
        r.header()->engine_instance = 5;
        r.header()->magic.store(0);
        CHECK(ValidateHeader(r.header(), total) == HeaderStatus::BadMagic);
        CHECK(std::strcmp(HeaderStatusName(HeaderStatus::BadMagic), "bad magic") == 0);
    }
    // SPEC 13.7: ValidateHeader cases as 13.1 (counts 0 and 257, wrong rec
    // offset, wrong total, mapping smaller than total), for several shapes.
    for (const auto& pr : {std::array<uint32_t, 2>{1, 1},
             std::array<uint32_t, 2>{8, 4},
             std::array<uint32_t, 2>{128, 32},
             std::array<uint32_t, 2>{256, 256}}) {
        FakeRegion r(pr[0], pr[1]);
        auto* h = r.header();
        const uint64_t total = ea_shm_total_size(pr[0], pr[1]);
        CHECK(ValidateHeader(h, total) == HeaderStatus::Ok);
        CHECK(ValidateHeader(h, total - 4) == HeaderStatus::TooSmall);
        for (uint32_t bad : {0u, 257u}) {
            h->channels_play = bad;
            CHECK(ValidateHeader(h, total) == HeaderStatus::BadLayout);
            h->channels_play = pr[0];
            h->channels_rec = bad;
            CHECK(ValidateHeader(h, total) == HeaderStatus::BadLayout);
            h->channels_rec = pr[1];
        }
        h->rec_ring_offset += 64;
        CHECK(ValidateHeader(h, total) == HeaderStatus::BadLayout);
        h->rec_ring_offset -= 64;
        h->total_size += 4;
        CHECK(ValidateHeader(h, total + 4) == HeaderStatus::BadLayout);
        h->total_size -= 4;
        h->play_ring_offset = 8192;
        CHECK(ValidateHeader(h, total) == HeaderStatus::BadLayout);
        h->play_ring_offset = EA_PLAY_RING_OFFSET;
        h->sample_rate = 44100;
        CHECK(ValidateHeader(h, total) == HeaderStatus::BadLayout);
        h->sample_rate = EA_SAMPLE_RATE;
        h->header_size = 8192;
        CHECK(ValidateHeader(h, total) == HeaderStatus::BadLayout);
        h->header_size = EA_SHM_HEADER_SIZE;
        // A count change without the matching geometry is caught.
        h->channels_rec = pr[1] == 1 ? 2 : pr[1] - 1;
        CHECK(ValidateHeader(h, total) == HeaderStatus::BadLayout);
        h->channels_rec = pr[1];
        CHECK(ValidateHeader(h, total) == HeaderStatus::Ok);

        // DescribeMapping records the geometry (SPEC 4).
        Mapping m;
        CHECK(DescribeMapping(r.base, total, &m) == HeaderStatus::Ok);
        CHECK(m.base == r.base);
        CHECK_EQ_U64(m.size, total);
        CHECK_EQ_U64(m.instance, 0x1122334455667788ull);
        CHECK_EQ_U64(m.channelsPlay, pr[0]);
        CHECK_EQ_U64(m.channelsRec, pr[1]);
        CHECK_EQ_U64(m.recRingOffset, ea_shm_rec_ring_offset(pr[0]));
        CHECK(m.PlayRingBase() == r.playRing());
        CHECK(m.RecRingBase() == r.recRing());
        CHECK(m.Header() == h);
        Mapping untouched;
        CHECK(DescribeMapping(r.base, total - 1, &untouched) == HeaderStatus::TooSmall);
        CHECK(untouched.base == nullptr && untouched.channelsPlay == 0);
    }
    // Reply size bounds (SPEC 4).
    {
        constexpr uint64_t kMax = 64ull * 1024 * 1024;
        CHECK(ReplySizePlausible(EA_SHM_MIN_TOTAL_SIZE, kMax));
        CHECK(ReplySizePlausible(EA_SHM_MAX_TOTAL_SIZE, kMax));
        CHECK(ReplySizePlausible(ea_shm_total_size(64, 64), kMax));
        CHECK(!ReplySizePlausible(EA_SHM_MIN_TOTAL_SIZE - 1, kMax));
        CHECK(!ReplySizePlausible(EA_SHM_MAX_TOTAL_SIZE + 1, kMax));
        CHECK(!ReplySizePlausible(EA_SHM_MAX_TOTAL_SIZE, 1024));
    }
    {
        FakeRegion r;
        auto* h = r.header();
        const uint64_t now = 10000000000ull;
        h->engine_heartbeat_ns.store(now - 100);
        CHECK(!EngineAlive(h, now)); // stopped
        h->engine_state.store(EA_ENGINE_STATE_FREERUN);
        CHECK(EngineAlive(h, now));
        h->engine_heartbeat_ns.store(now - EA_ENGINE_STALE_NS);
        CHECK(EngineAlive(h, now));
        h->engine_heartbeat_ns.store(now - EA_ENGINE_STALE_NS - 1);
        CHECK(!EngineAlive(h, now));
        h->engine_heartbeat_ns.store(now + 5000); // heartbeat slightly "ahead"
        CHECK(EngineAlive(h, now));
        h->engine_state.store(EA_ENGINE_STATE_PTP_LOCKED);
        CHECK(EngineAlive(h, now));
    }
}

void TestStoreMax()
{
    std::atomic<uint64_t> a{100};
    StoreMaxRelease(a, 50);
    CHECK_EQ_U64(a.load(), 100);
    StoreMaxRelease(a, 101);
    CHECK_EQ_U64(a.load(), 101);
    StoreMaxRelease(a, 101);
    CHECK_EQ_U64(a.load(), 101);

    // PublishPlayWrittenUntil (SPEC 3.1): same max semantics on the header
    // field. Its release fence cannot be observed on x86; the CTest
    // driver_play_publish_fence checks the source keeps it and that
    // WritePlayback publishes only through it.
    FakeRegion r;
    ea_shm_header_t* h = r.header();
    h->play_written_until.store(1000);
    PublishPlayWrittenUntil(h, 900);
    CHECK_EQ_U64(h->play_written_until.load(), 1000);
    PublishPlayWrittenUntil(h, 1048);
    CHECK_EQ_U64(h->play_written_until.load(), 1048);
}

float Val(uint64_t t, uint32_t c)
{
    return float(t % 100000) + float(c) / 128.0f;
}

void TestRings()
{
    CHECK_EQ_U64(RingFrameIndex(0, EA_RING_FRAMES), 0);
    CHECK_EQ_U64(RingFrameIndex(16384, EA_RING_FRAMES), 0);
    CHECK_EQ_U64(RingFrameIndex(16385, EA_RING_FRAMES), 1);
    CHECK_EQ_U64(RingFrameIndex(84783052800123ull, EA_RING_FRAMES), 84783052800123ull % 16384);

    FakeRegion r;
    auto* h = r.header();
    // Write 512 frames straddling the ring end.
    const uint64_t t0 = 3 * 16384ull + 16384 - 200;
    const uint32_t n = 512;
    std::vector<float> buf(size_t(n) * g_play);
    for (uint32_t f = 0; f < n; f++) {
        for (uint32_t c = 0; c < g_play; c++) {
            buf[size_t(f) * g_play + c] = Val(t0 + f, c);
        }
    }
    h->driver_state.store(EA_DRIVER_STATE_IO_RUNNING);
    WritePlayback(r.header(), r.playRing(), r.play, t0, buf.data(), n, true, 0);
    CHECK_EQ_U64(h->play_written_until.load(), t0 + n);
    CHECK_EQ_U64(h->play_valid_from.load(), t0);
    const float* play = r.playRing();
    bool ok = true;
    for (uint32_t f = 0; f < n; f++) {
        const uint64_t t = t0 + f;
        for (uint32_t c = 0; c < g_play; c++) {
            if (play[size_t(RingFrameIndex(t, EA_RING_FRAMES)) * g_play + c] != Val(t, c)) {
                ok = false;
            }
        }
    }
    CHECK(ok);
    // Rewriting an older block never moves play_written_until backwards.
    WritePlayback(r.header(), r.playRing(), r.play, t0 - 1000, buf.data(), 16, false, 0);
    CHECK_EQ_U64(h->play_written_until.load(), t0 + n);
    CHECK_EQ_U64(h->play_valid_from.load(), t0);
    WritePlayback(r.header(), r.playRing(), r.play, t0, buf.data(), 0, false, 0);
    CHECK_EQ_U64(h->play_written_until.load(), t0 + n);
    // First write of a new timeline (backward clock step): a new play
    // timeline, so play_written_until moves backwards.
    WritePlayback(r.header(), r.playRing(), r.play, t0 - 100000, buf.data(), 16, true, 1);
    CHECK_EQ_U64(h->play_written_until.load(), t0 - 100000 + 16);
    CHECK_EQ_U64(h->play_valid_from.load(), t0 - 100000);
    CHECK_EQ_U64(h->play_epoch.load(), 1);
    // A write far older than the window on the same timeline is dropped (it
    // could only alias frames the engine is reading).
    const size_t oldSlot = size_t(RingFrameIndex(t0 - 200000, EA_RING_FRAMES)) * g_play;
    const float oldSlotValue = play[oldSlot + (g_play - 1)];
    WritePlayback(r.header(), r.playRing(), r.play, t0 - 200000, buf.data(), 16, false, 1);
    CHECK_EQ_U64(h->play_written_until.load(), t0 - 100000 + 16);
    CHECK(play[oldSlot + (g_play - 1)] == oldSlotValue);

    // RingRead returns what RingWrite stored (with wrap).
    std::vector<float> back(buf.size());
    RingRead(play, r.play, t0, back.data(), n);
    CHECK(back == buf);

    // Oversized write keeps the newest EA_RING_FRAMES frames.
    std::vector<float> big(size_t(EA_RING_FRAMES + 10) * g_play);
    for (size_t i = 0; i < big.size(); i++) {
        big[i] = float(i / g_play);
    }
    RingWrite(r.playRing(), r.play, 5, big.data(), EA_RING_FRAMES + 10);
    CHECK(play[size_t(RingFrameIndex(15, EA_RING_FRAMES)) * g_play] == 10.0f);
    CHECK(play[size_t(RingFrameIndex(5 + EA_RING_FRAMES + 9, EA_RING_FRAMES)) * g_play] ==
          float(EA_RING_FRAMES + 9));
}

void TestReadRecord()
{
    FakeRegion r;
    auto* h = r.header();
    float* rec = r.recRing();
    // Fill the whole rec ring with a recognisable pattern for media times
    // [base, base + ring_frames).
    const uint64_t base = 1000ull * 16384 + 8000;
    for (uint64_t t = base; t < base + EA_RING_FRAMES; t++) {
        for (uint32_t c = 0; c < g_rec; c++) {
            rec[size_t(RingFrameIndex(t, EA_RING_FRAMES)) * g_rec + c] = Val(t, c);
        }
    }
    const uint32_t n = 256;
    std::vector<float> dst(size_t(n) * g_rec, 42.0f);

    // Nothing zeroed/valid yet: silence.
    h->rec_zeroed_until.store(0);
    CHECK_EQ_U64(ReadRecord(r.header(), r.recRing(), r.rec, base + 100, dst.data(), n), 0);
    bool allZero = true;
    for (float v : dst) {
        allZero = allZero && v == 0.0f;
    }
    CHECK(allZero);

    // Valid window is [z - ring_frames, z) = [base, base + ring_frames).
    h->rec_zeroed_until.store(base + EA_RING_FRAMES);

    auto expect = [&](uint64_t start, uint64_t validLo, uint64_t validHi) {
        bool good = true;
        for (uint32_t f = 0; f < n; f++) {
            const uint64_t t = start + f;
            for (uint32_t c = 0; c < g_rec; c++) {
                const float want = (t >= validLo && t < validHi) ? Val(t, c) : 0.0f;
                if (dst[size_t(f) * g_rec + c] != want) {
                    good = false;
                }
            }
        }
        return good;
    };

    // Fully inside, straddling the physical ring end.
    const uint64_t wrapStart = base + (EA_RING_FRAMES - RingFrameIndex(base, EA_RING_FRAMES)) - 100;
    CHECK_EQ_U64(ReadRecord(r.header(), r.recRing(), r.rec, wrapStart, dst.data(), n), n);
    CHECK(expect(wrapStart, base, base + EA_RING_FRAMES));

    // Leading part too old -> leading silence.
    CHECK_EQ_U64(ReadRecord(r.header(), r.recRing(), r.rec, base - 56, dst.data(), n), n - 56);
    CHECK(expect(base - 56, base, base + EA_RING_FRAMES));

    // Trailing part in the future -> trailing silence.
    CHECK_EQ_U64(ReadRecord(r.header(), r.recRing(), r.rec, base + EA_RING_FRAMES - 10, dst.data(), n), 10);
    CHECK(expect(base + EA_RING_FRAMES - 10, base, base + EA_RING_FRAMES));

    // Entirely in the future.
    CHECK_EQ_U64(ReadRecord(r.header(), r.recRing(), r.rec, base + EA_RING_FRAMES + 5, dst.data(), n), 0);
    CHECK(expect(base + EA_RING_FRAMES + 5, 0, 0));

    // Early in the session (z < ring_frames): window is [0, z).
    h->rec_zeroed_until.store(100);
    std::memset(rec, 0, size_t(ea_shm_ring_bytes(r.rec)));
    CHECK_EQ_U64(ReadRecord(r.header(), r.recRing(), r.rec, 0, dst.data(), n), 100);
}

void TestDeviceToMedia()
{
    uint64_t m = 0;
    CHECK(DeviceToMedia(16384, 0.0, &m) && m == 16384);
    CHECK(DeviceToMedia(16384, 512.0, &m) && m == 16896);
    CHECK(DeviceToMedia(16384, -16384.0, &m) && m == 0);
    CHECK(!DeviceToMedia(16384, -16385.0, &m));
    CHECK(!DeviceToMedia(0, NAN, &m));
    CHECK(!DeviceToMedia(0, INFINITY, &m));
    CHECK(DeviceToMedia(84783052800000ull, 1e9, &m) && m == 84783052800000ull + 1000000000ull);
}

EngineClockObservation Live(uint64_t instance, const ClockAnchor& a)
{
    EngineClockObservation o;
    o.live = true;
    o.instance = instance;
    o.anchor = a;
    return o;
}

void TestDeviceClock()
{
    DeviceClock clk;
    const EngineClockObservation absent;
    const uint64_t t0 = 50000000000ull;

    // 1. No engine at StartIO: own free-run timeline from media 0.
    clk.Reset();
    ZeroTimeStamp z = clk.Update(t0, absent);
    CHECK(!clk.EngineLive());
    CHECK_EQ_U64(clk.Instance(), 0);
    CHECK_EQ_U64(clk.Origin(), 0);
    CHECK_EQ_U64(z.seed, 1);
    CHECK_EQ_U64(clk.Generation(), 1);
    CHECK(z.sampleTime == 0.0);
    CHECK_EQ_U64(z.hostNs, t0);
    // One period later (16384 samples = 341.33 ms) the stamp advances.
    z = clk.Update(t0 + 341333334ull, absent);
    CHECK(z.sampleTime == 16384.0);
    CHECK_EQ_U64(z.hostNs, t0 + 341333333ull);
    z = clk.Update(t0 + 341333332ull, absent);
    CHECK(z.sampleTime == 0.0);

    // 2. Engine appears: new timeline, origin from engine media time.
    const uint64_t inst = 0xABCDEF0123456789ull;
    const ClockAnchor eng{t0 + 1000000000ull, 84783052812345ull, kNominalNsPerSample * (1 + 20e-6), 3};
    const uint64_t t1 = t0 + 1500000000ull;
    z = clk.Update(t1, Live(inst, eng));
    CHECK(clk.EngineLive());
    CHECK_EQ_U64(clk.Instance(), inst);
    CHECK_EQ_U64(clk.Epoch(), 3);
    CHECK_EQ_U64(clk.Origin(), ChooseOrigin(eng.MediaAtU64(t1), EA_ZERO_TS_PERIOD));
    CHECK_EQ_U64(z.seed, ZeroTsSeed(3, inst));
    CHECK(z.hostNs <= t1);
    const uint64_t seedEngine = z.seed;
    const uint64_t originEngine = clk.Origin();
    CHECK_EQ_U64(clk.Generation(), 2);

    // Steady state: matches HalZeroTimestamp on the engine anchor.
    const uint64_t t2 = t1 + 2000000000ull;
    z = clk.Update(t2, Live(inst, eng));
    double s;
    uint64_t hns;
    HalZeroTimestamp(eng, t2, originEngine, EA_ZERO_TS_PERIOD, &s, &hns);
    CHECK(z.sampleTime == s);
    CHECK_EQ_U64(z.hostNs, hns);

    // 3. Engine goes away: same origin and seed, continuous time stamps.
    const uint64_t t3 = t2 + 10000000ull;
    z = clk.Update(t3, absent);
    CHECK(!clk.EngineLive());
    CHECK_EQ_U64(z.seed, seedEngine);
    CHECK_EQ_U64(clk.Origin(), originEngine);
    HalZeroTimestamp(eng, t3, originEngine, EA_ZERO_TS_PERIOD, &s, &hns);
    CHECK(z.sampleTime == s);
    CHECK_EQ_U64(z.hostNs, hns);
    CHECK(clk.Anchor().nsPerSample == kNominalNsPerSample);
    {
        const double d = double(clk.Anchor().MediaAtU64(t3)) - double(eng.MediaAtU64(t3));
        CHECK(d >= -1.0 && d <= 1.0);
    }

    // 4. Same engine back shortly after: rejoined seamlessly.
    const uint64_t t4 = t3 + 100000000ull; // 100 ms at 20 ppm = 0.1 sample drift
    z = clk.Update(t4, Live(inst, eng));
    CHECK(clk.EngineLive());
    CHECK_EQ_U64(z.seed, seedEngine);
    CHECK_EQ_U64(clk.Origin(), originEngine);
    CHECK_EQ_U64(clk.Generation(), 2); // free-run and seamless rejoin: same timeline

    // 5. Long absence with a fast engine clock: drift exceeds the tolerance,
    //    so a new timeline with a different seed is started.
    const uint64_t t5 = t4 + 1000;
    clk.Update(t5, absent);
    const uint64_t t6 = t5 + 600000000000ull; // 10 minutes at 20 ppm = 576 samples
    z = clk.Update(t6, Live(inst, eng));
    CHECK(clk.EngineLive());
    CHECK(z.seed != seedEngine);
    CHECK_EQ_U64(clk.Origin(), ChooseOrigin(eng.MediaAtU64(t6), EA_ZERO_TS_PERIOD));
    const uint64_t seedAfterRejoin = z.seed;

    // 6. Clock step (epoch change): new origin and seed.
    ClockAnchor stepped = eng;
    stepped.epoch = 4;
    stepped.sample += 480000; // stepped by 10 s
    const uint64_t t7 = t6 + 1000000ull;
    z = clk.Update(t7, Live(inst, stepped));
    CHECK_EQ_U64(clk.Epoch(), 4);
    CHECK(z.seed != seedAfterRejoin);
    CHECK_EQ_U64(clk.Origin(), ChooseOrigin(stepped.MediaAtU64(t7), EA_ZERO_TS_PERIOD));

    // 7. Engine restart (new instance): new origin and seed.
    const uint64_t inst2 = 0x0102030405060708ull;
    const ClockAnchor eng2 = ClockAnchor::Nominal(t7, 99999999999ull, 0);
    const uint64_t t8 = t7 + 5000000ull;
    z = clk.Update(t8, Live(inst2, eng2));
    CHECK_EQ_U64(clk.Instance(), inst2);
    CHECK_EQ_U64(z.seed, ZeroTsSeed(0, inst2) + 1); // one driver-local reseed so far
    CHECK_EQ_U64(clk.Origin(), ChooseOrigin(eng2.MediaAtU64(t8), EA_ZERO_TS_PERIOD));

    // 8. Rate changes on the same timeline do not move origin or seed.
    ClockAnchor eng2b = eng2.Rebased(t8 + 100000000ull, kNominalNsPerSample * (1 - 100e-6));
    const uint64_t originBefore = clk.Origin();
    const uint64_t seedBefore = z.seed;
    z = clk.Update(t8 + 150000000ull, Live(inst2, eng2b));
    CHECK_EQ_U64(clk.Origin(), originBefore);
    CHECK_EQ_U64(z.seed, seedBefore);
    CHECK_EQ_U64(clk.Generation(), 5); // engine, drift rejoin, step, restart

    // 9. Reset (next first StartIO) picks a fresh origin from M(now).
    clk.Reset();
    const uint64_t t9 = t8 + 60000000000ull;
    z = clk.Update(t9, Live(inst2, eng2b));
    CHECK_EQ_U64(clk.Origin(), ChooseOrigin(eng2b.MediaAtU64(t9), EA_ZERO_TS_PERIOD));
    CHECK(z.sampleTime >= 0.0 && z.sampleTime < double(EA_ZERO_TS_PERIOD) + 1);
    CHECK(z.hostNs <= t9);
}

// Mirror of the engine's play window (crates/ea-core/src/shm.rs
// ShmHeader::play_window and play_window_intact, SPEC 3.1).
struct EngineWindow
{
    uint64_t lo = 0;
    uint64_t hi = 0;
    uint64_t validFrom = EA_PLAY_WINDOW_CLOSED;
    uint32_t epoch = 0;

    bool Empty() const
    {
        return hi <= lo;
    }
};

EngineWindow ReadEngineWindow(const ea_shm_header_t* h, uint32_t engineEpoch)
{
    EngineWindow w;
    const bool running =
        h->driver_state.load(std::memory_order_acquire) == EA_DRIVER_STATE_IO_RUNNING;
    const uint64_t v = h->play_valid_from.load(std::memory_order_acquire);
    const uint32_t e = h->play_epoch.load(std::memory_order_acquire);
    const uint64_t p = h->play_written_until.load(std::memory_order_acquire);
    const uint64_t lo = std::max(v, p > EA_PLAY_VALID_FRAMES ? p - EA_PLAY_VALID_FRAMES : 0);
    if (!running || v == EA_PLAY_WINDOW_CLOSED || e != engineEpoch || p <= lo) {
        return w;
    }
    w.lo = lo;
    w.hi = p;
    w.validFrom = v;
    w.epoch = e;
    return w;
}

bool EngineWindowIntact(const ea_shm_header_t* h, const EngineWindow& w)
{
    std::atomic_thread_fence(std::memory_order_acquire);
    return h->play_valid_from.load(std::memory_order_relaxed) == w.validFrom &&
           h->play_epoch.load(std::memory_order_relaxed) == w.epoch;
}

bool FrameNonZero(const float* ring, uint64_t t)
{
    const float* f = ring + size_t(RingFrameIndex(t, EA_RING_FRAMES)) * g_play;
    for (uint32_t c = 0; c < g_play; c++) {
        if (f[c] != 0.0f) {
            return true;
        }
    }
    return false;
}

// Counts frames in [from, to) that the engine, on clock epoch
// `engineEpoch`, would send (inside its play window) and that are not silent.
uint64_t SentNonZeroFrames(FakeRegion& r, uint32_t engineEpoch, uint64_t from, uint64_t to)
{
    const EngineWindow w = ReadEngineWindow(r.header(), engineEpoch);
    const float* ring = r.playRing();
    uint64_t n = 0;
    for (uint64_t t = std::max(from, w.lo); t < std::min(to, w.hi); t++) {
        n += FrameNonZero(ring, t) ? 1 : 0;
    }
    return n;
}

// Frames in [from, to) inside the engine's play window.
uint64_t SentFrames(FakeRegion& r, uint32_t engineEpoch, uint64_t from, uint64_t to)
{
    const EngineWindow w = ReadEngineWindow(r.header(), engineEpoch);
    const uint64_t lo = std::max(from, w.lo);
    const uint64_t hi = std::min(to, w.hi);
    return hi > lo ? hi - lo : 0;
}

// What the driver does at StartIO / StopIO (EngineLink::OnStartIO, OnStopIO).
void StartIO(FakeRegion& r)
{
    ClosePlayWindow(r.header());
    r.header()->driver_state.store(EA_DRIVER_STATE_IO_RUNNING, std::memory_order_release);
}

void StopIO(FakeRegion& r)
{
    r.header()->driver_state.store(EA_DRIVER_STATE_IDLE, std::memory_order_release);
    ClosePlayWindow(r.header());
}

// SPEC 3.1 play timeline rules (DRV-1 regression): the engine never sends
// a frame that the current play timeline did not write, whatever was left in
// the ring by earlier sessions, timelines or ring laps.
void TestPlaybackStaleFrames()
{
    // Shared constants agree with the engine (crates/ea-core/src/shm.rs).
    static_assert(EA_MAX_IO_FRAMES == 6144, "SPEC 3.1");
    static_assert(EA_PLAY_VALID_FRAMES == 10240, "SPEC 3.1");
    static_assert(EA_PLAY_WINDOW_CLOSED == UINT64_MAX, "SPEC 3.1");

    // RingZero wraps and clears exactly the requested frames.
    {
        FakeRegion r;
        float* ring = r.playRing();
        for (size_t i = 0; i < size_t(EA_RING_FRAMES) * g_play; i++) {
            ring[i] = 1.0f;
        }
        const uint64_t t = 7 * 16384ull + 16384 - 10;
        RingZero(ring, r.play, t, 30);
        bool ok = true;
        for (uint64_t x = t - 5; x < t + 35; x++) {
            const float v = ring[size_t(RingFrameIndex(x, EA_RING_FRAMES)) * g_play + (g_play - 1)];
            const bool inside = x >= t && x < t + 30;
            ok = ok && v == (inside ? 0.0f : 1.0f);
        }
        CHECK(ok);
        RingZero(ring, r.play, t, 0);
        CHECK(ring[size_t(RingFrameIndex(t - 1, EA_RING_FRAMES)) * g_play] == 1.0f);
    }

    // PlanPlayback cases.
    {
        constexpr uint64_t C = EA_PLAY_WINDOW_CLOSED;
        // Requested new timeline, or closed window (after StartIO).
        PlaybackPlan p = PlanPlayback(900000, 1000000, 2000000, 512, true);
        CHECK(p.newTimeline);
        CHECK_EQ_U64(p.writeFrom, 2000000);
        CHECK_EQ_U64(p.zeroFrom, 2000000);
        CHECK_EQ_U64(p.end, 2000512);
        p = PlanPlayback(C, 1000000, 1000000, 512, false);
        CHECK(p.newTimeline);
        // Contiguous: plain write.
        p = PlanPlayback(900000, 1000000, 1000000, 512, false);
        CHECK(!p.newTimeline);
        CHECK_EQ_U64(p.writeFrom - p.zeroFrom, 0);
        CHECK_EQ_U64(p.writeFrom, 1000000);
        // One skipped cycle: the gap is zeroed with this write.
        p = PlanPlayback(900000, 1000000, 1000512, 512, false);
        CHECK(!p.newTimeline);
        CHECK_EQ_U64(p.zeroFrom, 1000000);
        CHECK_EQ_U64(p.writeFrom, 1000512);
        // Two skipped cycles: new timeline (zeroing would exceed the copy).
        p = PlanPlayback(900000, 1000000, 1001024, 512, false);
        CHECK(p.newTimeline);
        // Gap + write over EA_MAX_IO_FRAMES: new timeline.
        p = PlanPlayback(900000, 1000000, 1004000, 4000, false);
        CHECK(p.newTimeline);
        p = PlanPlayback(900000, 1000000, 1003072, 3072, false);
        CHECK(!p.newTimeline);
        CHECK_EQ_U64(p.end - p.zeroFrom, EA_MAX_IO_FRAMES);
        // Overlapping rewrite on the same timeline.
        p = PlanPlayback(900000, 1000512, 1000000, 1024, false);
        CHECK(!p.newTimeline);
        CHECK_EQ_U64(p.writeFrom, 1000000);
        CHECK_EQ_U64(p.end, 1001024);
        // Partly older than the window: the old part is dropped.
        p = PlanPlayback(900000, 1000000, 1000000 - EA_PLAY_VALID_FRAMES - 100, 512, false);
        CHECK(!p.newTimeline);
        CHECK_EQ_U64(p.writeFrom, 1000000 - EA_PLAY_VALID_FRAMES);
        // Entirely older than the window: nothing is written.
        p = PlanPlayback(900000, 1000000, 900000, 512, false);
        CHECK_EQ_U64(p.end - p.writeFrom, 0);
        CHECK_EQ_U64(p.writeFrom - p.zeroFrom, 0);
        // Near media 0.
        p = PlanPlayback(0, 100, 50, 16, false);
        CHECK_EQ_U64(p.writeFrom, 50);

        // Property: the IO callback never zeroes more frames than it copies,
        // and a same-timeline write stays inside
        // [pwu - EA_PLAY_VALID_FRAMES, pwu + EA_MAX_IO_FRAMES), a span of
        // exactly ring_frames that also holds the engine's window before and
        // after the write: no written frame can alias (share a ring slot with)
        // a different frame the engine may be reading.
        uint64_t seed = 0x9E3779B97F4A7C15ull;
        auto next = [&seed]() {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            return seed;
        };
        bool okZero = true;
        bool okAlias = true;
        for (int i = 0; i < 200000; i++) {
            const uint64_t pwu = 50000000 + next() % 100000;
            const uint64_t vf = pwu - next() % 30000;
            const uint64_t start = pwu - 20000 + next() % 40000;
            const uint32_t n = 1 + uint32_t(next() % EA_MAX_IO_FRAMES);
            const PlaybackPlan q = PlanPlayback(vf, pwu, start, n, false);
            okZero = okZero && q.writeFrom - q.zeroFrom <= n;
            if (!q.newTimeline && q.end > q.zeroFrom) {
                okAlias = okAlias && q.zeroFrom <= q.writeFrom &&
                          q.zeroFrom >= pwu - EA_PLAY_VALID_FRAMES &&
                          q.end <= pwu + EA_MAX_IO_FRAMES;
            }
        }
        CHECK(okZero);
        CHECK(okAlias);
    }

    const uint32_t n = 512;
    std::vector<float> loud(size_t(EA_RING_FRAMES) * g_play, 0.5f);
    std::vector<float> quiet(size_t(EA_RING_FRAMES) * g_play, 0.0f);

    // 1. StartIO 10 s after a loud session: session 2 plays silence from
    //    T = M_now + N. The engine sends [M_now - 4800, T) next. Before the
    //    first write the window is closed even though driver_state = 1.
    {
        FakeRegion r;
        auto* h = r.header();
        StartIO(r);
        uint64_t t = 1000000;
        for (int i = 0; i < 94; i++, t += n) {
            WritePlayback(r.header(), r.playRing(), r.play, t, loud.data(), n, i == 0, 0);
        }
        StopIO(r);
        const uint64_t mNow = 1000000 + 48000ull * 10 + 7;
        const uint64_t tStart = mNow + n;
        uint64_t staleBefore = 0;
        for (uint64_t x = mNow - 4800; x < tStart; x++) {
            staleBefore += FrameNonZero(r.playRing(), x) ? 1 : 0;
        }
        CHECK(staleBefore > 0); // the bug needs stale data at those slots
        CHECK_EQ_U64(SentFrames(r, 0, 0, UINT64_MAX), 0);
        StartIO(r);
        CHECK_EQ_U64(SentFrames(r, 0, 0, UINT64_MAX), 0);
        WritePlayback(r.header(), r.playRing(), r.play, tStart, quiet.data(), n, true, 0);
        CHECK_EQ_U64(h->play_written_until.load(), tStart + n);
        CHECK_EQ_U64(SentNonZeroFrames(r, 0, 0, UINT64_MAX), 0);
        CHECK_EQ_U64(SentFrames(r, 0, 0, tStart), 0);
    }

    // 2. Quick StopIO/StartIO (an app changes its buffer size): session 1
    //    wrote up to M + 2N, session 2 starts at M + N. Session 1's frames
    //    for [M, M + N) were not written by session 2.
    {
        FakeRegion r;
        StartIO(r);
        const uint64_t m = 7000003;
        WritePlayback(r.header(), r.playRing(), r.play, m - 4 * n, loud.data(), 6 * n, true, 0);
        StopIO(r);
        StartIO(r);
        WritePlayback(r.header(), r.playRing(), r.play, m + n, loud.data(), n, true, 0);
        CHECK_EQ_U64(SentFrames(r, 0, 0, m + n), 0);
        CHECK_EQ_U64(SentNonZeroFrames(r, 0, m + n, m + 2 * n), n);
    }

    // 3. Skipped HAL cycles on one timeline.
    {
        FakeRegion r;
        StartIO(r);
        // Old audio one ring lap earlier in every slot.
        uint64_t t = 3000000;
        WritePlayback(r.header(), r.playRing(), r.play, t - EA_RING_FRAMES, loud.data(), EA_RING_FRAMES, true, 0);
        WritePlayback(r.header(), r.playRing(), r.play, t, loud.data(), n, true, 0);
        t += n;
        for (int i = 0; i < 20; i++, t += n) {
            WritePlayback(r.header(), r.playRing(), r.play, t, loud.data(), n, false, 0);
        }
        // One skipped cycle: the gap is silent, the audio before it is
        // still sent.
        const uint64_t gap1 = t;
        t += n;
        WritePlayback(r.header(), r.playRing(), r.play, t, quiet.data(), n, false, 0);
        t += n;
        CHECK_EQ_U64(SentNonZeroFrames(r, 0, gap1, gap1 + n), 0);
        CHECK_EQ_U64(SentFrames(r, 0, gap1, gap1 + n), n);
        CHECK_EQ_U64(SentNonZeroFrames(r, 0, gap1 - 4 * n, gap1), 4 * n);
        // Two skipped cycles: a new play timeline; nothing before it is
        // sent (the unsent pre-gap frames become silence, never stale).
        WritePlayback(r.header(), r.playRing(), r.play, t, loud.data(), n, false, 0);
        t += n;
        const uint64_t gap2 = t;
        t += 2 * n;
        WritePlayback(r.header(), r.playRing(), r.play, t, loud.data(), n, false, 0);
        CHECK_EQ_U64(r.header()->play_valid_from.load(), t);
        CHECK_EQ_U64(SentFrames(r, 0, 0, t), 0);
        CHECK(FrameNonZero(r.playRing(), gap2 + 10)); // stale slot not sent
        CHECK_EQ_U64(SentNonZeroFrames(r, 0, t, t + n), n);
        // Engine-stale period (writes discarded for 300 ms): same.
        const uint64_t t3 = t + n + 14400;
        WritePlayback(r.header(), r.playRing(), r.play, t3, loud.data(), n, false, 0);
        CHECK_EQ_U64(SentFrames(r, 0, 0, t3), 0);
        CHECK_EQ_U64(SentNonZeroFrames(r, 0, t3, t3 + n), n);
        // A rewrite of an older block on the same timeline keeps the audio
        // written after it.
        WritePlayback(r.header(), r.playRing(), r.play, t3 + n, loud.data(), n, false, 0);
        WritePlayback(r.header(), r.playRing(), r.play, t3 + 100, quiet.data(), 16, false, 0);
        CHECK_EQ_U64(r.header()->play_written_until.load(), t3 + 2 * n);
        CHECK_EQ_U64(SentNonZeroFrames(r, 0, t3, t3 + 2 * n), 2ull * n - 16);
    }

    // 4. Clock steps (backward and forward, not multiples of ring_frames),
    //    with the engine or the driver noticing first.
    for (int64_t delta : {int64_t(-5003), int64_t(-48000 * 3 - 17), int64_t(7777)}) {
        FakeRegion r;
        StartIO(r);
        const uint64_t m = 20000000;
        WritePlayback(r.header(), r.playRing(), r.play, m - 4 * n, loud.data(), 4 * n, true, 1);
        WritePlayback(r.header(), r.playRing(), r.play, m, loud.data(), 2 * n, false, 1);
        const uint64_t m2 = uint64_t(int64_t(m) + delta);
        // Engine stepped to epoch 2; the driver still writes epoch 1.
        WritePlayback(r.header(), r.playRing(), r.play, m + 2 * n, loud.data(), n, false, 1);
        CHECK_EQ_U64(SentFrames(r, 2, 0, UINT64_MAX), 0);
        // Driver moves to epoch 2 (new origin -> new timeline).
        WritePlayback(r.header(), r.playRing(), r.play, m2 + n, quiet.data(), n, true, 2);
        // Engine still on epoch 1: nothing (no old-epoch frames either).
        CHECK_EQ_U64(SentFrames(r, 1, 0, UINT64_MAX), 0);
        // Engine on epoch 2: exactly the new frames, all silent.
        CHECK_EQ_U64(SentFrames(r, 2, 0, UINT64_MAX), n);
        CHECK_EQ_U64(SentNonZeroFrames(r, 2, 0, UINT64_MAX), 0);
        CHECK_EQ_U64(SentFrames(r, 2, 0, m2 + n), 0);
    }

    // 5. Engine restart: a fresh region has no valid frames until the first
    //    write; a region a previous driver process left behind is closed by
    //    EngineLink::Publish (ClosePlayWindow).
    {
        FakeRegion r;
        r.header()->driver_state.store(EA_DRIVER_STATE_IO_RUNNING);
        CHECK_EQ_U64(SentFrames(r, 0, 0, UINT64_MAX), 0);
        WritePlayback(r.header(), r.playRing(), r.play, 5000000, loud.data(), n, true, 0);
        CHECK_EQ_U64(SentFrames(r, 0, 0, UINT64_MAX), n);
        ClosePlayWindow(r.header());
        CHECK_EQ_U64(SentFrames(r, 0, 0, UINT64_MAX), 0);
    }

    // 6. HAL buffers larger than EA_MAX_IO_FRAMES are written in chunks and
    //    end up complete.
    {
        FakeRegion r;
        StartIO(r);
        const uint32_t big = 8192;
        std::vector<float> buf(size_t(big) * g_play);
        for (uint32_t f = 0; f < big; f++) {
            buf[size_t(f) * g_play + (g_play - 1)] = Val(f, g_play - 1);
        }
        WritePlayback(r.header(), r.playRing(), r.play, 9000000, buf.data(), big, true, 0);
        CHECK_EQ_U64(r.header()->play_written_until.load(), 9000000 + big);
        CHECK_EQ_U64(r.header()->play_valid_from.load(), 9000000);
        const float* ring = r.playRing();
        bool ok = true;
        for (uint32_t f = 0; f < big; f++) {
            ok = ok && ring[size_t(RingFrameIndex(9000000 + f, EA_RING_FRAMES)) * g_play + (g_play - 1)] ==
                           Val(f, g_play - 1);
        }
        CHECK(ok);
    }

    // 7. Concurrency: the IO thread keeps starting play timelines (new
    //    epochs, starts moving backwards and forwards so new frames land on
    //    the slots of the previous timeline) while an engine-side reader
    //    copies frames out of its window. With the re-check after copying,
    //    no copied frame may come from a timeline other than the one whose
    //    epoch the reader used.
    {
        FakeRegion r;
        auto* h = r.header();
        StartIO(r);
        std::atomic<bool> done{false};
        std::atomic<uint64_t> accepted{0};
        std::atomic<uint64_t> foreign{0};
        std::thread reader([&] {
            std::vector<float> copy(size_t(1024) * g_play);
            while (!done.load(std::memory_order_acquire)) {
                const uint32_t epoch = h->play_epoch.load(std::memory_order_acquire);
                const EngineWindow w = ReadEngineWindow(h, epoch);
                if (w.Empty()) {
                    continue;
                }
                const uint32_t cnt = uint32_t(std::min<uint64_t>(w.hi - w.lo, 1024));
                RingRead(r.playRing(), r.play, w.lo, copy.data(), cnt);
                if (!EngineWindowIntact(h, w)) {
                    continue;
                }
                accepted.fetch_add(1);
                for (uint32_t f = 0; f < cnt; f++) {
                    if (copy[size_t(f) * g_play + 1] != float(epoch)) {
                        foreign.fetch_add(1);
                        break;
                    }
                }
            }
        });
        std::vector<float> src(size_t(96) * g_play);
        for (uint32_t k = 1; k < 20000; k++) {
            for (uint32_t f = 0; f < 96; f++) {
                src[size_t(f) * g_play + 1] = float(k);
            }
            const uint64_t start = 10000000 + uint64_t(k % 7) * 50;
            WritePlayback(r.header(), r.playRing(), r.play, start, src.data(), 96, true, k);
            for (uint64_t t = start + 96; t < start + 8 * 96; t += 96) {
                WritePlayback(r.header(), r.playRing(), r.play, t, src.data(), 96, false, k);
            }
        }
        done.store(true, std::memory_order_release);
        reader.join();
        CHECK_EQ_U64(foreign.load(), 0);
        CHECK(accepted.load() > 0);
    }
}

// RT-A regression: a HAL cycle still timed on the previous device timeline
// right after a new origin was chosen must not start a play timeline far in
// the future (which would mute every correctly timed write for as long as
// IO had already run). PlaybackWriter drops it and the next correctly timed
// write begins the new play timeline.
void TestPlaybackWriterStaleTimestamp()
{
    // Bounds of PlayWriteTimePlausible.
    {
        const uint64_t m = 100000000;
        CHECK(PlayWriteTimePlausible(m, m));
        CHECK(PlayWriteTimePlausible(m - EA_PLAY_VALID_FRAMES, m));
        CHECK(!PlayWriteTimePlausible(m - EA_PLAY_VALID_FRAMES - 1, m));
        CHECK(PlayWriteTimePlausible(m + EA_RING_FRAMES, m));
        CHECK(!PlayWriteTimePlausible(m + EA_RING_FRAMES + 1, m));
        // Near media 0 and UINT64_MAX: no wrap-around.
        CHECK(PlayWriteTimePlausible(0, 5));
        CHECK(!PlayWriteTimePlausible(UINT64_MAX - 5, 5));
        CHECK(PlayWriteTimePlausible(UINT64_MAX, UINT64_MAX - 3));
        CHECK(!PlayWriteTimePlausible(0, UINT64_MAX - 3));
    }

    const uint32_t n = 512;
    std::vector<float> loud(size_t(n) * g_play, 0.5f);
    FakeRegion r;
    StartIO(r);
    const uint64_t inst = r.header()->engine_instance;
    const int dummy = 0;
    const void* mapping = &dummy;

    DeviceClock clk;
    PlaybackWriter player;
    player.Reset();
    uint64_t now = 1000000000000ull;
    ClockAnchor eng = ClockAnchor::Nominal(now, 48000ull * 3600 * 24 * 365 * 50, 1);
    EngineClockObservation obs;
    obs.live = true;
    obs.instance = inst;
    obs.anchor = eng;
    clk.Update(now, obs);
    const uint64_t o1 = clk.Origin();

    // HAL output buffer for "now": one buffer ahead of M(now).
    auto devTime = [&](uint64_t origin) {
        return double(eng.MediaAtU64(now) + n - origin);
    };

    // A few minutes' worth of IO at the start of the session...
    for (int i = 0; i < 100; i++) {
        CHECK(player.Write(r.header(), r.playRing(), r.play, mapping, clk, now, devTime(o1), loud.data(), n));
        now += 10666667;
    }
    // ...and one hour later (the session kept running).
    now += 3600ull * 1000000000ull;
    clk.Update(now, obs);
    CHECK(player.Write(r.header(), r.playRing(), r.play, mapping, clk, now, devTime(o1), loud.data(), n));
    CHECK_EQ_U64(SentNonZeroFrames(r, 1, 0, UINT64_MAX) > 0, 1);

    // The engine clock steps by +2 ms (new epoch): GetZeroTimeStamp picks a
    // new origin about one hour of frames after the old one.
    eng = ClockAnchor::Nominal(now, eng.MediaAtU64(now) + 96, 2);
    obs.anchor = eng;
    clk.Update(now, obs);
    const uint64_t o2 = clk.Origin();
    CHECK(o2 - o1 > 48000ull * 3500);
    CHECK_EQ_U64(clk.Epoch(), 2);

    // One cycle still carries a device time on the old timeline: dropped,
    // nothing is published, no play timeline begins there.
    const uint64_t pwuBefore = r.header()->play_written_until.load();
    CHECK(!player.Write(r.header(), r.playRing(), r.play, mapping, clk, now, devTime(o1), loud.data(), n));
    CHECK_EQ_U64(player.ImplausibleWrites(), 1);
    CHECK_EQ_U64(r.header()->play_written_until.load(), pwuBefore);
    CHECK_EQ_U64(r.header()->play_epoch.load(), 1);

    // The HAL resyncs: the very first correctly timed write is sent, and
    // every one after it.
    now += 10666667;
    uint64_t sent = 0;
    for (int i = 0; i < 200; i++) {
        const uint64_t start = eng.MediaAtU64(now) + n;
        CHECK(player.Write(r.header(), r.playRing(), r.play, mapping, clk, now, devTime(o2), loud.data(), n));
        sent += SentNonZeroFrames(r, 2, start, start + n) == n ? 1 : 0;
        now += 10666667;
    }
    CHECK_EQ_U64(sent, 200);
    CHECK_EQ_U64(player.ImplausibleWrites(), 1);
    const uint64_t vf = r.header()->play_valid_from.load();
    const uint64_t mNow = eng.MediaAtU64(now);
    CHECK(vf <= mNow + EA_RING_FRAMES);
    CHECK_EQ_U64(r.header()->play_epoch.load(), 2);

    // Without the filter (the bug): the stale write would have started the
    // timeline about an hour in the future, and the correct writes after it
    // would all be dropped as rewrites older than the window.
    {
        FakeRegion r2;
        StartIO(r2);
        WritePlayback(r2.header(), r2.playRing(), r2.play, o2 + uint64_t(devTime(o1)), loud.data(), n, true, 2);
        const uint64_t start = eng.MediaAtU64(now) + n;
        WritePlayback(r2.header(), r2.playRing(), r2.play, start, loud.data(), n, false, 2);
        CHECK_EQ_U64(SentNonZeroFrames(r2, 2, start, start + n), 0);
    }

    // A dropped write does not consume the new-timeline state: after a
    // mapping change the first plausible write still begins a new timeline.
    {
        const int other = 0;
        CHECK(!player.Write(r.header(), r.playRing(), r.play, &other, clk, now, devTime(o1), loud.data(), n));
        CHECK(player.Write(r.header(), r.playRing(), r.play, &other, clk, now, devTime(o2), loud.data(), n));
        CHECK_EQ_U64(r.header()->play_valid_from.load(), eng.MediaAtU64(now) + n);
    }

    // A wildly early time (before the window) is dropped too.
    CHECK(!player.Write(r.header(), r.playRing(), r.play, mapping, clk, now, devTime(o2) - 2.0 * EA_RING_FRAMES, loud.data(), n));
    // Not representable: dropped without counting as implausible.
    const uint64_t before = player.ImplausibleWrites();
    CHECK(!player.Write(r.header(), r.playRing(), r.play, mapping, clk, now, -double(o2) - 1e6, loud.data(), n));
    CHECK_EQ_U64(player.ImplausibleWrites(), before);
}

// RT2-1 regression: origins one EA_ZERO_TS_PERIOD apart. IO ran for about
// 0.2 s across a period boundary, then the engine clock stepped forward by
// more than the HAL output lead. A cycle still timed on the old origin then
// lands about one period (< EA_RING_FRAMES) ahead of M(now), passes
// PlayWriteTimePlausible and starts a play timeline in the future. The
// first correctly timed write must abandon that timeline, so every correctly
// timed write is sent; a timeline that is already playing must not be torn
// down by one stray old write.
void TestPlaybackWriterNearFutureStaleTimestamp()
{
    const uint32_t n = 64;
    std::vector<float> loud(size_t(n) * g_play, 0.5f);
    FakeRegion r;
    StartIO(r);
    const uint64_t inst = r.header()->engine_instance;
    const int dummy = 0;
    const void* mapping = &dummy;

    DeviceClock clk;
    PlaybackWriter player;
    player.Reset();
    uint64_t now = 1000000000000ull;
    // M(now) starts 4000 frames before a period boundary.
    ClockAnchor eng =
        ClockAnchor::Nominal(now, uint64_t(EA_ZERO_TS_PERIOD) * 1000000 + EA_ZERO_TS_PERIOD - 4000, 1);
    EngineClockObservation obs;
    obs.live = true;
    obs.instance = inst;
    obs.anchor = eng;
    clk.Update(now, obs);
    const uint64_t o1 = clk.Origin();
    auto devTime = [&](uint64_t origin) {
        return double(eng.MediaAtU64(now) + n - origin);
    };
    const uint64_t cycleNs = 1333333; // 64 frames at 48 kHz

    // About 0.2 s of IO on epoch 1, across the period boundary.
    for (int i = 0; i < 150; i++) {
        CHECK(player.Write(r.header(), r.playRing(), r.play, mapping, clk, now, devTime(o1), loud.data(), n));
        now += cycleNs;
    }

    // The engine clock steps +5 ms (new epoch, new origin one period later).
    const double staleDev = devTime(o1);
    eng = ClockAnchor::Nominal(now, eng.MediaAtU64(now) + 240, 2);
    obs.anchor = eng;
    clk.Update(now, obs);
    const uint64_t o2 = clk.Origin();
    CHECK_EQ_U64(o2 - o1, EA_ZERO_TS_PERIOD);
    const uint64_t staleMedia = o2 + uint64_t(staleDev);
    const uint64_t mNow = eng.MediaAtU64(now);
    // The stale cycle lies in the future but inside the plausibility bound.
    CHECK(staleMedia > mNow + 2 * EA_MAX_IO_FRAMES);
    CHECK(PlayWriteTimePlausible(staleMedia, mNow));
    CHECK(player.Write(r.header(), r.playRing(), r.play, mapping, clk, now, staleDev, loud.data(), n));
    CHECK_EQ_U64(r.header()->play_valid_from.load(), staleMedia);
    CHECK_EQ_U64(player.ImplausibleWrites(), 0);
    now += cycleNs;

    // Every correctly timed write after it is sent.
    uint64_t sent = 0;
    for (int i = 0; i < 400; i++) {
        const uint64_t start = eng.MediaAtU64(now) + n;
        CHECK(player.Write(r.header(), r.playRing(), r.play, mapping, clk, now, devTime(o2), loud.data(), n));
        sent += SentNonZeroFrames(r, 2, start, start + n) == n ? 1 : 0;
        now += cycleNs;
    }
    CHECK_EQ_U64(sent, 400);
    CHECK(r.header()->play_valid_from.load() <= eng.MediaAtU64(now));

    // A timeline that is already playing (play_valid_from <= M(now)) is not
    // torn down by a stray write that lies entirely before its start...
    {
        FakeRegion r4;
        StartIO(r4);
        PlaybackWriter p4;
        p4.Reset();
        const uint64_t vf = eng.MediaAtU64(now) + n;
        CHECK(p4.Write(r4.header(), r4.playRing(), r4.play, mapping, clk, now, devTime(o2), loud.data(), n));
        CHECK_EQ_U64(r4.header()->play_valid_from.load(), vf);
        for (int i = 0; i < 4; i++) {
            now += cycleNs;
            CHECK(p4.Write(r4.header(), r4.playRing(), r4.play, mapping, clk, now, devTime(o2), loud.data(), n));
        }
        CHECK(vf <= eng.MediaAtU64(now));
        const uint64_t pwuBefore = r4.header()->play_written_until.load();
        CHECK(PlayWriteTimePlausible(vf - n, eng.MediaAtU64(now)));
        CHECK(p4.Write(r4.header(), r4.playRing(), r4.play, mapping, clk, now, double(vf - n - o2), loud.data(), n));
        CHECK_EQ_U64(r4.header()->play_valid_from.load(), vf);
        CHECK_EQ_U64(r4.header()->play_written_until.load(), pwuBefore);
        CHECK_EQ_U64(SentNonZeroFrames(r4, 2, vf, pwuBefore), pwuBefore - vf);
    }
    // ...nor is a timeline that starts just after M(now) but inside what
    // the engine may already have sent (vf <= M(now) + 36: packet
    // [S, S+48) leaves at S + EA_TX_PATH_FRAMES)...
    {
        FakeRegion r5;
        StartIO(r5);
        PlaybackWriter p5;
        p5.Reset();
        const uint64_t m = eng.MediaAtU64(now);
        const uint64_t vf = m + kTxSentAheadFrames;
        CHECK(kTxSentAheadFrames == 36);
        CHECK(p5.Write(r5.header(), r5.playRing(), r5.play, mapping, clk, now, double(vf - o2), loud.data(), n));
        CHECK_EQ_U64(r5.header()->play_valid_from.load(), vf);
        CHECK(PlayWriteTimePlausible(vf - n, m));
        CHECK(p5.Write(r5.header(), r5.playRing(), r5.play, mapping, clk, now, double(vf - n - o2), loud.data(), n));
        CHECK_EQ_U64(r5.header()->play_valid_from.load(), vf);
        CHECK_EQ_U64(r5.header()->play_written_until.load(), vf + n);
        // One frame later it has not started: the stray write replaces it.
        FakeRegion r6;
        StartIO(r6);
        PlaybackWriter p6;
        p6.Reset();
        CHECK(p6.Write(r6.header(), r6.playRing(), r6.play, mapping, clk, now, double(vf + 1 - o2), loud.data(), n));
        CHECK_EQ_U64(r6.header()->play_valid_from.load(), vf + 1);
        CHECK(p6.Write(r6.header(), r6.playRing(), r6.play, mapping, clk, now, double(vf + 1 - n - o2), loud.data(), n));
        CHECK_EQ_U64(r6.header()->play_valid_from.load(), vf + 1 - n);
    }
    // ...nor by a write that overlaps a future timeline's start.
    {
        FakeRegion r3;
        StartIO(r3);
        PlaybackWriter p3;
        p3.Reset();
        const uint64_t m = eng.MediaAtU64(now);
        const double first = double(m + 4 * n - o2);
        CHECK(p3.Write(r3.header(), r3.playRing(), r3.play, mapping, clk, now, first, loud.data(), n));
        CHECK_EQ_U64(r3.header()->play_valid_from.load(), m + 4 * n);
        CHECK(p3.Write(r3.header(), r3.playRing(), r3.play, mapping, clk, now, first - n / 2, loud.data(), n));
        CHECK_EQ_U64(r3.header()->play_valid_from.load(), m + 4 * n);
        CHECK_EQ_U64(r3.header()->play_written_until.load(), m + 5 * n);
    }
}

// RT-C / F2 regression: a newly mapped region gets driver_state from this
// driver process's IO state, so driver_state = 1 left by a driver process
// that died during IO is cleared when a new one connects while idle.
void TestPrepareNewMapping()
{
    FakeRegion r;
    auto* h = r.header();
    // A dead driver process left IO running with an open window.
    h->driver_state.store(EA_DRIVER_STATE_IO_RUNNING);
    std::vector<float> loud(size_t(512) * g_play, 0.5f);
    WritePlayback(r.header(), r.playRing(), r.play, 5000000, loud.data(), 512, true, 0);
    CHECK(SentFrames(r, 0, 0, UINT64_MAX) > 0);

    PrepareNewMapping(h, false, 777);
    CHECK_EQ_U64(h->driver_state.load(), EA_DRIVER_STATE_IDLE);
    CHECK_EQ_U64(h->play_valid_from.load(), EA_PLAY_WINDOW_CLOSED);
    CHECK_EQ_U64(h->driver_heartbeat_ns.load(), 777);
    CHECK_EQ_U64(SentFrames(r, 0, 0, UINT64_MAX), 0);

    // A new mapping while IO runs: state 1, window closed until the first
    // write of the new play timeline.
    WritePlayback(r.header(), r.playRing(), r.play, 6000000, loud.data(), 512, true, 0);
    PrepareNewMapping(h, true, 888);
    CHECK_EQ_U64(h->driver_state.load(), EA_DRIVER_STATE_IO_RUNNING);
    CHECK_EQ_U64(h->play_valid_from.load(), EA_PLAY_WINDOW_CLOSED);
    CHECK_EQ_U64(h->driver_heartbeat_ns.load(), 888);
    CHECK_EQ_U64(SentFrames(r, 0, 0, UINT64_MAX), 0);
}

// SPEC 4 Mach reply status: 0 ok, 1 NOT_READY, 2 BAD_VERSION, and on error
// the descriptor carries MACH_PORT_NULL (crates/ea-core/src/mach_ipc.rs uses
// the same numbers and checks them against etheraudio_ipc.h).
void TestShmReplyStatus()
{
    static_assert(EA_SHM_STATUS_OK == 0, "SPEC 4");
    static_assert(EA_SHM_STATUS_NOT_READY == 1, "SPEC 4");
    static_assert(EA_SHM_STATUS_BAD_VERSION == 2, "SPEC 4");
    static_assert(EA_MSG_ID_REQUEST == 0x45410001, "SPEC 4");
    static_assert(EA_MSG_ID_REPLY == 0x45410002, "SPEC 4");
    CHECK(std::strcmp(EA_MACH_SERVICE, "org.fnlm.etheraudio.engine.shm") == 0);

    CHECK(ClassifyShmReply(0, EA_SHM_VERSION, true) == ShmReplyVerdict::Ok);
    // ok without a right, or with the wrong shm_version: malformed.
    CHECK(ClassifyShmReply(0, EA_SHM_VERSION, false) == ShmReplyVerdict::Malformed);
    CHECK(ClassifyShmReply(0, EA_SHM_VERSION + 1, true) == ShmReplyVerdict::Malformed);
    CHECK(ClassifyShmReply(1, EA_SHM_VERSION, false) == ShmReplyVerdict::NotReady);
    CHECK(ClassifyShmReply(2, EA_SHM_VERSION, false) == ShmReplyVerdict::BadVersion);
    // An error status must come with MACH_PORT_NULL.
    CHECK(ClassifyShmReply(1, EA_SHM_VERSION, true) == ShmReplyVerdict::Malformed);
    CHECK(ClassifyShmReply(2, EA_SHM_VERSION, true) == ShmReplyVerdict::Malformed);
    // Unknown status values.
    CHECK(ClassifyShmReply(3, EA_SHM_VERSION, false) == ShmReplyVerdict::Malformed);
    CHECK(ClassifyShmReply(-1, EA_SHM_VERSION, false) == ShmReplyVerdict::Malformed);
}


// SPEC 9.2 / 13.7: ring helpers with strides 1, 2, 64, 256 and wrap; every
// channel of every frame lands at frame_index * channels + c and nothing
// outside the requested frames is touched.
void TestStridedRings()
{
    for (uint32_t ch : {1u, 2u, 3u, 64u, 256u}) {
        std::vector<float> ring(size_t(EA_RING_FRAMES) * ch, -1.0f);
        const uint64_t t0 = 5 * uint64_t(EA_RING_FRAMES) - 37; // wraps after 37 frames
        const uint32_t n = 100;
        std::vector<float> src(size_t(n) * ch);
        for (uint32_t f = 0; f < n; f++) {
            for (uint32_t c = 0; c < ch; c++) {
                src[size_t(f) * ch + c] = Val(t0 + f, c);
            }
        }
        RingWrite(ring.data(), ch, t0, src.data(), n);
        bool ok = true;
        for (uint64_t t = t0 - 3; t < t0 + n + 3; t++) {
            for (uint32_t c = 0; c < ch; c++) {
                const float v = ring[size_t(RingFrameIndex(t, EA_RING_FRAMES)) * ch + c];
                const bool inside = t >= t0 && t < t0 + n;
                ok = ok && v == (inside ? Val(t, c) : -1.0f);
            }
        }
        CHECK(ok);
        std::vector<float> back(size_t(n) * ch, 7.0f);
        RingRead(ring.data(), ch, t0, back.data(), n);
        CHECK(back == src);
        // Zero 50 frames across the wrap: exactly those.
        RingZero(ring.data(), ch, t0 + 10, 50);
        ok = true;
        for (uint64_t t = t0; t < t0 + n; t++) {
            for (uint32_t c = 0; c < ch; c++) {
                const float v = ring[size_t(RingFrameIndex(t, EA_RING_FRAMES)) * ch + c];
                const bool zeroed = t >= t0 + 10 && t < t0 + 60;
                ok = ok && v == (zeroed ? 0.0f : Val(t, c));
            }
        }
        CHECK(ok);
        // Oversized write keeps the newest EA_RING_FRAMES frames.
        std::vector<float> big(size_t(EA_RING_FRAMES + 5) * ch);
        for (size_t i = 0; i < big.size(); i++) {
            big[i] = float(i / ch);
        }
        RingWrite(ring.data(), ch, 0, big.data(), EA_RING_FRAMES + 5);
        CHECK(ring[size_t(RingFrameIndex(5, EA_RING_FRAMES)) * ch + (ch - 1)] == 5.0f);
        CHECK(ring[size_t(RingFrameIndex(4, EA_RING_FRAMES)) * ch] == float(EA_RING_FRAMES + 4));
    }
}

// A device clock following the live engine of region r.
DeviceClock FollowingClock(FakeRegion& r, uint64_t now, const ClockAnchor& eng)
{
    DeviceClock clk;
    EngineClockObservation obs;
    obs.live = true;
    obs.instance = r.header()->engine_instance;
    obs.anchor = eng;
    clk.Update(now, obs);
    return clk;
}

// SPEC 9.2 / 13.7: PlaybackWriter and ReadRecord with P != R, and the IO
// refusal while the device's stream formats differ from the region's counts.
void TestIoChannels()
{
    FakeRegion r(3, 5);
    StartIO(r);
    Mapping m;
    CHECK(DescribeMapping(r.base, r.size, &m) == HeaderStatus::Ok);
    const uint64_t now = 2000000000000ull;
    const ClockAnchor eng = ClockAnchor::Nominal(now, 48000ull * 3600 * 24 * 365 * 40, 0);
    const DeviceClock clk = FollowingClock(r, now, eng);
    const uint64_t mNow = eng.MediaAtU64(now);
    const uint32_t n = 256;
    const double dev = double(mNow + n - clk.Origin());

    // Output: 3-channel HAL buffer.
    std::vector<float> out(size_t(n) * 3);
    for (uint32_t f = 0; f < n; f++) {
        for (uint32_t c = 0; c < 3; c++) {
            out[size_t(f) * 3 + c] = Val(mNow + n + f, c);
        }
    }
    const uint32_t outBytes = uint32_t(out.size() * sizeof(float));
    PlaybackWriter player;
    player.Reset();
    // Counts differ (device still at 64 or 2 outputs): discarded, untouched.
    CHECK(!IoWriteOutput(player, &m, 64, clk, now, dev, out.data(), outBytes));
    CHECK(!IoWriteOutput(player, &m, 2, clk, now, dev, out.data(), outBytes));
    CHECK(!IoWriteOutput(player, &m, 0, clk, now, dev, out.data(), outBytes));
    CHECK(!IoWriteOutput(player, nullptr, 3, clk, now, dev, out.data(), outBytes));
    CHECK(!IoWriteOutput(player, &m, 3, clk, now, dev, out.data(), 8)); // < 1 frame
    CHECK_EQ_U64(r.header()->play_written_until.load(), 0);
    // Matching counts: frames = bytes / (3 x 4).
    CHECK(IoWriteOutput(player, &m, 3, clk, now, dev, out.data(), outBytes));
    CHECK_EQ_U64(r.header()->play_valid_from.load(), mNow + n);
    CHECK_EQ_U64(r.header()->play_written_until.load(), mNow + 2 * n);
    bool ok = true;
    for (uint32_t f = 0; f < n; f++) {
        for (uint32_t c = 0; c < 3; c++) {
            const uint64_t t = mNow + n + f;
            ok = ok && r.playRing()[size_t(RingFrameIndex(t, EA_RING_FRAMES)) * 3 + c] == Val(t, c);
        }
    }
    CHECK(ok);
    // The play ring never wrote into the rec ring (strides respected).
    const float* rec = r.recRing();
    CHECK(rec[0] == 0.0f && rec[size_t(EA_RING_FRAMES) * 5 - 1] == 0.0f);

    // Input: 5-channel rec ring with a pattern.
    float* recw = r.recRing();
    for (uint64_t t = mNow - 1000; t < mNow + 1000; t++) {
        for (uint32_t c = 0; c < 5; c++) {
            recw[size_t(RingFrameIndex(t, EA_RING_FRAMES)) * 5 + c] = Val(t, c);
        }
    }
    r.header()->rec_zeroed_until.store(mNow + 1000);
    const double inDev = double(int64_t(mNow - 500) - int64_t(clk.Origin()));
    std::vector<float> in(size_t(n) * 5 + 3, 42.0f); // plus a partial frame
    const uint32_t inBytes = uint32_t(in.size() * sizeof(float));
    // Counts differ: silence, whole buffer.
    CHECK_EQ_U64(IoReadInput(&m, 64, clk, inDev, in.data(), inBytes), 0);
    CHECK(std::all_of(in.begin(), in.end(), [](float v) { return v == 0.0f; }));
    std::fill(in.begin(), in.end(), 42.0f);
    CHECK_EQ_U64(IoReadInput(nullptr, 5, clk, inDev, in.data(), inBytes), 0);
    CHECK(std::all_of(in.begin(), in.end(), [](float v) { return v == 0.0f; }));
    std::fill(in.begin(), in.end(), 42.0f);
    CHECK_EQ_U64(IoReadInput(&m, 5, clk, NAN, in.data(), inBytes), 0);
    CHECK(std::all_of(in.begin(), in.end(), [](float v) { return v == 0.0f; }));
    // Matching: the frames, then the partial frame zeroed.
    std::fill(in.begin(), in.end(), 42.0f);
    CHECK_EQ_U64(IoReadInput(&m, 5, clk, inDev, in.data(), inBytes), n);
    ok = true;
    for (uint32_t f = 0; f < n; f++) {
        for (uint32_t c = 0; c < 5; c++) {
            ok = ok && in[size_t(f) * 5 + c] == Val(mNow - 500 + f, c);
        }
    }
    CHECK(ok);
    CHECK(in[size_t(n) * 5] == 0.0f && in[size_t(n) * 5 + 2] == 0.0f);
    // A 3-channel mapping refuses a 5-channel input format and vice versa.
    CHECK_EQ_U64(IoReadInput(&m, 3, clk, inDev, in.data(), inBytes), 0);
}

// SPEC 9.3 / 13.7: SettingsFromHeader (ranges, 0 play latency valid,
// invalid values keep applied) and ClampStored.
void TestSettingsHelpers()
{
    FakeRegion r(32, 8);
    Mapping m;
    CHECK(DescribeMapping(r.base, r.size, &m) == HeaderStatus::Ok);
    auto* h = r.header();
    DeviceSettings applied; // 64 x 64, 240, 240, 48
    CHECK_EQ_U64(applied.play, 64);
    CHECK_EQ_U64(applied.safetyOffset, 48);

    DeviceSettings d = SettingsFromHeader(h, m, applied);
    CHECK_EQ_U64(d.play, 32);
    CHECK_EQ_U64(d.rec, 8);
    CHECK_EQ_U64(d.recLatency, 240);
    CHECK_EQ_U64(d.playLatency, 240);
    CHECK_EQ_U64(d.safetyOffset, 48);
    CHECK(d != applied);
    CHECK(!d.SameCounts(applied));

    // Valid edges.
    h->rec_latency_frames.store(12);
    h->play_latency_frames.store(0);
    h->safety_offset_frames.store(0);
    d = SettingsFromHeader(h, m, applied);
    CHECK_EQ_U64(d.recLatency, 12);
    CHECK_EQ_U64(d.playLatency, 0);
    CHECK_EQ_U64(d.safetyOffset, 0);
    h->rec_latency_frames.store(4800);
    h->play_latency_frames.store(4800);
    h->safety_offset_frames.store(4800);
    d = SettingsFromHeader(h, m, applied);
    CHECK_EQ_U64(d.recLatency, 4800);
    CHECK_EQ_U64(d.playLatency, 4800);
    CHECK_EQ_U64(d.safetyOffset, 4800);
    // Invalid values keep the applied ones.
    DeviceSettings a2;
    a2.recLatency = 480;
    a2.playLatency = 96;
    a2.safetyOffset = 48;
    for (uint32_t bad : {11u, 4801u, 0u}) {
        h->rec_latency_frames.store(bad);
        CHECK_EQ_U64(SettingsFromHeader(h, m, a2).recLatency, 480);
    }
    h->play_latency_frames.store(4801);
    h->safety_offset_frames.store(UINT32_MAX);
    d = SettingsFromHeader(h, m, a2);
    CHECK_EQ_U64(d.playLatency, 96);
    CHECK_EQ_U64(d.safetyOffset, 48);
    // Counts always come from the mapping.
    CHECK_EQ_U64(d.play, 32);
    CHECK_EQ_U64(d.rec, 8);

    // ClampStored.
    DeviceSettings c = ClampStored(-1, -1, -1, -1);
    CHECK(c == DeviceSettings{});
    CHECK_EQ_U64(c.play, 64);
    CHECK_EQ_U64(c.rec, 64);
    CHECK_EQ_U64(c.recLatency, 240);
    CHECK_EQ_U64(c.playLatency, 240);
    CHECK_EQ_U64(c.safetyOffset, 48);
    c = ClampStored(128, 32, 480, 0);
    CHECK_EQ_U64(c.play, 128);
    CHECK_EQ_U64(c.rec, 32);
    CHECK_EQ_U64(c.recLatency, 480);
    CHECK_EQ_U64(c.playLatency, 0);
    c = ClampStored(1, 256, 12, 4800);
    CHECK(c.play == 1 && c.rec == 256 && c.recLatency == 12 && c.playLatency == 4800);
    c = ClampStored(0, 257, 11, 4801);
    CHECK(c.play == 64 && c.rec == 64 && c.recLatency == 240 && c.playLatency == 240);
    c = ClampStored(INT64_MAX, INT64_MIN, 1ll << 40, -5);
    CHECK(c == DeviceSettings{});
}

// SPEC 9.3 / 13.7: WriteApplied writes values before flags, sets bit 1
// always and bit 0 only when differing.
void TestWriteApplied()
{
    FakeRegion r(64, 64);
    auto* h = r.header();
    CHECK_EQ_U64(h->driver_flags.load(), 0);
    DeviceSettings a;
    a.play = 128;
    a.rec = 32;
    a.recLatency = 480;
    a.playLatency = 96;
    WriteApplied(h, a, true);
    CHECK_EQ_U64(h->driver_channels_play.load(), 128);
    CHECK_EQ_U64(h->driver_channels_rec.load(), 32);
    CHECK_EQ_U64(h->driver_rec_latency_frames.load(), 480);
    CHECK_EQ_U64(h->driver_play_latency_frames.load(), 96);
    CHECK_EQ_U64(h->driver_flags.load(), EA_DRIVER_FLAG_REPORTED | EA_DRIVER_FLAG_CHANGE_PENDING);
    WriteApplied(h, a, false);
    CHECK_EQ_U64(h->driver_flags.load(), EA_DRIVER_FLAG_REPORTED);
    // Byte offsets as the engine reads them.
    const auto* raw = static_cast<const unsigned char*>(r.base);
    uint32_t v = 0;
    std::memcpy(&v, raw + 240, 4);
    CHECK_EQ_U64(v, 128);
    std::memcpy(&v, raw + 252, 4);
    CHECK_EQ_U64(v, 2);
    std::memcpy(&v, raw + 256, 4);
    CHECK_EQ_U64(v, 96);

    // Values before flags: WriteApplied stores 240..256 and then
    // driver_flags, all release, so an engine that loads driver_flags with
    // acquire (ea_core ShmHeader::driver_report) sees the values written
    // with it. Single-threaded check of the end state of a sequence.
    for (uint32_t i = 1; i <= 3; i++) {
        DeviceSettings s;
        s.play = i;
        s.rec = i + 1;
        s.recLatency = 12 * i;
        s.playLatency = 0;
        WriteApplied(h, s, i == 2);
        CHECK_EQ_U64(h->driver_channels_play.load(), i);
        CHECK_EQ_U64(h->driver_channels_rec.load(), i + 1);
        CHECK_EQ_U64(h->driver_rec_latency_frames.load(), 12 * i);
        CHECK_EQ_U64(h->driver_play_latency_frames.load(), 0);
        CHECK_EQ_U64(h->driver_flags.load() & EA_DRIVER_FLAG_CHANGE_PENDING, i == 2 ? 1 : 0);
        CHECK(h->driver_flags.load() & EA_DRIVER_FLAG_REPORTED);
    }
}

// SPEC 9.3 / 13.7: preferred channel layout labels and stereo pair.
void TestPreferredLayout()
{
    CHECK(PreferredChannelLabels(1) == std::vector<uint32_t>{42});
    CHECK(PreferredChannelLabels(2) == (std::vector<uint32_t>{1, 2}));
    const auto l3 = PreferredChannelLabels(3);
    CHECK(l3 == (std::vector<uint32_t>{0x10000, 0x10001, 0x10002}));
    const auto l32 = PreferredChannelLabels(32);
    CHECK_EQ_U64(l32.size(), 32);
    CHECK_EQ_U64(l32[31], 0x10000 + 31);
    const auto l256 = PreferredChannelLabels(256);
    CHECK_EQ_U64(l256.size(), 256);
    CHECK_EQ_U64(l256[0], kChannelLabelDiscrete0);
    CHECK_EQ_U64(l256[255], 0x10000 + 255);
    CHECK(PreferredStereoPair(1) == (std::array<uint32_t, 2>{1, 1}));
    CHECK(PreferredStereoPair(2) == (std::array<uint32_t, 2>{1, 2}));
    CHECK(PreferredStereoPair(256) == (std::array<uint32_t, 2>{1, 2}));
}

// SPEC 9.3 / 13.7: the connector's tick logic.
void TestSettingsSync()
{
    const uint64_t s = 1000000000ull;
    // 1. Engine restart with unchanged settings: the first tick reports with
    //    bit 0 clear, requests nothing and persists nothing (the in-sync-
    //    after-restart case).
    {
        FakeRegion r(64, 64);
        Mapping m;
        CHECK(DescribeMapping(r.base, r.size, &m) == HeaderStatus::Ok);
        SettingsSync sync(ClampStored(64, 64, 240, 240));
        const SettingsSync::Actions a = sync.Tick(r.header(), m, 10 * s);
        CHECK(!a.requestChange && !a.persist && !a.notifyLayout);
        CHECK_EQ_U64(r.header()->driver_flags.load(), EA_DRIVER_FLAG_REPORTED);
        CHECK_EQ_U64(r.header()->driver_channels_play.load(), 64);
        CHECK_EQ_U64(r.header()->driver_rec_latency_frames.load(), 240);
        CHECK(!sync.Pending());
    }
    // 2. Count change: request once, report "pending" until applied; after
    //    the change: bit 0 clear, persist, notify layout.
    {
        FakeRegion r(128, 32);
        Mapping m;
        CHECK(DescribeMapping(r.base, r.size, &m) == HeaderStatus::Ok);
        SettingsSync sync(DeviceSettings{});
        SettingsSync::Actions a = sync.Tick(r.header(), m, 10 * s);
        CHECK(a.requestChange);
        CHECK(a.desired.play == 128 && a.desired.rec == 32 && a.desired.recLatency == 240);
        CHECK_EQ_U64(r.header()->driver_flags.load(),
            EA_DRIVER_FLAG_REPORTED | EA_DRIVER_FLAG_CHANGE_PENDING);
        CHECK_EQ_U64(r.header()->driver_channels_play.load(), 64);
        CHECK(sync.Pending());
        // Ticks while pending do not request again.
        a = sync.Tick(r.header(), m, 10 * s + s / 2);
        CHECK(!a.requestChange && !a.persist);
        // The HAL performs the change.
        sync.MarkApplied(DeviceSettings{128, 32, 240, 240, 48});
        CHECK(!sync.Pending());
        a = sync.Tick(r.header(), m, 11 * s);
        CHECK(!a.requestChange);
        CHECK(a.persist);
        CHECK(a.notifyLayout);
        CHECK(a.applied == (DeviceSettings{128, 32, 240, 240, 48}));
        CHECK_EQ_U64(r.header()->driver_flags.load(), EA_DRIVER_FLAG_REPORTED);
        CHECK_EQ_U64(r.header()->driver_channels_play.load(), 128);
        CHECK_EQ_U64(r.header()->driver_channels_rec.load(), 32);
        // Persisted once only.
        a = sync.Tick(r.header(), m, 11 * s + s / 2);
        CHECK(!a.requestChange && !a.persist && !a.notifyLayout);

        // 3. Latency-only change: request, then persist without a layout
        //    notification.
        r.header()->rec_latency_frames.store(480);
        a = sync.Tick(r.header(), m, 12 * s);
        CHECK(a.requestChange);
        CHECK_EQ_U64(a.desired.recLatency, 480);
        CHECK_EQ_U64(a.desired.play, 128);
        sync.MarkApplied(a.desired);
        a = sync.Tick(r.header(), m, 12 * s + s / 2);
        CHECK(a.persist && !a.notifyLayout);
        CHECK_EQ_U64(r.header()->driver_rec_latency_frames.load(), 480);

        // 4. The HAL aborts (or never performs) a change: retried on the
        //    first tick 2 s after the request, not before.
        r.header()->play_latency_frames.store(0);
        a = sync.Tick(r.header(), m, 20 * s);
        CHECK(a.requestChange);
        CHECK_EQ_U64(a.desired.playLatency, 0);
        a = sync.Tick(r.header(), m, 20 * s + s / 2);
        CHECK(!a.requestChange);
        a = sync.Tick(r.header(), m, 21 * s + s / 2);
        CHECK(!a.requestChange);
        a = sync.Tick(r.header(), m, 22 * s);
        CHECK(a.requestChange);
        CHECK_EQ_U64(r.header()->driver_flags.load(),
            EA_DRIVER_FLAG_REPORTED | EA_DRIVER_FLAG_CHANGE_PENDING);
        sync.MarkApplied(a.desired);
        a = sync.Tick(r.header(), m, 22 * s + s / 2);
        CHECK(a.persist && !a.requestChange);
        CHECK_EQ_U64(r.header()->driver_play_latency_frames.load(), 0);
    }
    // 5. A new region of an engine restarted with other counts: the driver
    //    reports into it right away (old applied values, bit 0 set).
    {
        FakeRegion r1(64, 64);
        FakeRegion r2(2, 2);
        Mapping m1, m2;
        CHECK(DescribeMapping(r1.base, r1.size, &m1) == HeaderStatus::Ok);
        CHECK(DescribeMapping(r2.base, r2.size, &m2) == HeaderStatus::Ok);
        SettingsSync sync(DeviceSettings{});
        CHECK(!sync.Tick(r1.header(), m1, s).requestChange);
        const SettingsSync::Actions a = sync.Tick(r2.header(), m2, 2 * s);
        CHECK(a.requestChange);
        CHECK(a.desired.play == 2 && a.desired.rec == 2);
        CHECK_EQ_U64(r2.header()->driver_flags.load(),
            EA_DRIVER_FLAG_REPORTED | EA_DRIVER_FLAG_CHANGE_PENDING);
        CHECK_EQ_U64(r2.header()->driver_channels_play.load(), 64);
        CHECK_EQ_U64(sync.Applied().play, 64);
    }
}

} // namespace

int main()
{
    TestLayout();
    TestRustVectors();
    TestAnchorMath();
    TestZeroTimestampInvariants();
    TestHostTimebase();
    TestSeqlock();
    TestValidateAndAlive();
    TestStoreMax();
    TestStridedRings();
    // The play and rec ring tests for several region shapes (SPEC 13.7:
    // P = 64 and P = 3, P != R).
    for (const auto& pr : {std::array<uint32_t, 2>{64, 64},
             std::array<uint32_t, 2>{3, 5},
             std::array<uint32_t, 2>{256, 2}}) {
        g_play = pr[0];
        g_rec = pr[1];
        const int before = g_failures;
        TestRings();
        TestPlaybackStaleFrames();
        TestPlaybackWriterStaleTimestamp();
        TestPlaybackWriterNearFutureStaleTimestamp();
        TestPrepareNewMapping();
        TestReadRecord();
        if (g_failures != before) {
            std::fprintf(stderr, "  (failures above with P = %u, R = %u)\n", g_play, g_rec);
        }
    }
    g_play = 64;
    g_rec = 64;
    TestIoChannels();
    TestDeviceToMedia();
    TestDeviceClock();
    TestShmReplyStatus();
    TestSettingsHelpers();
    TestWriteApplied();
    TestPreferredLayout();
    TestSettingsSync();

    if (g_failures) {
        std::fprintf(stderr, "%d of %d checks FAILED\n", g_failures, g_checks);
        return 1;
    }
    std::printf("test_driver_core: all %d checks passed\n", g_checks);
    return 0;
}
