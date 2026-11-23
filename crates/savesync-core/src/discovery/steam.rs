//! Steam: native and Proton installs in every library, and non-Steam shortcuts.

use super::vdf::{self, Vdf};
use super::{Found, Install, InstallKind, list_dir, real_prefix};
use crate::model::{Launcher, Os};
use crate::platform::Host;
use std::path::{Path, PathBuf};

fn roots(host: &Host) -> Vec<PathBuf> {
    let candidates = match &host.win {
        Some(w) => vec![w.program_files_x86.join("Steam")],
        None => vec![
            host.home.join(".steam/steam"),
            host.xdg_data.join("Steam"),
            host.home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"),
            host.home.join(".var/app/com.valvesoftware.Steam/data/Steam"),
        ],
    };
    // `.steam/steam` is usually a symlink to the real root.
    let mut out = Vec::new();
    for c in candidates {
        if let Ok(real) = c.canonicalize()
            && real.join("steamapps").is_dir()
            && !out.contains(&real)
        {
            out.push(real);
        }
    }
    out
}

pub(super) fn find(host: &Host, f: &mut Found) {
    for root in roots(host) {
        for lib in libraries(&root, f) {
            for manifest in list_dir(&lib.join("steamapps")) {
                let name = manifest.file_name().unwrap_or_default().to_string_lossy();
                if name.starts_with("appmanifest_") && name.ends_with(".acf") {
                    app(host, &root, &lib, &manifest, f);
                }
            }
        }
        if host.os == Os::Linux {
            for user in list_dir(&root.join("userdata")) {
                shortcuts(&root, &user.join("config/shortcuts.vdf"), f);
            }
        }
    }
}

/// All libraries, the root first. An unmounted SD card is simply absent (R12).
fn libraries(root: &Path, f: &mut Found) -> Vec<PathBuf> {
    let mut libs = vec![root.to_owned()];
    let path = root.join("steamapps/libraryfolders.vdf");
    let Some(text) = f.read_text(&path) else { return libs };
    match vdf::parse_text(&text) {
        Ok(v) => {
            let folders = v.get("libraryfolders").map(Vdf::entries).unwrap_or_default();
            for (_, e) in folders {
                // New format: a map with "path". Old format: the path itself.
                let Some(p) = e.get("path").unwrap_or(e).str() else { continue };
                let p = PathBuf::from(p);
                if !p.join("steamapps").is_dir() {
                    f.warn(&p, "Steam library is offline");
                } else if let Ok(p) = p.canonicalize()
                    && !libs.contains(&p)
                {
                    libs.push(p);
                }
            }
        }
        Err(e) => f.warn(&path, e),
    }
    libs
}

fn app(host: &Host, root: &Path, lib: &Path, manifest: &Path, f: &mut Found) {
    let Some(text) = f.read_text(manifest) else { return };
    let v = match vdf::parse_text(&text) {
        Ok(v) => v,
        Err(e) => return f.warn(manifest, e),
    };
    let field = |k: &str| v.get("AppState")?.get(k)?.str().map(str::to_owned);
    let (Some(id), Some(dir)) = (field("appid"), field("installdir")) else {
        return f.warn(manifest, "missing appid or installdir");
    };
    if id.parse::<u32>().is_err() || Path::new(&dir).components().count() != 1 {
        return f.warn(manifest, "suspicious appid or installdir");
    }
    let install_dir = lib.join("steamapps/common").join(&dir);
    if !install_dir.is_dir() {
        return; // queued or partially removed
    }
    let mut push = |launcher, kind| {
        f.installs.push(Install {
            launcher,
            store: "steam",
            title: field("name").unwrap_or_else(|| dir.clone()),
            store_game_id: Some(id.clone()),
            install_dir: Some(install_dir.clone()),
            root: Some(root.to_owned()),
            kind,
        });
    };
    push(Launcher::Steam, InstallKind::Native);
    if host.os == Os::Linux
        && let Some(p) = real_prefix(&lib.join("steamapps/compatdata").join(&id))
    {
        push(Launcher::SteamProton, InstallKind::Prefix(p));
    }
}

fn shortcuts(root: &Path, path: &Path, f: &mut Found) {
    let Some(bytes) = f.read(path) else { return };
    let v = match vdf::parse_binary(&bytes) {
        Ok(v) => v,
        Err(e) => return f.warn(path, e),
    };
    for (_, s) in v.get("shortcuts").map(Vdf::entries).unwrap_or_default() {
        let (Some(Vdf::Int(id)), Some(name)) =
            (s.get("appid"), s.get("AppName").and_then(Vdf::str))
        else {
            continue;
        };
        // Stored as a signed 32-bit value; compatdata uses the unsigned form.
        let id = (*id as u32).to_string();
        let dir = s.get("StartDir").and_then(Vdf::str).map(|d| d.trim_matches('"'));
        let Some(p) = real_prefix(&root.join("steamapps/compatdata").join(&id)) else { continue };
        f.installs.push(Install {
            launcher: Launcher::SteamShortcut,
            store: "other",
            title: name.to_owned(),
            store_game_id: Some(id),
            install_dir: dir.map(PathBuf::from).filter(|d| d.is_absolute() && d.is_dir()),
            root: None,
            kind: InstallKind::Prefix(p),
        });
    }
}
