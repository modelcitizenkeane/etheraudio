// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Creation of the engine ⇄ driver shared memory region (SPEC 3, 4).
//!
//! - Linux (and macOS when `--shm-name` is given, for development): POSIX
//!   shared memory, unlinked and recreated at start, unlinked at clean exit.
//! - macOS default: `mach_vm_allocate`d region with a memory entry served
//!   to the driver over the launchd Mach service
//!   `church.thebarn.etheraudio.engine.shm` by the `ea_core::mach_ipc`
//!   server thread. If the check-in fails (engine not started by launchd)
//!   the engine keeps running without driver IPC.

use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "macos")]
use std::sync::Arc;

#[cfg(unix)]
use ea_core::shm::PosixShm;
use ea_core::shm::{random_engine_instance, ShmHeader, ShmView};

enum Backing {
    #[cfg(unix)]
    Posix(PosixShm),
    #[cfg(target_os = "macos")]
    Mach {
        view: ShmView,
        _shm: Arc<ea_core::mach_ipc::MachShm>,
        _server: Option<std::thread::JoinHandle<()>>,
    },
}

/// The engine's shared memory region.
pub struct EngineShm {
    backing: Backing,
    engine_instance: u64,
    description: String,
    /// Whether [`lock_in_ram`] succeeded (the region is unlocked on drop).
    locked: bool,
}

/// Set after the first "could not lock" warning, so it is logged once.
static LOCK_WARNED: AtomicBool = AtomicBool::new(false);

/// Locks `len` bytes at `ptr` in RAM (`mlock`), so heavy memory pressure
/// (video apps on a 16 GB Mac) cannot page the audio region out and make a
/// real-time thread (ours or the driver's IO callback) take a page fault.
/// Locks exactly the region (8 MiB at 64 x 64, 32 MiB at 256 x 256).
/// Called once at creation, never on a real-time path. On failure (for
/// example `RLIMIT_MEMLOCK` on Linux) logs one warning per process and
/// returns false; the region still works.
fn lock_in_ram(ptr: *mut u8, len: usize) -> bool {
    // SAFETY: `ptr..ptr+len` is a live mapping owned by the caller; mlock
    // only changes residency, never contents.
    let rc = unsafe { libc::mlock(ptr.cast_const().cast(), len) };
    if rc == 0 {
        log::info!("shared audio region locked in RAM ({len} bytes)");
        return true;
    }
    let err = std::io::Error::last_os_error();
    if !LOCK_WARNED.swap(true, Ordering::Relaxed) {
        log::warn!(
            "could not lock the shared audio region in RAM ({len} bytes): {err}; \
             continuing (it can be paged out under heavy memory pressure)"
        );
    }
    false
}

impl EngineShm {
    /// Creates the region with `p` play (device output) and `r` rec
    /// (device input) channels and the initial latencies (SPEC 3.3).
    /// `posix_name` selects POSIX shm; `None` means the platform default
    /// (POSIX `/etheraudio-v2` on Linux, Mach on macOS).
    pub fn create(
        posix_name: Option<&str>,
        p: u32,
        r: u32,
        rec_latency: u32,
        play_latency: u32,
    ) -> Result<EngineShm, String> {
        let instance = random_engine_instance();
        #[cfg(target_os = "macos")]
        if posix_name.is_none() {
            return Self::create_mach(instance, p, r, rec_latency, play_latency);
        }
        let name = posix_name.unwrap_or(ea_core::shm::EA_SHM_DEFAULT_NAME);
        let shm = PosixShm::create(name, instance, p, r, rec_latency, play_latency)
            .map_err(|e| format!("creating POSIX shared memory {name}: {e}"))?;
        let locked = lock_in_ram(shm.as_ptr(), ea_core::shm::total_size(p, r));
        Ok(EngineShm {
            backing: Backing::Posix(shm),
            engine_instance: instance,
            description: format!("POSIX shm {name}"),
            locked,
        })
    }

    #[cfg(target_os = "macos")]
    fn create_mach(
        instance: u64,
        p: u32,
        r: u32,
        rec_latency: u32,
        play_latency: u32,
    ) -> Result<EngineShm, String> {
        use ea_core::mach_ipc::{spawn_shm_server, MachShm, EA_MACH_SERVICE};
        let size = ea_core::shm::total_size(p, r);
        let shm =
            MachShm::allocate(size).map_err(|e| format!("allocating Mach shared memory: {e}"))?;
        // SAFETY: the allocation is page aligned, at least `size` bytes,
        // and lives as long as `_shm` (kept alongside the view).
        let mut view = unsafe { ShmView::from_raw(shm.as_ptr(), shm.len()) }
            .map_err(|e| format!("mapping shared memory: {e}"))?;
        view.init_header(instance, p, r, rec_latency, play_latency);
        // Exactly the region (`size`), right after creation, before the
        // driver can map it.
        let locked = lock_in_ram(shm.as_ptr(), size);
        let shm = Arc::new(shm);
        let server = match spawn_shm_server(Arc::clone(&shm), EA_MACH_SERVICE) {
            Ok(h) => Some(h),
            Err(e) => {
                log::warn!(
                    "Mach service {EA_MACH_SERVICE} unavailable ({e}); running without driver IPC \
                     (start the engine through launchd, e.g. install-dev.sh)"
                );
                None
            }
        };
        Ok(EngineShm {
            backing: Backing::Mach {
                view,
                _shm: shm,
                _server: server,
            },
            engine_instance: instance,
            description: format!("Mach shm ({EA_MACH_SERVICE})"),
            locked,
        })
    }

