// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Sends: places, packing into AES67 streams of at most 8 channels, part
//! names, channel list text, bandwidth and the per-part SDP (SPEC 7.3,
//! 5.1). Pure functions on the config; the engine applies the result.
//!
//! A send is an ordered list of places (device outputs or empty). Part k
//! carries places `[(k-1)·cps, k·cps)`. Places never move and never change
//! content by themselves: `add` appends, `remove` leaves a silent place,
//! and only `place` fills an empty place.

use std::collections::HashSet;
use std::net::Ipv4Addr;
use std::ops::Range;

use ea_core::sdp::{session_id_for, EaMeta, SdpStream};

use crate::config::{
    check_send_name, Config, RetiredStream, SendConfig, SendStream, MAX_RETIRED, MAX_SENDS,
    MAX_SEND_NAME_CHARS, MAX_TX_CHANNELS,
};

/// Number of parts for `n` places in streams of `cps` channels.
pub fn part_count(n: usize, cps: u32) -> usize {
    n.div_ceil(cps.max(1) as usize)
}

/// The places (0-based indexes into `slots`) of part `k` (1-based).
pub fn part_places(send: &SendConfig, k: usize) -> Range<usize> {
    let cps = send.channels_per_stream.max(1) as usize;
    let start = (k - 1) * cps;
    start.min(send.slots.len())..(k * cps).min(send.slots.len())
}

/// The send position (1-based place index) of part `k`'s channel 1.
pub fn part_first(send: &SendConfig, k: usize) -> u32 {
    ((k - 1) * send.channels_per_stream.max(1) as usize + 1) as u32
}

/// Part name: the custom name if set, else `"{send name} {a}-{b}"` with
/// the full place range of the part (SPEC 7.3), cut to 128 characters.
pub fn part_name(send: &SendConfig, k: usize) -> String {
    if let Some(n) = send.streams.get(k - 1).and_then(|s| s.name.as_ref()) {
        return n.chars().take(crate::config::MAX_NAME_CHARS).collect();
    }
    computed_part_name(&send.name, send.channels_per_stream, k)
}

/// The computed name of part `k` of a send called `name`.
pub fn computed_part_name(name: &str, cps: u32, k: usize) -> String {
    let cps = cps.max(1) as usize;
    let a = (k - 1) * cps + 1;
    let b = k * cps;
    let s = if a == b {
        format!("{} {a}", name.trim())
    } else {
        format!("{} {a}-{b}", name.trim())
    };
    s.chars().take(crate::config::MAX_NAME_CHARS).collect()
}

/// Parses channel list text (SPEC 7.3): `N` or `A-B` items separated by
/// commas, spaces ignored, 1-based, each within 1..count, at most 256
/// channels; duplicates keep the first occurrence.
pub fn parse_channel_list(text: &str, count: u32) -> Result<Vec<u32>, String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() {
        return Err("No channels given.".into());
    }
    for item in compact.split(',') {
        let bad = || format!("'{item}' is not a channel number or range");
        let (a, b) = match item.split_once('-') {
            Some((a, b)) => (
                a.parse::<u32>().map_err(|_| bad())?,
                b.parse::<u32>().map_err(|_| bad())?,
            ),
            None => {
                let n = item.parse::<u32>().map_err(|_| bad())?;
                (n, n)
            }
        };
        if a > b {
            return Err(bad());
        }
        for n in [a, b] {
            if n < 1 || n > count {
                return Err(format!("channel {n} is outside 1..{count}"));
            }
        }
        for n in a..=b {
            if seen.insert(n) {
                out.push(n);
                if out.len() > 256 {
                    return Err("At most 256 channels.".into());
                }
            }
        }
    }
    Ok(out)
}

/// The non-empty places' outputs in place order with ascending runs
/// merged: "1-8, 10, 12-16".
pub fn format_channel_list(slots: &[Option<u32>]) -> String {
    let outs: Vec<u32> = slots.iter().flatten().copied().collect();
    let mut parts = Vec::new();
    let mut i = 0;
    while i < outs.len() {
        let mut j = i;
        while j + 1 < outs.len() && outs[j + 1] == outs[j] + 1 {
            j += 1;
        }
        if j > i {
            parts.push(format!("{}-{}", outs[i], outs[j]));
        } else {
            parts.push(outs[i].to_string());
        }
        i = j + 1;
    }
    parts.join(", ")
}

/// Bandwidth of one stream of `ch` channels in Mbit/s (unrounded):
/// (54 + 144 × ch) bytes × 1000 packets/s × 8 bit.
pub fn stream_mbps(ch: usize) -> f64 {
    (54.0 + 144.0 * ch as f64) * 8000.0 / 1e6
}

