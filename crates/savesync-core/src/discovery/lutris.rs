//! Lutris: `pga.db` plus per-game YAML (native and Flatpak).

use super::{Found, Install, InstallKind, real_prefix};
use crate::model::{Launcher, Os};
use crate::platform::Host;
use rusqlite::{Connection, OpenFlags};
use std::path::{Path, PathBuf};

#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct GameFile {
    game: GameSection,
}

#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct GameSection {
    prefix: Option<PathBuf>,
    exe: Option<PathBuf>,
}

struct Row {
    name: String,
    runner: Option<String>,
    directory: Option<String>,
    configpath: Option<String>,
}

pub(super) fn find(host: &Host, f: &mut Found) {
    if host.os != Os::Linux {
        return;
    }
    let flatpak = host.home.join(".var/app/net.lutris.Lutris");
    let sources = [
        (host.xdg_data.join("lutris"), host.xdg_config.join("lutris")),
        (flatpak.join("data/lutris"), flatpak.join("config/lutris")),
    ];
    for (data, config) in sources {
        let db = data.join("pga.db");
        if !db.is_file() {
            continue;
        }
        match rows(&db) {
            // Game YAML moved from config to data in Lutris 0.5.18.
            Ok(rows) => rows.into_iter().for_each(|r| add(&[&data, &config], r, f)),
            Err(e) => f.warn(&db, e),
        }
    }
}

fn rows(db: &Path) -> rusqlite::Result<Vec<Row>> {
    let c = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut q = c.prepare(
        "SELECT name, runner, directory, configpath FROM games WHERE installed = 1 AND name IS NOT NULL",
    )?;
    let rows = q.query_map([], |r| {
        Ok(Row { name: r.get(0)?, runner: r.get(1)?, directory: r.get(2)?, configpath: r.get(3)? })
    })?;
    rows.collect()
}

fn add(dirs: &[&Path], row: Row, f: &mut Found) {
    let file = row
        .configpath
        .as_ref()
        .filter(|c| Path::new(c).components().count() == 1)
        .and_then(|c| dirs.iter().find_map(|d| f.read_text(&d.join(format!("games/{c}.yml")))));
    let cfg = match file.as_deref().map(serde_yaml_ng::from_str::<GameFile>) {
        Some(Ok(c)) => c.game,
        Some(Err(e)) => {
            f.warnings.push(format!("lutris {}: {e}", row.name));
            GameSection::default()
        }
        None => GameSection::default(),
    };
    let wine = row.runner.as_deref() == Some("wine");
    let directory = row.directory.filter(|d| !d.is_empty()).map(PathBuf::from);
    let kind = match wine {
        true => {
            let prefix = cfg.prefix.or_else(|| directory.clone());
            let Some(p) = prefix.as_deref().and_then(real_prefix) else { return };
            InstallKind::Prefix(p)
        }
        false => InstallKind::Native,
    };
    // For Wine games `directory` is usually the prefix, not the game.
    let exe_dir = cfg.exe.filter(|e| e.is_absolute()).and_then(|e| Some(e.parent()?.to_owned()));
    let dir = if wine { exe_dir } else { directory.or(exe_dir) };
    f.installs.push(Install {
        launcher: Launcher::Lutris,
        store: "other",
        title: row.name,
        store_game_id: None,
        install_dir: dir.filter(|d| d.is_dir()),
        root: None,
        kind,
    });
}
