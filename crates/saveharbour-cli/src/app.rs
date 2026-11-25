//! Wiring: directories, configuration, manifest and engine.

use crate::args::{Cli, GameArgs};
use anyhow::{Context, Result};
use saveharbour_core::Error;
use saveharbour_core::config::Config;
use saveharbour_core::discovery::{Candidate, Discovery, discover};
use saveharbour_core::engine::{Engine, Options};
use saveharbour_core::fsx::Fsx;
use saveharbour_core::manifest::{DEFAULT_REV, HttpFetcher, Manifest, ManifestCache};
use saveharbour_core::model::ProcessHints;
use saveharbour_core::platform::{
    Host, ProcessDetector, RealSystem, RunState, RunningDetector, System,
};
use saveharbour_core::seam::{Clock, SystemClock};
use saveharbour_core::watch::Timing;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Resolved environment of one invocation.
pub struct App {
    pub host: Host,
    pub config: Config,
    pub config_path: PathBuf,
    state_dir: PathBuf,
    store_dir: PathBuf,
    cache: ManifestCache,
    manifest_rev: Option<String>,
    #[cfg(debug_assertions)]
    debug: crate::debug::DebugArgs,
}

impl App {
    /// Resolve directories and load the configuration. Refuses root before
    /// touching anything (S12).
    pub fn new(args: &mut Cli) -> Result<Self> {
        if RealSystem.is_root() {
            return Err(Error::RunningAsRoot.into());
        }
        let host = Host::detect().context("no home directory")?;
        let name = if cfg!(windows) { "SaveHarbour" } else { "saveharbour" };
        let dir = |d: Option<PathBuf>| d.map(|d| d.join(name)).context("no user directories");
        let config_path = match args.config.take() {
            Some(p) => p,
            None => dir(dirs::config_dir())?.join("config.toml"),
        };
        let state_dir = match args.state_dir.take() {
            Some(p) => p,
            None => dir(dirs::data_local_dir())?,
        };
        let config = Config::load(&config_path)?;
        let store = args.store.take().or_else(|| config.store.path.clone());
        let cache = dir(dirs::cache_dir())?.join("manifest");
        Ok(Self {
            store_dir: store.unwrap_or_else(|| state_dir.join("store")),
            cache: ManifestCache::new(cache, Fsx::default()),
            manifest_rev: None,
            #[cfg(debug_assertions)]
            debug: std::mem::take(&mut args.debug),
            host,
            config,
            config_path,
            state_dir,
        })
    }

    /// Update the cached manifest. Failure is a warning: the cache still works.
    pub fn refresh(&self, force: bool) -> Option<String> {
        #[cfg(debug_assertions)]
        if self.debug.manifest_file.is_some() {
            return None;
        }
        let rev = self.config.manifest.rev.as_deref().unwrap_or(DEFAULT_REV);
        let done = self.cache.refresh(&HttpFetcher, rev, SystemClock.now(), force);
        done.err().map(|e| format!("manifest not updated: {e}"))
    }

    /// Discover games using the cached manifest. Never uses the network.
    pub fn discover(&mut self) -> Result<Discovery> {
        let (manifest, note) = self.manifest()?;
        let mut d = discover(&self.host, &manifest, &self.config);
        d.warnings.extend(note);
        Ok(d)
    }

    fn manifest(&mut self) -> Result<(Manifest, Option<String>)> {
        #[cfg(debug_assertions)]
        if let Some(p) = &self.debug.manifest_file {
            return Ok((Manifest::parse(&std::fs::read_to_string(p)?)?, None));
        }
        Ok(match self.cache.load() {
            Ok(Some((m, meta))) => {
                self.manifest_rev = Some(meta.sha256);
                (m, None)
            }
            Ok(None) => (
                Manifest::default(),
                Some(
                    "no game manifest yet; only custom games are known (run `scan` online)".into(),
                ),
            ),
            Err(e) => {
                let note = format!("{e}; only custom games are known (run `scan --refresh`)");
                (Manifest::default(), Some(note))
            }
        })
    }

