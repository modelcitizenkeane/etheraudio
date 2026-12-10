// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! SAP (RFC 2974) announcement encoding and decoding, IPv4 only (SPEC 5).
//!
//! Wire format:
//!
//! ```text
//!  0                   1                   2                   3
//!  0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
//! +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
//! | V=1 |A|R|T|E|C|   auth len    |         msg id hash           |
//! +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
//! |                originating source (32 bits for IPv4)          |
//! +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
//! |                optional authentication data (auth len words)  |
//! |  optional payload type ("application/sdp\0")  |  payload ...  |
//! ```
//!
//! Not real-time (the SAP thread is a normal thread); decoding borrows the
//! input, encoding writes into a caller buffer or a `Vec`.

use std::net::Ipv4Addr;
use thiserror::Error;

/// SAP multicast group for global-scope IPv4 announcements (SPEC 5).
pub const SAP_GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 255);
/// SAP UDP port.
pub const SAP_PORT: u16 = 9875;
/// Multicast TTL for SAP announcements.
pub const SAP_TTL: u32 = 16;
/// Announcement interval in seconds.
pub const SAP_INTERVAL_S: u64 = 30;
/// Discovered entries expire after this many seconds without announcement.
pub const SAP_EXPIRY_S: u64 = 120;
/// SDP payload type string (without the terminating NUL).
pub const SDP_MIME: &str = "application/sdp";
/// IPv4 SAP header length without auth data or payload type.
pub const SAP_HEADER_LEN: usize = 8;

const FLAG_A: u8 = 0x10;
const FLAG_R: u8 = 0x08;
const FLAG_T: u8 = 0x04;
const FLAG_E: u8 = 0x02;
const FLAG_C: u8 = 0x01;

/// Errors from SAP encoding/decoding.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum SapError {
    /// Shorter than the header, or auth data / payload type truncated.
    #[error("SAP packet truncated")]
    Truncated,
    /// Version field is not 1.
    #[error("unsupported SAP version {0}")]
    BadVersion(u8),
    /// Address type IPv6 (A=1) is not supported.
    #[error("IPv6 SAP is not supported")]
    Ipv6Unsupported,
    /// The payload is encrypted (E=1).
    #[error("encrypted SAP payloads are not supported")]
    Encrypted,
    /// The payload is compressed (C=1).
    #[error("compressed SAP payloads are not supported")]
    Compressed,
    /// The payload type is not `application/sdp`.
    #[error("SAP payload type is not application/sdp: {0}")]
    NotSdp(String),
    /// The SDP payload is not valid UTF-8.
    #[error("SAP payload is not UTF-8")]
    NotUtf8,
    /// The output buffer is too small.
    #[error("output buffer too small")]
    BufferTooSmall,
}

/// A decoded SAP packet borrowing its buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SapPacket<'a> {
    /// T bit: true for a deletion, false for an announcement.
    pub deletion: bool,
    /// 16-bit message id hash.
    pub msg_id_hash: u16,
    /// Originating source address.
    pub origin: Ipv4Addr,
    /// Payload type string if present (None for legacy packets where the
    /// SDP follows the header directly).
    pub payload_type: Option<&'a str>,
    /// The SDP payload (trailing NULs stripped).
    pub payload: &'a [u8],
}

impl<'a> SapPacket<'a> {
    /// The payload as SDP text.
    pub fn sdp(&self) -> Result<&'a str, SapError> {
        std::str::from_utf8(self.payload).map_err(|_| SapError::NotUtf8)
    }
}

/// Decodes a SAP packet. Accepts V=1 with IPv4 origin; skips
/// authentication data; rejects encrypted or compressed payloads and
/// payload types other than `application/sdp` (case-insensitive). If the
/// bytes after the header start with `v=0` the payload type is treated as
/// absent (legacy SAP, RFC 2974 section 6).
pub fn decode(buf: &[u8]) -> Result<SapPacket<'_>, SapError> {
    if buf.len() < SAP_HEADER_LEN {
        return Err(SapError::Truncated);
    }
    let b0 = buf[0];
    let version = b0 >> 5;
    if version != 1 {
        return Err(SapError::BadVersion(version));
    }
    if b0 & FLAG_A != 0 {
        return Err(SapError::Ipv6Unsupported);
    }
    if b0 & FLAG_E != 0 {
        return Err(SapError::Encrypted);
    }
    if b0 & FLAG_C != 0 {
        return Err(SapError::Compressed);
    }
    let auth_len = buf[1] as usize * 4;
    let msg_id_hash = u16::from_be_bytes([buf[2], buf[3]]);
    let origin = Ipv4Addr::new(buf[4], buf[5], buf[6], buf[7]);
    let mut rest = buf
        .get(SAP_HEADER_LEN + auth_len..)
        .ok_or(SapError::Truncated)?;

    let mut payload_type = None;
    if !rest.starts_with(b"v=0") {
        let nul = rest
            .iter()
            .position(|&b| b == 0)
            .ok_or(SapError::Truncated)?;
        let pt = std::str::from_utf8(&rest[..nul]).map_err(|_| SapError::NotUtf8)?;
        if !pt.eq_ignore_ascii_case(SDP_MIME) {
            return Err(SapError::NotSdp(pt.to_owned()));
        }
        payload_type = Some(pt);
        rest = &rest[nul + 1..];
    }
    let end = rest.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
    Ok(SapPacket {
        deletion: b0 & FLAG_T != 0,
        msg_id_hash,
        origin,
        payload_type,
        payload: &rest[..end],
    })
}

