//! Content-addressed snapshot store (§7). Never imports `platform`.
//!
//! The caller must hold the engine lock; the store itself assumes a single
//! writer per device and tolerates other devices on a shared folder.

mod blob;
mod gc;
mod retention;
mod verify;

pub(crate) use blob::hash_reader;
pub use gc::{GC_GRACE, GcReport, LEASE_TIME, Lease};
pub use retention::{CONFLICT_LOSER_FLOOR, PRE_RESTORE_FLOOR, Retention, protected, prunable};
pub use verify::{BlobProblem, VerifyReport};

use crate::error::{Error, IoExt, Result};
use crate::fsx::Fsx;
use crate::model::{Head, Snapshot, valid_id};
use crate::seam::{Clock, Site};
use crate::skew::Skew;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};

/// Store format version.
pub const FORMAT: u32 = 1;

#[derive(Serialize, Deserialize)]
struct StoreFile {
    format: u32,
    created_by: String,
    created_at: String,
}

/// `devices/<id>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceFile {
    /// Display name.
    pub name: String,
    /// OS name.
    pub platform: String,
    /// Last write.
    #[serde(with = "time::serde::rfc3339")]
    pub last_seen: time::OffsetDateTime,
    /// Clock skew, smoothed.
    pub clock_skew_ms: i64,
    /// The measurements behind it, so that others can judge it.
    #[serde(default)]
    pub skew_samples_ms: Vec<i64>,
}

/// A snapshot manifest that could not be used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BadSnapshot {
    /// Path relative to the store.
    pub path: String,
    /// Why.
    pub reason: String,
}

/// An open store.
#[derive(Clone)]
pub struct Store {
    root: PathBuf,
    device_id: String,
    fsx: Fsx,
    clock: Arc<dyn Clock>,
    skew: Arc<RwLock<Skew>>,
}

impl Store {
    /// Open or initialise the store at `root`.
    pub fn open(root: &Path, device_id: &str, fsx: Fsx, clock: Arc<dyn Clock>) -> Result<Self> {
        if !valid_id(device_id) {
            return Err(Error::Invalid(format!("device id {device_id:?}")));
        }
        let store = Self {
            root: root.to_owned(),
            device_id: device_id.to_owned(),
            fsx,
            clock,
            skew: Arc::default(),
        };
        let path = root.join("STORE.json");
        match read_json::<StoreFile>(&path)? {
            Some(f) if f.format == FORMAT => {}
            Some(f) => {
                return Err(Error::Invalid(format!("store format {} is not supported", f.format)));
            }
            None => {
                // Never adopt a folder that already holds something else.
                let used = fs::read_dir(root).is_ok_and(|mut d| {
                    d.any(|e| {
                        e.is_ok_and(|e| {
                            !crate::fsx::is_engine_name(&e.file_name().to_string_lossy())
                        })
                    })
                });
                if used {
                    return Err(Error::Invalid(format!(
                        "{} is not empty and is not a SaveHarbour store",
                        root.display()
                    )));
                }
                let created_at = store.clock.now();
                let created_at = created_at
                    .format(&time::format_description::well_known::Rfc3339)
                    .map_err(|e| Error::parse("clock", e))?;
                let created_by = format!("saveharbour {}", env!("CARGO_PKG_VERSION"));
                store.write_json(
                    Site::State,
                    &path,
                    &StoreFile { format: FORMAT, created_by, created_at },
                )?;
            }
        }
        Ok(store)
    }

    /// Whether the store is still there. A mount point whose disk or share went
    /// away is an ordinary empty folder, which must not be written to.
    pub fn check_present(&self) -> Result<()> {
        match read_json::<StoreFile>(&self.root.join("STORE.json"))? {
            Some(_) => Ok(()),
            None => Err(Error::Offline(self.root.display().to_string())),
        }
    }

    /// Store directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// This device.
    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    /// Store clock.
    pub fn now(&self) -> time::OffsetDateTime {
        self.clock.now()
    }

