//! Wiring: the core's [`Setup`] plus what command line and tests add.

use crate::args::{Cli, GameArgs};
use anyhow::Result;
use saveharbour_core::discovery::Discovery;
use saveharbour_core::engine::Engine;
use saveharbour_core::model::SaveSet;
use saveharbour_core::platform::RunningDetector;
use saveharbour_core::setup::{Dirs, Setup};
use saveharbour_core::watch::{Listing, Timing};
use std::ffi::OsString;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

/// Resolved environment of one invocation.
pub struct App {
    setup: Setup,
    #[cfg(debug_assertions)]
    debug: crate::debug::DebugArgs,
}

impl Deref for App {
    type Target = Setup;
    fn deref(&self) -> &Setup {
        &self.setup
    }
}

impl DerefMut for App {
    fn deref_mut(&mut self) -> &mut Setup {
        &mut self.setup
    }
}

impl App {
    /// Resolve directories and load the configuration. Refuses root.
    pub fn new(args: &mut Cli) -> Result<Self> {
        let dirs = Dirs {
            config: args.config.take(),
            state: args.state_dir.take(),
            store: args.store.take(),
        };
        Ok(Self {
            setup: Setup::new(dirs)?,
            #[cfg(debug_assertions)]
            debug: std::mem::take(&mut args.debug),
        })
    }

    /// Update the cached manifest. Failure is a warning: the cache still works.
    pub fn refresh(&self, force: bool) -> Option<String> {
        #[cfg(debug_assertions)]
        if self.debug.manifest_file.is_some() {
            return None;
        }
        self.setup.refresh(force)
    }

    /// Discover games using the cached manifest. Never uses the network.
    pub fn discover(&mut self) -> Result<Discovery> {
        #[cfg(debug_assertions)]
        if let Some(p) = &self.debug.manifest_file {
            let text = std::fs::read_to_string(p)?;
            let manifest = saveharbour_core::manifest::Manifest::parse(&text)?;
            return Ok(self.setup.discover_in(&manifest));
        }
        Ok(self.setup.discover())
    }

    /// The install a user means.
    pub fn find(&mut self, want: &GameArgs) -> Result<SaveSet> {
        let listing: Listing = self.discover()?.into();
        Ok(listing.find(&want.game, want.source.as_deref())?.set.clone())
    }

    /// Open the engine.
    pub fn engine(&self, assume_idle: bool) -> saveharbour_core::Result<Engine> {
        let mut o = self.setup.options(assume_idle);
        o.detector = self.detector(assume_idle);
        #[cfg(debug_assertions)]
        if let Some(f) = &self.debug.fault {
            o.hook = Arc::new(
                crate::debug::AbortAt::parse(f)
                    .map_err(|e| saveharbour_core::Error::Invalid(e.to_string()))?,
            );
        }
        Engine::open(o)
    }

    /// Global arguments that make another process of this program see the same.
    pub fn forwarded_args(&self) -> Vec<OsString> {
        #[cfg_attr(not(debug_assertions), allow(unused_mut))]
        let mut args = self.setup.forwarded_args();
        #[cfg(debug_assertions)]
        if let Some(p) = &self.debug.manifest_file {
            args.extend(["--manifest-file".into(), p.clone().into_os_string()]);
        }
        args
    }

    /// Delays of `watch`.
    pub fn timing(&self) -> Timing {
        #[cfg(debug_assertions)]
        if let Some(ms) = self.debug.watch_ms {
            let d = std::time::Duration::from_millis(ms);
            return Timing {
                active_poll: d,
                idle_poll: d,
                settle: d,
                rediscover: d,
                rediscover_empty: d,
                heartbeat: d,
                ..Timing::default()
            };
        }
        Timing::default()
    }

    /// The real process watcher, plus what the user or a test asserts.
    pub fn detector(&self, assume_idle: bool) -> Arc<dyn RunningDetector> {
        let inner = self.setup.detector(assume_idle);
        #[cfg(debug_assertions)]
        if let Some(game) = &self.debug.fake_running {
            return Arc::new(FakeRunning { inner, game: game.clone() });
        }
        inner
    }
}

#[cfg(debug_assertions)]
use saveharbour_core::{model::ProcessHints, platform::RunState};

#[cfg(debug_assertions)]
struct FakeRunning {
    inner: Arc<dyn RunningDetector>,
    game: String,
}

#[cfg(debug_assertions)]
impl RunningDetector for FakeRunning {
    fn state(&self, game_id: &str, hints: &ProcessHints) -> RunState {
        match game_id == self.game {
            true => RunState::Running,
            false => self.inner.state(game_id, hints),
        }
    }

    fn states(&self, games: &[&ProcessHints]) -> Vec<RunState> {
        self.inner.states(games)
    }

    fn can_watch(&self, hints: &ProcessHints) -> bool {
        self.inner.can_watch(hints)
    }
}
