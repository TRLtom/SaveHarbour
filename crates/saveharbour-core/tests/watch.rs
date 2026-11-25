//! Daemon policy with a fake clock and fake processes; partly a real engine.

mod common;
use common::*;
use proptest::prelude::*;
use saveharbour_core::engine::{Engine, Options};
use saveharbour_core::model::*;
use saveharbour_core::platform::{RunState, RunningDetector, System};
use saveharbour_core::resolve::scan;
use saveharbour_core::watch::*;
use saveharbour_core::{Error, Result};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Processes by app id. Unlisted means idle; no id means not detectable.
#[derive(Default)]
struct Procs {
    states: Mutex<BTreeMap<u32, RunState>>,
    /// While taking a snapshot, start this game at the n-th query.
    start_in: Mutex<Option<(u32, usize)>>,
}

impl Procs {
    fn set(&self, app: u32, s: RunState) {
        self.states.lock().unwrap().insert(app, s);
    }
    fn get(&self, h: &ProcessHints) -> RunState {
        match h.steam_app_id {
            Some(a) => *self.states.lock().unwrap().get(&a).unwrap_or(&RunState::Idle),
            None => RunState::Unknown,
        }
    }
}

impl RunningDetector for Procs {
    fn state(&self, _: &str, h: &ProcessHints) -> RunState {
        if let Some((app, n)) = &mut *self.start_in.lock().unwrap() {
            match *n {
                0 => self.set(*app, RunState::Running),
                _ => *n -= 1,
            }
        }
        self.get(h)
    }
    fn states(&self, games: &[&ProcessHints]) -> Vec<RunState> {
        games.iter().map(|h| self.get(h)).collect()
    }
    fn can_watch(&self, h: &ProcessHints) -> bool {
        h.steam_app_id.is_some()
    }
}

#[derive(Clone, Default)]
struct Games(Rc<RefCell<State>>);

#[derive(Default)]
struct State {
    sets: Vec<(SaveSet, bool, bool)>, // excluded, steam cloud
    fail: bool,
    looked: usize,
}

impl Catalog for Games {
    fn discover(&mut self) -> Result<Listing> {
        let mut s = self.0.borrow_mut();
        s.looked += 1;
        if s.fail {
            return Err(Error::Invalid("config".into()));
        }
        let installs = s.sets.iter().map(|(set, excluded, steam_cloud)| Listed {
            present: scan(set).is_ok_and(|s| !s.files.is_empty()),
            set: set.clone(),
            steam_cloud: *steam_cloud,
            excluded: *excluded,
        });
        Ok(Listing { installs: installs.collect(), warnings: vec![] })
    }
}

/// Scripted results, recording what was asked.
#[derive(Clone, Default)]
struct FakeTaker {
    asked: Rc<RefCell<Vec<SaveSet>>>,
    results: Rc<RefCell<Vec<Result<Outcome>>>>,
}

impl Taker for FakeTaker {
    fn take(&mut self, set: &SaveSet, _: &mut Vec<Event>) -> Result<Outcome> {
        self.asked.borrow_mut().push(set.clone());
        match self.results.borrow_mut().pop() {
            Some(r) => r,
            None => Ok(Outcome::Report(Event::SnapshotSkipped {
                game: GameRef { game: set.game_id.clone(), title: set.title.clone() },
                reason: Skip::Unchanged,
            })),
        }
    }
}

struct Rig<T> {
    daemon: Daemon<Games, T>,
    procs: Arc<Procs>,
    games: Games,
    now: u64,
    events: Vec<Event>,
}

