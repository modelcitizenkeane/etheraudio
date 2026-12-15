// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! A PTP clock leader for testing EtherAudio as a follower without Dante
//! gear (diagnosis fix plan item 10). Testing tool only: not shipped.
//!
//! It announces a better dataset than EtherAudio's defaults (priority1 100,
//! clockClass 6) once per second and sends two-step Sync + Follow_Up 8 times
//! per second. Its time is `TAI at start + (host_ns − host0) × (1 + ppm) +
//! offset`, so it drifts against the host clock by a chosen amount, with
//! optional uniform jitter on every timestamp it hands out. Delay_Req is
//! answered by multicast, by unicast to the requester, or not at all,
//! optionally late and optionally only one request in N.
//!
//! In receiver mode it also joins an EtherAudio send group and measures,
//! in its own timescale, the send age of every RTP packet (arrival time
//! minus the packet's RTP timestamp) and the fraction that a receiver with
//! 1, 2, 3 or 5 ms of latency would find late.
//!
//! Messages are built and parsed with `ea_core::ptp`. Ports and the
//! interface are configurable so tests run on loopback with test ports and
//! never touch an engine using UDP 319/320.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use ea_core::hostclock;
use ea_core::ptp::msg::{Announce, Body, Flags, Header, Message, MessageType};
use ea_core::ptp::{
    ClockIdentity, ClockQuality, PortIdentity, PtpTime, PTP_PRIMARY_MULTICAST, TAI_UTC_OFFSET_S,
};
use socket2::{Domain, Protocol, SockAddr, Socket, Type};

const NS_PER_S: u64 = 1_000_000_000;
/// Receiver latencies the late fraction is reported for, in ms.
pub const LATENCIES_MS: [u64; 4] = [1, 2, 3, 5];

/// Where Delay_Resp goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RespDest {
    Multicast,
    /// To the requester's address (the Delay_Req's source).
    Unicast,
    /// Never answer.
    None,
}

/// Simulator settings.
#[derive(Clone, Debug)]
pub struct SimConfig {
    /// Interface address for multicast membership and sending (loopback
    /// by default).
    pub iface_ip: Ipv4Addr,
    pub event_port: u16,
    pub general_port: u16,
    pub domain: u8,
    pub priority1: u8,
    pub clock_class: u8,
    pub priority2: u8,
    pub identity: ClockIdentity,
    /// Rate of the leader's clock against the host clock, ppm.
    pub ppm: f64,
    /// Added to TAI, ns.
    pub offset_ns: i64,
    /// Uniform ±jitter on every timestamp the leader sends, ns.
    pub jitter_ns: u64,
    pub log_sync_interval: i8,
    /// logMessageInterval in Delay_Resp (0x7F = unspecified).
    pub resp_log_interval: i8,
    pub resp_dest: RespDest,
    /// Extra delay before each Delay_Resp, ns.
    pub resp_delay_ns: u64,
    /// Answer only every N-th Delay_Req (1 = all).
    pub resp_one_in: u64,
    /// Receiver mode: join this group and port.
    pub receive: Option<(Ipv4Addr, u16)>,
    /// Receiver mode: packets arriving in the first this many ns after
    /// the simulator started are not counted (lets the follower lock).
    pub receive_after_ns: u64,
    /// RNG seed for the jitter.
    pub seed: u64,
    /// Leader cut: from this many ns after start, for `cut_for_ns`, send
    /// no Announce, Sync, Follow_Up or Delay_Resp (a holdover test). The
    /// receiver keeps measuring.
    pub cut_at_ns: Option<u64>,
    /// Length of the leader cut, ns.
    pub cut_for_ns: u64,
}

