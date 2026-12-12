// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

#include "EngineLink.hpp"

#include "etheraudio_ipc.h"

#include <mach/mach.h>
#include <mach/mach_vm.h>
#include <pthread.h>
#include <servers/bootstrap.h>
#include <sys/mman.h>

#include <chrono>
#include <cstring>

namespace etheraudio {

namespace {

/// Upper bound accepted for the region size in a reply (sanity check against
/// a malicious or broken peer; the largest real region, 256 x 256, is 32 MiB).
constexpr uint64_t kMaxRegionSize = 64ull * 1024 * 1024;

/// Releases a send / send-once / dead-name right, ignoring invalid names.
void ReleaseRight(mach_port_t name)
{
    if (MACH_PORT_VALID(name)) {
        mach_port_deallocate(mach_task_self(), name);
    }
}

/// Destroys a receive right we allocated.
void DestroyReceiveRight(mach_port_t name)
{
    if (MACH_PORT_VALID(name)) {
        mach_port_mod_refs(mach_task_self(), name, MACH_PORT_RIGHT_RECEIVE, -1);
    }
}

} // namespace

EngineLink::EngineLink(const HostClock& clock)
    : clock_(clock)
{
}

EngineLink::~EngineLink()
{
    Stop();

    std::lock_guard<std::mutex> lock(mutex_);
    for (size_t i = 0; i < retiredCount_; i++) {
        Unmap(retired_[i]);
    }
    retiredCount_ = 0;
    if (const Mapping* m = current_.exchange(nullptr, std::memory_order_acq_rel)) {
        m->Header()->driver_state.store(EA_DRIVER_STATE_IDLE, std::memory_order_release);
        ClosePlayWindow(m->Header());
        Unmap(m);
    }
}

void EngineLink::SetListener(std::weak_ptr<EngineLinkListener> listener)
{
    std::lock_guard<std::mutex> lock(mutex_);
    listener_ = std::move(listener);
}

void EngineLink::Start()
{
    std::lock_guard<std::mutex> lock(mutex_);
    if (thread_.joinable()) {
        return;
    }
    stop_ = false;
    thread_ = std::thread([this] { Run(); });
}

void EngineLink::Stop()
{
    {
        std::lock_guard<std::mutex> lock(mutex_);
        stop_ = true;
    }
    cv_.notify_all();
    if (thread_.joinable() && thread_.get_id() != std::this_thread::get_id()) {
        thread_.join();
    }
}

void EngineLink::OnStartIO()
{
    std::lock_guard<std::mutex> lock(mutex_);
    ioRunning_ = true;
    if (const Mapping* m = current_.load(std::memory_order_acquire)) {
        // SPEC 3.1: close the play window before driver_state = 1, so the
        // engine sends nothing an earlier IO session wrote (its frames for
        // times after StopIO) before this session's first write.
        ClosePlayWindow(m->Header());
        m->Header()->driver_state.store(EA_DRIVER_STATE_IO_RUNNING, std::memory_order_release);
    }
}

void EngineLink::OnStopIO()
{
    std::lock_guard<std::mutex> lock(mutex_);
    ioRunning_ = false;
    if (const Mapping* m = current_.load(std::memory_order_acquire)) {
        m->Header()->driver_state.store(EA_DRIVER_STATE_IDLE, std::memory_order_release);
        ClosePlayWindow(m->Header());
    }
    // No IO cycle can be in flight now (libASPL serialises StopIO with IO
    // operations), so retired mappings can go.
    for (size_t i = 0; i < retiredCount_; i++) {
        Unmap(retired_[i]);
        retired_[i] = nullptr;
    }
    retiredCount_ = 0;
}

void EngineLink::Run()
{
    pthread_setname_np("EtherAudio EngineLink");
    EA_LOG_INFO("engine link: connector thread started, service %{public}s", EA_MACH_SERVICE);

    constexpr uint64_t kPollIntervalNs = uint64_t(kPollIntervalMs) * 1000000u;
    bool stepped = false;
    uint64_t lastStepNs = 0;
    std::unique_lock<std::mutex> lock(mutex_);
    while (!stop_) {
        lock.unlock();
        const uint64_t now = clock_.NowNs();
        if (!stepped || now - lastStepNs >= kPollIntervalNs) {
            stepped = true;
            lastStepNs = now;
            Step();
        }
        RefreshHeartbeat();
        // SPEC 9.3: report the device's settings into the region (right
        // after a new mapping was published, then every tick) and apply the
        // region's settings to the device when they differ.
        TickListener();
        lock.lock();
        cv_.wait_for(
            lock, std::chrono::milliseconds(kHeartbeatIntervalMs), [this] { return stop_; });
    }
}

void EngineLink::RefreshHeartbeat()
{
    // Only this thread replaces or unmaps the current mapping (Publish), so
    // it stays valid here without the mutex.
    if (const Mapping* m = current_.load(std::memory_order_acquire)) {
        m->Header()->driver_heartbeat_ns.store(clock_.NowNs(), std::memory_order_release);
    }
}

void EngineLink::TickListener()
{
    std::shared_ptr<EngineLinkListener> listener;
    {
        std::lock_guard<std::mutex> lock(mutex_);
        listener = listener_.lock();
    }
    // Only this thread replaces or unmaps the current mapping (Publish), so
    // it stays valid during the call.
    const Mapping* m = current_.load(std::memory_order_acquire);
    if (listener && m) {
        listener->OnRegionTick(*m);
    }
}

void EngineLink::Step()
{
    const Mapping* cur = current_.load(std::memory_order_acquire);

    // Mapped and the engine is alive: nothing to do.
    if (cur && EngineAlive(cur->Header(), clock_.NowNs())) {
        return;
    }
    // About to reconnect, which can block for the IPC timeouts: refresh the
    // heartbeat first (the engine is stale then, so it is not reading it).
    RefreshHeartbeat();

    // Unmapped, or the engine's heartbeat has been stale for 2 s (or it
    // stopped): ask the service for its current region.
    Mapping* fresh = nullptr;
    const ConnectResult r = Connect(&fresh);

    if (r != ConnectResult::Ok) {
        if (r != lastResult_) {
            if (cur) {
                EA_LOG("engine link: engine unresponsive, reconnect failed: %{public}s",
                    ConnectResultName(r));
            } else {
                EA_LOG("engine link: cannot connect to engine: %{public}s (will retry every %d ms)",
                    ConnectResultName(r),
                    kPollIntervalMs);
            }
        }
        lastResult_ = r;
        return;
    }
    lastResult_ = ConnectResult::Ok;

    if (cur && fresh->instance == cur->instance) {
        // Same region (engine merely stalled): keep the existing mapping.
        Unmap(fresh);
        return;
    }

    EA_LOG("engine link: %{public}s engine region, instance %016llx, %u outputs x %u inputs, "
           "%llu bytes",
        cur ? "switched to new" : (everConnected_ ? "reconnected to" : "connected to"),
        (unsigned long long)fresh->instance,
        (unsigned)fresh->channelsPlay,
        (unsigned)fresh->channelsRec,
        (unsigned long long)fresh->size);
    everConnected_ = true;
    Publish(fresh);
}

void EngineLink::Publish(Mapping* m)
{
    std::lock_guard<std::mutex> lock(mutex_);
    // The IO thread does not use `m` yet. SPEC 3.1: close its play window
    // before driver_state = 1 (a region a previous driver process wrote may
    // still hold that process's window); the IO thread's first write to it
    // begins a new play timeline. driver_state is written in both cases: a
    // previous driver process that died during IO (coreaudiod crash or
    // kill) left driver_state = 1 behind, and the engine would otherwise
    // report IO running and count TX underruns while this process is idle.
    PrepareNewMapping(m->Header(), ioRunning_, clock_.NowNs());
    const Mapping* old = current_.exchange(m, std::memory_order_acq_rel);
    if (!old) {
        return;
    }
    old->Header()->driver_state.store(EA_DRIVER_STATE_IDLE, std::memory_order_release);
    ClosePlayWindow(old->Header());
    if (!ioRunning_) {
        // No IO cycle can hold `old` (IO only runs between OnStartIO and
        // OnStopIO, which take this mutex).
        Unmap(old);
    } else if (retiredCount_ < kMaxRetired) {
        retired_[retiredCount_++] = old;
    } else {
        EA_LOG_ERROR("engine link: too many engine restarts during IO, leaking old mapping");
    }
}

void EngineLink::Unmap(const Mapping* m)
{
    if (!m) {
        return;
    }
    // Undo the best-effort mlock from Connect (harmless if it never took).
    (void)munlock(m->base, (size_t)m->size);
    mach_vm_deallocate(mach_task_self(), (mach_vm_address_t)(uintptr_t)m->base, m->size);
    delete m;
}

EngineLink::ConnectResult EngineLink::Connect(Mapping** out)
{
    *out = nullptr;
    const mach_port_t task = mach_task_self();

    // 1. Look up the engine's service (listed in our Info.plist under
    //    AudioServerPlugIn_MachServices, otherwise the sandbox denies it).
    //    kern_return_t bootstrap_look_up(mach_port_t bp, const name_t name, mach_port_t* sp);
    mach_port_t service = MACH_PORT_NULL;
    if (bootstrap_look_up(bootstrap_port, EA_MACH_SERVICE, &service) != KERN_SUCCESS ||
        !MACH_PORT_VALID(service)) {
        return ConnectResult::NoService;
    }

    // 2. Reply port.
    mach_port_t reply = MACH_PORT_NULL;
    if (mach_port_allocate(task, MACH_PORT_RIGHT_RECEIVE, &reply) != KERN_SUCCESS) {
        ReleaseRight(service);
        return ConnectResult::SendFailed;
    }

    // 3. Send the request: remote = service (COPY_SEND), local = reply port
    //    (MAKE_SEND_ONCE).
    ea_shm_request_t req;
    std::memset(&req, 0, sizeof(req));
    req.header.msgh_bits = MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, MACH_MSG_TYPE_MAKE_SEND_ONCE);
    req.header.msgh_size = sizeof(req);
    req.header.msgh_remote_port = service;
    req.header.msgh_local_port = reply;
    req.header.msgh_voucher_port = MACH_PORT_NULL;
    req.header.msgh_id = EA_MSG_ID_REQUEST;
    req.proto_version = EA_SHM_VERSION;

