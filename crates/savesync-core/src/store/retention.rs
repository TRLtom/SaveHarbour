//! Which snapshots may be pruned. The floor (S11) always wins over the policy.

use crate::model::{Snapshot, Trigger};
use std::collections::HashSet;
use time::{Duration, OffsetDateTime};

/// `pre-restore` snapshots are kept at least this long.
pub const PRE_RESTORE_FLOOR: Duration = Duration::days(30);
/// `conflict-loser` snapshots are kept at least this long.
pub const CONFLICT_LOSER_FLOOR: Duration = Duration::days(90);

/// Retention policy. (The paid tiered policy lives in the closed `sync` crate.)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Retention {
    /// Prune nothing.
    #[default]
    KeepAll,
    /// Latest snapshot plus latest pre-restore snapshot, per game.
    Free,
}

/// S11: snapshots no policy may remove. `referenced` holds the ids of every
/// device's head and everything an interrupted restore still needs.
pub fn protected(s: &Snapshot, referenced: &HashSet<String>, now: OffsetDateTime) -> bool {
    // A clock that jumped (created "in the future") yields a negative age,
    // which is below every floor and therefore protected.
    let age = now - s.created_at;
    let loser = s.trigger == Trigger::ConflictLoser || s.tags.iter().any(|t| t == "conflict-loser");
    referenced.contains(&s.id)
        || s.tags.iter().any(|t| t == "pinned")
        || (loser && age < CONFLICT_LOSER_FLOOR)
        || (s.trigger == Trigger::PreRestore && age < PRE_RESTORE_FLOOR)
        || age < Duration::ZERO
}

/// Snapshots of one game the policy would remove. `snaps` is oldest first.
pub fn prunable<'s>(
    snaps: &'s [Snapshot],
    policy: Retention,
    referenced: &HashSet<String>,
    now: OffsetDateTime,
) -> Vec<&'s Snapshot> {
    if policy == Retention::KeepAll {
        return Vec::new();
    }
    let latest = |pre: bool| {
        snaps.iter().rev().find(|s| (s.trigger == Trigger::PreRestore) == pre).map(|s| &s.id)
    };
    let keep = [latest(false), latest(true)];
    snaps
        .iter()
        .filter(|s| !keep.contains(&Some(&s.id)) && !protected(s, referenced, now))
        .collect()
}
