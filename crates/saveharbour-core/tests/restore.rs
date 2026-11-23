//! Restore safety: S1–S5, S9, S12, S13 and the R-cases of SCOPE §17.

mod common;
use common::*;
use proptest::prelude::*;
use saveharbour_core::engine::{Engine, Options};
use saveharbour_core::model::*;
use saveharbour_core::platform::{FakeDetector, RunState, System};
use saveharbour_core::restore::{ChangeKind, Recovery};
use saveharbour_core::store::Retention;
use saveharbour_core::{Error, Result};
use std::collections::BTreeSet;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use time::Duration;

struct FakeSystem {
    root: AtomicBool,
    free: AtomicU64,
}

impl System for FakeSystem {
    fn is_root(&self) -> bool {
        self.root.load(SeqCst)
    }
    fn free_space(&self, _: &Path) -> io::Result<u64> {
        Ok(self.free.load(SeqCst))
    }
}

struct Fx {
    _dir: tempfile::TempDir,
    home: PathBuf,
    state: PathBuf,
    root: PathBuf,
    clock: Arc<TestClock>,
    faults: Arc<FaultAt>,
    games: Arc<FakeDetector>,
    system: Arc<FakeSystem>,
    set: SaveSet,
}

impl Fx {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap().join("home");
        fs::create_dir(&home).unwrap();
        Self {
            state: dir.path().join("state"),
            root: dir.path().join("store"),
            clock: Arc::new(TestClock::new()),
            faults: Arc::new(FaultAt::new()),
            games: Arc::new(FakeDetector::new(RunState::Idle)),
            system: Arc::new(FakeSystem { root: false.into(), free: u64::MAX.into() }),
            set: set_for(&home),
            home,
            _dir: dir,
        }
    }
    fn try_open(&self) -> Result<Engine> {
        let mut o = Options::new(&self.state, &self.root);
        o.detector = self.games.clone();
        o.system = self.system.clone();
        o.clock = self.clock.clone();
        o.hook = self.faults.clone();
        Engine::open(o)
    }
    fn open(&self) -> Engine {
        self.try_open().unwrap()
    }
    fn put(&self, t: &Tree) {
        write_tree(&self.home.join("game"), t);
    }
    fn now(&self) -> Tree {
        tree(&self.home.join("game"))
    }
    fn snap(&self, e: &Engine) -> String {
        self.clock.advance(Duration::seconds(1));
        e.snapshot(&self.set, Trigger::Manual).unwrap().snapshot.id
    }
    /// Snapshot of `new`, with `old` live.
    fn ready(&self, new: &Tree, old: &Tree) -> (Engine, String) {
        let e = self.open();
        self.put(new);
        let id = self.snap(&e);
        self.put(old);
        (e, id)
    }
    fn leftovers(&self) -> Vec<String> {
        let mut v: Vec<String> =
            tree(&self.home).into_keys().filter(|k| k.contains(".saveharbour-")).collect();
        v.extend(
            fs::read_dir(&self.home)
                .unwrap()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.starts_with(".saveharbour-")),
        );
        v.extend(
            fs::read_dir(self.home.join("game"))
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.starts_with(".saveharbour-")),
        );
        v
    }
    fn journals(&self) -> usize {
        tree(&self.state.join("journal"))
            .keys()
            .filter(|k| !k.contains(".saveharbour-tmp-"))
            .count()
    }
    /// Old state must be restorable from some snapshot.
    fn recoverable(&self, e: &Engine, want: &Tree) -> bool {
        e.list(Some("game")).unwrap().iter().any(|s| {
            let t: Tree = s
                .files
                .iter()
                .map(|f| {
                    let mut out = Vec::new();
                    e.store().read_blob(&f.hash, Some(f.size), &mut out).unwrap();
                    (f.path.as_str().strip_prefix("<home>/game/").unwrap().to_owned(), out)
                })
                .collect();
            &t == want
        })
    }
}

/// Exercises replace, add (with a new directory), remove, unchanged, and a
/// file/directory swap in both directions.
fn old_tree() -> Tree {
    tree_of(&[
        ("same", "s"),
        ("rep", "old"),
        ("gone", "bye"),
        ("swap1", "file"),
        ("swap2/x", "in dir"),
    ])
}
fn new_tree() -> Tree {
    tree_of(&[
        ("same", "s"),
        ("rep", "new!"),
        ("n/e/w", "hi"),
        ("swap1/y", "now dir"),
        ("swap2", "now file"),
    ])
}

/// S1: each live file is complete old or complete new content.
fn assert_no_torn_files(t: &Tree, old: &Tree, new: &Tree, what: &str) {
    for (k, v) in t.iter().filter(|(k, _)| !k.contains(".saveharbour-")) {
        assert!(old.get(k) == Some(v) || new.get(k) == Some(v), "{what}: torn {k}: {v:?}");
    }
}

