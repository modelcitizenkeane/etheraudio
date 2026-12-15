// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The real-time receive thread (SPEC 3.1, 5, 7.6).
//!
//! Each wake (poll on all subscribed sockets, 1 ms timeout) it
//! 1. zeroes the "future" half of the rec ring: `[rec_zeroed_until,
//!    M_now + ring_frames/2)` and advances `rec_zeroed_until` (release);
//! 2. on a new stream table, zeroes its released inputs over
//!    `[M_now, min(rec_written_until, M_now + latency + 528))`;
//! 3. drains every readable socket: checks destination, sender address,
//!    payload type and size and the SSRC lock, tracks sequence numbers,
//!    extends the timestamp to 64 bits near `M_now`, and decodes each
//!    stream channel into the inputs of its channel map at
//!    `R + rx_latency_samples`, dropping packets that would land before
//!    `M_now` (late) or end after `M_now + latency + 480` (early);
//! 4. advances `rec_written_until` (release).
//!
//! REAL-TIME: after start-up the loop does not allocate, lock or log. The
//! receive buffer and pollfd array are allocated before the loop.

use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};

use ea_core::clock::{extend_rtp_ts, ClockAnchor};
use ea_core::hostclock;
use ea_core::l24;
use ea_core::ring::Ring;
use ea_core::rtp::{self, SeqEvent, SeqTracker};
use ea_core::shm::{ShmHeader, EA_RING_FRAMES, SEQLOCK_RT_MAX_RETRIES};

use crate::config::MAX_RX_STREAMS;
use crate::net::{self, RecvInfo};
use crate::rcu::RcuReader;
use crate::streams::{RxEntry, StreamTable, SSRC_RELOCK_NS};

/// Half the ring: the "future" window that is kept clean.
const HALF_RING: u64 = EA_RING_FRAMES as u64 / 2;
/// A packet ending more than this beyond `M_now + latency` is early
/// (SPEC 3.1).
pub const RX_EARLY_SLACK_FRAMES: u64 = 480;
/// Receive buffer size (largest UDP datagram).
pub const RX_BUF_LEN: usize = 65_536;
/// At most this many datagrams per socket per wake.
const MAX_PACKETS_PER_SOCKET: usize = 64;

/// Longest time one rx wake spent after `poll` returned (ns), for the
/// load test report (logged at shutdown). One atomic `fetch_max` per wake.
pub static MAX_WAKE_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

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

/// Zeroes the released inputs of a new table (SPEC 7.6) over `[m_now,
/// min(rec_written_until, m_now + latency + 480 + 48))`. RT-safe.
pub fn clear_released(h: &ShmHeader, rec: &Ring<'_>, table: &StreamTable, m_now: u64) {
    if table.released_inputs.is_empty() {
        return;
    }
    let limit = m_now + table.rx_latency_samples + RX_EARLY_SLACK_FRAMES + 48;
    let end = h.rec_written_until.load(Acquire).min(limit);
    if end <= m_now {
        return;
    }
    for &ch in table.released_inputs.iter() {
        if (ch as usize) < rec.channels() && (ch as usize) < table.channels_rec {
            rec.zero_range_channels(m_now, end, ch as usize, 1);
        }
    }
}

/// Outcome of [`handle_packet`], for tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PacketOutcome {
    /// Not addressed to this stream (another socket's group).
    Ignored,
    /// Another sender address or SSRC.
    Foreign,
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

