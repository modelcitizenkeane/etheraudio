// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// EtherAudioDevice.hpp - the "EtherAudio" AudioServerPlugIn device
// (docs/SPEC.md §3.1, §3.2, §3.4, §9) on top of libASPL.

#pragma once

#include "EngineLink.hpp"
#include "Platform.hpp"

#include <aspl/Device.hpp>
#include <aspl/IORequestHandler.hpp>
#include <aspl/Storage.hpp>
#include <aspl/Stream.hpp>

#include <atomic>
#include <memory>
#include <string>

#ifndef EA_DRIVER_VERSION
#error "EA_DRIVER_VERSION must be defined by the build (CMakeLists.txt)"
#endif

namespace etheraudio {

/// Device and stream parameters (SPEC 2, 9).
namespace device_config {
constexpr const char* kName = "EtherAudio";
constexpr const char* kManufacturer = "EtherAudio";
constexpr const char* kDeviceUID = "church.thebarn.etheraudio.device";
constexpr const char* kModelUID = "church.thebarn.etheraudio.model";
constexpr const char* kAppBundleID = "church.thebarn.etheraudio.app";
constexpr const char* kDriverBundleID = "church.thebarn.etheraudio.driver";
/// The workspace version (Cargo.toml), passed in by CMake.
constexpr const char* kVersion = EA_DRIVER_VERSION;
} // namespace device_config

/// Plug-in storage keys of the applied settings (SPEC 9.4).
namespace storage_keys {
constexpr const char* kChannelsPlay = "ChannelsPlay";
constexpr const char* kChannelsRec = "ChannelsRec";
constexpr const char* kRecLatencyFrames = "RecLatencyFrames";
constexpr const char* kPlayLatencyFrames = "PlayLatencyFrames";
} // namespace storage_keys

/// Reads the stored settings (SPEC 9.4): missing or unreadable keys count as
/// -1 and ClampStored turns them into the defaults. Non-real-time.
DeviceSettings ReadStoredSettings(const aspl::Storage& storage);

/// Writes the applied settings to the plug-in storage (SPEC 9.4). Returns
/// false if any write failed. Non-real-time.
bool WriteStoredSettings(aspl::Storage& storage, const DeviceSettings& s);

/// The absolute file:// URL of DeviceIcon.icns in the driver bundle's
/// Resources, or "" when it is missing (SPEC 9.1, 12.9). Non-real-time.
std::string DeviceIconURL();

/// Builds the libASPL device parameters: 48 kHz only, zero time stamp
/// period 16384, device latency 0, safety offset `s.safetyOffset`,
/// ChannelCount = the output count (a fallback only: the preferred layout is
/// answered per direction), icon URL `iconURL` (SPEC 9.1, 3.4).
aspl::DeviceParameters MakeDeviceParameters(const DeviceSettings& s, const std::string& iconURL);

/// The stream format for `channels` channels: packed native float32 at
/// 48 kHz (SPEC 9.3).
AudioStreamBasicDescription MakeStreamFormat(uint32_t channels);

/// Builds stream parameters for one direction with `channels` channels and
/// stream latency `latency` frames.
aspl::StreamParameters MakeStreamParameters(aspl::Direction dir, uint32_t channels, uint32_t latency);

/// The EtherAudio device. It is its own IORequestHandler and listens to the
/// engine link's connector ticks to keep its channel counts and latencies in
/// step with the engine (SPEC 9.3).
///
/// Threading: libASPL serialises StartIO, StopIO, GetZeroTimeStamp and
/// DoIOOperation with Device::ioMutex_ (see libASPL src/Device.cpp), so the
/// DeviceClock and the last-good anchor below are only touched by one thread
/// at a time and need no further synchronisation. GetZeroTimeStampImpl and
/// the On*() IO callbacks run on the HAL real-time IO thread: they must not
/// allocate, lock, log or block. ioChannelsPlay_/ioChannelsRec_ are written
/// only inside the configuration change function (the HAL has IO stopped
/// then) and read relaxed on the IO thread. OnRegionTick runs on the
/// connector thread; the configuration change function on a HAL thread;
/// SettingsSync guards the state they share.
class EtherAudioDevice final
    : public aspl::Device
    , public aspl::IORequestHandler
    , public EngineLinkListener
{
public:
    /// Creates the device with `initial` settings (counts, latencies, safety
    /// offset) and adds its output and input streams. `storage` receives the
    /// applied settings after each change (may be null in tests).
    static std::shared_ptr<EtherAudioDevice> Create(std::shared_ptr<const aspl::Context> context,
        const DeviceSettings& initial,
        const std::string& iconURL,
        std::shared_ptr<EngineLink> link,
        std::shared_ptr<aspl::Storage> storage,
        const HostClock& clock);

    EtherAudioDevice(std::shared_ptr<const aspl::Context> context,
        const aspl::DeviceParameters& params,
        const DeviceSettings& initial,
        std::shared_ptr<EngineLink> link,
        std::shared_ptr<aspl::Storage> storage,
        const HostClock& clock);

    // EngineLinkListener (connector thread, non-real-time).
    void OnRegionTick(const Mapping& mapping) override;

    // aspl::IORequestHandler (real-time IO thread).

    // virtual void OnReadClientInput(const std::shared_ptr<Client>& client,
    //     const std::shared_ptr<Stream>& stream, Float64 zeroTimestamp,
    //     Float64 timestamp, void* bytes, UInt32 bytesCount);
    // `timestamp` is ioCycleInfo->mInputTime.mSampleTime (device sample time
    // of the first frame); `zeroTimestamp` is libASPL's internal period
    // counter, which is unused because we override GetZeroTimeStampImpl.
    void OnReadClientInput(const std::shared_ptr<aspl::Client>& client,
        const std::shared_ptr<aspl::Stream>& stream,
        Float64 zeroTimestamp,
        Float64 timestamp,
        void* bytes,
        UInt32 bytesCount) override;

    // virtual void OnWriteMixedOutput(const std::shared_ptr<Stream>& stream,
    //     Float64 zeroTimestamp, Float64 timestamp, const void* bytes,
    //     UInt32 bytesCount);
    // `timestamp` is ioCycleInfo->mOutputTime.mSampleTime. Called once per
    // cycle with the mix of all clients (DeviceParameters::EnableMixing).
    void OnWriteMixedOutput(const std::shared_ptr<aspl::Stream>& stream,
        Float64 zeroTimestamp,
        Float64 timestamp,
        const void* bytes,
        UInt32 bytesCount) override;

    // aspl::Object property access (HAL non-real-time threads). Overridden
    // only for kAudioDevicePropertyPreferredChannelLayout and
    // kAudioDevicePropertyPreferredChannelsForStereo, which libASPL answers
    // with one value for both scopes; EtherAudio answers them per direction
    // (SPEC 9.3). Everything else goes to aspl::Device.
    OSStatus GetPropertyDataSize(AudioObjectID objectID,
        pid_t clientPID,
        const AudioObjectPropertyAddress* address,
        UInt32 qualifierDataSize,
        const void* qualifierData,
        UInt32* outDataSize) const override;

    OSStatus GetPropertyData(AudioObjectID objectID,
        pid_t clientPID,
        const AudioObjectPropertyAddress* address,
        UInt32 qualifierDataSize,
        const void* qualifierData,
        UInt32 inDataSize,
        UInt32* outDataSize,
        void* outData) const override;

protected:
    // aspl::Device hooks.

    // virtual OSStatus StartIOImpl(UInt32 clientID, UInt32 startCount);
    // startCount is the value before it is incremented (0 = first start).
    OSStatus StartIOImpl(UInt32 clientID, UInt32 startCount) override;

    // virtual OSStatus StopIOImpl(UInt32 clientID, UInt32 startCount);
    // startCount is the value after it is decremented (0 = last stop).
    OSStatus StopIOImpl(UInt32 clientID, UInt32 startCount) override;

    // virtual OSStatus GetZeroTimeStampImpl(UInt32 clientID,
    //     Float64* outSampleTime, UInt64* outHostTime, UInt64* outSeed);
    OSStatus GetZeroTimeStampImpl(UInt32 clientID,
        Float64* outSampleTime,
        UInt64* outHostTime,
        UInt64* outSeed) override;

private:
    /// Asks the HAL for one configuration change that applies `desired`
    /// (SPEC 9.3). Connector thread.
    void RequestSettings(const DeviceSettings& desired);

    /// The configuration change itself: runs inside the HAL's
    /// PerformDeviceConfigurationChange (or in place before the device is
    /// published), where libASPL applies the nested *Async setters in place.
    void ApplySettings(const DeviceSettings& desired);

    /// Applies one stream's format and latency (inside ApplySettings).
    void ApplyStream(aspl::Stream& stream, uint32_t channels, uint32_t latency);

    /// Channel count of the current stream format of the direction named by
    /// a property scope, or 0 for other scopes.
    uint32_t ChannelsForScope(AudioObjectPropertyScope scope) const noexcept;

    /// Reads the engine clock from the current mapping (seqlock, at most
    /// EA_SEQLOCK_RT_MAX_RETRIES retries, falling back to the last good copy).
    /// RT-safe.
    EngineClockObservation ObserveEngine(uint64_t nowNs) noexcept;

    /// The mapping to use for ring IO in this cycle, or nullptr if the device
    /// clock is not following this mapping's live engine. Also refreshes
    /// driver_heartbeat_ns. RT-safe.
    const Mapping* IoMapping(uint64_t nowNs) noexcept;

    const std::shared_ptr<EngineLink> link_;
    const std::shared_ptr<aspl::Storage> storage_;
    const HostClock clock_;

    // Streams, set once by Create() before the device is published.
    std::shared_ptr<aspl::Stream> outputStream_;
    std::shared_ptr<aspl::Stream> inputStream_;

    // Channel counts of the current Core Audio stream formats (SPEC 9.2).
    std::atomic<uint32_t> ioChannelsPlay_;
    std::atomic<uint32_t> ioChannelsRec_;

    // Applied settings and the connector's decisions (SPEC 9.3).
    SettingsSync settings_;

    DeviceClock deviceClock_;
    ClockAnchor lastGoodAnchor_;
    uint64_t lastGoodInstance_ = 0;
    // Playback path state (new play timeline detection, implausible write
    // filter; see PlaybackWriter in DriverCore.hpp).
    PlaybackWriter player_;
};

} // namespace etheraudio
