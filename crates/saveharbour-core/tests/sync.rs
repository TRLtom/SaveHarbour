//! Sync between devices over an in-memory backend, with injected clocks.

mod common;
use common::backend::{Fail, FakeBackend};
use common::*;
use proptest::prelude::*;
use saveharbour_core::backend::{StorageBackend, Unreachable};
use saveharbour_core::engine::{Engine, Options};
use saveharbour_core::model::*;
use saveharbour_core::platform::{FakeDetector, RunState, System};
use saveharbour_core::seam::Clock;
use saveharbour_core::store::Retention;
use saveharbour_core::sync::*;
use saveharbour_core::{Error, Result};
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use time::{Duration, OffsetDateTime};

const MIN: Duration = Duration::MINUTE;

struct Sys;
impl System for Sys {
    fn is_root(&self) -> bool {
        false
    }
    fn free_space(&self, _: &Path) -> io::Result<u64> {
        Ok(u64::MAX)
    }
}

/// The real time, plus what this device's clock is off by.
struct OffClock(Arc<TestClock>, Duration);
impl Clock for OffClock {
    fn now(&self) -> OffsetDateTime {
        self.0.now() + self.1
    }
}

struct Device {
    dir: tempfile::TempDir,
    clock: Arc<OffClock>,
    detector: Arc<FakeDetector>,
    faults: Arc<FaultAt>,
    engine: Option<Engine>,
    syncer: Syncer,
    sets: Vec<SaveSet>,
}

impl Device {
    fn open(&mut self) {
        self.engine = None;
        self.engine = Some(self.try_open().unwrap());
        self.syncer = Syncer::new();
    }
    fn try_open(&self) -> Result<Engine> {
        let mut o = Options::new(self.dir.path().join("state"), self.dir.path().join("store"));
        o.detector = self.detector.clone();
        o.system = Arc::new(Sys);
        o.clock = self.clock.clone();
        o.hook = self.faults.clone();
        o.device_name = "unnamed".into();
        Engine::open(o)
    }
    fn e(&self) -> &Engine {
        self.engine.as_ref().unwrap()
    }
    fn id(&self) -> String {
        self.e().store().device_id().to_owned()
    }
    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }
    fn saves(&self, game: &str) -> PathBuf {
        self.home().join(game)
    }
    fn save(&self, text: &str) {
        self.save_in("game", text);
    }
    fn save_in(&self, game: &str, text: &str) {
        fs::write(self.saves(game).join("a.sav"), text).unwrap();
    }
    fn saved(&self) -> String {
        fs::read_to_string(self.saves("game").join("a.sav")).unwrap_or_default()
    }
    fn head(&self) -> Option<Head> {
        self.e().store().head("game").unwrap()
    }
    fn head_id(&self) -> String {
        self.head().unwrap().snapshot_id
    }
    fn snaps(&self, t: Trigger) -> Vec<Snapshot> {
        self.e().list(Some("game")).unwrap().into_iter().filter(|s| s.trigger == t).collect()
    }
    /// Saves held by the local store, as text.
    fn kept(&self) -> BTreeSet<String> {
        let all = self.e().list(Some("game")).unwrap();
        all.iter().map(|s| text_of(self.e(), s)).collect()
    }
}

fn text_of(e: &Engine, s: &Snapshot) -> String {
    let mut out = Vec::new();
    for f in s.files.iter().filter(|f| f.path.as_str().ends_with("a.sav")) {
        e.store().read_blob(&f.hash, Some(f.size), &mut out).unwrap();
    }
    String::from_utf8(out).unwrap()
}

struct World {
    clock: Arc<TestClock>,
    backend: FakeBackend,
    d: Vec<Device>,
}

impl World {
    /// One device per clock offset.
    fn new(offsets: &[Duration]) -> Self {
        let clock = Arc::new(TestClock::new());
        let backend = FakeBackend::default();
        *backend.clock.lock().unwrap() = Some(clock.clone());
        let mut w = Self { clock, backend, d: Vec::new() };
        offsets.iter().for_each(|o| w.add(*o));
        w
    }
    fn add(&mut self, offset: Duration) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(home.join("game")).unwrap();
        let mut d = Device {
            clock: Arc::new(OffClock(self.clock.clone(), offset)),
            detector: Arc::new(FakeDetector::new(RunState::Idle)),
            faults: Arc::new(FaultAt::new()),
            engine: None,
            syncer: Syncer::new(),
            sets: vec![set_for(&home)],
            dir,
        };
        d.open();
        self.d.push(d);
    }
    /// Devices whose skew is known and, unless told otherwise, trusted.
    fn trusted(offsets: &[Duration]) -> Self {
        let mut w = Self::new(offsets);
        for _ in 0..3 {
            (0..w.d.len()).for_each(|i| drop(w.sync(i)));
        }
        w
    }
    fn sync(&mut self, i: usize) -> SyncStatus {
        self.clock.advance(Duration::seconds(5));
        let d = &mut self.d[i];
        let before = d.saved();
        let engine = d.engine.as_ref().unwrap();
        let s = d.syncer.sync(engine, &self.backend, &d.sets, 0.0).unwrap();
        // Whatever sync did, the saves that were there are in a snapshot (S14).
        if !before.is_empty() && d.saved() != before {
            assert!(d.kept().contains(&before), "{before:?} was lost");
        }
        s
    }
    fn game(&mut self, i: usize) -> GameStatus {
        self.sync(i).games.remove(0)
    }
    fn state(&mut self, i: usize) -> GameState {
        self.game(i).state
    }
    fn play(&mut self, i: usize, text: &str) {
        self.clock.advance(Duration::seconds(5));
        self.d[i].save(text);
        // A snapshot at the time of play, as the watcher takes it.
        let d = &self.d[i];
        d.e().snapshot_on_exit(&d.sets[0]).unwrap();
    }
    fn resolve(&mut self, i: usize, c: Choice) -> Action {
        let d = &mut self.d[i];
        d.syncer.resolve(d.engine.as_ref().unwrap(), &d.sets[0], c).unwrap()
    }
    fn wait(&self, d: Duration) {
        self.clock.advance(d);
    }
    /// Every save in any snapshot, on any device or the backend.
    fn kept_anywhere(&self) -> BTreeSet<String> {
        self.d.iter().flat_map(Device::kept).collect()
    }
    /// Sync all until nothing changes; the user keeps their own side if asked.
    fn settle(&mut self) {
        for _ in 0..12 {
            let mut quiet = true;
            for i in 0..self.d.len() {
                let g = self.game(i);
                if g.conflict_pending() {
                    self.resolve(i, Choice::Local);
                    quiet = false;
                }
                quiet &= g.state == GameState::InSync;
            }
            let heads: BTreeSet<_> =
                self.d.iter().map(|d| d.head().map(|h| h.snapshot_id)).collect();
            if quiet && heads.len() <= 1 {
                let saves: BTreeSet<_> = self.d.iter().map(Device::saved).collect();
                assert_eq!(saves.len(), 1, "same head, different saves");
                return;
            }
        }
        panic!("did not converge");
    }
    fn assert_immutable_objects_written_once(&self) {
        let mut seen = BTreeSet::new();
        for k in self.backend.puts.lock().unwrap().iter() {
            if !k.as_str().starts_with("devices/") {
                assert!(seen.insert(k.clone()), "{k} was written twice");
            }
        }
    }
}

