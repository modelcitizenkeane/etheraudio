// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! L24 / L16 linear PCM payload conversion (SPEC 5).
//!
//! Payloads are big-endian, interleaved. float → L24: clamp to [−1, 1),
//! `round(x × 8388608)` (half away from zero) clamped to
//! [−8388608, 8388607]; NaN encodes as 0. L24 → float: `v / 8388608`;
//! L16 → float: `v / 32768`.
//!
//! **Real-time:** all functions are allocation free and lock free.

use crate::ring::Ring;
use thiserror::Error;

/// Full-scale factor for 24-bit samples (2^23).
pub const L24_SCALE: f32 = 8_388_608.0;
/// Full-scale factor for 16-bit samples (2^15).
pub const L16_SCALE: f32 = 32_768.0;
/// Largest L24 code.
pub const L24_MAX: i32 = 8_388_607;
/// Smallest L24 code.
pub const L24_MIN: i32 = -8_388_608;

/// Linear PCM payload encodings we handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Encoding {
    /// 16-bit big-endian signed (receive only).
    L16,
    /// 24-bit big-endian signed.
    L24,
}

impl Encoding {
    /// Bytes per sample (2 or 3).
    pub const fn bytes_per_sample(self) -> usize {
        match self {
            Encoding::L16 => 2,
            Encoding::L24 => 3,
        }
    }

    /// The SDP `rtpmap` encoding name ("L16" or "L24").
    pub const fn as_str(self) -> &'static str {
        match self {
            Encoding::L16 => "L16",
            Encoding::L24 => "L24",
        }
    }

    /// Parses an SDP encoding name, case-insensitively.
    pub fn from_name(s: &str) -> Option<Encoding> {
        if s.eq_ignore_ascii_case("L24") {
            Some(Encoding::L24)
        } else if s.eq_ignore_ascii_case("L16") {
            Some(Encoding::L16)
        } else {
            None
        }
    }
}

impl core::fmt::Display for Encoding {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Errors from payload conversion.
#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum PayloadError {
    /// Zero channels requested.
    #[error("zero channels")]
    ZeroChannels,
    /// Payload length is not a whole number of frames.
    #[error("payload length {len} is not a multiple of the frame size {frame}")]
    BadLength {
        /// Payload length in bytes.
        len: usize,
        /// Frame size in bytes.
        frame: usize,
    },
    /// The output buffer is too small.
    #[error("output buffer too small")]
    BufferTooSmall,
    /// A channel map does not fit the stream: `starts` must have
    /// `channels + 1` non-decreasing entries ending at most at `dsts.len()`.
    #[error("channel map does not match the stream")]
    BadChannelMap,
}

/// Converts a float sample to an L24 code (SPEC 5).
#[inline]
pub fn f32_to_l24(x: f32) -> i32 {
    if x.is_nan() {
        return 0;
    }
    // Scaling by 2^23 is exact in f32, and so is round(); clamping the
    // result covers both the [-1, 1) input clamp and the code range.
    let v = (x.clamp(-1.0, 1.0) * L24_SCALE).round();
    v.clamp(L24_MIN as f32, L24_MAX as f32) as i32
}

/// Converts an L24 code (sign-extended in an i32) to float.
#[inline]
pub fn l24_to_f32(v: i32) -> f32 {
    v as f32 / L24_SCALE
}

/// Converts an L16 code to float.
#[inline]
pub fn l16_to_f32(v: i16) -> f32 {
    v as f32 / L16_SCALE
}

/// Writes the low 24 bits of `v` big-endian into `out[0..3]`.
#[inline]
pub fn put_l24(out: &mut [u8], v: i32) {
    let b = v.to_be_bytes();
    out[..3].copy_from_slice(&b[1..4]);
}

/// Reads a big-endian 24-bit signed sample from `b[0..3]`.
#[inline]
pub fn get_l24(b: &[u8]) -> i32 {
    // Place in the top 24 bits and arithmetic-shift down to sign-extend.
    i32::from_be_bytes([b[0], b[1], b[2], 0]) >> 8
}

/// Reads a big-endian 16-bit signed sample from `b[0..2]`.
#[inline]
pub fn get_l16(b: &[u8]) -> i16 {
    i16::from_be_bytes([b[0], b[1]])
}

