//! In-memory backend with scripted failures, and the suite every backend passes.

use super::TestClock;
use saveharbour_core::backend::*;
use saveharbour_core::seam::Clock;
use saveharbour_core::{Error, Result};
use std::collections::{BTreeMap, VecDeque};
use std::io::Write;
use std::sync::{Arc, Mutex};
use time::OffsetDateTime;
use time::macros::datetime;

pub const SERVER_TIME: OffsetDateTime = datetime!(2026-11-25 12:00 UTC);

pub fn key(s: &str) -> Key {
    Key::new(s).unwrap()
}

/// Scripted error, named like the HTTP status it stands for.
#[derive(Clone, Copy, Debug)]
pub enum Fail {
    Status(u16),
    Network,
}

impl Fail {
    fn error(self) -> Error {
        match self {
            Self::Status(401 | 403) => Error::CredentialsRejected("scripted".into()),
            Self::Status(507) => Error::QuotaExceeded("scripted".into()),
            Self::Status(s) => Error::Backend { status: Some(s), msg: "scripted".into() },
            Self::Network => Error::Backend { status: None, msg: "connection reset".into() },
        }
    }
}

#[derive(Default)]
pub struct FakeBackend {
    objects: Mutex<BTreeMap<Key, Vec<u8>>>,
    /// One entry per coming `put`; `None` succeeds.
    script: Mutex<VecDeque<Option<Fail>>>,
    /// Keys of all successful puts.
    pub puts: Mutex<Vec<Key>>,
    /// Number of puts attempted.
    pub attempts: Mutex<usize>,
    /// The server's clock; [`SERVER_TIME`] without one.
    pub clock: Mutex<Option<Arc<TestClock>>>,
    /// Every call fails like this.
    pub down: Mutex<Option<Fail>>,
    /// Runs once, at the next `get` of a blob.
    pub on_blob: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl FakeBackend {
    pub fn script(&self, steps: &[Option<Fail>]) {
        *self.script.lock().unwrap() = steps.iter().copied().collect();
    }

    /// Change an object behind everyone's back.
    pub fn tamper(&self, key: &str, content: Option<&[u8]>) {
        let key = Key::new(key).unwrap();
        let mut objects = self.objects.lock().unwrap();
        match content {
            Some(c) => objects.insert(key, c.to_vec()),
            None => objects.remove(&key),
        };
    }

    fn now(&self) -> OffsetDateTime {
        self.clock.lock().unwrap().as_ref().map_or(SERVER_TIME, |c| c.now())
    }

    fn up(&self) -> Result<()> {
        self.down.lock().unwrap().map_or(Ok(()), |f| Err(f.error()))
    }
}

impl StorageBackend for FakeBackend {
    fn put(&self, key: &Key, body: Body<'_>) -> Result<()> {
        self.up()?;
        *self.attempts.lock().unwrap() += 1;
        if let Some(Some(fail)) = self.script.lock().unwrap().pop_front() {
            return Err(fail.error());
        }
        let mut bytes = Vec::new();
        std::io::copy(&mut body.open()?, &mut bytes).unwrap();
        self.objects.lock().unwrap().insert(key.clone(), bytes);
        self.puts.lock().unwrap().push(key.clone());
        Ok(())
    }

    fn get(&self, key: &Key, out: &mut dyn Write) -> Result<u64> {
        self.up()?;
        if key.as_str().starts_with("blobs/")
            && let Some(f) = self.on_blob.lock().unwrap().take()
        {
            f();
        }
        let objects = self.objects.lock().unwrap();
        let bytes = objects.get(key).ok_or_else(|| Error::NotFound(key.to_string()))?;
        let lost = |e: std::io::Error| Error::Backend { status: None, msg: e.to_string() };
        out.write_all(bytes).map_err(lost)?;
        Ok(bytes.len() as u64)
    }

    fn stat(&self, key: &Key) -> Result<Option<ObjectMeta>> {
        self.up()?;
        let now = self.now();
        Ok(self.objects.lock().unwrap().get(key).map(|b| meta(key, b, now)))
    }

    fn list(&self, prefix: &str) -> Result<Vec<ObjectMeta>> {
        self.up()?;
        let now = self.now();
        if !prefix.is_empty() {
            Key::new(prefix)?;
        }
        let inside = |k: &Key| {
            prefix.is_empty()
                || k.as_str().strip_prefix(prefix).is_some_and(|rest| rest.starts_with('/'))
        };
        let objects = self.objects.lock().unwrap();
        Ok(objects.iter().filter(|(k, _)| inside(k)).map(|(k, b)| meta(k, b, now)).collect())
    }

    fn delete(&self, key: &Key) -> Result<()> {
        self.objects.lock().unwrap().remove(key);
        Ok(())
    }

