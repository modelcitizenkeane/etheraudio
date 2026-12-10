// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Platform.hpp - macOS host clock and logging for the driver.

#pragma once

#include "DriverCore.hpp"

#include <mach/mach_time.h>
#include <os/log.h>

namespace etheraudio {

/// Logging subsystem; see docs/BUILDING-macOS.md for `log stream` usage.
constexpr const char* kLogSubsystem = "church.thebarn.etheraudio.driver";

/// The driver's os_log handle. Thread-safe; never call on the IO thread
/// (os_log may allocate and the first call initialises a function-local
/// static).
inline os_log_t DriverLog()
{
    static os_log_t log = os_log_create(kLogSubsystem, "driver");
    return log;
}

// Logging macros: non-real-time threads only. Format strings must be
// literals; mark strings %{public}s so they are visible in `log stream`.
#define EA_LOG(...) os_log(::etheraudio::DriverLog(), __VA_ARGS__)
#define EA_LOG_INFO(...) os_log_info(::etheraudio::DriverLog(), __VA_ARGS__)
#define EA_LOG_ERROR(...) os_log_error(::etheraudio::DriverLog(), __VA_ARGS__)

/// Host monotonic clock (SPEC 3): mach_absolute_time() ticks, which share the
/// timebase of CLOCK_UPTIME_RAW used by the engine, converted to ns with
/// mach_timebase_info.
class HostClock
{
public:
    /// Queries mach_timebase_info (non-real-time; call once at startup).
    HostClock()
    {
        mach_timebase_info_data_t info{};
        if (mach_timebase_info(&info) == KERN_SUCCESS && info.numer != 0 && info.denom != 0) {
            timebase_.numer = info.numer;
            timebase_.denom = info.denom;
        }
    }

    /// Current host time in ns. RT-safe (commpage read + arithmetic).
    uint64_t NowNs() const noexcept
    {
        return timebase_.TicksToNs(mach_absolute_time());
    }

    /// The tick <-> ns conversion. RT-safe.
    const HostTimebase& Timebase() const noexcept
    {
        return timebase_;
    }

private:
    HostTimebase timebase_;
};

} // namespace etheraudio
