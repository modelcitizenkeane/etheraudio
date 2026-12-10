// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The real-time receive thread (SPEC 3.1, 5, 7).
//!
//! Each wake (poll on all receive sockets, 1 ms timeout) it
//! 1. zeroes the "future" half of the rec ring: `[rec_zeroed_until,
//!    M_now + ring_frames/2)` and advances `rec_zeroed_until` (release);
//! 2. drains every readable socket: parses RTP, tracks sequence numbers,
//!    extends the timestamp to 64 bits near `M_now`, and decodes the
//!    payload into the rec ring at `R + rx_latency_samples`, dropping
//!    packets that would land before `M_now` (late) or at/after
//!    `M_now + ring_frames/2` (early);
//! 3. advances `rec_written_until` (release).
//!
//! REAL-TIME: after start-up the loop does not allocate, lock or log. The
//! receive buffer and pollfd array are allocated before the loop.

use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};

use ea_core::clock::{extend_rtp_ts, ClockAnchor};
use ea_core::hostclock;
use ea_core::l24;
use ea_core::ring::Ring;
use ea_core::rtp::{self, SeqEvent};
use ea_core::shm::{ShmHeader, EA_RING_FRAMES, SEQLOCK_RT_MAX_RETRIES};

use crate::config::MAX_RX_STREAMS;
use crate::net::{self, RecvInfo};
use crate::rcu::RcuReader;
use crate::streams::{RxEntry, StreamTable};

/// Half the ring: the "future" window that is kept clean.
const HALF_RING: u64 = EA_RING_FRAMES as u64 / 2;
/// Receive buffer size (largest UDP datagram).
pub const RX_BUF_LEN: usize = 65_536;
/// At most this many datagrams per socket per wake.
const MAX_PACKETS_PER_SOCKET: usize = 64;

/// Rec ring maintenance state, owned by the rx thread.
#[derive(Clone, Copy, Debug, Default)]
pub struct RecState {
    /// Our copy of `rec_zeroed_until`.
    pub zeroed_until: u64,
    /// Clock epoch the ring contents belong to.
    pub epoch: Option<u32>,
}

/// Keeps the future half of the rec ring zeroed (SPEC 3.1). On a clock
/// epoch change, or when the clock jumped by more than a ring, the whole
/// ring is cleared. RT-safe.
pub fn maintain_rec_ring(h: &ShmHeader, rec: &Ring<'_>, m_now: u64, epoch: u32, st: &mut RecState) {
    let target = m_now + HALF_RING;
    let discontinuity = st.epoch != Some(epoch)
        || st.zeroed_until > target + EA_RING_FRAMES as u64
        || st.zeroed_until + EA_RING_FRAMES as u64 * 4 < m_now;
    if discontinuity {
        rec.zero_range(0, EA_RING_FRAMES as u64);
        st.epoch = Some(epoch);
        st.zeroed_until = target;
        h.rec_written_until.store(m_now, Release);
        h.rec_zeroed_until.store(target, Release);
        return;
    }
    if target > st.zeroed_until {
        rec.zero_range(st.zeroed_until, target);
        st.zeroed_until = target;
        h.rec_zeroed_until.store(target, Release);
    }
}

/// Outcome of [`handle_packet`], for tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PacketOutcome {
    /// Not addressed to this stream (another socket's group/source).
    Ignored,
    Malformed,
    Duplicate,
    Late,
    Early,
    /// Written at this media time with this many frames.
    Written {
        at: u64,
        frames: usize,
    },
}

