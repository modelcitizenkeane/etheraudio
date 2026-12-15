// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Facts about the network interface that the OS reports without root
//! (SPEC 7.9): what kind of adapter it is (built-in, Thunderbolt or PCIe,
//! USB with vendor and product, Wi-Fi), link speed, duplex and MTU, the
//! traffic counters, and the macOS application firewall. Called only from
//! the `ea-netguard` thread (adapter and link every 30 s, counters every
//! 2 s, firewall every 10 minutes or when asked).
//!
//! The adapter kind comes from the IORegistry: the interface's service and
//! its ancestors in the IOService plane ([`IoEntry`], read by
//! [`io_chain`]), classified by the pure [`classify`].
//!
//! macOS: `SIOCGIFXMEDIA` gives the media word (subtype, duplex, flow
//! control, energy-efficient Ethernet) for most Ethernet drivers. USB CDC
//! ECM adapters report no subtype at all (`IFM_NONE`); then the speed
//! comes from `if_data.ifi_baudrate` (getifaddrs), and duplex stays
//! unknown, never "half". Linux: `/sys/class/net/<if>/{speed,duplex,mtu}`.

use crate::igmp::LinkCheck;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Duplex {
    Full,
    Half,
}

impl Duplex {
    pub fn as_str(self) -> &'static str {
        match self {
            Duplex::Full => "full",
            Duplex::Half => "half",
        }
    }
}

/// What the media word says. `None` = not reported.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MediaFacts {
    pub active: Option<bool>,
    pub speed_mbps: Option<u64>,
    pub duplex: Option<Duplex>,
    pub flow_control: Option<bool>,
    pub eee: Option<bool>,
}

/// The link of one interface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LinkFacts {
    pub active: Option<bool>,
    pub speed_mbps: Option<u64>,
    pub duplex: Option<Duplex>,
    pub mtu: Option<u32>,
}

/// What kind of network adapter an interface is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IfKind {
    BuiltinEthernet,
    /// Not built in, on PCIe: a Thunderbolt adapter or dock, or a PCIe card.
    Thunderbolt,
    Usb,
    WiFi,
    Bridge,
    /// No IORegistry service (tunnels, VPNs, other software interfaces).
    Virtual,
    Loopback,
    #[default]
    Unknown,
}

impl IfKind {
    pub fn as_str(self) -> &'static str {
        match self {
            IfKind::BuiltinEthernet => "builtin_ethernet",
            IfKind::Thunderbolt => "thunderbolt",
            IfKind::Usb => "usb",
            IfKind::WiFi => "wifi",
            IfKind::Bridge => "bridge",
            IfKind::Virtual => "virtual",
            IfKind::Loopback => "loopback",
            IfKind::Unknown => "unknown",
        }
    }

    /// Plain words for people.
    pub fn text(self) -> &'static str {
        match self {
            IfKind::BuiltinEthernet => "Built-in Ethernet",
            IfKind::Thunderbolt => "Thunderbolt or PCIe Ethernet adapter",
            IfKind::Usb => "USB Ethernet adapter",
            IfKind::WiFi => "Wi-Fi",
            IfKind::Bridge => "Network bridge",
            IfKind::Virtual => "Virtual network interface",
            IfKind::Loopback => "Loopback (this Mac only)",
            IfKind::Unknown => "Ethernet adapter",
        }
    }
}

/// One IORegistry entry on the way from the interface to the root (index 0
/// is the interface itself). Only the properties the classification uses.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IoEntry {
    /// Registry entry name (`BCM5701Enet`, `AppleUserECM`, ...).
    pub name: String,
    /// IOKit class name.
    pub class: String,
    /// Conforms to `IOUSBHostDevice`.
    pub usb_device: bool,
    /// Conforms to `IOPCIDevice`.
    pub pci_device: bool,
    /// `IOBuiltin`.
    pub builtin: Option<bool>,
    /// `IOLinkSpeed` (bit/s) of a network controller.
    pub link_speed_bps: Option<u64>,
    /// `IOVendor` and `IOModel` of a network controller.
    pub io_vendor: Option<String>,
    pub io_model: Option<String>,
    /// USB device properties: `idVendor`, `idProduct`, `kUSBVendorString`
    /// (or `USB Vendor Name`), `kUSBProductString` (or `USB Product Name`),
    /// `UsbLinkSpeed` (bit/s) and `bDeviceClass` (9 = hub).
    pub vendor_id: Option<u16>,
    pub product_id: Option<u16>,
    pub usb_vendor: Option<String>,
    pub usb_product: Option<String>,
    pub usb_link_bps: Option<u64>,
    pub device_class: Option<u8>,
}

/// A USB Ethernet adapter.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsbInfo {
    pub vendor_id: Option<u16>,
    pub product_id: Option<u16>,
    pub vendor: Option<String>,
    pub product: Option<String>,
    /// The adapter's own USB link (bit/s).
    pub link_bps: Option<u64>,
    /// The slowest USB link between the adapter and the Mac (adapter and
    /// hubs), bit/s.
    pub slowest_bps: Option<u64>,
    /// USB hubs between the adapter and the Mac (a dock counts).
    pub hubs: u32,
}

/// What [`classify`] finds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Classified {
    pub kind: IfKind,
    pub usb: Option<UsbInfo>,
    /// The driver: the network controller's registry name.
    pub driver: Option<String>,
    /// `IOVendor IOModel` of the controller, when it reports them.
    pub controller: Option<String>,
    /// The controller's `IOLinkSpeed` in Mbit/s (0 is not reported).
    pub controller_mbps: Option<u64>,
}

/// Classifies an interface from its IORegistry chain (pure).
pub fn classify(name: &str, loopback: bool, wireless: bool, chain: &[IoEntry]) -> Classified {
    let mut c = Classified::default();
    if loopback {
        c.kind = IfKind::Loopback;
        return c;
    }
    let up = chain.get(1..).unwrap_or(&[]);
    c.driver = up
        .iter()
        .find(|e| {
            !e.class.starts_with("IOSkywalk") && !e.name.starts_with("IOSkywalk") && !e.usb_device
        })
        .map(|e| e.name.clone())
        .filter(|n| !n.is_empty());
    c.controller = up
        .iter()
        .find(|e| e.io_vendor.is_some() || e.io_model.is_some())
        .map(|e| {
            [e.io_vendor.as_deref(), e.io_model.as_deref()]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" ")
        });
    c.controller_mbps = up
        .iter()
        .filter_map(|e| e.link_speed_bps)
        .find(|b| *b > 0)
        .map(|b| b / 1_000_000);
    let wlan = chain
        .iter()
        .any(|e| e.class.contains("WLAN") || e.class.contains("80211"));
    if wireless || wlan {
        c.kind = IfKind::WiFi;
        return c;
    }
    if chain.is_empty() {
        c.kind = if name.starts_with("bridge") {
            IfKind::Bridge
        } else {
            IfKind::Virtual
        };
        return c;
    }
    let mut usb = chain.iter().filter(|e| e.usb_device);
    if let Some(a) = usb.next() {
        let hubs = usb.filter(|e| e.device_class == Some(9)).count() as u32;
        let slowest = chain
            .iter()
            .filter(|e| e.usb_device)
            .filter_map(|e| e.usb_link_bps)
            .filter(|b| *b > 0)
            .min();
        c.kind = IfKind::Usb;
        c.usb = Some(UsbInfo {
            vendor_id: a.vendor_id,
            product_id: a.product_id,
            vendor: a.usb_vendor.clone(),
            product: a.usb_product.clone(),
            link_bps: a.usb_link_bps,
            slowest_bps: slowest,
            hubs,
        });
        return c;
    }
    c.kind = if chain[0].builtin == Some(true) {
        IfKind::BuiltinEthernet
    } else if chain
        .iter()
        .any(|e| e.pci_device || e.class.contains("Thunderbolt"))
    {
        IfKind::Thunderbolt
    } else {
        IfKind::Unknown
    };
    c
}

