//! The tray icon: a disc in the state's colour, and a menu.

use crate::commands;
use crate::shell;
use crate::view::Light;
use tauri::image::Image;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Wry};

const SIZE: u32 = 32;

/// What can change later.
pub struct Tray {
    icon: TrayIcon,
    pause: CheckMenuItem<Wry>,
    shown: Option<(Light, String, bool)>,
}

/// What the icon shows.
pub struct Look {
    pub light: Light,
    pub summary: String,
    pub paused: bool,
    pub configured: bool,
}

/// Put the icon up.
pub fn build(app: &AppHandle) -> tauri::Result<Tray> {
    let item = |id: &str, text: &str| MenuItem::with_id(app, id, text, true, None::<&str>);
    let pause = CheckMenuItem::with_id(app, "pause", "Pause sync", false, false, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[
            &item("open", "Open SaveHarbour")?,
            &pause,
            &item("snapshot-all", "Snapshot all games")?,
            &PredefinedMenuItem::separator(app)?,
            &item("quit", "Quit")?,
        ],
    )?;
    let icon = TrayIconBuilder::with_id("main")
        .icon(disc(Light::Ok))
        .tooltip("SaveHarbour")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, e| match e.id().as_ref() {
            "open" => shell::show(app),
            "pause" => commands::toggle_pause(app),
            "snapshot-all" => commands::snapshot_all_from_tray(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, e| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = e
            {
                shell::show(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(Tray { icon, pause, shown: None })
}

impl Tray {
    /// Show the state. Cheap if nothing has changed.
    pub fn update(&mut self, look: &Look) {
        // A click has already flipped the mark, whatever came of it.
        let _ = self.pause.set_checked(look.paused);
        let _ = self.pause.set_enabled(look.configured);
        let next = (look.light, look.summary.clone(), look.paused);
        if self.shown.as_ref() == Some(&next) {
            return;
        }
        let _ = self.icon.set_icon(Some(disc(look.light)));
        // Windows cuts tooltips at 127 characters, and refuses longer ones.
        let text: String = format!("SaveHarbour: {}", look.summary).chars().take(120).collect();
        let _ = self.icon.set_tooltip(Some(text));
        self.shown = Some(next);
    }
}

fn colour(light: Light) -> [u8; 3] {
    match light {
        Light::Ok => [46, 160, 67],
        Light::Pending => [227, 160, 8],
        Light::Error => [209, 36, 47],
    }
}

/// Besides the colour, the shape differs: ring, half and full disc.
fn disc(light: Light) -> Image<'static> {
    let [r, g, b] = colour(light);
    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    let centre = f64::from(SIZE - 1) / 2.0;
    for y in 0..SIZE {
        for x in 0..SIZE {
            let d = (f64::from(x) - centre).hypot(f64::from(y) - centre);
            let edge = (f64::from(SIZE) / 2.0 - 1.0 - d).clamp(0.0, 1.0);
            let hole = match light {
                Light::Ok => d < 6.0,
                Light::Pending => d < 10.0 && y < SIZE / 2,
                Light::Error => false,
            };
            let alpha = if hole { 0.0 } else { edge };
            rgba.extend([r, g, b, (alpha * 255.0) as u8]);
        }
    }
    Image::new_owned(rgba, SIZE, SIZE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_differ_in_colour_and_shape() {
        let all = [Light::Ok, Light::Pending, Light::Error].map(disc);
        for i in &all {
            assert_eq!(i.rgba().len(), (SIZE * SIZE * 4) as usize);
        }
        let alpha = |i: &Image<'_>| i.rgba().chunks(4).map(|p| p[3]).collect::<Vec<_>>();
        assert_ne!(alpha(&all[0]), alpha(&all[1]));
        assert_ne!(alpha(&all[1]), alpha(&all[2]));
        assert_ne!(colour(Light::Ok), colour(Light::Error));
    }
}