fn is_running(e: &Error) -> bool {
    match e {
        Error::GameRunning { .. } => true,
        Error::RecoveryPending { cause, .. } => is_running(cause),
        _ => false,
    }
}

/// Number of fault steps in one restore.
fn restore_steps() -> usize {
    let fx = Fx::new();
    let (e, id) = fx.ready(&new_tree(), &old_tree());
    fx.faults.disarm();
    e.restore(&fx.set, &id).unwrap();
    fx.faults.count()
}

#[test]
fn restore_matches_snapshot_and_undo_matches_original() {
    let fx = Fx::new();
    let (e, id) = fx.ready(&new_tree(), &old_tree());
    let preview = e.preview(&fx.set, &id).unwrap();
    assert_eq!(fx.now(), old_tree(), "dry run changes nothing");
    let r = e.restore(&fx.set, &id).unwrap();
    assert_eq!(r.changes, preview);
    assert_eq!(fx.now(), new_tree()); // FR-9
    assert_eq!(e.store().head("game").unwrap().unwrap().base_id.as_deref(), Some(&*id));
    e.restore(&fx.set, &r.pre_restore).unwrap(); // S3, R7
    assert_eq!(fx.now(), old_tree());
    assert!(fx.leftovers().is_empty(), "{:?}", fx.leftovers());
    assert_eq!(fx.journals(), 0);
    let kinds: BTreeSet<String> = preview.iter().map(|c| format!("{:?}", c.kind)).collect();
    assert_eq!(kinds.len(), 3);
}

#[test]
fn s3_undo_of_a_restore_into_nothing_is_nothing() {
    let fx = Fx::new();
    let (e, id) = fx.ready(&new_tree(), &Tree::new());
    fs::remove_dir_all(fx.home.join("game")).unwrap();
    let r = e.restore(&fx.set, &id).unwrap();
    assert_eq!(fx.now(), new_tree());
    e.restore(&fx.set, &r.pre_restore).unwrap();
    assert!(fx.now().is_empty());
}

/// R1/S1/S5: process death at every single write step.
#[test]
fn s5_crash_at_every_step_recovers_to_full_old_or_new() {
    let steps = restore_steps();
    assert!(steps > 60, "{steps}");
    let (mut olds, mut news) = (0, 0);
    for n in 0..steps {
        let fx = Fx::new();
        let (e, id) = fx.ready(&new_tree(), &old_tree());
        fx.faults.arm(n, Fault::Crash);
        let _ = e.restore(&fx.set, &id);
        drop(e);
        assert_no_torn_files(&fx.now(), &old_tree(), &new_tree(), &format!("step {n}"));
        fx.faults.disarm();
        let e = fx.open();
        assert!(e.recovered().iter().all(|(_, r)| r.is_ok()), "step {n}: {:?}", e.recovered());
        let now = fx.now();
        assert!(now == old_tree() || now == new_tree(), "step {n}: {now:?}");
        if now == old_tree() {
            olds += 1;
            assert!(!fx.home.join("game/n").exists(), "step {n}: created directory left behind");
        } else {
            news += 1;
        }
        assert!(fx.leftovers().is_empty(), "step {n}: {:?}", fx.leftovers());
        assert_eq!(fx.journals(), 0, "step {n}");
        assert!(e.verify().unwrap().ok(), "step {n}");
        if now == new_tree() {
            assert!(fx.recoverable(&e, &old_tree()), "step {n}"); // S3/S4
            let head = e.store().head("game").unwrap().unwrap();
            assert_eq!(head.base_id.as_deref(), Some(&*id), "step {n}");
        }
        e.restore(&fx.set, &id).unwrap(); // the engine is fully usable again
        assert_eq!(fx.now(), new_tree());
    }
    assert!(olds > 0 && news > 0, "{olds}/{news}");
}

/// S5 again, with a second crash at every step of the recovery itself.
#[test]
fn s5_crash_during_recovery_is_recoverable() {
    let steps = restore_steps();
    for n in (0..steps).rev().step_by(4) {
        for m in 0.. {
            let fx = Fx::new();
            let (e, id) = fx.ready(&new_tree(), &old_tree());
            fx.faults.arm(n, Fault::Crash);
            let _ = e.restore(&fx.set, &id);
            drop(e);
            fx.faults.arm(m, Fault::Crash);
            let second = fx.try_open();
            let finished = fx.faults.count() <= m;
            drop(second);
            assert_no_torn_files(&fx.now(), &old_tree(), &new_tree(), &format!("{n}/{m}"));
            fx.faults.disarm();
            let e = fx.open();
            assert!(e.recovered().iter().all(|(_, r)| r.is_ok()), "{n}/{m}: {:?}", e.recovered());
            let now = fx.now();
            assert!(now == old_tree() || now == new_tree(), "{n}/{m}: {now:?}");
            assert!(fx.leftovers().is_empty() && fx.journals() == 0, "{n}/{m}");
            if finished {
                break;
            }
        }
    }
}

