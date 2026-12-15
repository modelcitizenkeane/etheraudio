// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! `ptp-leader-sim`: a drifting PTP clock leader for testing (see lib.rs).

use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ptp_leader_sim::{engine_status, RespDest, SimConfig, SimReport, LATENCIES_MS};

const USAGE: &str = "\
usage: ptp-leader-sim [options]

Testing tool: a PTP clock leader (priority1 100, class 6) with a drifting
clock. Do not run it on a network with real audio gear: it becomes the
clock leader for everything on domain 0. On this Mac, use loopback and
test ports so the installed EtherAudio (UDP 319/320) is not affected.

  --iface-ip IP          interface address (default 127.0.0.1)
  --ports EVENT,GENERAL  UDP ports (default 319,320; tests: e.g. 31900,32000)
  --domain N             PTP domain (default 0)
  --priority1 N          (default 100)   --class N  clockClass (default 6)
  --ppm X                clock rate against this Mac's clock (default 0)
  --offset-ms X          offset from TAI (default 0)
  --jitter-us X          uniform +-jitter on every timestamp (default 0)
  --resp MODE            Delay_Resp: multicast | unicast | none (default multicast)
  --resp-delay-ms N      answer N ms late (default 0)
  --resp-one-in N        answer only every N-th Delay_Req (default 1)
  --resp-interval N      logMessageInterval in Delay_Resp (default -3; 127 = unspecified)
  --receive GROUP:PORT   receiver mode: measure send age of an EtherAudio send
  --receive-after S      receiver mode: count packets only after S seconds
                         (default 0; lets EtherAudio lock first)
  --api HOST:PORT        EtherAudio API to read clock epoch and offset from
                         (for example 127.0.0.1:47811)
  --cut-at S --cut-for S stop sending anything as leader S seconds after
                         start, for S seconds (holdover test)
  --duration S           run for S seconds (default: until Ctrl-C)
  --report-s S           print a report every S seconds (default 10)
";

fn parse(args: &[String]) -> Result<(SimConfig, Option<SocketAddrV4>, Option<u64>, u64), String> {
    let mut c = SimConfig::default();
    let mut api = None;
    let mut duration = None;
    let mut every = 10;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut v = || {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{a} needs a value"))
        };
        let num = |s: String| {
            s.parse::<f64>()
                .map_err(|_| format!("{a}: not a number: {s}"))
        };
        match a.as_str() {
            "--iface-ip" => c.iface_ip = v()?.parse().map_err(|_| "bad --iface-ip".to_string())?,
            "--ports" => {
                let s = v()?;
                let (e, g) = s.split_once(',').ok_or("--ports needs EVENT,GENERAL")?;
                c.event_port = e.parse().map_err(|_| "bad event port")?;
                c.general_port = g.parse().map_err(|_| "bad general port")?;
            }
            "--domain" => c.domain = num(v()?)? as u8,
            "--priority1" => c.priority1 = num(v()?)? as u8,
            "--class" => c.clock_class = num(v()?)? as u8,
            "--ppm" => c.ppm = num(v()?)?,
            "--offset-ms" => c.offset_ns = (num(v()?)? * 1e6) as i64,
            "--jitter-us" => c.jitter_ns = (num(v()?)? * 1e3) as u64,
            "--resp" => {
                c.resp_dest = match v()?.as_str() {
                    "multicast" => RespDest::Multicast,
                    "unicast" => RespDest::Unicast,
                    "none" => RespDest::None,
                    o => return Err(format!("unknown --resp {o}")),
                }
            }
            "--resp-delay-ms" => c.resp_delay_ns = (num(v()?)? * 1e6) as u64,
            "--resp-one-in" => c.resp_one_in = (num(v()?)? as u64).max(1),
            "--resp-interval" => c.resp_log_interval = num(v()?)? as i8,
            "--receive" => {
                let s = v()?;
                let a: SocketAddrV4 = s.parse().map_err(|_| format!("bad --receive {s}"))?;
                c.receive = Some((*a.ip(), a.port()));
            }
            "--cut-at" => c.cut_at_ns = Some((num(v()?)? * 1e9) as u64),
            "--cut-for" => c.cut_for_ns = (num(v()?)? * 1e9) as u64,
            "--receive-after" => c.receive_after_ns = (num(v()?)? * 1e9) as u64,
            "--api" => api = Some(v()?.parse().map_err(|_| "bad --api".to_string())?),
            "--duration" => duration = Some(num(v()?)? as u64),
            "--report-s" => every = (num(v()?)? as u64).max(1),
            "-h" | "--help" => return Err(String::new()),
            o => return Err(format!("unknown argument {o}")),
        }
    }
    Ok((c, api, duration, every))
}

