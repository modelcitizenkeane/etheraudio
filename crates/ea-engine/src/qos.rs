// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Priority markings (DSCP in the IP TOS byte) for EtherAudio's audio and
//! clock packets, config `network.qos` (SPEC 5, 6, 7.9).
//!
//! What Dante devices send, from the sources (SPEC 7.9 has the list):
//! - Dante firmware 4.x in AES67 mode marks AES67 audio AF41 (34) and the
//!   PTPv2 clock EF (46) (Shure, "QoS In Depth"). That is the `aes67`
//!   profile.
//! - Dante firmware 3.x in AES67 mode marks audio EF (46) and the clock
//!   CS7 (56) (Shure), as Audinate's own QoS table does for Dante audio and
//!   its "time critical PTP events", and as Q-SYS lists "Audinate AES67
//!   mode" (PTPv2 56, audio 46). That is the `dante_cs7` profile.
//!
//! The profiles:
//! - `aes67` (default): audio AF41 (DSCP 34), PTP EF (46), as AES67 and
//!   every EtherAudio before 0.0.2-alpha.5.
//! - `dante`: audio EF (46), PTP EF (46). Not a copy of any documented
//!   Dante marking: it is for a switch set up to give EF top priority
//!   (many "Dante" switch presets), without using CS7, the marking
//!   switches most often police or re-mark from an ordinary port.
//! - `dante_cs7`: audio EF (46), PTP event messages (Sync, Delay_Req, UDP
//!   319) CS7 (56), general messages EF: Audinate's table and Dante 3.x in
//!   AES67 mode.
//!
//! The markings only set the socket option: whether a switch honours
//! them, and what the Dante devices really send, is checked with a
//! capture (FIRST-MAC-TEST A10.3). The SAP socket stays unmarked (not time
//! critical) and IGMP is always CS6 (0xC0, [`crate::igmp_sock::IGMP_TOS`]).

/// Priority marking profile, config `network.qos`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum QosProfile {
    #[default]
    Aes67,
    Dante,
    DanteCs7,
}

/// IP TOS bytes (DSCP << 2) per kind of socket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QosTos {
    /// RTP audio sockets.
    pub audio: u8,
    /// PTP event port (319): Sync, Delay_Req.
    pub ptp_event: u8,
    /// PTP general port (320): Announce, Follow_Up, Delay_Resp.
    pub ptp_general: u8,
}

/// TOS 0x88: DSCP AF41 (34), AES67's audio class.
pub const TOS_AF41: u8 = crate::net::RTP_IP_TOS;
/// TOS 0xB8: DSCP EF (46).
pub const TOS_EF: u8 = ea_core::ptp::PTP_IP_TOS;
/// TOS 0xE0: DSCP CS7 (56).
pub const TOS_CS7: u8 = 0xE0;

/// Every profile, in the order the API and CLI list them.
pub const ALL: [QosProfile; 3] = [QosProfile::Aes67, QosProfile::Dante, QosProfile::DanteCs7];

/// The plain-words error for a value that is not a profile.
pub fn parse_error(field: &str, got: &str) -> String {
    format!("{field} must be aes67, dante or dante_cs7 (got {got:?})")
}

impl QosProfile {
    pub fn parse(s: &str) -> Option<QosProfile> {
        ALL.into_iter().find(|p| p.as_str() == s)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            QosProfile::Aes67 => "aes67",
            QosProfile::Dante => "dante",
            QosProfile::DanteCs7 => "dante_cs7",
        }
    }

    /// A short label for people.
    pub fn label(self) -> &'static str {
        match self {
            QosProfile::Aes67 => "AES67 (default)",
            QosProfile::Dante => "Dante",
            QosProfile::DanteCs7 => "Dante, clock events CS7",
        }
    }

    pub const fn tos(self) -> QosTos {
        match self {
            QosProfile::Aes67 => QosTos {
                audio: TOS_AF41,
                ptp_event: TOS_EF,
                ptp_general: TOS_EF,
            },
            QosProfile::Dante => QosTos {
                audio: TOS_EF,
                ptp_event: TOS_EF,
                ptp_general: TOS_EF,
            },
            QosProfile::DanteCs7 => QosTos {
                audio: TOS_EF,
                ptp_event: TOS_CS7,
                ptp_general: TOS_EF,
            },
        }
    }
}

/// The DSCP value of a TOS byte.
pub const fn dscp(tos: u8) -> u8 {
    tos >> 2
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SPEC 5, 6: exact markings per profile; aes67 is what 0.0.2-alpha.2
    /// and earlier sent.
    #[test]
    fn profiles_and_values() {
        assert_eq!(QosProfile::default(), QosProfile::Aes67);
        let t = QosProfile::Aes67.tos();
        assert_eq!((t.audio, t.ptp_event, t.ptp_general), (0x88, 0xB8, 0xB8));
        let t = QosProfile::Dante.tos();
        assert_eq!((t.audio, t.ptp_event, t.ptp_general), (0xB8, 0xB8, 0xB8));
        let t = QosProfile::DanteCs7.tos();
        assert_eq!((t.audio, t.ptp_event, t.ptp_general), (0xB8, 0xE0, 0xB8));
        assert_eq!([dscp(TOS_AF41), dscp(TOS_EF), dscp(TOS_CS7)], [34, 46, 56]);
        for p in ALL {
            assert_eq!(QosProfile::parse(p.as_str()), Some(p));
            assert!(!p.label().contains('\u{2014}'));
        }
        for bad in ["", "AES67", "Dante", "ef", "dante-cs7", " aes67"] {
            assert_eq!(QosProfile::parse(bad), None, "{bad:?}");
        }
        assert_eq!(
            parse_error("network.qos", "x"),
            "network.qos must be aes67, dante or dante_cs7 (got \"x\")"
        );
    }
}
