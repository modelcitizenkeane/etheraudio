// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Routes, route operations, presets, the receive plan and route states
//! (SPEC 7.5, 7.6). Pure functions on the config and the source catalog.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::Ipv4Addr;

use ea_core::sdp::SdpStream;
use serde::{Deserialize, Serialize};

use crate::config::{check_rx_sdp, Config, Preset, RememberedSource, Route, MAX_RX_STREAMS};
use crate::sources::{self, Catalog, Source};

/// One route operation (SPEC 7.5).
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Op {
    Set {
        input: u32,
        source: String,
        channel: u32,
    },
    Clear {
        input: u32,
        count: Option<u32>,
    },
    Map {
        source: String,
        first_channel: Option<u32>,
        first_input: u32,
        count: Option<u32>,
    },
    MapHost {
        host: String,
        first_input: u32,
        sources: Option<Vec<String>>,
    },
    ClearSource {
        source: String,
    },
    ClearAll,
}

/// What one `map`/`map_host` routed.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Mapped {
    pub source: String,
    pub first_channel: u32,
    pub first_input: u32,
    pub count: u32,
}

/// Result of [`apply_ops`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OpsResult {
    pub mapped: Vec<Mapped>,
    pub notes: Vec<String>,
    /// Sources that became remembered or were restored from tombstones.
    pub remembered: Vec<String>,
}

/// Context for resolving source keys in route operations.
pub struct Resolver<'a> {
    pub cat: &'a Catalog,
    /// Recently removed remembered sources (SPEC 7.4 tombstones).
    pub tombstones: &'a [RememberedSource],
    pub now_ms: u64,
}

impl Resolver<'_> {
    /// Makes `key` usable for a route: an existing remembered or local
    /// source, a present source (remembered now) or a tombstoned one
    /// (restored). Returns (display name, channel count).
    fn ensure(&self, cfg: &mut Config, key: &str, res: &mut OpsResult) -> Option<(String, u32)> {
        if let Some(s) = cfg.local_send_by_key(key) {
            return Some((s.name.clone(), s.slots.len() as u32));
        }
        if let Some(r) = cfg.source(key) {
            let n = self.cat.get(key).map(|s| s.channels).unwrap_or(r.channels);
            return Some((r.label.clone().unwrap_or(r.name.clone()), n));
        }
        if let Some(s) = self.cat.get(key).filter(|s| s.present && !s.local) {
            cfg.sources.push(sources::to_remembered(s, self.now_ms));
            res.remembered.push(key.to_owned());
            return Some((s.display_name().to_owned(), s.channels));
        }
        if let Some(t) = self.tombstones.iter().find(|t| t.key == key) {
            cfg.sources.push(t.clone());
            res.remembered.push(key.to_owned());
            return Some((t.label.clone().unwrap_or(t.name.clone()), t.channels));
        }
        None
    }
}

fn set_route(cfg: &mut Config, input: u32, source: &str, channel: u32) {
    cfg.routes.retain(|r| r.input != input);
    cfg.routes.push(Route {
        input,
        source: source.to_owned(),
        channel,
    });
}

fn check_input(cfg: &Config, input: u32) -> Result<(), String> {
    let n = cfg.channels.inputs;
    if input < 1 || input > n {
        return Err(format!(
            "Input {input} does not exist. This Mac has {n} inputs."
        ));
    }
    Ok(())
}

fn truncation_note(done: u32, asked: u32, inputs: u32) -> String {
    format!("Routed {done} of {asked} channels: this Mac has only {inputs} inputs.")
}

/// Applies route operations in order on `cfg`, all or nothing: on error
/// the caller discards the copy. Errors are prefixed with `ops[i]: `.
pub fn apply_ops(cfg: &mut Config, ops: &[Op], rs: &Resolver<'_>) -> Result<OpsResult, String> {
    let mut res = OpsResult::default();
    for (i, op) in ops.iter().enumerate() {
        apply_op(cfg, op, rs, &mut res).map_err(|e| format!("ops[{i}]: {e}"))?;
    }
    cfg.routes.sort_by_key(|r| r.input);
    Ok(res)
}

fn apply_op(
    cfg: &mut Config,
    op: &Op,
    rs: &Resolver<'_>,
    res: &mut OpsResult,
) -> Result<(), String> {
    let inputs = cfg.channels.inputs;
    match op {
        Op::Set {
            input,
            source,
            channel,
        } => {
            check_input(cfg, *input)?;
            let (name, n) = rs
                .ensure(cfg, source, res)
                .ok_or_else(|| format!("no source \"{source}\""))?;
            if *channel < 1 || *channel > n {
                return Err(format!(
                    "{name} has {n} channels; channel {channel} does not exist."
                ));
            }
            set_route(cfg, *input, source, *channel);
        }
        Op::Clear { input, count } => {
            check_input(cfg, *input)?;
            let n = count.unwrap_or(1);
            let end = input.saturating_add(n);
            cfg.routes.retain(|r| r.input < *input || r.input >= end);
        }
        Op::Map {
            source,
            first_channel,
            first_input,
            count,
        } => {
            check_input(cfg, *first_input)?;
            let (name, n) = rs
                .ensure(cfg, source, res)
                .ok_or_else(|| format!("no source \"{source}\""))?;
            let c = first_channel.unwrap_or(1);
            if c < 1 || c > n {
                return Err(format!(
                    "{name} has {n} channels; channel {c} does not exist."
                ));
            }
            let avail = n - c + 1;
            let asked = count.unwrap_or(avail);
            let fit_inputs = inputs - first_input + 1;
            let m = asked.min(avail).min(fit_inputs);
            for j in 0..m {
                set_route(cfg, first_input + j, source, c + j);
            }
            if m < asked {
                if asked > fit_inputs && fit_inputs <= avail {
                    res.notes.push(truncation_note(m, asked, inputs));
                } else {
                    res.notes.push(format!(
                        "Routed {m} of {asked} channels: {name} has only {n} channels."
                    ));
                }
            }
            res.mapped.push(Mapped {
                source: source.clone(),
                first_channel: c,
                first_input: *first_input,
                count: m,
            });
        }
        Op::MapHost {
            host,
            first_input,
            sources: only,
        } => {
            check_input(cfg, *first_input)?;
            let h = rs
                .cat
                .host(host)
                .ok_or_else(|| format!("no device \"{host}\""))?;
            let in_host: Vec<&Source> = h.sources.iter().map(|&i| &rs.cat.sources[i]).collect();
            let list: Vec<&Source> = match only {
                Some(keys) => keys
                    .iter()
                    .map(|k| {
                        in_host
                            .iter()
                            .find(|s| &s.key == k)
                            .copied()
                            .ok_or_else(|| format!("no source \"{k}\" on this device"))
                    })
                    .collect::<Result<_, _>>()?,
                None => in_host
                    .into_iter()
                    .filter(|s| !(s.local && !s.present))
                    .collect(),
            };
            let mut next = *first_input;
            let mut asked = 0u32;
            let mut done = 0u32;
            for s in list {
                let (_, n) = rs
                    .ensure(cfg, &s.key, res)
                    .ok_or_else(|| format!("no source \"{}\"", s.key))?;
                asked += n;
                if next > inputs {
                    continue;
                }
                let m = n.min(inputs - next + 1);
                for j in 0..m {
                    set_route(cfg, next + j, &s.key, 1 + j);
                }
                if m > 0 {
                    res.mapped.push(Mapped {
                        source: s.key.clone(),
                        first_channel: 1,
                        first_input: next,
                        count: m,
                    });
                }
                done += m;
                next += m;
            }
            if done < asked {
                res.notes.push(truncation_note(done, asked, inputs));
            }
        }
        Op::ClearSource { source } => cfg.routes.retain(|r| &r.source != source),
        Op::ClearAll => cfg.routes.clear(),
    }
    Ok(())
}