/// R5 and friends: one transient failure at every step, no crash. The error
/// path must leave the full old or new state, at once or after a restart.
#[test]
fn transient_failure_at_every_step_is_never_half_applied() {
    let steps = restore_steps();
    for kind in [ErrorKind::StorageFull, ErrorKind::PermissionDenied] {
        for n in 0..steps {
            let fx = Fx::new();
            let (e, id) = fx.ready(&new_tree(), &old_tree());
            fx.faults.arm(n, Fault::Error(kind));
            let r = e.restore(&fx.set, &id);
            fx.faults.disarm();
            let what = format!("step {n} {kind:?} {r:?}");
            if matches!(r, Err(Error::RecoveryPending { .. })) {
                drop(e);
                let e = fx.open();
                assert!(e.recovered().iter().all(|(_, r)| r.is_ok()), "{what}");
                let now = fx.now();
                assert!(now == old_tree() || now == new_tree(), "{what}: {now:?}");
            } else if r.is_ok() {
                assert_eq!(fx.now(), new_tree(), "{what}");
            } else {
                assert_eq!(fx.now(), old_tree(), "{what}");
            }
            assert_eq!(fx.journals(), 0, "{what}");
            assert!(fx.leftovers().is_empty(), "{what}");
        }
    }
}

/// Persistent failures: the disk stays full, or stays read-only.
#[test]
fn persistent_failures_leave_saves_untouched_or_recoverable() {
    for kind in [ErrorKind::StorageFull, ErrorKind::PermissionDenied] {
        for point in [
            "blob.",
            "snapshot.",
            "journal.",
            "staging.create",
            "staging.write",
            "staging.sync",
            "staging.mkdir",
            "live.rename",
            "live.mkdir",
            "live.",
        ] {
            let fx = Fx::new();
            let (e, id) = fx.ready(&new_tree(), &old_tree());
            fx.faults.arm_all(point, kind);
            assert!(e.restore(&fx.set, &id).is_err(), "{point}");
            drop(e);
            fx.faults.disarm();
            let e = fx.open();
            assert!(e.recovered().iter().all(|(_, r)| r.is_ok()), "{point}");
            assert_eq!(fx.now(), old_tree(), "{point}");
            assert!(fx.leftovers().is_empty(), "{point}: {:?}", fx.leftovers());
        }
    }
}

/// S2/R3: the game starts at every possible moment.
#[test]
fn s2_game_start_at_any_moment_stops_all_live_changes() {
    let probe = Fx::new();
    let (e, id) = probe.ready(&new_tree(), &old_tree());
    probe.games.start_at(None);
    e.restore(&probe.set, &id).unwrap();
    let checks = probe.games.calls();
    assert!(checks > 15, "{checks}");
    let mut pending = 0;
    for n in 0..checks {
        let fx = Fx::new();
        let (e, id) = fx.ready(&new_tree(), &old_tree());
        fx.games.start_at(Some(n));
        let err = e.restore(&fx.set, &id).unwrap_err();
        assert!(is_running(&err), "{n}: {err}");
        let frozen = tree(&fx.home);
        assert_no_torn_files(&fx.now(), &old_tree(), &new_tree(), &format!("check {n}"));
        if matches!(err, Error::GameRunning { .. }) {
            assert_eq!(fx.now(), old_tree(), "check {n}");
            assert!(fx.leftovers().is_empty(), "check {n}"); // R3
            drop(e);
        } else {
            // Mid-apply: nothing on that game may proceed while it runs.
            pending += 1;
            fx.faults.disarm();
            assert!(e.snapshot(&fx.set, Trigger::Manual).is_err());
            assert!(e.restore(&fx.set, &id).is_err());
            drop(e);
            let e = fx.open();
            assert!(matches!(e.recovered(), [(_, Err(Error::RecoveryPending { .. }))]));
            assert_eq!(tree(&fx.home), frozen, "check {n}: touched a running game");
            assert!(!fx.faults.seen().iter().any(|p| p.starts_with("live.")), "check {n}");
        }
        fx.games.start_at(None);
        let e = fx.open();
        assert_eq!(fx.now(), old_tree(), "check {n}");
        assert!(e.recovered().iter().all(|(_, r)| r.is_ok()));
    }
    assert!(pending > 0);
}

