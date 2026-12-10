// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The engine media clock (SPEC 3.1) and the PTP thread (SPEC 6, 7).
//!
//! [`MediaClock`] turns the PTP time map (host ns → PTP ns, from
//! `ea_core::ptp::PtpPort` or the free-run formula) into the shared memory
//! clock anchor. The PTP servo's instantaneous rate is noisy (it is
//! re-anchored at every Sync), so the published anchor is a smoothed
//! follower of the PTP map: each update low-pass filters the rate and adds
//! a phase correction that removes the remaining error over ~1 s. Each new
//! anchor agrees with the previous mapping at the current instant within
//! well under 1 µs. Errors above 1 ms step the anchor and increment
//! `clock_epoch`.

use std::net::{Ipv4Addr, SocketAddrV4};
use std::os::fd::AsRawFd;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use ea_core::clock::{ClockAnchor, NOMINAL_NS_PER_SAMPLE, SAMPLE_RATE, STEP_THRESHOLD_NS};
use ea_core::hostclock;
use ea_core::ptp::{
    ClockIdentity, Destination, PtpConfig, PtpMode, PtpPort, PtpRole, TimeMap, UdpPort,
    PTP_EVENT_PORT, PTP_GENERAL_PORT, PTP_IP_TOS, PTP_MULTICAST_TTL, PTP_PRIMARY_MULTICAST,
    TAI_UTC_OFFSET_S,
};
use ea_core::shm::{ShmHeader, ENGINE_STATE_FREERUN, ENGINE_STATE_PTP_LOCKED};
use socket2::{SockAddr, Socket};

use crate::net;

/// Anchor publication period (SPEC 3.1 requires at least every 100 ms).
pub const PUBLISH_PERIOD_NS: u64 = 50_000_000;
/// Time constant over which phase errors are slewed out.
const PHASE_CORRECTION_NS: f64 = 1.0e9;
/// Low-pass weight for the PTP rate on each update.
const RATE_ALPHA: f64 = 0.2;
/// Total rate deviation clamp (servo ±500 ppm plus phase correction).
const MAX_RATE_DEV: f64 = 1.0e-3;

/// Free-run PTP time map: `host + realtime_offset + 37 s` (TAI), rate 1.
/// Matches what `PtpPort` reports while Listening, so enabling PTP later
/// does not step the clock.
pub fn freerun_map(now_host_ns: u64, realtime_offset_ns: i64, gm: ClockIdentity) -> TimeMap {
    let ptp =
        now_host_ns as i128 + realtime_offset_ns as i128 + TAI_UTC_OFFSET_S as i128 * 1_000_000_000;
    TimeMap {
        ref_host_ns: now_host_ns,
        ref_ptp_ns: ptp.clamp(0, u64::MAX as i128) as u64,
        freq_ratio: 1.0,
        epoch: 0,
        locked: false,
        role: PtpRole::Listening,
        gm_identity: gm,
        offset_ns: 0,
        mean_path_delay_ns: 0,
    }
}

/// Host ns per media sample for a PTP/host frequency ratio.
fn ns_per_sample_for_ratio(ratio: f64) -> f64 {
    NOMINAL_NS_PER_SAMPLE / ratio
}

/// The smoothed media clock published to shared memory.
#[derive(Clone, Debug)]
pub struct MediaClock {
    anchor: ClockAnchor,
    rate_ratio: f64,
}

/// Result of a [`MediaClock::update`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClockUpdate {
    pub anchor: ClockAnchor,
    /// The anchor stepped (epoch incremented).
    pub stepped: bool,
    /// Error of the previous mapping against PTP at this instant, ns.
    pub error_ns: f64,
}

impl MediaClock {
    /// Starts at the PTP time of `map` at `now`, epoch `epoch`.
    pub fn new(now_host_ns: u64, map: &TimeMap, epoch: u32) -> MediaClock {
        let ratio = map.freq_ratio.clamp(1.0 - MAX_RATE_DEV, 1.0 + MAX_RATE_DEV);
        MediaClock {
            anchor: ClockAnchor::from_ptp_time(
                now_host_ns,
                map.host_to_ptp(now_host_ns),
                ns_per_sample_for_ratio(ratio),
                epoch,
            ),
            rate_ratio: ratio,
        }
    }