/// Plain words for a USB link speed: "USB 3 (5 Gbit/s)".
pub fn usb_speed_text(bps: u64) -> String {
    let rate = if bps >= 1_000_000_000 {
        format!("{} Gbit/s", bps / 1_000_000_000)
    } else if bps >= 1_000_000 && bps % 1_000_000 == 0 {
        format!("{} Mbit/s", bps / 1_000_000)
    } else {
        format!("{:.1} Mbit/s", bps as f64 / 1e6)
    };
    let gen = match bps {
        0..=12_000_000 => "USB 1",
        12_000_001..=480_000_000 => "USB 2",
        480_000_001..=20_000_000_000 => "USB 3",
        _ => "USB4",
    };
    format!("{gen} ({rate})")
}

/// Counters and settings from the interface's `if_data`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IfData {
    /// `ifi_baudrate`, bit/s (0 = not reported).
    pub baudrate: u64,
    pub mtu: u32,
    /// Bytes received and sent (32-bit counters on macOS: they wrap).
    pub ibytes: u64,
    pub obytes: u64,
    /// Multicast packets received.
    pub imcasts: u64,
}

/// Everything the network check knows about the interface.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IfFacts {
    pub name: String,
    pub kind: IfKind,
    pub usb: Option<UsbInfo>,
    pub driver: Option<String>,
    pub controller: Option<String>,
    pub link: LinkFacts,
    pub flow_control: Option<bool>,
    /// Energy Efficient Ethernet active (only from a media word with a
    /// subtype; unknown otherwise).
    pub eee: Option<bool>,
    /// Where the speed came from: `media`, `driver` (IOLinkSpeed) or
    /// `baudrate`.
    pub speed_source: Option<&'static str>,
}

/// Puts the facts together (pure): speed from the media word, else the
/// controller's `IOLinkSpeed`, else `ifi_baudrate`.
pub fn facts_from(
    name: &str,
    c: Classified,
    media: Option<(i32, i32)>,
    data: Option<IfData>,
) -> IfFacts {
    let m = media.map(|(a, s)| decode_media(a, s)).unwrap_or_default();
    let baud = data.map(|d| d.baudrate / 1_000_000).filter(|m| *m > 0);
    let (speed, source) = if let Some(s) = m.speed_mbps {
        (Some(s), Some("media"))
    } else if let Some(s) = c.controller_mbps {
        (Some(s), Some("driver"))
    } else if let Some(s) = baud {
        (Some(s), Some("baudrate"))
    } else {
        (None, None)
    };
    let loopback = c.kind == IfKind::Loopback;
    IfFacts {
        name: name.to_owned(),
        kind: c.kind,
        usb: c.usb,
        driver: c.driver,
        controller: c.controller,
        link: LinkFacts {
            active: m.active,
            speed_mbps: if loopback { None } else { speed },
            duplex: m.duplex,
            mtu: data.map(|d| d.mtu).filter(|m| *m > 0),
        },
        flow_control: m.flow_control,
        eee: m.eee,
        speed_source: if loopback { None } else { source },
    }
}

/// The facts of interface `name` (best effort; unknown fields None). Asks
/// the IORegistry, so it runs only on the netguard thread.
pub fn interface_facts(name: &str, loopback: bool, wireless: bool) -> IfFacts {
    let chain = if loopback {
        Vec::new()
    } else {
        imp::io_chain(name)
    };
    let c = classify(name, loopback, wireless, &chain);
    facts_from(name, c, imp::media(name), imp::if_data(name))
}

/// The traffic counters of interface `name`.
pub fn if_data(name: &str) -> Option<IfData> {
    imp::if_data(name)
}

// ---------------------------------------------------------------- firewall

/// The macOS application firewall.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FirewallState {
    #[default]
    Unknown,
    Off,
    On,
    /// "Block all incoming connections".
    BlockAll,
}

