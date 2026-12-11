// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// EngineLink.hpp - the driver's connection to the engine's shared memory
// (docs/SPEC.md §4, driver side).
//
// A non-real-time connector thread looks up the engine's Mach service,
// requests the memory entry, maps it, validates the header and publishes the
// mapping through an atomic pointer (release). The IO thread only ever does
// an acquire load of that pointer (Current()). The connector thread also
// refreshes driver_heartbeat_ns every 500 ms while a mapping is current,
// IO or not (SPEC 3), so the engine reports an idle driver as connected.
//
// Lifetime of mappings: a published mapping is never unmapped while IO is
// running. When the connector replaces it (engine restarted), the old mapping
// is queued and unmapped at the next StopIO (bounded leak of one region per
// engine restart during continuous IO, as allowed by the SPEC).

#pragma once

#include "Platform.hpp"

#include <array>
#include <atomic>
#include <condition_variable>
#include <cstddef>
#include <cstdint>
#include <mutex>
#include <thread>

namespace etheraudio {

/// One mapping of the engine's region in this process. Immutable once
/// published.
struct Mapping
{
    void* base = nullptr;      ///< mach_vm_map'ed address
    uint64_t size = 0;         ///< mapped size in bytes (>= EA_SHM_TOTAL_SIZE)
    uint64_t instance = 0;     ///< engine_instance read at validation time

    ea_shm_header_t* Header() const noexcept
    {
        return static_cast<ea_shm_header_t*>(base);
    }
};

class EngineLink
{
public:
    /// Retry interval while unmapped, and liveness poll interval.
    static constexpr int kPollIntervalMs = 1000;
    /// driver_heartbeat_ns refresh interval while a mapping is current
    /// (SPEC 3: at least every 1 s while mapped, so the engine can tell an
    /// idle driver from one that is not loaded).
    static constexpr int kHeartbeatIntervalMs = 500;
    /// Retired mappings kept until StopIO; more than this many engine
    /// restarts during one continuous IO session leak the extra mappings.
    static constexpr size_t kMaxRetired = 8;

    explicit EngineLink(const HostClock& clock);
    ~EngineLink();

    EngineLink(const EngineLink&) = delete;
    EngineLink& operator=(const EngineLink&) = delete;

    /// Starts the connector thread (idempotent). Non-real-time.
    void Start();

    /// Stops and joins the connector thread (may block up to ~4 s while a
    /// request is in flight). Non-real-time.
    void Stop();

    /// The current mapping, or nullptr. RT-safe: a single acquire load. A
    /// mapping loaded between OnStartIO() and OnStopIO() stays mapped until
    /// OnStopIO(); only call this on the IO path or after OnStartIO().
    const Mapping* Current() const noexcept
    {
        return current_.load(std::memory_order_acquire);
    }

    /// Called from Device::StartIOImpl on the first start (control thread,
    /// non-real-time). Sets driver_state = 1 in the current region.
    void OnStartIO();

    /// Called from Device::StopIOImpl on the last stop (control thread,
    /// non-real-time). Sets driver_state = 0 and unmaps retired mappings.
    void OnStopIO();

private:
    enum class ConnectResult
    {
        Ok,
        NoService,     // bootstrap_look_up failed (engine not installed?)
        SendFailed,    // request could not be sent
        NoReply,       // timed out or receive error
        BadReply,      // malformed reply
        EngineNotReady,   // engine replied EA_SHM_STATUS_NOT_READY
        EngineBadVersion, // engine replied EA_SHM_STATUS_BAD_VERSION
        MapFailed,     // mach_vm_map failed
        BadHeader,     // region failed validation
    };

    static const char* ConnectResultName(ConnectResult r) noexcept;

    void Run();
    void Step();
    /// Stores driver_heartbeat_ns in the current mapping, if any. Connector
    /// thread only.
    void RefreshHeartbeat();
    ConnectResult Connect(Mapping** out);
    void Publish(Mapping* m);
    static void Unmap(const Mapping* m);

    const HostClock& clock_;

    std::atomic<const Mapping*> current_{nullptr};

    // Guards everything below. Only taken on non-real-time threads (the
    // connector thread and the HAL control thread in StartIO/StopIO); never
    // held across blocking Mach calls.
    std::mutex mutex_;
    std::condition_variable cv_;
    bool stop_ = false;
    bool ioRunning_ = false;
    std::array<const Mapping*, kMaxRetired> retired_{};
    size_t retiredCount_ = 0;
    std::thread thread_;

    // Connector-thread-only state (log de-duplication).
    ConnectResult lastResult_ = ConnectResult::Ok;
    bool everConnected_ = false;
};

} // namespace etheraudio
