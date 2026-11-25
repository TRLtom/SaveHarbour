//! The only module that mutates the filesystem (S1).
//!
//! Every write is: temp file in the destination directory, fsync, rename, fsync
//! of the directory. Each step first consults the [`FaultHook`].

use crate::error::{IoExt, Result};
use crate::seam::{Hook, NoFaults, Point, Site, Step};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

/// Prefix of every temp file the engine creates.
pub const TMP_PREFIX: &str = ".saveharbour-tmp-";
/// Prefix of every staging directory the engine creates.
pub const STAGING_PREFIX: &str = ".saveharbour-staging-";

/// Whether a file or directory name belongs to the engine and is never a save.
pub fn is_engine_name(name: &str) -> bool {
    name.starts_with(TMP_PREFIX) || name.starts_with(STAGING_PREFIX)
}

/// Attributes applied to a new file before it becomes visible.
#[derive(Debug, Clone, Copy, Default)]
pub struct Attrs {
    /// Unix permission bits.
    pub mode: Option<u32>,
    /// Group to preserve (Unix).
    pub gid: Option<u32>,
    /// Modification time.
    pub mtime: Option<SystemTime>,
}

/// Fault-injectable filesystem writer.
#[derive(Clone)]
pub struct Fsx {
    hook: Hook,
}

impl Default for Fsx {
    fn default() -> Self {
        Self::new(Arc::new(NoFaults))
    }
}

impl Fsx {
    /// Writer that consults `hook` before every step.
    pub fn new(hook: Hook) -> Self {
        Self { hook }
    }

    fn check(&self, site: Site, step: Step) -> io::Result<()> {
        self.hook.check(Point { site, step })
    }

    /// `mkdir -p`, returning the directories that were actually created,
    /// outermost first.
    pub fn create_dir_all(&self, site: Site, dir: &Path) -> Result<Vec<PathBuf>> {
        let mut missing = Vec::new();
        let mut cur = Some(dir);
        while let Some(d) = cur {
            if d.as_os_str().is_empty() || d.exists() {
                break;
            }
            missing.push(d.to_owned());
            cur = d.parent();
        }
        missing.reverse();
        for d in &missing {
            self.check(site, Step::Mkdir).at(d)?;
            fs::create_dir(d).at(d)?;
            if let Some(p) = d.parent() {
                self.sync_dir(site, p)?;
            }
        }
        Ok(missing)
    }

    /// Create a brand-new file with the given content and attributes, fsynced.
    /// The file is *not* atomic; callers rename it into place.
    pub fn create_file<T>(
        &self,
        site: Site,
        path: &Path,
        attrs: Attrs,
        fill: impl FnOnce(&mut dyn Write) -> Result<T>,
    ) -> Result<T> {
        self.check(site, Step::Create).at(path)?;
        let mut opts = File::options();
        opts.write(true).create_new(true);
        // Never readable by more people than the finished file, not even briefly.
        #[cfg(unix)]
        if let Some(mode) = attrs.mode {
            std::os::unix::fs::OpenOptionsExt::mode(&mut opts, mode & 0o777);
        }
        let file = opts.open(path).at(path)?;
        let mut w = HookedWriter { file, fsx: self, site };
        let out = fill(&mut w)?;
        let file = w.file;
        self.check(site, Step::Meta).at(path)?;
        apply_attrs(&file, attrs).at(path)?;
        self.check(site, Step::Sync).at(path)?;
        file.sync_all().at(path)?;
        Ok(out)
    }

    /// Atomically create or replace `dest`.
    pub fn write_atomic<T>(
        &self,
        site: Site,
        dest: &Path,
        fill: impl FnOnce(&mut dyn Write) -> Result<T>,
    ) -> Result<T> {
        self.write_atomic_with(site, dest, Attrs::default(), fill)
    }

    fn write_atomic_with<T>(
        &self,
        site: Site,
        dest: &Path,
        attrs: Attrs,
        fill: impl FnOnce(&mut dyn Write) -> Result<T>,
    ) -> Result<T> {
        let dir = dest.parent().unwrap_or(Path::new("."));
        self.create_dir_all(site, dir)?;
        let tmp = dir.join(format!("{TMP_PREFIX}{}", crate::model::new_ulid()));
        let done = self
            .create_file(site, &tmp, attrs, fill)
            .and_then(|out| self.rename(site, &tmp, dest).map(|()| out));
        if done.is_err() {
            // Best effort: a leftover temp file is harmless and swept later.
            let _ = self.remove_file(site, &tmp);
        }
        done
    }

    /// Atomically replace `dest` with `bytes`.
    pub fn write_bytes(&self, site: Site, dest: &Path, bytes: &[u8]) -> Result<()> {
        self.write_atomic(site, dest, |w| w.write_all(bytes).at(dest))
    }

