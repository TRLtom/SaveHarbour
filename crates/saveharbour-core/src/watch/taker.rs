//! Takes the snapshots, reopening the store when it was unavailable.

use super::event::{Event, Scope, paths};
use super::{GameRef, Skip};
use crate::engine::{Engine, ExitSnapshot};
use crate::error::{Error, Result};
use crate::model::SaveSet;
use crate::store::Retention;
use std::time::{Duration, Instant};

const CLEANUP_INTERVAL: Duration = Duration::from_secs(24 * 3600);
/// How long to wait for another process's short-lived store lock.
const LOCK_RETRIES: u32 = 40;
const LOCK_BACKOFF: Duration = Duration::from_millis(50);

/// What became of an exit.
#[derive(Debug)]
pub enum Outcome {
    /// Handled; tell the user.
    Report(Event),
    /// The game may be running again.
    Busy,
}

/// Snapshot boundary of the daemon. `notices` receives whatever else happened.
pub trait Taker {
    /// Snapshot a game that has exited.
    fn take(&mut self, set: &SaveSet, notices: &mut Vec<Event>) -> Result<Outcome>;
}

/// [`Taker`] over a real engine. Holds the engine lock while the store is open.
pub struct EngineTaker<F, R> {
    open: F,
    manifest_rev: R,
    engine: Option<Engine>,
    cleaned: Option<Instant>,
    /// Store root seen when the engine was first opened, so an unmounted card is
    /// reported instead of silently becoming a new, empty store.
    root: Option<std::path::PathBuf>,
}

impl<F, R> EngineTaker<F, R>
where
    F: FnMut() -> Result<Engine>,
    R: Fn() -> Option<String>,
{
    /// `open` is called whenever there is no open engine; `manifest_rev` names
    /// the manifest of the latest discovery.
    pub fn new(open: F, manifest_rev: R) -> Self {
        Self { open, manifest_rev, engine: None, cleaned: None, root: None }
    }

    /// Open the engine now. Being root is fatal; a busy store is not, because
    /// the lock is held per operation and a `snapshot` may be in flight.
    pub fn start(&mut self, notices: &mut Vec<Event>) -> Result<()> {
        match self.ensure(notices) {
            Err(e @ Error::RunningAsRoot) => return Err(e),
            Err(e) => notices.push(Event::error(Scope::Store, None, &e)),
            Ok(_) => {}
        }
        self.release();
        Ok(())
    }

    /// Drop the engine, and with it the store lock. Every operation reopens,
    /// so the daemon holds the lock only while it is actually writing.
    fn release(&mut self) {
        self.engine = None;
    }

    fn ensure(&mut self, notices: &mut Vec<Event>) -> Result<&mut Engine> {
        let engine = match self.engine.take() {
            Some(e) => e,
            None => {
                let e = self.open_retrying()?;
                for (game, r) in e.recovered() {
                    notices.push(match r {
                        Ok(r) => Event::Recovered { game: game.clone(), result: r.clone() },
                        Err(e) => Event::error(Scope::Recovery, Some(game), e),
                    });
                }
                e
            }
        };
        self.root = Some(engine.store().root().to_owned());
        Ok(self.engine.insert(engine))
    }

    /// A `snapshot` or `restore` in another process holds the lock for a few
    /// milliseconds. Wait for it rather than losing this exit's snapshot.
    fn open_retrying(&mut self) -> Result<Engine> {
        // The engine is reopened for every operation, so a store that has gone
        // away (unmounted card, unplugged drive) would be initialised afresh at
        // the same path. Report it instead: the snapshots are still on the card.
        if let Some(root) = &self.root
            && !root.join("STORE.json").is_file()
        {
            return Err(Error::Offline(root.display().to_string()));
        }
        let mut attempt = 0;
        loop {
            match (self.open)() {
                Err(Error::Locked(_)) if attempt < LOCK_RETRIES => {
                    attempt += 1;
                    std::thread::sleep(LOCK_BACKOFF);
                }
                r => return r,
            }
        }
    }

    fn clean_up(&mut self, notices: &mut Vec<Event>) {
        if self.cleaned.is_some_and(|t| t.elapsed() < CLEANUP_INTERVAL) {
            return;
        }
        self.cleaned = Some(Instant::now());
        // Only unreferenced blobs: replaced snapshots are already gone.
        if let Some(Err(e)) = self.engine.as_ref().map(|e| e.gc(Retention::KeepAll, false)) {
            notices.push(Event::error(Scope::Cleanup, None, &e));
        }
    }
}

impl<F, R> Taker for EngineTaker<F, R>
where
    F: FnMut() -> Result<Engine>,
    R: Fn() -> Option<String>,
{
    fn take(&mut self, set: &SaveSet, notices: &mut Vec<Event>) -> Result<Outcome> {
        let outcome = self.take_inner(set, notices);
        self.release();
        outcome
    }
}

impl<F, R> EngineTaker<F, R>
where
    F: FnMut() -> Result<Engine>,
    R: Fn() -> Option<String>,
{
    fn take_inner(&mut self, set: &SaveSet, notices: &mut Vec<Event>) -> Result<Outcome> {
        let rev = (self.manifest_rev)();
        let engine = self.ensure(notices)?;
        engine.set_manifest_rev(rev);
        let recovered = match engine.recover(&set.game_id) {
            Err(Error::RecoveryPending { cause, .. })
                if matches!(*cause, Error::GameRunning { .. }) =>
            {
                return Ok(Outcome::Busy);
            }
            r => r?,
        };
        if let Some(result) = recovered {
            notices.push(Event::Recovered { game: set.game_id.clone(), result });
        }
        let game = GameRef { game: set.game_id.clone(), title: set.title.clone() };
        let skip = |reason| Event::SnapshotSkipped { game: game.clone(), reason };
        let event = match engine.snapshot_on_exit(set) {
            Err(Error::GameRunning { .. }) => return Ok(Outcome::Busy),
            Err(e) => return Err(e),
            Ok(ExitSnapshot::Unchanged { .. }) => skip(Skip::Unchanged),
            Ok(ExitSnapshot::NoSaves) => skip(Skip::NoSaves),
            Ok(ExitSnapshot::Taken { captured, replaced }) => {
                let replaced = replaced.unwrap_or_else(|e| {
                    notices.push(Event::error(Scope::Cleanup, Some(&set.game_id), &e));
                    Vec::new()
                });
                self.clean_up(notices);
                Event::SnapshotTaken {
                    game,
                    files: captured.snapshot.files.len(),
                    bytes: captured.snapshot.total_size(),
                    snapshot: captured.snapshot.id,
                    replaced,
                    skipped: paths(&captured.scan.skipped),
                }
            }
        };
        Ok(Outcome::Report(event))
    }
}
