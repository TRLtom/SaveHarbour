//! The service's way to the engine library, so that tests can replace it.

use crate::settings;
use saveharbour_core::backend::StorageBackend;
use saveharbour_core::backend::rclone::RcloneBackend;
use saveharbour_core::config::{BackendKind, Config, DesktopConfig};
use saveharbour_core::engine::Engine;
use saveharbour_core::platform::RunningDetector;
use saveharbour_core::setup::Setup;
use saveharbour_core::watch::{Found, discover_in_child};
use saveharbour_core::{Error, Result};
use std::fs::File;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

/// Lock without caring about panics elsewhere: the state is still the best there is.
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Hidden first argument of the child that looks for games.
pub const DISCOVER: &str = "--discover";
/// Second argument: also update the game list first.
pub const REFRESH: &str = "--refresh";

/// What the service needs.
pub trait World: Send + Sync + 'static {
    /// Open the engine, once. [`Error::Locked`] if somebody else has it.
    fn open(&self, assume_idle: bool, manifest_rev: Option<String>) -> Result<Engine>;
    /// Look for games. `refresh` may use the network.
    fn discover(&self, refresh: bool) -> Result<Found>;
    /// The remote backend; `None` if none is set up.
    fn backend(&self) -> Result<Option<Arc<dyn StorageBackend>>>;
    /// Whether a remote backend is set up.
    fn configured(&self) -> bool;
    /// `[desktop]`.
    fn desktop(&self) -> DesktopConfig;
    /// `watch.lock`.
    fn instance_lock(&self) -> Result<File>;
    /// Process watcher.
    fn detector(&self) -> Arc<dyn RunningDetector>;
    /// Where the store is.
    fn store_dir(&self) -> PathBuf;
}

/// This machine.
pub struct Real {
    setup: RwLock<Setup>,
    /// One change at a time. Not the lock above: a keyring may ask the user
    /// something, and restores must not wait for that.
    changing: Mutex<()>,
}

impl Real {
    pub fn new(setup: Setup) -> Self {
        Self { setup: RwLock::new(setup), changing: Mutex::default() }
    }

    /// A copy of the setup.
    pub fn setup(&self) -> Setup {
        self.setup.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Change the configuration file, as it is now, and use the result.
    pub fn change<T>(&self, f: impl FnOnce(&mut Config, &Setup) -> Result<T>) -> Result<T> {
        let _one = lock(&self.changing);
        let setup = self.setup();
        // The CLI may have written it meanwhile.
        let mut config = Config::load(&setup.config_path)?;
        let out = f(&mut config, &setup)?;
        self.setup.write().unwrap_or_else(PoisonError::into_inner).config = config;
        Ok(out)
    }
}

impl World for Real {
    fn open(&self, assume_idle: bool, manifest_rev: Option<String>) -> Result<Engine> {
        let mut o = self.setup().options(assume_idle);
        o.manifest_rev = manifest_rev;
        Engine::open(o)
    }

    fn discover(&self, refresh: bool) -> Result<Found> {
        let mut args = vec![DISCOVER.into()];
        if refresh {
            args.push(REFRESH.into());
        }
        discover_in_child(&args)
    }

    fn backend(&self) -> Result<Option<Arc<dyn StorageBackend>>> {
        let setup = self.setup();
        let Some(b) = setup.config.backend.as_ref().filter(|b| b.kind != BackendKind::Local) else {
            return Ok(None);
        };
        b.validate()?;
        let name = b.credential_ref.as_deref().unwrap_or_default();
        let (credentials, _) = settings::credentials(&setup).resolve(name)?;
        Ok(Some(Arc::new(RcloneBackend::new(b, credentials)?)))
    }

    fn configured(&self) -> bool {
        self.setup().config.backend.is_some_and(|b| b.kind != BackendKind::Local)
    }

    fn desktop(&self) -> DesktopConfig {
        self.setup().config.desktop
    }

    fn instance_lock(&self) -> Result<File> {
        self.setup().instance_lock()
    }

    fn detector(&self) -> Arc<dyn RunningDetector> {
        self.setup().detector(false)
    }

    fn store_dir(&self) -> PathBuf {
        self.setup().store_dir
    }
}

/// The child: look for games and print them, see [`discover_in_child`].
pub fn discover_child(refresh: bool) -> std::process::ExitCode {
    let found = saveharbour_core::setup::Setup::new(Default::default()).map(|mut setup| {
        let note = if refresh { setup.refresh(false) } else { None };
        let mut d = setup.discover();
        d.warnings.extend(note);
        Found { listing: d.into(), manifest_rev: setup.manifest_rev() }
    });
    let found = found.and_then(|f| serde_json::to_string(&f).map_err(|e| Error::parse("games", e)));
    match found {
        Ok(text) => {
            println!("{text}");
            std::process::ExitCode::SUCCESS
        }
        Err(e) => {
            println!("{}", serde_json::json!({ "error": { "message": e.to_string() } }));
            std::process::ExitCode::FAILURE
        }
    }
}