/// Processes one datagram for stream `e`. RT-safe.
#[allow(clippy::too_many_arguments)]
pub fn handle_packet(
    e: &RxEntry,
    data: &[u8],
    info: &RecvInfo,
    m_now: u64,
    latency: u64,
    now_host_ns: u64,
    h: &ShmHeader,
    rec: &Ring<'_>,
) -> PacketOutcome {
    let rt = &e.rt;
    let c = &rt.counters;
    let p = &rt.params;
    if !rt.accepts(&info.src, info.dst) {
        return PacketOutcome::Ignored;
    }
    let pkt = match rtp::parse(data) {
        Ok(pkt) if pkt.header.payload_type == p.payload_type => pkt,
        _ => {
            c.malformed.fetch_add(1, Relaxed);
            return PacketOutcome::Malformed;
        }
    };
    let frames = match l24::payload_frames(pkt.payload.len(), p.encoding, p.channels) {
        Ok(f) if f > 0 && f <= HALF_RING as usize => f,
        _ => {
            c.malformed.fetch_add(1, Relaxed);
            return PacketOutcome::Malformed;
        }
    };
    // SAFETY: the rx thread is the only user of the sequence tracker.
    let tracker = unsafe { rt.seq.get_mut() };
    let lost_before = tracker.lost();
    let ev = tracker.update(pkt.header.sequence);
    let lost_now = tracker.lost();
    if lost_now > lost_before {
        c.lost.fetch_add(lost_now - lost_before, Relaxed);
    }
    if matches!(ev, SeqEvent::Duplicate) {
        return PacketOutcome::Duplicate;
    }
    c.packets.fetch_add(1, Relaxed);
    c.bytes.fetch_add(data.len() as u64, Relaxed);
    c.last_rx_host_ns.store(now_host_ns, Relaxed);

    let r = extend_rtp_ts(pkt.header.timestamp.wrapping_sub(p.ts_offset), m_now);
    let at = r + latency;
    if at < m_now {
        c.late.fetch_add(1, Relaxed);
        return PacketOutcome::Late;
    }
    if at + frames as u64 > m_now + HALF_RING {
        c.early.fetch_add(1, Relaxed);
        return PacketOutcome::Early;
    }
    if l24::decode_to_ring(pkt.payload, p.encoding, p.channels, rec, at, e.first_ch).is_err() {
        c.malformed.fetch_add(1, Relaxed);
        return PacketOutcome::Malformed;
    }
    h.rec_written_until.fetch_max(at + frames as u64, Release);
    PacketOutcome::Written { at, frames }
}

