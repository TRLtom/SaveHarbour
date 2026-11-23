//! Find installed games per launcher, and match them to the manifest. Read-only.
//!
//! A broken launcher file becomes a warning; it never hides other launchers.

mod catalog;
mod heroic;
mod lutris;
mod steam;
pub mod vdf;
mod windows;

pub use catalog::{Candidate, Discovery, discover};

use crate::model::{Launcher, ProcessHints};
use crate::platform::Host;
use std::path::{Path, PathBuf};

/// How an install runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallKind {
    /// Native to the host OS.
    Native,
    /// Windows game in a Wine/Proton prefix (the directory holding `drive_c`).
    Prefix(PathBuf),
}

/// One installed game as reported by a launcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Install {
    /// Launcher.
    pub launcher: Launcher,
    /// Manifest store name: `steam`, `epic`, `gog`, `other`.
    pub store: &'static str,
    /// Title according to the launcher.
    pub title: String,
    /// Store's own id, when numeric ids exist.
    pub store_game_id: Option<String>,
    /// Install directory.
    pub install_dir: Option<PathBuf>,
    /// Launcher root (`<root>`).
    pub root: Option<PathBuf>,
    /// Native or prefix.
    pub kind: InstallKind,
}

impl Install {
    /// Facts for the process watcher.
    pub fn hints(&self) -> ProcessHints {
        let steam = matches!(
            self.launcher,
            Launcher::Steam | Launcher::SteamProton | Launcher::SteamShortcut
        );
        ProcessHints {
            steam_app_id: self
                .store_game_id
                .as_ref()
                .filter(|_| steam)
                .and_then(|s| s.parse().ok()),
            install_dir: self.install_dir.clone(),
            wine_prefix: match &self.kind {
                InstallKind::Prefix(p) => Some(p.clone()),
                InstallKind::Native => None,
            },
        }
    }
}

/// Installs plus human-readable problems.
#[derive(Debug, Default)]
pub struct Found {
    /// Installs.
    pub installs: Vec<Install>,
    /// Problems worth showing.
    pub warnings: Vec<String>,
}

impl Found {
    fn warn(&mut self, what: &Path, why: impl std::fmt::Display) {
        self.warnings.push(format!("{}: {why}", what.display()));
    }

    /// Read a file, treating "missing" as normal and anything else as a warning.
    fn read(&mut self, path: &Path) -> Option<Vec<u8>> {
        match std::fs::read(path) {
            Ok(b) => Some(b),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                self.warn(path, e);
                None
            }
        }
    }

    fn read_text(&mut self, path: &Path) -> Option<String> {
        Some(String::from_utf8_lossy(&self.read(path)?).into_owned())
    }

    fn read_json(&mut self, path: &Path) -> Option<serde_json::Value> {
        let bytes = self.read(path)?;
        match serde_json::from_slice(&bytes) {
            Ok(v) => Some(v),
            Err(e) => {
                self.warn(path, e);
                None
            }
        }
    }
}

/// All installs on this host.
pub fn installs(host: &Host) -> Found {
    let mut f = Found::default();
    steam::find(host, &mut f);
    heroic::find(host, &mut f);
    lutris::find(host, &mut f);
    windows::find(host, &mut f);
    f
}

fn list_dir(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> =
        std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    v.sort();
    v
}

/// The directory holding `drive_c`: the prefix itself, or its `pfx` (Proton).
fn real_prefix(prefix: &Path) -> Option<PathBuf> {
    [prefix.to_owned(), prefix.join("pfx")].into_iter().find(|p| p.join("drive_c").is_dir())
}
