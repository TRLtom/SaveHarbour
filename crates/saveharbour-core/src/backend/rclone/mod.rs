//! WebDAV and S3 through an rclone sidecar (§9).
//!
//! rclone is found, never shipped or downloaded. It gets its configuration from
//! its environment alone, listens on localhost only, and has to be asked with a
//! user and password made up for that one process.

mod classify;
mod env;
mod rc;
mod sidecar;

pub use rc::Endpoint;

use super::{
    Body, Capabilities, Key, ObjectMeta, Probe, REMOTE_TMP_PREFIX, StorageBackend, check_prefix,
};
use crate::config::{BackendConfig, BackendKind};
use crate::credentials::Credentials;
use crate::error::{Error, Result};
use crate::model::new_ulid;
use classify::{Scrubber, classify};
use env::REMOTE;
use rc::RcError;
use serde::Deserialize;
use serde_json::{Value, json};
use sidecar::{Attached, Process, Supervisor};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;
use time::OffsetDateTime;

/// Listing, stat, delete, move.
const CONTROL_TIMEOUT: Duration = Duration::from_secs(300);
/// Uploads and downloads. rclone itself gives up on a stalled connection.
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(6 * 3600);

/// A backend behind rclone.
///
/// Guarantees:
/// - **WebDAV:** an upload goes to `.tmp-<ulid>` in the target folder, its size
///   is checked, then it is moved into place. Objects are never partial. When
///   *replacing*, rclone deletes the old object before the move, so it can be
///   missing for a moment, and stays missing if the connection breaks exactly
///   then. Only heads are ever replaced, and only by their own device, which
///   then writes it again.
/// - **S3:** one PUT per object (one completed multipart upload for byte bodies
///   above 16 MiB), which is atomic, also when replacing. `rename` is copy and
///   delete.
/// - Neither says whether a missing folder, share or bucket is "empty" or a
///   mistake; `probe` writes, and so does.
pub struct RcloneBackend {
    supervisor: Supervisor,
    kind: BackendKind,
    /// Bucket and prefix.
    root: String,
    scrubber: Scrubber,
}

impl RcloneBackend {
    /// Backend for a configuration. rclone is started by the first operation.
    pub fn new(config: &BackendConfig, credentials: Credentials) -> Result<Self> {
        Self::build(config, credentials, |env, scrubber| {
            Supervisor::new(Box::new(Process::new(env, scrubber)))
        })
    }

    /// Like [`Self::new`], on an rclone that runs already and has been given the
    /// remote by its environment. It is neither restarted nor stopped.
    pub fn attach(
        config: &BackendConfig,
        credentials: Credentials,
        endpoint: Endpoint,
    ) -> Result<Self> {
        Self::build(config, credentials, |_, _| Supervisor::new(Box::new(Attached::new(endpoint))))
    }

    /// Stop rclone for good. Operations in progress fail, and so do later ones.
    pub fn stop(&self) {
        self.supervisor.stop();
    }

    fn build(
        config: &BackendConfig,
        credentials: Credentials,
        supervisor: impl FnOnce(env::RemoteEnv, Scrubber) -> Supervisor,
    ) -> Result<Self> {
        config.validate()?;
        if config.kind == BackendKind::Local || credentials.kind() != config.kind {
            return Err(Error::Invalid("credentials are for another kind of backend".into()));
        }
        let prefix = config.prefix.as_deref().unwrap_or_default().trim_matches('/');
        let parts = [config.bucket.as_deref().unwrap_or_default(), prefix];
        let parts = if config.kind == BackendKind::S3 { &parts[..] } else { &parts[1..] };
        let root = parts.iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join("/");
        let env = env::RemoteEnv::new(config, &credentials);
        let scrubber = Scrubber::new(&credentials);
        let supervisor = supervisor(env, scrubber.clone());
        Ok(Self { supervisor, kind: config.kind, root, scrubber })
    }

    fn fs(&self) -> String {
        format!("{REMOTE}:{}", self.root)
    }