/// Rounds to 0.1.
pub fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// Bandwidth of a send (unrounded).
pub fn send_mbps(send: &SendConfig) -> f64 {
    (1..=part_count(send.slots.len(), send.channels_per_stream))
        .map(|k| stream_mbps(part_places(send, k).len()))
        .sum()
}

/// Total transmit bandwidth of the enabled sends (unrounded).
pub fn total_mbps(cfg: &Config) -> f64 {
    cfg.sends.iter().filter(|s| s.enabled).map(send_mbps).sum()
}

/// Bandwidth above which a change needs `confirm` (SPEC 7.3).
pub const CONFIRM_MBPS: f64 = 100.0;
/// A send above this many channels on Wi-Fi needs `confirm`.
pub const CONFIRM_WIRELESS_CHANNELS: usize = 16;

/// Which confirmation a send change needs, if any (SPEC 7.3): only for a
/// change that raises the total; `bandwidth` above 100 Mbit/s, else
/// `wireless` when on Wi-Fi and the changed send carries more than 16
/// channels. Never on loopback.
pub fn needs_confirm(
    old: &Config,
    new: &Config,
    changed_send: &str,
    wireless: bool,
    loopback: bool,
) -> Option<&'static str> {
    if loopback {
        return None;
    }
    let (o, n) = (total_mbps(old), total_mbps(new));
    if n <= o + 1e-9 {
        return None;
    }
    if n > CONFIRM_MBPS {
        return Some("bandwidth");
    }
    let ch = new
        .sends
        .iter()
        .find(|s| s.id == changed_send)
        .filter(|s| s.enabled)
        .map(|s| s.slots.len())
        .unwrap_or(0);
    if wireless && ch > CONFIRM_WIRELESS_CHANNELS {
        return Some("wireless");
    }
    None
}

/// The message for a needed confirmation.
pub fn confirm_message(kind: &str, total_mbps: f64) -> String {
    match kind {
        "bandwidth" => format!(
            "This sends about {:.0} Mbit/s of audio. Without IGMP snooping on the network \
             switches, this reaches every device on the network. Continue?",
            total_mbps
        ),
        _ => "This Mac is on Wi-Fi. Sending more than 16 channels over Wi-Fi will drop out and \
              can disturb the whole wireless network."
            .into(),
    }
}

fn name_taken(cfg: &Config, name: &str, except: Option<&str>) -> bool {
    let n = name.trim().to_lowercase();
    cfg.sends
        .iter()
        .any(|s| Some(s.id.as_str()) != except && s.name.trim().to_lowercase() == n)
}

fn check_name(cfg: &Config, name: &str, except: Option<&str>) -> Result<String, String> {
    let name = name.trim();
    check_send_name(name)?;
    if name.chars().count() > MAX_SEND_NAME_CHARS {
        return Err(format!(
            "The send name must be at most {MAX_SEND_NAME_CHARS} characters."
        ));
    }
    if name_taken(cfg, name, except) {
        return Err(format!("There is already a send called {name}."));
    }
    Ok(name.to_owned())
}

fn check_outputs(cfg: &Config, outputs: &[u32]) -> Result<(), String> {
    for &o in outputs {
        if o < 1 || o > cfg.channels.outputs {
            return Err(format!(
                "Output {o} does not exist. This Mac has {} outputs.",
                cfg.channels.outputs
            ));
        }
    }
    Ok(())
}

/// A fresh send id `send-{next_send_seq}` (skipping ids already used);
/// advances `next_send_seq`. Ids are never reused.
pub fn new_send_id(cfg: &mut Config) -> String {
    let mut n = cfg.next_send_seq.max(1);
    loop {
        let id = format!("send-{n}");
        let taken = cfg.sends.iter().any(|s| s.id == id)
            || cfg
                .sends
                .iter()
                .flat_map(|s| &s.streams)
                .any(|st| st.id.starts_with(&format!("{id}.")))
            || cfg
                .retired_streams
                .iter()
                .any(|r| r.id.starts_with(&format!("{id}.")));
        if !taken {
            cfg.next_send_seq = n + 1;
            return id;
        }
        n += 1;
    }
}

/// Index of send `id`.
pub fn find(cfg: &Config, id: &str) -> Option<usize> {
    cfg.sends.iter().position(|s| s.id == id)
}

