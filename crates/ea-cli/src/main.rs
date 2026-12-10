// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! `etheraudio`: command-line client for the EtherAudio engine (SPEC 8).

mod client;
mod shmtool;

use std::time::Duration;

use serde_json::{json, Value};

use crate::client::{Client, DEFAULT_API};

const USAGE: &str = "\
usage: etheraudio [--api URL] [--shm-name NAME] [--json] COMMAND

commands:
  status                                   engine, clock, driver and stream status
  streams                                  streams discovered via SAP
  tx add --name N --first-channel C --channels K [--dest IP] [--port P]
  tx rm ID
  rx add (--discovered ID | --sdp-file F) --first-channel C [--name N]
  rx rm ID
  shm tone [--channel 1] [--freq 1000] [--level -12] [--duration S]
                                           fake driver: sine into the play ring
  shm meter [--duration S] [--interval-ms MS]
                                           print rec ring peaks
  version

options:
  --api URL        engine API (default http://127.0.0.1:47800)
  --shm-name NAME  POSIX shared memory name (default /etheraudio-v1)
  --json           print raw JSON for status / streams / add commands
";

/// Global options plus the remaining command words.
#[derive(Debug, Default, PartialEq)]
struct Global {
    api: String,
    shm_name: String,
    json: bool,
    rest: Vec<String>,
}

fn parse_global(args: Vec<String>) -> Result<Global, String> {
    let mut g = Global {
        api: DEFAULT_API.to_owned(),
        shm_name: ea_core::shm::EA_SHM_DEFAULT_NAME.to_owned(),
        ..Global::default()
    };
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--api" => g.api = it.next().ok_or("--api needs a URL")?,
            "--shm-name" => g.shm_name = it.next().ok_or("--shm-name needs a value")?,
            "--json" => g.json = true,
            _ if a.starts_with("--api=") => g.api = a["--api=".len()..].to_owned(),
            _ if a.starts_with("--shm-name=") => g.shm_name = a["--shm-name=".len()..].to_owned(),
            _ => g.rest.push(a),
        }
    }
    Ok(g)
}

/// `--key value` options of a sub-command.
#[derive(Debug, Default)]
struct Opts {
    pairs: Vec<(String, String)>,
    positional: Vec<String>,
}

impl Opts {
    fn parse(words: &[String], flags_with_values: &[&str]) -> Result<Opts, String> {
        let mut o = Opts::default();
        let mut i = 0;
        while i < words.len() {
            let w = &words[i];
            if let Some(stripped) = w.strip_prefix("--") {
                let (k, v) = match stripped.split_once('=') {
                    Some((k, v)) => (k.to_owned(), v.to_owned()),
                    None => {
                        i += 1;
                        let v = words.get(i).ok_or_else(|| format!("{w} needs a value"))?;
                        (stripped.to_owned(), v.clone())
                    }
                };
                if !flags_with_values.contains(&k.as_str()) {
                    return Err(format!("unknown option --{k}"));
                }
                o.pairs.push((k, v));
            } else {
                o.positional.push(w.clone());
            }
            i += 1;
        }
        Ok(o)
    }

    fn get(&self, k: &str) -> Option<&str> {
        self.pairs
            .iter()
            .rev()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.as_str())
    }

    fn num<T: std::str::FromStr>(&self, k: &str) -> Result<Option<T>, String> {
        self.get(k)
            .map(|v| {
                v.parse::<T>()
                    .map_err(|_| format!("--{k}: invalid number {v:?}"))
            })
            .transpose()
    }

    fn required<T: std::str::FromStr>(&self, k: &str) -> Result<T, String> {
        self.num(k)?.ok_or_else(|| format!("--{k} is required"))
    }
}

fn main() {
    let g = match parse_global(std::env::args().skip(1).collect()) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("etheraudio: {e}\n\n{USAGE}");
            std::process::exit(2);
        }
    };
    match run(&g) {
        Ok(()) => {}
        Err(e) => {
            eprintln!("etheraudio: {e}");
            std::process::exit(1);
        }
    }
}

