// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! PTP network simulation tests: several `PtpPort`s (and a hand-written
//! Dante-like grandmaster) exchange real serialized messages through a
//! simulated network with fixed path delay, uniform jitter, reordering and
//! host clocks running at different rates. Only the public API is used.

use std::collections::VecDeque;
use std::net::Ipv4Addr;

use ea_core::ptp::msg::{Announce, Body, Flags, Header, Message, MessageType};
use ea_core::ptp::{
    ClockIdentity, ClockQuality, Correction, Destination, Outgoing, PortIdentity, PtpConfig,
    PtpMode, PtpPort, PtpRole, PtpTime, UdpPort,
};

const US: u64 = 1_000;
const MS: u64 = 1_000_000;
const S: u64 = 1_000_000_000;
/// Roughly "now" in TAI ns, so realistic magnitudes are exercised.
const REALTIME_BASE: i64 = 1_765_000_000 * S as i64;

fn cid(last: u8) -> ClockIdentity {
    ClockIdentity([0x00, 0x1D, 0xC1, 0xFF, 0xFE, 0x00, 0x00, last])
}

/// A minimal Dante-like grandmaster written directly against the message
/// API: one-step Sync every 125 ms, Announce every second, answers
/// Delay_Req. Its time is `host + offset`, and it puts non-zero correction
/// fields in Sync and Delay_Resp to exercise correction handling.
struct FakeGm {
    id: PortIdentity,
    priority1: u8,
    offset_ns: i128,
    next_announce: u64,
    next_sync: u64,
    seq_announce: u16,
    seq_sync: u16,
    out: VecDeque<Outgoing>,
    /// Send two-step Sync + Follow_Up instead of one-step Sync.
    two_step: bool,
    /// Which Delay_Reqs get an answer.
    answer: Answer,
    /// Extra delay before a Delay_Resp is sent (host ns).
    resp_delay_ns: u64,
    /// logMessageInterval of Delay_Resp (0x7F = unspecified, like some
    /// devices).
    resp_log_interval: i8,
    delay_reqs: u64,
    /// Delay_Resps waiting for their send time (host ns).
    delayed: Vec<(u64, Message)>,
    /// Announce flagField and currentUtcOffset (default: PTP timescale,
    /// UTC offset 37 valid).
    announce_flags: Flags,
    utc_offset: i16,
}

/// Delay_Resp behaviour of a [`FakeGm`].
#[derive(Clone, Copy, PartialEq)]
enum Answer {
    All,
    None,
    /// Only every n-th Delay_Req.
    OneIn(u64),
}

impl FakeGm {
    fn new(id: ClockIdentity, priority1: u8, offset_ns: i128, now: u64) -> Self {
        FakeGm {
            id: PortIdentity::new(id, 1),
            priority1,
            offset_ns,
            next_announce: now,
            next_sync: now,
            seq_announce: 0,
            seq_sync: 0,
            out: VecDeque::new(),
            two_step: false,
            answer: Answer::All,
            resp_delay_ns: 0,
            resp_log_interval: -3,
            delay_reqs: 0,
            announce_flags: Flags(Flags::CURRENT_UTC_OFFSET_VALID | Flags::PTP_TIMESCALE),
            utc_offset: 37,
            delayed: Vec::new(),
        }
    }

    fn time(&self, host: u64) -> i128 {
        host as i128 + self.offset_ns
    }

    fn push(&mut self, port: UdpPort, m: Message) {
        self.out.push_back(Outgoing {
            port,
            dest: Destination::Multicast,
            bytes: m.to_vec(),
            msg_type: m.message_type(),
            seq_id: m.header.sequence_id,
            want_tx_timestamp: false,
        });
    }

    fn tick(&mut self, now: u64) {
        if now >= self.next_announce {
            self.next_announce += S;
            let mut h = Header::new(MessageType::Announce, 0, self.id, self.seq_announce, 0);
            h.flags = self.announce_flags;
            self.seq_announce = self.seq_announce.wrapping_add(1);
            let a = Announce {
                origin_timestamp: PtpTime::from_ns_saturating(self.time(now)),
                current_utc_offset: self.utc_offset,
                gm_priority1: self.priority1,
                gm_clock_quality: ClockQuality {
                    clock_class: 248,
                    clock_accuracy: 0xFE,
                    offset_scaled_log_variance: 0xFFFF,
                },
                gm_priority2: 128,
                gm_identity: self.id.clock_identity,
                steps_removed: 0,
                time_source: 0xA0,
            };
            self.push(
                UdpPort::General,
                Message {
                    header: h,
                    body: Body::Announce(a),
                },
            );
        }
        let due: Vec<Message> = {
            let (due, keep): (Vec<_>, Vec<_>) =
                self.delayed.drain(..).partition(|(t, _)| *t <= now);
            self.delayed = keep;
            due.into_iter().map(|(_, m)| m).collect()
        };
        for m in due {
            self.push(UdpPort::General, m);
        }
        if now >= self.next_sync && self.two_step {
            self.next_sync += 125 * MS;
            let mut h = Header::new(MessageType::Sync, 0, self.id, self.seq_sync, -3);
            h.flags = Flags::default().with(Flags::TWO_STEP);
            let seq = self.seq_sync;
            self.seq_sync = self.seq_sync.wrapping_add(1);
            self.push(
                UdpPort::Event,
                Message {
                    header: h,
                    body: Body::Sync {
                        origin_timestamp: PtpTime::ZERO,
                    },
                },
            );
            let mut fh = Header::new(MessageType::FollowUp, 0, self.id, seq, -3);
            fh.correction = Correction::from_ns(700);
            self.push(
                UdpPort::General,
                Message {
                    header: fh,
                    body: Body::FollowUp {
                        precise_origin_timestamp: PtpTime::from_ns_saturating(self.time(now) - 700),
                    },
                },
            );
        }
        if now >= self.next_sync {
            self.next_sync += 125 * MS;
            let mut h = Header::new(MessageType::Sync, 0, self.id, self.seq_sync, -3);
            self.seq_sync = self.seq_sync.wrapping_add(1);
            // origin + correction = exact send time.
            h.correction = Correction::from_ns(1_000);
            let t = PtpTime::from_ns_saturating(self.time(now) - 1_000);
            self.push(
                UdpPort::Event,
                Message {
                    header: h,
                    body: Body::Sync {
                        origin_timestamp: t,
                    },
                },
            );
        }
    }

