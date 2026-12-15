// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! PTPv2 message parsing and serialization (IEEE 1588-2008 clause 13).
//!
//! Supported: Sync, Delay_Req, Follow_Up, Delay_Resp, Announce. Every other
//! valid PTPv2 message type parses to `Ok(None)` (ignored). Any versionPTP
//! other than 2 (PTPv1 included) is rejected; every minorVersionPTP is
//! accepted (1588-2008 13.3.1 reserves those bits, which are ignored on
//! receipt, and 1588-2019 keeps messages of the same versionPTP compatible).
//! We always send 2.0. Trailing TLVs after the fixed body are tolerated and
//! ignored.
//!
//! Wire layout of the 34-byte common header:
//!
//! | Off | Size | Field |
//! | --- | --- | --- |
//! | 0 | 1 | transportSpecific (hi nibble) / messageType (lo nibble) |
//! | 1 | 1 | minorVersionPTP (hi nibble) / versionPTP (lo nibble) |
//! | 2 | 2 | messageLength |
//! | 4 | 1 | domainNumber |
//! | 5 | 1 | minorSdoId (reserved in 2008) |
//! | 6 | 2 | flagField |
//! | 8 | 8 | correctionField |
//! | 16 | 4 | messageTypeSpecific (reserved in 2008) |
//! | 20 | 10 | sourcePortIdentity |
//! | 30 | 2 | sequenceId |
//! | 32 | 1 | controlField |
//! | 33 | 1 | logMessageInterval |

use thiserror::Error;

use super::time::{Correction, PtpTime};
use super::{ClockIdentity, ClockQuality, PortIdentity};

/// `logMessageInterval` value meaning "not applicable" (Delay_Req, etc.).
pub const LOG_INTERVAL_UNSPECIFIED: i8 = 0x7F;

/// PTP message types (low nibble of byte 0).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum MessageType {
    Sync = 0x0,
    DelayReq = 0x1,
    PdelayReq = 0x2,
    PdelayResp = 0x3,
    FollowUp = 0x8,
    DelayResp = 0x9,
    PdelayRespFollowUp = 0xA,
    Announce = 0xB,
    Signaling = 0xC,
    Management = 0xD,
}

impl MessageType {
    /// Decode a 4-bit message type. Reserved values return `None`.
    pub fn from_nibble(v: u8) -> Option<Self> {
        Some(match v & 0x0F {
            0x0 => MessageType::Sync,
            0x1 => MessageType::DelayReq,
            0x2 => MessageType::PdelayReq,
            0x3 => MessageType::PdelayResp,
            0x8 => MessageType::FollowUp,
            0x9 => MessageType::DelayResp,
            0xA => MessageType::PdelayRespFollowUp,
            0xB => MessageType::Announce,
            0xC => MessageType::Signaling,
            0xD => MessageType::Management,
            _ => return None,
        })
    }

    /// Event messages are timestamped and use UDP port 319.
    pub fn is_event(self) -> bool {
        (self as u8) < 0x8
    }

    /// Legacy controlField value (1588-2008 Table 23).
    pub fn control_field(self) -> u8 {
        match self {
            MessageType::Sync => 0,
            MessageType::DelayReq => 1,
            MessageType::FollowUp => 2,
            MessageType::DelayResp => 3,
            MessageType::Management => 4,
            _ => 5,
        }
    }
}

/// flagField (big-endian u16: byte 6 is the high byte).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Flags(pub u16);

impl Flags {
    pub const ALTERNATE_MASTER: u16 = 0x0100;
    pub const TWO_STEP: u16 = 0x0200;
    pub const UNICAST: u16 = 0x0400;
    pub const PROFILE_SPECIFIC_1: u16 = 0x2000;
    pub const PROFILE_SPECIFIC_2: u16 = 0x4000;
    pub const LEAP61: u16 = 0x0001;
    pub const LEAP59: u16 = 0x0002;
    pub const CURRENT_UTC_OFFSET_VALID: u16 = 0x0004;
    pub const PTP_TIMESCALE: u16 = 0x0008;
    pub const TIME_TRACEABLE: u16 = 0x0010;
    pub const FREQUENCY_TRACEABLE: u16 = 0x0020;

