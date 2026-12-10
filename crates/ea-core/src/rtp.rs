// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! RTP (RFC 3550) header parsing/serialisation and sequence tracking.
//!
//! **Real-time:** everything here is allocation free and lock free; parsing
//! borrows the caller's buffer and building writes into a caller-provided
//! buffer, so it can run on the tx/rx threads.

use thiserror::Error;

/// RTP version (always 2).
pub const RTP_VERSION: u8 = 2;
/// Fixed RTP header length without CSRCs or extension.
pub const RTP_HEADER_LEN: usize = 12;
/// Payload type used for transmitted AES67 streams (SPEC 5).
pub const AES67_PAYLOAD_TYPE: u8 = 98;

/// Errors from RTP parsing and building.
#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum RtpError {
    /// Fewer than 12 bytes.
    #[error("packet shorter than the RTP header")]
    TooShort,
    /// Version field is not 2.
    #[error("unsupported RTP version {0}")]
    BadVersion(u8),
    /// The CSRC list or header extension runs past the end of the packet.
    #[error("CSRC list or header extension overruns the packet")]
    Truncated,
    /// The padding count is 0 or larger than the payload.
    #[error("invalid RTP padding")]
    BadPadding,
    /// Payload type 72..=76 overlaps RTCP packet types (RFC 3550 5.1/RFC 5761).
    #[error("payload type {0} collides with RTCP")]
    RtcpPayloadType(u8),
    /// Payload type is not 0..=127.
    #[error("invalid payload type {0}")]
    InvalidPayloadType(u8),
    /// The output buffer is too small.
    #[error("output buffer too small")]
    BufferTooSmall,
}

/// The fields of a fixed RTP header we use (V=2, no CSRC, no extension on
/// transmit).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RtpHeader {
    /// Marker bit.
    pub marker: bool,
    /// Payload type (7 bits).
    pub payload_type: u8,
    /// Sequence number.
    pub sequence: u16,
    /// RTP timestamp (media sample time mod 2^32).
    pub timestamp: u32,
    /// Synchronisation source identifier.
    pub ssrc: u32,
}

impl RtpHeader {
    /// Writes a 12-byte header (V=2, P=0, X=0, CC=0) to the start of `out`.
    /// Returns [`RTP_HEADER_LEN`].
    #[inline]
    pub fn write_to(&self, out: &mut [u8]) -> Result<usize, RtpError> {
        if self.payload_type > 127 {
            return Err(RtpError::InvalidPayloadType(self.payload_type));
        }
        let out = out
            .get_mut(..RTP_HEADER_LEN)
            .ok_or(RtpError::BufferTooSmall)?;
        out[0] = RTP_VERSION << 6;
        out[1] = ((self.marker as u8) << 7) | self.payload_type;
        out[2..4].copy_from_slice(&self.sequence.to_be_bytes());
        out[4..8].copy_from_slice(&self.timestamp.to_be_bytes());
        out[8..12].copy_from_slice(&self.ssrc.to_be_bytes());
        Ok(RTP_HEADER_LEN)
    }
}

/// A parsed RTP packet borrowing its buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RtpPacket<'a> {
    /// Fixed header fields.
    pub header: RtpHeader,
    /// Number of CSRC entries skipped.
    pub csrc_count: u8,
    /// True if a header extension was present (and skipped).
    pub has_extension: bool,
    /// Padding bytes removed from the end (0 if P=0).
    pub padding: u8,
    /// The payload (after CSRCs/extension, before padding).
    pub payload: &'a [u8],
}

/// Parses an RTP packet. CSRCs and header extensions are bounds-checked and
/// skipped; padding is validated and stripped. Payload types that collide
/// with RTCP (72..=76) are rejected so RTCP on the same port is not
/// mistaken for media.
pub fn parse(buf: &[u8]) -> Result<RtpPacket<'_>, RtpError> {
    if buf.len() < RTP_HEADER_LEN {
        return Err(RtpError::TooShort);
    }
    let b0 = buf[0];
    let version = b0 >> 6;
    if version != RTP_VERSION {
        return Err(RtpError::BadVersion(version));
    }
    let has_padding = b0 & 0x20 != 0;
    let has_extension = b0 & 0x10 != 0;
    let csrc_count = b0 & 0x0F;
    let marker = buf[1] & 0x80 != 0;
    let payload_type = buf[1] & 0x7F;
    if (72..=76).contains(&payload_type) {
        return Err(RtpError::RtcpPayloadType(payload_type));
    }
    let mut off = RTP_HEADER_LEN + 4 * csrc_count as usize;
    if off > buf.len() {
        return Err(RtpError::Truncated);
    }
    if has_extension {
        if off + 4 > buf.len() {
            return Err(RtpError::Truncated);
        }
        let words = u16::from_be_bytes([buf[off + 2], buf[off + 3]]) as usize;
        off += 4 + 4 * words;
        if off > buf.len() {
            return Err(RtpError::Truncated);
        }
    }
    let mut end = buf.len();
    let mut padding = 0u8;
    if has_padding {
        padding = buf[end - 1];
        if padding == 0 || padding as usize > end - off {
            return Err(RtpError::BadPadding);
        }
        end -= padding as usize;
    }
    Ok(RtpPacket {
        header: RtpHeader {
            marker,
            payload_type,
            sequence: u16::from_be_bytes([buf[2], buf[3]]),
            timestamp: u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]),
            ssrc: u32::from_be_bytes([buf[8], buf[9], buf[10], buf[11]]),
        },
        csrc_count,
        has_extension,
        padding,
        payload: &buf[off..end],
    })
}