    fn on_event(&mut self, bytes: &[u8], rx: u64) {
        let Ok(Some(m)) = Message::parse(bytes) else {
            return;
        };
        if let Body::DelayReq { .. } = m.body {
            if m.header.source_port_identity == self.id {
                return;
            }
            self.delay_reqs += 1;
            match self.answer {
                Answer::All => {}
                Answer::None => return,
                Answer::OneIn(n) if self.delay_reqs % n != 0 => return,
                Answer::OneIn(_) => {}
            }
            let mut h = Header::new(
                MessageType::DelayResp,
                0,
                self.id,
                m.header.sequence_id,
                self.resp_log_interval,
            );
            // receive - correction = exact receive time.
            h.correction = Correction(m.header.correction.0 + Correction::from_ns(500).0);
            let t = PtpTime::from_ns_saturating(self.time(rx) + 500);
            let resp = Message {
                header: h,
                body: Body::DelayResp {
                    receive_timestamp: t,
                    requesting_port_identity: m.header.source_port_identity,
                },
            };
            if self.resp_delay_ns == 0 {
                self.push(UdpPort::General, resp);
            } else {
                self.delayed.push((rx + self.resp_delay_ns, resp));
            }
        }
    }
}

enum Node {
    Port(Box<PtpPort>),
    Fake(FakeGm),
}

struct SimHost {
    node: Node,
    /// host_ns = offset + t × (1 + ppm·1e-6), t = true time.
    ppm: f64,
    host_offset: u64,
    ip: Ipv4Addr,
    online: bool,
}

struct InFlight {
    arrive_true: u64,
    to: usize,
    port: UdpPort,
    src: Ipv4Addr,
    bytes: Vec<u8>,
}

struct Sim {
    hosts: Vec<SimHost>,
    t: u64,
    path_ns: u64,
    jitter_ns: u64,
    rng: u64,
    in_flight: Vec<InFlight>,
    /// Deliver multicast back to the sender too (like IP_MULTICAST_LOOP).
    loopback: bool,
}

impl Sim {
    fn new(path_ns: u64, jitter_ns: u64) -> Self {
        Sim {
            hosts: Vec::new(),
            t: 0,
            path_ns,
            jitter_ns,
            rng: 0x9E37_79B9_7F4A_7C15,
            in_flight: Vec::new(),
            loopback: true,
        }
    }

    fn add(&mut self, node: Node, ppm: f64, host_offset: u64) -> usize {
        let ip = Ipv4Addr::new(192, 168, 1, 10 + self.hosts.len() as u8);
        self.hosts.push(SimHost {
            node,
            ppm,
            host_offset,
            ip,
            online: true,
        });
        self.hosts.len() - 1
    }

    fn host_ns(&self, i: usize, t: u64) -> u64 {
        let h = &self.hosts[i];
        h.host_offset + t + (t as f64 * h.ppm * 1e-6).round() as u64
    }

    fn rand_jitter(&mut self) -> i64 {
        // xorshift64*
        self.rng ^= self.rng >> 12;
        self.rng ^= self.rng << 25;
        self.rng ^= self.rng >> 27;
        let r = self.rng.wrapping_mul(0x2545_F491_4F6C_DD1D);
        if self.jitter_ns == 0 {
            return 0;
        }
        (r % (2 * self.jitter_ns + 1)) as i64 - self.jitter_ns as i64
    }

    fn port(&self, i: usize) -> &PtpPort {
        match &self.hosts[i].node {
            Node::Port(p) => p,
            Node::Fake(_) => panic!("not a PtpPort"),
        }
    }

    fn port_mut(&mut self, i: usize) -> &mut PtpPort {
        match &mut self.hosts[i].node {
            Node::Port(p) => p,
            Node::Fake(_) => panic!("not a PtpPort"),
        }
    }

    /// PTP time of node `i` at the current true time.
    fn ptp_now(&self, i: usize) -> i128 {
        let h = self.host_ns(i, self.t);
        match &self.hosts[i].node {
            Node::Port(p) => p.time_map().host_to_ptp(h) as i128,
            Node::Fake(g) => g.time(h),
        }
    }

    /// Advance true time by 1 ms: deliver due packets, tick, transmit.
    fn step(&mut self) {
        self.t += MS;
        let t = self.t;
        // Deliver everything that arrived by now, in arrival order.
        self.in_flight.sort_by_key(|p| p.arrive_true);
        let n_due = self
            .in_flight
            .iter()
            .take_while(|p| p.arrive_true <= t)
            .count();
        let due: Vec<InFlight> = self.in_flight.drain(..n_due).collect();
        for p in due {
            if !self.hosts[p.to].online {
                continue;
            }
            let rx = self.host_ns(p.to, p.arrive_true);
            match (&mut self.hosts[p.to].node, p.port) {
                (Node::Port(port), UdpPort::Event) => port.on_event_message(&p.bytes, rx),
                (Node::Port(port), UdpPort::General) => {
                    port.on_general_message(&p.bytes, rx, p.src)
                }
                (Node::Fake(g), UdpPort::Event) => g.on_event(&p.bytes, rx),
                (Node::Fake(_), UdpPort::General) => {}
            }
        }
        for i in 0..self.hosts.len() {
            if !self.hosts[i].online {
                continue;
            }
            let now = self.host_ns(i, t);
            match &mut self.hosts[i].node {
                Node::Port(p) => p.on_tick(now),
                Node::Fake(g) => g.tick(now),
            }
            // Transmit, reporting TX timestamps as the engine would.
            loop {
                let out = match &mut self.hosts[i].node {
                    Node::Port(p) => p.pop_outgoing(),
                    Node::Fake(g) => g.out.pop_front(),
                };
                let Some(out) = out else { break };
                assert_eq!(out.dest, Destination::Multicast);
                assert_eq!(out.port == UdpPort::Event, out.msg_type.is_event());
                if out.want_tx_timestamp {
                    if let Node::Port(p) = &mut self.hosts[i].node {
                        p.on_tx_timestamp(out.seq_id, out.msg_type, now);
                    }
                }
                for to in 0..self.hosts.len() {
                    if to == i && !self.loopback {
                        continue;
                    }
                    let delay = if to == i {
                        10 * US
                    } else {
                        (self.path_ns as i64 + self.rand_jitter()) as u64
                    };
                    self.in_flight.push(InFlight {
                        arrive_true: t + delay,
                        to,
                        port: out.port,
                        src: self.hosts[i].ip,
                        bytes: out.bytes.clone(),
                    });
                }
            }
        }
    }