impl FirewallState {
    pub fn as_str(self) -> &'static str {
        match self {
            FirewallState::Unknown => "unknown",
            FirewallState::Off => "off",
            FirewallState::On => "on",
            FirewallState::BlockAll => "block_all",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FirewallFacts {
    pub state: FirewallState,
    /// Some(false): `--getappblocked` says "is blocked", or `--listapps`
    /// lists the engine with "Block incoming connections". Some(true):
    /// `--listapps` lists it with "Allow incoming connections". None
    /// otherwise: `--getappblocked` says "is permitted" for any path that
    /// is not blocked, even one that does not exist, so that alone proves
    /// nothing.
    pub engine_allowed: Option<bool>,
    /// "Automatically allow downloaded signed software".
    pub allow_signed: Option<bool>,
    /// The engine is signed with a certificate (Developer ID or Apple),
    /// which the automatic allowing needs; ad hoc signed builds are not.
    pub engine_signed: Option<bool>,
}

/// `socketfilterfw --getglobalstate`: "Firewall is disabled. (State = 0)".
pub fn parse_global_state(out: &str) -> FirewallState {
    let Some(i) = out.find("(State = ") else {
        return FirewallState::Unknown;
    };
    match out[i + 9..].chars().next() {
        Some('0') => FirewallState::Off,
        Some('1') => FirewallState::On,
        Some('2') => FirewallState::BlockAll,
        _ => FirewallState::Unknown,
    }
}

/// `--getblockall`: "Firewall has block all state set to disabled."
pub fn parse_block_all(out: &str) -> Option<bool> {
    let l = out.to_ascii_lowercase();
    if !l.contains("block all") {
        return None;
    }
    if l.contains("set to enabled") {
        Some(true)
    } else if l.contains("set to disabled") {
        Some(false)
    } else {
        None
    }
}

/// `--getallowsigned`: the "downloaded signed software" line.
pub fn parse_allow_signed(out: &str) -> Option<bool> {
    let line = out
        .lines()
        .find(|l| l.contains("downloaded signed software"))?;
    if line.contains("ENABLED") {
        Some(true)
    } else if line.contains("DISABLED") {
        Some(false)
    } else {
        None
    }
}

/// `--getappblocked PATH`: true only for "... is blocked.". "is
/// permitted." is printed for every path that is not blocked, listed or
/// not (even one that does not exist), so it is not proof of an allow
/// rule.
pub fn parse_app_blocked(out: &str) -> bool {
    out.trim_end().ends_with("is blocked.")
}

/// `--listapps`: the rule for `path`. Some(true) "Allow incoming
/// connections", Some(false) "Block incoming connections", None when the
/// path is not listed or the output is not understood.
pub fn parse_listapps(out: &str, path: &str) -> Option<bool> {
    let mut lines = out.lines();
    while let Some(l) = lines.next() {
        let Some((n, p)) = l.split_once(" : ") else {
            continue;
        };
        if n.trim().parse::<u32>().is_err() || p.trim() != path {
            continue;
        }
        let rule = lines.next()?;
        return if rule.contains("Allow incoming connections") {
            Some(true)
        } else if rule.contains("Block incoming connections") {
            Some(false)
        } else {
            None
        };
    }
    None
}

/// `codesign --display --verbose=2 PATH` (its standard error): Some(true)
/// when signed with a certificate (an `Authority=` line), Some(false) when
/// ad hoc signed or not signed, None otherwise.
pub fn parse_codesign(out: &str) -> Option<bool> {
    if out.lines().any(|l| l.trim() == "Signature=adhoc") || out.contains("not signed at all") {
        Some(false)
    } else if out.lines().any(|l| l.starts_with("Authority=")) {
        Some(true)
    } else {
        None
    }
}

/// The answers of `socketfilterfw` and `codesign` about the firewall and
/// the engine at `exe`.
#[derive(Clone, Copy, Debug, Default)]
pub struct FirewallAnswers<'a> {
    pub global: Option<&'a str>,
    pub block_all: Option<&'a str>,
    pub allow_signed: Option<&'a str>,
    /// `--getappblocked EXE`.
    pub app: Option<&'a str>,
    /// `--listapps`.
    pub listapps: Option<&'a str>,
    /// `codesign --display --verbose=2 EXE`.
    pub codesign: Option<&'a str>,
}

/// Puts the firewall answers together (pure).
pub fn firewall_from(a: &FirewallAnswers, exe: &str) -> FirewallFacts {
    let mut state = a.global.map_or(FirewallState::Unknown, parse_global_state);
    if state == FirewallState::On && a.block_all.and_then(parse_block_all) == Some(true) {
        state = FirewallState::BlockAll;
    }
    let blocked = a.app.is_some_and(parse_app_blocked);
    let listed = a.listapps.and_then(|o| parse_listapps(o, exe));
    FirewallFacts {
        state,
        engine_allowed: if blocked { Some(false) } else { listed },
        allow_signed: a.allow_signed.and_then(parse_allow_signed),
        engine_signed: a.codesign.and_then(parse_codesign),
    }
}

/// Asks the application firewall about itself and about `exe` (no root
/// needed; each question has a 2 s time limit).
pub fn firewall_facts(exe: &std::path::Path) -> FirewallFacts {
    imp::firewall_facts(exe)
}

const IFM_ETHER: i32 = 0x20;
const IFM_NMASK: i32 = 0xe0;
const IFM_TMASK_COMPAT: i32 = 0x1f;
const IFM_TMASK_EXT: i32 = 0x000f_0000;
const IFM_TMASK_EXT_SHIFT: u32 = 11;
const IFM_FDX: i32 = 0x0010_0000;
const IFM_HDX: i32 = 0x0020_0000;
const IFM_FLOW: i32 = 0x0040_0000;
const IFM_EEE: i32 = 0x0080_0000;
const IFM_AVALID: i32 = 0x1;
const IFM_ACTIVE: i32 = 0x2;

/// The Ethernet subtype number of a media word (`IFM_X_SUBTYPE` undone).
fn subtype(active: i32) -> i32 {
    (active & IFM_TMASK_COMPAT) | ((active & IFM_TMASK_EXT) >> IFM_TMASK_EXT_SHIFT)
}

/// Speed in Mbit/s of an Ethernet media subtype (`net/if_media.h`).
fn subtype_mbps(st: i32) -> Option<u64> {
    Some(match st {
        17 => 1, // HomePNA 1.0
        3 | 4 | 5 | 12 | 13 => 10,
        6..=10 | 52 | 62 => 100,
        11 | 14 | 15 | 16 | 24 | 25 | 41 => 1000,
        22 | 32 | 36 | 63 => 2500,
        23 | 64 | 69 | 70 => 5000,
        18..=21 | 26..=29 | 33 | 34 | 35 | 42 | 59 => 10_000,
        30 => 20_000,
        40 | 53 | 54 | 55 | 58 | 60 | 61 | 65..=68 | 71 | 86 => 25_000,
        37 | 38 | 43 | 44 | 45 | 72 | 73 | 74 => 40_000,
        39 | 56 | 57 | 75..=85 | 87 | 88 => 50_000,
        51 => 56_000,
        47..=50 | 89..=102 => 100_000,
        103..=112 => 200_000,
        113..=117 => 400_000,
        _ => return None,
    })
}

/// Decodes `ifm_active` and `ifm_status` (pure). Duplex, flow control and
/// EEE are only reported when the word names a subtype: a driver that
/// reports `IFM_NONE` says nothing about them.
pub fn decode_media(active: i32, status: i32) -> MediaFacts {
    let link = (status & IFM_AVALID != 0).then_some(status & IFM_ACTIVE != 0);
    if active & IFM_NMASK != IFM_ETHER {
        return MediaFacts {
            active: link,
            ..MediaFacts::default()
        };
    }
    let Some(speed) = subtype_mbps(subtype(active)) else {
        return MediaFacts {
            active: link,
            ..MediaFacts::default()
        };
    };
    let duplex = if active & IFM_FDX != 0 {
        Some(Duplex::Full)
    } else if active & IFM_HDX != 0 {
        Some(Duplex::Half)
    } else {
        None
    };
    MediaFacts {
        active: link,
        speed_mbps: Some(speed),
        duplex,
        flow_control: Some(active & IFM_FLOW != 0),
        eee: Some(active & IFM_EEE != 0),
    }
}

/// The querier's view of a link (SPEC 7.9): a querier receives every
/// multicast group on the network (snooping switches forward all groups to
/// the querier's port), so `auto` mode only steps in on 1 Gbit/s or faster.
/// A gigabit link with unreported duplex counts as full duplex (gigabit
/// Ethernet over copper is full duplex in practice).
pub fn link_check(f: &LinkFacts) -> LinkCheck {
    if f.active == Some(false) {
        return LinkCheck::Down;
    }
    if f.duplex == Some(Duplex::Half) {
        return LinkCheck::HalfDuplex;
    }
    match f.speed_mbps {
        Some(s) if s >= 1000 => LinkCheck::Ok,
        Some(s) if s > 0 => LinkCheck::Slow(s),
        _ => LinkCheck::Unknown,
    }
}

/// Runs a firewall query with a time limit; its standard output, or its
/// standard error when `stderr`.
#[cfg(target_os = "macos")]
fn run_limited(program: &str, args: &[&std::ffi::OsStr], stderr: bool) -> Option<String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    let mut child = Command::new(program)
        .args(args)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(if stderr {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .stderr(if stderr {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut out = String::new();
    if stderr {
        child.stderr.take()?.read_to_string(&mut out).ok()?;
    } else {
        child.stdout.take()?.read_to_string(&mut out).ok()?;
    }
    Some(out)
}

#[cfg(target_vendor = "apple")]
mod imp {
    use super::{FirewallFacts, IfData, IoEntry};
    use std::ffi::{c_char, c_void, CStr, CString};

    /// `struct ifmediareq` (`#pragma pack(4)`, 44 bytes).
    #[repr(C, packed(4))]
    struct IfMediaReq {
        ifm_name: [libc::c_char; 16],
        ifm_current: libc::c_int,
        ifm_mask: libc::c_int,
        ifm_status: libc::c_int,
        ifm_active: libc::c_int,
        ifm_count: libc::c_int,
        ifm_ulist: *mut libc::c_int,
    }

    const _: () = assert!(std::mem::size_of::<IfMediaReq>() == 44);

    /// `_IOWR('i', 72, struct ifmediareq)`.
    const SIOCGIFXMEDIA: libc::c_ulong = 0xC02C_6948;

    /// `ifm_active` and `ifm_status`.
    pub fn media(name: &str) -> Option<(i32, i32)> {
        if name.len() >= 16 {
            return None;
        }
        // SAFETY: plain socket call.
        let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0) };
        if fd < 0 {
            return None;
        }
        // SAFETY: zeroed is a valid ifmediareq (null list, count 0).
        let mut req: IfMediaReq = unsafe { std::mem::zeroed() };
        for (d, s) in req.ifm_name.iter_mut().zip(name.bytes()) {
            *d = s as libc::c_char;
        }
        // SAFETY: valid fd and request of the size the ioctl expects.
        let rc = unsafe { libc::ioctl(fd, SIOCGIFXMEDIA, &mut req as *mut IfMediaReq) };
        // SAFETY: closing our own fd.
        unsafe { libc::close(fd) };
        (rc == 0).then_some((req.ifm_active, req.ifm_status))
    }

    /// `if_data` from getifaddrs' AF_LINK entry.
    pub fn if_data(name: &str) -> Option<IfData> {
        let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
        // SAFETY: getifaddrs fills a list that is freed below.
        if unsafe { libc::getifaddrs(&mut ifap) } != 0 {
            return None;
        }
        let mut out = None;
        let mut p = ifap;
        while !p.is_null() {
            // SAFETY: walking the list getifaddrs returned.
            let a = unsafe { &*p };
            p = a.ifa_next;
            if a.ifa_addr.is_null() || a.ifa_data.is_null() {
                continue;
            }
            // SAFETY: non-null entries from getifaddrs.
            let fam = i32::from(unsafe { (*a.ifa_addr).sa_family });
            let n = unsafe { CStr::from_ptr(a.ifa_name) };
            if fam != libc::AF_LINK || n.to_bytes() != name.as_bytes() {
                continue;
            }
            // SAFETY: for AF_LINK entries ifa_data points to a struct if_data.
            let d = unsafe { std::ptr::read_unaligned(a.ifa_data.cast::<libc::if_data>()) };
            out = Some(IfData {
                baudrate: u64::from(d.ifi_baudrate),
                mtu: d.ifi_mtu,
                ibytes: u64::from(d.ifi_ibytes),
                obytes: u64::from(d.ifi_obytes),
                imcasts: u64::from(d.ifi_imcasts),
            });
            break;
        }
        // SAFETY: frees the list from getifaddrs.
        unsafe { libc::freeifaddrs(ifap) };
        out
    }

    type CFTypeRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFIndex = isize;
    type IoObject = libc::c_uint;
    type KernReturn = libc::c_int;
    const UTF8: u32 = 0x0800_0100;
    const K_CF_NUMBER_SINT64: CFIndex = 4;

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringCreateWithCString(a: *const c_void, s: *const c_char, enc: u32) -> CFStringRef;
        fn CFStringGetCString(s: CFStringRef, buf: *mut c_char, size: CFIndex, enc: u32) -> u8;
        fn CFGetTypeID(cf: CFTypeRef) -> usize;
        fn CFStringGetTypeID() -> usize;
        fn CFNumberGetTypeID() -> usize;
        fn CFBooleanGetTypeID() -> usize;
        fn CFNumberGetValue(n: CFTypeRef, ty: CFIndex, out: *mut c_void) -> u8;
        fn CFBooleanGetValue(b: CFTypeRef) -> u8;
        fn CFRelease(cf: CFTypeRef);
    }

    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOBSDNameMatching(main: libc::c_uint, options: u32, name: *const c_char) -> *mut c_void;
        fn IOServiceGetMatchingService(main: libc::c_uint, matching: *const c_void) -> IoObject;
        fn IORegistryEntryGetParentEntry(
            entry: IoObject,
            plane: *const c_char,
            parent: *mut IoObject,
        ) -> KernReturn;
        fn IORegistryEntryGetName(entry: IoObject, name: *mut c_char) -> KernReturn;
        fn IOObjectGetClass(obj: IoObject, class: *mut c_char) -> KernReturn;
        fn IOObjectConformsTo(obj: IoObject, class: *const c_char) -> u32;
        fn IORegistryEntryCreateCFProperty(
            entry: IoObject,
            key: CFStringRef,
            allocator: *const c_void,
            options: u32,
        ) -> CFTypeRef;
        fn IOObjectRelease(obj: IoObject) -> KernReturn;
    }