    pub fn contains(self, bit: u16) -> bool {
        self.0 & bit == bit
    }
    pub fn with(self, bit: u16) -> Self {
        Flags(self.0 | bit)
    }
    pub fn two_step(self) -> bool {
        self.contains(Self::TWO_STEP)
    }
    pub fn unicast(self) -> bool {
        self.contains(Self::UNICAST)
    }
    pub fn current_utc_offset_valid(self) -> bool {
        self.contains(Self::CURRENT_UTC_OFFSET_VALID)
    }
    pub fn ptp_timescale(self) -> bool {
        self.contains(Self::PTP_TIMESCALE)
    }
}

/// Errors from [`Message::parse`]. Unsupported-but-valid PTPv2 message types
/// are not errors (they parse to `Ok(None)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum ParseError {
    #[error("PTP packet too short: need {needed} bytes, got {got}")]
    TooShort { needed: usize, got: usize },
    #[error("unsupported PTP version {major}.{minor}")]
    UnsupportedVersion { major: u8, minor: u8 },
    #[error("messageLength {length} invalid for {got} byte datagram")]
    BadLength { length: u16, got: usize },
    #[error("invalid timestamp (nanoseconds >= 1e9)")]
    InvalidTimestamp,
}

/// Errors from [`Message::write`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[error("output buffer too small: need {needed} bytes, got {got}")]
pub struct EncodeError {
    pub needed: usize,
    pub got: usize,
}

/// The 34-byte common header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// High nibble of byte 0 (0 for default/UDP profiles, 1 for gPTP).
    pub transport_specific: u8,
    /// Message type. Overridden from the body by [`Message::write`].
    pub message_type: MessageType,
    /// minorVersionPTP as received (0 for 1588-2008, 1 for 1588-2019; any
    /// value accepted). We always send 0.
    pub minor_version: u8,
    /// messageLength. Overridden by [`Message::write`].
    pub message_length: u16,
    pub domain: u8,
    pub minor_sdo_id: u8,
    pub flags: Flags,
    pub correction: Correction,
    pub message_type_specific: u32,
    pub source_port_identity: PortIdentity,
    pub sequence_id: u16,
    /// controlField. Overridden by [`Message::write`].
    pub control: u8,
    pub log_message_interval: i8,
}

impl Header {
    /// Wire length of the common header.
    pub const LEN: usize = 34;
    /// versionPTP major value we speak.
    pub const VERSION_MAJOR: u8 = 2;

    /// A header with sensible defaults for us to send: version 2.0,
    /// transportSpecific 0, zero correction, controlField from the type.
    pub fn new(
        message_type: MessageType,
        domain: u8,
        source_port_identity: PortIdentity,
        sequence_id: u16,
        log_message_interval: i8,
    ) -> Self {
        Header {
            transport_specific: 0,
            message_type,
            minor_version: 0,
            message_length: 0,
            domain,
            minor_sdo_id: 0,
            flags: Flags::default(),
            correction: Correction::ZERO,
            message_type_specific: 0,
            source_port_identity,
            sequence_id,
            control: message_type.control_field(),
            log_message_interval,
        }
    }

