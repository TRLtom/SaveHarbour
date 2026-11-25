//! Backends that give up at once when somebody else needs the engine.

use super::{Body, Key, ObjectMeta, Probe, StorageBackend};
use crate::error::{Error, Result};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::time::Duration;

const POLL: Duration = Duration::from_millis(50);
/// Chunks of a download in flight; bounds memory when `out` is slow.
const CHUNKS: usize = 16;

/// Asks an [`Interruptible`] to stop. Stays set until [`Interrupt::clear`].
#[derive(Debug, Clone, Default)]
pub struct Interrupt(Arc<AtomicBool>);

impl Interrupt {
    /// Make running and later operations fail.
    pub fn raise(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    /// Allow operations again.
    pub fn clear(&self) {
        self.0.store(false, Ordering::SeqCst);
    }

    /// Whether it is set.
    pub fn raised(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    fn check(&self) -> Result<()> {
        match self.raised() {
            true => Err(Error::Backend { status: None, msg: "interrupted".into() }),
            false => Ok(()),
        }
    }
}

/// Runs every operation on a thread of its own, so that the caller can leave a
/// stalled one behind. Such an operation may still succeed later: do not start
/// another sync while [`Interruptible::busy`].
pub struct Interruptible {
    inner: Arc<dyn StorageBackend>,
    interrupt: Interrupt,
    running: Arc<AtomicUsize>,
}

struct Running(Arc<AtomicUsize>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Interruptible {
    /// Wrap a backend.
    pub fn new(inner: Arc<dyn StorageBackend>, interrupt: Interrupt) -> Self {
        Self { inner, interrupt, running: Arc::default() }
    }

    /// Whether an operation that was left behind has not ended yet.
    pub fn busy(&self) -> bool {
        self.running.load(Ordering::SeqCst) > 0
    }

    fn start<T: Send + 'static>(
        &self,
        op: impl FnOnce(&dyn StorageBackend) -> Result<T> + Send + 'static,
    ) -> Result<Receiver<Result<T>>> {
        self.interrupt.check()?;
        let (tx, rx) = sync_channel(1);
        self.running.fetch_add(1, Ordering::SeqCst);
        let running = Running(self.running.clone());
        let inner = self.inner.clone();
        let spawned = std::thread::Builder::new().name("backend".into()).spawn(move || {
            let result = op(&*inner);
            drop((running, inner));
            let _ = tx.send(result);
        });
        match spawned {
            Ok(_) => Ok(rx),
            Err(e) => Err(Error::BackendUnavailable(format!("no thread: {e}"))),
        }
    }

    fn wait<T>(&self, rx: &Receiver<T>) -> Result<Option<T>> {
        loop {
            match rx.recv_timeout(POLL) {
                Ok(v) => return Ok(Some(v)),
                Err(RecvTimeoutError::Disconnected) => return Ok(None),
                Err(RecvTimeoutError::Timeout) => self.interrupt.check()?,
            }
        }
    }

    fn run<T: Send + 'static>(
        &self,
        op: impl FnOnce(&dyn StorageBackend) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let rx = self.start(op)?;
        self.wait(&rx)?.unwrap_or_else(|| Err(died()))
    }
}

fn died() -> Error {
    Error::Backend { status: None, msg: "the operation ended unexpectedly".into() }
}

enum Owned {
    Bytes(Vec<u8>),
    File(PathBuf),
}

/// Hands what is written to another thread; fails once nobody listens.
struct Chunks(SyncSender<Vec<u8>>);

impl Write for Chunks {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self.0.send(buf.to_vec()) {
            Ok(()) => Ok(buf.len()),
            Err(_) => Err(std::io::ErrorKind::BrokenPipe.into()),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl StorageBackend for Interruptible {
    fn put(&self, key: &Key, body: Body<'_>) -> Result<()> {
        let key = key.clone();
        let body = match body {
            Body::Bytes(b) => Owned::Bytes(b.to_vec()),
            Body::File(p) => Owned::File(p.to_owned()),
        };
        self.run(move |b| match &body {
            Owned::Bytes(v) => b.put(&key, Body::Bytes(v)),
            Owned::File(p) => b.put(&key, Body::File(p)),
        })
    }

    fn get(&self, key: &Key, out: &mut dyn Write) -> Result<u64> {
        let key = key.clone();
        let (tx, chunks) = sync_channel(CHUNKS);
        let done = self.start(move |b| b.get(&key, &mut Chunks(tx)))?;
        while let Some(chunk) = self.wait(&chunks)? {
            out.write_all(&chunk)
                .map_err(|source| Error::Io { path: PathBuf::from("download"), source })?;
        }
        self.wait(&done)?.unwrap_or_else(|| Err(died()))
    }

    fn stat(&self, key: &Key) -> Result<Option<ObjectMeta>> {
        let key = key.clone();
        self.run(move |b| b.stat(&key))
    }

    fn list(&self, prefix: &str) -> Result<Vec<ObjectMeta>> {
        let prefix = prefix.to_owned();
        self.run(move |b| b.list(&prefix))
    }

    fn delete(&self, key: &Key) -> Result<()> {
        let key = key.clone();
        self.run(move |b| b.delete(&key))
    }

    fn rename(&self, from: &Key, to: &Key) -> Result<()> {
        let (from, to) = (from.clone(), to.clone());
        self.run(move |b| b.rename(&from, &to))
    }

    fn probe(&self) -> Result<Probe> {
        self.run(|b| b.probe())
    }
}

/// Stands in for a backend that is known not to work just now, so that the local
/// side of a sync needs no network at all.
pub struct Unreachable(Error);

impl Unreachable {
    /// Every operation fails like `why`.
    pub fn new(why: Error) -> Self {
        Self(why)
    }

