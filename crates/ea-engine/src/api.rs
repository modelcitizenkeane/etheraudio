// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The local HTTP JSON API and web UI (SPEC 7.8), on tiny_http.
//!
//! Security: the server binds a loopback address only, and every request
//! must carry `Host: 127.0.0.1:<port>` or `Host: localhost:<port>`
//! (DNS-rebinding guard). Mutating requests additionally must not carry a
//! foreign `Origin`, and requests with a body must be `application/json`
//! (which makes browsers preflight cross-site requests, which we never
//! approve).

use std::collections::BTreeMap;
use std::io::Read;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};
use tiny_http::{Header, Request, Response, Server};

use crate::config::{self, parse_channel_key, Config, RememberedSource, SourceKind, StoredPart};
use crate::engine::{ApiError, Applied, Engine, MutCtx, MutOpts};
use crate::routing::{self, Op};
use crate::sends;
use crate::sources;
use crate::views;

/// Largest accepted request body.
const MAX_BODY: usize = 1 << 20;

include!(concat!(env!("OUT_DIR"), "/ui_files.rs"));

/// The Content-Security-Policy of UI responses (SPEC 7.8).
pub const CSP: &str = "default-src 'self'; img-src 'self' data:; style-src 'self'; \
     script-src 'self'; connect-src 'self'; frame-ancestors 'none'";

/// A request reduced to what the router needs (testable without HTTP).
#[derive(Clone, Debug, Default)]
pub struct ApiRequest {
    pub method: String,
    /// Path without query string.
    pub path: String,
    pub host: Option<String>,
    pub origin: Option<String>,
    pub content_type: Option<String>,
    pub body: Vec<u8>,
}

/// A response produced by the router.
#[derive(Clone, Debug, PartialEq)]
pub struct ApiResponse {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
    /// A UI file (gets the CSP header).
    pub ui: bool,
}

impl ApiResponse {
    fn json(status: u16, v: &Value) -> ApiResponse {
        ApiResponse {
            status,
            content_type: "application/json; charset=utf-8",
            body: serde_json::to_vec(v).expect("json"),
            ui: false,
        }
    }
    fn ok(v: &Value) -> ApiResponse {
        Self::json(200, v)
    }
    fn error(e: &ApiError) -> ApiResponse {
        let mut body = json!({ "error": e.message });
        if let Value::Object(extra) = &e.extra {
            for (k, v) in extra {
                body[k] = v.clone();
            }
        }
        Self::json(e.status, &body)
    }
    fn no_content() -> ApiResponse {
        ApiResponse {
            status: 204,
            content_type: "application/json; charset=utf-8",
            body: Vec::new(),
            ui: false,
        }
    }
}

/// True if `host` names this server: `127.0.0.1:port` or `localhost:port`
/// (case-insensitive; the port may be omitted only when it is 80).
pub fn host_allowed(host: &str, port: u16) -> bool {
    let h = host.trim().to_ascii_lowercase();
    let (name, p) = match h.rsplit_once(':') {
        Some((n, p)) => (n, p.parse::<u16>().ok()),
        None => (h.as_str(), Some(80)),
    };
    (name == "127.0.0.1" || name == "localhost") && p == Some(port)
}

/// True if a browser `Origin` header is our own UI's origin.
pub fn origin_allowed(origin: &str, port: u16) -> bool {
    origin
        .trim()
        .strip_prefix("http://")
        .is_some_and(|rest| host_allowed(rest.trim_end_matches('/'), port))
}

fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn parse_body<T: for<'de> Deserialize<'de>>(body: &[u8]) -> Result<T, ApiError> {
    let body: &[u8] = if body.iter().all(u8::is_ascii_whitespace) {
        b"{}"
    } else {
        body
    };
    serde_json::from_slice(body)
        .map_err(|e| ApiError::bad_request(format!("invalid JSON body: {e}")))
}

/// Outputs given as a list of numbers or as channel list text.
#[derive(Deserialize, Clone, Debug)]
#[serde(untagged)]
enum Outputs {
    List(Vec<u32>),
    Text(String),
}

