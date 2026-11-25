//! Background work: the watcher, sync, and everything the window asks for.
//!
//! The engine is opened per operation, so that the CLI and the Decky plugin can
//! work in between. Sync holds it while it transfers; whoever else needs it here
//! interrupts sync, which picks up again afterwards.

use crate::view::{Failure, Snap, State, Watch};
use crate::world::{World, lock};
use saveharbour_core::backend::{Interrupt, Interruptible, StorageBackend, Unreachable};
use saveharbour_core::config::RetentionChoice;
use saveharbour_core::engine::Engine;
use saveharbour_core::model::{SaveSet, Trigger};
use saveharbour_core::restore::Change;
use saveharbour_core::store::Retention;
use saveharbour_core::sync::{Action, BackendStatus, Choice, SyncStatus, Syncer, review};
use saveharbour_core::watch::{Catalog, Daemon, EngineTaker, Event, Listing, Timing, Wanted};
use saveharbour_core::{Error, Result};
use serde::Serialize;
use std::fs::File;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How long to wait for another process that has the engine.
const ENGINE_WAIT: Duration = Duration::from_secs(15);
/// The same for automatic snapshots, which try again by themselves.
const TAKER_WAIT: Duration = Duration::from_secs(1);
const ENGINE_POLL: Duration = Duration::from_millis(50);
/// Between syncs when nothing happens.
const SYNC_EVERY: Duration = Duration::from_secs(15 * 60);
/// After a sync that could not start or was interrupted.
const SYNC_SOON: Duration = Duration::from_secs(5);
/// Between looks at what other front ends have done.
const REFRESH_EVERY: Duration = Duration::from_secs(60);
/// Between attempts to become the one that watches.
const LOCK_EVERY: Duration = Duration::from_secs(15);
const CLEAN_EVERY: Duration = Duration::from_secs(24 * 3600);
/// A background thread that takes longer to stop is left to the OS. The store
/// survives that like any crash.
const STOP_WAIT: Duration = Duration::from_secs(10);

enum Msg {
    /// Settings have changed, or there may be something to do.
    Wake,
    /// The user asked for it: do not wait for the next retry.
    Now,
    Stop,
}

/// Result of a snapshot of every game.
#[derive(Debug, Default, Serialize)]
pub struct SnapshotAll {
    /// Games backed up.
    pub taken: usize,
    /// Games that are running, or not known not to be.
    pub running: Vec<String>,
    /// Games that failed.
    pub failed: Vec<(String, Failure)>,
}

/// Result of a restore.
#[derive(Debug, Serialize)]
pub struct Restored {
    /// Files changed.
    pub changed: usize,
    /// Restore this to undo it.
    pub pre_restore: String,
}

type Notify = Box<dyn Fn() + Send + Sync>;

/// Shared by all threads.
pub struct Service {
    world: Arc<dyn World>,
    notify: Notify,
    state: Mutex<State>,
    manifest_rev: Mutex<Option<String>>,
    syncer: Mutex<Syncer>,
    remote: Mutex<Option<Arc<Interruptible>>>,
    /// Raised while `urgent` is not zero.
    interrupt: Interrupt,
    urgent: Mutex<usize>,
    /// The store has been there: if it is not any more, its disk is gone.
    seen_store: AtomicBool,
    /// One at a time: they would only slow each other down.
    discovering: Mutex<()>,
    to_watch: Mutex<Option<Sender<Msg>>>,
    to_sync: Mutex<Option<Sender<Msg>>>,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

/// Counts somebody who needs sync out of the way.
struct Urgent<'a>(&'a Service);

impl<'a> Urgent<'a> {
    fn new(s: &'a Service) -> Self {
        s.hold();
        Self(s)
    }
}

impl Drop for Urgent<'_> {
    fn drop(&mut self) {
        self.0.unhold();
    }
}

impl Service {
    /// Not running yet.
    pub fn new(world: Arc<dyn World>, notify: Notify) -> Arc<Self> {
        let desktop = world.desktop();
        let state = State {
            configured: world.configured(),
            paused: desktop.sync_paused,
            ..State::default()
        };
        let s = Arc::new(Self {
            world,
            notify,
            state: Mutex::new(state),
            manifest_rev: Mutex::default(),
            syncer: Mutex::new(Syncer::new()),
            remote: Mutex::default(),
            interrupt: Interrupt::default(),
            urgent: Mutex::default(),
            seen_store: AtomicBool::new(false),
            discovering: Mutex::default(),
            to_watch: Mutex::default(),
            to_sync: Mutex::default(),
            threads: Mutex::default(),
        });
        if desktop.sync_paused {
            s.hold();
        }
        s
    }

