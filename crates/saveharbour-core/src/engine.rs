//! Engine façade: owns the lock, the device identity and the store, and makes
//! sure interrupted restores are recovered before anything else happens.

use crate::capture::{Captured, capture, commit, read_stable};
use crate::error::{Error, IoExt, Result};
use crate::fsx::Fsx;
use crate::model::{FileEntry, SaveSet, Snapshot, Trigger, new_ulid, same_files, valid_id};
use crate::platform::{RealSystem, RunningDetector, System, UnknownDetector};
use crate::resolve::scan;
use crate::restore::{self, Change, Context, Recovery, RestoreReport};
use crate::seam::{Clock, Hook, NoFaults, Site, SystemClock};
use crate::store::{GcReport, Retention, Store, VerifyReport};
use crate::sync::SyncState;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::{self, File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use time::OffsetDateTime;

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
    /// The user's name for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

/// The saves as they are now.
pub(crate) enum Current {
    /// This snapshot, which is also the head.
    Saved(Box<Snapshot>),
    /// No save files; `had_saves` if there were some before.
    NoSaves { had_saves: bool },
}

/// A snapshot made by sync, from files that are already in the store.
pub(crate) struct Version<'a> {
    pub of: &'a Snapshot,
    pub device_id: &'a str,
    pub created_at: OffsetDateTime,
    pub skew_ms: i64,
    pub trigger: Trigger,
    pub tags: Vec<String>,
}

/// An open engine: the only writer on this machine (one per state directory).
pub struct Engine {
    opts: Options,
    fsx: Fsx,
    store: Store,
    device_name: Option<String>,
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
        let device = device_identity(&opts.state_dir, &fsx)?;
        let store =
            Store::open(&opts.store_dir, &device.device_id, fsx.clone(), opts.clock.clone())?;
        let device_name = device.name;
        let mut e = Self { opts, fsx, store, device_name, recovered: Vec::new(), _lock: lock };
        // Damaged sync state must not stop local backups.
        e.store.set_skew(e.sync_state().unwrap_or_default().skew);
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
        self.store.write_device(self.device_name(), std::env::consts::OS)?;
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
            && same_files(&cur.files, &files)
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
        let replaced = self
            .in_use()
            .and_then(|in_use| self.store.replace_automatic(game, &snapshot.id, &in_use))
            .and_then(|old| {
                self.store.write_device(self.device_name(), std::env::consts::OS)?;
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
        let in_use = self.in_use()?;
        self.store.gc(policy, &in_use, dry_run)
    }

    /// Display name of this device.
    pub fn device_name(&self) -> &str {
        self.device_name.as_deref().unwrap_or(&self.opts.device_name)
    }

    /// Change the display name. The id stays.
    pub fn rename_device(&mut self, name: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
            return Err(Error::Invalid(format!("device name {name:?}")));
        }
        self.write_identity(self.store.device_id(), Some(name))?;
        self.device_name = Some(name.to_owned());
        Ok(())
    }

    /// Continue as a device that existed before, e.g. after a reinstall. Must not
    /// be one that is still in use elsewhere.
    ///
    /// What that device last uploaded counts as another device's work until it
    /// has been synced with, so nothing of it is overwritten.
    pub fn adopt_device(&mut self, id: &str) -> Result<()> {
        let old = &self.store;
        if id == old.device_id() {
            return Ok(());
        }
        let new = Store::open(old.root(), id, self.fsx.clone(), self.opts.clock.clone())?;
        new.set_skew(old.skew());
        for game in old.games_with_head()? {
            if let (Some(h), None) = (old.head(&game)?, new.head(&game)?) {
                new.set_head(&game, &h.snapshot_id, h.base_id)?;
            }
        }
        // From here on it is done: sync state of another id is never used.
        self.write_identity(id, self.device_name.as_deref())?;
        self.store = new;
        Ok(())
    }

    fn write_identity(&self, id: &str, name: Option<&str>) -> Result<()> {
        let id = DeviceIdentity { device_id: id.to_owned(), name: name.map(str::to_owned) };
        write_device_json(&self.opts.state_dir, &self.fsx, &id)
    }

