//! Carry out a restore.

use super::journal::{self, Journal, Old, Op, Phase};
use super::live::LiveWriter;
use super::plan::{self, Change, Planned};
use super::{Context, recover};
use crate::capture::{Captured, capture};
use crate::engine::SNAPSHOT_FLOOR;
use crate::error::{Error, IoExt, Result};
use crate::fsx::{Attrs, STAGING_PREFIX};
use crate::model::{FileEntry, SaveSet, Trigger, new_ulid, same_files};
use crate::resolve::scan;
use crate::seam::Site;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Outcome of a successful restore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RestoreReport {
    /// Restored snapshot.
    pub snapshot: String,
    /// Undo by restoring this one.
    pub pre_restore: String,
    /// Files changed.
    pub changes: Vec<Change>,
}

/// Restore `target_id` of `set`'s game. See the module documentation.
pub fn restore(ctx: &Context<'_>, set: &SaveSet, target_id: &str) -> Result<RestoreReport> {
    restore_expecting(ctx, set, target_id, None)
}

/// [`restore`], but only if the live saves are exactly `expected`.
pub(crate) fn restore_expecting(
    ctx: &Context<'_>,
    set: &SaveSet,
    target_id: &str,
    expected: Option<&[FileEntry]>,
) -> Result<RestoreReport> {
    ctx.check_idle(set)?;
    let target = ctx.store.snapshot(&set.game_id, target_id)?;
    for f in &target.files {
        ctx.store.check_blob(&f.hash, Some(f.size))?; // S9
    }
    // S13: refuse before anything is written, including the safety snapshot.
    let before = scan(set)?;
    let roots: BTreeSet<PathBuf> =
        plan::targets(set, &before, &target)?.into_iter().map(|t| t.root).collect();
    for root in &roots {
        ctx.check_space(root, target.total_size().saturating_mul(2))?;
    }
    ctx.check_space(ctx.store.root(), SNAPSHOT_FLOOR)?;

    // S3: committed and fsynced before any live change, or we stop here.
    let pre = capture(ctx.store, set, Trigger::PreRestore, ctx.manifest_rev.clone())?;

    if expected.is_some_and(|e| !same_files(e, &pre.snapshot.files)) {
        return Err(Error::Changed(roots.into_iter().next().unwrap_or_default()));
    }

    let current: BTreeMap<PathBuf, _> = pre
        .scan
        .files
        .iter()
        .zip(&pre.snapshot.files)
        .map(|(f, e)| (f.path.clone(), e.hash))
        .collect();
    let targets = plan::targets(set, &pre.scan, &target)?;
    let planned = plan::diff(set, &current, &target, targets)?;
    let report = RestoreReport {
        snapshot: target.id.clone(),
        pre_restore: pre.snapshot.id.clone(),
        changes: planned.iter().map(Planned::change).collect(),
    };
    if planned.is_empty() {
        ctx.store.set_head(&set.game_id, &target.id, Some(target.id.clone()))?;
        return Ok(report);
    }
    let mut j = prepare(set, &target.id, &pre, &planned)?;
    if let Err(e) = journal::write(ctx, &j).and_then(|()| stage(ctx, &j, &planned)) {
        return Err(give_up(ctx, &mut j, e));
    }
    j.phase = Phase::Applying;
    if let Err(e) = journal::write(ctx, &j) {
        return Err(give_up(ctx, &mut j, e));
    }
    if let Err(e) = apply(ctx, &j) {
        return Err(undo(ctx, &mut j, e));
    }
    // If this write fails we cannot know which phase is on disk, so leave the
    // decision to recovery, which reads it.
    j.phase = Phase::Committed;
    journal::write(ctx, &j).and_then(|()| recover::finish(ctx, &j)).map_err(|e| pending(&j, e))?;
    Ok(report)
}

