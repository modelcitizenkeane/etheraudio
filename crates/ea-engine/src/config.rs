// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Engine configuration file, version 2 (SPEC 7.1): serde model, defaults,
//! validation, loading (with migration of 0.0.1 files, SPEC 7.2), atomic
//! save, default paths, hostname and automatic multicast destinations.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};

use ea_core::l24::Encoding;
use ea_core::ptp::PtpMode;
use ea_core::sdp::SdpStream;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

/// Config file format version.
pub const CONFIG_VERSION: u32 = 2;
/// Default API listen address.
pub const DEFAULT_API_BIND: &str = "127.0.0.1:47800";
/// Default RTP port for transmit streams.
pub const DEFAULT_RTP_PORT: u16 = 5004;
/// Maximum channels per transmit stream (SPEC 1.1, 5).
pub const MAX_TX_CHANNELS: u32 = 8;
/// Device channel counts per direction (SPEC 3).
pub const MIN_CHANNELS: u32 = 1;
/// See [`MIN_CHANNELS`].
pub const MAX_CHANNELS: u32 = 256;
/// Default device channel count per direction.
pub const DEFAULT_CHANNELS: u32 = 64;
/// Most sends.
pub const MAX_SENDS: usize = 64;
/// Most send streams (parts) across all sends.
pub const MAX_SEND_STREAMS: usize = 256;
/// Most entries in `retired_streams`.
pub const MAX_RETIRED: usize = 64;
/// Most remembered sources.
pub const MAX_SOURCES: usize = 512;
/// Most host labels.
pub const MAX_HOST_LABELS: usize = 512;
/// Most presets.
pub const MAX_PRESETS: usize = 32;
/// Most receive subscriptions (SPEC 7.6).
pub const MAX_RX_STREAMS: usize = 256;
/// Most channels a received stream may have (SPEC 5).
pub const MAX_RX_STREAM_CHANNELS: u32 = 64;
/// Accepted range for `rx_latency_ms` (SPEC 3.4).
pub const RX_LATENCY_MS_MIN: f64 = 0.25;
/// See [`RX_LATENCY_MS_MIN`].
pub const RX_LATENCY_MS_MAX: f64 = 100.0;
/// Below this `rx_latency_ms` EtherAudio and Dante sources are always late.
pub const RX_LATENCY_MS_RECOMMENDED_MIN: f64 = 3.0;
/// Accepted range for `playout_latency_ms`.
pub const PLAYOUT_LATENCY_MS_MAX: f64 = 100.0;
/// Longest stream (part) name, in characters (not bytes).
pub const MAX_NAME_CHARS: usize = 128;
/// Longest send name.
pub const MAX_SEND_NAME_CHARS: usize = 100;
/// Longest channel name or label.
pub const MAX_CHANNEL_NAME_CHARS: usize = 32;
/// Longest device name, host label or preset name.
pub const MAX_SHORT_NAME_CHARS: usize = 64;
/// The only API listen address accepted (SPEC 7).
pub const API_BIND_IP: Ipv4Addr = Ipv4Addr::LOCALHOST;
/// UDP ports a stream must not use: PTP event/general and SAP.
pub const RESERVED_UDP_PORTS: [u16; 3] = [319, 320, 9875];

/// A validation or I/O error, with a message suitable for API clients.
#[derive(Debug, Error)]
pub enum ConfigError {
    /// The configuration is well-formed JSON but not acceptable.
    #[error("{0}")]
    Invalid(String),
    /// The configuration could not be parsed.
    #[error("invalid config JSON: {0}")]
    Parse(String),
    /// Reading or writing the file failed.
    #[error("{op} {path}: {source}")]
    Io {
        op: &'static str,
        path: String,
        source: io::Error,
    },
}

pub(crate) fn invalid(msg: impl Into<String>) -> ConfigError {
    ConfigError::Invalid(msg.into())
}

/// PTP section.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PtpSection {
    /// `follower` | `auto` | `leader`.
    pub mode: String,
    pub domain: u8,
    pub priority1: u8,
    pub priority2: u8,
    /// Also bind the PTP ports on the interface address, so a leader's
    /// unicast replies reach EtherAudio when another program (Dante Virtual
    /// Soundcard) bound the wildcard ports first. Off by default: that
    /// socket then takes all unicast PTP sent to this Mac, including the
    /// other program's (SPEC 6).
    pub unicast_replies: bool,
    /// Leader: log2 of the Announce interval. Default 0 (1 s, faster
    /// failover); the AES67 default is 1 (2 s); range 0..4 (SPEC 6).
    pub log_announce_interval: i8,
    /// Leader: logMinDelayReqInterval told to followers in Delay_Resp.
    /// Default -3 (8 per second, a better path delay); the AES67 default is
    /// 0 (1 per second); range -3..2 (AES67 -3..5, and 1588-2008 7.7.2.4
    /// allows at most logSyncInterval + 5 = 2) (SPEC 6).
    pub log_min_delay_req_interval: i8,
    /// announceReceiptTimeout in announce intervals: how long the followed
    /// leader may be silent before it is dropped. Default 3 (also the AES67
    /// default); range 2..10 (SPEC 6).
    pub announce_receipt_timeout: u8,
    /// The PTP clock identity used when the host has no usable MAC address
    /// (SPEC 6): written once by the engine, so it stays the same across
    /// restarts. Empty until then.
    pub fallback_clock_identity: String,
}

impl Default for PtpSection {
    fn default() -> Self {
        PtpSection {
            mode: "auto".into(),
            domain: 0,
            priority1: 250,
            priority2: 250,
            unicast_replies: false,
            log_announce_interval: 0,
            log_min_delay_req_interval: -3,
            announce_receipt_timeout: 3,
            fallback_clock_identity: String::new(),
        }
    }
}

impl PtpSection {
    /// The persisted fallback clock identity, if set and valid.
    pub fn fallback_identity(&self) -> Option<ea_core::ptp::ClockIdentity> {
        ea_core::ptp::ClockIdentity::parse_dashed_hex(&self.fallback_clock_identity)
            .filter(|id| id.is_local_random())
    }
}

/// Network protection section (SPEC 7.1, 7.9).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkSection {
    /// Priority markings: `aes67` (default) | `dante` | `dante_cs7`
    /// ([`crate::qos`]). Applies to every audio and clock socket at once.
    pub qos: String,
    /// Backup IGMP querier: `auto` (default) | `off` | `on`.
    pub igmp_querier: String,
    /// Send IGMP membership reports for EtherAudio's own groups when no
    /// querier is heard, so a snooping switch keeps forwarding them.
    pub igmp_refresh: bool,
}

impl Default for NetworkSection {
    fn default() -> Self {
        NetworkSection {
            qos: "aes67".into(),
            igmp_querier: "auto".into(),
            igmp_refresh: true,
        }
    }
}

/// HTTP API section.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ApiSection {
    pub bind: String,
}

impl Default for ApiSection {
    fn default() -> Self {
        ApiSection {
            bind: DEFAULT_API_BIND.into(),
        }
    }
}

/// Device channel counts (SPEC 3.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Channels {
    /// P: device output channels (apps play into, the engine sends).
    pub outputs: u32,
    /// R: device input channels (apps record from, the engine receives).
    pub inputs: u32,
}

impl Default for Channels {
    fn default() -> Self {
        Channels {
            outputs: DEFAULT_CHANNELS,
            inputs: DEFAULT_CHANNELS,
        }
    }
}

/// User names of device channels: keys are decimal channel numbers.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelNames {
    pub outputs: BTreeMap<String, String>,
    pub inputs: BTreeMap<String, String>,
}

impl ChannelNames {
    /// Name of output `n` (1-based), if set.
    pub fn output(&self, n: u32) -> Option<&str> {
        self.outputs.get(&n.to_string()).map(String::as_str)
    }
    /// Name of input `n` (1-based), if set.
    pub fn input(&self, n: u32) -> Option<&str> {
        self.inputs.get(&n.to_string()).map(String::as_str)
    }
}

/// One stream (part) of a send (SPEC 7.1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SendStream {
    pub part: u32,
    pub id: String,
    /// None = computed name (SPEC 7.3).
    pub name: Option<String>,
    /// IPv4 address; empty only until the automatic address is assigned.
    pub dest: String,
    pub port: u16,
}

impl Default for SendStream {
    fn default() -> Self {
        SendStream {
            part: 1,
            id: String::new(),
            name: None,
            dest: String::new(),
            port: DEFAULT_RTP_PORT,
        }
    }
}

/// A send: an ordered list of places packed into streams (SPEC 7.3).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SendConfig {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub channels_per_stream: u32,
    pub port: u16,
    /// The places: device outputs (1-based) or empty.
    pub slots: Vec<Option<u32>>,
    pub streams: Vec<SendStream>,
}

impl Default for SendConfig {
    fn default() -> Self {
        SendConfig {
            id: String::new(),
            name: String::new(),
            enabled: true,
            channels_per_stream: MAX_TX_CHANNELS,
            port: DEFAULT_RTP_PORT,
            slots: Vec::new(),
            streams: Vec::new(),
        }
    }
}

/// A removed send stream whose address is kept out of reuse (SPEC 7.3).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RetiredStream {
    pub id: String,
    pub dest: String,
    pub port: u16,
    pub retired_unix_ms: u64,
}