    /// The current anchor.
    pub fn anchor(&self) -> ClockAnchor {
        self.anchor
    }

    /// Media-time error (published − PTP) at `now`, in samples, computed
    /// relative to the anchor to keep f64 precision.
    pub fn error_samples(&self, now_host_ns: u64, map: &TimeMap) -> f64 {
        let ptp = map.host_to_ptp(now_host_ns) as u128 * SAMPLE_RATE as u128;
        let q = (ptp / 1_000_000_000) as i128;
        let r = (ptp % 1_000_000_000) as f64 / 1e9;
        (self.anchor.sample as i128 - q) as f64 + self.anchor.samples_since_anchor(now_host_ns) - r
    }

    /// Re-anchors at `now` to track `map`. Steps (epoch + 1) if the error
    /// exceeds 1 ms, otherwise slews continuously.
    pub fn update(&mut self, now_host_ns: u64, map: &TimeMap) -> ClockUpdate {
        let err = self.error_samples(now_host_ns, map);
        let err_ns = err * NOMINAL_NS_PER_SAMPLE;
        let ratio_in = map.freq_ratio.clamp(1.0 - MAX_RATE_DEV, 1.0 + MAX_RATE_DEV);
        if !err.is_finite() || err_ns.abs() > STEP_THRESHOLD_NS as f64 {
            self.rate_ratio = ratio_in;
            self.anchor = ClockAnchor::from_ptp_time(
                now_host_ns,
                map.host_to_ptp(now_host_ns),
                ns_per_sample_for_ratio(ratio_in),
                self.anchor.epoch.wrapping_add(1),
            );
            return ClockUpdate {
                anchor: self.anchor,
                stepped: true,
                error_ns: err_ns,
            };
        }
        self.rate_ratio += RATE_ALPHA * (ratio_in - self.rate_ratio);
        // Media samples per host ns: base rate minus the phase correction.
        let base = self.rate_ratio * SAMPLE_RATE as f64 / 1e9;
        let nominal = SAMPLE_RATE as f64 / 1e9;
        let rate = (base - err / PHASE_CORRECTION_NS).clamp(
            nominal * (1.0 - MAX_RATE_DEV),
            nominal * (1.0 + MAX_RATE_DEV),
        );
        self.anchor = self.anchor.rebased(now_host_ns, 1.0 / rate);
        ClockUpdate {
            anchor: self.anchor,
            stepped: false,
            error_ns: err_ns,
        }
    }
}

/// Clock status for the API (`/api/v1/status` `clock`).
#[derive(Clone, Debug, PartialEq)]
pub struct ClockStatus {
    pub mode: PtpMode,
    pub ptp_enabled: bool,
    pub role: PtpRole,
    pub locked: bool,
    pub gm_identity: ClockIdentity,
    pub offset_ns: i64,
    pub mean_path_delay_ns: i64,
    /// Shared memory clock epoch.
    pub epoch: u32,
}

/// PTP settings the api thread may change at runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PtpSettings {
    pub mode: PtpMode,
    pub domain: u8,
    pub priority1: u8,
    pub priority2: u8,
}

/// The two PTP sockets (UDP 319 and 320).
pub struct PtpSockets {
    pub event: Socket,
    pub general: Socket,
}

impl PtpSockets {
    /// Binds 0.0.0.0:319 and 0.0.0.0:320, joins 224.0.1.129 on the
    /// interface, TTL 1, DSCP EF, kernel receive timestamps (SPEC 6).
    pub fn open(iface_ip: Ipv4Addr) -> std::io::Result<PtpSockets> {
        let mk = |port| {
            let s = net::multicast_socket(
                port,
                PTP_PRIMARY_MULTICAST,
                iface_ip,
                PTP_MULTICAST_TTL,
                Some(PTP_IP_TOS as u32),
            )?;
            if let Err(e) = net::enable_rx_timestamps(&s) {
                log::warn!("ptp: kernel receive timestamps unavailable on port {port}: {e}");
            }
            Ok::<_, std::io::Error>(s)
        };
        Ok(PtpSockets {
            event: mk(PTP_EVENT_PORT)?,
            general: mk(PTP_GENERAL_PORT)?,
        })
    }
}