fn on_backend(w: &World, text: &str) -> bool {
    let hex = Hash::of(text.as_bytes()).hex();
    let key = backend::key(&format!("blobs/{}/{hex}.zst", &hex[..2]));
    w.backend.stat(&key).unwrap().is_some()
}

fn json(b: &FakeBackend, key: &str) -> serde_json::Value {
    serde_json::from_slice(&backend::read(b, key).unwrap()).unwrap()
}

// ---------------------------------------------------------------- push, pull

#[test]
fn layout_head_last_and_repeating_a_push_is_a_no_op() {
    let mut w = World::new(&[Duration::ZERO]);
    w.play(0, "one");
    assert_eq!(w.game(0).last_action, Some(Action::Pushed));
    let (id, snap) = (w.d[0].id(), w.d[0].head_id());
    let hex = Hash::of(b"one").hex();
    let head = format!("devices/{id}/games/game/head.json");
    let puts: Vec<_> = w.backend.puts.lock().unwrap().iter().map(|k| k.to_string()).collect();
    let device = format!("devices/{id}.json");
    let want = [
        "STORE.json".to_owned(),
        device.clone(),
        device.clone(),
        format!("blobs/{}/{hex}.zst", &hex[..2]),
        format!("snapshots/game/{snap}.json"),
        head.clone(),
    ];
    assert_eq!(puts, want);
    assert_eq!(json(&w.backend, &head)["snapshot_id"], snap);
    assert_eq!(json(&w.backend, &device)["skew_samples_ms"], serde_json::json!([0]));
    // Again, also by an engine that forgot everything: only the device file.
    let before = w.backend.list("").unwrap();
    assert_eq!(w.state(0), GameState::InSync);
    fs::remove_file(w.d[0].dir.path().join("state/sync.json")).unwrap();
    w.d[0].open();
    assert_eq!(w.state(0), GameState::InSync);
    let names = |v: Vec<saveharbour_core::backend::ObjectMeta>| -> Vec<_> {
        v.into_iter().map(|m| m.key).collect()
    };
    assert_eq!(names(w.backend.list("").unwrap()), names(before));
    w.assert_immutable_objects_written_once();
}

#[test]
fn turns_are_never_a_conflict() {
    // Untrusted clocks: descent alone decides.
    let mut w = World::new(&[Duration::ZERO, Duration::hours(-3)]);
    for n in 0..6 {
        let (me, other) = (n % 2, 1 - n % 2);
        let text = format!("turn {n}");
        w.play(me, &text);
        w.play(me, &format!("{text}b")); // the first one is replaced, unsynced
        assert_eq!(w.state(me), GameState::InSync);
        let g = w.game(other);
        assert_eq!(g.state, GameState::InSync);
        let Some(Action::Pulled { pre_restore }) = g.last_action else { panic!("{g:?}") };
        assert_eq!(w.d[other].saved(), format!("{text}b"));
        assert_eq!(w.d[other].head_id(), w.d[me].head_id());
        assert_eq!(w.d[other].head().unwrap().base_id, Some(w.d[me].head_id()));
        assert!(w.d[other].snaps(Trigger::PreRestore).iter().any(|s| s.id == pre_restore));
        assert_eq!(w.state(me), GameState::InSync);
    }
    assert!(w.d.iter().all(|d| d.snaps(Trigger::ConflictLoser).is_empty()));
    w.assert_immutable_objects_written_once();
}

/// Even if the version in between never reached the backend nor survived here.
#[test]
fn pruned_history_is_not_a_conflict() {
    let mut w = World::new(&[Duration::ZERO, Duration::ZERO]);
    w.play(0, "one");
    w.sync(0);
    w.sync(1);
    let middle = {
        w.play(0, "two");
        w.d[0].head_id()
    };
    w.play(0, "three");
    let path = w.d[0].dir.path().join(format!("store/snapshots/game/{middle}.json"));
    let _ = fs::remove_file(path);
    w.sync(0);
    assert_eq!(w.state(1), GameState::InSync);
    assert_eq!(w.d[1].saved(), "three");
}

