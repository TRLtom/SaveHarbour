//! Engine façade: owns the lock, the device identity and the store, and makes
//! sure interrupted restores are recovered before anything else happens.

use crate::capture::{Captured, capture};
use crate::error::{Error, IoExt, Result};
use crate::fsx::Fsx;
use crate::model::{SaveSet, Snapshot, Trigger};
use crate::platform::{RealSystem, RunningDetector, System, UnknownDetector};
use crate::resolve::scan;
use crate::restore::{self, Change, Context, Recovery, RestoreReport};
use crate::seam::{Clock, Hook, NoFaults, Site, SystemClock};
use crate::store::{GcReport, Retention, Store, VerifyReport};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// S13: a snapshot needs at least this much free space in the store.
pub const SNAPSHOT_FLOOR: u64 = 500 * 1000 * 1000;

/// How to open an engine. The seams default to the real world.
pub struct Options {
    /// `device.json`, lock and journal live here.
    pub state_dir: PathBuf,
    /// Snapshot store.
    pub store_dir: PathBuf,
    /// Display name of this device.
    pub device_name: String,
    /// Recorded in snapshots.
    pub manifest_rev: Option<String>,
    /// Process watcher.
    pub detector: Arc<dyn RunningDetector>,
    /// Privileges and disk space.
    pub system: Arc<dyn System>,
    /// Time.
    pub clock: Arc<dyn Clock>,
    /// Fault injection.
    pub hook: Hook,
}

impl Options {
    /// Production defaults.
    pub fn new(state_dir: impl Into<PathBuf>, store_dir: impl Into<PathBuf>) -> Self {
        Self {
            state_dir: state_dir.into(),
            store_dir: store_dir.into(),
            device_name: String::new(),
            manifest_rev: None,
            detector: Arc::new(UnknownDetector),
            system: Arc::new(RealSystem),
            clock: Arc::new(SystemClock),
            hook: Arc::new(NoFaults),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct DeviceIdentity {
    device_id: String,
}

/// An open engine: the only writer on this machine (one per state directory).
pub struct Engine {
    opts: Options,
    fsx: Fsx,
    store: Store,
    recovered: Vec<(String, Result<Recovery>)>,
    // Held for its OS lock, released on drop or process death.
    _lock: File,
}

impl Engine {
    /// Take the lock, open the store and recover interrupted restores.
    pub fn open(opts: Options) -> Result<Self> {
        if opts.system.is_root() {
            return Err(Error::RunningAsRoot); // S12
        }
        let fsx = Fsx::new(opts.hook.clone());
        fsx.create_dir_all(Site::State, &opts.state_dir)?;
        let lock = take_lock(&opts.state_dir)?;
        let device_id = device_id(&opts.state_dir, &fsx)?;
        let store = Store::open(&opts.store_dir, &device_id, fsx.clone(), opts.clock.clone())?;
        let mut e = Self { opts, fsx, store, recovered: Vec::new(), _lock: lock };
        e.recovered = restore::recover_all(&e.ctx())?;
        Ok(e)
    }

    /// What recovery did, or could not do, when this engine was opened.
    pub fn recovered(&self) -> &[(String, Result<Recovery>)] {
        &self.recovered
    }

    /// Read access to the store.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Back up a game. Refuses an empty save: that is more likely an unmounted
    /// disk or an uninstalled game than something worth keeping.
    pub fn snapshot(&self, set: &SaveSet, trigger: Trigger) -> Result<Captured> {
        let ctx = self.ready(&set.game_id)?;
        ctx.check_idle(set)?;
        ctx.check_space(self.store.root(), SNAPSHOT_FLOOR)?;
        if scan(set)?.files.is_empty() {
            return Err(Error::NotFound(format!("save files of {}", set.title)));
        }
        let done = capture(&self.store, set, trigger, self.opts.manifest_rev.clone())?;
        let base = self.store.head(&set.game_id)?.and_then(|h| h.base_id);
        self.store.set_head(&set.game_id, &done.snapshot.id, base)?;
        self.store.write_device(&self.opts.device_name, std::env::consts::OS)?;
        Ok(done)
    }

    /// Restore a snapshot.
    pub fn restore(&self, set: &SaveSet, snapshot_id: &str) -> Result<RestoreReport> {
        restore::restore(&self.ready(&set.game_id)?, set, snapshot_id)
    }

    /// FR-11 dry run.
    pub fn preview(&self, set: &SaveSet, snapshot_id: &str) -> Result<Vec<Change>> {
        restore::preview(set, &self.store.snapshot(&set.game_id, snapshot_id)?)
    }

    /// Snapshots of one game, or all games, oldest first.
    pub fn list(&self, game: Option<&str>) -> Result<Vec<Snapshot>> {
        Ok(self.store.snapshots(game)?.0)
    }

    /// Check the whole store.
    pub fn verify(&self) -> Result<VerifyReport> {
        self.store.verify()
    }

    /// Prune and sweep. Snapshots needed by pending recoveries are kept.
    pub fn gc(&self, policy: Retention, dry_run: bool) -> Result<GcReport> {
        let in_use = restore::referenced_snapshots(&self.journal_dir())?;
        self.store.gc(policy, &in_use, dry_run)
    }

    fn journal_dir(&self) -> PathBuf {
        self.opts.state_dir.join("journal")
    }

    /// S5: recovery comes first, for every operation on the game.
    fn ready(&self, game: &str) -> Result<Context<'_>> {
        let ctx = self.ctx();
        restore::recover_game(&ctx, game)?;
        Ok(ctx)
    }

    fn ctx(&self) -> Context<'_> {
        Context {
            store: &self.store,
            fsx: &self.fsx,
            detector: &*self.opts.detector,
            system: &*self.opts.system,
            journal_dir: self.journal_dir(),
            manifest_rev: self.opts.manifest_rev.clone(),
        }
    }
}

fn take_lock(state: &Path) -> Result<File> {
    let path = state.join("store.lock");
    let f = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .at(&path)?;
    match f.try_lock() {
        Ok(()) => Ok(f),
        Err(TryLockError::WouldBlock) => {
            Err(Error::Locked("another SaveHarbour process is running".into()))
        }
        Err(TryLockError::Error(e)) => Err(e).at(&path),
    }
}

fn device_id(state: &Path, fsx: &Fsx) -> Result<String> {
    let path = state.join("device.json");
    match fs::read(&path) {
        // A damaged identity is an error: silently minting a new one would make
        // this look like a different device.
        Ok(b) => serde_json::from_slice::<DeviceIdentity>(&b)
            .map(|d| d.device_id)
            .map_err(|e| Error::Integrity(format!("{}: {e}", path.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let id = DeviceIdentity { device_id: format!("d-{}", uuid::Uuid::new_v4().simple()) };
            let bytes = serde_json::to_vec_pretty(&id).map_err(|e| Error::parse("device", e))?;
            fsx.write_bytes(Site::State, &path, &bytes)?;
            Ok(id.device_id)
        }
        Err(e) => Err(e).at(&path),
    }
}