    /// The saves as they are now, snapshotted if they differ from the head (S10).
    pub(crate) fn current(&self, set: &SaveSet) -> Result<Current> {
        self.store.check_present()?;
        let ctx = self.ready(&set.game_id)?;
        ctx.check_idle(set)?;
        let game = &set.game_id;
        let head = self.store.head(game)?;
        let none = Current::NoSaves { had_saves: head.is_some() };
        if scan(set)?.files.is_empty() {
            return Ok(none);
        }
        ctx.check_space(self.store.root(), SNAPSHOT_FLOOR)?;
        let (_, files) = read_stable(&self.store, set)?;
        if files.is_empty() {
            return Ok(none);
        }
        ctx.check_idle(set)?;
        if let Some(h) = &head
            && let Ok(cur) = self.store.snapshot(game, &h.snapshot_id)
            && same_files(&cur.files, &files)
        {
            return Ok(Current::Saved(Box::new(cur)));
        }
        let rev = self.opts.manifest_rev.clone();
        let snapshot = commit(&self.store, set, Trigger::Exit, rev, files)?;
        self.store.set_head(game, &snapshot.id, head.and_then(|h| h.base_id))?;
        Ok(Current::Saved(Box::new(snapshot)))
    }

    /// S2.
    pub(crate) fn check_idle(&self, set: &SaveSet) -> Result<()> {
        self.ctx().check_idle(set)
    }

    /// Restore, provided that the saves are still `expected`.
    pub(crate) fn restore_over(
        &self,
        set: &SaveSet,
        snapshot_id: &str,
        expected: &[FileEntry],
    ) -> Result<RestoreReport> {
        let ctx = self.ready(&set.game_id)?;
        restore::restore_expecting(&ctx, set, snapshot_id, Some(expected))
    }

    pub(crate) fn any_excluded(&self, set: &SaveSet, snap: &Snapshot) -> Result<bool> {
        restore::any_excluded(set, snap)
    }

    /// Commit `v` as a child of the snapshot it is a version of.
    pub(crate) fn commit_version(&self, v: Version<'_>) -> Result<Snapshot> {
        let snap = Snapshot {
            id: new_ulid(),
            device_id: v.device_id.to_owned(),
            parent: Some(v.of.id.clone()),
            created_at: v.created_at,
            skew_ms: v.skew_ms,
            trigger: v.trigger,
            tags: v.tags,
            engine: env!("CARGO_PKG_VERSION").to_owned(),
            ..v.of.clone()
        };
        self.store.commit(&snap)?;
        Ok(snap)
    }

    /// Sync state of this device; empty if there is none yet.
    pub(crate) fn sync_state(&self) -> Result<SyncState> {
        let path = self.opts.state_dir.join("sync.json");
        let fresh =
            SyncState { device_id: self.store.device_id().to_owned(), ..Default::default() };
        match fs::read(&path) {
            Ok(b) => {
                let state: SyncState = serde_json::from_slice(&b)
                    .map_err(|e| Error::Integrity(format!("{}: {e}", path.display())))?;
                // The clock is the machine's, whatever the device is called.
                let same = state.device_id == fresh.device_id;
                Ok(if same { state } else { SyncState { skew: state.skew, ..fresh } })
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(fresh),
            Err(e) => Err(e).at(&path),
        }
    }

    pub(crate) fn save_sync_state(&self, state: &SyncState) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(state).map_err(|e| Error::parse("sync", e))?;
        self.fsx.write_bytes(Site::State, &self.opts.state_dir.join("sync.json"), &bytes)
    }