/// Creates a send (SPEC 7.3 `create`): outputs deduplicated keeping the
/// first occurrence; returns its id.
pub fn create(
    cfg: &mut Config,
    name: &str,
    outputs: &[u32],
    cps: u32,
    port: u16,
    enabled: bool,
    now_ms: u64,
) -> Result<String, String> {
    let name = check_name(cfg, name, None)?;
    if cfg.sends.len() >= MAX_SENDS {
        return Err(format!("At most {MAX_SENDS} sends."));
    }
    if !(1..=MAX_TX_CHANNELS).contains(&cps) {
        return Err("Channels per stream must be 1 to 8.".into());
    }
    crate::config::check_port(port)?;
    check_outputs(cfg, outputs)?;
    let mut seen = HashSet::new();
    let slots: Vec<Option<u32>> = outputs
        .iter()
        .filter(|o| seen.insert(**o))
        .map(|&o| Some(o))
        .collect();
    if slots.is_empty() {
        return Err("A send needs at least one channel.".into());
    }
    if slots.len() > 256 {
        return Err("A send has at most 256 channels.".into());
    }
    let id = new_send_id(cfg);
    cfg.sends.push(SendConfig {
        id: id.clone(),
        name,
        enabled,
        channels_per_stream: cps,
        port,
        slots,
        streams: Vec::new(),
    });
    let i = cfg.sends.len() - 1;
    reconcile(cfg, i, now_ms);
    Ok(id)
}

/// `add`: every output not already in the send is appended, in order.
pub fn add(cfg: &mut Config, i: usize, outputs: &[u32], now_ms: u64) -> Result<(), String> {
    check_outputs(cfg, outputs)?;
    let send = &mut cfg.sends[i];
    let mut have: HashSet<u32> = send.slots.iter().flatten().copied().collect();
    for &o in outputs {
        if have.insert(o) {
            send.slots.push(Some(o));
        }
    }
    if send.slots.len() > 256 {
        return Err("A send has at most 256 places.".into());
    }
    reconcile(cfg, i, now_ms);
    Ok(())
}

/// `place`: puts `output` into the empty place `position` (1-based).
pub fn place(cfg: &mut Config, i: usize, position: u32, output: u32) -> Result<(), String> {
    check_outputs(cfg, &[output])?;
    let send = &mut cfg.sends[i];
    let name = send.name.clone();
    let p = position as usize;
    if p < 1 || p > send.slots.len() {
        return Err(format!("{name} has no place {position}."));
    }
    if let Some(o) = send.slots[p - 1] {
        return Err(format!(
            "Place {position} of {name} already carries output {o}."
        ));
    }
    if send.slots.contains(&Some(output)) {
        return Err(format!("Output {output} is already in {name}."));
    }
    send.slots[p - 1] = Some(output);
    Ok(())
}

/// `remove`: places holding the outputs become empty; trailing empty
/// places are removed.
pub fn remove(cfg: &mut Config, i: usize, outputs: &[u32], now_ms: u64) -> Result<(), String> {
    let send = &mut cfg.sends[i];
    let mut slots = send.slots.clone();
    for s in slots.iter_mut() {
        if s.is_some_and(|o| outputs.contains(&o)) {
            *s = None;
        }
    }
    while slots.last() == Some(&None) {
        slots.pop();
    }
    if slots.is_empty() {
        return Err("A send needs at least one channel. Delete the send instead.".into());
    }
    send.slots = slots;
    reconcile(cfg, i, now_ms);
    Ok(())
}

/// One edit of a send's outputs (PATCH `add_outputs` / `remove_outputs`):
/// adds first, then removes. Places emptied by the edit therefore stay
/// silent places and are never refilled by outputs added in the same edit
/// (SPEC 1.1: a place is filled only when the user explicitly chooses to).
pub fn edit_outputs(
    cfg: &mut Config,
    i: usize,
    add_outputs: Option<&[u32]>,
    remove_outputs: Option<&[u32]>,
    now_ms: u64,
) -> Result<(), String> {
    if let Some(o) = add_outputs {
        add(cfg, i, o, now_ms)?;
    }
    if let Some(o) = remove_outputs {
        remove(cfg, i, o, now_ms)?;
    }
    Ok(())
}

/// `set_slots`: replaces the list (validated by the config rules).
pub fn set_slots(
    cfg: &mut Config,
    i: usize,
    slots: Vec<Option<u32>>,
    now_ms: u64,
) -> Result<(), String> {
    check_outputs(cfg, &slots.iter().flatten().copied().collect::<Vec<_>>())?;
    if slots.last() == Some(&None) {
        return Err("The last place must not be empty.".into());
    }
    if slots.iter().flatten().count() == 0 {
        return Err("A send needs at least one channel. Delete the send instead.".into());
    }
    let mut seen = HashSet::new();
    for o in slots.iter().flatten() {
        if !seen.insert(*o) {
            return Err(format!("Output {o} is in the send twice."));
        }
    }
    if slots.len() > 256 {
        return Err("A send has at most 256 places.".into());
    }
    cfg.sends[i].slots = slots;
    reconcile(cfg, i, now_ms);
    Ok(())
}