    /// Atomically replace `dest` with `bytes`, readable by its owner only (0600).
    /// On Windows the file inherits the ACL of its folder.
    pub fn write_private(&self, site: Site, dest: &Path, bytes: &[u8]) -> Result<()> {
        let attrs = Attrs { mode: Some(0o600), ..Attrs::default() };
        self.write_atomic_with(site, dest, attrs, |w| w.write_all(bytes).at(dest))
    }

    /// Durable rename, replacing `to` if it exists.
    pub fn rename(&self, site: Site, from: &Path, to: &Path) -> Result<()> {
        self.check(site, Step::Rename).at(to)?;
        replace(from, to).at(to)?;
        for dir in [to.parent(), from.parent()].into_iter().flatten() {
            self.sync_dir(site, dir)?;
        }
        Ok(())
    }

    /// Remove a file; a missing file is not an error.
    pub fn remove_file(&self, site: Site, path: &Path) -> Result<()> {
        self.check(site, Step::Remove).at(path)?;
        ignore_missing(fs::remove_file(path)).at(path)
    }

    /// Remove a directory only if it is empty. Returns whether it is gone.
    pub fn remove_empty_dir(&self, site: Site, path: &Path) -> Result<bool> {
        self.check(site, Step::Remove).at(path)?;
        match fs::remove_dir(path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty => Ok(false),
            Err(e) => Err(e).at(path),
        }
    }

    /// Remove an engine-owned staging directory. Refuses any other path.
    pub fn remove_staging(&self, path: &Path) -> Result<()> {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        if !name.is_some_and(|n| n.starts_with(STAGING_PREFIX)) {
            return Err(crate::Error::Invalid(format!(
                "not a staging directory: {}",
                path.display()
            )));
        }
        self.check(Site::Staging, Step::Remove).at(path)?;
        ignore_missing(fs::remove_dir_all(path)).at(path)
    }

    /// Update a file's mtime to now (used to mark a deduplicated blob as fresh).
    pub fn touch(&self, site: Site, path: &Path, now: SystemTime) -> Result<()> {
        self.check(site, Step::Meta).at(path)?;
        let f = File::options().append(true).open(path).at(path)?;
        f.set_modified(now).at(path)
    }

    /// Fsync a directory so a rename or unlink in it is durable. No-op on
    /// Windows, where the rename itself is write-through.
    pub fn sync_dir(&self, site: Site, dir: &Path) -> Result<()> {
        self.check(site, Step::DirSync).at(dir)?;
        #[cfg(unix)]
        File::open(dir).and_then(|f| f.sync_all()).at(dir)?;
        Ok(())
    }
}

fn ignore_missing(r: io::Result<()>) -> io::Result<()> {
    match r {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

#[cfg(unix)]
fn replace(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

#[cfg(windows)]
fn replace(from: &Path, to: &Path) -> io::Result<()> {
    atomicwrites::replace_atomic(from, to)
}

fn apply_attrs(file: &File, attrs: Attrs) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt, fchown};
        // chown before chmod: chown may clear mode bits.
        if let Some(gid) = attrs.gid
            && file.metadata()?.gid() != gid
        {
            fchown(file, None, Some(gid))?;
        }
        if let Some(mode) = attrs.mode {
            file.set_permissions(fs::Permissions::from_mode(mode & 0o777))?;
        }
    }
    if let Some(t) = attrs.mtime {
        file.set_modified(t)?;
    }
    Ok(())
}

struct HookedWriter<'a> {
    file: File,
    fsx: &'a Fsx,
    site: Site,
}

impl Write for HookedWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Err(e) = self.fsx.check(self.site, Step::Write) {
            // Simulate a torn write: part of the data reached the disk.
            let _ = self.file.write_all(&buf[..buf.len() / 2]);
            return Err(e);
        }
        self.file.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FailAt(Step);
    impl FaultHook for FailAt {
        fn check(&self, p: Point) -> io::Result<()> {
            if p.step == self.0 { Err(io::ErrorKind::StorageFull.into()) } else { Ok(()) }
        }
    }
    use crate::seam::FaultHook;

    #[test]
    fn s1_failed_atomic_write_keeps_old_content() {
        for step in [Step::Create, Step::Write, Step::Meta, Step::Sync, Step::Rename] {
            let dir = tempfile::tempdir().unwrap();
            let f = dir.path().join("f");
            fs::write(&f, b"old").unwrap();
            let fsx = Fsx::new(Arc::new(FailAt(step)));
            assert!(fsx.write_bytes(Site::Live, &f, b"new content").is_err());
            assert_eq!(fs::read(&f).unwrap(), b"old", "{step:?}");
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "temp left: {step:?}");
        }
    }

    #[test]
    fn remove_staging_refuses_other_directories() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Fsx::default().remove_staging(dir.path()).is_err());
        assert!(dir.path().exists());
    }
}