#[test]
fn s2_running_or_unknown_means_no_write_at_all() {
    for state in [RunState::Running, RunState::Unknown] {
        let fx = Fx::new();
        let (e, id) = fx.ready(&new_tree(), &old_tree());
        fx.games.set("game", state);
        fx.faults.disarm();
        assert!(is_running(&e.restore(&fx.set, &id).unwrap_err()));
        assert!(is_running(&e.snapshot(&fx.set, Trigger::Manual).unwrap_err()));
        assert!(fx.faults.seen().is_empty(), "{:?}", fx.faults.seen());
        assert_eq!(fx.now(), old_tree());
    }
}

/// S2: an idle check happens between any two live changes, with nothing else
/// written in between.
#[test]
fn s2_every_live_change_is_preceded_by_its_own_idle_check() {
    struct Watch(Arc<FakeDetector>, std::sync::Mutex<usize>, AtomicU64);
    impl saveharbour_core::seam::FaultHook for Watch {
        fn check(&self, p: saveharbour_core::seam::Point) -> io::Result<()> {
            let p = p.to_string();
            let mut last = self.1.lock().unwrap();
            if matches!(p.as_str(), "live.rename" | "live.mkdir" | "live.remove") {
                // Consecutive mkdirs of one `mkdir -p` share a check.
                assert!(p == "live.mkdir" || self.0.calls() > *last, "{p} without idle check");
                self.2.fetch_add(1, SeqCst);
            }
            *last = self.0.calls();
            Ok(())
        }
    }
    let fx = Fx::new();
    let (e, id) = fx.ready(&new_tree(), &old_tree());
    drop(e);
    let mut o = Options::new(&fx.state, &fx.root);
    let hook = Arc::new(Watch(fx.games.clone(), 0.into(), 0.into()));
    (o.detector, o.system, o.hook) = (fx.games.clone(), fx.system.clone(), hook.clone());
    fx.games.start_at(None);
    Engine::open(o).unwrap().restore(&fx.set, &id).unwrap();
    assert!(hook.2.load(SeqCst) > 6);
}

/// S2 during recovery: whatever phase the crash left behind, a running game's
/// directories are not touched.
#[test]
fn s2_recovery_never_touches_a_running_game() {
    for n in 0..restore_steps() {
        let fx = Fx::new();
        let (e, id) = fx.ready(&new_tree(), &old_tree());
        fx.faults.arm(n, Fault::Crash);
        let _ = e.restore(&fx.set, &id);
        drop(e);
        fx.faults.disarm();
        fx.games.set("game", RunState::Running);
        let e = fx.open();
        let wrote = |p: &String| p.starts_with("live.") || p.starts_with("staging.");
        assert!(!fx.faults.seen().iter().any(wrote), "step {n}: {:?}", fx.faults.seen());
        assert_eq!(e.recovered().len(), fx.journals(), "step {n}");
    }
}

/// The game ran on a half-restored save and wrote to it. That must survive.
#[test]
fn foreign_content_found_during_recovery_is_preserved() {
    let fx = Fx::new();
    let (e, id) = fx.ready(&new_tree(), &old_tree());
    // Find a moment at which `rep` has been replaced but the restore is not done.
    let mut n = 0;
    loop {
        fx.put(&old_tree());
        fx.games.start_at(Some(n));
        let r = e.restore(&fx.set, &id);
        if r.is_err() && fx.now().get("rep").is_some_and(|v| v == b"new!") {
            break;
        }
        fx.games.start_at(None);
        let _ = e.snapshot(&fx.set, Trigger::Manual); // recover
        n += 1;
        assert!(n < 200);
    }
    fs::write(fx.home.join("game/rep"), "progress made by the game").unwrap();
    let mid = fx.now().into_iter().filter(|(k, _)| !k.contains(".saveharbour-")).collect::<Tree>();
    drop(e);
    fx.games.start_at(None);
    let e = fx.open();
    let preserved = match &e.recovered()[0].1 {
        Ok(Recovery::RolledBack { preserved_as: Some(id) }) => id.clone(),
        r => panic!("{r:?}"),
    };
    assert_eq!(fx.now(), old_tree());
    e.restore(&fx.set, &preserved).unwrap();
    assert_eq!(fx.now(), mid);
}

/// A file edited between the safety snapshot and its rename is not overwritten.
#[test]
fn concurrent_edit_aborts_and_keeps_the_edit() {
    struct EditOnJournal(PathBuf, Arc<FaultAt>);
    impl saveharbour_core::seam::FaultHook for EditOnJournal {
        fn check(&self, p: saveharbour_core::seam::Point) -> io::Result<()> {
            if p.to_string() == "staging.create" {
                fs::write(&self.0, "edited").unwrap();
            }
            self.1.check(p)
        }
    }
    let fx = Fx::new();
    let (e, id) = fx.ready(&new_tree(), &old_tree());
    drop(e);
    let mut o = Options::new(&fx.state, &fx.root);
    o.detector = fx.games.clone();
    o.system = fx.system.clone();
    o.hook = Arc::new(EditOnJournal(fx.home.join("game/rep"), fx.faults.clone()));
    let e = Engine::open(o).unwrap();
    assert!(matches!(e.restore(&fx.set, &id), Err(Error::Changed(_))));
    let mut want = old_tree();
    want.insert("rep".into(), b"edited".to_vec());
    assert_eq!(fx.now(), want);
    assert!(fx.leftovers().is_empty() && fx.journals() == 0);
}