/// One entry of `before` (SPEC 7.5): an input's route before a change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Before {
    pub input: u32,
    pub source: Option<String>,
    pub channel: Option<u32>,
}

/// The inputs whose route differs between `old` and `new`, with the old
/// route (null when the input was not routed), by input.
pub fn before(old: &[Route], new: &[Route]) -> Vec<Before> {
    let o: BTreeMap<u32, &Route> = old.iter().map(|r| (r.input, r)).collect();
    let n: BTreeMap<u32, &Route> = new.iter().map(|r| (r.input, r)).collect();
    let inputs: std::collections::BTreeSet<u32> = o.keys().chain(n.keys()).copied().collect();
    inputs
        .into_iter()
        .filter(|i| o.get(i) != n.get(i))
        .map(|i| Before {
            input: i,
            source: o.get(&i).map(|r| r.source.clone()),
            channel: o.get(&i).map(|r| r.channel),
        })
        .collect()
}

/// The inverse operations of a change (what the UI sends to undo).
#[cfg(test)]
pub fn inverse_ops(before: &[Before]) -> Vec<Op> {
    before
        .iter()
        .map(|b| match (&b.source, b.channel) {
            (Some(s), Some(c)) => Op::Set {
                input: b.input,
                source: s.clone(),
                channel: c,
            },
            _ => Op::Clear {
                input: b.input,
                count: None,
            },
        })
        .collect()
}

/// Saves the current routes as preset `name` (SPEC 7.5). Err((status,
/// message)): 409 when the name exists and `replace` is false.
pub fn save_preset(
    cfg: &mut Config,
    name: &str,
    replace: bool,
    now_ms: u64,
) -> Result<(), (u16, String)> {
    crate::config::check_preset_name(name).map_err(|e| (400, e))?;
    let name = name.trim();
    let lower = name.to_lowercase();
    if let Some(i) = cfg
        .presets
        .iter()
        .position(|p| p.name.to_lowercase() == lower)
    {
        if !replace {
            return Err((
                409,
                format!("There is already a preset called {}.", cfg.presets[i].name),
            ));
        }
        cfg.presets.remove(i);
    } else if cfg.presets.len() >= crate::config::MAX_PRESETS {
        return Err((
            400,
            format!("At most {} presets.", crate::config::MAX_PRESETS),
        ));
    }
    cfg.presets.push(Preset {
        name: name.to_owned(),
        saved_unix_ms: now_ms,
        routes: cfg.routes.clone(),
    });
    Ok(())
}

/// Index of preset `name` (case-insensitive).
pub fn find_preset(cfg: &Config, name: &str) -> Option<usize> {
    let lower = name.trim().to_lowercase();
    cfg.presets
        .iter()
        .position(|p| p.name.to_lowercase() == lower)
}

/// Result counts of a preset apply (SPEC 7.5).
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct PresetResult {
    pub added: u32,
    pub removed: u32,
    pub replaced: u32,
    pub unchanged: u32,
    pub missing: Vec<Route>,
}

/// Replaces all routes with preset `idx`'s on `cfg` (the caller discards
/// the copy for a dry run). Routes to inputs above the count or to
/// sources that are neither remembered, local, present nor tombstoned are
/// skipped (`missing`).
pub fn apply_preset(cfg: &mut Config, idx: usize, rs: &Resolver<'_>) -> PresetResult {
    let preset = cfg.presets[idx].clone();
    let old = cfg.routes.clone();
    let mut res = PresetResult::default();
    let mut ops_res = OpsResult::default();
    let mut new: Vec<Route> = Vec::new();
    for r in &preset.routes {
        if r.input < 1 || r.input > cfg.channels.inputs || new.iter().any(|n| n.input == r.input) {
            res.missing.push(r.clone());
            continue;
        }
        match rs.ensure(cfg, &r.source, &mut ops_res) {
            Some(_) => new.push(r.clone()),
            None => res.missing.push(r.clone()),
        }
    }
    let o: HashMap<u32, &Route> = old.iter().map(|r| (r.input, r)).collect();
    let n: HashMap<u32, &Route> = new.iter().map(|r| (r.input, r)).collect();
    for (i, r) in &n {
        match o.get(i) {
            None => res.added += 1,
            Some(x) if x == r => res.unchanged += 1,
            Some(_) => res.replaced += 1,
        }
    }
    res.removed = o.keys().filter(|i| !n.contains_key(i)).count() as u32;
    new.sort_by_key(|r| r.input);
    cfg.routes = new;
    res
}