impl<T: Taker> Rig<T> {
    fn new(sets: Vec<SaveSet>, taker: T, procs: Arc<Procs>, wanted: &[&str]) -> Self {
        let games = Games::default();
        games.0.borrow_mut().sets = sets.into_iter().map(|s| (s, false, false)).collect();
        let wanted = Wanted(wanted.iter().map(|s| s.to_string()).collect());
        let timing = Timing::default();
        let daemon = Daemon::new(games.clone(), taker, procs.clone(), timing, wanted);
        Self { daemon, procs, games, now: 0, events: vec![] }
    }
    fn tick(&mut self) -> Duration {
        let Self { daemon, events, now, .. } = self;
        daemon.tick(Duration::from_secs(*now), &mut |e| events.push(e))
    }
    /// Let `secs` pass, ticking every second.
    fn pass(&mut self, secs: u64) {
        for _ in 0..secs {
            self.now += 1;
            self.tick();
        }
    }
    fn play(&mut self, app: u32) {
        self.procs.set(app, RunState::Running);
        self.pass(3);
        self.procs.set(app, RunState::Idle);
    }
    fn names(&mut self) -> Vec<String> {
        let names = self.events.drain(..).map(|e| {
            let v = serde_json::to_value(&e).unwrap();
            v["event"].as_str().unwrap().to_owned()
        });
        names.filter(|n| n != "heartbeat").collect()
    }
}

fn game(home: &Path, id: &str, app: Option<u32>) -> SaveSet {
    let mut s = set_for(home);
    s.game_id = id.into();
    s.title = id.to_uppercase();
    s.patterns = vec![format!("<home>/{id}")];
    s.hints.steam_app_id = app;
    s
}

fn fake(sets: Vec<SaveSet>) -> (Rig<FakeTaker>, FakeTaker) {
    let t = FakeTaker::default();
    (Rig::new(sets, t.clone(), Arc::default(), &[]), t)
}

fn one() -> (Rig<FakeTaker>, FakeTaker) {
    fake(vec![game(Path::new("/h"), "a", Some(1))])
}

#[test]
fn snapshot_once_after_exit_and_settle() {
    let (mut r, t) = one();
    r.pass(100);
    assert_eq!(r.names(), ["games"]);
    r.procs.set(1, RunState::Running);
    r.pass(50);
    r.procs.set(1, RunState::Idle);
    r.pass(5); // seen gone at the first of these
    assert_eq!(r.names(), ["game_started", "game_stopped"]);
    assert!(t.asked.borrow().is_empty(), "settle delay");
    r.pass(1);
    assert_eq!(r.names(), ["snapshot_skipped"]);
    r.pass(100);
    assert_eq!((t.asked.borrow().len(), r.names().len()), (1, 0));
}

#[test]
fn quick_restart_cancels_the_settling() {
    let (mut r, t) = one();
    r.tick();
    r.play(1);
    r.pass(3);
    r.procs.set(1, RunState::Running);
    r.pass(100);
    assert!(t.asked.borrow().is_empty());
    r.procs.set(1, RunState::Idle);
    r.pass(10);
    assert_eq!(t.asked.borrow().len(), 1);
}

#[test]
fn unknown_blocks_but_does_not_begin_a_session() {
    let (mut r, t) = one();
    r.procs.set(1, RunState::Unknown);
    r.pass(10);
    r.procs.set(1, RunState::Idle);
    r.pass(100);
    assert!(t.asked.borrow().is_empty());
    r.procs.set(1, RunState::Running);
    r.pass(2);
    r.procs.set(1, RunState::Unknown);
    r.pass(100);
    assert_eq!(r.names(), ["games", "game_started", "error"]); // told once
    r.procs.set(1, RunState::Idle);
    r.pass(4);
    r.procs.set(1, RunState::Unknown); // restarts the settle delay
    r.pass(1);
    r.procs.set(1, RunState::Idle);
    r.pass(4);
    assert!(t.asked.borrow().is_empty());
    r.pass(1);
    assert_eq!(t.asked.borrow().len(), 1);
}