/// S3/R2: no safety snapshot, no restore.
#[test]
fn s3_failed_safety_snapshot_aborts_before_any_live_change() {
    for point in ["blob.", "snapshot."] {
        let fx = Fx::new();
        let (e, id) = fx.ready(&new_tree(), &old_tree());
        fx.faults.arm_all(point, ErrorKind::ReadOnlyFilesystem);
        assert!(e.restore(&fx.set, &id).is_err());
        assert_eq!(fx.now(), old_tree());
        let seen = fx.faults.seen();
        assert!(!seen.iter().any(|p| p.starts_with("live.") || p.starts_with("staging.")));
    }
}

/// S3: ordering, on a successful restore.
#[test]
fn s3_safety_snapshot_is_durable_before_the_first_live_step() {
    let fx = Fx::new();
    let (e, id) = fx.ready(&new_tree(), &old_tree());
    fx.faults.disarm();
    e.restore(&fx.set, &id).unwrap();
    let seen = fx.faults.seen();
    let pos = |p: &str| seen.iter().position(|s| s == p).unwrap();
    let live = seen.iter().position(|s| s.starts_with("live.")).unwrap();
    assert!(pos("snapshot.sync") < pos("snapshot.rename"));
    assert!(pos("snapshot.rename") < pos("snapshot.dirsync"));
    assert!(pos("snapshot.dirsync") < pos("journal.rename"));
    assert!(pos("journal.rename") < pos("staging.create"));
    assert!(pos("staging.create") < live);
}

/// S4/R6.
#[test]
fn s4_removed_files_are_in_a_committed_snapshot() {
    let fx = Fx::new();
    let (e, id) =
        fx.ready(&tree_of(&[("a", "1")]), &tree_of(&[("a", "1"), ("extra", "only here")]));
    let r = e.restore(&fx.set, &id).unwrap();
    assert_eq!(r.changes.len(), 1);
    assert_eq!(r.changes[0].kind, ChangeKind::Remove);
    assert_eq!(fx.now(), tree_of(&[("a", "1")]));
    assert!(fx.recoverable(&e, &tree_of(&[("a", "1"), ("extra", "only here")])));
}

/// S9/R4.
#[test]
fn s9_corrupt_or_truncated_blob_aborts_with_no_change() {
    for keep in [0, 3, 8] {
        let fx = Fx::new();
        let (e, id) = fx.ready(&new_tree(), &old_tree());
        let blob = e.store().blob_path(&Hash::of(b"new!"));
        let raw = fs::read(&blob).unwrap();
        fs::write(&blob, &raw[..keep]).unwrap();
        fx.faults.disarm();
        assert!(matches!(e.restore(&fx.set, &id), Err(Error::Integrity(_))));
        assert_eq!(fx.now(), old_tree());
        assert!(fx.faults.seen().is_empty());
    }
}

#[test]
fn s12_refuses_to_run_as_root() {
    let fx = Fx::new();
    fx.system.root.store(true, SeqCst);
    assert!(matches!(fx.try_open(), Err(Error::RunningAsRoot)));
    assert!(!fx.state.exists() && !fx.root.exists());
}

#[cfg(unix)]
#[test]
fn s12_modes_and_mtimes_are_preserved() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let fx = Fx::new();
    let g = fx.home.join("game");
    let chmod = |f: &str, m| fs::set_permissions(g.join(f), fs::Permissions::from_mode(m)).unwrap();
    let mode = |f: &str| fs::metadata(g.join(f)).unwrap().mode() & 0o7777;
    let e = fx.open();
    fx.put(&tree_of(&[("rep", "v1"), ("add", "x")]));
    chmod("rep", 0o600);
    chmod("add", 0o640);
    let mtime = fs::metadata(g.join("rep")).unwrap().modified().unwrap();
    let id = fx.snap(&e);
    fx.put(&tree_of(&[("rep", "v2")]));
    chmod("rep", 0o664);
    let r = e.restore(&fx.set, &id).unwrap();
    assert_eq!(mode("rep"), 0o664, "replaced file keeps the live mode");
    assert_eq!(mode("add"), 0o640, "new file gets the recorded mode");
    assert_eq!(fs::metadata(g.join("rep")).unwrap().modified().unwrap(), mtime);
    e.restore(&fx.set, &r.pre_restore).unwrap();
    assert_eq!(mode("rep"), 0o664);
}

