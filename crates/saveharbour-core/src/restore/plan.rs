//! Work out what a restore would change. Read-only.

use super::hash_live;
use crate::error::{Error, Result};
use crate::model::{FileEntry, Hash, SaveSet, Snapshot};
use crate::resolve::{Scan, covers, scan, staging_root};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Kind of change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
#[allow(missing_docs)]
pub enum ChangeKind {
    Add,
    Replace,
    Remove,
}

/// One file a restore would change (FR-11).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Change {
    /// What happens.
    pub kind: ChangeKind,
    /// Real path.
    pub path: PathBuf,
}

/// A snapshot file with its destination on this device.
pub(super) struct Target<'s> {
    pub entry: &'s FileEntry,
    pub dest: PathBuf,
    /// Save root, where staging happens.
    pub root: PathBuf,
}

/// A change with everything needed to carry it out.
pub(super) struct Planned<'s> {
    pub dest: PathBuf,
    pub root: PathBuf,
    pub old: Option<Hash>,
    pub new: Option<&'s FileEntry>,
}

impl Planned<'_> {
    pub fn change(&self) -> Change {
        let kind = match (self.old, self.new) {
            (None, _) => ChangeKind::Add,
            (_, Some(_)) => ChangeKind::Replace,
            (_, None) => ChangeKind::Remove,
        };
        Change { kind, path: self.dest.clone() }
    }
}

/// Map snapshot files to destinations, refusing anything that would land
/// outside the game's own save locations (R9).
pub(super) fn targets<'s>(
    set: &SaveSet,
    scan: &Scan,
    snap: &'s Snapshot,
) -> Result<Vec<Target<'s>>> {
    let mut env = set.env.clone();
    if let Some(id) = &scan.store_user_id {
        env.values.insert("storeUserId".into(), id.clone());
    }
    let stored: Vec<_> = snap.files.iter().map(|f| f.path.clone()).collect();
    let dests = env.concretize(&stored)?;
    let mut out = Vec::new();
    for (entry, dest) in snap.files.iter().zip(dests) {
        if set.excludes.iter().any(|p| covers(&set.env, p, &dest)) {
            continue;
        }
        let root = staging_root(set, &dest).ok_or_else(|| {
            Error::Invalid(format!(
                "{} is outside this game's save locations; refusing to write there",
                dest.display()
            ))
        })?;
        if !root.is_dir() {
            return Err(Error::Offline(format!("{}: {}", set.title, root.display())));
        }
        check_no_symlink(&root, &dest)?;
        if hash_live(&dest)?.is_some() && !scan.files.iter().any(|f| f.path == dest) {
            return Err(Error::Invalid(format!(
                "{} exists but is not part of the current save; refusing to replace it",
                dest.display()
            )));
        }
        out.push(Target { entry, dest, root });
    }
    Ok(out)
}

/// No symlink between a save root and a destination.
pub(super) fn check_no_symlink(root: &Path, dest: &Path) -> Result<()> {
    let Ok(rest) = dest.strip_prefix(root) else {
        return Err(Error::Invalid(format!("{} is outside its save root", dest.display())));
    };
    let mut cur = root.to_owned();
    for c in rest {
        cur.push(c);
        if cur.symlink_metadata().is_ok_and(|m| m.is_symlink()) {
            return Err(Error::Invalid(format!("{} is a symbolic link", cur.display())));
        }
    }
    Ok(())
}

/// Whether `snap` holds files the user excludes on this device. A restore skips
/// them, so the saves would not be those of the snapshot.
pub(crate) fn any_excluded(set: &SaveSet, snap: &Snapshot) -> Result<bool> {
    if set.excludes.is_empty() {
        return Ok(false);
    }
    let mut env = set.env.clone();
    if let Some(id) = scan(set)?.store_user_id {
        env.values.insert("storeUserId".into(), id);
    }
    let stored: Vec<_> = snap.files.iter().map(|f| f.path.clone()).collect();
    let dests = env.concretize(&stored)?;
    Ok(dests.iter().any(|d| set.excludes.iter().any(|p| covers(&set.env, p, d))))
}

/// Diff the current files against the targets, in the order to apply.
pub(super) fn diff<'s>(
    set: &SaveSet,
    current: &BTreeMap<PathBuf, Hash>,
    snap: &'s Snapshot,
    targets: Vec<Target<'s>>,
) -> Result<Vec<Planned<'s>>> {
    let wanted: BTreeSet<PathBuf> = targets.iter().map(|t| t.dest.clone()).collect();
    let (mut first, mut puts, mut last) = (Vec::new(), Vec::new(), Vec::new());
    for (path, hash) in current.iter().filter(|(p, _)| !wanted.contains(*p)) {
        // Locations added to the game after the snapshot are none of its business.
        let in_scope =
            snap.patterns.is_empty() || snap.patterns.iter().any(|p| covers(&set.env, p, path));
        if !in_scope {
            continue;
        }
        let root = staging_root(set, path)
            .ok_or_else(|| Error::Invalid(format!("{} has no save root", path.display())))?;
        let op = Planned { dest: path.clone(), root, old: Some(*hash), new: None };
        // A file where a directory must go (or the reverse) has to move first.
        let blocks = wanted.iter().any(|w| w.starts_with(path) || path.starts_with(w));
        if blocks { first.push(op) } else { last.push(op) }
    }
    for t in targets {
        let old = current.get(&t.dest).copied();
        if old != Some(t.entry.hash) {
            puts.push(Planned { dest: t.dest, root: t.root, old, new: Some(t.entry) });
        }
    }
    first.append(&mut puts);
    first.append(&mut last);
    Ok(first)
}

/// FR-11: what `restore` would do, without writing anything.
pub fn preview(set: &SaveSet, snap: &Snapshot) -> Result<Vec<Change>> {
    let scan = scan(set)?;
    let mut current = BTreeMap::new();
    for f in &scan.files {
        if let Some(h) = hash_live(&f.path)? {
            current.insert(f.path.clone(), h);
        }
    }
    let targets = targets(set, &scan, snap)?;
    Ok(diff(set, &current, snap, targets)?.iter().map(Planned::change).collect())
}
