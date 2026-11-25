//! When does a game count as started, stopped, and safe to snapshot? Pure.

use crate::platform::RunState;
use std::time::Duration;

/// What an observation means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The game was seen running.
    Started,
    /// The game's processes are gone.
    Stopped,
    /// It has stayed gone for the whole settle delay: snapshot now.
    Due,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Quiet,
    Running,
    Settling { since: Duration },
}

/// One game's lifecycle.
///
/// Unknown counts as running, so it never lets a snapshot become due. But it
/// does not begin a session either: only a game that was really seen running
/// has exited. Otherwise one failed process listing would replace every game's
/// only snapshot.
#[derive(Debug, Clone, Copy)]
pub struct Session {
    phase: Phase,
    unknown: Option<(Duration, bool)>,
}

impl Default for Session {
    fn default() -> Self {
        Self { phase: Phase::Quiet, unknown: None }
    }
}

impl Session {
    /// Feed one observation made at `now` (monotonic).
    pub fn observe(&mut self, now: Duration, state: RunState, settle: Duration) -> Option<Step> {
        match state {
            RunState::Unknown => drop(self.unknown.get_or_insert((now, false))),
            _ => self.unknown = None,
        }
        match (self.phase, state) {
            (Phase::Running, RunState::Running) => None,
            (_, RunState::Running) => {
                self.phase = Phase::Running;
                Some(Step::Started)
            }
            (Phase::Settling { .. }, RunState::Unknown) => {
                self.phase = Phase::Settling { since: now };
                None
            }
            (Phase::Running, RunState::Idle) => {
                self.phase = Phase::Settling { since: now };
                Some(Step::Stopped)
            }
            (Phase::Settling { since }, RunState::Idle) => {
                (now.saturating_sub(since) >= settle).then_some(Step::Due)
            }
            (Phase::Quiet, RunState::Idle) | (Phase::Quiet | Phase::Running, RunState::Unknown) => {
                None
            }
        }
    }

    /// The exit has been handled, successfully or not.
    pub fn done(&mut self) {
        self.phase = Phase::Quiet;
    }

    /// The exit could not be handled because the game may be running again.
    pub fn postpone(&mut self, now: Duration) {
        self.phase = Phase::Settling { since: now };
    }

    /// Running or settling.
    pub fn active(&self) -> bool {
        self.phase != Phase::Quiet
    }

    /// Stopped, waiting for the settle delay.
    pub fn settling(&self) -> bool {
        matches!(self.phase, Phase::Settling { .. })
    }

    /// Whether the state has been unknown for `limit`. True once per episode.
    pub fn stuck(&mut self, now: Duration, limit: Duration) -> bool {
        match &mut self.unknown {
            Some((since, told)) if !*told && now.saturating_sub(*since) >= limit => {
                *told = true;
                true
            }
            _ => false,
        }
    }
}