/// Kind of a source (SPEC 7.4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Hash)]
#[serde(rename_all = "lowercase")]
pub enum SourceKind {
    #[default]
    Aes67,
    Etheraudio,
}

impl SourceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SourceKind::Aes67 => "aes67",
            SourceKind::Etheraudio => "etheraudio",
        }
    }
}

/// Last known SDP of one part of a remembered source.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StoredPart {
    pub part: u32,
    pub sdp: String,
}

/// A remembered source (config `sources[]`, SPEC 7.4).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RememberedSource {
    pub key: String,
    pub kind: SourceKind,
    pub name: String,
    pub label: Option<String>,
    pub host: String,
    pub node_id: Option<String>,
    pub send_id: Option<String>,
    pub origin_ip: String,
    pub session: Option<String>,
    pub channels: u32,
    pub labels: Vec<String>,
    pub channel_labels: BTreeMap<String, String>,
    pub unused: Vec<u32>,
    pub manual: bool,
    pub last_seen_unix_ms: Option<u64>,
    pub streams: Vec<StoredPart>,
}

/// A route: device input `input` takes channel `channel` of `source`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Hash)]
#[serde(deny_unknown_fields)]
pub struct Route {
    pub input: u32,
    pub source: String,
    pub channel: u32,
}

/// A named copy of the routes (SPEC 7.5).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preset {
    pub name: String,
    pub saved_unix_ms: u64,
    pub routes: Vec<Route>,
}

/// The whole config file, version 2 (SPEC 7.1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub version: u32,
    pub node_id: String,
    pub device_name: String,
    pub channels: Channels,
    pub interface: String,
    pub rx_latency_ms: f64,
    pub playout_latency_ms: f64,
    pub ptp: PtpSection,
    pub api: ApiSection,
    pub routing_locked: bool,
    /// Let other audio apps on this Mac receive EtherAudio's multicast
    /// sends (IP_MULTICAST_LOOP on every send). Off by default: each packet
    /// would also be copied into this host's receive path. EtherAudio's own
    /// local routes turn loopback on for the streams they use either way.
    pub allow_local_listeners: bool,
    /// Network protection (SPEC 7.9). Missing in files written before
    /// 0.0.2-alpha.5: the defaults apply and the file is not rewritten.
    pub network: NetworkSection,
    pub next_send_seq: u64,
    pub channel_names: ChannelNames,
    pub sends: Vec<SendConfig>,
    pub retired_streams: Vec<RetiredStream>,
    pub sources: Vec<RememberedSource>,
    pub host_labels: BTreeMap<String, String>,
    pub routes: Vec<Route>,
    pub presets: Vec<Preset>,
}

impl Default for Config {
    /// Defaults for every field, with no sends. `node_id` and
    /// `device_name` are empty here and filled in by
    /// [`Config::fill_identity`] (they need the OS RNG and the hostname).
    fn default() -> Self {
        Config {
            version: CONFIG_VERSION,
            node_id: String::new(),
            device_name: String::new(),
            channels: Channels::default(),
            interface: String::new(),
            rx_latency_ms: 5.0,
            playout_latency_ms: 5.0,
            ptp: PtpSection::default(),
            api: ApiSection::default(),
            routing_locked: false,
            allow_local_listeners: false,
            network: NetworkSection::default(),
            next_send_seq: 1,
            channel_names: ChannelNames::default(),
            sends: Vec::new(),
            retired_streams: Vec::new(),
            sources: Vec::new(),
            host_labels: BTreeMap::new(),
            routes: Vec::new(),
            presets: Vec::new(),
        }
    }
}

