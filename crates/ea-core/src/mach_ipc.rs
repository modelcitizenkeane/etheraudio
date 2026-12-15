// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Mach IPC shared memory server, engine side (SPEC 4). macOS only.
//!
//! The engine allocates its shared memory region with [`MachShm::allocate`]
//! (`mach_vm_allocate`, page aligned and zero filled) and creates a memory
//! entry for it (`mach_make_memory_entry_64`). It then initialises the header
//! (see [`crate::shm::ShmView::init_header`]) and calls [`spawn_shm_server`],
//! which checks in the launchd Mach service and answers every
//! [`EaShmRequest`] with an [`EaShmReply`] carrying a send right to the
//! memory entry. The driver `mach_vm_map`s that entry (see
//! `macos/driver/src/EngineLink.cpp`).
//!
//! Message layouts mirror `macos/driver/include/etheraudio_ipc.h`; both sides
//! assert the same sizes and offsets.
//!
//! The server thread is a normal-priority thread (SPEC 7, "mach"); it never
//! touches the real-time paths.
//!
//! ```no_run
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use std::sync::Arc;
//! use ea_core::mach_ipc::{spawn_shm_server, MachShm, EA_MACH_SERVICE};
//! use ea_core::shm::{random_engine_instance, total_size, ShmView};
//!
//! let (outputs, inputs) = (64, 64);
//! let shm = Arc::new(MachShm::allocate(total_size(outputs, inputs))?);
//! // SAFETY: the region lives as long as `shm`.
//! let mut view = unsafe { ShmView::from_raw(shm.as_ptr(), shm.len())? };
//! view.init_header(random_engine_instance(), outputs, inputs, 240, 240);
//! match spawn_shm_server(shm.clone(), EA_MACH_SERVICE) {
//!     Ok(_thread) => {}
//!     Err(e) => log::warn!("driver IPC disabled: {e}"),
//! }
//! # Ok(()) }
//! ```

use crate::shm::{ShmHeader, EA_SHM_MAGIC, EA_SHM_VERSION};
use core::mem::{offset_of, size_of};
use core::sync::atomic::Ordering;
use mach2::bootstrap::{bootstrap_check_in, bootstrap_port, bootstrap_strerror};
use mach2::kern_return::{kern_return_t, KERN_SUCCESS};
use mach2::mach_port::{mach_port_deallocate, mach_port_mod_refs};
use mach2::message::{
    mach_msg, mach_msg_body_t, mach_msg_destroy, mach_msg_header_t, mach_msg_port_descriptor_t,
    mach_msg_return_t, mach_msg_size_t, MACH_MSGH_BITS, MACH_MSGH_BITS_COMPLEX,
    MACH_MSGH_BITS_REMOTE_MASK, MACH_MSG_SUCCESS, MACH_MSG_TYPE_COPY_SEND, MACH_MSG_TYPE_MOVE_SEND,
    MACH_MSG_TYPE_MOVE_SEND_ONCE, MACH_RCV_INTERRUPTED, MACH_RCV_INVALID_NAME, MACH_RCV_MSG,
    MACH_RCV_PORT_CHANGED, MACH_RCV_PORT_DIED, MACH_RCV_TOO_LARGE, MACH_SEND_INTERRUPTED,
    MACH_SEND_INVALID_DEST, MACH_SEND_MSG, MACH_SEND_TIMED_OUT, MACH_SEND_TIMEOUT,
};
use mach2::port::{mach_port_t, MACH_PORT_DEAD, MACH_PORT_NULL, MACH_PORT_RIGHT_RECEIVE};
use mach2::traps::mach_task_self;
use mach2::vm::{mach_make_memory_entry_64, mach_vm_allocate, mach_vm_deallocate};
use mach2::vm_prot::{VM_PROT_READ, VM_PROT_WRITE};
use mach2::vm_statistics::VM_FLAGS_ANYWHERE;
use mach2::vm_types::{mach_vm_address_t, mach_vm_size_t};
use std::ffi::{CStr, CString};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;
use thiserror::Error;

/// launchd Mach service name of the shm server (SPEC 2, 4).
pub const EA_MACH_SERVICE: &str = "org.fnlm.etheraudio.engine.shm";
/// `msgh_id` of [`EaShmRequest`].
pub const EA_MSG_ID_REQUEST: i32 = 0x4541_0001;
/// `msgh_id` of [`EaShmReply`].
pub const EA_MSG_ID_REPLY: i32 = 0x4541_0002;
/// [`EaShmReply::status`]: success; `entry` carries the memory entry.
pub const EA_SHM_STATUS_OK: i32 = 0;
/// [`EaShmReply::status`]: the header is not initialised yet (no magic).
pub const EA_SHM_STATUS_NOT_READY: i32 = 1;
/// [`EaShmReply::status`]: unsupported `proto_version` in the request.
pub const EA_SHM_STATUS_BAD_VERSION: i32 = 2;

