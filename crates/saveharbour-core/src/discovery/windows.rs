//! Windows installs from Epic and GOG Galaxy. (Steam and Heroic have their own
//! modules and also run on Windows.)

use super::{Found, Install, InstallKind, list_dir};
use crate::model::Launcher;
use crate::platform::Host;
use rusqlite::{Connection, OpenFlags};
use std::path::{Path, PathBuf};

pub(super) fn find(host: &Host, f: &mut Found) {
    let Some(win) = &host.win else { return };
    for item in list_dir(&win.program_data.join("Epic/EpicGamesLauncher/Data/Manifests")) {
        if item.extension().is_some_and(|e| e == "item") {
            epic(&item, f);
        }
    }
    let db = win.program_data.join("GOG.com/Galaxy/storage/galaxy-2.0.db");
    if db.is_file() {
        match gog(&db) {
            Ok(rows) => rows.into_iter().for_each(|(id, dir)| add_gog(id, dir, f)),
            Err(e) => f.warn(&db, e),
        }
    }
}

fn push(f: &mut Found, launcher: Launcher, title: String, id: Option<String>, dir: PathBuf) {
    if !dir.is_dir() {
        return;
    }
    f.installs.push(Install {
        launcher,
        store: if launcher == Launcher::Epic { "epic" } else { "gog" },
        title,
        store_game_id: id,
        install_dir: Some(dir),
        root: None,
        kind: InstallKind::Native,
    });
}

fn epic(item: &Path, f: &mut Found) {
    let Some(v) = f.read_json(item) else { return };
    let text = |k: &str| v.get(k).and_then(|s| s.as_str()).map(str::to_owned);
    match (text("DisplayName"), text("InstallLocation")) {
        (Some(title), Some(dir)) => push(f, Launcher::Epic, title, None, dir.into()),
        _ => f.warn(item, "missing DisplayName or InstallLocation"),
    }
}

fn gog(db: &Path) -> rusqlite::Result<Vec<(i64, String)>> {
    let c = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut q = c.prepare("SELECT productId, installationPath FROM InstalledBaseProducts")?;
    q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
}

fn add_gog(id: i64, dir: String, f: &mut Found) {
    let dir = PathBuf::from(dir);
    let info = f.read_json(&dir.join(format!("goggame-{id}.info")));
    let named = info.as_ref().and_then(|v| v.get("name")?.as_str().map(str::to_owned));
    let fallback = || Some(dir.file_name()?.to_str()?.to_owned());
    if let Some(title) = named.or_else(fallback) {
        push(f, Launcher::Gog, title, Some(id.to_string()), dir);
    }
}
