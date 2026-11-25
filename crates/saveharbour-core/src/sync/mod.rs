//! Sync between devices through a storage backend (§10).
//!
//! Per game, and only while it is not running here: snapshot the saves as they
//! are (S10), compare that version with the other devices' heads by descent, then
//! push, pull, or treat it as a conflict. Clocks are consulted for conflicts only.
//! Whatever gives way in a conflict is archived first (S14).

mod decide;
mod history;
mod remote;
mod review;
mod state;
mod status;

pub use decide::{CLEAR_WINNER, Decision, Facts, Relation, Side, decide};
pub use review::{Review, ReviewSide, review};
pub use state::Conflict;
pub use status::{Action, BackendStatus, GameState, GameStatus, SyncStatus};

pub(crate) use state::SyncState;

use crate::backend::{Failure, RetryPolicy, RetryState, StorageBackend};
use crate::engine::{Current, Engine, Version};
use crate::error::{Error, Result};
use crate::model::{Head, SaveSet, Snapshot, Trigger};
use crate::skew::{Skew, normalised};
use crate::store::DeviceFile;
use history::{Known, includes, load, merged_tag, parents};
use remote::{Heads, Remote};
use state::GameSync;
use std::collections::{BTreeMap, HashMap, HashSet};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// Tag of archived losers.
pub const CONFLICT_LOSER: &str = "conflict-loser";

/// Conflicts waiting for the user, by game id. Needs no backend.
pub fn conflicts(engine: &Engine) -> Result<BTreeMap<String, Conflict>> {
    let games = engine.sync_state()?.games.into_iter();
    Ok(games.filter_map(|(id, g)| Some((id, g.conflict?))).collect())
}

/// The user's choice in a conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// This device's saves, as they are now.
    Local,
    /// The other device's version.
    Remote,
}

/// Syncs games with one backend. Keeps retry state and status in memory;
/// everything that matters is in the stores.
#[derive(Default)]
pub struct Syncer {
    policy: RetryPolicy,
    known: Known,
    status: BTreeMap<String, GameStatus>,
    order: Vec<String>,
    /// Per game, what was reported to `policy` as pending.
    pending: BTreeMap<String, Vec<String>>,
    last_error: Option<&'static str>,
}

/// One run over the backend.
struct Run<'a> {
    engine: &'a Engine,
    remote: &'a Remote<'a>,
    state: SyncState,
    known: &'a mut Known,
    heads: Heads,
    devices: HashMap<String, Option<DeviceFile>>,
    may_upload: bool,
}

/// A device, and the version its head is at.
type Candidate = (String, Snapshot);

struct Done {
    state: GameState,
    action: Option<Action>,
}

impl Syncer {
    /// No history.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sync these games once, as far as they and the backend allow. `jitter` is a
    /// random number in `0..=1`. Fails only if the local side is unusable.
    pub fn sync(
        &mut self,
        engine: &Engine,
        backend: &dyn StorageBackend,
        sets: &[SaveSet],
        jitter: f64,
    ) -> Result<SyncStatus> {
        let state = load_state(engine)?;
        self.order.clear();
        for set in sets {
            if !self.order.contains(&set.game_id) {
                self.order.push(set.game_id.clone());
            }
        }
        let mut ready = Vec::new();
        for set in sets {
            let several = sets.iter().filter(|s| s.game_id == set.game_id).count() > 1;
            let local = match several {
                true => Err(Error::Invalid(format!("several installs of {}", set.title))),
                false => engine.current(set),
            };
            let local = self.after_local(set, local);
            self.note_pending(engine, &state, &set.game_id);
            if let Some(local) = local {
                ready.push((set, local));
            }
        }
        let now = engine.store().now();
        if self.policy.may_download(now) {
            self.last_error = None;
            let remote = Remote::new(backend);
            if let Err(e) = self.sync_remote(engine, &remote, state, &ready) {
                self.last_error = Some(e.kind());
                if remote.failed.borrow().is_none() && !is_remote_refusal(&e) {
                    return Err(e);
                }
            }
            let failed = *remote.failed.borrow();
            match failed {
                Some((failure, kind)) => {
                    self.last_error = Some(kind);
                    self.policy.on_failure(failure, engine.store().now(), jitter);
                }
                None => self.policy.on_success(),
            }
        }
        self.status(engine)
    }

    /// The user changed credentials, made room, or asked to try again.
    pub fn retry_now(&mut self) {
        self.policy.reset();
    }