#[test]
fn failure_is_reported_and_retried_on_the_next_exit() {
    let (mut r, t) = one();
    r.tick();
    t.results.borrow_mut().push(Err(Error::Offline("card".into())));
    r.play(1);
    r.pass(100);
    assert_eq!(r.names(), ["games", "game_started", "game_stopped", "error"]);
    assert_eq!(t.asked.borrow().len(), 1);
    r.play(1);
    r.pass(100);
    assert_eq!(r.names(), ["game_started", "game_stopped", "snapshot_skipped"]);
}

#[test]
fn busy_is_tried_again_without_a_new_session() {
    let (mut r, t) = one();
    r.tick();
    t.results.borrow_mut().push(Ok(Outcome::Busy));
    r.play(1);
    r.pass(20);
    assert_eq!(t.asked.borrow().len(), 2);
    assert_eq!(r.names(), ["games", "game_started", "game_stopped", "snapshot_skipped"]);
    assert_eq!(r.games.0.borrow().looked, 2, "start and exit, not per attempt");
}

#[test]
fn poll_rates_and_heartbeat() {
    let (mut r, _) = one();
    assert_eq!(r.tick(), Duration::from_secs(5));
    r.procs.set(1, RunState::Running);
    r.now = 60;
    assert_eq!(r.tick(), Duration::from_secs(2));
    assert!(r.events.contains(&Event::Heartbeat { running: vec!["a".into()] }));
    r.procs.set(1, RunState::Idle);
    assert_eq!(r.tick(), Duration::from_secs(2)); // settling
}

#[test]
fn already_running_at_start() {
    let (mut r, t) = one();
    r.procs.set(1, RunState::Running);
    r.pass(5);
    r.procs.set(1, RunState::Idle);
    r.pass(10);
    assert_eq!(t.asked.borrow().len(), 1);
}

#[test]
fn shutdown_takes_what_has_already_exited() {
    for settle_first in [false, true] {
        let (mut r, t) = one();
        r.tick();
        r.play(1);
        if settle_first {
            r.pass(1);
        }
        r.daemon.shutdown(Duration::from_secs(r.now), "signal", &mut |e| r.events.push(e));
        assert_eq!(t.asked.borrow().len(), 1);
        assert_eq!(r.names().last().unwrap(), "stopped");
    }
    let (mut r, t) = one();
    r.procs.set(1, RunState::Running);
    r.pass(5);
    r.daemon.shutdown(Duration::from_secs(r.now), "signal", &mut |e| r.events.push(e));
    assert!(t.asked.borrow().is_empty(), "still running");
}

#[test]
fn what_is_not_watched_and_why() {
    let h = Path::new("/h");
    let sets = vec![
        game(h, "a", Some(1)),
        game(h, "cloud", Some(2)),
        game(h, "excl", Some(3)),
        game(h, "custom", None),
    ];
    let mut r = Rig::new(sets, FakeTaker::default(), Arc::default(), &[]);
    r.games.0.borrow_mut().sets[1].1 = true;
    r.games.0.borrow_mut().sets[1].2 = true;
    r.games.0.borrow_mut().sets[2].1 = true;
    r.tick();
    let v = serde_json::to_value(&r.events[0]).unwrap();
    assert_eq!(v["watched"], serde_json::json!([{ "game": "a", "title": "A" }]));
    let why: Vec<_> = v["unwatched"].as_array().unwrap().iter().map(|u| &u["reason"]).collect();
    assert_eq!(why, ["steam_cloud", "not_detectable", "excluded"]);

    let sets = vec![game(h, "a", Some(1)), game(h, "b", Some(2))];
    let mut r = Rig::new(sets, FakeTaker::default(), Arc::default(), &["B", "zzz"]);
    r.tick();
    let v = serde_json::to_value(&r.events[0]).unwrap();
    assert_eq!(v["watched"][0]["game"], "b");
    assert_eq!(v["unwatched"][0]["reason"], "not_found");
}