    fn run_for(&mut self, dur: u64, mut each_ms: impl FnMut(&Sim)) {
        let end = self.t + dur;
        while self.t < end {
            self.step();
            each_ms(self);
        }
    }
}

fn config(id: ClockIdentity, mode: PtpMode, realtime_offset_ns: i64) -> PtpConfig {
    let mut c = PtpConfig::new(id, realtime_offset_ns);
    c.mode = mode;
    c
}

/// Leader (mode leader) and follower (mode auto, host clock +100 ppm),
/// 250 us path, ±20 us jitter: lock within 20 s, then stay within 50 us.
#[test]
fn ptp_follower_locks_and_tracks_leader() {
    for seed in SEEDS {
        follower_locks_and_tracks_leader_seed(seed);
    }
}

/// RNG seeds for the jittered scenarios (each is a full independent run).
const SEEDS: [u64; 4] = [0x9E37_79B9_7F4A_7C15, 1, 0xDEAD_BEEF, 0x1234_5678_9ABC_DEF0];

fn follower_locks_and_tracks_leader_seed(seed: u64) {
    let mut sim = Sim::new(250 * US, 20 * US);
    sim.rng = seed;
    let leader_host0 = 1_000 * S;
    let follower_host0 = 77 * S;
    let leader = PtpPort::new(
        config(cid(1), PtpMode::Leader, REALTIME_BASE - leader_host0 as i64),
        leader_host0,
    );
    // Follower's wall clock is 300 ms off (bad NTP): it must step once.
    let follower = PtpPort::new(
        config(
            cid(2),
            PtpMode::Auto,
            REALTIME_BASE + 300 * MS as i64 - follower_host0 as i64,
        ),
        follower_host0,
    );
    let l = sim.add(Node::Port(Box::new(leader)), 0.0, leader_host0);
    let f = sim.add(Node::Port(Box::new(follower)), 100.0, follower_host0);

    let mut locked_at: Option<u64> = None;
    let mut max_err_after_lock: i128 = 0;
    let mut unlock_after_lock = false;
    sim.run_for(60 * S, |sim| {
        let fm = sim.port(f).time_map();
        if fm.locked && locked_at.is_none() {
            locked_at = Some(sim.t);
        }
        if locked_at.is_some() {
            if !fm.locked {
                unlock_after_lock = true;
            }
            let err = sim.ptp_now(f) - sim.ptp_now(l);
            max_err_after_lock = max_err_after_lock.max(err.abs());
        }
    });

    let locked_at = locked_at.expect("follower never locked");
    assert!(locked_at <= 20 * S, "locked after {} ms", locked_at / MS);
    assert!(!unlock_after_lock, "lost lock");
    assert!(
        max_err_after_lock < 50_000,
        "max error after lock {max_err_after_lock} ns"
    );
    eprintln!(
        "seed {seed:#x}: locked after {} ms, max |error| after lock {} ns",
        locked_at / MS,
        max_err_after_lock
    );

    let fp = sim.port(f);
    let fm = fp.time_map();
    assert_eq!(fm.role, PtpRole::Follower);
    assert_eq!(fm.gm_identity, cid(1));
    assert_eq!(
        fp.parent_port_identity(),
        Some(PortIdentity::new(cid(1), 1))
    );
    assert_eq!(fp.master_ip(), Some(Ipv4Addr::new(192, 168, 1, 10)));
    assert!(
        (fm.mean_path_delay_ns - 250_000).abs() < 20_000,
        "delay {}",
        fm.mean_path_delay_ns
    );
    assert!(fm.offset_ns.abs() < 50_000);
    // Rate: follower host runs 100 ppm fast, so PTP/host ≈ 1/(1+1e-4). The
    // instantaneous ratio carries the proportional term, so check the
    // average over 10 s instead.
    assert!((fm.freq_ratio - 1.0).abs() <= 500e-6);
    let (h0, p0) = (sim.host_ns(f, sim.t), sim.ptp_now(f));
    sim.run_for(30 * S, |_| {});
    let (h1, p1) = (sim.host_ns(f, sim.t), sim.ptp_now(f));
    let avg = (p1 - p0) as f64 / (h1 - h0) as f64;
    let expect = 1.0 / (1.0 + 100e-6);
    assert!((avg - expect).abs() < 5e-6, "average ratio {avg}");
    let fp = sim.port(f);
    let fm = fp.time_map();
    assert_eq!(fm.epoch, 1, "exactly one initial step");
    assert!(fp.stats().delay_samples > 100);
    assert!(
        fp.stats().rx_own > 0,
        "loopback of own Delay_Req is filtered"
    );
    // The leader is unaffected and reports itself.
    let lm = sim.port(l).time_map();
    assert_eq!(lm.role, PtpRole::Leader);
    assert!(lm.locked);
    assert_eq!(lm.epoch, 0);
    assert_eq!(lm.freq_ratio, 1.0);
}