/// Needs root to create foreign-owned files; a no-op otherwise.
#[cfg(unix)]
#[test]
fn s12_foreign_owner_is_refused_and_group_is_kept() {
    use std::os::unix::fs::{MetadataExt, chown};
    let fx = Fx::new();
    let (e, id) = fx.ready(&new_tree(), &old_tree());
    let rep = fx.home.join("game/rep");
    if chown(&rep, Some(12345), None).is_err() {
        eprintln!("skipped: not root");
        return;
    }
    assert!(matches!(e.restore(&fx.set, &id), Err(Error::Ownership(_))));
    assert_eq!(fx.now(), old_tree());
    assert!(fx.leftovers().is_empty() && fx.journals() == 0);
    chown(&rep, Some(0), Some(12345)).unwrap();
    e.restore(&fx.set, &id).unwrap();
    assert_eq!(fs::metadata(&rep).unwrap().gid(), 12345);
}

#[test]
fn s13_disk_floor_refuses_before_writing() {
    let fx = Fx::new();
    let big = "x".repeat(1000);
    let (e, id) = fx.ready(&tree_of(&[("a", &big)]), &tree_of(&[("a", "old")]));
    for free in [499_999_999, 1999, 0] {
        fx.system.free.store(free, SeqCst);
        fx.faults.disarm();
        assert!(matches!(e.restore(&fx.set, &id), Err(Error::DiskSpace { .. })));
        assert!(matches!(e.snapshot(&fx.set, Trigger::Manual), Err(Error::DiskSpace { .. })));
        assert!(fx.faults.seen().is_empty());
    }
    fx.system.free.store(500_000_000, SeqCst);
    e.restore(&fx.set, &id).unwrap();
}

#[test]
fn s13_restore_needs_twice_its_size() {
    // 300 MB of zeros: sparse on disk and tiny when compressed.
    let fx = Fx::new();
    let e = fx.open();
    fx.put(&tree_of(&[("a", "")]));
    fs::File::options()
        .write(true)
        .open(fx.home.join("game/a"))
        .unwrap()
        .set_len(300_000_000)
        .unwrap();
    let id = fx.snap(&e);
    fx.put(&tree_of(&[("a", "small")]));
    fx.system.free.store(599_999_999, SeqCst);
    let r = e.restore(&fx.set, &id);
    assert!(matches!(r, Err(Error::DiskSpace { need: 600_000_000, .. })), "{r:?}");
    assert_eq!(fx.now(), tree_of(&[("a", "small")]));
}

/// R9: a snapshot cannot write outside the game's own patterns.
#[test]
fn r9_snapshot_paths_outside_the_save_set_are_refused() {
    let fx = Fx::new();
    let (e, id) = fx.ready(&new_tree(), &old_tree());
    for path in ["<home>/.bashrc", "<home>/gamex", "<nowhere>/game/a"] {
        let mut s = e.store().snapshot("game", &id).unwrap();
        s.id = new_ulid();
        s.files[0].path = StoredPath::new(path).unwrap();
        e.store().commit(&s).unwrap();
        fx.faults.disarm();
        assert!(matches!(e.restore(&fx.set, &s.id), Err(Error::Invalid(_))), "{path}");
        assert!(fx.faults.seen().is_empty());
        assert_eq!(fx.now(), old_tree());
    }
}

/// R9: Windows-origin snapshot into a Proton prefix.
#[test]
fn r9_windows_snapshot_lands_inside_the_prefix() {
    let fx = Fx::new();
    let e = fx.open();
    let env = |dir: &Path| PathEnv {
        os: Os::Windows,
        dirs: [("winAppData".to_owned(), dir.to_owned())].into(),
        values: Default::default(),
    };
    let patterns = vec!["<winAppData>/Dev/Game".to_owned()];
    let (win, pfx) = (fx.home.join("C/Roaming"), fx.home.join("pfx/Roaming"));
    let on_windows = SaveSet { env: env(&win), patterns: patterns.clone(), ..fx.set.clone() };
    let on_deck = SaveSet { env: env(&pfx), patterns, ..fx.set.clone() };
    write_tree(&win, &tree_of(&[("Dev/Game/Slot1.sav", "windows")]));
    write_tree(&pfx, &tree_of(&[("dev/game/slot1.SAV", "deck"), ("Other/x", "untouched")]));
    let id = e.snapshot(&on_windows, Trigger::Manual).unwrap().snapshot.id;
    e.restore(&on_deck, &id).unwrap();
    let want = if cfg!(windows) || cfg!(target_os = "linux") {
        // Existing spelling is reused, so the game sees one file, not two.
        tree_of(&[("dev/game/slot1.SAV", "windows"), ("Other/x", "untouched")])
    } else {
        return;
    };
    assert_eq!(tree(&pfx), want);
    assert_eq!(tree(&win), tree_of(&[("Dev/Game/Slot1.sav", "windows")]));
}