    /// Whether nothing keeps the next sync from using the backend.
    pub fn is_ready(&self) -> bool {
        self.policy.state() == RetryState::Ready
    }

    /// Current status.
    pub fn status(&self, engine: &Engine) -> Result<SyncStatus> {
        let state = load_state(engine)?;
        let mut games = Vec::new();
        for id in &self.order {
            let Some(mut g) = self.status.get(id).cloned() else { continue };
            g.conflict = state.games.get(id).and_then(|s| s.conflict.clone());
            g.pending_uploads = self.pending.get(id).map_or(0, Vec::len);
            use GameState::{ConflictPending, InSync, Pending, Unknown};
            if matches!(g.state, Unknown | InSync | Pending) {
                if g.conflict.is_some() {
                    g.state = ConflictPending;
                } else if g.pending_uploads > 0 {
                    g.state = Pending;
                }
            }
            games.push(g);
        }
        let backend = match self.policy.state() {
            RetryState::Ready => BackendStatus::Ready,
            RetryState::Waiting { .. } => BackendStatus::Waiting,
            RetryState::CredentialsRejected => BackendStatus::CredentialsRejected,
            RetryState::QuotaExceeded => BackendStatus::QuotaExceeded,
        };
        Ok(SyncStatus {
            pending_uploads: self.policy.pending_count(),
            backend,
            next_retry: self.policy.next_retry(),
            last_error: self.last_error,
            skew_ms: state.skew.smoothed_ms(),
            skew_trusted: state.skew.trusted(),
            skew_warning: state.skew.warning_ms().is_some(),
            conflict_pending: games.iter().any(GameStatus::conflict_pending),
            games,
        })
    }

    /// Devices on a backend, e.g. to choose one for [`Engine::adopt_device`].
    pub fn devices(backend: &dyn StorageBackend) -> Result<Vec<(String, DeviceFile)>> {
        let remote = Remote::new(backend);
        let mut out = Vec::new();
        for id in remote.devices()? {
            if let Some(file) = remote.device(&id)? {
                out.push((id, file));
            }
        }
        Ok(out)
    }

    /// Settle a pending conflict. Works offline, as both versions are here; the
    /// next sync tells the other devices. The version not chosen is archived.
    pub fn resolve(&mut self, engine: &Engine, set: &SaveSet, choice: Choice) -> Result<Action> {
        let mut state = load_state(engine)?;
        let game = state.games.entry(set.game_id.clone()).or_default();
        let nothing = || Error::NotFound(format!("pending conflict of {}", set.game_id));
        let conflict = game.conflict.clone().ok_or_else(nothing)?;
        let theirs = engine.store().snapshot(&set.game_id, &conflict.remote)?;
        let Current::Saved(ours) = engine.current(set)? else {
            return Err(Error::NotFound(format!("save files of {}", set.title)));
        };
        let action = match choice {
            Choice::Local => keep_local(engine, game, &ours, &theirs)?.1,
            Choice::Remote => keep_remote(engine, game, set, &ours, &theirs)?,
        };
        game.conflict = None;
        engine.save_sync_state(&state)?;
        let status = self.entry(set);
        status.state = GameState::Pending;
        status.last_action = Some(action.clone());
        self.note_pending(engine, &state, &set.game_id);
        Ok(action)
    }

    fn entry(&mut self, set: &SaveSet) -> &mut GameStatus {
        self.status.entry(set.game_id.clone()).or_insert_with(|| GameStatus {
            game: set.game_id.clone(),
            title: set.title.clone(),
            state: GameState::Unknown,
            pending_uploads: 0,
            last_error: None,
            conflict: None,
            last_action: None,
        })
    }

    /// The local version to sync, if the game can be synced at all now.
    fn after_local(
        &mut self,
        set: &SaveSet,
        local: Result<Current>,
    ) -> Option<Option<Box<Snapshot>>> {
        let status = self.entry(set);
        if matches!(status.state, GameState::Running | GameState::NoSaves) {
            status.state = GameState::Unknown;
        }
        match local {
            Ok(Current::Saved(s)) => Some(Some(s)),
            Ok(Current::NoSaves { had_saves: false }) => Some(None),
            // Never mistaken for a deletion, nor for a device without saves.
            Ok(Current::NoSaves { had_saves: true }) => {
                self.entry(set).state = GameState::NoSaves;
                None
            }
            Err(e) => {
                self.failed(set, &e);
                None
            }
        }
    }