#[test]
fn rolling_back_is_a_new_version_for_the_others() {
    let mut w = World::new(&[Duration::ZERO, Duration::ZERO]);
    w.play(0, "one");
    let first = w.d[0].head_id();
    w.sync(0);
    w.sync(1);
    w.play(1, "two");
    w.sync(1);
    w.sync(0);
    assert_eq!(w.d[0].saved(), "two");
    w.d[0].e().restore(&w.d[0].sets[0], &first).unwrap();
    assert_eq!(w.state(0), GameState::InSync);
    assert_eq!(w.d[0].saved(), "one", "sync must not undo the user's restore");
    assert_eq!(w.state(1), GameState::InSync);
    assert_eq!(w.d[1].saved(), "one");
    w.settle();
}

#[test]
fn equal_saves_on_both_sides_are_no_conflict() {
    let mut w = World::new(&[Duration::ZERO, Duration::ZERO]);
    for text in ["same", "same again"] {
        w.play(0, text);
        w.play(1, text);
        w.settle();
        assert!(w.d.iter().all(|d| d.snaps(Trigger::ConflictLoser).is_empty()));
    }
    w.play(1, "next");
    w.settle();
    assert_eq!(w.d[0].saved(), "next");
}

#[test]
fn unchanged_since_base_pulls() {
    let mut w = World::new(&[Duration::ZERO, Duration::ZERO]);
    w.play(0, "one");
    w.sync(0);
    w.sync(1);
    // Played and reverted here: another snapshot, but the content of B.
    w.play(1, "tried");
    w.play(1, "one");
    assert_ne!(w.d[1].head_id(), w.d[0].head_id());
    w.play(0, "two");
    w.sync(0);
    assert_eq!(w.state(1), GameState::InSync);
    assert_eq!(w.d[1].saved(), "two");
    assert!(w.d[1].snaps(Trigger::ConflictLoser).is_empty());
}

// ----------------------------------------------------------------- conflicts

/// Real devices for every combination of trust and time.
#[test]
fn conflict_matrix() {
    for (a_trusted, b_trusted) in [(true, true), (true, false), (false, true), (false, false)] {
        for (gap, clear) in [(Duration::seconds(30), false), (MIN * 3, true)] {
            for later in [0, 1] {
                // `later` played last; device 1 is the one that finds the conflict.
                let case = format!("{a_trusted} {b_trusted} {gap} {later}");
                let mut w = World::trusted(&[Duration::ZERO, Duration::ZERO]);
                w.play(0, "base");
                w.sync(0);
                w.sync(1);
                w.play(1 - later, "early");
                w.wait(gap - Duration::seconds(5));
                w.play(later, "late");
                w.sync(0);
                for (i, trusted) in [(0, a_trusted), (1, b_trusted)] {
                    if !trusted {
                        distrust(&mut w, i);
                    }
                }
                let g = w.game(1);
                let auto = a_trusted && b_trusted && clear;
                let (mine, theirs) = if later == 1 { ("late", "early") } else { ("early", "late") };
                if !auto {
                    assert_eq!(g.state, GameState::ConflictPending, "{case}");
                    assert_eq!(w.d[1].saved(), mine, "{case}: the save must not be touched");
                    // R10: both restorable, here and now.
                    let kept = w.d[1].kept();
                    assert!(kept.contains("early") && kept.contains("late"), "{case}");
                    let c = g.conflict.unwrap();
                    assert_eq!(c.remote_device, w.d[0].id());
                    assert_eq!(
                        text_of(
                            w.d[1].e(),
                            &w.d[1].e().store().snapshot("game", &c.remote).unwrap()
                        ),
                        theirs
                    );
                } else {
                    assert_eq!(g.state, GameState::InSync, "{case}");
                    assert_eq!(w.d[1].saved(), "late", "{case}");
                    let losers = w.d[1].snaps(Trigger::ConflictLoser);
                    assert_eq!(losers.len(), 1, "{case}");
                    assert_eq!(losers[0].tags, ["conflict-loser"]);
                    assert_eq!(text_of(w.d[1].e(), &losers[0]), "early");
                    match g.last_action.unwrap() {
                        Action::KeptLocal { archived } => {
                            assert_eq!((later, &archived), (1, &losers[0].id));
                        }
                        Action::KeptRemote { archived } => {
                            assert_eq!((later, &archived), (0, &losers[0].id));
                        }
                        a => panic!("{case}: {a:?}"),
                    }
                    // The archive is on the backend as well.
                    let key = format!("snapshots/game/{}.json", losers[0].id);
                    assert!(w.backend.stat(&backend::key(&key)).unwrap().is_some(), "{case}");
                    // The other device follows without a second conflict.
                    w.settle();
                    assert_eq!(w.d[0].saved(), "late", "{case}");
                    assert!(w.d[0].snaps(Trigger::ConflictLoser).is_empty(), "{case}");
                }
                w.assert_immutable_objects_written_once();
            }
        }
    }
}

/// Make a device's samples disagree, for itself and on the backend.
fn distrust(w: &mut World, i: usize) {
    let path = w.d[i].dir.path().join("state/sync.json");
    let mut v: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    v["skew"] = serde_json::json!([0, 60_001, 0]);
    fs::write(&path, v.to_string()).unwrap();
    let key = format!("devices/{}.json", w.d[i].id());
    let mut v = json(&w.backend, &key);
    v["skew_samples_ms"] = serde_json::json!([0, 60_001, 0]);
    w.backend.tamper(&key, Some(v.to_string().as_bytes()));
}

fn pending_world() -> World {
    let mut w = World::trusted(&[Duration::ZERO, Duration::ZERO]);
    w.play(0, "zero");
    w.play(1, "one");
    w.sync(0);
    let s = w.sync(1);
    assert!(s.conflict_pending);
    assert_eq!(s.games[0].state, GameState::ConflictPending);
    w
}