/// State shared between the PTP thread and the rest of the engine.
pub struct ClockShared {
    pub status: Mutex<ClockStatus>,
    /// New settings for the PTP thread to apply.
    pub pending: Mutex<Option<PtpSettings>>,
}

/// Everything the PTP thread needs.
pub struct PtpThreadCtx {
    pub shared: Arc<ClockShared>,
    pub sockets: Option<PtpSockets>,
    pub base_config: PtpConfig,
    pub realtime_offset_ns: i64,
    pub clock: MediaClock,
}

fn apply_settings(cfg: &mut PtpConfig, s: &PtpSettings) {
    cfg.mode = s.mode;
    cfg.domain = s.domain;
    cfg.priority1 = s.priority1;
    cfg.priority2 = s.priority2;
}

/// Publishes the anchor and engine state; updates the status.
fn publish(
    header: &ShmHeader,
    upd: &ClockUpdate,
    map: &TimeMap,
    shared: &ClockShared,
    mode: PtpMode,
    ptp_enabled: bool,
) {
    header.write_clock(&upd.anchor);
    let state = if map.locked {
        ENGINE_STATE_PTP_LOCKED
    } else {
        ENGINE_STATE_FREERUN
    };
    header.engine_state.store(state, Ordering::Release);
    let mut st = shared.status.lock().unwrap_or_else(|e| e.into_inner());
    *st = ClockStatus {
        mode,
        ptp_enabled,
        role: map.role,
        locked: map.locked,
        gm_identity: map.gm_identity,
        offset_ns: map.offset_ns,
        mean_path_delay_ns: map.mean_path_delay_ns,
        epoch: upd.anchor.epoch,
    };
}

