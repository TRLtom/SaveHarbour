//! `journal/<game>.json`: intent of the restore in progress (S5).

use super::Context;
use crate::error::{Error, IoExt, Result};
use crate::model::{Hash, SaveSet, valid_id};
use crate::seam::Site;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use time::OffsetDateTime;

/// How far a restore got.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Phase {
    /// No live file touched yet.
    Staging,
    /// Live files may have changed: roll back.
    Applying,
    /// All changes made: finish.
    Committed,
    /// Nothing changed, or everything was undone: only clean up.
    Aborted,
}

/// The live file before the restore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Old {
    pub hash: Hash,
    pub size: u64,
    pub mode: Option<u32>,
    pub gid: Option<u32>,
    #[serde(with = "time::serde::rfc3339")]
    pub mtime: OffsetDateTime,
}

/// One change. `old` absent = add, `new` absent = remove.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Op {
    pub dest: PathBuf,
    /// Save root containing `dest`.
    pub root: PathBuf,
    pub old: Option<Old>,
    pub new: Option<Hash>,
    /// In staging. Put: the new content, *consumed* by the rename into place.
    /// Remove: where the old file is moved to.
    pub staged: PathBuf,
}

impl Op {
    /// Whether the rename for this operation happened. Derived from the staging
    /// directory, so it is exact even after a crash.
    pub fn applied(&self) -> bool {
        self.staged.symlink_metadata().is_ok() == self.new.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Journal {
    pub version: u32,
    pub id: String,
    pub phase: Phase,
    pub target: String,
    pub pre_restore: String,
    /// Self-contained, so recovery does not depend on discovery.
    pub set: SaveSet,
    pub staging: Vec<PathBuf>,
    pub ops: Vec<Op>,
    /// Directories the restore creates, outermost first.
    pub new_dirs: Vec<PathBuf>,
}

impl Journal {
    pub const VERSION: u32 = 1;

    pub fn game(&self) -> &str {
        &self.set.game_id
    }

    /// The staging directory belonging to a save root.
    pub fn staging_for(&self, root: &Path) -> Result<&PathBuf> {
        self.staging
            .iter()
            .find(|s| s.parent() == Some(root))
            .ok_or_else(|| Error::Integrity(format!("no staging for {}", root.display())))
    }
}

fn path(ctx: &Context<'_>, game: &str) -> Result<PathBuf> {
    match valid_id(game) {
        true => Ok(ctx.journal_dir.join(format!("{game}.json"))),
        false => Err(Error::Invalid(format!("game id {game:?}"))),
    }
}

pub(super) fn write(ctx: &Context<'_>, j: &Journal) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(j).map_err(|e| Error::parse("journal", e))?;
    ctx.fsx.write_bytes(Site::Journal, &path(ctx, j.game())?, &bytes)
}

/// Durably remove the journal.
pub(super) fn clear(ctx: &Context<'_>, game: &str) -> Result<()> {
    ctx.fsx.remove_file(Site::Journal, &path(ctx, game)?)?;
    ctx.fsx.sync_dir(Site::Journal, &ctx.journal_dir)
}

pub(super) fn read(ctx: &Context<'_>, game: &str) -> Result<Option<Journal>> {
    read_path(&path(ctx, game)?)
}

fn read_path(path: &Path) -> Result<Option<Journal>> {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).at(path),
    };
    let bad = |m: String| Error::Integrity(format!("journal {}: {m}", path.display()));
    let j: Journal = serde_json::from_slice(&bytes).map_err(|e| bad(e.to_string()))?;
    let name_ok = path.file_stem().is_some_and(|s| s == j.game());
    if j.version != Journal::VERSION || !name_ok {
        return Err(bad("unsupported".into()));
    }
    Ok(Some(j))
}

/// Games with a journal.
pub(super) fn games(dir: &Path) -> Result<Vec<String>> {
    let iter = match fs::read_dir(dir) {
        Ok(i) => i,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).at(dir),
    };
    let mut out = Vec::new();
    for e in iter {
        let name = e.at(dir)?.file_name().to_string_lossy().into_owned();
        if let Some(game) = name.strip_suffix(".json") {
            out.push(game.to_owned());
        }
    }
    out.sort();
    Ok(out)
}

/// Snapshots that interrupted restores still need; GC must keep them.
pub(crate) fn referenced_snapshots(dir: &Path) -> Result<HashSet<String>> {
    let mut out = HashSet::new();
    for g in games(dir)? {
        if let Some(j) = read_path(&dir.join(format!("{g}.json")))? {
            out.extend([j.target, j.pre_restore]);
        }
    }
    Ok(out)
}