impl Default for SimConfig {
    fn default() -> Self {
        SimConfig {
            iface_ip: Ipv4Addr::LOCALHOST,
            event_port: ea_core::ptp::PTP_EVENT_PORT,
            general_port: ea_core::ptp::PTP_GENERAL_PORT,
            domain: 0,
            priority1: 100,
            clock_class: 6,
            priority2: 128,
            identity: ClockIdentity([0x02, 0x50, 0x54, 0xFF, 0xFE, 0x51, 0x4D, 0x01]),
            ppm: 0.0,
            offset_ns: 0,
            jitter_ns: 0,
            log_sync_interval: -3,
            resp_log_interval: -3,
            resp_dest: RespDest::Multicast,
            resp_delay_ns: 0,
            resp_one_in: 1,
            receive: None,
            receive_after_ns: 0,
            seed: 0x9E37_79B9_7F4A_7C15,
            cut_at_ns: None,
            cut_for_ns: 0,
        }
    }
}

/// Send-age statistics of the received RTP packets.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReceiveReport {
    pub packets: u64,
    pub min_us: f64,
    pub max_us: f64,
    pub mean_us: f64,
    /// Packets later than each of [`LATENCIES_MS`].
    pub late: [u64; 4],
    /// 0.1 ms buckets of send age, 0 to 20 ms (last bucket: 20 ms or more,
    /// first: negative).
    pub histogram: Vec<u64>,
}

impl ReceiveReport {
    /// Fraction of packets late for receiver latency `LATENCIES_MS[i]`.
    pub fn late_fraction(&self, i: usize) -> f64 {
        if self.packets == 0 {
            0.0
        } else {
            self.late[i] as f64 / self.packets as f64
        }
    }

    fn add(&mut self, age_ns: i64) {
        let us = age_ns as f64 / 1000.0;
        if self.packets == 0 {
            self.min_us = us;
            self.max_us = us;
            self.histogram = vec![0; 202];
        }
        self.packets += 1;
        self.min_us = self.min_us.min(us);
        self.max_us = self.max_us.max(us);
        self.mean_us += (us - self.mean_us) / self.packets as f64;
        for (i, l) in LATENCIES_MS.iter().enumerate() {
            if age_ns > (*l * 1_000_000) as i64 {
                self.late[i] += 1;
            }
        }
        let b = if age_ns < 0 {
            0
        } else {
            (age_ns / 100_000 + 1).min(201) as usize
        };
        self.histogram[b] += 1;
    }

    /// Smallest send age at which `q` (0..1) of the packets had arrived,
    /// in ms, from the histogram (0.1 ms resolution).
    pub fn quantile_ms(&self, q: f64) -> f64 {
        let target = (self.packets as f64 * q).ceil() as u64;
        let mut acc = 0;
        for (i, n) in self.histogram.iter().enumerate() {
            acc += n;
            if acc >= target.max(1) {
                return i as f64 / 10.0;
            }
        }
        20.0
    }
}

/// Live counters of a running simulator.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SimReport {
    pub tx_announce: u64,
    pub tx_sync: u64,
    pub rx_delay_req: u64,
    pub tx_delay_resp: u64,
    /// Distinct requesters seen (port identity, address).
    pub requesters: Vec<(PortIdentity, Ipv4Addr)>,
    pub receive: ReceiveReport,
}

/// The leader's timescale.
#[derive(Clone, Copy, Debug)]
pub struct Timescale {
    host0: u64,
    tai0: i128,
    rate: f64,
}

impl Timescale {
    /// Starts at TAI (CLOCK_REALTIME + 37 s) + `offset_ns` now, running at
    /// `1 + ppm` against the host clock.
    pub fn new(host0: u64, realtime0: u64, ppm: f64, offset_ns: i64) -> Self {
        Timescale {
            host0,
            tai0: realtime0 as i128
                + TAI_UTC_OFFSET_S as i128 * NS_PER_S as i128
                + offset_ns as i128,
            rate: 1.0 + ppm * 1e-6,
        }
    }

    /// Leader time at host time `host`, ns.
    pub fn at(&self, host: u64) -> i128 {
        let d = host as i128 - self.host0 as i128;
        self.tai0 + (d as f64 * self.rate).round() as i128
    }
}