    /// Clock skew, as recorded in new snapshots.
    pub fn skew(&self) -> Skew {
        self.skew.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub(crate) fn set_skew(&self, skew: Skew) {
        *self.skew.write().unwrap_or_else(PoisonError::into_inner) = skew;
    }

    fn snapshot_path(&self, game: &str, id: &str) -> Result<PathBuf> {
        if !valid_id(game) || !valid_id(id) {
            return Err(Error::Invalid(format!("snapshot {game:?}/{id:?}")));
        }
        Ok(self.root.join("snapshots").join(game).join(format!("{id}.json")))
    }

    /// Commit a snapshot. Every blob must already be present (S8: never
    /// overwrites an existing manifest).
    pub fn commit(&self, snap: &Snapshot) -> Result<()> {
        snap.validate(&snap.game_id, &snap.id)?;
        let path = self.snapshot_path(&snap.game_id, &snap.id)?;
        if path.exists() {
            return Err(Error::Integrity(format!("snapshot {} already exists", snap.id)));
        }
        for f in &snap.files {
            if !self.blob_path(&f.hash).is_file() {
                return Err(Error::Integrity(format!("blob {} missing at commit", f.hash)));
            }
        }
        self.write_json(Site::Snapshot, &path, snap)
    }

    /// [`Store::commit`] a snapshot another device made. One that is already here
    /// is left alone (S8), but has to be the same.
    pub fn import(&self, snap: &Snapshot) -> Result<()> {
        match self.snapshot(&snap.game_id, &snap.id) {
            Ok(here) if here == *snap => Ok(()),
            Ok(_) => Err(Error::Integrity(format!("snapshot {} differs", snap.id))),
            Err(Error::NotFound(_)) => self.commit(snap),
            Err(e) => Err(e),
        }
    }

    /// Load and validate a snapshot.
    pub fn snapshot(&self, game: &str, id: &str) -> Result<Snapshot> {
        let path = self.snapshot_path(game, id)?;
        let s: Snapshot =
            read_json(&path)?.ok_or_else(|| Error::NotFound(format!("snapshot {id} of {game}")))?;
        s.validate(game, id)?;
        Ok(s)
    }

    /// All readable snapshots, oldest first, plus the unreadable ones.
    pub fn snapshots(&self, game: Option<&str>) -> Result<(Vec<Snapshot>, Vec<BadSnapshot>)> {
        let (mut good, mut bad) = (Vec::new(), Vec::new());
        for dir in list(&self.root.join("snapshots"))? {
            let name = file_name(&dir);
            if game.is_some_and(|g| g != name) || !dir.is_dir() {
                continue;
            }
            for f in list(&dir)? {
                let file = file_name(&f);
                let Some(id) = file.strip_suffix(".json") else { continue };
                match self.snapshot(&name, id) {
                    Ok(s) => good.push(s),
                    Err(e) => bad.push(BadSnapshot {
                        path: format!("snapshots/{name}/{file}"),
                        reason: e.to_string(),
                    }),
                }
            }
        }
        good.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        Ok((good, bad))
    }

    fn head_path(&self, game: &str, device: &str) -> Result<PathBuf> {
        if !valid_id(game) || !valid_id(device) {
            return Err(Error::Invalid(format!("head {game:?}/{device:?}")));
        }
        Ok(self.root.join("heads").join(game).join(format!("{device}.json")))
    }

    /// This device's head for a game.
    pub fn head(&self, game: &str) -> Result<Option<Head>> {
        read_json(&self.head_path(game, &self.device_id)?)
    }

    /// Update this device's head (S8: a device can only write its own).
    pub fn set_head(&self, game: &str, snapshot_id: &str, base_id: Option<String>) -> Result<()> {
        let head =
            Head { snapshot_id: snapshot_id.to_owned(), base_id, updated_at: self.clock.now() };
        self.write_json(Site::Head, &self.head_path(game, &self.device_id)?, &head)
    }

    /// Games this device has a head for.
    pub fn games_with_head(&self) -> Result<Vec<String>> {
        let mut out = Vec::new();
        for dir in list(&self.root.join("heads"))? {
            if dir.join(format!("{}.json", self.device_id)).is_file() {
                out.push(file_name(&dir));
            }
        }
        Ok(out)
    }

    /// Every device's head, as `(game, head)`. Fails if any is unreadable.
    pub fn all_heads(&self) -> Result<Vec<(String, Head)>> {
        let mut out = Vec::new();
        for dir in list(&self.root.join("heads"))? {
            for f in list(&dir)? {
                if file_name(&f).ends_with(".json")
                    && let Some(h) = read_json(&f)?
                {
                    out.push((file_name(&dir), h));
                }
            }
        }
        Ok(out)
    }

    /// Record this device in the store.
    pub fn write_device(&self, name: &str, platform: &str) -> Result<()> {
        let file = self.device_file(name, platform);
        let path = self.root.join("devices").join(format!("{}.json", self.device_id));
        self.write_json(Site::State, &path, &file)
    }

    /// Devices recorded in the store, by id. Unreadable ones are left out.
    pub fn devices(&self) -> Result<Vec<(String, DeviceFile)>> {
        let mut out = Vec::new();
        for f in list(&self.root.join("devices"))? {
            let name = file_name(&f);
            if let Some(id) = name.strip_suffix(".json").filter(|id| valid_id(id))
                && let Ok(Some(file)) = read_json(&f)
            {
                out.push((id.to_owned(), file));
            }
        }
        Ok(out)
    }

    /// What this device says about itself.
    pub fn device_file(&self, name: &str, platform: &str) -> DeviceFile {
        let skew = self.skew();
        DeviceFile {
            name: name.to_owned(),
            platform: platform.to_owned(),
            last_seen: self.clock.now(),
            clock_skew_ms: skew.smoothed_ms(),
            skew_samples_ms: skew.samples_ms().to_vec(),
        }
    }

    fn write_json<T: Serialize>(&self, site: Site, path: &Path, value: &T) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(value).map_err(|e| Error::parse("json", e))?;
        self.fsx.write_bytes(site, path, &bytes)
    }
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match fs::read(path) {
        Ok(b) => serde_json::from_slice(&b)
            .map(Some)
            .map_err(|e| Error::Integrity(format!("{}: {e}", path.display()))),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).at(path),
    }
}

/// Sorted entries, without engine temp files. A missing directory is empty; any
/// other failure is an error (GC must never mistake "unreadable" for "empty").
fn list(dir: &Path) -> Result<Vec<PathBuf>> {
    let iter = match fs::read_dir(dir) {
        Ok(i) => i,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).at(dir),
    };
    let mut v = iter.map(|e| e.map(|e| e.path())).collect::<std::io::Result<Vec<_>>>().at(dir)?;
    v.retain(|p| !crate::fsx::is_engine_name(&file_name(p)));
    v.sort();
    Ok(v)
}

fn file_name(p: &Path) -> String {
    p.file_name().unwrap_or_default().to_string_lossy().into_owned()
}
