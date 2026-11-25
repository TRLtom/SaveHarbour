//! Command implementations: call the engine, shape the output.

use crate::app::App;
use crate::args::{Cli, Command, GameArgs, Override, Policy};
use anyhow::{Context, Result};
use saveharbour_core::Error;
use saveharbour_core::config::{GameOverride, new_custom_id};
use saveharbour_core::engine::Engine;
use saveharbour_core::fsx::Fsx;
use saveharbour_core::model::{Snapshot, Trigger};
use saveharbour_core::store::Retention;
use serde_json::{Value, json};
use std::fmt::Write;
use time::format_description::well_known::Rfc3339;

/// What to print, and the exit code.
pub struct Output {
    /// Human form.
    pub text: String,
    /// `--json` form.
    pub json: Value,
    /// Exit code.
    pub code: u8,
}

impl Output {
    /// Success.
    pub fn ok(text: impl Into<String>, json: Value) -> Result<Self> {
        Ok(Self { text: text.into().trim_end().to_owned(), json, code: 0 })
    }
}

/// Run one command.
pub fn run(mut args: Cli) -> Result<Output> {
    if matches!(args.command, Command::Doctor) {
        let (app, broken) = App::lenient(&mut args)?;
        return crate::doctor::doctor(&app, broken);
    }
    let mut app = App::new(&mut args)?;
    match args.command {
        Command::Scan { offline, refresh, all } => scan(&mut app, offline, refresh, all),
        Command::Snapshot { game, idle } => snapshot(&mut app, &game, idle.assume_not_running),
        Command::Watch { games } => {
            crate::watch::watch(app, games, args.json)?;
            Output::ok("", Value::Null)
        }
        Command::Discover => {
            let listing = app.discover()?.into();
            let found =
                saveharbour_core::watch::Found { listing, manifest_rev: app.manifest_rev() };
            Output::ok("", serde_json::to_value(found)?)
        }
        Command::List { game } => list(&app, game.as_deref()),
        Command::Restore { game, snapshot, dry_run, idle } => {
            restore(&mut app, &game, &snapshot, dry_run, idle.assume_not_running)
        }
        Command::Verify => verify(&app),
        Command::Gc { dry_run, retention } => gc(&app, dry_run, retention),
        Command::Override { action } => overrides(&mut app, action),
        Command::Backend { action } => crate::backend::backend(&mut app, action),
        Command::Sync { games, idle } => {
            crate::sync::sync(&mut app, &games, idle.assume_not_running)
        }
        Command::Conflict { action } => crate::conflict::conflict(&mut app, action),
        Command::Doctor => unreachable!("handled above"),
        Command::Devices { action } => crate::devices::devices(&app, action),
    }
}

/// Report what recovery did at start-up. Never silent.
pub fn recovered(engine: &Engine) -> Value {
    let mut out = Vec::new();
    for (game, r) in engine.recovered() {
        match r {
            Ok(r) => {
                eprintln!("note: {game}: interrupted restore recovered: {r:?}");
                out.push(json!({ "game": game, "result": r }));
            }
            Err(e) => {
                eprintln!("warning: {e}");
                out.push(json!({ "game": game, "error": e.to_string() }));
            }
        }
    }
    Value::Array(out)
}

/// Say what to do about a game that may be running.
pub fn explain_unknown(e: Error, assumed: bool) -> anyhow::Error {
    let running = matches!(&e, Error::GameRunning { .. })
        || matches!(&e, Error::RecoveryPending { cause, .. }
            if matches!(**cause, Error::GameRunning { .. }));
    let e = anyhow::Error::from(e);
    if running && !assumed {
        return e.context("close the game; if it is closed, pass --assume-not-running");
    }
    e
}

