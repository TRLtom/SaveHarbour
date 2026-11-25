use super::{StoredPath, valid_id};
use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use std::fmt;
use time::OffsetDateTime;

/// BLAKE3 of uncompressed content, written as `b3:<hex>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Hash([u8; 32]);

impl Hash {
    /// Hash of a byte slice.
    pub fn of(bytes: &[u8]) -> Self {
        Self(*blake3::hash(bytes).as_bytes())
    }

    /// Lowercase hex without the `b3:` prefix.
    pub fn hex(&self) -> String {
        blake3::Hash::from_bytes(self.0).to_hex().to_string()
    }

    /// Parse lowercase hex.
    pub fn from_hex(hex: &str) -> Result<Self> {
        let lower = !hex.bytes().any(|b| b.is_ascii_uppercase());
        match blake3::Hash::from_hex(hex) {
            Ok(h) if lower => Ok(Self(*h.as_bytes())),
            _ => Err(Error::Invalid(format!("hash {hex:?}"))),
        }
    }
}

impl From<blake3::Hash> for Hash {
    fn from(h: blake3::Hash) -> Self {
        Self(*h.as_bytes())
    }
}

impl fmt::Display for Hash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "b3:{}", self.hex())
    }
}

impl From<Hash> for String {
    fn from(h: Hash) -> String {
        h.to_string()
    }
}

impl TryFrom<String> for Hash {
    type Error = Error;
    fn try_from(s: String) -> Result<Self> {
        Self::from_hex(s.strip_prefix("b3:").unwrap_or_default())
    }
}

/// Why a snapshot was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[allow(missing_docs)]
pub enum Trigger {
    Exit,
    Manual,
    PreRestore,
    ConflictLoser,
    Pull,
}

/// One file in a snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    /// Portable path.
    pub path: StoredPath,
    /// Content hash.
    pub hash: Hash,
    /// Uncompressed size.
    pub size: u64,
    /// Modification time.
    #[serde(with = "time::serde::rfc3339")]
    pub mtime: OffsetDateTime,
    /// Unix permission bits; absent on Windows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u32>,
}

/// Immutable snapshot manifest (§7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    /// Always [`Snapshot::SCHEMA`].
    pub schema: u32,
    /// ULID.
    pub id: String,
    /// Game.
    pub game_id: String,
    /// Creating device.
    pub device_id: String,
    /// Previous head on that device.
    pub parent: Option<String>,
    /// Creation time on that device.
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    /// Clock skew at creation.
    pub skew_ms: i64,
    /// Why it was taken.
    pub trigger: Trigger,
    /// E.g. `pinned`.
    pub tags: Vec<String>,
    /// Engine version.
    pub engine: String,
    /// Manifest used for discovery.
    pub manifest_rev: Option<String>,
    /// Files, sorted by path.
    pub files: Vec<FileEntry>,
    /// Patterns in force when captured. Restore only removes files that these
    /// patterns cover, so paths added later are never deleted by an old snapshot.
    #[serde(default)]
    pub patterns: Vec<String>,
}

impl Snapshot {
    /// Current schema version.
    pub const SCHEMA: u32 = 1;

    /// Total uncompressed bytes.
    pub fn total_size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    /// Whether the saves are the same: paths and content, not times and modes.
    pub fn same_files(&self, other: &Self) -> bool {
        same_files(&self.files, &other.files)
    }

    /// Structural checks after loading from a store that may be shared.
    pub fn validate(&self, game_id: &str, id: &str) -> Result<()> {
        let mut paths: Vec<_> = self.files.iter().map(|f| &f.path).collect();
        paths.sort();
        paths.dedup();
        let ok = self.schema == Self::SCHEMA
            && self.id == id
            && self.game_id == game_id
            && valid_id(id)
            && valid_id(game_id)
            && paths.len() == self.files.len();
        match ok {
            true => Ok(()),
            false => Err(Error::Integrity(format!("snapshot {game_id}/{id} is malformed"))),
        }
    }
}

/// [`Snapshot::same_files`] for bare file lists.
pub(crate) fn same_files(a: &[FileEntry], b: &[FileEntry]) -> bool {
    let key = |f: &FileEntry| (f.path.clone(), f.hash);
    let (mut a, mut b): (Vec<_>, Vec<_>) =
        (a.iter().map(key).collect(), b.iter().map(key).collect());
    a.sort();
    b.sort();
    a == b
}

/// A device's current position for one game.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Head {
    /// Current snapshot.
    pub snapshot_id: String,
    /// Last snapshot restored or pulled.
    pub base_id: Option<String>,
    /// Time of change.
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}
