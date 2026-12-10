// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The real-time transmit thread (SPEC 3.1, 5, 7).
//!
//! Every 1 ms (absolute deadline) the thread reads the media clock from
//! shared memory and, for every enabled transmit stream, sends each packet
//! of 48 frames `[S, S+48)` whose last sample is in the past
//! (`M_now >= S + 48`). Samples the driver has not written (at or after
//! `play_written_until`), samples older than `play_written_until −
//! ring_frames/2`, and everything while `driver_state != 1` are sent as
//! silence.
//!
//! REAL-TIME: the loop does not allocate, lock, log or block other than
//! the periodic absolute sleep and non-blocking `sendto`. The packet buffer
//! lives on the stack; the stream table is read through RCU.

use std::sync::atomic::Ordering::{Acquire, Relaxed};

use ea_core::clock::ClockAnchor;
use ea_core::hostclock;
use ea_core::l24;
use ea_core::ring::Ring;
use ea_core::rtp::{self, RtpHeader, AES67_PAYLOAD_TYPE, RTP_HEADER_LEN};
use ea_core::shm::{ShmHeader, DRIVER_STATE_IO_RUNNING, EA_RING_FRAMES, SEQLOCK_RT_MAX_RETRIES};

use crate::config::MAX_TX_CHANNELS;
use crate::rcu::RcuReader;
use crate::streams::{StreamTable, TxEntry, TX_FRAMES_PER_PACKET};

/// Tx thread period.
pub const TX_PERIOD_NS: u64 = 1_000_000;
/// At most this many packets per stream per wake (catch-up after a stall).
pub const MAX_PACKETS_PER_WAKE: u32 = 8;
/// If a stream is further behind than this many packets it skips ahead.
pub const MAX_BEHIND_PACKETS: u64 = 20;
/// Largest RTP packet we build: header + 48 frames × 8 ch × 3 bytes.
pub const TX_BUF_LEN: usize =
    RTP_HEADER_LEN + TX_FRAMES_PER_PACKET as usize * MAX_TX_CHANNELS as usize * 3;

/// Snapshot of the play-side shared state for one tx cycle.
#[derive(Clone, Copy, Debug)]
pub struct PlayState {
    /// `driver_state == 1`.
    pub driver_running: bool,
    /// `play_written_until` (acquire).
    pub written_until: u64,
}

impl PlayState {
    /// Reads the driver fields (acquire). RT-safe.
    #[inline]
    pub fn load(h: &ShmHeader) -> PlayState {
        PlayState {
            driver_running: h.driver_state.load(Acquire) == DRIVER_STATE_IO_RUNNING,
            written_until: h.play_written_until.load(Acquire),
        }
    }

    /// The valid sub-range of `[s, e)` that may be read from the play ring.
    /// Empty (start == end) when nothing is valid.
    #[inline]
    pub fn valid_range(&self, s: u64, e: u64) -> (u64, u64) {
        if !self.driver_running {
            return (s, s);
        }
        let lo = s.max(self.written_until.saturating_sub(EA_RING_FRAMES as u64 / 2));
        let hi = e.min(self.written_until);
        if hi <= lo {
            (s, s)
        } else {
            (lo, hi)
        }
    }
}

/// Builds the RTP packet for media samples `[s, s+48)` of stream `e` into
/// `buf` and returns `(length, underrun)`. RT-safe (no allocation).
pub fn build_tx_packet(
    e: &TxEntry,
    play: &Ring<'_>,
    play_state: &PlayState,
    s: u64,
    seq: u16,
    buf: &mut [u8],
) -> (usize, bool) {
    let n = TX_FRAMES_PER_PACKET;
    let ch = e.channels;
    let payload_len = n as usize * ch * 3;
    let header = RtpHeader {
        marker: false,
        payload_type: AES67_PAYLOAD_TYPE,
        sequence: seq,
        timestamp: s as u32,
        ssrc: e.rt.ssrc,
    };
    let (lo, hi) = play_state.valid_range(s, s + n);
    let underrun = play_state.driver_running && hi - lo < n;
    let len = rtp::build_packet(&header, payload_len, buf, |payload| {
        payload.fill(0);
        if hi > lo {
            let off = (lo - s) as usize * ch * 3;
            // Cannot fail: the payload is sized for exactly these frames.
            let _ = l24::encode_l24_from_ring(
                play,
                lo,
                (hi - lo) as usize,
                e.first_ch,
                ch,
                &mut payload[off..],
            );
        }
    })
    .unwrap_or(0);
    (len, underrun)
}