/// R9: scan and restore agree on the spelling of a literal pattern component.
#[test]
fn r9_scan_reports_the_on_disk_spelling() {
    let fx = Fx::new();
    let e = fx.open();
    let mut set = fx.set.clone();
    set.env.os = Os::Windows;
    set.patterns = vec!["<home>/Dev/Game".into()];
    let dev = fx.home.join("dev");
    write_tree(&dev, &tree_of(&[("game/a", "1")]));
    let scan = saveharbour_core::resolve::scan(&set).unwrap();
    let got: Vec<_> = scan.files.iter().map(|f| (f.path.clone(), f.stored.as_str())).collect();
    assert_eq!(got, [(dev.join("game").join("a"), "<home>/dev/game/a")]);
    let id = e.snapshot(&set, Trigger::Manual).unwrap().snapshot.id;
    fs::write(dev.join("game/a"), "2").unwrap();
    e.restore(&set, &id).unwrap();
    assert_eq!(tree(&dev), tree_of(&[("game/a", "1")]));
}

/// R9: where two spellings exist side by side, the exact one is meant.
#[cfg(target_os = "linux")]
#[test]
fn r9_exact_spelling_wins_over_a_case_variant() {
    let fx = Fx::new();
    let e = fx.open();
    let mut set = fx.set.clone();
    set.env.os = Os::Windows;
    fs::create_dir(fx.home.join("GAME")).unwrap();
    if fx.home.join("game").exists() {
        eprintln!("skipped: case-insensitive filesystem");
        return;
    }
    fs::write(fx.home.join("GAME/a"), "other").unwrap();
    fx.put(&tree_of(&[("a", "1")]));
    let id = e.snapshot(&set, Trigger::Manual).unwrap().snapshot.id;
    fx.put(&tree_of(&[("a", "2")]));
    e.restore(&set, &id).unwrap();
    assert_eq!(fx.now(), tree_of(&[("a", "1")]));
    assert_eq!(tree(&fx.home.join("GAME")), tree_of(&[("a", "other")]));
}

#[cfg(unix)]
#[test]
fn symlinks_are_never_written_through() {
    use std::os::unix::fs::symlink;
    let fx = Fx::new();
    let (e, id) = fx.ready(&tree_of(&[("d/a", "1"), ("f", "2")]), &tree_of(&[("keep", "k")]));
    // "a" is absent, so only the symlink check stands between us and `outside`.
    let outside = fx.home.join("outside");
    write_tree(&outside, &tree_of(&[("f", "precious")]));
    for link in ["game/d", "game/f"] {
        let target = if link.ends_with('d') { outside.clone() } else { outside.join("f") };
        symlink(target, fx.home.join(link)).unwrap();
        assert!(matches!(e.restore(&fx.set, &id), Err(Error::Invalid(_))), "{link}");
        fs::remove_file(fx.home.join(link)).unwrap();
        assert_eq!(tree(&outside), tree_of(&[("f", "precious")]));
    }
    e.restore(&fx.set, &id).unwrap();
}

#[test]
fn excluded_paths_are_neither_replaced_nor_removed() {
    let mut fx = Fx::new();
    let (e, id) = fx.ready(
        &tree_of(&[("a", "1"), ("cfg/x", "old cfg")]),
        &tree_of(&[("a", "2"), ("cfg/x", "my cfg"), ("cfg/y", "mine")]),
    );
    fx.set.excludes = vec!["<home>/game/cfg".into()];
    e.restore(&fx.set, &id).unwrap();
    assert_eq!(fx.now(), tree_of(&[("a", "1"), ("cfg/x", "my cfg"), ("cfg/y", "mine")]));
}

#[test]
fn locations_added_after_the_snapshot_are_not_deleted() {
    let mut fx = Fx::new();
    let (e, id) = fx.ready(&tree_of(&[("a", "1")]), &tree_of(&[("a", "2")]));
    fx.set.patterns.push("<home>/mods".into());
    write_tree(&fx.home.join("mods"), &tree_of(&[("m", "x")]));
    e.restore(&fx.set, &id).unwrap();
    assert_eq!(fx.now(), tree_of(&[("a", "1")]));
    assert_eq!(tree(&fx.home.join("mods")), tree_of(&[("m", "x")]));
}

#[test]
fn empty_save_is_not_backed_up() {
    let fx = Fx::new();
    let e = fx.open();
    assert!(matches!(e.snapshot(&fx.set, Trigger::Manual), Err(Error::NotFound(_))));
}

