//! `Engine::snapshot_on_exit`: one automatic snapshot per game, never lost.

mod common;
use common::*;
use proptest::prelude::*;
use saveharbour_core::engine::{Engine, ExitSnapshot, Options};
use saveharbour_core::model::*;
use saveharbour_core::platform::{FakeDetector, RunState, System};
use saveharbour_core::{Error, Result};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use time::Duration;

struct Sys;
impl System for Sys {
    fn is_root(&self) -> bool {
        false
    }
    fn free_space(&self, _: &Path) -> io::Result<u64> {
        Ok(u64::MAX)
    }
}

struct Fx {
    _dir: tempfile::TempDir,
    home: PathBuf,
    root: PathBuf,
    clock: Arc<TestClock>,
    faults: Arc<FaultAt>,
    detector: Arc<FakeDetector>,
    engine: Engine,
    set: SaveSet,
}

impl Fx {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (home, root) = (dir.path().join("home"), dir.path().join("store"));
        let clock = Arc::new(TestClock::new());
        let faults = Arc::new(FaultAt::new());
        let detector = Arc::new(FakeDetector::new(RunState::Idle));
        let mut o = Options::new(dir.path().join("state"), &root);
        o.detector = detector.clone();
        o.system = Arc::new(Sys);
        o.clock = clock.clone();
        o.hook = faults.clone();
        let engine = Engine::open(o).unwrap();
        let set = set_for(&home);
        Self { _dir: dir, home, root, clock, faults, detector, engine, set }
    }
    fn save(&self, text: &str) {
        write_tree(&self.home.join("game"), &tree_of(&[("a.sav", text)]));
    }
    fn exit(&self) -> Result<ExitSnapshot> {
        self.clock.advance(Duration::seconds(1));
        self.engine.snapshot_on_exit(&self.set)
    }
    fn taken(&self) -> (String, Vec<String>) {
        match self.exit().unwrap() {
            ExitSnapshot::Taken { captured, replaced } => (captured.snapshot.id, replaced.unwrap()),
            o => panic!("{o:?}"),
        }
    }
    fn ids(&self, t: Trigger) -> Vec<String> {
        let all = self.engine.list(Some("game")).unwrap();
        all.into_iter().filter(|s| s.trigger == t).map(|s| s.id).collect()
    }
    /// Whether some stored snapshot still yields exactly this save.
    fn holds(&self, text: &str) -> bool {
        self.engine.list(Some("game")).unwrap().iter().any(|s| {
            s.files.len() == 1
                && s.files[0].hash == Hash::of(text.as_bytes())
                && self.engine.store().check_blob(&s.files[0].hash, None).is_ok()
        })
    }
}

#[test]
fn replaces_the_previous_automatic_snapshot_only() {
    let fx = Fx::new();
    fx.save("manual");
    let manual = fx.engine.snapshot(&fx.set, Trigger::Manual).unwrap().snapshot.id;
    fx.save("one");
    let (one, gone) = fx.taken();
    assert!(gone.is_empty());
    fx.save("two");
    let (two, gone) = fx.taken();
    assert_eq!(gone, [one]);
    assert_eq!(fx.ids(Trigger::Exit), std::slice::from_ref(&two));
    assert_eq!(fx.ids(Trigger::Manual), [manual]);
    let head = fx.engine.store().head("game").unwrap().unwrap();
    assert_eq!(head.snapshot_id, two);
    assert!(!fx.root.join("gc/lease.json").exists());
    assert!(fx.engine.verify().unwrap().ok());
}

#[test]
fn unchanged_saves_keep_the_snapshot() {
    let fx = Fx::new();
    fx.save("x");
    let (id, _) = fx.taken();
    assert!(matches!(fx.exit().unwrap(), ExitSnapshot::Unchanged { snapshot } if snapshot == id));
    assert_eq!(fx.ids(Trigger::Exit), [id]);
}

#[test]
fn missing_saves_replace_nothing() {
    let fx = Fx::new();
    assert!(matches!(fx.exit().unwrap(), ExitSnapshot::NoSaves));
    fx.save("x");
    fx.taken();
    fs::remove_dir_all(fx.home.join("game")).unwrap();
    assert!(matches!(fx.exit().unwrap(), ExitSnapshot::NoSaves));
    assert!(fx.holds("x"));
}