/// Build the journal: all paths and old states, before touching anything.
fn prepare(
    set: &SaveSet,
    target: &str,
    pre: &Captured,
    planned: &[Planned<'_>],
) -> Result<Journal> {
    let id = new_ulid();
    let staging_dir = |root: &Path| root.join(format!("{STAGING_PREFIX}{id}"));
    let mut ops = Vec::new();
    for (i, p) in planned.iter().enumerate() {
        let suffix = if p.new.is_some() { "new" } else { "old" };
        let old = match p.old {
            None => None,
            Some(_) => Some(old_state(pre, &p.dest)?),
        };
        ops.push(Op {
            dest: p.dest.clone(),
            root: p.root.clone(),
            old,
            new: p.new.map(|e| e.hash),
            staged: staging_dir(&p.root).join(format!("{i}.{suffix}")),
        });
    }
    let roots: BTreeSet<&PathBuf> = planned.iter().map(|p| &p.root).collect();
    let mut new_dirs: BTreeSet<PathBuf> = BTreeSet::new();
    for p in planned.iter().filter(|p| p.new.is_some()) {
        let parents = p.dest.ancestors().skip(1);
        new_dirs.extend(parents.take_while(|d| !d.is_dir()).map(Path::to_owned));
    }
    Ok(Journal {
        version: Journal::VERSION,
        phase: Phase::Staging,
        target: target.to_owned(),
        pre_restore: pre.snapshot.id.clone(),
        set: set.clone(),
        staging: roots.into_iter().map(|r| staging_dir(r)).collect(),
        ops,
        new_dirs: new_dirs.into_iter().collect(),
        id,
    })
}

fn old_state(pre: &Captured, dest: &Path) -> Result<Old> {
    let i =
        pre.scan.files.iter().position(|f| f.path == dest).ok_or_else(|| {
            Error::Integrity(format!("{} not in safety snapshot", dest.display()))
        })?;
    let e = &pre.snapshot.files[i];
    let gid = gid(&fs::metadata(dest).at(dest)?);
    Ok(Old { hash: e.hash, size: e.size, mode: e.mode, gid, mtime: e.mtime })
}

/// Write every new file, verified, into the staging directories.
fn stage(ctx: &Context<'_>, j: &Journal, planned: &[Planned<'_>]) -> Result<()> {
    for dir in &j.staging {
        ctx.check_idle(&j.set)?;
        ctx.fsx.create_dir_all(Site::Staging, dir)?;
    }
    for (op, p) in j.ops.iter().zip(planned) {
        ctx.check_idle(&j.set)?;
        check_owner(op, j.staging_for(&op.root)?)?;
        let Some(entry) = p.new else { continue };
        // S12: a replaced file keeps its mode and group; a new one gets the
        // recorded mode and the directory's defaults.
        let attrs = Attrs {
            mode: op.old.as_ref().map_or(entry.mode, |o| o.mode),
            gid: op.old.as_ref().and_then(|o| o.gid),
            mtime: Some(entry.mtime.into()),
        };
        ctx.fsx.create_file(Site::Staging, &op.staged, attrs, |w| {
            ctx.store.read_blob(&entry.hash, Some(entry.size), w)
        })?;
    }
    for dir in &j.staging {
        ctx.fsx.sync_dir(Site::Staging, dir)?;
    }
    Ok(())
}

fn apply(ctx: &Context<'_>, j: &Journal) -> Result<()> {
    let live = LiveWriter::new(ctx, &j.set);
    for op in &j.ops {
        let expect = op.old.as_ref().map(|o| o.hash);
        match op.new {
            Some(_) => live.put(&op.root, &op.staged, &op.dest, expect)?,
            None => live.retire(&op.root, &op.dest, &op.staged, expect)?,
        }
    }
    Ok(())
}

/// Failed before any live change: remove staging and the journal (R3–R5).
fn give_up(ctx: &Context<'_>, j: &mut Journal, cause: Error) -> Error {
    j.phase = Phase::Aborted;
    match journal::write(ctx, j).and_then(|()| recover::clean_up(ctx, j)) {
        Ok(()) => cause,
        Err(_) => pending(j, cause),
    }
}

/// Failed during live changes: put everything back, unless the game started, in
/// which case the save root is off limits (S2) until it stops.
fn undo(ctx: &Context<'_>, j: &mut Journal, cause: Error) -> Error {
    let touched = j.ops.iter().any(Op::applied) || j.new_dirs.iter().any(|d| d.is_dir());
    if !touched {
        return give_up(ctx, j, cause);
    }
    match recover::roll_back(ctx, j) {
        Ok(_) => cause,
        Err(_) => pending(j, cause),
    }
}

fn pending(j: &Journal, cause: Error) -> Error {
    Error::RecoveryPending { game: j.game().to_owned(), cause: Box::new(cause) }
}

/// S12: renaming over a file owned by someone else would change its owner.
#[cfg(unix)]
fn check_owner(op: &Op, staging: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    if op.old.is_some() {
        let ours = fs::metadata(staging).at(staging)?.uid();
        if fs::metadata(&op.dest).at(&op.dest)?.uid() != ours {
            return Err(Error::Ownership(op.dest.clone()));
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_owner(_: &Op, _: &Path) -> Result<()> {
    Ok(())
}

#[cfg(unix)]
fn gid(m: &fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    Some(m.gid())
}

#[cfg(not(unix))]
fn gid(_: &fs::Metadata) -> Option<u32> {
    None
}