/// The rx thread body. Returns when `shutdown` becomes true.
pub fn run(
    mut reader: RcuReader<StreamTable>,
    header: &ShmHeader,
    rec: Ring<'_>,
    shutdown: &AtomicBool,
) {
    // Not RT yet: allocation and logging allowed before the loop.
    match hostclock::promote_current_thread_realtime(1_000_000, 250_000, 1_000_000) {
        Ok(()) => log::info!("rx thread: real-time priority"),
        Err(e) => log::warn!(
            "rx thread: real-time priority unavailable ({e}), running at normal priority"
        ),
    }
    let mut buf = vec![0u8; RX_BUF_LEN];
    let mut fds = [libc::pollfd {
        fd: -1,
        events: 0,
        revents: 0,
    }; MAX_RX_STREAMS];
    let mut last_anchor: Option<ClockAnchor> = None;
    let mut st = RecState {
        zeroed_until: header.rec_zeroed_until.load(Acquire),
        epoch: None,
    };

    // ---- REAL-TIME LOOP: no allocation, locks, logging ----
    while !shutdown.load(Relaxed) {
        let nfds = {
            let table = reader.read();
            let n = table.rx.len().min(MAX_RX_STREAMS);
            for (slot, e) in fds.iter_mut().zip(&table.rx[..n]) {
                *slot = libc::pollfd {
                    fd: e.rt.fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
            }
            n
        };
        reader.quiescent();
        if nfds == 0 {
            hostclock::sleep_until_host_ns(hostclock::host_ns() + 1_000_000);
        } else {
            // SAFETY: fds holds nfds initialised pollfd entries.
            unsafe { libc::poll(fds.as_mut_ptr(), nfds as libc::nfds_t, 1) };
        }

        let now = hostclock::host_ns();
        if let Some(a) = header.read_clock(SEQLOCK_RT_MAX_RETRIES) {
            last_anchor = Some(a);
        }
        let Some(anchor) = last_anchor else { continue };
        let m_now = anchor.media_at_u64(now);
        maintain_rec_ring(header, &rec, m_now, anchor.epoch, &mut st);

        let table = reader.read();
        let latency = table.rx_latency_samples;
        // The table may have changed since poll(); match entries by fd.
        for pfd in &fds[..nfds] {
            if pfd.revents & libc::POLLIN == 0 {
                continue;
            }
            let Some(e) = table.rx.iter().find(|e| e.rt.fd() == pfd.fd) else {
                continue;
            };
            for _ in 0..MAX_PACKETS_PER_SOCKET {
                match net::recv_with_info(e.rt.fd(), &mut buf) {
                    Ok(info) => {
                        let _ = handle_packet(
                            e,
                            &buf[..info.len],
                            &info,
                            m_now,
                            latency,
                            now,
                            header,
                            &rec,
                        );
                    }
                    Err(_) => break,
                }
            }
        }
        reader.quiescent();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::streams::{RxParams, RxRuntime};
    use crate::testutil::TestShm;
    use ea_core::l24::Encoding;
    use ea_core::rtp::RtpHeader;
    use std::net::{Ipv4Addr, SocketAddrV4};
    use std::sync::Arc;

    fn entry(channels: usize, first_ch: usize, group: Option<Ipv4Addr>) -> RxEntry {
        let params = RxParams {
            port: 0,
            group,
            source: None,
            encoding: Encoding::L24,
            channels,
            payload_type: 98,
            ts_offset: 0,
        };
        RxEntry {
            rt: Arc::new(RxRuntime::new(params, Ipv4Addr::LOCALHOST).unwrap()),
            first_ch,
        }
    }

    fn packet(seq: u16, ts: u32, channels: usize, frames: usize, value: f32) -> Vec<u8> {
        let samples = vec![value; channels * frames];
        let mut payload = vec![0u8; samples.len() * 3];
        l24::encode_l24(&samples, &mut payload).unwrap();
        let h = RtpHeader {
            marker: false,
            payload_type: 98,
            sequence: seq,
            timestamp: ts,
            ssrc: 1,
        };
        let mut out = vec![0u8; 12 + payload.len()];
        let n = rtp::write_packet(&h, &payload, &mut out).unwrap();
        out.truncate(n);
        out
    }

    fn info(dst: Ipv4Addr) -> RecvInfo {
        RecvInfo {
            len: 0,
            src: SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 1), 5004),
            dst: Some(dst),
            realtime_ns: None,
        }
    }

    #[test]
    fn writes_at_latency_and_counts() {
        let shm = TestShm::new();
        let (h, rec) = (shm.view.header(), shm.view.rec_ring());
        let e = entry(2, 5, None);
        let m_now: u64 = 0x1_0000_0000 + 1_000; // crosses a 2^32 boundary
        let mut st = RecState::default();
        maintain_rec_ring(h, &rec, m_now, 1, &mut st);
        assert_eq!(h.rec_zeroed_until.load(Acquire), m_now + HALF_RING);
        let d = info(Ipv4Addr::LOCALHOST);
        let ts = (m_now - 48) as u32;
        let out = handle_packet(&e, &packet(10, ts, 2, 48, 0.5), &d, m_now, 240, 7, h, &rec);
        let at = m_now - 48 + 240;
        assert_eq!(out, PacketOutcome::Written { at, frames: 48 });
        assert!((rec.read_sample(at, 5) - 0.5).abs() < 1e-6);
        assert!((rec.read_sample(at + 47, 6) - 0.5).abs() < 1e-6);
        assert_eq!(rec.read_sample(at, 4), 0.0);
        assert_eq!(rec.read_sample(at, 7), 0.0);
        assert_eq!(h.rec_written_until.load(Acquire), at + 48);
        // Gap of two packets, then a duplicate.
        let ts2 = ts.wrapping_add(48 * 3);
        handle_packet(
            &e,
            &packet(13, ts2, 2, 48, 0.25),
            &d,
            m_now,
            240,
            8,
            h,
            &rec,
        );
        assert_eq!(
            handle_packet(
                &e,
                &packet(13, ts2, 2, 48, 0.25),
                &d,
                m_now,
                240,
                9,
                h,
                &rec
            ),
            PacketOutcome::Duplicate
        );
        let s = e.rt.counters.snapshot();
        assert_eq!(
            (s.packets, s.lost, s.late, s.early, s.malformed),
            (2, 2, 0, 0, 0)
        );
        assert_eq!(s.last_rx_host_ns, 8);
        // Late: lands before M_now.
        let late_ts = (m_now - 1000) as u32;
        assert_eq!(
            handle_packet(
                &e,
                &packet(14, late_ts, 2, 48, 0.1),
                &d,
                m_now,
                240,
                9,
                h,
                &rec
            ),
            PacketOutcome::Late
        );
        // Early: lands beyond the clean half.
        let early_ts = (m_now + HALF_RING) as u32;
        assert_eq!(
            handle_packet(
                &e,
                &packet(15, early_ts, 2, 48, 0.1),
                &d,
                m_now,
                240,
                9,
                h,
                &rec
            ),
            PacketOutcome::Early
        );
        // Malformed: payload not a whole number of frames.
        let mut bad = packet(16, ts, 2, 48, 0.1);
        bad.pop();
        assert_eq!(
            handle_packet(&e, &bad, &d, m_now, 240, 9, h, &rec),
            PacketOutcome::Malformed
        );
        let s = e.rt.counters.snapshot();
        assert_eq!((s.late, s.early, s.malformed), (1, 1, 1));
    }

    #[test]
    fn multicast_filter_ignores_other_groups() {
        let shm = TestShm::new();
        let (h, rec) = (shm.view.header(), shm.view.rec_ring());
        let g = Ipv4Addr::new(239, 69, 9, 9);
        let e = entry(1, 0, Some(g));
        let p = packet(1, 100, 1, 48, 0.5);
        assert_eq!(
            handle_packet(
                &e,
                &p,
                &info(Ipv4Addr::new(239, 69, 9, 8)),
                200,
                240,
                1,
                h,
                &rec
            ),
            PacketOutcome::Ignored
        );
        assert!(matches!(
            handle_packet(&e, &p, &info(g), 200, 240, 1, h, &rec),
            PacketOutcome::Written { .. }
        ));
    }

    #[test]
    fn rec_ring_zeroing() {
        let shm = TestShm::new();
        let (h, rec) = (shm.view.header(), shm.view.rec_ring());
        let mut st = RecState::default();
        maintain_rec_ring(h, &rec, 1_000_000, 0, &mut st);
        // Stale data in the future window gets cleared as time advances.
        let stale_t = 1_000_000 + HALF_RING + 100;
        rec.write_sample(stale_t, 3, 0.9);
        maintain_rec_ring(h, &rec, 1_000_050, 0, &mut st);
        assert_eq!(rec.read_sample(stale_t, 3), 0.9);
        maintain_rec_ring(h, &rec, 1_000_200, 0, &mut st);
        assert_eq!(rec.read_sample(stale_t, 3), 0.0);
        assert_eq!(h.rec_zeroed_until.load(Acquire), 1_000_200 + HALF_RING);
        // Epoch change clears everything.
        rec.write_sample(1_000_300, 1, 0.5);
        maintain_rec_ring(h, &rec, 1_000_300, 1, &mut st);
        assert_eq!(rec.read_sample(1_000_300, 1), 0.0);
        // Backwards jump without epoch change also resets.
        maintain_rec_ring(h, &rec, 10, 1, &mut st);
        assert_eq!(st.zeroed_until, 10 + HALF_RING);
    }
}