    mach_msg_return_t mr = mach_msg(&req.header,
        MACH_SEND_MSG | MACH_SEND_TIMEOUT,
        sizeof(req),
        0,
        MACH_PORT_NULL,
        EA_IPC_RCV_TIMEOUT_MS,
        MACH_PORT_NULL);
    if (mr != MACH_MSG_SUCCESS) {
        if (mr == MACH_SEND_TIMED_OUT || mr == MACH_SEND_INTERRUPTED) {
            // Pseudo-receive: the header rights came back to us, not
            // reversed (remote = extra service send ref, local = the
            // send-once right we made). Release both.
            ReleaseRight(req.header.msgh_remote_port);
            ReleaseRight(req.header.msgh_local_port);
        }
        ReleaseRight(service);
        DestroyReceiveRight(reply);
        return ConnectResult::SendFailed;
    }
    ReleaseRight(service);

    // 4. Receive the reply (message + max trailer), 2 s timeout. Without
    //    MACH_RCV_LARGE an oversized message is dequeued and destroyed by the
    //    kernel.
    ea_shm_reply_rcv_t rcv;
    std::memset(&rcv, 0, sizeof(rcv));
    mr = mach_msg(&rcv.msg.header,
        MACH_RCV_MSG | MACH_RCV_TIMEOUT,
        0,
        sizeof(rcv),
        reply,
        EA_IPC_RCV_TIMEOUT_MS,
        MACH_PORT_NULL);
    // Destroying the receive right also turns any late reply into a no-op
    // for the engine (its send-once right becomes a dead name).
    DestroyReceiveRight(reply);
    if (mr != MACH_MSG_SUCCESS) {
        return ConnectResult::NoReply;
    }

