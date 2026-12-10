// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Engine configuration file (SPEC 7): serde model, defaults, validation,
//! atomic save, default paths, hostname and automatic multicast
//! destinations.

use std::collections::HashSet;
use std::fs;
use std::io::{self, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};

use ea_core::l24::Encoding;
use ea_core::ptp::PtpMode;
use ea_core::sdp::SdpStream;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Config file format version.
pub const CONFIG_VERSION: u32 = 1;
/// Default API listen address.
pub const DEFAULT_API_BIND: &str = "127.0.0.1:47800";
/// Default RTP port for transmit streams.
pub const DEFAULT_RTP_PORT: u16 = 5004;
/// Maximum channels per transmit stream (SPEC 1/5).
pub const MAX_TX_CHANNELS: u32 = 8;
/// Device channel count (both directions).
pub const DEVICE_CHANNELS: u32 = 64;
/// Maximum number of transmit streams.
pub const MAX_TX_STREAMS: usize = 64;
/// Maximum number of receive streams.
pub const MAX_RX_STREAMS: usize = 64;
/// Accepted range for `rx_latency_ms`. The upper bound keeps every packet
/// well inside the clean half of the rec ring (16384 / 2 frames = 170 ms).
pub const RX_LATENCY_MS_MIN: f64 = 0.25;
/// See [`RX_LATENCY_MS_MIN`].
pub const RX_LATENCY_MS_MAX: f64 = 100.0;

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

fn invalid(msg: impl Into<String>) -> ConfigError {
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
}

impl Default for PtpSection {
    fn default() -> Self {
        PtpSection {
            mode: "auto".into(),
            domain: 0,
            priority1: 250,
            priority2: 250,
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

/// One transmit stream.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TxStreamConfig {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// 1-based first play ring channel.
    pub first_channel: u32,
    pub channels: u32,
    /// Destination IPv4 address; empty = automatic multicast address.
    pub dest: String,
    pub port: u16,
}

impl Default for TxStreamConfig {
    fn default() -> Self {
        TxStreamConfig {
            id: String::new(),
            name: String::new(),
            enabled: true,
            first_channel: 1,
            channels: MAX_TX_CHANNELS,
            dest: String::new(),
            port: DEFAULT_RTP_PORT,
        }
    }
}

/// One receive stream.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RxStreamConfig {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// 1-based first rec ring channel.
    pub first_channel: u32,
    /// SDP of the stream to receive.
    pub sdp: String,
}

impl Default for RxStreamConfig {
    fn default() -> Self {
        RxStreamConfig {
            id: String::new(),
            name: String::new(),
            enabled: true,
            first_channel: 1,
            sdp: String::new(),
        }
    }
}

/// The whole config file (SPEC 7).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub version: u32,
    pub device_name: String,
    /// Network interface name; empty = automatic selection.
    pub interface: String,
    pub rx_latency_ms: f64,
    pub ptp: PtpSection,
    pub api: ApiSection,
    pub tx_streams: Vec<TxStreamConfig>,
    pub rx_streams: Vec<RxStreamConfig>,
}

impl Default for Config {
    /// Defaults for every field, with no streams. Missing fields in a file
    /// or API body take these values.
    fn default() -> Self {
        Config {
            version: CONFIG_VERSION,
            device_name: "EtherAudio".into(),
            interface: String::new(),
            rx_latency_ms: 5.0,
            ptp: PtpSection::default(),
            api: ApiSection::default(),
            tx_streams: Vec::new(),
            rx_streams: Vec::new(),
        }
    }
}

impl Config {
    /// The config written when no file exists: defaults plus one 8-channel
    /// transmit stream named "{hostname} 1-8".
    pub fn initial(hostname: &str) -> Config {
        Config {
            tx_streams: vec![TxStreamConfig {
                id: "tx-1".into(),
                name: format!("{hostname} 1-8"),
                ..TxStreamConfig::default()
            }],
            ..Config::default()
        }
    }

