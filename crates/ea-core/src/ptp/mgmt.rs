// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Management messages (IEEE 1588-2008 clause 15): parsing a request and
//! serializing a reply. EtherAudio answers GET of a few datasets read-only
//! (see [`crate::ptp::PtpPort`] and docs/SPEC.md section 6.1); this module
//! is only the wire format.
//!
//! Layout after the 34-byte common header (Table 37):
//!
//! | Off | Size | Field |
//! | --- | --- | --- |
//! | 34 | 10 | targetPortIdentity |
//! | 44 | 1 | startingBoundaryHops |
//! | 45 | 1 | boundaryHops |
//! | 46 | 1 | reserved (hi nibble) / actionField (lo nibble) |
//! | 47 | 1 | reserved |
//! | 48 | 4+n | one TLV: tlvType, lengthField, value |
//!
//! A MANAGEMENT TLV (tlvType 0x0001, 15.5.2) holds managementId (2 bytes)
//! and the dataField; a MANAGEMENT_ERROR_STATUS TLV (tlvType 0x0002,
//! 15.5.4) holds managementErrorId, managementId, 4 reserved bytes and an
//! optional displayData.

use super::msg::{Header, MessageType, ParseError, LOG_INTERVAL_UNSPECIFIED};
use super::{ClockIdentity, PortIdentity};

/// Length of the management fields between the header and the TLV.
pub const MANAGEMENT_FIELDS_LEN: usize = 14;
/// tlvType MANAGEMENT (1588-2008 Table 34).
pub const TLV_MANAGEMENT: u16 = 0x0001;
/// tlvType MANAGEMENT_ERROR_STATUS.
pub const TLV_MANAGEMENT_ERROR_STATUS: u16 = 0x0002;

/// The all-ones targetPortIdentity: every clock, every port (15.4.1.2).
pub const WILDCARD_PORT: PortIdentity = PortIdentity {
    clock_identity: ClockIdentity([0xFF; 8]),
    port_number: 0xFFFF,
};

/// actionField values (1588-2008 Table 38).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Action {
    Get = 0,
    Set = 1,
    Response = 2,
    Command = 3,
    Acknowledge = 4,
}

impl Action {
    /// Decodes the low nibble of byte 46; reserved values give `None`.
    pub fn from_nibble(v: u8) -> Option<Self> {
        Some(match v & 0x0F {
            0 => Action::Get,
            1 => Action::Set,
            2 => Action::Response,
            3 => Action::Command,
            4 => Action::Acknowledge,
            _ => return None,
        })
    }
}

/// managementId values (1588-2008 Table 40) that EtherAudio names.
pub mod id {
    pub const NULL_MANAGEMENT: u16 = 0x0000;
    pub const CLOCK_DESCRIPTION: u16 = 0x0001;
    pub const USER_DESCRIPTION: u16 = 0x0002;
    pub const DEFAULT_DATA_SET: u16 = 0x2000;
    pub const CURRENT_DATA_SET: u16 = 0x2001;
    pub const PARENT_DATA_SET: u16 = 0x2002;
    pub const TIME_PROPERTIES_DATA_SET: u16 = 0x2003;
    pub const PORT_DATA_SET: u16 = 0x2004;
    pub const PRIORITY1: u16 = 0x2005;
    pub const DOMAIN: u16 = 0x2007;
    pub const ENABLE_PORT: u16 = 0x200D;
    pub const DISABLE_PORT: u16 = 0x200E;

    /// True for a managementId that 1588-2008 Table 40 defines (applicable
    /// to an ordinary clock or not): 0x0000..0x0007, 0x2000..0x2021,
    /// 0x4000..0x4002, 0x6000..0x6001. Any other value gets NO_SUCH_ID.
    pub fn is_standard(id: u16) -> bool {
        matches!(id, 0x0000..=0x0007 | 0x2000..=0x2021 | 0x4000..=0x4002 | 0x6000..=0x6001)
    }
}

/// managementErrorId values (1588-2008 Table 72).
pub mod error {
    pub const RESPONSE_TOO_BIG: u16 = 0x0001;
    pub const NO_SUCH_ID: u16 = 0x0002;
    pub const WRONG_LENGTH: u16 = 0x0003;
    pub const WRONG_VALUE: u16 = 0x0004;
    pub const NOT_SETABLE: u16 = 0x0005;
    pub const NOT_SUPPORTED: u16 = 0x0006;
    pub const GENERAL_ERROR: u16 = 0xFFFE;
}

/// The TLV of a management message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ManagementTlv {
    /// MANAGEMENT: managementId and dataField (empty in a GET).
    Management { id: u16, data: Vec<u8> },
    /// MANAGEMENT_ERROR_STATUS: managementErrorId, managementId and
    /// displayData (a raw PTPText, possibly empty).
    Error {
        error_id: u16,
        id: u16,
        display: Vec<u8>,
    },
    /// Any other tlvType, value as received.
    Other { tlv_type: u16, value: Vec<u8> },
}