#[test]
fn pending_conflict_waits_for_the_user_and_reaches_the_others() {
    for choice in [Choice::Local, Choice::Remote] {
        let mut w = pending_world();
        // Days pass, devices restart: still not resolved by time.
        w.wait(Duration::days(3));
        w.d[1].open();
        assert_eq!(w.state(1), GameState::ConflictPending);
        w.play(1, "one, played on");
        assert_eq!(w.state(1), GameState::ConflictPending);
        // GC leaves both versions alone.
        w.wait(Duration::days(40));
        w.d[1].e().gc(Retention::Free, false).unwrap();
        // Choosing works offline.
        *w.backend.down.lock().unwrap() = Some(Fail::Network);
        let action = w.resolve(1, choice);
        *w.backend.down.lock().unwrap() = None;
        let (won, lost) = match choice {
            Choice::Local => ("one, played on", "zero"),
            Choice::Remote => ("zero", "one, played on"),
        };
        let (Action::KeptLocal { archived } | Action::KeptRemote { archived }) = action else {
            panic!()
        };
        let loser = w.d[1].e().store().snapshot("game", &archived).unwrap();
        assert_eq!(text_of(w.d[1].e(), &loser), lost);
        assert_eq!(w.state(1), GameState::InSync);
        assert_eq!(w.state(0), GameState::InSync, "the other device is not asked again");
        assert_eq!((w.d[0].saved(), w.d[1].saved()), (won.into(), won.into()));
        // An archived version can be restored, and then counts as new.
        w.d[1].e().restore(&w.d[1].sets[0], &archived).unwrap();
        w.settle();
        assert_eq!(w.d[0].saved(), lost);
    }
}

#[test]
fn pending_game_pauses_while_others_go_on() {
    let mut w = World::trusted(&[Duration::ZERO, Duration::ZERO]);
    for d in &mut w.d {
        let mut other = set_for(&d.home());
        other.game_id = "other".into();
        other.patterns = vec!["<home>/other".into()];
        fs::create_dir_all(d.saves("other")).unwrap();
        d.sets.push(other);
    }
    w.play(0, "zero");
    w.play(1, "one");
    w.d[0].save_in("other", "fine");
    w.sync(0);
    let s = w.sync(1);
    assert_eq!(s.games[0].state, GameState::ConflictPending);
    assert!(s.games[0].pending_uploads > 0);
    assert_eq!(s.games[1].state, GameState::InSync);
    assert_eq!(fs::read_to_string(w.d[1].saves("other").join("a.sav")).unwrap(), "fine");
    let mine = format!("devices/{}/games/game/head.json", w.d[1].id());
    assert!(w.backend.stat(&backend::key(&mine)).unwrap().is_none(), "paused means paused");
    w.d[1].save_in("other", "better");
    w.sync(1);
    w.sync(0);
    assert_eq!(fs::read_to_string(w.d[0].saves("other").join("a.sav")).unwrap(), "better");
    assert_eq!((w.d[0].saved(), w.d[1].saved()), ("zero".into(), "one".into()));
}

#[test]
fn conflict_losers_are_kept_for_90_days() {
    let mut w = World::trusted(&[Duration::ZERO, Duration::ZERO]);
    w.play(0, "early");
    w.sync(0);
    // The content is old already when it loses: the days count from then.
    w.wait(Duration::days(200));
    w.play(1, "late");
    assert!(matches!(w.game(1).last_action, Some(Action::KeptLocal { .. })));
    let loser = w.d[1].snaps(Trigger::ConflictLoser).remove(0);
    for days in [1, 88] {
        w.wait(Duration::days(days));
        w.play(1, &format!("after {days}"));
        w.sync(1);
        w.d[1].e().gc(Retention::Free, false).unwrap();
        assert_eq!(w.d[1].snaps(Trigger::ConflictLoser), std::slice::from_ref(&loser));
        assert_eq!(text_of(w.d[1].e(), &loser), "early");
    }
    w.wait(Duration::DAY * 2);
    w.d[1].e().gc(Retention::Free, false).unwrap();
    assert!(w.d[1].snaps(Trigger::ConflictLoser).is_empty(), "then the policy applies");
}

// ------------------------------------------------------------- local safety

#[test]
fn running_games_are_left_alone() {
    for state in [RunState::Running, RunState::Unknown] {
        let mut w = World::new(&[Duration::ZERO, Duration::ZERO]);
        w.play(0, "zero");
        w.sync(0);
        w.d[1].detector.set("game", state);
        w.d[1].save("being written");
        assert_eq!(w.state(1), GameState::Running);
        assert_eq!(w.d[1].saved(), "being written");
        assert!(w.d[1].e().list(None).unwrap().is_empty());
        w.d[1].detector.set("game", RunState::Idle);
        assert_ne!(w.state(1), GameState::Running);
    }
}

/// The game starts at any query: full old or full new state, and no version lost.
#[test]
fn game_starting_meanwhile_is_safe() {
    for n in 0.. {
        let mut w = World::new(&[Duration::ZERO, Duration::ZERO]);
        w.play(0, "one");
        w.sync(0);
        w.sync(1);
        w.play(0, "two");
        w.sync(0);
        w.d[1].detector.start_at(Some(n));
        let g = w.game(1);
        let queries = w.d[1].detector.calls();
        w.d[1].detector.start_at(None);
        assert!(["one", "two"].contains(&&*w.d[1].saved()), "{n}");
        if queries > n {
            let ok = matches!(g.state, GameState::Running | GameState::InSync);
            assert!(ok, "{n}: {g:?}");
        }
        assert_eq!(w.state(1), GameState::InSync, "{n}");
        assert_eq!(w.d[1].saved(), "two", "{n}");
        if queries <= n {
            assert!(n > 5);
            break;
        }
    }
}

#[test]
fn saves_that_change_during_the_download_are_not_overwritten() {
    let mut w = World::new(&[Duration::ZERO, Duration::ZERO]);
    w.play(0, "one");
    w.sync(0);
    w.sync(1);
    w.play(0, "two");
    w.sync(0);
    let file = w.d[1].saves("game").join("a.sav");
    *w.backend.on_blob.lock().unwrap() =
        Some(Box::new(move || fs::write(&file, "changed meanwhile").unwrap()));
    let g = w.game(1);
    assert_eq!((g.state, g.last_error), (GameState::Error, Some("changed")));
    assert_eq!(w.d[1].saved(), "changed meanwhile");
    assert_eq!(w.state(1), GameState::ConflictPending);
    assert_eq!(w.d[1].saved(), "changed meanwhile");
}