/// Send age in ns of an RTP packet with timestamp `ts` (48 kHz, 32 bits)
/// arriving at leader time `arrival_ns`: the timestamp is extended to the
/// 64-bit media time closest to the arrival.
pub fn send_age_ns(arrival_ns: i128, ts: u32) -> i64 {
    // Arrival in media frames (as frames × 1e9 to keep ns precision).
    let arr_scaled = arrival_ns * 48_000;
    let arr_frames = arr_scaled.div_euclid(NS_PER_S as i128);
    let low = (arr_frames as u64 & 0xFFFF_FFFF) as u32;
    let diff = low.wrapping_sub(ts) as i32 as i128;
    let ts_frames = arr_frames - diff;
    let age_scaled = arr_scaled - ts_frames * NS_PER_S as i128;
    (age_scaled / 48_000) as i64
}

fn udp_socket() -> io::Result<Socket> {
    Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))
}

/// Wildcard PTP socket: reuse addr/port, joined to 224.0.1.129, multicast
/// loop on (so an engine on the same host hears us), TTL 1.
fn ptp_socket(port: u16, iface: Ipv4Addr) -> io::Result<Socket> {
    let s = udp_socket()?;
    s.set_reuse_address(true)?;
    s.set_reuse_port(true)?;
    s.bind(&SockAddr::from(SocketAddrV4::new(
        Ipv4Addr::UNSPECIFIED,
        port,
    )))?;
    s.join_multicast_v4(&PTP_PRIMARY_MULTICAST, &iface)?;
    s.set_multicast_if_v4(&iface)?;
    s.set_multicast_ttl_v4(1)?;
    s.set_multicast_loop_v4(true)?;
    s.set_nonblocking(true)?;
    Ok(s)
}

fn rtp_socket(group: Ipv4Addr, port: u16, iface: Ipv4Addr) -> io::Result<Socket> {
    let s = udp_socket()?;
    s.set_reuse_address(true)?;
    s.set_reuse_port(true)?;
    let _ = s.set_recv_buffer_size(1 << 20);
    let bind_ip = if group.is_multicast() {
        group
    } else {
        Ipv4Addr::UNSPECIFIED
    };
    s.bind(&SockAddr::from(SocketAddrV4::new(bind_ip, port)))?;
    if group.is_multicast() {
        s.join_multicast_v4(&group, &iface)?;
    }
    s.set_nonblocking(true)?;
    Ok(s)
}

struct Rng(u64);

impl Rng {
    fn jitter(&mut self, j: u64) -> i128 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        let r = self.0.wrapping_mul(0x2545_F491_4F6C_DD1D);
        if j == 0 {
            0
        } else {
            (r % (2 * j + 1)) as i128 - j as i128
        }
    }
}

/// A running simulator (see [`spawn`]).
pub struct SimHandle {
    stop: Arc<AtomicBool>,
    report: Arc<Mutex<SimReport>>,
    thread: Option<JoinHandle<io::Result<()>>>,
}

impl SimHandle {
    /// A copy of the counters so far.
    pub fn report(&self) -> SimReport {
        self.report
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Stops the simulator and returns its final report.
    pub fn stop(mut self) -> io::Result<SimReport> {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            t.join()
                .map_err(|_| io::Error::other("simulator thread panicked"))??;
        }
        Ok(self.report())
    }
}

impl Drop for SimHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Opens the sockets (errors are returned here) and runs the simulator on
/// a thread until [`SimHandle::stop`].
pub fn spawn(cfg: SimConfig) -> io::Result<SimHandle> {
    let sim = Sim::open(cfg)?;
    let stop = Arc::new(AtomicBool::new(false));
    let report = Arc::new(Mutex::new(SimReport::default()));
    let (s, r) = (Arc::clone(&stop), Arc::clone(&report));
    let thread = std::thread::Builder::new()
        .name("ptp-leader-sim".into())
        .spawn(move || sim.run(&s, &r))?;
    Ok(SimHandle {
        stop,
        report,
        thread: Some(thread),
    })
}

/// Opens the sockets and runs on this thread until `stop` is set.
pub fn run(cfg: SimConfig, stop: &AtomicBool, report: &Mutex<SimReport>) -> io::Result<()> {
    Sim::open(cfg)?.run(stop, report)
}

