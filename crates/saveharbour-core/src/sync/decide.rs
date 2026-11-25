//! What to do about one game (§10). Pure.

use time::{Duration, OffsetDateTime};

/// Normalised times must differ by more than this to resolve a conflict.
pub const CLEAR_WINNER: Duration = Duration::minutes(2);

/// How R relates to L.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relation {
    /// No other device has a head.
    NoRemote,
    /// R == L.
    Same,
    /// R is an ancestor of L.
    RemoteBehind,
    /// R descends from L.
    RemoteAhead,
    /// Neither descends from the other.
    Diverged,
    /// There is no L: no saves here, now or before.
    NoLocal,
}

/// One side of a conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Side {
    /// Normalised time.
    pub time: OffsetDateTime,
    /// Whether that time can be relied on.
    pub trusted: bool,
}

/// Everything the decision depends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Facts {
    /// R to L.
    pub relation: Relation,
    /// L's file set is B's, and R descends from B.
    pub only_remote_changed: bool,
    /// L's file set is R's.
    pub same_files: bool,
    /// Tie-break that comes out opposite on the other device.
    pub local_first: bool,
    /// L.
    pub local: Side,
    /// R.
    pub remote: Side,
    /// False once the user was asked: then only the user decides.
    pub auto_resolve: bool,
}

/// What to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Step 2: write the own head.
    Push,
    /// Step 3: restore R.
    Pull,
    /// Nothing to choose between: record that L includes R.
    Merge,
    /// Step 5, L is newer: archive R, record that L includes it.
    KeepLocal,
    /// Step 5, R is newer: archive L, restore R.
    KeepRemote,
    /// Step 6: the user has to decide.
    Ask,
}

/// Steps 2 to 6.
pub fn decide(f: &Facts) -> Decision {
    match f.relation {
        Relation::NoRemote | Relation::Same | Relation::RemoteBehind => return Decision::Push,
        // R contains everything that is here.
        Relation::RemoteAhead | Relation::NoLocal => return Decision::Pull,
        Relation::Diverged => {}
    }
    if f.only_remote_changed {
        return Decision::Pull;
    }
    if f.same_files {
        return if f.local_first { Decision::Merge } else { Decision::Pull };
    }
    let ahead = f.local.time - f.remote.time;
    if !f.auto_resolve || !f.local.trusted || !f.remote.trusted || ahead.abs() <= CLEAR_WINNER {
        return Decision::Ask;
    }
    if ahead.is_positive() { Decision::KeepLocal } else { Decision::KeepRemote }
}

#[cfg(test)]
mod tests {
    use super::Decision::*;
    use super::Relation::*;
    use super::*;
    use std::collections::HashSet;
    use time::macros::datetime;

    const T: OffsetDateTime = datetime!(2026-11-25 12:00 UTC);

