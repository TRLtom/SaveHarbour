//! `saveharbour sync`.

use crate::app::App;
use crate::backend::{interrupted, probe};
use crate::commands::{Output, recovered};
use anyhow::Result;
use saveharbour_core::Error;
use saveharbour_core::backend::{StorageBackend, Unreachable};
use saveharbour_core::engine::{LockState, lock_states};
use saveharbour_core::model::SaveSet;
use saveharbour_core::setup::LastSync;
use saveharbour_core::sync::{Action, GameState, GameStatus, SyncStatus, Syncer};
use saveharbour_core::watch::Listing;
use serde::Serialize;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

/// What became of a game.
#[derive(Debug, Serialize)]
struct Line {
    game: String,
    title: String,
    outcome: &'static str,
    reason: Option<String>,
    /// [`Error::kind`], if it failed or was skipped over an error.
    kind: Option<&'static str>,
    /// Snapshot of what was here before a pull.
    pre_restore: Option<String>,
    /// Snapshot of what lost a conflict.
    archived: Option<String>,
}

/// Sync once.
pub fn sync(app: &mut App, only: &[String], idle: bool) -> Result<Output> {
    let listing: Listing = app.discover()?.into();
    listing.warnings.iter().for_each(|w| eprintln!("warning: {w}"));
    let sets = select(&listing, only)?;
    let remote = match app.remote() {
        Ok(None) => {
            let m = "no remote backend is set up: saveharbour backend set";
            return Err(Error::Invalid(m.into()).into());
        }
        Ok(Some(r)) => Ok(r),
        Err(e @ (Error::Invalid(_) | Error::Parse { .. })) => return Err(e.into()),
        Err(e) => Err(e),
    };
    if matches!(lock_states(&app.state_dir), Ok((_, LockState::Held { .. }))) {
        eprintln!(
            "note: `watch` is running; games that exit during a long transfer are backed up by \
             the next sync or exit"
        );
    }
    // Asked without holding the engine: this can take a while. The local side of
    // a sync goes on without a backend (S10).
    let mut down = None;
    let mut unreachable = None;
    let failed = match &remote {
        Ok(r) => match probe(r.backend()) {
            // A full backend can still be read.
            Ok(_) | Err(Error::QuotaExceeded(_)) => None,
            Err(e) => Some(e),
        },
        Err(_) => None,
    };
    if app.interrupt.raised() {
        return interrupted();
    }
    let remote = match (remote, failed) {
        (Ok(r), None) => Some(r),
        (Ok(_), Some(e)) | (Err(e), _) => {
            down = Some(e.to_string());
            unreachable = Some(Unreachable::new(e));
            None
        }
    };
    let backend: &dyn StorageBackend = match (&remote, &unreachable) {
        (Some(r), _) => r.backend(),
        (None, Some(u)) => u,
        (None, None) => unreachable!("one of them is there"),
    };
    let engine = app.engine(idle)?;
    let recovered = recovered(&engine);
    let mut syncer = Syncer::new();
    // Jitter spreads retries, and this process does not retry.
    let status = syncer.sync(&engine, backend, &sets, 0.0)?;
    let mut lines = Vec::new();
    for g in &status.games {
        let empty = engine.store().head(&g.game)?.is_none();
        let installs = sets.iter().filter(|s| s.game_id == g.game).count();
        lines.push(describe(g, &status, empty, installs));
    }
    drop(engine);
    let stopped = app.interrupt.raised();
    if !stopped {
        record(app, &status, &lines);
    }
    if status.skew_warning {
        eprintln!("warning: this clock is off by more than five minutes");
    }

    let mut text = String::new();
    for l in &lines {
        write!(text, "{}: {}", l.game, l.outcome)?;
        if let Some(r) = &l.reason {
            write!(text, " ({r})")?;
        }
        text.push('\n');
    }
    if lines.is_empty() {
        writeln!(text, "no games found")?;
    }
    let mut error = status.last_error.map(|k| format!("backend: {}", down.as_deref().unwrap_or(k)));
    let code = if stopped {
        error = Some("interrupted".into());
        crate::remote::INTERRUPTED
    } else if let Some(kind) = status.last_error {
        kind_code(kind)
    } else {
        lines
            .iter()
            .filter(|l| l.outcome == "failed")
            .filter_map(|l| l.kind)
            .map(kind_code)
            .next()
            .unwrap_or(0)
    };
    if let Some(e) = &error {
        eprintln!("error: {e}");
    }
    let error = error.map(|message| json!({ "code": code, "message": message }));
    let json = json!({ "games": lines, "status": status, "recovered": recovered, "error": error });
    let mut out = Output::ok(text, json)?;
    out.code = code;
    Ok(out)
}