    /// Parse the common header. Returns `Ok(None)` if the version is valid
    /// but the message type is reserved/unknown.
    pub fn parse(buf: &[u8]) -> Result<Option<Header>, ParseError> {
        if buf.len() < 2 {
            return Err(ParseError::TooShort {
                needed: Header::LEN,
                got: buf.len(),
            });
        }
        let major = buf[1] & 0x0F;
        let minor = buf[1] >> 4;
        // Only versionPTP decides compatibility; the minor version (reserved
        // in 1588-2008) never rejects a message.
        if major != Self::VERSION_MAJOR {
            return Err(ParseError::UnsupportedVersion { major, minor });
        }
        if buf.len() < Header::LEN {
            return Err(ParseError::TooShort {
                needed: Header::LEN,
                got: buf.len(),
            });
        }
        let message_length = u16::from_be_bytes([buf[2], buf[3]]);
        if (message_length as usize) < Header::LEN || message_length as usize > buf.len() {
            return Err(ParseError::BadLength {
                length: message_length,
                got: buf.len(),
            });
        }
        let Some(message_type) = MessageType::from_nibble(buf[0]) else {
            return Ok(None);
        };
        let mut ci = [0u8; 8];
        ci.copy_from_slice(&buf[20..28]);
        Ok(Some(Header {
            transport_specific: buf[0] >> 4,
            message_type,
            minor_version: minor,
            message_length,
            domain: buf[4],
            minor_sdo_id: buf[5],
            flags: Flags(u16::from_be_bytes([buf[6], buf[7]])),
            correction: Correction(i64::from_be_bytes(buf[8..16].try_into().expect("8 bytes"))),
            message_type_specific: u32::from_be_bytes(buf[16..20].try_into().expect("4 bytes")),
            source_port_identity: PortIdentity {
                clock_identity: ClockIdentity(ci),
                port_number: u16::from_be_bytes([buf[28], buf[29]]),
            },
            sequence_id: u16::from_be_bytes([buf[30], buf[31]]),
            control: buf[32],
            log_message_interval: buf[33] as i8,
        }))
    }

    /// Serialize exactly as stored (no fields overridden). `out` must be at
    /// least [`Header::LEN`] bytes.
    pub fn write(&self, out: &mut [u8]) {
        out[0] = (self.transport_specific << 4) | (self.message_type as u8 & 0x0F);
        out[1] = (self.minor_version << 4) | Self::VERSION_MAJOR;
        out[2..4].copy_from_slice(&self.message_length.to_be_bytes());
        out[4] = self.domain;
        out[5] = self.minor_sdo_id;
        out[6..8].copy_from_slice(&self.flags.0.to_be_bytes());
        out[8..16].copy_from_slice(&self.correction.0.to_be_bytes());
        out[16..20].copy_from_slice(&self.message_type_specific.to_be_bytes());
        write_port_identity(&self.source_port_identity, &mut out[20..30]);
        out[30..32].copy_from_slice(&self.sequence_id.to_be_bytes());
        out[32] = self.control;
        out[33] = self.log_message_interval as u8;
    }
}

/// Announce body (30 bytes after the header).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Announce {
    pub origin_timestamp: PtpTime,
    pub current_utc_offset: i16,
    pub gm_priority1: u8,
    pub gm_clock_quality: ClockQuality,
    pub gm_priority2: u8,
    pub gm_identity: ClockIdentity,
    pub steps_removed: u16,
    pub time_source: u8,
}

/// Message bodies we understand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Body {
    Sync {
        origin_timestamp: PtpTime,
    },
    DelayReq {
        origin_timestamp: PtpTime,
    },
    FollowUp {
        precise_origin_timestamp: PtpTime,
    },
    DelayResp {
        receive_timestamp: PtpTime,
        requesting_port_identity: PortIdentity,
    },
    Announce(Announce),
}

impl Body {
    /// Message type of this body.
    pub fn message_type(&self) -> MessageType {
        match self {
            Body::Sync { .. } => MessageType::Sync,
            Body::DelayReq { .. } => MessageType::DelayReq,
            Body::FollowUp { .. } => MessageType::FollowUp,
            Body::DelayResp { .. } => MessageType::DelayResp,
            Body::Announce(_) => MessageType::Announce,
        }
    }

