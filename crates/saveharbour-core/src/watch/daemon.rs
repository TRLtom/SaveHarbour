//! The loop body: discover, observe, snapshot, report.

use super::event::{Event, GameRef, Scope, Skip, Unwatched, Why};
use super::{Outcome, Session, Step, Taker};
use crate::discovery::{Candidate, Discovery};
use crate::error::{Error, Result};
use crate::model::SaveSet;
use crate::platform::{RunState, RunningDetector};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

/// What the daemon needs to know about a [`Candidate`]. Serialisable, so that
/// discovery can run in a process of its own.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Listed {
    /// Where its saves are.
    pub set: SaveSet,
    /// Excluded by the user, or by default because of Steam Cloud.
    pub excluded: bool,
    /// Steam Cloud already syncs it.
    pub steam_cloud: bool,
    /// Whether it has saves.
    pub present: bool,
}

/// Result of a [`Catalog`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Listing {
    /// Known installs.
    pub installs: Vec<Listed>,
    /// Problems worth showing.
    pub warnings: Vec<String>,
}

impl From<Discovery> for Listing {
    fn from(d: Discovery) -> Self {
        let listed = |c: Candidate| Listed {
            present: c.present(),
            excluded: c.excluded,
            steam_cloud: c.steam_cloud,
            set: c.set,
        };
        Self { installs: d.candidates.into_iter().map(listed).collect(), warnings: d.warnings }
    }
}

/// Finds games.
pub trait Catalog {
    /// Look now. Read-only, no network.
    fn discover(&mut self) -> Result<Listing>;
}

/// Delays. The defaults are SCOPE §12's.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// Between observations while a game runs or settles.
    pub active_poll: Duration,
    /// Between observations otherwise.
    pub idle_poll: Duration,
    /// How long a game must stay gone before the snapshot.
    pub settle: Duration,
    /// Between looking for games, while none runs.
    pub rediscover: Duration,
    /// The same while nothing is watched at all.
    pub rediscover_empty: Duration,
    /// Between heartbeats.
    pub heartbeat: Duration,
    /// An unknown state lasting this long is reported.
    pub stuck: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            active_poll: Duration::from_secs(2),
            idle_poll: Duration::from_secs(5),
            settle: Duration::from_secs(5),
            rediscover: Duration::from_secs(600),
            rediscover_empty: Duration::from_secs(30),
            heartbeat: Duration::from_secs(60),
            stuck: Duration::from_secs(60),
        }
    }
}

/// Which games to watch: ids or titles; empty means all.
#[derive(Debug, Clone, Default)]
pub struct Wanted(pub Vec<String>);

impl Wanted {
    fn includes(&self, set: &SaveSet) -> bool {
        self.0.is_empty() || self.0.iter().any(|w| names(w, set))
    }
}

fn names(want: &str, set: &SaveSet) -> bool {
    want == set.game_id || want.eq_ignore_ascii_case(&set.title)
}

struct Track {
    title: String,
    /// One per install; usually exactly one.
    sets: Vec<SaveSet>,
    session: Session,
    stopped: Duration,
}

impl Track {
    fn game(&self) -> GameRef {
        GameRef { game: self.sets[0].game_id.clone(), title: self.title.clone() }
    }
}

/// What the latest discovery says about a game that has exited.
enum Found {
    Set(Box<SaveSet>),
    Excluded,
    Error(Error),
}

/// The daemon's state.
pub struct Daemon<C, T> {
    catalog: C,
    taker: T,
    detector: Arc<dyn RunningDetector>,
    timing: Timing,
    wanted: Wanted,
    tracks: BTreeMap<String, Track>,
    installs: Vec<Listed>,
    discovered: Option<Duration>,
    discovery_error: Option<String>,
    reported: Option<Event>,
    beat: Duration,
}

impl<C: Catalog, T: Taker> Daemon<C, T> {
    /// New daemon; nothing happens before the first [`Daemon::tick`].
    pub fn new(
        catalog: C,
        taker: T,
        detector: Arc<dyn RunningDetector>,
        timing: Timing,
        wanted: Wanted,
    ) -> Self {
        Self {
            catalog,
            taker,
            detector,
            timing,
            wanted,
            tracks: BTreeMap::new(),
            installs: Vec::new(),
            discovered: None,
            discovery_error: None,
            reported: None,
            beat: Duration::ZERO,
        }
    }