fn scan(app: &mut App, offline: bool, refresh: bool, all: bool) -> Result<Output> {
    let note = if offline { None } else { app.refresh(refresh) };
    let mut d = app.discover()?;
    d.warnings.extend(note);
    let (mut text, mut games) = (String::new(), Vec::new());
    for c in d.candidates.iter().filter(|c| all || c.present()) {
        let s = &c.set;
        let mut flags = Vec::new();
        for (on, name) in [
            (c.excluded, "excluded"),
            (c.steam_cloud, "steam-cloud"),
            (c.has_registry, "registry-unsupported"),
        ] {
            if on {
                flags.push(name);
            }
        }
        let mut game = json!({
            "id": s.game_id, "title": s.title, "source": s.launcher.name(), "flags": flags,
            "patterns": s.patterns,
        });
        write!(text, "{}  {}  [{}]", s.game_id, s.title, s.launcher.name())?;
        match &c.scan {
            Ok(found) => {
                let files: Vec<_> = found
                    .files
                    .iter()
                    .map(|f| json!({ "path": f.path, "stored": f.stored, "size": f.size }))
                    .collect();
                write!(text, "  {} files, {} bytes", files.len(), found.total_size())?;
                if !found.skipped.is_empty() {
                    write!(text, ", {} skipped", found.skipped.len())?;
                }
                game["files"] = files.into();
                game["skipped"] = json!(found.skipped);
            }
            Err(e) => {
                write!(text, "  unavailable: {e}")?;
                game["error"] = e.to_string().into();
            }
        }
        if !flags.is_empty() {
            write!(text, "  ({})", flags.join(", "))?;
        }
        text.push('\n');
        games.push(game);
    }
    for w in &d.warnings {
        eprintln!("warning: {w}");
    }
    Output::ok(text, json!({ "games": games, "warnings": d.warnings }))
}

fn snapshot(app: &mut App, game: &GameArgs, idle: bool) -> Result<Output> {
    let set = app.find(game)?;
    let engine = app.engine(idle)?;
    let recovered = recovered(&engine);
    let done = engine.snapshot(&set, Trigger::Manual).map_err(|e| explain_unknown(e, idle))?;
    for s in &done.scan.skipped {
        eprintln!("warning: not backed up ({:?}): {}", s.reason, s.path.display());
    }
    let s = &done.snapshot;
    Output::ok(
        &s.id,
        json!({ "snapshot": s.id, "game": s.game_id, "files": s.files.len(),
            "bytes": s.total_size(), "skipped": done.scan.skipped, "recovered": recovered }),
    )
}

fn describe(s: &Snapshot) -> Result<Value> {
    Ok(json!({
        "id": s.id, "game": s.game_id, "device": s.device_id, "trigger": s.trigger,
        "created_at": s.created_at.format(&Rfc3339).context("timestamp")?,
        "files": s.files.len(), "bytes": s.total_size(), "tags": s.tags, "parent": s.parent,
    }))
}

fn list(app: &App, game: Option<&str>) -> Result<Output> {
    let engine = app.engine(false)?;
    let recovered = recovered(&engine);
    let (good, bad) = engine.store().snapshots(game)?;
    for b in &bad {
        eprintln!("warning: {}: {}", b.path, b.reason);
    }
    let mut text = String::new();
    for s in &good {
        let trigger = serde_json::to_value(s.trigger)?;
        let trigger = trigger.as_str().unwrap_or_default();
        let at = s.created_at.format(&Rfc3339)?;
        writeln!(text, "{}  {}  {at}  {trigger}  {} files", s.game_id, s.id, s.files.len())?;
    }
    let snaps = good.iter().map(describe).collect::<Result<Vec<_>>>()?;
    Output::ok(text, json!({ "snapshots": snaps, "unreadable": bad, "recovered": recovered }))
}