#[test]
fn discovery_is_refreshed_at_exit_but_not_while_playing() {
    let (mut r, t) = one();
    r.procs.set(1, RunState::Running);
    r.pass(2000);
    assert_eq!(r.games.0.borrow().looked, 1);
    r.games.0.borrow_mut().sets[0].0.patterns = vec!["<home>/elsewhere".into()];
    r.procs.set(1, RunState::Idle);
    r.pass(10);
    assert_eq!(t.asked.borrow()[0].patterns, ["<home>/elsewhere"]);
    let looked = r.games.0.borrow().looked;
    r.pass(1300);
    assert_eq!(r.games.0.borrow().looked, looked + 2);
}

#[test]
fn discovery_failure_keeps_the_known_games() {
    let (mut r, t) = one();
    r.tick();
    r.games.0.borrow_mut().fail = true;
    r.play(1);
    r.pass(1300);
    assert_eq!(t.asked.borrow().len(), 1);
    let want = ["games", "game_started", "game_stopped", "error", "snapshot_skipped"];
    assert_eq!(r.names(), want); // the same failure is told once
}

#[test]
fn removed_or_excluded_while_running() {
    let (mut r, t) = one();
    r.procs.set(1, RunState::Running);
    r.pass(3);
    r.games.0.borrow_mut().sets[0].1 = true;
    r.procs.set(1, RunState::Idle);
    r.pass(10);
    assert_eq!(r.names().last().unwrap(), "snapshot_skipped");
    let (mut r2, t2) = one();
    r2.procs.set(1, RunState::Running);
    r2.pass(3);
    r2.games.0.borrow_mut().sets.clear();
    r2.procs.set(1, RunState::Idle);
    r2.pass(10);
    assert!(matches!(r2.events.last(), Some(Event::Error { kind, .. }) if kind == "offline"));
    assert!(t.asked.borrow().is_empty() && t2.asked.borrow().is_empty());
}

/// Two installs with saves would overwrite each other's only snapshot.
#[test]
fn several_installs_with_saves_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let sets: Vec<_> = ["x", "y"].iter().map(|h| game(&dir.path().join(h), "a", Some(1))).collect();
    let save = |h: &str| write_tree(&dir.path().join(h).join("a"), &tree_of(&[("s", "1")]));
    save("y");
    let (mut r, t) = fake(sets.clone());
    r.tick();
    r.play(1);
    r.pass(10);
    assert_eq!(*t.asked.borrow(), [sets[1].clone()], "the one with saves");
    save("x");
    r.play(1);
    r.pass(10);
    assert_eq!(t.asked.borrow().len(), 1);
    assert!(matches!(r.events.last(), Some(Event::Error { kind, .. }) if kind == "invalid"));
}

struct Sys;
impl System for Sys {
    fn is_root(&self) -> bool {
        false
    }
    fn free_space(&self, _: &Path) -> io::Result<u64> {
        Ok(u64::MAX)
    }
}

fn options(dir: &Path, procs: &Arc<Procs>, faults: &Arc<FaultAt>) -> Options {
    let mut o = Options::new(dir.join("state"), dir.join("store"));
    o.detector = procs.clone();
    o.system = Arc::new(Sys);
    o.hook = faults.clone();
    o
}

#[test]
fn store_lock_is_short_lived() {
    let dir = tempfile::tempdir().unwrap();
    let procs = Arc::new(Procs::default());
    let faults = Arc::new(FaultAt::new());
    let engine = Engine::open(options(dir.path(), &procs, &faults)).unwrap();
    // An open engine still owns the store.
    assert!(matches!(Engine::open(options(dir.path(), &procs, &faults)), Err(Error::Locked(_))));
    drop(engine);

    // A daemon takes the lock around each operation and releases it, so the
    // plugin can snapshot, restore and list while `watch` is running.
    let mut t = EngineTaker::new(|| Engine::open(options(dir.path(), &procs, &faults)), || None);
    t.start(&mut vec![]).unwrap();
    let mut other =
        EngineTaker::new(|| Engine::open(options(dir.path(), &procs, &faults)), || None);
    other.start(&mut vec![]).unwrap();
    Engine::open(options(dir.path(), &procs, &faults)).expect("store free between operations");
}