struct Sim {
    cfg: SimConfig,
    event: Socket,
    general: Socket,
    rtp: Option<Socket>,
}

impl Sim {
    fn open(cfg: SimConfig) -> io::Result<Sim> {
        hostclock::init();
        let event = ptp_socket(cfg.event_port, cfg.iface_ip)?;
        let general = ptp_socket(cfg.general_port, cfg.iface_ip)?;
        let rtp = match cfg.receive {
            Some((g, p)) => Some(rtp_socket(g, p, cfg.iface_ip)?),
            None => None,
        };
        Ok(Sim {
            cfg,
            event,
            general,
            rtp,
        })
    }

    fn run(self, stop: &AtomicBool, report: &Mutex<SimReport>) -> io::Result<()> {
        let cfg = &self.cfg;
        let me = PortIdentity::new(cfg.identity, 1);
        let started = hostclock::host_ns();
        let ts = Timescale::new(started, hostclock::realtime_ns(), cfg.ppm, cfg.offset_ns);
        let mut rng = Rng(cfg.seed | 1);
        let sync_iv = ea_core::ptp::log_interval_ns(cfg.log_sync_interval).unwrap_or(125_000_000);
        let ev_dest = SockAddr::from(SocketAddrV4::new(PTP_PRIMARY_MULTICAST, cfg.event_port));
        let gen_dest = SockAddr::from(SocketAddrV4::new(PTP_PRIMARY_MULTICAST, cfg.general_port));
        let mut next_announce = hostclock::host_ns();
        let mut next_sync = next_announce;
        let (mut seq_ann, mut seq_sync) = (0u16, 0u16);
        let mut delayed: VecDeque<(u64, Vec<u8>, SockAddr)> = VecDeque::new();
        let mut local = SimReport::default();
        let mut buf = [0u8; 2048];
        let mut last_publish = 0u64;

        while !stop.load(Ordering::Relaxed) {
            let now = hostclock::host_ns();
            let cut = cfg.cut_at_ns.is_some_and(|at| {
                let el = now - started;
                el >= at && el < at + cfg.cut_for_ns
            });
            if cut {
                // Silent leader: keep the schedule, send nothing.
                while next_announce <= now {
                    next_announce += NS_PER_S;
                }
                while next_sync <= now {
                    next_sync += sync_iv;
                }
                delayed.clear();
            }
            if now >= next_announce {
                next_announce += NS_PER_S;
                let mut h = Header::new(MessageType::Announce, cfg.domain, me, seq_ann, 0);
                h.flags = Flags::default()
                    .with(Flags::CURRENT_UTC_OFFSET_VALID)
                    .with(Flags::PTP_TIMESCALE);
                seq_ann = seq_ann.wrapping_add(1);
                let a = Announce {
                    origin_timestamp: PtpTime::from_ns_saturating(ts.at(now)),
                    current_utc_offset: TAI_UTC_OFFSET_S,
                    gm_priority1: cfg.priority1,
                    gm_clock_quality: ClockQuality {
                        clock_class: cfg.clock_class,
                        clock_accuracy: 0x21,
                        offset_scaled_log_variance: 0x4E5D,
                    },
                    gm_priority2: cfg.priority2,
                    gm_identity: cfg.identity,
                    steps_removed: 0,
                    time_source: 0x20,
                };
                let m = Message {
                    header: h,
                    body: Body::Announce(a),
                };
                let _ = self.general.send_to(&m.to_vec(), &gen_dest);
                local.tx_announce += 1;
            }
            if now >= next_sync {
                next_sync += sync_iv;
                if next_sync <= now {
                    next_sync = now + sync_iv;
                }
                let seq = seq_sync;
                seq_sync = seq_sync.wrapping_add(1);
                let mut h = Header::new(
                    MessageType::Sync,
                    cfg.domain,
                    me,
                    seq,
                    cfg.log_sync_interval,
                );
                h.flags = Flags::default().with(Flags::TWO_STEP);
                let m = Message {
                    header: h,
                    body: Body::Sync {
                        origin_timestamp: PtpTime::from_ns_saturating(ts.at(now)),
                    },
                };
                let _ = self.event.send_to(&m.to_vec(), &ev_dest);
                let tx = hostclock::host_ns();
                let fh = Header::new(
                    MessageType::FollowUp,
                    cfg.domain,
                    me,
                    seq,
                    cfg.log_sync_interval,
                );
                let fu = Message {
                    header: fh,
                    body: Body::FollowUp {
                        precise_origin_timestamp: PtpTime::from_ns_saturating(
                            ts.at(tx) + rng.jitter(cfg.jitter_ns),
                        ),
                    },
                };
                let _ = self.general.send_to(&fu.to_vec(), &gen_dest);
                local.tx_sync += 1;
            }
            while delayed.front().is_some_and(|(t, _, _)| *t <= now) {
                let (_, bytes, dest) = delayed.pop_front().expect("front exists");
                let _ = self.general.send_to(&bytes, &dest);
                local.tx_delay_resp += 1;
            }

            // Wait for traffic until the next deadline (at most 2 ms).
            let mut deadline = next_announce.min(next_sync);
            if let Some((t, _, _)) = delayed.front() {
                deadline = deadline.min(*t);
            }
            let wait_ms =
                (deadline.saturating_sub(hostclock::host_ns()) / 1_000_000).clamp(0, 2) as i32;
            let mut fds = vec![
                libc::pollfd {
                    fd: self.event.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: self.general.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            if let Some(r) = &self.rtp {
                fds.push(libc::pollfd {
                    fd: r.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                });
            }
            // SAFETY: `fds` holds fds.len() initialised pollfds.
            let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, wait_ms) };
            if n > 0 {
                // Event port: Delay_Req.
                if fds[0].revents & libc::POLLIN != 0 {
                    while let Ok((len, src)) = recv_from(&self.event, &mut buf) {
                        let rx = hostclock::host_ns();
                        let Ok(Some(m)) = Message::parse(&buf[..len]) else {
                            continue;
                        };
                        if m.header.domain != cfg.domain || m.header.source_port_identity == me {
                            continue;
                        }
                        let Body::DelayReq { .. } = m.body else {
                            continue;
                        };
                        local.rx_delay_req += 1;
                        let req = (m.header.source_port_identity, *src.ip());
                        if !local.requesters.contains(&req) {
                            local.requesters.push(req);
                        }
                        if cut
                            || cfg.resp_dest == RespDest::None
                            || local.rx_delay_req % cfg.resp_one_in.max(1) != 0
                        {
                            continue;
                        }
                        let mut h = Header::new(
                            MessageType::DelayResp,
                            cfg.domain,
                            me,
                            m.header.sequence_id,
                            cfg.resp_log_interval,
                        );
                        h.correction = m.header.correction;
                        let resp = Message {
                            header: h,
                            body: Body::DelayResp {
                                receive_timestamp: PtpTime::from_ns_saturating(
                                    ts.at(rx) + rng.jitter(cfg.jitter_ns),
                                ),
                                requesting_port_identity: m.header.source_port_identity,
                            },
                        };
                        let dest = match cfg.resp_dest {
                            RespDest::Unicast => {
                                SockAddr::from(SocketAddrV4::new(*src.ip(), cfg.general_port))
                            }
                            _ => gen_dest.clone(),
                        };
                        let at = rx + cfg.resp_delay_ns;
                        let pos = delayed.partition_point(|(t, _, _)| *t <= at);
                        delayed.insert(pos, (at, resp.to_vec(), dest));
                    }
                }
                // General port: our own loopback and others' messages; drain.
                if fds[1].revents & libc::POLLIN != 0 {
                    while recv_from(&self.general, &mut buf).is_ok() {}
                }
                if let (Some(r), Some(pfd)) = (&self.rtp, fds.get(2)) {
                    if pfd.revents & libc::POLLIN != 0 {
                        while let Ok((len, _)) = recv_from(r, &mut buf) {
                            let host = hostclock::host_ns();
                            let arrival = ts.at(host);
                            let counted = host - started >= cfg.receive_after_ns;
                            if counted && len >= 12 && buf[0] >> 6 == 2 {
                                let rtp_ts = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
                                local.receive.add(send_age_ns(arrival, rtp_ts));
                            }
                        }
                    }
                }
            }
            if now.saturating_sub(last_publish) >= 50_000_000 {
                last_publish = now;
                *report.lock().unwrap_or_else(|e| e.into_inner()) = local.clone();
            }
        }
        *report.lock().unwrap_or_else(|e| e.into_inner()) = local;
        Ok(())
    }
}