    fn rename(&self, from: &Key, to: &Key) -> Result<()> {
        let mut objects = self.objects.lock().unwrap();
        let bytes = objects.remove(from).ok_or_else(|| Error::NotFound(from.to_string()))?;
        objects.insert(to.clone(), bytes);
        Ok(())
    }

    fn probe(&self) -> Result<Probe> {
        self.up()?;
        Ok(Probe {
            capabilities: Capabilities { atomic_replace: true, server_side_move: true },
            server_time: Some(self.now()),
        })
    }
}

fn meta(key: &Key, bytes: &[u8], now: OffsetDateTime) -> ObjectMeta {
    ObjectMeta { key: key.clone(), size: bytes.len() as u64, modified: Some(now) }
}

pub fn read(b: &dyn StorageBackend, k: &str) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let n = b.get(&key(k), &mut out)?;
    assert_eq!(n, out.len() as u64);
    Ok(out)
}

fn names(b: &dyn StorageBackend, prefix: &str) -> Vec<String> {
    b.list(prefix).unwrap().into_iter().map(|m| m.key.to_string()).collect()
}

/// What every backend must do. `b` must be empty.
pub fn conformance(b: &dyn StorageBackend) {
    let put = |k: &str, v: &[u8]| b.put(&key(k), Body::Bytes(v)).unwrap();
    let missing = |r: Result<Vec<u8>>| assert!(matches!(r, Err(Error::NotFound(_))), "{r:?}");

    // Nothing there.
    assert_eq!(names(b, ""), [""; 0]);
    assert_eq!(names(b, "heads/a"), [""; 0]);
    assert_eq!(b.stat(&key("heads/a/d.json")).unwrap(), None);
    missing(read(b, "heads/a/d.json"));
    b.delete(&key("heads/a/d.json")).unwrap();
    assert!(matches!(b.rename(&key("x"), &key("y")), Err(Error::NotFound(_))));

    // Put, get, stat; binary and empty content; files.
    let binary: Vec<u8> = (0..=255).cycle().take(300_000).collect();
    put("blobs/ab/abcd.zst", &binary);
    put("heads/a/d.json", b"one");
    put("heads/ab/d.json", b"");
    put("STORE.json", b"{}");
    assert_eq!(read(b, "blobs/ab/abcd.zst").unwrap(), binary);
    assert_eq!(read(b, "heads/ab/d.json").unwrap(), b"");
    let m = b.stat(&key("blobs/ab/abcd.zst")).unwrap().unwrap();
    assert_eq!((m.key.as_str(), m.size), ("blobs/ab/abcd.zst", 300_000));
    assert_eq!(b.stat(&key("heads/ab/d.json")).unwrap().unwrap().size, 0);
    assert_eq!(b.stat(&key("heads/a")).unwrap(), None, "folders are not objects");
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("f");
    std::fs::write(&file, &binary).unwrap();
    b.put(&key("blobs/cd/cdef.zst"), Body::File(&file)).unwrap();
    assert_eq!(read(b, "blobs/cd/cdef.zst").unwrap(), binary);
    assert!(b.put(&key("blobs/no"), Body::File(&dir.path().join("none"))).is_err());

    // Overwriting: same content, same size, other size.
    for v in [&b"one"[..], b"two", b"longer", b"s"] {
        put("heads/a/d.json", v);
        assert_eq!(read(b, "heads/a/d.json").unwrap(), v);
    }

    // Listing is by folder, recursive and sorted.
    assert_eq!(names(b, "heads/a"), ["heads/a/d.json"]);
    assert_eq!(names(b, "heads"), ["heads/a/d.json", "heads/ab/d.json"]);
    assert_eq!(names(b, "none"), [""; 0]);
    let all = [
        "STORE.json",
        "blobs/ab/abcd.zst",
        "blobs/cd/cdef.zst",
        "heads/a/d.json",
        "heads/ab/d.json",
    ];
    assert_eq!(names(b, ""), all);
    assert!(b.list("../x").is_err());

    // Rename, into a new folder and over something.
    b.rename(&key("heads/a/d.json"), &key("new/deep/d.json")).unwrap();
    assert_eq!(read(b, "new/deep/d.json").unwrap(), b"s");
    missing(read(b, "heads/a/d.json"));
    put("x", b"old");
    b.rename(&key("new/deep/d.json"), &key("x")).unwrap();
    assert_eq!(read(b, "x").unwrap(), b"s");
    b.rename(&key("x"), &key("x")).unwrap();
    assert_eq!(read(b, "x").unwrap(), b"s");

    // Delete, twice.
    b.delete(&key("x")).unwrap();
    b.delete(&key("x")).unwrap();
    assert_eq!(b.stat(&key("x")).unwrap(), None);

    // Probing leaves nothing behind.
    let before = names(b, "");
    assert!(b.probe().unwrap().server_time.is_some());
    assert_eq!(names(b, ""), before);
}
