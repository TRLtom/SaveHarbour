//! Wiring shared by every front end: directories, configuration, manifest and
//! engine options.

use crate::config::Config;
use crate::credentials::{CredentialStore, Keyring};
use crate::discovery::{Discovery, discover};
use crate::engine::{Options, instance_lock};
use crate::error::{Error, IoExt, Result};
use crate::fsx::Fsx;
use crate::manifest::{Manifest, ManifestCache};
use crate::model::ProcessHints;
use crate::platform::{Host, ProcessDetector, RealSystem, RunState, RunningDetector, System as _};
use crate::seam::Site;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use time::OffsetDateTime;

/// Directories given by the user instead of the defaults.
#[derive(Debug, Clone, Default)]
pub struct Dirs {
    /// Configuration file.
    pub config: Option<PathBuf>,
    /// Device id, locks and journal.
    pub state: Option<PathBuf>,
    /// Snapshot store.
    pub store: Option<PathBuf>,
}

/// How the last sync of a front end that does not stay around went. Error kinds
/// only, never messages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastSync {
    /// When it ended.
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    /// [`Error::kind`] of the failure that concerned all games.
    pub error: Option<String>,
    /// The same per failed game.
    pub games: BTreeMap<String, String>,
}

/// Resolved environment of a front end.
#[derive(Clone)]
pub struct Setup {
    /// This machine.
    pub host: Host,
    /// Parsed configuration.
    pub config: Config,
    /// Where it is.
    pub config_path: PathBuf,
    /// Device id, locks and journal.
    pub state_dir: PathBuf,
    /// Snapshot store.
    pub store_dir: PathBuf,
    cache: ManifestCache,
    manifest_rev: Option<String>,
}

impl Setup {
    /// Resolve directories and load the configuration. Refuses root before
    /// touching anything (S12).
    pub fn new(dirs: Dirs) -> Result<Self> {
        match Self::lenient(dirs)? {
            (setup, None) => Ok(setup),
            (_, Some(e)) => Err(e),
        }
    }

    /// Like [`Self::new`], but with an empty configuration if the real one cannot
    /// be read. For diagnosis only: the store may not be the configured one.
    pub fn lenient(dirs: Dirs) -> Result<(Self, Option<Error>)> {
        if RealSystem.is_root() {
            return Err(Error::RunningAsRoot);
        }
        let host = Host::detect().ok_or_else(|| Error::NotFound("home directory".into()))?;
        let name = if cfg!(windows) { "SaveHarbour" } else { "saveharbour" };
        let dir = |d: Option<PathBuf>| {
            d.map(|d| d.join(name)).ok_or_else(|| Error::NotFound("user directories".into()))
        };
        let config_path = match dirs.config {
            Some(p) => p,
            None => dir(dirs::config_dir())?.join("config.toml"),
        };
        let state_dir = match dirs.state {
            Some(p) => p,
            None => dir(dirs::data_local_dir())?,
        };
        let (config, broken) = match Config::load(&config_path) {
            Ok(c) => (c, None),
            Err(e) => (Config::default(), Some(e)),
        };
        let store = dirs.store.or_else(|| config.store.path.clone());
        let cache = dir(dirs::cache_dir())?.join("manifest");
        let setup = Self {
            store_dir: store.unwrap_or_else(|| state_dir.join("store")),
            cache: ManifestCache::new(cache, Fsx::default()),
            manifest_rev: None,
            host,
            config,
            config_path,
            state_dir,
        };
        Ok((setup, broken))
    }

    /// Credentials: the keyring, else the file next to `config.toml`.
    pub fn credentials(&self, keyring: Box<dyn Keyring>) -> CredentialStore {
        let file = self.config_path.with_file_name("credentials.toml");
        CredentialStore::new(keyring, file, Fsx::default())
    }

    fn last_sync_path(&self) -> PathBuf {
        self.state_dir.join("last-sync.json")
    }

    /// Remember how a sync went, for [`Self::last_sync`].
    pub fn record_sync(&self, last: &LastSync) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(last).map_err(|e| Error::parse("last sync", e))?;
        Fsx::default().write_bytes(Site::State, &self.last_sync_path(), &bytes)
    }

    /// What was last recorded.
    pub fn last_sync(&self) -> Result<Option<LastSync>> {
        let path = self.last_sync_path();
        match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b)
                .map(Some)
                .map_err(|e| Error::Integrity(format!("{}: {e}", path.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).at(&path),
        }
    }

    /// Update the cached manifest. Failure is a warning: the cache still works.
    #[cfg(feature = "fetch")]
    pub fn refresh(&self, force: bool) -> Option<String> {
        use crate::manifest::{DEFAULT_REV, HttpFetcher};
        use crate::seam::{Clock as _, SystemClock};
        let rev = self.config.manifest.rev.as_deref().unwrap_or(DEFAULT_REV);
        let done = self.cache.refresh(&HttpFetcher, rev, SystemClock.now(), force);
        done.err().map(|e| format!("manifest not updated: {e}"))
    }

    /// Discover games using the cached manifest. Never uses the network.
    pub fn discover(&mut self) -> Discovery {
        let (manifest, note) = match self.cache.load() {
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
        };
        let mut d = self.discover_in(&manifest);
        d.warnings.extend(note);
        d
    }

    /// Discover games using this manifest.
    pub fn discover_in(&self, manifest: &Manifest) -> Discovery {
        discover(&self.host, manifest, &self.config)
    }

    /// The manifest used by the last discovery.
    pub fn manifest_rev(&self) -> Option<String> {
        self.manifest_rev.clone()
    }

    /// Lock that only one `watch` may hold, for its whole life.
    pub fn instance_lock(&self) -> Result<std::fs::File> {
        instance_lock(&self.state_dir)
    }

    /// How to open the engine.
    pub fn options(&self, assume_idle: bool) -> Options {
        let mut o = Options::new(&self.state_dir, &self.store_dir);
        o.device_name = self.config.device.name.clone().unwrap_or_else(|| "unnamed".into());
        o.manifest_rev = self.manifest_rev.clone();
        o.detector = self.detector(assume_idle);
        o
    }

    /// The real process watcher. `assume_idle` is the user's word that games
    /// whose processes cannot be recognised are closed.
    pub fn detector(&self, assume_idle: bool) -> Arc<dyn RunningDetector> {
        let inner = ProcessDetector::system(&self.host.home);
        if assume_idle { Arc::new(AssumeIdle(inner)) } else { Arc::new(inner) }
    }

    /// Arguments that make another process of the same program see the same.
    pub fn forwarded_args(&self) -> Vec<OsString> {
        let mut args: Vec<OsString> = Vec::new();
        let mut add = |k: &str, v: &Path| args.extend([k.into(), v.as_os_str().to_owned()]);
        add("--config", &self.config_path);
        add("--state-dir", &self.state_dir);
        add("--store", &self.store_dir);
        args
    }
}

struct AssumeIdle(ProcessDetector);

impl RunningDetector for AssumeIdle {
    fn state(&self, game_id: &str, hints: &ProcessHints) -> RunState {
        match self.0.state(game_id, hints) {
            // Only "cannot tell" can be overruled, never "running".
            RunState::Unknown => RunState::Idle,
            s => s,
        }
    }

    fn states(&self, games: &[&ProcessHints]) -> Vec<RunState> {
        self.0.states(games)
    }

    fn can_watch(&self, hints: &ProcessHints) -> bool {
        self.0.can_watch(hints)
    }
}