/// Encodes interleaved floats to L24. Returns bytes written
/// (`samples.len() * 3`).
pub fn encode_l24(samples: &[f32], out: &mut [u8]) -> Result<usize, PayloadError> {
    let n = samples.len() * 3;
    let out = out.get_mut(..n).ok_or(PayloadError::BufferTooSmall)?;
    for (o, &s) in out.chunks_exact_mut(3).zip(samples) {
        put_l24(o, f32_to_l24(s));
    }
    Ok(n)
}

/// Encodes `frames` frames of ring channels `first_ch .. first_ch + channels`
/// starting at media time `start` into an L24 payload (channels outside the
/// ring encode as silence). Returns bytes written (`frames * channels * 3`).
/// Used by the TX thread to build packets straight from the play ring.
pub fn encode_l24_from_ring(
    ring: &Ring<'_>,
    start: u64,
    frames: usize,
    first_ch: usize,
    channels: usize,
    out: &mut [u8],
) -> Result<usize, PayloadError> {
    if channels == 0 {
        return Err(PayloadError::ZeroChannels);
    }
    let n = frames * channels * 3;
    let out = out.get_mut(..n).ok_or(PayloadError::BufferTooSmall)?;
    for (f, frame) in out.chunks_exact_mut(channels * 3).enumerate() {
        let t = start + f as u64;
        for (c, o) in frame.chunks_exact_mut(3).enumerate() {
            put_l24(o, f32_to_l24(ring.read_sample(t, first_ch + c)));
        }
    }
    Ok(n)
}

/// Encodes `frames` frames starting at media time `start` into an L24
/// payload with `slots.len()` channels (SPEC 7.3 `TxEntry::slots`): stream
/// channel `i` carries play ring channel `slots[i]` (0-based); a negative
/// slot (−1, an empty place) or one outside the ring encodes as silence.
/// Returns bytes written (`frames * slots.len() * 3`). Used by the TX
/// thread; RT-safe (no allocation).
pub fn encode_l24_from_ring_slots(
    ring: &Ring<'_>,
    start: u64,
    frames: usize,
    slots: &[i16],
    out: &mut [u8],
) -> Result<usize, PayloadError> {
    let channels = slots.len();
    if channels == 0 {
        return Err(PayloadError::ZeroChannels);
    }
    let n = frames * channels * 3;
    let out = out.get_mut(..n).ok_or(PayloadError::BufferTooSmall)?;
    for (f, frame) in out.chunks_exact_mut(channels * 3).enumerate() {
        let t = start + f as u64;
        for (o, &slot) in frame.chunks_exact_mut(3).zip(slots) {
            let x = match usize::try_from(slot) {
                Ok(ch) => ring.read_sample(t, ch),
                Err(_) => 0.0,
            };
            put_l24(o, f32_to_l24(x));
        }
    }
    Ok(n)
}

/// Number of whole frames in a payload, or an error if the length is not a
/// multiple of the frame size.
#[inline]
pub fn payload_frames(
    payload_len: usize,
    encoding: Encoding,
    channels: usize,
) -> Result<usize, PayloadError> {
    if channels == 0 {
        return Err(PayloadError::ZeroChannels);
    }
    let frame = channels * encoding.bytes_per_sample();
    let frames = payload_len / frame;
    if frames * frame != payload_len {
        return Err(PayloadError::BadLength {
            len: payload_len,
            frame,
        });
    }
    Ok(frames)
}

/// Decodes an interleaved L16/L24 payload to interleaved floats. Returns the
/// number of samples written.
pub fn decode(payload: &[u8], encoding: Encoding, out: &mut [f32]) -> Result<usize, PayloadError> {
    let bps = encoding.bytes_per_sample();
    let n = payload.len() / bps;
    if n * bps != payload.len() {
        return Err(PayloadError::BadLength {
            len: payload.len(),
            frame: bps,
        });
    }
    let out = out.get_mut(..n).ok_or(PayloadError::BufferTooSmall)?;
    match encoding {
        Encoding::L24 => {
            for (o, b) in out.iter_mut().zip(payload.chunks_exact(3)) {
                *o = l24_to_f32(get_l24(b));
            }
        }
        Encoding::L16 => {
            for (o, b) in out.iter_mut().zip(payload.chunks_exact(2)) {
                *o = l16_to_f32(get_l16(b));
            }
        }
    }
    Ok(n)
}