    /// Parses JSON text; missing fields take defaults.
    pub fn from_json(text: &str) -> Result<Config, ConfigError> {
        serde_json::from_str(text).map_err(|e| ConfigError::Parse(e.to_string()))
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

    /// The API bind address (call after [`Config::validate`]).
    pub fn api_bind_addr(&self) -> Option<SocketAddr> {
        parse_api_bind(&self.api.bind).ok()
    }

    /// Receive latency in samples at 48 kHz (rounded).
    pub fn rx_latency_samples(&self) -> u64 {
        (self.rx_latency_ms * 48.0).round().max(1.0) as u64
    }

    /// Validates everything SPEC 7 requires: channel ranges inside 1..64,
    /// TX channels 1..8, unique ids, valid IPv4 addresses, ports 1..65535,
    /// parsable receive SDPs within the device channel range.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.version != CONFIG_VERSION {
            return Err(invalid(format!(
                "unsupported config version {} (expected {CONFIG_VERSION})",
                self.version
            )));
        }
        if self.device_name.trim().is_empty() || self.device_name.len() > 64 {
            return Err(invalid("device_name must be 1..64 characters"));
        }
        if self.interface.len() > 64 || self.interface.contains(char::is_whitespace) {
            return Err(invalid("interface must be an interface name or empty"));
        }
        if !self.rx_latency_ms.is_finite()
            || self.rx_latency_ms < RX_LATENCY_MS_MIN
            || self.rx_latency_ms > RX_LATENCY_MS_MAX
        {
            return Err(invalid(format!(
                "rx_latency_ms must be between {RX_LATENCY_MS_MIN} and {RX_LATENCY_MS_MAX}"
            )));
        }
        if PtpMode::parse(&self.ptp.mode).is_none() {
            return Err(invalid(format!(
                "ptp.mode must be follower, auto or leader (got {:?})",
                self.ptp.mode
            )));
        }
        if self.ptp.domain > 127 {
            return Err(invalid("ptp.domain must be 0..127"));
        }
        parse_api_bind(&self.api.bind).map_err(invalid)?;

        if self.tx_streams.len() > MAX_TX_STREAMS {
            return Err(invalid(format!("at most {MAX_TX_STREAMS} tx streams")));
        }
        if self.rx_streams.len() > MAX_RX_STREAMS {
            return Err(invalid(format!("at most {MAX_RX_STREAMS} rx streams")));
        }

        let mut ids = HashSet::new();
        for s in &self.tx_streams {
            validate_id(&s.id)?;
            if !ids.insert(s.id.as_str()) {
                return Err(invalid(format!("duplicate stream id {:?}", s.id)));
            }
            validate_name(&s.name, &s.id)?;
            if s.channels < 1 || s.channels > MAX_TX_CHANNELS {
                return Err(invalid(format!(
                    "{}: channels must be 1..{MAX_TX_CHANNELS}",
                    s.id
                )));
            }
            check_channel_range(&s.id, s.first_channel, s.channels)?;
            if !s.dest.is_empty() {
                parse_dest(&s.dest).map_err(|e| invalid(format!("{}: {e}", s.id)))?;
            }
            if s.port == 0 {
                return Err(invalid(format!("{}: port must be 1..65535", s.id)));
            }
        }

        let mut unicast_ports = HashSet::new();
        for s in &self.rx_streams {
            validate_id(&s.id)?;
            if !ids.insert(s.id.as_str()) {
                return Err(invalid(format!("duplicate stream id {:?}", s.id)));
            }
            validate_name(&s.name, &s.id)?;
            let sdp = parse_rx_sdp(&s.sdp).map_err(|e| invalid(format!("{}: {e}", s.id)))?;
            check_channel_range(&s.id, s.first_channel, sdp.channels as u32)?;
            if !sdp.is_multicast() && s.enabled && !unicast_ports.insert(sdp.port) {
                return Err(invalid(format!(
                    "{}: another enabled unicast rx stream already uses port {}",
                    s.id, sdp.port
                )));
            }
        }
        Ok(())
    }

    /// A stream id not used by any stream: `{prefix}-{n}` with the
    /// smallest n >= 1.
    pub fn next_stream_id(&self, prefix: &str) -> String {
        let used: HashSet<&str> = self
            .tx_streams
            .iter()
            .map(|s| s.id.as_str())
            .chain(self.rx_streams.iter().map(|s| s.id.as_str()))
            .collect();
        (1..)
            .map(|n| format!("{prefix}-{n}"))
            .find(|id| !used.contains(id.as_str()))
            .expect("unbounded iterator")
    }
}