/// Path delay noise with random Delay_Req timing: a request can follow its
/// Sync by up to 2.5 sync intervals, and the host interval between them is
/// turned into master time with the master's rate. With the servo's
/// output instead (its phase correction, tens of ppm), every sample was off
/// by (servo rate − master rate) × (h3 − h2) / 2: the path delay was about
/// 40 % noisier than with one request per Sync (alpha.5), and the clock
/// tracked the leader about 5 % worse. Same setup as
/// `ptp_follower_locks_and_tracks_leader`, its 4 seeds, 120 s after 40 s
/// of settling, sampled every 10 ms.
#[test]
fn ptp_path_delay_noise_with_random_delay_req() {
    let (mut del, mut err) = (Vec::new(), Vec::new());
    for seed in SEEDS {
        let mut sim = Sim::new(250 * US, 20 * US);
        sim.rng = seed;
        let leader_host0 = 1_000 * S;
        let follower_host0 = 77 * S;
        let leader = PtpPort::new(
            config(cid(1), PtpMode::Leader, REALTIME_BASE - leader_host0 as i64),
            leader_host0,
        );
        let follower = PtpPort::new(
            config(cid(2), PtpMode::Auto, REALTIME_BASE - follower_host0 as i64),
            follower_host0,
        );
        let l = sim.add(Node::Port(Box::new(leader)), 0.0, leader_host0);
        let f = sim.add(Node::Port(Box::new(follower)), 100.0, follower_host0);
        sim.run_for(40 * S, |_| {});
        let mut k = 0u64;
        sim.run_for(120 * S, |sim| {
            k += 1;
            if k % 10 == 0 {
                del.push(sim.port(f).time_map().mean_path_delay_ns as f64);
                err.push((sim.ptp_now(f) - sim.ptp_now(l)) as f64);
            }
        });
    }
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
    let sd = |v: &[f64]| {
        let m = mean(v);
        (v.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / v.len() as f64).sqrt()
    };
    let rms = |v: &[f64]| (v.iter().map(|x| x * x).sum::<f64>() / v.len() as f64).sqrt();
    let (dm, dsd, erms) = (mean(&del), sd(&del), rms(&err));
    eprintln!("path delay mean {dm:.0} ns, sd {dsd:.0} ns; clock error rms {erms:.0} ns");
    // The true one-way delay is 250 us; the jitter (±20 us uniform, sd
    // 11.5 us per packet) is averaged by the median of 5.
    assert!(
        (dm - 250_000.0).abs() < 2_000.0,
        "path delay mean {dm:.0} ns"
    );
    // alpha.5 (a request right after each Sync): about 4.6 us. Scaled by
    // the servo's output: about 6.4 us.
    assert!(dsd < 5_500.0, "path delay sd {dsd:.0} ns");
    assert!(erms < 12_300.0, "clock error rms {erms:.0} ns");
}

/// Leader time is CLOCK_REALTIME + 37 s, and the follower adopts it.
#[test]
fn ptp_follower_adopts_leader_tai_time() {
    let mut sim = Sim::new(100 * US, 0);
    let leader = PtpPort::new(config(cid(1), PtpMode::Leader, REALTIME_BASE), 0);
    let follower = PtpPort::new(config(cid(2), PtpMode::Follower, 0), 0);
    let l = sim.add(Node::Port(Box::new(leader)), 0.0, 0);
    let f = sim.add(Node::Port(Box::new(follower)), -30.0, 0);
    sim.run_for(15 * S, |_| {});
    let tai_now = REALTIME_BASE as i128 + 37 * S as i128 + sim.t as i128;
    assert_eq!(sim.ptp_now(l), tai_now);
    assert!((sim.ptp_now(f) - tai_now).abs() < 5_000);
    assert!(sim.port(f).time_map().locked);
}

/// A Dante-like GM (priority1 128) beats EtherAudio's defaults: an auto-mode
/// EtherAudio that is leading steps down and follows it.
#[test]
fn ptp_auto_leader_steps_down_for_better_master() {
    let mut sim = Sim::new(200 * US, 20 * US);
    let ea = PtpPort::new(config(cid(9), PtpMode::Auto, REALTIME_BASE), 0);
    let e = sim.add(Node::Port(Box::new(ea)), 40.0, 0);
    sim.run_for(9 * S, |_| {});
    assert_eq!(
        sim.port(e).role(),
        PtpRole::Leader,
        "alone in auto mode → leader after 8 s"
    );
    assert!(sim.port(e).stats().tx_sync > 0);

    // A better grandmaster appears (worse identity, but priority1 128).
    let gm_offset = REALTIME_BASE as i128 + 37 * S as i128 + 2 * MS as i128;
    let gm = FakeGm::new(cid(200), 128, gm_offset, 9 * S);
    let g = sim.add(Node::Fake(gm), 0.0, 0);
    let mut follower_at = None;
    let mut locked_at = None;
    sim.run_for(20 * S, |sim| {
        let p = sim.port(e);
        if p.role() == PtpRole::Follower && follower_at.is_none() {
            follower_at = Some(sim.t);
        }
        if p.time_map().locked && p.role() == PtpRole::Follower && locked_at.is_none() {
            locked_at = Some(sim.t);
        }
    });
    let follower_at = follower_at.expect("never stepped down");
    assert!(
        follower_at <= 9 * S + 2 * S,
        "stepped down at {} ms",
        follower_at / MS
    );
    assert!(locked_at.expect("never locked") <= 9 * S + 20 * S);
    let p = sim.port(e);
    assert_eq!(p.time_map().gm_identity, cid(200));
    assert!((sim.ptp_now(e) - sim.ptp_now(g)).abs() < 50_000);
    // Stopped leading.
    let tx = p.stats().tx_sync;
    sim.run_for(2 * S, |_| {});
    assert_eq!(sim.port(e).stats().tx_sync, tx);

    // GM disappears: announce timeout (3 s), then 8 s listening (the
    // minimum auto-mode listen period), then lead again with a continuous
    // clock (holdover, no step).
    let epoch = sim.port(e).epoch();
    sim.hosts[g].online = false;
    let mut listening_seen = false;
    let mut prev = sim.ptp_now(e);
    sim.run_for(13 * S, |sim| {
        let p = sim.port(e);
        listening_seen |= p.role() == PtpRole::Listening;
        let now = sim.ptp_now(e);
        assert!((now - prev - MS as i128).abs() < 10_000, "clock jumped");
        prev = now;
    });
    // Remove the GM's leftover packets' influence: it is offline.
    let p = sim.port(e);
    assert!(listening_seen);
    assert_eq!(p.role(), PtpRole::Leader);
    assert_eq!(p.epoch(), epoch);
    assert_eq!(p.time_map().gm_identity, cid(9));
}

/// Two EtherAudio Macs in auto mode end up with exactly one leader: the one
/// with the lower clock identity (all other attributes equal).
#[test]
fn ptp_two_auto_nodes_elect_one_leader() {
    let mut sim = Sim::new(150 * US, 20 * US);
    let a = PtpPort::new(config(cid(5), PtpMode::Auto, REALTIME_BASE), 0);
    let b = PtpPort::new(
        config(cid(3), PtpMode::Auto, REALTIME_BASE + 40 * MS as i64),
        0,
    );
    let a = sim.add(Node::Port(Box::new(a)), -50.0, 0);
    let b = sim.add(Node::Port(Box::new(b)), 50.0, 0);
    sim.run_for(30 * S, |_| {});
    assert_eq!(sim.port(b).role(), PtpRole::Leader);
    assert_eq!(sim.port(a).role(), PtpRole::Follower);
    assert!(sim.port(a).time_map().locked);
    assert_eq!(sim.port(a).time_map().gm_identity, cid(3));
    assert!((sim.ptp_now(a) - sim.ptp_now(b)).abs() < 50_000);
}