/// Writes header + `payload` into `out`; returns the packet length.
#[inline]
pub fn write_packet(header: &RtpHeader, payload: &[u8], out: &mut [u8]) -> Result<usize, RtpError> {
    build_packet(header, payload.len(), out, |p| p.copy_from_slice(payload))
}

/// Writes the header into `out` and lets `fill` write exactly `payload_len`
/// bytes of payload in place (e.g. L24 encoding straight from the ring, no
/// intermediate buffer). Returns the packet length.
#[inline]
pub fn build_packet<F: FnOnce(&mut [u8])>(
    header: &RtpHeader,
    payload_len: usize,
    out: &mut [u8],
    fill: F,
) -> Result<usize, RtpError> {
    let total = RTP_HEADER_LEN + payload_len;
    if out.len() < total {
        return Err(RtpError::BufferTooSmall);
    }
    header.write_to(out)?;
    fill(&mut out[RTP_HEADER_LEN..total]);
    Ok(total)
}

/// Classification of one received sequence number by [`SeqTracker::update`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeqEvent {
    /// First packet seen (or first after [`SeqTracker::reset`]).
    First,
    /// The next expected sequence number.
    InOrder,
    /// Ahead of expectation; this many packets were skipped (counted lost).
    Gap(u16),
    /// Already received.
    Duplicate,
    /// An older packet that had not been received yet (arrived late; it was
    /// counted lost when the gap was seen and is now un-counted).
    Reordered,
    /// A jump too large to be loss or reordering (sender restart); tracking
    /// restarted at this sequence number without counting loss.
    Resync,
}

/// Tracks a stream's 16-bit RTP sequence numbers with wraparound and counts
/// received, lost, duplicate and reordered packets.
///
/// A 128-packet history bitmap distinguishes duplicates from late
/// (reordered) packets. Forward jumps up to [`SeqTracker::MAX_DROPOUT`] are
/// loss; backward jumps beyond the history window, or forward jumps larger
/// than `MAX_DROPOUT`, resynchronise. Allocation free, `Copy`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SeqTracker {
    started: bool,
    /// Extended (wrap-counted) highest sequence number received.
    highest: u64,
    /// Bit i set = sequence `highest - i` received.
    history: u128,
    received: u64,
    lost: u64,
    duplicates: u64,
    reordered: u64,
    resyncs: u64,
}

impl SeqTracker {
    /// Largest forward jump still treated as packet loss (RFC 3550 A.1).
    pub const MAX_DROPOUT: u16 = 3000;
    /// History window for duplicate/reorder detection, in packets.
    pub const HISTORY: u16 = 128;

    /// A fresh tracker.
    pub const fn new() -> Self {
        SeqTracker {
            started: false,
            highest: 0,
            history: 0,
            received: 0,
            lost: 0,
            duplicates: 0,
            reordered: 0,
            resyncs: 0,
        }
    }

    /// Forgets the sequence state (counters are kept).
    pub fn reset(&mut self) {
        self.started = false;
        self.history = 0;
    }

