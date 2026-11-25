//! A local folder: the reference implementation.

use super::{Body, Capabilities, Key, ObjectMeta, Probe, StorageBackend, check_prefix};
use crate::error::{Error, IoExt, Result};
use crate::fsx::{Fsx, TMP_PREFIX};
use crate::seam::Site;
use std::fs::{self, File, Metadata};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

/// Objects as files below a folder.
///
/// Guarantees: every write is temp file, fsync, rename, fsync of the folder
/// ([`Fsx`]), so `put` and `rename` are atomic, also when replacing, and durable
/// when they return.
pub struct LocalBackend {
    root: PathBuf,
    fsx: Fsx,
}

impl LocalBackend {
    /// `root` must exist; it is never created, as it may be a mount point.
    pub fn new(root: &Path, fsx: Fsx) -> Self {
        Self { root: root.to_owned(), fsx }
    }

    fn path(&self, key: &Key) -> Result<PathBuf> {
        self.check_present()?;
        Ok(self.root.join(key.as_str()))
    }

    fn check_present(&self) -> Result<()> {
        match self.root.is_dir() {
            true => Ok(()),
            false => Err(Error::Offline(self.root.display().to_string())),
        }
    }

    fn walk(&self, dir: &Path, prefix: &str, out: &mut Vec<ObjectMeta>) -> Result<()> {
        let entries = match fs::read_dir(dir) {
            Err(e) if missing(&e) => return Ok(()),
            r => r.at(dir)?,
        };
        for entry in entries {
            let entry = entry.at(dir)?;
            let path = entry.path();
            // Engine temp files and foreign names are not valid keys.
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let key = if prefix.is_empty() { name.into() } else { format!("{prefix}/{name}") };
            let Ok(key) = Key::new(key) else { continue };
            let kind = entry.file_type().at(&path)?;
            if kind.is_dir() {
                self.walk(&path, key.as_str(), out)?;
            } else if kind.is_file() {
                match entry.metadata() {
                    Err(e) if missing(&e) => {} // removed meanwhile
                    r => out.push(meta(key, &r.at(&path)?)),
                }
            }
        }
        Ok(())
    }
}

impl StorageBackend for LocalBackend {
    fn put(&self, key: &Key, body: Body<'_>) -> Result<()> {
        let path = self.path(key)?;
        let mut src = body.open()?;
        self.fsx.write_atomic(Site::Object, &path, |w| io::copy(&mut src, w).at(&path).map(drop))
    }

    fn get(&self, key: &Key, out: &mut dyn Write) -> Result<u64> {
        let path = self.path(key)?;
        match File::open(&path) {
            Err(e) if missing(&e) => Err(Error::NotFound(format!("object {key}"))),
            r => io::copy(&mut r.at(&path)?, out).at(&path),
        }
    }

    fn stat(&self, key: &Key) -> Result<Option<ObjectMeta>> {
        let path = self.path(key)?;
        match path.symlink_metadata() {
            Err(e) if missing(&e) => Ok(None),
            r => Ok(Some(r.at(&path)?).filter(Metadata::is_file).map(|m| meta(key.clone(), &m))),
        }
    }

    fn list(&self, prefix: &str) -> Result<Vec<ObjectMeta>> {
        check_prefix(prefix)?;
        self.check_present()?;
        let mut out = Vec::new();
        self.walk(&self.root.join(prefix), prefix, &mut out)?;
        out.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(out)
    }

    fn delete(&self, key: &Key) -> Result<()> {
        let path = self.path(key)?;
        self.fsx.remove_file(Site::Object, &path)
    }

    fn rename(&self, from: &Key, to: &Key) -> Result<()> {
        let (src, dest) = (self.path(from)?, self.path(to)?);
        if self.stat(from)?.is_none() {
            return Err(Error::NotFound(format!("object {from}")));
        }
        if let Some(dir) = dest.parent() {
            self.fsx.create_dir_all(Site::Object, dir)?;
        }
        self.fsx.rename(Site::Object, &src, &dest)
    }

    fn probe(&self) -> Result<Probe> {
        self.check_present()?;
        // Engine temp name: an empty folder must still count as empty.
        let path = self.root.join(format!("{TMP_PREFIX}probe-{}", crate::model::new_ulid()));
        self.fsx.write_bytes(Site::Object, &path, b"probe")?;
        // On a network share this is the server's clock.
        let modified = fs::metadata(&path).and_then(|m| m.modified()).at(&path);
        self.fsx.remove_file(Site::Object, &path)?;
        Ok(Probe {
            capabilities: Capabilities { atomic_replace: true, server_side_move: true },
            server_time: Some(modified?.into()),
        })
    }
}

fn meta(key: Key, m: &Metadata) -> ObjectMeta {
    ObjectMeta { key, size: m.len(), modified: m.modified().ok().map(Into::into) }
}

/// Also when a parent "folder" turns out to be a file.
fn missing(e: &io::Error) -> bool {
    matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}