/// `set_channels_per_stream`: places unchanged, part boundaries move.
pub fn set_channels_per_stream(
    cfg: &mut Config,
    i: usize,
    cps: u32,
    now_ms: u64,
) -> Result<(), String> {
    if !(1..=MAX_TX_CHANNELS).contains(&cps) {
        return Err("Channels per stream must be 1 to 8.".into());
    }
    cfg.sends[i].channels_per_stream = cps;
    reconcile(cfg, i, now_ms);
    Ok(())
}

/// `compact` ("Tidy up"): only the non-empty places, in order.
pub fn compact(cfg: &mut Config, i: usize, now_ms: u64) {
    let s = &mut cfg.sends[i];
    s.slots.retain(Option::is_some);
    reconcile(cfg, i, now_ms);
}

/// `rename`: unique as in `create`.
pub fn rename(cfg: &mut Config, i: usize, name: &str) -> Result<(), String> {
    let id = cfg.sends[i].id.clone();
    let name = check_name(cfg, name, Some(&id))?;
    cfg.sends[i].name = name;
    Ok(())
}

fn retire(cfg: &mut Config, st: &SendStream, now_ms: u64) {
    cfg.retired_streams.retain(|r| r.id != st.id);
    cfg.retired_streams.push(RetiredStream {
        id: st.id.clone(),
        dest: st.dest.clone(),
        port: st.port,
        retired_unix_ms: now_ms,
    });
    while cfg.retired_streams.len() > MAX_RETIRED {
        cfg.retired_streams.remove(0);
    }
}

/// Reconcile (SPEC 7.3): parts 1..min(old, needed) are kept; missing parts
/// are created (id `{send}.{k}`, else `{send}.{k}-{m}`), parts above
/// `needed` are retired.
pub fn reconcile(cfg: &mut Config, i: usize, now_ms: u64) {
    let needed = part_count(cfg.sends[i].slots.len(), cfg.sends[i].channels_per_stream);
    while cfg.sends[i].streams.len() > needed {
        let st = cfg.sends[i].streams.pop().expect("non-empty");
        if !st.dest.trim().is_empty() {
            retire(cfg, &st, now_ms);
        }
    }
    while cfg.sends[i].streams.len() < needed {
        let k = cfg.sends[i].streams.len() + 1;
        let send_id = cfg.sends[i].id.clone();
        let used = |id: &str, own_retired_ok: bool| {
            cfg.sends
                .iter()
                .flat_map(|s| &s.streams)
                .any(|s| s.id == id)
                || (!own_retired_ok && cfg.retired_streams.iter().any(|r| r.id == id))
        };
        let base = format!("{send_id}.{k}");
        let id = if !used(&base, true) {
            base
        } else {
            (2..)
                .map(|m| format!("{send_id}.{k}-{m}"))
                .find(|c| !used(c, false))
                .expect("unbounded")
        };
        let port = cfg.sends[i].port;
        cfg.sends[i].streams.push(SendStream {
            part: k as u32,
            id,
            name: None,
            dest: String::new(),
            port,
        });
    }
}

/// Deletes a send: retires all its parts and removes the routes (and
/// nothing else) that use it as a local source. Returns the removed send
/// and the number of removed routes.
pub fn delete(cfg: &mut Config, id: &str, now_ms: u64) -> Result<(SendConfig, usize), String> {
    let i = find(cfg, id).ok_or_else(|| format!("There is no send {id}."))?;
    let send = cfg.sends.remove(i);
    for st in &send.streams {
        if !st.dest.trim().is_empty() {
            retire(cfg, st, now_ms);
        }
    }
    let key = cfg.local_key(id);
    let before = cfg.routes.len();
    cfg.routes.retain(|r| r.source != key);
    Ok((send, before - cfg.routes.len()))
}

/// The Mac's network name as announced: control characters become spaces,
/// trimmed, at most 64 characters.
pub fn network_name(device_name: &str) -> String {
    crate::config::clean_text(device_name, 64)
}

