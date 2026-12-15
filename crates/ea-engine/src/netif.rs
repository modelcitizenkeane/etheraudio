// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Network interface enumeration (`getifaddrs`) and selection (SPEC 7).

use std::ffi::CStr;
use std::io;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};

/// One network interface with its first IPv4 address and MAC.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetInterface {
    pub name: String,
    /// First IPv4 address, if any.
    pub ipv4: Option<Ipv4Addr>,
    /// Hardware address, if the interface has a 6-byte link address.
    pub mac: Option<[u8; 6]>,
    pub up: bool,
    pub running: bool,
    pub loopback: bool,
    pub multicast: bool,
    /// Wireless (Wi-Fi) interface, from the OS interface type rather than
    /// the name: on macOS Wi-Fi is `en0` like Ethernet (SystemConfiguration
    /// type IEEE80211); on Linux `/sys/class/net/<name>/wireless` or
    /// `phy80211` exists. False when unknown.
    pub wireless: bool,
}

impl NetInterface {
    /// The MAC unless missing or all zero (loopback, tunnels).
    pub fn usable_mac(&self) -> Option<[u8; 6]> {
        self.mac.filter(|m| m.iter().any(|&b| b != 0))
    }
}

/// Enumerates interfaces with `getifaddrs`, merging the per-address entries
/// by name, in the order the OS reports them, and marks the wireless ones
/// (on macOS this asks SystemConfiguration, which is slow: tens of ms).
///
/// The running engine calls this only from the netwatch thread, through
/// [`NetifCache`]; API requests read the cache.
pub fn list() -> io::Result<Vec<NetInterface>> {
    list_with(&wireless_names())
}

/// Like [`list`] but without the wireless lookup (`wireless` is false
/// everywhere): one `getifaddrs` call, cheap enough to poll every second to
/// notice changes.
pub fn list_quick() -> io::Result<Vec<NetInterface>> {
    list_with(&WirelessNames::none())
}

/// The netmask of address `ip` on interface `name` (one `getifaddrs`
/// call; not for real-time threads).
pub fn netmask_of(name: &str, ip: Ipv4Addr) -> Option<Ipv4Addr> {
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: valid out pointer; freed with freeifaddrs below.
    if unsafe { libc::getifaddrs(&mut head) } != 0 {
        return None;
    }
    let mut found = None;
    let mut cur = head;
    while !cur.is_null() {
        // SAFETY: cur is a valid node of the list returned by getifaddrs.
        let ifa = unsafe { &*cur };
        cur = ifa.ifa_next;
        if ifa.ifa_name.is_null() || ifa.ifa_addr.is_null() || ifa.ifa_netmask.is_null() {
            continue;
        }
        // SAFETY: ifa_addr points to a sockaddr of at least sa_family size.
        if unsafe { (*ifa.ifa_addr).sa_family } as libc::c_int != libc::AF_INET {
            continue;
        }
        // SAFETY: ifa_name is a NUL-terminated string owned by the list.
        if unsafe { CStr::from_ptr(ifa.ifa_name) }.to_bytes() != name.as_bytes() {
            continue;
        }
        // SAFETY: AF_INET entries carry sockaddr_in address and netmask.
        let (addr, mask) = unsafe {
            (
                &*(ifa.ifa_addr as *const libc::sockaddr_in),
                &*(ifa.ifa_netmask as *const libc::sockaddr_in),
            )
        };
        if Ipv4Addr::from(u32::from_be(addr.sin_addr.s_addr)) == ip {
            found = Some(Ipv4Addr::from(u32::from_be(mask.sin_addr.s_addr)));
            break;
        }
    }
    // SAFETY: head came from getifaddrs.
    unsafe { libc::freeifaddrs(head) };
    found
}

fn list_with(wireless: &WirelessNames) -> io::Result<Vec<NetInterface>> {
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: valid out pointer; freed with freeifaddrs below.
    if unsafe { libc::getifaddrs(&mut head) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut out: Vec<NetInterface> = Vec::new();
    let mut cur = head;
    while !cur.is_null() {
        // SAFETY: cur is a valid node of the list returned by getifaddrs.
        let ifa = unsafe { &*cur };
        cur = ifa.ifa_next;
        if ifa.ifa_name.is_null() {
            continue;
        }
        // SAFETY: ifa_name is a NUL-terminated string owned by the list.
        let name = unsafe { CStr::from_ptr(ifa.ifa_name) }
            .to_string_lossy()
            .into_owned();
        let flags = ifa.ifa_flags as libc::c_int;
        let idx = match out.iter().position(|i| i.name == name) {
            Some(i) => i,
            None => {
                out.push(NetInterface {
                    name: name.clone(),
                    ipv4: None,
                    mac: None,
                    up: flags & libc::IFF_UP != 0,
                    running: flags & libc::IFF_RUNNING != 0,
                    loopback: flags & libc::IFF_LOOPBACK != 0,
                    multicast: flags & libc::IFF_MULTICAST != 0,
                    wireless: wireless.is_wireless(&name),
                });
                out.len() - 1
            }
        };
        if ifa.ifa_addr.is_null() {
            continue;
        }
        // SAFETY: ifa_addr points to a sockaddr of at least sa_family size.
        let family = unsafe { (*ifa.ifa_addr).sa_family } as libc::c_int;
        let entry = &mut out[idx];
        if family == libc::AF_INET {
            if entry.ipv4.is_none() {
                // SAFETY: AF_INET addresses are sockaddr_in.
                let sin = unsafe { &*(ifa.ifa_addr as *const libc::sockaddr_in) };
                entry.ipv4 = Some(Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr)));
            }
        } else if let Some(mac) = link_address(ifa.ifa_addr, family) {
            entry.mac = Some(mac);
        }
    }
    // SAFETY: head came from getifaddrs.
    unsafe { libc::freeifaddrs(head) };
    Ok(out)
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn link_address(addr: *const libc::sockaddr, family: libc::c_int) -> Option<[u8; 6]> {
    if family != libc::AF_PACKET {
        return None;
    }
    // SAFETY: AF_PACKET addresses from getifaddrs are sockaddr_ll.
    let sll = unsafe { &*(addr as *const libc::sockaddr_ll) };
    if sll.sll_halen != 6 {
        return None;
    }
    let mut mac = [0u8; 6];
    mac.copy_from_slice(&sll.sll_addr[..6]);
    Some(mac)
}