/// Follower-mode node follows even a worse master; leader-mode node never
/// follows even a better one.
#[test]
fn ptp_mode_follower_and_leader_overrides() {
    let mut sim = Sim::new(100 * US, 10 * US);
    let weak = PtpPort::new(config(cid(1), PtpMode::Leader, REALTIME_BASE), 0);
    let mut c = config(cid(2), PtpMode::Follower, REALTIME_BASE);
    c.priority1 = 1;
    let strong_follower = PtpPort::new(c, 0);
    let w = sim.add(Node::Port(Box::new(weak)), 0.0, 0);
    let s = sim.add(Node::Port(Box::new(strong_follower)), 10.0, 0);
    let mut cw = config(cid(3), PtpMode::Leader, REALTIME_BASE);
    cw.priority1 = 255;
    let forced = sim.add(Node::Port(Box::new(PtpPort::new(cw, 0))), 0.0, 0);
    sim.run_for(15 * S, |_| {});
    assert_eq!(sim.port(w).role(), PtpRole::Leader);
    assert_eq!(sim.port(forced).role(), PtpRole::Leader);
    assert_eq!(sim.port(s).role(), PtpRole::Follower);
    // The follower picks the better of the two leaders (cid 1 beats cid 3 on priority1).
    assert_eq!(sim.port(s).time_map().gm_identity, cid(1));
    assert!(
        !sim.port(w).foreign_masters().is_empty(),
        "leader still tracks foreign masters"
    );
}

/// A grandmaster time jump > 1 ms steps the follower: epoch increments,
/// lock is lost, then re-acquired at the new time.
#[test]
fn ptp_master_time_step_increments_epoch() {
    let mut sim = Sim::new(300 * US, 20 * US);
    let gm_offset = REALTIME_BASE as i128 + 37 * S as i128;
    let g = sim.add(Node::Fake(FakeGm::new(cid(7), 128, gm_offset, 0)), 0.0, 0);
    let f = sim.add(
        Node::Port(Box::new(PtpPort::new(
            config(cid(8), PtpMode::Auto, REALTIME_BASE),
            0,
        ))),
        -80.0,
        0,
    );
    sim.run_for(20 * S, |_| {});
    let m = sim.port(f).time_map();
    assert!(m.locked);
    let epoch0 = m.epoch;
    assert!((sim.ptp_now(f) - sim.ptp_now(g)).abs() < 50_000);

    // Small jump (200 us): slewed, no step, lock kept.
    if let Node::Fake(gm) = &mut sim.hosts[g].node {
        gm.offset_ns += 200 * US as i128;
    }
    sim.run_for(5 * S, |_| {});
    let m = sim.port(f).time_map();
    assert_eq!(m.epoch, epoch0);
    assert!(m.locked);
    assert!((sim.ptp_now(f) - sim.ptp_now(g)).abs() < 50_000);

    // Large jump (+5 ms): step.
    if let Node::Fake(gm) = &mut sim.hosts[g].node {
        gm.offset_ns += 5 * MS as i128;
    }
    let mut saw_unlock = false;
    sim.run_for(15 * S, |sim| saw_unlock |= !sim.port(f).time_map().locked);
    let m = sim.port(f).time_map();
    assert!(saw_unlock);
    assert_eq!(m.epoch, epoch0 + 1);
    assert!(m.locked);
    assert!((sim.ptp_now(f) - sim.ptp_now(g)).abs() < 50_000);
}

/// A master that syncs at 16/s and asks for 8 Delay_Req per second (L −3)
/// gets 8 per second on average, drawn at random (1588-2008 9.5.11.2), not
/// one per Sync, and never more than 16 in any second. The count in 10 s is
/// random: 80 expected, standard deviation about 5.
#[test]
fn ptp_delay_req_rate_limited() {
    let mut sim = Sim::new(100 * US, 0);
    let mut c = config(cid(1), PtpMode::Leader, REALTIME_BASE);
    c.log_sync_interval = -4; // 62.5 ms
    let l = sim.add(Node::Port(Box::new(PtpPort::new(c, 0))), 0.0, 0);
    let f = sim.add(
        Node::Port(Box::new(PtpPort::new(
            config(cid(2), PtpMode::Follower, 0),
            0,
        ))),
        0.0,
        0,
    );
    sim.run_for(5 * S, |_| {});
    let before = sim.port(f).stats().tx_delay_req;
    let syncs_before = sim.port(f).stats().sync_samples;
    let mut sent_at: Vec<u64> = Vec::new();
    let mut last = before;
    sim.run_for(10 * S, |sim| {
        let n = sim.port(f).stats().tx_delay_req;
        if n > last {
            for _ in last..n {
                sent_at.push(sim.t);
            }
            last = n;
        }
    });
    let n = sim.port(f).stats().tx_delay_req - before;
    let syncs = sim.port(f).stats().sync_samples - syncs_before;
    assert!(syncs >= 155, "syncs {syncs}");
    assert!((62..=98).contains(&n), "{n} delay requests in 10 s");
    for (i, &t) in sent_at.iter().enumerate() {
        let in_last_second = sent_at[..=i].iter().filter(|&&u| t - u < S).count();
        assert!(in_last_second <= 16, "{in_last_second} Delay_Req in 1 s");
    }
    assert!(sim.port(l).stats().tx_delay_resp >= n);
    assert!(sim.port(f).time_map().locked);
}

/// Changing priority1 at runtime makes a following auto node take over.
#[test]
fn ptp_runtime_priority_change_takes_over() {
    let mut sim = Sim::new(100 * US, 10 * US);
    let a = sim.add(
        Node::Port(Box::new(PtpPort::new(
            config(cid(1), PtpMode::Auto, REALTIME_BASE),
            0,
        ))),
        0.0,
        0,
    );
    let b = sim.add(
        Node::Port(Box::new(PtpPort::new(
            config(cid(2), PtpMode::Auto, REALTIME_BASE),
            0,
        ))),
        20.0,
        0,
    );
    sim.run_for(15 * S, |_| {});
    assert_eq!(sim.port(a).role(), PtpRole::Leader);
    assert_eq!(sim.port(b).role(), PtpRole::Follower);
    let now_b = sim.host_ns(b, sim.t);
    let mut cfg = sim.port(b).config().clone();
    cfg.priority1 = 100;
    sim.port_mut(b).set_config(cfg, now_b);
    assert_eq!(sim.port(b).role(), PtpRole::Leader);
    sim.run_for(10 * S, |_| {});
    assert_eq!(sim.port(b).role(), PtpRole::Leader);
    assert_eq!(sim.port(a).role(), PtpRole::Follower);
    assert!(sim.port(a).time_map().locked);
    assert!((sim.ptp_now(a) - sim.ptp_now(b)).abs() < 50_000);
}

