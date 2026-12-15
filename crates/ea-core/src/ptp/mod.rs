// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! PTPv2 (IEEE 1588-2008, E2E, UDP/IPv4) per docs/SPEC.md section 6.
//!
//! This module is *sans-IO*: it never touches sockets or clocks. The engine
//! owns the two UDP sockets (event port 319, general port 320), reads the host
//! monotonic clock, and drives a [`PtpPort`] by calling:
//!
//! * [`PtpPort::on_event_message`] for every datagram received on port 319,
//! * [`PtpPort::on_general_message`] for every datagram received on port 320,
//! * [`PtpPort::on_tick`] periodically (at least every 10 ms, or at
//!   [`PtpPort::next_deadline`]),
//! * [`PtpPort::on_tx_timestamp`] for every [`Outgoing`] that had
//!   `want_tx_timestamp == true`, after it has been sent,
//!
//! and after each of those calls sends everything returned by
//! [`PtpPort::pop_outgoing`]. The resulting clock is read with
//! [`PtpPort::time_map`].
//!
//! Submodules:
//! * [`time`]: [`PtpTime`] wire timestamps, [`Correction`] (scaled ns) and the
//!   host-to-PTP [`TimeMap`].
//! * [`msg`]: message parsing and serialization.
//! * [`mgmt`]: management messages (clause 15), answered read-only.
//! * [`bmca`]: dataset comparison and the foreign master table.
//! * [`servo`]: path delay filter and PI servo.
//! * [`port`]: the per-interface state machine.
//!
//! The PTP thread is a normal-priority thread, so this module may allocate
//! (outgoing packet buffers, the foreign master table). It must never be
//! called from the real-time tx/rx threads; those only consume the
//! [`TimeMap`] published by the engine.

use std::fmt;
use std::net::Ipv4Addr;

pub mod bmca;
pub mod mgmt;
pub mod msg;
pub mod port;
pub mod servo;
pub mod time;

pub use bmca::{compare_datasets, BmcaDataset, Comparison, ForeignMaster, ForeignMasterTable};
pub use mgmt::{Action, ManagementMessage, ManagementTlv};
pub use msg::{Body, Flags, Header, Message, MessageType, ParseError};
pub use port::{Destination, Outgoing, PtpConfig, PtpPort, PtpStats, TimeProperties, UdpPort};
pub use servo::{DelayFilter, PiServo, ServoConfig, ServoOutput};
pub use time::{Correction, PtpTime, TimeMap};

/// PTP primary IPv4 multicast group (all non-peer-delay messages).
pub const PTP_PRIMARY_MULTICAST: Ipv4Addr = Ipv4Addr::new(224, 0, 1, 129);
/// UDP port for event messages (Sync, Delay_Req).
pub const PTP_EVENT_PORT: u16 = 319;
/// UDP port for general messages (Announce, Follow_Up, Delay_Resp).
pub const PTP_GENERAL_PORT: u16 = 320;
/// `IP_TOS` value for PTP sockets: DSCP EF (46) << 2.
pub const PTP_IP_TOS: u8 = 0xB8;
/// Multicast TTL for PTP sockets.
pub const PTP_MULTICAST_TTL: u32 = 1;
/// TAI − UTC in seconds, as announced by our leader (valid since 2017-01-01).
pub const TAI_UTC_OFFSET_S: i16 = 37;
/// Nanoseconds per second.
pub const NS_PER_S: i64 = 1_000_000_000;

/// Configured operating mode (`ptp.mode` in the config file).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum PtpMode {
    /// Only ever follow; never send Announce/Sync.
    Follower,
    /// Follow a better master if one exists, otherwise lead (default).
    #[default]
    Auto,
    /// Always lead (forced master; foreign masters are tracked but not followed).
    Leader,
}

impl PtpMode {
    /// Config/API string: `"follower"`, `"auto"` or `"leader"`.
    pub fn as_str(self) -> &'static str {
        match self {
            PtpMode::Follower => "follower",
            PtpMode::Auto => "auto",
            PtpMode::Leader => "leader",
        }
    }

    /// Parse the config/API string (case-insensitive).
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "follower" => Some(PtpMode::Follower),
            "auto" => Some(PtpMode::Auto),
            "leader" => Some(PtpMode::Leader),
            _ => None,
        }
    }
}