    /// `None`: either way; for the decision: depends on the clocks.
    type Row = (&'static str, Relation, Option<bool>, Option<bool>, Option<bool>, Option<Decision>);

    /// Any relation that settles the matter, whatever the clocks say.
    #[rustfmt::skip]
    const RELATIONS: &[Row] = &[
        // §10 rule                                          R to L        B→R only  L==R files  L first  decision
        ("2 no other head: push",                            NoRemote,     None,        None,        None,        Some(Push)),
        ("2 R == L: push",                                   Same,         None,        None,        None,        Some(Push)),
        ("2 R is an ancestor of L: push",                    RemoteBehind, None,        None,        None,        Some(Push)),
        ("3 R descends from L: pull",                        RemoteAhead,  None,        None,        None,        Some(Pull)),
        ("3 nothing here: pull",                             NoLocal,      None,        None,        None,        Some(Pull)),
        ("3 L == B and R descends from B: pull",             Diverged,     Some(true),  None,        None,        Some(Pull)),
        ("4 same files, ours is first: merge",               Diverged,     Some(false), Some(true),  Some(true),  Some(Merge)),
        ("4 same files, theirs is first: pull",              Diverged,     Some(false), Some(true),  Some(false), Some(Pull)),
        ("4 both changed: conflict",                         Diverged,     Some(false), Some(false), None,        None),
    ];

    #[rustfmt::skip]
    const CONFLICTS: &[(&str, bool, bool, i64, Decision)] = &[
        // §10 rule                                          L       R      L-R ms    decision
        ("5 both trusted, local newer by >2 min",            true,  true,   120_001, KeepLocal),
        ("5 both trusted, local newer by far",               true,  true,   864_000_000, KeepLocal),
        ("6 both trusted, local newer by exactly 2 min",     true,  true,   120_000, Ask),
        ("6 both trusted, local newer by <2 min",            true,  true,    60_000, Ask),
        ("6 both trusted, equal times",                      true,  true,         0, Ask),
        ("6 both trusted, remote newer by <2 min",           true,  true,   -60_000, Ask),
        ("6 both trusted, remote newer by exactly 2 min",    true,  true,  -120_000, Ask),
        ("5 both trusted, remote newer by >2 min",           true,  true,  -120_001, KeepRemote),
        ("5 both trusted, remote newer by far",              true,  true,  -864_000_000, KeepRemote),
        ("6 local untrusted, local newer by >2 min",         false, true,   120_001, Ask),
        ("6 local untrusted, local newer by far",            false, true,   864_000_000, Ask),
        ("6 local untrusted, local newer by exactly 2 min",  false, true,   120_000, Ask),
        ("6 local untrusted, local newer by <2 min",         false, true,    60_000, Ask),
        ("6 local untrusted, equal times",                   false, true,         0, Ask),
        ("6 local untrusted, remote newer by <2 min",        false, true,   -60_000, Ask),
        ("6 local untrusted, remote newer by exactly 2 min", false, true,  -120_000, Ask),
        ("6 local untrusted, remote newer by >2 min",        false, true,  -120_001, Ask),
        ("6 local untrusted, remote newer by far",           false, true,  -864_000_000, Ask),
        ("6 remote untrusted, local newer by >2 min",        true,  false,  120_001, Ask),
        ("6 remote untrusted, local newer by far",           true,  false,  864_000_000, Ask),
        ("6 remote untrusted, local newer by exactly 2 min", true,  false,  120_000, Ask),
        ("6 remote untrusted, local newer by <2 min",        true,  false,   60_000, Ask),
        ("6 remote untrusted, equal times",                  true,  false,        0, Ask),
        ("6 remote untrusted, remote newer by <2 min",       true,  false,  -60_000, Ask),
        ("6 remote untrusted, remote newer by exactly 2 min",true,  false, -120_000, Ask),
        ("6 remote untrusted, remote newer by >2 min",       true,  false, -120_001, Ask),
        ("6 remote untrusted, remote newer by far",          true,  false, -864_000_000, Ask),
        ("6 both untrusted, local newer by >2 min",          false, false,  120_001, Ask),
        ("6 both untrusted, local newer by far",             false, false,  864_000_000, Ask),
        ("6 both untrusted, local newer by exactly 2 min",   false, false,  120_000, Ask),
        ("6 both untrusted, local newer by <2 min",          false, false,   60_000, Ask),
        ("6 both untrusted, equal times",                    false, false,        0, Ask),
        ("6 both untrusted, remote newer by <2 min",         false, false,  -60_000, Ask),
        ("6 both untrusted, remote newer by exactly 2 min",  false, false, -120_000, Ask),
        ("6 both untrusted, remote newer by >2 min",         false, false, -120_001, Ask),
        ("6 both untrusted, remote newer by far",            false, false, -864_000_000, Ask),
    ];

    fn choices(b: Option<bool>) -> Vec<bool> {
        b.map_or(vec![false, true], |b| vec![b])
    }

    /// Every combination is covered by exactly one row of each table.
    #[test]
    fn decision_table() {
        let mut seen = HashSet::new();
        for (rule, relation, only_remote, same, first, settled) in RELATIONS {
            for (clocks, lt, rt, ms, conflict) in CONFLICTS {
                for only_remote_changed in choices(*only_remote) {
                    for same_files in choices(*same) {
                        for local_first in choices(*first) {
                            for auto_resolve in [true, false] {
                                let f = Facts {
                                    relation: *relation,
                                    only_remote_changed,
                                    same_files,
                                    local_first,
                                    local: Side {
                                        time: T + Duration::milliseconds(*ms),
                                        trusted: *lt,
                                    },
                                    remote: Side { time: T, trusted: *rt },
                                    auto_resolve,
                                };
                                let asked = if auto_resolve { *conflict } else { Ask };
                                let want = settled.unwrap_or(asked);
                                assert_eq!(decide(&f), want, "{rule} / {clocks}: {f:?}");
                                assert!(seen.insert(format!("{f:?}")), "listed twice: {f:?}");
                            }
                        }
                    }
                }
            }
        }
        // 6 relations × 8 flags × 4 trusts × 9 deltas × asked or not.
        assert_eq!(seen.len(), 6 * 8 * 4 * 9 * 2);
    }

    #[test]
    fn both_devices_choose_the_same_winner() {
        for (name, lt, rt, ms, _) in CONFLICTS {
            for same_files in [true, false] {
                let f = Facts {
                    relation: Diverged,
                    only_remote_changed: false,
                    same_files,
                    local_first: true,
                    local: Side { time: T + Duration::milliseconds(*ms), trusted: *lt },
                    remote: Side { time: T, trusted: *rt },
                    auto_resolve: true,
                };
                let other = Facts { local_first: false, local: f.remote, remote: f.local, ..f };
                let want = match decide(&f) {
                    KeepLocal => KeepRemote,
                    KeepRemote => KeepLocal,
                    Merge => Pull,
                    d => d,
                };
                assert_eq!(decide(&other), want, "{name}");
            }
        }
    }
}