#[cfg(target_vendor = "apple")]
fn link_address(addr: *const libc::sockaddr, family: libc::c_int) -> Option<[u8; 6]> {
    if family != libc::AF_LINK {
        return None;
    }
    // SAFETY: AF_LINK addresses from getifaddrs are sockaddr_dl; the link
    // address follows the name inside sdl_data (LLADDR macro), and the
    // structure is sized to hold sdl_nlen + sdl_alen bytes there.
    unsafe {
        let sdl = &*(addr as *const libc::sockaddr_dl);
        if sdl.sdl_alen != 6 {
            return None;
        }
        let data = sdl
            .sdl_data
            .as_ptr()
            .cast::<u8>()
            .add(sdl.sdl_nlen as usize);
        let mut mac = [0u8; 6];
        std::ptr::copy_nonoverlapping(data, mac.as_mut_ptr(), 6);
        Some(mac)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
fn link_address(_addr: *const libc::sockaddr, _family: libc::c_int) -> Option<[u8; 6]> {
    None
}

/// Which interface names are wireless, looked up once per [`list`] call
/// (outside any real-time path).
struct WirelessNames {
    /// False for [`list_quick`]: nothing is wireless.
    lookup: bool,
    #[cfg(target_os = "macos")]
    names: Vec<String>,
}

impl WirelessNames {
    fn none() -> WirelessNames {
        WirelessNames {
            lookup: false,
            #[cfg(target_os = "macos")]
            names: Vec::new(),
        }
    }

    fn is_wireless(&self, name: &str) -> bool {
        self.lookup && self.lookup_wireless(name)
    }

    #[cfg(target_os = "macos")]
    fn lookup_wireless(&self, name: &str) -> bool {
        self.names.iter().any(|n| n == name)
    }

    #[cfg(target_os = "linux")]
    fn lookup_wireless(&self, name: &str) -> bool {
        // Interface names never contain '/'; guard anyway so the path stays
        // inside the interface's sysfs directory.
        if name.is_empty() || name.contains('/') || name.starts_with('.') {
            return false;
        }
        let dir = std::path::Path::new("/sys/class/net").join(name);
        dir.join("wireless").exists() || dir.join("phy80211").exists()
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    fn lookup_wireless(&self, _name: &str) -> bool {
        false
    }
}

#[cfg(not(target_os = "macos"))]
fn wireless_names() -> WirelessNames {
    WirelessNames { lookup: true }
}

/// BSD names of the Wi-Fi interfaces known to SystemConfiguration
/// (`SCNetworkInterfaceCopyAll`, type `kSCNetworkInterfaceTypeIEEE80211`).
/// Empty if the lookup fails, which leaves the name-based preference.
#[cfg(target_os = "macos")]
fn wireless_names() -> WirelessNames {
    use std::ffi::{c_char, c_void};
    type CFTypeRef = *const c_void;
    type CFArrayRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFIndex = isize;
    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFArrayGetCount(array: CFArrayRef) -> CFIndex;
        fn CFArrayGetValueAtIndex(array: CFArrayRef, idx: CFIndex) -> *const c_void;
        fn CFEqual(a: CFTypeRef, b: CFTypeRef) -> u8;
        fn CFStringGetCString(
            s: CFStringRef,
            buffer: *mut c_char,
            buffer_size: CFIndex,
            encoding: u32,
        ) -> u8;
        fn CFRelease(cf: CFTypeRef);
    }
    #[link(name = "SystemConfiguration", kind = "framework")]
    extern "C" {
        static kSCNetworkInterfaceTypeIEEE80211: CFStringRef;
        fn SCNetworkInterfaceCopyAll() -> CFArrayRef;
        fn SCNetworkInterfaceGetBSDName(interface: *const c_void) -> CFStringRef;
        fn SCNetworkInterfaceGetInterfaceType(interface: *const c_void) -> CFStringRef;
    }

    let mut names = Vec::new();
    // SAFETY: Create-rule array released below; elements and the strings
    // obtained with Get functions are borrowed from it and not kept.
    unsafe {
        let all = SCNetworkInterfaceCopyAll();
        if all.is_null() {
            return WirelessNames {
                lookup: true,
                names,
            };
        }
        for k in 0..CFArrayGetCount(all) {
            let itf = CFArrayGetValueAtIndex(all, k);
            if itf.is_null() {
                continue;
            }
            let ty = SCNetworkInterfaceGetInterfaceType(itf);
            if ty.is_null() || CFEqual(ty, kSCNetworkInterfaceTypeIEEE80211) == 0 {
                continue;
            }
            let bsd = SCNetworkInterfaceGetBSDName(itf);
            if bsd.is_null() {
                continue;
            }
            let mut buf = [0 as c_char; 64];
            if CFStringGetCString(
                bsd,
                buf.as_mut_ptr(),
                buf.len() as CFIndex,
                K_CF_STRING_ENCODING_UTF8,
            ) != 0
            {
                names.push(CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned());
            }
        }
        CFRelease(all);
    }
    WirelessNames {
        lookup: true,
        names,
    }
}

fn is_wired_name(name: &str) -> bool {
    name.starts_with("en") || name.starts_with("eth")
}

/// Preference rank for automatic selection (lower is better), for usable
/// (up, non-loopback, IPv4) interfaces: 0 wired-style name (en*, eth*,
/// enp*) with multicast and not wireless; 1 wired-style name with
/// multicast but wireless (macOS Wi-Fi is `en0`); 2 any with multicast;
/// 3 the rest.
fn auto_rank(i: &NetInterface) -> u8 {
    match (i.multicast, is_wired_name(&i.name), i.wireless) {
        (true, true, false) => 0,
        (true, true, true) => 1,
        (true, false, _) => 2,
        (false, _, _) => 3,
    }
}

/// Automatic choice (SPEC 7): the first up, non-loopback interface with an
/// IPv4 address, best [`auto_rank`] first: wired-style names (en*, eth*,
/// enp*) with multicast that are not wireless, then wireless ones, then
/// any with multicast, then any.
pub fn pick_auto(list: &[NetInterface]) -> Option<&NetInterface> {
    list.iter()
        .filter(|i| i.up && !i.loopback && i.ipv4.is_some())
        .enumerate()
        .min_by_key(|(k, i)| (auto_rank(i), *k))
        .map(|(_, i)| i)
}

/// Selects the interface to use: by name when `wanted` is non-empty (it
/// must exist and have an IPv4 address), else [`pick_auto`], else the
/// loopback interface as a last resort (with a warning from the caller).
pub fn select(list: &[NetInterface], wanted: &str) -> Result<NetInterface, String> {
    if !wanted.is_empty() {
        let i = list
            .iter()
            .find(|i| i.name == wanted)
            .ok_or_else(|| format!("network interface {wanted:?} not found"))?;
        if i.ipv4.is_none() {
            return Err(format!("network interface {wanted:?} has no IPv4 address"));
        }
        return Ok(i.clone());
    }
    if let Some(i) = pick_auto(list) {
        return Ok(i.clone());
    }
    list.iter()
        .find(|i| i.loopback && i.ipv4.is_some())
        .cloned()
        .ok_or_else(|| "no network interface with an IPv4 address".to_string())
}

/// The interface chosen at start-up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selected {
    pub iface: NetInterface,
    /// True if the interface was chosen automatically (empty name, or the
    /// configured interface was unusable).
    pub auto: bool,
    /// True if `iface` is the loopback interface taken only because no
    /// other became usable in time ([`loopback_fallback`]).
    pub loopback_fallback: bool,
    /// A problem to show in the status (configured interface missing,
    /// loopback fallback), see [`selection_warning`].
    pub warning: Option<String>,
}

/// The `interface_error` status text (SPEC 7) for an engine running on
/// `iface`, given the configured name as it is now (`wanted`: the
/// `--interface` override, else the config) and, if it could be read, the
/// current interface list. `on_loopback_fallback`: `iface` is loopback,
/// taken only because no other interface was usable. None when nothing is
/// wrong. Pure.
pub fn selection_warning(
    iface: &NetInterface,
    on_loopback_fallback: bool,
    wanted: &str,
    list: Option<&[NetInterface]>,
) -> Option<String> {
    // Why the configured interface is not the one in use, if it is not.
    let problem = if wanted.is_empty() || wanted == iface.name {
        None
    } else {
        match list.map(|l| select(l, wanted)) {
            Some(Ok(_)) => {
                return Some(format!(
                    "network interface {wanted:?} is available; the engine restarts to use it"
                ))
            }
            Some(Err(e)) => Some(e),
            None => Some(format!("network interface {wanted:?} is not in use")),
        }
    };
    match (on_loopback_fallback, problem) {
        (true, None) => Some(format!(
            "no usable network interface; using loopback {}",
            iface.name
        )),
        (true, Some(_)) => Some(format!(
            "network interface {wanted:?} is not usable and no other was found; using loopback {}",
            iface.name
        )),
        (false, Some(e)) => Some(format!("{e}; using automatic selection")),
        (false, None) => None,
    }
}

/// Start-up selection that never settles on loopback by itself: the
/// configured interface if it exists with IPv4. Otherwise, with no name
/// configured, [`pick_auto`]; with a name configured, None until
/// `deadline_passed` (the configured interface may still be waiting for
/// its address, SPEC 7) and then [`pick_auto`] with a warning. Returns
/// None when no usable non-loopback interface exists yet; the caller waits
/// and retries (at boot, launchd starts the engine before DHCP is done),
/// and only after the deadline falls back with [`loopback_fallback`].
pub fn select_startup(
    list: &[NetInterface],
    wanted: &str,
    deadline_passed: bool,
) -> Option<Selected> {
    if !wanted.is_empty() {
        if let Ok(i) = select(list, wanted) {
            return Some(Selected {
                iface: i,
                auto: false,
                loopback_fallback: false,
                warning: None,
            });
        }
        if !deadline_passed {
            return None;
        }
    }
    pick_auto(list).map(|i| Selected {
        iface: i.clone(),
        auto: true,
        loopback_fallback: false,
        warning: selection_warning(i, false, wanted, Some(list)),
    })
}

/// The loopback interface, used when no other interface appeared in time
/// (offline use). Never saved as a choice: the engine re-selects when a
/// real interface appears (see [`reselect_reason`]).
pub fn loopback_fallback(list: &[NetInterface], wanted: &str) -> Result<Selected, String> {
    let lo = list
        .iter()
        .find(|i| i.loopback && i.ipv4.is_some())
        .cloned()
        .ok_or_else(|| "no network interface with an IPv4 address".to_string())?;
    Ok(Selected {
        warning: selection_warning(&lo, true, wanted, Some(list)),
        iface: lo,
        auto: true,
        loopback_fallback: true,
    })
}

/// Why the running engine should restart to select its interface again,
/// or None. Checked every few seconds: the selected interface vanished or
/// its IPv4 address changed (DHCP); otherwise an interface stays while the
/// configured name (`wanted`, read from the current config on each check)
/// names it, however it was chosen at start-up. If the configured name
/// does not name it (empty, or another interface) the engine restarts when
/// a better one is available: the configured interface, a non-loopback
/// one while on loopback, or a wired non-wireless one while on a wireless
/// or non-wired one.
pub fn reselect_reason(
    current: &NetInterface,
    wanted: &str,
    list: &[NetInterface],
) -> Option<String> {
    let now_current = match list.iter().find(|i| i.name == current.name) {
        None => return Some(format!("network interface {} disappeared", current.name)),
        Some(i) if i.ipv4 != current.ipv4 => {
            let show = |a: Option<Ipv4Addr>| a.map_or("none".to_string(), |a| a.to_string());
            return Some(format!(
                "IPv4 address of {} changed from {} to {}",
                current.name,
                show(current.ipv4),
                show(i.ipv4)
            ));
        }
        Some(i) => i,
    };
    // The configured interface stays, also when the setting was changed
    // to name it after an automatic start (pinning the interface in use).
    if wanted == current.name {
        return None;
    }
    if !wanted.is_empty() {
        if let Ok(i) = select(list, wanted) {
            return Some(format!(
                "configured network interface {} is available",
                i.name
            ));
        }
    }
    let best = pick_auto(list)?;
    if best.name == current.name {
        return None;
    }
    let best_rank = auto_rank(best);
    let better = now_current.loopback || (best_rank == 0 && auto_rank(now_current) > best_rank);
    better.then(|| format!("network interface {} is available", best.name))
}

/// [`reselect_reason`] for a check that also knows the configured name of
/// the previous check (`previous_wanted`; at the first check, the name the
/// engine was started with). When the user changed the setting to
/// automatic, the engine restarts if automatic selection would pick
/// another interface now, even one that is not "better": otherwise the
/// engine keeps running on the old interface and silently moves at its
/// next start (SPEC 7). Changes that do not come from the setting keep the
/// "better only" hysteresis. Pure.
pub fn reselect_reason_after(
    current: &NetInterface,
    previous_wanted: &str,
    wanted: &str,
    list: &[NetInterface],
) -> Option<String> {
    if let Some(r) = reselect_reason(current, wanted, list) {
        return Some(r);
    }
    if !wanted.is_empty() || previous_wanted.is_empty() {
        return None;
    }
    let best = pick_auto(list)?;
    (best.name != current.name).then(|| {
        format!(
            "interface setting changed to automatic, which selects {}",
            best.name
        )
    })
}

/// `GET /api/v1/interfaces` (SPEC 7): the interfaces with an IPv4 address,
/// in OS order, flagging the one the engine runs on.
pub fn interfaces_json(list: &[NetInterface], selected: &str) -> serde_json::Value {
    serde_json::Value::Array(
        list.iter()
            .filter(|i| i.ipv4.is_some())
            .map(|i| {
                serde_json::json!({
                    "name": i.name,
                    "ip": i.ipv4.map(|a| a.to_string()),
                    "up": i.up,
                    "loopback": i.loopback,
                    "multicast": i.multicast,
                    "wireless": i.wireless,
                    "selected": i.name == selected,
                })
            })
            .collect(),
    )
}

/// How often the netwatch thread checks the interface list with the cheap
/// [`list_quick`].
pub const NETIF_POLL_NS: u64 = 1_000_000_000;
/// The full list (with the wireless lookup) is refreshed when the quick
/// check sees a change, and otherwise at most this often.
pub const NETIF_REFRESH_NS: u64 = 5_000_000_000;

type Lister = fn() -> io::Result<Vec<NetInterface>>;

struct CachedList {
    list: Arc<Vec<NetInterface>>,
    refreshed_ns: u64,
}

/// The interface list, kept current by the netwatch thread
/// ([`NetifCache::poll`]), so status and API requests never enumerate
/// interfaces themselves. On macOS the full enumeration goes through
/// SystemConfiguration (`SCNetworkInterfaceCopyAll`), which a status poll
/// several times a second made a visible share of the engine's CPU.
pub struct NetifCache {
    state: Mutex<Option<CachedList>>,
    full: Lister,
    quick: Lister,
}

impl Default for NetifCache {
    fn default() -> Self {
        NetifCache::with_listers(list, list_quick)
    }
}

/// Equal apart from the wireless flag (which only the full list knows).
fn same_ignoring_wireless(a: &[NetInterface], b: &[NetInterface]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            NetInterface {
                wireless: false,
                ..x.clone()
            } == NetInterface {
                wireless: false,
                ..y.clone()
            }
        })
}

