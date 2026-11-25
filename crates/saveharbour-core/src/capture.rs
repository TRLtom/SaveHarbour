//! Take a snapshot of a save set. Opens save files read-only (S7).

use crate::error::{Error, IoExt, Result};
use crate::model::{FileEntry, Hash, SaveSet, Snapshot, Trigger, new_ulid};
use crate::resolve::{LiveFile, Scan, scan};
use crate::store::Store;
use std::fs;
use std::time::Duration;

const ATTEMPTS: u32 = 3;

/// A committed snapshot together with where its files are right now.
#[derive(Debug)]
pub struct Captured {
    /// The snapshot.
    pub snapshot: Snapshot,
    /// What was scanned; `files` parallels `snapshot.files`.
    pub scan: Scan,
}

/// Snapshot `set` and commit it. All or nothing: one unreadable or constantly
/// changing file fails the whole snapshot.
pub fn capture(
    store: &Store,
    set: &SaveSet,
    trigger: Trigger,
    manifest_rev: Option<String>,
) -> Result<Captured> {
    let (scan, files) = read_stable(store, set)?;
    let snapshot = commit(store, set, trigger, manifest_rev, files)?;
    Ok(Captured { snapshot, scan })
}

/// Commit what [`read_stable`] read.
pub(crate) fn commit(
    store: &Store,
    set: &SaveSet,
    trigger: Trigger,
    manifest_rev: Option<String>,
    files: Vec<FileEntry>,
) -> Result<Snapshot> {
    let snapshot = Snapshot {
        schema: Snapshot::SCHEMA,
        id: new_ulid(),
        game_id: set.game_id.clone(),
        device_id: store.device_id().to_owned(),
        parent: store.head(&set.game_id)?.map(|h| h.snapshot_id),
        created_at: store.now(),
        skew_ms: store.skew().smoothed_ms(),
        trigger,
        tags: Vec::new(),
        engine: env!("CARGO_PKG_VERSION").to_owned(),
        manifest_rev,
        files,
        patterns: set.patterns.clone(),
    };
    store.commit(&snapshot)?;
    Ok(snapshot)
}

/// Read everything, then scan again: the set must not have changed meanwhile,
/// otherwise files from two different game states would be mixed.
pub(crate) fn read_stable(store: &Store, set: &SaveSet) -> Result<(Scan, Vec<FileEntry>)> {
    let mut changed = None;
    for attempt in 0..ATTEMPTS {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(200));
        }
        let before = scan(set)?;
        let entries: Result<Vec<_>> = before.files.iter().map(|f| read_file(store, f)).collect();
        match entries {
            Ok(entries) => {
                let after = scan(set)?;
                match first_difference(&before, &after) {
                    None => return Ok((before, entries)),
                    Some(p) => changed = Some(Error::Changed(p)),
                }
            }
            Err(e @ Error::Changed(_)) => changed = Some(e),
            Err(e) if is_locked(&e) => {
                changed = Some(e);
                std::thread::sleep(Duration::from_secs(3));
            }
            Err(e) => return Err(e),
        }
    }
    Err(changed.unwrap_or_else(|| Error::NotFound(set.title.clone())))
}

fn read_file(store: &Store, f: &LiveFile) -> Result<FileEntry> {
    let (hash, size): (Hash, u64) = store.put_file(&f.path)?;
    let meta = fs::metadata(&f.path).at(&f.path)?;
    if size != f.size || meta.len() != f.size || meta.modified().at(&f.path)? != f.mtime {
        return Err(Error::Changed(f.path.clone()));
    }
    Ok(FileEntry { path: f.stored.clone(), hash, size, mtime: f.mtime.into(), mode: mode(&meta) })
}

fn first_difference(a: &Scan, b: &Scan) -> Option<std::path::PathBuf> {
    let missing =
        |x: &Scan, y: &Scan| x.files.iter().find(|f| !y.files.contains(f)).map(|f| f.path.clone());
    missing(a, b).or_else(|| missing(b, a))
}

#[cfg(unix)]
fn mode(meta: &fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    Some(meta.permissions().mode() & 0o777)
}

#[cfg(not(unix))]
fn mode(_: &fs::Metadata) -> Option<u32> {
    None
}

/// Windows sharing or lock violation (R8). Always false elsewhere.
pub(crate) fn is_locked(e: &Error) -> bool {
    cfg!(windows)
        && matches!(e, Error::Io { source, .. } if matches!(source.raw_os_error(), Some(32 | 33)))
}