/// Size of `mach_msg_max_trailer_t` (`mach_msg_mac_trailer_t`, 68 bytes):
/// receivers must leave this much room after the message.
pub const MACH_MSG_MAX_TRAILER_SIZE: usize = 68;

/// Send timeout for replies. Replies go to send-once rights, which never
/// block on a full queue, so this only bounds pathological cases.
const REPLY_SEND_TIMEOUT_MS: u32 = 100;

/// Receive buffer size: much larger than a request plus trailer, so slightly
/// oversized junk is still received (and then destroyed properly) rather than
/// discarded by the kernel.
const RECV_BUF_SIZE: usize = 1024;

/// Request, driver → engine (C: `ea_shm_request_t`).
#[repr(C, packed(4))]
#[derive(Clone, Copy, Debug)]
pub struct EaShmRequest {
    /// `msgh_id` = [`EA_MSG_ID_REQUEST`]; local port = reply port
    /// (`MACH_MSG_TYPE_MAKE_SEND_ONCE`).
    pub header: mach_msg_header_t,
    /// = [`EA_SHM_VERSION`].
    pub proto_version: u32,
}

/// Reply, engine → driver (C: `ea_shm_reply_t`). Always complex with one
/// port descriptor; on error `entry.name` is `MACH_PORT_NULL`.
#[repr(C, packed(4))]
#[derive(Clone, Copy, Debug)]
pub struct EaShmReply {
    /// `msgh_id` = [`EA_MSG_ID_REPLY`], `MACH_MSGH_BITS_COMPLEX`.
    pub header: mach_msg_header_t,
    /// `msgh_descriptor_count` = 1.
    pub body: mach_msg_body_t,
    /// Memory entry send right (`MACH_MSG_TYPE_COPY_SEND`).
    pub entry: mach_msg_port_descriptor_t,
    /// Region size to map (`total_size`).
    pub size: u64,
    /// [`EA_SHM_VERSION`].
    pub shm_version: u32,
    /// `EA_SHM_STATUS_*`, 0 = ok.
    pub status: i32,
}

// Layout checks: Mach messages use 4-byte packing; these numbers are also
// asserted in etheraudio_ipc.h.
const _: () = {
    assert!(size_of::<mach_msg_header_t>() == 24);
    assert!(size_of::<mach_msg_body_t>() == 4);
    assert!(size_of::<mach_msg_port_descriptor_t>() == 12);
    assert!(size_of::<EaShmRequest>() == 28);
    assert!(offset_of!(EaShmRequest, proto_version) == 24);
    assert!(size_of::<EaShmReply>() == 56);
    assert!(offset_of!(EaShmReply, body) == 24);
    assert!(offset_of!(EaShmReply, entry) == 28);
    assert!(offset_of!(EaShmReply, size) == 40);
    assert!(offset_of!(EaShmReply, shm_version) == 48);
    assert!(offset_of!(EaShmReply, status) == 52);
    assert!(RECV_BUF_SIZE >= size_of::<EaShmRequest>() + MACH_MSG_MAX_TRAILER_SIZE);
};