fn run(g: &Global) -> Result<(), String> {
    let words: Vec<&str> = g.rest.iter().map(String::as_str).collect();
    let client = || Client::new(&g.api);
    match words.as_slice() {
        [] | ["help"] | ["--help"] | ["-h"] => {
            print!("{USAGE}");
            Ok(())
        }
        ["version"] | ["--version"] | ["-V"] => {
            println!("etheraudio {}", ea_core::VERSION);
            Ok(())
        }
        ["status"] => {
            let v = client().get("status")?;
            if g.json {
                println!("{}", pretty(&v));
            } else {
                print!("{}", format_status(&v));
            }
            Ok(())
        }
        ["streams"] => {
            let v = client().get("discovered")?;
            if g.json {
                println!("{}", pretty(&v));
            } else {
                print!("{}", format_streams(&v));
            }
            Ok(())
        }
        ["tx", "add", ..] => {
            let o = Opts::parse(
                &g.rest[2..],
                &["name", "first-channel", "channels", "dest", "port"],
            )?;
            let mut body = json!({
                "first_channel": o.required::<u32>("first-channel")?,
                "channels": o.required::<u32>("channels")?,
            });
            if let Some(n) = o.get("name") {
                body["name"] = json!(n);
            }
            if let Some(d) = o.get("dest") {
                body["dest"] = json!(d);
            }
            if let Some(p) = o.num::<u16>("port")? {
                body["port"] = json!(p);
            }
            let v = client().request("POST", "tx", Some(&body))?;
            print_created("tx", &v, g.json);
            Ok(())
        }
        ["tx", "rm", id] => {
            client().request("DELETE", &format!("tx/{}", encode_id(id)), None)?;
            println!("removed {id}");
            Ok(())
        }
        ["rx", "add", ..] => {
            let o = Opts::parse(
                &g.rest[2..],
                &["discovered", "sdp-file", "first-channel", "name"],
            )?;
            let mut body = json!({ "first_channel": o.required::<u32>("first-channel")? });
            match (o.get("discovered"), o.get("sdp-file")) {
                (Some(d), None) => body["discovered_id"] = json!(d),
                (None, Some(f)) => {
                    let sdp =
                        std::fs::read_to_string(f).map_err(|e| format!("reading {f}: {e}"))?;
                    body["sdp"] = json!(sdp);
                }
                _ => return Err("give exactly one of --discovered ID or --sdp-file F".into()),
            }
            if let Some(n) = o.get("name") {
                body["name"] = json!(n);
            }
            let v = client().request("POST", "rx", Some(&body))?;
            print_created("rx", &v, g.json);
            Ok(())
        }
        ["rx", "rm", id] => {
            client().request("DELETE", &format!("rx/{}", encode_id(id)), None)?;
            println!("removed {id}");
            Ok(())
        }
        ["shm", "tone", ..] => {
            let o = Opts::parse(&g.rest[2..], &["channel", "freq", "level", "duration"])?;
            let opts = shmtool::ToneOpts {
                channel: o.num("channel")?.unwrap_or(1),
                freq_hz: o.num("freq")?.unwrap_or(1000.0),
                level_db: o.num("level")?.unwrap_or(-12.0),
                duration: o.num::<f64>("duration")?.map(Duration::from_secs_f64),
            };
            shmtool::tone(&g.shm_name, &opts)
        }
        ["shm", "meter", ..] => {
            let o = Opts::parse(&g.rest[2..], &["duration", "interval-ms"])?;
            let d = o.num::<f64>("duration")?.map(Duration::from_secs_f64);
            let i = Duration::from_millis(o.num::<u64>("interval-ms")?.unwrap_or(200).max(10));
            shmtool::meter(&g.shm_name, d, i)
        }
        _ => Err(format!("unknown command {:?}\n\n{USAGE}", g.rest.join(" "))),
    }
}