impl fmt::Display for PtpMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Current role of a [`PtpPort`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum PtpRole {
    /// No master selected and not leading: the clock free-runs (or holds over).
    #[default]
    Listening,
    /// Following a remote master (see [`TimeMap::locked`] for lock state).
    Follower,
    /// We are the master/grandmaster of the domain.
    Leader,
}

impl PtpRole {
    /// Role string used by the HTTP API (`clock.role`): `"freerun"`,
    /// `"follower"` or `"leader"`.
    pub fn api_str(self) -> &'static str {
        match self {
            PtpRole::Listening => "freerun",
            PtpRole::Follower => "follower",
            PtpRole::Leader => "leader",
        }
    }
}

impl fmt::Display for PtpRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.api_str())
    }
}

/// What the clock is doing, in more detail than [`PtpRole`] and
/// [`TimeMap::locked`] (status `clock.lock_state`, SPEC 7.8).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum PtpLockState {
    /// No master and not leading: the clock free-runs.
    #[default]
    FreeRun,
    /// This port leads the domain.
    Leader,
    /// Following, not locked yet.
    Acquiring,
    /// Following, locked, with a measured path delay.
    Locked,
    /// Following and locked on the master's rate, but no Delay_Resp has
    /// been accepted, so the servo runs with path delay 0 and the clock is
    /// behind the master by the one-way delay (SPEC 6).
    LockedWithoutDelay,
    /// Following, but Syncs are missing: the clock runs at the held rate.
    Holdover,
}

impl PtpLockState {
    /// API string: `freerun`, `leader`, `acquiring`, `locked`,
    /// `locked_without_delay` or `holdover`.
    pub fn api_str(self) -> &'static str {
        match self {
            PtpLockState::FreeRun => "freerun",
            PtpLockState::Leader => "leader",
            PtpLockState::Acquiring => "acquiring",
            PtpLockState::Locked => "locked",
            PtpLockState::LockedWithoutDelay => "locked_without_delay",
            PtpLockState::Holdover => "holdover",
        }
    }
}

/// 8-byte PTP clock identity (EUI-64).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct ClockIdentity(pub [u8; 8]);

impl ClockIdentity {
    /// EUI-64 from a 48-bit MAC address by inserting `FF FE` in the middle.
    pub fn from_mac(mac: [u8; 6]) -> Self {
        ClockIdentity([mac[0], mac[1], mac[2], 0xFF, 0xFE, mac[3], mac[4], mac[5]])
    }

    /// Random identity from the OS RNG, the last fallback when the host has
    /// no usable MAC (the engine persists it in the config so it stays the
    /// same across restarts). The locally-administered bit is set and the
    /// multicast bit cleared so it can never collide with a vendor-assigned
    /// EUI-64. Not an IEEE 1588-2008 7.5.2.2 identity (no OUI); 1588-2019
    /// 7.5.2.2.2 allows it.
    pub fn random() -> Result<Self, getrandom::Error> {
        let mut b = [0u8; 8];
        getrandom::getrandom(&mut b)?;
        b[0] = (b[0] | 0x02) & !0x01;
        Ok(ClockIdentity(b))
    }

    /// Parses the dashed hex form written by [`ClockIdentity::to_dashed_hex`]
    /// (either case).
    pub fn parse_dashed_hex(s: &str) -> Option<Self> {
        let mut b = [0u8; 8];
        let mut parts = s.split('-');
        for x in &mut b {
            let p = parts.next()?;
            if p.len() != 2 {
                return None;
            }
            *x = u8::from_str_radix(p, 16).ok()?;
        }
        parts.next().is_none().then_some(ClockIdentity(b))
    }

    /// True for an identity made by [`ClockIdentity::random`]: the
    /// locally-administered bit set, the multicast bit clear.
    pub fn is_local_random(&self) -> bool {
        self.0[0] & 0x03 == 0x02
    }

    /// Raw bytes.
    pub fn as_bytes(&self) -> &[u8; 8] {
        &self.0
    }

    /// Uppercase dashed hex, e.g. `00-1D-C1-FF-FE-12-34-56` (SDP `ts-refclk`).
    pub fn to_dashed_hex(&self) -> String {
        let b = &self.0;
        format!(
            "{:02X}-{:02X}-{:02X}-{:02X}-{:02X}-{:02X}-{:02X}-{:02X}",
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]
        )
    }
}

impl fmt::Display for ClockIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_dashed_hex())
    }
}

impl fmt::Debug for ClockIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ClockIdentity({})", self.to_dashed_hex())
    }
}

/// PTP port identity: clock identity plus 16-bit port number. Ordering is
/// the 1588 ordering used by BMCA tie-breaks (identity bytes, then port).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct PortIdentity {
    pub clock_identity: ClockIdentity,
    pub port_number: u16,
}

impl PortIdentity {
    pub const fn new(clock_identity: ClockIdentity, port_number: u16) -> Self {
        PortIdentity {
            clock_identity,
            port_number,
        }
    }
}