fn print_report(t: f64, r: &SimReport, api: Option<SocketAddrV4>, first_epoch: &mut Option<u64>) {
    println!(
        "{t:7.1}s  announce {}  sync {}  delay_req {}  delay_resp {}  requesters {}",
        r.tx_announce,
        r.tx_sync,
        r.rx_delay_req,
        r.tx_delay_resp,
        r.requesters.len()
    );
    let rr = &r.receive;
    if rr.packets > 0 {
        let late: Vec<String> = LATENCIES_MS
            .iter()
            .enumerate()
            .map(|(i, l)| format!("{l} ms {:.2}%", rr.late_fraction(i) * 100.0))
            .collect();
        println!(
            "          send age (ms): min {:.3} mean {:.3} p50 {:.1} p99 {:.1} max {:.3} spread {:.3}  late at {}  ({} packets)",
            rr.min_us / 1000.0,
            rr.mean_us / 1000.0,
            rr.quantile_ms(0.5),
            rr.quantile_ms(0.99),
            rr.max_us / 1000.0,
            (rr.max_us - rr.min_us) / 1000.0,
            late.join(", "),
            rr.packets
        );
    }
    if let Some(a) = api {
        match engine_status(a) {
            Ok(v) => {
                let c = &v["clock"];
                let epoch = c["epoch"].as_u64().unwrap_or(0);
                let base = *first_epoch.get_or_insert(epoch);
                println!(
                    "          EtherAudio: role {} locked {} offset {} ns delay {} ns freq {} ppm epoch changes {} warnings {}",
                    c["role"], c["locked"], c["offset_ns"], c["mean_path_delay_ns"], c["freq_ppm"],
                    epoch.saturating_sub(base),
                    c["warnings"]
                );
            }
            Err(e) => println!("          EtherAudio status: {e}"),
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (cfg, api, duration, every) = match parse(&args) {
        Ok(x) => x,
        Err(e) => {
            if !e.is_empty() {
                eprintln!("ptp-leader-sim: {e}");
            }
            eprint!("{USAGE}");
            std::process::exit(2);
        }
    };
    if cfg.event_port == 319 && cfg.iface_ip != Ipv4Addr::LOCALHOST {
        eprintln!(
            "ptp-leader-sim: warning: leading domain {} on the real network",
            cfg.domain
        );
    }
    println!(
        "ptp-leader-sim: {} ports {}/{} domain {} ppm {:+} jitter {} us resp {:?} delay {} ms one-in {}",
        cfg.iface_ip,
        cfg.event_port,
        cfg.general_port,
        cfg.domain,
        cfg.ppm,
        cfg.jitter_ns / 1000,
        cfg.resp_dest,
        cfg.resp_delay_ns / 1_000_000,
        cfg.resp_one_in
    );
    let stop = Arc::new(AtomicBool::new(false));
    let report = Arc::new(Mutex::new(SimReport::default()));
    let (s, r) = (Arc::clone(&stop), Arc::clone(&report));
    let t = std::thread::spawn(move || ptp_leader_sim::run(cfg, &s, &r));
    let start = Instant::now();
    let mut first_epoch = None;
    let mut next = every;
    loop {
        std::thread::sleep(Duration::from_millis(200));
        if t.is_finished() {
            break;
        }
        let el = start.elapsed().as_secs();
        if el >= next {
            next += every;
            let r = report.lock().unwrap_or_else(|e| e.into_inner()).clone();
            print_report(start.elapsed().as_secs_f64(), &r, api, &mut first_epoch);
        }
        if duration.is_some_and(|d| el >= d) {
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
            break;
        }
    }
    match t.join() {
        Ok(Ok(())) => {
            let r = report.lock().unwrap_or_else(|e| e.into_inner()).clone();
            println!("final:");
            print_report(start.elapsed().as_secs_f64(), &r, api, &mut first_epoch);
        }
        Ok(Err(e)) => {
            eprintln!("ptp-leader-sim: {e}");
            std::process::exit(1);
        }
        Err(_) => std::process::exit(1),
    }
}