    fn fail<T>(&self) -> Result<T> {
        Err(match &self.0 {
            Error::CredentialsRejected(m) => Error::CredentialsRejected(m.clone()),
            Error::CredentialsMissing(m) => Error::CredentialsMissing(m.clone()),
            Error::QuotaExceeded(m) => Error::QuotaExceeded(m.clone()),
            Error::BackendUnavailable(m) => Error::BackendUnavailable(m.clone()),
            Error::Backend { status, msg } => Error::Backend { status: *status, msg: msg.clone() },
            e => Error::BackendUnavailable(e.to_string()),
        })
    }
}

impl StorageBackend for Unreachable {
    fn put(&self, _: &Key, _: Body<'_>) -> Result<()> {
        self.fail()
    }
    fn get(&self, _: &Key, _: &mut dyn Write) -> Result<u64> {
        self.fail()
    }
    fn stat(&self, _: &Key) -> Result<Option<ObjectMeta>> {
        self.fail()
    }
    fn list(&self, _: &str) -> Result<Vec<ObjectMeta>> {
        self.fail()
    }
    fn delete(&self, _: &Key) -> Result<()> {
        self.fail()
    }
    fn rename(&self, _: &Key, _: &Key) -> Result<()> {
        self.fail()
    }
    fn probe(&self) -> Result<Probe> {
        self.fail()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    /// `stat` hangs; downloads are longer than the channel.
    struct Hangs(Duration);

    impl StorageBackend for Hangs {
        fn put(&self, _: &Key, body: Body<'_>) -> Result<()> {
            assert_eq!(body.size()?, 3);
            Ok(())
        }
        fn get(&self, _: &Key, out: &mut dyn Write) -> Result<u64> {
            for i in 0..100u8 {
                out.write_all(&[i]).map_err(|_| died())?;
            }
            Ok(100)
        }
        fn stat(&self, _: &Key) -> Result<Option<ObjectMeta>> {
            std::thread::sleep(self.0);
            Ok(None)
        }
        fn list(&self, _: &str) -> Result<Vec<ObjectMeta>> {
            Ok(Vec::new())
        }
        fn delete(&self, _: &Key) -> Result<()> {
            panic!("broken backend")
        }
        fn rename(&self, _: &Key, _: &Key) -> Result<()> {
            Ok(())
        }
        fn probe(&self) -> Result<Probe> {
            Err(Error::QuotaExceeded("full".into()))
        }
    }

    #[test]
    fn passes_everything_through() {
        let b = Interruptible::new(Arc::new(Hangs(Duration::ZERO)), Interrupt::default());
        let key = Key::new("a").unwrap();
        b.put(&key, Body::Bytes(b"abc")).unwrap();
        let mut out = Vec::new();
        assert_eq!(b.get(&key, &mut out).unwrap(), 100);
        assert_eq!(out, (0..100).collect::<Vec<u8>>());
        assert_eq!(b.probe().unwrap_err().kind(), "quota_exceeded");
        assert_eq!(b.delete(&key).unwrap_err().kind(), "backend", "a panic is an error");
    }

    #[test]
    fn a_stalled_operation_is_left_behind() {
        let stop = Interrupt::default();
        let b = Interruptible::new(Arc::new(Hangs(Duration::from_secs(2))), stop.clone());
        let later = stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            later.raise();
        });
        let start = Instant::now();
        assert!(b.stat(&Key::new("a").unwrap()).is_err());
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(b.busy());
        assert!(b.list("").is_err(), "nothing new while it is raised");
        stop.clear();
        b.list("").unwrap();
        std::thread::sleep(Duration::from_millis(2500));
        assert!(!b.busy());
    }
}
