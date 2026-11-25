//! Test-only switches (SCOPE §13). Not compiled into release builds.

use clap::{Args, ValueEnum};
use saveharbour_core::backend::{Body, Key, LocalBackend, ObjectMeta, Probe, StorageBackend};
use saveharbour_core::credentials::{Keyring, KeyringUnavailable};
use saveharbour_core::fsx::Fsx;
use saveharbour_core::seam::{FaultHook, Point};
use saveharbour_core::secret::Secret;
use saveharbour_core::{Error, Result};
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Hidden flags.
#[derive(Args, Default)]
pub struct DebugArgs {
    /// Kill the process at the n-th hit of a point, e.g. `live.rename:2`.
    #[arg(long, global = true, hide = true)]
    pub fault: Option<String>,
    /// Pretend a game is running.
    #[arg(long, global = true, hide = true)]
    pub fake_running: Option<String>,
    /// Let `watch` poll, settle, look for games and send heartbeats this often.
    #[arg(long, global = true, hide = true, value_name = "MS")]
    pub watch_ms: Option<u64>,
    /// Use this manifest instead of the cache.
    #[arg(long, global = true, hide = true)]
    pub manifest_file: Option<PathBuf>,
    /// Use this folder as the remote backend, whatever its kind.
    #[arg(long, global = true, hide = true)]
    pub fake_backend: Option<PathBuf>,
    /// How that backend fails.
    #[arg(long, global = true, hide = true, value_enum)]
    pub fake_backend_fail: Option<Fail>,
    /// Use this file as keyring; `none` stands for no keyring.
    #[arg(long, global = true, hide = true)]
    pub fake_keyring: Option<PathBuf>,
    /// Home directory, where the environment does not decide (Windows).
    #[arg(long, global = true, hide = true)]
    pub fake_home: Option<PathBuf>,
    /// Pretend that this version of rclone is installed.
    #[arg(long, global = true, hide = true)]
    pub fake_rclone: Option<String>,
}

/// Failures of [`FakeBackend`].
#[derive(Clone, Copy, ValueEnum)]
pub enum Fail {
    /// No connection.
    Network,
    /// The credentials are refused.
    Auth,
    /// Full: it can be read, but not written.
    Quota,
    /// Nothing ever comes back.
    Hang,
}

/// A folder in the part of a server.
pub struct FakeBackend {
    inner: LocalBackend,
    fail: Option<Fail>,
}

impl FakeBackend {
    /// Backend in `dir`.
    pub fn new(dir: &Path, fail: Option<Fail>) -> Self {
        Self { inner: LocalBackend::new(dir, Fsx::default()), fail }
    }

    fn check(&self, write: bool) -> Result<()> {
        match self.fail {
            Some(Fail::Network) => {
                Err(Error::Backend { status: None, msg: "connection refused".into() })
            }
            Some(Fail::Auth) => Err(Error::CredentialsRejected("403 Forbidden".into())),
            Some(Fail::Quota) if write => Err(Error::QuotaExceeded("507".into())),
            Some(Fail::Hang) => loop {
                std::thread::park();
            },
            _ => Ok(()),
        }
    }
}

impl StorageBackend for FakeBackend {
    fn put(&self, key: &Key, body: Body<'_>) -> Result<()> {
        self.check(true)?;
        self.inner.put(key, body)
    }
    fn get(&self, key: &Key, out: &mut dyn Write) -> Result<u64> {
        self.check(false)?;
        self.inner.get(key, out)
    }
    fn stat(&self, key: &Key) -> Result<Option<ObjectMeta>> {
        self.check(false)?;
        self.inner.stat(key)
    }
    fn list(&self, prefix: &str) -> Result<Vec<ObjectMeta>> {
        self.check(false)?;
        self.inner.list(prefix)
    }
    fn delete(&self, key: &Key) -> Result<()> {
        self.check(true)?;
        self.inner.delete(key)
    }
    fn rename(&self, from: &Key, to: &Key) -> Result<()> {
        self.check(true)?;
        self.inner.rename(from, to)
    }
    fn probe(&self) -> Result<Probe> {
        self.check(true)?;
        self.inner.probe()
    }
}

/// A plain file in the part of the OS keyring.
pub struct FakeKeyring(Option<PathBuf>);

type Entries = BTreeMap<String, String>;
type KeyringResult<T> = std::result::Result<T, KeyringUnavailable>;

impl FakeKeyring {
    /// Keyring in `file`, or none.
    pub fn new(file: &Path) -> Self {
        Self((file != Path::new("none")).then(|| file.to_owned()))
    }

    fn load(&self) -> KeyringResult<(&Path, Entries)> {
        let file = self.0.as_deref().ok_or(KeyringUnavailable("no keyring here".into()))?;
        let text = std::fs::read_to_string(file).unwrap_or_default();
        Ok((file, serde_json::from_str(&text).unwrap_or_default()))
    }

    fn change(&self, f: impl FnOnce(&mut Entries)) -> KeyringResult<()> {
        let (file, mut all) = self.load()?;
        f(&mut all);
        let text = serde_json::json!(all).to_string();
        std::fs::write(file, text).map_err(|e| KeyringUnavailable(e.to_string()))
    }
}

impl Keyring for FakeKeyring {
    fn get(&self, name: &str) -> KeyringResult<Option<Secret<String>>> {
        Ok(self.load()?.1.remove(name).map(Secret::new))
    }
    fn set(&self, name: &str, value: &Secret<String>) -> KeyringResult<()> {
        let value = value.expose().clone();
        self.change(|all| drop(all.insert(name.to_owned(), value)))
    }
    fn delete(&self, name: &str) -> KeyringResult<()> {
        self.change(|all| drop(all.remove(name)))
    }
}

/// Dies on the spot, without running destructors or cleanup.
pub struct AbortAt {
    point: String,
    nth: usize,
    hits: AtomicUsize,
}

impl AbortAt {
    /// Parse `point[:n]`.
    pub fn parse(s: &str) -> anyhow::Result<Self> {
        let (point, nth) = match s.split_once(':') {
            Some((p, n)) => (p, n.parse()?),
            None => (s, 1),
        };
        Ok(Self { point: point.to_owned(), nth, hits: AtomicUsize::new(0) })
    }
}

impl FaultHook for AbortAt {
    fn check(&self, point: Point) -> io::Result<()> {
        if point.to_string() == self.point
            && self.hits.fetch_add(1, Ordering::SeqCst) + 1 == self.nth
        {
            std::process::abort();
        }
        Ok(())
    }
}