impl fmt::Display for PortIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.clock_identity, self.port_number)
    }
}

/// Grandmaster clock quality (1588 7.6.2.4–7.6.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ClockQuality {
    pub clock_class: u8,
    pub clock_accuracy: u8,
    pub offset_scaled_log_variance: u16,
}

impl ClockQuality {
    /// EtherAudio's own quality: class 248 (default, slave-capable), accuracy
    /// 0xFE (unknown), variance 0xFFFF (not computed). Any real grandmaster wins.
    pub const ETHERAUDIO_DEFAULT: ClockQuality = ClockQuality {
        clock_class: 248,
        clock_accuracy: 0xFE,
        offset_scaled_log_variance: 0xFFFF,
    };
}

impl Default for ClockQuality {
    fn default() -> Self {
        Self::ETHERAUDIO_DEFAULT
    }
}

/// Duration in ns of a 1588 log2 message interval. Values outside −7..=6
/// (including 0x7F "unspecified") return `None`.
pub fn log_interval_ns(log_interval: i8) -> Option<u64> {
    if !(-7..=6).contains(&log_interval) {
        return None;
    }
    let ns = NS_PER_S as u64;
    Some(if log_interval >= 0 {
        ns << log_interval
    } else {
        ns >> (-log_interval)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eui64_from_mac() {
        let id = ClockIdentity::from_mac([0x00, 0x1D, 0xC1, 0x12, 0x34, 0x56]);
        assert_eq!(id.0, [0x00, 0x1D, 0xC1, 0xFF, 0xFE, 0x12, 0x34, 0x56]);
        assert_eq!(id.to_dashed_hex(), "00-1D-C1-FF-FE-12-34-56");
        assert_eq!(format!("{id}"), "00-1D-C1-FF-FE-12-34-56");
    }

    #[test]
    fn random_identity_is_local_unicast() {
        let id = ClockIdentity::random().unwrap();
        assert_eq!(id.0[0] & 0x03, 0x02);
        assert!(id.is_local_random());
        assert_eq!(
            ClockIdentity::parse_dashed_hex(&id.to_dashed_hex()),
            Some(id)
        );
        assert!(!ClockIdentity::from_mac([0x00, 0x1D, 0xC1, 1, 2, 3]).is_local_random());
    }

    #[test]
    fn dashed_hex_parse() {
        let id = ClockIdentity([0x00, 0x1D, 0xC1, 0xFF, 0xFE, 0x12, 0x34, 0x56]);
        assert_eq!(
            ClockIdentity::parse_dashed_hex("00-1D-C1-FF-FE-12-34-56"),
            Some(id)
        );
        assert_eq!(
            ClockIdentity::parse_dashed_hex("00-1d-c1-ff-fe-12-34-56"),
            Some(id)
        );
        for bad in [
            "",
            "00-1D-C1-FF-FE-12-34",
            "00-1D-C1-FF-FE-12-34-56-78",
            "0-1D-C1-FF-FE-12-34-56",
            "zz-1D-C1-FF-FE-12-34-56",
            "001DC1FFFE123456",
        ] {
            assert_eq!(ClockIdentity::parse_dashed_hex(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn port_identity_ordering() {
        let a = PortIdentity::new(ClockIdentity([0, 0, 0, 0, 0, 0, 0, 1]), 9);
        let b = PortIdentity::new(ClockIdentity([0, 0, 0, 0, 0, 0, 0, 2]), 1);
        let c = PortIdentity::new(ClockIdentity([0, 0, 0, 0, 0, 0, 0, 2]), 2);
        assert!(a < b && b < c);
    }

    #[test]
    fn mode_strings() {
        for m in [PtpMode::Follower, PtpMode::Auto, PtpMode::Leader] {
            assert_eq!(PtpMode::parse(m.as_str()), Some(m));
        }
        assert_eq!(PtpMode::parse("LEADER"), Some(PtpMode::Leader));
        assert_eq!(PtpMode::parse("master"), None);
        assert_eq!(PtpMode::default(), PtpMode::Auto);
        assert_eq!(PtpRole::Listening.api_str(), "freerun");
    }

    #[test]
    fn log_intervals() {
        assert_eq!(log_interval_ns(0), Some(1_000_000_000));
        assert_eq!(log_interval_ns(-3), Some(125_000_000));
        assert_eq!(log_interval_ns(1), Some(2_000_000_000));
        assert_eq!(log_interval_ns(0x7F), None);
        assert_eq!(log_interval_ns(-8), None);
    }
}