impl Outputs {
    fn resolve(&self, count: u32) -> Result<Vec<u32>, ApiError> {
        match self {
            Outputs::List(v) => Ok(v.clone()),
            Outputs::Text(t) => sends::parse_channel_list(t, count).map_err(ApiError::bad_request),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SendCreate {
    name: String,
    outputs: Outputs,
    channels_per_stream: Option<u32>,
    port: Option<u16>,
    enabled: Option<bool>,
    confirm: Option<bool>,
    if_revision: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Place {
    position: u32,
    output: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SendPatch {
    name: Option<String>,
    enabled: Option<bool>,
    add_outputs: Option<Outputs>,
    remove_outputs: Option<Outputs>,
    place: Option<Vec<Place>>,
    slots: Option<Vec<Option<u32>>>,
    channels_per_stream: Option<u32>,
    port: Option<u16>,
    confirm: Option<bool>,
    if_revision: Option<String>,
}

/// A field that may be absent, null or a value.
fn double_option<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StreamPatch {
    #[serde(default, deserialize_with = "double_option")]
    name: Option<Option<String>>,
    dest: Option<String>,
    port: Option<u16>,
    if_revision: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OnlyRevision {
    if_revision: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceCreate {
    sdp: String,
    label: Option<String>,
    if_revision: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SourcePatch {
    #[serde(default, deserialize_with = "double_option")]
    label: Option<Option<String>>,
    manual: Option<bool>,
    channel_labels: Option<BTreeMap<String, String>>,
    if_revision: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HostPatch {
    label: Option<String>,
    if_revision: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RoutesPut {
    routes: Vec<config::Route>,
    if_revision: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    ops: Vec<Op>,
    if_revision: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PresetCreate {
    name: String,
    replace: Option<bool>,
    if_revision: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PresetApply {
    dry_run: Option<bool>,
    if_revision: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LockPut {
    locked: bool,
    if_revision: Option<String>,
}

/// `PUT /api/v1/network`: any subset of the `network` settings.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NetworkPut {
    qos: Option<String>,
    igmp_querier: Option<String>,
    igmp_refresh: Option<bool>,
    if_revision: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Regenerate {
    confirm: Option<bool>,
    if_revision: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChannelsPut {
    outputs: u32,
    inputs: u32,
    prune: Option<bool>,
    if_revision: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LatencyPut {
    rx_latency_ms: Option<f64>,
    playout_latency_ms: Option<f64>,
    if_revision: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NamesPut {
    outputs: Option<BTreeMap<String, String>>,
    inputs: Option<BTreeMap<String, String>>,
    if_revision: Option<String>,
}

fn opts(if_revision: Option<String>, lockable: bool) -> MutOpts {
    MutOpts {
        if_revision,
        lockable,
    }
}

fn bad(e: impl Into<String>) -> ApiError {
    ApiError::bad_request(e)
}

/// Routes one request. `port` is the API's bound port (for the Host
/// guard).
pub fn handle(engine: &Engine, req: &ApiRequest, port: u16) -> ApiResponse {
    match route(engine, req, port) {
        Ok(r) => r,
        Err(e) => ApiResponse::error(&e),
    }
}

fn route(engine: &Engine, req: &ApiRequest, port: u16) -> Result<ApiResponse, ApiError> {
    match req.host.as_deref() {
        Some(h) if host_allowed(h, port) => {}
        _ => return Err(ApiError::new(403, "Forbidden Host header.")),
    }
    let m = req.method.as_str();
    let mutating = !matches!(m, "GET" | "HEAD");
    if mutating {
        if let Some(o) = &req.origin {
            if !origin_allowed(o, port) {
                return Err(ApiError::new(403, "Forbidden Origin."));
            }
        }
        if !req.body.is_empty() {
            let ct = req
                .content_type
                .as_deref()
                .unwrap_or("")
                .to_ascii_lowercase();
            if !ct.starts_with("application/json") {
                return Err(ApiError::new(415, "Content-Type must be application/json."));
            }
        }
    }
    let path = if req.path == "/" {
        "/index.html"
    } else {
        req.path.as_str()
    };
    if let Some((_, ct, bytes, _)) = UI_FILES.iter().find(|(p, ..)| *p == path) {
        if m != "GET" {
            return Err(ApiError::new(405, "Method not allowed."));
        }
        return Ok(ApiResponse {
            status: 200,
            content_type: ct,
            body: bytes.to_vec(),
            ui: true,
        });
    }
    let segs: Vec<&str> = req.path.trim_end_matches('/').split('/').collect();
    match segs.as_slice() {
        ["", "api", "v1", rest @ ..] => {
            let decoded: Vec<String> = rest
                .iter()
                .map(|s| percent_decode(s).ok_or_else(|| bad("Bad percent-encoding in the path.")))
                .collect::<Result<_, _>>()?;
            let d: Vec<&str> = decoded.iter().map(String::as_str).collect();
            api_v1(engine, req, m, &d)
        }
        _ => Err(ApiError::not_found("Not found.")),
    }
}

/// A route mutation result: the routes view plus `before`.
fn routes_result(engine: &Engine, applied: &Applied) -> Value {
    let snap = engine.snapshot();
    let mut v = views::routes_json(&snap);
    v["before"] = json!(applied.before);
    v
}

fn send_view(engine: &Engine, id: &str) -> Result<Value, ApiError> {
    let snap = engine.snapshot();
    let send = snap
        .config
        .sends
        .iter()
        .find(|s| s.id == id)
        .ok_or_else(|| ApiError::not_found(format!("There is no send {id}.")))?;
    Ok(views::send_json(&snap, send))
}

fn find_send(cfg: &Config, id: &str) -> Result<usize, ApiError> {
    sends::find(cfg, id).ok_or_else(|| ApiError::not_found(format!("There is no send {id}.")))
}

/// The confirmation gate of SPEC 7.3.
fn gate(
    old: &Config,
    new: &Config,
    id: &str,
    ctx: &MutCtx<'_>,
    confirm: Option<bool>,
) -> Result<(), ApiError> {
    if confirm == Some(true) {
        return Ok(());
    }
    if let Some(kind) = sends::needs_confirm(old, new, id, ctx.wireless, ctx.loopback) {
        let total = sends::total_mbps(new);
        return Err(
            ApiError::new(409, sends::confirm_message(kind, total)).with(json!({
                "confirm": kind,
                "bandwidth_mbps": sends::round1(total),
            })),
        );
    }
    Ok(())
}

/// Conflicts of a channel count change (SPEC 7.8).
fn channel_conflicts(c: &Config, p: u32, r: u32) -> Option<Value> {
    let routes: Vec<u32> = c
        .routes
        .iter()
        .filter(|x| x.input > r)
        .map(|x| x.input)
        .collect();
    let send_outputs: Vec<Value> = c
        .sends
        .iter()
        .filter_map(|s| {
            let o: Vec<u32> = s
                .slots
                .iter()
                .flatten()
                .copied()
                .filter(|o| *o > p)
                .collect();
            (!o.is_empty()).then(|| json!({ "send": s.id, "outputs": o }))
        })
        .collect();
    let over = |m: &BTreeMap<String, String>, n: u32| {
        m.keys()
            .filter(|k| parse_channel_key(k).is_some_and(|x| x > n))
            .count()
    };
    let no = over(&c.channel_names.outputs, p);
    let ni = over(&c.channel_names.inputs, r);
    if routes.is_empty() && send_outputs.is_empty() && no == 0 && ni == 0 {
        return None;
    }
    Some(json!({
        "routes": routes,
        "send_outputs": send_outputs,
        "names": { "outputs": no, "inputs": ni },
    }))
}

/// Removes what a smaller channel count would leave dangling.
fn prune_channels(c: &mut Config, p: u32, r: u32, now_ms: u64) -> Result<(), ApiError> {
    c.routes.retain(|x| x.input <= r);
    let ids: Vec<String> = c.sends.iter().map(|s| s.id.clone()).collect();
    for id in ids {
        let i = sends::find(c, &id).expect("exists");
        let over: Vec<u32> = c.sends[i]
            .slots
            .iter()
            .flatten()
            .copied()
            .filter(|o| *o > p)
            .collect();
        if over.is_empty() {
            continue;
        }
        if c.sends[i].slots.iter().flatten().all(|o| *o > p) {
            sends::delete(c, &id, now_ms).map_err(bad)?;
        } else {
            sends::remove(c, i, &over, now_ms).map_err(bad)?;
        }
    }
    c.channel_names
        .outputs
        .retain(|k, _| parse_channel_key(k).is_some_and(|x| x <= p));
    c.channel_names
        .inputs
        .retain(|k, _| parse_channel_key(k).is_some_and(|x| x <= r));
    Ok(())
}

fn merge_names(
    dst: &mut BTreeMap<String, String>,
    src: BTreeMap<String, String>,
    count: u32,
    what: &str,
) -> Result<(), ApiError> {
    for (k, v) in src {
        let n =
            parse_channel_key(&k).ok_or_else(|| bad(format!("{k:?} is not a channel number.")))?;
        if n < 1 || n > count {
            return Err(bad(format!(
                "{} {n} does not exist. This Mac has {count} {what}s.",
                capitalize(what)
            )));
        }
        let v = v.trim().to_owned();
        if v.is_empty() {
            dst.remove(&k);
        } else {
            dst.insert(k, v);
        }
    }
    Ok(())
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// A remembered source made from a pasted SDP (`POST /api/v1/sources`).
fn source_from_sdp(
    cfg: &Config,
    text: &str,
    label: Option<String>,
) -> Result<RememberedSource, ApiError> {
    let sdp = config::parse_rx_sdp(text).map_err(bad)?;
    let now = config::unix_ms();
    let r = match &sdp.ea {
        Some(ea) => {
            if ea.node_id == cfg.node_id {
                return Err(bad("This SDP describes one of this Mac's own sends."));
            }
            let first = ea.first as u32;
            let mut labels = vec![String::new(); (first - 1) as usize];
            labels.extend(ea.labels.iter().cloned());
            RememberedSource {
                key: sources::ea_key(&ea.node_id, &ea.send_id),
                kind: SourceKind::Etheraudio,
                name: config::clean_text(&ea.send_name, 100),
                label,
                host: config::clean_text(&ea.host, 64),
                node_id: Some(ea.node_id.clone()),
                send_id: Some(ea.send_id.clone()),
                origin_ip: sdp.origin_ip.to_string(),
                session: None,
                channels: first + sdp.channels as u32 - 1,
                labels,
                channel_labels: BTreeMap::new(),
                unused: ea.unused.iter().map(|u| *u as u32 + first - 1).collect(),
                manual: true,
                last_seen_unix_ms: None,
                streams: vec![StoredPart {
                    part: ea.part as u32,
                    sdp: text.to_owned(),
                }],
            }
        }
        None => {
            let (u, s, ip) = sdp.session_identity();
            let base = sources::aes67_key(&u, &s, ip);
            let sess = format!("{u} {s}");
            let mut key = base.clone();
            let mut n = 2;
            while cfg.source(&key).is_some_and(|r| {
                r.session.as_deref() != Some(&sess) || r.origin_ip != ip.to_string()
            }) {
                key = format!("{base}-{n}");
                n += 1;
            }
            RememberedSource {
                key,
                kind: SourceKind::Aes67,
                name: config::name_from_sdp(&sdp.name),
                label,
                host: ip.to_string(),
                node_id: None,
                send_id: None,
                origin_ip: ip.to_string(),
                session: Some(sess),
                channels: sdp.channels as u32,
                labels: sdp.channel_labels.clone(),
                channel_labels: BTreeMap::new(),
                unused: Vec::new(),
                manual: true,
                last_seen_unix_ms: None,
                streams: vec![StoredPart {
                    part: 1,
                    sdp: text.to_owned(),
                }],
            }
        }
    };
    let _ = now;
    Ok(r)
}

fn api_v1(
    engine: &Engine,
    req: &ApiRequest,
    m: &str,
    rest: &[&str],
) -> Result<ApiResponse, ApiError> {
    if matches!(rest.first(), Some(&"tx") | Some(&"rx")) {
        return Err(ApiError::new(
            410,
            "This endpoint was removed in 0.0.2. Use /api/v1/sends and /api/v1/routes.",
        ));
    }
    let body = &req.body;
    match (m, rest) {
        ("GET", ["status"]) => Ok(ApiResponse::ok(&views::status_json(
            engine,
            &engine.snapshot(),
        ))),
        ("GET", ["meters"]) => Ok(ApiResponse::ok(&engine.meters_json())),
        ("GET", ["config"]) => Ok(ApiResponse::ok(
            &serde_json::to_value(engine.config()).expect("json"),
        )),
        ("PUT", ["config"]) => {
            let mut v: Value =
                serde_json::from_slice(body).map_err(|e| bad(format!("invalid JSON body: {e}")))?;
            let if_revision = v
                .as_object_mut()
                .and_then(|o| o.remove("if_revision"))
                .and_then(|r| r.as_str().map(str::to_owned));
            let cfg = if config::is_v1(&v) {
                let mut c = crate::migrate::v1_to_v2(&v, &engine.info.hostname)
                    .map_err(|e| bad(e.to_string()))?
                    .0;
                // The migration made up a node id; this Mac keeps its own,
                // and routes from its own sends follow it.
                let current = engine.config().node_id;
                let (from, to) = (format!("ea-{}-", c.node_id), format!("ea-{current}-"));
                for r in c.routes.iter_mut() {
                    if let Some(rest) = r.source.strip_prefix(&from) {
                        r.source = format!("{to}{rest}");
                    }
                }
                c.node_id = current;
                c
            } else {
                config::parse_strict(&v).map_err(|e| bad(e.to_string()))?
            };
            let (applied, _) = engine.apply_config(cfg, if_revision)?;
            Ok(ApiResponse::ok(
                &serde_json::to_value(applied).expect("json"),
            ))
        }
        ("GET", ["interfaces"]) => {
            let list = engine
                .netifs
                .get()
                .map_err(|e| ApiError::internal(format!("listing network interfaces: {e}")))?;
            Ok(ApiResponse::ok(&crate::netif::interfaces_json(
                &list,
                &engine.info.iface.name,
            )))
        }
        ("GET", ["network"]) => Ok(ApiResponse::ok(&views::network_json(engine))),
        ("PUT", ["network"]) => {
            let b: NetworkPut = parse_body(body)?;
            if b.qos.is_none() && b.igmp_querier.is_none() && b.igmp_refresh.is_none() {
                return Err(bad("Give qos, igmp_querier or igmp_refresh."));
            }
            if let Some(q) = &b.qos {
                if crate::qos::QosProfile::parse(q).is_none() {
                    return Err(bad(crate::qos::parse_error("qos", q)));
                }
            }
            if let Some(m) = &b.igmp_querier {
                if crate::igmp::QuerierMode::parse(m).is_none() {
                    return Err(bad(format!(
                        "igmp_querier must be auto, off or on (got {m:?})"
                    )));
                }
            }
            // Not a routing change: allowed while routing is locked.
            engine.mutate(&opts(b.if_revision, false), |c, _| {
                if let Some(q) = b.qos {
                    c.network.qos = q;
                }
                if let Some(m) = b.igmp_querier {
                    c.network.igmp_querier = m;
                }
                if let Some(r) = b.igmp_refresh {
                    c.network.igmp_refresh = r;
                }
                Ok(())
            })?;
            Ok(ApiResponse::ok(&views::network_json(engine)))
        }
        ("GET", ["discovered"]) => Ok(ApiResponse::ok(&views::discovered_json(
            engine,
            &engine.snapshot(),
        ))),
        ("GET", ["device"]) => Ok(ApiResponse::ok(&views::device_json(
            engine,
            &engine.snapshot(),
        ))),
        ("PUT", ["device", "channels"]) => {
            let b: ChannelsPut = parse_body(body)?;
            for (what, n) in [("outputs", b.outputs), ("inputs", b.inputs)] {
                if !(config::MIN_CHANNELS..=config::MAX_CHANNELS).contains(&n) {
                    return Err(bad(format!(
                        "The number of {what} must be between 1 and 256."
                    )));
                }
            }
            let (_, applied) = engine.mutate(&opts(b.if_revision, true), |c, ctx| {
                if let Some(conf) = channel_conflicts(c, b.outputs, b.inputs) {
                    if b.prune != Some(true) {
                        return Err(ApiError::new(
                            409,
                            "Some routes and sends use channels that would no longer exist.",
                        )
                        .with(json!({ "conflicts": conf })));
                    }
                    prune_channels(c, b.outputs, b.inputs, ctx.now_ms)?;
                }
                c.channels.outputs = b.outputs;
                c.channels.inputs = b.inputs;
                Ok(())
            })?;
            // A prune is a route mutation: it reports `before` (SPEC 7.5).
            let mut v = views::device_json(engine, &engine.snapshot());
            v["before"] = json!(applied.before);
            Ok(ApiResponse::ok(&v))
        }
        ("PUT", ["device", "latency"]) => {
            let b: LatencyPut = parse_body(body)?;
            if b.rx_latency_ms.is_none() && b.playout_latency_ms.is_none() {
                return Err(bad("Give rx_latency_ms or playout_latency_ms."));
            }
            if let Some(x) = b.rx_latency_ms {
                config::check_rx_latency(x).map_err(bad)?;
            }
            if let Some(x) = b.playout_latency_ms {
                config::check_playout_latency(x).map_err(bad)?;
            }
            engine.mutate(&opts(b.if_revision, true), |c, _| {
                if let Some(x) = b.rx_latency_ms {
                    c.rx_latency_ms = x;
                }
                if let Some(x) = b.playout_latency_ms {
                    c.playout_latency_ms = x;
                }
                Ok(())
            })?;
            Ok(ApiResponse::ok(&views::device_json(
                engine,
                &engine.snapshot(),
            )))
        }
        ("GET", ["channel-names"]) => {
            let c = engine.config();
            Ok(ApiResponse::ok(&json!(c.channel_names)))
        }
        ("PUT", ["channel-names"]) => {
            let b: NamesPut = parse_body(body)?;
            let (names, _) = engine.mutate(&opts(b.if_revision, false), |c, _| {
                if let Some(o) = b.outputs {
                    let n = c.channels.outputs;
                    merge_names(&mut c.channel_names.outputs, o, n, "output")?;
                }
                if let Some(i) = b.inputs {
                    let n = c.channels.inputs;
                    merge_names(&mut c.channel_names.inputs, i, n, "input")?;
                }
                Ok(())
            })?;
            let _: () = names;
            Ok(ApiResponse::ok(&json!(engine.config().channel_names)))
        }
        ("GET", ["sends"]) => Ok(ApiResponse::ok(&views::sends_json(&engine.snapshot()))),
        ("POST", ["sends"]) => {
            let b: SendCreate = parse_body(body)?;
            let (id, _) = engine.mutate(&opts(b.if_revision.clone(), true), |c, ctx| {
                let old = c.clone();
                let outs = b.outputs.resolve(c.channels.outputs)?;
                let id = sends::create(
                    c,
                    &b.name,
                    &outs,
                    b.channels_per_stream.unwrap_or(8),
                    b.port.unwrap_or(config::DEFAULT_RTP_PORT),
                    b.enabled.unwrap_or(true),
                    ctx.now_ms,
                )
                .map_err(bad)?;
                gate(&old, c, &id, ctx, b.confirm)?;
                Ok(id)
            })?;
            Ok(ApiResponse::json(201, &send_view(engine, &id)?))
        }
        ("GET", ["sends", id]) => Ok(ApiResponse::ok(&send_view(engine, id)?)),
        ("PATCH", ["sends", id]) => {
            let b: SendPatch = parse_body(body)?;
            if b.slots.is_some()
                && (b.add_outputs.is_some() || b.remove_outputs.is_some() || b.place.is_some())
            {
                return Err(bad(
                    "slots cannot be combined with add_outputs, remove_outputs or place.",
                ));
            }
            engine.mutate(&opts(b.if_revision.clone(), true), |c, ctx| {
                let old = c.clone();
                let i = find_send(c, id)?;
                let now = ctx.now_ms;
                if let Some(n) = &b.name {
                    sends::rename(c, i, n).map_err(bad)?;
                }
                if let Some(e) = b.enabled {
                    c.sends[i].enabled = e;
                }
                if let Some(p) = b.port {
                    config::check_port(p).map_err(bad)?;
                    c.sends[i].port = p;
                }
                let add = match &b.add_outputs {
                    Some(o) => Some(o.resolve(c.channels.outputs)?),
                    None => None,
                };
                let remove = match &b.remove_outputs {
                    Some(o) => Some(o.resolve(c.channels.outputs)?),
                    None => None,
                };
                sends::edit_outputs(c, i, add.as_deref(), remove.as_deref(), now).map_err(bad)?;
                if let Some(places) = &b.place {
                    for p in places {
                        sends::place(c, i, p.position, p.output).map_err(bad)?;
                    }
                }
                if let Some(s) = &b.slots {
                    sends::set_slots(c, i, s.clone(), now).map_err(bad)?;
                }
                if let Some(k) = b.channels_per_stream {
                    sends::set_channels_per_stream(c, i, k, now).map_err(bad)?;
                }
                gate(&old, c, id, ctx, b.confirm)
            })?;
            Ok(ApiResponse::ok(&send_view(engine, id)?))
        }
        ("POST", ["sends", id, "compact"]) => {
            let b: OnlyRevision = parse_body(body)?;
            engine.mutate(&opts(b.if_revision, true), |c, ctx| {
                let i = find_send(c, id)?;
                sends::compact(c, i, ctx.now_ms);
                Ok(())
            })?;
            Ok(ApiResponse::ok(&send_view(engine, id)?))
        }
        ("PATCH", ["sends", id, "streams", part]) => {
            let b: StreamPatch = parse_body(body)?;
            let k: usize = part
                .parse()
                .map_err(|_| ApiError::not_found(format!("There is no stream {part}.")))?;
            engine.mutate(&opts(b.if_revision.clone(), true), |c, _| {
                let i = find_send(c, id)?;
                let st = c.sends[i]
                    .streams
                    .get_mut(k.wrapping_sub(1))
                    .ok_or_else(|| ApiError::not_found(format!("{id} has no stream {k}.")))?;
                if let Some(n) = &b.name {
                    st.name = n.as_ref().map(|s| s.trim().to_owned());
                }
                if let Some(d) = &b.dest {
                    st.dest = d.trim().to_owned();
                }
                if let Some(p) = b.port {
                    st.port = p;
                }
                Ok(())
            })?;
            Ok(ApiResponse::ok(&send_view(engine, id)?))
        }
        ("DELETE", ["sends", id]) => {
            let b: OnlyRevision = parse_body(body)?;
            let (n, applied) = engine.mutate(&opts(b.if_revision, true), |c, ctx| {
                let (_, n) = sends::delete(c, id, ctx.now_ms).map_err(ApiError::not_found)?;
                Ok(n)
            })?;
            Ok(ApiResponse::ok(
                &json!({ "removed_routes": n, "before": applied.before }),
            ))
        }
        ("GET", ["sources"]) => Ok(ApiResponse::ok(&views::sources_json(&engine.snapshot()))),
        ("POST", ["sources"]) => {
            let b: SourceCreate = parse_body(body)?;
            let label = match b.label {
                Some(l) if !l.trim().is_empty() => Some(l.trim().to_owned()),
                _ => None,
            };
            let (key, _) = engine.mutate(&opts(b.if_revision, true), |c, _| {
                let r = source_from_sdp(c, &b.sdp, label)?;
                let key = r.key.clone();
                match c.sources.iter_mut().find(|s| s.key == key) {
                    Some(e) => {
                        e.manual = true;
                        if r.label.is_some() {
                            e.label = r.label;
                        }
                        let part = r.streams[0].part;
                        e.streams.retain(|p| p.part != part);
                        e.streams.push(r.streams[0].clone());
                        e.streams.sort_by_key(|p| p.part);
                        e.channels = e.channels.max(r.channels);
                    }
                    None => c.sources.push(r),
                }
                Ok(key)
            })?;
            let snap = engine.snapshot();
            let s = snap
                .catalog
                .get(&key)
                .ok_or_else(|| ApiError::internal("source vanished"))?;
            Ok(ApiResponse::json(201, &views::source_json(&snap, s)))
        }
        ("PATCH", ["sources", key]) => {
            let b: SourcePatch = parse_body(body)?;
            engine.mutate(&opts(b.if_revision.clone(), false), |c, ctx| {
                if c.local_send_by_key(key).is_some() {
                    return Err(bad("Rename this Mac's sends and outputs on the Send tab."));
                }
                if c.source(key).is_none() && !sources::remember(c, ctx.catalog, key, ctx.now_ms) {
                    return Err(ApiError::not_found(format!("There is no source {key}.")));
                }
                let r = c
                    .sources
                    .iter_mut()
                    .find(|s| s.key == *key)
                    .expect("remembered");
                if let Some(l) = &b.label {
                    r.label = l
                        .as_ref()
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty());
                }
                if let Some(m) = b.manual {
                    r.manual = m;
                }
                if let Some(labels) = &b.channel_labels {
                    let n = r.channels.max(1);
                    merge_names(&mut r.channel_labels, labels.clone(), n, "channel")?;
                }
                Ok(())
            })?;
            let snap = engine.snapshot();
            let s = snap
                .catalog
                .get(key)
                .ok_or_else(|| ApiError::not_found(format!("There is no source {key}.")))?;
            Ok(ApiResponse::ok(&views::source_json(&snap, s)))
        }
        ("DELETE", ["sources", key]) => {
            let b: OnlyRevision = parse_body(body)?;
            let (_, applied) = engine.mutate(&opts(b.if_revision, true), |c, _| {
                if c.local_send_by_key(key).is_some() {
                    return Err(bad(
                        "This Mac's own sends cannot be forgotten. Delete the send instead.",
                    ));
                }
                let i = c
                    .sources
                    .iter()
                    .position(|s| s.key == *key)
                    .ok_or_else(|| {
                        ApiError::not_found(format!("There is no remembered source {key}."))
                    })?;
                c.sources.remove(i);
                c.routes.retain(|r| r.source != *key);
                Ok(())
            })?;
            Ok(ApiResponse::ok(&json!({ "before": applied.before })))
        }
        ("PATCH", ["hosts", hkey]) => {
            let b: HostPatch = parse_body(body)?;
            if *hkey == "local" {
                return Err(bad("Change this Mac's name in Settings."));
            }
            engine.mutate(&opts(b.if_revision.clone(), false), |c, ctx| {
                if ctx.catalog.host(hkey).is_none() && !c.host_labels.contains_key(*hkey) {
                    return Err(ApiError::not_found(format!("There is no device {hkey}.")));
                }
                match b.label.as_deref().map(str::trim) {
                    Some(l) if !l.is_empty() => {
                        config::check_short_text(l, 64, "A device name")
                            .map_err(|e| bad(e.to_string()))?;
                        c.host_labels.insert(hkey.to_string(), l.to_owned());
                    }
                    _ => {
                        c.host_labels.remove(*hkey);
                    }
                }
                Ok(())
            })?;
            let snap = engine.snapshot();
            let i = snap
                .catalog
                .hosts
                .iter()
                .position(|h| h.key == *hkey)
                .ok_or_else(|| ApiError::not_found(format!("There is no device {hkey}.")))?;
            Ok(ApiResponse::ok(&views::host_json(&snap, i)))
        }
        ("GET", ["routes"]) => Ok(ApiResponse::ok(&views::routes_json(&engine.snapshot()))),
        ("PUT", ["routes"]) => {
            let b: RoutesPut = parse_body(body)?;
            let (_, applied) = engine.mutate(&opts(b.if_revision, true), |c, ctx| {
                let rs = ctx.resolver();
                let mut ops = vec![Op::ClearAll];
                ops.extend(b.routes.iter().map(|r| Op::Set {
                    input: r.input,
                    source: r.source.clone(),
                    channel: r.channel,
                }));
                let mut seen = std::collections::HashSet::new();
                for r in &b.routes {
                    if !seen.insert(r.input) {
                        return Err(bad(format!("Input {} has two routes.", r.input)));
                    }
                }
                routing::apply_ops(c, &ops, &rs)
                    .map_err(|e| bad(e.replacen("ops[", "routes[", 1)))?;
                Ok(())
            })?;
            Ok(ApiResponse::ok(&routes_result(engine, &applied)))
        }
        ("POST", ["routes", "batch"]) => {
            let b: Batch = parse_body(body)?;
            let (res, applied) = engine.mutate(&opts(b.if_revision, true), |c, ctx| {
                let rs = ctx.resolver();
                routing::apply_ops(c, &b.ops, &rs).map_err(bad)
            })?;
            let mut v = routes_result(engine, &applied);
            v["changed"] = json!(applied.before.len());
            v["mapped"] = json!(res.mapped);
            v["notes"] = json!(res.notes);
            Ok(ApiResponse::ok(&v))
        }
        ("GET", ["presets"]) => Ok(ApiResponse::ok(&views::presets_json(&engine.snapshot()))),
        ("POST", ["presets"]) => {
            let b: PresetCreate = parse_body(body)?;
            let (summary, _) = engine.mutate(&opts(b.if_revision, false), |c, ctx| {
                routing::save_preset(c, &b.name, b.replace == Some(true), ctx.now_ms)
                    .map_err(|(s, m)| ApiError::new(s, m))?;
                let p = c.presets.last().expect("saved");
                Ok(json!({ "name": p.name, "saved_unix_ms": p.saved_unix_ms, "routes": p.routes.len() }))
            })?;
            Ok(ApiResponse::json(201, &summary))
        }
        ("POST", ["presets", name, "apply"]) => {
            let b: PresetApply = parse_body(body)?;
            if b.dry_run == Some(true) {
                let cfg = engine.config();
                let idx = routing::find_preset(&cfg, name)
                    .ok_or_else(|| ApiError::not_found(format!("There is no preset {name}.")))?;
                let snap = engine.snapshot();
                let mut copy = cfg.clone();
                let rs = routing::Resolver {
                    cat: &snap.catalog,
                    tombstones: &[],
                    now_ms: config::unix_ms(),
                };
                let r = routing::apply_preset(&mut copy, idx, &rs);
                return Ok(ApiResponse::ok(&json!(r)));
            }
            let (r, applied) = engine.mutate(&opts(b.if_revision, true), |c, ctx| {
                let idx = routing::find_preset(c, name)
                    .ok_or_else(|| ApiError::not_found(format!("There is no preset {name}.")))?;
                let rs = ctx.resolver();
                Ok(routing::apply_preset(c, idx, &rs))
            })?;
            let mut v = json!(r);
            v["before"] = json!(applied.before);
            v["config_revision"] = json!(applied.config_revision);
            Ok(ApiResponse::ok(&v))
        }
        ("DELETE", ["presets", name]) => {
            let b: OnlyRevision = parse_body(body)?;
            engine.mutate(&opts(b.if_revision, false), |c, _| {
                let i = routing::find_preset(c, name)
                    .ok_or_else(|| ApiError::not_found(format!("There is no preset {name}.")))?;
                c.presets.remove(i);
                Ok(())
            })?;
            Ok(ApiResponse::no_content())
        }
        ("GET", ["lock"]) => Ok(ApiResponse::ok(
            &json!({ "locked": engine.config().routing_locked }),
        )),
        ("PUT", ["lock"]) => {
            let b: LockPut = parse_body(body)?;
            engine.mutate(&opts(b.if_revision, false), |c, _| {
                c.routing_locked = b.locked;
                Ok(())
            })?;
            Ok(ApiResponse::ok(
                &json!({ "locked": engine.config().routing_locked }),
            ))
        }
        ("POST", ["node-id", "regenerate"]) => {
            let b: Regenerate = parse_body(body)?;
            if b.confirm != Some(true) {
                return Err(bad("Send {\"confirm\": true} to make a new identity."));
            }
            let (id, _) = engine.mutate(&opts(b.if_revision, true), |c, _| {
                let old = format!("ea-{}-", c.node_id);
                let mut id = config::random_node_id();
                while id == c.node_id {
                    id = config::random_node_id();
                }
                let new = format!("ea-{id}-");
                for r in c
                    .routes
                    .iter_mut()
                    .chain(c.presets.iter_mut().flat_map(|p| p.routes.iter_mut()))
                {
                    if let Some(rest) = r.source.strip_prefix(&old) {
                        r.source = format!("{new}{rest}");
                    }
                }
                c.node_id = id.clone();
                Ok(id)
            })?;
            log::warn!(
                "new EtherAudio identity {id}: other Macs see this Mac's sends as new sources"
            );
            Ok(ApiResponse::ok(&json!({ "node_id": id })))
        }
        ("GET", ["matrix"]) => Ok(ApiResponse::ok(&views::matrix_json(&engine.snapshot()))),
        (
            _,
            ["status" | "meters" | "discovered" | "interfaces" | "network" | "config" | "device"
            | "channel-names" | "sends" | "sources" | "routes" | "presets" | "lock" | "matrix"],
        )
        | (_, ["device", "channels" | "latency"])
        | (_, ["sends" | "sources" | "hosts" | "presets", _])
        | (_, ["sends", _, "compact"])
        | (_, ["sends", _, "streams", _])
        | (_, ["routes", "batch"])
        | (_, ["presets", _, "apply"])
        | (_, ["node-id", "regenerate"]) => Err(ApiError::new(405, "Method not allowed.")),
        _ => Err(ApiError::not_found("Not found.")),
    }
}

fn header_value(req: &Request, name: &'static str) -> Option<String> {
    req.headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map(|h| h.value.as_str().to_owned())
}

fn to_api_request(req: &mut Request) -> Result<ApiRequest, ApiError> {
    let mut body = Vec::new();
    req.as_reader()
        .take(MAX_BODY as u64 + 1)
        .read_to_end(&mut body)
        .map_err(|e| bad(format!("reading body: {e}")))?;
    if body.len() > MAX_BODY {
        return Err(ApiError::new(413, "Request body too large."));
    }
    let url = req.url();
    let path = url.split(['?', '#']).next().unwrap_or("/").to_owned();
    let method = req.method().as_str().to_ascii_uppercase();
    Ok(ApiRequest {
        method,
        path,
        host: header_value(req, "Host"),
        origin: header_value(req, "Origin"),
        content_type: header_value(req, "Content-Type"),
        body,
    })
}

fn respond(req: Request, r: ApiResponse) {
    let mut resp = Response::from_data(r.body).with_status_code(r.status);
    let mut headers = vec![
        ("Content-Type", r.content_type),
        ("Cache-Control", "no-store"),
        ("X-Content-Type-Options", "nosniff"),
        ("X-Frame-Options", "DENY"),
    ];
    if r.ui {
        headers.push(("Content-Security-Policy", CSP));
    }
    for (k, v) in headers {
        if let Ok(h) = Header::from_bytes(k.as_bytes(), v.as_bytes()) {
            resp.add_header(h);
        }
    }
    if let Err(e) = req.respond(resp) {
        log::debug!("api: responding failed: {e}");
    }
}

/// Binds the API server.
pub fn bind(addr: SocketAddr) -> Result<Server, String> {
    Server::http(addr).map_err(|e| format!("cannot bind API on {addr}: {e}"))
}

/// How often streams whose sockets failed are retried.
const RETRY_FAILED_NS: u64 = 5_000_000_000;
/// Routing refresh and counter sampling period.
const TICK_NS: u64 = 500_000_000;

/// The API thread: serves requests until shutdown; also frees retired
/// stream tables (RCU reclamation), retries failed streams, refreshes the
/// routing when discovery changed and samples counters.
pub fn run(server: Server, port: u16, engine: Arc<Engine>) {
    use std::sync::atomic::Ordering;
    let mut next_retry = ea_core::hostclock::host_ns() + RETRY_FAILED_NS;
    let mut next_tick = ea_core::hostclock::host_ns() + TICK_NS;
    while !engine.shutdown.load(Ordering::Relaxed) {
        engine.reclaim();
        let now = ea_core::hostclock::host_ns();
        if now >= next_retry {
            engine.retry_failed_streams();
            next_retry = now + RETRY_FAILED_NS;
        }
        if now >= next_tick {
            engine.refresh_if_dirty();
            engine.tick();
            next_tick = now + TICK_NS;
        }
        let mut req = match server.recv_timeout(Duration::from_millis(50)) {
            Ok(Some(r)) => r,
            Ok(None) => continue,
            Err(e) => {
                log::warn!("api: accept failed: {e}");
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
        };
        let response = match to_api_request(&mut req) {
            Ok(r) => {
                let resp = handle(&engine, &r, port);
                if r.method != "GET" || resp.status >= 400 {
                    log::info!("api: {} {} -> {}", r.method, r.path, resp.status);
                }
                resp
            }
            Err(e) => ApiResponse::error(&e),
        };
        respond(req, response);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_guard() {
        assert!(host_allowed("127.0.0.1:47800", 47800));
        assert!(host_allowed("LOCALHOST:47800", 47800));
        assert!(!host_allowed("127.0.0.1:47801", 47800));
        assert!(!host_allowed("evil.example:47800", 47800));
        assert!(!host_allowed("127.0.0.1", 47800));
        assert!(host_allowed("localhost", 80));
        assert!(!host_allowed("127.0.0.1.evil.com:47800", 47800));
        assert!(origin_allowed("http://localhost:47800", 47800));
        assert!(!origin_allowed("https://localhost:47800", 47800));
        assert!(!origin_allowed("http://evil.com", 47800));
        assert!(!origin_allowed("null", 47800));
    }

    #[test]
    fn percent_decoding() {
        assert_eq!(percent_decode("tx-1").as_deref(), Some("tx-1"));
        assert_eq!(percent_decode("a%2Fb").as_deref(), Some("a/b"));
        assert_eq!(percent_decode("a%2"), None);
        assert_eq!(percent_decode("%ZZ"), None);
    }

    #[test]
    fn ui_file_list_matches_spec() {
        let names: Vec<&str> = UI_FILES.iter().map(|f| f.0).collect();
        assert_eq!(
            names,
            [
                "/index.html",
                "/app.js",
                "/matrix.js",
                "/style.css",
                "/brand/brand.css",
                "/brand/wordmark.svg",
                "/brand/symbol-32.png",
                "/brand/symbol-64.png",
                "/brand/symbol-128.png"
            ]
        );
        for (p, ct, bytes, _) in UI_FILES {
            assert!(!bytes.is_empty(), "{p}");
            if p.ends_with(".png") {
                assert_eq!(*ct, "image/png");
                assert_eq!(&bytes[1..4], b"PNG");
            } else {
                assert!(ct.ends_with("; charset=utf-8"), "{p}");
            }
        }
    }

    #[test]
    fn conflicts_and_prune() {
        let mut c = Config::initial("h");
        c.assign_auto_dests(std::net::Ipv4Addr::new(10, 0, 0, 1))
            .unwrap();
        sends::create(
            &mut c,
            "Big",
            &(1..=12).collect::<Vec<_>>(),
            8,
            5004,
            true,
            1,
        )
        .unwrap();
        let key = c.local_key("send-1");
        c.routes.push(config::Route {
            input: 40,
            source: key.clone(),
            channel: 1,
        });
        c.routes.push(config::Route {
            input: 2,
            source: key,
            channel: 1,
        });
        c.channel_names.outputs.insert("10".into(), "x".into());
        assert!(channel_conflicts(&c, 64, 64).is_none());
        let conf = channel_conflicts(&c, 4, 32).unwrap();
        assert_eq!(conf["routes"], json!([40]));
        assert_eq!(conf["send_outputs"][0]["send"], "send-1");
        assert_eq!(conf["send_outputs"][0]["outputs"], json!([5, 6, 7, 8]));
        assert_eq!(conf["names"]["outputs"], 1);
        prune_channels(&mut c, 4, 32, 5).unwrap();
        c.channels.outputs = 4;
        c.channels.inputs = 32;
        c.validate().unwrap();
        assert_eq!(c.sends[0].slots, vec![Some(1), Some(2), Some(3), Some(4)]);
        assert_eq!(c.sends[1].slots[..4], [Some(1), Some(2), Some(3), Some(4)]);
        assert_eq!(c.sends[1].slots.len(), 4);
        assert_eq!(c.routes.len(), 1);
        // A send left with no outputs is deleted.
        let mut d = Config::initial("h");
        sends::create(&mut d, "Hi", &[60, 61], 8, 5004, true, 1).unwrap();
        prune_channels(&mut d, 8, 8, 1).unwrap();
        assert_eq!(d.sends.len(), 1);
    }
}