/// One planned receive subscription (SPEC 7.6).
#[derive(Clone, Debug)]
pub struct PlannedSub {
    /// `"{key}#{part}"`.
    pub id: String,
    pub key: String,
    pub part: u32,
    pub sdp: SdpStream,
    /// Made from a stored SDP while the part is not announced.
    pub stale: bool,
    pub origin_filter: Option<Ipv4Addr>,
    /// Per stream channel (index 0 = channel 1): the inputs it feeds.
    pub map: Vec<Vec<u32>>,
    /// Unsupported SDP or over the 256-stream limit.
    pub error: Option<String>,
}

/// Where a route's audio comes from in the plan.
#[derive(Clone, Debug, PartialEq)]
pub enum Placement {
    /// Subscription index in [`Plan::subs`].
    Sub(usize),
    /// Not received now (source or part absent, unplaced, address taken).
    Waiting { warning: Option<String> },
}

/// The receive plan.
#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub subs: Vec<PlannedSub>,
    /// By input.
    pub routes: BTreeMap<u32, Placement>,
}

impl Plan {
    /// The subscription with this id.
    pub fn sub(&self, id: &str) -> Option<&PlannedSub> {
        self.subs.iter().find(|s| s.id == id)
    }
}

/// The message of a stale subscription that is not made (SPEC 7.6 step 3).
pub fn address_taken_warning(source: &str) -> String {
    format!(
        "Another device now uses this source's network address. Waiting for {source} to come back."
    )
}

/// Computes the receive plan (SPEC 7.6).
pub fn plan(cfg: &Config, cat: &Catalog) -> Plan {
    let mut p = Plan::default();
    // (key, part) → (sdp, stale, map)
    struct Pending<'a> {
        source: &'a Source,
        part: u32,
        sdp: &'a SdpStream,
        stale: bool,
        map: Vec<Vec<u32>>,
    }
    let mut pending: BTreeMap<String, Pending<'_>> = BTreeMap::new();
    let mut waiting: Vec<(u32, Option<String>)> = Vec::new();
    let mut placed: Vec<(u32, String)> = Vec::new();
    // Present streams' addresses, for the stale-address check.
    let present_addrs: Vec<(Ipv4Addr, u16, Ipv4Addr)> = cat
        .sources
        .iter()
        .flat_map(|s| s.parts.iter().filter(|x| x.present))
        .map(|x| (x.sdp.dest_ip, x.sdp.port, x.sdp.origin_ip))
        .collect();
    for r in &cfg.routes {
        let Some(s) = cat.get(&r.source) else {
            waiting.push((r.input, None));
            continue;
        };
        let Some((part, j)) = s.part_for(r.channel) else {
            waiting.push((r.input, None));
            continue;
        };
        if s.local {
            if let Some(w) = crate::sources::local_unreachable(&part.sdp) {
                // A unicast send to another device never comes back to
                // this Mac: no subscription (and no wildcard socket).
                waiting.push((r.input, Some(w)));
                continue;
            }
        }
        let stale = !part.present;
        if stale {
            if !s.present && s.local {
                // A disabled send of this Mac sends nothing.
                waiting.push((r.input, None));
                continue;
            }
            let taken = present_addrs.iter().any(|(d, port, o)| {
                *d == part.sdp.dest_ip && *port == part.sdp.port && *o != part.sdp.origin_ip
            });
            if taken {
                waiting.push((r.input, Some(address_taken_warning(s.display_name()))));
                continue;
            }
        }
        let id = format!("{}#{}", s.key, part.part);
        let e = pending.entry(id.clone()).or_insert_with(|| Pending {
            source: s,
            part: part.part,
            sdp: &part.sdp,
            stale,
            map: vec![Vec::new(); part.sdp.channels as usize],
        });
        if let Some(m) = e.map.get_mut(j as usize - 1) {
            m.push(r.input);
        }
        placed.push((r.input, id));
    }
    let mut index: HashMap<String, usize> = HashMap::new();
    for (n, (id, e)) in pending.into_iter().enumerate() {
        let mut error = check_rx_sdp(e.sdp).err();
        if n >= MAX_RX_STREAMS {
            error = Some(format!("too many network streams ({MAX_RX_STREAMS})"));
        }
        let o = e.sdp.origin_ip;
        // Stale and local subscriptions only take packets from the SDP's
        // origin (a local part's origin is this Mac's own address), so a
        // shared wildcard port cannot latch onto another sender's flow. A
        // send to a loopback address arrives from 127.0.0.1, not from the
        // origin, so it is left unfiltered.
        let local_filter = e.source.local && !e.sdp.dest_ip.is_loopback();
        let origin_filter = e.sdp.source_filter_ip.or_else(|| {
            ((e.stale || local_filter)
                && !o.is_unspecified()
                && !o.is_multicast()
                && !o.is_broadcast())
            .then_some(o)
        });
        index.insert(id.clone(), p.subs.len());
        let mut map = e.map;
        for m in map.iter_mut() {
            m.sort_unstable();
        }
        p.subs.push(PlannedSub {
            id,
            key: e.source.key.clone(),
            part: e.part,
            sdp: e.sdp.clone(),
            stale: e.stale,
            origin_filter,
            map,
            error,
        });
    }
    for (input, id) in placed {
        p.routes.insert(input, Placement::Sub(index[&id]));
    }
    for (input, warning) in waiting {
        p.routes.insert(input, Placement::Waiting { warning });
    }
    p
}

/// Counter samples of one subscription (the api thread samples every
/// 500 ms; the last 5 samples cover 2 s).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sample {
    pub packets: u64,
    pub late: u64,
    pub early: u64,
    pub written: u64,
    pub foreign: u64,
}

/// What the engine knows about a subscription's runtime at one instant.
#[derive(Clone, Debug, Default)]
pub struct SubStatus {
    pub socket_error: Option<String>,
    /// When the runtime was created (host ns).
    pub created_host_ns: u64,
    pub last_rx_host_ns: u64,
    pub last_written_host_ns: u64,
    /// Oldest and newest of the recent samples.
    pub window: Option<(Sample, Sample)>,
}