fn recv_from(s: &Socket, buf: &mut [u8]) -> io::Result<(usize, SocketAddrV4)> {
    // SAFETY: MaybeUninit<u8> has the same layout as u8; recv_from only
    // writes initialised bytes into the prefix it reports.
    let uninit = unsafe {
        std::slice::from_raw_parts_mut(
            buf.as_mut_ptr().cast::<std::mem::MaybeUninit<u8>>(),
            buf.len(),
        )
    };
    let (n, addr) = s.recv_from(uninit)?;
    let src = addr
        .as_socket_ipv4()
        .unwrap_or(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0));
    Ok((n, src))
}

/// GET `http://addr/api/v1/status` from an EtherAudio engine (127.0.0.1
/// only; the engine checks the Host header).
pub fn engine_status(api: SocketAddrV4) -> io::Result<serde_json::Value> {
    let mut s = TcpStream::connect_timeout(&api.into(), Duration::from_secs(2))?;
    s.set_read_timeout(Some(Duration::from_secs(2)))?;
    write!(
        s,
        "GET /api/v1/status HTTP/1.1\r\nHost: {api}\r\nConnection: close\r\n\r\n"
    )?;
    let mut out = String::new();
    s.read_to_string(&mut out)?;
    let body = out
        .split_once("\r\n\r\n")
        .map(|(_, b)| b)
        .ok_or_else(|| io::Error::other("no HTTP body"))?;
    serde_json::from_str(body).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn send_age_handles_wrap_and_sign() {
        // Arrival exactly 1.25 ms (60 frames) after the timestamp.
        let ts_frames: u64 = (1u64 << 32) * 7 + 100;
        let arr_ns = (ts_frames as i128 * NS_PER_S as i128) / 48_000 + 1_250_000;
        let age = send_age_ns(arr_ns, ts_frames as u32);
        assert!((age - 1_250_000).abs() < 30, "{age}");
        // Timestamp just before a 32-bit wrap, arrival just after it.
        let ts_frames: u64 = (1u64 << 32) * 3 - 10;
        let arr_ns = (ts_frames as i128 * NS_PER_S as i128) / 48_000 + 2_000_000;
        assert!((send_age_ns(arr_ns, ts_frames as u32) - 2_000_000).abs() < 30);
        // Early packet: negative age.
        let arr_ns = (ts_frames as i128 * NS_PER_S as i128) / 48_000 - 500_000;
        assert!((send_age_ns(arr_ns, ts_frames as u32) + 500_000).abs() < 30);
    }

    #[test]
    fn timescale_drifts_by_ppm() {
        let t = Timescale::new(1_000, 0, 20.0, 5);
        let base = 37 * NS_PER_S as i128 + 5;
        assert_eq!(t.at(1_000), base);
        assert_eq!(t.at(1_000 + NS_PER_S), base + NS_PER_S as i128 + 20_000);
    }

    #[test]
    fn report_counts_late_packets() {
        let mut r = ReceiveReport::default();
        for us in [500i64, 1_500, 2_500, 4_000] {
            r.add(us * 1000);
        }
        assert_eq!(r.packets, 4);
        assert_eq!(r.late, [3, 2, 1, 0]);
        assert_eq!(r.late_fraction(2), 0.25);
        assert!(
            (r.quantile_ms(0.5) - 1.6).abs() < 1e-9,
            "{}",
            r.quantile_ms(0.5)
        );
    }
}