    fn failed(&mut self, set: &SaveSet, e: &Error) {
        let status = self.entry(set);
        if is_running(e) {
            status.state = GameState::Running;
        } else {
            status.state = GameState::Error;
            status.last_error = Some(e.kind());
        }
    }

    /// The head waits for upload unless the backend has it.
    fn note_pending(&mut self, engine: &Engine, state: &SyncState, game: &str) {
        let pushed = state.games.get(game).and_then(|g| g.pushed.clone());
        if let Ok(Some(h)) = engine.store().head(game)
            && Some(&h.snapshot_id) != pushed.as_ref()
        {
            let list = self.pending.entry(game.to_owned()).or_default();
            if !list.contains(&h.snapshot_id) {
                list.push(h.snapshot_id.clone());
            }
            self.policy.add_pending(h.snapshot_id);
        }
    }

    fn sync_remote(
        &mut self,
        engine: &Engine,
        remote: &Remote<'_>,
        mut state: SyncState,
        ready: &[(&SaveSet, Option<Box<Snapshot>>)],
    ) -> Result<()> {
        let may_upload = self.policy.may_upload(engine.store().now());
        let created =
            engine.store().now().format(&Rfc3339).map_err(|e| Error::parse("clock", e))?;
        remote.check_format(&created, may_upload).or_else(|e| unless_full(remote, e))?;
        if may_upload {
            measure_skew(engine, remote, &mut state).or_else(|e| unless_full(remote, e))?;
        }
        let heads = remote.heads()?;
        let mut known = std::mem::take(&mut self.known);
        let mut run = Run {
            engine,
            remote,
            state,
            known: &mut known,
            heads,
            devices: HashMap::new(),
            may_upload: may_upload && remote.failed.borrow().is_none(),
        };
        let mut result = Ok(());
        for (set, local) in ready {
            let done = run.game(set, local.as_deref());
            // The head may be another one now, whatever came of it.
            self.note_pending(engine, &run.state, &set.game_id);
            if run.pushed(&set.game_id) {
                for id in self.pending.remove(&set.game_id).unwrap_or_default() {
                    self.policy.on_uploaded(&id);
                }
            }
            match done {
                Ok(done) => {
                    let status = self.entry(set);
                    status.state = done.state;
                    status.last_error = None;
                    if done.action.is_some() {
                        status.last_action = done.action;
                    }
                }
                Err(e) => self.failed(set, &e),
            }
            let failed = *remote.failed.borrow();
            match failed {
                None => {}
                Some((Failure::QuotaExceeded, _)) => run.may_upload = false,
                // The others would fail alike.
                Some((_, kind)) => {
                    result = Err(Error::Offline(kind.to_owned()));
                    break;
                }
            }
        }
        self.known = known;
        result
    }
}

