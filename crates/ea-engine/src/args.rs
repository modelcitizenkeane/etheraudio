// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Command-line arguments (SPEC 7):
//! `etheraudiod [--config PATH] [--interface NAME] [--api-bind ADDR]
//! [--shm-name NAME] [--no-ptp] [--log-level LEVEL] [--version]`.

use std::net::SocketAddr;
use std::path::PathBuf;

/// Parsed arguments.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Args {
    pub config: Option<PathBuf>,
    pub interface: Option<String>,
    pub api_bind: Option<SocketAddr>,
    pub shm_name: Option<String>,
    pub no_ptp: bool,
    pub log_level: Option<String>,
    pub version: bool,
    pub help: bool,
}

/// Usage text.
pub const USAGE: &str = "\
usage: etheraudiod [--config PATH] [--interface NAME] [--api-bind ADDR]
                   [--shm-name NAME] [--no-ptp] [--log-level LEVEL] [--version]

  --config PATH      config file (created with defaults if missing)
  --interface NAME   network interface (overrides the config file)
  --api-bind ADDR    HTTP API address, e.g. 127.0.0.1:47800 (overrides config)
  --shm-name NAME    POSIX shared memory name (default /etheraudio-v2 on Linux;
                     on macOS this selects POSIX shm instead of the Mach service)
  --no-ptp           do not run PTP; use the free-running local clock
  --log-level LEVEL  error | warn | info | debug | trace (default info)
  --version          print the version and exit
";

/// Parses arguments (without the program name). Accepts `--opt value` and
/// `--opt=value`.
pub fn parse<I: IntoIterator<Item = String>>(it: I) -> Result<Args, String> {
    let mut a = Args::default();
    let mut it = it.into_iter();
    while let Some(arg) = it.next() {
        let (key, inline) = match arg.split_once('=') {
            Some((k, v)) if k.starts_with("--") => (k.to_owned(), Some(v.to_owned())),
            _ => (arg.clone(), None),
        };
        let mut value = |name: &str| -> Result<String, String> {
            match inline.clone() {
                Some(v) => Ok(v),
                None => it.next().ok_or_else(|| format!("{name} needs a value")),
            }
        };
        match key.as_str() {
            "--config" => a.config = Some(PathBuf::from(value("--config")?)),
            "--interface" => a.interface = Some(value("--interface")?),
            "--api-bind" => {
                let v = value("--api-bind")?;
                let addr = crate::config::parse_api_bind(&v)?;
                a.api_bind = Some(addr);
            }
            "--shm-name" => a.shm_name = Some(value("--shm-name")?),
            "--log-level" => {
                let v = value("--log-level")?.to_ascii_lowercase();
                if !matches!(
                    v.as_str(),
                    "off" | "error" | "warn" | "info" | "debug" | "trace"
                ) {
                    return Err(format!("unknown log level {v:?}"));
                }
                a.log_level = Some(v);
            }
            "--no-ptp" if inline.is_none() => a.no_ptp = true,
            "--version" | "-V" if inline.is_none() => a.version = true,
            "--help" | "-h" if inline.is_none() => a.help = true,
            _ => return Err(format!("unknown argument {arg:?}")),
        }
    }
    Ok(a)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(v: &[&str]) -> Result<Args, String> {
        parse(v.iter().map(|s| s.to_string()))
    }

    #[test]
    fn parses_all_options() {
        let a = p(&[
            "--config",
            "/tmp/c.json",
            "--interface=lo",
            "--api-bind",
            "127.0.0.1:5000",
            "--shm-name",
            "/x",
            "--no-ptp",
            "--log-level",
            "DEBUG",
        ])
        .unwrap();
        assert_eq!(a.config, Some(PathBuf::from("/tmp/c.json")));
        assert_eq!(a.interface.as_deref(), Some("lo"));
        assert_eq!(a.api_bind, Some("127.0.0.1:5000".parse().unwrap()));
        assert_eq!(a.shm_name.as_deref(), Some("/x"));
        assert!(a.no_ptp);
        assert_eq!(a.log_level.as_deref(), Some("debug"));
        assert!(p(&["--version"]).unwrap().version);
        assert_eq!(p(&[]).unwrap(), Args::default());
    }

    #[test]
    fn rejects_bad_input() {
        assert!(p(&["--config"]).unwrap_err().contains("needs a value"));
        assert!(p(&["--bogus"]).is_err());
        assert!(p(&["--api-bind", "0.0.0.0:1"]).is_err());
        assert!(p(&["--log-level", "loud"]).is_err());
        assert!(p(&["--no-ptp=1"]).is_err());
    }
}