fn validate_id(id: &str) -> Result<(), ConfigError> {
    let ok = !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.');
    if ok {
        Ok(())
    } else {
        Err(invalid(format!(
            "invalid stream id {id:?} (1..64 characters of A-Z a-z 0-9 - _ .)"
        )))
    }
}

fn validate_name(name: &str, id: &str) -> Result<(), ConfigError> {
    if name.len() > 128 || name.contains(['\r', '\n', '\0']) {
        return Err(invalid(format!(
            "{id}: name must be at most 128 characters on one line"
        )));
    }
    Ok(())
}

fn check_channel_range(id: &str, first: u32, count: u32) -> Result<(), ConfigError> {
    if !(1..=DEVICE_CHANNELS).contains(&first) {
        return Err(invalid(format!(
            "{id}: first_channel must be 1..{DEVICE_CHANNELS}"
        )));
    }
    if count < 1 || first + count - 1 > DEVICE_CHANNELS {
        return Err(invalid(format!(
            "{id}: channels {first}..{} are outside 1..{DEVICE_CHANNELS}",
            first as u64 + count as u64 - 1
        )));
    }
    Ok(())
}

/// Parses a transmit destination: a unicast or multicast IPv4 address
/// (not unspecified, broadcast or loopback-multicast nonsense).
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

/// Parses `api.bind`. Only loopback IPv4 addresses are accepted in 0.0.1.
pub fn parse_api_bind(s: &str) -> Result<SocketAddr, String> {
    let addr: SocketAddr = s
        .parse()
        .map_err(|_| format!("api.bind {s:?} is not ADDRESS:PORT"))?;
    match addr {
        SocketAddr::V4(v4) if v4.ip().is_loopback() => Ok(addr),
        _ => Err(format!(
            "api.bind {s} must be a 127.x.x.x address (no remote access in 0.0.1)"
        )),
    }
}

/// Parses and checks a receive SDP: L16/L24, 48 kHz, 1..64 channels,
/// packet time 125 µs .. 8 ms.
pub fn parse_rx_sdp(text: &str) -> Result<SdpStream, String> {
    if text.trim().is_empty() {
        return Err("sdp is empty".into());
    }
    let sdp = SdpStream::parse(text).map_err(|e| format!("bad SDP: {e}"))?;
    if sdp.sample_rate != 48_000 {
        return Err(format!(
            "sample rate {} Hz is not supported (48000 only)",
            sdp.sample_rate
        ));
    }
    if !matches!(sdp.encoding, Encoding::L16 | Encoding::L24) {
        return Err("encoding must be L16 or L24".into());
    }
    if sdp.channels < 1 || sdp.channels as u32 > DEVICE_CHANNELS {
        return Err(format!("{} channels not supported (1..64)", sdp.channels));
    }
    if sdp.port == 0 {
        return Err("SDP port is 0".into());
    }
    if sdp.dest_ip.is_unspecified() {
        return Err("SDP destination address is 0.0.0.0".into());
    }
    let frames = sdp.frames_per_packet();
    if !(6..=384).contains(&frames) {
        return Err(format!(
            "packet time of {frames} frames is not supported (125 µs .. 8 ms)"
        ));
    }
    Ok(sdp)
}

/// Automatic multicast destination for the transmit stream at position
/// `index` (0-based): `239.69.{ip_octet4}.{index+1}` (SPEC 7).
pub fn auto_dest(interface_ip: Ipv4Addr, index: usize) -> Ipv4Addr {
    let o = interface_ip.octets();
    Ipv4Addr::new(239, 69, o[3], (index as u32 + 1).min(255) as u8)
}