/// A route's state, error and warning (SPEC 7.6 table).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RouteState {
    pub state: &'static str,
    pub error: Option<String>,
    pub warning: Option<String>,
}

const S: u64 = 1_000_000_000;

/// Evaluates the route state table of SPEC 7.6 (first match wins).
/// `status` is None when the subscription has no runtime (socket failed
/// before creation is reported through `socket_error`).
pub fn route_state(
    placement: Option<&Placement>,
    plan: &Plan,
    status: Option<&SubStatus>,
    source: Option<&Source>,
    clock: &str,
    rx_latency_ms: f64,
    now: u64,
) -> RouteState {
    // A local source's warning names one of its streams (a send this Mac
    // cannot hear); routes of that stream carry it through their Waiting
    // placement, routes of its other streams must not.
    let mut warning = source.filter(|s| !s.local).and_then(|s| s.warning.clone());
    let sub = match placement {
        Some(Placement::Sub(i)) => &plan.subs[*i],
        Some(Placement::Waiting { warning: w }) => {
            return RouteState {
                state: "waiting",
                error: None,
                warning: w.clone().or(warning),
            }
        }
        None => {
            return RouteState {
                state: "waiting",
                error: None,
                warning,
            }
        }
    };
    let err = sub
        .error
        .clone()
        .or_else(|| status.and_then(|s| s.socket_error.clone()));
    if let Some(e) = err {
        return RouteState {
            state: "error",
            error: Some(e),
            warning,
        };
    }
    let st = status.cloned().unwrap_or_default();
    let (d, foreign_grew) = match st.window {
        Some((a, b)) => (
            Sample {
                packets: b.packets - a.packets.min(b.packets),
                late: b.late.saturating_sub(a.late),
                early: b.early.saturating_sub(a.early),
                written: b.written.saturating_sub(a.written),
                foreign: b.foreign.saturating_sub(a.foreign),
            },
            b.foreign > a.foreign,
        ),
        None => (Sample::default(), false),
    };
    if foreign_grew && warning.is_none() {
        warning = Some("Packets from another sender are being ignored.".into());
    }
    let recent = |t: u64| t != 0 && now.saturating_sub(t) < S;
    let bad = d.late + d.early;
    let total = d.packets.max(bad);
    let mostly_bad = total >= 20 && bad * 2 > total;
    if recent(st.last_written_host_ns) && !mostly_bad {
        if warning.is_none() {
            warning = partly_late_warning(d.late + d.early, total);
        }
        if warning.is_none() && clock == "different" {
            // Plays for now, but drifts or steps against this Mac's clock
            // (the source's SDP ts-refclk names another grandmaster).
            warning = Some(DIFFERENT_CLOCK_WARNING.to_owned());
        }
        return RouteState {
            state: "receiving",
            error: None,
            warning,
        };
    }
    if (recent(st.last_rx_host_ns) && !recent(st.last_written_host_ns)) || mostly_bad {
        let p = sub.sdp.frames_per_packet() as f64 / 48.0;
        let msg = if rx_latency_ms < p + 2.0 - 1e-9 {
            format!(
                "Receive buffer too small for this source (needs at least {} ms).",
                fmt_ms(p + 2.0)
            )
        } else if clock == "different" {
            "This source follows a different clock leader. Put both devices on the same PTP \
             clock (for Dante: AES67 mode on, same clock)."
                .to_owned()
        } else {
            "Audio arrives, but too late or too early to play. Check the network clock.".to_owned()
        };
        return RouteState {
            state: "out_of_time",
            error: Some(msg),
            warning,
        };
    }
    let part_present = source
        .map(|s| s.parts.iter().any(|p| p.part == sub.part && p.present))
        .unwrap_or(false);
    if !part_present {
        return RouteState {
            state: "waiting",
            error: None,
            warning,
        };
    }
    if now.saturating_sub(st.created_host_ns) < 3 * S {
        return RouteState {
            state: "connecting",
            error: None,
            warning,
        };
    }
    RouteState {
        state: "no_audio",
        error: None,
        warning,
    }
}

/// Fraction of late or early packets above which a receiving route warns
/// (SPEC 7.6): 1 in 50.
pub const PARTLY_LATE_DIVISOR: u64 = 50;

/// Route warning while a source that follows another clock leader still
/// plays (SPEC 7.6).
pub const DIFFERENT_CLOCK_WARNING: &str = "This source follows a different clock leader than this \
     Mac. It plays for now, but may crackle or drop out. Put both devices on the same PTP clock \
     (for Dante: AES67 mode on, same clock).";

/// "Partly late": more than 2 % of at least 50 recent packets arrived too
/// late or too early to play. The route still plays, with gaps.
pub fn partly_late_warning(bad: u64, total: u64) -> Option<String> {
    if total < 50 || bad * PARTLY_LATE_DIVISOR <= total {
        return None;
    }
    let pct = (bad as f64 * 100.0 / total as f64).round().max(1.0);
    Some(format!(
        "Some audio from this source arrives too late or too early to play ({pct}% of packets). \
         Raise the receive buffer, or check the network clock and the switch."
    ))
}

/// A number of ms without a trailing ".0".
pub fn fmt_ms(x: f64) -> String {
    let r = (x * 100.0).round() / 100.0;
    if (r - r.round()).abs() < 1e-9 {
        format!("{}", r.round() as i64)
    } else {
        format!("{r}")
    }
}

/// Severity order of route states for a source's state (SPEC 7.8).
pub fn severity(state: &str) -> u8 {
    match state {
        "error" => 6,
        "out_of_time" => 5,
        "no_audio" => 4,
        "waiting" => 3,
        "connecting" => 2,
        "receiving" => 1,
        _ => 0,
    }
}

/// The state of a source from the states of its routes.
pub fn source_state<'a>(present: bool, states: impl Iterator<Item = &'a str>) -> &'static str {
    let worst = states.max_by_key(|s| severity(s));
    match worst {
        Some(s) => match s {
            "error" => "error",
            "out_of_time" => "out_of_time",
            "no_audio" => "no_audio",
            "waiting" => "waiting",
            "connecting" => "connecting",
            _ => "receiving",
        },
        None if present => "available",
        None => "waiting",
    }
}

