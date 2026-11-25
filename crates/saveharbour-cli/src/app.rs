//! Wiring: the core's [`Setup`] plus what command line and tests add.

use crate::args::{Cli, GameArgs};
use crate::remote::Remote;
use anyhow::Result;
use saveharbour_core::Error;
use saveharbour_core::backend::Interrupt;
use saveharbour_core::backend::rclone::{self, RcloneBackend};
use saveharbour_core::config::BackendKind;
use saveharbour_core::credentials::{CredentialStore, OsKeyring};
use saveharbour_core::discovery::Discovery;
use saveharbour_core::engine::Engine;
use saveharbour_core::model::SaveSet;
use saveharbour_core::platform::RunningDetector;
use saveharbour_core::setup::{Dirs, Setup};
use saveharbour_core::watch::{Listing, Timing};
use std::ffi::OsString;
use std::ops::{Deref, DerefMut};
use std::path::PathBuf;
use std::sync::Arc;

/// Resolved environment of one invocation.
pub struct App {
    setup: Setup,
    verbose: bool,
    pub(crate) interrupt: Interrupt,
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
        match Self::lenient(args)? {
            (app, None) => Ok(app),
            (_, Some(e)) => Err(e.into()),
        }
    }

    /// Also with a broken configuration, which is returned. For `doctor`.
    pub fn lenient(args: &mut Cli) -> Result<(Self, Option<Error>)> {
        let dirs = Dirs {
            config: args.config.take(),
            state: args.state_dir.take(),
            store: args.store.take(),
        };
        #[cfg_attr(not(debug_assertions), allow(unused_mut))]
        let (mut setup, broken) = Setup::lenient(dirs)?;
        #[cfg(debug_assertions)]
        if let Some(home) = &args.debug.fake_home {
            setup.host.home.clone_from(home);
        }
        let app = Self {
            setup,
            verbose: args.verbose,
            interrupt: Interrupt::default(),
            #[cfg(debug_assertions)]
            debug: std::mem::take(&mut args.debug),
        };
        app.note(format_args!("config {}", app.config_path.display()));
        app.note(format_args!("state {}", app.state_dir.display()));
        app.note(format_args!("store {}", app.store_dir.display()));
        Ok((app, broken))
    }

    /// `--verbose` output.
    pub fn note(&self, what: std::fmt::Arguments<'_>) {
        if self.verbose {
            eprintln!("verbose: {what}");
        }
    }

    /// Where credentials are kept.
    pub fn credentials(&self) -> CredentialStore {
        #[cfg(debug_assertions)]
        if let Some(file) = &self.debug.fake_keyring {
            return self.setup.credentials(Box::new(crate::debug::FakeKeyring::new(file)));
        }
        self.setup.credentials(Box::new(OsKeyring))
    }

    /// Path and version of rclone.
    pub fn rclone(&self) -> saveharbour_core::Result<(PathBuf, String)> {
        #[cfg(debug_assertions)]
        if let Some(v) = &self.debug.fake_rclone {
            return Ok(("rclone".into(), v.clone()));
        }
        let bin = rclone::find()?;
        let version = rclone::version(&bin)?;
        Ok((bin, version))
    }

    /// The remote backend; `None` if none is set up. A configuration that cannot
    /// be used is [`Error::Invalid`].
    pub fn remote(&self) -> saveharbour_core::Result<Option<Remote>> {
        let Some(b) = self.config.backend.as_ref().filter(|b| b.kind != BackendKind::Local) else {
            return Ok(None);
        };
        b.validate()?;
        let name = b.credential_ref.as_deref().unwrap_or_default();
        let (credentials, source) = self.credentials().resolve(name)?;
        self.note(format_args!("credentials {name} from {source:?}"));
        #[cfg(debug_assertions)]
        if let Some(dir) = &self.debug.fake_backend {
            drop(credentials);
            let fake = crate::debug::FakeBackend::new(dir, self.debug.fake_backend_fail);
            return Ok(Some(Remote::new(Arc::new(fake), None, &self.interrupt, self.verbose)));
        }
        let sidecar = Arc::new(RcloneBackend::new(b, credentials)?);
        let inner = sidecar.clone();
        Ok(Some(Remote::new(inner, Some(sidecar), &self.interrupt, self.verbose)))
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