/// Resolved destination of a transmit stream.
pub fn resolve_dest(s: &TxStreamConfig, index: usize, interface_ip: Ipv4Addr) -> Ipv4Addr {
    if s.dest.is_empty() {
        auto_dest(interface_ip, index)
    } else {
        parse_dest(&s.dest).unwrap_or_else(|_| auto_dest(interface_ip, index))
    }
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

/// Loads the config at `path`, creating it with [`Config::initial`] if it
/// does not exist. Returns the config and whether it was created. An
/// existing but invalid file is an error (it is never overwritten).
pub fn load_or_create(path: &Path, hostname: &str) -> Result<(Config, bool), ConfigError> {
    match fs::read_to_string(path) {
        Ok(text) => {
            let cfg = Config::from_json(&text)?;
            cfg.validate()?;
            Ok((cfg, false))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let cfg = Config::initial(hostname);
            cfg.validate()?;
            save_atomic(path, &cfg)?;
            Ok((cfg, true))
        }
        Err(e) => Err(ConfigError::Io {
            op: "read",
            path: path.display().to_string(),
            source: e,
        }),
    }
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
        return "etheraudio".into();
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    let full = String::from_utf8_lossy(&buf[..end]).into_owned();
    let short = full.split('.').next().unwrap_or("").trim().to_owned();
    if short.is_empty() {
        "etheraudio".into()
    } else {
        short
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SDP: &str = "v=0\r\no=- 1 1 IN IP4 192.168.1.10\r\ns=Test\r\nc=IN IP4 239.69.1.1/16\r\nt=0 0\r\nm=audio 5004 RTP/AVP 98\r\na=rtpmap:98 L24/48000/8\r\na=ptime:1\r\n";

    fn rx(id: &str, first: u32) -> RxStreamConfig {
        RxStreamConfig {
            id: id.into(),
            name: "r".into(),
            enabled: true,
            first_channel: first,
            sdp: SDP.into(),
        }
    }

    #[test]
    fn initial_config_matches_spec() {
        let c = Config::initial("studio");
        c.validate().unwrap();
        let v: serde_json::Value = serde_json::from_str(&c.to_json_pretty()).unwrap();
        assert_eq!(v["version"], 1);
        assert_eq!(v["device_name"], "EtherAudio");
        assert_eq!(v["interface"], "");
        assert_eq!(v["rx_latency_ms"], 5.0);
        assert_eq!(v["ptp"]["mode"], "auto");
        assert_eq!(v["ptp"]["priority1"], 250);
        assert_eq!(v["api"]["bind"], "127.0.0.1:47800");
        assert_eq!(v["tx_streams"][0]["id"], "tx-1");
        assert_eq!(v["tx_streams"][0]["name"], "studio 1-8");
        assert_eq!(v["tx_streams"][0]["channels"], 8);
        assert_eq!(v["tx_streams"][0]["port"], 5004);
        assert_eq!(v["rx_streams"].as_array().unwrap().len(), 0);
        assert_eq!(c.rx_latency_samples(), 240);
    }

    #[test]
    fn missing_fields_take_defaults() {
        let c = Config::from_json(r#"{"tx_streams":[{"id":"a","name":"x"}]}"#).unwrap();
        assert_eq!(c.version, 1);
        assert_eq!(c.tx_streams[0].channels, 8);
        assert!(c.tx_streams[0].enabled);
        c.validate().unwrap();
        assert!(Config::from_json("{\"version\": \"x\"}").is_err());
    }

    #[test]
    fn validation_errors() {
        let base = Config::initial("h");
        let check = |f: &dyn Fn(&mut Config)| {
            let mut c = base.clone();
            f(&mut c);
            c.validate().unwrap_err().to_string()
        };
        assert!(check(&|c| c.tx_streams[0].channels = 9).contains("channels"));
        assert!(check(&|c| c.tx_streams[0].channels = 0).contains("channels"));
        assert!(check(&|c| c.tx_streams[0].first_channel = 0).contains("first_channel"));
        assert!(check(&|c| c.tx_streams[0].first_channel = 60).contains("outside"));
        assert!(check(&|c| c.tx_streams[0].dest = "1.2.3".into()).contains("IPv4"));
        assert!(check(&|c| c.tx_streams[0].dest = "0.0.0.0".into()).contains("usable"));
        assert!(check(&|c| c.tx_streams[0].port = 0).contains("port"));
        assert!(check(&|c| c.tx_streams[0].id = "a b".into()).contains("id"));
        assert!(check(&|c| c.tx_streams.push(c.tx_streams[0].clone())).contains("duplicate"));
        assert!(check(&|c| c.ptp.mode = "boss".into()).contains("ptp.mode"));
        assert!(check(&|c| c.ptp.domain = 200).contains("domain"));
        assert!(check(&|c| c.api.bind = "0.0.0.0:47800".into()).contains("127"));
        assert!(check(&|c| c.api.bind = "nope".into()).contains("api.bind"));
        assert!(check(&|c| c.rx_latency_ms = 0.0).contains("rx_latency_ms"));
        assert!(check(&|c| c.rx_latency_ms = f64::NAN).contains("rx_latency_ms"));
        assert!(check(&|c| c.version = 2).contains("version"));
        assert!(check(&|c| c.rx_streams.push(rx("tx-1", 1))).contains("duplicate"));
        assert!(check(&|c| c.rx_streams.push(rx("r1", 58))).contains("outside"));
        assert!(check(&|c| {
            let mut r = rx("r1", 1);
            r.sdp = "garbage".into();
            c.rx_streams.push(r)
        })
        .contains("SDP"));
        assert!(check(&|c| {
            let mut r = rx("r1", 1);
            r.sdp = SDP.replace("48000", "44100");
            c.rx_streams.push(r)
        })
        .contains("44100"));
        let mut ok = base.clone();
        ok.rx_streams.push(rx("r1", 57));
        ok.validate().unwrap();
    }

    #[test]
    fn unicast_rx_port_conflict() {
        let uni = SDP.replace("239.69.1.1/16", "10.0.0.5");
        let mut c = Config::initial("h");
        for id in ["a", "b"] {
            let mut r = rx(id, 1);
            r.sdp = uni.clone();
            c.rx_streams.push(r);
        }
        assert!(c.validate().unwrap_err().to_string().contains("port 5004"));
        c.rx_streams[1].enabled = false;
        c.validate().unwrap();
    }

    #[test]
    fn auto_dest_and_ids() {
        let ip = Ipv4Addr::new(192, 168, 1, 23);
        assert_eq!(auto_dest(ip, 0), Ipv4Addr::new(239, 69, 23, 1));
        assert_eq!(auto_dest(ip, 2), Ipv4Addr::new(239, 69, 23, 3));
        let mut s = TxStreamConfig::default();
        assert_eq!(resolve_dest(&s, 1, ip), Ipv4Addr::new(239, 69, 23, 2));
        s.dest = "10.1.2.3".into();
        assert_eq!(resolve_dest(&s, 1, ip), Ipv4Addr::new(10, 1, 2, 3));
        let c = Config::initial("h");
        assert_eq!(c.next_stream_id("tx"), "tx-2");
        assert_eq!(c.next_stream_id("rx"), "rx-1");
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = std::env::temp_dir().join(format!("ea-cfg-test-{}", std::process::id()));
        let path = dir.join("sub").join("config.json");
        let _ = fs::remove_dir_all(&dir);
        let (c, created) = load_or_create(&path, "box").unwrap();
        assert!(created);
        assert_eq!(c.tx_streams[0].name, "box 1-8");
        let (c2, created2) = load_or_create(&path, "other").unwrap();
        assert!(!created2);
        assert_eq!(c, c2);
        let mut c3 = c2.clone();
        c3.rx_latency_ms = 7.5;
        save_atomic(&path, &c3).unwrap();
        let (c4, _) = load_or_create(&path, "x").unwrap();
        assert_eq!(c4.rx_latency_ms, 7.5);
        // No temp files left behind.
        let names: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1);
        // An invalid file is reported, not overwritten.
        fs::write(&path, "{ broken").unwrap();
        assert!(load_or_create(&path, "x").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ broken");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn hostname_is_short() {
        let h = hostname();
        assert!(!h.is_empty());
        assert!(!h.contains('.'));
    }
}