impl ManagementTlv {
    fn wire_len(&self) -> usize {
        4 + match self {
            ManagementTlv::Management { data, .. } => 2 + data.len(),
            ManagementTlv::Error { display, .. } => 8 + display.len(),
            ManagementTlv::Other { value, .. } => value.len(),
        }
    }

    fn write(&self, out: &mut Vec<u8>) {
        let (tlv_type, len) = match self {
            ManagementTlv::Management { .. } => (TLV_MANAGEMENT, self.wire_len() - 4),
            ManagementTlv::Error { .. } => (TLV_MANAGEMENT_ERROR_STATUS, self.wire_len() - 4),
            ManagementTlv::Other { tlv_type, .. } => (*tlv_type, self.wire_len() - 4),
        };
        out.extend_from_slice(&tlv_type.to_be_bytes());
        out.extend_from_slice(&(len as u16).to_be_bytes());
        match self {
            ManagementTlv::Management { id, data } => {
                out.extend_from_slice(&id.to_be_bytes());
                out.extend_from_slice(data);
            }
            ManagementTlv::Error {
                error_id,
                id,
                display,
            } => {
                out.extend_from_slice(&error_id.to_be_bytes());
                out.extend_from_slice(&id.to_be_bytes());
                out.extend_from_slice(&[0; 4]);
                out.extend_from_slice(display);
            }
            ManagementTlv::Other { value, .. } => out.extend_from_slice(value),
        }
    }
}

/// A management message (1588-2008 13.12 and clause 15).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManagementMessage {
    pub header: Header,
    pub target: PortIdentity,
    pub starting_boundary_hops: u8,
    pub boundary_hops: u8,
    /// actionField as received (low nibble); see [`Action::from_nibble`].
    pub action: u8,
    /// The first TLV, if the message has one (a management message carries
    /// one management TLV; anything after it is ignored).
    pub tlv: Option<ManagementTlv>,
}

impl ManagementMessage {
    /// Parses a datagram. `Ok(None)` when it is a valid PTPv2 message of
    /// another type; errors as [`crate::ptp::Message::parse`], plus
    /// `TooShort` for a TLV whose lengthField runs past messageLength.
    pub fn parse(buf: &[u8]) -> Result<Option<ManagementMessage>, ParseError> {
        let Some(header) = Header::parse(buf)? else {
            return Ok(None);
        };
        if header.message_type != MessageType::Management {
            return Ok(None);
        }
        let b = &buf[..header.message_length as usize];
        const H: usize = Header::LEN;
        let fixed = H + MANAGEMENT_FIELDS_LEN;
        if b.len() < fixed {
            return Err(ParseError::TooShort {
                needed: fixed,
                got: b.len(),
            });
        }
        let mut ci = [0u8; 8];
        ci.copy_from_slice(&b[H..H + 8]);
        let target = PortIdentity::new(ClockIdentity(ci), u16::from_be_bytes([b[H + 8], b[H + 9]]));
        let tlv = if b.len() >= fixed + 4 {
            let tlv_type = u16::from_be_bytes([b[fixed], b[fixed + 1]]);
            let len = u16::from_be_bytes([b[fixed + 2], b[fixed + 3]]) as usize;
            let v0 = fixed + 4;
            if b.len() < v0 + len {
                return Err(ParseError::TooShort {
                    needed: v0 + len,
                    got: b.len(),
                });
            }
            let v = &b[v0..v0 + len];
            Some(match tlv_type {
                TLV_MANAGEMENT if len >= 2 => ManagementTlv::Management {
                    id: u16::from_be_bytes([v[0], v[1]]),
                    data: v[2..].to_vec(),
                },
                TLV_MANAGEMENT_ERROR_STATUS if len >= 8 => ManagementTlv::Error {
                    error_id: u16::from_be_bytes([v[0], v[1]]),
                    id: u16::from_be_bytes([v[2], v[3]]),
                    display: v[8..].to_vec(),
                },
                _ => ManagementTlv::Other {
                    tlv_type,
                    value: v.to_vec(),
                },
            })
        } else {
            None
        };
        Ok(Some(ManagementMessage {
            header,
            target,
            starting_boundary_hops: b[H + 10],
            boundary_hops: b[H + 11],
            action: b[H + 12] & 0x0F,
            tlv,
        }))
    }

    /// The actionField, if it is not a reserved value.
    pub fn action(&self) -> Option<Action> {
        Action::from_nibble(self.action)
    }