/// Errors from the Mach shared memory setup.
#[derive(Debug, Error)]
pub enum MachIpcError {
    /// A zero-sized region was requested.
    #[error("shared memory size must be nonzero")]
    ZeroSize,
    /// `mach_vm_allocate` failed.
    #[error("mach_vm_allocate failed: kern_return {0:#x}")]
    VmAllocate(kern_return_t),
    /// `mach_make_memory_entry_64` failed.
    #[error("mach_make_memory_entry_64 failed: kern_return {0:#x}")]
    MakeMemoryEntry(kern_return_t),
    /// The memory entry covers less than the requested size.
    #[error("memory entry too small: {got} < {wanted} bytes")]
    EntryTooSmall {
        /// Size covered by the entry.
        got: u64,
        /// Requested size.
        wanted: u64,
    },
    /// The service name contains a NUL byte or is too long for launchd.
    #[error("invalid Mach service name {0:?}")]
    InvalidServiceName(String),
    /// `bootstrap_check_in` failed, typically because the engine was not
    /// started by launchd with the service in its `MachServices`.
    #[error("bootstrap_check_in({service}) failed: {message} ({code:#x})")]
    CheckIn {
        /// Service name.
        service: String,
        /// Bootstrap / kern_return code.
        code: kern_return_t,
        /// `bootstrap_strerror` text.
        message: String,
    },
    /// The server thread could not be spawned.
    #[error("cannot spawn mach shm server thread: {0}")]
    Spawn(#[source] std::io::Error),
}

#[inline]
fn port_valid(name: mach_port_t) -> bool {
    name != MACH_PORT_NULL && name != MACH_PORT_DEAD
}

fn page_size() -> usize {
    // SAFETY: sysconf has no preconditions.
    let p = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if p > 0 {
        p as usize
    } else {
        16_384
    }
}

/// A shared memory region allocated with `mach_vm_allocate`, plus a memory
/// entry port (send right) that other tasks can `mach_vm_map`.
///
/// The region is page aligned and zero filled. It is deallocated, and the
/// entry right released, on drop; mappings already made by other tasks stay
/// valid (they hold their own reference to the memory object).
#[derive(Debug)]
pub struct MachShm {
    addr: mach_vm_address_t,
    len: usize,
    alloc_len: usize,
    entry: mach_port_t,
}

// SAFETY: the struct only holds an address, sizes and a port name; the
// memory itself is shared and accessed through atomics by its users.
unsafe impl Send for MachShm {}
// SAFETY: as above; no interior state is mutated through &self.
unsafe impl Sync for MachShm {}

#[allow(clippy::len_without_is_empty)]
impl MachShm {
    /// Allocates `size` bytes (rounded up to whole pages), zero filled, and
    /// creates a read/write memory entry for them (SPEC 4 steps 1-2).
    pub fn allocate(size: usize) -> Result<MachShm, MachIpcError> {
        if size == 0 {
            return Err(MachIpcError::ZeroSize);
        }
        let page = page_size();
        let alloc_len = size.div_ceil(page) * page;
        // SAFETY: plain Mach calls on our own task with valid out-pointers.
        unsafe {
            let task = mach_task_self();
            let mut addr: mach_vm_address_t = 0;
            let kr = mach_vm_allocate(
                task,
                &mut addr,
                alloc_len as mach_vm_size_t,
                VM_FLAGS_ANYWHERE,
            );
            if kr != KERN_SUCCESS {
                return Err(MachIpcError::VmAllocate(kr));
            }

            // kern_return_t mach_make_memory_entry_64(vm_map_t target_task,
            //     memory_object_size_t *size, memory_object_offset_t offset,
            //     vm_prot_t permission, mach_port_t *object_handle,
            //     mem_entry_name_port_t parent_entry);
            let mut entry_size = alloc_len as u64;
            let mut entry: mach_port_t = MACH_PORT_NULL;
            let kr = mach_make_memory_entry_64(
                task,
                &mut entry_size,
                addr,
                VM_PROT_READ | VM_PROT_WRITE,
                &mut entry,
                MACH_PORT_NULL,
            );
            if kr != KERN_SUCCESS {
                mach_vm_deallocate(task, addr, alloc_len as mach_vm_size_t);
                return Err(MachIpcError::MakeMemoryEntry(kr));
            }
            if entry_size < size as u64 {
                mach_port_deallocate(task, entry);
                mach_vm_deallocate(task, addr, alloc_len as mach_vm_size_t);
                return Err(MachIpcError::EntryTooSmall {
                    got: entry_size,
                    wanted: size as u64,
                });
            }
            Ok(MachShm {
                addr,
                len: size,
                alloc_len,
                entry,
            })
        }
    }

    /// Base address of the region (page aligned).
    pub fn as_ptr(&self) -> *mut u8 {
        self.addr as usize as *mut u8
    }

    /// Requested size in bytes (the mapping itself is rounded up to pages).
    pub fn len(&self) -> usize {
        self.len
    }

    /// The memory entry port name (a send right owned by this struct).
    pub(crate) fn entry_port(&self) -> mach_port_t {
        self.entry
    }