    /// A property of `entry`, converted by `f` (None if missing).
    fn prop<T>(entry: IoObject, key: &str, f: impl FnOnce(CFTypeRef) -> Option<T>) -> Option<T> {
        let k = CString::new(key).ok()?;
        // SAFETY: Create-rule key and value, both released here.
        unsafe {
            let ks = CFStringCreateWithCString(std::ptr::null(), k.as_ptr(), UTF8);
            if ks.is_null() {
                return None;
            }
            let v = IORegistryEntryCreateCFProperty(entry, ks, std::ptr::null(), 0);
            CFRelease(ks);
            if v.is_null() {
                return None;
            }
            let out = f(v);
            CFRelease(v);
            out
        }
    }

    fn num(entry: IoObject, key: &str) -> Option<i64> {
        prop(entry, key, |v| {
            // SAFETY: v is a live CF object; the type is checked first.
            unsafe {
                if CFGetTypeID(v) != CFNumberGetTypeID() {
                    return None;
                }
                let mut n: i64 = 0;
                (CFNumberGetValue(v, K_CF_NUMBER_SINT64, (&mut n as *mut i64).cast()) != 0)
                    .then_some(n)
            }
        })
    }

    fn string(entry: IoObject, key: &str) -> Option<String> {
        prop(entry, key, |v| {
            // SAFETY: v is a live CF object; the type is checked first.
            unsafe {
                if CFGetTypeID(v) != CFStringGetTypeID() {
                    return None;
                }
                let mut buf = [0 as c_char; 256];
                (CFStringGetCString(v, buf.as_mut_ptr(), buf.len() as CFIndex, UTF8) != 0)
                    .then(|| CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned())
            }
        })
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    }

