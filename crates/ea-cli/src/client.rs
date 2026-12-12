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
        self.call(method, path, body).map_err(|e| e.message)
    }

    /// Like [`Client::request`] but keeps the HTTP status and error body
    /// (409 `confirm`/`conflicts`, 423 lock).
    pub fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, CallError> {
        self.call_inner(method, path, body)
            .map_err(|(status, body, message)| CallError {
                status,
                body,
                message,
            })
    }

    fn call_inner(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, (u16, Value, String)> {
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
                    .map_err(|e| (0, Value::Null, format!("reading response from {url}: {e}")))?;
                if text.trim().is_empty() {
                    return Ok(Value::Null);
                }
                serde_json::from_str(&text)
                    .map_err(|e| (0, Value::Null, format!("bad JSON from {url}: {e}")))
            }
            Err(ureq::Error::Status(code, resp)) => {
                let text = resp.into_string().unwrap_or_default();
                let body = serde_json::from_str(&text).unwrap_or(Value::Null);
                Err((code, body, error_message(code, &text)))
            }
            Err(ureq::Error::Transport(t)) => Err((
                0,
                Value::Null,
                format!(
                    "cannot reach the engine at {}: {t} (is etheraudiod running?)",
                    self.base
                ),
            )),
        }
    }

    pub fn get(&self, path: &str) -> Result<Value, String> {
        self.request("GET", path, None)
    }
}

/// An API error with its HTTP status (0 = no HTTP response) and body.
#[derive(Clone, Debug)]
pub struct CallError {
    pub status: u16,
    pub body: Value,
    pub message: String,
}

/// `s` safe to print to a terminal: control characters (C0, DEL, C1,
/// which start escape sequences) and Unicode bidirectional overrides
/// (which visually reorder text) become `?`. Server-supplied strings can
/// come from the network (SAP stream names) and are always printed through
/// this.
pub fn printable(s: &str) -> String {
    s.chars()
        .map(|c| {
            let bidi = matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
            if c.is_control() || bidi {
                '?'
            } else {
                c
            }
        })
        .collect()
}

/// Formats an HTTP error, using the API's `{ "error": ... }` body if any.
pub fn error_message(code: u16, body: &str) -> String {
    match serde_json::from_str::<Value>(body) {
        Ok(v) if v["error"].is_string() => {
            format!(
                "{} (HTTP {code})",
                printable(v["error"].as_str().unwrap_or(""))
            )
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
        assert_eq!(
            error_message(400, r#"{"error":"bad \u001b[2Jname"}"#),
            "bad ?[2Jname (HTTP 400)"
        );
    }

    #[test]
    fn printable_strips_terminal_controls() {
        assert_eq!(printable("Stage L/R"), "Stage L/R");
        assert_eq!(printable("Chör 1-8 \u{1F3B5}"), "Chör 1-8 \u{1F3B5}");
        assert_eq!(
            printable("a\x1b]52;c;QQ==\x07b\x1b[1Ac\u{9b}2Kd\u{7f}\n\r\t"),
            "a?]52;c;QQ==?b?[1Ac?2Kd????"
        );
        assert_eq!(printable("x\u{202E}gnp.exe\u{2066}y"), "x?gnp.exe?y");
    }

    #[test]
    fn unreachable_engine() {
        // Port 9 (discard) on loopback is essentially never listening.
        let c = Client::new("http://127.0.0.1:9");
        let e = c.get("status").unwrap_err();
        assert!(e.contains("cannot reach the engine"), "{e}");
    }
}