fn restore(app: &mut App, game: &GameArgs, id: &str, dry: bool, idle: bool) -> Result<Output> {
    let set = app.find(game)?;
    let engine = app.engine(idle)?;
    let recovered = recovered(&engine);
    let (changes, pre) = if dry {
        (engine.preview(&set, id)?, None)
    } else {
        let r = engine.restore(&set, id).map_err(|e| explain_unknown(e, idle))?;
        (r.changes, Some(r.pre_restore))
    };
    let mut text = String::new();
    for ch in &changes {
        writeln!(text, "{:?}  {}", ch.kind, ch.path.display())?;
    }
    if let Some(p) = &pre {
        writeln!(text, "Undo with: saveharbour restore {} {p}", set.game_id)?;
    }
    Output::ok(
        text,
        json!({ "snapshot": id, "dry_run": dry, "changes": changes, "pre_restore": pre,
            "recovered": recovered }),
    )
}

fn verify(app: &App) -> Result<Output> {
    let engine = app.engine(false)?;
    let recovered = recovered(&engine);
    let r = engine.verify()?;
    let mut text =
        format!("{} snapshots and {} blobs checked\n", r.snapshots_checked, r.blobs_checked);
    for b in &r.blobs {
        writeln!(text, "BAD {} (affects {})", b.reason, b.snapshots.join(", "))?;
    }
    for b in &r.bad_snapshots {
        writeln!(text, "BAD {}: {}", b.path, b.reason)?;
    }
    for h in &r.dangling_heads {
        writeln!(text, "BAD head {h}: snapshot missing")?;
    }
    let json = json!({ "ok": r.ok(), "report": r, "recovered": recovered });
    let mut out = Output::ok(text, json)?;
    out.code = if r.ok() { 0 } else { 30 };
    Ok(out)
}

fn gc(app: &App, dry_run: bool, policy: Policy) -> Result<Output> {
    let engine = app.engine(false)?;
    let recovered = recovered(&engine);
    let policy = match policy {
        Policy::KeepAll => Retention::KeepAll,
        Policy::Free => Retention::Free,
    };
    let r = engine.gc(policy, dry_run)?;
    let text = format!(
        "{} snapshots pruned, {} blobs deleted ({} bytes), {} waiting",
        r.pruned.len(),
        r.deleted_blobs.len(),
        r.freed_bytes,
        r.waiting_blobs
    );
    Output::ok(text, json!({ "dry_run": dry_run, "report": r, "recovered": recovered }))
}

fn overrides(app: &mut App, action: Override) -> Result<Output> {
    let env = app.host.native_env();
    let patterns = |paths: Vec<String>| -> Result<Vec<String>, Error> {
        paths.iter().map(|p| env.to_pattern(p)).collect()
    };
    let (id, value) = match action {
        Override::Show => {
            let json = json!({ "games": app.config.games });
            return Output::ok(serde_json::to_string_pretty(&app.config.games)?, json);
        }
        Override::New { name, paths } => {
            let over =
                GameOverride { name: Some(name), paths: patterns(paths)?, ..Default::default() };
            (new_custom_id(), Some(over))
        }
        Override::Add { game, paths } => {
            let mut o = app.config.game(&game);
            o.paths.extend(patterns(paths)?);
            o.paths.sort();
            o.paths.dedup();
            (game, Some(o))
        }
        Override::Set { game, paths } => {
            let mut o = app.config.game(&game);
            (o.paths, o.replace) = (patterns(paths)?, true);
            (game, Some(o))
        }
        Override::ExcludePath { game, paths } => {
            let mut o = app.config.game(&game);
            o.exclude_paths.extend(patterns(paths)?);
            o.exclude_paths.sort();
            o.exclude_paths.dedup();
            (game, Some(o))
        }
        Override::Exclude { game } => {
            let o = GameOverride { exclude: Some(true), ..app.config.game(&game) };
            (game, Some(o))
        }
        Override::Include { game } => {
            let o = GameOverride { exclude: Some(false), ..app.config.game(&game) };
            (game, Some(o))
        }
        Override::Reset { game } => (game, None),
    };
    let json = json!({ "game": id, "override": value });
    let path = app.config_path.clone();
    app.config.save_game(&path, &Fsx::default(), &id, value)?;
    Output::ok(id, json)
}