    /// Fixed body length in bytes (after the header).
    pub fn wire_len(&self) -> usize {
        match self {
            Body::Sync { .. } | Body::DelayReq { .. } | Body::FollowUp { .. } => 10,
            Body::DelayResp { .. } => 20,
            Body::Announce(_) => 30,
        }
    }
}

/// A parsed (or to-be-sent) PTP message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Message {
    pub header: Header,
    pub body: Body,
}

fn read_ts(buf: &[u8], off: usize) -> Result<PtpTime, ParseError> {
    let b: &[u8; 10] = buf[off..off + 10].try_into().expect("10 bytes");
    PtpTime::read(b).ok_or(ParseError::InvalidTimestamp)
}

fn write_ts(t: PtpTime, out: &mut [u8], off: usize) {
    let b: &mut [u8; 10] = (&mut out[off..off + 10]).try_into().expect("10 bytes");
    t.write(b);
}

fn read_port_identity(b: &[u8]) -> PortIdentity {
    let mut ci = [0u8; 8];
    ci.copy_from_slice(&b[..8]);
    PortIdentity {
        clock_identity: ClockIdentity(ci),
        port_number: u16::from_be_bytes([b[8], b[9]]),
    }
}

fn write_port_identity(p: &PortIdentity, out: &mut [u8]) {
    out[..8].copy_from_slice(&p.clock_identity.0);
    out[8..10].copy_from_slice(&p.port_number.to_be_bytes());
}

impl Message {
    /// Parse one datagram.
    ///
    /// * `Ok(Some(msg))`: a supported message.
    /// * `Ok(None)`: a valid PTPv2 header of a type we ignore (Pdelay_*,
    ///   Signaling, Management, reserved).
    /// * `Err(_)`: not versionPTP 2, truncated or malformed.
    pub fn parse(buf: &[u8]) -> Result<Option<Message>, ParseError> {
        let Some(header) = Header::parse(buf)? else {
            return Ok(None);
        };
        let b = &buf[..header.message_length as usize];
        let need = |n: usize| -> Result<(), ParseError> {
            if b.len() < Header::LEN + n {
                Err(ParseError::TooShort {
                    needed: Header::LEN + n,
                    got: b.len(),
                })
            } else {
                Ok(())
            }
        };
        const H: usize = Header::LEN;
        let body = match header.message_type {
            MessageType::Sync => {
                need(10)?;
                Body::Sync {
                    origin_timestamp: read_ts(b, H)?,
                }
            }
            MessageType::DelayReq => {
                need(10)?;
                Body::DelayReq {
                    origin_timestamp: read_ts(b, H)?,
                }
            }
            MessageType::FollowUp => {
                need(10)?;
                Body::FollowUp {
                    precise_origin_timestamp: read_ts(b, H)?,
                }
            }
            MessageType::DelayResp => {
                need(20)?;
                Body::DelayResp {
                    receive_timestamp: read_ts(b, H)?,
                    requesting_port_identity: read_port_identity(&b[H + 10..H + 20]),
                }
            }
            MessageType::Announce => {
                need(30)?;
                let mut gm = [0u8; 8];
                gm.copy_from_slice(&b[H + 19..H + 27]);
                Body::Announce(Announce {
                    origin_timestamp: read_ts(b, H)?,
                    current_utc_offset: i16::from_be_bytes([b[H + 10], b[H + 11]]),
                    // b[H + 12] reserved
                    gm_priority1: b[H + 13],
                    gm_clock_quality: ClockQuality {
                        clock_class: b[H + 14],
                        clock_accuracy: b[H + 15],
                        offset_scaled_log_variance: u16::from_be_bytes([b[H + 16], b[H + 17]]),
                    },
                    gm_priority2: b[H + 18],
                    gm_identity: ClockIdentity(gm),
                    steps_removed: u16::from_be_bytes([b[H + 27], b[H + 28]]),
                    time_source: b[H + 29],
                })
            }
            MessageType::PdelayReq
            | MessageType::PdelayResp
            | MessageType::PdelayRespFollowUp
            | MessageType::Signaling
            | MessageType::Management => return Ok(None),
        };
        Ok(Some(Message { header, body }))
    }