/// Decodes an L16/L24 payload with `stream_channels` interleaved channels
/// into the ring at media time `start`, stream channel 0 landing on ring
/// channel `first_ch`. Stream channels beyond the ring are dropped. Returns
/// the number of frames written. Used by the RX thread.
pub fn decode_to_ring(
    payload: &[u8],
    encoding: Encoding,
    stream_channels: usize,
    ring: &Ring<'_>,
    start: u64,
    first_ch: usize,
) -> Result<usize, PayloadError> {
    let frames = payload_frames(payload.len(), encoding, stream_channels)?;
    let bps = encoding.bytes_per_sample();
    let ncopy = stream_channels.min(ring.channels().saturating_sub(first_ch));
    for (f, frame) in payload.chunks_exact(stream_channels * bps).enumerate() {
        let t = start + f as u64;
        for c in 0..ncopy {
            let b = &frame[c * bps..];
            let v = match encoding {
                Encoding::L24 => l24_to_f32(get_l24(b)),
                Encoding::L16 => l16_to_f32(get_l16(b)),
            };
            ring.write_sample(t, first_ch + c, v);
        }
    }
    Ok(frames)
}

/// Decodes an L16/L24 payload with `channels` interleaved channels into the
/// ring at media time `at` through a channel map (SPEC 7.6 `ChannelMap`):
/// stream channel `j` (0-based) is stored into every ring channel
/// `dsts[starts[j]..starts[j + 1]]` (fan-out), each sample decoded once;
/// channels without a destination are skipped, destinations outside the
/// ring are ignored. `starts` must have `channels + 1` non-decreasing
/// entries, the last at most `dsts.len()`. Returns the number of frames.
/// Used by the RX thread; RT-safe (no allocation).
pub fn decode_to_ring_mapped(
    payload: &[u8],
    encoding: Encoding,
    channels: usize,
    ring: &Ring<'_>,
    at: u64,
    starts: &[u16],
    dsts: &[u16],
) -> Result<usize, PayloadError> {
    let frames = payload_frames(payload.len(), encoding, channels)?;
    if starts.len() != channels + 1
        || usize::from(starts[channels]) > dsts.len()
        || starts.windows(2).any(|w| w[0] > w[1])
    {
        return Err(PayloadError::BadChannelMap);
    }
    let bps = encoding.bytes_per_sample();
    for (f, frame) in payload.chunks_exact(channels * bps).enumerate() {
        let t = at + f as u64;
        for (j, w) in starts.windows(2).enumerate() {
            let (a, b) = (usize::from(w[0]), usize::from(w[1]));
            if a == b {
                continue;
            }
            let s = &frame[j * bps..];
            let v = match encoding {
                Encoding::L24 => l24_to_f32(get_l24(s)),
                Encoding::L16 => l16_to_f32(get_l16(s)),
            };
            for &d in &dsts[a..b] {
                ring.write_sample(t, usize::from(d), v);
            }
        }
    }
    Ok(frames)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ring::OwnedRing;

    #[test]
    fn exact_codes() {
        assert_eq!(f32_to_l24(0.0), 0);
        assert_eq!(f32_to_l24(-0.0), 0);
        assert_eq!(f32_to_l24(1.0), L24_MAX);
        assert_eq!(f32_to_l24(-1.0), L24_MIN);
        assert_eq!(f32_to_l24(0.5), 4_194_304);
        assert_eq!(f32_to_l24(-0.5), -4_194_304);
        assert_eq!(f32_to_l24(2.0), L24_MAX);
        assert_eq!(f32_to_l24(-7.0), L24_MIN);
        assert_eq!(f32_to_l24(f32::INFINITY), L24_MAX);
        assert_eq!(f32_to_l24(f32::NEG_INFINITY), L24_MIN);
        assert_eq!(f32_to_l24(f32::NAN), 0);
        // Largest float below 1.0 rounds up to 2^23, clamped to the max code.
        assert_eq!(f32_to_l24(f32::from_bits(1.0f32.to_bits() - 1)), L24_MAX);
        // Rounding: half away from zero.
        assert_eq!(f32_to_l24(1.5 / L24_SCALE), 2);
        assert_eq!(f32_to_l24(-1.5 / L24_SCALE), -2);
        assert_eq!(f32_to_l24(1.25 / L24_SCALE), 1);
        assert_eq!(f32_to_l24(0.5 / L24_SCALE), 1);
        assert_eq!(f32_to_l24(0.49 / L24_SCALE), 0);
        assert_eq!(f32_to_l24(1.0 / L24_SCALE), 1);
    }

    #[test]
    fn byte_layout() {
        let mut b = [0u8; 3];
        put_l24(&mut b, L24_MAX);
        assert_eq!(b, [0x7F, 0xFF, 0xFF]);
        put_l24(&mut b, L24_MIN);
        assert_eq!(b, [0x80, 0x00, 0x00]);
        put_l24(&mut b, -1);
        assert_eq!(b, [0xFF, 0xFF, 0xFF]);
        put_l24(&mut b, 0x123456);
        assert_eq!(b, [0x12, 0x34, 0x56]);
        assert_eq!(get_l24(&[0xFF, 0xFF, 0xFF]), -1);
        assert_eq!(get_l24(&[0x80, 0, 0]), L24_MIN);
        assert_eq!(get_l24(&[0x7F, 0xFF, 0xFF]), L24_MAX);
        assert_eq!(get_l16(&[0x80, 0x00]), i16::MIN);
        assert_eq!(get_l16(&[0x40, 0x00]), 16_384);
    }

    #[test]
    fn decode_values() {
        let payload = [0x40, 0, 0, 0x80, 0, 0, 0, 0, 0, 0xC0, 0, 0];
        let mut out = [9.0f32; 4];
        assert_eq!(decode(&payload, Encoding::L24, &mut out), Ok(4));
        assert_eq!(out, [0.5, -1.0, 0.0, -0.5]);
        let p16 = [0x40, 0, 0x80, 0, 0x7F, 0xFF];
        assert_eq!(decode(&p16, Encoding::L16, &mut out), Ok(3));
        assert_eq!(&out[..3], &[0.5, -1.0, 32_767.0 / 32_768.0]);
        assert!(matches!(
            decode(&[0; 4], Encoding::L24, &mut out),
            Err(PayloadError::BadLength { .. })
        ));
        assert_eq!(
            decode(&[0; 15], Encoding::L24, &mut out),
            Err(PayloadError::BufferTooSmall)
        );
    }

    #[test]
    fn roundtrip_all_codes_sampled() {
        // Every L24 code survives decode -> encode unchanged.
        let mut b = [0u8; 3];
        let mut code = L24_MIN;
        while code <= L24_MAX {
            let x = l24_to_f32(code);
            assert_eq!(f32_to_l24(x), code);
            put_l24(&mut b, code);
            assert_eq!(get_l24(&b), code);
            code += 997;
        }
        assert_eq!(f32_to_l24(l24_to_f32(L24_MAX)), L24_MAX);
    }

    #[test]
    fn float_roundtrip_error_bounded() {
        let samples: Vec<f32> = (0..1000)
            .map(|i| ((i as f32) * 0.0137).sin() * 0.99)
            .collect();
        let mut payload = vec![0u8; samples.len() * 3];
        assert_eq!(encode_l24(&samples, &mut payload), Ok(3000));
        let mut back = vec![0f32; samples.len()];
        decode(&payload, Encoding::L24, &mut back).unwrap();
        for (a, b) in samples.iter().zip(&back) {
            assert!((a - b).abs() <= 0.5 / L24_SCALE + 1e-9);
        }
        assert_eq!(
            encode_l24(&samples, &mut payload[..10]),
            Err(PayloadError::BufferTooSmall)
        );
    }

    #[test]
    fn ring_encode_decode_roundtrip() {
        let tx = OwnedRing::new(64, 16);
        let rx = OwnedRing::new(64, 16);
        let (txr, rxr) = (tx.ring(), rx.ring());
        // Fill channels 4..12 across a wrap with distinct exact L24 values.
        txr.fill_with(40, 48, 4, 8, |t, ch| {
            l24_to_f32((t as i32 * 1000 + ch as i32) * 17 - 400_000)
        });
        let mut payload = [0u8; 48 * 8 * 3];
        let n = encode_l24_from_ring(&txr, 40, 48, 4, 8, &mut payload).unwrap();
        assert_eq!(n, 1152);
        assert_eq!(payload_frames(n, Encoding::L24, 8), Ok(48));
        let frames = decode_to_ring(&payload, Encoding::L24, 8, &rxr, 1_000_040, 0).unwrap();
        assert_eq!(frames, 48);
        for f in 0..48u64 {
            for c in 0..8 {
                assert_eq!(
                    rxr.read_sample(1_000_040 + f, c),
                    txr.read_sample(40 + f, 4 + c)
                );
            }
            assert_eq!(rxr.read_sample(1_000_040 + f, 8), 0.0);
        }
    }

    #[test]
    fn ring_channel_edges() {
        let ring = OwnedRing::new(8, 4);
        let r = ring.ring();
        r.write_sample(0, 3, 0.25);
        // Encode channels 3..6: only channel 3 exists, the rest is silence.
        let mut p = [0xEEu8; 9];
        encode_l24_from_ring(&r, 0, 1, 3, 3, &mut p).unwrap();
        assert_eq!(p, [0x20, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(
            encode_l24_from_ring(&r, 0, 1, 0, 0, &mut p),
            Err(PayloadError::ZeroChannels)
        );
        // Decode 3 stream channels at ring channel 2: channel 2 of stream dropped.
        let pay16 = [0x40, 0, 0x20, 0, 0x10, 0];
        assert_eq!(decode_to_ring(&pay16, Encoding::L16, 3, &r, 5, 2), Ok(1));
        assert_eq!(r.read_sample(5, 2), 0.5);
        assert_eq!(r.read_sample(5, 3), 0.25);
        assert!(matches!(
            decode_to_ring(&pay16[..5], Encoding::L16, 3, &r, 5, 0),
            Err(PayloadError::BadLength { .. })
        ));
        assert_eq!(
            decode_to_ring(&pay16, Encoding::L16, 0, &r, 5, 0),
            Err(PayloadError::ZeroChannels)
        );
    }

    #[test]
    fn encoding_names() {
        assert_eq!(Encoding::from_name("l24"), Some(Encoding::L24));
        assert_eq!(Encoding::from_name("L16"), Some(Encoding::L16));
        assert_eq!(Encoding::from_name("L32"), None);
        assert_eq!(Encoding::L24.to_string(), "L24");
        assert_eq!(Encoding::L16.bytes_per_sample(), 2);
    }

    /// SPEC 13.1: slots with −1 (silent places), reordering and a ring wrap.
    #[test]
    fn encode_from_ring_slots() {
        let ring = OwnedRing::new(64, 6);
        let r = ring.ring();
        let val = |t: u64, ch: usize| l24_to_f32((t as i32 * 100 + ch as i32) * 31 - 50_000);
        r.fill_with(0, 64, 0, 6, val);
        // Stream channels: ring 5, silent, ring 0, ring 5 again, out of range.
        let slots: [i16; 5] = [5, -1, 0, 5, 9];
        let frames = 8;
        let mut out = [0xEEu8; 8 * 5 * 3];
        // Starts 4 frames before the wrap (60..68 → 60..63, 0..3).
        let n = encode_l24_from_ring_slots(&r, 60, frames, &slots, &mut out).unwrap();
        assert_eq!(n, 120);
        for f in 0..frames {
            let t = 60 + f as u64;
            let get = |c: usize| get_l24(&out[(f * 5 + c) * 3..]);
            assert_eq!(get(0), f32_to_l24(val(t % 64, 5)));
            assert_eq!(get(1), 0);
            assert_eq!(get(2), f32_to_l24(val(t % 64, 0)));
            assert_eq!(get(3), get(0));
            assert_eq!(get(4), 0);
        }
        // Errors.
        assert_eq!(
            encode_l24_from_ring_slots(&r, 0, 1, &[], &mut out),
            Err(PayloadError::ZeroChannels)
        );
        assert_eq!(
            encode_l24_from_ring_slots(&r, 0, 9, &slots, &mut out),
            Err(PayloadError::BufferTooSmall)
        );
        // Equivalent to the contiguous encoder for consecutive slots.
        let mut a = [0u8; 48 * 3 * 3];
        let mut b = [0u8; 48 * 3 * 3];
        encode_l24_from_ring_slots(&r, 30, 48, &[2, 3, 4], &mut a).unwrap();
        encode_l24_from_ring(&r, 30, 48, 2, 3, &mut b).unwrap();
        assert_eq!(a, b);
    }

    fn l24_payload(frames: usize, channels: usize, code: impl Fn(usize, usize) -> i32) -> Vec<u8> {
        let mut p = vec![0u8; frames * channels * 3];
        for f in 0..frames {
            for c in 0..channels {
                put_l24(&mut p[(f * channels + c) * 3..], code(f, c));
            }
        }
        p
    }

    /// SPEC 13.1: fan-out (one channel to three inputs), skipped channels,
    /// L24 and L16, ring wrap.
    #[test]
    fn decode_mapped_fan_out_and_skips() {
        let ring = OwnedRing::new(32, 8);
        let r = ring.ring();
        r.fill_with(0, 32, 0, 8, |_, _| 0.75); // stale content
        let code = |f: usize, c: usize| (f as i32 + 1) * 1000 + c as i32 * 7 - 3000;
        let payload = l24_payload(6, 4, code);
        // ch0 → rec 2, 5, 7 (fan-out); ch1 skipped; ch2 → rec 0; ch3 skipped.
        let starts: [u16; 5] = [0, 3, 3, 4, 4];
        let dsts: [u16; 4] = [2, 5, 7, 0];
        // Starts 2 frames before the wrap.
        let n = decode_to_ring_mapped(&payload, Encoding::L24, 4, &r, 30, &starts, &dsts).unwrap();
        assert_eq!(n, 6);
        for f in 0..6usize {
            let t = 30 + f as u64;
            let v0 = l24_to_f32(code(f, 0));
            assert_eq!(r.read_sample(t, 2), v0);
            assert_eq!(r.read_sample(t, 5), v0);
            assert_eq!(r.read_sample(t, 7), v0);
            assert_eq!(r.read_sample(t, 0), l24_to_f32(code(f, 2)));
            // Unmapped ring channels keep what they had.
            for c in [1, 3, 4, 6] {
                assert_eq!(r.read_sample(t, c), 0.75, "t={t} c={c}");
            }
        }
        // L16, with a destination outside the ring (ignored).
        let p16 = [0x40, 0x00, 0x20, 0x00, 0xC0, 0x00, 0x10, 0x00];
        let starts: [u16; 3] = [0, 2, 3];
        let dsts: [u16; 3] = [1, 99, 3];
        let n = decode_to_ring_mapped(&p16, Encoding::L16, 2, &r, 100, &starts, &dsts).unwrap();
        assert_eq!(n, 2);
        assert_eq!(r.read_sample(100, 1), 0.5);
        assert_eq!(r.read_sample(100, 3), 0.25);
        assert_eq!(r.read_sample(101, 1), -0.5);
        assert_eq!(r.read_sample(101, 3), 0.125);
        // A map with no destinations at all decodes nothing but still
        // reports the frames.
        assert_eq!(
            decode_to_ring_mapped(&p16, Encoding::L16, 2, &r, 200, &[0, 0, 0], &[]),
            Ok(2)
        );
    }

    #[test]
    fn decode_mapped_errors() {
        let ring = OwnedRing::new(16, 2);
        let r = ring.ring();
        let payload = l24_payload(2, 2, |_, _| 1);
        let dec = |p: &[u8], ch: usize, starts: &[u16], dsts: &[u16]| {
            decode_to_ring_mapped(p, Encoding::L24, ch, &r, 0, starts, dsts)
        };
        assert_eq!(dec(&payload, 2, &[0, 1, 2], &[0, 1]), Ok(2));
        assert!(matches!(
            dec(&payload[..11], 2, &[0, 1, 2], &[0, 1]),
            Err(PayloadError::BadLength { .. })
        ));
        assert_eq!(dec(&payload, 0, &[0], &[]), Err(PayloadError::ZeroChannels));
        // Wrong starts length, past the end of dsts, decreasing.
        assert_eq!(
            dec(&payload, 2, &[0, 1], &[0, 1]),
            Err(PayloadError::BadChannelMap)
        );
        assert_eq!(
            dec(&payload, 2, &[0, 1, 3], &[0, 1]),
            Err(PayloadError::BadChannelMap)
        );
        assert_eq!(
            dec(&payload, 2, &[0, 2, 1], &[0, 1]),
            Err(PayloadError::BadChannelMap)
        );
    }

    /// The real-time entry points use no heap: the source contains no
    /// allocating constructs (SPEC 13.1 "allocation-free").
    #[test]
    fn rt_functions_do_not_allocate() {
        let src = include_str!("l24.rs");
        for name in [
            "fn encode_l24_from_ring_slots(",
            "fn decode_to_ring_mapped(",
        ] {
            let start = src.find(name).unwrap();
            let body = &src[start..];
            let end = body.find("\n}\n").unwrap();
            let body = &body[..end];
            for bad in [
                "Vec", "vec!", "Box", "String", "format!", "to_vec", "collect",
            ] {
                assert!(!body.contains(bad), "{name} uses {bad}");
            }
        }
    }
}
