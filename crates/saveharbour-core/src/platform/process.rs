use crate::model::ProcessHints;
use std::collections::HashMap;
use std::sync::Mutex;

/// What is known about a game's process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunState {
    /// Definitely not running.
    Idle,
    /// Running.
    Running,
    /// Cannot tell. Treated as running (S2).
    Unknown,
}

/// Process watcher boundary. [`super::ProcessDetector`] is the real one.
pub trait RunningDetector: Send + Sync {
    /// Current state of a game. Called before every live change.
    fn state(&self, game_id: &str, hints: &ProcessHints) -> RunState;

    /// States of several games at one moment, from a single process listing
    /// where possible.
    fn states(&self, games: &[&ProcessHints]) -> Vec<RunState> {
        games.iter().map(|h| self.state("", h)).collect()
    }

    /// Whether these hints could ever prove that the game is idle.
    fn can_watch(&self, _: &ProcessHints) -> bool {
        true
    }
}

/// The safe default without a watcher: never claims that a game is idle.
#[derive(Debug, Default)]
pub struct UnknownDetector;

impl RunningDetector for UnknownDetector {
    fn state(&self, _: &str, _: &ProcessHints) -> RunState {
        RunState::Unknown
    }

    fn can_watch(&self, _: &ProcessHints) -> bool {
        false
    }
}

/// Scriptable detector for tests and for an explicit user assertion.
#[derive(Debug)]
pub struct FakeDetector {
    default: RunState,
    inner: Mutex<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    games: HashMap<String, RunState>,
    calls: usize,
    start_at: Option<usize>,
}

impl FakeDetector {
    /// Detector that reports `default` for every game.
    pub fn new(default: RunState) -> Self {
        Self { default, inner: Mutex::default() }
    }

    /// Report `state` for one game.
    pub fn set(&self, game_id: &str, state: RunState) {
        self.lock().games.insert(game_id.to_owned(), state);
    }

    /// Every game starts running at the n-th query from now (0-based).
    pub fn start_at(&self, n: Option<usize>) {
        let mut i = self.lock();
        i.calls = 0;
        i.start_at = n;
    }

    /// Queries since the last [`FakeDetector::start_at`].
    pub fn calls(&self) -> usize {
        self.lock().calls
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl RunningDetector for FakeDetector {
    fn state(&self, game_id: &str, _: &ProcessHints) -> RunState {
        let mut i = self.lock();
        let n = i.calls;
        i.calls += 1;
        if i.start_at.is_some_and(|at| n >= at) {
            return RunState::Running;
        }
        i.games.get(game_id).copied().unwrap_or(self.default)
    }
}
