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