    fn boolean(entry: IoObject, key: &str) -> Option<bool> {
        prop(entry, key, |v| {
            // SAFETY: v is a live CF object; the type is checked first.
            unsafe { (CFGetTypeID(v) == CFBooleanGetTypeID()).then(|| CFBooleanGetValue(v) != 0) }
        })
    }

    fn entry(obj: IoObject) -> IoEntry {
        let mut name = [0 as c_char; 128];
        let mut class = [0 as c_char; 128];
        // SAFETY: io_name_t buffers of 128 bytes.
        let (name, class) = unsafe {
            let n = if IORegistryEntryGetName(obj, name.as_mut_ptr()) == 0 {
                CStr::from_ptr(name.as_ptr()).to_string_lossy().into_owned()
            } else {
                String::new()
            };
            let c = if IOObjectGetClass(obj, class.as_mut_ptr()) == 0 {
                CStr::from_ptr(class.as_ptr())
                    .to_string_lossy()
                    .into_owned()
            } else {
                String::new()
            };
            (n, c)
        };
        // SAFETY: valid object and NUL-terminated class names.
        let usb_device = unsafe { IOObjectConformsTo(obj, c"IOUSBHostDevice".as_ptr()) != 0 };
        let pci_device = unsafe { IOObjectConformsTo(obj, c"IOPCIDevice".as_ptr()) != 0 };
        let mut e = IoEntry {
            name,
            class,
            usb_device,
            pci_device,
            builtin: boolean(obj, "IOBuiltin"),
            link_speed_bps: num(obj, "IOLinkSpeed").and_then(|n| u64::try_from(n).ok()),
            io_vendor: string(obj, "IOVendor"),
            io_model: string(obj, "IOModel"),
            ..IoEntry::default()
        };
        if usb_device {
            e.vendor_id = num(obj, "idVendor").and_then(|n| u16::try_from(n).ok());
            e.product_id = num(obj, "idProduct").and_then(|n| u16::try_from(n).ok());
            e.usb_vendor =
                string(obj, "kUSBVendorString").or_else(|| string(obj, "USB Vendor Name"));
            e.usb_product =
                string(obj, "kUSBProductString").or_else(|| string(obj, "USB Product Name"));
            e.usb_link_bps = num(obj, "UsbLinkSpeed").and_then(|n| u64::try_from(n).ok());
            e.device_class = num(obj, "bDeviceClass").and_then(|n| u8::try_from(n).ok());
        }
        e
    }

    /// The interface's service and its ancestors (IOService plane), at
    /// most 40 entries. Empty if the interface has no service.
    pub fn io_chain(name: &str) -> Vec<IoEntry> {
        let Ok(n) = CString::new(name) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        // SAFETY: IOBSDNameMatching returns a dictionary that
        // IOServiceGetMatchingService consumes; every object obtained is
        // released once.
        unsafe {
            let matching = IOBSDNameMatching(0, 0, n.as_ptr());
            if matching.is_null() {
                return out;
            }
            let mut obj = IOServiceGetMatchingService(0, matching);
            while obj != 0 && out.len() < 40 {
                out.push(entry(obj));
                let mut parent: IoObject = 0;
                let rc = IORegistryEntryGetParentEntry(obj, c"IOService".as_ptr(), &mut parent);
                IOObjectRelease(obj);
                obj = if rc == 0 { parent } else { 0 };
            }
            if obj != 0 {
                IOObjectRelease(obj);
            }
        }
        out
    }

    const SOCKETFILTERFW: &str = "/usr/libexec/ApplicationFirewall/socketfilterfw";