impl Run<'_> {
    fn pushed(&self, game: &str) -> bool {
        let pushed = self.state.games.get(game).and_then(|g| g.pushed.as_ref());
        match self.engine.store().head(game) {
            Ok(Some(h)) => pushed == Some(&h.snapshot_id),
            Ok(None) => true,
            Err(_) => false,
        }
    }

    fn sync_of(&mut self, game: &str) -> &mut GameSync {
        self.state.games.entry(game.to_owned()).or_default()
    }

    fn save(&self) -> Result<()> {
        self.engine.save_sync_state(&self.state)
    }

    fn includes(&mut self, game: &str, new: &str, old: &str) -> Result<bool> {
        includes(self.engine.store(), self.remote, self.known, game, new, old)
    }

    fn load(&self, game: &str, id: &str) -> Result<Option<Snapshot>> {
        load(self.engine.store(), self.remote, game, id)
    }

    /// §10 for one game.
    fn game(&mut self, set: &SaveSet, local: Option<&Snapshot>) -> Result<Done> {
        self.engine.check_idle(set)?;
        let game = &set.game_id;
        let local = match local {
            Some(l) => Some(self.follow_on(game, l)?),
            None => None,
        };
        let (remotes, own) = self.candidates(game, local.as_ref())?;
        let remote = remotes.into_iter().max_by_key(|(_, s)| (normalised(s), s.id.clone()));
        let Some(local) = local else {
            return match remote {
                Some((_, r)) => self.pull(set, None, &r),
                None => Ok(Done { state: GameState::InSync, action: None }),
            };
        };
        self.refuse_excluded(set)?;
        let Some((device, remote)) = remote else {
            return self.push(game, &local, own.as_deref());
        };
        let relation = match self.includes(game, &remote.id, &local.id)? {
            true => Relation::RemoteAhead,
            false => Relation::Diverged,
        };
        let facts = Facts {
            relation,
            only_remote_changed: self.only_remote_changed(game, &local, &remote)?,
            same_files: local.same_files(&remote),
            local_first: local.id < remote.id,
            local: self.side(&local)?,
            remote: self.side(&remote)?,
            auto_resolve: self.sync_of(game).conflict.is_none(),
        };
        match decide(&facts) {
            Decision::Push => self.push(game, &local, own.as_deref()),
            Decision::Pull => self.pull(set, Some(&local), &remote),
            Decision::Merge => {
                let merged = merge(self.engine, &local, &remote.id)?;
                self.push(game, &merged, own.as_deref())
            }
            Decision::KeepLocal => {
                self.remote.download(self.engine.store(), &remote)?;
                let sync = self.state.games.entry(game.clone()).or_default();
                let (merged, action) = keep_local(self.engine, sync, &local, &remote)?;
                self.save()?;
                let done = self.push(game, &merged, own.as_deref())?;
                Ok(Done { action: Some(action), ..done })
            }
            Decision::KeepRemote => {
                self.fetch(set, &remote)?;
                let sync = self.state.games.entry(game.clone()).or_default();
                let action = keep_remote(self.engine, sync, set, &local, &remote)?;
                self.save()?;
                let done = self.push(game, &remote, own.as_deref())?;
                Ok(Done { action: Some(action), ..done })
            }
            Decision::Ask => {
                // Both versions are here before the user is asked (R10).
                self.remote.download(self.engine.store(), &remote)?;
                let conflict =
                    Conflict { local: local.id, remote: remote.id, remote_device: device };
                self.sync_of(game).conflict = Some(conflict);
                self.save()?;
                Ok(Done { state: GameState::ConflictPending, action: None })
            }
        }
    }

    /// The local version as a successor of the last one synced. It is not one if
    /// the user restored something older, or if snapshots in between were pruned.
    fn follow_on(&mut self, game: &str, local: &Snapshot) -> Result<Snapshot> {
        let Some(synced) = self.sync_of(game).synced.clone() else { return Ok(local.clone()) };
        if self.includes(game, &local.id, &synced)? {
            return Ok(local.clone());
        }
        let store = self.engine.store();
        let chosen_at = store.head(game)?.map_or(store.now(), |h| h.updated_at);
        let next = self.engine.commit_version(Version {
            of: local,
            device_id: store.device_id(),
            created_at: chosen_at,
            skew_ms: store.skew().smoothed_ms(),
            trigger: Trigger::Manual,
            tags: vec![merged_tag(&synced)],
        })?;
        store.set_head(game, &next.id, Some(synced))?;
        Ok(next)
    }

    /// Other devices' heads that are not part of the local version, nor of each
    /// other; and the own head on the backend. That one counts as another
    /// device's if it is not the one written last, i.e. after adopting an id.
    fn candidates(
        &mut self,
        game: &str,
        local: Option<&Snapshot>,
    ) -> Result<(Vec<Candidate>, Option<String>)> {
        let (mut found, mut own) = (Vec::<Candidate>::new(), None);
        let me = self.engine.store().device_id().to_owned();
        let pushed = self.sync_of(game).pushed.clone();
        for device in self.heads.get(game).cloned().unwrap_or_default() {
            // A damaged head of another device must not stop this one.
            let head = remote::unusable_is_none(self.remote.head(&device, game))?;
            let Some(head) = head else { continue };
            if device == me {
                own = Some(head.snapshot_id.clone());
                if own == pushed {
                    continue;
                }
            }
            let id = head.snapshot_id;
            if found.iter().any(|(_, s)| s.id == id) {
                continue;
            }
            if let Some(l) = local
                && self.includes(game, &l.id, &id)?
            {
                continue;
            }
            if crate::model::valid_id(&id)
                && let Some(s) = self.load(game, &id)?
            {
                found.push((device, s));
            }
        }
        let mut old = HashSet::new();
        for (_, a) in &found {
            for (_, b) in &found {
                if a.id != b.id && self.includes(game, &b.id, &a.id)? {
                    old.insert(a.id.clone());
                }
            }
        }
        found.retain(|(_, s)| !old.contains(&s.id));
        Ok((found, own))
    }

    fn only_remote_changed(&mut self, game: &str, l: &Snapshot, r: &Snapshot) -> Result<bool> {
        let head = self.engine.store().head(game)?;
        let Some(base) = head.and_then(|h| h.base_id) else { return Ok(false) };
        if !self.includes(game, &r.id, &base)? {
            return Ok(false);
        }
        Ok(self.load(game, &base)?.is_some_and(|b| b.same_files(l)))
    }

    fn side(&mut self, s: &Snapshot) -> Result<Side> {
        let skew = if s.device_id == self.engine.store().device_id() {
            self.state.skew.clone()
        } else {
            if !self.devices.contains_key(&s.device_id) {
                let file = self.remote.device(&s.device_id)?;
                self.devices.insert(s.device_id.clone(), file);
            }
            let file = self.devices[&s.device_id].as_ref();
            file.map_or_else(Skew::default, |f| f.skew_samples_ms.clone().into())
        };
        Ok(Side { time: normalised(s), trusted: skew.vouches_for(s) })
    }

    /// Files excluded here are missing from local snapshots; to the other devices
    /// that would look like a deletion.
    fn refuse_excluded(&mut self, set: &SaveSet) -> Result<()> {
        let Some(synced) = self.sync_of(&set.game_id).synced.clone() else { return Ok(()) };
        match self.load(&set.game_id, &synced)? {
            Some(s) => self.check_excluded(set, &s),
            None => Ok(()),
        }
    }

    fn check_excluded(&self, set: &SaveSet, snap: &Snapshot) -> Result<()> {
        match self.engine.any_excluded(set, snap)? {
            true => Err(Error::Invalid(format!(
                "{}: other devices sync files that are excluded here",
                set.title
            ))),
            false => Ok(()),
        }
    }

    fn fetch(&self, set: &SaveSet, snap: &Snapshot) -> Result<()> {
        self.check_excluded(set, snap)?;
        self.remote.download(self.engine.store(), snap)
    }

    fn pull(&mut self, set: &SaveSet, local: Option<&Snapshot>, remote: &Snapshot) -> Result<Done> {
        self.fetch(set, remote)?;
        let expected = local.map_or(&[][..], |l| &l.files);
        let report = self.engine.restore_over(set, &remote.id, expected)?;
        let sync = self.sync_of(&set.game_id);
        sync.synced = Some(remote.id.clone());
        sync.conflict = None;
        self.save()?;
        let done = self.push(&set.game_id, remote, None)?;
        Ok(Done { action: Some(Action::Pulled { pre_restore: report.pre_restore }), ..done })
    }

    /// Make `snap` this device's head on the backend, where `own` is it now.
    fn push(&mut self, game: &str, snap: &Snapshot, own: Option<&str>) -> Result<Done> {
        let archives = self.sync_of(game).archives.clone();
        let uploaded = own == Some(&snap.id) && archives.is_empty();
        if !uploaded {
            if !self.may_upload {
                self.sync_of(game).conflict = None;
                self.save()?;
                return Ok(Done { state: GameState::Pending, action: None });
            }
            let mut chain = self.not_uploaded(game, snap)?;
            for id in &archives {
                if let Ok(a) = self.engine.store().snapshot(game, id)
                    && !self.remote.has_snapshot(game, id)?
                {
                    chain.push(a);
                }
            }
            let store = self.engine.store();
            let head = Head {
                snapshot_id: snap.id.clone(),
                base_id: store.head(game)?.and_then(|h| h.base_id),
                updated_at: store.now(),
            };
            self.remote.upload(store, &chain, game, &head)?;
        }
        let before = self.sync_of(game).clone();
        let sync = self.sync_of(game);
        sync.synced = Some(snap.id.clone());
        sync.pushed = Some(snap.id.clone());
        sync.conflict = None;
        sync.archives.clear();
        if *sync != before {
            self.save()?;
        }
        Ok(Done { state: GameState::InSync, action: (!uploaded).then_some(Action::Pushed) })
    }

    /// `snap` and those of its ancestors the backend lacks, oldest first. What is
    /// not in the local store any more is left out.
    fn not_uploaded(&self, game: &str, snap: &Snapshot) -> Result<Vec<Snapshot>> {
        let (mut out, mut seen) = (Vec::new(), HashSet::new());
        let mut todo = vec![snap.id.clone()];
        while let Some(id) = todo.pop() {
            if !seen.insert(id.clone()) || self.remote.has_snapshot(game, &id)? {
                continue;
            }
            match self.engine.store().snapshot(game, &id) {
                Ok(s) => {
                    todo.extend(parents(&s));
                    out.push(s);
                }
                Err(e) if id == snap.id => return Err(e),
                Err(_) => {}
            }
        }
        out.reverse();
        Ok(out)
    }
}

