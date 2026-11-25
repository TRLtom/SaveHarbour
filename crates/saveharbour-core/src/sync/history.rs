//! Who descends from whom. A snapshot has its `parent`, and one `merged:<id>` tag
//! for every other version it supersedes.

use super::remote::{Remote, unusable_is_none};
use crate::error::{Error, Result};
use crate::model::{Snapshot, valid_id};
use crate::store::Store;
use std::collections::{HashMap, HashSet};

const MERGED: &str = "merged:";

pub(super) fn merged_tag(id: &str) -> String {
    format!("{MERGED}{id}")
}

/// Versions a snapshot directly descends from.
pub(super) fn parents(s: &Snapshot) -> Vec<String> {
    let merged = s.tags.iter().filter_map(|t| t.strip_prefix(MERGED)).map(str::to_owned);
    s.parent.iter().cloned().chain(merged).filter(|id| valid_id(id)).collect()
}

/// Parents by game and snapshot. Snapshots are immutable, so this stays true.
pub(super) type Known = HashMap<(String, String), Vec<String>>;

/// From the local store, else from the backend; `None` if neither has it.
pub(super) fn load(
    store: &Store,
    remote: &Remote<'_>,
    game: &str,
    id: &str,
) -> Result<Option<Snapshot>> {
    match store.snapshot(game, id) {
        Ok(s) => Ok(Some(s)),
        Err(Error::NotFound(_) | Error::Integrity(_)) => {
            unusable_is_none(remote.snapshot(game, id))
        }
        Err(e) => Err(e),
    }
}

/// Whether `old` is `new`, or an ancestor of it. Where the history has a gap the
/// answer is no, which at worst makes a conflict of it.
pub(super) fn includes(
    store: &Store,
    remote: &Remote<'_>,
    known: &mut Known,
    game: &str,
    new: &str,
    old: &str,
) -> Result<bool> {
    let mut todo = vec![new.to_owned()];
    let mut seen = HashSet::new();
    while let Some(id) = todo.pop() {
        if id == old {
            return Ok(true);
        }
        if !seen.insert(id.clone()) {
            continue;
        }
        let key = (game.to_owned(), id);
        if let Some(p) = known.get(&key) {
            todo.extend(p.iter().cloned());
        } else if let Some(s) = load(store, remote, game, &key.1)? {
            let p = parents(&s);
            todo.extend(p.iter().cloned());
            known.insert(key, p);
        }
    }
    Ok(false)
}