    /// Serializes: messageType, messageLength and controlField (4) are set
    /// from the message; every other header field is written as stored.
    pub fn to_vec(&self) -> Vec<u8> {
        let len = Header::LEN
            + MANAGEMENT_FIELDS_LEN
            + self.tlv.as_ref().map_or(0, ManagementTlv::wire_len);
        let mut h = self.header;
        h.message_type = MessageType::Management;
        h.message_length = len as u16;
        h.control = MessageType::Management.control_field();
        let mut out = vec![0u8; Header::LEN];
        h.write(&mut out);
        out.extend_from_slice(&self.target.clock_identity.0);
        out.extend_from_slice(&self.target.port_number.to_be_bytes());
        out.push(self.starting_boundary_hops);
        out.push(self.boundary_hops);
        out.push(self.action & 0x0F);
        out.push(0);
        if let Some(t) = &self.tlv {
            t.write(&mut out);
        }
        debug_assert_eq!(out.len(), len);
        out
    }

    /// The reply to this request from `source` (15.4.1): the request's
    /// domain and sequenceId, targetPortIdentity = the requester,
    /// startingBoundaryHops = the request's startingBoundaryHops minus its
    /// boundaryHops, boundaryHops the same, actionField RESPONSE to a GET
    /// or SET and ACKNOWLEDGE to a COMMAND, logMessageInterval 0x7F.
    pub fn reply(&self, source: PortIdentity, action: Action, tlv: ManagementTlv) -> Self {
        let hops = self
            .starting_boundary_hops
            .saturating_sub(self.boundary_hops);
        ManagementMessage {
            header: Header::new(
                MessageType::Management,
                self.header.domain,
                source,
                self.header.sequence_id,
                LOG_INTERVAL_UNSPECIFIED,
            ),
            target: self.header.source_port_identity,
            starting_boundary_hops: hops,
            boundary_hops: hops,
            action: action as u8,
            tlv: Some(tlv),
        }
    }

    /// True if the request is addressed to `me` (each part of
    /// targetPortIdentity either matches or is the all-ones wildcard).
    pub fn targets(&self, me: PortIdentity) -> bool {
        (self.target.clock_identity == me.clock_identity
            || self.target.clock_identity == WILDCARD_PORT.clock_identity)
            && (self.target.port_number == me.port_number
                || self.target.port_number == WILDCARD_PORT.port_number)
    }
}

