// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! `etheraudio`: command-line client for the EtherAudio engine (SPEC 8).

mod client;
mod shmtool;

use std::io::{BufRead, Write};
use std::time::Duration;

use serde_json::{json, Value};

use crate::client::{printable, CallError, Client, DEFAULT_API};

const USAGE: &str = "\
usage: etheraudio [--api URL] [--shm-name NAME] [--json] COMMAND

commands:
  status                                     engine, clock, audio device and stream status
  device                                     channel counts, latency, Core Audio in sync
  device channels OUTPUTS INPUTS [--prune] [--yes]
                                             change the audio device size (the engine restarts)
  device name [TEXT]                         show or set the name of this Mac on the network
  latency                                    receive buffer, playout delay, latency apps see
  latency set MS                             receive buffer (0.25 to 100 ms; 5 is the default,
                                             at least 3 for EtherAudio and Dante sources)
  latency playout MS                         delay at the receiving device (output latency)
  names [outputs|inputs]                     channel names
  name output|input N TEXT                   name a channel (\"\" clears)
  sends                                      what this Mac sends
  send add NAME CHANNELS [--per-stream K] [--port P] [--disabled] [--yes]
                                             new send, CHANNELS like 1-32,40
  send add-channels ID CHANNELS [--yes]      add outputs at the end
  send fill ID POSITION OUTPUT [--yes]       put an output into an empty place
  send remove-channels ID CHANNELS           remove outputs (their places become silent)
  send rename ID NAME
  send enable|disable ID
  send compact ID [--yes]                    tidy up: remove the silent places
  send per-stream ID K [--yes]               channels per network stream (1 to 8)
  send stream ID PART [--dest IP] [--port P] [--name TEXT | --auto-name]
                                             set one network stream's address, port or name
  send rm ID [--yes]
  sources                                    network sources (key, device, name, channels,
                                             state, clock)
  source add --sdp-file F [--label L]        remember a source from an SDP file
  source label SOURCE TEXT                   rename a source (\"\" clears)
  source channel-label SOURCE N TEXT         name a source channel (\"\" clears)
  source rm SOURCE [--yes]                   forget a source and its routes
  host label HOST TEXT                       rename a device (\"\" clears)
  routes                                     every input: source, channel and state
  route INPUT SOURCE CHANNEL                 route one source channel to one input
  route map SOURCE[:FIRST] INPUT [--count N] route 1:1 starting at INPUT
  route map-host HOST INPUT                  route all sources of a device, in order
  route clear INPUT[-LAST]
  route clear-source SOURCE                  remove every route from one source
  route clear-all --yes
  presets
  preset save NAME [--replace]
  preset load NAME [--yes]                   shows what changes, asks unless --yes
  preset rm NAME
  lock | unlock                              lock routing against changes
  node-id reset --yes                        make a new EtherAudio identity (copied Macs)
  streams                                    streams announced on the network (SAP)
  interface                                  configured and current network interface
  interface set NAME | interface auto        choose the network interface
  network                                    network check: adapter, link, IGMP querier and
                                             refresh, priority markings, firewall, clock
                                             timing, receive stops, findings with fixes
  network qos aes67|dante|dante_cs7          priority markings (applies at once); keep
                                             aes67 unless the switch is set up for Dante;
                                             dante gives clock and audio one class
  network querier auto|on|off                backup IGMP querier
  network refresh on|off                     keep EtherAudio's multicast subscriptions alive
  shm tone [--channel 1] [--freq 1000] [--level -12] [--duration S]
                                             fake driver: sine into the play ring
  shm meter [--duration S] [--interval-ms MS]
                                             print input (rec ring) peaks
  version

options:
  --api URL        engine API (default http://127.0.0.1:47800)
  --shm-name NAME  POSIX shared memory name (default /etheraudio-v2)
  --json           print the API JSON
";

/// The trade-off note of SPEC 8.
pub const LATENCY_NOTE: &str =
    "Larger survives a busier network; smaller cuts delay. EtherAudio and Dante sources need at least 3 ms.";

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

/// Options of a sub-command: `--key value` pairs, boolean flags and
/// positional words.
#[derive(Debug, Default)]
struct Opts {
    pairs: Vec<(String, String)>,
    flags: Vec<String>,
    positional: Vec<String>,
}

impl Opts {
    fn parse(words: &[String], with_values: &[&str], flags: &[&str]) -> Result<Opts, String> {
        let mut o = Opts::default();
        let mut i = 0;
        while i < words.len() {
            let w = &words[i];
            if let Some(stripped) = w.strip_prefix("--").filter(|s| !s.is_empty()) {
                if flags.contains(&stripped) {
                    o.flags.push(stripped.to_owned());
                    i += 1;
                    continue;
                }
                let (k, v) = match stripped.split_once('=') {
                    Some((k, v)) => (k.to_owned(), v.to_owned()),
                    None => {
                        i += 1;
                        let v = words.get(i).ok_or_else(|| format!("{w} needs a value"))?;
                        (stripped.to_owned(), v.clone())
                    }
                };
                if !with_values.contains(&k.as_str()) {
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

    fn flag(&self, k: &str) -> bool {
        self.flags.iter().any(|f| f == k)
    }

    fn num<T: std::str::FromStr>(&self, k: &str) -> Result<Option<T>, String> {
        self.get(k)
            .map(|v| {
                v.parse::<T>()
                    .map_err(|_| format!("--{k}: invalid number {v:?}"))
            })
            .transpose()
    }
}

/// How the command failed: a message and the exit status.
#[derive(Debug, PartialEq)]
struct Fail {
    code: i32,
    msg: String,
}

impl From<String> for Fail {
    fn from(msg: String) -> Fail {
        Fail { code: 1, msg }
    }
}

impl From<&str> for Fail {
    fn from(msg: &str) -> Fail {
        Fail {
            code: 1,
            msg: msg.to_owned(),
        }
    }
}

impl From<CallError> for Fail {
    fn from(e: CallError) -> Fail {
        if e.status == 423 {
            return Fail {
                code: 3,
                msg: printable(e.body["error"].as_str().unwrap_or(&e.message)),
            };
        }
        Fail {
            code: 1,
            msg: e.message,
        }
    }
}

fn usage_err(msg: impl Into<String>) -> Fail {
    Fail {
        code: 2,
        msg: format!("{}\n\n{USAGE}", msg.into()),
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
    if let Err(f) = run(&g) {
        eprintln!("etheraudio: {}", f.msg);
        std::process::exit(f.code);
    }
}

/// Asks a yes/no question on the terminal (default no).
fn ask(question: &str) -> bool {
    print!("{question} [y/N] ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    if std::io::stdin().lock().read_line(&mut line).is_err() {
        return false;
    }
    matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

/// Sends a request; on a 409 that asks for `confirm` (bandwidth, Wi-Fi)
/// prints the message and resends with `"confirm": true` if the user (or
/// `--yes`) agrees.
fn call_confirmed(
    c: &Client,
    method: &str,
    path: &str,
    mut body: Value,
    yes: bool,
) -> Result<Value, Fail> {
    match c.call(method, path, Some(&body)) {
        Err(e) if e.status == 409 && e.body["confirm"].is_string() => {
            let msg = printable(e.body["error"].as_str().unwrap_or(""));
            println!("{msg}");
            if !yes && !ask("Send anyway?") {
                return Err("cancelled".into());
            }
            body["confirm"] = json!(true);
            Ok(c.call(method, path, Some(&body))?)
        }
        r => Ok(r?),
    }
}

/// What `send per-stream` prints before it asks (the UI's warning).
fn per_stream_warning(send: &Value) -> String {
    format!(
        "Channels move to other network streams. Devices receiving {} may need to be routed again.",
        s(&send["name"])
    )
}

/// The body of PATCH sends/{id}/streams/{part} from `send stream` options.
fn stream_patch_body(o: &Opts) -> Result<Value, String> {
    let mut body = json!({});
    if let Some(d) = o.get("dest") {
        let d = d.trim();
        if d.parse::<std::net::Ipv4Addr>().is_err() {
            return Err(format!(
                "--dest: {d:?} is not an IPv4 address (like 239.69.20.9)"
            ));
        }
        body["dest"] = json!(d);
    }
    if let Some(p) = o.num::<u16>("port")? {
        body["port"] = json!(p);
    }
    match (o.get("name"), o.flag("auto-name")) {
        (Some(_), true) => return Err("use either --name or --auto-name, not both".into()),
        (Some(n), false) => body["name"] = json!(n),
        (None, true) => body["name"] = Value::Null,
        (None, false) => {}
    }
    if body.as_object().is_some_and(|m| m.is_empty()) {
        return Err("nothing to change: give --dest, --port, --name or --auto-name".into());
    }
    Ok(body)
}

fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

/// Percent-encodes an id, key or name for a URL path segment.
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

/// A server-supplied value for human-readable output, made safe for the
/// terminal ([`printable`]).
fn s(v: &Value) -> String {
    match v {
        Value::String(s) => printable(s),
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

fn parse_u32(w: &str, what: &str) -> Result<u32, Fail> {
    w.parse()
        .map_err(|_| usage_err(format!("{what} must be a number, not {w:?}")))
}

fn parse_ms(w: &str) -> Result<f64, Fail> {
    w.trim_end_matches("ms")
        .trim()
        .parse()
        .map_err(|_| usage_err(format!("{w:?} is not a number of milliseconds")))
}

/// Resolves a source argument (SPEC 8): a key first, then a unique display
/// name or label (case-insensitive). An ambiguous name lists the
/// candidates (exit 2).
fn resolve_source(sources: &Value, arg: &str) -> Result<String, Fail> {
    let list = sources.as_array().cloned().unwrap_or_default();
    if list.iter().any(|x| x["key"] == arg) {
        return Ok(arg.to_owned());
    }
    let lower = arg.to_lowercase();
    let hits: Vec<&Value> = list
        .iter()
        .filter(|x| {
            ["display_name", "name", "label"]
                .iter()
                .any(|k| x[*k].as_str().is_some_and(|n| n.to_lowercase() == lower))
        })
        .collect();
    match hits.as_slice() {
        [one] => Ok(one["key"].as_str().unwrap_or_default().to_owned()),
        [] => Err(format!(
            "no source called {:?}; see 'etheraudio sources'",
            printable(arg)
        )
        .into()),
        many => Err(Fail {
            code: 2,
            msg: format!(
                "{:?} matches several sources; use a key:\n{}",
                printable(arg),
                many.iter()
                    .map(|x| format!(
                        "  {}  {} on {}",
                        s(&x["key"]),
                        s(&x["display_name"]),
                        s(&x["host"])
                    ))
                    .collect::<Vec<_>>()
                    .join("\n")
            ),
        }),
    }
}

/// Resolves a host argument: a host key, else a unique current label.
fn resolve_host(hosts: &Value, arg: &str) -> Result<String, Fail> {
    let list = hosts.as_array().cloned().unwrap_or_default();
    if list.iter().any(|h| h["key"] == arg) {
        return Ok(arg.to_owned());
    }
    let lower = arg.to_lowercase();
    let hits: Vec<&Value> = list
        .iter()
        .filter(|h| {
            h["label"]
                .as_str()
                .is_some_and(|l| l.to_lowercase() == lower)
        })
        .collect();
    match hits.as_slice() {
        [one] => Ok(one["key"].as_str().unwrap_or_default().to_owned()),
        [] => Err(format!(
            "no device called {:?}; see 'etheraudio sources'",
            printable(arg)
        )
        .into()),
        many => Err(Fail {
            code: 2,
            msg: format!(
                "{:?} matches several devices; use a key:\n{}",
                printable(arg),
                many.iter()
                    .map(|h| format!("  {}  {}", s(&h["key"]), s(&h["label"])))
                    .collect::<Vec<_>>()
                    .join("\n")
            ),
        }),
    }
}

fn run(g: &Global) -> Result<(), Fail> {
    let words: Vec<&str> = g.rest.iter().map(String::as_str).collect();
    let client = || Client::new(&g.api);
    let show = |v: &Value, human: String| {
        if g.json {
            println!("{}", pretty(v));
        } else {
            print!("{human}");
        }
    };
    match words.as_slice() {
        [] | ["help"] | ["--help"] | ["-h"] => {
            print!("{USAGE}");
            Ok(())
        }
        ["version"] | ["--version"] | ["-V"] => {
            println!("etheraudio {}", ea_core::VERSION);
            Ok(())
        }
        ["tx" | "rx", "add" | "rm", ..] => Err(Fail {
            code: 2,
            msg: "removed in 0.0.2: use 'etheraudio send add' and 'etheraudio route'".into(),
        }),
        ["status"] => {
            let v = client().get("status")?;
            show(&v, format_status(&v));
            Ok(())
        }
        ["device"] => {
            let v = client().get("device")?;
            show(&v, format_device(&v));
            Ok(())
        }
        ["device", "channels", ..] => {
            let o = Opts::parse(&g.rest[2..], &[], &["prune", "yes"])?;
            let [outs, ins] = o.positional.as_slice() else {
                return Err(usage_err("device channels OUTPUTS INPUTS"));
            };
            let (p, r) = (parse_u32(outs, "OUTPUTS")?, parse_u32(ins, "INPUTS")?);
            println!(
                "EtherAudio will restart and the audio device will change to {p} outputs and {r} \
                 inputs. Apps using EtherAudio may need to be restarted."
            );
            if !o.flag("yes") && !ask("Continue?") {
                return Err("cancelled".into());
            }
            let body = json!({ "outputs": p, "inputs": r, "prune": o.flag("prune") });
            match client().call("PUT", "device/channels", Some(&body)) {
                Ok(v) => {
                    if g.json {
                        println!("{}", pretty(&v));
                    } else if v["restart_pending"].as_bool().unwrap_or(false) {
                        println!("Restarting EtherAudio with {p} outputs and {r} inputs.");
                    } else {
                        println!("The audio device already has {p} outputs and {r} inputs.");
                    }
                    Ok(())
                }
                Err(e) if e.status == 409 && e.body["conflicts"].is_object() => {
                    Err(format_conflicts(&e.body).into())
                }
                Err(e) => Err(e.into()),
            }
        }
        ["device", "name"] => {
            let v = client().get("status")?;
            println!("{}", s(&v["device_name"]));
            Ok(())
        }
        ["device", "name", text] => {
            let c = client();
            let mut cfg = c.get("config")?;
            cfg["device_name"] = json!(text);
            c.call("PUT", "config", Some(&cfg))?;
            println!("Name of this Mac on the network: {}", printable(text));
            Ok(())
        }
        ["latency"] => {
            let v = client().get("device")?;
            show(&v, format_latency(&v));
            Ok(())
        }
        ["latency", "set", ms] => {
            let v = client().call(
                "PUT",
                "device/latency",
                Some(&json!({ "rx_latency_ms": parse_ms(ms)? })),
            )?;
            show(&v, format_latency(&v));
            Ok(())
        }
        ["latency", "playout", ms] => {
            let v = client().call(
                "PUT",
                "device/latency",
                Some(&json!({ "playout_latency_ms": parse_ms(ms)? })),
            )?;
            show(&v, format_latency(&v));
            Ok(())
        }
        ["names"] | ["names", "outputs" | "inputs"] => {
            let v = client().get("channel-names")?;
            let which = words.get(1).copied();
            show(&v, format_names(&v, which));
            Ok(())
        }
        ["name", dir @ ("output" | "input"), n, text] => {
            let n = parse_u32(n, "N")?;
            let key = format!("{dir}s");
            let body = json!({ key: { n.to_string(): text } });
            client().call("PUT", "channel-names", Some(&body))?;
            if text.trim().is_empty() {
                println!("{} {n}: name cleared", capitalize(dir));
            } else {
                println!("{} {n}: {}", capitalize(dir), printable(text));
            }
            Ok(())
        }
        ["sends"] => {
            let v = client().get("sends")?;
            show(&v, format_sends(&v));
            Ok(())
        }
        ["send", "add", ..] => {
            let o = Opts::parse(&g.rest[2..], &["per-stream", "port"], &["disabled", "yes"])?;
            let [name, chans] = o.positional.as_slice() else {
                return Err(usage_err("send add NAME CHANNELS"));
            };
            let mut body =
                json!({ "name": name, "outputs": chans, "enabled": !o.flag("disabled") });
            if let Some(k) = o.num::<u32>("per-stream")? {
                body["channels_per_stream"] = json!(k);
            }
            if let Some(p) = o.num::<u16>("port")? {
                body["port"] = json!(p);
            }
            let v = call_confirmed(&client(), "POST", "sends", body, o.flag("yes"))?;
            show(&v, format_send(&v));
            Ok(())
        }
        ["send", "add-channels", ..] => {
            let o = Opts::parse(&g.rest[2..], &[], &["yes"])?;
            let [id, chans] = o.positional.as_slice() else {
                return Err(usage_err("send add-channels ID CHANNELS"));
            };
            let v = call_confirmed(
                &client(),
                "PATCH",
                &format!("sends/{}", encode_id(id)),
                json!({ "add_outputs": chans }),
                o.flag("yes"),
            )?;
            show(&v, format_send(&v));
            Ok(())
        }
        ["send", "fill", ..] => {
            let o = Opts::parse(&g.rest[2..], &[], &["yes"])?;
            let [id, pos, out] = o.positional.as_slice() else {
                return Err(usage_err("send fill ID POSITION OUTPUT"));
            };
            let (pos, out) = (parse_u32(pos, "POSITION")?, parse_u32(out, "OUTPUT")?);
            let c = client();
            let send = c.get(&format!("sends/{}", encode_id(id)))?;
            if !o.flag("yes") && !ask(&fill_question(&send, pos, out)) {
                return Err("cancelled".into());
            }
            let v = c.call(
                "PATCH",
                &format!("sends/{}", encode_id(id)),
                Some(&json!({ "place": [{ "position": pos, "output": out }] })),
            )?;
            show(&v, format_send(&v));
            Ok(())
        }
        ["send", "remove-channels", id, chans] => {
            let v = client().call(
                "PATCH",
                &format!("sends/{}", encode_id(id)),
                Some(&json!({ "remove_outputs": chans })),
            )?;
            show(&v, format_send(&v));
            Ok(())
        }
        ["send", "rename", id, name] => {
            let v = client().call(
                "PATCH",
                &format!("sends/{}", encode_id(id)),
                Some(&json!({ "name": name })),
            )?;
            show(&v, format_send(&v));
            Ok(())
        }
        ["send", op @ ("enable" | "disable"), id] => {
            let v = call_confirmed(
                &client(),
                "PATCH",
                &format!("sends/{}", encode_id(id)),
                json!({ "enabled": *op == "enable" }),
                false,
            )?;
            show(&v, format_send(&v));
            Ok(())
        }
        ["send", "compact", ..] => {
            let o = Opts::parse(&g.rest[2..], &[], &["yes"])?;
            let [id] = o.positional.as_slice() else {
                return Err(usage_err("send compact ID"));
            };
            println!("Tidy up removes the silent places. Channels after them move, so receivers may need re-routing.");
            if !o.flag("yes") && !ask("Continue?") {
                return Err("cancelled".into());
            }
            let v = client().call("POST", &format!("sends/{}/compact", encode_id(id)), None)?;
            show(&v, format_send(&v));
            Ok(())
        }
        ["send", "per-stream", ..] => {
            let o = Opts::parse(&g.rest[2..], &[], &["yes"])?;
            let [id, k] = o.positional.as_slice() else {
                return Err(usage_err("send per-stream ID K"));
            };
            let k = parse_u32(k, "K")?;
            let c = client();
            let send = c.get(&format!("sends/{}", encode_id(id)))?;
            println!("{}", per_stream_warning(&send));
            if !o.flag("yes") && !ask("Continue?") {
                return Err("cancelled".into());
            }
            let v = call_confirmed(
                &c,
                "PATCH",
                &format!("sends/{}", encode_id(id)),
                json!({ "channels_per_stream": k }),
                o.flag("yes"),
            )?;
            show(&v, format_send(&v));
            Ok(())
        }
        ["send", "stream", ..] => {
            let o = Opts::parse(&g.rest[2..], &["dest", "port", "name"], &["auto-name"])?;
            let [id, part] = o.positional.as_slice() else {
                return Err(usage_err(
                    "send stream ID PART [--dest IP] [--port P] [--name TEXT | --auto-name]",
                ));
            };
            let part = parse_u32(part, "PART")?;
            let body = stream_patch_body(&o)?;
            let v = client().call(
                "PATCH",
                &format!("sends/{}/streams/{part}", encode_id(id)),
                Some(&body),
            )?;
            show(&v, format_send(&v));
            Ok(())
        }
        ["send", "rm", ..] => {
            let o = Opts::parse(&g.rest[2..], &[], &["yes"])?;
            let [id] = o.positional.as_slice() else {
                return Err(usage_err("send rm ID"));
            };
            let c = client();
            let send = c.get(&format!("sends/{}", encode_id(id)))?;
            if !o.flag("yes")
                && !ask(&format!(
                    "Delete {}? Receivers lose these {} channels.",
                    s(&send["name"]),
                    s(&send["channel_count"])
                ))
            {
                return Err("cancelled".into());
            }
            let v = c.call("DELETE", &format!("sends/{}", encode_id(id)), None)?;
            if g.json {
                println!("{}", pretty(&v));
            } else {
                println!(
                    "Deleted {}; {} route(s) on this Mac removed.",
                    s(&send["name"]),
                    s(&v["removed_routes"])
                );
            }
            Ok(())
        }
        ["sources"] => {
            let v = client().get("sources")?;
            show(&v, format_sources(&v));
            Ok(())
        }
        ["source", "add", ..] => {
            let o = Opts::parse(&g.rest[2..], &["sdp-file", "label"], &[])?;
            let f = o
                .get("sdp-file")
                .ok_or_else(|| usage_err("source add --sdp-file F"))?;
            let sdp = std::fs::read_to_string(f).map_err(|e| format!("reading {f}: {e}"))?;
            let mut body = json!({ "sdp": sdp });
            if let Some(l) = o.get("label") {
                body["label"] = json!(l);
            }
            let v = client().call("POST", "sources", Some(&body))?;
            if g.json {
                println!("{}", pretty(&v));
            } else {
                println!(
                    "Added source {} ({}), key {}",
                    s(&v["display_name"]),
                    s(&v["channels"]),
                    s(&v["key"])
                );
            }
            Ok(())
        }
        ["source", "label", src, text] => {
            let c = client();
            let key = resolve_source(&c.get("sources")?, src)?;
            let label = if text.trim().is_empty() {
                Value::Null
            } else {
                json!(text)
            };
            let v = c.call(
                "PATCH",
                &format!("sources/{}", encode_id(&key)),
                Some(&json!({ "label": label })),
            )?;
            println!("{}: {}", s(&v["key"]), s(&v["display_name"]));
            Ok(())
        }
        ["source", "channel-label", src, n, text] => {
            let c = client();
            let key = resolve_source(&c.get("sources")?, src)?;
            let n = parse_u32(n, "N")?;
            let body = json!({ "channel_labels": { n.to_string(): text } });
            c.call(
                "PATCH",
                &format!("sources/{}", encode_id(&key)),
                Some(&body),
            )?;
            println!(
                "{} channel {n}: {}",
                printable(&key),
                if text.is_empty() {
                    "-".into()
                } else {
                    printable(text)
                }
            );
            Ok(())
        }
        ["source", "rm", ..] => {
            let o = Opts::parse(&g.rest[2..], &[], &["yes"])?;
            let [src] = o.positional.as_slice() else {
                return Err(usage_err("source rm SOURCE"));
            };
            let c = client();
            let list = c.get("sources")?;
            let key = resolve_source(&list, src)?;
            let name = list
                .as_array()
                .and_then(|a| a.iter().find(|x| x["key"] == key.as_str()))
                .map(|x| s(&x["display_name"]))
                .unwrap_or_default();
            if !o.flag("yes") && !ask(&format!("Forget {name}? Its routes are removed.")) {
                return Err("cancelled".into());
            }
            let v = c.call("DELETE", &format!("sources/{}", encode_id(&key)), None)?;
            println!(
                "Forgot {name}; {} route(s) removed.",
                v["before"].as_array().map(Vec::len).unwrap_or(0)
            );
            Ok(())
        }
        ["host", "label", host, text] => {
            let c = client();
            let m = c.get("matrix")?;
            let key = resolve_host(&m["hosts"], host)?;
            let label = if text.trim().is_empty() {
                Value::Null
            } else {
                json!(text)
            };
            let v = c.call(
                "PATCH",
                &format!("hosts/{}", encode_id(&key)),
                Some(&json!({ "label": label })),
            )?;
            println!("{}: {}", s(&v["key"]), s(&v["label"]));
            Ok(())
        }
        ["routes"] => {
            let m = client().get("matrix")?;
            show(&m, format_routes(&m));
            Ok(())
        }
        ["route", "map", ..] => {
            let o = Opts::parse(&g.rest[2..], &["count"], &[])?;
            let [src, input] = o.positional.as_slice() else {
                return Err(usage_err("route map SOURCE[:FIRST] INPUT"));
            };
            let c = client();
            let sources = c.get("sources")?;
            let (name, first) = split_first(&sources, src)?;
            let key = resolve_source(&sources, &name)?;
            let mut op = json!({ "op": "map", "source": key, "first_channel": first,
                "first_input": parse_u32(input, "INPUT")? });
            if let Some(n) = o.num::<u32>("count")? {
                op["count"] = json!(n);
            }
            let v = c.call("POST", "routes/batch", Some(&json!({ "ops": [op] })))?;
            show(&v, format_batch(&v));
            Ok(())
        }
        ["route", "map-host", host, input] => {
            let c = client();
            let m = c.get("matrix")?;
            let key = resolve_host(&m["hosts"], host)?;
            let op =
                json!({ "op": "map_host", "host": key, "first_input": parse_u32(input, "INPUT")? });
            let v = c.call("POST", "routes/batch", Some(&json!({ "ops": [op] })))?;
            show(&v, format_batch(&v));
            Ok(())
        }
        ["route", "clear", range] => {
            let (a, b) = match range.split_once('-') {
                Some((a, b)) => (parse_u32(a, "INPUT")?, parse_u32(b, "LAST")?),
                None => {
                    let a = parse_u32(range, "INPUT")?;
                    (a, a)
                }
            };
            if b < a {
                return Err(usage_err("route clear INPUT[-LAST] with LAST >= INPUT"));
            }
            let op = json!({ "op": "clear", "input": a, "count": b - a + 1 });
            let v = client().call("POST", "routes/batch", Some(&json!({ "ops": [op] })))?;
            show(&v, format_batch(&v));
            Ok(())
        }
        ["route", "clear-source", src] => {
            let c = client();
            let key = resolve_source(&c.get("sources")?, src)?;
            let op = json!({ "op": "clear_source", "source": key });
            let v = c.call("POST", "routes/batch", Some(&json!({ "ops": [op] })))?;
            show(&v, format_batch(&v));
            Ok(())
        }
        ["route", "clear-all", ..] => {
            let o = Opts::parse(&g.rest[2..], &[], &["yes"])?;
            if !o.flag("yes") {
                return Err(usage_err("route clear-all needs --yes"));
            }
            let v = client().call(
                "POST",
                "routes/batch",
                Some(&json!({ "ops": [{ "op": "clear_all" }] })),
            )?;
            show(&v, format_batch(&v));
            Ok(())
        }
        ["route", input, src, ch] => {
            let c = client();
            let key = resolve_source(&c.get("sources")?, src)?;
            let op = json!({ "op": "set", "input": parse_u32(input, "INPUT")?, "source": key,
                "channel": parse_u32(ch, "CHANNEL")? });
            let v = c.call("POST", "routes/batch", Some(&json!({ "ops": [op] })))?;
            show(&v, format_batch(&v));
            Ok(())
        }
        ["presets"] => {
            let v = client().get("presets")?;
            show(&v, format_presets(&v));
            Ok(())
        }
        ["preset", "save", ..] => {
            let o = Opts::parse(&g.rest[2..], &[], &["replace"])?;
            let [name] = o.positional.as_slice() else {
                return Err(usage_err("preset save NAME"));
            };
            let v = client().call(
                "POST",
                "presets",
                Some(&json!({ "name": name, "replace": o.flag("replace") })),
            )?;
            println!(
                "Saved preset {} ({} routes).",
                s(&v["name"]),
                s(&v["routes"])
            );
            Ok(())
        }
        ["preset", "load", ..] => {
            let o = Opts::parse(&g.rest[2..], &[], &["yes"])?;
            let [name] = o.positional.as_slice() else {
                return Err(usage_err("preset load NAME"));
            };
            let c = client();
            let path = format!("presets/{}/apply", encode_id(name));
            let dry = c.call("POST", &path, Some(&json!({ "dry_run": true })))?;
            println!("{}", preset_preview(&dry));
            if !o.flag("yes") && !ask(&format!("Load preset {}?", printable(name))) {
                return Err("cancelled".into());
            }
            let v = c.call("POST", &path, Some(&json!({})))?;
            if g.json {
                println!("{}", pretty(&v));
            } else {
                println!("Loaded preset {}.", printable(name));
            }
            Ok(())
        }
        ["preset", "rm", name] => {
            client().call("DELETE", &format!("presets/{}", encode_id(name)), None)?;
            println!("Deleted preset {}.", printable(name));
            Ok(())
        }
        ["lock"] | ["unlock"] => {
            let locked = words[0] == "lock";
            client().call("PUT", "lock", Some(&json!({ "locked": locked })))?;
            println!(
                "{}",
                if locked {
                    "Routing is locked."
                } else {
                    "Routing is unlocked."
                }
            );
            Ok(())
        }
        ["node-id", "reset", ..] => {
            let o = Opts::parse(&g.rest[2..], &[], &["yes"])?;
            if !o.flag("yes") {
                return Err(usage_err(
                    "node-id reset needs --yes. Other Macs will see this Mac's sends as new sources \
                     and their routes to this Mac must be set up again. Do this only on a Mac that \
                     was copied from another one.",
                ));
            }
            let v = client().call(
                "POST",
                "node-id/regenerate",
                Some(&json!({ "confirm": true })),
            )?;
            println!("New EtherAudio identity: {}", s(&v["node_id"]));
            Ok(())
        }
        ["streams"] => {
            let v = client().get("discovered")?;
            show(&v, format_streams(&v));
            Ok(())
        }
        ["interface"] => {
            let c = client();
            let cfg = c.get("config")?;
            let st = c.get("status")?;
            let list = c.get("interfaces")?;
            show(&list, format_interfaces(&cfg, &st, &list));
            Ok(())
        }
        ["interface", "set", name] => set_interface(&client(), name),
        ["network"] => {
            let v = client().get("network")?;
            show(&v, format_network(&v));
            Ok(())
        }
        ["network", "qos" | "querier" | "refresh", value] => {
            let body = network_put_body(words[1], value).map_err(usage_err)?;
            let v = client().call("PUT", "network", Some(&body))?;
            show(&v, format_network_change(words[1], &v));
            Ok(())
        }
        ["network", ..] => Err(usage_err(
            "network qos aes67|dante|dante_cs7, network querier auto|on|off or \
             network refresh on|off",
        )),
        ["interface", "auto"] => set_interface(&client(), ""),
        ["shm", "tone", ..] => {
            let o = Opts::parse(&g.rest[2..], &["channel", "freq", "level", "duration"], &[])?;
            let opts = shmtool::ToneOpts {
                channel: o.num("channel")?.unwrap_or(1),
                freq_hz: o.num("freq")?.unwrap_or(1000.0),
                level_db: o.num("level")?.unwrap_or(-12.0),
                duration: o.num::<f64>("duration")?.map(Duration::from_secs_f64),
            };
            Ok(shmtool::tone(&g.shm_name, &opts)?)
        }
        ["shm", "meter", ..] => {
            let o = Opts::parse(&g.rest[2..], &["duration", "interval-ms"], &[])?;
            let d = o.num::<f64>("duration")?.map(Duration::from_secs_f64);
            let i = Duration::from_millis(o.num::<u64>("interval-ms")?.unwrap_or(200).max(10));
            Ok(shmtool::meter(&g.shm_name, d, i)?)
        }
        _ => Err(usage_err(format!("unknown command {:?}", g.rest.join(" ")))),
    }
}

/// `SOURCE[:FIRST]`: a trailing `:N` is the first channel unless the whole
/// argument names a source (names like "CL5 : 1" contain colons).
fn split_first(sources: &Value, arg: &str) -> Result<(String, u32), Fail> {
    if resolve_source(sources, arg).is_ok() {
        return Ok((arg.to_owned(), 1));
    }
    if let Some((name, n)) = arg.rsplit_once(':') {
        if let Ok(n) = n.trim().parse::<u32>() {
            return Ok((name.trim_end().to_owned(), n));
        }
    }
    Ok((arg.to_owned(), 1))
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Changes the configured interface (the engine validates the name and
/// restarts itself to use it, SPEC 7.1).
fn set_interface(client: &Client, name: &str) -> Result<(), Fail> {
    let cfg = client.get("config")?;
    let new = with_interface(cfg, name)?;
    client.call("PUT", "config", Some(&new))?;
    if name.is_empty() {
        println!("network interface: automatic selection");
    } else {
        println!("network interface: {}", printable(name));
    }
    println!("the engine restarts within a few seconds if this selects another interface");
    Ok(())
}

/// The config with `interface` replaced.
fn with_interface(mut cfg: Value, name: &str) -> Result<Value, String> {
    let obj = cfg
        .as_object_mut()
        .ok_or("unexpected config from the engine")?;
    obj.insert("interface".into(), json!(name));
    Ok(cfg)
}

/// The `PUT network` body for `etheraudio network WHAT VALUE`.
fn network_put_body(what: &str, value: &str) -> Result<Value, String> {
    match (what, value) {
        ("qos", "aes67" | "dante" | "dante_cs7") => Ok(json!({ "qos": value })),
        ("qos", _) => Err(format!(
            "network qos: {:?} is not aes67, dante or dante_cs7",
            printable(value)
        )),
        ("querier", "auto" | "on" | "off") => Ok(json!({ "igmp_querier": value })),
        ("querier", _) => Err(format!(
            "network querier: {:?} is not auto, on or off",
            printable(value)
        )),
        ("refresh", "on" | "off") => Ok(json!({ "igmp_refresh": value == "on" })),
        ("refresh", _) => Err(format!(
            "network refresh: {:?} is not on or off",
            printable(value)
        )),
        _ => Err(format!("network {}: unknown setting", printable(what))),
    }
}

/// "audio DSCP 34, clock DSCP 46" from the `qos` object of `GET network`.
fn markings_text(q: &Value) -> String {
    let clock = if q["ptp_event_dscp"] == q["ptp_general_dscp"] {
        format!("clock DSCP {}", s(&q["ptp_event_dscp"]))
    } else {
        format!(
            "clock DSCP {} (timing messages) and {} (others)",
            s(&q["ptp_event_dscp"]),
            s(&q["ptp_general_dscp"])
        )
    };
    format!(
        "{}: audio DSCP {}, {clock}",
        s(&q["label"]),
        s(&q["audio_dscp"])
    )
}

/// Sockets whose `IP_TOS` setting is not the profile's (normally none).
fn markings_not_applied(q: &Value) -> Vec<String> {
    let dscp = |t: &Value| t.as_u64().map(|t| t >> 2);
    let mut out = Vec::new();
    for a in q["socket_tos"]["audio"].as_array().into_iter().flatten() {
        if dscp(&a["tos"]) != q["audio_dscp"].as_u64() {
            out.push(format!("audio {}", s(&a["stream"])));
        }
    }
    for (k, want) in [
        ("ptp_event", "ptp_event_dscp"),
        ("ptp_general", "ptp_general_dscp"),
        ("ptp_event_unicast", "ptp_event_dscp"),
        ("ptp_general_unicast", "ptp_general_dscp"),
    ] {
        let t = &q["socket_tos"][k];
        if !t.is_null() && dscp(t) != q[want].as_u64() {
            out.push(k.replace('_', " "));
        }
    }
    out
}

/// "Realtek USB 10/100/1000 LAN (0bda:8153), USB 3 (5 Gbit/s), through
/// 1 USB hub" from `interface.usb`.
fn usb_line(u: &Value) -> String {
    let mut name: Vec<String> = ["vendor", "product"]
        .iter()
        .filter_map(|k| u[*k].as_str().map(printable))
        .collect();
    if let (Some(v), Some(p)) = (u["vendor_id"].as_str(), u["product_id"].as_str()) {
        name.push(format!("({}:{})", printable(v), printable(p)));
    }
    let mut parts = vec![name.join(" ")];
    if let Some(t) = u["speed_text"].as_str() {
        parts.push(printable(t));
    }
    match u["hubs"].as_u64() {
        Some(1) => parts.push("through 1 USB hub".into()),
        Some(n) if n > 1 => parts.push(format!("through {n} USB hubs")),
        _ => {}
    }
    parts.retain(|p| !p.is_empty());
    parts.join(", ")
}

/// The adapter, link and traffic lines of `network`.
fn format_interface(i: &Value, traffic: &Value) -> String {
    let mut adapter = s(&i["kind_text"]);
    if i["usb"].is_object() {
        let u = usb_line(&i["usb"]);
        if !u.is_empty() {
            adapter += &format!(", {u}");
        }
    } else if let Some(c) = i["controller"].as_str() {
        adapter += &format!(", {}", printable(c));
    }
    let mut out = format!("Adapter:  {adapter}\n");
    if i["kind"] == "loopback" {
        out += &format!("Link:     MTU {}\n", s(&i["mtu"]));
        return out;
    }
    let mut link = Vec::new();
    if i["link_active"] == false {
        link.push("down".to_owned());
    } else {
        link.push(match i["speed_mbps"].as_u64() {
            Some(m) => format!("{m} Mbit/s"),
            None => "speed not reported".into(),
        });
        match i["duplex"].as_str() {
            Some(d) => link.push(format!("{} duplex", printable(d))),
            None => link.push("duplex not reported".into()),
        }
    }
    link.push(format!("MTU {}", s(&i["mtu"])));
    match i["eee"].as_bool() {
        Some(true) => link.push("energy saving (EEE) on".into()),
        Some(false) => link.push("energy saving off".into()),
        None => {}
    }
    out += &format!("Link:     {}\n", link.join(", "));
    if let (Some(r), Some(t)) = (traffic["rx_mbps"].as_f64(), traffic["tx_mbps"].as_f64()) {
        out += &format!("Traffic:  in {r:.1} Mbit/s, out {t:.1} Mbit/s\n");
    }
    out
}

/// The firewall, clock and findings part of `network`.
fn format_check(v: &Value) -> String {
    let mut out = String::new();
    let fw = &v["firewall"];
    if fw.is_object() {
        let state = match fw["state"].as_str() {
            Some("off") => "off".to_owned(),
            Some("on") => match fw["engine_allowed"].as_bool() {
                Some(true) => "on, allows EtherAudio".into(),
                Some(false) => "on, blocks EtherAudio".into(),
                None => "on".into(),
            },
            Some("block_all") => "blocks all incoming connections".into(),
            _ => "unknown".into(),
        };
        out += &format!("Firewall: {state}\n");
    }
    let p = &v["ptp"];
    if p["enabled"] == true {
        let min = p["window_min"].as_u64().unwrap_or(60);
        let when = if min >= 60 {
            "in the last hour".to_owned()
        } else {
            format!("in the last {min} min")
        };
        out += &format!(
            "Clock:    {} late clock messages ignored and {} clock jumps {when}\n",
            s(&p["outliers_ignored"]),
            s(&p["steps"])
        );
    } else if p.is_object() {
        out += "Clock:    PTP is off\n";
    }
    if let Some(stops) = v["receive"]["stops"].as_array() {
        let open = stops.iter().filter(|x| x["recovered"] == false).count();
        if !stops.is_empty() {
            out += &format!(
                "Receive:  {} stop{} in the last 24 hours{}\n",
                stops.len(),
                if stops.len() == 1 { "" } else { "s" },
                if open > 0 {
                    format!(", {open} not back yet")
                } else {
                    String::new()
                }
            );
        }
    }
    if let Some(list) = v["findings"].as_array() {
        out += "Findings:\n";
        for f in list {
            let sev = match f["severity"].as_str() {
                Some("bad") => "BAD ",
                Some("warn") => "warn",
                Some("info") => "info",
                _ => "ok  ",
            };
            out += &format!("  {sev}  {}\n", s(&f["title"]));
            if let Some(fix) = f["fix"].as_str() {
                out += &format!("        Fix: {}\n", printable(fix));
            }
        }
    }
    out
}

/// Human-readable `network` output.
fn format_network(v: &Value) -> String {
    let q = &v["qos"];
    let g = &v["igmp"];
    let text = |t: &Value| {
        if t.is_null() {
            "starting".to_owned()
        } else {
            s(t)
        }
    };
    let i = &v["interface"];
    let mut out = String::new();
    if i.is_object() {
        out += &format!(
            "Network check for {} ({}), checked {} s ago\n",
            s(&i["name"]),
            s(&i["ip"]),
            s(&v["checked_s_ago"])
        );
        out += &format_interface(i, &v["traffic"]);
    } else if v.get("checked_s_ago").is_some() {
        out += "Network check: starting\n";
    }
    out += &format!("Markings: {}\n", markings_text(q));
    let off = markings_not_applied(q);
    if !off.is_empty() {
        out += &format!(
            "          not set on: {} (see the engine log)\n",
            off.join(", ")
        );
    }
    out += &format!(
        "Querier:  {} (setting: {})\nRefresh:  {} (setting: {})\n",
        text(&g["querier"]["text"]),
        s(&v["settings"]["igmp_querier"]),
        text(&g["refresh"]["text"]),
        if v["settings"]["igmp_refresh"] == false {
            "off"
        } else {
            "on"
        }
    );
    if i.is_object() {
        out += &format_check(v);
    }
    out
}

/// What `etheraudio network qos|querier|refresh` prints after the change.
fn format_network_change(what: &str, v: &Value) -> String {
    match what {
        "qos" => {
            let mut out = format!(
                "Priority markings: {}. Applied at once, no restart.\n",
                markings_text(&v["qos"])
            );
            if v["settings"]["qos"] != "aes67" {
                out += "Audio is now marked DSCP 46, for a switch that gives DSCP 46 top \
                        priority. Dante devices with current firmware use the AES67 markings in \
                        AES67 mode, so keep aes67 unless the switch is set up for Dante.\n";
            }
            out
        }
        "querier" => format!(
            "Backup IGMP querier: {}\n{}\n",
            s(&v["settings"]["igmp_querier"]),
            s(&v["igmp"]["querier"]["text"])
        ),
        _ => format!(
            "Membership refresh: {}\n",
            if v["settings"]["igmp_refresh"] == true {
                "on"
            } else {
                "off"
            }
        ),
    }
}

/// Human-readable `interface` output.
fn format_interfaces(cfg: &Value, status: &Value, list: &Value) -> String {
    let configured = match cfg["interface"].as_str() {
        Some("") | None => "automatic".to_string(),
        Some(n) => printable(n),
    };
    let mut out = format!(
        "configured: {configured}\nin use:     {} ({})\n",
        s(&status["interface"]),
        s(&status["ip"])
    );
    if let Some(e) = status["interface_error"].as_str() {
        out += &format!("problem:    {}\n", printable(e));
    }
    out += "available:\n";
    match list.as_array() {
        Some(a) if !a.is_empty() => {
            for i in a {
                let mut notes = Vec::new();
                if i["selected"].as_bool().unwrap_or(false) {
                    notes.push("in use");
                }
                if i["wireless"].as_bool().unwrap_or(false) {
                    notes.push("Wi-Fi");
                }
                if i["loopback"].as_bool().unwrap_or(false) {
                    notes.push("loopback");
                }
                if !i["up"].as_bool().unwrap_or(true) {
                    notes.push("down");
                }
                if !i["multicast"].as_bool().unwrap_or(true) {
                    notes.push("no multicast");
                }
                let notes = if notes.is_empty() {
                    String::new()
                } else {
                    format!("  ({})", notes.join(", "))
                };
                out += &format!("  {:<10} {}{notes}\n", s(&i["name"]), s(&i["ip"]));
            }
        }
        _ => out += "  (none)\n",
    }
    out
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
        s(&v["device_name"]),
        s(&v["interface"]),
        s(&v["ip"]),
        s(&v["uptime_s"])
    );
    out += &format!("Engine:  {state}\n");
    if let Some(m) = v["interface_error"].as_str() {
        out += &format!("Network: {}\n", printable(m));
    }
    if v["node_id_conflict"].is_object() {
        out += &format!(
            "Warning: another Mac ({}, {}) uses this Mac's EtherAudio identity. Run 'etheraudio node-id reset' on one of them.\n",
            s(&v["node_id_conflict"]["other_name"]),
            s(&v["node_id_conflict"]["other_ip"])
        );
    }
    // 0.0.2-alpha.6 engines tell "locked without a delay measurement" apart.
    let locked = if c["locked"].as_bool() == Some(true)
        && c["lock_state"].as_str() == Some("locked_without_delay")
    {
        "yes (no delay measurement)"
    } else {
        yes_no(&c["locked"])
    };
    out += &format!(
        "Clock:   role {}, mode {}, locked {}, GM {}, offset {} ns, path delay {} ns, epoch {}\n",
        s(&c["role"]),
        s(&c["mode"]),
        locked,
        s(&c["gm_identity"]),
        s(&c["offset_ns"]),
        s(&c["mean_path_delay_ns"]),
        s(&c["epoch"])
    );
    out += &format_clock_details(c);
    out += &format_network_summary(&v["network_check"]);
    let d = &v["driver"];
    let restarting = if v["restart_pending"].as_bool().unwrap_or(false) {
        " (restarting)"
    } else {
        ""
    };
    out += &format!(
        "Device:  {} outputs, {} inputs{restarting}; receive buffer {} ms\n",
        s(&v["channels_play"]),
        s(&v["channels_rec"]),
        fmt_num(&v["rx_latency_ms"])
    );
    out += &format!(
        "Driver:  connected {}, in use {}, in sync {}\n",
        yes_no(&d["connected"]),
        yes_no(&d["io_running"]),
        yes_no(&d["in_sync"])
    );
    if v["routing_locked"].as_bool().unwrap_or(false) {
        out += "Routing is locked.\n";
    }
    let r = &v["routes"];
    out += &format!("Routes:  {} total", s(&r["total"]));
    for (k, label) in [
        ("receiving", "receiving"),
        ("out_of_time", "out of time"),
        ("no_audio", "no audio"),
        ("waiting", "waiting for source"),
        ("connecting", "connecting"),
        ("error", "error"),
    ] {
        if r[k].as_u64().unwrap_or(0) > 0 {
            out += &format!(", {} {label}", s(&r[k]));
        }
    }
    out += "\n";
    out += &format!("Sending ({} Mbit/s):\n", s(&v["tx_bandwidth_mbps"]));
    match v["tx"].as_array() {
        Some(a) if !a.is_empty() => {
            for t in a {
                out +=
                    &format!(
                    "  {:<24} {:>2} ch -> {}:{}  {}  packets {}  underruns {}  start silence {}\n",
                    format!("\"{}\"", s(&t["name"])),
                    s(&t["channels"]),
                    s(&t["dest"]),
                    s(&t["port"]),
                    if t["enabled"].as_bool().unwrap_or(false) { "on " } else { "off" },
                    s(&t["packets"]),
                    s(&t["underruns"]),
                    s(&t["start_silence"])
                );
                // Sent 1 ms or more after their send time (SPEC 7.7);
                // shown only when it happened.
                if t["late_sends"].as_u64().unwrap_or(0) > 0 {
                    out.pop();
                    out += &format!("  sent late {}\n", s(&t["late_sends"]));
                }
                for key in ["error", "warning"] {
                    if let Some(m) = t[key].as_str() {
                        out += &format!("      {key}: {}\n", printable(m));
                    }
                }
                if t["warning"].is_string() {
                    out += &dest_hint(&s(&t["send"]), &s(&t["part"]));
                }
            }
        }
        _ => out += "  (none)\n",
    }
    out += "Receiving:\n";
    match v["rx"].as_array() {
        Some(a) if !a.is_empty() => {
            for r in a {
                out += &format!(
                    "  {:<24} {} <- {}  {}{}  packets {}  lost {}  late {}  early {}  malformed {}  ignored {}\n",
                    format!("\"{}\"", s(&r["name"])),
                    s(&r["dest"]),
                    s(&r["origin_ip"]),
                    s(&r["state"]),
                    if r["stale"].as_bool().unwrap_or(false) { " (stale)" } else { "" },
                    s(&r["packets"]),
                    s(&r["lost"]),
                    s(&r["late"]),
                    s(&r["early"]),
                    s(&r["malformed"]),
                    s(&r["foreign"])
                );
                for key in ["error", "warning"] {
                    if let Some(m) = r[key].as_str() {
                        out += &format!("      {key}: {}\n", printable(m));
                    }
                }
            }
        }
        _ => out += "  (none)\n",
    }
    out
}

/// The network check lines of `status` (SPEC 8): one summary line and the
/// worst findings. Nothing from an engine without the check.
fn format_network_summary(n: &Value) -> String {
    if !n.is_object() || n["state"] == "starting" {
        return String::new();
    }
    let querier = match n["querier"].as_str() {
        Some("querier") => "EtherAudio is the backup querier".to_owned(),
        Some("other_querier") => "present".into(),
        Some("listening") => "listening".into(),
        Some("off") => "off".into(),
        Some(o) => printable(o).replace('_', " "),
        None => "-".into(),
    };
    let refresh = n["refresh"]
        .as_str()
        .map(|r| printable(r).replace('_', " "))
        .unwrap_or_else(|| "-".into());
    let mut out = format!(
        "Network: querier {querier}, refresh {refresh}, markings {} (details: etheraudio network)\n",
        s(&n["qos"])
    );
    for w in n["warnings"].as_array().into_iter().flatten() {
        if let Some(w) = w.as_str() {
            out += &format!("Network warning: {}\n", printable(w));
        }
    }
    out
}

/// The clock diagnostics of `status` (SPEC 8): leader address, rate, PTP
/// counters, clock leaders seen, and the clock warnings.
fn format_clock_details(c: &Value) -> String {
    let mut out = String::new();
    if c.get("ptp").is_none() {
        // An older engine without diagnostics.
        return out;
    }
    let p = &c["ptp"];
    if c["ptp_enabled"].as_bool().unwrap_or(false) {
        out += &format!(
            "         leader address {}, rate {} ppm, clock steps {}\n",
            s(&c["master_ip"]),
            s(&c["freq_ppm"]),
            s(&c["media_steps"])
        );
        out += &format!(
            "PTP:     sync {}, follow-up {}, delay requests sent {}, delay replies {} \
             (unmatched {}), delay measurements {} (rejected {}), steps {}{}\n",
            s(&p["rx_sync"]),
            s(&p["rx_follow_up"]),
            s(&p["tx_delay_req"]),
            s(&p["rx_delay_resp"]),
            s(&p["unmatched_delay_resp"]),
            s(&p["delay_samples"]),
            s(&p["delay_rejected"]),
            s(&p["steps"]),
            match p["outliers_ignored"].as_u64() {
                Some(n) => format!(", late messages ignored {n}"),
                None => String::new(),
            }
        );
    }
    if let Some(list) = c["foreign_masters"].as_array() {
        for fm in list {
            out += &format!(
                "         clock leader seen: {} at {} (priority {}, class {}){}\n",
                s(&fm["gm_identity"]),
                s(&fm["ip"]),
                s(&fm["priority1"]),
                s(&fm["clock_class"]),
                if fm["qualified"].as_bool().unwrap_or(false) {
                    ""
                } else {
                    ", not qualified yet"
                }
            );
        }
    }
    if let Some(ws) = c["warnings"].as_array() {
        for w in ws.iter().filter_map(Value::as_str) {
            out += &format!("Warning: {}\n", printable(w));
        }
    }
    out
}

/// Human-readable `device` output.
fn format_device(v: &Value) -> String {
    let ca = &v["core_audio"];
    let mut out = format!(
        "Configured: {} outputs, {} inputs\nRunning:    {} outputs, {} inputs{}\n",
        s(&v["outputs"]),
        s(&v["inputs"]),
        s(&v["running"]["outputs"]),
        s(&v["running"]["inputs"]),
        if v["restart_pending"].as_bool().unwrap_or(false) {
            " (restarting)"
        } else {
            ""
        }
    );
    if ca["connected"].as_bool().unwrap_or(false) {
        out += &format!(
            "Core Audio: {} outputs, {} inputs, input latency {} frames, output latency {} frames{}\n",
            s(&ca["outputs"]),
            s(&ca["inputs"]),
            s(&ca["input_latency_frames"]),
            s(&ca["output_latency_frames"]),
            if ca["updating"].as_bool().unwrap_or(false) { " (updating)" } else { "" }
        );
        out += &format!("In sync:    {}\n", yes_no(&ca["in_sync"]));
    } else {
        out += "Core Audio: the audio device is not connected to the engine\n";
    }
    out += &format_latency(v);
    out
}

/// Human-readable `latency` output (SPEC 8).
fn format_latency(v: &Value) -> String {
    let l = &v["latency"];
    let mut out = format!(
        "Receive buffer: {} ms ({} frames). Delay at the receiving device: {} ms. Apps see input {:.1} ms, output {:.1} ms, plus their own buffer.\n{LATENCY_NOTE}\n",
        fmt_num(&v["rx_latency_ms"]),
        s(&l["input_frames"]),
        fmt_num(&v["playout_latency_ms"]),
        l["input_ms"].as_f64().unwrap_or(0.0),
        l["output_ms"].as_f64().unwrap_or(0.0),
    );
    if let Some(w) = v["warning"].as_str() {
        out += &format!("Warning: {}\n", printable(w));
    }
    out
}

/// A number without a trailing ".0".
fn fmt_num(v: &Value) -> String {
    match v.as_f64() {
        Some(x) if x.fract() == 0.0 => format!("{}", x as i64),
        Some(x) => format!("{x}"),
        None => s(v),
    }
}

fn format_conflicts(body: &Value) -> String {
    let c = &body["conflicts"];
    let mut out = printable(body["error"].as_str().unwrap_or("")) + "\n";
    if let Some(r) = c["routes"].as_array().filter(|a| !a.is_empty()) {
        out += &format!(
            "  routes to inputs {}\n",
            r.iter().map(s).collect::<Vec<_>>().join(", ")
        );
    }
    for so in c["send_outputs"].as_array().into_iter().flatten() {
        out += &format!(
            "  send {} uses outputs {}\n",
            s(&so["send"]),
            so["outputs"]
                .as_array()
                .into_iter()
                .flatten()
                .map(s)
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    let (no, ni) = (
        c["names"]["outputs"].as_u64().unwrap_or(0),
        c["names"]["inputs"].as_u64().unwrap_or(0),
    );
    if no + ni > 0 {
        out += &format!("  {no} output name(s) and {ni} input name(s)\n");
    }
    out += "Run again with --prune to remove them and change the size.";
    out
}

fn format_names(v: &Value, which: Option<&str>) -> String {
    let mut out = String::new();
    for dir in ["outputs", "inputs"] {
        if which.is_some_and(|w| w != dir) {
            continue;
        }
        out += &format!("{}:\n", capitalize(dir));
        let mut list: Vec<(u32, String)> = v[dir]
            .as_object()
            .map(|m| {
                m.iter()
                    .filter_map(|(k, v)| Some((k.parse().ok()?, s(v))))
                    .collect()
            })
            .unwrap_or_default();
        list.sort();
        if list.is_empty() {
            out += "  (none)\n";
        }
        for (n, name) in list {
            out += &format!("  {n:>3}  {name}\n");
        }
    }
    out
}

fn format_send(v: &Value) -> String {
    let mut out = format!(
        "{}  \"{}\"  {}  outputs {}  {} channels  about {} Mbit/s\n",
        s(&v["id"]),
        s(&v["name"]),
        if v["enabled"].as_bool().unwrap_or(false) {
            "sending"
        } else {
            "off"
        },
        s(&v["outputs"]),
        s(&v["channel_count"]),
        s(&v["bandwidth_mbps"])
    );
    if let Some(e) = v["empty_places"].as_array().filter(|a| !a.is_empty()) {
        out += &format!(
            "  silent places: {}\n",
            e.iter().map(s).collect::<Vec<_>>().join(", ")
        );
    }
    for st in v["streams"].as_array().into_iter().flatten() {
        out += &format!(
            "  {:<24} outputs {:<16} {}:{}\n",
            format!("\"{}\"", s(&st["name"])),
            s(&st["outputs_text"]),
            s(&st["dest"]),
            s(&st["port"])
        );
        for key in ["error", "warning"] {
            if let Some(m) = st[key].as_str() {
                out += &format!("      {key}: {}\n", printable(m));
            }
        }
        if st["warning"].is_string() {
            out += &dest_hint(&s(&v["id"]), &s(&st["part"]));
        }
    }
    out
}

/// How to move a stream to another address from the command line.
fn dest_hint(send: &str, part: &str) -> String {
    format!("      to move it: etheraudio send stream {send} {part} --dest ADDRESS\n")
}

fn format_sends(v: &Value) -> String {
    let list = v["sends"].as_array().cloned().unwrap_or_default();
    if list.is_empty() {
        return "This Mac sends nothing.\n".into();
    }
    let mut out = format!(
        "Total sent from this Mac: about {} Mbit/s\n",
        s(&v["total_bandwidth_mbps"])
    );
    for send in &list {
        out += &format_send(send);
    }
    out
}

fn format_sources(v: &Value) -> String {
    let list = v.as_array().cloned().unwrap_or_default();
    if list.is_empty() {
        return "No network sources yet.\n".into();
    }
    let mut out = String::new();
    for x in &list {
        out += &format!(
            "{:<36} {:<20} {:<24} {:>3} ch  {:<12} clock {}{}\n",
            s(&x["key"]),
            s(&x["host"]),
            s(&x["display_name"]),
            s(&x["channels"]),
            s(&x["state"]),
            s(&x["clock"]),
            if x["present"].as_bool().unwrap_or(false) {
                ""
            } else {
                "  (waiting for source)"
            }
        );
        if let Some(w) = x["warning"].as_str() {
            out += &format!("    warning: {}\n", printable(w));
        }
    }
    out
}

/// `etheraudio routes`: every input with its source, channel and state.
fn format_routes(m: &Value) -> String {
    let sources = m["sources"].as_array().cloned().unwrap_or_default();
    let label = |key: &Value, ch: &Value| -> String {
        let Some(src) = sources.iter().find(|x| x["key"] == *key) else {
            return format!("{} {}", s(key), s(ch));
        };
        let c = ch.as_u64().unwrap_or(0);
        let cl = src["channel_info"]
            .as_array()
            .and_then(|a| a.get(c.saturating_sub(1) as usize))
            .and_then(|i| i["label"].as_str())
            .filter(|l| !l.is_empty())
            .map(|l| format!(" {}", printable(l)))
            .unwrap_or_default();
        format!("{} / {} {c}{cl}", s(&src["host"]), s(&src["display_name"]))
    };
    let mut out = String::new();
    for i in m["inputs"].as_array().into_iter().flatten() {
        let name = i["name"]
            .as_str()
            .filter(|n| !n.is_empty())
            .map(printable)
            .unwrap_or_default();
        let r = &i["route"];
        let what = if r.is_null() {
            "-".to_owned()
        } else {
            let mut w = format!(
                "{}  {}",
                label(&r["source"], &r["channel"]),
                s(&r["state"]).replace('_', " ")
            );
            if let Some(e) = r["error"].as_str() {
                w += &format!(": {}", printable(e));
            }
            w
        };
        out += &format!("In {:<3} {:<16} {what}\n", s(&i["input"]), name);
    }
    out
}

fn format_batch(v: &Value) -> String {
    let mut out = format!("{} route(s) changed.\n", s(&v["changed"]));
    for n in v["notes"].as_array().into_iter().flatten() {
        out += &format!("{}\n", s(n));
    }
    out
}

fn format_presets(v: &Value) -> String {
    let list = v["presets"].as_array().cloned().unwrap_or_default();
    if list.is_empty() {
        return "No presets.\n".into();
    }
    list.iter()
        .map(|p| format!("{:<24} {} routes\n", s(&p["name"]), s(&p["routes"])))
        .collect()
}

/// The dry-run text of `preset load`.
fn preset_preview(dry: &Value) -> String {
    let changed = dry["added"].as_u64().unwrap_or(0) + dry["replaced"].as_u64().unwrap_or(0);
    let missing = dry["missing"].as_array().map(Vec::len).unwrap_or(0);
    format!(
        "{changed} routes change, {} are removed, {} stay the same, {missing} are missing (their source or input does not exist).",
        dry["removed"].as_u64().unwrap_or(0),
        dry["unchanged"].as_u64().unwrap_or(0)
    )
}

/// The question of `send fill` (SPEC 12.3 wording).
fn fill_question(send: &Value, pos: u32, out: u32) -> String {
    let stream = send["streams"].as_array().into_iter().flatten().find(|st| {
        let first = st["first"].as_u64().unwrap_or(0);
        let n = st["channels"].as_u64().unwrap_or(0);
        (first..first + n).contains(&(pos as u64))
    });
    let (name, ch) = match stream {
        Some(st) => (
            s(&st["name"]),
            pos as u64 - st["first"].as_u64().unwrap_or(1) + 1,
        ),
        None => (s(&send["name"]), pos as u64),
    };
    format!("Put Output {out} in empty place {pos}? Devices receiving {name} channel {ch} will hear it.")
}

/// Human-readable `streams` output.
fn format_streams(v: &Value) -> String {
    let Some(list) = v.as_array().filter(|a| !a.is_empty()) else {
        return "no streams discovered\n".into();
    };
    let mut out = String::new();
    for d in list {
        let ea = &d["ea"];
        let send = if ea.is_object() {
            let first = ea["first"].as_u64().unwrap_or(1);
            let last = first + d["channels"].as_u64().unwrap_or(1).max(1) - 1;
            format!(
                "  EtherAudio {} / {} part {} (channels {first}-{last})",
                s(&ea["host"]),
                s(&ea["send_name"]),
                s(&ea["part"]),
            )
        } else {
            String::new()
        };
        out += &format!(
            "{:<28} {:<24} {}:{}  {} ch {} {} Hz {} ms  from {}{}  seen {} s ago{send}\n",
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
        assert_eq!(parse_global(vec![]).unwrap().shm_name, "/etheraudio-v2");
    }

    #[test]
    fn sub_options() {
        let o = Opts::parse(
            &words(&[
                "Stage Mix",
                "1-32",
                "--per-stream",
                "4",
                "--yes",
                "--port=5006",
            ]),
            &["per-stream", "port"],
            &["yes", "disabled"],
        )
        .unwrap();
        assert_eq!(o.positional, words(&["Stage Mix", "1-32"]));
        assert_eq!(o.num::<u32>("per-stream").unwrap(), Some(4));
        assert_eq!(o.num::<u16>("port").unwrap(), Some(5006));
        assert!(o.flag("yes") && !o.flag("disabled"));
        assert!(Opts::parse(&words(&["--bogus", "1"]), &["name"], &[]).is_err());
        assert!(Opts::parse(&words(&["--name"]), &["name"], &[]).is_err());
    }

    #[test]
    fn removed_commands_exit_2() {
        for w in [["tx", "add"], ["rx", "rm"]] {
            let g = Global {
                api: "http://127.0.0.1:9".into(),
                rest: words(&w),
                ..Global::default()
            };
            let f = run(&g).unwrap_err();
            assert_eq!(f.code, 2);
            assert_eq!(
                f.msg,
                "removed in 0.0.2: use 'etheraudio send add' and 'etheraudio route'"
            );
        }
        let g = Global {
            rest: words(&["route", "clear-all"]),
            ..Global::default()
        };
        assert_eq!(run(&g).unwrap_err().code, 2, "needs --yes");
    }

    #[test]
    fn locked_errors_exit_3() {
        let e = CallError {
            status: 423,
            body: json!({ "error": "Routing is locked. Unlock it in Settings or from the EtherAudio menu." }),
            message: "x (HTTP 423)".into(),
        };
        let f = Fail::from(e);
        assert_eq!(f.code, 3);
        assert_eq!(
            f.msg,
            "Routing is locked. Unlock it in Settings or from the EtherAudio menu."
        );
    }

    fn sources() -> Value {
        json!([
            { "key": "ea-1-send-1", "display_name": "foh", "name": "foh", "label": null, "host": "This Mac" },
            { "key": "aes67-a", "display_name": "CL5 : 1", "name": "CL5 : 1", "label": null, "host": "CL5" },
            { "key": "aes67-b", "display_name": "Mic", "name": "Mic", "label": null, "host": "A" },
            { "key": "aes67-c", "display_name": "Mic", "name": "Mic", "label": null, "host": "B" },
            { "key": "aes67-d", "display_name": "Pastor", "name": "Lectern", "label": "Pastor", "host": "C" }
        ])
    }

    #[test]
    fn source_resolution() {
        let v = sources();
        assert_eq!(resolve_source(&v, "aes67-a").unwrap(), "aes67-a");
        assert_eq!(resolve_source(&v, "cl5 : 1").unwrap(), "aes67-a");
        assert_eq!(resolve_source(&v, "lectern").unwrap(), "aes67-d");
        assert_eq!(resolve_source(&v, "PASTOR").unwrap(), "aes67-d");
        let f = resolve_source(&v, "Mic").unwrap_err();
        assert_eq!(f.code, 2);
        assert!(
            f.msg.contains("aes67-b") && f.msg.contains("aes67-c"),
            "{}",
            f.msg
        );
        assert_eq!(resolve_source(&v, "nothing").unwrap_err().code, 1);
        // SOURCE[:FIRST], with names that contain colons.
        assert_eq!(split_first(&v, "CL5 : 1").unwrap(), ("CL5 : 1".into(), 1));
        assert_eq!(split_first(&v, "foh:9").unwrap(), ("foh".into(), 9));
        assert_eq!(split_first(&v, "aes67-d").unwrap(), ("aes67-d".into(), 1));
        let hosts = json!([{ "key": "local", "label": "This Mac (foh)" }, { "key": "ip-1", "label": "CL5" }]);
        assert_eq!(resolve_host(&hosts, "cl5").unwrap(), "ip-1");
        assert_eq!(resolve_host(&hosts, "local").unwrap(), "local");
        assert!(resolve_host(&hosts, "x").is_err());
    }

    #[test]
    fn latency_text() {
        let d = json!({ "rx_latency_ms": 5.0, "playout_latency_ms": 5.0, "warning": null,
            "latency": { "input_frames": 240, "output_frames": 240, "safety_offset_frames": 48,
                         "input_ms": 6.0, "output_ms": 6.0 } });
        assert_eq!(
            format_latency(&d),
            "Receive buffer: 5 ms (240 frames). Delay at the receiving device: 5 ms. Apps see input 6.0 ms, output 6.0 ms, plus their own buffer.\nLarger survives a busier network; smaller cuts delay. EtherAudio and Dante sources need at least 3 ms.\n"
        );
        let mut w = d.clone();
        w["rx_latency_ms"] = json!(1.5);
        w["warning"] = json!("Below 3 ms, audio cannot arrive.");
        let t = format_latency(&w);
        assert!(t.starts_with("Receive buffer: 1.5 ms"), "{t}");
        assert!(t.contains("Warning: Below 3 ms"));
    }

    #[test]
    fn conflicts_text() {
        let body = json!({ "error": "Some routes and sends use channels that would no longer exist.",
            "conflicts": { "routes": [65, 66], "send_outputs": [{ "send": "send-2", "outputs": [70, 71] }],
                           "names": { "outputs": 2, "inputs": 0 } } });
        let t = format_conflicts(&body);
        assert!(t.contains("routes to inputs 65, 66"), "{t}");
        assert!(t.contains("send send-2 uses outputs 70, 71"), "{t}");
        assert!(t.contains("2 output name(s)"), "{t}");
        assert!(t.ends_with("--prune to remove them and change the size."));
    }

    #[test]
    fn routes_and_sends_text() {
        let m = json!({
            "inputs": [
                { "input": 1, "name": "", "route": null },
                { "input": 2, "name": "FOH L", "route": { "source": "s1", "channel": 3, "state": "out_of_time",
                  "error": "Receive buffer too small for this source (needs at least 3 ms).", "warning": null } }
            ],
            "sources": [{ "key": "s1", "host": "stage-mac", "display_name": "Band",
                "channel_info": [{ "label": "" }, { "label": "" }, { "label": "Snare" }] }]
        });
        let t = format_routes(&m);
        assert!(t.contains("In 1"), "{t}");
        assert!(
            t.contains("FOH L")
                && t.contains("stage-mac / Band 3 Snare  out of time: Receive buffer too small"),
            "{t}"
        );
        let send = json!({ "id": "send-2", "name": "Stage Mix", "enabled": true, "outputs": "1-2, 4-10",
            "channel_count": 9, "bandwidth_mbps": 15.1, "empty_places": [3],
            "streams": [{ "name": "Stage Mix 1-8", "first": 1, "channels": 8, "outputs_text": "1-2, 4-8",
                          "dest": "239.69.20.2", "port": 5004, "error": null, "warning": null },
                        { "name": "Stage Mix 9-16", "first": 9, "channels": 2, "outputs_text": "9-10",
                          "dest": "239.69.20.3", "port": 5004 }] });
        let t = format_send(&send);
        assert!(t.contains("silent places: 3"), "{t}");
        assert!(
            t.contains("\"Stage Mix 1-8\"") && t.contains("239.69.20.3:5004"),
            "{t}"
        );
        assert_eq!(
            fill_question(&send, 3, 40),
            "Put Output 40 in empty place 3? Devices receiving Stage Mix 1-8 channel 3 will hear it."
        );
        assert_eq!(
            fill_question(&send, 10, 40),
            "Put Output 40 in empty place 10? Devices receiving Stage Mix 9-16 channel 2 will hear it."
        );
        assert!(preset_preview(
            &json!({ "added": 10, "replaced": 2, "removed": 3, "unchanged": 1,
            "missing": [{}, {}] })
        )
        .starts_with("12 routes change, 3 are removed"));
    }

    #[test]
    fn status_formatting() {
        let v = json!({
            "version": "0.0.2", "device_name": "foh", "interface": "en0", "ip": "10.0.0.2",
            "engine_state": 2, "uptime_s": 5, "channels_play": 64, "channels_rec": 64,
            "rx_latency_ms": 5.0, "restart_pending": true, "routing_locked": true,
            "clock": {"role": "follower", "mode": "auto", "locked": true, "gm_identity": "00-11",
                      "offset_ns": 12, "mean_path_delay_ns": 300, "epoch": 1},
            "driver": {"connected": true, "io_running": false, "in_sync": true},
            "routes": {"total": 3, "receiving": 1, "waiting": 2, "out_of_time": 0},
            "tx_bandwidth_mbps": 9.6,
            "tx": [{"name": "foh 1-8", "enabled": true, "channels": 8, "dest": "239.69.2.1", "port": 5004,
                    "packets": 10, "underruns": 0, "start_silence": 3, "late_sends": 2,
                    "warning": "10.0.0.9 also sends \"Desk\u{1b}[2J\" to 239.69.2.1:5004"}],
            "rx": []
        });
        let t = format_status(&v);
        assert!(t.contains("running (PTP locked)"));
        assert!(t.contains("64 outputs, 64 inputs (restarting)"));
        assert!(t.contains("Routing is locked."));
        assert!(
            t.contains("3 total, 1 receiving, 2 waiting for source"),
            "{t}"
        );
        assert!(t.contains("start silence 3  sent late 2\n"), "{t}");
        assert!(t.contains("Desk?[2J"), "{t}");
        assert!(t.contains("Receiving:\n  (none)"));
        assert!(!t.chars().any(|c| c.is_control() && c != '\n'));
        assert!(!t.contains("PTP:"), "no diagnostics from an older engine");
    }

    #[test]
    fn status_shows_clock_diagnostics() {
        let v = json!({
            "version": "0.0.2", "device_name": "foh", "interface": "en0", "ip": "10.0.0.2",
            "engine_state": 2, "uptime_s": 5,
            "clock": {"role": "follower", "mode": "auto", "locked": true, "ptp_enabled": true,
                "lock_state": "locked_without_delay",
                "gm_identity": "00-1D-C1", "offset_ns": 12, "mean_path_delay_ns": 0, "epoch": 1,
                "master_ip": "10.0.0.9", "freq_ppm": 8.125, "media_steps": 1,
                "ptp": {"rx_sync": 800, "rx_follow_up": 800, "tx_delay_req": 100,
                        "rx_delay_resp": 0, "unmatched_delay_resp": 3, "delay_samples": 0,
                        "delay_rejected": 0, "steps": 1},
                "foreign_masters": [{"gm_identity": "00-1D-C1", "ip": "10.0.0.9",
                        "priority1": 100, "clock_class": 248, "qualified": true}],
                "warnings": ["Following the network clock leader, but no delay measurement yet.\u{1b}"]},
            "driver": {}, "routes": {}, "tx": [],
            "rx": [{"name": "CL5", "dest": "239.1.1.1", "origin_ip": "10.0.0.9", "state": "receiving",
                    "warning": "Some audio from this source arrives too late or too early to play (3% of packets)."}]
        });
        let t = format_status(&v);
        assert!(
            t.contains("locked yes (no delay measurement), GM 00-1D-C1"),
            "{t}"
        );
        assert!(
            t.contains("leader address 10.0.0.9, rate 8.125 ppm, clock steps 1"),
            "{t}"
        );
        assert!(
            t.contains(
                "delay requests sent 100, delay replies 0 (unmatched 3), delay measurements 0"
            ),
            "{t}"
        );
        assert!(t.contains("clock leader seen: 00-1D-C1 at 10.0.0.9 (priority 100, class 248)"));
        assert!(t.contains(
            "Warning: Following the network clock leader, but no delay measurement yet.?"
        ));
        assert!(
            t.contains("      warning: Some audio from this source arrives too late"),
            "{t}"
        );
        assert!(!t.chars().any(|c| c.is_control() && c != '\n'));
        // PTP off: the reason, no counters.
        let off = json!({"clock": {"ptp_enabled": false, "ptp": {}, "foreign_masters": [],
            "warnings": ["PTP is off: UDP port 319 is in use by another program (Dante Virtual Soundcard?)."]},
            "driver": {}, "routes": {}, "tx": [], "rx": []});
        let t = format_status(&off);
        assert!(
            t.contains("Warning: PTP is off: UDP port 319 is in use"),
            "{t}"
        );
        assert!(!t.contains("PTP:"));
    }

    #[test]
    fn interface_command() {
        let cfg = json!({"version": 2, "interface": ""});
        let st = json!({"interface": "en0", "ip": "192.168.1.50", "interface_error": null});
        let list = json!([
            {"name": "en0", "ip": "192.168.1.50", "up": true, "loopback": false, "multicast": true,
             "wireless": true, "selected": true},
        ]);
        let out = format_interfaces(&cfg, &st, &list);
        assert!(out.contains("configured: automatic"), "{out}");
        assert!(
            out.contains("en0        192.168.1.50  (in use, Wi-Fi)"),
            "{out}"
        );
        let new = with_interface(cfg.clone(), "en7").unwrap();
        assert_eq!(new["interface"], "en7");
        assert_eq!(new["version"], 2);
        assert!(with_interface(json!([]), "en7").is_err());
    }

    #[test]
    fn id_encoding() {
        assert_eq!(encode_id("tx-1"), "tx-1");
        assert_eq!(encode_id("a b/c"), "a%20b%2Fc");
    }

    /// No em dash in user-facing CLI text (SPEC 7, 13.8).
    #[test]
    fn no_em_dash_in_cli_sources() {
        for src in [
            include_str!("main.rs"),
            include_str!("client.rs"),
            include_str!("shmtool.rs"),
        ] {
            assert!(!src.contains('\u{2014}'));
        }
    }

    #[test]
    fn network_strings_cannot_inject_terminal_escapes() {
        let evil = "Choir\u{1b}]52;c;ZWNobyBoaQ==\u{7}\u{1b}[2K\u{1b}[1AStage L/R\u{9b}2J";
        let has_controls = |out: &str| out.chars().any(|c| c.is_control() && c != '\n');
        let v = json!([{"id": "1.2.3.4-5", "name": evil, "dest": "239.1.1.1", "port": 5004,
            "channels": 2, "encoding": "L24", "sample_rate": 48000, "ptime_ms": 1.0,
            "origin_ip": "1.2.3.4", "local": false, "last_seen_s": 3.0,
            "ea": { "host": evil, "send_name": evil, "part": 1, "first": 1 }}]);
        assert!(!has_controls(&format_streams(&v)));
        let srcs = json!([{ "key": "k", "host": evil, "display_name": evil, "channels": 2,
            "state": "waiting", "clock": "same", "present": true, "warning": evil }]);
        assert!(!has_controls(&format_sources(&srcs)));
        let st = json!({ "interface": "en0", "ip": "10.0.0.2", "clock": {}, "driver": {},
            "routes": {}, "tx": [], "rx": [{"name": evil, "origin_ip": evil, "error": evil}],
            "interface_error": evil });
        assert!(!has_controls(&format_status(&st)));
    }

    /// A fake engine API: answers every request with canned JSON and
    /// records (method, path, body).
    /// Requests the fake API saw: (method, path, body).
    type Seen = Vec<(String, String, Value)>;

    fn fake_api(n: usize) -> (String, std::thread::JoinHandle<Seen>) {
        use std::io::Read;
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let h = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for _ in 0..n {
                let (mut c, _) = l.accept().unwrap();
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let (head, body_start) = loop {
                    let k = c.read(&mut tmp).unwrap();
                    buf.extend_from_slice(&tmp[..k]);
                    if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break (String::from_utf8_lossy(&buf[..p]).to_string(), p + 4);
                    }
                };
                let len: usize = head
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse().ok())?
                    })
                    .unwrap_or(0);
                while buf.len() < body_start + len {
                    let k = c.read(&mut tmp).unwrap();
                    buf.extend_from_slice(&tmp[..k]);
                }
                let body: Value = serde_json::from_slice(&buf[body_start..body_start + len])
                    .unwrap_or(Value::Null);
                let mut first = head.lines().next().unwrap().split(' ');
                let method = first.next().unwrap().to_owned();
                let path = first
                    .next()
                    .unwrap()
                    .trim_start_matches("/api/v1/")
                    .to_owned();
                let reply = match (method.as_str(), path.as_str()) {
                    ("GET", "sources") => json!([{ "key": "aes67-0123456789abcdef",
                        "display_name": "Band", "name": "Band", "host": "10.0.0.31" }]),
                    ("POST", "routes/batch") => json!({ "applied": true }),
                    _ => json!({ "id": "send-1", "name": "Main", "streams": [] }),
                };
                let text = reply.to_string();
                let _ = c.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n{text}",
                        text.len()
                    )
                    .as_bytes(),
                );
                seen.push((method, path, body));
            }
            seen
        });
        (url, h)
    }

    fn run_with(api: &str, args: &[&str]) -> Result<(), Fail> {
        let mut a = words(&["--api", api, "--json"]);
        a.extend(words(args));
        run(&parse_global(a).unwrap())
    }

    /// R5: channels per stream, one stream's address/port/name and
    /// clearing one source's routes from the command line.
    #[test]
    fn per_stream_stream_and_clear_source_commands() {
        let (api, h) = fake_api(2);
        run_with(&api, &["send", "per-stream", "send-1", "4", "--yes"]).unwrap();
        let seen = h.join().unwrap();
        assert_eq!(seen[0].0, "GET");
        assert_eq!(
            (seen[1].0.as_str(), seen[1].1.as_str(), &seen[1].2),
            (
                "PATCH",
                "sends/send-1",
                &json!({ "channels_per_stream": 4 })
            )
        );

        let (api, h) = fake_api(1);
        run_with(
            &api,
            &[
                "send",
                "stream",
                "send-1",
                "2",
                "--dest",
                "239.69.20.9",
                "--port",
                "5006",
                "--name",
                "Front",
            ],
        )
        .unwrap();
        let seen = h.join().unwrap();
        assert_eq!(
            (seen[0].0.as_str(), seen[0].1.as_str(), &seen[0].2),
            (
                "PATCH",
                "sends/send-1/streams/2",
                &json!({ "dest": "239.69.20.9", "port": 5006, "name": "Front" })
            )
        );

        let (api, h) = fake_api(1);
        run_with(&api, &["send", "stream", "send-1", "1", "--auto-name"]).unwrap();
        assert_eq!(h.join().unwrap()[0].2, json!({ "name": null }));

        let (api, h) = fake_api(2);
        run_with(&api, &["route", "clear-source", "band"]).unwrap();
        let seen = h.join().unwrap();
        assert_eq!(
            (seen[1].0.as_str(), seen[1].1.as_str(), &seen[1].2),
            (
                "POST",
                "routes/batch",
                &json!({ "ops": [{ "op": "clear_source", "source": "aes67-0123456789abcdef" }] })
            )
        );
    }

    /// SPEC 8: `etheraudio network` and its setters.
    #[test]
    fn network_commands() {
        assert_eq!(
            network_put_body("qos", "dante").unwrap(),
            json!({ "qos": "dante" })
        );
        assert_eq!(
            network_put_body("qos", "dante_cs7").unwrap(),
            json!({ "qos": "dante_cs7" })
        );
        assert_eq!(
            network_put_body("querier", "off").unwrap(),
            json!({ "igmp_querier": "off" })
        );
        assert_eq!(
            network_put_body("refresh", "off").unwrap(),
            json!({ "igmp_refresh": false })
        );
        assert_eq!(
            network_put_body("refresh", "on").unwrap(),
            json!({ "igmp_refresh": true })
        );
        assert!(network_put_body("qos", "ef")
            .unwrap_err()
            .contains("not aes67, dante or dante_cs7"));
        assert!(network_put_body("querier", "always").is_err());
        assert!(network_put_body("refresh", "yes").is_err());

        let (api, h) = fake_api(1);
        run_with(&api, &["network", "qos", "dante"]).unwrap();
        let seen = h.join().unwrap();
        assert_eq!(
            (seen[0].0.as_str(), seen[0].1.as_str(), &seen[0].2),
            ("PUT", "network", &json!({ "qos": "dante" }))
        );
        let (api, h) = fake_api(1);
        run_with(&api, &["network", "querier", "on"]).unwrap();
        assert_eq!(h.join().unwrap()[0].2, json!({ "igmp_querier": "on" }));
        let (api, h) = fake_api(1);
        run_with(&api, &["network"]).unwrap();
        assert_eq!(h.join().unwrap()[0].0, "GET");
        let (api, h) = fake_api(0);
        for bad in [
            &["network", "qos", "x"][..],
            &["network", "qos"][..],
            &["network", "speed", "1"][..],
        ] {
            assert_eq!(run_with(&api, bad).unwrap_err().code, 2, "{bad:?}");
        }
        drop(h);

        let n = json!({
            "settings": { "qos": "dante_cs7", "igmp_querier": "auto", "igmp_refresh": true },
            "qos": { "profile": "dante_cs7", "label": "Dante, clock events CS7",
                "audio_dscp": 46, "ptp_event_dscp": 56, "ptp_general_dscp": 46,
                "socket_tos": { "audio": [{ "stream": "send-1.1", "tos": 184 },
                    { "stream": "send-2.1", "tos": 136 }],
                    "ptp_event": 224, "ptp_general": 184,
                    "ptp_event_unicast": null, "ptp_general_unicast": null } },
            "igmp": { "querier": { "text": "Listening \u{1b}[31mfor another IGMP querier." },
                "refresh": { "state": "starting" } }
        });
        let out = format_network(&n);
        assert_eq!(
            out,
            "Markings: Dante, clock events CS7: audio DSCP 46, clock DSCP 56 (timing messages) \
             and 46 (others)\n          not set on: audio send-2.1 (see the engine log)\n\
             Querier:  Listening ?[31mfor another IGMP querier. (setting: auto)\n\
             Refresh:  starting (setting: on)\n"
        );
        let change = format_network_change("qos", &n);
        assert!(change.contains("Applied at once, no restart."));
        assert!(change.contains("for a switch that gives DSCP 46 top priority"));
        let mut a = n.clone();
        a["settings"]["qos"] = json!("aes67");
        assert!(!format_network_change("qos", &a).contains("set up for Dante"));
    }

    /// SPEC 8: the network check output of `etheraudio network` and the
    /// network lines of `etheraudio status`.
    #[test]
    fn network_check_output() {
        let n = json!({
            "checked_s_ago": 1,
            "settings": { "qos": "aes67", "igmp_querier": "auto", "igmp_refresh": true },
            "qos": { "profile": "aes67", "label": "AES67 (default)",
                "audio_dscp": 34, "ptp_event_dscp": 46, "ptp_general_dscp": 46,
                "socket_tos": { "audio": [{ "stream": "send-1.1", "tos": 136 }],
                    "ptp_event": 184, "ptp_general": 184,
                    "ptp_event_unicast": null, "ptp_general_unicast": null } },
            "igmp": { "querier": { "text": "No other IGMP querier was heard. EtherAudio is the backup querier (one query every 60 s)." },
                "refresh": { "text": "Keeping 3 multicast subscriptions alive (one report each every 60 s)." } },
            "interface": { "name": "en10", "ip": "10.10.10.90", "kind": "usb",
                "kind_text": "USB Ethernet adapter",
                "usb": { "vendor": "Realtek", "product": "USB 10/100/1000 LAN",
                    "vendor_id": "0bda", "product_id": "8153", "speed_text": "USB 3 (5 Gbit/s)",
                    "hubs": 1 },
                "link_active": true, "speed_mbps": 1000, "duplex": null, "eee": null, "mtu": 1500 },
            "traffic": { "rx_mbps": 12.34, "tx_mbps": 9.9 },
            "firewall": { "state": "on", "engine_allowed": true },
            "ptp": { "enabled": true, "outliers_ignored": 3, "steps": 0, "window_min": 60 },
            "receive": { "stops": [{ "recovered": false }] },
            "findings": [
                { "id": "rx_stopped_snooping", "severity": "bad",
                  "title": "Audio from \"X32 : 1\" stopped 4 min 22 s after it started.\u{1b}[2J",
                  "fix": "Turn on the IGMP querier in one switch.", "surface": true },
                { "id": "usb_adapter", "severity": "info", "title": "USB Ethernet adapter.",
                  "fix": null, "surface": false },
                { "id": "qos_profile", "severity": "ok", "title": "Priority markings: AES67.",
                  "fix": null, "surface": false }
            ]
        });
        assert_eq!(
            format_network(&n),
            "Network check for en10 (10.10.10.90), checked 1 s ago\n\
             Adapter:  USB Ethernet adapter, Realtek USB 10/100/1000 LAN (0bda:8153), USB 3 (5 Gbit/s), through 1 USB hub\n\
             Link:     1000 Mbit/s, duplex not reported, MTU 1500\n\
             Traffic:  in 12.3 Mbit/s, out 9.9 Mbit/s\n\
             Markings: AES67 (default): audio DSCP 34, clock DSCP 46\n\
             Querier:  No other IGMP querier was heard. EtherAudio is the backup querier (one query every 60 s). (setting: auto)\n\
             Refresh:  Keeping 3 multicast subscriptions alive (one report each every 60 s). (setting: on)\n\
             Firewall: on, allows EtherAudio\n\
             Clock:    3 late clock messages ignored and 0 clock jumps in the last hour\n\
             Receive:  1 stop in the last 24 hours, 1 not back yet\n\
             Findings:\n  \
             BAD   Audio from \"X32 : 1\" stopped 4 min 22 s after it started.?[2J\n        \
             Fix: Turn on the IGMP querier in one switch.\n  \
             info  USB Ethernet adapter.\n  \
             ok    Priority markings: AES67.\n"
        );
        // Built-in Ethernet and loopback.
        let mut b = n.clone();
        b["interface"] = json!({ "name": "en0", "ip": "10.0.0.2", "kind": "builtin_ethernet",
            "kind_text": "Built-in Ethernet", "usb": null, "controller": "Broadcom 57762-A0",
            "link_active": true, "speed_mbps": 1000, "duplex": "full", "eee": false, "mtu": 1500 });
        b["traffic"] = json!({ "rx_mbps": null, "tx_mbps": null });
        b["ptp"] = json!({ "enabled": false });
        let out = format_network(&b);
        assert!(
            out.contains("Adapter:  Built-in Ethernet, Broadcom 57762-A0\n"),
            "{out}"
        );
        assert!(
            out.contains("Link:     1000 Mbit/s, full duplex, MTU 1500, energy saving off\n"),
            "{out}"
        );
        assert!(!out.contains("Traffic:"), "{out}");
        assert!(out.contains("Clock:    PTP is off\n"), "{out}");
        b["interface"] = json!({ "name": "lo0", "ip": "127.0.0.1", "kind": "loopback",
            "kind_text": "Loopback (this Mac only)", "mtu": 16384 });
        let out = format_network(&b);
        assert!(
            out.contains("Adapter:  Loopback (this Mac only)\nLink:     MTU 16384\n"),
            "{out}"
        );
        // Before the first check.
        let mut st = n.clone();
        st["interface"] = Value::Null;
        st["checked_s_ago"] = Value::Null;
        assert!(format_network(&st).starts_with("Network check: starting\nMarkings:"));

        let status = json!({ "interface": "en0", "ip": "10.0.0.2", "clock": {}, "driver": {},
            "routes": {}, "rx": [], "tx": [],
            "network_check": { "state": "checked", "qos": "aes67", "querier": "other_querier",
                "refresh": "not_needed", "worst": "bad",
                "warnings": ["The network link runs at half duplex.\u{1b}[31m Set the switch port."] } });
        let out = format_status(&status);
        assert!(
            out.contains(
                "Network: querier present, refresh not needed, markings aes67 (details: etheraudio network)\n\
                 Network warning: The network link runs at half duplex.?[31m Set the switch port.\n"
            ),
            "{out}"
        );
        let mut old = status.clone();
        old["network_check"] = json!({ "state": "starting" });
        assert!(!format_status(&old).contains("Network:"));
        old.as_object_mut().unwrap().remove("network_check");
        assert!(!format_status(&old).contains("Network:"));
        let c = json!({ "ptp_enabled": true, "ptp": { "steps": 1, "outliers_ignored": 4 } });
        assert!(format_clock_details(&c).contains("steps 1, late messages ignored 4\n"));
    }

    #[test]
    fn stream_options_are_checked() {
        let o =
            |a: &[&str]| Opts::parse(&words(a), &["dest", "port", "name"], &["auto-name"]).unwrap();
        assert!(stream_patch_body(&o(&[]))
            .unwrap_err()
            .contains("nothing to change"));
        assert!(stream_patch_body(&o(&["--dest", "auto"]))
            .unwrap_err()
            .contains("not an IPv4 address"));
        assert!(stream_patch_body(&o(&["--name", "x", "--auto-name"]))
            .unwrap_err()
            .contains("either"));
        assert!(stream_patch_body(&o(&["--port", "x"])).is_err());
        assert_eq!(
            per_stream_warning(&json!({ "name": "Stage Mix" })),
            "Channels move to other network streams. Devices receiving Stage Mix may need to be routed again."
        );
        // A shared-group warning tells how to move the stream.
        let send = json!({ "id": "send-2", "name": "Main", "enabled": true, "outputs": "1-8",
            "channel_count": 8, "bandwidth_mbps": 9.6, "empty_places": [],
            "streams": [{ "part": 1, "name": "Main 1-8", "outputs_text": "1-8", "dest": "239.69.20.1",
                "port": 5004, "warning": "10.0.0.9 also sends \"X\" to 239.69.20.1:5004" }] });
        assert!(format_send(&send)
            .contains("to move it: etheraudio send stream send-2 1 --dest ADDRESS"));
        let st = json!({ "interface": "en0", "ip": "10.0.0.2", "clock": {}, "driver": {},
            "routes": {}, "rx": [], "tx": [{ "send": "send-2", "part": 1, "name": "Main 1-8",
            "channels": 8, "dest": "239.69.20.1", "port": 5004, "enabled": true,
            "warning": "shared" }] });
        assert!(format_status(&st)
            .contains("to move it: etheraudio send stream send-2 1 --dest ADDRESS"));
        let (api, h) = fake_api(0);
        let e = run_with(&api, &["send", "per-stream", "send-1"]).unwrap_err();
        assert_eq!(e.code, 2);
        drop(h);
    }
}
