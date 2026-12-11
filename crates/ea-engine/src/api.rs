// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The local HTTP JSON API and web UI (SPEC 7), on tiny_http.
//!
//! Security in 0.0.1: the server binds a loopback address only, and every
//! request must carry `Host: 127.0.0.1:<port>` or `Host: localhost:<port>`
//! (DNS-rebinding guard). Mutating requests additionally must not carry a
//! foreign `Origin`, and requests with a body must be `application/json`
//! (which makes browsers preflight cross-site requests, which we never
//! approve).

use std::io::Read;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};
use tiny_http::{Header, Request, Response, Server};

use crate::config::{Config, RxStreamConfig, TxStreamConfig};
use crate::engine::{ApiError, Engine};

/// Largest accepted request body.
const MAX_BODY: usize = 1 << 20;

const INDEX_HTML: &str = include_str!("../ui/index.html");
const APP_JS: &str = include_str!("../ui/app.js");
const STYLE_CSS: &str = include_str!("../ui/style.css");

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
}

impl ApiResponse {
    fn json(status: u16, v: &Value) -> ApiResponse {
        ApiResponse {
            status,
            content_type: "application/json; charset=utf-8",
            body: serde_json::to_vec(v).expect("json"),
        }
    }
    fn error(e: &ApiError) -> ApiResponse {
        Self::json(e.status, &json!({ "error": e.message }))
    }
    fn no_content() -> ApiResponse {
        ApiResponse {
            status: 204,
            content_type: "application/json; charset=utf-8",
            body: Vec::new(),
        }
    }
    fn text(content_type: &'static str, s: &str) -> ApiResponse {
        ApiResponse {
            status: 200,
            content_type,
            body: s.as_bytes().to_vec(),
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
    serde_json::from_slice(body)
        .map_err(|e| ApiError::bad_request(format!("invalid JSON body: {e}")))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TxCreate {
    name: Option<String>,
    first_channel: u32,
    channels: u32,
    dest: Option<String>,
    port: Option<u16>,
    enabled: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TxPatch {
    name: Option<String>,
    enabled: Option<bool>,
    first_channel: Option<u32>,
    channels: Option<u32>,
    dest: Option<String>,
    port: Option<u16>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RxCreate {
    first_channel: u32,
    discovered_id: Option<String>,
    sdp: Option<String>,
    name: Option<String>,
    enabled: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RxPatch {
    name: Option<String>,
    enabled: Option<bool>,
    first_channel: Option<u32>,
}

fn tx_json(engine: &Engine, s: &TxStreamConfig) -> Value {
    let mut v = serde_json::to_value(s).expect("json");
    if let Some(sdp) = engine.tx_sdp(&s.id) {
        v["sdp"] = Value::String(sdp);
    }
    v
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
        _ => return Err(ApiError::new(403, "forbidden Host header")),
    }
    let m = req.method.as_str();
    let mutating = !matches!(m, "GET" | "HEAD");
    if mutating {
        if let Some(o) = &req.origin {
            if !origin_allowed(o, port) {
                return Err(ApiError::new(403, "forbidden Origin"));
            }
        }
        if !req.body.is_empty() {
            let ct = req
                .content_type
                .as_deref()
                .unwrap_or("")
                .to_ascii_lowercase();
            if !ct.starts_with("application/json") {
                return Err(ApiError::new(415, "Content-Type must be application/json"));
            }
        }
    }

    let segs: Vec<&str> = req.path.trim_end_matches('/').split('/').collect();
    let segs: Vec<&str> = if segs == [""] { vec![""] } else { segs };
    match (m, segs.as_slice()) {
        ("GET", [""]) | ("GET", ["", "index.html"]) => {
            Ok(ApiResponse::text("text/html; charset=utf-8", INDEX_HTML))
        }
        ("GET", ["", "app.js"]) => Ok(ApiResponse::text(
            "application/javascript; charset=utf-8",
            APP_JS,
        )),
        ("GET", ["", "style.css"]) => Ok(ApiResponse::text("text/css; charset=utf-8", STYLE_CSS)),
        (_, ["", "api", "v1", rest @ ..]) => api_v1(engine, req, m, rest),
        _ => Err(ApiError::not_found("not found")),
    }
}

/// A transmit stream as currently configured (after an applied change).
fn saved_tx(engine: &Engine, id: &str) -> Result<TxStreamConfig, ApiError> {
    engine
        .config()
        .tx_streams
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| ApiError::internal(format!("tx stream {id:?} vanished")))
}

fn find_tx(cfg: &mut Config, id: &str) -> Result<usize, ApiError> {
    cfg.tx_streams
        .iter()
        .position(|s| s.id == id)
        .ok_or_else(|| ApiError::not_found(format!("no tx stream {id:?}")))
}

fn find_rx(cfg: &mut Config, id: &str) -> Result<usize, ApiError> {
    cfg.rx_streams
        .iter()
        .position(|s| s.id == id)
        .ok_or_else(|| ApiError::not_found(format!("no rx stream {id:?}")))
}

fn api_v1(
    engine: &Engine,
    req: &ApiRequest,
    m: &str,
    rest: &[&str],
) -> Result<ApiResponse, ApiError> {
    let id = |s: &str| percent_decode(s).ok_or_else(|| ApiError::bad_request("bad id encoding"));
    match (m, rest) {
        ("GET", ["status"]) => Ok(ApiResponse::json(200, &engine.status_json())),
        ("GET", ["meters"]) => Ok(ApiResponse::json(200, &engine.meters_json())),
        ("GET", ["config"]) => Ok(ApiResponse::json(
            200,
            &serde_json::to_value(engine.config()).expect("json"),
        )),
        ("PUT", ["config"]) => {
            let text = std::str::from_utf8(&req.body)
                .map_err(|_| ApiError::bad_request("body is not UTF-8"))?;
            let cfg = Config::from_json(text).map_err(|e| ApiError::bad_request(e.to_string()))?;
            let applied = engine.apply_config(cfg)?;
            Ok(ApiResponse::json(
                200,
                &serde_json::to_value(applied).expect("json"),
            ))
        }
        ("GET", ["interfaces"]) => {
            let list = crate::netif::list()
                .map_err(|e| ApiError::internal(format!("listing network interfaces: {e}")))?;
            Ok(ApiResponse::json(
                200,
                &crate::netif::interfaces_json(&list, &engine.info.iface.name),
            ))
        }
        ("GET", ["discovered"]) => {
            let now = ea_core::hostclock::host_ns();
            let list: Vec<_> = engine
                .discovery
                .list()
                .iter()
                .map(|d| d.to_json(now))
                .collect();
            Ok(ApiResponse::json(
                200,
                &serde_json::to_value(list).expect("json"),
            ))
        }
        ("POST", ["tx"]) => {
            let b: TxCreate = parse_body(&req.body)?;
            let hostname = engine.info.hostname.clone();
            let id = engine.mutate_config(|cfg| {
                let id = cfg.next_stream_id("tx");
                let last = b.first_channel.saturating_add(b.channels).saturating_sub(1);
                let s = TxStreamConfig {
                    id,
                    name: b
                        .name
                        .unwrap_or_else(|| format!("{hostname} {}-{last}", b.first_channel)),
                    enabled: b.enabled.unwrap_or(true),
                    first_channel: b.first_channel,
                    channels: b.channels,
                    dest: b.dest.unwrap_or_default(),
                    port: b.port.unwrap_or(crate::config::DEFAULT_RTP_PORT),
                };
                let id = s.id.clone();
                cfg.tx_streams.push(s);
                Ok(id)
            })?;
            // As applied and saved (with the automatic destination filled in).
            let created = saved_tx(engine, &id)?;
            Ok(ApiResponse::json(201, &tx_json(engine, &created)))
        }
        ("PATCH", ["tx", sid]) => {
            let sid = id(sid)?;
            let b: TxPatch = parse_body(&req.body)?;
            engine.mutate_config(|cfg| {
                let i = find_tx(cfg, &sid)?;
                let s = &mut cfg.tx_streams[i];
                if let Some(v) = b.name {
                    s.name = v;
                }
                if let Some(v) = b.enabled {
                    s.enabled = v;
                }
                if let Some(v) = b.first_channel {
                    s.first_channel = v;
                }
                if let Some(v) = b.channels {
                    s.channels = v;
                }
                if let Some(v) = b.dest {
                    s.dest = v;
                }
                if let Some(v) = b.port {
                    s.port = v;
                }
                Ok(())
            })?;
            let updated = saved_tx(engine, &sid)?;
            Ok(ApiResponse::json(200, &tx_json(engine, &updated)))
        }
        ("DELETE", ["tx", sid]) => {
            let sid = id(sid)?;
            engine.mutate_config(|cfg| {
                let i = find_tx(cfg, &sid)?;
                cfg.tx_streams.remove(i);
                Ok(())
            })?;
            Ok(ApiResponse::no_content())
        }
        ("POST", ["rx"]) => {
            let b: RxCreate = parse_body(&req.body)?;
            let sdp = match (b.sdp, b.discovered_id) {
                (Some(s), _) if !s.trim().is_empty() => s,
                (_, Some(d)) => engine
                    .discovery
                    .get(&d)
                    .map(|e| e.stream.raw)
                    .ok_or_else(|| ApiError::not_found(format!("no discovered stream {d:?}")))?,
                _ => return Err(ApiError::bad_request("give either sdp or discovered_id")),
            };
            let parsed = crate::config::parse_rx_sdp(&sdp).map_err(ApiError::bad_request)?;
            let created = engine.mutate_config(|cfg| {
                let s = RxStreamConfig {
                    id: cfg.next_stream_id("rx"),
                    // A long or odd s= name is shortened, never a reason
                    // to refuse the stream.
                    name: b
                        .name
                        .unwrap_or_else(|| crate::config::name_from_sdp(&parsed.name)),
                    enabled: b.enabled.unwrap_or(true),
                    first_channel: b.first_channel,
                    sdp,
                };
                cfg.rx_streams.push(s.clone());
                Ok(s)
            })?;
            Ok(ApiResponse::json(
                201,
                &serde_json::to_value(created).expect("json"),
            ))
        }
        ("PATCH", ["rx", sid]) => {
            let sid = id(sid)?;
            let b: RxPatch = parse_body(&req.body)?;
            let updated = engine.mutate_config(|cfg| {
                let i = find_rx(cfg, &sid)?;
                let s = &mut cfg.rx_streams[i];
                if let Some(v) = b.name {
                    s.name = v;
                }
                if let Some(v) = b.enabled {
                    s.enabled = v;
                }
                if let Some(v) = b.first_channel {
                    s.first_channel = v;
                }
                Ok(s.clone())
            })?;
            Ok(ApiResponse::json(
                200,
                &serde_json::to_value(updated).expect("json"),
            ))
        }
        ("DELETE", ["rx", sid]) => {
            let sid = id(sid)?;
            engine.mutate_config(|cfg| {
                let i = find_rx(cfg, &sid)?;
                cfg.rx_streams.remove(i);
                Ok(())
            })?;
            Ok(ApiResponse::no_content())
        }
        (_, ["status" | "meters" | "discovered" | "interfaces"]) => {
            Err(ApiError::new(405, "method not allowed"))
        }
        (_, ["config" | "tx" | "rx"]) | (_, ["tx" | "rx", _]) => {
            Err(ApiError::new(405, "method not allowed"))
        }
        _ => Err(ApiError::not_found("not found")),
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
        .map_err(|e| ApiError::bad_request(format!("reading body: {e}")))?;
    if body.len() > MAX_BODY {
        return Err(ApiError::new(413, "request body too large"));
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
    for (k, v) in [
        ("Content-Type", r.content_type),
        ("Cache-Control", "no-store"),
        ("X-Content-Type-Options", "nosniff"),
        ("X-Frame-Options", "DENY"),
    ] {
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

/// The API thread: serves requests until shutdown; also frees retired
/// stream tables (RCU reclamation) between requests and retries streams
/// whose sockets could not be created.
pub fn run(server: Server, port: u16, engine: Arc<Engine>) {
    use std::sync::atomic::Ordering;
    let mut next_retry = ea_core::hostclock::host_ns() + RETRY_FAILED_NS;
    while !engine.shutdown.load(Ordering::Relaxed) {
        engine.reclaim();
        let now = ea_core::hostclock::host_ns();
        if now >= next_retry {
            engine.retry_failed_streams();
            next_retry = now + RETRY_FAILED_NS;
        }
        let mut req = match server.recv_timeout(Duration::from_millis(100)) {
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
    fn ui_files_embedded() {
        assert!(
            INDEX_HTML.contains("<html")
                || INDEX_HTML.contains("<!doctype")
                || INDEX_HTML.contains("<!DOCTYPE")
        );
        assert!(!APP_JS.is_empty());
        assert!(!STYLE_CSS.is_empty());
    }
}