// ------------------------------------------------------------------------
// Following a Dante-like leader that does not (or only partly) answer
// Delay_Req (diagnosis fix plan items 1 and 4, SPEC 6).

/// A FakeGm (priority1 100) on a host running `gm_ppm` fast, and an
/// auto-mode EtherAudio follower on a nominal host. Returns (sim, gm, follower).
fn dante_like(
    gm_ppm: f64,
    jitter_ns: u64,
    seed: u64,
    setup: impl FnOnce(&mut FakeGm),
) -> (Sim, usize, usize) {
    let mut sim = Sim::new(250 * US, jitter_ns);
    sim.rng = seed;
    let gm_offset = REALTIME_BASE as i128 + 37 * S as i128 + 3 * MS as i128;
    let mut gm = FakeGm::new(cid(100), 100, gm_offset, 0);
    gm.two_step = true;
    setup(&mut gm);
    let g = sim.add(Node::Fake(gm), gm_ppm, 0);
    let f = sim.add(
        Node::Port(Box::new(PtpPort::new(
            config(cid(1), PtpMode::Auto, REALTIME_BASE),
            0,
        ))),
        0.0,
        0,
    );
    (sim, g, f)
}

/// Average rate of the follower's PTP clock against the leader's over
/// `dur`, minus 1.
fn relative_rate(sim: &mut Sim, f: usize, g: usize, dur: u64) -> f64 {
    let (f0, g0) = (sim.ptp_now(f), sim.ptp_now(g));
    sim.run_for(dur, |_| {});
    let (f1, g1) = (sim.ptp_now(f), sim.ptp_now(g));
    (f1 - f0) as f64 / (g1 - g0) as f64 - 1.0
}

/// Fix 1: a leader at +10 ppm that never answers Delay_Req. Before the fix
/// the follower never ran its servo: it stepped 1 ms about every 100 s and
/// never locked. Now it locks within a few seconds, follows the rate within
/// 1 ppm and never steps again over 10 minutes.
#[test]
fn ptp_follows_leader_without_delay_resp() {
    let (mut sim, g, f) = dante_like(10.0, 20 * US, 7, |gm| gm.answer = Answer::None);
    let mut locked_at = None;
    sim.run_for(15 * S, |sim| {
        if locked_at.is_none() && sim.port(f).time_map().locked {
            locked_at = Some(sim.t);
        }
    });
    let locked_at = locked_at.expect("never locked without Delay_Resp");
    assert!(locked_at <= 10 * S, "locked after {} ms", locked_at / MS);
    let epoch = sim.port(f).epoch();
    let steps = sim.port(f).stats().steps;
    assert!(steps <= 1, "{steps} steps while acquiring");
    let mut unlocked = false;
    sim.run_for(10 * 60 * S, |sim| {
        unlocked |= !sim.port(f).time_map().locked
    });
    let p = sim.port(f);
    assert!(!unlocked, "lost lock");
    assert_eq!(p.epoch(), epoch, "stepped while following");
    assert_eq!(p.stats().steps, steps);
    assert_eq!(p.stats().delay_samples, 0);
    assert!(p.delay_missing(), "missing delay measurement is reported");
    assert_eq!(p.time_map().mean_path_delay_ns, 0);
    // About one Delay_Req per second: the master's interval is never
    // learned, so the interval is drawn from 0..2 s (mean 1 s; the count
    // in 615 s has a standard deviation of about 14).
    let n = p.stats().tx_delay_req;
    assert!((570..=660).contains(&n), "{n} Delay_Req in 615 s");
    // Phase is off by the one-way delay (250 us), not more.
    let err = sim.ptp_now(f) - sim.ptp_now(g);
    assert!((err + 250_000).abs() < 50_000, "phase error {err} ns");
    let rate = relative_rate(&mut sim, f, g, 60 * S);
    assert!(rate.abs() < 1e-6, "rate error {:.3} ppm", rate * 1e6);
    // The reported rate is the long-window average: +10 ppm within 1 ppm.
    let ppm = sim.port(f).freq_ppm();
    assert!((ppm - 10.0).abs() < 1.0, "freq_ppm {ppm}");
}

/// Fix 1: Delay_Resp 200 ms late (after the next Delay_Req would have gone
/// out at 8/s) still matches its Delay_Req and gives the path delay.
#[test]
fn ptp_delayed_delay_resp_learns_path_delay() {
    let (mut sim, g, f) = dante_like(-25.0, 20 * US, 3, |gm| gm.resp_delay_ns = 200 * MS);
    sim.run_for(40 * S, |_| {});
    let p = sim.port(f);
    let m = p.time_map();
    assert!(m.locked);
    assert!(p.stats().delay_samples > 20, "{:?}", p.stats());
    assert_eq!(p.stats().unmatched_delay_resp, 0);
    assert!(!p.delay_missing());
    assert!(
        (m.mean_path_delay_ns - 250_000).abs() < 30_000,
        "delay {}",
        m.mean_path_delay_ns
    );
    assert!((sim.ptp_now(f) - sim.ptp_now(g)).abs() < 50_000);
}

/// Fix 1: a leader that answers only one Delay_Req in eight. Lock comes
/// from the Syncs; the path delay is learned from the answers it gives.
#[test]
fn ptp_one_in_eight_delay_resp_locks() {
    let (mut sim, g, f) = dante_like(15.0, 20 * US, 11, |gm| gm.answer = Answer::OneIn(8));
    let mut locked_at = None;
    sim.run_for(60 * S, |sim| {
        if locked_at.is_none() && sim.port(f).time_map().locked {
            locked_at = Some(sim.t);
        }
    });
    assert!(locked_at.expect("never locked") <= 10 * S);
    let p = sim.port(f);
    assert!(p.time_map().locked);
    assert!(p.stats().delay_samples >= 3, "{:?}", p.stats());
    assert!(p.stats().steps <= 1);
    assert!(
        (p.time_map().mean_path_delay_ns - 250_000).abs() < 30_000,
        "delay {}",
        p.time_map().mean_path_delay_ns
    );
    assert!((sim.ptp_now(f) - sim.ptp_now(g)).abs() < 50_000);
}

