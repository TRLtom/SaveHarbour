//! Shared test helpers.
#![allow(dead_code)]

pub mod backend;

use proptest::prelude::*;
use saveharbour_core::model::*;
use saveharbour_core::seam::{Clock, FaultHook, Point};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use time::OffsetDateTime;

/// Every file under a directory, by relative path.
pub type Tree = BTreeMap<String, Vec<u8>>;

pub fn tree(dir: &Path) -> Tree {
    fn walk(base: &Path, dir: &Path, out: &mut Tree) {
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(base, &p, out);
            } else {
                let rel = p.strip_prefix(base).unwrap().to_str().unwrap();
                let rel = if cfg!(windows) { rel.replace('\\', "/") } else { rel.to_owned() };
                out.insert(rel, fs::read(&p).unwrap());
            }
        }
    }
    let mut out = Tree::new();
    walk(dir, dir, &mut out);
    out
}

pub fn write_tree(dir: &Path, t: &Tree) {
    let _ = fs::remove_dir_all(dir);
    fs::create_dir_all(dir).unwrap();
    for (k, v) in t {
        let p = dir.join(k);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, v).unwrap();
    }
}

pub fn tree_of(items: &[(&str, &str)]) -> Tree {
    items.iter().map(|(k, v)| (k.to_string(), v.as_bytes().to_vec())).collect()
}

/// Save set covering `<home>/game` recursively.
pub fn set_for(home: &Path) -> SaveSet {
    SaveSet {
        game_id: "game".into(),
        title: "Game".into(),
        launcher: Launcher::Manual,
        env: PathEnv {
            os: Os::Linux,
            dirs: BTreeMap::from([("home".into(), home.to_owned())]),
            values: BTreeMap::new(),
        },
        patterns: vec!["<home>/game".into()],
        excludes: vec![],
        hints: ProcessHints::default(),
    }
}

pub struct TestClock(Mutex<OffsetDateTime>);

impl TestClock {
    pub fn new() -> Self {
        Self(Mutex::new(OffsetDateTime::now_utc()))
    }
    pub fn advance(&self, d: time::Duration) {
        *self.0.lock().unwrap() += d;
    }
}

impl Clock for TestClock {
    fn now(&self) -> OffsetDateTime {
        *self.0.lock().unwrap()
    }
}

/// What happens at the chosen step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// One failure, then everything works (transient error).
    Error(io::ErrorKind),
    /// This and every later step fails: nothing can run after process death.
    Crash,
}

/// Counts steps and fails the n-th matching one. Records every point seen.
pub struct FaultAt {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    count: usize,
    armed: Option<(usize, Fault)>,
    dead: bool,
    seen: Vec<String>,
    only: Option<String>,
}

impl FaultAt {
    pub fn new() -> Self {
        Self { state: Mutex::default() }
    }
    /// Fail the n-th step (0-based) from now on.
    pub fn arm(&self, n: usize, fault: Fault) {
        *self.state.lock().unwrap() = State { armed: Some((n, fault)), ..State::default() };
    }
    /// Fail every step whose name starts with `prefix`.
    pub fn arm_all(&self, prefix: &str, kind: io::ErrorKind) {
        let armed = Some((usize::MAX, Fault::Error(kind)));
        *self.state.lock().unwrap() =
            State { armed, only: Some(prefix.into()), ..State::default() };
    }
    pub fn disarm(&self) {
        *self.state.lock().unwrap() = State::default();
    }
    pub fn count(&self) -> usize {
        self.state.lock().unwrap().count
    }
    pub fn seen(&self) -> Vec<String> {
        self.state.lock().unwrap().seen.clone()
    }
}

impl FaultHook for FaultAt {
    fn check(&self, point: Point) -> io::Result<()> {
        let mut s = self.state.lock().unwrap();
        s.seen.push(point.to_string());
        let n = s.count;
        s.count += 1;
        if s.dead {
            return Err(io::Error::other("process is dead"));
        }
        match (s.armed, &s.only) {
            (Some((_, Fault::Error(k))), Some(p)) if point.to_string().starts_with(p) => {
                Err(k.into())
            }
            (Some((at, Fault::Crash)), None) if at == n => {
                s.dead = true;
                Err(io::Error::other("crash"))
            }
            (Some((at, Fault::Error(k))), None) if at == n => Err(k.into()),
            _ => Ok(()),
        }
    }
}

pub fn blob_files(store: &Path) -> Vec<PathBuf> {
    let t = tree(&store.join("blobs"));
    t.keys()
        .map(|k| store.join("blobs").join(k))
        .filter(|p| p.extension().unwrap() == "zst")
        .collect()
}

fn names() -> impl Strategy<Value = String> {
    // Unicode, spaces and case-colliding names; only legal names on Windows.
    let part = if cfg!(windows) { "[a-z0-9é原]{1,6}" } else { "[aAbB é原0\\\\:]{1,6}" };
    prop::collection::vec(part, 1..5).prop_map(|v| {
        // A leading component makes directory/file clashes rarer.
        v.join("/")
    })
}

pub fn trees() -> impl Strategy<Value = Tree> {
    let content = prop::collection::vec(any::<u8>(), 0..200);
    prop::collection::btree_map(names(), content, 0..8).prop_map(|t| {
        // Drop paths that are a directory of another path.
        let keys: Vec<String> = t.keys().cloned().collect();
        t.into_iter()
            .filter(|(k, _)| !keys.iter().any(|o| o.starts_with(&format!("{k}/"))))
            .collect()
    })
}