/// The inputs fed by a stream table built from `plan` (input → (sub id,
/// stream channel)), to find released inputs.
pub fn feeds(plan: &Plan, active: &HashSet<String>) -> BTreeMap<u32, (String, u32)> {
    let mut out = BTreeMap::new();
    for s in plan.subs.iter().filter(|s| active.contains(&s.id)) {
        for (j, inputs) in s.map.iter().enumerate() {
            for i in inputs {
                out.insert(*i, (s.id.clone(), j as u32 + 1));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Route;
    use crate::sources::tests::{bare_cfg, base_cfg, dante, ea_part, local_parts};
    use crate::sources::{build, to_remembered};
    use serde_json::json;

    const NODE: &str = "9b0e4d2c1a7f3e65";

    fn cl5() -> Vec<crate::sap::Discovered> {
        (1..=4u64)
            .map(|k| {
                dante(
                    &format!("CL5 : {k}"),
                    [10, 0, 0, 40],
                    k,
                    [239, 1, 1, k as u8],
                    8,
                )
            })
            .collect()
    }

    fn rs<'a>(cat: &'a Catalog, t: &'a [RememberedSource]) -> Resolver<'a> {
        Resolver {
            cat,
            tombstones: t,
            now_ms: 5,
        }
    }

    #[test]
    fn op_json() {
        let ops: Vec<Op> = serde_json::from_value(json!([
            {"op": "set", "input": 1, "source": "k", "channel": 2},
            {"op": "clear", "input": 3},
            {"op": "map", "source": "k", "first_input": 1},
            {"op": "map_host", "host": "h", "first_input": 1, "sources": ["a"]},
            {"op": "clear_source", "source": "k"},
            {"op": "clear_all"}
        ]))
        .unwrap();
        assert_eq!(ops.len(), 6);
        assert!(
            serde_json::from_value::<Op>(json!({"op": "set", "input": 1, "source": "k",
            "channel": 2, "x": 1}))
            .is_err()
        );
        assert!(serde_json::from_value::<Op>(json!({"op": "nope"})).is_err());
    }

    #[test]
    fn map_host_routes_four_flows_in_one_op() {
        let mut c = base_cfg();
        let remote = cl5();
        let cat = build(&c, &local_parts(&c), &remote);
        let host = cat
            .sources
            .iter()
            .find(|s| s.name == "CL5 : 1")
            .unwrap()
            .host_key
            .clone();
        let r = apply_ops(
            &mut c,
            &[Op::MapHost {
                host: host.clone(),
                first_input: 1,
                sources: None,
            }],
            &rs(&cat, &[]),
        )
        .unwrap();
        assert_eq!(c.routes.len(), 32);
        assert_eq!(r.mapped.len(), 4);
        assert_eq!(r.mapped[1].first_input, 9);
        assert!(r.notes.is_empty());
        assert_eq!(r.remembered.len(), 4, "routing remembers");
        assert_eq!(c.sources.len(), 4);
        let k2 = cat
            .sources
            .iter()
            .find(|s| s.name == "CL5 : 2")
            .unwrap()
            .key
            .clone();
        assert_eq!(
            c.routes[8],
            Route {
                input: 9,
                source: k2.clone(),
                channel: 1
            }
        );
        c.validate().unwrap();
        // Subset in the given order, truncated at the last input.
        let mut c = base_cfg();
        c.channels.inputs = 20;
        let k4 = cat
            .sources
            .iter()
            .find(|s| s.name == "CL5 : 4")
            .unwrap()
            .key
            .clone();
        let r = apply_ops(
            &mut c,
            &[Op::MapHost {
                host,
                first_input: 9,
                sources: Some(vec![k4.clone(), k2.clone()]),
            }],
            &rs(&cat, &[]),
        )
        .unwrap();
        assert_eq!(
            r.notes,
            ["Routed 12 of 16 channels: this Mac has only 20 inputs."]
        );
        assert_eq!(c.routes[0].source, k4);
        assert_eq!(c.routes.len(), 12);
        assert_eq!(
            r.mapped[1],
            Mapped {
                source: k2,
                first_channel: 1,
                first_input: 17,
                count: 4
            }
        );
    }

    #[test]
    fn set_map_clear_and_errors() {
        let mut c = base_cfg();
        let remote = vec![
            ea_part(
                NODE,
                "stage",
                "send-1",
                "Band",
                1,
                8,
                [10, 0, 0, 31],
                [239, 69, 31, 1],
            ),
            ea_part(
                NODE,
                "stage",
                "send-1",
                "Band",
                2,
                8,
                [10, 0, 0, 31],
                [239, 69, 31, 2],
            ),
            ea_part(
                NODE,
                "stage",
                "send-1",
                "Band",
                3,
                8,
                [10, 0, 0, 31],
                [239, 69, 31, 3],
            ),
            ea_part(
                NODE,
                "stage",
                "send-1",
                "Band",
                4,
                8,
                [10, 0, 0, 31],
                [239, 69, 31, 4],
            ),
        ];
        let cat = build(&c, &local_parts(&c), &remote);
        let band = crate::sources::ea_key(NODE, "send-1");
        let local = c.local_key("send-1");
        let old = c.routes.clone();
        let r = apply_ops(
            &mut c,
            &[
                Op::Set {
                    input: 40,
                    source: local.clone(),
                    channel: 3,
                },
                Op::Set {
                    input: 2,
                    source: local.clone(),
                    channel: 1,
                },
                Op::Set {
                    input: 3,
                    source: local.clone(),
                    channel: 1,
                },
                Op::Map {
                    source: band.clone(),
                    first_channel: Some(1),
                    first_input: 33,
                    count: None,
                },
            ],
            &rs(&cat, &[]),
        )
        .unwrap();
        assert!(r.notes.is_empty(), "{:?}", r.notes);
        assert_eq!(c.routes.len(), 3 + 32 - 1, "input 40 replaced by the map");
        assert_eq!(
            c.routes.iter().find(|r| r.input == 40).unwrap().source,
            band
        );
        let b = before(&old, &c.routes);
        assert_eq!(b.len(), c.routes.len());
        assert!(b.iter().all(|x| x.source.is_none()));
        // Truncation note.
        let mut c2 = c.clone();
        let r = apply_ops(
            &mut c2,
            &[Op::Map {
                source: band.clone(),
                first_channel: None,
                first_input: 49,
                count: None,
            }],
            &rs(&cat, &[]),
        )
        .unwrap();
        assert_eq!(
            r.notes,
            ["Routed 16 of 32 channels: this Mac has only 64 inputs."]
        );
        assert_eq!(r.mapped[0].count, 16);
        // Errors and all-or-nothing.
        let mut c3 = c.clone();
        let e = apply_ops(
            &mut c3,
            &[
                Op::ClearAll,
                Op::Set {
                    input: 1,
                    source: "x".into(),
                    channel: 1,
                },
            ],
            &rs(&cat, &[]),
        )
        .unwrap_err();
        assert_eq!(e, "ops[1]: no source \"x\"");
        let e = apply_ops(
            &mut c.clone(),
            &[Op::Set {
                input: 65,
                source: local.clone(),
                channel: 1,
            }],
            &rs(&cat, &[]),
        )
        .unwrap_err();
        assert_eq!(
            e,
            "ops[0]: Input 65 does not exist. This Mac has 64 inputs."
        );
        let e = apply_ops(
            &mut c.clone(),
            &[Op::Set {
                input: 1,
                source: band.clone(),
                channel: 40,
            }],
            &rs(&cat, &[]),
        )
        .unwrap_err();
        assert_eq!(
            e,
            "ops[0]: Band has 32 channels; channel 40 does not exist."
        );
        // Inverse ops restore.
        let saved = c.clone();
        let mut c4 = c.clone();
        apply_ops(
            &mut c4,
            &[
                Op::Clear {
                    input: 33,
                    count: Some(4),
                },
                Op::ClearSource {
                    source: local.clone(),
                },
            ],
            &rs(&cat, &[]),
        )
        .unwrap();
        assert_eq!(c4.routes.len(), c.routes.len() - 4 - 2);
        let b = before(&c.routes, &c4.routes);
        assert_eq!(b.len(), 6);
        apply_ops(&mut c4, &inverse_ops(&b), &rs(&cat, &[])).unwrap();
        assert_eq!(c4.routes, saved.routes);
    }

    #[test]
    fn tombstoned_source_is_restored() {
        let mut c = bare_cfg();
        let d = dante("Pulpit", [10, 0, 0, 40], 1, [239, 1, 1, 1], 2);
        let cat = build(&c, &[], std::slice::from_ref(&d));
        let t = vec![to_remembered(&cat.sources[0], 1)];
        let empty = build(&c, &[], &[]);
        let r = apply_ops(
            &mut c,
            &[Op::Set {
                input: 1,
                source: t[0].key.clone(),
                channel: 2,
            }],
            &rs(&empty, &t),
        )
        .unwrap();
        assert_eq!(r.remembered, [t[0].key.clone()]);
        assert_eq!(c.sources.len(), 1);
    }

    #[test]
    fn presets_save_and_apply() {
        let mut c = base_cfg();
        let local = c.local_key("send-1");
        c.routes = vec![
            Route {
                input: 1,
                source: local.clone(),
                channel: 1,
            },
            Route {
                input: 2,
                source: local.clone(),
                channel: 2,
            },
        ];
        save_preset(&mut c, "Sunday", false, 9).unwrap();
        assert_eq!(save_preset(&mut c, "sunday", false, 9).unwrap_err().0, 409);
        save_preset(&mut c, "sunday", true, 10).unwrap();
        assert_eq!(c.presets.len(), 1);
        c.presets[0].routes.push(Route {
            input: 99,
            source: local.clone(),
            channel: 1,
        });
        c.presets[0].routes.push(Route {
            input: 5,
            source: "aes67-gone".into(),
            channel: 1,
        });
        c.routes = vec![
            Route {
                input: 2,
                source: local.clone(),
                channel: 5,
            },
            Route {
                input: 3,
                source: local.clone(),
                channel: 3,
            },
        ];
        let cat = build(&c, &local_parts(&c), &[]);
        let mut dry = c.clone();
        let r = apply_preset(&mut dry, 0, &rs(&cat, &[]));
        assert_eq!((r.added, r.replaced, r.removed, r.unchanged), (1, 1, 1, 0));
        assert_eq!(r.missing.len(), 2);
        assert_eq!(dry.routes.len(), 2);
        assert_eq!(c.routes.len(), 2, "dry run uses a copy");
        assert!(save_preset(&mut c, "a/b", false, 1).is_err());
    }

    #[test]
    fn plan_subscriptions_and_maps() {
        let mut c = base_cfg();
        let remote = vec![
            ea_part(
                NODE,
                "stage",
                "send-1",
                "Band",
                1,
                8,
                [10, 0, 0, 31],
                [239, 69, 31, 1],
            ),
            ea_part(
                NODE,
                "stage",
                "send-1",
                "Band",
                2,
                8,
                [10, 0, 0, 31],
                [239, 69, 31, 2],
            ),
            dante("CL5 : 1", [10, 0, 0, 40], 1, [239, 1, 1, 1], 8),
        ];
        let cat = build(&c, &local_parts(&c), &remote);
        let band = crate::sources::ea_key(NODE, "send-1");
        let cl = cat
            .sources
            .iter()
            .find(|s| s.name == "CL5 : 1")
            .unwrap()
            .key
            .clone();
        let local = c.local_key("send-1");
        apply_ops(
            &mut c,
            &[
                Op::Set {
                    input: 40,
                    source: local.clone(),
                    channel: 3,
                },
                Op::Set {
                    input: 2,
                    source: local.clone(),
                    channel: 1,
                },
                Op::Set {
                    input: 3,
                    source: local.clone(),
                    channel: 1,
                },
                Op::Map {
                    source: band.clone(),
                    first_channel: Some(9),
                    first_input: 21,
                    count: Some(8),
                },
                Op::Set {
                    input: 50,
                    source: cl.clone(),
                    channel: 8,
                },
            ],
            &rs(&cat, &[]),
        )
        .unwrap();
        let cat = build(&c, &local_parts(&c), &remote);
        let p = plan(&c, &cat);
        assert_eq!(p.subs.len(), 3);
        let l = p.sub(&format!("{local}#1")).unwrap();
        assert_eq!(l.map[0], [2, 3], "fan-out");
        assert_eq!(l.map[2], [40]);
        assert!(l.map[1].is_empty());
        let b = p.sub(&format!("{band}#2")).unwrap();
        assert_eq!(
            b.map.iter().map(|m| m[0]).collect::<Vec<_>>(),
            (21..=28).collect::<Vec<_>>()
        );
        assert!(!b.stale);
        assert_eq!(
            b.origin_filter,
            Some(Ipv4Addr::new(10, 0, 0, 31)),
            "source-filter"
        );
        assert_eq!(
            p.routes[&50],
            Placement::Sub(p.subs.iter().position(|s| s.key == cl).unwrap())
        );
        // The band goes away: stale subscription with its o= filter.
        let cat = build(&c, &local_parts(&c), &remote[2..]);
        let p = plan(&c, &cat);
        let b = p.sub(&format!("{band}#2")).unwrap();
        assert!(b.stale);
        assert_eq!(b.origin_filter, Some(Ipv4Addr::new(10, 0, 0, 31)));
        // Another device takes the address: no subscription, warning.
        let thief = dante("Other", [10, 0, 0, 99], 5, [239, 69, 31, 2], 2);
        let cat = build(&c, &local_parts(&c), &[remote[2].clone(), thief]);
        let p = plan(&c, &cat);
        assert!(p.sub(&format!("{band}#2")).is_none());
        match &p.routes[&21] {
            Placement::Waiting { warning: Some(w) } => {
                assert!(w.contains("Another device now uses"))
            }
            x => panic!("{x:?}"),
        }
        // Unplaced: a channel beyond the known parts.
        c.routes.push(Route {
            input: 60,
            source: band.clone(),
            channel: 30,
        });
        let p = plan(&c, &cat);
        assert_eq!(p.routes[&60], Placement::Waiting { warning: None });
    }

    /// RT-1: a local route from a send whose destination is another device
    /// (unicast) makes no subscription (no wildcard socket that could take
    /// another unicast flow's packets) and waits with a plain reason; a
    /// send to this Mac's own address is still received, filtered to this
    /// Mac's address.
    #[test]
    fn local_route_from_unicast_send_waits_without_subscribing() {
        let mut c = base_cfg();
        c.sends[0].streams[0].dest = "10.0.0.50".into();
        c.validate().unwrap();
        let local = c.local_key("send-1");
        let cat = build(&c, &local_parts(&c), &[]);
        let src = cat.get(&local).unwrap();
        let want = "foh 1-8 goes to one device (10.0.0.50), so this Mac cannot hear it. \
                    Use an automatic (multicast) address to monitor it here.";
        assert_eq!(src.warning.as_deref(), Some(want));
        assert_eq!(
            cat.host("local").unwrap().warning,
            None,
            "not a device warning"
        );
        apply_ops(
            &mut c,
            &[Op::Map {
                source: local.clone(),
                first_channel: Some(1),
                first_input: 1,
                count: Some(8),
            }],
            &rs(&cat, &[]),
        )
        .unwrap();
        let cat = build(&c, &local_parts(&c), &[]);
        let p = plan(&c, &cat);
        assert!(p.subs.is_empty(), "{:?}", p.subs);
        for i in 1..=8 {
            assert_eq!(
                p.routes[&i],
                Placement::Waiting {
                    warning: Some(want.into())
                }
            );
        }
        let st = route_state(p.routes.get(&1), &p, None, cat.get(&local), "same", 5.0, 0);
        assert_eq!(st.state, "waiting");
        assert_eq!(st.warning.as_deref(), Some(want));
        // Sent to this Mac's own address (local_parts uses 10.0.0.20): it
        // arrives, so it is subscribed, with an origin filter.
        c.sends[0].streams[0].dest = "10.0.0.20".into();
        let cat = build(&c, &local_parts(&c), &[]);
        assert_eq!(cat.get(&local).unwrap().warning, None);
        let p = plan(&c, &cat);
        assert_eq!(p.subs.len(), 1);
        assert_eq!(p.subs[0].origin_filter, Some(Ipv4Addr::new(10, 0, 0, 20)));
        // A multi-stream send with only stream 1 unicast: routes of stream
        // 2 are subscribed and carry no warning.
        c.sends[0].streams[0].dest = "10.0.0.50".into();
        crate::sends::add(&mut c, 0, &(9..=16).collect::<Vec<_>>(), 1).unwrap();
        c.assign_auto_dests(Ipv4Addr::new(10, 0, 0, 20)).unwrap();
        c.routes.push(Route {
            input: 9,
            source: local.clone(),
            channel: 9,
        });
        let cat = build(&c, &local_parts(&c), &[]);
        let p = plan(&c, &cat);
        assert_eq!(p.subs.len(), 1);
        assert_eq!(p.subs[0].part, 2);
        let st = route_state(p.routes.get(&9), &p, None, cat.get(&local), "same", 5.0, 0);
        assert_eq!(st.warning, None);
        let st = route_state(p.routes.get(&1), &p, None, cat.get(&local), "same", 5.0, 0);
        assert_eq!(st.warning.as_deref(), Some(want));
        c.routes.retain(|r| r.input != 9);
        crate::sends::remove(&mut c, 0, &(9..=16).collect::<Vec<_>>(), 1).unwrap();
        // Multicast (the default) is unchanged: subscribed, source-filter.
        c.sends[0].streams[0].dest = "239.69.20.1".into();
        let cat = build(&c, &local_parts(&c), &[]);
        let p = plan(&c, &cat);
        assert_eq!(p.subs.len(), 1);
        assert!(p.routes.values().all(|r| matches!(r, Placement::Sub(0))));
    }

    #[test]
    fn plan_limit_of_256_subscriptions() {
        let mut c = bare_cfg();
        c.channels.inputs = 256;
        let remote: Vec<_> = (0..257u64)
            .map(|k| {
                dante(
                    &format!("S{k}"),
                    [10, 0, 1, (k % 250) as u8],
                    k + 1,
                    [239, 2, (k / 200) as u8, (k % 200) as u8 + 1],
                    1,
                )
            })
            .collect();
        let cat = build(&c, &[], &remote);
        for (n, s) in cat.sources.iter().take(256).enumerate() {
            c.routes.push(Route {
                input: n as u32 + 1,
                source: s.key.clone(),
                channel: 1,
            });
            c.sources.push(to_remembered(s, 1));
        }
        let p = plan(&c, &cat);
        assert_eq!(p.subs.len(), 256);
        assert!(p.subs.iter().all(|s| s.error.is_none()));
    }

    fn state(
        st: &SubStatus,
        p: &Plan,
        src: &Source,
        lat: f64,
        clock: &str,
        now: u64,
    ) -> RouteState {
        route_state(
            Some(&Placement::Sub(0)),
            p,
            Some(st),
            Some(src),
            clock,
            lat,
            now,
        )
    }

    #[test]
    fn route_states_in_order() {
        let mut c = bare_cfg();
        let remote = vec![dante("CL5 : 1", [10, 0, 0, 40], 1, [239, 1, 1, 1], 8)];
        let cat = build(&c, &[], &remote);
        c.sources.push(to_remembered(&cat.sources[0], 1));
        c.routes.push(Route {
            input: 1,
            source: cat.sources[0].key.clone(),
            channel: 1,
        });
        let cat = build(&c, &[], &remote);
        let p = plan(&c, &cat);
        let src = &cat.sources[0];
        let now = 100 * S;
        let mut st = SubStatus {
            created_host_ns: now - S,
            ..SubStatus::default()
        };
        assert_eq!(state(&st, &p, src, 5.0, "same", now).state, "connecting");
        st.created_host_ns = now - 4 * S;
        assert_eq!(state(&st, &p, src, 5.0, "same", now).state, "no_audio");
        st.last_rx_host_ns = now - S / 2;
        let o = state(&st, &p, src, 1.0, "same", now);
        assert_eq!(o.state, "out_of_time");
        assert_eq!(
            o.error.unwrap(),
            "Receive buffer too small for this source (needs at least 3 ms)."
        );
        let o = state(&st, &p, src, 5.0, "different", now);
        assert!(o.error.unwrap().contains("different clock leader"));
        let o = state(&st, &p, src, 5.0, "same", now);
        assert!(o.error.unwrap().contains("too late or too early"));
        st.last_written_host_ns = now - S / 2;
        assert_eq!(state(&st, &p, src, 5.0, "same", now).state, "receiving");
        assert_eq!(state(&st, &p, src, 5.0, "same", now).warning, None);
        // Receiving, but from a source on another clock leader: a warning.
        let o = state(&st, &p, src, 5.0, "different", now);
        assert_eq!(o.state, "receiving");
        assert_eq!(o.warning.as_deref(), Some(DIFFERENT_CLOCK_WARNING));
        assert!(!DIFFERENT_CLOCK_WARNING.contains('\u{2014}'));
        // More than half of >= 20 packets late: out of time.
        let a = Sample {
            packets: 0,
            late: 0,
            early: 0,
            written: 0,
            foreign: 0,
        };
        let b = Sample {
            packets: 40,
            late: 30,
            early: 0,
            written: 10,
            foreign: 3,
        };
        st.window = Some((a, b));
        let o = state(&st, &p, src, 5.0, "same", now);
        assert_eq!(o.state, "out_of_time");
        assert_eq!(
            o.warning.as_deref(),
            Some("Packets from another sender are being ignored.")
        );
        st.window = Some((
            a,
            Sample {
                packets: 10,
                late: 9,
                ..b
            },
        ));
        assert_eq!(
            state(&st, &p, src, 5.0, "same", now).state,
            "receiving",
            "fewer than 20"
        );
        // Partly late: 3 % of 2000 packets late, the route still receives
        // but warns; 1 % does not warn.
        let mut partly = |late: u64| {
            st.window = Some((
                a,
                Sample {
                    packets: 2000,
                    late,
                    early: 0,
                    written: 2000 - late,
                    foreign: 0,
                },
            ));
            state(&st, &p, src, 5.0, "same", now)
        };
        let o = partly(60);
        assert_eq!(o.state, "receiving");
        assert!(
            o.warning
                .as_deref()
                .unwrap()
                .contains("too late or too early to play (3% of packets)"),
            "{o:?}"
        );
        let o = partly(20);
        assert_eq!((o.state, o.warning), ("receiving", None));
        assert!(partly_late_warning(5, 40).is_none(), "too few packets");
        // Error wins.
        st.socket_error = Some("port busy".into());
        let o = state(&st, &p, src, 5.0, "same", now);
        assert_eq!((o.state, o.error.as_deref()), ("error", Some("port busy")));
        // Waiting: the source is absent and nothing arrives.
        let cat2 = build(&c, &[], &[]);
        let p2 = plan(&c, &cat2);
        let st2 = SubStatus {
            created_host_ns: now - 10 * S,
            ..SubStatus::default()
        };
        assert_eq!(
            state(&st2, &p2, &cat2.sources[0], 5.0, "same", now).state,
            "waiting"
        );
        assert_eq!(
            route_state(None, &p2, None, None, "same", 5.0, now).state,
            "waiting"
        );
        assert_eq!(fmt_ms(3.0), "3");
        assert_eq!(fmt_ms(2.125), "2.13");
    }

    #[test]
    fn source_state_order() {
        assert_eq!(
            source_state(true, ["receiving", "waiting"].into_iter()),
            "waiting"
        );
        assert_eq!(
            source_state(true, ["no_audio", "out_of_time"].into_iter()),
            "out_of_time"
        );
        assert_eq!(source_state(true, std::iter::empty()), "available");
        assert_eq!(source_state(false, std::iter::empty()), "waiting");
    }
}