/// Processes one datagram for subscription `e`. RT-safe.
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
    let filter = rt.origin_filter.load(Acquire);
    if filter != 0 && u32::from(*info.src.ip()) != filter {
        c.foreign.fetch_add(1, Relaxed);
        return PacketOutcome::Foreign;
    }
    let pkt = match rtp::parse(data) {
        Ok(pkt) if pkt.header.payload_type == p.payload_type => pkt,
        _ => {
            c.malformed.fetch_add(1, Relaxed);
            return PacketOutcome::Malformed;
        }
    };
    let frames = p.frames_per_packet as usize;
    if frames == 0 || pkt.payload.len() != frames * p.channels * p.encoding.bytes_per_sample() {
        c.malformed.fetch_add(1, Relaxed);
        return PacketOutcome::Malformed;
    }
    // SSRC lock (SPEC 5).
    // SAFETY: the rx thread is the only user of the lock and tracker.
    let lock = unsafe { rt.ssrc.get_mut() };
    // SAFETY: as above.
    let tracker = unsafe { rt.seq.get_mut() };
    let ssrc = pkt.header.ssrc;
    match lock.ssrc {
        None => lock.ssrc = Some(ssrc),
        Some(s) if s == ssrc => {}
        Some(_) => {
            if now_host_ns.saturating_sub(lock.last_ok_host_ns) >= SSRC_RELOCK_NS {
                lock.ssrc = Some(ssrc);
                *tracker = SeqTracker::new();
                c.relocks.fetch_add(1, Relaxed);
            } else {
                c.foreign.fetch_add(1, Relaxed);
                return PacketOutcome::Foreign;
            }
        }
    }
    let lost_before = tracker.lost();
    let ev = tracker.update(pkt.header.sequence);
    let lost_now = tracker.lost();
    if lost_now > lost_before {
        c.lost.fetch_add(lost_now - lost_before, Relaxed);
    }
    if matches!(ev, SeqEvent::Duplicate) {
        return PacketOutcome::Duplicate;
    }
    lock.last_ok_host_ns = now_host_ns;
    c.packets.fetch_add(1, Relaxed);
    c.bytes.fetch_add(data.len() as u64, Relaxed);
    c.last_rx_host_ns.store(now_host_ns, Relaxed);

    let r = extend_rtp_ts(pkt.header.timestamp.wrapping_sub(p.ts_offset), m_now);
    let at = r + latency;
    if at < m_now {
        c.late.fetch_add(1, Relaxed);
        return PacketOutcome::Late;
    }
    if at + frames as u64 > m_now + latency + RX_EARLY_SLACK_FRAMES {
        c.early.fetch_add(1, Relaxed);
        return PacketOutcome::Early;
    }
    if l24::decode_to_ring_mapped(
        pkt.payload,
        p.encoding,
        p.channels,
        rec,
        at,
        &e.map.starts,
        &e.map.dsts,
    )
    .is_err()
    {
        c.malformed.fetch_add(1, Relaxed);
        return PacketOutcome::Malformed;
    }
    h.rec_written_until.fetch_max(at + frames as u64, Release);
    c.written.fetch_add(1, Relaxed);
    c.last_written_host_ns.store(now_host_ns, Relaxed);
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
    // Generation of the table the released inputs were last handled for,
    // and of the table the pollfds were built from.
    let mut seen_gen = u64::MAX;

    // ---- REAL-TIME LOOP: no allocation, locks, logging ----
    while !shutdown.load(Relaxed) {
        let (nfds, fd_gen) = {
            let table = reader.read();
            let n = table.rx.len().min(MAX_RX_STREAMS);
            for (slot, e) in fds.iter_mut().zip(&table.rx[..n]) {
                *slot = libc::pollfd {
                    fd: e.rt.fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
            }
            (n, table.generation)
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
        if table.generation != seen_gen {
            clear_released(header, &rec, table, m_now);
            seen_gen = table.generation;
        }
        let latency = table.rx_latency_samples;
        let same = table.generation == fd_gen;
        for (i, pfd) in fds[..nfds].iter().enumerate() {
            if pfd.revents & libc::POLLIN == 0 {
                continue;
            }
            // Same table as the pollfds: entry i is pollfd i; else match
            // by fd.
            let e = if same {
                table.rx.get(i)
            } else {
                table.rx.iter().find(|e| e.rt.fd() == pfd.fd)
            };
            let Some(e) = e else { continue };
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
        MAX_WAKE_NS.fetch_max(hostclock::host_ns().saturating_sub(now), Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::streams::{ChannelMap, RxParams, RxRuntime};
    use crate::testutil::TestShm;
    use ea_core::l24::Encoding;
    use ea_core::rtp::RtpHeader;
    use std::net::{Ipv4Addr, SocketAddrV4};
    use std::sync::Arc;

    fn entry_map(channels: usize, map: &[Vec<u32>], group: Option<Ipv4Addr>) -> RxEntry {
        let params = RxParams {
            port: 0,
            group,
            source: None,
            encoding: Encoding::L24,
            channels,
            payload_type: 98,
            ts_offset: 0,
            frames_per_packet: 48,
        };
        RxEntry {
            rt: Arc::new(RxRuntime::new(params, Ipv4Addr::LOCALHOST).unwrap()),
            map: ChannelMap::from_inputs(map, 64),
        }
    }

    /// Stream channels 1..=channels to inputs first+1.. (1-based first+1).
    fn entry(channels: usize, first_ch: usize, group: Option<Ipv4Addr>) -> RxEntry {
        let map: Vec<Vec<u32>> = (0..channels)
            .map(|j| vec![(first_ch + j + 1) as u32])
            .collect();
        entry_map(channels, &map, group)
    }

    fn packet_ssrc(
        seq: u16,
        ts: u32,
        channels: usize,
        frames: usize,
        value: f32,
        ssrc: u32,
    ) -> Vec<u8> {
        let samples: Vec<f32> = (0..channels * frames)
            .map(|i| value * (1.0 + (i % channels) as f32) / channels as f32)
            .collect();
        let mut payload = vec![0u8; samples.len() * 3];
        l24::encode_l24(&samples, &mut payload).unwrap();
        let h = RtpHeader {
            marker: false,
            payload_type: 98,
            sequence: seq,
            timestamp: ts,
            ssrc,
        };
        let mut out = vec![0u8; 12 + payload.len()];
        let n = rtp::write_packet(&h, &payload, &mut out).unwrap();
        out.truncate(n);
        out
    }

    fn packet(seq: u16, ts: u32, channels: usize, frames: usize, value: f32) -> Vec<u8> {
        packet_ssrc(seq, ts, channels, frames, value, 1)
    }

    fn info_from(dst: Ipv4Addr, src: [u8; 4]) -> RecvInfo {
        RecvInfo {
            len: 0,
            src: SocketAddrV4::new(Ipv4Addr::from(src), 5004),
            dst: Some(dst),
            realtime_ns: None,
            host_ns: None,
        }
    }

    fn info(dst: Ipv4Addr) -> RecvInfo {
        info_from(dst, [10, 0, 0, 1])
    }

    #[test]
    fn writes_at_latency_through_the_map_and_counts() {
        let shm = TestShm::new(64, 64);
        let (h, rec) = (shm.view.header(), shm.view.rec_ring());
        // Channel 1 fans out to inputs 2 and 3, channel 2 to input 40.
        let e = entry_map(2, &[vec![2, 3], vec![40]], None);
        let m_now: u64 = 0x1_0000_0000 + 1_000; // crosses a 2^32 boundary
        let mut st = RecState::default();
        maintain_rec_ring(h, &rec, m_now, 1, &mut st);
        let d = info(Ipv4Addr::LOCALHOST);
        let ts = (m_now - 48) as u32;
        let out = handle_packet(&e, &packet(10, ts, 2, 48, 0.5), &d, m_now, 240, 7, h, &rec);
        let at = m_now - 48 + 240;
        assert_eq!(out, PacketOutcome::Written { at, frames: 48 });
        assert!((rec.read_sample(at, 1) - 0.25).abs() < 1e-6);
        assert!((rec.read_sample(at + 47, 2) - 0.25).abs() < 1e-6);
        assert!((rec.read_sample(at, 39) - 0.5).abs() < 1e-6);
        assert_eq!(rec.read_sample(at, 0), 0.0);
        assert_eq!(rec.read_sample(at, 3), 0.0);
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
        assert_eq!(
            (s.written, s.last_written_host_ns, s.last_rx_host_ns),
            (2, 8, 8)
        );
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
        // Early: ends beyond M_now + latency + 480.
        let early_ts = (m_now + 480 - 47) as u32;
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
        let ok_ts = (m_now + 480 - 48) as u32;
        assert!(matches!(
            handle_packet(
                &e,
                &packet(16, ok_ts, 2, 48, 0.1),
                &d,
                m_now,
                240,
                9,
                h,
                &rec
            ),
            PacketOutcome::Written { .. }
        ));
        // Malformed: payload of another frame count.
        assert_eq!(
            handle_packet(&e, &packet(17, ts, 2, 47, 0.1), &d, m_now, 240, 9, h, &rec),
            PacketOutcome::Malformed
        );
        let s = e.rt.counters.snapshot();
        assert_eq!((s.late, s.early, s.malformed), (1, 1, 1));
    }

    #[test]
    fn wrong_channel_count_is_malformed_not_noise() {
        // An 8-channel SDP receiving 2-channel packets (12 frames of noise
        // in 0.0.1).
        let shm = TestShm::new(64, 64);
        let (h, rec) = (shm.view.header(), shm.view.rec_ring());
        let e = entry(8, 0, None);
        let m = 1_000_000u64;
        maintain_rec_ring(h, &rec, m, 1, &mut RecState::default());
        let d = info(Ipv4Addr::LOCALHOST);
        assert_eq!(
            handle_packet(
                &e,
                &packet(1, (m - 48) as u32, 2, 48, 0.5),
                &d,
                m,
                240,
                1,
                h,
                &rec
            ),
            PacketOutcome::Malformed
        );
        for ch in 0..8 {
            assert_eq!(rec.read_sample(m - 48 + 240, ch), 0.0);
        }
    }

    #[test]
    fn origin_filter_and_ssrc_lock() {
        let shm = TestShm::new(8, 8);
        let (h, rec) = (shm.view.header(), shm.view.rec_ring());
        let e = entry(1, 0, None);
        e.rt.set_origin_filter(Some(Ipv4Addr::new(10, 0, 0, 9)));
        let m = 1_000_000u64;
        let d = info_from(Ipv4Addr::LOCALHOST, [10, 0, 0, 1]);
        let ts = (m - 48) as u32;
        assert_eq!(
            handle_packet(&e, &packet(1, ts, 1, 48, 0.5), &d, m, 240, 1, h, &rec),
            PacketOutcome::Foreign
        );
        let ok = info_from(Ipv4Addr::LOCALHOST, [10, 0, 0, 9]);
        let ms = 1_000_000u64;
        assert!(matches!(
            handle_packet(
                &e,
                &packet_ssrc(1, ts, 1, 48, 0.5, 7),
                &ok,
                m,
                240,
                ms,
                h,
                &rec
            ),
            PacketOutcome::Written { .. }
        ));
        // A second SSRC interleaved is dropped.
        assert_eq!(
            handle_packet(
                &e,
                &packet_ssrc(50, ts, 1, 48, 0.5, 8),
                &ok,
                m,
                240,
                ms + 1,
                h,
                &rec
            ),
            PacketOutcome::Foreign
        );
        assert!(matches!(
            handle_packet(
                &e,
                &packet_ssrc(2, ts + 48, 1, 48, 0.5, 7),
                &ok,
                m + 48,
                240,
                ms + 1_000_000,
                h,
                &rec
            ),
            PacketOutcome::Written { .. }
        ));
        // After 200 ms without the locked SSRC the new one is accepted.
        let later = ms + 1_000_000 + SSRC_RELOCK_NS;
        assert!(matches!(
            handle_packet(
                &e,
                &packet_ssrc(900, ts + 96, 1, 48, 0.5, 8),
                &ok,
                m + 96,
                240,
                later,
                h,
                &rec
            ),
            PacketOutcome::Written { .. }
        ));
        let s = e.rt.counters.snapshot();
        assert_eq!((s.foreign, s.relocks, s.written, s.lost), (2, 1, 3, 0));
        // Clearing the filter accepts any sender with the locked SSRC.
        e.rt.set_origin_filter(None);
        assert!(matches!(
            handle_packet(
                &e,
                &packet_ssrc(901, ts + 144, 1, 48, 0.5, 8),
                &d,
                m + 144,
                240,
                later + 1,
                h,
                &rec
            ),
            PacketOutcome::Written { .. }
        ));
    }

    #[test]
    fn multicast_filter_ignores_other_groups() {
        let shm = TestShm::new(64, 64);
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
    fn released_inputs_are_cleared_up_to_the_bound() {
        let shm = TestShm::new(8, 8);
        let (h, rec) = (shm.view.header(), shm.view.rec_ring());
        let m = 1_000_000u64;
        maintain_rec_ring(h, &rec, m, 1, &mut RecState::default());
        rec.fill_with(m - 100, 2000, 0, 8, |_, _| 0.5);
        h.rec_written_until.store(m + 2000, Release);
        let table = StreamTable {
            rx_latency_samples: 240,
            channels_rec: 8,
            released_inputs: vec![4u16].into_boxed_slice(),
            ..StreamTable::default()
        };
        clear_released(h, &rec, &table, m);
        let end = m + 240 + 528;
        assert_eq!(rec.read_sample(m, 4), 0.0);
        assert_eq!(rec.read_sample(end - 1, 4), 0.0);
        assert_eq!(rec.read_sample(end, 4), 0.5, "nothing beyond the bound");
        assert_eq!(rec.read_sample(m - 1, 4), 0.5, "the past is not touched");
        assert_eq!(rec.read_sample(m, 3), 0.5, "other inputs untouched");
    }

    #[test]
    fn rec_ring_zeroing() {
        let shm = TestShm::new(64, 64);
        let (h, rec) = (shm.view.header(), shm.view.rec_ring());
        let mut st = RecState::default();
        maintain_rec_ring(h, &rec, 1_000_000, 0, &mut st);
        let stale_t = 1_000_000 + HALF_RING + 100;
        rec.write_sample(stale_t, 3, 0.9);
        maintain_rec_ring(h, &rec, 1_000_050, 0, &mut st);
        assert_eq!(rec.read_sample(stale_t, 3), 0.9);
        maintain_rec_ring(h, &rec, 1_000_200, 0, &mut st);
        assert_eq!(rec.read_sample(stale_t, 3), 0.0);
        assert_eq!(h.rec_zeroed_until.load(Acquire), 1_000_200 + HALF_RING);
        rec.write_sample(1_000_300, 1, 0.5);
        maintain_rec_ring(h, &rec, 1_000_300, 1, &mut st);
        assert_eq!(rec.read_sample(1_000_300, 1), 0.0);
        maintain_rec_ring(h, &rec, 10, 1, &mut st);
        assert_eq!(st.zeroed_until, 10 + HALF_RING);
    }
}