/// Percent-encodes a stream id for a URL path segment.
fn encode_id(id: &str) -> String {
    id.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

fn print_created(kind: &str, v: &Value, json_out: bool) {
    if json_out {
        println!("{}", pretty(v));
    } else {
        println!(
            "created {kind} stream {} \"{}\"",
            v["id"].as_str().unwrap_or("?"),
            v["name"].as_str().unwrap_or("")
        );
    }
}

fn s(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "-".into(),
        other => other.to_string(),
    }
}

fn yes_no(v: &Value) -> &'static str {
    if v.as_bool().unwrap_or(false) {
        "yes"
    } else {
        "no"
    }
}

fn channel_range(first: &Value, count: &Value) -> String {
    let f = first.as_u64().unwrap_or(0);
    let c = count.as_u64().unwrap_or(0);
    if c <= 1 {
        format!("{f}")
    } else {
        format!("{f}-{}", f + c - 1)
    }
}

/// Human-readable `status` output.
fn format_status(v: &Value) -> String {
    let mut out = String::new();
    let state = match v["engine_state"].as_u64() {
        Some(0) => "stopped",
        Some(1) => "running (free-run clock)",
        Some(2) => "running (PTP locked)",
        _ => "unknown",
    };
    let c = &v["clock"];
    out += &format!(
        "EtherAudio {} on {} ({} {}), up {} s\n",
        s(&v["version"]),
        s(&v["hostname"]),
        s(&v["interface"]),
        s(&v["ip"]),
        s(&v["uptime_s"])
    );
    out += &format!("Engine:  {state}\n");
    out += &format!(
        "Clock:   role {}, mode {}, locked {}, GM {}, offset {} ns, path delay {} ns, epoch {}\n",
        s(&c["role"]),
        s(&c["mode"]),
        yes_no(&c["locked"]),
        s(&c["gm_identity"]),
        s(&c["offset_ns"]),
        s(&c["mean_path_delay_ns"]),
        s(&c["epoch"])
    );
    out += &format!(
        "Driver:  connected {}, IO running {}\n",
        yes_no(&v["driver"]["connected"]),
        yes_no(&v["driver"]["io_running"])
    );
    out += "TX streams:\n";
    match v["tx"].as_array() {
        Some(a) if !a.is_empty() => {
            for t in a {
                out += &format!(
                    "  {:<8} {:<24} ch {:<6} -> {}:{}  {}  packets {}  underruns {}\n",
                    s(&t["id"]),
                    format!("\"{}\"", s(&t["name"])),
                    channel_range(&t["first_channel"], &t["channels"]),
                    s(&t["dest"]),
                    s(&t["port"]),
                    if t["enabled"].as_bool().unwrap_or(false) {
                        "on "
                    } else {
                        "off"
                    },
                    s(&t["packets"]),
                    s(&t["underruns"])
                );
            }
        }
        _ => out += "  (none)\n",
    }
    out += "RX streams:\n";
    match v["rx"].as_array() {
        Some(a) if !a.is_empty() => {
            for r in a {
                out += &format!(
                    "  {:<8} {:<24} ch {:<6} <- {}  {}  {}  packets {}  lost {}  late {}  early {}  malformed {}\n",
                    s(&r["id"]),
                    format!("\"{}\"", s(&r["name"])),
                    channel_range(&r["first_channel"], &r["channels"]),
                    s(&r["source"]),
                    if r["enabled"].as_bool().unwrap_or(false) { "on " } else { "off" },
                    if r["receiving"].as_bool().unwrap_or(false) { "receiving" } else { "no signal" },
                    s(&r["packets"]),
                    s(&r["lost"]),
                    s(&r["late"]),
                    s(&r["early"]),
                    s(&r["malformed"])
                );
            }
        }
        _ => out += "  (none)\n",
    }
    out
}

