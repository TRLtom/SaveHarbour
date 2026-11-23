//! The capability to change save roots. Constructible only inside `restore`.

use super::plan::check_no_symlink;
use super::{Context, hash_live};
use crate::capture::is_locked;
use crate::error::{Error, Result};
use crate::model::{Hash, SaveSet};
use crate::seam::Site;
use std::path::{Path, PathBuf};
use std::time::Duration;

const LOCK_RETRIES: u32 = 3;
const LOCK_WAIT: Duration = Duration::from_millis(3300);

/// Every method re-checks that the game is idle immediately before acting (S2).
pub(super) struct LiveWriter<'a> {
    ctx: &'a Context<'a>,
    set: &'a SaveSet,
}

impl<'a> LiveWriter<'a> {
    pub(super) fn new(ctx: &'a Context<'a>, set: &'a SaveSet) -> Self {
        Self { ctx, set }
    }

    /// Rename a fully written, fsynced staged file onto `dest`, provided `dest`
    /// still holds `expect`.
    pub fn put(&self, root: &Path, staged: &Path, dest: &Path, expect: Option<Hash>) -> Result<()> {
        self.precheck(root, dest, expect)?;
        self.clear_empty_dir(dest)?;
        if let Some(parent) = dest.parent() {
            self.ctx.check_idle(self.set)?;
            self.ctx.fsx.create_dir_all(Site::Live, parent)?;
        }
        self.rename(staged, dest)
    }

    /// Move `dest` out of the way into staging, provided it still holds `expect`.
    pub fn retire(
        &self,
        root: &Path,
        dest: &Path,
        tomb: &Path,
        expect: Option<Hash>,
    ) -> Result<()> {
        self.precheck(root, dest, expect)?;
        self.rename(dest, tomb)
    }

    /// Remove a directory this restore created, if it is still empty.
    pub fn remove_new_dir(&self, dir: &Path) -> Result<()> {
        if dir.is_dir() {
            self.ctx.check_idle(self.set)?;
            self.ctx.fsx.remove_empty_dir(Site::Live, dir)?;
        }
        Ok(())
    }

    fn precheck(&self, root: &Path, dest: &Path, expect: Option<Hash>) -> Result<()> {
        self.ctx.check_idle(self.set)?;
        check_no_symlink(root, dest)?;
        match hash_live(dest)? == expect {
            true => Ok(()),
            false => Err(Error::Changed(dest.to_owned())),
        }
    }

    /// A directory standing where a file must go may only go if it is empty.
    fn clear_empty_dir(&self, dest: &Path) -> Result<()> {
        if !dest.is_dir() {
            return Ok(());
        }
        let mut dirs = vec![dest.to_owned()];
        let mut i = 0;
        while i < dirs.len() {
            let found = std::fs::read_dir(&dirs[i]).into_iter().flatten().flatten();
            let subs: Vec<PathBuf> = found
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .map(|e| e.path())
                .collect();
            dirs.extend(subs);
            i += 1;
        }
        for d in dirs.iter().rev() {
            self.ctx.check_idle(self.set)?;
            if !self.ctx.fsx.remove_empty_dir(Site::Live, d)? {
                return Err(Error::Changed(d.clone()));
            }
        }
        Ok(())
    }

    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        let mut attempt = 0;
        loop {
            self.ctx.check_idle(self.set)?;
            match self.ctx.fsx.rename(Site::Live, from, to) {
                Err(e) if is_locked(&e) && attempt < LOCK_RETRIES => {
                    attempt += 1;
                    std::thread::sleep(LOCK_WAIT); // R8
                }
                r => return r,
            }
        }
    }
}