/// The PTP thread (normal priority). With sockets it runs a `PtpPort`;
/// without (`--no-ptp` or bind failure) it publishes the free-run clock.
pub fn run(mut ctx: PtpThreadCtx, header: &ShmHeader, shutdown: &std::sync::atomic::AtomicBool) {
    let now = hostclock::host_ns();
    let mut cfg = ctx.base_config.clone();
    let Some(sockets) = ctx.sockets.take() else {
        // Free-run only.
        let gm = cfg.clock_identity;
        while !shutdown.load(Ordering::Relaxed) {
            let now = hostclock::host_ns();
            if let Some(s) = ctx
                .shared
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                apply_settings(&mut cfg, &s);
            }
            let map = freerun_map(now, ctx.realtime_offset_ns, gm);
            let upd = ctx.clock.update(now, &map);
            publish(header, &upd, &map, &ctx.shared, cfg.mode, false);
            std::thread::sleep(std::time::Duration::from_nanos(PUBLISH_PERIOD_NS));
        }
        return;
    };

    let mut port = PtpPort::new(cfg.clone(), now);
    let mut buf = [0u8; 1536];
    let mut next_publish = 0u64;
    let mut last_role = port.role();
    let mut last_locked = false;
    let ev_fd = sockets.event.as_raw_fd();
    let gen_fd = sockets.general.as_raw_fd();
    let mcast = |p: UdpPort| SockAddr::from(SocketAddrV4::new(PTP_PRIMARY_MULTICAST, p.number()));
    let ev_dest = mcast(UdpPort::Event);
    let gen_dest = mcast(UdpPort::General);

    while !shutdown.load(Ordering::Relaxed) {
        let now = hostclock::host_ns();
        if let Some(s) = ctx
            .shared
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            apply_settings(&mut cfg, &s);
            log::info!(
                "ptp: settings changed: mode {} domain {} priority {}/{}",
                cfg.mode.as_str(),
                cfg.domain,
                cfg.priority1,
                cfg.priority2
            );
            port.set_config(cfg.clone(), now);
        }
        port.on_tick(now);

        // Transmit everything queued (including Follow_Ups queued by
        // on_tx_timestamp).
        while let Some(o) = port.pop_outgoing() {
            let sock = match o.port {
                UdpPort::Event => &sockets.event,
                UdpPort::General => &sockets.general,
            };
            let dest = match o.dest {
                Destination::Multicast => match o.port {
                    UdpPort::Event => ev_dest.clone(),
                    UdpPort::General => gen_dest.clone(),
                },
                Destination::Unicast(ip) => SockAddr::from(SocketAddrV4::new(ip, o.port.number())),
            };
            let res = sock.send_to(&o.bytes, &dest);
            let tx_host = hostclock::host_ns();
            if let Err(e) = res {
                log::debug!("ptp: send {:?} failed: {e}", o.msg_type);
            }
            if o.want_tx_timestamp {
                port.on_tx_timestamp(o.seq_id, o.msg_type, tx_host);
            }
        }

        // Publish the anchor.
        let now = hostclock::host_ns();
        let map = port.time_map();
        if now >= next_publish || map.role != last_role || map.locked != last_locked {
            let upd = ctx.clock.update(now, &map);
            if upd.stepped {
                log::warn!(
                    "clock: stepped by {:.3} ms (epoch {})",
                    upd.error_ns / 1e6,
                    upd.anchor.epoch
                );
            }
            if map.role != last_role || map.locked != last_locked {
                log::info!(
                    "ptp: role {} locked {} gm {}",
                    map.role.api_str(),
                    map.locked,
                    map.gm_identity
                );
            }
            publish(header, &upd, &map, &ctx.shared, cfg.mode, true);
            last_role = map.role;
            last_locked = map.locked;
            next_publish = now + PUBLISH_PERIOD_NS;
        }

        // Wait for traffic.
        let deadline = port.next_deadline().min(next_publish);
        let timeout_ms = (deadline.saturating_sub(now) / 1_000_000).clamp(1, 10) as libc::c_int;
        let mut fds = [
            libc::pollfd {
                fd: ev_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: gen_fd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        // SAFETY: two initialised pollfds.
        let n = unsafe { libc::poll(fds.as_mut_ptr(), 2, timeout_ms) };
        if n <= 0 {
            continue;
        }
        let offset = hostclock::realtime_ns() as i64 - hostclock::host_ns() as i64;
        for (i, pfd) in fds.iter().enumerate() {
            if pfd.revents & libc::POLLIN == 0 {
                continue;
            }
            for _ in 0..64 {
                let info = match net::recv_with_info(pfd.fd, &mut buf) {
                    Ok(info) => info,
                    Err(_) => break,
                };
                let rx_host = match info.realtime_ns {
                    Some(rt) => net::realtime_to_host_ns(rt, offset),
                    None => hostclock::host_ns(),
                };
                let data = &buf[..info.len];
                if i == 0 {
                    port.on_event_message(data, rx_host);
                } else {
                    port.on_general_message(data, rx_host, *info.src.ip());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(ref_host: u64, ref_ptp: u64, ratio: f64) -> TimeMap {
        let mut m = freerun_map(0, 0, ClockIdentity([1; 8]));
        m.ref_host_ns = ref_host;
        m.ref_ptp_ns = ref_ptp;
        m.freq_ratio = ratio;
        m
    }

    const PTP0: u64 = 1_765_000_000_000_000_000; // ~2025 in TAI ns

    #[test]
    fn freerun_is_realtime_plus_tai() {
        let m = freerun_map(1_000, 5_000, ClockIdentity([0; 8]));
        assert_eq!(m.host_to_ptp(1_000), 6_000 + 37_000_000_000);
        assert_eq!(m.host_to_ptp(2_000), 7_000 + 37_000_000_000);
        assert!(!m.locked);
    }

    #[test]
    fn freerun_matches_ptp_port_free_run() {
        // SPEC 3.1 / 6: the engine's free-run clock and the PTP port's own
        // clock (what leader mode announces) are both REALTIME + 37 s TAI,
        // so starting to lead or follow causes no step.
        let id = ClockIdentity([2; 8]);
        let realtime_offset = 1_765_000_000_000_000_000i64;
        let now = 123_456_789u64;
        let engine = freerun_map(now, realtime_offset, id);
        let port =
            ea_core::ptp::PtpPort::new(ea_core::ptp::PtpConfig::new(id, realtime_offset), now);
        for t in [now, now + 1_000_000_000, now + 3_600_000_000_000] {
            assert_eq!(
                engine.host_to_ptp(t),
                port.time_map().host_to_ptp(t),
                "t={t}"
            );
        }
    }

    #[test]
    fn initial_anchor_matches_ptp() {
        let m = map(10_000_000, PTP0, 1.0);
        let c = MediaClock::new(10_000_000, &m, 3);
        assert_eq!(c.anchor().epoch, 3);
        assert!(c.error_samples(10_000_000, &m).abs() < 1e-3);
        assert!(c.error_samples(990_000_000, &m).abs() < 1e-3);
        let expect = ea_core::clock::media_from_ptp_ns(m.host_to_ptp(500_000_000));
        let got = c.anchor().media_at_u64(500_000_000);
        assert!(expect.abs_diff(got) <= 1);
    }

    #[test]
    fn noisy_rate_is_smoothed_and_continuous() {
        // PTP map with a true rate 1 + 80 ppm, re-anchored every 50 ms with
        // ±100 ppm of rate noise (as from a jittery servo) but continuous.
        let true_ratio = 1.0 + 80e-6;
        let mut m = map(0, PTP0, true_ratio);
        let mut c = MediaClock::new(0, &m, 0);
        let mut rng = 12345u64;
        let mut max_disc: f64 = 0.0;
        let mut max_err_late: f64 = 0.0;
        for i in 1..=400u64 {
            let now = i * PUBLISH_PERIOD_NS;
            // Continuous re-anchor of the PTP map with a noisy rate.
            let ptp_now = m.host_to_ptp(now);
            rng = rng
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let noise = ((rng >> 33) as f64 / (1u64 << 31) as f64 - 0.5) * 2e-4;
            m.ref_host_ns = now;
            m.ref_ptp_ns = ptp_now;
            m.freq_ratio = true_ratio + noise;
            let prev = c.anchor();
            let upd = c.update(now, &m);
            assert!(!upd.stepped);
            assert_eq!(upd.anchor.epoch, 0);
            max_disc = max_disc.max(prev.continuity_error_ns(&upd.anchor, now).abs());
            if i > 200 {
                max_err_late = max_err_late.max(upd.error_ns.abs());
            }
        }
        assert!(max_disc < 1000.0, "discontinuity {max_disc} ns");
        // The phase error stays bounded by the PTP map noise integrated
        // over one period (±100 ppm × 50 ms = ±5 µs).
        assert!(max_err_late < 20_000.0, "late error {max_err_late} ns");
    }

    #[test]
    fn converges_after_small_offset() {
        let m = map(0, PTP0, 1.0);
        let mut c = MediaClock::new(0, &m, 0);
        // Shift PTP by +400 µs: below the step threshold, so it is slewed.
        let shifted = map(0, PTP0 + 400_000, 1.0);
        let first = c.update(PUBLISH_PERIOD_NS, &shifted);
        assert!(!first.stepped);
        assert!((first.error_ns + 400_000.0).abs() < 50.0);
        let mut last = first;
        for i in 2..=200 {
            last = c.update(i * PUBLISH_PERIOD_NS, &shifted);
        }
        assert!(last.error_ns.abs() < 1_000.0, "{}", last.error_ns);
    }

    #[test]
    fn steps_on_large_offset() {
        let m = map(0, PTP0, 1.0);
        let mut c = MediaClock::new(0, &m, 5);
        let jumped = map(0, PTP0 + 5_000_000, 1.0);
        let upd = c.update(PUBLISH_PERIOD_NS, &jumped);
        assert!(upd.stepped);
        assert_eq!(upd.anchor.epoch, 6);
        assert!(c.error_samples(PUBLISH_PERIOD_NS, &jumped).abs() < 1e-3);
    }
}