    /// Records a received sequence number and classifies it.
    pub fn update(&mut self, seq: u16) -> SeqEvent {
        if !self.started {
            self.started = true;
            self.highest = (1u64 << 16) | seq as u64; // headroom for early reorder
            self.history = 1;
            self.received += 1;
            return SeqEvent::First;
        }
        let delta = seq.wrapping_sub(self.highest as u16) as i16;
        if delta > 0 {
            let d = delta as u16;
            if d > Self::MAX_DROPOUT {
                return self.resync(seq);
            }
            self.highest += d as u64;
            self.history = if d >= Self::HISTORY {
                1
            } else {
                (self.history << d) | 1
            };
            self.received += 1;
            if d == 1 {
                SeqEvent::InOrder
            } else {
                self.lost += (d - 1) as u64;
                SeqEvent::Gap(d - 1)
            }
        } else if delta == 0 {
            self.duplicates += 1;
            SeqEvent::Duplicate
        } else {
            let back = delta.unsigned_abs();
            if back >= Self::HISTORY {
                return self.resync(seq);
            }
            let bit = 1u128 << back;
            if self.history & bit != 0 {
                self.duplicates += 1;
                SeqEvent::Duplicate
            } else {
                self.history |= bit;
                self.received += 1;
                self.reordered += 1;
                self.lost = self.lost.saturating_sub(1);
                SeqEvent::Reordered
            }
        }
    }

    fn resync(&mut self, seq: u16) -> SeqEvent {
        self.resyncs += 1;
        self.received += 1;
        self.highest = ((self.highest >> 16) + 1) << 16 | seq as u64;
        self.history = 1;
        SeqEvent::Resync
    }

