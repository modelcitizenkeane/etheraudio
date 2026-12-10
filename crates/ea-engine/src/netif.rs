// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Network interface enumeration (`getifaddrs`) and selection (SPEC 7).

use std::ffi::CStr;
use std::io;
use std::net::Ipv4Addr;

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
}

impl NetInterface {
    /// The MAC unless missing or all zero (loopback, tunnels).
    pub fn usable_mac(&self) -> Option<[u8; 6]> {
        self.mac.filter(|m| m.iter().any(|&b| b != 0))
    }
}

/// Enumerates interfaces with `getifaddrs`, merging the per-address entries
/// by name, in the order the OS reports them.
pub fn list() -> io::Result<Vec<NetInterface>> {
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

fn is_wired_name(name: &str) -> bool {
    name.starts_with("en") || name.starts_with("eth")
}

/// Automatic choice (SPEC 7): the first up, non-loopback interface with an
/// IPv4 address and multicast, preferring wired-style names (en*, eth*,
/// enp*). Falls back to any up non-loopback IPv4 interface.
pub fn pick_auto(list: &[NetInterface]) -> Option<&NetInterface> {
    let candidates = || {
        list.iter()
            .filter(|i| i.up && !i.loopback && i.ipv4.is_some())
    };
    candidates()
        .filter(|i| i.multicast)
        .find(|i| is_wired_name(&i.name))
        .or_else(|| candidates().find(|i| i.multicast))
        .or_else(|| candidates().next())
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
    /// A problem to show in the status (configured interface missing,
    /// loopback fallback).
    pub warning: Option<String>,
}

/// Start-up selection that never settles on loopback by itself: the
/// configured interface if it exists with IPv4; otherwise (with a warning
/// when a name was configured) [`pick_auto`]. Returns None when no usable
/// non-loopback interface exists yet; the caller waits and retries (at
/// boot, launchd starts the engine before DHCP is done), and only then
/// falls back with [`loopback_fallback`].
pub fn select_startup(list: &[NetInterface], wanted: &str) -> Option<Selected> {
    let mut warning = None;
    if !wanted.is_empty() {
        match select(list, wanted) {
            Ok(i) => {
                return Some(Selected {
                    iface: i,
                    auto: false,
                    warning: None,
                })
            }
            Err(e) => warning = Some(format!("{e}; using automatic selection")),
        }
    }
    pick_auto(list).map(|i| Selected {
        iface: i.clone(),
        auto: true,
        warning,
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
    let what = if wanted.is_empty() {
        "no usable network interface".to_string()
    } else {
        format!("network interface {wanted:?} is not usable and no other was found")
    };
    Ok(Selected {
        warning: Some(format!("{what}; using loopback {}", lo.name)),
        iface: lo,
        auto: true,
    })
}

/// Why the running engine should restart to select its interface again,
/// or None. Checked every few seconds: the selected interface vanished or
/// its IPv4 address changed (DHCP); or it was chosen automatically and a
/// better one is now available (the configured interface, a non-loopback
/// one while on loopback, or a wired one while on a non-wired one).
pub fn reselect_reason(
    current: &NetInterface,
    auto: bool,
    wanted: &str,
    list: &[NetInterface],
) -> Option<String> {
    match list.iter().find(|i| i.name == current.name) {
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
        _ => {}
    }
    if !auto {
        return None;
    }
    if !wanted.is_empty() && wanted != current.name {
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
    let better = current.loopback
        || (!is_wired_name(&current.name) && is_wired_name(&best.name) && best.multicast);
    better.then(|| format!("network interface {} is available", best.name))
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
        }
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
        assert_eq!(select_startup(&boot, ""), None);
        let fb = loopback_fallback(&boot, "").unwrap();
        assert_eq!(fb.iface.name, "lo0");
        assert!(fb.auto && fb.warning.unwrap().contains("loopback"));
        let up = vec![
            lo.clone(),
            ni("en0", Some([10, 0, 0, 7]), true, false, true),
        ];
        let s = select_startup(&up, "").unwrap();
        assert_eq!(
            (s.iface.name.as_str(), s.auto, s.warning),
            ("en0", true, None)
        );
        // A missing configured interface falls back to auto with a warning.
        let s = select_startup(&up, "en7").unwrap();
        assert_eq!(s.iface.name, "en0");
        assert!(s.auto && s.warning.unwrap().contains("en7"));
        assert!(select_startup(&boot, "en7").is_none());
        // An explicit loopback name is honoured (tests, offline use).
        let s = select_startup(&up, "lo0").unwrap();
        assert_eq!((s.iface.name.as_str(), s.auto), ("lo0", false));
    }

    #[test]
    fn reselection_decisions() {
        let lo = ni("lo0", Some([127, 0, 0, 1]), true, true, false);
        let en0 = ni("en0", Some([10, 0, 0, 7]), true, false, true);
        let wifi = ni("wlan0", Some([10, 0, 1, 7]), true, false, true);
        // Stable: nothing to do.
        assert_eq!(
            reselect_reason(&en0, true, "", &[lo.clone(), en0.clone()]),
            None
        );
        assert_eq!(
            reselect_reason(&lo, false, "lo0", &[lo.clone(), en0.clone()]),
            None
        );
        // Loopback fallback, then Ethernet gets an address.
        assert!(reselect_reason(&lo, true, "", &[lo.clone(), en0.clone()])
            .unwrap()
            .contains("en0"));
        assert_eq!(
            reselect_reason(&lo, true, "", std::slice::from_ref(&lo)),
            None
        );
        // Wi-Fi was first; wired appears later.
        assert!(reselect_reason(&wifi, true, "", &[wifi.clone(), en0.clone()]).is_some());
        // ...but an explicitly configured Wi-Fi stays.
        assert_eq!(
            reselect_reason(&wifi, false, "wlan0", &[wifi.clone(), en0.clone()]),
            None
        );
        // DHCP address change or interface gone: always.
        let mut moved = en0.clone();
        moved.ipv4 = Some(Ipv4Addr::new(10, 0, 0, 99));
        assert!(reselect_reason(&en0, false, "en0", &[moved])
            .unwrap()
            .contains("10.0.0.99"));
        assert!(reselect_reason(&en0, false, "en0", std::slice::from_ref(&lo)).is_some());
        // The configured interface comes back after an auto fallback.
        assert!(
            reselect_reason(&wifi, true, "en0", &[wifi.clone(), en0.clone()])
                .unwrap()
                .contains("configured")
        );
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
        assert_eq!(lo.ipv4, Some(Ipv4Addr::LOCALHOST));
    }
}