    fn run<T>(&self, op: impl FnOnce(&Endpoint) -> std::result::Result<T, RcError>) -> Result<T> {
        let endpoint = self.supervisor.endpoint()?;
        match op(&endpoint) {
            Ok(v) => {
                self.supervisor.note_answer();
                Ok(v)
            }
            Err(e) => {
                match &e {
                    RcError::Transport(_) => self.supervisor.note_silence(),
                    RcError::Status { .. } => self.supervisor.note_answer(),
                    RcError::Sink(_) => {}
                }
                Err(classify(e, &self.scrubber))
            }
        }
    }

    fn call(&self, path: &str, params: &Value) -> Result<Value> {
        self.run(|e| e.call(path, params, CONTROL_TIMEOUT))
    }

    fn upload(&self, fs: &str, path: &str, body: Body<'_>) -> Result<()> {
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
        match body {
            Body::Bytes(bytes) => {
                self.run(|e| e.upload(fs, dir, name, bytes, TRANSFER_TIMEOUT)).map(drop)
            }
            Body::File(file) => {
                let bad = || Error::Invalid(format!("cannot upload {}", file.display()));
                let full = std::path::absolute(file).map_err(|_| bad())?;
                let dir = full.parent().and_then(|p| p.to_str()).ok_or_else(bad)?;
                let name = full.file_name().and_then(|n| n.to_str()).ok_or_else(bad)?;
                // A vanished file must not look like a missing remote object.
                body.size()?;
                let params = json!({
                    "srcFs": dir, "srcRemote": name, "dstFs": fs, "dstRemote": path,
                });
                self.run(|e| e.call("operations/copyfile", &params, TRANSFER_TIMEOUT)).map(drop)
            }
        }
    }

    fn move_file(&self, from: &str, to: &str) -> Result<()> {
        let fs = self.fs();
        let params = json!({ "srcFs": fs, "srcRemote": from, "dstFs": fs, "dstRemote": to });
        self.run(|e| e.call("operations/movefile", &params, TRANSFER_TIMEOUT)).map(drop)
    }

    fn delete_path(&self, fs: &str, path: &str) -> Result<()> {
        match self.call("operations/deletefile", &json!({ "fs": fs, "remote": path })) {
            Ok(_) | Err(Error::NotFound(_)) => Ok(()),
            Err(e) => Err(e),
        }
    }

    fn stat_path(&self, fs: &str, path: &str) -> Result<Option<Item>> {
        let opt = json!({ "filesOnly": true, "noMimeType": true });
        let params = json!({ "fs": fs, "remote": path, "opt": opt });
        let mut reply = match self.call("operations/stat", &params) {
            Err(Error::NotFound(_)) => return Ok(None),
            r => r?,
        };
        // `null` says "no such object"; a reply without it says nothing.
        let item = reply.get_mut("item").map(Value::take).ok_or_else(|| unexpected("stat"))?;
        let item: Option<Item> = serde_json::from_value(item).map_err(|_| unexpected("stat"))?;
        Ok(item.filter(|i| !i.is_dir))
    }
}

impl StorageBackend for RcloneBackend {
    fn put(&self, key: &Key, body: Body<'_>) -> Result<()> {
        let fs = self.fs();
        if self.kind == BackendKind::S3 {
            return self.upload(&fs, key.as_str(), body);
        }
        let (dir, _) = key.split();
        let name = format!("{REMOTE_TMP_PREFIX}{}", new_ulid());
        let tmp = if dir.is_empty() { name } else { format!("{dir}/{name}") };
        let done = self.upload(&fs, &tmp, body).and_then(|()| {
            let (want, got) = (body.size()?, self.stat_path(&fs, &tmp)?);
            if got.is_none_or(|i| i.size != want.try_into().unwrap_or(-1)) {
                let msg = format!("upload of {key} arrived incomplete");
                return Err(Error::Backend { status: None, msg });
            }
            self.move_file(&tmp, key.as_str())
        });
        if done.is_err() {
            // Best effort: a leftover is never listed.
            let _ = self.delete_path(&fs, &tmp);
        }
        done
    }