    // 5. Validate the reply. On any error destroy every right it carries.
    const ea_shm_reply_t& msg = rcv.msg;
    const bool wellFormed = msg.header.msgh_id == EA_MSG_ID_REPLY &&
                            (msg.header.msgh_bits & MACH_MSGH_BITS_COMPLEX) != 0 &&
                            msg.header.msgh_size == sizeof(ea_shm_reply_t) &&
                            msg.body.msgh_descriptor_count == 1 &&
                            msg.entry.type == MACH_MSG_PORT_DESCRIPTOR &&
                            msg.entry.disposition == MACH_MSG_TYPE_PORT_SEND;
    if (!wellFormed) {
        mach_msg_destroy(&rcv.msg.header);
        return ConnectResult::BadReply;
    }
    // SPEC 4: status 0 ok, 1 NOT_READY, 2 BAD_VERSION; on error the
    // descriptor carries MACH_PORT_NULL.
    switch (ClassifyShmReply(msg.status, msg.shm_version, MACH_PORT_VALID(msg.entry.name))) {
    case ShmReplyVerdict::Ok:
        break;
    case ShmReplyVerdict::NotReady:
        mach_msg_destroy(&rcv.msg.header);
        return ConnectResult::EngineNotReady;
    case ShmReplyVerdict::BadVersion:
        mach_msg_destroy(&rcv.msg.header);
        return ConnectResult::EngineBadVersion;
    case ShmReplyVerdict::Malformed:
        mach_msg_destroy(&rcv.msg.header);
        return ConnectResult::BadReply;
    }
    // SPEC 4: EA_SHM_MIN_TOTAL_SIZE <= size <= EA_SHM_MAX_TOTAL_SIZE, and the
    // 64 MiB sanity bound.
    if (!ReplySizePlausible(msg.size, kMaxRegionSize)) {
        mach_msg_destroy(&rcv.msg.header);
        return ConnectResult::BadReply;
    }
    const mach_port_t entry = msg.entry.name;
    const uint64_t size = msg.size;

