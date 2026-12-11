// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

#include "EtherAudioDevice.hpp"

#include <CoreAudio/AudioServerPlugIn.h>

#include <cstring>

namespace etheraudio {

aspl::DeviceParameters MakeDeviceParameters()
{
    aspl::DeviceParameters p;
    p.Name = device_config::kName;
    p.Manufacturer = device_config::kManufacturer;
    p.DeviceUID = device_config::kDeviceUID;
    p.ModelUID = device_config::kModelUID;
    p.FirmwareVersion = device_config::kVersion;
    p.ConfigurationApplicationBundleID = device_config::kAppBundleID;
    p.CanBeDefault = true;
    p.CanBeDefaultForSystemSounds = true;
    p.SampleRate = EA_SAMPLE_RATE;
    p.ChannelCount = EA_MAX_CHANNELS;
    p.Latency = 0;
    p.SafetyOffset = 0;
    p.ZeroTimeStampPeriod = EA_ZERO_TS_PERIOD;
    p.ClockIsStable = true;
    p.ClockAlgorithm = kAudioDeviceClockAlgorithmSimpleIIR;
    p.ClockDomain = 0;
    // One OnWriteMixedOutput call per cycle with the mix of all clients.
    p.EnableMixing = true;
    p.EnableRealtimeTracing = false;
    return p;
}

aspl::StreamParameters MakeStreamParameters(aspl::Direction dir)
{
    aspl::StreamParameters p;
    p.Direction = dir;
    p.StartingChannel = 1;
    p.Latency = 0;
    AudioStreamBasicDescription f{};
    f.mSampleRate = EA_SAMPLE_RATE;
    f.mFormatID = kAudioFormatLinearPCM;
    f.mFormatFlags = kAudioFormatFlagIsFloat | kAudioFormatFlagsNativeEndian |
                     kAudioFormatFlagIsPacked;
    f.mBitsPerChannel = 32;
    f.mChannelsPerFrame = EA_MAX_CHANNELS;
    f.mBytesPerFrame = kBytesPerFrame;
    f.mFramesPerPacket = 1;
    f.mBytesPerPacket = kBytesPerFrame;
    p.Format = f;
    return p;
}

EtherAudioDevice::EtherAudioDevice(std::shared_ptr<const aspl::Context> context,
    const aspl::DeviceParameters& params,
    std::shared_ptr<EngineLink> link,
    const HostClock& clock)
    : aspl::Device(std::move(context), params)
    , link_(std::move(link))
    , clock_(clock)
{
    // void Device::SetIOHandler(IORequestHandler* handler): raw pointer
    // overload; we outlive our own registration.
    SetIOHandler(static_cast<aspl::IORequestHandler*>(this));
}

// ---------------------------------------------------------------------------
// Control thread
// ---------------------------------------------------------------------------

OSStatus EtherAudioDevice::StartIOImpl(UInt32 clientID, UInt32 startCount)
{
    // Default implementation: ControlRequestHandler::OnStartIO() on the first
    // start, and resets libASPL's own (unused) zero time stamp state.
    const OSStatus status = aspl::Device::StartIOImpl(clientID, startCount);
    if (status != kAudioHardwareNoError) {
        return status;
    }
    if (startCount == 0) {
        link_->OnStartIO();
        // SPEC 3.2: origin = media time at first StartIO rounded down to a
        // multiple of the zero time stamp period.
        deviceClock_.Reset();
        // The first playback write after StartIO always starts a new
        // timeline (Reset() already makes the next Update() bump the
        // generation; this makes it explicit). Device::StartIO holds
        // ioMutex_, so no IO cycle runs concurrently.
        player_.Reset();
        const uint64_t now = clock_.NowNs();
        deviceClock_.Update(now, ObserveEngine(now));
        EA_LOG("device: IO started (%{public}s, origin %llu)",
            deviceClock_.EngineLive() ? "engine clock" : "free-run, engine absent",
            (unsigned long long)deviceClock_.Origin());
    }
    return kAudioHardwareNoError;
}

OSStatus EtherAudioDevice::StopIOImpl(UInt32 clientID, UInt32 startCount)
{
    const OSStatus status = aspl::Device::StopIOImpl(clientID, startCount);
    if (startCount == 0) {
        link_->OnStopIO();
        EA_LOG("device: IO stopped");
    }
    return status;
}

// ---------------------------------------------------------------------------
// Real-time IO thread: no allocation, no locks, no logging, no blocking.
// ---------------------------------------------------------------------------

EngineClockObservation EtherAudioDevice::ObserveEngine(uint64_t nowNs) noexcept
{
    EngineClockObservation obs;
    const Mapping* m = link_->Current();
    if (!m) {
        return obs;
    }
    const ea_shm_header_t* h = m->Header();
    if (!EngineAlive(h, nowNs)) {
        return obs;
    }
    ClockAnchor a;
    if (ReadClock(h, EA_SEQLOCK_RT_MAX_RETRIES, &a)) {
        lastGoodAnchor_ = a;
        lastGoodInstance_ = m->instance;
    } else if (lastGoodInstance_ != m->instance || !lastGoodAnchor_.IsValid()) {
        // No consistent snapshot and no previous copy for this engine.
        return obs;
    }
    obs.live = true;
    obs.instance = m->instance;
    obs.anchor = lastGoodAnchor_;
    return obs;
}

OSStatus EtherAudioDevice::GetZeroTimeStampImpl(UInt32 /*clientID*/,
    Float64* outSampleTime,
    UInt64* outHostTime,
    UInt64* outSeed)
{
    const uint64_t now = clock_.NowNs();
    const ZeroTimeStamp z = deviceClock_.Update(now, ObserveEngine(now));
    *outSampleTime = z.sampleTime;
    *outHostTime = clock_.Timebase().NsToTicks(z.hostNs);
    *outSeed = z.seed;
    return kAudioHardwareNoError;
}

const Mapping* EtherAudioDevice::IoMapping(uint64_t nowNs) noexcept
{
    const Mapping* m = link_->Current();
    if (!m) {
        return nullptr;
    }
    ea_shm_header_t* h = m->Header();
    h->driver_heartbeat_ns.store(nowNs, std::memory_order_release);
    // Only use the rings if the device clock (last zero time stamp) follows
    // this region's live engine; otherwise device time has no meaning in
    // this region's media time.
    if (!deviceClock_.EngineLive() || deviceClock_.Instance() != m->instance ||
        !EngineAlive(h, nowNs)) {
        return nullptr;
    }
    return m;
}

void EtherAudioDevice::OnWriteMixedOutput(const std::shared_ptr<aspl::Stream>& /*stream*/,
    Float64 /*zeroTimestamp*/,
    Float64 timestamp,
    const void* bytes,
    UInt32 bytesCount)
{
    const uint64_t now = clock_.NowNs();
    const Mapping* m = IoMapping(now);
    if (!m) {
        return; // engine absent: discard output (SPEC 3.2)
    }
    // SPEC 3.1: write frames for device time T at media time T + origin and
    // publish play_written_until = max(...) (release, then a release fence:
    // PublishPlayWrittenUntil, needed by the engine lap check on arm64).
    // The first write of a new device timeline (StartIO, new origin after a clock step, new
    // mapping) begins a new play timeline tagged with the clock epoch, which
    // takes every older frame out of the engine's window without touching
    // the ring; so do gaps WritePlayback cannot fill cheaply. A write whose
    // media time is far from the engine's M(now) (a cycle still timed on
    // the previous device timeline) is dropped instead of starting a play
    // timeline in the far past or future (PlaybackWriter::Write). No large
    // memset happens here.
    player_.Write(m->base,
        m,
        deviceClock_,
        now,
        timestamp,
        static_cast<const float*>(bytes),
        bytesCount / kBytesPerFrame);
}

void EtherAudioDevice::OnReadClientInput(const std::shared_ptr<aspl::Client>& /*client*/,
    const std::shared_ptr<aspl::Stream>& /*stream*/,
    Float64 /*zeroTimestamp*/,
    Float64 timestamp,
    void* bytes,
    UInt32 bytesCount)
{
    const uint64_t now = clock_.NowNs();
    const Mapping* m = IoMapping(now);
    uint64_t media = 0;
    const uint32_t frames = bytesCount / kBytesPerFrame;
    if (!m || !DeviceToMedia(deviceClock_.Origin(), timestamp, &media)) {
        std::memset(bytes, 0, bytesCount); // engine absent: silence (SPEC 3.2)
        return;
    }
    ReadRecord(m->base, media, static_cast<float*>(bytes), frames);
    // Zero any trailing partial frame (never expected: whole frames only).
    const UInt32 used = frames * kBytesPerFrame;
    if (used < bytesCount) {
        std::memset(static_cast<uint8_t*>(bytes) + used, 0, bytesCount - used);
    }
}

} // namespace etheraudio
