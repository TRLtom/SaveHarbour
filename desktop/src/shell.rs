//! Window, tray and life cycle.

use crate::commands;
use crate::service::Service;
use crate::settings;
use crate::tray::{self, Look, Tray};
use crate::view::{Failure, Light, State};
use crate::world::{Real, lock};
use saveharbour_core::setup::{Dirs, Setup};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_autostart::MacosLauncher;

/// Start in the tray only. Used when started on login.
pub const HIDDEN: &str = "--hidden";
/// Tells the window to ask for the state again.
const CHANGED: &str = "changed";

/// The app's managed state.
pub struct Shell {
    /// `None` if the app cannot work; `fatal` says why.
    pub service: Option<Arc<Service>>,
    pub world: Option<Arc<Real>>,
    pub fatal: State,
    tray: Mutex<Option<Tray>>,
    /// An update is on its way already.
    queued: AtomicBool,
}

/// Show the window.
pub fn show(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// Made once, at start: later, from an event, that would deadlock on Windows.
fn make_window(app: &AppHandle) -> tauri::Result<()> {
    WebviewWindowBuilder::new(app, "main", WebviewUrl::default())
        .title("SaveHarbour")
        .inner_size(980.0, 720.0)
        .min_inner_size(480.0, 400.0)
        .visible(false)
        .build()
        .map(drop)
}

/// Bring tray and window up to date, at most a few times per second.
pub fn changed(app: &AppHandle) {
    let Some(shell) = app.try_state::<Shell>() else { return };
    if shell.queued.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        std::thread::sleep(std::time::Duration::from_millis(150));
        let shell = app.state::<Shell>();
        shell.queued.store(false, Ordering::SeqCst);
        update_tray(&app);
        let _ = app.emit(CHANGED, ());
    });
}

fn update_tray(app: &AppHandle) {
    let handle = app.clone();
    // Menus belong to the main thread.
    let _ = app.run_on_main_thread(move || {
        let shell = handle.state::<Shell>();
        let look = match &shell.service {
            Some(s) => s.with_state(look),
            None => look(&shell.fatal),
        };
        if let Some(t) = lock(&shell.tray).as_mut() {
            t.update(&look);
        }
    });
}

fn look(s: &State) -> Look {
    Look { light: s.light(), summary: s.summary(), paused: s.paused, configured: s.configured }
}

/// Run until the user quits.
pub fn run(hidden: bool) -> tauri::Result<()> {
    let app = tauri::Builder::default()
        // Has to come first. A second launch ends here and calls this instead.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| show(app)))
        .plugin(tauri_plugin_autostart::init(MacosLauncher::LaunchAgent, Some(vec![HIDDEN])))
        .invoke_handler(tauri::generate_handler![
            commands::view,
            commands::discover,
            commands::snapshot,
            commands::snapshot_all,
            commands::preview,
            commands::restore,
            commands::resolve,
            commands::sync_now,
            commands::settings,
            commands::save_backend,
            commands::save_desktop,
            commands::set_autostart,
        ])
        .on_window_event(|window, event| {
            // The app lives on in the tray.
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .setup(move |app| {
            let handle = app.handle().clone();
            let shell = start(&handle);
            app.manage(shell);
            make_window(&handle)?;
            // Without the indicator library, libappindicator panics. The window
            // is then the way back in, through a second launch.
            let built = catch_unwind(AssertUnwindSafe(|| tray::build(&handle)));
            let tray = match built {
                Ok(Ok(t)) => Some(t),
                Ok(Err(e)) => {
                    eprintln!("warning: no tray icon: {e}");
                    None
                }
                Err(_) => {
                    eprintln!("warning: no tray icon: the indicator library is missing");
                    None
                }
            };
            // Nothing would be visible at all otherwise.
            if !hidden || tray.is_none() {
                show(&handle);
            }
            let shell = handle.state::<Shell>();
            *lock(&shell.tray) = tray;
            if let Some(s) = &shell.service {
                s.start()?;
            }
            changed(&handle);
            let on_signal = handle.clone();
            if let Err(e) = ctrlc::set_handler(move || on_signal.exit(0)) {
                eprintln!("warning: signals: {e}");
            }
            Ok(())
        })
        .build(tauri::generate_context!())?;
    app.run(|app, event| match event {
        // The last window is gone, which is not a reason to end.
        RunEvent::ExitRequested { code: None, api, .. } => api.prevent_exit(),
        RunEvent::Exit => {
            if let Some(s) = app.try_state::<Shell>().and_then(|s| s.service.clone()) {
                s.stop();
            }
        }
        _ => {}
    });
    Ok(())
}

fn start(app: &AppHandle) -> Shell {
    let (service, world, fatal) = match Setup::new(Dirs::default()) {
        Ok(setup) => {
            let world = Arc::new(Real::new(setup));
            let handle = app.clone();
            let service = Service::new(world.clone(), Box::new(move || changed(&handle)));
            (Some(service), Some(world), State::default())
        }
        Err(e) => {
            let fatal = State { fatal: Some(Failure::from(e)), ..State::default() };
            debug_assert_eq!(fatal.light(), Light::Error);
            (None, None, fatal)
        }
    };
    Shell { service, world, fatal, tray: Mutex::new(None), queued: AtomicBool::new(false) }
}

/// What the settings screen shows.
pub fn shown(world: &Real, autostart: Option<bool>) -> settings::Shown {
    let setup = world.setup();
    settings::show(&setup.config, &settings::credentials(&setup), autostart)
}
