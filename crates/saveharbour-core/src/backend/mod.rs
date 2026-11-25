//! Storage backends (§9): what sync needs from a place that holds a copy of the
//! store. The layout is that of the local store (§7), one object per file.

mod interrupt;
mod local;
mod policy;
#[cfg(feature = "remote")]
pub mod rclone;
mod upload;

pub use interrupt::{Interrupt, Interruptible, Unreachable};
pub use local::LocalBackend;
pub use policy::{Failure, MAX_DELAY, MIN_DELAY, RetryPolicy, RetryState};
pub use upload::{Upload, UploadReport};

use crate::error::{Error, IoExt, Result};
use std::fmt;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use time::OffsetDateTime;

/// Prefix of temporary remote objects. Never a valid [`Key`], never listed.
pub const REMOTE_TMP_PREFIX: &str = ".tmp-";

/// Name of an object: `/`-separated segments that are safe on every backend and
/// OS, e.g. `heads/hades-ii/d-1.json`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Key(String);

impl Key {
    /// Validate a key.
    pub fn new(key: impl Into<String>) -> Result<Self> {
        let key = key.into();
        if key.len() <= 512 && key.split('/').all(valid_segment) {
            Ok(Self(key))
        } else {
            Err(Error::Invalid(format!("object key {key:?}")))
        }
    }

    /// The key as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Folder, and name within it.
    #[cfg(feature = "remote")]
    pub(crate) fn split(&self) -> (&str, &str) {
        self.0.rsplit_once('/').unwrap_or(("", &self.0))
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// No hidden names, so no `.`, `..` or temp files either.
fn valid_segment(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('.')
        && !s.ends_with('.')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

/// Check a folder: empty (everything), or like a key.
pub(crate) fn check_prefix(prefix: &str) -> Result<()> {
    if prefix.is_empty() { Ok(()) } else { Key::new(prefix).map(drop) }
}

/// Content to upload.
#[derive(Debug, Clone, Copy)]
pub enum Body<'a> {
    /// Small objects: heads and manifests.
    Bytes(&'a [u8]),
    /// Blobs. Must not change during the upload.
    File(&'a Path),
}

impl<'a> Body<'a> {
    /// Open for reading.
    pub fn open(&self) -> Result<Box<dyn Read + 'a>> {
        match *self {
            Self::Bytes(b) => Ok(Box::new(b)),
            Self::File(p) => Ok(Box::new(File::open(p).at(p)?)),
        }
    }

    /// Size in bytes.
    pub fn size(&self) -> Result<u64> {
        match *self {
            Self::Bytes(b) => Ok(b.len() as u64),
            Self::File(p) => Ok(std::fs::metadata(p).at(p)?.len()),
        }
    }
}

/// What a backend knows about an object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectMeta {
    /// Name.
    pub key: Key,
    /// Size in bytes.
    pub size: u64,
    /// Modification time, if the backend reports one.
    pub modified: Option<OffsetDateTime>,
}

/// What a backend guarantees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    /// Replacing an object never makes it disappear for a moment. Without this,
    /// readers may briefly see no object (but never a partial one).
    pub atomic_replace: bool,
    /// `rename` is one operation on the server, not copy and delete.
    pub server_side_move: bool,
}

/// Result of [`StorageBackend::probe`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Probe {
    /// Guarantees.
    pub capabilities: Capabilities,
    /// The backend's clock at the time of the probe, to the second. `None` if
    /// the backend does not say.
    pub server_time: Option<OffsetDateTime>,
}

/// A place that holds objects.
///
/// All operations block and are safe to repeat. Errors that callers have to
/// tell apart: [`Error::CredentialsRejected`], [`Error::QuotaExceeded`],
/// [`Error::BackendUnavailable`], and [`Error::NotFound`] from `get` and
/// `rename`.
pub trait StorageBackend: Send + Sync {
    /// Create or replace an object. After an error the object is as before, or
    /// complete: other readers never see part of it.
    fn put(&self, key: &Key, body: Body<'_>) -> Result<()>;
    /// Write an object's content to `out`, returning its size. After an error
    /// `out` may hold part of it.
    fn get(&self, key: &Key, out: &mut dyn Write) -> Result<u64>;
    /// Look at an object; `None` if there is none.
    fn stat(&self, key: &Key) -> Result<Option<ObjectMeta>>;
    /// Every object in the folder `prefix` (empty: all) and below, sorted by
    /// key. `heads/a` does not match `heads/ab`. An unreachable backend is an
    /// error, never an empty list.
    fn list(&self, prefix: &str) -> Result<Vec<ObjectMeta>>;
    /// Remove an object; a missing one is not an error.
    fn delete(&self, key: &Key) -> Result<()>;
    /// Move an object, replacing `to`.
    fn rename(&self, from: &Key, to: &Key) -> Result<()>;
    /// Prove that the backend can be written to, and ask for its clock.
    fn probe(&self) -> Result<Probe>;
}