/// Answers later than the matching table keeps a Delay_Req (8 s) are
/// counted as unmatched; the follower still follows the rate.
#[test]
fn ptp_very_late_delay_resp_counted_unmatched() {
    let (mut sim, _g, f) = dante_like(5.0, 0, 1, |gm| gm.resp_delay_ns = 9 * S);
    sim.run_for(30 * S, |_| {});
    let p = sim.port(f);
    assert!(p.stats().unmatched_delay_resp >= 15, "{:?}", p.stats());
    assert_eq!(p.stats().delay_samples, 0);
    assert!(p.delay_missing());
    assert!(p.time_map().locked);
}

/// Before the master's logMinDelayReqInterval is known (it sends 0x7F),
/// Delay_Reqs go out one per second on average (intervals drawn from
/// 0..2 s; in 600 s, 600 expected with a standard deviation of about 14).
#[test]
fn ptp_delay_req_one_per_second_until_interval_learned() {
    let (mut sim, _g, f) = dante_like(0.0, 0, 1, |gm| gm.resp_log_interval = 0x7F);
    sim.run_for(5 * S, |_| {});
    let before = sim.port(f).stats().tx_delay_req;
    sim.run_for(600 * S, |_| {});
    let p = sim.port(f);
    let n = p.stats().tx_delay_req - before;
    assert!((550..=650).contains(&n), "{n} Delay_Req in 600 s");
    assert!(p.stats().delay_samples >= n - 2);
    assert!(p.time_map().locked);
}

/// Audit F1 (1588-2008 9.5.11.2): two followers of one leader do not send
/// their Delay_Reqs together right after every Sync. Before, each sent one
/// in the millisecond it processed a Sync, so both hit the leader in the
/// same millisecond, 8 times a second.
#[test]
fn ptp_two_followers_do_not_send_delay_req_together() {
    let mut sim = Sim::new(100 * US, 0);
    let l = sim.add(
        Node::Port(Box::new(PtpPort::new(
            config(cid(1), PtpMode::Leader, REALTIME_BASE),
            0,
        ))),
        0.0,
        0,
    );
    let f: Vec<usize> = [cid(2), cid(3)]
        .into_iter()
        .map(|id| {
            sim.add(
                Node::Port(Box::new(PtpPort::new(config(id, PtpMode::Follower, 0), 0))),
                0.0,
                0,
            )
        })
        .collect();
    sim.run_for(5 * S, |_| {});
    // Per follower: the ms of each Delay_Req, and its ms after the
    // leader's latest Sync.
    let mut sent: [Vec<u64>; 2] = [Vec::new(), Vec::new()];
    let mut after_sync: Vec<u64> = Vec::new();
    let mut last_sync_ms = 0;
    let mut counts = [0u64; 2];
    let mut syncs = sim.port(l).stats().tx_sync;
    for (k, &i) in f.iter().enumerate() {
        counts[k] = sim.port(i).stats().tx_delay_req;
    }
    sim.run_for(60 * S, |sim| {
        let n = sim.port(l).stats().tx_sync;
        if n > syncs {
            syncs = n;
            last_sync_ms = sim.t / MS;
        }
        for (k, &i) in f.iter().enumerate() {
            let n = sim.port(i).stats().tx_delay_req;
            if n > counts[k] {
                counts[k] = n;
                sent[k].push(sim.t / MS);
                after_sync.push(sim.t / MS - last_sync_ms);
            }
        }
    });
    let total = sent[0].len() + sent[1].len();
    assert!(
        sent.iter().all(|v| (380..=580).contains(&v.len())),
        "{} and {}",
        sent[0].len(),
        sent[1].len()
    );
    let together = sent[0].iter().filter(|ms| sent[1].contains(ms)).count();
    assert!(
        together * 20 < sent[0].len(),
        "{together} of {} in the same millisecond",
        sent[0].len()
    );
    // Spread over the 125 ms sync interval, not bunched right after Syncs.
    let right_after = after_sync.iter().filter(|&&d| d <= 2).count();
    assert!(
        right_after * 10 < total,
        "{right_after} of {total} within 2 ms of a Sync"
    );
    for i in f {
        assert!(sim.port(i).time_map().locked);
        assert!(sim.port(i).stats().delay_samples > 300);
    }
}

/// Fix 4: lock to a +40 ppm leader with ±50 us jitter, then lose it. The
/// clock holds over at the long-window average rate: under 5 ppm
/// (0.5 ms per 100 s) of drift, where the servo's last instantaneous output
/// could be hundreds of ppm off.
#[test]
fn ptp_holdover_after_leader_loss() {
    for seed in SEEDS {
        let (mut sim, g, f) = dante_like(40.0, 50 * US, seed, |_| {});
        sim.run_for(120 * S, |_| {});
        assert!(sim.port(f).time_map().locked, "seed {seed:#x}");
        let err0 = sim.ptp_now(f) - sim.ptp_now(g);
        sim.hosts[g].online = false;
        let mut sync_lost_seen = false;
        let mut holdover_seen = false;
        sim.run_for(100 * S, |sim| {
            sync_lost_seen |= sim.port(f).sync_lost();
            holdover_seen |= sim.port(f).in_holdover();
        });
        let drift = (sim.ptp_now(f) - sim.ptp_now(g)) - err0;
        eprintln!("seed {seed:#x}: holdover drift {drift} ns over 100 s");
        assert!(sync_lost_seen && holdover_seen, "seed {seed:#x}");
        assert!(
            drift.abs() < 500_000,
            "seed {seed:#x}: drift {drift} ns over 100 s"
        );
    }
}