    /// Snapshots that interrupted restores and sync still need.
    fn in_use(&self) -> Result<HashSet<String>> {
        let mut ids = restore::referenced_snapshots(&self.journal_dir())?;
        ids.extend(self.sync_state()?.snapshots());
        Ok(ids)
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
    take_named_lock(state, "store.lock", "another SaveHarbour process is running")
}

/// Lock held by a running `watch` for its whole life, so only one daemon
/// exists. The store lock is taken per operation instead, which lets the
/// plugin snapshot and restore while the daemon is idle.
pub fn instance_lock(state: &Path) -> Result<File> {
    fs::create_dir_all(state).at(state)?;
    take_named_lock(state, "watch.lock", "another SaveHarbour watch is running")
}

/// State of a lock file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case", tag = "state")]
pub enum LockState {
    /// Nobody has it.
    Free,
    /// Somebody has it.
    Held {
        /// Who, as far as this system says.
        pid: Option<u32>,
        /// Name of that process.
        program: Option<String>,
    },
}

/// Who holds the engine's lock, and who that of `watch`. Creates nothing. Taken
/// for an instant if it is free.
pub fn lock_states(state: &Path) -> Result<(LockState, LockState)> {
    Ok((lock_state(&state.join("store.lock"))?, lock_state(&state.join("watch.lock"))?))
}

fn lock_state(path: &Path) -> Result<LockState> {
    if let Some(pid) = lock_owner(path) {
        let program = fs::read_to_string(format!("/proc/{pid}/comm")).ok();
        let program = program.map(|p| p.trim().to_owned());
        return Ok(LockState::Held { pid: Some(pid), program });
    }
    let f = match File::options().read(true).write(true).open(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(LockState::Free),
        r => r.at(path)?,
    };
    match f.try_lock() {
        Ok(()) => Ok(LockState::Free),
        Err(TryLockError::WouldBlock) => Ok(LockState::Held { pid: None, program: None }),
        Err(TryLockError::Error(e)) => Err(e).at(path),
    }
}

/// From `/proc/locks`: `1: FLOCK  ADVISORY  WRITE 4242 08:01:131 0 EOF`. The
/// device is in hexadecimal.
#[cfg(target_os = "linux")]
fn lock_owner(path: &Path) -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    let m = fs::metadata(path).ok()?;
    let text = fs::read_to_string("/proc/locks").ok()?;
    let (major, minor) = (rustix::fs::major(m.dev()), rustix::fs::minor(m.dev()));
    owner_in(&text, &format!("{major:02x}:{minor:02x}:{}", m.ino()))
}

#[cfg(not(target_os = "linux"))]
fn lock_owner(_: &Path) -> Option<u32> {
    None
}

#[cfg(target_os = "linux")]
fn owner_in(locks: &str, file: &str) -> Option<u32> {
    locks.lines().find_map(|l| {
        let mut words = l.split_whitespace().skip(1);
        // Waiting for it is shown as `1: -> FLOCK …`.
        (words.next()? == "FLOCK").then_some(())?;
        let pid = words.nth(2)?.parse().ok().filter(|p| *p != 0)?;
        (words.next()? == file).then_some(pid)
    })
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

fn device_identity(state: &Path, fsx: &Fsx) -> Result<DeviceIdentity> {
    let path = state.join("device.json");
    match fs::read(&path) {
        // A damaged identity is an error: silently minting a new one would make
        // this look like a different device.
        Ok(b) => serde_json::from_slice(&b)
            .map_err(|e| Error::Integrity(format!("{}: {e}", path.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let device_id = format!("d-{}", uuid::Uuid::new_v4().simple());
            let id = DeviceIdentity { device_id, name: None };
            write_device_json(state, fsx, &id)?;
            Ok(id)
        }
        Err(e) => Err(e).at(&path),
    }
}

fn write_device_json(state: &Path, fsx: &Fsx, id: &DeviceIdentity) -> Result<()> {
    if !valid_id(&id.device_id) {
        return Err(Error::Invalid(format!("device id {:?}", id.device_id)));
    }
    let bytes = serde_json::to_vec_pretty(id).map_err(|e| Error::parse("device", e))?;
    fsx.write_bytes(Site::State, &state.join("device.json"), &bytes)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn lock_owner_is_found_by_file() {
        let locks = "1: POSIX  ADVISORY  WRITE 11 08:01:131 0 EOF\n\
                     2: -> FLOCK  ADVISORY  WRITE 12 08:01:131 0 EOF\n\
                     3: FLOCK  ADVISORY  WRITE 13 08:01:1310 0 EOF\n\
                     4: FLOCK  ADVISORY  WRITE 14 08:01:131 0 EOF\n";
        assert_eq!(owner_in(locks, "08:01:131"), Some(14));
        assert_eq!(owner_in(locks, "08:01:13"), None);
        assert_eq!(owner_in("", "08:01:131"), None);
    }

    #[test]
    fn held_locks_are_seen() {
        let dir = tempfile::tempdir().unwrap();
        let free = (LockState::Free, LockState::Free);
        assert_eq!(lock_states(dir.path()).unwrap(), free);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        let held = take_lock(dir.path()).unwrap();
        let (store, watch) = lock_states(dir.path()).unwrap();
        assert!(matches!(store, LockState::Held { .. }), "{store:?}");
        assert_eq!(watch, LockState::Free);
        drop(held);
        assert_eq!(lock_states(dir.path()).unwrap(), free);
    }
}
