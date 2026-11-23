//! Finish or undo an interrupted restore (S5).

use super::journal::{self, Journal, Op, Phase};
use super::live::LiveWriter;
use super::{Context, hash_live};
use crate::capture::capture;
use crate::error::{Error, Result};
use crate::fsx::{Attrs, STAGING_PREFIX};
use crate::model::{Trigger, new_ulid};
use crate::seam::Site;
use serde::Serialize;

/// What recovery did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "kebab-case")]
pub enum Recovery {
    /// The restore had not changed anything, or had already been undone.
    CleanedUp,
    /// The restore was complete; bookkeeping was finished.
    Completed,
    /// Live files were put back. If they had been modified since, that state is
    /// in the named snapshot.
    RolledBack {
        /// Snapshot of unexpected content found during rollback.
        preserved_as: Option<String>,
    },
}

/// Recover every game with a journal. Failures are per game.
pub fn recover_all(ctx: &Context<'_>) -> Result<Vec<(String, Result<Recovery>)>> {
    let mut out = Vec::new();
    for game in journal::games(&ctx.journal_dir)? {
        if let Some(r) = recover_game(ctx, &game).transpose() {
            out.push((game, r));
        }
    }
    Ok(out)
}

/// Recover one game. `None` if there was nothing to do. Must succeed before any
/// other operation on that game.
pub fn recover_game(ctx: &Context<'_>, game: &str) -> Result<Option<Recovery>> {
    let wrap = |e| Error::RecoveryPending { game: game.to_owned(), cause: Box::new(e) };
    let Some(mut j) = journal::read(ctx, game).map_err(wrap)? else { return Ok(None) };
    run(ctx, &mut j).map(Some).map_err(wrap)
}

fn run(ctx: &Context<'_>, j: &mut Journal) -> Result<Recovery> {
    ctx.check_idle(&j.set)?;
    // A missing card must not be mistaken for "everything was applied".
    for s in &j.staging {
        if !s.parent().is_some_and(|p| p.is_dir()) {
            return Err(Error::Offline(s.display().to_string()));
        }
    }
    match j.phase {
        Phase::Staging | Phase::Aborted => {
            clean_up(ctx, j)?;
            Ok(Recovery::CleanedUp)
        }
        Phase::Committed => {
            finish(ctx, j)?;
            Ok(Recovery::Completed)
        }
        Phase::Applying => {
            let preserved_as = roll_back(ctx, j)?;
            Ok(Recovery::RolledBack { preserved_as })
        }
    }
}

/// After `committed`: update the head, then clean up. Idempotent.
pub(super) fn finish(ctx: &Context<'_>, j: &Journal) -> Result<()> {
    ctx.store.set_head(j.game(), &j.target, Some(j.target.clone()))?;
    clean_up(ctx, j)
}

/// Remove staging directories, then the journal.
pub(super) fn clean_up(ctx: &Context<'_>, j: &Journal) -> Result<()> {
    for s in &j.staging {
        ctx.fsx.remove_staging(s)?;
    }
    journal::clear(ctx, j.game())
}

/// Put back every applied operation, newest first. Safe to repeat: each step
/// looks at what is on disk. Returns the snapshot holding unexpected content.
pub(super) fn roll_back(ctx: &Context<'_>, j: &mut Journal) -> Result<Option<String>> {
    ctx.check_idle(&j.set)?;
    let applied: Vec<&Op> = j.ops.iter().filter(|o| o.applied()).collect();
    let mut preserved = None;
    for op in &applied {
        let live = hash_live(&op.dest)?;
        let old = op.old.as_ref().map(|o| o.hash);
        if live != old && live != op.new && live.is_some() {
            // The game (or user) wrote here meanwhile. Keep that state first.
            let c = capture(ctx.store, &j.set, Trigger::PreRestore, ctx.manifest_rev.clone())?;
            preserved = Some(c.snapshot.id);
            break;
        }
    }
    let writer = LiveWriter::new(ctx, &j.set);
    for op in applied.iter().rev() {
        undo_op(ctx, &writer, j, op)?;
    }
    for d in j.new_dirs.iter().rev() {
        writer.remove_new_dir(d)?;
    }
    j.phase = Phase::Aborted;
    journal::write(ctx, j)?;
    clean_up(ctx, j)?;
    Ok(preserved)
}

fn undo_op(ctx: &Context<'_>, writer: &LiveWriter<'_>, j: &Journal, op: &Op) -> Result<()> {
    let live = hash_live(&op.dest)?;
    if live == op.old.as_ref().map(|o| o.hash) {
        return Ok(());
    }
    let staging = j.staging_for(&op.root)?;
    if !staging.file_name().is_some_and(|n| n.to_string_lossy().starts_with(STAGING_PREFIX)) {
        return Err(Error::Integrity("journal names a foreign staging directory".into()));
    }
    ctx.check_idle(&j.set)?;
    ctx.fsx.create_dir_all(Site::Staging, staging)?;
    let scratch = staging.join(format!("undo-{}", new_ulid()));
    match &op.old {
        Some(old) => {
            let attrs = Attrs { mode: old.mode, gid: old.gid, mtime: Some(old.mtime.into()) };
            ctx.fsx.create_file(Site::Staging, &scratch, attrs, |w| {
                ctx.store.read_blob(&old.hash, Some(old.size), w)
            })?;
            writer.put(&op.root, &scratch, &op.dest, live)
        }
        None => writer.retire(&op.root, &op.dest, &scratch, live),
    }
}