/// Sends every due packet of one stream. RT-safe.
pub fn service_stream(
    e: &TxEntry,
    play: &Ring<'_>,
    play_state: &PlayState,
    m_now: u64,
    epoch: u32,
    buf: &mut [u8],
) {
    let rt = &e.rt;
    let c = &rt.counters;
    let n = TX_FRAMES_PER_PACKET;
    // Start of the packet currently being "filled" by the media clock.
    let current = m_now / n * n;
    let mut next = rt.next_sample.load(Relaxed);
    let restart = next == 0
        || rt.epoch.load(Relaxed) != epoch
        || next > current + n
        || current.saturating_sub(next) > MAX_BEHIND_PACKETS * n;
    if restart {
        if next != 0 && rt.epoch.load(Relaxed) == epoch && current > next {
            c.skipped.fetch_add((current - next) / n, Relaxed);
        }
        // Begin with the packet that completes next.
        next = current;
        rt.epoch.store(epoch, Relaxed);
    }
    let mut sent = 0;
    while next + n <= m_now && sent < MAX_PACKETS_PER_WAKE {
        let seq = rt.seq.load(Relaxed) as u16;
        let (len, underrun) = build_tx_packet(e, play, play_state, next, seq, buf);
        if len > 0 {
            match rt.socket.send_to(&buf[..len], &e.dest) {
                Ok(_) => {
                    c.packets.fetch_add(1, Relaxed);
                    c.bytes.fetch_add(len as u64, Relaxed);
                }
                Err(_) => {
                    c.send_errors.fetch_add(1, Relaxed);
                }
            }
            if underrun {
                c.underruns.fetch_add(1, Relaxed);
            }
        }
        rt.seq.store(seq.wrapping_add(1) as u32, Relaxed);
        next += n;
        sent += 1;
    }
    rt.next_sample.store(next, Relaxed);
}