/// Encoded length of a packet carrying `sdp` (with payload type string).
pub fn encoded_len(sdp: &str) -> usize {
    SAP_HEADER_LEN + SDP_MIME.len() + 1 + sdp.len()
}

/// Encodes a SAP announcement (`deletion == false`) or deletion into
/// `out`: V=1, A=0, R=0, T, E=0, C=0, auth len 0, `msg_id_hash`, `origin`,
/// `application/sdp\0`, then `sdp`. Returns bytes written.
pub fn encode_into(
    deletion: bool,
    msg_id_hash: u16,
    origin: Ipv4Addr,
    sdp: &str,
    out: &mut [u8],
) -> Result<usize, SapError> {
    let n = encoded_len(sdp);
    let out = out.get_mut(..n).ok_or(SapError::BufferTooSmall)?;
    out[0] = (1 << 5) | if deletion { FLAG_T } else { 0 };
    debug_assert_eq!(out[0] & (FLAG_A | FLAG_R | FLAG_E | FLAG_C), 0);
    out[1] = 0;
    out[2..4].copy_from_slice(&msg_id_hash.to_be_bytes());
    out[4..8].copy_from_slice(&origin.octets());
    let mut off = SAP_HEADER_LEN;
    out[off..off + SDP_MIME.len()].copy_from_slice(SDP_MIME.as_bytes());
    off += SDP_MIME.len();
    out[off] = 0;
    off += 1;
    out[off..].copy_from_slice(sdp.as_bytes());
    Ok(n)
}

/// Like [`encode_into`] but returns a new `Vec`.
pub fn encode(deletion: bool, msg_id_hash: u16, origin: Ipv4Addr, sdp: &str) -> Vec<u8> {
    let mut v = vec![0u8; encoded_len(sdp)];
    // Cannot fail: the buffer has exactly the required length.
    let _ = encode_into(deletion, msg_id_hash, origin, sdp, &mut v);
    v
}

/// Returns the SDP origin line (`o=...`, without line terminator or
/// surrounding whitespace), if any.
pub fn origin_line(sdp: &str) -> Option<&str> {
    sdp.split('\n')
        .map(|l| l.trim())
        .find(|l| l.starts_with("o="))
}

/// 16-bit message id hash of an SDP origin line (SPEC 5): 32-bit FNV-1a of
/// the line's bytes (as returned by [`origin_line`], including `o=`),
/// folded by XOR of its halves. Never returns 0 (RFC 2974 reserves 0).
pub fn msg_id_hash(origin_line: &str) -> u16 {
    let mut h: u32 = 0x811c_9dc5;
    for &b in origin_line.as_bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    let v = ((h >> 16) ^ (h & 0xFFFF)) as u16;
    if v == 0 {
        1
    } else {
        v
    }
}

