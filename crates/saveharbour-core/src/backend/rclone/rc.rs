//! Client for rclone's rc API: HTTP on localhost.

use crate::error::{Error, Result};
use crate::secret::Secret;
use base64::Engine as _;
use serde_json::Value;
use std::fmt::Write as _;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::time::Duration;
use ureq::http::Response;
use ureq::{Agent, Body};

/// Listings of a big store are some tens of MB.
const MAX_REPLY: u64 = 256 * 1024 * 1024;

/// A running rclone and how to talk to it.
pub struct Endpoint {
    addr: SocketAddrV4,
    auth: Secret<String>,
    agent: Agent,
}

pub(super) enum RcError {
    /// rclone did not answer properly.
    Transport(String),
    /// rclone answered with an error.
    Status { status: u16, msg: String },
    /// A download could not be written.
    Sink(Error),
}

type RcResult<T> = std::result::Result<T, RcError>;

impl Endpoint {
    /// rclone on a local port. Never another host, so the token and the data
    /// cannot leave the machine.
    pub fn new(port: u16, user: &Secret<String>, pass: &Secret<String>) -> Self {
        let pair = format!("{}:{}", user.expose(), pass.expose());
        let auth = format!("Basic {}", base64::prelude::BASE64_STANDARD.encode(pair));
        let agent = Agent::config_builder()
            // ureq takes proxies from the environment; none may see this.
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(5)))
            .build()
            .into();
        Self { addr: SocketAddrV4::new(Ipv4Addr::LOCALHOST, port), auth: auth.into(), agent }
    }

    pub(super) fn healthy(&self) -> bool {
        self.call("rc/noopauth", &serde_json::json!({}), Duration::from_secs(5)).is_ok()
    }

    pub(super) fn call(&self, path: &str, params: &Value, limit: Duration) -> RcResult<Value> {
        let url = format!("http://{}/{path}", self.addr);
        self.post(&url, "application/json", params.to_string().as_bytes(), limit)
    }

    /// `operations/uploadfile`, one file.
    pub(super) fn upload(
        &self,
        fs: &str,
        dir: &str,
        name: &str,
        bytes: &[u8],
        limit: Duration,
    ) -> RcResult<Value> {
        // Random enough never to occur in the content.
        let boundary = format!("saveharbour{}", uuid::Uuid::new_v4().simple());
        let mut body = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file0\"; \
             filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .into_bytes();
        body.extend_from_slice(bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let url = format!(
            "http://{}/operations/uploadfile?fs={}&remote={}",
            self.addr,
            encode(fs),
            encode(dir)
        );
        self.post(&url, &format!("multipart/form-data; boundary={boundary}"), &body, limit)
    }

    /// Download an object (`--rc-serve`).
    pub(super) fn get(
        &self,
        fs: &str,
        path: &str,
        out: &mut dyn Write,
        limit: Duration,
    ) -> RcResult<u64> {
        let url = format!("http://{}/{}/{path}", self.addr, encode(&format!("[{fs}]")));
        let resp = self
            .agent
            .get(&url)
            .header("Authorization", self.auth.expose())
            // As it is, so that its length can be checked.
            .header("Accept-Encoding", "identity")
            .config()
            .timeout_global(Some(limit))
            .build()
            .call()
            .map_err(transport)?;
        if resp.status().as_u16() != 200 {
            return Err(failed(resp));
        }
        let length = resp.headers().get("content-length").and_then(|v| v.to_str().ok());
        let length: Option<u64> = length.and_then(|v| v.parse().ok());
        let mut reader = resp.into_body().into_reader();
        let (mut total, mut buf) = (0, vec![0; 128 * 1024]);
        loop {
            let n = match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(RcError::Transport(e.to_string())),
            };
            out.write_all(&buf[..n])
                .map_err(|source| RcError::Sink(Error::Io { path: "<download>".into(), source }))?;
            total += n as u64;
        }
        match length {
            Some(want) if want != total => {
                Err(RcError::Transport(format!("download ended at {total} of {want} bytes")))
            }
            _ => Ok(total),
        }
    }

    fn post(&self, url: &str, kind: &str, body: &[u8], limit: Duration) -> RcResult<Value> {
        let resp = self
            .agent
            .post(url)
            .header("Authorization", self.auth.expose())
            .header("Content-Type", kind)
            .config()
            .timeout_global(Some(limit))
            .build()
            .send(body)
            .map_err(transport)?;
        if resp.status().as_u16() != 200 {
            return Err(failed(resp));
        }
        let text = read(resp)?;
        serde_json::from_slice(&text).map_err(|_| RcError::Transport("reply is not JSON".into()))
    }
}

fn read(mut resp: Response<Body>) -> RcResult<Vec<u8>> {
    resp.body_mut().with_config().limit(MAX_REPLY).read_to_vec().map_err(transport)
}

/// Only the `error` of an error reply: its `input` repeats our parameters.
fn failed(resp: Response<Body>) -> RcError {
    let status = resp.status().as_u16();
    let text = read(resp).unwrap_or_default();
    let json: Option<Value> = serde_json::from_slice(&text).ok();
    let msg = match json.as_ref().and_then(|j| j["error"].as_str()) {
        Some(e) => e.to_owned(),
        None => format!("rclone answered {status}: {}", String::from_utf8_lossy(&text)),
    };
    RcError::Status { status, msg }
}

fn transport(e: ureq::Error) -> RcError {
    RcError::Transport(e.to_string())
}

/// Percent-encode everything but unreserved characters.
fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b.into());
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// 32 random bytes in hex.
pub(super) fn token() -> Result<Secret<String>> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes)
        .map_err(|e| Error::BackendUnavailable(format!("no random numbers: {e}")))?;
    Ok(Secret::new(bytes.iter().map(|b| format!("{b:02x}")).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_long_and_fresh() {
        let (a, b) = (token().unwrap(), token().unwrap());
        assert_eq!(a.expose().len(), 64);
        assert_ne!(a.expose(), b.expose());
        assert_eq!(encode("[a:b/c]"), "%5Ba%3Ab%2Fc%5D");
    }
}