#[test]
fn gc_keeps_what_a_pending_recovery_needs() {
    let fx = Fx::new();
    let (e, id) = fx.ready(&new_tree(), &old_tree());
    let mut n = 0;
    while !matches!(
        {
            fx.games.start_at(Some(n));
            e.restore(&fx.set, &id)
        },
        Err(Error::RecoveryPending { .. })
    ) {
        n += 1;
    }
    // A newer pre-restore snapshot, so that only the journal protects the old one.
    let snaps = e.list(Some("game")).unwrap();
    let mut newer = snaps.iter().find(|s| s.trigger == Trigger::PreRestore).unwrap().clone();
    (newer.id, newer.files) = (new_ulid(), vec![]);
    newer.created_at += Duration::days(1);
    e.store().commit(&newer).unwrap();
    fx.clock.advance(Duration::days(400));
    for _ in 0..2 {
        e.gc(Retention::Free, false).unwrap();
        fx.clock.advance(Duration::days(3));
    }
    drop(e);
    fx.games.start_at(None);
    let e = fx.open();
    assert!(matches!(e.recovered(), [(_, Ok(Recovery::RolledBack { .. }))]));
    assert_eq!(fx.now(), old_tree());
}

#[test]
fn damaged_journal_blocks_that_game_and_gc_only() {
    let fx = Fx::new();
    let (e, id) = fx.ready(&new_tree(), &old_tree());
    drop(e);
    fs::create_dir_all(fx.state.join("journal")).unwrap();
    fs::write(fx.state.join("journal/game.json"), "{").unwrap();
    let e = fx.open();
    assert!(matches!(e.restore(&fx.set, &id), Err(Error::RecoveryPending { .. })));
    assert!(e.gc(Retention::Free, false).is_err());
    let other = SaveSet { game_id: "other".into(), ..fx.set.clone() };
    e.snapshot(&other, Trigger::Manual).unwrap();
    assert_eq!(fx.now(), old_tree());
}

/// A missing SD card must not be read as "the restore was applied".
#[test]
fn r12_recovery_waits_for_the_disk_to_come_back() {
    let fx = Fx::new();
    let (e, id) = fx.ready(&new_tree(), &old_tree());
    let mut n = 0;
    while !matches!(
        {
            fx.games.start_at(Some(n));
            e.restore(&fx.set, &id)
        },
        Err(Error::RecoveryPending { .. })
    ) {
        n += 1;
    }
    drop(e);
    fx.games.start_at(None);
    fs::rename(&fx.home, fx.home.with_extension("unmounted")).unwrap();
    assert!(matches!(fx.open().recovered(), [(_, Err(_))]));
    fs::rename(fx.home.with_extension("unmounted"), &fx.home).unwrap();
    assert!(matches!(fx.open().recovered(), [(_, Ok(_))]));
    assert_eq!(fx.now(), old_tree());
}

#[test]
fn single_writer_and_stable_identity() {
    let fx = Fx::new();
    let e = fx.open();
    let id = e.store().device_id().to_owned();
    assert!(matches!(fx.try_open(), Err(Error::Locked(_))));
    drop(e);
    let e = fx.open();
    assert_eq!(e.store().device_id(), id);
    drop(e);
    fs::write(fx.state.join("device.json"), "").unwrap();
    assert!(matches!(fx.try_open(), Err(Error::Integrity(_))));
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 48, failure_persistence: None, ..Default::default() })]

    /// FR-9 + S3: restore is exact, undo is exact, for random trees.
    #[test]
    fn round_trip_is_identity(a in trees(), b in trees()) {
        prop_assume!(!a.is_empty());
        let fx = Fx::new();
        let (e, id) = fx.ready(&a, &b);
        let r = e.restore(&fx.set, &id).unwrap();
        prop_assert_eq!(fx.now(), a);
        e.restore(&fx.set, &r.pre_restore).unwrap();
        prop_assert_eq!(fx.now(), b);
        prop_assert!(fx.leftovers().is_empty());
    }

    /// S1 + S5 for random trees, a random crash and a random second crash.
    #[test]
    fn random_crashes_never_mix_states(a in trees(), b in trees(), n in 0usize..150, m in 0usize..80) {
        prop_assume!(!a.is_empty());
        let fx = Fx::new();
        let (e, id) = fx.ready(&a, &b);
        fx.faults.arm(n, Fault::Crash);
        let _ = e.restore(&fx.set, &id);
        drop(e);
        assert_no_torn_files(&fx.now(), &b, &a, "first");
        fx.faults.arm(m, Fault::Crash);
        drop(fx.try_open());
        assert_no_torn_files(&fx.now(), &b, &a, "second");
        fx.faults.disarm();
        let e = fx.open();
        prop_assert!(e.recovered().iter().all(|(_, r)| r.is_ok()), "{:?}", e.recovered());
        let now = fx.now();
        prop_assert!(now == a || now == b, "{:?}", now);
        prop_assert!(fx.leftovers().is_empty());
    }
}
