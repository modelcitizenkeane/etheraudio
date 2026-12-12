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
#include <aspl/Plugin.hpp>
#include <aspl/Storage.hpp>

#include <CoreAudio/AudioServerPlugIn.h>
#include <CoreFoundation/CoreFoundation.h>

#include <memory>
#include <string>

#ifndef EA_DRIVER_TRACE
#define EA_DRIVER_TRACE 0
#endif

namespace etheraudio {
namespace {

/// Creates the device when the HAL initialises the driver
/// (AudioServerPlugInDriverInterface::Initialize), i.e. once coreaudiod (or
/// the Core Audio driver service) has actually adopted the plug-in. libASPL
/// sets Context::Host before calling OnInitialize, so the plug-in storage is
/// readable here (SPEC 9.1, 9.4).
class InitHandler final : public aspl::DriverRequestHandler
{
public:
    InitHandler(std::shared_ptr<aspl::Context> context,
        std::shared_ptr<aspl::Plugin> plugin,
        std::shared_ptr<aspl::Storage> storage,
        std::shared_ptr<EngineLink> link,
        const HostClock& clock)
        : context_(std::move(context))
        , plugin_(std::move(plugin))
        , storage_(std::move(storage))
        , link_(std::move(link))
        , clock_(clock)
    {
    }

    OSStatus OnInitialize() override
    {
        // The last applied counts and latencies, so the device appears with
        // the right size at boot, before the engine runs, and no format
        // change happens at start-up unless the engine's settings differ.
        const DeviceSettings stored = ReadStoredSettings(*storage_);
        const std::string icon = DeviceIconURL();
        EA_LOG("driver: EtherAudio %{public}s initialised: %u outputs x %u inputs, input latency "
               "%u, output latency %u frames, icon %{public}s",
            device_config::kVersion,
            (unsigned)stored.play,
            (unsigned)stored.rec,
            (unsigned)stored.recLatency,
            (unsigned)stored.playLatency,
            icon.empty() ? "none" : "found");

        device_ = EtherAudioDevice::Create(context_, stored, icon, link_, storage_, clock_);
        // void Plugin::AddDevice(std::shared_ptr<Device> device): libASPL
        // notifies the HAL of the new device list.
        plugin_->AddDevice(device_);
        link_->SetListener(device_);
        link_->Start();
        return kAudioHardwareNoError;
    }

private:
    const std::shared_ptr<aspl::Context> context_;
    const std::shared_ptr<aspl::Plugin> plugin_;
    const std::shared_ptr<aspl::Storage> storage_;
    const std::shared_ptr<EngineLink> link_;
    const HostClock& clock_;
    std::shared_ptr<EtherAudioDevice> device_;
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

    // explicit Storage(std::shared_ptr<Context> context);
    auto storage = std::make_shared<aspl::Storage>(context);
    auto link = std::make_shared<EngineLink>(hostClock);

    aspl::PluginParameters pluginParams;
    pluginParams.Manufacturer = device_config::kManufacturer;
    auto plugin = std::make_shared<aspl::Plugin>(context, pluginParams);

    // explicit Driver(std::shared_ptr<Context> context, std::shared_ptr<Plugin> plugin,
    //     std::shared_ptr<Storage> storage);
    // The device is created in InitHandler::OnInitialize (SPEC 9.1).
    auto driver = std::make_shared<aspl::Driver>(context, plugin, storage);
    driver->SetDriverHandler(
        std::make_shared<InitHandler>(context, plugin, storage, link, hostClock));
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