/// Human-readable `streams` output.
fn format_streams(v: &Value) -> String {
    let Some(list) = v.as_array().filter(|a| !a.is_empty()) else {
        return "no streams discovered\n".into();
    };
    let mut out = String::new();
    for d in list {
        out += &format!(
            "{:<28} {:<24} {}:{}  {} ch {} {} Hz {} ms  from {}{}  seen {} s ago\n",
            s(&d["id"]),
            format!("\"{}\"", s(&d["name"])),
            s(&d["dest"]),
            s(&d["port"]),
            s(&d["channels"]),
            s(&d["encoding"]),
            s(&d["sample_rate"]),
            s(&d["ptime_ms"]),
            s(&d["origin_ip"]),
            if d["local"].as_bool().unwrap_or(false) {
                " (local)"
            } else {
                ""
            },
            s(&d["last_seen_s"])
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn global_options() {
        let g = parse_global(words(&["--api", "http://x:1", "status", "--json"])).unwrap();
        assert_eq!(g.api, "http://x:1");
        assert!(g.json);
        assert_eq!(g.rest, words(&["status"]));
        let g = parse_global(words(&["--shm-name=/t", "shm", "meter"])).unwrap();
        assert_eq!(g.shm_name, "/t");
        assert_eq!(g.api, DEFAULT_API);
        assert!(parse_global(words(&["--api"])).is_err());
    }

    #[test]
    fn sub_options() {
        let o = Opts::parse(
            &words(&["--name", "Main", "--first-channel=3", "--channels", "2"]),
            &["name", "first-channel", "channels"],
        )
        .unwrap();
        assert_eq!(o.get("name"), Some("Main"));
        assert_eq!(o.required::<u32>("first-channel").unwrap(), 3);
        assert_eq!(o.required::<u32>("channels").unwrap(), 2);
        assert!(o.required::<u32>("port").is_err());
        assert!(Opts::parse(&words(&["--bogus", "1"]), &["name"]).is_err());
        assert!(Opts::parse(&words(&["--name"]), &["name"]).is_err());
        let bad = Opts::parse(&words(&["--channels", "x"]), &["channels"]).unwrap();
        assert!(bad
            .required::<u32>("channels")
            .unwrap_err()
            .contains("invalid"));
    }

    #[test]
    fn id_encoding() {
        assert_eq!(encode_id("tx-1"), "tx-1");
        assert_eq!(encode_id("a b/c"), "a%20b%2Fc");
    }

    #[test]
    fn status_formatting() {
        let v = json!({
            "version": "0.0.1", "hostname": "h", "interface": "en0", "ip": "10.0.0.2",
            "engine_state": 2, "uptime_s": 5,
            "clock": {"role": "follower", "mode": "auto", "locked": true, "gm_identity": "00-11",
                      "offset_ns": 12, "mean_path_delay_ns": 300, "epoch": 1},
            "driver": {"connected": true, "io_running": false},
            "tx": [{"id": "tx-1", "name": "h 1-8", "enabled": true, "first_channel": 1, "channels": 8,
                    "dest": "239.69.2.1", "port": 5004, "packets": 10, "underruns": 0}],
            "rx": []
        });
        let s = format_status(&v);
        assert!(s.contains("running (PTP locked)"));
        assert!(s.contains("role follower"));
        assert!(s.contains("ch 1-8"));
        assert!(s.contains("239.69.2.1:5004"));
        assert!(s.contains("RX streams:\n  (none)"));
        assert_eq!(format_streams(&json!([])), "no streams discovered\n");
        let d = format_streams(
            &json!([{"id": "1.2.3.4-5", "name": "X", "dest": "239.1.1.1", "port": 5004,
            "channels": 2, "encoding": "L24", "sample_rate": 48000, "ptime_ms": 1.0,
            "origin_ip": "1.2.3.4", "local": true, "last_seen_s": 3.0}]),
        );
        assert!(d.contains("(local)"));
        assert!(d.contains("239.1.1.1:5004"));
    }
}