#[test]
fn missing_store_is_a_notice_not_a_failure() {
    let dir = tempfile::tempdir().unwrap();
    let procs = Arc::new(Procs::default());
    let faults = Arc::new(FaultAt::new());
    let up = RefCell::new(false);
    let mut t = EngineTaker::new(
        || match *up.borrow() {
            true => Engine::open(options(dir.path(), &procs, &faults)),
            false => Err(Error::Offline("card".into())),
        },
        || None,
    );
    let mut notices = vec![];
    t.start(&mut notices).unwrap();
    assert!(matches!(&notices[..], [Event::Error { scope: Scope::Store, .. }]));
    let set = game(&dir.path().join("home"), "a", Some(1));
    write_tree(&dir.path().join("home/a"), &tree_of(&[("s", "1")]));
    assert!(t.take(&set, &mut notices).is_err());
    *up.borrow_mut() = true;
    let done = t.take(&set, &mut notices).unwrap();
    assert!(matches!(done, Outcome::Report(Event::SnapshotTaken { .. })));
}

#[derive(Debug, Clone)]
enum Act {
    Set(RunState),
    Save(u8),
    Pass(u64),
    Fault(usize),
    /// The game starts at the n-th check of the next snapshot.
    Race(usize),
    Calm,
}

fn acts() -> impl Strategy<Value = Vec<Act>> {
    let state = prop_oneof![
        Just(RunState::Running),
        Just(RunState::Running),
        Just(RunState::Idle),
        Just(RunState::Idle),
        Just(RunState::Unknown)
    ];
    let act = prop_oneof![
        4 => state.prop_map(Act::Set),
        2 => (0u8..5).prop_map(Act::Save),
        4 => (1u64..12).prop_map(Act::Pass),
        1 => (0usize..40).prop_map(Act::Fault),
        1 => (0usize..4).prop_map(Act::Race),
    ];
    prop::collection::vec(act, 1..40)
}

/// The real taker, checking on every commit that the game was idle.
struct Checked<T> {
    inner: T,
    procs: Arc<Procs>,
    dir: PathBuf,
    taken: Rc<RefCell<Vec<Hash>>>,
}

fn snapshots(store: &Path) -> Vec<Snapshot> {
    tree(&store.join("snapshots"))
        .iter()
        .filter(|(k, _)| k.ends_with(".json"))
        .map(|(_, v)| serde_json::from_slice(v).unwrap())
        .collect()
}

