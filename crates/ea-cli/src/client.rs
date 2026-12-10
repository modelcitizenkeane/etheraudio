// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Minimal JSON client for the engine API (SPEC 7).

use std::time::Duration;

use serde_json::Value;

/// Default API base URL.
pub const DEFAULT_API: &str = "http://127.0.0.1:47800";

/// An API client bound to one base URL.
pub struct Client {
    base: String,
    agent: ureq::Agent,
}

impl Client {
    pub fn new(base: &str) -> Client {
        Client {
            base: base.trim_end_matches('/').to_owned(),
            agent: ureq::AgentBuilder::new()
                .timeout(Duration::from_secs(5))
                .build(),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}/api/v1/{}", self.base, path.trim_start_matches('/'))
    }

    /// Performs a request; returns the parsed JSON body (Null for 204) or a
    /// readable error message (the engine's `error` field when present).
    pub fn request(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
        let url = self.url(path);
        let req = self.agent.request(method, &url);
        let res = match body {
            Some(b) => req.send_json(b.clone()),
            None => req.call(),
        };
        match res {
            Ok(resp) => {
                if resp.status() == 204 {
                    return Ok(Value::Null);
                }
                let text = resp
                    .into_string()
                    .map_err(|e| format!("reading response from {url}: {e}"))?;
                if text.trim().is_empty() {
                    return Ok(Value::Null);
                }
                serde_json::from_str(&text).map_err(|e| format!("bad JSON from {url}: {e}"))
            }
            Err(ureq::Error::Status(code, resp)) => {
                let text = resp.into_string().unwrap_or_default();
                Err(error_message(code, &text))
            }
            Err(ureq::Error::Transport(t)) => Err(format!(
                "cannot reach the engine at {}: {t} (is etheraudiod running?)",
                self.base
            )),
        }
    }

    pub fn get(&self, path: &str) -> Result<Value, String> {
        self.request("GET", path, None)
    }
}

/// Formats an HTTP error, using the API's `{ "error": ... }` body if any.
pub fn error_message(code: u16, body: &str) -> String {
    match serde_json::from_str::<Value>(body) {
        Ok(v) if v["error"].is_string() => {
            format!("{} (HTTP {code})", v["error"].as_str().unwrap_or(""))
        }
        _ => format!("HTTP {code}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_building() {
        let c = Client::new("http://127.0.0.1:47800/");
        assert_eq!(c.url("status"), "http://127.0.0.1:47800/api/v1/status");
        assert_eq!(c.url("/tx/tx-1"), "http://127.0.0.1:47800/api/v1/tx/tx-1");
    }

    #[test]
    fn error_messages() {
        assert_eq!(
            error_message(400, r#"{"error":"bad channels"}"#),
            "bad channels (HTTP 400)"
        );
        assert_eq!(error_message(502, "<html>"), "HTTP 502");
    }

    #[test]
    fn unreachable_engine() {
        // Port 9 (discard) on loopback is essentially never listening.
        let c = Client::new("http://127.0.0.1:9");
        let e = c.get("status").unwrap_err();
        assert!(e.contains("cannot reach the engine"), "{e}");
    }
}