#[test]
fn vanished_saves_are_not_a_deletion() {
    let mut w = World::new(&[Duration::ZERO, Duration::ZERO]);
    w.play(0, "one");
    w.sync(0);
    w.sync(1);
    fs::remove_file(w.d[1].saves("game").join("a.sav")).unwrap();
    w.play(0, "two");
    w.sync(0);
    assert_eq!(w.state(1), GameState::NoSaves);
    assert_eq!(w.d[1].saved(), "");
    w.sync(0);
    assert_eq!(w.d[0].saved(), "two");
    w.d[1].save("one");
    assert_eq!(w.state(1), GameState::InSync);
    assert_eq!(w.d[1].saved(), "two");
}

#[test]
fn excluded_files_are_not_deleted_elsewhere() {
    let mut w = World::new(&[Duration::ZERO, Duration::ZERO]);
    fs::write(w.d[0].saves("game").join("b.cfg"), "config").unwrap();
    w.play(0, "one");
    w.sync(0);
    w.sync(1);
    w.d[1].sets[0].excludes = vec!["<home>/game/b.cfg".into()];
    w.d[1].save("two");
    let g = w.game(1);
    assert_eq!((g.state, g.last_error), (GameState::Error, Some("invalid")));
    w.sync(0);
    assert!(w.d[0].saves("game").join("b.cfg").exists());
    w.d[1].sets[0].excludes.clear();
    w.settle();
    assert_eq!(w.d[0].saved(), "two");
}

#[test]
fn several_installs_of_a_game_are_refused() {
    let mut w = World::new(&[Duration::ZERO]);
    w.d[0].save("one");
    let copy = w.d[0].sets[0].clone();
    w.d[0].sets.push(copy);
    let s = w.sync(0);
    assert_eq!(s.games.len(), 1);
    assert_eq!((s.games[0].state, s.games[0].last_error), (GameState::Error, Some("invalid")));
}

// ----------------------------------------------------------- bad objects

#[test]
fn corrupt_downloads_change_nothing() {
    let mut w = World::new(&[Duration::ZERO, Duration::ZERO]);
    w.play(0, "one");
    w.sync(0);
    w.sync(1);
    w.play(0, "two");
    w.sync(0);
    let hex = Hash::of(b"two").hex();
    let key = format!("blobs/{}/{hex}.zst", &hex[..2]);
    let good = backend::read(&w.backend, &key).unwrap();
    let mut flipped = good.clone();
    *flipped.last_mut().unwrap() ^= 1;
    let other = [b"SSB1\x00".as_slice(), b"six"].concat();
    let huge = [b"SSB1\x01".to_vec(), zstd::encode_all(&[0u8; 1 << 20][..], 3).unwrap()].concat();
    let cut = &good[..good.len() - 3];
    let bad: [&[u8]; 8] = [b"", b"SSB", b"SSB1\x01", b"garbage...", &flipped, &other, &huge, cut];
    for content in bad {
        w.backend.tamper(&key, Some(content));
        let s = w.sync(1);
        assert_eq!(s.games[0].last_error, Some("integrity"), "{content:?}");
        assert_eq!(s.backend, BackendStatus::Ready, "the backend itself is fine");
        assert_eq!(w.d[1].saved(), "one");
        assert!(!w.d[1].e().store().blob_path(&Hash::of(b"two")).exists());
    }
    w.backend.tamper(&key, None);
    assert_eq!(w.game(1).last_error, Some("not_found"));
    // Differently compressed, or not at all, is fine.
    w.backend.tamper(&key, Some(b"SSB1\x00two"));
    assert_eq!(w.state(1), GameState::InSync);
    assert_eq!(w.d[1].saved(), "two");
}