    pub fn firewall_facts(exe: &std::path::Path) -> FirewallFacts {
        #[cfg(target_os = "macos")]
        {
            let q = |a: &str| super::run_limited(SOCKETFILTERFW, &[a.as_ref()], false);
            let global = q("--getglobalstate");
            let block_all = q("--getblockall");
            let allow_signed = q("--getallowsigned");
            let listapps = q("--listapps");
            let app = super::run_limited(
                SOCKETFILTERFW,
                &["--getappblocked".as_ref(), exe.as_os_str()],
                false,
            );
            // codesign prints the details on standard error.
            let codesign = super::run_limited(
                "/usr/bin/codesign",
                &[
                    "--display".as_ref(),
                    "--verbose=2".as_ref(),
                    exe.as_os_str(),
                ],
                true,
            );
            super::firewall_from(
                &super::FirewallAnswers {
                    global: global.as_deref(),
                    block_all: block_all.as_deref(),
                    allow_signed: allow_signed.as_deref(),
                    app: app.as_deref(),
                    listapps: listapps.as_deref(),
                    codesign: codesign.as_deref(),
                },
                &exe.to_string_lossy(),
            )
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = exe;
            FirewallFacts::default()
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::{FirewallFacts, IfData, IoEntry};

    fn read(name: &str, f: &str) -> Option<String> {
        std::fs::read_to_string(format!("/sys/class/net/{name}/{f}"))
            .ok()
            .map(|s| s.trim().to_owned())
    }

    /// No media word on Linux: speed and duplex come from `/sys` and are
    /// encoded as a media word so the decoding is shared.
    pub fn media(name: &str) -> Option<(i32, i32)> {
        let carrier = read(name, "carrier")?;
        let status = if carrier == "1" { 3 } else { 1 };
        let speed: i64 = read(name, "speed")
            .and_then(|s| s.parse().ok())
            .unwrap_or(-1);
        let subtype = match speed {
            10 => 3,
            100 => 6,
            1000 => 16,
            2500 => 22,
            5000 => 23,
            10000 => 21,
            _ => return Some((0x22, status)),
        };
        let duplex = match read(name, "duplex").as_deref() {
            Some("full") => 0x0010_0000,
            Some("half") => 0x0020_0000,
            _ => 0,
        };
        Some((0x20 | subtype | duplex, status))
    }

    pub fn if_data(name: &str) -> Option<IfData> {
        let stat = |f: &str| -> u64 {
            read(name, &format!("statistics/{f}"))
                .and_then(|s| s.parse().ok())
                .unwrap_or(0)
        };
        Some(IfData {
            baudrate: 0,
            mtu: read(name, "mtu")?.parse().ok()?,
            ibytes: stat("rx_bytes"),
            obytes: stat("tx_bytes"),
            imcasts: stat("multicast"),
        })
    }

    /// A USB adapter shows as one USB entry (no vendor details).
    pub fn io_chain(name: &str) -> Vec<IoEntry> {
        let dev = std::fs::canonicalize(format!("/sys/class/net/{name}/device")).ok();
        match dev {
            None => Vec::new(),
            Some(p) => {
                let usb = p.to_string_lossy().contains("/usb");
                vec![
                    IoEntry {
                        name: name.to_owned(),
                        ..IoEntry::default()
                    },
                    IoEntry {
                        usb_device: usb,
                        ..IoEntry::default()
                    },
                ]
            }
        }
    }

    pub fn firewall_facts(_exe: &std::path::Path) -> FirewallFacts {
        FirewallFacts::default()
    }
}

#[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
mod imp {
    use super::{FirewallFacts, IfData, IoEntry};

    pub fn media(_name: &str) -> Option<(i32, i32)> {
        None
    }

    pub fn if_data(_name: &str) -> Option<IfData> {
        None
    }

    pub fn io_chain(_name: &str) -> Vec<IoEntry> {
        Vec::new()
    }

    pub fn firewall_facts(_exe: &std::path::Path) -> FirewallFacts {
        FirewallFacts::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_words() {
        // en0 on the Mac mini: 1000baseT, full duplex, flow control.
        let m = decode_media(0x0050_0030, 0x3);
        assert_eq!(m.active, Some(true));
        assert_eq!(m.speed_mbps, Some(1000));
        assert_eq!(m.duplex, Some(Duplex::Full));
        assert_eq!(m.flow_control, Some(true));
        assert_eq!(m.eee, Some(false));
        // 100baseTX half duplex.
        let m = decode_media(0x20 | 6 | 0x0020_0000, 0x3);
        assert_eq!((m.speed_mbps, m.duplex), (Some(100), Some(Duplex::Half)));
        // EEE active.
        assert_eq!(decode_media(0x0090_0030, 0x3).eee, Some(true));
        // Link down.
        assert_eq!(decode_media(0x0010_0030, 0x1).active, Some(false));
        assert_eq!(decode_media(0x0010_0030, 0x0).active, None);
        // 2500baseT and an extended subtype (2500BaseSX = IFM_X(32)).
        assert_eq!(decode_media(0x20 | 22 | IFM_FDX, 3).speed_mbps, Some(2500));
        assert_eq!(
            decode_media(0x20 | 0x0001_0000 | IFM_FDX, 3).speed_mbps,
            Some(2500)
        );
        // IFM_X_SUBTYPE as in net/if_media.h.
        let x = |n: i32| (n & 0x1f) | ((n & (0x000f_0000 >> 11)) << 11);
        assert_eq!(subtype(x(52)), 52);
        // 100BaseT = IFM_X(52) is slow; 1000Base-KX (25), 1G SGMII = IFM_X(41),
        // 100M SGMII = IFM_X(62), 20GBase-KR2 (30), 400G = IFM_X(117).
        for (n, mbps) in [
            (52, 100),
            (62, 100),
            (25, 1000),
            (41, 1000),
            (30, 20_000),
            (51, 56_000),
            (98, 100_000),
            (117, 400_000),
        ] {
            assert_eq!(
                decode_media(0x20 | x(n) | IFM_FDX, 3).speed_mbps,
                Some(mbps),
                "{n}"
            );
        }
        assert_eq!(decode_media(0x20 | x(46) | IFM_FDX, 3).speed_mbps, None);
        // A USB ECM adapter: IFM_NONE says nothing about duplex or EEE.
        let m = decode_media(0x22, 0x3);
        assert_eq!(
            m,
            MediaFacts {
                active: Some(true),
                ..MediaFacts::default()
            }
        );
    }

    #[test]
    fn link_checks() {
        let f = |active, speed, duplex| LinkFacts {
            active,
            speed_mbps: speed,
            duplex,
            mtu: Some(1500),
        };
        assert_eq!(
            link_check(&f(Some(true), Some(1000), Some(Duplex::Full))),
            LinkCheck::Ok
        );
        assert_eq!(link_check(&f(Some(true), Some(1000), None)), LinkCheck::Ok);
        assert_eq!(link_check(&f(None, Some(10_000), None)), LinkCheck::Ok);
        assert_eq!(
            link_check(&f(Some(true), Some(100), Some(Duplex::Full))),
            LinkCheck::Slow(100)
        );
        assert_eq!(
            link_check(&f(Some(true), Some(1000), Some(Duplex::Half))),
            LinkCheck::HalfDuplex
        );
        assert_eq!(link_check(&f(Some(true), None, None)), LinkCheck::Unknown);
        assert_eq!(
            link_check(&f(Some(false), Some(1000), None)),
            LinkCheck::Down
        );
    }

    /// The loopback interface can always be asked (no root needed).
    #[test]
    fn loopback_facts_do_not_fail() {
        let lo = if cfg!(target_os = "linux") {
            "lo"
        } else {
            "lo0"
        };
        let f = interface_facts(lo, true, false);
        assert_eq!(f.kind, IfKind::Loopback);
        assert_eq!(f.link.speed_mbps, None);
        assert!(f.link.mtu.is_some_and(|m| m >= 1500), "{f:?}");
        assert!(if_data(lo).is_some());
    }

    /// On a Mac, en0 is built-in Ethernet (desktops) or Wi-Fi (laptops),
    /// read live from the IORegistry without root.
    #[cfg(target_os = "macos")]
    #[test]
    fn en0_is_classified_live() {
        let chain = imp::io_chain("en0");
        if chain.is_empty() {
            return;
        }
        let wifi = chain.iter().any(|e| e.class.contains("WLAN"));
        let f = interface_facts("en0", false, wifi);
        if wifi {
            assert_eq!(f.kind, IfKind::WiFi, "{f:?}");
        } else {
            assert_eq!(f.kind, IfKind::BuiltinEthernet, "{f:?}");
            assert!(f.driver.is_some(), "{f:?}");
        }
        assert!(f.link.mtu.is_some(), "{f:?}");
    }

    fn e(name: &str, class: &str) -> IoEntry {
        IoEntry {
            name: name.into(),
            class: class.into(),
            ..IoEntry::default()
        }
    }

    fn pci(name: &str) -> IoEntry {
        IoEntry {
            pci_device: true,
            ..e(name, "IOPCIDevice")
        }
    }

    /// en0 of the Mac mini M4 as `ioreg -p IOService` shows it (2026-12).
    fn mac_mini_en0() -> Vec<IoEntry> {
        vec![
            IoEntry {
                builtin: Some(true),
                ..e("en0", "IOEthernetInterface")
            },
            IoEntry {
                link_speed_bps: Some(1_000_000_000),
                io_vendor: Some("Broadcom".into()),
                io_model: Some("57762-A0".into()),
                ..e("BCM5701Enet", "BCM5701Enet")
            },
            pci("lan-1gb"),
            e("IOPP", "ApplePCIEHostBridge"),
            pci("pci-bridge2"),
            e("AppleT8132PCIe", "AppleT8132PCIe"),
            e("apcie", "AppleARMIODevice"),
            e("AppleH16GFamilyIO", "AppleH16GFamilyIO"),
            e("arm-io", "IOPlatformDevice"),
            e("AppleARMPE", "AppleARMPE"),
            e("J773gAP", "IOPlatformExpertDevice"),
        ]
    }

    fn usb_dev(name: &str, vid: u16, pid: u16, vendor: &str, bps: u64, class: u8) -> IoEntry {
        IoEntry {
            usb_device: true,
            vendor_id: Some(vid),
            product_id: Some(pid),
            usb_vendor: Some(vendor.into()),
            usb_product: Some(name.into()),
            usb_link_bps: Some(bps),
            device_class: Some(class),
            ..e(name, "IOUSBHostDevice")
        }
    }

    /// en10 on the same Mac: a Realtek USB adapter (AppleUserECM) behind
    /// the USB 3 hub of a Thunderbolt dock.
    fn dock_en10(adapter_bps: u64, hub_bps: u64) -> Vec<IoEntry> {
        vec![
            IoEntry {
                builtin: Some(false),
                ..e("en10", "IOSkywalkLegacyEthernetInterface")
            },
            IoEntry {
                link_speed_bps: Some(0),
                ..e("IOSkywalkLegacyEthernet", "IOSkywalkLegacyEthernet")
            },
            e("AppleUserECM", "IOUserNetworkEthernet"),
            e("CDC Communications Control", "IOUSBHostInterface"),
            usb_dev(
                "USB 10/100/1000 LAN",
                0x0bda,
                0x8153,
                "Realtek",
                adapter_bps,
                0,
            ),
            e("AppleUSB30HubPort", "AppleUSB30HubPort"),
            e("AppleUSB30Hub", "AppleUSB30Hub"),
            usb_dev("4-Port USB 3.0 Hub", 0x0bda, 0x0420, "Generic", hub_bps, 9),
            e("AppleUSB30XHCIPort", "AppleUSB30XHCIPort"),
            e("AppleUSBXHCITR", "AppleUSBXHCITR"),
            pci("pci8086,15f0"),
            e("IOPP", "IOPCI2PCIBridge"),
        ]
    }

    #[test]
    fn classifies_built_in_ethernet() {
        let c = classify("en0", false, false, &mac_mini_en0());
        assert_eq!(c.kind, IfKind::BuiltinEthernet);
        assert_eq!(c.driver.as_deref(), Some("BCM5701Enet"));
        assert_eq!(c.controller.as_deref(), Some("Broadcom 57762-A0"));
        assert_eq!(c.controller_mbps, Some(1000));
        assert_eq!(c.usb, None);
        // `ifconfig -m en0`: 1000baseT <full-duplex,flow-control>, MTU 1500.
        let data = IfData {
            baudrate: 1_000_000_000,
            mtu: 1500,
            ..IfData::default()
        };
        let f = facts_from("en0", c, Some((0x0050_0030, 3)), Some(data));
        assert_eq!(
            f.link,
            LinkFacts {
                active: Some(true),
                speed_mbps: Some(1000),
                duplex: Some(Duplex::Full),
                mtu: Some(1500),
            }
        );
        assert_eq!(f.speed_source, Some("media"));
        assert_eq!((f.flow_control, f.eee), (Some(true), Some(false)));
        assert_eq!(link_check(&f.link), LinkCheck::Ok);
    }

    #[test]
    fn classifies_loopback() {
        // lo0: no media word, MTU 16384.
        let c = classify("lo0", true, false, &[]);
        assert_eq!(c.kind, IfKind::Loopback);
        let data = IfData {
            mtu: 16384,
            ..IfData::default()
        };
        let f = facts_from("lo0", c, None, Some(data));
        assert_eq!(f.link.mtu, Some(16384));
        assert_eq!((f.link.speed_mbps, f.link.duplex), (None, None));
        assert_eq!(f.kind.text(), "Loopback (this Mac only)");
    }

    #[test]
    fn classifies_usb_adapter_in_a_dock() {
        let c = classify(
            "en10",
            false,
            false,
            &dock_en10(5_000_000_000, 10_000_000_000),
        );
        assert_eq!(c.kind, IfKind::Usb);
        assert_eq!(c.driver.as_deref(), Some("AppleUserECM"));
        let u = c.usb.clone().unwrap();
        assert_eq!((u.vendor_id, u.product_id), (Some(0x0bda), Some(0x8153)));
        assert_eq!(u.vendor.as_deref(), Some("Realtek"));
        assert_eq!(u.product.as_deref(), Some("USB 10/100/1000 LAN"));
        assert_eq!(
            (u.link_bps, u.slowest_bps),
            (Some(5_000_000_000), Some(5_000_000_000))
        );
        assert_eq!(u.hubs, 1);
        // A CDC ECM adapter: no subtype in the media word, IOLinkSpeed 0
        // while unlinked. Nothing about duplex or EEE.
        let f = facts_from("en10", c.clone(), Some((0x22, 1)), None);
        assert_eq!(f.link.active, Some(false));
        assert_eq!(
            (f.link.speed_mbps, f.link.duplex, f.eee),
            (None, None, None)
        );
        assert_eq!(link_check(&f.link), LinkCheck::Down);
        // Linked, with the speed only in ifi_baudrate.
        let data = IfData {
            baudrate: 1_000_000_000,
            mtu: 1500,
            ..IfData::default()
        };
        let f = facts_from("en10", c, Some((0x22, 3)), Some(data));
        assert_eq!(f.link.speed_mbps, Some(1000));
        assert_eq!(f.speed_source, Some("baudrate"));
        assert_eq!(f.link.duplex, None);
        // Behind a USB 2 hub: the slowest link counts.
        let c = classify("en10", false, false, &dock_en10(480_000_000, 480_000_000));
        assert_eq!(c.usb.unwrap().slowest_bps, Some(480_000_000));
        // The controller's IOLinkSpeed comes before the baud rate.
        let mut chain = dock_en10(5_000_000_000, 10_000_000_000);
        chain[1].link_speed_bps = Some(100_000_000);
        let c = classify("en10", false, false, &chain);
        let f = facts_from("en10", c, Some((0x22, 3)), Some(data));
        assert_eq!(
            (f.link.speed_mbps, f.speed_source),
            (Some(100), Some("driver"))
        );
    }

    #[test]
    fn classifies_wifi_bridge_virtual_thunderbolt() {
        // en1 on the Mac mini: Wi-Fi from SystemConfiguration and the class.
        let wlan = vec![
            e("en1", "IOSkywalkLegacyEthernetInterface"),
            e("IOSkywalkLegacyEthernet", "IOSkywalkLegacyEthernet"),
            e("AppleBCMWLANSkywalkInterface", "IOUserNetworkWLAN"),
        ];
        assert_eq!(classify("en1", false, true, &wlan).kind, IfKind::WiFi);
        assert_eq!(classify("en1", false, false, &wlan).kind, IfKind::WiFi);
        assert_eq!(
            classify("en1", false, false, &wlan).driver.as_deref(),
            Some("AppleBCMWLANSkywalkInterface")
        );
        assert_eq!(classify("bridge0", false, false, &[]).kind, IfKind::Bridge);
        assert_eq!(classify("utun3", false, false, &[]).kind, IfKind::Virtual);
        // Not built in, on PCIe (an Apple Thunderbolt to Gigabit adapter).
        let mut tb = mac_mini_en0();
        tb[0].builtin = Some(false);
        assert_eq!(classify("en7", false, false, &tb).kind, IfKind::Thunderbolt);
        tb[0].builtin = None;
        assert_eq!(classify("en7", false, false, &tb).kind, IfKind::Thunderbolt);
        assert_eq!(
            classify("en9", false, false, &[e("en9", "IOEthernetInterface")]).kind,
            IfKind::Unknown
        );
    }

    #[test]
    fn slow_and_half_duplex_links() {
        let c = classify("en0", false, false, &mac_mini_en0());
        // 100baseTX full duplex, and 100baseTX half duplex.
        let f = facts_from("en0", c.clone(), Some((0x20 | 6 | IFM_FDX, 3)), None);
        assert_eq!(link_check(&f.link), LinkCheck::Slow(100));
        let f = facts_from("en0", c.clone(), Some((0x20 | 6 | IFM_HDX, 3)), None);
        assert_eq!(f.link.duplex, Some(Duplex::Half));
        assert_eq!(link_check(&f.link), LinkCheck::HalfDuplex);
        // 1000baseT half duplex.
        let f = facts_from("en0", c, Some((0x20 | 16 | IFM_HDX, 3)), None);
        assert_eq!(link_check(&f.link), LinkCheck::HalfDuplex);
    }

    #[test]
    fn usb_speeds() {
        assert_eq!(usb_speed_text(12_000_000), "USB 1 (12 Mbit/s)");
        assert_eq!(usb_speed_text(1_500_000), "USB 1 (1.5 Mbit/s)");
        assert_eq!(usb_speed_text(480_000_000), "USB 2 (480 Mbit/s)");
        assert_eq!(usb_speed_text(5_000_000_000), "USB 3 (5 Gbit/s)");
        assert_eq!(usb_speed_text(10_000_000_000), "USB 3 (10 Gbit/s)");
        assert_eq!(usb_speed_text(40_000_000_000), "USB4 (40 Gbit/s)");
    }

    /// `socketfilterfw` and `codesign` output captured on this Mac (macOS
    /// 27, firewall off), and the other forms they print.
    #[test]
    fn firewall_output() {
        const EXE: &str = "/Library/Application Support/EtherAudio/etheraudiod";
        // Captured: etheraudiod is not in the list, yet --getappblocked says
        // "is permitted" (it says so for a path that does not exist too).
        const LISTAPPS: &str = "Total number of apps = 2 \n\
            1 : /usr/libexec/remoted \n             (Allow incoming connections)\n\
            2 : /usr/sbin/smbd \n             (Allow incoming connections)\n";
        const ADHOC: &str = "Executable=/x/etheraudiod\nIdentifier=etheraudiod\n\
            Format=Mach-O thin (arm64)\n\
            CodeDirectory v=20400 size=141252 flags=0x20002(adhoc,linker-signed) hashes=4411+0 location=embedded\n\
            Signature=adhoc\nInfo.plist=not bound\nTeamIdentifier=not set\n";
        let answers = FirewallAnswers {
            global: Some("Firewall is disabled. (State = 0)\n"),
            block_all: Some("Firewall has block all state set to disabled.\n"),
            allow_signed: Some(
                "Automatically allow built-in signed software ENABLED.\nAutomatically allow downloaded signed software ENABLED.\n",
            ),
            app: Some(
                "Incoming connection to /Library/Application Support/EtherAudio/etheraudiod is permitted.\n",
            ),
            listapps: Some(LISTAPPS),
            codesign: Some(ADHOC),
        };
        assert_eq!(
            firewall_from(&answers, EXE),
            FirewallFacts {
                state: FirewallState::Off,
                engine_allowed: None,
                allow_signed: Some(true),
                engine_signed: Some(false),
            }
        );
        // Listed as allowed, or as blocked; blocked by --getappblocked.
        let allowed = format!("{LISTAPPS}3 : {EXE} \n             (Allow incoming connections)\n");
        let blocked = format!("{LISTAPPS}3 : {EXE} \n             (Block incoming connections)\n");
        let with = |listapps: &str, app: &str| {
            firewall_from(
                &FirewallAnswers {
                    listapps: Some(listapps),
                    app: Some(app),
                    ..answers
                },
                EXE,
            )
            .engine_allowed
        };
        let permitted = format!("Incoming connection to {EXE} is permitted.\n");
        let is_blocked = format!("Incoming connection to {EXE} is blocked.\n");
        assert_eq!(with(&allowed, &permitted), Some(true));
        assert_eq!(with(&blocked, &permitted), Some(false));
        assert_eq!(with(LISTAPPS, &is_blocked), Some(false));
        assert_eq!(with(&allowed, &is_blocked), Some(false));
        assert_eq!(parse_listapps(&allowed, "/Library/Application"), None);
        assert_eq!(parse_listapps("garbage", EXE), None);
        assert!(!parse_app_blocked(
            "The application /x is not part of the firewall\n"
        ));
        // codesign: ad hoc, certificate, not signed, nothing.
        assert_eq!(parse_codesign(ADHOC), Some(false));
        assert_eq!(
            parse_codesign(
                "Identifier=x\nAuthority=Developer ID Application: A (TEAM)\nAuthority=Developer ID Certification Authority\nAuthority=Apple Root CA\nTeamIdentifier=TEAM\n"
            ),
            Some(true)
        );
        assert_eq!(
            parse_codesign("/x: code object is not signed at all\n"),
            Some(false)
        );
        assert_eq!(parse_codesign(""), None);
        assert_eq!(
            parse_global_state("Firewall is enabled. (State = 1)"),
            FirewallState::On
        );
        assert_eq!(
            parse_global_state(
                "Firewall is blocking all non-essential incoming connections. (State = 2)"
            ),
            FirewallState::BlockAll
        );
        assert_eq!(parse_global_state("garbage"), FirewallState::Unknown);
        assert_eq!(parse_global_state("(State = x)"), FirewallState::Unknown);
        let on_block_all = firewall_from(
            &FirewallAnswers {
                global: Some("Firewall is enabled. (State = 1)"),
                block_all: Some("Firewall has block all state set to enabled."),
                ..FirewallAnswers::default()
            },
            EXE,
        );
        assert_eq!(on_block_all.state, FirewallState::BlockAll);
        // Block all set while the firewall is off: off.
        let off2 = firewall_from(
            &FirewallAnswers {
                global: Some("Firewall is disabled. (State = 0)"),
                block_all: Some("Firewall has block all state set to enabled."),
                ..FirewallAnswers::default()
            },
            EXE,
        );
        assert_eq!(off2.state, FirewallState::Off);
        assert_eq!(
            parse_allow_signed(
                "Automatically allow built-in signed software ENABLED.\nAutomatically allow downloaded signed software DISABLED."
            ),
            Some(false)
        );
        assert_eq!(parse_allow_signed(""), None);
        assert_eq!(
            firewall_from(&FirewallAnswers::default(), EXE),
            FirewallFacts::default()
        );
    }

    /// The firewall can be asked without root on this Mac.
    #[cfg(target_os = "macos")]
    #[test]
    fn firewall_live_does_not_fail() {
        let f = firewall_facts(std::path::Path::new("/usr/bin/true"));
        assert_ne!(f.state, FirewallState::Unknown, "{f:?}");
        // Apple signs it with a certificate (codesign reads on stderr).
        assert_eq!(f.engine_signed, Some(true), "{f:?}");
        // A path that does not exist is never taken as allowed.
        let none = firewall_facts(std::path::Path::new("/nonexistent/etheraudiod"));
        assert_eq!(none.engine_allowed, None, "{none:?}");
    }
}