    /// Message type (from the body).
    pub fn message_type(&self) -> MessageType {
        self.body.message_type()
    }

    /// Encoded length in bytes.
    pub fn wire_len(&self) -> usize {
        Header::LEN + self.body.wire_len()
    }

    /// Serialize into `out`, returning the number of bytes written.
    /// messageType, messageLength and controlField are derived from the body;
    /// all other header fields are written as stored.
    pub fn write(&self, out: &mut [u8]) -> Result<usize, EncodeError> {
        let len = self.wire_len();
        if out.len() < len {
            return Err(EncodeError {
                needed: len,
                got: out.len(),
            });
        }
        let mt = self.message_type();
        let mut h = self.header;
        h.message_type = mt;
        h.message_length = len as u16;
        h.control = mt.control_field();
        h.write(out);
        const H: usize = Header::LEN;
        match &self.body {
            Body::Sync { origin_timestamp } | Body::DelayReq { origin_timestamp } => {
                write_ts(*origin_timestamp, out, H)
            }
            Body::FollowUp {
                precise_origin_timestamp,
            } => write_ts(*precise_origin_timestamp, out, H),
            Body::DelayResp {
                receive_timestamp,
                requesting_port_identity,
            } => {
                write_ts(*receive_timestamp, out, H);
                write_port_identity(requesting_port_identity, &mut out[H + 10..H + 20]);
            }
            Body::Announce(a) => {
                write_ts(a.origin_timestamp, out, H);
                out[H + 10..H + 12].copy_from_slice(&a.current_utc_offset.to_be_bytes());
                out[H + 12] = 0;
                out[H + 13] = a.gm_priority1;
                out[H + 14] = a.gm_clock_quality.clock_class;
                out[H + 15] = a.gm_clock_quality.clock_accuracy;
                out[H + 16..H + 18]
                    .copy_from_slice(&a.gm_clock_quality.offset_scaled_log_variance.to_be_bytes());
                out[H + 18] = a.gm_priority2;
                out[H + 19..H + 27].copy_from_slice(&a.gm_identity.0);
                out[H + 27..H + 29].copy_from_slice(&a.steps_removed.to_be_bytes());
                out[H + 29] = a.time_source;
            }
        }
        Ok(len)
    }

