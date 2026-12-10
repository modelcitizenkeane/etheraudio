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
            h.flags = Flags::default()
                .with(Flags::CURRENT_UTC_OFFSET_VALID)
                .with(Flags::PTP_TIMESCALE);
            self.seq_announce = self.seq_announce.wrapping_add(1);
            let a = Announce {
                origin_timestamp: PtpTime::from_ns_saturating(self.time(now)),
                current_utc_offset: 37,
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
            let mut h = Header::new(MessageType::DelayResp, 0, self.id, m.header.sequence_id, -3);
            // receive - correction = exact receive time.
            h.correction = Correction(m.header.correction.0 + Correction::from_ns(500).0);
            let t = PtpTime::from_ns_saturating(self.time(rx) + 500);
            self.push(
                UdpPort::General,
                Message {
                    header: h,
                    body: Body::DelayResp {
                        receive_timestamp: t,
                        requesting_port_identity: m.header.source_port_identity,
                    },
                },
            );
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

/// The follower never sends more than 8 Delay_Req per second, even if the
/// master syncs at 16/s.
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
    sim.run_for(10 * S, |_| {});
    let n = sim.port(f).stats().tx_delay_req - before;
    let syncs = sim.port(f).stats().sync_samples - syncs_before;
    assert!(syncs >= 155, "syncs {syncs}");
    assert!((70..=80).contains(&n), "{n} delay requests in 10 s");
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