/// Review fix: holdover shortly after the first lock, before the locked
/// average covers 10 s. The leader is cut 3 s after lock; the clock must
/// hold the master's rate (fitted from the Sync samples) within 5 ppm, not
/// the servo's last instantaneous output.
#[test]
fn ptp_holdover_right_after_lock() {
    for seed in SEEDS {
        let (mut sim, g, f) = dante_like(40.0, 50 * US, seed, |_| {});
        let mut locked_at = None;
        while locked_at.is_none() && sim.t < 60 * S {
            sim.run_for(100 * MS, |_| {});
            if sim.port(f).time_map().locked {
                locked_at = Some(sim.t);
            }
        }
        assert!(locked_at.is_some(), "seed {seed:#x}: never locked");
        sim.run_for(3 * S, |_| {});
        let err0 = sim.ptp_now(f) - sim.ptp_now(g);
        sim.hosts[g].online = false;
        let mut holdover_seen = false;
        sim.run_for(100 * S, |sim| holdover_seen |= sim.port(f).in_holdover());
        let drift = (sim.ptp_now(f) - sim.ptp_now(g)) - err0;
        eprintln!(
            "seed {seed:#x}: locked at {} ms, holdover drift {drift} ns over 100 s",
            locked_at.unwrap() / MS
        );
        assert!(holdover_seen, "seed {seed:#x}");
        assert!(
            drift.abs() < 500_000,
            "seed {seed:#x}: drift {drift} ns over 100 s"
        );
    }
}

/// Delays the next `n` Syncs from `from` to `to` by `extra_ns` each
/// (a simulation without jitter).
fn delay_syncs(sim: &mut Sim, from: usize, to: usize, n: usize, extra_ns: u64) {
    let src = sim.hosts[from].ip;
    let mut done: Vec<Vec<u8>> = Vec::new();
    while done.len() < n {
        sim.step();
        // Sent in this step (the jitter must be 0).
        let fresh = sim.t + sim.path_ns;
        for p in sim.in_flight.iter_mut() {
            if p.to == to
                && p.src == src
                && p.port == UdpPort::Event
                && p.arrive_true == fresh
                && !done.contains(&p.bytes)
            {
                p.arrive_true += extra_ns;
                done.push(p.bytes.clone());
            }
        }
    }
}

/// Outlier samples (SPEC 6, 7.9): a single late Sync is ignored and
/// counted in `outliers_ignored`, which the network check shows per hour;
/// three in a row step the clock and are not counted as ignored.
#[test]
fn ptp_outliers_are_counted() {
    let (mut sim, g, f) = dante_like(0.0, 0, 1, |gm| gm.two_step = false);
    sim.run_for(30 * S, |_| {});
    assert!(sim.port(f).time_map().locked);
    let steps = sim.port(f).stats().steps;
    assert_eq!(sim.port(f).stats().outliers_ignored, 0);
    delay_syncs(&mut sim, g, f, 1, 5 * MS);
    sim.run_for(2 * S, |_| {});
    let p = sim.port(f).stats();
    assert_eq!((p.outliers_ignored, p.steps), (1, steps), "{p:?}");
    delay_syncs(&mut sim, g, f, 3, 5 * MS);
    sim.run_for(2 * S, |_| {});
    // The clock steps (and steps back once the Syncs are on time again,
    // also after three samples); none of those samples count as ignored.
    let p = sim.port(f).stats();
    assert_eq!(p.outliers_ignored, 1, "{p:?}");
    assert!(p.steps > steps, "{p:?}");
}

/// The newest Announce node `i` has put on the wire, if any.
fn last_announce_from(sim: &Sim, i: usize) -> Option<Message> {
    let ip = sim.hosts[i].ip;
    sim.in_flight
        .iter()
        .filter(|p| p.src == ip && p.to == i)
        .filter_map(|p| Message::parse(&p.bytes).ok().flatten())
        .rfind(|m| m.message_type() == MessageType::Announce)
}

/// 1588 audit F2 (timescale continuity). A node that free-runs from the
/// start leads on TAI: PTP timescale, currentUtcOffset 37 valid. A node
/// that followed a grandmaster on the ARB timescale (time about 1000 s,
/// no UTC offset) and then lost it keeps that master's time without a
/// step, so as leader it must not claim the PTP timescale, a valid UTC
/// offset or traceability.
#[test]
fn ptp_timescale_continuity_after_arb_master() {
    // Free-run from the start.
    let mut sim = Sim::new(250 * US, 0);
    let f = sim.add(
        Node::Port(Box::new(PtpPort::new(
            config(cid(1), PtpMode::Auto, REALTIME_BASE),
            0,
        ))),
        0.0,
        0,
    );
    let mut seen = None;
    sim.run_for(10 * S, |sim| {
        seen = seen.take().or(last_announce_from(sim, f))
    });
    let m = seen.expect("a lone auto node leads after 8 s");
    assert_eq!(m.header.flags, Flags(0x000C));
    let Body::Announce(a) = m.body else { panic!() };
    assert_eq!(a.current_utc_offset, 37);

    // Follow an ARB grandmaster, lose it, lead.
    let mut sim = Sim::new(250 * US, 5 * US);
    let mut gm = FakeGm::new(cid(100), 100, 1_000 * S as i128, 0);
    gm.announce_flags = Flags(Flags::TIME_TRACEABLE | Flags::FREQUENCY_TRACEABLE);
    gm.utc_offset = 0;
    let g = sim.add(Node::Fake(gm), 0.0, 0);
    let f = sim.add(
        Node::Port(Box::new(PtpPort::new(
            config(cid(1), PtpMode::Auto, REALTIME_BASE),
            0,
        ))),
        0.0,
        0,
    );
    sim.run_for(20 * S, |_| {});
    assert_eq!(sim.port(f).role(), PtpRole::Follower);
    assert!(sim.port(f).time_map().locked);
    let before = sim.ptp_now(f) - sim.ptp_now(g);
    sim.hosts[g].online = false;
    let mut seen = None;
    sim.run_for(20 * S, |sim| {
        if let Some(m) = last_announce_from(sim, f) {
            seen = Some(m);
        }
    });
    assert_eq!(sim.port(f).role(), PtpRole::Leader);
    let m = seen.expect("the follower took over");
    assert_eq!(
        m.header.flags,
        Flags(0),
        "no ptpTimescale, currentUtcOffsetValid, timeTraceable or frequencyTraceable"
    );
    let Body::Announce(a) = m.body else { panic!() };
    assert_eq!(a.current_utc_offset, 0);
    let tp = sim.port(f).time_properties();
    assert!(!tp.ptp_timescale && !tp.current_utc_offset_valid && !tp.time_traceable);
    // Its time is still the ARB master's (within holdover drift), not TAI.
    let after = sim.ptp_now(f) - sim.ptp_now(g);
    assert!(
        (after - before).abs() < 1_000_000,
        "drifted {} ns from the master's time",
        after - before
    );
    assert_eq!(
        sim.port(f).epoch(),
        1,
        "one step onto the master, none back"
    );
}
