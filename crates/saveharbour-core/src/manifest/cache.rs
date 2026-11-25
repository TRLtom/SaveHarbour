//! Last-known-good manifest on disk, with acceptance checks (§8).

use super::{Manifest, manifest_url};
use crate::error::{Error, IoExt, Result};
use crate::fsx::Fsx;
use crate::seam::Site;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::PathBuf;
use time::OffsetDateTime;

const MAX_AGE_SECS: i64 = 7 * 24 * 3600;

/// Result of a conditional GET.
#[derive(Debug)]
pub enum FetchOutcome {
    /// 304.
    NotModified,
    /// New content.
    Body {
        /// Document bytes.
        bytes: Vec<u8>,
        /// ETag, if any.
        etag: Option<String>,
    },
}

/// Transport for the manifest. Tests use a fake; production uses HTTPS.
pub trait Fetcher {
    /// GET `url`, conditional on `etag`.
    fn fetch(&self, url: &str, etag: Option<&str>) -> Result<FetchOutcome>;
}

/// Sidecar describing the cached document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheMeta {
    /// Upstream revision requested.
    pub rev: String,
    /// `sha256:…` of the document; recorded in every snapshot.
    pub sha256: String,
    /// Number of entries, for the shrink check.
    pub entries: usize,
    /// ETag for conditional requests.
    pub etag: Option<String>,
    /// Unix seconds of the last successful check.
    pub checked_at: i64,
}

/// What [`ManifestCache::refresh`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum RefreshResult {
    /// Cache is recent and at the requested revision.
    Fresh,
    /// Server confirmed the cached copy.
    NotModified,
    /// A new manifest was accepted.
    Updated,
}

/// On-disk cache in one directory.
#[derive(Clone)]
pub struct ManifestCache {
    dir: PathBuf,
    fsx: Fsx,
}

impl ManifestCache {
    /// Cache rooted at `dir` (created on first refresh).
    pub fn new(dir: impl Into<PathBuf>, fsx: Fsx) -> Self {
        Self { dir: dir.into(), fsx }
    }

    fn doc_path(&self, sha: &str) -> PathBuf {
        self.dir.join(format!("{}.yaml", sha.trim_start_matches("sha256:")))
    }

    fn meta_path(&self) -> PathBuf {
        self.dir.join("current.json")
    }

    /// Metadata of the current manifest, if any.
    pub fn meta(&self) -> Result<Option<CacheMeta>> {
        let path = self.meta_path();
        match fs::read(&path) {
            Ok(b) => {
                serde_json::from_slice(&b).map(Some).map_err(|e| Error::parse("manifest cache", e))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).at(&path),
        }
    }

    /// Load the cached manifest, verifying its hash. Works offline.
    pub fn load(&self) -> Result<Option<(Manifest, CacheMeta)>> {
        let Some(meta) = self.meta()? else { return Ok(None) };
        let path = self.doc_path(&meta.sha256);
        let bytes = fs::read(&path).at(&path)?;
        if sha256(&bytes) != meta.sha256 {
            return Err(Error::Integrity("cached manifest does not match its hash".into()));
        }
        Ok(Some((Manifest::parse(&utf8(bytes)?)?, meta)))
    }

    /// Bring the cache to `rev`. At most weekly unless `force`d or the pinned
    /// revision changed. A bad document is rejected and the old one kept.
    pub fn refresh(
        &self,
        fetcher: &dyn Fetcher,
        rev: &str,
        now: OffsetDateTime,
        force: bool,
    ) -> Result<RefreshResult> {
        if rev.is_empty() || !rev.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
        {
            return Err(Error::Invalid(format!("manifest revision {rev:?}")));
        }
        // An unreadable cache is treated as absent so that it can heal.
        let old = self.load().ok().flatten().map(|(_, meta)| meta);
        let same_rev = old.as_ref().filter(|m| m.rev == rev);
        if let Some(m) = same_rev
            && !force
            && (0..MAX_AGE_SECS).contains(&(now.unix_timestamp() - m.checked_at))
        {
            return Ok(RefreshResult::Fresh);
        }
        let etag = same_rev.and_then(|m| m.etag.as_deref());
        match fetcher.fetch(&manifest_url(rev), etag)? {
            FetchOutcome::NotModified => {
                let mut meta = same_rev.cloned().ok_or_else(|| {
                    Error::Integrity("server says not modified but nothing is cached".into())
                })?;
                meta.checked_at = now.unix_timestamp();
                self.write_meta(&meta)?;
                Ok(RefreshResult::NotModified)
            }
            FetchOutcome::Body { bytes, etag } => {
                let hash = sha256(&bytes);
                let text = utf8(bytes)?;
                let parsed = Manifest::parse(&text)?;
                let floor = old.as_ref().map_or(1, |m| m.entries * 95 / 100);
                if parsed.len() < floor {
                    return Err(Error::Integrity(format!(
                        "new manifest has {} entries, expected at least {floor}; keeping the old one",
                        parsed.len()
                    )));
                }
                // Document first, pointer second: a crash leaves the old pair valid.
                self.fsx.write_bytes(Site::Cache, &self.doc_path(&hash), text.as_bytes())?;
                self.write_meta(&CacheMeta {
                    rev: rev.to_owned(),
                    sha256: hash.clone(),
                    entries: parsed.len(),
                    etag,
                    checked_at: now.unix_timestamp(),
                })?;
                if let Some(o) = old.filter(|o| o.sha256 != hash) {
                    let _ = self.fsx.remove_file(Site::Cache, &self.doc_path(&o.sha256));
                }
                Ok(RefreshResult::Updated)
            }
        }
    }

    fn write_meta(&self, meta: &CacheMeta) -> Result<()> {
        let bytes =
            serde_json::to_vec_pretty(meta).map_err(|e| Error::parse("manifest cache", e))?;
        self.fsx.write_bytes(Site::Cache, &self.meta_path(), &bytes)
    }
}

/// `sha256:<hex>` of a document.
pub(crate) fn sha256(bytes: &[u8]) -> String {
    let hex: String = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
    format!("sha256:{hex}")
}

fn utf8(bytes: Vec<u8>) -> Result<String> {
    String::from_utf8(bytes).map_err(|e| Error::parse("manifest", e))
}