/// Archive the loser: a copy tagged as such, kept for 90 days from now on.
fn archive(engine: &Engine, sync: &mut GameSync, loser: &Snapshot) -> Result<String> {
    let store = engine.store();
    let earlier = store.snapshots(Some(&loser.game_id))?.0;
    let earlier = earlier
        .into_iter()
        .find(|s| s.trigger == Trigger::ConflictLoser && s.parent.as_ref() == Some(&loser.id));
    let id = match earlier {
        Some(s) => s.id,
        None => {
            let version = Version {
                of: loser,
                device_id: store.device_id(),
                created_at: store.now(),
                skew_ms: store.skew().smoothed_ms(),
                trigger: Trigger::ConflictLoser,
                tags: vec![CONFLICT_LOSER.to_owned()],
            };
            engine.commit_version(version)?.id
        }
    };
    if !sync.archives.contains(&id) {
        sync.archives.push(id.clone());
    }
    Ok(id)
}

/// A successor of both, with the content and the time of `local`.
fn merge(engine: &Engine, local: &Snapshot, other: &str) -> Result<Snapshot> {
    let merged = engine.commit_version(Version {
        of: local,
        device_id: &local.device_id,
        created_at: local.created_at,
        skew_ms: local.skew_ms,
        trigger: Trigger::Manual,
        tags: vec![merged_tag(other)],
    })?;
    engine.store().set_head(&local.game_id, &merged.id, Some(merged.id.clone()))?;
    Ok(merged)
}

