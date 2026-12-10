// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// EtherAudioDevice.hpp - the "EtherAudio" AudioServerPlugIn device
// (docs/SPEC.md §3.1, §3.2, §9) on top of libASPL.

#pragma once

#include "EngineLink.hpp"
#include "Platform.hpp"

#include <aspl/Device.hpp>
#include <aspl/IORequestHandler.hpp>

#include <memory>

namespace etheraudio {

/// Device and stream parameters (SPEC 2, 9).
namespace device_config {
constexpr const char* kName = "EtherAudio";
constexpr const char* kManufacturer = "EtherAudio";
constexpr const char* kDeviceUID = "church.thebarn.etheraudio.device";
constexpr const char* kModelUID = "church.thebarn.etheraudio.model";
constexpr const char* kAppBundleID = "church.thebarn.etheraudio.app";
constexpr const char* kVersion = "0.0.1";
} // namespace device_config

/// Builds the libASPL device parameters: 48 kHz only, 64 channels, zero time
/// stamp period 16384, latency and safety offset 0.
aspl::DeviceParameters MakeDeviceParameters();

/// Builds stream parameters for one direction: 64 channels of packed native
/// float32 at 48 kHz.
aspl::StreamParameters MakeStreamParameters(aspl::Direction dir);

/// The EtherAudio device. It is its own IORequestHandler.
///
/// Threading: libASPL serialises StartIO, StopIO, GetZeroTimeStamp and
/// DoIOOperation with Device::ioMutex_ (see libASPL src/Device.cpp), so the
/// DeviceClock and the last-good anchor below are only touched by one thread
/// at a time and need no further synchronisation. GetZeroTimeStampImpl and
/// the On*() IO callbacks run on the HAL real-time IO thread: they must not
/// allocate, lock, log or block.
class EtherAudioDevice final
    : public aspl::Device
    , public aspl::IORequestHandler
{
public:
    EtherAudioDevice(std::shared_ptr<const aspl::Context> context,
        const aspl::DeviceParameters& params,
        std::shared_ptr<EngineLink> link,
        const HostClock& clock);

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
    /// Reads the engine clock from the current mapping (seqlock, at most
    /// EA_SEQLOCK_RT_MAX_RETRIES retries, falling back to the last good copy).
    /// RT-safe.
    EngineClockObservation ObserveEngine(uint64_t nowNs) noexcept;

    /// The mapping to use for ring IO in this cycle, or nullptr if the device
    /// clock is not following this mapping's live engine. Also refreshes
    /// driver_heartbeat_ns. RT-safe.
    const Mapping* IoMapping(uint64_t nowNs) noexcept;

    const std::shared_ptr<EngineLink> link_;
    const HostClock clock_;

    DeviceClock deviceClock_;
    ClockAnchor lastGoodAnchor_;
    uint64_t lastGoodInstance_ = 0;
    // DeviceClock::Generation() and mapping of the last playback write, to
    // detect the first write of a new timeline (see WritePlayback).
    uint64_t playGeneration_ = 0;
    const Mapping* playMapping_ = nullptr;
};

} // namespace etheraudio
