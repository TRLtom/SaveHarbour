//! `config.toml`: user overrides and engine settings. Never holds secrets.

use crate::error::{Error, IoExt, Result};
use crate::fsx::Fsx;
use crate::model::valid_id;
use crate::seam::Site;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// User's changes to one game. Wins over the manifest.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GameOverride {
    /// Display name; required for custom games.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Exclude (or force-include) the game. Unset means: excluded only when
    /// Steam Cloud already handles it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclude: Option<bool>,
    /// Ignore the manifest's paths.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub replace: bool,
    /// Extra (or replacement) patterns.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// Patterns never captured, replaced or removed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub exclude_paths: Vec<String>,
}

/// Manifest settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ManifestConfig {
    /// Pinned upstream revision.
    pub rev: Option<String>,
}

/// Store settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct StoreConfig {
    /// Local store folder.
    pub path: Option<PathBuf>,
}

/// Device settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct DeviceConfig {
    /// Display name.
    pub name: Option<String>,
}

/// Parsed configuration. Sections owned by other components are preserved.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Per-game overrides.
    pub games: BTreeMap<String, GameOverride>,
    /// Device settings.
    pub device: DeviceConfig,
    /// Manifest settings.
    pub manifest: ManifestConfig,
    /// Store settings.
    pub store: StoreConfig,
}

impl Config {
    /// Load; a missing file is an empty config, a broken one is an error.
    pub fn load(path: &Path) -> Result<Self> {
        toml::from_str(&read(path)?).map_err(|e| Error::parse("config.toml", e))
    }

    /// Override for a game, or the default.
    pub fn game(&self, id: &str) -> GameOverride {
        self.games.get(id).cloned().unwrap_or_default()
    }

    /// Persist one game's override (or remove it), leaving the rest of the file,
    /// including comments, untouched.
    pub fn save_game(
        &mut self,
        path: &Path,
        fsx: &Fsx,
        id: &str,
        value: Option<GameOverride>,
    ) -> Result<()> {
        if !valid_id(id) {
            return Err(Error::Invalid(format!("game id {id:?}")));
        }
        let mut doc: toml_edit::DocumentMut =
            read(path)?.parse().map_err(|e| Error::parse("config.toml", e))?;
        let games = doc.entry("games").or_insert_with(|| {
            let mut t = toml_edit::Table::new();
            t.set_implicit(true);
            toml_edit::Item::Table(t)
        });
        let games = games
            .as_table_like_mut()
            .ok_or_else(|| Error::parse("config.toml", "[games] is not a table"))?;
        match &value {
            Some(v) => {
                let t = toml_edit::ser::to_document(v).map_err(|e| Error::parse("override", e))?;
                games.insert(id, toml_edit::Item::Table(t.as_table().clone()));
            }
            None => {
                games.remove(id);
            }
        }
        fsx.write_bytes(Site::Config, path, doc.to_string().as_bytes())?;
        match value {
            Some(v) => self.games.insert(id.to_owned(), v),
            None => self.games.remove(id),
        };
        Ok(())
    }
}

fn read(path: &Path) -> Result<String> {
    match fs::read_to_string(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        r => r.at(path),
    }
}

/// A fresh id for a custom game.
pub fn new_custom_id() -> String {
    format!("custom-{}", uuid::Uuid::new_v4())
}