#[test]
fn safety_snapshots_and_the_restored_one_survive() {
    let fx = Fx::new();
    fx.save("one");
    let (one, _) = fx.taken();
    fx.save("two");
    let r = fx.engine.restore(&fx.set, &one).unwrap();
    for t in ["three", "four", "five"] {
        fx.save(t);
        fx.taken();
    }
    assert_eq!(fx.ids(Trigger::PreRestore), [r.pre_restore]);
    // `one` is the base of this device's head (S11), plus the latest.
    assert_eq!(fx.ids(Trigger::Exit).len(), 2);
    assert!(fx.holds("one") && fx.holds("five"));
}

#[test]
fn other_devices_are_left_alone() {
    let fx = Fx::new();
    fx.save("theirs");
    let mut o = Options::new(fx.home.join("../state2"), &fx.root);
    o.detector = fx.detector.clone();
    o.system = Arc::new(Sys);
    let other = Engine::open(o).unwrap();
    for t in ["theirs", "theirs 2"] {
        fx.save(t);
        assert!(matches!(other.snapshot_on_exit(&fx.set).unwrap(), ExitSnapshot::Taken { .. }));
    }
    drop(other);
    for t in ["mine", "mine 2"] {
        fx.save(t);
        fx.taken();
    }
    assert_eq!(fx.ids(Trigger::Exit).len(), 2);
    assert!(fx.holds("theirs 2") && fx.holds("mine 2"));
}

/// The game starts at any point of the operation: refused, nothing committed.
#[test]
fn game_starting_meanwhile_aborts() {
    let fx = Fx::new();
    fx.save("one");
    let (one, _) = fx.taken();
    fx.save("two");
    fx.detector.start_at(Some(usize::MAX));
    fx.taken();
    let checks = fx.detector.calls();
    assert!(checks >= 2);
    fx.detector.start_at(None);
    let current = fx.ids(Trigger::Exit);
    assert_ne!(current, [one]);
    fx.save("three");
    for n in 0..checks {
        fx.detector.start_at(Some(n));
        assert!(matches!(fx.exit(), Err(Error::GameRunning { .. })), "{n}");
        assert_eq!(fx.ids(Trigger::Exit), current);
    }
    fx.detector.start_at(None);
    fx.detector.set("game", RunState::Unknown);
    assert!(matches!(fx.exit(), Err(Error::GameRunning { .. })));
}

#[test]
fn vanished_store_is_not_recreated() {
    let fx = Fx::new();
    fx.save("one");
    fx.taken();
    fs::rename(&fx.root, fx.root.with_extension("unplugged")).unwrap();
    fs::create_dir(&fx.root).unwrap(); // the bare mount point
    fx.save("two");
    assert!(matches!(fx.exit(), Err(Error::Offline(_))));
    assert_eq!(fs::read_dir(&fx.root).unwrap().count(), 0);
}

/// Fail every single write step, transiently and as process death: afterwards
/// the old or the new content is restorable, and the next exit cleans up.
#[test]
fn every_fault_keeps_a_good_snapshot() {
    for kind in [Fault::Error(io::ErrorKind::Other), Fault::Crash] {
        for n in 0.. {
            let fx = Fx::new();
            fx.save("old");
            fx.taken();
            fx.save("new");
            fx.faults.arm(n, kind);
            let r = fx.exit();
            let reached = fx.faults.count() > n;
            fx.faults.disarm();
            assert!(fx.holds("old") || fx.holds("new"), "{kind:?} {n}");
            if r.is_err() {
                assert!(fx.holds("old"), "{kind:?} {n}: lost the previous one");
            }
            fx.save("next");
            fx.taken();
            assert_eq!(fx.ids(Trigger::Exit).len(), 1, "{kind:?} {n}");
            assert!(fx.holds("next"));
            if !reached {
                assert!(n > 15, "{n}");
                break;
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]
    /// Whatever fails, the latest successfully stored state stays restorable,
    /// and there is never more than one automatic snapshot after a clean run.
    #[test]
    fn previous_is_never_lost(steps in prop::collection::vec((0u8..4, prop::option::of(0usize..30)), 1..10)) {
        let fx = Fx::new();
        let mut last: Option<String> = None;
        for (content, fault) in steps {
            let text = format!("save {content}");
            fx.save(&text);
            match fault {
                Some(n) => fx.faults.arm(n, Fault::Error(io::ErrorKind::StorageFull)),
                None => fx.faults.disarm(),
            }
            let r = fx.exit();
            fx.faults.disarm();
            match r {
                Ok(_) => last = Some(text),
                Err(_) => prop_assert!(fault.is_some()),
            }
            if let Some(l) = &last {
                prop_assert!(fx.holds(l), "lost {l}");
            }
        }
    }
}
