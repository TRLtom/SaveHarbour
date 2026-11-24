//! `saveharbour watch`: signals, sleeping and output around the core daemon.

use crate::app::App;
use anyhow::{Context, Result};
use saveharbour_core::watch::{Catalog, Daemon, EngineTaker, Event, Listing, SCHEMA, Wanted};
use saveharbour_core::{Error, Result as CoreResult};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::ffi::OsString;
use std::io::Write;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Instant;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// One line of the stream (`docs/events.md`).
#[derive(Serialize)]
struct Line<T> {
    v: u32,
    time: String,
    #[serde(flatten)]
    event: T,
}

fn line(event: impl Serialize) -> String {
    let time = OffsetDateTime::now_utc().format(&Rfc3339).unwrap_or_default();
    serde_json::to_string(&Line { v: SCHEMA, time, event }).unwrap_or_default()
}

/// The last line when the daemon cannot run at all.
pub fn fatal(e: &anyhow::Error, code: u8) -> String {
    let kind = e.downcast_ref::<Error>().map_or("other", Error::kind);
    line(serde_json::json!({
        "event": "fatal", "kind": kind, "code": code, "message": format!("{e:#}"),
    }))
}

struct Out {
    json: bool,
    closed: bool,
}

impl Out {
    fn emit(&mut self, e: &Event) {
        let text = match (self.json, e) {
            (true, e) => line(e),
            (false, Event::Heartbeat { .. }) => return,
            (false, e) => e.to_string(),
        };
        // Whoever started us is gone if nobody reads; never panic over it.
        let mut out = std::io::stdout().lock();
        self.closed |= writeln!(out, "{text}").and_then(|()| out.flush()).is_err();
    }
}

/// What the hidden `discover` command prints.
#[derive(Serialize, Deserialize)]
pub struct Found {
    /// Games.
    pub listing: Listing,
    /// Manifest used.
    pub manifest_rev: Option<String>,
}

/// Looks for games in a short-lived child: parsing the whole manifest takes
/// hundreds of megabytes, which the daemon would never give back (FR-20).
struct ChildCatalog {
    args: Vec<OsString>,
    manifest_rev: Rc<RefCell<Option<String>>>,
}

impl Catalog for ChildCatalog {
    fn discover(&mut self) -> CoreResult<Listing> {
        let failed = |e: &dyn std::fmt::Display| Error::Invalid(format!("looking for games: {e}"));
        // Still names this program after an update has replaced the file.
        let exe = match cfg!(target_os = "linux") {
            true => "/proc/self/exe".into(),
            false => std::env::current_exe().map_err(|e| failed(&e))?,
        };
        let out = Command::new(exe)
            .args(&self.args)
            .args(["--json", "discover"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map_err(|e| failed(&e))?;
        if !out.status.success() {
            // `{"error":{"message":…}}`
            let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
            let why = v["error"]["message"].as_str().map(str::to_owned);
            return Err(failed(&why.unwrap_or_else(|| out.status.to_string())));
        }
        let found: Found = serde_json::from_slice(&out.stdout).map_err(|e| failed(&e))?;
        *self.manifest_rev.borrow_mut() = found.manifest_rev;
        Ok(found.listing)
    }
}

/// The first signal asks for an orderly end, the second one ends at once (which
/// the store survives like any crash).
fn signals() -> Result<Receiver<()>> {
    let (tx, rx) = channel();
    let asked = AtomicBool::new(false);
    ctrlc::set_handler(move || {
        if asked.swap(true, Ordering::SeqCst) {
            std::process::exit(130);
        }
        let _ = tx.send(());
    })
    .context("signal handler")?;
    Ok(rx)
}

/// Run until told to stop.
pub fn watch(app: App, games: Vec<String>, json: bool) -> Result<()> {
    // One daemon per machine, and the store lock stays free for the plugin's
    // snapshot, restore and list calls.
    let _instance = app.instance_lock()?;
    let stop = signals()?;
    let (detector, timing) = (app.detector(false), app.timing());
    let manifest_rev = Rc::new(RefCell::new(None));
    let catalog = ChildCatalog { args: app.forwarded_args(), manifest_rev: manifest_rev.clone() };
    let mut taker =
        EngineTaker::new(move || app.engine(false), move || manifest_rev.borrow().clone());
    let mut notices = Vec::new();
    taker.start(&mut notices)?;

    let mut out = Out { json, closed: false };
    let version = env!("CARGO_PKG_VERSION").to_owned();
    out.emit(&Event::Ready { version, pid: std::process::id() });
    notices.iter().for_each(|e| out.emit(e));

    let mut daemon = Daemon::new(catalog, taker, detector, timing, Wanted(games));
    let start = Instant::now();
    let reason = loop {
        let delay = daemon.tick(start.elapsed(), &mut |e| out.emit(&e));
        if out.closed {
            break "output_closed";
        }
        match stop.recv_timeout(delay) {
            Err(RecvTimeoutError::Timeout) => {}
            Ok(()) | Err(RecvTimeoutError::Disconnected) => break "signal",
        }
    };
    daemon.shutdown(start.elapsed(), reason, &mut |e| out.emit(&e));
    Ok(())
}