    /// The mapped region.
    pub fn view(&self) -> &ShmView {
        match &self.backing {
            #[cfg(unix)]
            Backing::Posix(p) => p.view(),
            #[cfg(target_os = "macos")]
            Backing::Mach { view, .. } => view,
        }
    }

    /// The header.
    pub fn header(&self) -> &ShmHeader {
        self.view().header()
    }

    /// The random engine instance id written into the header.
    pub fn engine_instance(&self) -> u64 {
        self.engine_instance
    }

    /// Human-readable description for logs.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// Whether the region is locked in RAM (see [`lock_in_ram`]).
    pub fn locked_in_ram(&self) -> bool {
        self.locked
    }

    /// Removes the POSIX name at clean shutdown (mappings stay valid).
    pub fn unlink(&self) {
        match &self.backing {
            #[cfg(unix)]
            Backing::Posix(p) => {
                if let Err(e) = PosixShm::unlink(p.name()) {
                    log::warn!("unlinking {}: {e}", p.name());
                }
            }
            #[cfg(target_os = "macos")]
            Backing::Mach { .. } => {}
        }
    }
}

impl Drop for EngineShm {
    fn drop(&mut self) {
        if self.locked {
            let v = self.view();
            let len = ea_core::shm::total_size(v.geometry().0, v.geometry().1);
            // SAFETY: the mapping is still alive (the backing drops after
            // this); munlock only changes residency.
            unsafe { libc::munlock(v.as_ptr().cast_const().cast(), len) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ea_core::shm::{EA_SHM_MAGIC, ENGINE_STATE_STOPPED};
    use std::sync::atomic::Ordering;

    #[test]
    fn create_posix_and_open_as_client() {
        let name = format!("/ea-ut-{}", std::process::id());
        let shm = EngineShm::create(Some(&name), 8, 4, 240, 240).unwrap();
        let h = shm.header();
        assert_eq!(h.total_size.load(Ordering::Relaxed), 790_528);
        assert_eq!(shm.view().geometry(), (8, 4));
        assert_eq!(h.magic.load(Ordering::Acquire), EA_SHM_MAGIC);
        assert_eq!(
            h.engine_instance.load(Ordering::Relaxed),
            shm.engine_instance()
        );
        assert_ne!(shm.engine_instance(), 0);
        assert_eq!(h.engine_state.load(Ordering::Relaxed), ENGINE_STATE_STOPPED);
        let client = PosixShm::open(&name).unwrap();
        client.header().driver_state.store(1, Ordering::Release);
        assert_eq!(h.driver_state.load(Ordering::Acquire), 1);
        shm.unlink();
        assert!(PosixShm::open(&name).is_err());
    }

    /// The region is locked in RAM when the process may lock that much
    /// (root, or `RLIMIT_MEMLOCK` large enough); otherwise creation still
    /// succeeds without the lock.
    #[test]
    fn region_is_locked_in_ram_when_allowed() {
        let name = format!("/ea-ut-lk-{}", std::process::id());
        let size = ea_core::shm::total_size(8, 4);
        let mut lim = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: valid out pointer.
        assert_eq!(
            unsafe { libc::getrlimit(libc::RLIMIT_MEMLOCK, &mut lim) },
            0
        );
        // SAFETY: trivial libc call.
        let root = unsafe { libc::geteuid() } == 0;
        let allowed =
            root || lim.rlim_cur == libc::RLIM_INFINITY || lim.rlim_cur as u128 >= 4 * size as u128;
        let shm = EngineShm::create(Some(&name), 8, 4, 240, 240).unwrap();
        if allowed {
            assert!(shm.locked_in_ram(), "mlock should succeed here");
        }
        #[cfg(target_os = "linux")]
        if shm.locked_in_ram() {
            // VmLck covers at least our region (other tests can only add).
            let status = std::fs::read_to_string("/proc/self/status").unwrap();
            let kb: usize = status
                .lines()
                .find_map(|l| l.strip_prefix("VmLck:"))
                .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
                .unwrap();
            assert!(kb * 1024 >= size, "VmLck {kb} kB < {size} bytes");
        }
        // Still a working region either way.
        assert_eq!(shm.view().geometry(), (8, 4));
        shm.unlink();
    }
}