    /// Packets received (excluding duplicates).
    pub fn received(&self) -> u64 {
        self.received
    }
    /// Packets lost (gaps not later filled by reordered packets).
    pub fn lost(&self) -> u64 {
        self.lost
    }
    /// Duplicate packets.
    pub fn duplicates(&self) -> u64 {
        self.duplicates
    }
    /// Packets that arrived out of order (late).
    pub fn reordered(&self) -> u64 {
        self.reordered
    }
    /// Number of resynchronisations.
    pub fn resyncs(&self) -> u64 {
        self.resyncs
    }
    /// Highest sequence number received, if any.
    pub fn highest(&self) -> Option<u16> {
        self.started.then_some(self.highest as u16)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_roundtrip() {
        let h = RtpHeader {
            marker: true,
            payload_type: 98,
            sequence: 0xBEEF,
            timestamp: 0xDEAD_BEEF,
            ssrc: 0x0102_0304,
        };
        let mut buf = [0u8; 64];
        let payload = [1u8, 2, 3, 4, 5, 6];
        let n = write_packet(&h, &payload, &mut buf).unwrap();
        assert_eq!(n, 18);
        assert_eq!(
            &buf[..12],
            &[0x80, 0xE2, 0xBE, 0xEF, 0xDE, 0xAD, 0xBE, 0xEF, 1, 2, 3, 4]
        );
        let p = parse(&buf[..n]).unwrap();
        assert_eq!(p.header, h);
        assert_eq!(p.payload, &payload);
        assert_eq!((p.csrc_count, p.has_extension, p.padding), (0, false, 0));
    }

    #[test]
    fn write_errors() {
        let mut small = [0u8; 11];
        assert_eq!(
            RtpHeader::default().write_to(&mut small),
            Err(RtpError::BufferTooSmall)
        );
        let mut buf = [0u8; 20];
        assert_eq!(
            write_packet(&RtpHeader::default(), &[0; 9], &mut buf),
            Err(RtpError::BufferTooSmall)
        );
        let bad = RtpHeader {
            payload_type: 128,
            ..Default::default()
        };
        assert_eq!(
            bad.write_to(&mut buf),
            Err(RtpError::InvalidPayloadType(128))
        );
    }

    #[test]
    fn build_in_place() {
        let mut buf = [0u8; 12 + 6];
        let h = RtpHeader {
            payload_type: AES67_PAYLOAD_TYPE,
            ..Default::default()
        };
        let n = build_packet(&h, 6, &mut buf, |p| {
            assert_eq!(p.len(), 6);
            p.fill(0xAA);
        })
        .unwrap();
        assert_eq!(n, 18);
        assert!(buf[12..].iter().all(|&b| b == 0xAA));
    }

    #[test]
    fn parse_csrc_extension_padding() {
        // V=2 P=1 X=1 CC=2
        let mut p = vec![0xB2, 0x61, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3];
        p.extend_from_slice(&[0xAA; 8]); // two CSRCs
        p.extend_from_slice(&[0xBE, 0xDE, 0, 1]); // ext header, 1 word
        p.extend_from_slice(&[0xCC; 4]); // ext data
        p.extend_from_slice(&[9, 8, 7]); // payload
        p.extend_from_slice(&[0, 0, 3]); // 3 bytes padding
        let r = parse(&p).unwrap();
        assert_eq!(r.header.payload_type, 97);
        assert_eq!(r.header.sequence, 1);
        assert_eq!(r.csrc_count, 2);
        assert!(r.has_extension);
        assert_eq!(r.padding, 3);
        assert_eq!(r.payload, &[9, 8, 7]);
    }

    #[test]
    fn parse_rejects_bad_packets() {
        assert_eq!(parse(&[0x80; 11]), Err(RtpError::TooShort));
        let mut p = [0u8; 12];
        p[0] = 0x40;
        assert_eq!(parse(&p), Err(RtpError::BadVersion(1)));
        p[0] = 0x81; // CC=1 but no room
        assert_eq!(parse(&p), Err(RtpError::Truncated));
        p[0] = 0x90; // X=1 but no ext header
        assert_eq!(parse(&p), Err(RtpError::Truncated));
        let mut q = vec![0x90, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 5];
        assert_eq!(parse(&q), Err(RtpError::Truncated)); // ext says 5 words
        q[0] = 0xA0; // P=1, last byte 5 > payload len 4
        assert_eq!(parse(&q), Err(RtpError::BadPadding));
        q[15] = 0;
        assert_eq!(parse(&q), Err(RtpError::BadPadding)); // zero padding count
        q[15] = 4; // whole payload is padding: valid, empty payload
        assert_eq!(parse(&q).unwrap().payload, &[] as &[u8]);
        // RTCP sender report (PT 200 -> byte 0xC8 -> marker + PT 72).
        let rtcp = [0x80, 0xC8, 0, 6, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(parse(&rtcp), Err(RtpError::RtcpPayloadType(72)));
    }

    #[test]
    fn seq_in_order_and_wrap() {
        let mut t = SeqTracker::new();
        assert_eq!(t.highest(), None);
        assert_eq!(t.update(65_534), SeqEvent::First);
        assert_eq!(t.update(65_535), SeqEvent::InOrder);
        assert_eq!(t.update(0), SeqEvent::InOrder);
        assert_eq!(t.update(1), SeqEvent::InOrder);
        assert_eq!(t.received(), 4);
        assert_eq!(t.lost(), 0);
        assert_eq!(t.highest(), Some(1));
    }

    #[test]
    fn seq_loss_reorder_duplicate() {
        let mut t = SeqTracker::new();
        t.update(65_530);
        assert_eq!(t.update(65_533), SeqEvent::Gap(2)); // 31,32 missing
        assert_eq!(t.lost(), 2);
        assert_eq!(t.update(65_531), SeqEvent::Reordered);
        assert_eq!(t.lost(), 1);
        assert_eq!(t.update(65_531), SeqEvent::Duplicate);
        assert_eq!(t.update(65_533), SeqEvent::Duplicate);
        assert_eq!(t.update(2), SeqEvent::Gap(4)); // 34,35,0,1 missing, across wrap
        assert_eq!(t.lost(), 5);
        assert_eq!(t.update(65_532), SeqEvent::Reordered); // late, across wrap
        assert_eq!(t.update(0), SeqEvent::Reordered);
        assert_eq!(t.lost(), 3);
        assert_eq!(t.duplicates(), 2);
        assert_eq!(t.reordered(), 3);
        assert_eq!(t.received(), 6);
    }

    #[test]
    fn seq_resync_on_large_jumps() {
        let mut t = SeqTracker::new();
        t.update(100);
        assert_eq!(t.update(100 + 3001), SeqEvent::Resync);
        assert_eq!(t.lost(), 0);
        assert_eq!(t.update(3102), SeqEvent::InOrder);
        assert_eq!(t.update(3102 - 200), SeqEvent::Resync); // far behind window
        assert_eq!(t.resyncs(), 2);
        assert_eq!(t.update(2903), SeqEvent::InOrder);
        // A gap larger than the history window still counts loss.
        assert_eq!(t.update(2903 + 501), SeqEvent::Gap(500));
        assert_eq!(t.update(2903 + 300), SeqEvent::Resync); // beyond 128 history
    }

    #[test]
    fn seq_reset_keeps_counters() {
        let mut t = SeqTracker::new();
        t.update(1);
        t.update(5);
        t.reset();
        assert_eq!(t.update(1000), SeqEvent::First);
        assert_eq!(t.lost(), 3);
        assert_eq!(t.received(), 3);
    }

    #[test]
    fn seq_long_run_random_loss() {
        let mut t = SeqTracker::new();
        let mut seq: u16 = 40_000;
        let mut dropped = 0u64;
        let mut sent = 0u64;
        let mut x: u32 = 12345;
        for _ in 0..200_000 {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            sent += 1;
            if (x >> 16) % 100 == 37 && sent > 1 {
                dropped += 1;
            } else {
                t.update(seq);
            }
            seq = seq.wrapping_add(1);
        }
        // Trailing drops are not detected until the next packet arrives.
        assert!(t.lost() <= dropped && t.lost() + 3 >= dropped);
        assert_eq!(t.received() + dropped, sent);
    }
}