impl<T: Taker> Taker for Checked<T> {
    fn take(&mut self, set: &SaveSet, n: &mut Vec<Event>) -> Result<Outcome> {
        assert_eq!(self.procs.get(&set.hints), RunState::Idle, "asked while not idle");
        let before = snapshots(&self.dir.join("store"));
        let r = self.inner.take(set, n);
        *self.procs.start_in.lock().unwrap() = None;
        let after = snapshots(&self.dir.join("store"));
        if self.procs.get(&set.hints) != RunState::Idle {
            assert_eq!(before, after, "committed although the game had started");
        }
        if r.is_err() {
            assert!(before.iter().all(|s| after.contains(s)), "failure lost a snapshot");
        }
        if let Ok(Outcome::Report(Event::SnapshotTaken { snapshot, .. })) = &r {
            let s = after.iter().find(|s| s.id == *snapshot).unwrap();
            self.taken.borrow_mut().push(s.files[0].hash);
        }
        r
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    /// Never snapshots while the game runs or its state is unknown, and never
    /// loses the last good snapshot, whatever fails.
    #[test]
    fn never_while_running_and_never_loses_the_last(acts in acts()) {
        let dir = tempfile::tempdir().unwrap();
        let procs = Arc::new(Procs::default());
        let faults = Arc::new(FaultAt::new());
        let taken = Rc::new(RefCell::new(vec![]));
        let (p, f, d) = (procs.clone(), faults.clone(), dir.path().to_owned());
        let taker = Checked {
            inner: EngineTaker::new(move || Engine::open(options(&d, &p, &f)), || None),
            procs: procs.clone(),
            dir: dir.path().to_owned(),
            taken: taken.clone(),
        };
        let home = dir.path().join("home");
        let save = |n: u8| write_tree(&home.join("a"), &tree_of(&[("s", &format!("save {n}"))]));
        save(0);
        let mut r = Rig::new(vec![game(&home, "a", Some(1))], taker, procs.clone(), &[]);
        r.tick();
        for a in acts.into_iter().chain([
            // However wild it was, a clean session at the end is backed up.
            Act::Calm,
            Act::Set(RunState::Running), Act::Pass(3), Act::Save(99),
            Act::Set(RunState::Idle), Act::Pass(20),
        ]) {
            match a {
                Act::Set(s) => procs.set(1, s),
                Act::Save(n) => save(n),
                Act::Pass(n) => r.pass(n),
                Act::Fault(n) => faults.arm(n, Fault::Error(io::ErrorKind::StorageFull)),
                Act::Calm => {
                    faults.disarm();
                    *procs.start_in.lock().unwrap() = None;
                }
                Act::Race(n) => *procs.start_in.lock().unwrap() = Some((1, n)),
            }
            if let Some(last) = taken.borrow().last() {
                let all = snapshots(&dir.path().join("store"));
                prop_assert!(all.iter().any(|s| s.files[0].hash == *last));
            }
        }
        let last = taken.borrow().last().copied();
        prop_assert_eq!(last, Some(Hash::of(b"save 99")));
        prop_assert_eq!(snapshots(&dir.path().join("store")).len(), 1);
    }
}

/// `docs/events.md` is a contract: its examples are exactly what is printed.
#[test]
fn documented_schema() {
    let g = || GameRef { game: "tunic".into(), title: "TUNIC".into() };
    let events = [
        Event::Ready { version: "0.1.0".into(), pid: 4242 },
        Event::Games {
            watched: vec![g()],
            unwatched: vec![Unwatched {
                game: GameRef { game: "hades-ii".into(), title: "Hades II".into() },
                reason: Why::SteamCloud,
            }],
            warnings: vec!["/run/media/deck/SD: Steam library is offline".into()],
        },
        Event::GameStarted { game: g() },
        Event::GameStopped { game: g() },
        Event::SnapshotTaken {
            game: g(),
            snapshot: "01JDB".into(),
            files: 3,
            bytes: 40960,
            replaced: vec!["01JDA".into()],
            skipped: vec![],
        },
        Event::SnapshotSkipped { game: g(), reason: Skip::Unchanged },
        Event::error(
            Scope::Snapshot,
            Some("tunic"),
            &Error::Offline("/run/media/deck/SD/saves".into()),
        ),
        Event::Recovered {
            game: "tunic".into(),
            result: saveharbour_core::restore::Recovery::RolledBack {
                preserved_as: Some("01JDC".into()),
            },
        },
        Event::Heartbeat { running: vec!["tunic".into()] },
        Event::Stopped { reason: "signal".into() },
    ];
    let doc = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/events.md");
    let doc = std::fs::read_to_string(doc).unwrap();
    let examples: Vec<serde_json::Value> = doc
        .split("```json")
        .skip(1)
        .flat_map(|b| b.split("```").next().unwrap().trim().lines())
        .map(|l| {
            let mut v: serde_json::Value = serde_json::from_str(l).unwrap();
            let o = v.as_object_mut().unwrap();
            assert_eq!(o.remove("v").unwrap(), SCHEMA);
            assert!(o.remove("time").is_some());
            v
        })
        .collect();
    let real: Vec<_> = events.iter().map(|e| serde_json::to_value(e).unwrap()).collect();
    assert_eq!(examples, real);
}