    /// Start the background threads.
    pub fn start(self: &Arc<Self>) -> std::io::Result<()> {
        let (tx, rx) = channel();
        *lock(&self.to_watch) = Some(tx);
        let (tx_sync, rx_sync) = channel();
        *lock(&self.to_sync) = Some(tx_sync);
        let (a, b) = (self.clone(), self.clone());
        let spawn = |name: &str, f: Box<dyn FnOnce() + Send>| {
            std::thread::Builder::new().name(name.into()).spawn(f)
        };
        let threads = [
            spawn("watch", Box::new(move || a.watch(&rx)))?,
            spawn("sync", Box::new(move || b.sync_loop(&rx_sync)))?,
        ];
        lock(&self.threads).extend(threads);
        // Update the game list if it is old. Not waited for: it may hang on the
        // network, and only writes its cache.
        let c = self.clone();
        spawn("game-list", Box::new(move || drop(c.discover(true))))?;
        Ok(())
    }

    /// Stop in an orderly way: games that have exited are still snapshotted.
    pub fn stop(&self) {
        self.hold();
        for to in [&self.to_watch, &self.to_sync] {
            if let Some(tx) = lock(to).take() {
                let _ = tx.send(Msg::Stop);
            }
        }
        let until = Instant::now() + STOP_WAIT;
        for t in std::mem::take(&mut *lock(&self.threads)) {
            while !t.is_finished() && Instant::now() < until {
                std::thread::sleep(ENGINE_POLL);
            }
            if t.is_finished() {
                let _ = t.join();
            }
        }
        // Ends rclone.
        *lock(&self.remote) = None;
    }

    /// Read the state.
    pub fn with_state<T>(&self, f: impl FnOnce(&State) -> T) -> T {
        f(&lock(&self.state))
    }

    /// The configuration has changed.
    pub fn settings_changed(&self, backend_changed: bool) {
        let paused = self.world.desktop().sync_paused;
        let configured = self.world.configured();
        let was = {
            let mut s = lock(&self.state);
            s.configured = configured;
            if backend_changed {
                s.sync = None;
                s.sync_blocked = None;
                s.reviews.clear();
            }
            std::mem::replace(&mut s.paused, paused)
        };
        match (was, paused) {
            (false, true) => self.hold(),
            (true, false) => self.unhold(),
            _ => {}
        }
        if backend_changed {
            // Out of the way first: the sync in progress is for the old one.
            let _urgent = Urgent::new(self);
            *lock(&self.syncer) = Syncer::new();
            *lock(&self.remote) = None;
        }
        self.send(&self.to_watch, Msg::Wake);
        self.send(&self.to_sync, if backend_changed || was { Msg::Now } else { Msg::Wake });
        (self.notify)();
    }

    /// Sync without waiting for the next retry.
    pub fn sync_now(&self) {
        self.send(&self.to_sync, Msg::Now);
    }

    fn send(&self, to: &Mutex<Option<Sender<Msg>>>, msg: Msg) {
        if let Some(tx) = &*lock(to) {
            let _ = tx.send(msg);
        }
    }

