//! HTTPS transport. The only code that reaches the
//! internet itself; remote storage goes through rclone (`backend/rclone`).

use super::{FetchOutcome, Fetcher};
use crate::error::{Error, Result};
use std::time::Duration;

const MAX_BYTES: u64 = 128 * 1024 * 1024;

/// Fetches over HTTPS with a hard timeout and size cap.
#[derive(Debug, Default)]
pub struct HttpFetcher;

impl Fetcher for HttpFetcher {
    fn fetch(&self, url: &str, etag: Option<&str>) -> Result<FetchOutcome> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(60)))
            .https_only(true)
            .build()
            .into();
        let mut req = agent.get(url).header("User-Agent", "saveharbour");
        if let Some(tag) = etag {
            req = req.header("If-None-Match", tag);
        }
        let mut resp = req.call().map_err(net)?;
        if resp.status().as_u16() == 304 {
            return Ok(FetchOutcome::NotModified);
        }
        let etag = resp.headers().get("etag").and_then(|v| v.to_str().ok()).map(str::to_owned);
        let bytes = resp.body_mut().with_config().limit(MAX_BYTES).read_to_vec().map_err(net)?;
        Ok(FetchOutcome::Body { bytes, etag })
    }
}

fn net(e: ureq::Error) -> Error {
    Error::Offline(format!("manifest download: {e}"))
}