fn keep_local(
    engine: &Engine,
    sync: &mut GameSync,
    ours: &Snapshot,
    theirs: &Snapshot,
) -> Result<(Snapshot, Action)> {
    let archived = archive(engine, sync, theirs)?;
    let merged = merge(engine, ours, &theirs.id)?;
    Ok((merged, Action::KeptLocal { archived }))
}

fn keep_remote(
    engine: &Engine,
    sync: &mut GameSync,
    set: &SaveSet,
    ours: &Snapshot,
    theirs: &Snapshot,
) -> Result<Action> {
    let archived = archive(engine, sync, ours)?;
    engine.restore_over(set, &theirs.id, &ours.files)?;
    sync.synced = Some(theirs.id.clone());
    sync.conflict = None;
    Ok(Action::KeptRemote { archived })
}

/// Device file, then the backend's clock, then the device file with the result.
fn measure_skew(engine: &Engine, remote: &Remote<'_>, state: &mut SyncState) -> Result<()> {
    let store = engine.store();
    let device = |s: &Engine| s.store().device_file(s.device_name(), std::env::consts::OS);
    remote.put_device(store.device_id(), &device(engine))?;
    let before: OffsetDateTime = store.now();
    if let Some(server) = remote.probe()? {
        state.skew.add(before, store.now(), server);
        engine.save_sync_state(state)?;
        store.set_skew(state.skew.clone());
        remote.put_device(store.device_id(), &device(engine))?;
    }
    Ok(())
}

/// A full backend can still be read.
fn unless_full(remote: &Remote<'_>, e: Error) -> Result<()> {
    match *remote.failed.borrow() {
        Some((Failure::QuotaExceeded, _)) => Ok(()),
        _ => Err(e),
    }
}

/// The backend answered, with something that cannot be used.
fn is_remote_refusal(e: &Error) -> bool {
    matches!(e, Error::Invalid(_) | Error::Integrity(_) | Error::NotFound(_))
}

fn is_running(e: &Error) -> bool {
    match e {
        Error::GameRunning { .. } => true,
        Error::RecoveryPending { cause, .. } => is_running(cause),
        _ => false,
    }
}

/// Without its state sync compares everything anew, which is always safe.
fn load_state(engine: &Engine) -> Result<SyncState> {
    match engine.sync_state() {
        Err(Error::Integrity(_)) => Ok(SyncState {
            device_id: engine.store().device_id().to_owned(),
            ..SyncState::default()
        }),
        r => r,
    }
}
