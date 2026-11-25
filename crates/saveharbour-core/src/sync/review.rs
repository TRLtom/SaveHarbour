//! What a user needs to see to choose between two versions. Read-only.

use super::Conflict;
use crate::engine::Engine;
use crate::error::Result;
use crate::model::{Hash, Snapshot, StoredPath};
use crate::skew::normalised;
use serde::Serialize;
use std::collections::BTreeMap;
use time::OffsetDateTime;

/// One version. The shape is the Decky panel's (`plugin/README.md`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReviewSide {
    /// Display name, if known here.
    pub device_name: Option<String>,
    /// Corrected for the device's clock.
    #[serde(with = "time::serde::rfc3339")]
    pub last_played: OffsetDateTime,
    /// Number of files.
    pub files: usize,
    /// Uncompressed size.
    pub bytes: u64,
    /// Files that differ from the common base, if there is one.
    pub changed_files: Option<usize>,
}

/// Both versions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Review {
    /// This device's.
    pub local: ReviewSide,
    /// The other device's.
    pub remote: ReviewSide,
}

/// Describe a pending conflict of `game`.
pub fn review(engine: &Engine, game: &str, conflict: &Conflict) -> Result<Review> {
    let store = engine.store();
    let base =
        store.head(game)?.and_then(|h| h.base_id).and_then(|id| store.snapshot(game, &id).ok());
    let side = |id: &str, device_name: Option<String>| -> Result<ReviewSide> {
        let s = store.snapshot(game, id)?;
        Ok(ReviewSide {
            device_name,
            last_played: normalised(&s),
            files: s.files.len(),
            bytes: s.total_size(),
            changed_files: base.as_ref().map(|b| changed(b, &s)),
        })
    };
    Ok(Review {
        local: side(&conflict.local, Some(engine.device_name().to_owned()))?,
        remote: side(&conflict.remote, None)?,
    })
}

fn changed(a: &Snapshot, b: &Snapshot) -> usize {
    let (a, b) = (files(a), files(b));
    let gone = a.keys().filter(|k| !b.contains_key(*k)).count();
    gone + b.iter().filter(|(k, v)| a.get(*k) != Some(*v)).count()
}

fn files(s: &Snapshot) -> BTreeMap<&StoredPath, Hash> {
    s.files.iter().map(|f| (&f.path, f.hash)).collect()
}
