// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

#include "EtherAudioDevice.hpp"

#include <CoreAudio/AudioServerPlugIn.h>
#include <CoreFoundation/CoreFoundation.h>

#include <cstddef>
#include <cstring>
#include <vector>

namespace etheraudio {

// The Core Audio constants DriverCore.hpp mirrors for its Linux-tested
// helpers (CoreAudioBaseTypes.h).
static_assert(kAudioChannelLabel_Left == kChannelLabelLeft, "kAudioChannelLabel_Left");
static_assert(kAudioChannelLabel_Right == kChannelLabelRight, "kAudioChannelLabel_Right");
static_assert(kAudioChannelLabel_Mono == kChannelLabelMono, "kAudioChannelLabel_Mono");
static_assert(kAudioChannelLabel_Discrete_0 == kChannelLabelDiscrete0, "kAudioChannelLabel_Discrete_0");
static_assert(sizeof(Float32) == kBytesPerSample, "float32 samples");

// ---------------------------------------------------------------------------
// Parameters, storage, icon
// ---------------------------------------------------------------------------

DeviceSettings ReadStoredSettings(const aspl::Storage& storage)
{
    // std::pair<SInt64, bool> Storage::ReadInt(std::string key) const;
    const auto read = [&storage](const char* key) -> int64_t {
        const std::pair<SInt64, bool> r = storage.ReadInt(key);
        return r.second ? int64_t(r.first) : -1;
    };
    return ClampStored(read(storage_keys::kChannelsPlay),
        read(storage_keys::kChannelsRec),
        read(storage_keys::kRecLatencyFrames),
        read(storage_keys::kPlayLatencyFrames));
}

bool WriteStoredSettings(aspl::Storage& storage, const DeviceSettings& s)
{
    // bool Storage::WriteInt(std::string key, SInt64 value);
    bool ok = storage.WriteInt(storage_keys::kChannelsPlay, SInt64(s.play));
    ok = storage.WriteInt(storage_keys::kChannelsRec, SInt64(s.rec)) && ok;
    ok = storage.WriteInt(storage_keys::kRecLatencyFrames, SInt64(s.recLatency)) && ok;
    ok = storage.WriteInt(storage_keys::kPlayLatencyFrames, SInt64(s.playLatency)) && ok;
    return ok;
}

std::string DeviceIconURL()
{
    std::string result;
    // Get rule: the bundle is not owned by us.
    CFBundleRef bundle =
        CFBundleGetBundleWithIdentifier(CFSTR("church.thebarn.etheraudio.driver"));
    if (!bundle) {
        return result;
    }
    // The resource URL can be relative to the bundle URL; libASPL turns the
    // string back into a CFURL with CFURLCreateWithBytes, so it must be a
    // full file:// URL.
    CFURLRef relative = CFBundleCopyResourceURL(bundle, CFSTR("DeviceIcon"), CFSTR("icns"), nullptr);
    if (!relative) {
        return result;
    }
    CFURLRef absolute = CFURLCopyAbsoluteURL(relative);
    CFRelease(relative);
    if (!absolute) {
        return result;
    }
    CFStringRef str = CFURLGetString(absolute); // Get rule
    if (str) {
        const CFIndex max =
            CFStringGetMaximumSizeForEncoding(CFStringGetLength(str), kCFStringEncodingUTF8) + 1;
        std::vector<char> buf(size_t(max), '\0');
        if (CFStringGetCString(str, buf.data(), max, kCFStringEncodingUTF8)) {
            result = buf.data();
        }
    }
    CFRelease(absolute);
    return result;
}

aspl::DeviceParameters MakeDeviceParameters(const DeviceSettings& s, const std::string& iconURL)
{
    aspl::DeviceParameters p;
    p.Name = device_config::kName;
    p.Manufacturer = device_config::kManufacturer;
    p.DeviceUID = device_config::kDeviceUID;
    p.ModelUID = device_config::kModelUID;
    p.FirmwareVersion = device_config::kVersion;
    p.ConfigurationApplicationBundleID = device_config::kAppBundleID;
    p.IconURL = iconURL;
    p.CanBeDefault = true;
    p.CanBeDefaultForSystemSounds = true;
    p.SampleRate = EA_SAMPLE_RATE;
    // Only a fallback: the preferred layout and stereo pair are answered per
    // direction (GetPropertyData below).
    p.ChannelCount = s.play;
    // SPEC 3.4: device latency 0 (per-direction values are stream
    // latencies), safety offset 48 frames (one value for both scopes).
    p.Latency = 0;
    p.SafetyOffset = s.safetyOffset;
    p.ZeroTimeStampPeriod = EA_ZERO_TS_PERIOD;
    p.ClockIsStable = true;
    p.ClockAlgorithm = kAudioDeviceClockAlgorithmSimpleIIR;
    p.ClockDomain = 0;
    // One OnWriteMixedOutput call per cycle with the mix of all clients.
    p.EnableMixing = true;
    p.EnableRealtimeTracing = false;
    return p;
}

AudioStreamBasicDescription MakeStreamFormat(uint32_t channels)
{
    AudioStreamBasicDescription f{};
    f.mSampleRate = EA_SAMPLE_RATE;
    f.mFormatID = kAudioFormatLinearPCM;
    f.mFormatFlags = kAudioFormatFlagIsFloat | kAudioFormatFlagsNativeEndian |
                     kAudioFormatFlagIsPacked;
    f.mBitsPerChannel = 32;
    f.mChannelsPerFrame = channels;
    f.mBytesPerFrame = channels * kBytesPerSample;
    f.mFramesPerPacket = 1;
    f.mBytesPerPacket = channels * kBytesPerSample;
    return f;
}

aspl::StreamParameters MakeStreamParameters(aspl::Direction dir, uint32_t channels, uint32_t latency)
{
    aspl::StreamParameters p;
    p.Direction = dir;
    p.StartingChannel = 1;
    p.Latency = latency;
    p.Format = MakeStreamFormat(channels);
    return p;
}

// ---------------------------------------------------------------------------
// Construction
// ---------------------------------------------------------------------------

std::shared_ptr<EtherAudioDevice> EtherAudioDevice::Create(
    std::shared_ptr<const aspl::Context> context,
    const DeviceSettings& initial,
    const std::string& iconURL,
    std::shared_ptr<EngineLink> link,
    std::shared_ptr<aspl::Storage> storage,
    const HostClock& clock)
{
    auto device = std::make_shared<EtherAudioDevice>(context,
        MakeDeviceParameters(initial, iconURL),
        initial,
        std::move(link),
        std::move(storage),
        clock);
    // std::shared_ptr<Stream> Device::AddStreamAsync(const StreamParameters& params);
    // Plain streams, no volume/mute controls (SPEC 9.1). The device is not
    // published yet, so these apply in place.
    device->outputStream_ = device->AddStreamAsync(
        MakeStreamParameters(aspl::Direction::Output, initial.play, initial.playLatency));
    device->inputStream_ = device->AddStreamAsync(
        MakeStreamParameters(aspl::Direction::Input, initial.rec, initial.recLatency));
    return device;
}

EtherAudioDevice::EtherAudioDevice(std::shared_ptr<const aspl::Context> context,
    const aspl::DeviceParameters& params,
    const DeviceSettings& initial,
    std::shared_ptr<EngineLink> link,
    std::shared_ptr<aspl::Storage> storage,
    const HostClock& clock)
    : aspl::Device(std::move(context), params)
    , link_(std::move(link))
    , storage_(std::move(storage))
    , clock_(clock)
    , ioChannelsPlay_(initial.play)
    , ioChannelsRec_(initial.rec)
    , settings_(initial)
{
    // void Device::SetIOHandler(IORequestHandler* handler): raw pointer
    // overload; we outlive our own registration.
    SetIOHandler(static_cast<aspl::IORequestHandler*>(this));
}

// ---------------------------------------------------------------------------
// Settings (connector thread and HAL configuration change; SPEC 9.3)
// ---------------------------------------------------------------------------

void EtherAudioDevice::OnRegionTick(const Mapping& mapping)
{
    const SettingsSync::Actions a = settings_.Tick(mapping.Header(), mapping, clock_.NowNs());
    if (a.requestChange) {
        EA_LOG("device: requesting %u outputs x %u inputs, input latency %u, output latency %u, "
               "safety offset %u frames (now %u x %u)",
            (unsigned)a.desired.play,
            (unsigned)a.desired.rec,
            (unsigned)a.desired.recLatency,
            (unsigned)a.desired.playLatency,
            (unsigned)a.desired.safetyOffset,
            (unsigned)a.applied.play,
            (unsigned)a.applied.rec);
        RequestSettings(a.desired);
    }
    if (a.persist && storage_ && !WriteStoredSettings(*storage_, a.applied)) {
        EA_LOG_ERROR("device: could not save the device settings in the plug-in storage");
    }
    if (a.notifyLayout) {
        // void Object::NotifyPropertiesChanged(std::vector<AudioObjectPropertySelector>
        //     selectors, AudioObjectPropertyScope scope, AudioObjectPropertyElement element);
        for (const AudioObjectPropertyScope scope :
            {kAudioObjectPropertyScopeInput, kAudioObjectPropertyScopeOutput}) {
            NotifyPropertiesChanged({kAudioDevicePropertyPreferredChannelLayout,
                                        kAudioDevicePropertyPreferredChannelsForStereo},
                scope);
        }
    }
}

void EtherAudioDevice::RequestSettings(const DeviceSettings& desired)
{
    // virtual void Device::RequestConfigurationChange(std::function<void()> func);
    // The HAL calls PerformDeviceConfigurationChange later (with IO stopped)
    // and libASPL runs the function there; the device lives for the whole
    // process, so capturing `this` is safe.
    RequestConfigurationChange([this, desired]() { ApplySettings(desired); });
}

void EtherAudioDevice::ApplyStream(aspl::Stream& stream, uint32_t channels, uint32_t latency)
{
    const AudioStreamBasicDescription fmt = MakeStreamFormat(channels);
    AudioStreamRangedDescription ranged{};
    ranged.mFormat = fmt;
    ranged.mSampleRateRange.mMinimum = EA_SAMPLE_RATE;
    ranged.mSampleRateRange.mMaximum = EA_SAMPLE_RATE;
    // Nested *Async setters apply in place inside the configuration change.
    // The available formats first, so the format setters pass
    // CheckPhysicalFormat / CheckVirtualFormat.
    OSStatus st = stream.SetAvailablePhysicalFormatsAsync({ranged});
    if (st == kAudioHardwareNoError) {
        st = stream.SetAvailableVirtualFormatsAsync({ranged});
    }
    if (st == kAudioHardwareNoError) {
        st = stream.SetPhysicalFormatAsync(fmt);
    }
    if (st == kAudioHardwareNoError) {
        st = stream.SetVirtualFormatAsync(fmt);
    }
    if (st == kAudioHardwareNoError) {
        st = stream.SetLatencyAsync(latency);
    }
    if (st != kAudioHardwareNoError) {
        EA_LOG_ERROR("device: stream update to %u channels, latency %u failed: %d",
            (unsigned)channels,
            (unsigned)latency,
            (int)st);
    }
}

void EtherAudioDevice::ApplySettings(const DeviceSettings& desired)
{
    ApplyStream(*outputStream_, desired.play, desired.playLatency);
    ApplyStream(*inputStream_, desired.rec, desired.recLatency);
    const OSStatus st = SetSafetyOffsetAsync(desired.safetyOffset);
    if (st != kAudioHardwareNoError) {
        EA_LOG_ERROR("device: safety offset update failed: %d", (int)st);
    }

    // What the device now has. The IO paths use the stream formats' real
    // channel counts (the HAL sizes its buffers by them).
    DeviceSettings actual;
    actual.play = outputStream_->GetVirtualFormat().mChannelsPerFrame;
    actual.rec = inputStream_->GetVirtualFormat().mChannelsPerFrame;
    actual.playLatency = outputStream_->GetLatency();
    actual.recLatency = inputStream_->GetLatency();
    actual.safetyOffset = GetSafetyOffset();
    // IO is stopped while the HAL performs the change (SPEC 9.2).
    ioChannelsPlay_.store(actual.play, std::memory_order_relaxed);
    ioChannelsRec_.store(actual.rec, std::memory_order_relaxed);

    if (actual == desired) {
        settings_.MarkApplied(actual);
        EA_LOG("device: now %u outputs x %u inputs, input latency %u, output latency %u, "
               "safety offset %u frames",
            (unsigned)actual.play,
            (unsigned)actual.rec,
            (unsigned)actual.recLatency,
            (unsigned)actual.playLatency,
            (unsigned)actual.safetyOffset);
    } else {
        // Left pending: the connector retries after SettingsSync::kRetryAfterNs.
        EA_LOG_ERROR("device: configuration change incomplete (%u x %u, latencies %u/%u); "
                     "will retry",
            (unsigned)actual.play,
            (unsigned)actual.rec,
            (unsigned)actual.recLatency,
            (unsigned)actual.playLatency);
    }
}

// ---------------------------------------------------------------------------
// Per-direction preferred layout and stereo pair (SPEC 9.3)
// ---------------------------------------------------------------------------

namespace {

bool IsPerScopeSelector(const AudioObjectPropertyAddress* address) noexcept
{
    return address &&
           (address->mSelector == kAudioDevicePropertyPreferredChannelLayout ||
               address->mSelector == kAudioDevicePropertyPreferredChannelsForStereo) &&
           (address->mScope == kAudioObjectPropertyScopeInput ||
               address->mScope == kAudioObjectPropertyScopeOutput);
}

/// Bytes of an AudioChannelLayout with n channel descriptions.
UInt32 LayoutSize(uint32_t n) noexcept
{
    return UInt32(offsetof(AudioChannelLayout, mChannelDescriptions) +
                  size_t(n) * sizeof(AudioChannelDescription));
}

} // namespace

uint32_t EtherAudioDevice::ChannelsForScope(AudioObjectPropertyScope scope) const noexcept
{
    if (scope == kAudioObjectPropertyScopeOutput) {
        return ioChannelsPlay_.load(std::memory_order_relaxed);
    }
    if (scope == kAudioObjectPropertyScopeInput) {
        return ioChannelsRec_.load(std::memory_order_relaxed);
    }
    return 0;
}

OSStatus EtherAudioDevice::GetPropertyDataSize(AudioObjectID objectID,
    pid_t clientPID,
    const AudioObjectPropertyAddress* address,
    UInt32 qualifierDataSize,
    const void* qualifierData,
    UInt32* outDataSize) const
{
    if (!IsPerScopeSelector(address)) {
        return aspl::Device::GetPropertyDataSize(
            objectID, clientPID, address, qualifierDataSize, qualifierData, outDataSize);
    }
    if (!outDataSize) {
        return kAudioHardwareIllegalOperationError;
    }
    const uint32_t n = ChannelsForScope(address->mScope);
    *outDataSize = address->mSelector == kAudioDevicePropertyPreferredChannelLayout
                       ? LayoutSize(n)
                       : UInt32(2 * sizeof(UInt32));
    return kAudioHardwareNoError;
}

OSStatus EtherAudioDevice::GetPropertyData(AudioObjectID objectID,
    pid_t clientPID,
    const AudioObjectPropertyAddress* address,
    UInt32 qualifierDataSize,
    const void* qualifierData,
    UInt32 inDataSize,
    UInt32* outDataSize,
    void* outData) const
{
    if (!IsPerScopeSelector(address)) {
        return aspl::Device::GetPropertyData(objectID,
            clientPID,
            address,
            qualifierDataSize,
            qualifierData,
            inDataSize,
            outDataSize,
            outData);
    }
    if (!outDataSize || !outData) {
        return kAudioHardwareIllegalOperationError;
    }
    const uint32_t n = ChannelsForScope(address->mScope);

    if (address->mSelector == kAudioDevicePropertyPreferredChannelsForStereo) {
        const std::array<uint32_t, 2> pair = PreferredStereoPair(n);
        const UInt32 values[2] = {pair[0], pair[1]};
        if (inDataSize < sizeof(values)) {
            return kAudioHardwareBadPropertySizeError;
        }
        std::memcpy(outData, values, sizeof(values));
        *outDataSize = UInt32(sizeof(values));
        return kAudioHardwareNoError;
    }

    // kAudioDevicePropertyPreferredChannelLayout: an AudioChannelLayout with
    // kAudioChannelLayoutTag_UseChannelDescriptions and n descriptions.
    const UInt32 size = LayoutSize(n);
    if (inDataSize < size) {
        return kAudioHardwareBadPropertySizeError;
    }
    AudioChannelLayout head{};
    head.mChannelLayoutTag = kAudioChannelLayoutTag_UseChannelDescriptions;
    head.mChannelBitmap = 0;
    head.mNumberChannelDescriptions = n;
    auto* out = static_cast<uint8_t*>(outData);
    std::memcpy(out, &head, offsetof(AudioChannelLayout, mChannelDescriptions));
    const std::vector<uint32_t> labels = PreferredChannelLabels(n);
    for (uint32_t i = 0; i < n; i++) {
        AudioChannelDescription d{};
        d.mChannelLabel = labels[i];
        d.mChannelFlags = 0;
        d.mCoordinates[0] = 0;
        d.mCoordinates[1] = 0;
        d.mCoordinates[2] = 0;
        std::memcpy(out + offsetof(AudioChannelLayout, mChannelDescriptions) +
                        size_t(i) * sizeof(AudioChannelDescription),
            &d,
            sizeof(d));
    }
    *outDataSize = size;
    return kAudioHardwareNoError;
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
        EA_LOG("device: IO started (%{public}s, origin %llu, %u outputs x %u inputs)",
            deviceClock_.EngineLive() ? "engine clock" : "free-run, engine absent",
            (unsigned long long)deviceClock_.Origin(),
            (unsigned)ioChannelsPlay_.load(std::memory_order_relaxed),
            (unsigned)ioChannelsRec_.load(std::memory_order_relaxed));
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
    // SPEC 3.1: write frames for device time T at media time T + origin and
    // publish play_written_until = max(...) (release, then a release fence:
    // PublishPlayWrittenUntil, needed by the engine lap check on arm64).
    // The first write of a new device timeline (StartIO, new origin after a
    // clock step, new mapping) begins a new play timeline tagged with the
    // clock epoch, which takes every older frame out of the engine's window
    // without touching the ring; so do gaps WritePlayback cannot fill
    // cheaply. A write whose media time is far from the engine's M(now) (a
    // cycle still timed on the previous device timeline) is dropped instead
    // of starting a play timeline in the far past or future
    // (PlaybackWriter::Write). SPEC 9.2: the output is discarded when there
    // is no usable mapping (engine absent, SPEC 3.2) or the region's play
    // channel count differs from the output stream's (device being
    // reconfigured). No large memset happens here.
    IoWriteOutput(player_,
        IoMapping(now),
        ioChannelsPlay_.load(std::memory_order_relaxed),
        deviceClock_,
        now,
        timestamp,
        bytes,
        bytesCount);
}

void EtherAudioDevice::OnReadClientInput(const std::shared_ptr<aspl::Client>& /*client*/,
    const std::shared_ptr<aspl::Stream>& /*stream*/,
    Float64 /*zeroTimestamp*/,
    Float64 timestamp,
    void* bytes,
    UInt32 bytesCount)
{
    const uint64_t now = clock_.NowNs();
    // Silence when the engine is absent (SPEC 3.2) or the region's rec
    // channel count differs from the input stream's (SPEC 9.2).
    IoReadInput(IoMapping(now),
        ioChannelsRec_.load(std::memory_order_relaxed),
        deviceClock_,
        timestamp,
        bytes,
        bytesCount);
}

} // namespace etheraudio