impl NetifCache {
    /// A cache using the given full and quick listers (tests).
    pub fn with_listers(full: Lister, quick: Lister) -> NetifCache {
        NetifCache {
            state: Mutex::new(None),
            full,
            quick,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<CachedList>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn store(&self, list: Vec<NetInterface>, now_ns: u64) -> Arc<Vec<NetInterface>> {
        let list = Arc::new(list);
        *self.lock() = Some(CachedList {
            list: Arc::clone(&list),
            refreshed_ns: now_ns,
        });
        list
    }

    /// The cached list, for status and API requests. Enumerates only if
    /// the cache was never filled (before the netwatch thread's first
    /// poll, and in tests without one).
    pub fn get(&self) -> io::Result<Arc<Vec<NetInterface>>> {
        if let Some(c) = &*self.lock() {
            return Ok(Arc::clone(&c.list));
        }
        let list = (self.full)()?;
        Ok(self.store(list, ea_core::hostclock::host_ns()))
    }

    /// Netwatch thread, every [`NETIF_POLL_NS`]: a quick check, and a full
    /// refresh if it differs from the cache or the cache is older than
    /// [`NETIF_REFRESH_NS`]. Returns the current list and whether it
    /// changed. Lists outside the lock, so requests never wait for it.
    pub fn poll(&self, now_ns: u64) -> io::Result<(Arc<Vec<NetInterface>>, bool)> {
        let cached = self
            .lock()
            .as_ref()
            .map(|c| (Arc::clone(&c.list), c.refreshed_ns));
        let quick = (self.quick)()?;
        if let Some((list, at)) = &cached {
            if same_ignoring_wireless(list, &quick) && now_ns.saturating_sub(*at) < NETIF_REFRESH_NS
            {
                return Ok((Arc::clone(list), false));
            }
        }
        let full = (self.full)()?;
        let changed = cached.as_ref().is_none_or(|(l, _)| **l != full);
        Ok((self.store(full, now_ns), changed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ni(name: &str, ip: Option<[u8; 4]>, up: bool, lo: bool, mc: bool) -> NetInterface {
        NetInterface {
            name: name.into(),
            ipv4: ip.map(Ipv4Addr::from),
            mac: Some([0x00, 0x1d, 0xc1, 1, 2, 3]),
            up,
            running: up,
            loopback: lo,
            multicast: mc,
            wireless: false,
        }
    }

    fn wifi(name: &str, ip: [u8; 4]) -> NetInterface {
        NetInterface {
            wireless: true,
            ..ni(name, Some(ip), true, false, true)
        }
    }

    mod cache {
        use super::*;
        use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering::SeqCst};

        /// Interfaces as a lister sees them; `last` varies en0's address
        /// so a test can change the list. Only the full lister knows which
        /// interface is wireless.
        fn fake(last: u8, full: bool) -> Vec<NetInterface> {
            vec![
                ni("lo0", Some([127, 0, 0, 1]), true, true, false),
                ni("en0", Some([10, 0, 0, last]), true, false, true),
                NetInterface {
                    wireless: full,
                    ..wifi("en1", [10, 0, 1, 9])
                },
            ]
        }

        macro_rules! listers {
            ($full:ident, $quick:ident, $nf:ident, $nq:ident, $v:ident) => {
                static $nf: AtomicUsize = AtomicUsize::new(0);
                static $nq: AtomicUsize = AtomicUsize::new(0);
                static $v: AtomicU8 = AtomicU8::new(7);
                fn $full() -> io::Result<Vec<NetInterface>> {
                    $nf.fetch_add(1, SeqCst);
                    Ok(fake($v.load(SeqCst), true))
                }
                fn $quick() -> io::Result<Vec<NetInterface>> {
                    $nq.fetch_add(1, SeqCst);
                    Ok(fake($v.load(SeqCst), false))
                }
            };
        }

        /// Status and API requests read the cache: one enumeration, however
        /// many requests.
        #[test]
        fn requests_do_not_enumerate() {
            listers!(full, quick, NF, NQ, V);
            let c = NetifCache::with_listers(full, quick);
            for _ in 0..100 {
                let l = c.get().unwrap();
                assert_eq!(l.len(), 3);
                assert!(l[2].wireless);
            }
            assert_eq!((NF.load(SeqCst), NQ.load(SeqCst)), (1, 0));
        }

        /// The netwatch poll: cheap check each time, full list only on a
        /// change or after NETIF_REFRESH_NS.
        #[test]
        fn poll_refreshes_on_change_and_periodically() {
            listers!(full, quick, NF, NQ, V);
            let c = NetifCache::with_listers(full, quick);
            let t0 = 1_000_000_000_000u64;
            let (l, changed) = c.poll(t0).unwrap();
            assert!(changed);
            assert_eq!(l[1].ipv4, Some(Ipv4Addr::new(10, 0, 0, 7)));
            assert_eq!((NF.load(SeqCst), NQ.load(SeqCst)), (1, 1));
            // Unchanged: no full enumeration (the wireless flag the quick
            // list cannot know does not count as a change).
            for k in 1..4 {
                let (_, changed) = c.poll(t0 + k * NETIF_POLL_NS).unwrap();
                assert!(!changed);
            }
            assert_eq!((NF.load(SeqCst), NQ.load(SeqCst)), (1, 4));
            // en0 got another address: refreshed at once.
            V.store(8, SeqCst);
            let (l, changed) = c.poll(t0 + 4 * NETIF_POLL_NS).unwrap();
            assert!(changed);
            assert_eq!(NF.load(SeqCst), 2);
            assert_eq!(l[1].ipv4, Some(Ipv4Addr::new(10, 0, 0, 8)));
            assert!(l[2].wireless, "full list keeps the wireless flag");
            assert_eq!(c.get().unwrap(), l);
            // Nothing changes: one full refresh after NETIF_REFRESH_NS.
            let t1 = t0 + 4 * NETIF_POLL_NS;
            c.poll(t1 + NETIF_REFRESH_NS - 1).unwrap();
            assert_eq!(NF.load(SeqCst), 2);
            let (_, changed) = c.poll(t1 + NETIF_REFRESH_NS).unwrap();
            assert!(!changed);
            assert_eq!(NF.load(SeqCst), 3);
        }
    }

    /// F2: on macOS Wi-Fi is en0 and USB/Thunderbolt Ethernet comes later
    /// (en5, en7...): the non-wireless one wins, and a hot-plugged adapter
    /// makes an engine running on Wi-Fi restart.
    #[test]
    fn macos_wifi_en0_loses_to_ethernet_adapter() {
        let lo = ni("lo0", Some([127, 0, 0, 1]), true, true, true);
        let mut base = vec![
            lo.clone(),
            ni("gif0", None, false, false, true),
            ni("stf0", None, false, false, false),
            ni("anpi0", None, true, false, true),
            ni("en3", None, true, false, true),
            ni("en1", None, true, false, true),
            ni("bridge0", None, true, false, true),
            ni("ap1", None, true, false, true),
            wifi("en0", [192, 168, 1, 50]),
            ni("awdl0", None, true, false, true),
            ni("utun0", None, true, false, true),
        ];
        // Wi-Fi only: Wi-Fi it is.
        let s = select_startup(&base, "", false).unwrap();
        assert_eq!((s.iface.name.as_str(), s.auto), ("en0", true));
        let on_wifi = s.iface.clone();
        assert_eq!(reselect_reason(&on_wifi, "", &base), None);
        // The Ethernet adapter gets a (link-local) address.
        base.push(ni("en7", Some([169, 254, 10, 20]), true, false, true));
        assert_eq!(pick_auto(&base).unwrap().name, "en7");
        assert!(reselect_reason(&on_wifi, "", &base)
            .unwrap()
            .contains("en7"));
        // Once on the adapter, Wi-Fi never pulls us back.
        let on_eth = pick_auto(&base).unwrap().clone();
        assert_eq!(reselect_reason(&on_eth, "", &base), None);
        // An explicitly configured Wi-Fi stays.
        assert_eq!(reselect_reason(&on_wifi, "en0", &base), None);
        // A VPN tunnel with an address does not beat Wi-Fi.
        let mut vpn = base.clone();
        vpn.retain(|i| i.name != "en7");
        vpn.push(ni("utun3", Some([10, 8, 0, 2]), true, false, true));
        assert_eq!(pick_auto(&vpn).unwrap().name, "en0");
        assert_eq!(reselect_reason(&on_wifi, "", &vpn), None);
    }

    /// F4: `wanted` is the configured name as it is now; changing it through
    /// the API restarts the engine when it names another usable interface.
    #[test]
    fn changed_configured_interface_restarts() {
        let lo = ni("lo", Some([127, 0, 0, 1]), true, true, false);
        let eth0 = ni("eth0", Some([10, 0, 0, 7]), true, false, true);
        let eth1 = ni("eth1", Some([10, 0, 1, 7]), true, false, true);
        let l = vec![lo.clone(), eth0.clone(), eth1.clone()];
        // Started automatically on eth0; the setting changes to eth1.
        assert_eq!(reselect_reason(&eth0, "", &l), None);
        assert!(reselect_reason(&eth0, "eth1", &l)
            .unwrap()
            .contains("configured network interface eth1"));
        // Started explicitly on eth0; the setting changes to eth1.
        assert_eq!(reselect_reason(&eth0, "eth0", &l), None);
        assert!(reselect_reason(&eth0, "eth1", &l).unwrap().contains("eth1"));
        // ...or to an interface that does not exist (yet): nothing to do.
        assert_eq!(reselect_reason(&eth0, "eth9", &l), None);
        // Cleared to automatic while on the best one: stays.
        assert_eq!(reselect_reason(&eth0, "", &l), None);
        // Cleared to automatic while explicitly on loopback: moves.
        assert!(reselect_reason(&lo, "", &l).unwrap().contains("eth0"));
    }

    /// R3-NET-4: clearing the setting while on a configured wired
    /// interface restarts when automatic selection picks another one;
    /// without a change of the setting the hysteresis stays.
    #[test]
    fn cleared_setting_restarts_when_auto_picks_another() {
        let lo = ni("lo0", Some([127, 0, 0, 1]), true, true, false);
        let en0 = ni("en0", Some([10, 0, 0, 7]), true, false, true);
        let en7 = ni("en7", Some([169, 254, 10, 23]), true, false, true);
        let l = vec![lo.clone(), en0.clone(), en7.clone()];
        assert_eq!(reselect_reason(&en7, "", &l), None, "hysteresis");
        assert!(reselect_reason_after(&en7, "en7", "", &l)
            .unwrap()
            .contains("automatic, which selects en0"));
        // No change of the setting: stays.
        assert_eq!(reselect_reason_after(&en7, "", "", &l), None);
        assert_eq!(reselect_reason_after(&en7, "en7", "en7", &l), None);
        // Cleared while on what automatic selection picks anyway: stays.
        assert_eq!(reselect_reason_after(&en0, "en0", "", &l), None);
        // Cleared while en0 is gone: en7 is the automatic choice.
        let only7 = vec![lo.clone(), en7.clone()];
        assert_eq!(reselect_reason_after(&en7, "en7", "", &only7), None);
        // Named changes are handled as before.
        assert!(reselect_reason_after(&en7, "en7", "en0", &l)
            .unwrap()
            .contains("configured network interface en0"));
        // Loopback fallback with nothing else: nothing to do.
        assert_eq!(
            reselect_reason_after(&lo, "en7", "", std::slice::from_ref(&lo)),
            None
        );
    }

    #[test]
    fn auto_prefers_wired() {
        let l = vec![
            ni("lo", Some([127, 0, 0, 1]), true, true, false),
            ni("wlan0", Some([10, 0, 0, 2]), true, false, true),
            ni("docker0", None, true, false, true),
            ni("enp3s0", Some([10, 0, 0, 3]), true, false, true),
            ni("eth1", Some([10, 0, 0, 4]), true, false, true),
        ];
        assert_eq!(pick_auto(&l).unwrap().name, "enp3s0");
        assert_eq!(select(&l, "").unwrap().name, "enp3s0");
        assert_eq!(select(&l, "wlan0").unwrap().name, "wlan0");
        assert!(select(&l, "docker0").unwrap_err().contains("no IPv4"));
        assert!(select(&l, "nope").unwrap_err().contains("not found"));
    }

    #[test]
    fn auto_fallbacks() {
        let l = vec![
            ni("lo", Some([127, 0, 0, 1]), true, true, false),
            ni("eth0", Some([10, 0, 0, 1]), false, false, true),
            ni("wlan0", Some([10, 0, 0, 2]), true, false, true),
        ];
        assert_eq!(pick_auto(&l).unwrap().name, "wlan0");
        let l2 = vec![
            ni("lo", Some([127, 0, 0, 1]), true, true, false),
            ni("tun0", Some([10, 8, 0, 1]), true, false, false),
        ];
        assert_eq!(pick_auto(&l2).unwrap().name, "tun0");
        let l3 = vec![ni("lo", Some([127, 0, 0, 1]), true, true, false)];
        assert!(pick_auto(&l3).is_none());
        assert_eq!(select(&l3, "").unwrap().name, "lo");
        assert!(select(&[], "").is_err());
    }

    #[test]
    fn startup_selection_waits_instead_of_loopback() {
        let lo = ni("lo0", Some([127, 0, 0, 1]), true, true, false);
        let en_no_ip = ni("en0", None, true, false, true);
        let boot = vec![lo.clone(), en_no_ip.clone()];
        assert_eq!(select_startup(&boot, "", false), None);
        assert_eq!(select_startup(&boot, "", true), None);
        let fb = loopback_fallback(&boot, "").unwrap();
        assert_eq!(fb.iface.name, "lo0");
        assert!(fb.auto && fb.loopback_fallback);
        assert!(fb.warning.unwrap().contains("loopback"));
        let up = vec![
            lo.clone(),
            ni("en0", Some([10, 0, 0, 7]), true, false, true),
        ];
        let s = select_startup(&up, "", false).unwrap();
        assert_eq!(
            (
                s.iface.name.as_str(),
                s.auto,
                s.loopback_fallback,
                s.warning
            ),
            ("en0", true, false, None)
        );
        // F2: a missing configured interface is waited for until the
        // deadline, then auto selection is used with a warning.
        assert_eq!(select_startup(&up, "en7", false), None);
        let s = select_startup(&up, "en7", true).unwrap();
        assert_eq!(s.iface.name, "en0");
        assert!(s.auto && !s.loopback_fallback);
        assert!(s.warning.unwrap().contains("en7"));
        assert!(select_startup(&boot, "en7", false).is_none());
        assert!(select_startup(&boot, "en7", true).is_none());
        let fb = loopback_fallback(&boot, "en7").unwrap();
        assert!(fb.warning.unwrap().contains("\"en7\" is not usable"));
        // An explicit loopback name is honoured (tests, offline use).
        let s = select_startup(&up, "lo0", false).unwrap();
        assert_eq!((s.iface.name.as_str(), s.auto), ("lo0", false));
    }

    /// F2: at boot Wi-Fi gets DHCP before the configured Dante NIC
    /// self-assigns its link-local address: the engine must wait for the
    /// configured NIC instead of starting (PTP, SAP) on Wi-Fi.
    #[test]
    fn configured_interface_is_waited_for_at_boot() {
        let lo = ni("lo0", Some([127, 0, 0, 1]), true, true, false);
        let wifi_up = wifi("en1", [192, 168, 1, 50]);
        let dante_no_ip = ni("en0", None, true, false, true);
        let early = vec![lo.clone(), dante_no_ip, wifi_up.clone()];
        assert_eq!(select_startup(&early, "en0", false), None);
        let later = vec![
            lo.clone(),
            ni("en0", Some([169, 254, 3, 4]), true, false, true),
            wifi_up.clone(),
        ];
        let s = select_startup(&later, "en0", false).unwrap();
        assert_eq!(
            (s.iface.name.as_str(), s.auto, s.warning),
            ("en0", false, None)
        );
        // Never got an address within the wait: Wi-Fi, with a warning.
        let s = select_startup(&early, "en0", true).unwrap();
        assert_eq!((s.iface.name.as_str(), s.auto), ("en1", true));
        assert!(s.warning.unwrap().contains("no IPv4"));
    }

    /// F4: the status warning follows the configured name as it is now.
    #[test]
    fn selection_warning_follows_the_current_setting() {
        let lo = ni("lo0", Some([127, 0, 0, 1]), true, true, false);
        let en0 = ni("en0", Some([10, 0, 0, 7]), true, false, true);
        let en1_no_ip = ni("en1", None, true, false, true);
        let l = vec![lo.clone(), en0.clone(), en1_no_ip];
        let l = Some(l.as_slice());
        // Started on en0 because "en7" was missing.
        let w = selection_warning(&en0, false, "en7", l).unwrap();
        assert!(
            w.contains("\"en7\" not found") && w.contains("automatic"),
            "{w}"
        );
        // Cleared to automatic, or set to the interface in use: no warning.
        assert_eq!(selection_warning(&en0, false, "", l), None);
        assert_eq!(selection_warning(&en0, false, "en0", l), None);
        // Set to another unusable interface: that one is named.
        let w = selection_warning(&en0, false, "en1", l).unwrap();
        assert!(w.contains("\"en1\" has no IPv4"), "{w}");
        // Interface list unavailable: still named, without a guess.
        let w = selection_warning(&en0, false, "en7", None).unwrap();
        assert!(w.contains("\"en7\" is not in use"), "{w}");
        // Loopback fallback: the text names the current setting only.
        let w = selection_warning(&lo, true, "en7", l).unwrap();
        assert!(w.contains("en7") && w.contains("loopback lo0"), "{w}");
        let w = selection_warning(&lo, true, "", l).unwrap();
        assert_eq!(w, "no usable network interface; using loopback lo0");
        // An explicit loopback choice is no problem.
        assert_eq!(selection_warning(&lo, false, "lo0", l), None);
    }

    /// F1: pinning the interface in use through the API (`etheraudio
    /// interface set en0` after an automatic start on en0) keeps it, also
    /// when a better interface appears later.
    #[test]
    fn pinning_the_current_interface_keeps_it() {
        let lo = ni("lo0", Some([127, 0, 0, 1]), true, true, false);
        let en0 = wifi("en0", [192, 168, 1, 50]);
        let en7 = ni("en7", Some([169, 254, 10, 20]), true, false, true);
        let l = vec![lo.clone(), en0.clone(), en7.clone()];
        let s = select_startup(&[lo.clone(), en0.clone()], "", false).unwrap();
        assert!(s.auto);
        assert_eq!(reselect_reason(&s.iface, "en0", &l), None);
        // Automatic: the wired adapter still wins.
        assert!(reselect_reason(&s.iface, "", &l).unwrap().contains("en7"));
        // Loopback fallback, then pinned to loopback.
        assert_eq!(
            reselect_reason(&lo, "lo0", &[lo.clone(), en0.clone()]),
            None
        );
    }

    #[test]
    fn reselection_decisions() {
        let lo = ni("lo0", Some([127, 0, 0, 1]), true, true, false);
        let en0 = ni("en0", Some([10, 0, 0, 7]), true, false, true);
        let wifi = ni("wlan0", Some([10, 0, 1, 7]), true, false, true);
        // Stable: nothing to do.
        assert_eq!(reselect_reason(&en0, "", &[lo.clone(), en0.clone()]), None);
        assert_eq!(
            reselect_reason(&lo, "lo0", &[lo.clone(), en0.clone()]),
            None
        );
        // Loopback fallback, then Ethernet gets an address.
        assert!(reselect_reason(&lo, "", &[lo.clone(), en0.clone()])
            .unwrap()
            .contains("en0"));
        assert_eq!(reselect_reason(&lo, "", std::slice::from_ref(&lo)), None);
        // Wi-Fi was first; wired appears later.
        assert!(reselect_reason(&wifi, "", &[wifi.clone(), en0.clone()]).is_some());
        // ...but an explicitly configured Wi-Fi stays.
        assert_eq!(
            reselect_reason(&wifi, "wlan0", &[wifi.clone(), en0.clone()]),
            None
        );
        // DHCP address change or interface gone: always.
        let mut moved = en0.clone();
        moved.ipv4 = Some(Ipv4Addr::new(10, 0, 0, 99));
        assert!(reselect_reason(&en0, "en0", &[moved])
            .unwrap()
            .contains("10.0.0.99"));
        assert!(reselect_reason(&en0, "en0", std::slice::from_ref(&lo)).is_some());
        // The configured interface comes back after an auto fallback.
        assert!(reselect_reason(&wifi, "en0", &[wifi.clone(), en0.clone()])
            .unwrap()
            .contains("configured"));
    }

    #[test]
    fn interfaces_listing() {
        let l = vec![
            ni("lo0", Some([127, 0, 0, 1]), true, true, true),
            ni("en3", None, true, false, true),
            wifi("en0", [192, 168, 1, 50]),
        ];
        let v = interfaces_json(&l, "en0");
        let a = v.as_array().unwrap();
        assert_eq!(a.len(), 2, "interfaces without IPv4 are left out");
        assert_eq!(a[0]["name"], "lo0");
        assert_eq!(a[0]["selected"], false);
        assert_eq!(a[1]["ip"], "192.168.1.50");
        assert_eq!(a[1]["wireless"], true);
        assert_eq!(a[1]["selected"], true);
    }

    #[test]
    fn usable_mac_rejects_zero() {
        let mut i = ni("lo", None, true, true, false);
        i.mac = Some([0; 6]);
        assert_eq!(i.usable_mac(), None);
        i.mac = Some([0, 1, 2, 3, 4, 5]);
        assert_eq!(i.usable_mac(), Some([0, 1, 2, 3, 4, 5]));
    }

    #[test]
    fn enumerates_loopback() {
        let l = list().unwrap();
        let lo = l.iter().find(|i| i.loopback).expect("a loopback interface");
        assert!(lo.up);
        assert!(!lo.wireless);
        assert_eq!(lo.ipv4, Some(Ipv4Addr::LOCALHOST));
    }
}