/// The EtherAudio metadata of part `k` of `send` (SPEC 5.1). Depends only
/// on this part, the send name and the Mac's network name.
pub fn part_meta(cfg: &Config, send: &SendConfig, k: usize) -> EaMeta {
    let places = part_places(send, k);
    let labels: Vec<String> = send.slots[places.clone()]
        .iter()
        .map(|s| {
            s.and_then(|o| cfg.channel_names.output(o))
                .map(|l| l.chars().take(32).collect())
                .unwrap_or_default()
        })
        .collect();
    let labels = if labels.iter().all(String::is_empty) {
        Vec::new()
    } else {
        labels
    };
    let unused: Vec<u16> = send.slots[places]
        .iter()
        .enumerate()
        .filter(|(_, s)| s.is_none())
        .map(|(j, _)| j as u16 + 1)
        .collect();
    EaMeta {
        node_id: cfg.node_id.clone(),
        host: network_name(&cfg.device_name),
        send_id: send.id.clone(),
        part: k as u16,
        first: part_first(send, k) as u16,
        send_name: crate::config::clean_text(&send.name, MAX_SEND_NAME_CHARS),
        labels,
        unused,
    }
}

/// The SDP of part `k` of `send` with session version 0 (the engine sets
/// the version). `dest` is the part's resolved destination.
pub fn part_sdp(
    cfg: &Config,
    send: &SendConfig,
    k: usize,
    origin: Ipv4Addr,
    dest: Ipv4Addr,
    gm: [u8; 8],
) -> SdpStream {
    let st = &send.streams[k - 1];
    let mut sdp = SdpStream::aes67_tx(
        &part_name(send, k),
        origin,
        session_id_for(&st.id),
        0,
        dest,
        st.port,
        part_places(send, k).len() as u16,
        gm,
        cfg.ptp.domain,
    );
    sdp.ea = Some(part_meta(cfg, send, k));
    sdp.raw = sdp.generate();
    sdp
}