#[test]
fn damaged_heads_and_device_files_of_others_do_not_block() {
    let mut w = World::trusted(&[Duration::ZERO, Duration::ZERO]);
    w.play(0, "zero");
    w.sync(0);
    let id = w.d[0].id();
    let head = format!("devices/{id}/games/game/head.json");
    let good = backend::read(&w.backend, &head).unwrap();
    let at = r#""updated_at":"2026-01-01T00:00:00Z","base_id":null"#;
    let bad = [
        "{".to_owned(),
        format!(r#"{{"snapshot_id":"../../x",{at}}}"#),
        format!(r#"{{"snapshot_id":"01NONE",{at}}}"#),
    ];
    for (n, content) in bad.iter().enumerate() {
        w.backend.tamper(&head, Some(content.as_bytes()));
        w.play(1, &format!("one {n}"));
        assert_eq!(w.state(1), GameState::InSync, "{content}");
    }
    w.backend.tamper(&head, Some(&good));
    w.backend.tamper(&format!("devices/{id}.json"), Some(b"nonsense"));
    w.wait(MIN * 10);
    w.play(1, "much later");
    assert_eq!(w.state(1), GameState::ConflictPending, "unknown skew is not trusted");
}

#[test]
fn newer_remote_format_is_refused() {
    let mut w = World::new(&[Duration::ZERO]);
    w.backend.tamper("STORE.json", Some(br#"{"format":2}"#));
    w.play(0, "one");
    let s = w.sync(0);
    assert_eq!(s.last_error, Some("invalid"));
    assert_eq!((s.games[0].state, s.pending_uploads), (GameState::Pending, 1));
    assert!(w.backend.puts.lock().unwrap().is_empty());
}

#[test]
fn hostile_times_do_not_panic() {
    let mut w = World::trusted(&[Duration::ZERO, Duration::ZERO]);
    w.play(0, "zero");
    w.sync(0);
    let key = format!("snapshots/game/{}.json", w.d[0].head_id());
    let mut v = json(&w.backend, &key);
    for (at, skew) in [("9999-12-31T23:59:59Z", i64::MIN), ("0000-01-01T00:00:00Z", i64::MAX)] {
        v["created_at"] = at.into();
        v["skew_ms"] = skew.into();
        w.backend.tamper(&key, Some(v.to_string().as_bytes()));
        w.d[1].save("one");
        let d = &mut w.d[1];
        let _ = fs::remove_dir_all(d.dir.path().join("store/snapshots"));
        let _ = fs::remove_dir_all(d.dir.path().join("store/heads"));
        let _ = fs::remove_file(d.dir.path().join("state/sync.json"));
        d.open();
        assert_eq!(w.state(1), GameState::ConflictPending);
    }
}

// ----------------------------------------------------- failures and retries

#[test]
fn offline_queues_and_catches_up() {
    let mut w = World::new(&[Duration::ZERO, Duration::ZERO]);
    w.sync(0);
    *w.backend.down.lock().unwrap() = Some(Fail::Network);
    w.play(0, "one");
    let s = w.sync(0);
    assert_eq!((s.backend, s.last_error), (BackendStatus::Waiting, Some("backend")));
    assert_eq!((s.games[0].state, s.pending_uploads), (GameState::Pending, 1));
    assert_eq!(s.games[0].pending_uploads, 1);
    // S10: snapshots go on while waiting.
    w.d[0].save("two");
    assert_eq!(w.sync(0).pending_uploads, 2);
    assert!(w.d[0].kept().contains("two"));
    *w.backend.down.lock().unwrap() = None;
    let s = w.sync(0);
    assert_eq!(s.pending_uploads, 2, "still backing off");
    w.wait(Duration::HOUR);
    let s = w.sync(0);
    assert_eq!((s.pending_uploads, s.backend, s.last_error), (0, BackendStatus::Ready, None));
    w.sync(1);
    assert_eq!(w.d[1].saved(), "two");
}

/// What a front end does when it already knows the backend cannot be reached.
#[test]
fn an_unreachable_backend_only_costs_the_local_side() {
    let mut w = World::new(&[Duration::ZERO]);
    w.sync(0);
    w.play(0, "one");
    let d = &mut w.d[0];
    let down = Unreachable::new(Error::Backend { status: None, msg: "no route".into() });
    let s = d.syncer.sync(d.engine.as_ref().unwrap(), &down, &d.sets, 0.0).unwrap();
    assert_eq!((s.backend, s.pending_uploads), (BackendStatus::Waiting, 1));
    d.syncer.retry_now();
    assert_eq!(w.sync(0).pending_uploads, 0);
}

#[test]
fn both_sides_of_a_conflict_can_be_reviewed() {
    let mut w = pending_world();
    let s = w.sync(1);
    let d = &w.d[1];
    let r = review(d.e(), &s.games[0].game, s.games[0].conflict.as_ref().unwrap()).unwrap();
    assert_eq!((r.local.files, r.remote.files), (1, 1));
    assert!(r.local.last_played > r.remote.last_played);
    assert_eq!(r.local.device_name.as_deref(), Some(d.e().device_name()));
    let v = serde_json::to_value(&r).unwrap();
    assert!(v["remote"]["last_played"].is_string() && v["remote"]["device_name"].is_null());
}

#[test]
fn rejected_credentials_stop_until_reset() {
    let mut w = World::new(&[Duration::ZERO]);
    w.play(0, "one");
    *w.backend.down.lock().unwrap() = Some(Fail::Status(401));
    assert_eq!(w.sync(0).backend, BackendStatus::CredentialsRejected);
    *w.backend.down.lock().unwrap() = None;
    w.wait(Duration::DAY);
    assert_eq!(w.sync(0).backend, BackendStatus::CredentialsRejected);
    w.d[0].syncer.retry_now();
    assert_eq!(w.state(0), GameState::InSync);
}

#[test]
fn full_backend_still_downloads() {
    let mut w = World::new(&[Duration::ZERO, Duration::ZERO]);
    w.play(0, "one");
    w.sync(0);
    w.sync(1);
    w.play(0, "two");
    w.sync(0);
    w.backend.script(&[Some(Fail::Status(507))]);
    let s = w.sync(1);
    assert_eq!(s.backend, BackendStatus::QuotaExceeded);
    assert_eq!(w.d[1].saved(), "two");
    w.play(1, "three");
    let s = w.sync(1);
    assert_eq!((s.games[0].state, s.pending_uploads > 0), (GameState::Pending, true));
    w.d[1].syncer.retry_now();
    w.settle();
    assert_eq!(w.d[0].saved(), "three");
}

/// Every upload step fails once; readers never see a head without its content.
#[test]
fn interrupted_uploads_resume() {
    for fail_at in 0..8 {
        let mut w = World::trusted(&[Duration::ZERO, Duration::ZERO]);
        w.play(0, "one");
        w.sync(0);
        w.sync(1);
        w.play(0, "two");
        let mut steps = vec![None; fail_at];
        steps.push(Some(Fail::Status(503)));
        w.backend.script(&steps);
        w.sync(0);
        w.backend.script(&[]);
        let s = w.game(1);
        assert_eq!((s.state, s.last_error), (GameState::InSync, None), "{fail_at}");
        w.wait(Duration::HOUR);
        w.settle();
        assert_eq!(w.d[1].saved(), "two", "{fail_at}");
        w.assert_immutable_objects_written_once();
    }
}

/// The process dies at any local write of a sync that resolves a conflict.
#[test]
fn crash_anywhere_loses_nothing() {
    for remote_wins in [true, false] {
        for n in (0..).step_by(3) {
            let mut w = World::trusted(&[Duration::ZERO, Duration::ZERO]);
            w.play(0, "base");
            w.sync(0);
            w.sync(1);
            w.play(usize::from(remote_wins), "early");
            w.wait(MIN * 5);
            w.play(usize::from(!remote_wins), "late");
            w.sync(0);
            w.clock.advance(Duration::seconds(5));
            w.d[1].faults.arm(n, Fault::Crash);
            let d = &mut w.d[1];
            let _ = d.syncer.sync(d.engine.as_ref().unwrap(), &w.backend, &d.sets, 0.0);
            let finished = d.faults.count() <= n;
            d.faults.disarm();
            d.open();
            assert!(["early", "late"].contains(&&*d.saved()), "{n}: {}", d.saved());
            assert!(d.kept().contains(if remote_wins { "early" } else { "late" }), "{n}");
            w.settle();
            assert_eq!(w.d[0].saved(), "late", "{remote_wins} {n}");
            let kept = w.kept_anywhere();
            assert!(kept.contains("early") && kept.contains("late"), "{n}");
            assert!(w.d[1].snaps(Trigger::ConflictLoser).len() <= 1, "{n}");
            w.assert_immutable_objects_written_once();
            if finished {
                assert!(n > 20);
                break;
            }
        }
    }
}

// ------------------------------------------------------------------ devices

#[test]
fn device_name_and_id() {
    let mut w = World::new(&[Duration::ZERO]);
    let id = w.d[0].id();
    assert_eq!((id.len(), &id[..2]), (34, "d-"));
    assert_eq!(w.d[0].e().device_name(), "unnamed");
    for bad in ["", "  ", "a\nb", &"x".repeat(65)] {
        assert!(w.d[0].engine.as_mut().unwrap().rename_device(bad).is_err(), "{bad:?}");
    }
    w.d[0].engine.as_mut().unwrap().rename_device(" Tom's Deck ").unwrap();
    w.d[0].open();
    assert_eq!((w.d[0].e().device_name(), w.d[0].id()), ("Tom's Deck", id.clone()));
    w.sync(0);
    let devices = Syncer::devices(&w.backend).unwrap();
    assert_eq!((devices.len(), &*devices[0].0, &*devices[0].1.name), (1, &*id, "Tom's Deck"));
}

#[test]
fn adopting_an_old_id_brings_its_saves_back() {
    let mut w = World::trusted(&[Duration::ZERO, Duration::ZERO]);
    w.play(0, "before the reinstall");
    w.sync(0);
    let old = w.d[0].id();
    // Nothing played since, or something played before adopting.
    for new_save in [None, Some("new game")] {
        w.add(Duration::ZERO);
        let i = w.d.len() - 1;
        if let Some(text) = new_save {
            w.play(i, text);
        }
        let e = w.d[i].engine.as_mut().unwrap();
        assert!(matches!(e.adopt_device("../x"), Err(Error::Invalid(_))));
        e.adopt_device(&old).unwrap();
        assert_eq!(w.d[i].id(), old);
        w.d[i].open();
        assert_eq!(w.d[i].id(), old);
        let state = w.state(i);
        match new_save {
            None => assert_eq!(w.d[i].saved(), "before the reinstall"),
            Some(text) => {
                // The own head of the former life is not overwritten.
                assert_eq!(state, GameState::ConflictPending);
                assert_eq!(w.d[i].saved(), text);
                assert!(w.d[i].kept().contains("before the reinstall"));
                let head = json(&w.backend, &format!("devices/{old}/games/game/head.json"));
                assert_eq!(head["snapshot_id"], w.d[0].head_id());
            }
        }
    }
}

// -------------------------------------------------------------------- clocks

#[test]
fn skew_is_measured_recorded_and_warned_about() {
    for (offset, warn) in [(Duration::minutes(10), true), (Duration::minutes(5), false)] {
        for offset in [offset, -offset] {
            let mut w = World::new(&[offset]);
            let s = w.sync(0);
            assert_eq!((s.skew_trusted, s.skew_warning), (false, warn), "one sample");
            let s = w.sync(0);
            assert_eq!((s.skew_trusted, s.skew_warning), (true, warn));
            assert_eq!(i128::from(s.skew_ms), offset.whole_milliseconds());
            w.play(0, "one");
            let snap = w.d[0].snaps(Trigger::Exit).remove(0);
            assert_eq!(snap.skew_ms, s.skew_ms);
            // Also by an engine that has just been started.
            w.d[0].open();
            w.play(0, "two");
            assert_eq!(w.d[0].snaps(Trigger::Exit).pop().unwrap().skew_ms, s.skew_ms);
        }
    }
}

#[test]
fn offset_clock_does_not_decide() {
    for offset in [MIN * 10, -MIN * 10] {
        for late in [0, 1] {
            let mut w = World::trusted(&[offset, Duration::ZERO]);
            w.play(1 - late, "early");
            w.wait(MIN * 5);
            w.play(late, "late");
            w.sync(0);
            assert_eq!(w.state(1), GameState::InSync);
            w.settle();
            assert_eq!((w.d[0].saved(), w.d[1].saved()), ("late".into(), "late".into()));
        }
    }
}

/// Taken before the skew was known: its time says nothing.
#[test]
fn snapshots_older_than_the_measurement_are_not_trusted() {
    let mut w = World::new(&[MIN * 10, Duration::ZERO]);
    w.play(0, "early, but claims to be later");
    // Device 1 is trusted before it has anything to compare.
    (0..3).for_each(|_| drop(w.sync(1)));
    w.wait(MIN * 5);
    w.play(1, "late");
    for _ in 0..3 {
        assert_eq!(w.sync(0).games[0].state, GameState::InSync);
    }
    let s = w.sync(1);
    assert!(s.skew_trusted);
    assert_eq!(s.games[0].state, GameState::ConflictPending);
    assert_eq!(w.d[1].saved(), "late");
}

#[test]
fn three_devices_interleaved() {
    let mut w = World::trusted(&[Duration::ZERO, MIN * 10, Duration::seconds(-20)]);
    w.play(0, "start");
    w.settle();
    // Turns.
    for n in 0..6 {
        w.wait(MIN * 3);
        w.play(n % 3, &format!("turn {n}"));
        (0..3).for_each(|i| drop(w.sync((n + i) % 3)));
        assert!(w.d.iter().all(|d| d.saved() == format!("turn {n}")), "{n}");
    }
    // All three at once, minutes apart: the last one wins everywhere.
    for order in [[0, 1, 2], [2, 1, 0], [1, 2, 0], [1, 0, 2], [0, 2, 1], [2, 0, 1]] {
        let mut texts = Vec::new();
        for i in order {
            w.wait(MIN * 3);
            let text = format!("{order:?} by {i}");
            w.play(i, &text);
            texts.push(text);
        }
        w.settle();
        assert!(w.d.iter().all(|d| &d.saved() == texts.last().unwrap()), "{order:?}");
        let kept = w.kept_anywhere();
        assert!(texts.iter().all(|t| kept.contains(t)), "{order:?}");
    }
    // Two at the same moment: somebody is asked, the third goes along.
    w.play(0, "tie a");
    w.play(1, "tie b");
    w.sync(0);
    assert_eq!(w.state(1), GameState::ConflictPending);
    assert_eq!(w.state(2), GameState::InSync);
    assert_eq!(w.d[2].saved(), "tie a");
    w.resolve(1, Choice::Local);
    w.settle();
    assert!(w.d.iter().all(|d| d.saved() == "tie b"));
    assert!(w.kept_anywhere().contains("tie a"));
    w.assert_immutable_objects_written_once();
}

// ---------------------------------------------------------------- properties

#[derive(Debug, Clone)]
enum Op {
    Play(usize),
    Sync(usize),
    Wait(i64),
    Restart(usize),
    FailPut(usize, usize),
    Resolve(usize, bool),
    RollBack(usize),
}

fn ops() -> impl Strategy<Value = Vec<Op>> {
    let dev = 0usize..3;
    let op = prop_oneof![
        4 => dev.clone().prop_map(Op::Play),
        6 => dev.clone().prop_map(Op::Sync),
        2 => (1i64..400).prop_map(Op::Wait),
        1 => dev.clone().prop_map(Op::Restart),
        1 => (dev.clone(), 0usize..6).prop_map(|(d, n)| Op::FailPut(d, n)),
        2 => (dev.clone(), any::<bool>()).prop_map(|(d, l)| Op::Resolve(d, l)),
        1 => dev.prop_map(Op::RollBack),
    ];
    prop::collection::vec(op, 1..25)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 40, ..ProptestConfig::default() })]

    /// Any history converges; no version disappears unless its own device
    /// replaced it; a pull yields the remote head; pushing again changes nothing.
    #[test]
    fn converges_and_loses_nothing(ops in ops(), trusted: bool) {
        let offsets = [Duration::ZERO, MIN * 10, Duration::seconds(-30)];
        let mut w = if trusted { World::trusted(&offsets) } else { World::new(&offsets) };
        let mut must_keep = BTreeSet::new();
        for (n, op) in ops.iter().enumerate() {
            match *op {
                Op::Play(i) => {
                    // Playing on from a version nobody else has seen replaces it
                    // (one automatic snapshot per game). Nothing else may.
                    let old = w.d[i].saved();
                    if !on_backend(&w, &old) {
                        must_keep.remove(&old);
                    }
                    let text = format!("{n} by {i}");
                    w.play(i, &text);
                    must_keep.insert(text);
                }
                Op::Sync(i) => {
                    let s = w.sync(i);
                    let g = &s.games[0];
                    if let Some(c) = &g.conflict {
                        prop_assert!(w.d[i].e().store().snapshot("game", &c.local).is_ok());
                        prop_assert!(w.d[i].e().store().snapshot("game", &c.remote).is_ok());
                    } else if g.state == GameState::InSync && w.d[i].head().is_some() {
                        // Live saves, local head and remote head are the same.
                        let id = w.d[i].head_id();
                        let key = format!("devices/{}/games/game/head.json", w.d[i].id());
                        prop_assert_eq!(&json(&w.backend, &key)["snapshot_id"], &id);
                        let snap = w.d[i].e().store().snapshot("game", &id).unwrap();
                        prop_assert_eq!(text_of(w.d[i].e(), &snap), w.d[i].saved());
                    }
                }
                Op::Wait(s) => w.wait(Duration::seconds(s)),
                Op::Restart(i) => w.d[i].open(),
                Op::FailPut(i, at) => {
                    let mut steps = vec![None; at];
                    steps.push(Some(Fail::Network));
                    w.backend.script(&steps);
                    w.sync(i);
                    w.backend.script(&[]);
                }
                Op::Resolve(i, local) => {
                    let d = &mut w.d[i];
                    let choice = if local { Choice::Local } else { Choice::Remote };
                    let _ = d.syncer.resolve(d.engine.as_ref().unwrap(), &d.sets[0], choice);
                }
                Op::RollBack(i) => {
                    let first = w.d[i].e().list(Some("game")).unwrap().into_iter().next();
                    if let Some(s) = first.filter(|s| !s.files.is_empty()) {
                        w.d[i].e().restore(&w.d[i].sets[0], &s.id).unwrap();
                    }
                }
            }
        }
        w.wait(Duration::HOUR);
        w.settle();
        let kept = w.kept_anywhere();
        for text in &must_keep {
            prop_assert!(kept.contains(text) || on_backend(&w, text), "{} lost", text);
        }
        w.assert_immutable_objects_written_once();
        // Settled: more syncs upload nothing but device files.
        let names = |w: &World| -> Vec<_> {
            w.backend.list("").unwrap().into_iter().map(|m| m.key).collect()
        };
        let before = names(&w);
        (0..3).for_each(|i| drop(w.sync(i)));
        prop_assert_eq!(names(&w), before);
    }
}