/// The games that were asked for, by id or title.
fn select(listing: &Listing, only: &[String]) -> Result<Vec<SaveSet>> {
    let mut sets = listing.to_sync();
    if only.is_empty() {
        return Ok(sets);
    }
    let means = |s: &SaveSet, w: &str| s.game_id == w || s.title.eq_ignore_ascii_case(w);
    let mut ids = BTreeSet::new();
    for want in only {
        let found = sets.iter().filter(|s| means(s, want)).map(|s| s.game_id.clone());
        let found: Vec<_> = found.collect();
        if found.is_empty() {
            // Says what is wrong, e.g. that it is excluded.
            listing.find(want, None)?;
        }
        ids.extend(found);
    }
    sets.retain(|s| ids.contains(&s.game_id));
    Ok(sets)
}

/// Exit code for what stopped a sync. Nothing here is the user's typing, so
/// never 2.
fn kind_code(kind: &str) -> u8 {
    match kind {
        "backend" | "backend_unavailable" => 20,
        "credentials_rejected" | "credentials_missing" => 21,
        "integrity" => 30,
        "disk_space" | "quota_exceeded" => 40,
        _ => 1,
    }
}

fn describe(g: &GameStatus, all: &SyncStatus, empty: bool, installs: usize) -> Line {
    let mut line = Line {
        game: g.game.clone(),
        title: g.title.clone(),
        outcome: "skipped",
        reason: None,
        kind: None,
        pre_restore: None,
        archived: None,
    };
    let waiting = || match all.last_error {
        Some(kind) => format!("backend: {kind}"),
        None => "not uploaded yet".into(),
    };
    let mut reason = Vec::new();
    match (g.state, &g.last_action) {
        (GameState::Running, _) => {
            reason.push("running, or not known not to be".into());
            line.kind = Some("game_running");
        }
        (GameState::NoSaves, _) => {
            reason.push("its saves are gone; not taken for a deletion".into())
        }
        (GameState::ConflictPending, _) => {
            line.outcome = "conflict-pending";
            reason.push(format!("see `saveharbour conflict show {}`", g.game));
        }
        (GameState::Error, _) => {
            line.kind = g.last_error;
            // The same as a game that runs: it passes by itself.
            let soft = g.last_error == Some("changed");
            line.outcome = if soft { "skipped" } else { "failed" };
            reason.push(match g.last_error {
                Some("changed") => "saves changed meanwhile".into(),
                Some("invalid") if installs > 1 => "several installs with saves".into(),
                Some("invalid") => {
                    "refused; are files excluded here that other devices sync?".into()
                }
                kind => kind.unwrap_or("other").to_owned(),
            });
        }
        (_, Some(action)) => {
            line.outcome = match action {
                Action::Pushed => "pushed",
                Action::Pulled { pre_restore } => {
                    line.pre_restore = Some(pre_restore.clone());
                    reason.push(format!("previous saves: {pre_restore}"));
                    "pulled"
                }
                Action::KeptLocal { archived } => {
                    line.archived = Some(archived.clone());
                    reason.push(format!("conflict: this device's is newer; archived {archived}"));
                    "pushed"
                }
                Action::KeptRemote { archived } => {
                    line.archived = Some(archived.clone());
                    reason.push(format!("conflict: the other's is newer; archived {archived}"));
                    "pulled"
                }
            };
            if g.state == GameState::Pending {
                reason.push(waiting());
            }
        }
        (GameState::InSync, None) if empty => reason.push("no saves".into()),
        (GameState::InSync, None) => line.outcome = "up-to-date",
        (GameState::Pending, None) => {
            line.kind = all.last_error;
            reason.push(format!("{} to upload; {}", g.pending_uploads, waiting()));
        }
        (GameState::Unknown, None) => {
            line.kind = all.last_error;
            reason.push(waiting());
        }
    }
    line.reason = Some(reason.join("; ")).filter(|r| !r.is_empty());
    line
}

/// For `doctor`.
fn record(app: &App, status: &SyncStatus, lines: &[Line]) {
    let failed = lines.iter().filter(|l| l.outcome == "failed");
    let games: BTreeMap<_, _> =
        failed.map(|l| (l.game.clone(), l.kind.unwrap_or("other").to_owned())).collect();
    let at = time::OffsetDateTime::now_utc();
    let last = LastSync { at, error: status.last_error.map(str::to_owned), games };
    if let Err(e) = app.record_sync(&last) {
        eprintln!("warning: {e}");
    }
}