    // 6. Map it. Signature (mach/mach_vm.h):
    //    kern_return_t mach_vm_map(vm_map_t target_task, mach_vm_address_t* address,
    //        mach_vm_size_t size, mach_vm_offset_t mask, int flags,
    //        mem_entry_name_port_t object, memory_object_offset_t offset,
    //        boolean_t copy, vm_prot_t cur_protection, vm_prot_t max_protection,
    //        vm_inherit_t inheritance);
    mach_vm_address_t addr = 0;
    const kern_return_t kr = mach_vm_map(task,
        &addr,
        size,
        0,
        VM_FLAGS_ANYWHERE,
        entry,
        0,
        FALSE,
        VM_PROT_READ | VM_PROT_WRITE,
        VM_PROT_READ | VM_PROT_WRITE,
        VM_INHERIT_NONE);
    // The mapping holds its own reference to the memory object.
    ReleaseRight(entry);
    if (kr != KERN_SUCCESS) {
        return ConnectResult::MapFailed;
    }

    // 7. Validate the header before publishing and record the region's
    //    immutable geometry (P, R, rec ring offset) in the Mapping.
    Mapping described;
    const HeaderStatus hs =
        DescribeMapping(reinterpret_cast<void*>((uintptr_t)addr), size, &described);
    if (hs != HeaderStatus::Ok) {
        EA_LOG_ERROR("engine link: rejecting engine region: %{public}s", HeaderStatusName(hs));
        mach_vm_deallocate(task, addr, size);
        return ConnectResult::BadHeader;
    }

    // 8. Keep the region resident (best effort): heavy memory pressure from
    //    video apps must not page it out and fault inside an IO callback.
    //    The coreaudiod helper's sandbox or RLIMIT_MEMLOCK may refuse; the
    //    failure is ignored (the region still works, it can just be paged).
    //    int mlock(const void* addr, size_t len);  (sys/mman.h)
    (void)mlock(reinterpret_cast<const void*>((uintptr_t)addr), (size_t)size);

    *out = new Mapping(described);
    return ConnectResult::Ok;
}

const char* EngineLink::ConnectResultName(ConnectResult r) noexcept
{
    switch (r) {
    case ConnectResult::Ok:
        return "ok";
    case ConnectResult::NoService:
        return "service not found (engine not installed or not loaded by launchd)";
    case ConnectResult::SendFailed:
        return "request send failed";
    case ConnectResult::NoReply:
        return "no reply from engine";
    case ConnectResult::BadReply:
        return "malformed reply";
    case ConnectResult::EngineNotReady:
        return "engine not ready (shared memory not initialised yet)";
    case ConnectResult::EngineBadVersion:
        return "engine protocol version mismatch (reinstall matching engine and driver)";
    case ConnectResult::MapFailed:
        return "mach_vm_map failed";
    case ConnectResult::BadHeader:
        return "shared memory header invalid";
    }
    return "unknown";
}

} // namespace etheraudio
