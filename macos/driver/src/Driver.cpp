// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Driver.cpp - CFPlugIn entry point and object graph of EtherAudio.driver.
//
// Info.plist maps the factory UUID EA_DRIVER_FACTORY_UUID to the function
// EtherAudio_Create below, registered for kAudioServerPlugInTypeUUID
// (443ABAB8-E7B3-491A-B985-BEB9187030DB).

#include "EngineLink.hpp"
#include "EtherAudioDevice.hpp"
#include "Platform.hpp"

#include <aspl/Driver.hpp>
#include <aspl/DriverRequestHandler.hpp>

#include <CoreAudio/AudioServerPlugIn.h>
#include <CoreFoundation/CoreFoundation.h>

#include <memory>

#ifndef EA_DRIVER_TRACE
#define EA_DRIVER_TRACE 0
#endif

namespace etheraudio {
namespace {

/// Starts the engine connector when the HAL initialises the driver
/// (AudioServerPlugInDriverInterface::Initialize), i.e. once coreaudiod (or
/// the Core Audio driver service) has actually adopted the plug-in.
class InitHandler final : public aspl::DriverRequestHandler
{
public:
    explicit InitHandler(std::shared_ptr<EngineLink> link)
        : link_(std::move(link))
    {
    }

    OSStatus OnInitialize() override
    {
        EA_LOG("driver: EtherAudio %{public}s initialised", device_config::kVersion);
        link_->Start();
        return kAudioHardwareNoError;
    }

private:
    std::shared_ptr<EngineLink> link_;
};

std::shared_ptr<aspl::Driver> CreateDriver()
{
    // libASPL's default tracer logs every property access to syslog; keep it
    // silent unless the driver was built with -DEA_DRIVER_TRACE=ON.
    auto tracer = std::make_shared<aspl::Tracer>(
        EA_DRIVER_TRACE ? aspl::Tracer::Mode::Syslog : aspl::Tracer::Mode::Noop);
    auto context = std::make_shared<aspl::Context>(tracer);

    // Host clock (mach_timebase_info) is captured once here, off the IO path.
    static const HostClock hostClock;

    auto link = std::make_shared<EngineLink>(hostClock);

    auto device = std::make_shared<EtherAudioDevice>(context, MakeDeviceParameters(), link, hostClock);
    // Plain streams, no volume/mute controls in 0.0.1 (SPEC 9).
    device->AddStreamAsync(MakeStreamParameters(aspl::Direction::Output));
    device->AddStreamAsync(MakeStreamParameters(aspl::Direction::Input));

    aspl::PluginParameters pluginParams;
    pluginParams.Manufacturer = device_config::kManufacturer;
    auto plugin = std::make_shared<aspl::Plugin>(context, pluginParams);
    plugin->AddDevice(device);

    auto driver = std::make_shared<aspl::Driver>(context, plugin);
    driver->SetDriverHandler(std::make_shared<InitHandler>(link));
    return driver;
}

} // namespace
} // namespace etheraudio

/// CFPlugIn factory (CFPlugInFactoryFunction):
///   typedef void* (*CFPlugInFactoryFunction)(CFAllocatorRef allocator, CFUUIDRef typeUUID);
/// Returns an AudioServerPlugInDriverRef for kAudioServerPlugInTypeUUID and
/// NULL for any other type. The driver object lives for the whole process.
extern "C" __attribute__((visibility("default"))) void* EtherAudio_Create(
    CFAllocatorRef /*allocator*/,
    CFUUIDRef typeUUID)
{
    if (!typeUUID || !CFEqual(typeUUID, kAudioServerPlugInTypeUUID)) {
        return nullptr;
    }
    static std::shared_ptr<aspl::Driver> driver = etheraudio::CreateDriver();
    return driver->GetReference();
}
