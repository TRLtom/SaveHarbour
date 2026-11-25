//! What sync remembers between runs (`sync.json`).

use crate::skew::Skew;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Two versions between which the user has to choose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conflict {
    /// Snapshot of this device. In the local store.
    pub local: String,
    /// Snapshot of the other device. In the local store as well.
    pub remote: String,
    /// The device whose head that is.
    pub remote_device: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct GameSync {
    /// The version this device and the backend last agreed on.
    pub synced: Option<String>,
    /// The own head last written to the backend.
    pub pushed: Option<String>,
    pub conflict: Option<Conflict>,
    /// Archived losers that are only in the local store so far.
    pub archives: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SyncState {
    pub device_id: String,
    pub skew: Skew,
    pub games: BTreeMap<String, GameSync>,
}

impl SyncState {
    /// Snapshots that must stay in the local store.
    pub fn snapshots(&self) -> Vec<String> {
        let mut out = Vec::new();
        for g in self.games.values() {
            out.extend(g.synced.clone());
            out.extend(g.archives.iter().cloned());
            if let Some(c) = &g.conflict {
                out.extend([c.local.clone(), c.remote.clone()]);
            }
        }
        out
    }
}
