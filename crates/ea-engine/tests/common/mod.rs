// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Helpers for engine integration tests: spawn `etheraudiod` processes with
//! private configs, API ports and shm names; talk to their API; act as a
//! fake driver on their shared memory.

#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ea_core::hostclock;
use ea_core::shm::{
    PosixShm, DRIVER_STATE_IDLE, DRIVER_STATE_IO_RUNNING, EA_MAX_IO_FRAMES, EA_PLAY_WINDOW_CLOSED,
};
use serde_json::Value;

static COUNTER: AtomicU32 = AtomicU32::new(0);

/// The loopback interface name: `lo0` on macOS and the BSDs, `lo` on Linux.
#[allow(dead_code)]
pub const LOOPBACK: &str = if cfg!(target_os = "linux") {
    "lo"
} else {
    "lo0"
};

/// A free TCP port on loopback.
pub fn free_tcp_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// A free UDP port.
pub fn free_udp_port() -> u16 {
    UdpSocket::bind("0.0.0.0:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// A running engine process.
pub struct EngineProc {
    pub name: String,
    pub child: Option<Child>,
    pub api_port: u16,
    pub shm_name: String,
    pub dir: PathBuf,
    agent: ureq::Agent,
}

impl EngineProc {
    /// Writes `config` to a private temp dir and starts the engine on
    /// interface `lo` with the given extra arguments. Waits until the API
    /// answers.
    pub fn start(name: &str, config: Value, extra: &[&str]) -> EngineProc {
        Self::start_opts(name, config, extra, true)
    }

    /// Like [`Self::start`]; with `interface_lo` false no `--interface`
    /// override is passed, so the config's `interface` is used.
    pub fn start_opts(
        name: &str,
        mut config: Value,
        extra: &[&str],
        interface_lo: bool,
    ) -> EngineProc {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!("ea-it-{pid}-{n}-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let api_port = free_tcp_port();
        config["api"] = serde_json::json!({ "bind": format!("127.0.0.1:{api_port}") });
        let cfg_path = dir.join("config.json");
        std::fs::write(&cfg_path, serde_json::to_string_pretty(&config).unwrap()).unwrap();
        let shm_name = format!("/eait-{pid}-{n}");
        let log = std::fs::File::create(dir.join("engine.log")).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_etheraudiod"));
        cmd.arg("--config").arg(&cfg_path);
        if interface_lo {
            cmd.args(["--interface", LOOPBACK]);
        }
        cmd.args(["--shm-name", &shm_name, "--log-level", "info"])
            .args(extra)
            .stdin(Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log);
        let child = cmd.spawn().expect("spawn etheraudiod");
        let mut p = EngineProc {
            name: name.to_owned(),
            child: Some(child),
            api_port,
            shm_name,
            dir,
            agent: ureq::AgentBuilder::new()
                .timeout(Duration::from_secs(5))
                .build(),
        };
        let t0 = Instant::now();
        loop {
            if let Ok((200, _)) = p.try_request("GET", "status", None) {
                break;
            }
            if let Some(st) = p.child.as_mut().unwrap().try_wait().unwrap() {
                panic!("engine {name} exited early with {st}:\n{}", p.log());
            }
            assert!(
                t0.elapsed() < Duration::from_secs(10),
                "engine {name} did not start:\n{}",
                p.log()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        p
    }

    /// The engine's log so far.
    pub fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("engine.log")).unwrap_or_default()
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}/api/v1/{path}", self.api_port)
    }

    /// HTTP request returning (status, JSON body or Null).
    pub fn try_request(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<(u16, Value), String> {
        let req = self.agent.request(method, &self.url(path));
        let res = match body {
            Some(b) => req.send_json(b.clone()),
            None => req.call(),
        };
        let resp = match res {
            Ok(r) => r,
            Err(ureq::Error::Status(_, r)) => r,
            Err(e) => return Err(e.to_string()),
        };
        let status = resp.status();
        let text = resp.into_string().map_err(|e| e.to_string())?;
        let v = if text.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).map_err(|e| format!("{e}: {text}"))?
        };
        Ok((status, v))
    }

    /// Like [`Self::try_request`] but panics on transport errors.
    pub fn request(&self, method: &str, path: &str, body: Option<&Value>) -> (u16, Value) {
        self.try_request(method, path, body)
            .unwrap_or_else(|e| panic!("{method} {path} on {}: {e}\n{}", self.name, self.log()))
    }

    /// GET expecting 200.
    pub fn get(&self, path: &str) -> Value {
        let (st, v) = self.request("GET", path, None);
        assert_eq!(st, 200, "GET {path}: {v}");
        v
    }

    /// Sends a raw HTTP request and returns the status line + headers +
    /// body as text.
    pub fn raw(&self, request: &str) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", self.api_port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.write_all(request.as_bytes()).unwrap();
        let mut out = Vec::new();
        let _ = s.read_to_end(&mut out);
        String::from_utf8_lossy(&out).into_owned()
    }

    /// Opens the engine's shared memory as a client.
    pub fn shm(&self) -> PosixShm {
        PosixShm::open(&self.shm_name).expect("open engine shm")
    }

    /// Sends SIGTERM and waits (up to 10 s) for the exit status.
    pub fn terminate(&mut self) -> ExitStatus {
        let mut child = self.child.take().expect("running");
        // SAFETY: plain kill(2) on our child's pid.
        unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
        let t0 = Instant::now();
        loop {
            if let Some(st) = child.try_wait().unwrap() {
                return st;
            }
            if t0.elapsed() > Duration::from_secs(10) {
                let _ = child.kill();
                panic!(
                    "engine {} did not stop on SIGTERM:\n{}",
                    self.name,
                    self.log()
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Waits up to `timeout` for the engine to exit by itself; returns its
    /// status, or None if it is still running.
    pub fn wait_exit(&mut self, timeout: Duration) -> Option<ExitStatus> {
        let t0 = Instant::now();
        loop {
            let child = self.child.as_mut().expect("running");
            if let Some(st) = child.try_wait().unwrap() {
                self.child = None;
                return Some(st);
            }
            if t0.elapsed() > timeout {
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Polls `f` every 50 ms until it returns Some or `timeout` passes.
    pub fn wait_for<T>(
        &self,
        timeout: Duration,
        mut f: impl FnMut(&EngineProc) -> Option<T>,
    ) -> Option<T> {
        let t0 = Instant::now();
        while t0.elapsed() < timeout {
            if let Some(v) = f(self) {
                return Some(v);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        None
    }
}

impl Drop for EngineProc {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        let _ = PosixShm::unlink(&self.shm_name);
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.dir);
        } else {
            eprintln!(
                "--- log of engine {} ({}) ---\n{}",
                self.name,
                self.dir.display(),
                self.log()
            );
        }
    }
}

/// How far ahead of the media clock the fake driver keeps the play ring
/// written: 40 ms. A real HAL client writes about one IO buffer ahead;
/// the fake driver is an ordinary (not real-time) thread, so it keeps a
/// larger margin to ride out scheduling stalls of the test machine.
pub const DRIVER_AHEAD_FRAMES: u64 = 1920;

/// Frames the fake driver writes between two publications of
/// `play_written_until` (at most `EA_MAX_IO_FRAMES`).
const WRITE_CHUNK_FRAMES: u64 = 240;

/// One play timeline the fake driver began (SPEC 3.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timeline {
    /// `play_valid_from`: first media time of the timeline.
    pub start: u64,
    /// `play_epoch` it was written on.
    pub epoch: u32,
    /// The signal variant it writes.
    pub variant: u32,
    /// The engine's clock epoch when it began.
    pub clock_epoch: u32,
}

/// Knobs and observations shared between a test and its [`FakeDriver`].
#[derive(Default)]
pub struct DriverCtl {
    /// `(epoch_offset << 32) | variant`, one atomic so the driver never
    /// sees half of a change. `epoch_offset` is added to the engine's
    /// clock epoch to get the epoch the driver writes its play timeline on:
    /// 0 is correct, anything else makes it write on a foreign epoch, which
    /// the engine must send as silence. `variant` is passed to the signal
    /// function. A change of either begins a new timeline.
    mode: AtomicU64,
    /// Gaps zero-filled on the same timeline (the driver thread stalled a
    /// little), for diagnostics.
    pub gap_fills: AtomicU64,
    /// Every timeline begun so far, in order.
    pub timelines: Mutex<Vec<Timeline>>,
}

impl DriverCtl {
    /// Sets the epoch offset and signal variant (see `mode`).
    pub fn set(&self, epoch_offset: u32, variant: u32) {
        self.mode.store(
            (epoch_offset as u64) << 32 | variant as u64,
            Ordering::Relaxed,
        );
    }

    /// `(epoch_offset, variant)`.
    pub fn get(&self) -> (u32, u32) {
        let m = self.mode.load(Ordering::Relaxed);
        ((m >> 32) as u32, m as u32)
    }

    /// The timelines begun so far.
    pub fn timelines(&self) -> Vec<Timeline> {
        self.timelines.lock().unwrap().clone()
    }
}

/// A fake driver thread that follows the SPEC 3.1 play-ring contract like
/// the real driver's IO callback:
///
/// - IO start: closes the play window, then sets `driver_state = 1`.
/// - Every ~2 ms ("IO cycle") it writes `signal(t, ch, variant)` for all
///   64 channels up to [`DRIVER_AHEAD_FRAMES`] ahead of the media clock and
///   publishes `play_written_until` after the frames are in the ring.
/// - It begins a new play timeline (`BeginPlayTimeline`: close window,
///   `play_epoch`, `play_written_until`, `play_valid_from`) on its first
///   write, when the clock epoch, the epoch offset or the signal variant
///   ([`DriverCtl::set`]) changes, when it finds the window closed, and when it
///   fell behind by more than one write (like skipped HAL cycles). A
///   smaller gap is written as silence together with the frames.
/// - IO stop: `driver_state = 0`, then closes the window.
pub struct FakeDriver {
    stop: Arc<AtomicBool>,
    pub ctl: Arc<DriverCtl>,
    thread: Option<JoinHandle<()>>,
}

impl FakeDriver {
    pub fn start(
        shm_name: &str,
        signal: impl Fn(u64, usize, u32) -> f32 + Send + 'static,
    ) -> FakeDriver {
        Self::start_with(shm_name, Arc::new(DriverCtl::default()), signal)
    }

    pub fn start_with(
        shm_name: &str,
        ctl: Arc<DriverCtl>,
        signal: impl Fn(u64, usize, u32) -> f32 + Send + 'static,
    ) -> FakeDriver {
        let shm = PosixShm::open(shm_name).expect("open shm");
        let stop = Arc::new(AtomicBool::new(false));
        let (s2, c2) = (Arc::clone(&stop), Arc::clone(&ctl));
        let thread = std::thread::spawn(move || {
            let h = shm.header();
            let ring = shm.play_ring();
            // StartIO: close the window before driver_state = 1.
            h.close_play_window();
            h.driver_state
                .store(DRIVER_STATE_IO_RUNNING, Ordering::Release);
            // Current timeline: (play_epoch, variant, clock epoch); None =
            // no timeline yet.
            let mut cur: Option<(u32, u32, u32)> = None;
            while !s2.load(Ordering::Relaxed) {
                let now = hostclock::host_ns();
                h.driver_heartbeat_ns.store(now, Ordering::Release);
                if let Some(a) = h.read_clock_blocking() {
                    let m = a.media_at_u64(now);
                    let (offset, variant) = c2.get();
                    let epoch = a.epoch.wrapping_add(offset);
                    let target = m + DRIVER_AHEAD_FRAMES;
                    // This cycle writes [t, target): "now" or, if the last
                    // cycle already wrote past now, from where it stopped.
                    let p = h.play_written_until.load(Ordering::Relaxed);
                    let t = p.max(m);
                    let n = target.saturating_sub(t);
                    let same = cur == Some((epoch, variant, a.epoch))
                        && h.play_valid_from.load(Ordering::Relaxed) != EA_PLAY_WINDOW_CLOSED;
                    let gap = t - p;
                    let begin = !same || gap > n || gap + n > EA_MAX_IO_FRAMES as u64;
                    // Writes [from, target) and publishes it in chunks, so
                    // the frames needed first are published first (a debug
                    // build computes the test signals slowly).
                    let write = |from: u64| {
                        let mut c = from;
                        while c < target {
                            let e = (c + WRITE_CHUNK_FRAMES).min(target);
                            ring.fill_with(c, (e - c) as usize, 0, ring.channels(), |tt, ch| {
                                signal(tt, ch, variant)
                            });
                            h.publish_play_written_until(e);
                            c = e;
                        }
                    };
                    if begin {
                        let t0 = m;
                        h.begin_play_timeline(t0, epoch);
                        cur = Some((epoch, variant, a.epoch));
                        c2.timelines.lock().unwrap().push(Timeline {
                            start: t0,
                            epoch,
                            variant,
                            clock_epoch: a.epoch,
                        });
                        write(t0);
                    } else if n > 0 {
                        if gap > 0 {
                            // Same timeline, small gap: silence together
                            // with the frames (one publication).
                            ring.zero_range(p, t);
                            c2.gap_fills.fetch_add(1, Ordering::Relaxed);
                        }
                        write(t);
                    }
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            // StopIO: driver_state = 0, then close the window.
            h.driver_state.store(DRIVER_STATE_IDLE, Ordering::Release);
            h.close_play_window();
        });
        FakeDriver {
            stop,
            ctl,
            thread: Some(thread),
        }
    }
}

impl Drop for FakeDriver {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Deterministic pseudo-random signal in [-0.25, 0.25) from a sample time.
pub fn noise(t: u64, salt: u64) -> f32 {
    let mut z = t.wrapping_add(salt).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    ((z >> 40) as f32 / (1u64 << 24) as f32 - 0.5) * 0.5
}

/// 1 kHz sine with amplitude 0.5 at media time `t` (period 48 samples).
pub fn sine_1k(t: u64) -> f32 {
    ((t % 48) as f64 / 48.0 * std::f64::consts::TAU).sin() as f32 * 0.5
}

/// Base config (version 2): no sends, given PTP mode.
pub fn base_config(ptp_mode: &str) -> Value {
    serde_json::json!({
        "version": 2,
        "device_name": "test-mac",
        "interface": LOOPBACK,
        "rx_latency_ms": 5.0,
        "ptp": { "mode": ptp_mode, "domain": 0, "priority1": 250, "priority2": 250 },
        "sends": []
    })
}

/// A send of a version 2 config: `slots` places, one stream per 8 places
/// with explicit addresses `dests` (one per part).
pub fn send_json(id: &str, name: &str, slots: &[u32], dests: &[(&str, u16)]) -> Value {
    let parts = slots.len().div_ceil(8);
    assert_eq!(parts, dests.len());
    let streams: Vec<Value> = (0..parts)
        .map(|k| {
            serde_json::json!({ "part": k + 1, "id": format!("{id}.{}", k + 1), "name": null,
                "dest": dests[k].0, "port": dests[k].1 })
        })
        .collect();
    serde_json::json!({ "id": id, "name": name, "enabled": true, "channels_per_stream": 8,
        "port": dests[0].1, "slots": slots, "streams": streams })
}

/// Writes the driver's report into the header like the real driver's
/// connector tick (SPEC 3, 9.3): values first, then `driver_flags`.
pub fn driver_report(
    shm: &PosixShm,
    play: u32,
    rec: u32,
    rec_lat: u32,
    play_lat: u32,
    pending: bool,
) {
    let h = shm.header();
    h.driver_heartbeat_ns
        .store(hostclock::host_ns(), Ordering::Release);
    h.driver_channels_play.store(play, Ordering::Release);
    h.driver_channels_rec.store(rec, Ordering::Release);
    h.driver_rec_latency_frames
        .store(rec_lat, Ordering::Release);
    h.driver_play_latency_frames
        .store(play_lat, Ordering::Release);
    h.driver_flags
        .store(2 | u32::from(pending), Ordering::Release);
}
