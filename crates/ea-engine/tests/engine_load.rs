// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Load test (SPEC 13.5), ignored by default; run with
//! `cargo test -p ea-engine --release -- --ignored load_`.
//!
//! One engine at 256 x 256 sends outputs 1-256 (32 send parts) and routes
//! its own send back to inputs 1-256 (32 receive subscriptions) on
//! loopback for 20 s. Pass: 0 lost and 0 late after a 2 s warm-up.
//! Reported (printed, not asserted): engine CPU time / wall time and the
//! longest tx and rx wake.

mod common;

use std::time::{Duration, Instant};

use common::{base_config, EngineProc, FakeDriver};
use serde_json::{json, Value};

/// utime + stime of a process in seconds: Linux /proc, or `ps -o time=`
/// elsewhere (macOS); None if neither works.
fn cpu_seconds(pid: u32) -> Option<f64> {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return ps_cpu_seconds(pid);
    };
    let rest = &stat[stat.rfind(')')? + 2..];
    let f: Vec<&str> = rest.split_whitespace().collect();
    let ticks: f64 = f.get(11)?.parse::<f64>().ok()? + f.get(12)?.parse::<f64>().ok()?;
    // SAFETY: sysconf has no preconditions.
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64;
    Some(ticks / hz)
}

/// CPU time from `ps -o time=` ("[[dd-]hh:]mm:ss.ss"), for macOS.
fn ps_cpu_seconds(pid: u32) -> Option<f64> {
    let out = std::process::Command::new("ps")
        .args(["-o", "time=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    let t = text.trim();
    let (days, rest) = match t.split_once('-') {
        Some((d, r)) => (d.parse::<f64>().ok()?, r),
        None => (0.0, t),
    };
    let mut secs = 0.0;
    for part in rest.split(':') {
        secs = secs * 60.0 + part.parse::<f64>().ok()?;
    }
    Some(days * 86_400.0 + secs)
}

/// Per-thread CPU seconds of a process (Linux /proc): (name, seconds).
fn thread_cpu(pid: u32) -> Vec<(String, f64)> {
    let Ok(dir) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
        return Vec::new();
    };
    // SAFETY: sysconf has no preconditions.
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64;
    let mut out = Vec::new();
    for t in dir.flatten() {
        let Ok(stat) = std::fs::read_to_string(t.path().join("stat")) else {
            continue;
        };
        let (Some(a), Some(b)) = (stat.find('('), stat.rfind(')')) else {
            continue;
        };
        let name = stat[a + 1..b].to_owned();
        let f: Vec<&str> = stat[b + 2..].split_whitespace().collect();
        let ticks = f.get(11).and_then(|x| x.parse::<f64>().ok()).unwrap_or(0.0)
            + f.get(12).and_then(|x| x.parse::<f64>().ok()).unwrap_or(0.0);
        out.push((name, ticks / hz));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn totals(st: &Value) -> (u64, u64, u64, u64) {
    let rx = st["rx"].as_array().unwrap();
    let sum = |k: &str| rx.iter().map(|r| r[k].as_u64().unwrap()).sum::<u64>();
    (sum("lost"), sum("late"), sum("written"), sum("early"))
}

#[test]
#[ignore]
fn load_256_channels_32_streams_each_way() {
    let port = common::free_udp_port();
    let mut cfg = base_config("auto");
    cfg["channels"] = json!({ "outputs": 256, "inputs": 256 });
    // EA_LOAD_RX_MS overrides the receive buffer (diagnosis on slow VMs).
    if let Some(ms) = std::env::var("EA_LOAD_RX_MS")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
    {
        cfg["rx_latency_ms"] = json!(ms);
    }
    let dests: Vec<(String, u16)> = (1..=32).map(|k| (format!("239.69.99.{k}"), port)).collect();
    let d: Vec<(&str, u16)> = dests.iter().map(|(a, p)| (a.as_str(), *p)).collect();
    cfg["sends"] = json!([common::send_json(
        "send-1",
        "Load",
        &(1..=256).collect::<Vec<_>>(),
        &d
    )]);
    let mut e = EngineProc::start("load", cfg, &["--no-ptp"]);
    let node = e.get("status")["node_id"].as_str().unwrap().to_owned();
    let key = format!("ea-{node}-send-1");
    let _driver = FakeDriver::start(&e.shm_name, |_, ch, _| 0.001 * (ch % 7) as f32);
    let (code, v) = e.request(
        "POST",
        "routes/batch",
        Some(&json!({ "ops": [{ "op": "map", "source": key, "first_input": 1 }] })),
    );
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["changed"], 256);
    let st = e.get("status");
    assert_eq!(st["rx"].as_array().unwrap().len(), 32);
    assert_eq!(st["tx"].as_array().unwrap().len(), 32);

    std::thread::sleep(Duration::from_secs(2));
    let pid = e.child.as_ref().unwrap().id();
    let (lost0, late0, written0, early0) = totals(&e.get("status"));
    let cpu0 = cpu_seconds(pid);
    let th0 = thread_cpu(pid);
    let t0 = Instant::now();
    std::thread::sleep(Duration::from_secs(20));
    let wall = t0.elapsed().as_secs_f64();
    let cpu1 = cpu_seconds(pid);
    let th1 = thread_cpu(pid);
    let per_thread: Vec<String> = th1
        .iter()
        .map(|(n, s1)| {
            let s0 = th0.iter().find(|(m, _)| m == n).map(|x| x.1).unwrap_or(0.0);
            format!("{n} {:.1} %", (s1 - s0) / wall * 100.0)
        })
        .collect();
    println!("LOAD threads: {}", per_thread.join(", "));
    let st = e.get("status");
    let (lost1, late1, written1, early1) = totals(&st);
    let under: u64 = st["tx"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["underruns"].as_u64().unwrap())
        .sum();
    assert!(e.terminate().success());
    let wakes = e
        .log()
        .lines()
        .find(|l| l.contains("rt: tx max wake"))
        .unwrap_or("rt: (not logged)")
        .to_owned();
    let cpu = match (cpu0, cpu1) {
        (Some(a), Some(b)) => format!("{:.1} % of one core", (b - a) / wall * 100.0),
        _ => "not measurable here".into(),
    };
    println!(
        "LOAD 256 out / 256 in, 32 + 32 streams, {wall:.1} s: engine CPU {cpu}; \
         packets written {}; lost {}, late {}, early {}, tx underruns {under}; {}",
        written1 - written0,
        lost1 - lost0,
        late1 - late0,
        early1 - early0,
        wakes.split("rt: ").nth(1).unwrap_or("")
    );
    assert!(
        written1 - written0 > 32 * 1000 * 19,
        "too few packets written"
    );
    assert_eq!(lost1 - lost0, 0, "lost packets");
    assert_eq!(late1 - late0, 0, "late packets");
}
