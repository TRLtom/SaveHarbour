use super::*;
use crate::view::Light;
use saveharbour_core::backend::{Body, Key, LocalBackend, ObjectMeta, Probe};
use saveharbour_core::config::DesktopConfig;
use saveharbour_core::engine::{Options, instance_lock};
use saveharbour_core::fsx::Fsx;
use saveharbour_core::model::{Launcher, Os, PathEnv, ProcessHints};
use saveharbour_core::platform::{FakeDetector, RunState, RunningDetector, System};
use saveharbour_core::watch::{Found, Listed};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicUsize;

struct Sys;
impl System for Sys {
    fn is_root(&self) -> bool {
        false
    }
    fn free_space(&self, _: &Path) -> std::io::Result<u64> {
        Ok(u64::MAX)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    Up,
    Down,
    /// Everything stalls.
    Hang,
    /// Answers probes, then stalls in the middle of a sync.
    HangLater,
}

struct Backend {
    inner: LocalBackend,
    mode: Arc<Mutex<Mode>>,
    calls: Arc<AtomicUsize>,
}

impl Backend {
    fn at<T>(&self, probe: bool, f: impl FnOnce(&LocalBackend) -> Result<T>) -> Result<T> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        loop {
            match *lock(&self.mode) {
                Mode::Up => break,
                Mode::HangLater if probe => break,
                Mode::Down => {
                    return Err(Error::Backend { status: None, msg: "no route".into() });
                }
                _ => {}
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        f(&self.inner)
    }
}

impl StorageBackend for Backend {
    fn put(&self, k: &Key, b: Body<'_>) -> Result<()> {
        self.at(false, |i| i.put(k, b))
    }
    fn get(&self, k: &Key, out: &mut dyn Write) -> Result<u64> {
        self.at(false, |i| i.get(k, out))
    }
    fn stat(&self, k: &Key) -> Result<Option<ObjectMeta>> {
        self.at(false, |i| i.stat(k))
    }
    fn list(&self, p: &str) -> Result<Vec<ObjectMeta>> {
        self.at(false, |i| i.list(p))
    }
    fn delete(&self, k: &Key) -> Result<()> {
        self.at(false, |i| i.delete(k))
    }
    fn rename(&self, a: &Key, b: &Key) -> Result<()> {
        self.at(false, |i| i.rename(a, b))
    }
    fn probe(&self) -> Result<Probe> {
        self.at(true, |i| i.probe())
    }
}

struct Fake {
    dir: PathBuf,
    desktop: Mutex<DesktopConfig>,
    mode: Arc<Mutex<Mode>>,
    calls: Arc<AtomicUsize>,
    detector: Arc<FakeDetector>,
}

impl World for Fake {
    fn open(&self, _: bool, rev: Option<String>) -> Result<Engine> {
        let mut o = Options::new(self.dir.join("state"), self.store_dir());
        o.system = Arc::new(Sys);
        o.detector = self.detector.clone();
        o.manifest_rev = rev;
        Engine::open(o)
    }
    fn discover(&self, _: bool) -> Result<Found> {
        let set = SaveSet {
            game_id: "game".into(),
            title: "Game".into(),
            launcher: Launcher::Manual,
            env: PathEnv {
                os: Os::Linux,
                dirs: BTreeMap::from([("home".into(), self.dir.join("home"))]),
                values: BTreeMap::new(),
            },
            patterns: vec!["<home>/game".into()],
            excludes: vec![],
            hints: ProcessHints::default(),
        };
        let one = Listed { set, excluded: false, steam_cloud: false, present: true };
        let listing = Listing { installs: vec![one], warnings: Vec::new() };
        Ok(Found { listing, manifest_rev: None })
    }
    fn backend(&self) -> Result<Option<Arc<dyn StorageBackend>>> {
        Ok(Some(Arc::new(Backend {
            inner: LocalBackend::new(&self.dir.join("remote"), Fsx::default()),
            mode: self.mode.clone(),
            calls: self.calls.clone(),
        })))
    }
    fn configured(&self) -> bool {
        true
    }
    fn desktop(&self) -> DesktopConfig {
        lock(&self.desktop).clone()
    }
    fn instance_lock(&self) -> Result<File> {
        instance_lock(&self.dir.join("state"))
    }
    fn detector(&self) -> Arc<dyn RunningDetector> {
        self.detector.clone()
    }
    fn store_dir(&self) -> PathBuf {
        self.dir.join("store")
    }
}

struct Fx {
    dir: tempfile::TempDir,
    world: Arc<Fake>,
    s: Arc<Service>,
}

impl Drop for Fx {
    fn drop(&mut self) {
        // Lets abandoned operations end.
        *lock(&self.world.mode) = Mode::Down;
        self.s.stop();
    }
}

impl Fx {
    fn new(mode: Mode, paused: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for d in ["home/game", "remote", "state"] {
            std::fs::create_dir_all(dir.path().join(d)).unwrap();
        }
        let world = Arc::new(Fake {
            dir: dir.path().to_owned(),
            desktop: Mutex::new(DesktopConfig { sync_paused: paused, ..Default::default() }),
            mode: Arc::new(Mutex::new(mode)),
            calls: Arc::default(),
            detector: Arc::new(FakeDetector::new(RunState::Idle)),
        });
        let s = Service::new(world.clone(), Box::new(|| {}));
        let fx = Self { dir, world, s };
        fx.save("one");
        fx
    }
    fn started(mode: Mode) -> Self {
        let fx = Self::new(mode, false);
        fx.s.start().unwrap();
        fx
    }
    fn save(&self, text: &str) {
        std::fs::write(self.dir.path().join("home/game/save"), text).unwrap();
    }
    fn saved(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("home/game/save")).unwrap()
    }
    fn until(&self, what: &str, f: impl Fn(&State) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !self.s.with_state(&f) {
            assert!(Instant::now() < end, "{what}: {:?}", self.s.with_state(|s| s.sync.clone()));
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    fn calls(&self) -> usize {
        self.world.calls.load(Ordering::SeqCst)
    }
    /// Back up, change, restore: all local.
    fn restores(&self) {
        let start = Instant::now();
        self.s.snapshot("game", None, false).unwrap();
        let id = self.s.with_state(|s| s.history.clone().unwrap().last().unwrap().id.clone());
        let before = self.saved();
        self.save("changed");
        assert_eq!(self.s.preview("game", None, &id).unwrap().len(), 1);
        let r = self.s.restore("game", None, &id, false).unwrap();
        assert_eq!(self.saved(), before);
        self.s.restore("game", None, &r.pre_restore, false).unwrap();
        assert_eq!(self.saved(), "changed");
        assert!(start.elapsed() < Duration::from_secs(4), "{:?}", start.elapsed());
    }
}

#[test]
fn syncs_and_is_green() {
    let fx = Fx::started(Mode::Up);
    fx.until("synced", |s| s.sync.as_ref().is_some_and(|x| x.pending_uploads == 0 && !s.syncing));
    assert!(fx.dir.path().join("remote/devices").is_dir());
    assert_eq!(fx.s.with_state(State::light), Light::Ok);
    assert_eq!(fx.s.with_state(|s| s.watch.clone()), Watch::On);
}

#[test]
fn an_unreachable_backend_shows_what_is_pending_and_recovers() {
    let fx = Fx::started(Mode::Down);
    fx.until("pending", |s| s.pending() == 1 && s.light() == Light::Pending);
    assert!(fx.s.with_state(State::summary).contains("1 pending"));
    fx.restores();
    *lock(&fx.world.mode) = Mode::Up;
    fx.s.sync_now();
    fx.until("caught up", |s| s.light() == Light::Ok && s.pending() == 0);
}

#[test]
fn a_stalled_probe_does_not_block_restores() {
    let fx = Fx::started(Mode::Hang);
    fx.until("syncing", |s| s.syncing);
    fx.restores();
}

#[test]
fn a_stalled_transfer_does_not_block_restores() {
    let fx = Fx::started(Mode::HangLater);
    fx.until("syncing", |s| s.syncing);
    let end = Instant::now() + Duration::from_secs(10);
    while fx.calls() < 2 {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
    // Really in the middle of it.
    assert!(matches!(fx.world.open(false, None), Err(Error::Locked(_))));
    fx.restores();
    *lock(&fx.world.mode) = Mode::Up;
    fx.until("picked up again", |s| s.sync.is_some() && s.light() == Light::Ok && !s.syncing);
}

#[test]
fn another_watcher_is_respected() {
    let fx = Fx::new(Mode::Up, false);
    let other = fx.world.instance_lock().unwrap();
    fx.s.start().unwrap();
    fx.until("external", |s| s.watch == Watch::External && s.sync_blocked.is_some());
    fx.restores();
    assert_eq!(fx.calls(), 0);
    drop(other);
    fx.s.settings_changed(false);
    fx.until("taken over", |s| s.watch == Watch::On);
}

#[test]
fn another_process_with_the_engine_is_waited_for() {
    let fx = Fx::new(Mode::Down, false);
    let engine = fx.world.open(false, None).unwrap();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        drop(engine);
    });
    assert_eq!(fx.s.snapshot("game", None, false).unwrap(), 1);
}

#[test]
fn paused_means_the_backend_is_left_alone() {
    let fx = Fx::new(Mode::Up, true);
    fx.s.start().unwrap();
    fx.until("watching", |s| s.watch == Watch::On);
    fx.s.sync_now();
    fx.restores();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(fx.calls(), 0);
    lock(&fx.world.desktop).sync_paused = false;
    fx.s.settings_changed(false);
    fx.until("synced", |s| s.sync.as_ref().is_some_and(|x| x.pending_uploads == 0));
}

#[test]
fn stopping_gives_the_locks_back() {
    let fx = Fx::started(Mode::Hang);
    fx.until("watching", |s| s.watch == Watch::On);
    let start = Instant::now();
    fx.s.stop();
    assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    fx.world.instance_lock().unwrap();
    fx.world.open(false, None).unwrap();
}

#[test]
fn a_missing_store_is_reported_and_not_made_anew() {
    let fx = Fx::new(Mode::Down, false);
    fx.s.snapshot("game", None, false).unwrap();
    std::fs::rename(fx.world.store_dir(), fx.dir.path().join("unplugged")).unwrap();
    assert!(matches!(fx.s.snapshot("game", None, false), Err(Error::Offline(_))));
    assert!(!fx.world.store_dir().exists());
}

#[test]
fn running_games_are_skipped_and_refused() {
    let fx = Fx::new(Mode::Down, false);
    fx.s.snapshot("game", None, false).unwrap();
    fx.world.detector.set("game", RunState::Running);
    let all = fx.s.snapshot_all().unwrap();
    assert_eq!((all.taken, all.running.as_slice()), (0, &["game".to_owned()][..]));
    let id = fx.s.with_state(|s| s.history.clone().unwrap()[0].id.clone());
    let e = fx.s.restore("game", None, &id, true).unwrap_err();
    assert_eq!(e.kind(), "game_running");
    fx.world.detector.set("game", RunState::Idle);
    assert_eq!(fx.s.snapshot_all().unwrap().taken, 1);
}

#[test]
fn turning_automatic_snapshots_off_keeps_the_lock_for_sync_only() {
    let fx = Fx::started(Mode::Up);
    fx.until("watching", |s| s.watch == Watch::On);
    lock(&fx.world.desktop).auto_snapshot = false;
    fx.s.settings_changed(false);
    fx.until("idle", |s| s.watch == Watch::Idle);
    lock(&fx.world.desktop).sync_paused = true;
    fx.s.settings_changed(false);
    fx.until("off", |s| s.watch == Watch::Off);
    fx.world.instance_lock().unwrap();
}
