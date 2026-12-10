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
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ea_core::hostclock;
use ea_core::shm::PosixShm;
use serde_json::Value;

static COUNTER: AtomicU32 = AtomicU32::new(0);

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
    pub fn start(name: &str, mut config: Value, extra: &[&str]) -> EngineProc {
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
        cmd.arg("--config")
            .arg(&cfg_path)
            .args([
                "--interface",
                "lo",
                "--shm-name",
                &shm_name,
                "--log-level",
                "info",
            ])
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
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        out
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

/// A fake driver thread: keeps `driver_state = 1` and writes `signal(t,
/// ch)` for all 64 channels about 10 ms ahead of the media clock into the
/// play ring, advancing `play_written_until`.
pub struct FakeDriver {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl FakeDriver {
    pub fn start(shm_name: &str, signal: fn(u64, usize) -> f32) -> FakeDriver {
        let shm = PosixShm::open(shm_name).expect("open shm");
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            let h = shm.header();
            let ring = shm.play_ring();
            h.driver_state.store(1, Ordering::Release);
            let mut written = 0u64;
            while !s2.load(Ordering::Relaxed) {
                let now = hostclock::host_ns();
                h.driver_heartbeat_ns.store(now, Ordering::Release);
                if let Some(a) = h.read_clock_blocking() {
                    let m = a.media_at_u64(now);
                    if written < m || written > m + 4800 {
                        written = m;
                    }
                    let target = m + 480;
                    if target > written {
                        ring.fill_with(written, (target - written) as usize, 0, 64, signal);
                        written = target;
                        h.play_written_until.fetch_max(written, Ordering::Release);
                    }
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            h.driver_state.store(0, Ordering::Release);
        });
        FakeDriver {
            stop,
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

/// Base config: no streams, given PTP mode.
pub fn base_config(ptp_mode: &str) -> Value {
    serde_json::json!({
        "version": 1,
        "device_name": "EtherAudio",
        "interface": "lo",
        "rx_latency_ms": 5.0,
        "ptp": { "mode": ptp_mode, "domain": 0, "priority1": 250, "priority2": 250 },
        "tx_streams": [],
        "rx_streams": []
    })
}