    /// One round at monotonic time `now`. Returns how long to sleep.
    pub fn tick(&mut self, now: Duration, emit: &mut dyn FnMut(Event)) -> Duration {
        let every = match self.tracks.is_empty() {
            true => self.timing.rediscover_empty,
            false => self.timing.rediscover,
        };
        let stale = self.discovered.is_none_or(|t| now.saturating_sub(t) >= every);
        // Discovery reads a lot; leave the disk and CPU to a running game.
        if stale && !self.active() {
            self.rediscover(now, emit);
        }
        self.observe(now, self.timing.settle, emit);
        if now.saturating_sub(self.beat) >= self.timing.heartbeat {
            self.beat = now;
            let running =
                self.tracks.iter().filter(|(_, t)| t.session.active() && !t.session.settling());
            emit(Event::Heartbeat { running: running.map(|(id, _)| id.clone()).collect() });
        }
        if self.active() { self.timing.active_poll } else { self.timing.idle_poll }
    }

    /// Last round: games that have already exited are snapshotted without
    /// waiting any longer (the device is probably being switched off).
    pub fn shutdown(&mut self, now: Duration, reason: &str, emit: &mut dyn FnMut(Event)) {
        if self.active() {
            self.observe(now, Duration::ZERO, emit);
            // A game first seen gone in that round is due in the next.
            if self.tracks.values().any(|t| t.session.settling()) {
                self.observe(now, Duration::ZERO, emit);
            }
        }
        emit(Event::Stopped { reason: reason.to_owned() });
    }

    fn active(&self) -> bool {
        self.tracks.values().any(|t| t.session.active())
    }

    fn observe(&mut self, now: Duration, settle: Duration, emit: &mut dyn FnMut(Event)) {
        let hints: Vec<_> =
            self.tracks.values().flat_map(|t| t.sets.iter().map(|s| &s.hints)).collect();
        let mut states = self.detector.states(&hints).into_iter();
        let mut due = Vec::new();
        for (id, t) in &mut self.tracks {
            let state = t
                .sets
                .iter()
                .map(|_| states.next().unwrap_or(RunState::Unknown))
                .reduce(combine)
                .unwrap_or(RunState::Unknown);
            match t.session.observe(now, state, settle) {
                Some(Step::Started) => emit(Event::GameStarted { game: t.game() }),
                Some(Step::Stopped) => {
                    t.stopped = now;
                    emit(Event::GameStopped { game: t.game() });
                }
                Some(Step::Due) => due.push(id.clone()),
                None => {}
            }
            if t.session.stuck(now, self.timing.stuck) {
                let e = Error::GameRunning { game: id.clone() };
                emit(Event::error(Scope::Detection, Some(id), &e));
            }
        }
        // The session may have created the save folder, or the whole prefix.
        let before_exit = |id: &String| self.discovered < self.tracks.get(id).map(|t| t.stopped);
        if due.iter().any(before_exit) {
            self.rediscover(now, emit);
        }
        for id in due {
            self.snapshot(&id, now, emit);
        }
    }

    fn snapshot(&mut self, id: &str, now: Duration, emit: &mut dyn FnMut(Event)) {
        let found = self.locate(id);
        let Some(track) = self.tracks.get_mut(id) else { return };
        let mut notices = Vec::new();
        let result = match found {
            Found::Set(set) => self.taker.take(&set, &mut notices),
            Found::Excluded => Ok(Outcome::Report(Event::SnapshotSkipped {
                game: track.game(),
                reason: Skip::Excluded,
            })),
            Found::Error(e) => Err(e),
        };
        notices.into_iter().for_each(&mut *emit);
        match result {
            Ok(Outcome::Busy) => return track.session.postpone(now),
            Ok(Outcome::Report(e)) => emit(e),
            Err(e) => emit(Event::error(Scope::Snapshot, Some(id), &e)),
        }
        track.session.done();
    }