/// Appends a PTPText (1588-2008 5.3.9: lengthField, then UTF-8 text) cut to
/// at most `max` bytes at a character boundary.
pub fn push_ptp_text(out: &mut Vec<u8>, s: &str, max: usize) {
    let mut end = s.len().min(max).min(255);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    out.push(end as u8);
    out.extend_from_slice(&s.as_bytes()[..end]);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `pmc -4 -b 0 'GET DEFAULT_DATA_SET'` as linuxptp sends it: domain 0,
    /// sourcePortIdentity the manager's (portNumber = its process id),
    /// target all ones, hops 0, GET, MANAGEMENT TLV with lengthField 2.
    #[rustfmt::skip]
    pub(crate) const PMC_GET_DEFAULT_DATA_SET: [u8; 54] = [
        0x0D,                   // messageType 0xD Management
        0x02,                   // versionPTP 2
        0x00, 0x36,             // messageLength 54
        0x00, 0x00,             // domain 0, reserved
        0x00, 0x00,             // flagField
        0, 0, 0, 0, 0, 0, 0, 0, // correctionField
        0, 0, 0, 0,             // reserved
        0x52, 0x54, 0x00, 0xFF, 0xFE, 0x12, 0x34, 0x56, // manager clockIdentity
        0x30, 0x39,             // manager portNumber 12345
        0x00, 0x07,             // sequenceId 7
        0x04,                   // controlField 4 Management
        0x7F,                   // logMessageInterval 0x7F
        0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, // target: all
        0x00,                   // startingBoundaryHops 0
        0x00,                   // boundaryHops 0
        0x00,                   // actionField GET
        0x00,                   // reserved
        0x00, 0x01,             // tlvType MANAGEMENT
        0x00, 0x02,             // lengthField 2
        0x20, 0x00,             // managementId DEFAULT_DATA_SET
    ];

    #[test]
    fn parses_a_pmc_get_and_serializes_it_back() {
        let m = ManagementMessage::parse(&PMC_GET_DEFAULT_DATA_SET)
            .unwrap()
            .unwrap();
        assert_eq!(m.header.sequence_id, 7);
        assert_eq!(m.header.source_port_identity.port_number, 12345);
        assert_eq!(m.target, WILDCARD_PORT);
        assert_eq!(m.action(), Some(Action::Get));
        assert_eq!(
            m.tlv,
            Some(ManagementTlv::Management {
                id: id::DEFAULT_DATA_SET,
                data: vec![]
            })
        );
        assert_eq!(m.to_vec(), PMC_GET_DEFAULT_DATA_SET);
        // The plain message parser still ignores Management.
        assert_eq!(
            super::super::Message::parse(&PMC_GET_DEFAULT_DATA_SET),
            Ok(None)
        );
    }

    #[test]
    fn reply_fields_follow_15_4_1() {
        let mut req = ManagementMessage::parse(&PMC_GET_DEFAULT_DATA_SET)
            .unwrap()
            .unwrap();
        req.starting_boundary_hops = 3;
        req.boundary_hops = 1;
        req.header.domain = 5;
        let me = PortIdentity::new(ClockIdentity([0, 0x1D, 0xC1, 0xFF, 0xFE, 1, 2, 3]), 1);
        let r = req.reply(
            me,
            Action::Response,
            ManagementTlv::Management {
                id: id::NULL_MANAGEMENT,
                data: vec![],
            },
        );
        assert_eq!(r.header.source_port_identity, me);
        assert_eq!(r.header.sequence_id, 7);
        assert_eq!(r.header.domain, 5);
        assert_eq!(r.header.log_message_interval, LOG_INTERVAL_UNSPECIFIED);
        assert_eq!(r.target, req.header.source_port_identity);
        assert_eq!((r.starting_boundary_hops, r.boundary_hops), (2, 2));
        let b = r.to_vec();
        assert_eq!(b[32], 4, "controlField Management");
        assert_eq!(b.len(), 54);
        let back = ManagementMessage::parse(&b).unwrap().unwrap();
        assert_eq!((back.target, back.tlv.clone()), (r.target, r.tlv.clone()));
        assert_eq!(back.to_vec(), b);
    }

    #[test]
    fn error_tlv_round_trip_and_truncation() {
        let mut req = ManagementMessage::parse(&PMC_GET_DEFAULT_DATA_SET)
            .unwrap()
            .unwrap();
        req.tlv = Some(ManagementTlv::Error {
            error_id: error::NOT_SUPPORTED,
            id: id::PRIORITY1,
            display: vec![],
        });
        let b = req.to_vec();
        assert_eq!(
            &b[48..],
            &[0x00, 0x02, 0x00, 0x08, 0x00, 0x06, 0x20, 0x05, 0, 0, 0, 0]
        );
        let back = ManagementMessage::parse(&b).unwrap().unwrap();
        assert_eq!(back.tlv, req.tlv);
        assert_eq!(back.to_vec(), b);
        // A lengthField past the end of the message is an error.
        let mut bad = PMC_GET_DEFAULT_DATA_SET;
        bad[51] = 0x10;
        assert!(matches!(
            ManagementMessage::parse(&bad),
            Err(ParseError::TooShort { .. })
        ));
        // Fixed fields cut short.
        let mut short = PMC_GET_DEFAULT_DATA_SET[..40].to_vec();
        short[3] = 40;
        assert!(ManagementMessage::parse(&short).is_err());
        // No TLV at all parses with tlv None.
        let mut none = PMC_GET_DEFAULT_DATA_SET[..48].to_vec();
        none[3] = 48;
        assert_eq!(ManagementMessage::parse(&none).unwrap().unwrap().tlv, None);
    }

    #[test]
    fn targets_and_ptp_text() {
        let me = PortIdentity::new(ClockIdentity([1; 8]), 1);
        let mut m = ManagementMessage::parse(&PMC_GET_DEFAULT_DATA_SET)
            .unwrap()
            .unwrap();
        assert!(m.targets(me));
        m.target = PortIdentity::new(ClockIdentity([1; 8]), 0xFFFF);
        assert!(m.targets(me));
        m.target = PortIdentity::new(ClockIdentity([0xFF; 8]), 2);
        assert!(!m.targets(me));
        m.target = PortIdentity::new(ClockIdentity([2; 8]), 1);
        assert!(!m.targets(me));
        // "Bühne": B is 1 byte, ü 2 bytes. Cut at 3 keeps "Bü"; cut at 2
        // would split the ü, so only "B" is kept.
        let mut v = Vec::new();
        push_ptp_text(&mut v, "Bühne", 3);
        assert_eq!(v, [3, b'B', 0xC3, 0xBC]);
        let mut v = Vec::new();
        push_ptp_text(&mut v, "Bühne", 2);
        assert_eq!(v, [1, b'B']);
        let mut v = Vec::new();
        push_ptp_text(&mut v, "", 8);
        assert_eq!(v, [0]);
        assert!(id::is_standard(id::DEFAULT_DATA_SET));
        assert!(id::is_standard(0x2021) && !id::is_standard(0x2022));
        assert!(!id::is_standard(0xC000));
    }
}