/// The play ring channels (0-based) per stream channel of part `k`; −1 for
/// an empty place.
pub fn part_slots(send: &SendConfig, k: usize) -> [i16; 8] {
    let mut out = [-1i16; 8];
    for (j, s) in send.slots[part_places(send, k)].iter().enumerate().take(8) {
        out[j] = s.map(|o| o as i16 - 1).unwrap_or(-1);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    const IP: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 20);

    fn cfg() -> Config {
        let mut c = Config::initial("foh");
        c.assign_auto_dests(IP).unwrap();
        c
    }

    fn texts(c: &Config, id: &str) -> Vec<String> {
        let send = &c.sends[find(c, id).unwrap()];
        let dests = c.resolved_dests(IP);
        (1..=send.streams.len())
            .map(|k| part_sdp(c, send, k, IP, dests[&send.streams[k - 1].id], [1; 8]).raw)
            .collect()
    }

    fn apply(c: &mut Config) {
        c.assign_auto_dests(IP).unwrap();
        c.validate().unwrap();
    }

    #[test]
    fn create_32_packs_into_4_parts() {
        let mut c = cfg();
        let id = create(
            &mut c,
            "Stage Mix",
            &(1..=32).collect::<Vec<_>>(),
            8,
            5004,
            true,
            1,
        )
        .unwrap();
        assert_eq!(id, "send-2");
        apply(&mut c);
        let s = &c.sends[1];
        let names: Vec<_> = (1..=4).map(|k| part_name(s, k)).collect();
        assert_eq!(
            names,
            [
                "Stage Mix 1-8",
                "Stage Mix 9-16",
                "Stage Mix 17-24",
                "Stage Mix 25-32"
            ]
        );
        let ids: Vec<_> = s.streams.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["send-2.1", "send-2.2", "send-2.3", "send-2.4"]);
        assert_eq!(round1(send_mbps(s)), 38.6);
        assert_eq!(round1(stream_mbps(8)), 9.6);
        assert_eq!(c.next_send_seq, 3);
        assert!(create(&mut c, "stage mix ", &[1], 8, 5004, true, 1)
            .unwrap_err()
            .contains("There is already a send called stage mix."));
        assert!(create(&mut c, "X", &[65], 8, 5004, true, 1)
            .unwrap_err()
            .contains("Output 65 does not exist"));
    }

    /// R2: removing the trailing outputs and adding new ones in one edit
    /// keeps the vacated places silent; part 1 keeps its 8 channels and the
    /// new outputs go into a new part.
    #[test]
    fn edit_remove_trailing_and_add_keeps_vacated_places_empty() {
        let mut c = cfg();
        let id = create(
            &mut c,
            "Monitor",
            &(1..=8).collect::<Vec<_>>(),
            8,
            5004,
            true,
            1,
        )
        .unwrap();
        apply(&mut c);
        let i = find(&c, &id).unwrap();
        let part1 = c.sends[i].streams[0].clone();
        let t0 = texts(&c, &id);
        edit_outputs(&mut c, i, Some(&[9, 10, 11, 12]), Some(&[5, 6, 7, 8]), 2).unwrap();
        apply(&mut c);
        let s = &c.sends[i];
        let want: Vec<Option<u32>> = [1, 2, 3, 4]
            .iter()
            .map(|o| Some(*o))
            .chain([None; 4])
            .chain([9, 10, 11, 12].iter().map(|o| Some(*o)))
            .collect();
        assert_eq!(s.slots, want);
        assert_eq!(s.streams.len(), 2);
        assert_eq!(s.streams[0], part1, "part 1 keeps id, dest and port");
        assert_eq!(part_places(s, 1).len(), 8, "part 1 format unchanged");
        assert_eq!(part_name(s, 2), "Monitor 9-16");
        assert_eq!(part_slots(s, 1), [0, 1, 2, 3, -1, -1, -1, -1]);
        let t1 = texts(&c, &id);
        assert_ne!(t1[0], t0[0], "labels/unused change, format does not");
        let p1 = ea_core::sdp::SdpStream::parse(&t1[0]).unwrap();
        assert_eq!(p1.channels, 8);
        // Removing alone still trims trailing empty places (SPEC 7.3).
        edit_outputs(&mut c, i, None, Some(&[9, 10, 11, 12]), 3).unwrap();
        assert_eq!(c.sends[i].slots.len(), 4);
    }

    #[test]
    fn stability_of_add_remove_place() {
        let mut c = cfg();
        let id = create(&mut c, "X", &(1..=32).collect::<Vec<_>>(), 8, 5004, true, 1).unwrap();
        apply(&mut c);
        let i = find(&c, &id).unwrap();
        let before = c.sends[i].streams.clone();
        let t0 = texts(&c, &id);
        // add 33-40 → part 5, parts 1-4 untouched (SDP byte-identical).
        add(&mut c, i, &(33..=40).collect::<Vec<_>>(), 2).unwrap();
        apply(&mut c);
        assert_eq!(c.sends[i].streams.len(), 5);
        assert_eq!(&c.sends[i].streams[..4], &before[..]);
        let t1 = texts(&c, &id);
        assert_eq!(&t1[..4], &t0[..]);
        assert_eq!(
            ea_core::sap::msg_id_hash_for_sdp(&t1[0]),
            ea_core::sap::msg_id_hash_for_sdp(&t0[0])
        );
        // add 41 → part 6.
        add(&mut c, i, &[41], 3).unwrap();
        apply(&mut c);
        assert_eq!(c.sends[i].streams.len(), 6);
        assert_eq!(part_name(&c.sends[i], 6), "X 41-48");
        // remove 3 → place 3 empty, part 1 still 8 channels, unused [3].
        let t2 = texts(&c, &id);
        remove(&mut c, i, &[3], 4).unwrap();
        apply(&mut c);
        assert_eq!(c.sends[i].slots[2], None);
        assert_eq!(part_places(&c.sends[i], 1).len(), 8);
        assert_eq!(part_meta(&c, &c.sends[i], 1).unused, vec![3]);
        let t3 = texts(&c, &id);
        assert_ne!(t3[0], t2[0]);
        assert_eq!(&t3[1..], &t2[1..]);
        // add 50 → appended as place 42 (place 3 stays empty).
        add(&mut c, i, &[50], 5).unwrap();
        apply(&mut c);
        assert_eq!(c.sends[i].slots.len(), 42);
        assert_eq!(c.sends[i].slots[41], Some(50));
        assert_eq!(c.sends[i].slots[2], None);
        // place(3, 51) changes only part 1.
        let t4 = texts(&c, &id);
        place(&mut c, i, 3, 51).unwrap();
        apply(&mut c);
        let t5 = texts(&c, &id);
        assert_ne!(t5[0], t4[0]);
        assert_eq!(&t5[1..], &t4[1..]);
        assert!(place(&mut c, i, 3, 52)
            .unwrap_err()
            .contains("Place 3 of X already carries output 51."));
        assert!(place(&mut c, i, 99, 52).is_err());
        // remove 41 and 50 → part 6 removed and retired.
        let p6 = c.sends[i].streams[5].clone();
        remove(&mut c, i, &[41, 50], 6).unwrap();
        apply(&mut c);
        assert_eq!(c.sends[i].streams.len(), 5);
        assert!(c
            .retired_streams
            .iter()
            .any(|r| r.id == p6.id && r.dest == p6.dest));
        // remove everything → error.
        let all: Vec<u32> = (1..=64).collect();
        assert!(remove(&mut c, i, &all, 7)
            .unwrap_err()
            .contains("A send needs at least one channel. Delete the send instead."));
    }

    #[test]
    fn rename_output_changes_only_its_part() {
        let mut c = cfg();
        let id = create(&mut c, "X", &(1..=16).collect::<Vec<_>>(), 8, 5004, true, 1).unwrap();
        apply(&mut c);
        let t0 = texts(&c, &id);
        c.channel_names.outputs.insert("10".into(), "Snare".into());
        let t1 = texts(&c, &id);
        assert_eq!(t1[0], t0[0]);
        assert_ne!(t1[1], t0[1]);
        let i = find(&c, &id).unwrap();
        assert_eq!(part_meta(&c, &c.sends[i], 2).labels[1], "Snare");
        assert_eq!(part_meta(&c, &c.sends[i], 1).labels.len(), 0);
    }

    #[test]
    fn repack_compact_and_custom_names() {
        let mut c = cfg();
        let id = create(&mut c, "X", &(1..=16).collect::<Vec<_>>(), 8, 5004, true, 1).unwrap();
        apply(&mut c);
        let i = find(&c, &id).unwrap();
        c.sends[i].streams[0].name = Some("Front".into());
        let before = c.sends[i].streams.clone();
        set_channels_per_stream(&mut c, i, 4, 2).unwrap();
        apply(&mut c);
        assert_eq!(c.sends[i].streams.len(), 4);
        assert_eq!(&c.sends[i].streams[..2], &before[..]);
        assert_eq!(part_name(&c.sends[i], 1), "Front");
        assert_eq!(part_name(&c.sends[i], 2), "X 5-8");
        remove(&mut c, i, &[2, 3], 3).unwrap();
        compact(&mut c, i, 4);
        apply(&mut c);
        assert_eq!(c.sends[i].slots.len(), 14);
        assert_eq!(c.sends[i].streams.len(), 4);
        assert_eq!(c.sends[i].slots[1], Some(4));
        assert!(set_channels_per_stream(&mut c, i, 9, 5).is_err());
        rename(&mut c, i, "Y").unwrap();
        assert!(rename(&mut c, i, "foh").is_err(), "first send's name");
        assert_eq!(part_slots(&c.sends[i], 1), [0, 3, 4, 5, -1, -1, -1, -1]);
    }

    #[test]
    fn ids_never_reused_and_retired_addresses() {
        let mut c = cfg();
        let a = create(&mut c, "A", &[1, 2], 8, 5004, true, 1).unwrap();
        apply(&mut c);
        let a_dest = c.sends[1].streams[0].dest.clone();
        let (_, n) = delete(&mut c, &a, 2).unwrap();
        assert_eq!(n, 0);
        let b = create(&mut c, "B", &[1, 2], 8, 5004, true, 3).unwrap();
        apply(&mut c);
        assert_eq!((a.as_str(), b.as_str()), ("send-2", "send-3"));
        assert_ne!(
            c.sends[1].streams[0].dest, a_dest,
            "retired dest not reused"
        );
        // A part re-created with its retired id gets its old dest back.
        let i = find(&c, &b).unwrap();
        add(&mut c, i, &(3..=9).collect::<Vec<_>>(), 4).unwrap();
        apply(&mut c);
        let p2 = c.sends[i].streams[1].clone();
        remove(&mut c, i, &[9], 5).unwrap();
        apply(&mut c);
        add(&mut c, i, &[10], 6).unwrap();
        apply(&mut c);
        assert_eq!(c.sends[i].streams[1].id, p2.id);
        assert_eq!(c.sends[i].streams[1].dest, p2.dest);
        // 65 retirements keep the newest 64.
        for n in 0..65u64 {
            let st = SendStream {
                id: format!("z.{n}"),
                dest: format!("239.1.0.{}", n + 1),
                ..SendStream::default()
            };
            retire(&mut c, &st, n);
        }
        assert_eq!(c.retired_streams.len(), 64);
        assert_eq!(c.retired_streams[0].id, "z.1");
    }

    #[test]
    fn delete_removes_local_routes() {
        let mut c = cfg();
        let key = c.local_key("send-1");
        c.routes.push(crate::config::Route {
            input: 9,
            source: key,
            channel: 1,
        });
        let (_, n) = delete(&mut c, "send-1", 1).unwrap();
        assert_eq!(n, 1);
        assert!(c.routes.is_empty());
    }

    #[test]
    fn bandwidth_gates() {
        let old = cfg();
        let mut big = old.clone();
        create(
            &mut big,
            "Big",
            &(1..=64).collect::<Vec<_>>(),
            8,
            5004,
            true,
            1,
        )
        .unwrap();
        assert_eq!(needs_confirm(&old, &big, "send-2", false, false), None);
        let mut huge = big.clone();
        huge.channels.outputs = 256;
        create(
            &mut huge,
            "Huge",
            &(65..=160).collect::<Vec<_>>(),
            8,
            5004,
            true,
            1,
        )
        .unwrap();
        assert_eq!(
            needs_confirm(&big, &huge, "send-3", false, false),
            Some("bandwidth")
        );
        assert_eq!(
            needs_confirm(&big, &huge, "send-3", false, true),
            None,
            "loopback"
        );
        assert_eq!(
            needs_confirm(&huge, &big, "send-3", false, false),
            None,
            "lowers"
        );
        assert_eq!(
            needs_confirm(&old, &big, "send-2", true, false),
            Some("wireless")
        );
        let mut small = old.clone();
        create(
            &mut small,
            "S",
            &(1..=16).collect::<Vec<_>>(),
            8,
            5004,
            true,
            1,
        )
        .unwrap();
        assert_eq!(needs_confirm(&old, &small, "send-2", true, false), None);
        assert!(confirm_message("bandwidth", 155.2).contains("about 155 Mbit/s"));
    }

    #[test]
    fn channel_lists() {
        assert_eq!(parse_channel_list("1-4, 7,3", 64).unwrap(), [1, 2, 3, 4, 7]);
        assert_eq!(parse_channel_list(" 1 - 2 ", 64).unwrap(), [1, 2]);
        assert_eq!(
            parse_channel_list("x", 64).unwrap_err(),
            "'x' is not a channel number or range"
        );
        assert_eq!(
            parse_channel_list("4-2", 64).unwrap_err(),
            "'4-2' is not a channel number or range"
        );
        assert_eq!(
            parse_channel_list("65", 64).unwrap_err(),
            "channel 65 is outside 1..64"
        );
        assert_eq!(
            parse_channel_list("0", 64).unwrap_err(),
            "channel 0 is outside 1..64"
        );
        assert!(parse_channel_list("", 64).is_err());
        assert!(parse_channel_list("1,,2", 64).is_err());
        assert_eq!(parse_channel_list("1-256", 256).unwrap().len(), 256);
        let slots = vec![
            Some(1),
            Some(2),
            None,
            Some(4),
            Some(5),
            Some(10),
            Some(12),
            Some(13),
        ];
        assert_eq!(format_channel_list(&slots), "1-2, 4-5, 10, 12-13");
        assert_eq!(format_channel_list(&[Some(3), Some(2)]), "3, 2");
    }

    /// Property test: random add/remove/place sequences never change an
    /// existing place's content except through `place`, and never change
    /// an existing part's id, dest or port.
    #[test]
    fn random_edits_keep_places_and_parts() {
        let mut seed: u64 = 0x1234_5678;
        let mut rnd = |n: u32| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 33) % n as u64) as u32
        };
        for _round in 0..30 {
            let mut c = cfg();
            c.channels.outputs = 128;
            let id = create(&mut c, "P", &[1 + rnd(128)], 1 + rnd(8), 5004, true, 0).unwrap();
            apply(&mut c);
            let i = find(&c, &id).unwrap();
            for step in 0..40 {
                let before = c.sends[i].clone();
                let op = rnd(3);
                let mut placed: Option<usize> = None;
                let r = match op {
                    0 => {
                        let outs: Vec<u32> = (0..1 + rnd(10)).map(|_| 1 + rnd(128)).collect();
                        add(&mut c, i, &outs, step)
                    }
                    1 => {
                        let outs: Vec<u32> = (0..1 + rnd(4)).map(|_| 1 + rnd(128)).collect();
                        remove(&mut c, i, &outs, step)
                    }
                    _ => {
                        let pos = 1 + rnd(before.slots.len() as u32);
                        placed = Some(pos as usize - 1);
                        place(&mut c, i, pos, 1 + rnd(128))
                    }
                };
                if r.is_err() {
                    c.sends[i] = before;
                    continue;
                }
                apply(&mut c);
                let after = &c.sends[i];
                for (j, s) in before.slots.iter().enumerate() {
                    if Some(j) == placed {
                        continue;
                    }
                    match after.slots.get(j) {
                        Some(a) if s.is_some() && op == 1 => {
                            assert!(*a == *s || a.is_none())
                        }
                        Some(a) => assert_eq!(a, s, "place {j} changed"),
                        None => assert!(op == 1, "places vanished on add/place"),
                    }
                }
                for (a, b) in before.streams.iter().zip(&after.streams) {
                    assert_eq!((&a.id, &a.dest, a.port), (&b.id, &b.dest, b.port));
                }
            }
        }
    }
}
