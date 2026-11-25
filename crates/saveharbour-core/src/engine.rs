//! Engine façade: owns the lock, the device identity and the store, and makes
//! sure interrupted restores are recovered before anything else happens.

use crate::capture::{Captured, capture, commit, read_stable};
use crate::error::{Error, IoExt, Result};
use crate::fsx::Fsx;
use crate::model::{FileEntry, SaveSet, Snapshot, Trigger};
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

/// Outcome of [`Engine::snapshot_on_exit`].
#[derive(Debug)]
pub enum ExitSnapshot {
    /// Verified and committed.
    Taken {
        /// The new snapshot.
        captured: Box<Captured>,
        /// Automatic snapshots it replaced. If they could not be removed they
        /// are removed after the next one.
        replaced: Result<Vec<String>>,
    },
    /// The saves are identical to the current snapshot.
    Unchanged {
        /// That snapshot.
        snapshot: String,
    },
    /// There are no save files.
    NoSaves,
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

    /// Automatic snapshot after a game has exited. Replaces the previous
    /// automatic one, but only once the new one is committed and its content has
    /// been read back. A game that starts meanwhile aborts it.
    pub fn snapshot_on_exit(&self, set: &SaveSet) -> Result<ExitSnapshot> {
        self.store.check_present()?;
        let ctx = self.ready(&set.game_id)?;
        ctx.check_idle(set)?;
        ctx.check_space(self.store.root(), SNAPSHOT_FLOOR)?;
        if scan(set)?.files.is_empty() {
            return Ok(ExitSnapshot::NoSaves);
        }
        let (scan, files) = read_stable(&self.store, set)?;
        if files.is_empty() {
            return Ok(ExitSnapshot::NoSaves);
        }
        ctx.check_idle(set)?;
        let game = &set.game_id;
        let head = self.store.head(game)?;
        // An unreadable current snapshot is no reason to skip a good one.
        if let Some(h) = &head
            && let Ok(cur) = self.store.snapshot(game, &h.snapshot_id)
            && same_content(&cur.files, &files)
        {
            return Ok(ExitSnapshot::Unchanged { snapshot: cur.id });
        }
        // Read back first: the previous snapshot is about to be given up for this.
        for f in &files {
            self.store.check_blob(&f.hash, Some(f.size))?;
        }
        let rev = self.opts.manifest_rev.clone();
        let snapshot = commit(&self.store, set, Trigger::Exit, rev, files)?;
        self.store.set_head(game, &snapshot.id, head.and_then(|h| h.base_id))?;
        let replaced = restore::referenced_snapshots(&self.journal_dir())
            .and_then(|in_use| self.store.replace_automatic(game, &snapshot.id, &in_use))
            .and_then(|old| {
                self.store.write_device(&self.opts.device_name, std::env::consts::OS)?;
                Ok(old)
            });
        Ok(ExitSnapshot::Taken { captured: Box::new(Captured { snapshot, scan }), replaced })
    }

    /// Recover an interrupted restore of one game now, to learn what was done.
    pub fn recover(&self, game: &str) -> Result<Option<Recovery>> {
        restore::recover_game(&self.ctx(), game)
    }

    /// The manifest later snapshots were discovered with.
    pub fn set_manifest_rev(&mut self, rev: Option<String>) {
        self.opts.manifest_rev = rev;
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

fn same_content(a: &[FileEntry], b: &[FileEntry]) -> bool {
    let key = |f: &FileEntry| (f.path.clone(), f.hash);
    let (mut a, mut b): (Vec<_>, Vec<_>) =
        (a.iter().map(key).collect(), b.iter().map(key).collect());
    a.sort();
    b.sort();
    a == b
}

fn take_lock(state: &Path) -> Result<File> {
    take_named_lock(state, "store.lock", "another SaveHarbour process is running")
}

/// Lock held by a running `watch` for its whole life, so only one daemon
/// exists. The store lock is taken per operation instead, which lets the
/// plugin snapshot and restore while the daemon is idle.
pub fn instance_lock(state: &Path) -> Result<File> {
    fs::create_dir_all(state).at(state)?;
    take_named_lock(state, "watch.lock", "another SaveHarbour watch is running")
}

fn take_named_lock(state: &Path, name: &str, busy: &str) -> Result<File> {
    let path = state.join(name);
    let f = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .at(&path)?;
    match f.try_lock() {
        Ok(()) => Ok(f),
        Err(TryLockError::WouldBlock) => Err(Error::Locked(busy.into())),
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