    fn get(&self, key: &Key, out: &mut dyn Write) -> Result<u64> {
        self.run(|e| e.get(&self.fs(), key.as_str(), out, TRANSFER_TIMEOUT))
    }

    fn stat(&self, key: &Key) -> Result<Option<ObjectMeta>> {
        match self.stat_path(&self.fs(), key.as_str())? {
            None => Ok(None),
            Some(i) => i.meta(key.clone()).map(Some),
        }
    }

    fn list(&self, prefix: &str) -> Result<Vec<ObjectMeta>> {
        check_prefix(prefix)?;
        let opt = json!({ "recurse": true, "filesOnly": true, "noMimeType": true });
        let params = json!({ "fs": self.fs(), "remote": prefix, "opt": opt });
        let mut reply = match self.call("operations/list", &params) {
            Err(Error::NotFound(_)) => return Ok(Vec::new()),
            r => r?,
        };
        // Go encodes an empty list as null.
        let list = reply.get_mut("list").map(Value::take).ok_or_else(|| unexpected("list"))?;
        let list: Option<Vec<Item>> =
            serde_json::from_value(list).map_err(|_| unexpected("list"))?;
        let mut out = Vec::new();
        for item in list.unwrap_or_default().into_iter().filter(|i| !i.is_dir) {
            if let Ok(key) = Key::new(item.path.clone()) {
                out.push(item.meta(key)?);
            }
        }
        out.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(out)
    }

    fn delete(&self, key: &Key) -> Result<()> {
        self.delete_path(&self.fs(), key.as_str())
    }

    fn rename(&self, from: &Key, to: &Key) -> Result<()> {
        if self.stat(from)?.is_none() {
            return Err(Error::NotFound(format!("object {from}")));
        }
        // rclone takes a move onto itself for an error.
        if from == to { Ok(()) } else { self.move_file(from.as_str(), to.as_str()) }
    }

    fn probe(&self) -> Result<Probe> {
        // With a Nextcloud vendor, rclone makes the server adopt the client's
        // time, which would hide any skew. Plain WebDAV does not.
        let fs = match self.kind {
            BackendKind::S3 => self.fs(),
            _ => format!("{REMOTE},vendor=other:{}", self.root),
        };
        let path = format!("{REMOTE_TMP_PREFIX}{}", new_ulid());
        self.upload(&fs, &path, Body::Bytes(b"probe"))?;
        let item = self.stat_path(&fs, &path);
        self.delete_path(&fs, &path)?;
        let item = item?.ok_or_else(|| unexpected("probe"))?;
        let s3 = self.kind == BackendKind::S3;
        Ok(Probe {
            capabilities: Capabilities { atomic_replace: s3, server_side_move: !s3 },
            server_time: item.modified(),
        })
    }
}

fn unexpected(op: &str) -> Error {
    Error::Backend { status: None, msg: format!("unexpected reply from rclone ({op})") }
}

/// The parts of rclone's `lsjson` item that matter.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Item {
    path: String,
    size: i64,
    #[serde(default)]
    mod_time: String,
    #[serde(default)]
    is_dir: bool,
}

impl Item {
    fn modified(&self) -> Option<OffsetDateTime> {
        let t =
            OffsetDateTime::parse(&self.mod_time, &time::format_description::well_known::Rfc3339);
        // Go's zero time stands for "unknown".
        t.ok().filter(|t| t.year() > 1970)
    }

    fn meta(&self, key: Key) -> Result<ObjectMeta> {
        let size = u64::try_from(self.size).map_err(|_| unexpected("size"))?;
        Ok(ObjectMeta { key, size, modified: self.modified() })
    }
}

/// `RCLONE_BIN`, else the first `rclone` on `PATH`.
pub fn find() -> Result<PathBuf> {
    env::find(|name| std::env::var_os(name))
}

/// Version of this rclone, as it says itself, e.g. `v1.68.2`.
pub fn version(bin: &Path) -> Result<String> {
    sidecar::version(bin)
}
