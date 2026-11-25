//! The remote backend of one invocation: can be interrupted, can be followed
//! with `--verbose`, and never leaves an rclone behind.

use saveharbour_core::backend::rclone::RcloneBackend;
use saveharbour_core::backend::{
    Body, Interrupt, Interruptible, Key, ObjectMeta, Probe, StorageBackend,
};
use saveharbour_core::{Error, Result};
use std::fmt::Display;
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

/// Exit code after a signal.
pub const INTERRUPTED: u8 = 130;

/// A backend to use.
pub struct Remote {
    backend: Box<dyn StorageBackend>,
    sidecar: Option<Arc<RcloneBackend>>,
}

impl Remote {
    /// Wrap a backend. From here on the first signal raises `interrupt`, and the
    /// second one ends the process.
    pub fn new(
        inner: Arc<dyn StorageBackend>,
        sidecar: Option<Arc<RcloneBackend>>,
        interrupt: &Interrupt,
        verbose: bool,
    ) -> Self {
        let (asked, flag) = (AtomicBool::new(false), interrupt.clone());
        // Without it a signal ends the process at once, which the stores survive.
        let _ = ctrlc::set_handler(move || {
            if asked.swap(true, Ordering::SeqCst) {
                std::process::exit(INTERRUPTED.into());
            }
            flag.raise();
        });
        let backend = Interruptible::new(inner, interrupt.clone());
        let backend: Box<dyn StorageBackend> =
            if verbose { Box::new(Logged(backend)) } else { Box::new(backend) };
        Self { backend, sidecar }
    }

    /// The backend itself.
    pub fn backend(&self) -> &dyn StorageBackend {
        &*self.backend
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        // An interrupted operation may still hold on to it in another thread.
        if let Some(s) = &self.sidecar {
            s.stop();
        }
    }
}

/// Reports each operation. Object names and error texts only, which the backend
/// has already cleared of credentials.
struct Logged<B>(B);

impl<B> Logged<B> {
    fn log<T>(&self, op: &str, on: impl Display, run: impl FnOnce(&B) -> Result<T>) -> Result<T> {
        let start = Instant::now();
        let r = run(&self.0);
        let ms = start.elapsed().as_millis();
        match &r {
            Ok(_) => eprintln!("verbose: {op} {on}: ok, {ms} ms"),
            Err(Error::NotFound(_)) => eprintln!("verbose: {op} {on}: not there, {ms} ms"),
            Err(e) => eprintln!("verbose: {op} {on}: {e}, {ms} ms"),
        }
        r
    }
}

impl<B: StorageBackend> StorageBackend for Logged<B> {
    fn put(&self, key: &Key, body: Body<'_>) -> Result<()> {
        self.log("put", key, |b| b.put(key, body))
    }
    fn get(&self, key: &Key, out: &mut dyn Write) -> Result<u64> {
        self.log("get", key, |b| b.get(key, out))
    }
    fn stat(&self, key: &Key) -> Result<Option<ObjectMeta>> {
        self.log("stat", key, |b| b.stat(key))
    }
    fn list(&self, prefix: &str) -> Result<Vec<ObjectMeta>> {
        self.log("list", prefix, |b| b.list(prefix))
    }
    fn delete(&self, key: &Key) -> Result<()> {
        self.log("delete", key, |b| b.delete(key))
    }
    fn rename(&self, from: &Key, to: &Key) -> Result<()> {
        self.log("rename", format_args!("{from} to {to}"), |b| b.rename(from, to))
    }
    fn probe(&self) -> Result<Probe> {
        self.log("probe", "backend", |b| b.probe())
    }
}
