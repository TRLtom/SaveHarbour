//! The copy of the store on a backend.

use crate::backend::{Body, Failure, Key, StorageBackend, Upload};
use crate::error::{Error, Result};
use crate::model::{Head, Snapshot, valid_id};
use crate::store::{DeviceFile, FORMAT, Store};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::json;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{self, Write};

/// Largest manifest or head accepted.
const MAX_JSON: usize = 16 << 20;

pub(super) struct Remote<'a> {
    backend: &'a dyn StorageBackend,
    /// Set by the first call in which the backend itself failed.
    pub failed: RefCell<Option<(Failure, &'static str)>>,
}

/// Which devices have a head, per game.
pub(super) type Heads = BTreeMap<String, Vec<String>>;

impl<'a> Remote<'a> {
    pub fn new(backend: &'a dyn StorageBackend) -> Self {
        Self { backend, failed: RefCell::default() }
    }

    fn note<T>(&self, r: Result<T>) -> Result<T> {
        if let Err(e) = &r
            && !matches!(e, Error::NotFound(_) | Error::Integrity(_) | Error::Invalid(_))
        {
            self.failed.borrow_mut().get_or_insert((Failure::from(e), e.kind()));
        }
        r
    }

    /// Refuse a backend with a newer layout; mark a new one.
    pub fn check_format(&self, created_at: &str, may_write: bool) -> Result<()> {
        let key = Key::new("STORE.json")?;
        match self.json::<serde_json::Value>(&key)? {
            Some(v) if v["format"] == FORMAT => Ok(()),
            Some(v) => {
                Err(Error::Invalid(format!("store format {} is not supported", v["format"])))
            }
            None if !may_write => Ok(()),
            None => {
                let by = format!("saveharbour {}", env!("CARGO_PKG_VERSION"));
                let file = json!({"format": FORMAT, "created_by": by, "created_at": created_at});
                self.put_json(&key, &file)
            }
        }
    }

    pub fn probe(&self) -> Result<Option<time::OffsetDateTime>> {
        self.note(self.backend.probe()).map(|p| p.server_time)
    }

    pub fn put_device(&self, id: &str, file: &DeviceFile) -> Result<()> {
        self.put_json(&device_key(id)?, file)
    }

    /// A device file; `None` if there is none that can be used.
    pub fn device(&self, id: &str) -> Result<Option<DeviceFile>> {
        unusable_is_none(device_key(id).and_then(|k| self.json(&k)))
    }

    /// Ids of all devices.
    pub fn devices(&self) -> Result<Vec<String>> {
        let all = self.note(self.backend.list("devices"))?;
        let id = |k: &Key| {
            let name = k.as_str().strip_prefix("devices/")?.strip_suffix(".json")?;
            valid_id(name).then(|| name.to_owned())
        };
        Ok(all.iter().filter_map(|m| id(&m.key)).collect())
    }

    pub fn heads(&self) -> Result<Heads> {
        let mut out = Heads::new();
        for m in self.note(self.backend.list("devices"))? {
            let parts: Vec<_> = m.key.as_str().split('/').collect();
            if let ["devices", device, "games", game, "head.json"] = parts[..]
                && valid_id(device)
                && valid_id(game)
            {
                out.entry(game.to_owned()).or_default().push(device.to_owned());
            }
        }
        Ok(out)
    }

    pub fn head(&self, device: &str, game: &str) -> Result<Option<Head>> {
        self.json(&head_key(device, game)?)
    }

    pub fn snapshot(&self, game: &str, id: &str) -> Result<Option<Snapshot>> {
        let snap: Option<Snapshot> = self.json(&snapshot_key(game, id)?)?;
        snap.map(|s| s.validate(game, id).map(|()| s)).transpose()
    }

    /// Whether the backend has a snapshot. Its content was there first.
    pub fn has_snapshot(&self, game: &str, id: &str) -> Result<bool> {
        self.note(self.backend.stat(&snapshot_key(game, id)?)).map(|m| m.is_some())
    }

