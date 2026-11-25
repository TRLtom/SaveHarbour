//! `saveharbour doctor`. Reads, and probes store and backend; otherwise changes
//! nothing, and does not need the engine's lock.

use crate::app::App;
use crate::backend::{name, place, probe};
use crate::commands::Output;
use anyhow::Result;
use saveharbour_core::Error;
use saveharbour_core::backend::{LocalBackend, StorageBackend as _};
use saveharbour_core::config::BackendKind;
use saveharbour_core::credentials::Source;
use saveharbour_core::engine::{LockState, SNAPSHOT_FLOOR, lock_states};
use saveharbour_core::fsx::Fsx;
use saveharbour_core::platform::{RealSystem, System as _};
use saveharbour_core::skew::Skew;
use serde::Serialize;
use serde_json::json;
use std::fmt::Write as _;
use time::format_description::well_known::Rfc3339;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Ok,
    Skip,
    Warn,
    Fail,
}

#[derive(Debug, Serialize)]
struct Check {
    name: &'static str,
    status: Status,
    /// [`Error::kind`].
    kind: Option<&'static str>,
    detail: String,
}

#[derive(Default)]
struct Report(Vec<Check>);

impl Report {
    fn add(&mut self, name: &'static str, status: Status, detail: impl Into<String>) {
        self.0.push(Check { name, status, kind: None, detail: detail.into() });
    }

    fn fail(&mut self, name: &'static str, e: &Error) {
        let (kind, detail) = (Some(e.kind()), e.to_string());
        self.0.push(Check { name, status: Status::Fail, kind, detail });
    }

    fn count(&self, s: Status) -> usize {
        self.0.iter().filter(|c| c.status == s).count()
    }
}

/// Run all checks. `broken` is why the configuration could not be read.
pub fn doctor(app: &App, broken: Option<Error>) -> Result<Output> {
    let mut r = Report::default();
    let config_ok = broken.is_none();
    match &broken {
        Some(e) => r.fail("config", e),
        None if app.config_path.exists() => {
            r.add("config", Status::Ok, app.config_path.display().to_string());
        }
        None => r.add("config", Status::Ok, "not there; defaults are used"),
    }
    if config_ok {
        store(app, &mut r);
    } else {
        // It may name another store.
        for name in ["store", "disk"] {
            r.add(name, Status::Skip, "needs a readable config");
        }
    }
    locks(app, &mut r);
    remote(app, config_ok, &mut r);
    last_sync(app, &mut r);

    let mut text = String::new();
    for c in &r.0 {
        let status = match c.status {
            Status::Ok => "ok",
            Status::Skip => "skip",
            Status::Warn => "WARN",
            Status::Fail => "FAIL",
        };
        writeln!(text, "{status:<4}  {:<11}  {}", c.name, c.detail)?;
    }
    let (failed, warned) = (r.count(Status::Fail), r.count(Status::Warn));
    writeln!(text, "{failed} failed, {warned} warnings")?;
    let mut out = Output::ok(text, json!({ "ok": failed == 0, "checks": r.0 }))?;
    out.code = u8::from(failed > 0);
    Ok(out)
}

fn store(app: &App, r: &mut Report) {
    let dir = &app.store_dir;
    if dir.join("STORE.json").is_file() {
        // Writes a file and removes it.
        match LocalBackend::new(dir, Fsx::default()).probe() {
            Ok(_) => r.add("store", Status::Ok, format!("{} is writable", dir.display())),
            Err(e) => r.fail("store", &e),
        }
    } else if dir.exists() {
        let what = "has no store in it; is its disk mounted?";
        r.add("store", Status::Warn, format!("{} {what}", dir.display()));
    } else {
        let what = "does not exist yet; the first snapshot creates it";
        r.add("store", Status::Warn, format!("{} {what}", dir.display()));
    }
    match RealSystem.free_space(dir) {
        Ok(free) => {
            let detail = format!("{} MB free", free / 1_000_000);
            if free >= SNAPSHOT_FLOOR {
                r.add("disk", Status::Ok, detail);
            } else {
                let path = dir.clone();
                r.fail("disk", &Error::DiskSpace { path, need: SNAPSHOT_FLOOR, have: free });
            }
        }
        Err(source) => r.fail("disk", &Error::Io { path: dir.clone(), source }),
    }
}