    /// The install to snapshot, according to the latest discovery.
    fn locate(&self, id: &str) -> Found {
        if self.discovery_error.is_some() {
            // Better the folders known so far than no snapshot.
            return match self.tracks.get(id).map(|t| t.sets.as_slice()) {
                Some([only]) => Found::Set(Box::new(only.clone())),
                _ => Found::Error(Error::NotFound(format!("a single install of {id}"))),
            };
        }
        let all: Vec<_> = self.installs.iter().filter(|c| c.set.game_id == id).collect();
        let mut hits: Vec<_> = all.iter().filter(|c| !c.excluded && self.watchable(c)).collect();
        if hits.is_empty() {
            return match all.iter().any(|c| c.excluded) {
                false => Found::Error(Error::Offline(format!("the install of {id}"))),
                true => Found::Excluded,
            };
        }
        if hits.iter().any(|c| c.present) {
            hits.retain(|c| c.present);
        }
        match hits.as_slice() {
            // Only one automatic snapshot is kept, so installs would overwrite
            // each other's backup. Without saves, any of them will do.
            [c, _, ..] if c.present => Found::Error(Error::Invalid(format!(
                "{id} has saves from several installs; use `snapshot --source`"
            ))),
            many => Found::Set(Box::new(many[0].set.clone())),
        }
    }

    fn watchable(&self, c: &Listed) -> bool {
        self.detector.can_watch(&c.set.hints)
    }

    fn rediscover(&mut self, now: Duration, emit: &mut dyn FnMut(Event)) {
        self.discovered = Some(now);
        let d = match self.catalog.discover() {
            Ok(d) => d,
            Err(e) => {
                let message = e.to_string();
                if self.discovery_error.as_ref() != Some(&message) {
                    emit(Event::error(Scope::Discovery, None, &e));
                }
                self.discovery_error = Some(message);
                return;
            }
        };
        self.discovery_error = None;
        let (mut next, mut unwatched) = (BTreeMap::<String, Track>::new(), BTreeSet::new());
        for c in &d.installs {
            let (id, title) = (&c.set.game_id, &c.set.title);
            if !self.wanted.includes(&c.set) {
                continue;
            }
            let why = match (c.excluded, c.steam_cloud) {
                (true, true) => Some(Why::SteamCloud),
                (true, false) => Some(Why::Excluded),
                _ if !self.watchable(c) => Some(Why::NotDetectable),
                _ => None,
            };
            if let Some(reason) = why {
                let game = GameRef { game: id.clone(), title: title.clone() };
                unwatched.insert(Unwatched { game, reason });
                continue;
            }
            let t = next.entry(id.clone()).or_insert_with(|| Track {
                title: title.clone(),
                sets: Vec::new(),
                session: self.tracks.get(id).map(|t| t.session).unwrap_or_default(),
                stopped: self.tracks.get(id).map(|t| t.stopped).unwrap_or_default(),
            });
            t.sets.push(c.set.clone());
        }
        // Gone or excluded in the middle of a session: see it through.
        for (id, t) in std::mem::take(&mut self.tracks) {
            if t.session.active() {
                next.entry(id).or_insert(t);
            }
        }
        unwatched.retain(|u| !next.contains_key(&u.game.game));
        for w in &self.wanted.0 {
            if !d.installs.iter().any(|c| names(w, &c.set)) {
                let game = GameRef { game: w.clone(), title: w.clone() };
                unwatched.insert(Unwatched { game, reason: Why::NotFound });
            }
        }
        self.tracks = next;
        self.installs = d.installs;
        let event = Event::Games {
            watched: self.tracks.values().map(Track::game).collect(),
            unwatched: unwatched.into_iter().collect(),
            warnings: d.warnings,
        };
        if self.reported.as_ref() != Some(&event) {
            emit(event.clone());
            self.reported = Some(event);
        }
    }
}

/// The more cautious of two installs' states.
fn combine(a: RunState, b: RunState) -> RunState {
    match (a, b) {
        (RunState::Running, _) | (_, RunState::Running) => RunState::Running,
        (RunState::Unknown, _) | (_, RunState::Unknown) => RunState::Unknown,
        _ => RunState::Idle,
    }
}
