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
/// Longest stream name, in characters (not bytes).
pub const MAX_NAME_CHARS: usize = 128;
/// The only API listen address accepted in 0.0.1 (SPEC 7).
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
        let mut tx_dests = HashSet::new();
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
            if s.port == 0 {
                return Err(invalid(format!("{}: port must be 1..65535", s.id)));
            }
            if RESERVED_UDP_PORTS.contains(&s.port) {
                return Err(invalid(format!(
                    "{}: port {} is reserved for PTP/SAP",
                    s.id, s.port
                )));
            }
            if !s.dest.is_empty() {
                let ip = parse_dest(&s.dest).map_err(|e| invalid(format!("{}: {e}", s.id)))?;
                check_stream_addr(ip).map_err(|e| invalid(format!("{}: {e}", s.id)))?;
                if !tx_dests.insert((ip, s.port)) {
                    return Err(invalid(format!(
                        "{}: another tx stream already sends to {ip}:{}",
                        s.id, s.port
                    )));
                }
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
            if RESERVED_UDP_PORTS.contains(&sdp.port) {
                return Err(invalid(format!(
                    "{}: port {} is reserved for PTP/SAP",
                    s.id, sdp.port
                )));
            }
            if sdp.is_multicast() {
                check_stream_addr(sdp.dest_ip).map_err(|e| invalid(format!("{}: {e}", s.id)))?;
            }
            if !sdp.is_multicast() && s.enabled && !unicast_ports.insert(sdp.port) {
                return Err(invalid(format!(
                    "{}: another enabled unicast rx stream already uses port {}",
                    s.id, sdp.port
                )));
            }
        }
        Ok(())
    }

    /// Automatic multicast destinations (SPEC 7): every transmit stream
    /// with an empty `dest` gets `239.69.{ip_octet4}.{n}`, n being the
    /// lowest value in 1..=254 not used by any other transmit stream's
    /// destination (on any port), in list order. Concrete addresses are
    /// never changed, so deleting a stream never moves another one.
    /// Returns whether anything was filled in.
    pub fn assign_auto_dests(&mut self, interface_ip: Ipv4Addr) -> Result<bool, ConfigError> {
        self.assign_auto_dests_avoiding(interface_ip, &HashSet::new())
    }

    /// [`Config::assign_auto_dests`], also skipping the groups in `avoid`
    /// (the destinations other senders announce through SAP, on any port,
    /// SPEC 7): another host whose address has the same last octet would
    /// otherwise pick the same group. If only groups in `avoid` are left,
    /// the lowest of those is used (the status then warns about it).
    pub fn assign_auto_dests_avoiding(
        &mut self,
        interface_ip: Ipv4Addr,
        avoid: &HashSet<Ipv4Addr>,
    ) -> Result<bool, ConfigError> {
        let o4 = interface_ip.octets()[3];
        let mut used: HashSet<Ipv4Addr> = self
            .tx_streams
            .iter()
            .filter_map(|s| parse_dest(&s.dest).ok())
            .collect();
        let mut changed = false;
        for s in self
            .tx_streams
            .iter_mut()
            .filter(|s| s.dest.trim().is_empty())
        {
            let candidates = || (1..=254u8).map(|n| Ipv4Addr::new(239, 69, o4, n));
            let ip = candidates()
                .find(|ip| !used.contains(ip) && !avoid.contains(ip))
                .or_else(|| candidates().find(|ip| !used.contains(ip)))
                .ok_or_else(|| {
                    invalid(format!(
                        "{}: no free automatic multicast address 239.69.{o4}.1-254; set dest",
                        s.id
                    ))
                })?;
            used.insert(ip);
            s.dest = ip.to_string();
            changed = true;
        }
        Ok(changed)
    }

    /// The destination of every transmit stream, in list order. Streams
    /// whose `dest` is still empty (only while running on a loopback
    /// fallback interface, where nothing is saved) get the address
    /// [`Config::assign_auto_dests`] would give them.
    pub fn resolved_tx_dests(&self, interface_ip: Ipv4Addr) -> Vec<Ipv4Addr> {
        let mut c = self.clone();
        let _ = c.assign_auto_dests(interface_ip);
        c.tx_streams
            .iter()
            .map(|s| parse_dest(&s.dest).unwrap_or(Ipv4Addr::new(239, 69, 0, 0)))
            .collect()
    }

    /// Checks done only for changes made through the API: a transmit
    /// stream that is new, or whose name changed, must have a non-blank
    /// name (an empty SDP `s=` line makes Dante ignore the flow). Existing
    /// files with blank names still load.
    pub fn validate_changes(&self, old: &Config) -> Result<(), ConfigError> {
        for s in &self.tx_streams {
            let unchanged = old
                .tx_streams
                .iter()
                .any(|o| o.id == s.id && o.name == s.name);
            if !unchanged && s.name.trim().is_empty() {
                return Err(invalid(format!("{}: name must not be empty", s.id)));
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
    if name.chars().count() > MAX_NAME_CHARS || name.contains(['\r', '\n', '\0']) {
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
    let clean: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    clean.trim().chars().take(MAX_NAME_CHARS).collect()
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

/// Parses `api.bind`. Only 127.0.0.1 is accepted in 0.0.1 (SPEC 7): the
/// Host-header guard and the menu bar app only know that address.
pub fn parse_api_bind(s: &str) -> Result<SocketAddr, String> {
    let addr: SocketAddr = s
        .parse()
        .map_err(|_| format!("api.bind {s:?} is not ADDRESS:PORT"))?;
    match addr {
        SocketAddr::V4(v4) if *v4.ip() == API_BIND_IP => Ok(addr),
        _ => Err(format!(
            "api.bind {s} must be 127.0.0.1:PORT (no remote access in 0.0.1)"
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

/// How [`load_or_create`] obtained the config.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadOutcome {
    /// The file existed and was valid.
    Loaded,
    /// No file existed; the initial config was written.
    Created,
    /// The file could not be parsed or validated (the error message). It
    /// was renamed to the given path and the initial config was written in
    /// its place, so the engine (and its API) can still start.
    Replaced { error: String, moved_to: PathBuf },
}

/// Loads the config at `path`, creating it with [`Config::initial`] if it
/// does not exist. An existing file that cannot be parsed or validated is
/// renamed to `config.json.bad-<unix seconds>` (never deleted) and replaced
/// by the initial config: a daemon that exits on a bad file would restart
/// forever under launchd with its API down, so the UI could not fix it.
/// Only I/O errors (unreadable file, unwritable directory) are fatal.
pub fn load_or_create(path: &Path, hostname: &str) -> Result<(Config, LoadOutcome), ConfigError> {
    match fs::read_to_string(path) {
        Ok(text) => {
            let error = match Config::from_json(&text).and_then(|c| c.validate().map(|_| c)) {
                Ok(cfg) => return Ok((cfg, LoadOutcome::Loaded)),
                Err(e) => e.to_string(),
            };
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let mut moved_to = PathBuf::from(format!("{}.bad-{secs}", path.display()));
            let mut n = 1;
            while moved_to.exists() {
                moved_to = PathBuf::from(format!("{}.bad-{secs}-{n}", path.display()));
                n += 1;
            }
            fs::rename(path, &moved_to).map_err(|source| ConfigError::Io {
                op: "rename invalid config",
                path: path.display().to_string(),
                source,
            })?;
            let cfg = Config::initial(hostname);
            save_atomic(path, &cfg)?;
            Ok((cfg, LoadOutcome::Replaced { error, moved_to }))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let cfg = Config::initial(hostname);
            cfg.validate()?;
            save_atomic(path, &cfg)?;
            Ok((cfg, LoadOutcome::Created))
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
        let mut c = Config::initial("h");
        assert_eq!(c.resolved_tx_dests(ip), vec![Ipv4Addr::new(239, 69, 23, 1)]);
        // Resolving does not change the config; assigning does.
        assert_eq!(c.tx_streams[0].dest, "");
        assert!(c.assign_auto_dests(ip).unwrap());
        assert_eq!(c.tx_streams[0].dest, "239.69.23.1");
        assert!(!c.assign_auto_dests(ip).unwrap());
        assert_eq!(c.next_stream_id("tx"), "tx-2");
        assert_eq!(c.next_stream_id("rx"), "rx-1");
    }

    fn tx(id: &str, dest: &str) -> TxStreamConfig {
        TxStreamConfig {
            id: id.into(),
            name: id.into(),
            dest: dest.into(),
            ..TxStreamConfig::default()
        }
    }

    #[test]
    fn auto_dests_are_resolved_once_and_stay_stable() {
        // SPEC 7: the lowest unused 239.69.{o4}.n, saved in the config, so
        // deleting another stream never moves an address.
        let ip = Ipv4Addr::new(10, 0, 0, 23);
        let mut c = Config {
            tx_streams: vec![tx("tx-1", ""), tx("tx-2", "")],
            ..Config::default()
        };
        assert!(c.assign_auto_dests(ip).unwrap());
        assert_eq!(c.tx_streams[0].dest, "239.69.23.1");
        assert_eq!(c.tx_streams[1].dest, "239.69.23.2");
        c.validate().unwrap();
        // Delete tx-1: tx-2 keeps its address.
        c.tx_streams.remove(0);
        assert!(!c.assign_auto_dests(ip).unwrap());
        assert_eq!(c.tx_streams[0].dest, "239.69.23.2");
        assert_eq!(c.resolved_tx_dests(ip), vec![Ipv4Addr::new(239, 69, 23, 2)]);
        // A new automatic stream takes the lowest free value (the freed .1).
        c.tx_streams.push(tx("tx-3", ""));
        c.assign_auto_dests(ip).unwrap();
        assert_eq!(c.tx_streams[1].dest, "239.69.23.1");
        // Manual destinations are skipped by the automatic choice.
        let mut c = Config {
            tx_streams: vec![
                tx("a", "239.69.23.1"),
                tx("b", ""),
                tx("c", "239.69.23.3"),
                tx("d", ""),
            ],
            ..Config::default()
        };
        c.assign_auto_dests(ip).unwrap();
        let d: Vec<_> = c.tx_streams.iter().map(|s| s.dest.as_str()).collect();
        assert_eq!(
            d,
            ["239.69.23.1", "239.69.23.2", "239.69.23.3", "239.69.23.4"]
        );
        c.validate().unwrap();
        // Exhausted range: an error, never .255 or a duplicate.
        let mut c = Config {
            tx_streams: (1..=254)
                .map(|n| tx(&format!("s{n}"), &format!("239.69.23.{n}")))
                .collect(),
            ..Config::default()
        };
        c.tx_streams.push(tx("x", ""));
        assert!(c
            .assign_auto_dests(ip)
            .unwrap_err()
            .to_string()
            .contains("no free"));
    }

    /// R3-NET-2: groups other senders announce are skipped (on any port);
    /// only when nothing else is left is one of them used.
    #[test]
    fn auto_dests_skip_groups_announced_by_other_senders() {
        let ip = Ipv4Addr::new(169, 254, 10, 23);
        let avoid: HashSet<Ipv4Addr> =
            [Ipv4Addr::new(239, 69, 23, 1), Ipv4Addr::new(239, 69, 23, 3)]
                .into_iter()
                .collect();
        let mut c = Config {
            tx_streams: vec![tx("a", ""), tx("b", "")],
            ..Config::default()
        };
        assert!(c.assign_auto_dests_avoiding(ip, &avoid).unwrap());
        let d: Vec<_> = c.tx_streams.iter().map(|s| s.dest.as_str()).collect();
        assert_eq!(d, ["239.69.23.2", "239.69.23.4"]);
        // Concrete addresses stay, also when another sender appears on them.
        let avoid2: HashSet<Ipv4Addr> = [Ipv4Addr::new(239, 69, 23, 2)].into_iter().collect();
        assert!(!c.assign_auto_dests_avoiding(ip, &avoid2).unwrap());
        assert_eq!(c.tx_streams[0].dest, "239.69.23.2");
        // Everything else taken: the remote group is used rather than failing.
        let mut c = Config {
            tx_streams: (2..=254)
                .map(|n| tx(&format!("s{n}"), &format!("239.69.23.{n}")))
                .collect(),
            ..Config::default()
        };
        c.tx_streams.push(tx("x", ""));
        c.assign_auto_dests_avoiding(ip, &avoid).unwrap();
        assert_eq!(c.tx_streams.last().unwrap().dest, "239.69.23.1");
    }

    #[test]
    fn duplicate_and_reserved_destinations() {
        let mut c = Config {
            tx_streams: vec![tx("a", "239.69.23.2"), tx("b", "239.69.23.2")],
            ..Config::default()
        };
        assert!(c
            .validate()
            .unwrap_err()
            .to_string()
            .contains("already sends"));
        c.tx_streams[1].port = 5006;
        c.validate().unwrap();
        for bad in [
            "239.255.255.255",
            "224.2.127.254",
            "224.0.1.129",
            "224.0.0.251",
            "240.1.2.3",
        ] {
            c.tx_streams[1].dest = bad.into();
            assert!(c.validate().is_err(), "{bad} accepted");
        }
        c.tx_streams[1].dest = "239.69.23.9".into();
        for port in [319, 320, 9875] {
            c.tx_streams[1].port = port;
            assert!(c.validate().unwrap_err().to_string().contains("reserved"));
        }
        // Unicast destinations (including loopback, for local tests) are fine.
        c.tx_streams[1].port = 5004;
        c.tx_streams[1].dest = "127.0.0.1".into();
        c.validate().unwrap();
        // Receive streams on PTP/SAP ports or groups are rejected.
        let mut r = rx("r1", 1);
        r.sdp = SDP.replace("m=audio 5004", "m=audio 9875");
        c.rx_streams.push(r);
        assert!(c.validate().unwrap_err().to_string().contains("reserved"));
        c.rx_streams[0].sdp = SDP.replace("239.69.1.1/16", "239.255.255.255/16");
        assert!(c.validate().is_err());
    }

    #[test]
    fn names() {
        let mut c = Config::initial("h");
        c.tx_streams[0].name = "é".repeat(MAX_NAME_CHARS);
        c.validate().unwrap();
        c.tx_streams[0].name.push('é');
        assert!(c.validate().unwrap_err().to_string().contains("characters"));
        assert_eq!(
            name_from_sdp(&"é".repeat(200)).chars().count(),
            MAX_NAME_CHARS
        );
        assert_eq!(name_from_sdp("  a\tb\u{7}c "), "a b c");
        // Blank tx names are rejected for API changes, but load still works.
        let old = Config::initial("h");
        let mut c = old.clone();
        c.tx_streams[0].name = "  ".into();
        c.validate().unwrap();
        assert!(c
            .validate_changes(&old)
            .unwrap_err()
            .to_string()
            .contains("empty"));
        assert!(c.validate_changes(&c.clone()).is_ok());
    }

    #[test]
    fn api_bind_is_127_0_0_1_only() {
        assert!(parse_api_bind("127.0.0.1:47815").is_ok());
        assert!(parse_api_bind("127.0.0.2:47815").is_err());
        assert!(parse_api_bind("0.0.0.0:47800").is_err());
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = std::env::temp_dir().join(format!("ea-cfg-test-{}", std::process::id()));
        let path = dir.join("sub").join("config.json");
        let _ = fs::remove_dir_all(&dir);
        let (c, outcome) = load_or_create(&path, "box").unwrap();
        assert_eq!(outcome, LoadOutcome::Created);
        assert_eq!(c.tx_streams[0].name, "box 1-8");
        let (c2, outcome) = load_or_create(&path, "other").unwrap();
        assert_eq!(outcome, LoadOutcome::Loaded);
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
        // An invalid file is moved aside (never deleted) and replaced by
        // the defaults, so the engine and its API still start.
        for bad in ["{ broken", "", "{\"version\": 1, \"rx_latency_ms\": 0}"] {
            fs::write(&path, bad).unwrap();
            let (c5, outcome) = load_or_create(&path, "x").unwrap();
            let LoadOutcome::Replaced { error, moved_to } = outcome else {
                panic!("not replaced: {bad:?}");
            };
            assert!(!error.is_empty());
            assert_eq!(fs::read_to_string(&moved_to).unwrap(), bad);
            assert_eq!(c5, Config::initial("x"));
            let (c6, outcome) = load_or_create(&path, "y").unwrap();
            assert_eq!(outcome, LoadOutcome::Loaded);
            assert_eq!(c6, c5);
            fs::remove_file(&moved_to).unwrap();
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn hostname_is_short() {
        let h = hostname();
        assert!(!h.is_empty());
        assert!(!h.contains('.'));
    }
}
