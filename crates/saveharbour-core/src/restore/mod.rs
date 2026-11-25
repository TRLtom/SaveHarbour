//! Restore: the only way the engine changes save files (S1–S5, S9, S12, S13).
//!
//! ```text
//! check idle → verify blobs → disk floor → pre-restore snapshot
//!   → journal(staging)   → stage verified files next to the saves
//!   → journal(applying)  → per file: re-check idle, re-check old content, rename
//!   → journal(committed) → head → remove staging → clear journal
//! ```
//!
//! Until `committed` is on disk, any failure is rolled **back** from the
//! pre-restore snapshot; from then on it is completed forward. So the outcome is
//! always the full old or the full new state.

mod apply;
mod journal;
mod live;
mod plan;
mod recover;

pub use apply::{RestoreReport, restore};
pub(crate) use plan::any_excluded;
pub use plan::{Change, ChangeKind, preview};
pub use recover::{Recovery, recover_all, recover_game};

pub(crate) use apply::restore_expecting;
pub(crate) use journal::referenced_snapshots;

use crate::error::{Error, IoExt, Result};
use crate::fsx::Fsx;
use crate::model::{Hash, SaveSet};
use crate::platform::{RunState, RunningDetector, System};
use crate::store::Store;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Everything restore needs. Built only by the engine, which holds the lock.
pub struct Context<'a> {
    pub(crate) store: &'a Store,
    pub(crate) fsx: &'a Fsx,
    pub(crate) detector: &'a dyn RunningDetector,
    pub(crate) system: &'a dyn System,
    pub(crate) journal_dir: PathBuf,
    pub(crate) manifest_rev: Option<String>,
}

impl Context<'_> {
    /// S2: only a definite "idle" permits a live change.
    pub(crate) fn check_idle(&self, set: &SaveSet) -> Result<()> {
        match self.detector.state(&set.game_id, &set.hints) {
            RunState::Idle => Ok(()),
            RunState::Running | RunState::Unknown => {
                Err(Error::GameRunning { game: set.game_id.clone() })
            }
        }
    }

    /// S13.
    pub(crate) fn check_space(&self, path: &Path, need: u64) -> Result<()> {
        let have = self.system.free_space(path).at(path)?;
        match have >= need {
            true => Ok(()),
            false => Err(Error::DiskSpace { path: path.to_owned(), need, have }),
        }
    }
}

/// Hash of a live file. `None` if there is no regular file at `path`.
fn hash_live(path: &Path) -> Result<Option<Hash>> {
    let meta = match path.symlink_metadata() {
        Ok(m) => m,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(e) => return Err(e).at(path),
    };
    if meta.is_dir() {
        return Ok(None);
    }
    if !meta.is_file() {
        return Err(Error::Invalid(format!("{} is not a regular file", path.display())));
    }
    let mut f = fs::File::open(path).at(path)?;
    Ok(Some(crate::store::hash_reader(&mut f).at(path)?.0))
}