    /// Bring a snapshot into the local store, content first, all verified.
    pub fn download(&self, store: &Store, snap: &Snapshot) -> Result<()> {
        for f in &snap.files {
            let key = blob_key(&f.hash.hex())?;
            self.note(store.import_blob(&f.hash, f.size, |w| self.backend.get(&key, w).map(drop)))?;
        }
        store.import(snap)
    }

    /// Upload snapshots, parents first, then point the head at the last one.
    pub fn upload(&self, store: &Store, snaps: &[Snapshot], game: &str, head: &Head) -> Result<()> {
        let mut blobs = BTreeMap::new();
        for f in snaps.iter().flat_map(|s| &s.files) {
            blobs.insert(f.hash, f.size);
        }
        let mut objects = Vec::new();
        for (hash, size) in blobs {
            let key = blob_key(&hash.hex())?;
            if self.note(self.backend.stat(&key))?.is_none() {
                // It can never be replaced (S8), so it had better be good.
                store.check_blob(&hash, Some(size))?;
                objects.push((key, store.blob_path(&hash)));
            }
        }
        let manifests = snaps
            .iter()
            .map(|s| Ok((snapshot_key(game, &s.id)?, to_json(s)?)))
            .collect::<Result<Vec<_>>>()?;
        let head = to_json(head)?;
        let blobs = objects.iter().map(|(k, p)| (k.clone(), Body::File(p)));
        let manifests = manifests.iter().map(|(k, b)| (k.clone(), Body::Bytes(b)));
        let upload = Upload {
            objects: blobs.chain(manifests).collect(),
            head: (head_key(store.device_id(), game)?, Body::Bytes(&head)),
        };
        self.note(upload.run(self.backend)).map(drop)
    }

    fn put_json(&self, key: &Key, value: &impl Serialize) -> Result<()> {
        let bytes = to_json(value)?;
        self.note(self.backend.put(key, Body::Bytes(&bytes)))
    }

    fn json<T: DeserializeOwned>(&self, key: &Key) -> Result<Option<T>> {
        let mut out = Capped::default();
        let got = self.backend.get(key, &mut out);
        if out.over {
            return Err(Error::Integrity(format!("{key} is too large")));
        }
        match self.note(got) {
            Ok(_) => serde_json::from_slice(&out.bytes)
                .map(Some)
                .map_err(|e| Error::Integrity(format!("{key}: {e}"))),
            Err(Error::NotFound(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

/// An object that is not what it should be counts as missing.
pub(super) fn unusable_is_none<T>(r: Result<Option<T>>) -> Result<Option<T>> {
    match r {
        Err(Error::Integrity(_) | Error::Invalid(_)) => Ok(None),
        r => r,
    }
}

#[derive(Default)]
struct Capped {
    bytes: Vec<u8>,
    over: bool,
}

impl Write for Capped {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.bytes.len() + buf.len() > MAX_JSON {
            self.over = true;
            return Err(io::Error::other("too large"));
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn to_json(value: &impl Serialize) -> Result<Vec<u8>> {
    serde_json::to_vec_pretty(value).map_err(|e| Error::parse("json", e))
}

fn id(s: &str) -> Result<&str> {
    if valid_id(s) { Ok(s) } else { Err(Error::Invalid(format!("id {s:?}"))) }
}

fn device_key(device: &str) -> Result<Key> {
    Key::new(format!("devices/{}.json", id(device)?))
}

fn head_key(device: &str, game: &str) -> Result<Key> {
    Key::new(format!("devices/{}/games/{}/head.json", id(device)?, id(game)?))
}

fn snapshot_key(game: &str, snapshot: &str) -> Result<Key> {
    Key::new(format!("snapshots/{}/{}.json", id(game)?, id(snapshot)?))
}

fn blob_key(hex: &str) -> Result<Key> {
    Key::new(format!("blobs/{}/{hex}.zst", &hex[..2]))
}