/// A fresh random node id: 16 lowercase hex digits from the OS RNG.
pub fn random_node_id() -> String {
    let mut b = [0u8; 8];
    if getrandom::getrandom(&mut b).is_err() {
        // Practically unreachable; fall back to time and pid entropy.
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(1);
        b = (t ^ ((std::process::id() as u64) << 32)).to_le_bytes();
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// True if `s` is a valid node id (16 lowercase hex digits).
pub fn valid_node_id(s: &str) -> bool {
    s.len() == 16
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The current wall clock in ms since the Unix epoch.
pub fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl Config {
    /// The config written when no file exists (SPEC 7.1): defaults, a fresh
    /// `node_id`, `device_name` = the hostname, and one 8-channel send
    /// `send-1` named after the device.
    pub fn initial(hostname: &str) -> Config {
        let mut c = Config::default();
        c.fill_identity(hostname);
        c.next_send_seq = 2;
        c.sends.push(SendConfig {
            id: "send-1".into(),
            name: c.device_name.clone(),
            slots: (1..=8).map(Some).collect(),
            streams: vec![SendStream {
                part: 1,
                id: "send-1.1".into(),
                ..SendStream::default()
            }],
            ..SendConfig::default()
        });
        c
    }

    /// Fills `node_id` (random) when missing or invalid and `device_name`
    /// (the cleaned hostname) when blank. Returns whether anything changed.
    pub fn fill_identity(&mut self, hostname: &str) -> bool {
        let mut changed = false;
        if !valid_node_id(&self.node_id) {
            self.node_id = random_node_id();
            changed = true;
        }
        if self.device_name.trim().is_empty() {
            self.device_name = default_device_name(hostname);
            changed = true;
        }
        changed
    }

    /// Pretty JSON text (with trailing newline).
    pub fn to_json_pretty(&self) -> String {
        let mut s = serde_json::to_string_pretty(self).expect("config serializes");
        s.push('\n');
        s
    }

    /// The configured PTP mode (call after [`Config::validate`]).
    pub fn ptp_mode(&self) -> PtpMode {
        PtpMode::parse(&self.ptp.mode).unwrap_or_default()
    }

    /// `network.qos` (call after [`Config::validate`]).
    pub fn qos_profile(&self) -> crate::qos::QosProfile {
        crate::qos::QosProfile::parse(&self.network.qos).unwrap_or_default()
    }

    /// `network.igmp_querier` (call after [`Config::validate`]).
    pub fn querier_mode(&self) -> crate::igmp::QuerierMode {
        crate::igmp::QuerierMode::parse(&self.network.igmp_querier).unwrap_or_default()
    }

    /// The API bind address (call after [`Config::validate`]).
    pub fn api_bind_addr(&self) -> Option<SocketAddr> {
        parse_api_bind(&self.api.bind).ok()
    }

    /// The receive buffer in frames: `max(12, round(ms × 48))` (SPEC 3).
    pub fn rec_latency_frames(&self) -> u32 {
        rec_latency_frames(self.rx_latency_ms)
    }

    /// The output stream latency in frames: `round(ms × 48)` (SPEC 3).
    pub fn play_latency_frames(&self) -> u32 {
        (self.playout_latency_ms * 48.0).round().clamp(0.0, 4800.0) as u32
    }

    /// The local source key of send `send_id` (SPEC 7.4).
    pub fn local_key(&self, send_id: &str) -> String {
        format!("ea-{}-{send_id}", self.node_id)
    }

    /// The send whose local source key is `key`, if any.
    pub fn local_send_by_key(&self, key: &str) -> Option<&SendConfig> {
        let rest = key
            .strip_prefix("ea-")?
            .strip_prefix(self.node_id.as_str())?;
        let id = rest.strip_prefix('-')?;
        self.sends.iter().find(|s| s.id == id)
    }

    /// The remembered source with this key.
    pub fn source(&self, key: &str) -> Option<&RememberedSource> {
        self.sources.iter().find(|s| s.key == key)
    }

    /// Normalizes user-editable text the file format defines as trimmed:
    /// empty channel names are removed, names and labels trimmed.
    pub fn normalize(&mut self) {
        for map in [
            &mut self.channel_names.outputs,
            &mut self.channel_names.inputs,
        ] {
            for v in map.values_mut() {
                *v = v.trim().to_owned();
            }
            map.retain(|_, v| !v.is_empty());
        }
        self.device_name = self.device_name.trim().to_owned();
        for s in &mut self.sources {
            for v in s.channel_labels.values_mut() {
                *v = v.trim().to_owned();
            }
            s.channel_labels.retain(|_, v| !v.is_empty());
            if s.label.as_deref().is_some_and(|l| l.trim().is_empty()) {
                s.label = None;
            }
        }
        for v in self.host_labels.values_mut() {
            *v = v.trim().to_owned();
        }
        self.host_labels.retain(|_, v| !v.is_empty());
    }

    /// Validates every rule of SPEC 7.1 and 7.5.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.version != CONFIG_VERSION {
            return Err(invalid(format!(
                "unsupported config version {} (expected {CONFIG_VERSION})",
                self.version
            )));
        }
        if !valid_node_id(&self.node_id) {
            return Err(invalid("node_id must be 16 lowercase hex digits"));
        }
        check_short_text(
            &self.device_name,
            MAX_SHORT_NAME_CHARS,
            "The name of this Mac",
        )?;
        for (what, n) in [
            ("outputs", self.channels.outputs),
            ("inputs", self.channels.inputs),
        ] {
            if !(MIN_CHANNELS..=MAX_CHANNELS).contains(&n) {
                return Err(invalid(format!(
                    "The number of {what} must be between {MIN_CHANNELS} and {MAX_CHANNELS}."
                )));
            }
        }
        if self.interface.len() > 64 || self.interface.contains(char::is_whitespace) {
            return Err(invalid("interface must be an interface name or empty"));
        }
        check_rx_latency(self.rx_latency_ms).map_err(invalid)?;
        check_playout_latency(self.playout_latency_ms).map_err(invalid)?;
        if PtpMode::parse(&self.ptp.mode).is_none() {
            return Err(invalid(format!(
                "ptp.mode must be follower, auto or leader (got {:?})",
                self.ptp.mode
            )));
        }
        if self.ptp.domain > 127 {
            return Err(invalid("ptp.domain must be 0..127"));
        }
        {
            use ea_core::ptp::port::{
                log_min_delay_req_interval_range, ANNOUNCE_RECEIPT_TIMEOUT_RANGE,
                DEFAULT_LOG_SYNC_INTERVAL, LOG_ANNOUNCE_INTERVAL_RANGE,
            };
            let ranges: [(&str, i32, std::ops::RangeInclusive<i32>); 3] = [
                (
                    "ptp.log_announce_interval",
                    self.ptp.log_announce_interval.into(),
                    (*LOG_ANNOUNCE_INTERVAL_RANGE.start()).into()
                        ..=(*LOG_ANNOUNCE_INTERVAL_RANGE.end()).into(),
                ),
                (
                    "ptp.log_min_delay_req_interval",
                    self.ptp.log_min_delay_req_interval.into(),
                    {
                        let r = log_min_delay_req_interval_range(DEFAULT_LOG_SYNC_INTERVAL);
                        (*r.start()).into()..=(*r.end()).into()
                    },
                ),
                (
                    "ptp.announce_receipt_timeout",
                    self.ptp.announce_receipt_timeout.into(),
                    (*ANNOUNCE_RECEIPT_TIMEOUT_RANGE.start()).into()
                        ..=(*ANNOUNCE_RECEIPT_TIMEOUT_RANGE.end()).into(),
                ),
            ];
            for (name, v, r) in ranges {
                if !r.contains(&v) {
                    return Err(invalid(format!(
                        "{name} must be {}..{} (got {v})",
                        r.start(),
                        r.end()
                    )));
                }
            }
        }
        if !self.ptp.fallback_clock_identity.is_empty() && self.ptp.fallback_identity().is_none() {
            return Err(invalid(format!(
                "ptp.fallback_clock_identity must be empty or a locally administered clock \
                 identity like 02-1D-C1-FF-FE-12-34-56 (got {:?})",
                self.ptp.fallback_clock_identity
            )));
        }
        if crate::qos::QosProfile::parse(&self.network.qos).is_none() {
            return Err(invalid(crate::qos::parse_error(
                "network.qos",
                &self.network.qos,
            )));
        }
        if crate::igmp::QuerierMode::parse(&self.network.igmp_querier).is_none() {
            return Err(invalid(format!(
                "network.igmp_querier must be auto, off or on (got {:?})",
                self.network.igmp_querier
            )));
        }
        parse_api_bind(&self.api.bind).map_err(invalid)?;
        if self.next_send_seq < 1 {
            return Err(invalid("next_send_seq must be at least 1"));
        }
        for (what, map, count) in [
            ("output", &self.channel_names.outputs, self.channels.outputs),
            ("input", &self.channel_names.inputs, self.channels.inputs),
        ] {
            for (k, v) in map {
                let n = parse_channel_key(k).ok_or_else(|| {
                    invalid(format!(
                        "channel_names.{what}s: {k:?} is not a channel number"
                    ))
                })?;
                if n < 1 || n > count {
                    return Err(invalid(format!(
                        "channel_names.{what}s: {what} {n} does not exist (1..{count})"
                    )));
                }
                check_short_text(
                    v,
                    MAX_CHANNEL_NAME_CHARS,
                    &format!("The name of {what} {n}"),
                )?;
            }
        }
        self.validate_sends()?;
        self.validate_sources()?;
        if self.host_labels.len() > MAX_HOST_LABELS {
            return Err(invalid(format!("at most {MAX_HOST_LABELS} device labels")));
        }
        for (k, v) in &self.host_labels {
            if k.is_empty() || k.len() > 128 {
                return Err(invalid("host_labels: invalid device key"));
            }
            check_short_text(v, MAX_SHORT_NAME_CHARS, "A device name")?;
        }
        self.validate_routes()?;
        if self.presets.len() > MAX_PRESETS {
            return Err(invalid(format!("at most {MAX_PRESETS} presets")));
        }
        let mut names = HashSet::new();
        for p in &self.presets {
            check_preset_name(&p.name).map_err(invalid)?;
            if !names.insert(p.name.trim().to_lowercase()) {
                return Err(invalid(format!(
                    "There is already a preset called {}.",
                    p.name
                )));
            }
            for r in &p.routes {
                if r.input < 1 || r.input > MAX_CHANNELS || r.channel < 1 || r.channel > 256 {
                    return Err(invalid(format!(
                        "preset {}: invalid route to input {}",
                        p.name, r.input
                    )));
                }
                if r.source.is_empty() {
                    return Err(invalid(format!("preset {}: a route has no source", p.name)));
                }
            }
        }
        Ok(())
    }

    fn validate_sends(&self) -> Result<(), ConfigError> {
        if self.sends.len() > MAX_SENDS {
            return Err(invalid(format!("at most {MAX_SENDS} sends")));
        }
        let total: usize = self.sends.iter().map(|s| s.streams.len()).sum();
        if total > MAX_SEND_STREAMS {
            return Err(invalid(format!(
                "at most {MAX_SEND_STREAMS} network streams in total across all sends"
            )));
        }
        if self.retired_streams.len() > MAX_RETIRED {
            return Err(invalid(format!("at most {MAX_RETIRED} retired streams")));
        }
        let mut send_ids = HashSet::new();
        let mut send_names = HashSet::new();
        let mut stream_ids = HashSet::new();
        let mut dests = HashSet::new();
        for r in &self.retired_streams {
            validate_id(&r.id)?;
        }
        let retired_ids: HashSet<&str> =
            self.retired_streams.iter().map(|r| r.id.as_str()).collect();
        for s in &self.sends {
            validate_id(&s.id)?;
            if !send_ids.insert(s.id.as_str()) {
                return Err(invalid(format!("duplicate send id {:?}", s.id)));
            }
            check_send_name(&s.name).map_err(invalid)?;
            if !send_names.insert(s.name.trim().to_lowercase()) {
                return Err(invalid(format!(
                    "There is already a send called {}.",
                    s.name.trim()
                )));
            }
            if !(1..=MAX_TX_CHANNELS).contains(&s.channels_per_stream) {
                return Err(invalid(format!(
                    "{}: channels_per_stream must be 1..{MAX_TX_CHANNELS}",
                    s.id
                )));
            }
            check_port(s.port).map_err(|e| invalid(format!("{}: {e}", s.id)))?;
            if s.slots.is_empty() || s.slots.len() > 256 {
                return Err(invalid(format!("{}: a send has 1..256 places", s.id)));
            }
            if s.slots.last() == Some(&None) {
                return Err(invalid(format!(
                    "{}: the last place must not be empty",
                    s.id
                )));
            }
            let mut outs = HashSet::new();
            for o in s.slots.iter().flatten() {
                if *o < 1 || *o > self.channels.outputs {
                    return Err(invalid(format!(
                        "Output {o} does not exist. This Mac has {} outputs.",
                        self.channels.outputs
                    )));
                }
                if !outs.insert(*o) {
                    return Err(invalid(format!(
                        "{}: output {o} is in the send twice",
                        s.name
                    )));
                }
            }
            if outs.is_empty() {
                return Err(invalid(format!(
                    "{}: A send needs at least one channel.",
                    s.name
                )));
            }
            let parts = crate::sends::part_count(s.slots.len(), s.channels_per_stream);
            if s.streams.len() != parts {
                return Err(invalid(format!(
                    "{}: {} places in streams of {} need {parts} streams, not {}",
                    s.id,
                    s.slots.len(),
                    s.channels_per_stream,
                    s.streams.len()
                )));
            }
            for (i, st) in s.streams.iter().enumerate() {
                if st.part as usize != i + 1 {
                    return Err(invalid(format!(
                        "{}: streams must be parts 1, 2, ... in order",
                        s.id
                    )));
                }
                validate_id(&st.id)?;
                if !stream_ids.insert(st.id.as_str()) || retired_ids.contains(st.id.as_str()) {
                    return Err(invalid(format!("duplicate stream id {:?}", st.id)));
                }
                if let Some(n) = &st.name {
                    validate_name(n, &st.id)?;
                    if n.trim().is_empty() {
                        return Err(invalid(format!("{}: stream name must not be empty", st.id)));
                    }
                }
                check_port(st.port).map_err(|e| invalid(format!("{}: {e}", st.id)))?;
                if !st.dest.trim().is_empty() {
                    let ip =
                        parse_dest(&st.dest).map_err(|e| invalid(format!("{}: {e}", st.id)))?;
                    check_stream_addr(ip).map_err(|e| invalid(format!("{}: {e}", st.id)))?;
                    if !dests.insert((ip, st.port)) {
                        return Err(invalid(format!(
                            "Another stream already sends to {ip}:{}.",
                            st.port
                        )));
                    }
                }
            }
        }
        // Resolved part names (the SDP s=) are unique across all sends, so
        // no two streams of this Mac are announced with the same name.
        if let Some((name, a, b)) = self.duplicate_part_name() {
            let sends = if a == b {
                format!("both in {a}")
            } else {
                format!("sends {a} and {b}")
            };
            return Err(invalid(format!(
                "Two streams would both be announced as {name} ({sends}). \
                 Rename one of the sends or streams."
            )));
        }
        Ok(())
    }

    /// The first resolved part name used twice (compared trimmed and
    /// case-insensitively), with the names of the two sends using it.
    fn duplicate_part_name(&self) -> Option<(String, String, String)> {
        let mut seen: HashMap<String, &str> = HashMap::new();
        for s in &self.sends {
            for k in 1..=s.streams.len() {
                let name = crate::sends::part_name(s, k);
                if let Some(other) = seen.insert(name.trim().to_lowercase(), &s.name) {
                    return Some((name.trim().to_owned(), other.to_owned(), s.name.clone()));
                }
            }
        }
        None
    }

    /// Gives every part whose resolved name repeats an earlier part's name
    /// an explicit unique name ("{name} (2)", "(3)", ...). Used when
    /// loading or migrating a file, so a file written before part names
    /// had to be unique is repaired instead of rejected. Returns one note
    /// per renamed part.
    pub fn dedupe_part_names(&mut self) -> Vec<String> {
        let mut notes = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for s in &self.sends {
            for k in 1..=s.streams.len() {
                seen.insert(crate::sends::part_name(s, k).trim().to_lowercase());
            }
        }
        // Second pass: walk in order and rename every later duplicate.
        let mut first: HashSet<String> = HashSet::new();
        for i in 0..self.sends.len() {
            for k in 1..=self.sends[i].streams.len() {
                let name = crate::sends::part_name(&self.sends[i], k);
                let key = name.trim().to_lowercase();
                if first.insert(key) {
                    continue;
                }
                let base = name.trim();
                let new = (2..)
                    .map(|n| {
                        let suffix = format!(" ({n})");
                        let keep = MAX_NAME_CHARS.saturating_sub(suffix.chars().count());
                        format!("{}{suffix}", base.chars().take(keep).collect::<String>())
                    })
                    .find(|c| !seen.contains(&c.to_lowercase()))
                    .expect("unbounded");
                seen.insert(new.to_lowercase());
                first.insert(new.to_lowercase());
                notes.push(format!(
                    "stream {k} of send {} was announced with the same name as another \
                     stream; it is now called {new}",
                    self.sends[i].name
                ));
                self.sends[i].streams[k - 1].name = Some(new);
            }
        }
        notes
    }

    fn validate_sources(&self) -> Result<(), ConfigError> {
        if self.sources.len() > MAX_SOURCES {
            return Err(invalid(format!("at most {MAX_SOURCES} remembered sources")));
        }
        let mut keys = HashSet::new();
        for s in &self.sources {
            if !valid_key(&s.key) {
                return Err(invalid(format!("invalid source key {:?}", s.key)));
            }
            if !keys.insert(s.key.as_str()) {
                return Err(invalid(format!("duplicate source key {:?}", s.key)));
            }
            if s.channels > 256 {
                return Err(invalid(format!("{}: too many channels", s.key)));
            }
            if let Some(l) = &s.label {
                check_short_text(l, MAX_SHORT_NAME_CHARS, "A source name")?;
            }
            for (k, v) in &s.channel_labels {
                let n = parse_channel_key(k)
                    .filter(|n| (1..=256).contains(n))
                    .ok_or_else(|| invalid(format!("{}: bad channel label key {k:?}", s.key)))?;
                check_short_text(
                    v,
                    MAX_CHANNEL_NAME_CHARS,
                    &format!("The label of channel {n}"),
                )?;
            }
        }
        Ok(())
    }

    fn validate_routes(&self) -> Result<(), ConfigError> {
        let r_count = self.channels.inputs;
        if self.routes.len() > r_count as usize {
            return Err(invalid(format!("at most {r_count} routes")));
        }
        let mut inputs = HashSet::new();
        for r in &self.routes {
            if r.input < 1 || r.input > r_count {
                return Err(invalid(format!(
                    "Input {} does not exist. This Mac has {r_count} inputs.",
                    r.input
                )));
            }
            if !inputs.insert(r.input) {
                return Err(invalid(format!("input {} has two routes", r.input)));
            }
            if self.source(&r.source).is_none() && self.local_send_by_key(&r.source).is_none() {
                return Err(invalid(format!("no source \"{}\"", r.source)));
            }
            if r.channel < 1 || r.channel > 256 {
                return Err(invalid(format!(
                    "input {}: channel {} does not exist",
                    r.input, r.channel
                )));
            }
        }
        Ok(())
    }

    /// Automatic multicast destinations (SPEC 7.1): every send stream with
    /// an empty `dest` gets, in send and part order: the address of a
    /// retired entry with the same id (if no other stream uses it; the
    /// entry is removed), else `239.69.{ip_octet4}.{n}` with the lowest n
    /// in 1..=254 not used by another send stream, not the dest of a
    /// retired entry and not in `avoid` (if only groups in `avoid` are
    /// left, the lowest of those). Concrete addresses are never changed.
    /// Returns whether anything was filled in.
    pub fn assign_auto_dests_avoiding(
        &mut self,
        interface_ip: Ipv4Addr,
        avoid: &HashSet<Ipv4Addr>,
    ) -> Result<bool, ConfigError> {
        let o4 = interface_ip.octets()[3];
        let mut used: HashSet<Ipv4Addr> = self
            .sends
            .iter()
            .flat_map(|s| &s.streams)
            .filter_map(|s| parse_dest(&s.dest).ok())
            .collect();
        let mut used_pairs: HashSet<(Ipv4Addr, u16)> = self
            .sends
            .iter()
            .flat_map(|s| &s.streams)
            .filter_map(|s| Some((parse_dest(&s.dest).ok()?, s.port)))
            .collect();
        let mut changed = false;
        for si in 0..self.sends.len() {
            for pi in 0..self.sends[si].streams.len() {
                if !self.sends[si].streams[pi].dest.trim().is_empty() {
                    continue;
                }
                let id = self.sends[si].streams[pi].id.clone();
                // A re-created part takes its retired address back.
                if let Some(ri) = self.retired_streams.iter().position(|r| r.id == id) {
                    let r = &self.retired_streams[ri];
                    if let Ok(ip) = parse_dest(&r.dest) {
                        if !used_pairs.contains(&(ip, r.port)) {
                            let port = r.port;
                            self.retired_streams.remove(ri);
                            let st = &mut self.sends[si].streams[pi];
                            st.dest = ip.to_string();
                            st.port = port;
                            used.insert(ip);
                            used_pairs.insert((ip, port));
                            changed = true;
                            continue;
                        }
                    }
                }
                let retired: HashSet<Ipv4Addr> = self
                    .retired_streams
                    .iter()
                    .filter_map(|r| parse_dest(&r.dest).ok())
                    .collect();
                let candidates = || (1..=254u8).map(|n| Ipv4Addr::new(239, 69, o4, n));
                let free = |ip: &Ipv4Addr| !used.contains(ip) && !retired.contains(ip);
                let ip = candidates()
                    .find(|ip| free(ip) && !avoid.contains(ip))
                    .or_else(|| candidates().find(free))
                    .ok_or_else(|| {
                        invalid(
                            "No free automatic multicast address. Set an address for the stream.",
                        )
                    })?;
                used.insert(ip);
                let st = &mut self.sends[si].streams[pi];
                used_pairs.insert((ip, st.port));
                st.dest = ip.to_string();
                changed = true;
            }
        }
        Ok(changed)
    }

    /// [`Config::assign_auto_dests_avoiding`] with nothing to avoid.
    pub fn assign_auto_dests(&mut self, interface_ip: Ipv4Addr) -> Result<bool, ConfigError> {
        self.assign_auto_dests_avoiding(interface_ip, &HashSet::new())
    }

    /// The destination of every send stream, by stream id. Streams whose
    /// `dest` is still empty (only while running on a fallback interface,
    /// where nothing is saved) get the address [`Config::assign_auto_dests`]
    /// would give them.
    pub fn resolved_dests(&self, interface_ip: Ipv4Addr) -> HashMap<String, Ipv4Addr> {
        let mut c = self.clone();
        let _ = c.assign_auto_dests(interface_ip);
        c.sends
            .iter()
            .flat_map(|s| &s.streams)
            .map(|s| {
                (
                    s.id.clone(),
                    parse_dest(&s.dest).unwrap_or(Ipv4Addr::new(239, 69, 0, 0)),
                )
            })
            .collect()
    }
}

/// `max(12, round(ms × 48))`, at most 4800.
pub fn rec_latency_frames(ms: f64) -> u32 {
    ((ms * 48.0).round() as i64).clamp(12, 4800) as u32
}

/// Checks `rx_latency_ms` (SPEC 7.8 message).
pub fn check_rx_latency(ms: f64) -> Result<(), String> {
    if !ms.is_finite() || !(RX_LATENCY_MS_MIN..=RX_LATENCY_MS_MAX).contains(&ms) {
        return Err("The receive buffer must be between 0.25 and 100 ms.".into());
    }
    Ok(())
}

/// Checks `playout_latency_ms` (SPEC 7.8 message).
pub fn check_playout_latency(ms: f64) -> Result<(), String> {
    if !ms.is_finite() || !(0.0..=PLAYOUT_LATENCY_MS_MAX).contains(&ms) {
        return Err("The delay at the receiving device must be between 0 and 100 ms.".into());
    }
    Ok(())
}

/// Parses a channel key: decimal, no leading zeros.
pub fn parse_channel_key(k: &str) -> Option<u32> {
    if k.is_empty() || k.len() > 3 || k.starts_with('0') || !k.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    k.parse().ok()
}

/// A source or host key: URL-safe characters, 1..200 bytes.
pub fn valid_key(k: &str) -> bool {
    !k.is_empty()
        && k.len() <= 200
        && k.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

/// One-line text of 1..max characters without control characters, not
/// blank. `what` starts the message.
pub fn check_short_text(s: &str, max: usize, what: &str) -> Result<(), ConfigError> {
    if s.trim().is_empty() {
        return Err(invalid(format!("{what} must not be empty.")));
    }
    if s.chars().count() > max || s.chars().any(char::is_control) {
        return Err(invalid(format!(
            "{what} must be at most {max} characters on one line."
        )));
    }
    Ok(())
}

/// Checks a send name: 1..100 characters, one line, not blank.
pub fn check_send_name(name: &str) -> Result<(), String> {
    check_short_text(name, MAX_SEND_NAME_CHARS, "The send name").map_err(|e| e.to_string())
}

/// Checks a preset name: 1..64 characters, one line, no `/`.
pub fn check_preset_name(name: &str) -> Result<(), String> {
    check_short_text(name, MAX_SHORT_NAME_CHARS, "The preset name").map_err(|e| e.to_string())?;
    if name.contains('/') {
        return Err("A preset name may not contain /.".into());
    }
    Ok(())
}

/// A UDP port a stream may use.
pub fn check_port(port: u16) -> Result<(), String> {
    if port == 0 {
        return Err("port must be 1..65535".into());
    }
    if RESERVED_UDP_PORTS.contains(&port) {
        return Err(format!("port {port} is reserved for PTP/SAP"));
    }
    Ok(())
}

/// Checks a send/stream id: 1..64 of `A-Z a-z 0-9 - _ .`.
pub fn validate_id(id: &str) -> Result<(), ConfigError> {
    let ok = !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.');
    if ok {
        Ok(())
    } else {
        Err(invalid(format!(
            "invalid id {id:?} (1..64 characters of A-Z a-z 0-9 - _ .)"
        )))
    }
}

fn validate_name(name: &str, id: &str) -> Result<(), ConfigError> {
    if name.chars().count() > MAX_NAME_CHARS || name.chars().any(char::is_control) {
        return Err(invalid(format!(
            "{id}: name must be at most {MAX_NAME_CHARS} characters on one line"
        )));
    }
    Ok(())
}

/// A stream name taken from an SDP `s=` line: control characters become
/// spaces, surrounding white space is trimmed, and the result is cut to
/// [`MAX_NAME_CHARS`] characters (at a character boundary).
pub fn name_from_sdp(s: &str) -> String {
    clean_text(s, MAX_NAME_CHARS)
}

/// Control characters become spaces, trimmed, cut to `max` characters.
pub fn clean_text(s: &str, max: usize) -> String {
    let clean: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    clean
        .trim()
        .chars()
        .take(max)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// The default `device_name`: the cleaned short hostname, else
/// `EtherAudio`.
pub fn default_device_name(hostname: &str) -> String {
    let n = clean_text(
        hostname.split('.').next().unwrap_or(""),
        MAX_SHORT_NAME_CHARS,
    );
    if n.is_empty() {
        "EtherAudio".into()
    } else {
        n
    }
}

/// Rejects addresses a stream must not send to or receive from: the SAP
/// and PTP multicast groups, the link-local 224.0.0.0/24 block and the
/// reserved 240.0.0.0/4 block.
pub fn check_stream_addr(ip: Ipv4Addr) -> Result<(), String> {
    let o = ip.octets();
    let reserved_group = matches!(
        o,
        [239, 255, 255, 255] | [224, 2, 127, 254] | [224, 0, 1, 129..=132]
    );
    if reserved_group {
        return Err(format!("{ip} is reserved for SAP/PTP"));
    }
    if o[0] == 224 && o[1] == 0 && o[2] == 0 {
        return Err(format!("{ip} is a link-local control group (224.0.0.0/24)"));
    }
    if o[0] >= 240 {
        return Err(format!("{ip} is in the reserved range 240.0.0.0/4"));
    }
    Ok(())
}

/// Parses a transmit destination: a unicast or multicast IPv4 address
/// (not unspecified or broadcast).
pub fn parse_dest(s: &str) -> Result<Ipv4Addr, String> {
    let ip: Ipv4Addr = s
        .trim()
        .parse()
        .map_err(|_| format!("dest {s:?} is not a valid IPv4 address"))?;
    if ip.is_unspecified() || ip.is_broadcast() {
        return Err(format!("dest {s} is not a usable address"));
    }
    Ok(ip)
}

/// Parses `api.bind`. Only 127.0.0.1 is accepted (SPEC 7): the Host
/// guard and the menu bar app only know that address.
pub fn parse_api_bind(s: &str) -> Result<SocketAddr, String> {
    let addr: SocketAddr = s
        .parse()
        .map_err(|_| format!("api.bind {s:?} is not ADDRESS:PORT"))?;
    match addr {
        SocketAddr::V4(v4) if *v4.ip() == API_BIND_IP => Ok(addr),
        _ => Err(format!(
            "api.bind {s} must be 127.0.0.1:PORT (no remote access)"
        )),
    }
}

/// Parses and checks a receive SDP: L16/L24, 48 kHz, 1..64 channels,
/// packet time 125 µs .. 8 ms.
pub fn parse_rx_sdp(text: &str) -> Result<SdpStream, String> {
    if text.trim().is_empty() {
        return Err("The SDP is empty.".into());
    }
    let sdp = SdpStream::parse(text).map_err(|e| format!("bad SDP: {e}"))?;
    check_rx_sdp(&sdp)?;
    Ok(sdp)
}

/// The receive checks of [`parse_rx_sdp`] on a parsed SDP.
pub fn check_rx_sdp(sdp: &SdpStream) -> Result<(), String> {
    if sdp.sample_rate != 48_000 {
        return Err(format!(
            "sample rate {} Hz is not supported (48000 only)",
            sdp.sample_rate
        ));
    }
    if !matches!(sdp.encoding, Encoding::L16 | Encoding::L24) {
        return Err("encoding must be L16 or L24".into());
    }
    if sdp.channels < 1 || sdp.channels as u32 > MAX_RX_STREAM_CHANNELS {
        return Err(format!("{} channels not supported (1..64)", sdp.channels));
    }
    if sdp.port == 0 {
        return Err("SDP port is 0".into());
    }
    if RESERVED_UDP_PORTS.contains(&sdp.port) {
        return Err(format!("port {} is reserved for PTP/SAP", sdp.port));
    }
    if sdp.dest_ip.is_unspecified() {
        return Err("SDP destination address is 0.0.0.0".into());
    }
    if sdp.is_multicast() {
        check_stream_addr(sdp.dest_ip)?;
    }
    let frames = sdp.frames_per_packet();
    if !(6..=384).contains(&frames) {
        return Err(format!(
            "packet time of {frames} frames is not supported (125 µs .. 8 ms)"
        ));
    }
    Ok(())
}

/// Default config path: macOS `/Library/Application Support/EtherAudio/
/// config.json`; elsewhere `$XDG_CONFIG_HOME/etheraudio/config.json`, else
/// `~/.config/etheraudio/config.json`.
pub fn default_config_path() -> PathBuf {
    if cfg!(target_os = "macos") {
        return PathBuf::from("/Library/Application Support/EtherAudio/config.json");
    }
    let xdg = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty());
    let base = match xdg {
        Some(x) => PathBuf::from(x),
        None => {
            let home = std::env::var_os("HOME").unwrap_or_else(|| "/".into());
            PathBuf::from(home).join(".config")
        }
    };
    base.join("etheraudio").join("config.json")
}

/// Paths of keys in `input` that the config model does not know: every
/// key of `input` missing from `known` (the same document parsed and
/// serialized again), recursively. Map-valued fields (names, labels) are
/// data and survive the round trip, so they are never reported.
pub fn unknown_fields(input: &Value, known: &Value) -> Vec<String> {
    fn walk(a: &Value, b: &Value, path: &str, out: &mut Vec<String>) {
        match (a, b) {
            (Value::Object(x), Value::Object(y)) => {
                for (k, v) in x {
                    let p = if path.is_empty() {
                        k.clone()
                    } else {
                        format!("{path}.{k}")
                    };
                    match y.get(k) {
                        Some(w) => walk(v, w, &p, out),
                        None => out.push(p),
                    }
                }
            }
            (Value::Array(x), Value::Array(y)) => {
                for (i, (v, w)) in x.iter().zip(y).enumerate() {
                    walk(v, w, &format!("{path}[{i}]"), out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(input, known, "", &mut out);
    out
}

/// True if a JSON config document is a 0.0.1 (version 1) file.
pub fn is_v1(v: &Value) -> bool {
    match v.get("version") {
        Some(ver) => ver.as_u64() == Some(1),
        None => v.get("tx_streams").is_some() || v.get("rx_streams").is_some(),
    }
}

/// Parses a version 2 document strictly (for `PUT /api/v1/config`):
/// unknown fields are an error.
pub fn parse_strict(v: &Value) -> Result<Config, ConfigError> {
    let cfg: Config =
        serde_json::from_value(v.clone()).map_err(|e| ConfigError::Parse(e.to_string()))?;
    let known = serde_json::to_value(&cfg).expect("config serializes");
    let unknown = unknown_fields(v, &known);
    if !unknown.is_empty() {
        return Err(invalid(format!("unknown field {}", unknown.join(", "))));
    }
    Ok(cfg)
}

/// How [`load_or_create`] obtained the config.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadOutcome {
    /// The file existed and was valid (warnings: unknown fields ignored,
    /// identity filled in).
    Loaded { warnings: Vec<String> },
    /// No file existed; the initial config was written.
    Created,
    /// A 0.0.1 file was migrated (SPEC 7.2); the original was copied to
    /// `backup`.
    Migrated { notes: Vec<String>, backup: PathBuf },
    /// The file could not be parsed or validated (the error message). It
    /// was renamed to the given path and the initial config was written in
    /// its place, so the engine (and its API) can still start.
    Replaced { error: String, moved_to: PathBuf },
}

fn unix_secs() -> u64 {
    unix_ms() / 1000
}

/// The first free path among `base`, `base-<secs>`, `base-<secs>-1`, ...
fn free_path(base: &str, with_secs: bool) -> PathBuf {
    let secs = unix_secs();
    let first = if with_secs {
        PathBuf::from(format!("{base}-{secs}"))
    } else {
        PathBuf::from(base)
    };
    if !first.exists() {
        return first;
    }
    let p = PathBuf::from(format!("{base}-{secs}"));
    if !p.exists() {
        return p;
    }
    (1..)
        .map(|n| PathBuf::from(format!("{base}-{secs}-{n}")))
        .find(|p| !p.exists())
        .expect("unbounded")
}

/// Loads the config at `path`, creating it with [`Config::initial`] if it
/// does not exist and migrating a 0.0.1 file (SPEC 7.2). An existing file
/// that cannot be parsed or validated (after migration) is renamed to
/// `config.json.bad-<unix seconds>` (never deleted) and replaced by the
/// initial config: a daemon that exits on a bad file would restart forever
/// under launchd with its API down. Only I/O errors are fatal.
pub fn load_or_create(path: &Path, hostname: &str) -> Result<(Config, LoadOutcome), ConfigError> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let cfg = Config::initial(hostname);
            cfg.validate()?;
            save_atomic(path, &cfg)?;
            return Ok((cfg, LoadOutcome::Created));
        }
        Err(e) => {
            return Err(ConfigError::Io {
                op: "read",
                path: path.display().to_string(),
                source: e,
            })
        }
    };
    let error = match load_text(&text, hostname) {
        Ok(Loaded::V2 {
            cfg,
            warnings,
            changed,
        }) => {
            if changed {
                save_atomic(path, &cfg)?;
            }
            return Ok((cfg, LoadOutcome::Loaded { warnings }));
        }
        Ok(Loaded::Migrated { cfg, notes }) => {
            let backup = free_path(&format!("{}.v1-backup", path.display()), false);
            fs::copy(path, &backup).map_err(|source| ConfigError::Io {
                op: "back up 0.0.1 config",
                path: backup.display().to_string(),
                source,
            })?;
            save_atomic(path, &cfg)?;
            return Ok((cfg, LoadOutcome::Migrated { notes, backup }));
        }
        Err(e) => e.to_string(),
    };
    let moved_to = free_path(&format!("{}.bad", path.display()), true);
    fs::rename(path, &moved_to).map_err(|source| ConfigError::Io {
        op: "rename invalid config",
        path: path.display().to_string(),
        source,
    })?;
    let cfg = Config::initial(hostname);
    save_atomic(path, &cfg)?;
    Ok((cfg, LoadOutcome::Replaced { error, moved_to }))
}

/// Result of [`load_text`].
pub enum Loaded {
    V2 {
        cfg: Config,
        warnings: Vec<String>,
        /// Identity fields were filled in: save the file.
        changed: bool,
    },
    Migrated {
        cfg: Config,
        notes: Vec<String>,
    },
}

/// Parses a config document (file text): migrates version 1, parses
/// version 2 leniently (unknown fields become warnings), fills in the
/// identity, normalizes and validates.
pub fn load_text(text: &str, hostname: &str) -> Result<Loaded, ConfigError> {
    let v: Value = serde_json::from_str(text).map_err(|e| ConfigError::Parse(e.to_string()))?;
    if !v.is_object() {
        return Err(ConfigError::Parse("the config is not a JSON object".into()));
    }
    if is_v1(&v) {
        let (cfg, notes) = crate::migrate::v1_to_v2(&v, hostname)?;
        return Ok(Loaded::Migrated { cfg, notes });
    }
    let mut cfg: Config =
        serde_json::from_value(v.clone()).map_err(|e| ConfigError::Parse(e.to_string()))?;
    let known = serde_json::to_value(&cfg).expect("config serializes");
    let warnings: Vec<String> = unknown_fields(&v, &known)
        .into_iter()
        .map(|f| format!("unknown config field {f} ignored"))
        .collect();
    let before = cfg.clone();
    cfg.fill_identity(hostname);
    cfg.normalize();
    let mut warnings = warnings;
    warnings.extend(cfg.dedupe_part_names());
    cfg.validate()?;
    let changed = cfg != before;
    Ok(Loaded::V2 {
        cfg,
        warnings,
        changed,
    })
}

/// Writes the config atomically: a temp file in the same directory,
/// fsync, then rename over `path`. Creates the parent directory.
pub fn save_atomic(path: &Path, cfg: &Config) -> Result<(), ConfigError> {
    let io_err = |op: &'static str, p: &Path| {
        let p = p.display().to_string();
        move |source| ConfigError::Io {
            op,
            path: p,
            source,
        }
    };
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(dir).map_err(io_err("create directory", dir))?;
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config.json".into());
    let tmp = dir.join(format!(".{file_name}.tmp.{}", std::process::id()));
    let result = (|| {
        let mut f = fs::File::create(&tmp).map_err(io_err("create", &tmp))?;
        f.write_all(cfg.to_json_pretty().as_bytes())
            .map_err(io_err("write", &tmp))?;
        f.sync_all().map_err(io_err("sync", &tmp))?;
        drop(f);
        fs::rename(&tmp, path).map_err(io_err("rename", path))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// The host name, shortened at the first dot (e.g. "studio-mac").
pub fn hostname() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: valid buffer and length; gethostname NUL-terminates on success
    // (we also bound the search to the buffer).
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len() - 1) };
    if rc != 0 {
        return "EtherAudio".into();
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    let full = String::from_utf8_lossy(&buf[..end]).into_owned();
    default_device_name(&full)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Config {
        let mut c = Config::initial("studio");
        c.assign_auto_dests(Ipv4Addr::new(10, 0, 0, 20)).unwrap();
        c
    }

    #[test]
    fn initial_config_matches_spec() {
        let c = Config::initial("studio.local");
        c.validate().unwrap();
        let v: Value = serde_json::from_str(&c.to_json_pretty()).unwrap();
        assert_eq!(v["version"], 2);
        assert!(valid_node_id(v["node_id"].as_str().unwrap()));
        assert_eq!(v["device_name"], "studio");
        assert_eq!(v["channels"]["outputs"], 64);
        assert_eq!(v["channels"]["inputs"], 64);
        assert_eq!(v["rx_latency_ms"], 5.0);
        assert_eq!(v["playout_latency_ms"], 5.0);
        assert_eq!(v["next_send_seq"], 2);
        assert_eq!(v["routing_locked"], false);
        assert_eq!(v["sends"][0]["id"], "send-1");
        assert_eq!(v["sends"][0]["name"], "studio");
        assert_eq!(
            v["sends"][0]["slots"],
            serde_json::json!([1, 2, 3, 4, 5, 6, 7, 8])
        );
        assert_eq!(v["sends"][0]["streams"][0]["id"], "send-1.1");
        assert_eq!(v["sends"][0]["streams"][0]["name"], Value::Null);
        assert_eq!(v["api"]["bind"], "127.0.0.1:47800");
        assert_eq!(c.rec_latency_frames(), 240);
        assert_eq!(c.play_latency_frames(), 240);
        assert_ne!(Config::initial("a").node_id, Config::initial("a").node_id);
    }

    /// R4: resolved part names are unique across sends; a file written
    /// before that rule is repaired on load (with a warning), not moved
    /// aside.
    #[test]
    fn duplicate_part_names_rejected_and_repaired_on_load() {
        let mut c = base();
        let id = crate::sends::create(&mut c, "Stage", &[9, 10], 8, 5004, true, 1).unwrap();
        c.assign_auto_dests(Ipv4Addr::new(10, 0, 0, 20)).unwrap();
        let i = crate::sends::find(&c, &id).unwrap();
        c.sends[i].streams[0].name = Some(" STUDIO 1-8 ".into());
        let e = c.validate().unwrap_err().to_string();
        assert_eq!(
            e,
            "Two streams would both be announced as STUDIO 1-8 (sends studio and Stage). \
             Rename one of the sends or streams."
        );
        let Loaded::V2 {
            cfg,
            warnings,
            changed,
            ..
        } = load_text(&c.to_json_pretty(), "studio").unwrap()
        else {
            panic!("not v2")
        };
        assert!(changed);
        assert_eq!(
            cfg.sends[i].streams[0].name.as_deref(),
            Some("STUDIO 1-8 (2)")
        );
        assert!(
            warnings.iter().any(|w| w.contains("STUDIO 1-8 (2)")),
            "{warnings:?}"
        );
        cfg.validate().unwrap();
    }

    #[test]
    fn latency_frames() {
        assert_eq!(rec_latency_frames(0.25), 12);
        assert_eq!(rec_latency_frames(0.1), 12);
        assert_eq!(rec_latency_frames(100.0), 4800);
        assert_eq!(rec_latency_frames(7.5), 360);
    }

    /// SPEC 7.1, 7.9: the `network` section. A file written before
    /// 0.0.2-alpha.5 (no `network`) loads with the defaults and is not
    /// rewritten; bad values and unknown keys are refused.
    #[test]
    fn network_section() {
        let d = NetworkSection::default();
        assert_eq!(
            (d.qos.as_str(), d.igmp_querier.as_str(), d.igmp_refresh),
            ("aes67", "auto", true)
        );
        let mut v = serde_json::to_value(base()).unwrap();
        v.as_object_mut().unwrap().remove("network");
        let Loaded::V2 {
            cfg,
            warnings,
            changed,
        } = load_text(&v.to_string(), "studio").unwrap()
        else {
            panic!("not v2")
        };
        assert!(!changed, "an older file must not be rewritten");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(cfg.network, NetworkSection::default());
        assert_eq!(cfg.querier_mode(), crate::igmp::QuerierMode::Auto);
        assert_eq!(cfg.qos_profile(), crate::qos::QosProfile::Aes67);
        let mut c = base();
        c.network.qos = "ef".into();
        assert_eq!(
            c.validate().unwrap_err().to_string(),
            "network.qos must be aes67, dante or dante_cs7 (got \"ef\")"
        );
        for q in ["aes67", "dante", "dante_cs7"] {
            c.network.qos = q.into();
            c.validate().unwrap();
            assert_eq!(c.qos_profile().as_str(), q);
        }
        c.network.igmp_querier = "always".into();
        assert_eq!(
            c.validate().unwrap_err().to_string(),
            "network.igmp_querier must be auto, off or on (got \"always\")"
        );
        for m in ["auto", "off", "on"] {
            c.network.igmp_querier = m.into();
            c.validate().unwrap();
        }
        c.network.igmp_refresh = false;
        let back = parse_strict(&serde_json::to_value(&c).unwrap()).unwrap();
        assert_eq!(back.network, c.network);
        assert_eq!(back.querier_mode(), crate::igmp::QuerierMode::On);
        assert_eq!(back.qos_profile(), crate::qos::QosProfile::DanteCs7);
        let mut v = serde_json::to_value(&c).unwrap();
        v["network"]["foo"] = serde_json::json!(1);
        assert!(parse_strict(&v)
            .unwrap_err()
            .to_string()
            .contains("network.foo"));
    }

    /// PTP profile values (SPEC 6): EtherAudio's defaults, the AES67
    /// defaults selectable, range checks, files without the fields keep
    /// the defaults and are not rewritten; the fallback identity is
    /// checked.
    #[test]
    fn ptp_profile_settings() {
        let d = PtpSection::default();
        assert_eq!(
            (
                d.log_announce_interval,
                d.log_min_delay_req_interval,
                d.announce_receipt_timeout
            ),
            (0, -3, 3)
        );
        let mut v = serde_json::to_value(base()).unwrap();
        for k in [
            "log_announce_interval",
            "log_min_delay_req_interval",
            "announce_receipt_timeout",
            "fallback_clock_identity",
        ] {
            v["ptp"].as_object_mut().unwrap().remove(k);
        }
        let Loaded::V2 {
            cfg,
            warnings,
            changed,
        } = load_text(&v.to_string(), "studio").unwrap()
        else {
            panic!("not v2")
        };
        assert!(!changed, "an older file must not be rewritten");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(cfg.ptp, PtpSection::default());
        let mut c = base();
        // The AES67-2018 Annex A defaults.
        c.ptp.log_announce_interval = 1;
        c.ptp.log_min_delay_req_interval = 0;
        c.ptp.announce_receipt_timeout = 3;
        c.validate().unwrap();
        let back = parse_strict(&serde_json::to_value(&c).unwrap()).unwrap();
        assert_eq!(back.ptp, c.ptp);
        for (f, want) in [
            (
                (|c: &mut Config| c.ptp.log_announce_interval = -1) as fn(&mut Config),
                "ptp.log_announce_interval must be 0..4 (got -1)",
            ),
            (
                |c| c.ptp.log_announce_interval = 5,
                "ptp.log_announce_interval must be 0..4 (got 5)",
            ),
            (
                |c| c.ptp.log_min_delay_req_interval = -4,
                "ptp.log_min_delay_req_interval must be -3..2 (got -4)",
            ),
            (
                |c| c.ptp.log_min_delay_req_interval = 3,
                "ptp.log_min_delay_req_interval must be -3..2 (got 3)",
            ),
            (
                |c| c.ptp.announce_receipt_timeout = 1,
                "ptp.announce_receipt_timeout must be 2..10 (got 1)",
            ),
            (
                |c| c.ptp.announce_receipt_timeout = 11,
                "ptp.announce_receipt_timeout must be 2..10 (got 11)",
            ),
        ] {
            let mut c = base();
            f(&mut c);
            assert_eq!(c.validate().unwrap_err().to_string(), want);
        }
        for v in 0..=4 {
            let mut c = base();
            c.ptp.log_announce_interval = v;
            c.validate().unwrap();
        }
        let mut c = base();
        c.ptp.log_min_delay_req_interval = 2;
        c.ptp.announce_receipt_timeout = 10;
        c.validate().unwrap();
        c.ptp.announce_receipt_timeout = 2;
        c.validate().unwrap();
        // Fallback identity: empty, or a locally administered EUI-64.
        let mut c = base();
        c.ptp.fallback_clock_identity = "02-1D-C1-FF-FE-12-34-56".into();
        c.validate().unwrap();
        assert!(c.ptp.fallback_identity().is_some());
        for bad in ["00-1D-C1-FF-FE-12-34-56", "02-1D-C1", "hello"] {
            c.ptp.fallback_clock_identity = bad.into();
            assert!(c
                .validate()
                .unwrap_err()
                .to_string()
                .contains("ptp.fallback_clock_identity"));
        }
    }

    #[test]
    fn unknown_fields_are_found() {
        let v = serde_json::json!({"version": 2, "bogus": 1, "ptp": {"mode": "auto", "x": 2},
            "channel_names": {"outputs": {"1": "Kick"}}, "sends": [{"id": "a", "zz": 1}]});
        let cfg: Config = serde_json::from_value(v.clone()).unwrap();
        let known = serde_json::to_value(&cfg).unwrap();
        let mut u = unknown_fields(&v, &known);
        u.sort();
        assert_eq!(u, ["bogus", "ptp.x", "sends[0].zz"]);
        assert!(parse_strict(&v).unwrap_err().to_string().contains("bogus"));
        assert!(is_v1(&serde_json::json!({"tx_streams": []})));
        assert!(is_v1(&serde_json::json!({"version": 1})));
        assert!(!is_v1(&serde_json::json!({"version": 2, "tx_streams": []})));
        assert!(!is_v1(&serde_json::json!({})));
    }

    #[test]
    fn validation_rules() {
        let b = base();
        b.validate().unwrap();
        let check = |f: &dyn Fn(&mut Config)| {
            let mut c = b.clone();
            f(&mut c);
            c.validate().unwrap_err().to_string()
        };
        assert!(check(&|c| c.version = 1).contains("version"));
        assert!(check(&|c| c.node_id = "ABCDEF0123456789".into()).contains("node_id"));
        assert!(check(&|c| c.node_id = "abc".into()).contains("node_id"));
        assert!(check(&|c| c.device_name = " ".into()).contains("empty"));
        assert!(check(&|c| c.device_name = "a\nb".into()).contains("one line"));
        assert!(check(&|c| c.device_name = "x".repeat(65)).contains("64"));
        assert!(check(&|c| c.channels.outputs = 0).contains("between 1 and 256"));
        assert!(check(&|c| c.channels.inputs = 257).contains("between 1 and 256"));
        assert!(check(&|c| c.rx_latency_ms = 0.2).contains("receive buffer"));
        assert!(check(&|c| c.rx_latency_ms = f64::NAN).contains("receive buffer"));
        assert!(check(&|c| c.playout_latency_ms = -1.0).contains("receiving device"));
        assert!(check(&|c| c.playout_latency_ms = 100.5).contains("receiving device"));
        assert!(check(&|c| c.ptp.mode = "boss".into()).contains("ptp.mode"));
        assert!(check(&|c| c.api.bind = "0.0.0.0:1".into()).contains("127"));
        assert!(check(&|c| c.next_send_seq = 0).contains("next_send_seq"));
        // Channel names.
        assert!(check(&|c| {
            c.channel_names.outputs.insert("01".into(), "x".into());
        })
        .contains("not a channel number"));
        assert!(check(&|c| {
            c.channel_names.inputs.insert("65".into(), "x".into());
        })
        .contains("does not exist"));
        assert!(check(&|c| {
            c.channel_names.inputs.insert("2".into(), "x".repeat(33));
        })
        .contains("32"));
        // Sends.
        assert!(check(&|c| c.sends[0].id = "a b".into()).contains("invalid id"));
        assert!(check(&|c| c.sends[0].name = " ".into()).contains("empty"));
        assert!(check(&|c| c.sends[0].channels_per_stream = 9).contains("channels_per_stream"));
        assert!(check(&|c| c.sends[0].slots[1] = Some(1)).contains("twice"));
        assert!(check(&|c| c.sends[0].slots[1] = Some(65)).contains("Output 65 does not exist"));
        assert!(check(&|c| c.sends[0].slots.push(None)).contains("last place"));
        assert!(check(&|c| c.sends[0].slots = vec![]).contains("1..256"));
        assert!(check(&|c| c.sends[0].slots.push(Some(9))).contains("need 2 streams"));
        assert!(check(&|c| c.sends[0].port = 319).contains("reserved"));
        assert!(check(&|c| c.sends[0].streams[0].port = 9875).contains("reserved"));
        assert!(check(&|c| c.sends[0].streams[0].part = 2).contains("in order"));
        assert!(
            check(&|c| c.sends[0].streams[0].dest = "239.255.255.255".into()).contains("reserved")
        );
        assert!(check(&|c| c.sends[0].streams[0].dest = "1.2.3".into()).contains("IPv4"));
        assert!(check(&|c| c.sends[0].streams[0].name = Some("".into())).contains("empty"));
        assert!(check(&|c| {
            let mut s = c.sends[0].clone();
            s.id = "send-9".into();
            s.name = "STUDIO ".into();
            s.streams[0].id = "x".into();
            s.streams[0].dest = "239.1.1.1".into();
            c.sends.push(s);
        })
        .contains("already a send called"));
        assert!(check(&|c| {
            let mut s = c.sends[0].clone();
            s.id = "send-9".into();
            s.name = "Other".into();
            s.streams[0].dest = "239.1.1.1".into();
            c.sends.push(s);
        })
        .contains("duplicate stream id"));
        assert!(check(&|c| {
            let mut s = c.sends[0].clone();
            s.id = "send-9".into();
            s.name = "Other".into();
            s.streams[0].id = "x".into();
            c.sends.push(s);
        })
        .contains("already sends to"));
        assert!(check(&|c| c.retired_streams.push(RetiredStream {
            id: "send-1.1".into(),
            dest: "239.1.1.1".into(),
            port: 5004,
            retired_unix_ms: 1
        }))
        .contains("duplicate stream id"));
        // Limits.
        assert!(check(&|c| {
            for i in 0..64 {
                let mut s = c.sends[0].clone();
                s.id = format!("s{i}");
                s.name = format!("n{i}");
                s.streams[0].id = format!("s{i}.1");
                s.streams[0].dest = String::new();
                c.sends.push(s);
            }
        })
        .contains("at most 64 sends"));
        assert!(check(&|c| {
            for i in 0..33 {
                c.presets.push(Preset {
                    name: format!("p{i}"),
                    ..Preset::default()
                });
            }
        })
        .contains("32 presets"));
        assert!(check(&|c| {
            for i in 0..513 {
                c.host_labels.insert(format!("ip-{i}"), "x".into());
            }
        })
        .contains("512"));
        // Presets.
        assert!(check(&|c| c.presets.push(Preset {
            name: "a/b".into(),
            ..Preset::default()
        }))
        .contains("/"));
        assert!(check(&|c| {
            for n in ["Sunday", "SUNDAY"] {
                c.presets.push(Preset {
                    name: n.into(),
                    ..Preset::default()
                });
            }
        })
        .contains("already a preset"));
        // Routes.
        let local = b.local_key("send-1");
        assert!(check(&|c| c.routes.push(Route {
            input: 65,
            source: local.clone(),
            channel: 1
        }))
        .contains("Input 65 does not exist"));
        assert!(check(&|c| c.routes.push(Route {
            input: 1,
            source: "aes67-x".into(),
            channel: 1
        }))
        .contains("no source"));
        assert!(check(&|c| {
            for _ in 0..2 {
                c.routes.push(Route {
                    input: 3,
                    source: local.clone(),
                    channel: 1,
                });
            }
        })
        .contains("two routes"));
        let mut ok = b.clone();
        ok.routes.push(Route {
            input: 9,
            source: local.clone(),
            channel: 8,
        });
        ok.validate().unwrap();
        assert!(ok.local_send_by_key(&local).is_some());
        assert!(ok.local_send_by_key("ea-0000000000000000-send-1").is_none());
    }

    #[test]
    fn auto_dests_skip_retired_and_reuse_own_retired() {
        let ip = Ipv4Addr::new(10, 0, 0, 20);
        let mut c = Config::initial("h");
        c.retired_streams.push(RetiredStream {
            id: "old.1".into(),
            dest: "239.69.20.1".into(),
            port: 5004,
            retired_unix_ms: 1,
        });
        c.assign_auto_dests(ip).unwrap();
        assert_eq!(c.sends[0].streams[0].dest, "239.69.20.2");
        // A re-created part with the retired id takes its address back.
        c.sends[0].streams[0].id = "old.1".into();
        c.retired_streams[0].id = "old.1".into();
        c.sends[0].streams[0].dest.clear();
        c.sends[0].streams[0].port = 5006;
        let mut c2 = c.clone();
        c2.assign_auto_dests(ip).unwrap();
        assert_eq!(c2.sends[0].streams[0].dest, "239.69.20.1");
        assert_eq!(c2.sends[0].streams[0].port, 5004);
        assert!(c2.retired_streams.is_empty());
        // Avoid announced groups unless nothing else is left.
        let mut c3 = Config::initial("h");
        let avoid: HashSet<_> = [Ipv4Addr::new(239, 69, 20, 1)].into();
        c3.assign_auto_dests_avoiding(ip, &avoid).unwrap();
        assert_eq!(c3.sends[0].streams[0].dest, "239.69.20.2");
        let resolved = Config::initial("h").resolved_dests(ip);
        assert_eq!(resolved["send-1.1"], Ipv4Addr::new(239, 69, 20, 1));
    }

    #[test]
    fn load_save_create_replace() {
        let dir = std::env::temp_dir().join(format!("ea-cfg-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("sub").join("config.json");
        let (c1, outcome) = load_or_create(&path, "box").unwrap();
        assert_eq!(outcome, LoadOutcome::Created);
        assert!(path.exists());
        let (c2, outcome) = load_or_create(&path, "other").unwrap();
        assert_eq!(outcome, LoadOutcome::Loaded { warnings: vec![] });
        assert_eq!(c1, c2);
        // Unknown fields are ignored with a warning; a missing node id is
        // generated and saved.
        let mut v = serde_json::to_value(&c2).unwrap();
        v["extra"] = serde_json::json!(1);
        v.as_object_mut().unwrap().remove("node_id");
        fs::write(&path, v.to_string()).unwrap();
        let (c3, outcome) = load_or_create(&path, "x").unwrap();
        let LoadOutcome::Loaded { warnings } = outcome else {
            panic!()
        };
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(valid_node_id(&c3.node_id));
        let (c4, _) = load_or_create(&path, "x").unwrap();
        assert_eq!(c4.node_id, c3.node_id, "generated id was saved");
        for bad in [
            "{ broken",
            "",
            "{\"version\": 2, \"rx_latency_ms\": 0}",
            "[1]",
        ] {
            fs::write(&path, bad).unwrap();
            let (c5, outcome) = load_or_create(&path, "x").unwrap();
            let LoadOutcome::Replaced { error, moved_to } = outcome else {
                panic!("not replaced: {bad:?}");
            };
            assert!(!error.is_empty());
            assert!(moved_to.to_string_lossy().contains(".bad-"));
            assert_eq!(fs::read_to_string(&moved_to).unwrap(), bad);
            assert_eq!(c5.sends[0].id, "send-1");
            fs::remove_file(&moved_to).unwrap();
        }
        let names: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1, "{names:?}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn normalize_removes_empty_names() {
        let mut c = base();
        c.channel_names.outputs.insert("1".into(), " Kick ".into());
        c.channel_names.outputs.insert("2".into(), "  ".into());
        c.host_labels.insert("ip-1".into(), "".into());
        c.normalize();
        assert_eq!(c.channel_names.output(1), Some("Kick"));
        assert_eq!(c.channel_names.output(2), None);
        assert!(c.host_labels.is_empty());
    }

    #[test]
    fn hostname_is_short() {
        let h = hostname();
        assert!(!h.is_empty());
        assert!(!h.contains('.'));
        assert_eq!(default_device_name("foh-mac.local"), "foh-mac");
        assert_eq!(default_device_name(""), "EtherAudio");
        assert_eq!(default_device_name("a\u{1b}b"), "a b");
    }
}