    /// Serialize into a new `Vec` (non-real-time use only: allocates).
    pub fn to_vec(&self) -> Vec<u8> {
        let mut v = vec![0u8; self.wire_len()];
        self.write(&mut v).expect("buffer sized by wire_len");
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pid(last: u8, port: u16) -> PortIdentity {
        PortIdentity::new(
            ClockIdentity([0x00, 0x1D, 0xC1, 0xFF, 0xFE, 0x00, 0x00, last]),
            port,
        )
    }

    /// Hand-built two-step Sync from a Dante-like GM, checked field by field.
    #[test]
    fn parse_hand_built_sync_vector() {
        let bytes: [u8; 44] = [
            0x00, // transportSpecific 0, messageType 0 (Sync)
            0x02, // minor 0, versionPTP 2
            0x00, 0x2C, // messageLength 44
            0x00, // domain 0
            0x00, // minorSdoId
            0x02, 0x08, // flags: twoStep | ptpTimescale
            0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x80, 0x00, // correction 1.5 ns
            0x00, 0x00, 0x00, 0x00, // reserved
            0x00, 0x1D, 0xC1, 0xFF, 0xFE, 0x12, 0x34, 0x56, // clockIdentity
            0x00, 0x01, // portNumber 1
            0xAB, 0xCD, // sequenceId
            0x00, // control Sync
            0xFD, // logMessageInterval -3
            0x00, 0x00, 0x65, 0x5C, 0x3A, 0x80, // seconds 0x655C3A80
            0x1D, 0xCD, 0x65, 0x00, // ns 500_000_000
        ];
        let m = Message::parse(&bytes).unwrap().unwrap();
        let h = m.header;
        assert_eq!(h.transport_specific, 0);
        assert_eq!(h.message_type, MessageType::Sync);
        assert_eq!(h.minor_version, 0);
        assert_eq!(h.message_length, 44);
        assert_eq!(h.domain, 0);
        assert!(h.flags.two_step());
        assert!(h.flags.ptp_timescale());
        assert!(!h.flags.unicast());
        assert!(!h.flags.current_utc_offset_valid());
        assert_eq!(h.correction.scaled(), 0x18000);
        assert_eq!(h.correction.ns_f64(), 1.5);
        assert_eq!(
            h.source_port_identity,
            PortIdentity::new(
                ClockIdentity([0x00, 0x1D, 0xC1, 0xFF, 0xFE, 0x12, 0x34, 0x56]),
                1
            )
        );
        assert_eq!(h.sequence_id, 0xABCD);
        assert_eq!(h.control, 0);
        assert_eq!(h.log_message_interval, -3);
        assert_eq!(
            m.body,
            Body::Sync {
                origin_timestamp: PtpTime {
                    seconds: 0x655C_3A80,
                    nanoseconds: 500_000_000
                }
            }
        );
        // Re-serialization is byte exact.
        assert_eq!(m.to_vec(), bytes.to_vec());
    }

    /// Hand-built Announce, checked field by field.
    #[test]
    fn parse_hand_built_announce_vector() {
        let mut bytes = vec![
            0x0B, 0x12, 0x00, 0x40, // Announce, v2.1, length 64
            0x00, 0x00, 0x00, 0x0C, // domain 0, sdo 0, flags utcValid|ptpTimescale
        ];
        bytes.extend_from_slice(&[0; 8]); // correction
        bytes.extend_from_slice(&[0; 4]);
        bytes.extend_from_slice(&[0x00, 0x1D, 0xC1, 0xFF, 0xFE, 0x12, 0x34, 0x56, 0x00, 0x01]);
        bytes.extend_from_slice(&[0x00, 0x07, 0x05, 0x01]); // seq 7, control 5, log 1
        bytes.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0]); // origin ts
        bytes.extend_from_slice(&[0x00, 0x25]); // utc offset 37
        bytes.push(0); // reserved
        bytes.push(128); // priority1
        bytes.extend_from_slice(&[6, 0x21, 0x4E, 0x5D]); // class 6, acc 0x21, var 0x4E5D
        bytes.push(128); // priority2
        bytes.extend_from_slice(&[0x00, 0x1D, 0xC1, 0xFF, 0xFE, 0x12, 0x34, 0x56]);
        bytes.extend_from_slice(&[0x00, 0x00]); // stepsRemoved
        bytes.push(0x20); // timeSource GPS
        assert_eq!(bytes.len(), 64);
        let m = Message::parse(&bytes).unwrap().unwrap();
        assert_eq!(m.header.minor_version, 1);
        assert_eq!(m.header.log_message_interval, 1);
        assert_eq!(m.header.control, 5);
        assert!(m.header.flags.current_utc_offset_valid() && m.header.flags.ptp_timescale());
        let Body::Announce(a) = m.body else {
            panic!("not announce")
        };
        assert_eq!(a.origin_timestamp, PtpTime::ZERO);
        assert_eq!(a.current_utc_offset, 37);
        assert_eq!(a.gm_priority1, 128);
        assert_eq!(a.gm_clock_quality.clock_class, 6);
        assert_eq!(a.gm_clock_quality.clock_accuracy, 0x21);
        assert_eq!(a.gm_clock_quality.offset_scaled_log_variance, 0x4E5D);
        assert_eq!(a.gm_priority2, 128);
        assert_eq!(a.gm_identity, m.header.source_port_identity.clock_identity);
        assert_eq!(a.steps_removed, 0);
        assert_eq!(a.time_source, 0x20);
        assert_eq!(m.to_vec(), bytes);
    }

    #[test]
    fn delay_resp_roundtrip_and_layout() {
        let mut h = Header::new(MessageType::DelayResp, 3, pid(1, 1), 42, -3);
        h.correction = Correction(-5);
        let m = Message {
            header: h,
            body: Body::DelayResp {
                receive_timestamp: PtpTime::new(1, 2).unwrap(),
                requesting_port_identity: pid(9, 7),
            },
        };
        let v = m.to_vec();
        assert_eq!(v.len(), 54);
        assert_eq!(v[0], 0x09);
        assert_eq!(&v[2..4], &[0, 54]);
        assert_eq!(v[4], 3);
        assert_eq!(&v[8..16], &(-5i64).to_be_bytes());
        assert_eq!(v[32], 3);
        assert_eq!(v[33], 0xFD);
        assert_eq!(&v[34..44], &[0, 0, 0, 0, 0, 1, 0, 0, 0, 2]);
        assert_eq!(&v[44..52], &[0x00, 0x1D, 0xC1, 0xFF, 0xFE, 0, 0, 9]);
        assert_eq!(&v[52..54], &[0, 7]);
        let back = Message::parse(&v).unwrap().unwrap();
        assert_eq!(back.body, m.body);
        assert_eq!(back.header.message_length, 54);
        assert_eq!(back.header.correction, Correction(-5));
    }

    #[test]
    fn roundtrip_all_types() {
        let ts = PtpTime::new(1_700_000_037, 123_456_789).unwrap();
        let bodies = [
            Body::Sync {
                origin_timestamp: ts,
            },
            Body::DelayReq {
                origin_timestamp: ts,
            },
            Body::FollowUp {
                precise_origin_timestamp: ts,
            },
            Body::DelayResp {
                receive_timestamp: ts,
                requesting_port_identity: pid(3, 1),
            },
            Body::Announce(Announce {
                origin_timestamp: ts,
                current_utc_offset: 37,
                gm_priority1: 250,
                gm_clock_quality: ClockQuality::ETHERAUDIO_DEFAULT,
                gm_priority2: 250,
                gm_identity: pid(1, 1).clock_identity,
                steps_removed: 0,
                time_source: 0xA0,
            }),
        ];
        for body in bodies {
            let mut h = Header::new(body.message_type(), 0, pid(1, 1), 1, 0);
            h.flags = Flags::default().with(Flags::TWO_STEP);
            let m = Message { header: h, body };
            let v = m.to_vec();
            let p = Message::parse(&v).unwrap().unwrap();
            assert_eq!(p.body, body);
            assert_eq!(p.header.message_type, body.message_type());
            assert_eq!(p.header.control, body.message_type().control_field());
            assert_eq!(p.header.message_length as usize, v.len());
            assert_eq!(p.to_vec(), v);
        }
    }

    #[test]
    fn rejects_v1_and_other_versions() {
        let mut v = Message {
            header: Header::new(MessageType::Sync, 0, pid(1, 1), 1, 0),
            body: Body::Sync {
                origin_timestamp: PtpTime::ZERO,
            },
        }
        .to_vec();
        v[1] = 0x01; // PTPv1 (versionPTP u16 = 1)
        assert_eq!(
            Message::parse(&v),
            Err(ParseError::UnsupportedVersion { major: 1, minor: 0 })
        );
        v[1] = 0x03;
        assert!(matches!(
            Message::parse(&v),
            Err(ParseError::UnsupportedVersion { .. })
        ));
        v[1] = 0x21; // minor 2, versionPTP 1: still PTPv1
        assert!(matches!(
            Message::parse(&v),
            Err(ParseError::UnsupportedVersion { major: 1, minor: 2 })
        ));
        // Every minor version of versionPTP 2 is accepted (2.1 is
        // 1588-2019, 2.2 and up are future minor versions).
        for (byte, minor) in [(0x02u8, 0u8), (0x12, 1), (0x22, 2), (0xF2, 15)] {
            v[1] = byte;
            let m = Message::parse(&v).unwrap().unwrap();
            assert_eq!(m.header.minor_version, minor);
            // What we send for it is always 2.0.
            let mut h = m.header;
            h.minor_version = 0;
            assert_eq!(
                Message {
                    header: h,
                    body: m.body
                }
                .to_vec()[1],
                0x02
            );
        }
        // A real PTPv1 Sync is 124 bytes starting 0x00 0x01.
        let mut v1 = vec![0u8; 124];
        v1[1] = 1;
        assert!(matches!(
            Message::parse(&v1),
            Err(ParseError::UnsupportedVersion { major: 1, .. })
        ));
    }

    #[test]
    fn ignores_unknown_types() {
        let mut v = Message {
            header: Header::new(MessageType::Sync, 0, pid(1, 1), 1, 0),
            body: Body::Sync {
                origin_timestamp: PtpTime::ZERO,
            },
        }
        .to_vec();
        for t in [0x2u8, 0x3, 0x4, 0x7, 0xA, 0xC, 0xD, 0xE, 0xF] {
            v[0] = t;
            assert_eq!(Message::parse(&v), Ok(None), "type {t:#x}");
        }
    }

    #[test]
    fn rejects_truncated_and_bad_lengths() {
        let v = Message {
            header: Header::new(MessageType::DelayResp, 0, pid(1, 1), 1, 0),
            body: Body::DelayResp {
                receive_timestamp: PtpTime::ZERO,
                requesting_port_identity: pid(2, 1),
            },
        }
        .to_vec();
        assert!(matches!(
            Message::parse(&v[..20]),
            Err(ParseError::TooShort { .. })
        ));
        assert!(matches!(
            Message::parse(&v[..50]),
            Err(ParseError::BadLength { .. })
        ));
        let mut short = v.clone();
        short[3] = 44; // claims 44 bytes: body truncated
        assert!(matches!(
            Message::parse(&short),
            Err(ParseError::TooShort { .. })
        ));
        let mut tiny = v.clone();
        tiny[3] = 10;
        assert!(matches!(
            Message::parse(&tiny),
            Err(ParseError::BadLength { .. })
        ));
        assert!(matches!(
            Message::parse(&[]),
            Err(ParseError::TooShort { .. })
        ));
        // Trailing TLV bytes are allowed.
        let mut long = v.clone();
        long.extend_from_slice(&[0, 8, 0, 4, 1, 2, 3, 4]);
        long[3] = 62;
        assert!(Message::parse(&long).unwrap().is_some());
        // Bad nanoseconds.
        let mut bad = v;
        bad[40..44].copy_from_slice(&1_000_000_000u32.to_be_bytes());
        assert_eq!(Message::parse(&bad), Err(ParseError::InvalidTimestamp));
    }

    #[test]
    fn write_into_small_buffer_fails() {
        let m = Message {
            header: Header::new(MessageType::Sync, 0, pid(1, 1), 1, 0),
            body: Body::Sync {
                origin_timestamp: PtpTime::ZERO,
            },
        };
        let mut b = [0u8; 43];
        assert_eq!(
            m.write(&mut b),
            Err(EncodeError {
                needed: 44,
                got: 43
            })
        );
        let mut b = [0u8; 64];
        assert_eq!(m.write(&mut b), Ok(44));
    }

    #[test]
    fn flags_bits() {
        let f = Flags(0x060C);
        assert!(f.two_step() && f.unicast() && f.current_utc_offset_valid() && f.ptp_timescale());
        assert!(MessageType::Sync.is_event() && MessageType::DelayReq.is_event());
        assert!(!MessageType::FollowUp.is_event() && !MessageType::Announce.is_event());
    }
}
