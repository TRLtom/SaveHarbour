//! What the window can ask for. Each hands over to the service, off the main thread.

use crate::service::{Restored, Service, SnapshotAll};
use crate::settings::{self, Form, Shown};
use crate::shell::{self, Shell};
use crate::view::Failure;
use crate::world::Real;
use saveharbour_core::Error;
use saveharbour_core::config::DesktopConfig;
use saveharbour_core::fsx::Fsx;
use saveharbour_core::restore::Change;
use saveharbour_core::sync::{Action, Choice};
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;
use tauri::{AppHandle, Manager};
use tauri_plugin_autostart::ManagerExt;

type Answer<T> = Result<T, Failure>;

fn internal(e: impl std::fmt::Display) -> Failure {
    Failure { kind: "other".into(), message: e.to_string() }
}

fn parts(app: &AppHandle) -> Answer<(Arc<Service>, Arc<Real>)> {
    let shell = app.state::<Shell>();
    match (&shell.service, &shell.world) {
        (Some(s), Some(w)) => Ok((s.clone(), w.clone())),
        _ => Err(shell.fatal.fatal.clone().unwrap_or_else(|| internal("not running"))),
    }
}

/// Run on a thread that may block.
async fn blocking<T: Send + 'static>(
    app: AppHandle,
    f: impl FnOnce(&Service, &Real) -> Result<T, Error> + Send + 'static,
) -> Answer<T> {
    let (service, world) = parts(&app)?;
    tauri::async_runtime::spawn_blocking(move || f(&service, &world).map_err(Failure::from))
        .await
        .map_err(internal)?
}

/// The whole state.
#[tauri::command]
pub async fn view(app: AppHandle) -> Answer<Value> {
    let shell = app.state::<Shell>();
    let v = match &shell.service {
        Some(s) => s.with_state(|s| serde_json::to_value(s.view())),
        None => serde_json::to_value(shell.fatal.view()),
    };
    v.map_err(internal)
}

/// Look for games, updating the game list if it is old.
#[tauri::command]
pub async fn discover(app: AppHandle) -> Answer<()> {
    blocking(app, |s, _| s.discover(true).map(drop)).await
}

#[tauri::command]
pub async fn snapshot(
    app: AppHandle,
    game: String,
    source: Option<String>,
    idle: bool,
) -> Answer<usize> {
    blocking(app, move |s, _| s.snapshot(&game, source.as_deref(), idle)).await
}

#[tauri::command]
pub async fn snapshot_all(app: AppHandle) -> Answer<SnapshotAll> {
    blocking(app, |s, _| s.snapshot_all()).await
}

#[tauri::command]
pub async fn preview(
    app: AppHandle,
    game: String,
    source: Option<String>,
    snapshot: String,
) -> Answer<Vec<Change>> {
    blocking(app, move |s, _| s.preview(&game, source.as_deref(), &snapshot)).await
}

#[tauri::command]
pub async fn restore(
    app: AppHandle,
    game: String,
    source: Option<String>,
    snapshot: String,
    idle: bool,
) -> Answer<Restored> {
    blocking(app, move |s, _| s.restore(&game, source.as_deref(), &snapshot, idle)).await
}

/// `local` or `remote`, as in the Decky panel.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Pick {
    Local,
    Remote,
}

#[tauri::command]
pub async fn resolve(app: AppHandle, game: String, choice: Pick, idle: bool) -> Answer<Action> {
    let choice = match choice {
        Pick::Local => Choice::Local,
        Pick::Remote => Choice::Remote,
    };
    blocking(app, move |s, _| s.resolve(&game, choice, idle)).await
}

#[tauri::command]
pub async fn sync_now(app: AppHandle) -> Answer<()> {
    blocking(app, |s, _| {
        s.sync_now();
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn settings(app: AppHandle) -> Answer<Shown> {
    let autostart = app.autolaunch().is_enabled().ok();
    blocking(app, move |_, w| Ok(shell::shown(w, autostart))).await
}

#[tauri::command]
pub async fn save_backend(app: AppHandle, form: Form) -> Answer<()> {
    blocking(app, |s, w| {
        w.change(|config, setup| {
            let store = settings::credentials(setup);
            settings::save(config, &setup.config_path, &store, form)
        })?;
        s.settings_changed(true);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn save_desktop(app: AppHandle, desktop: DesktopConfig) -> Answer<()> {
    blocking(app, move |s, w| save(s, w, |d| *d = desktop)).await
}

fn save(s: &Service, w: &Real, f: impl FnOnce(&mut DesktopConfig)) -> Result<(), Error> {
    w.change(|config, setup| {
        let mut desktop = config.desktop.clone();
        f(&mut desktop);
        config.save_desktop(&setup.config_path, &Fsx::default(), desktop)
    })?;
    s.settings_changed(false);
    Ok(())
}

/// Opt-in: nothing turns this on but the user.
#[tauri::command]
pub async fn set_autostart(app: AppHandle, on: bool) -> Answer<()> {
    let auto = app.autolaunch();
    if on { auto.enable() } else { auto.disable() }.map_err(internal)
}

/// Tray: pause or resume sync.
pub fn toggle_pause(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let done = blocking(app.clone(), |s, w| {
            let paused = !s.with_state(|s| s.paused);
            save(s, w, |d| d.sync_paused = paused)
        });
        if let Err(e) = done.await {
            eprintln!("warning: pause: {}", e.message);
        }
        shell::changed(&app);
    });
}

/// Tray: snapshot everything. Failures show in the window.
pub fn snapshot_all_from_tray(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let done = blocking(app.clone(), |s, _| {
            let all = s.snapshot_all()?;
            s.note_failures(&all);
            Ok(())
        });
        if let Err(e) = done.await {
            eprintln!("warning: snapshot all: {}", e.message);
        }
        shell::changed(&app);
    });
}
