use super::PathEnv;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Where an install was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[allow(missing_docs)]
pub enum Launcher {
    Steam,
    SteamProton,
    SteamShortcut,
    Heroic,
    HeroicFlatpak,
    Lutris,
    Epic,
    Gog,
    /// Custom game, or a manifest game located only through user overrides.
    Manual,
}

impl Launcher {
    /// Stable kebab-case name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Steam => "steam",
            Self::SteamProton => "steam-proton",
            Self::SteamShortcut => "steam-shortcut",
            Self::Heroic => "heroic",
            Self::HeroicFlatpak => "heroic-flatpak",
            Self::Lutris => "lutris",
            Self::Epic => "epic",
            Self::Gog => "gog",
            Self::Manual => "manual",
        }
    }
}

/// Facts a process watcher needs to recognise a running game (§12).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessHints {
    /// Steam app id, including shortcut ids.
    pub steam_app_id: Option<u32>,
    /// Install directory.
    pub install_dir: Option<PathBuf>,
    /// Wine prefix.
    pub wine_prefix: Option<PathBuf>,
}

/// Everything needed to find one game's saves on this device. Self-contained
/// and serialisable, so an interrupted restore can be recovered from its
/// journal without repeating discovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveSet {
    /// Store id of the game.
    pub game_id: String,
    /// Display name.
    pub title: String,
    /// Where it was found.
    pub launcher: Launcher,
    /// Placeholder values.
    pub env: PathEnv,
    /// Placeholder patterns: a file, a directory (recursive) or a glob.
    pub patterns: Vec<String>,
    /// Patterns never captured, replaced or removed.
    pub excludes: Vec<String>,
    /// For the process watcher.
    pub hints: ProcessHints,
}