    /// The region's shm header, if the region is large enough to hold one.
    fn header(&self) -> Option<&ShmHeader> {
        if self.len < size_of::<ShmHeader>() {
            return None;
        }
        // SAFETY: page aligned, at least 4096 bytes, lives as long as &self;
        // ShmHeader consists of atomics and padding only.
        Some(unsafe { &*(self.as_ptr() as *const ShmHeader) })
    }
}

impl Drop for MachShm {
    fn drop(&mut self) {
        // SAFETY: we own both the allocation and the entry right.
        unsafe {
            let task = mach_task_self();
            if port_valid(self.entry) {
                mach_port_deallocate(task, self.entry);
            }
            mach_vm_deallocate(task, self.addr, self.alloc_len as mach_vm_size_t);
        }
    }
}

/// Checks in the launchd Mach service `service_name` (SPEC 4 step 3) and
/// spawns the server thread `ea-mach-shm` that answers shm requests for the
/// lifetime of the process (step 4).
///
/// Fails with [`MachIpcError::CheckIn`] when the process was not launched by
/// launchd with the service declared in its plist (e.g. the engine was run
/// by hand); the caller should log a warning and continue without driver IPC.
pub fn spawn_shm_server(
    shm: Arc<MachShm>,
    service_name: &str,
) -> Result<JoinHandle<()>, MachIpcError> {
    // launchd names are limited to name_t (128 bytes incl. NUL).
    if service_name.is_empty() || service_name.len() >= 128 {
        return Err(MachIpcError::InvalidServiceName(service_name.to_owned()));
    }
    let cname = CString::new(service_name)
        .map_err(|_| MachIpcError::InvalidServiceName(service_name.to_owned()))?;

    let mut port: mach_port_t = MACH_PORT_NULL;
    // SAFETY: valid NUL-terminated name and out-pointer; bootstrap_port is
    // initialised by libSystem before main.
    let kr = unsafe { bootstrap_check_in(bootstrap_port, cname.as_ptr(), &mut port) };
    if kr != KERN_SUCCESS {
        // SAFETY: bootstrap_strerror returns a static C string (or NULL).
        let message = unsafe {
            let p = bootstrap_strerror(kr);
            if p.is_null() {
                String::from("unknown error")
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        };
        return Err(MachIpcError::CheckIn {
            service: service_name.to_owned(),
            code: kr,
            message,
        });
    }

    let service = service_name.to_owned();
    std::thread::Builder::new()
        .name("ea-mach-shm".into())
        .spawn(move || {
            // Not real-time: let macOS run it on the efficiency cores.
            crate::hostclock::lower_current_thread_to_utility_qos();
            log::info!("mach shm server: serving {service}");
            serve(port, &shm);
            log::warn!("mach shm server: {service} stopped");
        })
        .map_err(|e| {
            destroy_receive_right(port);
            MachIpcError::Spawn(e)
        })
}

fn destroy_receive_right(port: mach_port_t) {
    if port_valid(port) {
        // SAFETY: we own the receive right.
        unsafe { mach_port_mod_refs(mach_task_self(), port, MACH_PORT_RIGHT_RECEIVE, -1) };
    }
}

/// 8-byte aligned receive buffer.
#[repr(C, align(8))]
struct RecvBuf([u8; RECV_BUF_SIZE]);

impl RecvBuf {
    fn header(&mut self) -> *mut mach_msg_header_t {
        self.0.as_mut_ptr().cast()
    }
}

/// Receives on `port` until the port dies, answering every request. Owns
/// (and finally destroys) the receive right.
pub(crate) fn serve(port: mach_port_t, shm: &MachShm) {
    let mut buf = Box::new(RecvBuf([0u8; RECV_BUF_SIZE]));
    let mut consecutive_errors: u32 = 0;
    loop {
        buf.0[..size_of::<mach_msg_header_t>()].fill(0);
        // SAFETY: buf is RECV_BUF_SIZE bytes, 8-byte aligned; we own `port`.
        let mr: mach_msg_return_t = unsafe {
            mach_msg(
                buf.header(),
                MACH_RCV_MSG,
                0,
                RECV_BUF_SIZE as mach_msg_size_t,
                port,
                0,
                MACH_PORT_NULL,
            )
        };
        match mr {
            MACH_MSG_SUCCESS => {
                consecutive_errors = 0;
                handle_message(&mut buf, shm);
            }
            MACH_RCV_INTERRUPTED => {}
            MACH_RCV_TOO_LARGE => {
                // Without MACH_RCV_LARGE the kernel has already dequeued and
                // destroyed the message (and its rights).
                log::warn!("mach shm server: dropped oversized message");
            }
            MACH_RCV_INVALID_NAME | MACH_RCV_PORT_DIED | MACH_RCV_PORT_CHANGED => {
                log::error!("mach shm server: receive port gone ({mr:#x}), exiting");
                break;
            }
            other => {
                consecutive_errors = consecutive_errors.saturating_add(1);
                log::warn!("mach shm server: mach_msg receive failed: {other:#x}");
                // Back off so a persistent error cannot spin a core.
                std::thread::sleep(Duration::from_millis(
                    (10 * u64::from(consecutive_errors)).min(1000),
                ));
            }
        }
    }
    destroy_receive_right(port);
}

/// Validates one received message and replies to it, or destroys it.
fn handle_message(buf: &mut RecvBuf, shm: &MachShm) {
    let hdr_ptr = buf.header();
    // SAFETY: the kernel wrote a complete header into the buffer.
    let hdr: mach_msg_header_t = unsafe { hdr_ptr.read() };

    let remote_type = hdr.msgh_bits & MACH_MSGH_BITS_REMOTE_MASK;
    let complex = hdr.msgh_bits & MACH_MSGH_BITS_COMPLEX != 0;
    // In received form the remote type is MACH_MSG_TYPE_PORT_SEND_ONCE (18,
    // = MOVE_SEND_ONCE) when the sender used MAKE_SEND_ONCE as SPEC 4 says,
    // or MACH_MSG_TYPE_PORT_SEND (17, = MOVE_SEND) for MAKE/COPY_SEND. Answer
    // with the matching move disposition.
    let reply_disposition = match remote_type {
        MACH_MSG_TYPE_MOVE_SEND_ONCE => Some(MACH_MSG_TYPE_MOVE_SEND_ONCE),
        MACH_MSG_TYPE_MOVE_SEND => Some(MACH_MSG_TYPE_MOVE_SEND),
        _ => None,
    };
    let well_formed = hdr.msgh_id == EA_MSG_ID_REQUEST
        && !complex
        && hdr.msgh_size as usize == size_of::<EaShmRequest>()
        && port_valid(hdr.msgh_remote_port)
        && reply_disposition.is_some();
    let Some(reply_disposition) = reply_disposition.filter(|_| well_formed) else {
        log::warn!(
            "mach shm server: ignoring unexpected message id={:#x} size={} bits={:#x}",
            hdr.msgh_id,
            hdr.msgh_size,
            hdr.msgh_bits
        );
        // Releases every right (and out-of-line memory) the message carries.
        // SAFETY: the message is in received form in our buffer.
        unsafe { mach_msg_destroy(hdr_ptr) };
        return;
    };

    // SAFETY: msgh_size == size_of::<EaShmRequest>() and the buffer is larger.
    let req: EaShmRequest = unsafe { core::ptr::read_unaligned(hdr_ptr.cast::<EaShmRequest>()) };
    let proto_version = req.proto_version;

    let (status, entry, size) = if proto_version != EA_SHM_VERSION {
        log::warn!("mach shm server: request for unsupported version {proto_version}");
        (EA_SHM_STATUS_BAD_VERSION, MACH_PORT_NULL, 0u64)
    } else {
        match shm.header() {
            Some(h) if h.magic.load(Ordering::Acquire) == EA_SHM_MAGIC => {
                let total = h.total_size.load(Ordering::Relaxed);
                if total == 0 || total > shm.len() as u64 {
                    log::error!("mach shm server: header total_size {total} exceeds region");
                    (EA_SHM_STATUS_NOT_READY, MACH_PORT_NULL, 0)
                } else {
                    (EA_SHM_STATUS_OK, shm.entry_port(), total)
                }
            }
            _ => (EA_SHM_STATUS_NOT_READY, MACH_PORT_NULL, 0),
        }
    };

    let mut reply = EaShmReply {
        header: mach_msg_header_t {
            msgh_bits: MACH_MSGH_BITS(reply_disposition, 0) | MACH_MSGH_BITS_COMPLEX,
            msgh_size: size_of::<EaShmReply>() as mach_msg_size_t,
            msgh_remote_port: hdr.msgh_remote_port,
            msgh_local_port: MACH_PORT_NULL,
            msgh_voucher_port: MACH_PORT_NULL,
            msgh_id: EA_MSG_ID_REPLY,
        },
        body: mach_msg_body_t {
            msgh_descriptor_count: 1,
        },
        entry: mach_msg_port_descriptor_t::new(entry, MACH_MSG_TYPE_COPY_SEND),
        size,
        shm_version: EA_SHM_VERSION,
        status,
    };
    let reply_hdr = (&mut reply as *mut EaShmReply).cast::<mach_msg_header_t>();
    // SAFETY: reply is a complete, correctly sized message; the reply right
    // is moved, the entry right copied.
    let mr = unsafe {
        mach_msg(
            reply_hdr,
            MACH_SEND_MSG | MACH_SEND_TIMEOUT,
            size_of::<EaShmReply>() as mach_msg_size_t,
            0,
            MACH_PORT_NULL,
            REPLY_SEND_TIMEOUT_MS,
            MACH_PORT_NULL,
        )
    };
    match mr {
        MACH_MSG_SUCCESS => {
            if status == EA_SHM_STATUS_OK {
                log::debug!("mach shm server: handed out region ({size} bytes)");
            }
        }
        MACH_SEND_TIMED_OUT | MACH_SEND_INTERRUPTED => {
            // Pseudo-receive: the rights came back to us in received form
            // (header not reversed): the reply right and the copied entry
            // reference. Destroy both.
            log::warn!("mach shm server: reply send failed: {mr:#x}");
            // SAFETY: the reply buffer now holds a pseudo-received message.
            unsafe { mach_msg_destroy(reply_hdr) };
        }
        MACH_SEND_INVALID_DEST => {
            // The requester went away; release our (now dead) reply right.
            log::debug!("mach shm server: requester gone before reply");
            release_right(hdr.msgh_remote_port);
        }
        other => {
            log::warn!("mach shm server: reply send failed: {other:#x}");
            release_right(hdr.msgh_remote_port);
        }
    }
}

fn release_right(name: mach_port_t) {
    if port_valid(name) {
        // SAFETY: releasing a right we hold (or a stale name: harmless error).
        unsafe { mach_port_deallocate(mach_task_self(), name) };
    }
}

// The tests below exercise the real Mach calls and therefore only run on
// macOS (`cargo test -p ea-core` on a Mac). They use a private receive port
// instead of launchd, so no plist is needed.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::shm::{total_size, ShmView};

    /// The region size the tests use (64 x 64, as 0.0.1).
    const EA_SHM_TOTAL_SIZE: usize = total_size(64, 64);
    use mach2::mach_port::{mach_port_allocate, mach_port_insert_right};
    use mach2::message::{
        MACH_MSG_PORT_DESCRIPTOR, MACH_MSG_TYPE_MAKE_SEND, MACH_MSG_TYPE_MAKE_SEND_ONCE,
        MACH_RCV_TIMEOUT,
    };
    use mach2::vm::mach_vm_map;
    use mach2::vm_inherit::VM_INHERIT_NONE;

    struct Server {
        port: mach_port_t,
        thread: Option<JoinHandle<()>>,
    }

    impl Server {
        fn start(shm: Arc<MachShm>) -> Server {
            // SAFETY: plain Mach calls on our own task.
            unsafe {
                let task = mach_task_self();
                let mut port = MACH_PORT_NULL;
                assert_eq!(
                    mach_port_allocate(task, MACH_PORT_RIGHT_RECEIVE, &mut port),
                    KERN_SUCCESS
                );
                assert_eq!(
                    mach_port_insert_right(task, port, port, MACH_MSG_TYPE_MAKE_SEND),
                    KERN_SUCCESS
                );
                let thread = std::thread::spawn(move || serve(port, &shm));
                Server {
                    port,
                    thread: Some(thread),
                }
            }
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            // Destroying the receive right makes the server loop exit.
            // SAFETY: our names.
            unsafe {
                let task = mach_task_self();
                mach_port_deallocate(task, self.port); // send right
                mach_port_mod_refs(task, self.port, MACH_PORT_RIGHT_RECEIVE, -1);
            }
            if let Some(t) = self.thread.take() {
                t.join().unwrap();
            }
        }
    }

    #[repr(C, align(8))]
    struct ReplyBuf {
        msg: EaShmReply,
        trailer: [u8; MACH_MSG_MAX_TRAILER_SIZE],
    }

    /// Driver-side request (mirror of EngineLink::Connect).
    fn request(service: mach_port_t, version: u32, id: i32) -> Option<EaShmReply> {
        // SAFETY: plain Mach calls with valid buffers.
        unsafe {
            let task = mach_task_self();
            let mut reply_port = MACH_PORT_NULL;
            assert_eq!(
                mach_port_allocate(task, MACH_PORT_RIGHT_RECEIVE, &mut reply_port),
                KERN_SUCCESS
            );
            let mut req = EaShmRequest {
                header: mach_msg_header_t {
                    msgh_bits: MACH_MSGH_BITS(
                        MACH_MSG_TYPE_COPY_SEND,
                        MACH_MSG_TYPE_MAKE_SEND_ONCE,
                    ),
                    msgh_size: size_of::<EaShmRequest>() as u32,
                    msgh_remote_port: service,
                    msgh_local_port: reply_port,
                    msgh_voucher_port: MACH_PORT_NULL,
                    msgh_id: id,
                },
                proto_version: version,
            };
            let mr = mach_msg(
                (&mut req as *mut EaShmRequest).cast(),
                MACH_SEND_MSG | MACH_SEND_TIMEOUT,
                size_of::<EaShmRequest>() as u32,
                0,
                MACH_PORT_NULL,
                2000,
                MACH_PORT_NULL,
            );
            assert_eq!(mr, MACH_MSG_SUCCESS);
            let mut buf: ReplyBuf = core::mem::zeroed();
            let mr = mach_msg(
                (&mut buf.msg as *mut EaShmReply).cast(),
                MACH_RCV_MSG | MACH_RCV_TIMEOUT,
                0,
                size_of::<ReplyBuf>() as u32,
                reply_port,
                2000,
                MACH_PORT_NULL,
            );
            mach_port_mod_refs(task, reply_port, MACH_PORT_RIGHT_RECEIVE, -1);
            (mr == MACH_MSG_SUCCESS).then_some(buf.msg)
        }
    }

    fn map_entry(entry: mach_port_t, size: u64) -> *mut u8 {
        // SAFETY: mapping a memory entry we received.
        unsafe {
            let mut addr: mach_vm_address_t = 0;
            let kr = mach_vm_map(
                mach_task_self(),
                &mut addr,
                size,
                0,
                VM_FLAGS_ANYWHERE,
                entry,
                0,
                0,
                VM_PROT_READ | VM_PROT_WRITE,
                VM_PROT_READ | VM_PROT_WRITE,
                VM_INHERIT_NONE,
            );
            assert_eq!(kr, KERN_SUCCESS);
            mach_port_deallocate(mach_task_self(), entry);
            addr as usize as *mut u8
        }
    }

    /// The C mirror the driver compiles against.
    const C_IPC_HEADER: &str = include_str!("../../../macos/driver/include/etheraudio_ipc.h");

    /// Value of `#define NAME value` in the C header (first token after
    /// the name), or None.
    fn c_define(name: &str) -> Option<String> {
        C_IPC_HEADER.lines().find_map(|line| {
            let mut it = line.split_whitespace();
            if it.next() == Some("#define") && it.next() == Some(name) {
                it.next().map(str::to_owned)
            } else {
                None
            }
        })
    }

    fn c_int(name: &str) -> i64 {
        let v = c_define(name).unwrap_or_else(|| panic!("{name} not defined in etheraudio_ipc.h"));
        let v = v.trim_end_matches(['u', 'U']);
        match v.strip_prefix("0x") {
            Some(hex) => i64::from_str_radix(hex, 16).unwrap(),
            None => v.parse().unwrap(),
        }
    }

    /// SPEC 4: status 0 ok / 1 NOT_READY / 2 BAD_VERSION, message ids and
    /// service name agree with the C header.
    #[test]
    fn constants_match_c_header() {
        assert_eq!(EA_SHM_STATUS_OK, 0);
        assert_eq!(EA_SHM_STATUS_NOT_READY, 1);
        assert_eq!(EA_SHM_STATUS_BAD_VERSION, 2);
        assert_eq!(c_int("EA_SHM_STATUS_OK"), i64::from(EA_SHM_STATUS_OK));
        assert_eq!(
            c_int("EA_SHM_STATUS_NOT_READY"),
            i64::from(EA_SHM_STATUS_NOT_READY)
        );
        assert_eq!(
            c_int("EA_SHM_STATUS_BAD_VERSION"),
            i64::from(EA_SHM_STATUS_BAD_VERSION)
        );
        assert_eq!(c_int("EA_MSG_ID_REQUEST"), i64::from(EA_MSG_ID_REQUEST));
        assert_eq!(c_int("EA_MSG_ID_REPLY"), i64::from(EA_MSG_ID_REPLY));
        assert_eq!(
            c_define("EA_MACH_SERVICE").unwrap(),
            format!("\"{EA_MACH_SERVICE}\"")
        );
    }

    /// SPEC 2, 4, 11: the service name is the same in the launchd plist
    /// that registers it and in the CMake value that fills the driver's
    /// Info.plist (`AudioServerPlugIn_MachServices`), and carries the
    /// project's identifier prefix.
    #[test]
    fn service_name_matches_launchd_plist_and_cmake() {
        const LAUNCHD_PLIST: &str =
            include_str!("../../../macos/packaging/org.fnlm.etheraudio.engine.plist");
        const CMAKE: &str = include_str!("../../../macos/driver/CMakeLists.txt");
        assert!(EA_MACH_SERVICE.starts_with("org.fnlm.etheraudio."));
        assert_eq!(EA_MACH_SERVICE, "org.fnlm.etheraudio.engine.shm");
        // The plist's MachServices dictionary has exactly one key: ours.
        let keys: Vec<&str> = LAUNCHD_PLIST
            .lines()
            .filter_map(|l| {
                l.trim()
                    .strip_prefix("<key>")
                    .and_then(|k| k.strip_suffix("</key>"))
            })
            .collect();
        let after_mach = keys
            .iter()
            .position(|k| *k == "MachServices")
            .expect("MachServices in the launchd plist");
        assert_eq!(keys.get(after_mach + 1), Some(&EA_MACH_SERVICE));
        assert!(LAUNCHD_PLIST.contains("<string>org.fnlm.etheraudio.engine</string>"));
        let cmake = CMAKE
            .lines()
            .find_map(|l| l.trim().strip_prefix("set(EA_MACH_SERVICE \""))
            .and_then(|rest| rest.strip_suffix("\")"))
            .expect("set(EA_MACH_SERVICE ...) in CMakeLists.txt");
        assert_eq!(cmake, EA_MACH_SERVICE);
    }

    #[test]
    fn allocate_is_page_aligned_and_zeroed() {
        let shm = MachShm::allocate(EA_SHM_TOTAL_SIZE).unwrap();
        assert_eq!(shm.len(), EA_SHM_TOTAL_SIZE);
        assert_eq!(shm.as_ptr() as usize % page_size(), 0);
        assert!(port_valid(shm.entry_port()));
        // SAFETY: the region is EA_SHM_TOTAL_SIZE bytes.
        let bytes = unsafe { core::slice::from_raw_parts(shm.as_ptr(), shm.len()) };
        assert!(bytes.iter().all(|&b| b == 0));
        assert!(matches!(MachShm::allocate(0), Err(MachIpcError::ZeroSize)));
    }

    #[test]
    fn invalid_service_name() {
        let shm = Arc::new(MachShm::allocate(4096).unwrap());
        assert!(matches!(
            spawn_shm_server(shm.clone(), "bad\0name"),
            Err(MachIpcError::InvalidServiceName(_))
        ));
        assert!(matches!(
            spawn_shm_server(shm, ""),
            Err(MachIpcError::InvalidServiceName(_))
        ));
    }

    #[test]
    fn check_in_outside_launchd_fails_cleanly_or_serves() {
        // A name no launchd plist declares. Older macOS refuses the check-in.
        // macOS 27 (first Mac test) registers it in the caller's own bootstrap
        // namespace instead. Both are fine: on failure the engine logs a
        // warning and runs without driver IPC, and the driver inside
        // coreaudiod only looks in the system namespace, which only the
        // launchd daemon plist populates. What must hold either way: no
        // panic, a typed error on refusal, and a working server on success.
        let shm = Arc::new(MachShm::allocate(EA_SHM_TOTAL_SIZE).unwrap());
        let name = format!("org.fnlm.etheraudio.test.{}", std::process::id());
        match spawn_shm_server(shm, &name) {
            Err(MachIpcError::CheckIn { .. }) => {}
            Ok(_thread) => {
                let cname = CString::new(name).unwrap();
                let mut port: mach_port_t = MACH_PORT_NULL;
                // SAFETY: valid C string and out pointer.
                let kr = unsafe {
                    mach2::bootstrap::bootstrap_look_up(bootstrap_port, cname.as_ptr(), &mut port)
                };
                assert_eq!(kr, KERN_SUCCESS, "look-up after a successful check-in");
                // The header was never initialised: the server answers NOT_READY.
                let r = request(port, EA_SHM_VERSION, EA_MSG_ID_REQUEST).unwrap();
                let status = r.status;
                assert_eq!(status, EA_SHM_STATUS_NOT_READY);
                // SAFETY: our send right.
                unsafe { mach_port_deallocate(mach_task_self(), port) };
                // The server thread ends with the test process.
            }
            Err(e) => panic!("unexpected error: {e:?}"),
        }
    }

    #[test]
    fn request_reply_and_shared_mapping() {
        let shm = Arc::new(MachShm::allocate(EA_SHM_TOTAL_SIZE).unwrap());
        let server = Server::start(shm.clone());

        // Header not initialised yet: NOT_READY without a right.
        let r = request(server.port, EA_SHM_VERSION, EA_MSG_ID_REQUEST).unwrap();
        let (status, name) = (r.status, r.entry.name);
        assert_eq!(status, EA_SHM_STATUS_NOT_READY);
        assert_eq!(name, MACH_PORT_NULL);

        // SAFETY: the region outlives the view.
        let mut view = unsafe { ShmView::from_raw(shm.as_ptr(), shm.len()).unwrap() };
        view.init_header(0x1234_5678_9abc_def0, 64, 64, 240, 240);

        // Wrong protocol versions: a 0.0.1 driver (1) and garbage.
        for v in [1, 99] {
            let r = request(server.port, v, EA_MSG_ID_REQUEST).unwrap();
            let (status, name, ver) = (r.status, r.entry.name, r.shm_version);
            assert_eq!(status, EA_SHM_STATUS_BAD_VERSION, "proto {v}");
            assert_eq!(name, MACH_PORT_NULL);
            assert_eq!(ver, EA_SHM_VERSION);
        }

        // Malformed message (wrong id): destroyed, the server keeps running.
        // Destroying our send-once reply right makes the kernel send a
        // send-once notification instead of a reply (or nothing arrives).
        let junk = request(server.port, EA_SHM_VERSION, 0x1234);
        assert!(junk.map(|r| r.header.msgh_id) != Some(EA_MSG_ID_REPLY));

        // Proper request.
        let r = request(server.port, EA_SHM_VERSION, EA_MSG_ID_REQUEST).unwrap();
        let (status, size, version, id, bits, count) = (
            r.status,
            r.size,
            r.shm_version,
            r.header.msgh_id,
            r.header.msgh_bits,
            r.body.msgh_descriptor_count,
        );
        assert_eq!(status, EA_SHM_STATUS_OK);
        assert_eq!(size, EA_SHM_TOTAL_SIZE as u64);
        assert_eq!(version, EA_SHM_VERSION);
        assert_eq!(id, EA_MSG_ID_REPLY);
        assert!(bits & MACH_MSGH_BITS_COMPLEX != 0);
        assert_eq!(count, 1);
        assert_eq!(r.entry.type_ as u32, MACH_MSG_PORT_DESCRIPTOR);
        let entry = r.entry.name;
        assert!(port_valid(entry));

        // The mapping shares memory with the engine's region.
        let mapped = map_entry(entry, size);
        // SAFETY: both regions are at least EA_SHM_TOTAL_SIZE bytes.
        unsafe {
            let peer = ShmView::from_raw(mapped, EA_SHM_TOTAL_SIZE).unwrap();
            peer.validate().unwrap();
            assert_eq!(peer.geometry(), (64, 64));
            assert_eq!(
                peer.header().engine_instance.load(Ordering::Relaxed),
                0x1234_5678_9abc_def0
            );
            peer.header().driver_state.store(1, Ordering::Release);
            assert_eq!(view.header().driver_state.load(Ordering::Acquire), 1);
            *shm.as_ptr().add(EA_SHM_TOTAL_SIZE - 1) = 0x5a;
            assert_eq!(*mapped.add(EA_SHM_TOTAL_SIZE - 1), 0x5a);
            mach_vm_deallocate(mach_task_self(), mapped as usize as u64, size);
        }
        drop(server);
    }
}