fn holder(pid: Option<u32>, program: Option<&str>) -> String {
    match (pid, program) {
        (Some(pid), Some(p)) => format!("held by {} (process {pid})", crate::devices::plain(p)),
        (Some(pid), None) => format!("held by process {pid}"),
        (None, _) => "held by another process".into(),
    }
}

fn locks(app: &App, r: &mut Report) {
    match lock_states(&app.state_dir) {
        Err(e) => r.fail("lock", &e),
        Ok((engine, watch)) => {
            match engine {
                LockState::Free => r.add("lock", Status::Ok, "free"),
                LockState::Held { pid, program } => {
                    let who = holder(pid, program.as_deref());
                    r.add("lock", Status::Warn, format!("{who}; other commands have to wait"));
                }
            }
            match watch {
                LockState::Free => r.add("watch", Status::Ok, "not running"),
                LockState::Held { pid, program } => {
                    let who = holder(pid, program.as_deref());
                    r.add("watch", Status::Ok, format!("running, {who}"));
                }
            }
        }
    }
}

fn remote(app: &App, config_ok: bool, r: &mut Report) {
    const REST: [&str; 5] = ["backend", "keyring", "credentials", "rclone", "connection"];
    if !config_ok {
        REST.iter().for_each(|n| r.add(n, Status::Skip, "needs a readable config"));
        return;
    }
    let b = app.config.backend.clone().unwrap_or_default();
    if b.kind == BackendKind::Local {
        r.add("backend", Status::Ok, "local: no sync");
        REST[1..].iter().for_each(|n| r.add(n, Status::Skip, "only needed for sync"));
        return;
    }
    let valid = b.validate();
    match &valid {
        Ok(()) => r.add("backend", Status::Ok, name(b.kind)),
        Err(e) => r.fail("backend", e),
    }
    let credentials = app.credentials();
    match credentials.check_keyring() {
        Ok(()) => r.add("keyring", Status::Ok, "available"),
        Err(e) => r.add("keyring", Status::Warn, format!("cannot be used: {}", e.0)),
    }
    let found = match (&valid, b.credential_ref.as_deref()) {
        (Ok(()), Some(name)) => match credentials.resolve(name) {
            Ok((c, _)) if c.kind() != b.kind => {
                r.fail("credentials", &Error::Invalid("for another kind of backend".into()));
                false
            }
            Ok((_, source)) => {
                let status = if source == Source::Fallback { Status::Warn } else { Status::Ok };
                r.add("credentials", status, place(source));
                true
            }
            Err(e) => {
                r.fail("credentials", &e);
                false
            }
        },
        _ => {
            r.add("credentials", Status::Skip, "needs a valid backend");
            false
        }
    };
    let rclone = match app.rclone() {
        Ok((bin, version)) => {
            r.add("rclone", Status::Ok, format!("{version} ({})", bin.display()));
            true
        }
        Err(e) => {
            r.fail("rclone", &e);
            false
        }
    };
    if !found || !rclone {
        r.add("connection", Status::Skip, "needs credentials and rclone");
        return;
    }
    let done = app.remote().and_then(|remote| match remote {
        Some(remote) => probe(remote.backend()),
        None => Err(Error::BackendUnavailable("none".into())),
    });
    match done {
        Ok((_, None)) => r.add("connection", Status::Ok, "reachable; does not tell the time"),
        Ok((_, Some(ms))) => {
            let off = Skew::from(vec![ms]).warning_ms().is_some();
            let status = if off { Status::Warn } else { Status::Ok };
            r.add("connection", status, format!("reachable; clock skew {ms:+} ms"));
        }
        Err(e) => r.fail("connection", &e),
    }
}

fn last_sync(app: &App, r: &mut Report) {
    let last = match app.last_sync() {
        Ok(Some(l)) => l,
        Ok(None) => return r.add("last sync", Status::Skip, "none by this program"),
        Err(e) => return r.fail("last sync", &e),
    };
    let at = last.at.format(&Rfc3339).unwrap_or_default();
    // Read from a file, so not necessarily one of ours.
    let clean = |k: &str| crate::devices::plain(k);
    let mut problems: Vec<_> = last.error.iter().map(|k| clean(k)).collect();
    problems.extend(last.games.iter().map(|(g, k)| format!("{}: {}", clean(g), clean(k))));
    match problems.is_empty() {
        true => r.add("last sync", Status::Ok, format!("{at}: no errors")),
        false => r.add("last sync", Status::Warn, format!("{at}: {}", problems.join(", "))),
    }
}
