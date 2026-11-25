//! `saveharbour conflict`: the review screen for terminals. Works offline, as
//! both versions are in the local store.

use crate::app::App;
use crate::args::{Conflict as Cmd, GameArgs, Side, Which};
use crate::commands::{Output, explain_unknown, recovered};
use crate::devices::plain;
use anyhow::Result;
use saveharbour_core::Error;
use saveharbour_core::engine::Engine;
use saveharbour_core::sync::{Action, Choice, Conflict, ReviewSide, Syncer, conflicts, review};
use serde_json::json;
use std::fmt::Write as _;
use time::format_description::well_known::Rfc3339;

/// Run one action.
pub fn conflict(app: &mut App, action: Cmd) -> Result<Output> {
    match action {
        Cmd::List => list(app),
        Cmd::Show { game } => show(app, &game),
        Cmd::Use { game, which, idle } => choose(app, &game, &which, idle.assume_not_running),
        Cmd::Defer { game } => defer(app, &game),
    }
}

fn list(app: &App) -> Result<Output> {
    let engine = app.engine(false)?;
    let recovered = recovered(&engine);
    let (mut text, mut all) = (String::new(), Vec::new());
    for (game, c) in conflicts(&engine)? {
        writeln!(text, "{game}  local {}  remote {} from {}", c.local, c.remote, c.remote_device)?;
        all.push(json!({ "game": game, "conflict": c }));
    }
    if all.is_empty() {
        text.push_str("no conflicts");
    }
    Output::ok(text, json!({ "conflicts": all, "recovered": recovered }))
}

/// The pending conflict of a game: by id, so that it is found even if the game
/// is not installed, else by title.
fn pending(app: &mut App, engine: &Engine, want: &str) -> Result<(String, Conflict)> {
    let mut all = conflicts(engine)?;
    let game = match all.contains_key(want) {
        true => want.to_owned(),
        false => app.find(&GameArgs { game: want.to_owned(), source: None })?.game_id,
    };
    match all.remove(&game) {
        Some(c) => Ok((game, c)),
        None => Err(Error::NotFound(format!("pending conflict of {game}")).into()),
    }
}

fn side(text: &mut String, name: &str, device: &str, id: &str, s: &ReviewSide) -> Result<()> {
    let known = s.device_name.as_deref().map(|n| format!("{} ", plain(n))).unwrap_or_default();
    writeln!(text, "{name}: {known}[{device}]")?;
    writeln!(text, "  last played  {}", s.last_played.format(&Rfc3339)?)?;
    writeln!(text, "  files        {}, {} bytes", s.files, s.bytes)?;
    if let Some(n) = s.changed_files {
        writeln!(text, "  changed      {n} files since the last common version")?;
    }
    writeln!(text, "  snapshot     {id}")?;
    Ok(())
}

fn show(app: &mut App, game: &str) -> Result<Output> {
    let engine = app.engine(false)?;
    let recovered = recovered(&engine);
    let (game, c) = pending(app, &engine, game)?;
    let mut r = review(&engine, &game, &c)?;
    // Known if the store is shared, e.g. on a NAS.
    let devices = engine.store().devices().unwrap_or_default();
    let other = devices.into_iter().find(|(id, _)| *id == c.remote_device);
    r.remote.device_name = other.map(|(_, d)| d.name);
    let me = engine.store().device_id();
    let mut text = format!("{game}: both devices have new progress\n");
    side(&mut text, "local", me, &c.local, &r.local)?;
    side(&mut text, "remote", &c.remote_device, &c.remote, &r.remote)?;
    writeln!(text, "choose: saveharbour conflict use {game} --side local|remote")?;
    let json = json!({ "game": game, "device": me, "conflict": c, "review": r,
        "recovered": recovered });
    Output::ok(text, json)
}

fn choose(app: &mut App, game: &GameArgs, which: &Which, idle: bool) -> Result<Output> {
    let set = app.find(game)?;
    let engine = app.engine(idle)?;
    let recovered = recovered(&engine);
    let (id, c) = pending(app, &engine, &set.game_id)?;
    let me = engine.store().device_id();
    let choice = match (which.side, which.device.as_deref()) {
        (Some(Side::Local), _) => Choice::Local,
        (Some(Side::Remote), _) => Choice::Remote,
        // After adopting an id, both versions can be of the same device.
        (None, Some(d)) if d == me && d == c.remote_device => {
            let m = "both versions are of this device; use --side";
            return Err(Error::Invalid(m.into()).into());
        }
        (None, Some(d)) if d == me => Choice::Local,
        (None, Some(d)) if d == c.remote_device => Choice::Remote,
        (None, _) => {
            let m = format!("the versions are of {me} and {}", c.remote_device);
            return Err(Error::Invalid(m).into());
        }
    };
    let action =
        Syncer::new().resolve(&engine, &set, choice).map_err(|e| explain_unknown(e, idle))?;
    let (kept, archived) = match &action {
        Action::KeptLocal { archived } => ("local", archived),
        Action::KeptRemote { archived } => ("remote", archived),
        Action::Pushed | Action::Pulled { .. } => {
            return Err(Error::Integrity(format!("{id}: unexpected outcome")).into());
        }
    };
    let mut text = format!("{id}: {kept} version kept, the other one is archived\n");
    writeln!(text, "Undo with: saveharbour restore {id} {archived}")?;
    writeln!(text, "Tell the other devices with: saveharbour sync --game {id}")?;
    let json = json!({ "game": id, "kept": kept, "archived": archived, "recovered": recovered });
    Output::ok(text, json)
}

/// Pending is what a conflict is until somebody chooses, so there is nothing to
/// store.
fn defer(app: &mut App, game: &str) -> Result<Output> {
    let engine = app.engine(false)?;
    let recovered = recovered(&engine);
    let (game, c) = pending(app, &engine, game)?;
    let text = format!("{game}: still pending; it is not synced until you choose");
    let json = json!({ "game": game, "deferred": true, "conflict": c, "recovered": recovered });
    Output::ok(text, json)
}