/// The tx thread body. Returns when `shutdown` becomes true.
pub fn run(
    mut reader: RcuReader<StreamTable>,
    header: &ShmHeader,
    play: Ring<'_>,
    shutdown: &std::sync::atomic::AtomicBool,
) {
    // Not RT yet: logging allowed before the loop.
    match hostclock::promote_current_thread_realtime(TX_PERIOD_NS, 250_000, TX_PERIOD_NS) {
        Ok(()) => log::info!("tx thread: real-time priority"),
        Err(e) => log::warn!(
            "tx thread: real-time priority unavailable ({e}), running at normal priority"
        ),
    }
    let mut buf = [0u8; TX_BUF_LEN];
    let mut last_anchor: Option<ClockAnchor> = None;
    let mut deadline = hostclock::host_ns() + TX_PERIOD_NS;

    // ---- REAL-TIME LOOP: no allocation, locks, logging ----
    while !shutdown.load(Relaxed) {
        hostclock::sleep_until_host_ns(deadline);
        let now = hostclock::host_ns();
        deadline += TX_PERIOD_NS;
        if now > deadline + 10 * TX_PERIOD_NS {
            // We stalled badly; do not try to catch up on wakes.
            deadline = now + TX_PERIOD_NS;
        }
        if let Some(a) = header.read_clock(SEQLOCK_RT_MAX_RETRIES) {
            last_anchor = Some(a);
        }
        let Some(anchor) = last_anchor else {
            reader.quiescent();
            continue;
        };
        let m_now = anchor.media_at_u64(now);
        let play_state = PlayState::load(header);
        {
            let table = reader.read();
            for e in &table.tx {
                service_stream(e, &play, &play_state, m_now, anchor.epoch, &mut buf);
            }
        }
        reader.quiescent();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::streams::{tx_dest, TxRuntime};
    use ea_core::ring::OwnedRing;
    use std::net::{Ipv4Addr, UdpSocket};
    use std::sync::Arc;

    fn entry(first_ch: usize, channels: usize, port: u16) -> TxEntry {
        TxEntry {
            rt: Arc::new(TxRuntime::new(Ipv4Addr::LOCALHOST).unwrap()),
            dest: tx_dest(Ipv4Addr::LOCALHOST, port),
            first_ch,
            channels,
        }
    }

    #[test]
    fn valid_range_rules() {
        let off = PlayState {
            driver_running: false,
            written_until: 1000,
        };
        assert_eq!(off.valid_range(0, 48), (0, 0));
        let on = PlayState {
            driver_running: true,
            written_until: 1000,
        };
        assert_eq!(on.valid_range(900, 948), (900, 948));
        assert_eq!(on.valid_range(980, 1028), (980, 1000));
        assert_eq!(on.valid_range(1000, 1048), (1000, 1000));
        let far = PlayState {
            driver_running: true,
            written_until: 100_000,
        };
        // Older than written_until - ring/2 is stale.
        assert_eq!(far.valid_range(0, 48), (0, 0));
        assert_eq!(far.valid_range(91_800, 91_848), (91_808, 91_848));
    }

    #[test]
    fn packet_contents_and_silence() {
        let owned = OwnedRing::new(1024, 64);
        let ring = owned.ring();
        ring.fill_with(0, 1024, 0, 64, |t, ch| {
            ((t % 100) as f32 / 200.0) * if ch == 3 { -1.0 } else { 1.0 }
        });
        let e = entry(2, 2, 9);
        let mut buf = [0u8; TX_BUF_LEN];
        let st = PlayState {
            driver_running: true,
            written_until: 520,
        };
        let (len, underrun) = build_tx_packet(&e, &ring, &st, 480, 7, &mut buf);
        assert_eq!(len, 12 + 48 * 2 * 3);
        assert!(underrun);
        let p = rtp::parse(&buf[..len]).unwrap();
        assert_eq!(p.header.sequence, 7);
        assert_eq!(p.header.timestamp, 480);
        assert_eq!(p.header.payload_type, 98);
        assert_eq!(p.header.ssrc, e.rt.ssrc);
        let mut out = [0f32; 96];
        l24::decode(p.payload, l24::Encoding::L24, &mut out).unwrap();
        for f in 0..48u64 {
            let t = 480 + f;
            let (a, b) = (out[f as usize * 2], out[f as usize * 2 + 1]);
            if t < 520 {
                let v = (t % 100) as f32 / 200.0;
                assert!((a - v).abs() < 1e-6, "t={t} a={a} v={v}");
                assert!((b + v).abs() < 1e-6);
            } else {
                assert_eq!((a, b), (0.0, 0.0));
            }
        }
        let idle = PlayState {
            driver_running: false,
            written_until: 10_000,
        };
        let (len, underrun) = build_tx_packet(&e, &ring, &idle, 480, 8, &mut buf);
        assert!(!underrun);
        assert!(buf[12..len].iter().all(|&b| b == 0));
    }

    #[test]
    fn service_sends_due_packets_in_order() {
        let sink = UdpSocket::bind("127.0.0.1:0").unwrap();
        sink.set_nonblocking(true).unwrap();
        let e = entry(0, 8, sink.local_addr().unwrap().port());
        let owned = OwnedRing::new(16384, 64);
        let ring = owned.ring();
        let base = 48_000 * 1000 + 10; // mid-packet
        let st = PlayState {
            driver_running: true,
            written_until: base + 48 * 4,
        };
        let mut buf = [0u8; TX_BUF_LEN];
        service_stream(&e, &ring, &st, base, 1, &mut buf);
        // First call only arms the stream.
        assert_eq!(e.rt.counters.packets.load(Relaxed), 0);
        service_stream(&e, &ring, &st, base + 48 * 3, 1, &mut buf);
        assert_eq!(e.rt.counters.packets.load(Relaxed), 3);
        // A large stall makes the stream skip ahead.
        service_stream(&e, &ring, &st, base + 48 * 100, 1, &mut buf);
        assert!(e.rt.counters.skipped.load(Relaxed) > 0);
        // An epoch change re-arms without sending.
        let before = e.rt.counters.packets.load(Relaxed);
        service_stream(&e, &ring, &st, 5_000_000, 2, &mut buf);
        assert_eq!(e.rt.counters.packets.load(Relaxed), before);
        std::thread::sleep(std::time::Duration::from_millis(20));
        let mut seqs = Vec::new();
        let mut ts = Vec::new();
        let mut b = [0u8; 2048];
        while let Ok(n) = sink.recv(&mut b) {
            let p = rtp::parse(&b[..n]).unwrap();
            assert_eq!(p.payload.len(), 48 * 8 * 3);
            seqs.push(p.header.sequence);
            ts.push(p.header.timestamp);
        }
        assert_eq!(seqs.len(), 3);
        assert_eq!(seqs[1], seqs[0].wrapping_add(1));
        assert_eq!(ts[0] as u64, (base / 48) * 48);
        assert_eq!(ts[1], ts[0] + 48);
        assert_eq!(e.rt.counters.underruns.load(Relaxed), 0);
    }
}