    /// The candidate a user means.
    pub fn find(&mut self, want: &GameArgs) -> Result<Candidate> {
        let d = self.discover()?;
        let mut hits: Vec<Candidate> = d
            .candidates
            .into_iter()
            .filter(|c| c.set.game_id == want.game || c.set.title.eq_ignore_ascii_case(&want.game))
            .filter(|c| want.source.as_ref().is_none_or(|s| s == c.set.launcher.name()))
            .collect();
        if hits.len() > 1 && hits.iter().any(Candidate::present) {
            hits.retain(Candidate::present);
        }
        let names: Vec<_> =
            hits.iter().map(|c| format!("{} ({})", c.set.game_id, c.set.launcher.name())).collect();
        let hit = match (hits.pop(), hits.is_empty()) {
            (Some(c), true) => c,
            (None, _) => {
                let hint = d.warnings.join("; ");
                return Err(Error::NotFound(format!("game {:?}. {hint}", want.game)).into());
            }
            _ => {
                let msg = format!("several matches, choose with --source: {}", names.join(", "));
                return Err(Error::Invalid(msg).into());
            }
        };
        if hit.excluded {
            let why = if hit.steam_cloud { " (Steam Cloud syncs it)" } else { "" };
            let id = &hit.set.game_id;
            let msg = format!("{id} is excluded{why}; use `override include {id}`");
            return Err(Error::Invalid(msg).into());
        }
        Ok(hit)
    }

    /// Lock that only one `watch` may hold, for its whole life.
    pub fn instance_lock(&self) -> saveharbour_core::Result<std::fs::File> {
        saveharbour_core::engine::instance_lock(&self.state_dir)
    }

    /// Open the engine.
    pub fn engine(&self, assume_idle: bool) -> saveharbour_core::Result<Engine> {
        let mut o = Options::new(&self.state_dir, &self.store_dir);
        o.device_name = self.config.device.name.clone().unwrap_or_else(|| "unnamed".into());
        o.manifest_rev = self.manifest_rev.clone();
        o.detector = self.detector(assume_idle);
        #[cfg(debug_assertions)]
        if let Some(f) = &self.debug.fault {
            o.hook = Arc::new(
                crate::debug::AbortAt::parse(f).map_err(|e| Error::Invalid(e.to_string()))?,
            );
        }
        Engine::open(o)
    }

    /// Global arguments that make another process of this program see the same.
    pub fn forwarded_args(&self) -> Vec<OsString> {
        let mut args: Vec<OsString> = Vec::new();
        let mut add = |k: &str, v: &Path| args.extend([k.into(), v.as_os_str().to_owned()]);
        add("--config", &self.config_path);
        add("--state-dir", &self.state_dir);
        add("--store", &self.store_dir);
        #[cfg(debug_assertions)]
        if let Some(p) = &self.debug.manifest_file {
            add("--manifest-file", p);
        }
        args
    }

    /// The manifest used by the last discovery.
    pub fn manifest_rev(&self) -> Option<String> {
        self.manifest_rev.clone()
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
        Arc::new(Detector {
            inner: ProcessDetector::system(&self.host.home),
            assume_idle,
            #[cfg(debug_assertions)]
            fake_running: self.debug.fake_running.clone(),
        })
    }
}

struct Detector {
    inner: ProcessDetector,
    assume_idle: bool,
    #[cfg(debug_assertions)]
    fake_running: Option<String>,
}

impl RunningDetector for Detector {
    fn state(&self, game_id: &str, hints: &ProcessHints) -> RunState {
        #[cfg(debug_assertions)]
        if self.fake_running.as_deref() == Some(game_id) {
            return RunState::Running;
        }
        match self.inner.state(game_id, hints) {
            // Only "cannot tell" can be overruled, never "running".
            RunState::Unknown if self.assume_idle => RunState::Idle,
            s => s,
        }
    }

    fn states(&self, games: &[&ProcessHints]) -> Vec<RunState> {
        self.inner.states(games)
    }

    fn can_watch(&self, hints: &ProcessHints) -> bool {
        self.inner.can_watch(hints)
    }
}