    fn change<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        let out = f(&mut lock(&self.state));
        (self.notify)();
        out
    }

    fn hold(&self) {
        let mut n = lock(&self.urgent);
        *n += 1;
        self.interrupt.raise();
    }

    fn unhold(&self) {
        let mut n = lock(&self.urgent);
        *n -= 1;
        if *n == 0 {
            self.interrupt.clear();
        }
    }

    // ---- engine ---------------------------------------------------------

    fn open_once(&self, assume_idle: bool) -> Result<Engine> {
        // Opening would make a new, empty store where a disk is not mounted.
        let store = self.world.store_dir();
        if self.seen_store.load(Ordering::SeqCst) && !store.join("STORE.json").is_file() {
            return Err(Error::Offline(store.display().to_string()));
        }
        let rev = lock(&self.manifest_rev).clone();
        let engine = self.world.open(assume_idle, rev)?;
        self.seen_store.store(true, Ordering::SeqCst);
        for (game, r) in engine.recovered() {
            self.change(|s| match r {
                Ok(_) => drop(s.game_errors.remove(game)),
                Err(Error::RecoveryPending { game, cause }) => {
                    let e = Error::RecoveryPending {
                        game: game.clone(),
                        cause: Box::new(Error::Invalid(cause.to_string())),
                    };
                    s.game_errors.insert(game.clone(), e.into());
                }
                Err(e) => {
                    let f = Failure { kind: e.kind().into(), message: e.to_string() };
                    s.game_errors.insert(game.clone(), f);
                }
            });
        }
        Ok(engine)
    }

    /// Open the engine ahead of sync, waiting for short operations of others.
    fn open(&self, assume_idle: bool, patience: Duration) -> Result<Engine> {
        let _urgent = Urgent::new(self);
        let until = Instant::now() + patience;
        loop {
            match self.open_once(assume_idle) {
                Err(Error::Locked(_)) if Instant::now() < until => {
                    std::thread::sleep(ENGINE_POLL);
                }
                r => return r,
            }
        }
    }

    fn operate<T>(&self, assume_idle: bool, f: impl FnOnce(&Engine) -> Result<T>) -> Result<T> {
        let engine = self.open(assume_idle, ENGINE_WAIT)?;
        let out = f(&engine);
        self.read_history(&engine);
        out
    }

    fn read_history(&self, engine: &Engine) {
        match engine.store().snapshots(None) {
            Ok((good, bad)) => self.change(|s| {
                s.history = Some(good.iter().map(Snap::from).collect());
                s.unreadable = bad.len();
                s.store_error = None;
            }),
            Err(e) => self.change(|s| s.store_error = Some(e.into())),
        }
    }

    /// What other front ends have done. Never gets in anybody's way.
    fn refresh(&self) {
        match self.open_once(false) {
            Ok(engine) => {
                self.read_history(&engine);
                self.clean_up(&engine);
            }
            Err(Error::Locked(_)) => {}
            Err(e) => self.change(|s| s.store_error = Some(e.into())),
        }
    }

    fn clean_up(&self, engine: &Engine) {
        if self.world.desktop().retention == RetentionChoice::Free {
            if let Err(e) = engine.gc(Retention::Free, false) {
                // Another device's lease is nothing to worry about.
                if !matches!(e, Error::Locked(_)) {
                    self.change(|s| s.store_error = Some(e.into()));
                }
            } else {
                self.read_history(engine);
            }
        }
    }

    // ---- what the window asks for ----------------------------------------

    /// Look for games. `refresh` may update the game list over the network.
    pub fn discover(&self, refresh: bool) -> Result<Listing> {
        // A download must not delay the look after a game has closed.
        let _one = (!refresh).then(|| lock(&self.discovering));
        match self.world.discover(refresh) {
            Ok(found) => {
                *lock(&self.manifest_rev) = found.manifest_rev;
                self.change(|s| {
                    s.listing = Some(found.listing.clone());
                    s.discovery_error = None;
                });
                Ok(found.listing)
            }
            Err(e) => {
                let f = Failure { kind: e.kind().into(), message: e.to_string() };
                self.change(|s| s.discovery_error = Some(f));
                Err(e)
            }
        }
    }

    /// Like the CLI, from a fresh look; but better an old one than no restore.
    fn find(&self, game: &str, source: Option<&str>) -> Result<SaveSet> {
        let listing = match self.discover(false) {
            Ok(l) => l,
            Err(e) => self.with_state(|s| s.listing.clone()).ok_or(e)?,
        };
        Ok(listing.find(game, source)?.set.clone())
    }

    /// Back up one game.
    pub fn snapshot(&self, game: &str, source: Option<&str>, idle: bool) -> Result<usize> {
        let set = self.find(game, source)?;
        let n =
            self.operate(idle, |e| Ok(e.snapshot(&set, Trigger::Manual)?.snapshot.files.len()))?;
        self.change(|s| s.game_errors.remove(game));
        self.send(&self.to_sync, Msg::Wake);
        Ok(n)
    }

    /// Back up every game that has saves.
    pub fn snapshot_all(&self) -> Result<SnapshotAll> {
        let listing = self.discover(false)?;
        let mut out = SnapshotAll::default();
        let mut ids: Vec<_> = listing
            .installs
            .iter()
            .filter(|l| l.present && !l.excluded)
            .map(|l| l.set.game_id.as_str())
            .collect();
        ids.sort_unstable();
        ids.dedup();
        self.operate(false, |engine| {
            for id in ids {
                let done =
                    listing.find(id, None).and_then(|l| engine.snapshot(&l.set, Trigger::Manual));
                match done {
                    Ok(_) => {
                        out.taken += 1;
                        self.change(|s| s.game_errors.remove(id));
                    }
                    Err(Error::GameRunning { .. }) => out.running.push(id.to_owned()),
                    Err(e) => out.failed.push((id.to_owned(), e.into())),
                }
            }
            Ok(())
        })?;
        self.send(&self.to_sync, Msg::Wake);
        Ok(out)
    }

    /// Show failures of a snapshot nobody was looking at.
    pub fn note_failures(&self, all: &SnapshotAll) {
        self.change(|s| s.game_errors.extend(all.failed.iter().cloned()));
    }

    /// What a restore would change.
    pub fn preview(&self, game: &str, source: Option<&str>, id: &str) -> Result<Vec<Change>> {
        let set = self.find(game, source)?;
        self.operate(false, |e| e.preview(&set, id))
    }

    /// Restore. The engine snapshots the current saves first.
    pub fn restore(
        &self,
        game: &str,
        source: Option<&str>,
        id: &str,
        idle: bool,
    ) -> Result<Restored> {
        let set = self.find(game, source)?;
        let r = self.operate(idle, |e| e.restore(&set, id))?;
        self.change(|s| s.game_errors.remove(game));
        self.send(&self.to_sync, Msg::Wake);
        Ok(Restored { changed: r.changes.len(), pre_restore: r.pre_restore })
    }

    /// Settle a conflict. Works offline.
    pub fn resolve(&self, game: &str, choice: Choice, idle: bool) -> Result<Action> {
        let set = self.find(game, None)?;
        let action = self.operate(idle, |e| {
            let mut syncer = lock(&self.syncer);
            let action = syncer.resolve(e, &set, choice)?;
            self.publish(e, &syncer.status(e)?);
            Ok(action)
        })?;
        self.sync_now();
        Ok(action)
    }

    // ---- watcher ---------------------------------------------------------

    fn watch(self: &Arc<Self>, rx: &Receiver<Msg>) {
        let _ = self.discover(false);
        self.refresh();
        self.sync_now();
        let mut held: Option<File> = None;
        loop {
            let auto = self.world.desktop().auto_snapshot;
            let wanted = auto || (self.world.configured() && !self.with_state(|s| s.paused));
            if !wanted {
                held = None;
            } else if held.is_none() {
                match self.world.instance_lock() {
                    Ok(f) => held = Some(f),
                    Err(Error::Locked(_)) => self.set_watch(Watch::External),
                    Err(e) => self.set_watch(Watch::Failed(e.into())),
                }
            }
            let stop = if held.is_some() && auto {
                self.run_daemon(rx)
            } else {
                if held.is_some() {
                    self.set_watch(Watch::Idle);
                } else if !wanted {
                    self.set_watch(Watch::Off);
                }
                wait(rx, LOCK_EVERY)
            };
            if stop {
                return;
            }
        }
    }

    fn set_watch(&self, watch: Watch) {
        if self.with_state(|s| s.watch != watch) {
            self.change(|s| {
                if watch != Watch::On {
                    s.running.clear();
                }
                s.watch = watch;
            });
        }
    }

    /// Until stopped (true) or turned off (false).
    fn run_daemon(self: &Arc<Self>, rx: &Receiver<Msg>) -> bool {
        let (open, rev) = (Arc::downgrade(self), Arc::downgrade(self));
        let gone = || Error::Offline("the app is closing".into());
        let mut taker = EngineTaker::new(
            move || open.upgrade().ok_or_else(gone)?.open(false, TAKER_WAIT),
            move || rev.upgrade().and_then(|s| lock(&s.manifest_rev).clone()),
        );
        let mut notices = Vec::new();
        if let Err(e) = taker.start(&mut notices) {
            self.set_watch(Watch::Failed(e.into()));
            return wait(rx, LOCK_EVERY);
        }
        notices.iter().for_each(|e| self.on_event(e));
        self.set_watch(Watch::On);
        let catalog = Looks(Arc::downgrade(self));
        let detector = self.world.detector();
        let mut daemon =
            Daemon::new(catalog, taker, detector, Timing::default(), Wanted::default());
        let start = Instant::now();
        let stop = loop {
            let delay = daemon.tick(start.elapsed(), &mut |e| self.on_event(&e));
            match rx.recv_timeout(delay) {
                Err(RecvTimeoutError::Timeout) => {}
                Ok(Msg::Wake | Msg::Now) if self.world.desktop().auto_snapshot => {}
                Ok(Msg::Wake | Msg::Now) => break false,
                Ok(Msg::Stop) | Err(RecvTimeoutError::Disconnected) => break true,
            }
        };
        daemon.shutdown(start.elapsed(), "signal", &mut |e| self.on_event(&e));
        stop
    }

    fn on_event(&self, e: &Event) {
        self.change(|s| match e {
            Event::GameStarted { game } => drop(s.running.insert(game.game.clone())),
            Event::GameStopped { game } => drop(s.running.remove(&game.game)),
            Event::Heartbeat { running } => s.running = running.iter().cloned().collect(),
            Event::SnapshotTaken { game, .. } | Event::SnapshotSkipped { game, .. } => {
                s.game_errors.remove(&game.game);
            }
            Event::Recovered { game, .. } => drop(s.game_errors.remove(game)),
            Event::Error { game: Some(game), kind, message, scope: _ } => {
                // A game that cannot be told to be closed is not a failure.
                if kind != "game_running" {
                    let f = Failure { kind: kind.clone(), message: message.clone() };
                    s.game_errors.insert(game.clone(), f);
                }
            }
            _ => {}
        });
        if matches!(e, Event::SnapshotTaken { .. }) {
            self.send(&self.to_sync, Msg::Wake);
        }
    }

    // ---- sync ------------------------------------------------------------

    fn sync_loop(&self, rx: &Receiver<Msg>) {
        let mut due = Instant::now() + SYNC_SOON;
        let mut refreshed = Instant::now();
        let mut cleaned: Option<Instant> = None;
        loop {
            let left = due.min(refreshed + REFRESH_EVERY).saturating_duration_since(Instant::now());
            match rx.recv_timeout(left) {
                Ok(Msg::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(Msg::Now) => {
                    lock(&self.syncer).retry_now();
                    due = Instant::now();
                }
                // Soon, and after whatever else is going on.
                Ok(Msg::Wake) => due = due.min(Instant::now() + SYNC_SOON),
                Err(RecvTimeoutError::Timeout) => {}
            }
            if Instant::now() >= refreshed + REFRESH_EVERY {
                // Reading the history is cheap, pruning it is not needed as often.
                if cleaned.is_none_or(|t| t.elapsed() >= CLEAN_EVERY) {
                    cleaned = Some(Instant::now());
                    self.refresh();
                } else if let Ok(engine) = self.open_once(false) {
                    self.read_history(&engine);
                }
                refreshed = Instant::now();
            }
            if Instant::now() >= due {
                let wait = self.sync_round();
                self.change(|s| s.syncing = false);
                due = Instant::now() + wait;
            }
        }
    }

    /// Sync once. Returns when to try again.
    fn sync_round(&self) -> Duration {
        if self.with_state(|s| s.paused || !s.configured) {
            return SYNC_EVERY;
        }
        let Some(sets) = self.with_state(|s| s.listing.as_ref().map(to_sync)) else {
            return SYNC_SOON;
        };
        // Whoever holds `watch.lock` is the one that works in the background: a
        // long transfer here could cost another watcher its snapshot.
        match self.with_state(|s| s.watch.clone()) {
            Watch::On | Watch::Idle => self.change(|s| s.sync_blocked = None),
            Watch::External => {
                let e = Error::Locked("another SaveHarbour is watching; sync waits for it".into());
                self.change(|s| s.sync_blocked = Some(e.into()));
                return LOCK_EVERY;
            }
            _ => return SYNC_SOON,
        }
        let remote = self.remote();
        if let Ok(Some(r)) = &remote
            && r.busy()
        {
            return SYNC_SOON;
        }
        self.change(|s| s.syncing = true);
        let asked = remote.as_ref().ok().cloned().flatten();
        let remote: Arc<dyn StorageBackend> = match remote {
            Ok(None) => return SYNC_EVERY,
            // Ask without holding the engine: this can take minutes.
            Ok(Some(r)) if self.should_ask() => match r.probe() {
                // A full backend can still be read.
                Ok(_) | Err(Error::QuotaExceeded(_)) => r,
                Err(_) if self.interrupt.raised() => return SYNC_SOON,
                Err(e) => Arc::new(Unreachable::new(e)),
            },
            Ok(Some(r)) => r,
            Err(e) => Arc::new(Unreachable::new(e)),
        };
        let engine = match self.open_once(false) {
            Ok(e) => e,
            Err(Error::Locked(_)) => return SYNC_SOON,
            Err(e) => {
                self.change(|s| s.store_error = Some(e.into()));
                return LOCK_EVERY;
            }
        };
        let mut syncer = lock(&self.syncer);
        // Set up anew meanwhile?
        if self.interrupt.raised() || !asked.is_none_or(|r| self.is_current(&r)) {
            return SYNC_SOON;
        }
        let done = syncer.sync(&engine, &*remote, &sets, jitter());
        let interrupted = self.interrupt.raised();
        let done = done.and_then(|status| match status.backend {
            BackendStatus::Waiting if interrupted => {
                // Not the backend's fault.
                syncer.retry_now();
                let mut status = syncer.status(&engine)?;
                status.last_error = None;
                Ok(status)
            }
            _ => Ok(status),
        });
        let wait = match done {
            Ok(status) => {
                self.publish(&engine, &status);
                let retry = status
                    .next_retry
                    .map(|t| Duration::try_from(t - engine.store().now()).unwrap_or_default());
                match interrupted {
                    true => SYNC_SOON,
                    false => retry.unwrap_or(SYNC_EVERY).clamp(SYNC_SOON, SYNC_EVERY),
                }
            }
            Err(e) => {
                self.change(|s| s.sync_blocked = Some(e.into()));
                SYNC_EVERY
            }
        };
        self.read_history(&engine);
        wait
    }

    /// Whether this round would contact the backend.
    fn should_ask(&self) -> bool {
        let now = saveharbour_core::seam::Clock::now(&saveharbour_core::seam::SystemClock);
        // `Msg::Now` resets the syncer, but not the status last shown.
        let reset = lock(&self.syncer).is_ready();
        reset
            || self.with_state(|s| match &s.sync {
                None => true,
                Some(s) => match s.backend {
                    BackendStatus::Ready => true,
                    BackendStatus::Waiting => s.next_retry.is_none_or(|t| t <= now),
                    _ => false,
                },
            })
    }

    fn remote(&self) -> Result<Option<Arc<Interruptible>>> {
        let mut remote = lock(&self.remote);
        if remote.is_none() {
            *remote = self
                .world
                .backend()?
                .map(|b| Arc::new(Interruptible::new(b, self.interrupt.clone())));
        }
        Ok(remote.clone())
    }

    fn is_current(&self, r: &Arc<Interruptible>) -> bool {
        lock(&self.remote).as_ref().is_some_and(|now| Arc::ptr_eq(now, r))
    }

    fn publish(&self, engine: &Engine, status: &SyncStatus) {
        let reviews = status.games.iter().filter_map(|g| {
            let r = review(engine, &g.game, g.conflict.as_ref()?).ok()?;
            Some((g.game.clone(), r))
        });
        let reviews = reviews.collect();
        self.change(|s| {
            s.reviews = reviews;
            s.sync = Some(status.clone());
        });
    }
}

/// The daemon looks for games through the service, so the window sees them too.
struct Looks(Weak<Service>);

impl Catalog for Looks {
    fn discover(&mut self) -> Result<Listing> {
        let s = self.0.upgrade().ok_or_else(|| Error::Offline("the app is closing".into()))?;
        s.discover(false)
    }
}

/// Whether to stop.
fn wait(rx: &Receiver<Msg>, time: Duration) -> bool {
    matches!(rx.recv_timeout(time), Ok(Msg::Stop) | Err(RecvTimeoutError::Disconnected))
}

/// Games to sync. Of several installs those with saves; if that leaves more than
/// one, the engine refuses to guess.
fn to_sync(l: &Listing) -> Vec<SaveSet> {
    let present =
        |id: &str| l.installs.iter().any(|o| o.set.game_id == id && o.present && !o.excluded);
    let games = l.installs.iter().filter(|o| !o.excluded);
    games.filter(|o| o.present || !present(&o.set.game_id)).map(|o| o.set.clone()).collect()
}

/// Spreads devices' retries; need not be random.
fn jitter() -> f64 {
    let t = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    f64::from(t.subsec_millis()) / 1000.0
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;
