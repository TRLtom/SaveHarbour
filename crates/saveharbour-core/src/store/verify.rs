//! Detect missing or corrupt blobs and which snapshots they affect (FR-8).

use super::{BadSnapshot, Store};
use crate::error::{Error, Result};
use crate::model::Hash;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// One damaged blob.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BlobProblem {
    /// Blob hash.
    pub hash: String,
    /// What is wrong.
    pub reason: String,
    /// Affected snapshots, as `game/id`.
    pub snapshots: Vec<String>,
}

/// Result of [`Store::verify`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct VerifyReport {
    /// Blobs checked.
    pub blobs_checked: usize,
    /// Snapshots checked.
    pub snapshots_checked: usize,
    /// Damaged or missing blobs.
    pub blobs: Vec<BlobProblem>,
    /// Unreadable snapshot manifests.
    pub bad_snapshots: Vec<BadSnapshot>,
    /// Heads that point at a missing snapshot.
    pub dangling_heads: Vec<String>,
}

impl VerifyReport {
    /// Whether nothing is wrong.
    pub fn ok(&self) -> bool {
        self.blobs.is_empty() && self.bad_snapshots.is_empty() && self.dangling_heads.is_empty()
    }
}

impl Store {
    /// Check every snapshot and blob, including unreferenced blobs.
    pub fn verify(&self) -> Result<VerifyReport> {
        let (snaps, bad_snapshots) = self.snapshots(None)?;
        let mut uses: BTreeMap<Hash, (BTreeSet<u64>, BTreeSet<String>)> = BTreeMap::new();
        for s in &snaps {
            for f in &s.files {
                let u = uses.entry(f.hash).or_default();
                u.0.insert(f.size);
                u.1.insert(format!("{}/{}", s.game_id, s.id));
            }
        }
        for (hash, _) in self.blobs()? {
            uses.entry(hash).or_default();
        }
        let mut report = VerifyReport {
            blobs_checked: uses.len(),
            snapshots_checked: snaps.len() + bad_snapshots.len(),
            bad_snapshots,
            ..VerifyReport::default()
        };
        for (hash, (sizes, snapshots)) in uses {
            let reason = match self.check_blob(&hash, None) {
                Ok(n) if sizes.iter().all(|s| *s == n) => continue,
                Ok(n) => format!("blob {hash}: size {n} differs from a snapshot"),
                Err(e @ (Error::Integrity(_) | Error::Io { .. })) => e.to_string(),
                Err(e) => return Err(e),
            };
            report.blobs.push(BlobProblem {
                hash: hash.to_string(),
                reason,
                snapshots: snapshots.into_iter().collect(),
            });
        }
        for (game, head) in self.all_heads()? {
            if !snaps.iter().any(|s| s.game_id == game && s.id == head.snapshot_id) {
                report.dangling_heads.push(format!("{game}: {}", head.snapshot_id));
            }
        }
        Ok(report)
    }
}