/// [`msg_id_hash`] of the SDP's origin line (or of the empty string if it
/// has none).
pub fn msg_id_hash_for_sdp(sdp: &str) -> u16 {
    msg_id_hash(origin_line(sdp).unwrap_or(""))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SDP: &str = "v=0\r\no=- 1423986 1423994 IN IP4 169.254.98.63\r\ns=Test\r\n";

    #[test]
    fn announce_roundtrip() {
        let origin = Ipv4Addr::new(192, 168, 1, 20);
        let h = msg_id_hash_for_sdp(SDP);
        let pkt = encode(false, h, origin, SDP);
        assert_eq!(pkt.len(), encoded_len(SDP));
        assert_eq!(pkt[0], 0x20);
        assert_eq!(pkt[1], 0);
        assert_eq!(&pkt[2..4], &h.to_be_bytes());
        assert_eq!(&pkt[4..8], &[192, 168, 1, 20]);
        assert_eq!(&pkt[8..24], b"application/sdp\0");
        let d = decode(&pkt).unwrap();
        assert!(!d.deletion);
        assert_eq!(d.msg_id_hash, h);
        assert_eq!(d.origin, origin);
        assert_eq!(d.payload_type, Some("application/sdp"));
        assert_eq!(d.sdp().unwrap(), SDP);
    }

    #[test]
    fn deletion_roundtrip() {
        let line = origin_line(SDP).unwrap();
        let mut buf = [0u8; 256];
        let n = encode_into(true, 0xABCD, Ipv4Addr::new(10, 0, 0, 1), line, &mut buf).unwrap();
        assert_eq!(buf[0], 0x24);
        let d = decode(&buf[..n]).unwrap();
        assert!(d.deletion);
        assert_eq!(d.msg_id_hash, 0xABCD);
        assert_eq!(d.sdp().unwrap(), "o=- 1423986 1423994 IN IP4 169.254.98.63");
        assert_eq!(
            encode_into(true, 1, Ipv4Addr::LOCALHOST, SDP, &mut buf[..10]),
            Err(SapError::BufferTooSmall)
        );
    }

    #[test]
    fn legacy_without_payload_type_and_auth_skip() {
        // V=1, auth len 1 word, SDP directly after the auth data, trailing NULs.
        let mut p = vec![0x20, 1, 0x12, 0x34, 172, 16, 0, 9, 0xDE, 0xAD, 0xBE, 0xEF];
        p.extend_from_slice(SDP.as_bytes());
        p.extend_from_slice(&[0, 0]);
        let d = decode(&p).unwrap();
        assert_eq!(d.payload_type, None);
        assert_eq!(d.origin, Ipv4Addr::new(172, 16, 0, 9));
        assert_eq!(d.msg_id_hash, 0x1234);
        assert_eq!(d.sdp().unwrap(), SDP);
    }

    #[test]
    fn rejects() {
        assert_eq!(decode(&[0x20, 0, 0, 0, 1, 2, 3]), Err(SapError::Truncated));
        let mut p = encode(false, 1, Ipv4Addr::LOCALHOST, SDP);
        p[0] = 0x20 | FLAG_E;
        assert_eq!(decode(&p), Err(SapError::Encrypted));
        p[0] = 0x20 | FLAG_C;
        assert_eq!(decode(&p), Err(SapError::Compressed));
        p[0] = 0x20 | FLAG_A;
        assert_eq!(decode(&p), Err(SapError::Ipv6Unsupported));
        p[0] = 0x40;
        assert_eq!(decode(&p), Err(SapError::BadVersion(2)));
        p[0] = 0x20;
        p[1] = 200; // auth data longer than the packet
        assert_eq!(decode(&p), Err(SapError::Truncated));
        // Other payload types.
        let mut q = vec![0x20, 0, 0, 1, 1, 2, 3, 4];
        q.extend_from_slice(b"application/x-other\0data");
        assert_eq!(
            decode(&q),
            Err(SapError::NotSdp("application/x-other".into()))
        );
        // Payload type without NUL terminator.
        let mut r = vec![0x20, 0, 0, 1, 1, 2, 3, 4];
        r.extend_from_slice(b"application/sdp");
        assert_eq!(decode(&r), Err(SapError::Truncated));
        // Case-insensitive MIME accepted.
        let mut s = vec![0x20, 0, 0, 1, 1, 2, 3, 4];
        s.extend_from_slice(b"Application/SDP\0v=0\r\n");
        assert_eq!(decode(&s).unwrap().sdp().unwrap(), "v=0\r\n");
        // Invalid UTF-8 SDP is reported on access.
        let mut u = vec![0x20, 0, 0, 1, 1, 2, 3, 4];
        u.extend_from_slice(b"application/sdp\0v=0\xff");
        assert_eq!(decode(&u).unwrap().sdp(), Err(SapError::NotUtf8));
    }

    #[test]
    fn hashes() {
        assert_eq!(
            origin_line(SDP),
            Some("o=- 1423986 1423994 IN IP4 169.254.98.63")
        );
        assert_eq!(origin_line("v=0\n"), None);
        let lf = SDP.replace("\r\n", "\n");
        assert_eq!(msg_id_hash_for_sdp(SDP), msg_id_hash_for_sdp(&lf));
        assert_ne!(
            msg_id_hash("o=- 1 1 IN IP4 1.2.3.4"),
            msg_id_hash("o=- 1 2 IN IP4 1.2.3.4")
        );
        // FNV-1a 32 of "" is 0x811c9dc5 -> 0x811c ^ 0x9dc5.
        assert_eq!(msg_id_hash(""), 0x811c ^ 0x9dc5);
        for i in 0..10_000 {
            assert_ne!(msg_id_hash(&format!("o=- {i} 1 IN IP4 10.0.0.1")), 0);
        }
    }
}
