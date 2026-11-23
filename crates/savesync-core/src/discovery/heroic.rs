//! Heroic Games Launcher (native and Flatpak): Epic, GOG and sideloaded games.

use super::{Found, Install, InstallKind, real_prefix};
use crate::model::{Launcher, Os};
use crate::platform::Host;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub(super) fn find(host: &Host, f: &mut Found) {
    match &host.win {
        Some(w) => config(host, &w.app_data.join("heroic"), Launcher::Heroic, f),
        None => {
            config(host, &host.xdg_config.join("heroic"), Launcher::Heroic, f);
            let flatpak = host.home.join(".var/app/com.heroicgameslauncher.hgl/config/heroic");
            config(host, &flatpak, Launcher::HeroicFlatpak, f);
        }
    }
}

struct Entry {
    app: String,
    title: String,
    dir: Option<PathBuf>,
    store: &'static str,
    id: Option<String>,
    platform: Option<String>,
}

fn text(v: &Value, k: &str) -> Option<String> {
    v.get(k)?.as_str().map(str::to_owned)
}

fn config(host: &Host, dir: &Path, launcher: Launcher, f: &mut Found) {
    if !dir.is_dir() {
        return;
    }
    let mut entries = epic(dir, f);
    entries.extend(gog(dir, f));
    entries.extend(sideload(dir, f));
    for e in entries {
        let Some(kind) = kind(host, dir, &e, f) else { continue };
        f.installs.push(Install {
            launcher,
            store: e.store,
            title: e.title,
            store_game_id: e.id,
            install_dir: e.dir.filter(|d| d.is_dir()),
            root: None,
            kind,
        });
    }
}

fn kind(host: &Host, dir: &Path, e: &Entry, f: &mut Found) -> Option<InstallKind> {
    let native = host.os == Os::Windows
        || e.platform.as_deref().is_some_and(|p| p.eq_ignore_ascii_case("linux"));
    if native {
        return Some(InstallKind::Native);
    }
    // App names come from launcher files; never let one escape the directory.
    if Path::new(&e.app).components().count() != 1 {
        return None;
    }
    let cfg = f.read_json(&dir.join("GamesConfig").join(format!("{}.json", e.app)))?;
    let prefix = text(cfg.get(&e.app)?, "winePrefix")?;
    // `~` is not expanded by Heroic, but appears in old configs.
    let prefix = match prefix.strip_prefix("~/") {
        Some(rest) => host.home.join(rest),
        None => PathBuf::from(prefix),
    };
    real_prefix(&prefix).map(InstallKind::Prefix)
}

fn epic(dir: &Path, f: &mut Found) -> Vec<Entry> {
    let Some(v) = f.read_json(&dir.join("legendaryConfig/legendary/installed.json")) else {
        return Vec::new();
    };
    let games = v.as_object().into_iter().flatten();
    games
        .filter_map(|(app, g)| {
            Some(Entry {
                app: app.clone(),
                title: text(g, "title")?,
                dir: text(g, "install_path").map(Into::into),
                store: "epic",
                id: None,
                platform: text(g, "platform"),
            })
        })
        .collect()
}

fn gog(dir: &Path, f: &mut Found) -> Vec<Entry> {
    let Some(v) = f.read_json(&dir.join("gog_store/installed.json")) else { return Vec::new() };
    let lib = f.read_json(&dir.join("store_cache/gog_library.json")).unwrap_or_default();
    let titles: HashMap<String, String> = array(&lib, "games")
        .filter_map(|g| Some((text(g, "app_name")?, text(g, "title")?)))
        .collect();
    array(&v, "installed")
        .filter_map(|g| {
            let app = text(g, "appName")?;
            let dir: Option<PathBuf> = text(g, "install_path").map(Into::into);
            let fallback = || Some(dir.as_ref()?.file_name()?.to_str()?.to_owned());
            Some(Entry {
                title: titles.get(&app).cloned().or_else(fallback)?,
                id: Some(app.clone()),
                app,
                dir,
                store: "gog",
                platform: text(g, "platform"),
            })
        })
        .collect()
}

fn sideload(dir: &Path, f: &mut Found) -> Vec<Entry> {
    let Some(v) = f.read_json(&dir.join("sideload_apps/library.json")) else { return Vec::new() };
    array(&v, "games")
        .filter_map(|g| {
            Some(Entry {
                app: text(g, "app_name")?,
                title: text(g, "title")?,
                dir: text(g, "folder_name").map(Into::into),
                store: "other",
                id: None,
                platform: g.get("install").and_then(|i| text(i, "platform")),
            })
        })
        .collect()
}

fn array<'a>(v: &'a Value, k: &str) -> impl Iterator<Item = &'a Value> {
    v.get(k).and_then(Value::as_array).into_iter().flatten()
}
