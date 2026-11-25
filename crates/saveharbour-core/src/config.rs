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
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ManifestConfig {
    /// Pinned upstream revision.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rev: Option<String>,
}

/// Store settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StoreConfig {
    /// Local store folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
}

/// Device settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceConfig {
    /// Display name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Which snapshots the desktop app prunes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RetentionChoice {
    /// None.
    #[default]
    KeepAll,
    /// All but the latest, see [`crate::store::Retention::Free`].
    Free,
}

/// `[desktop]`: settings of the desktop app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DesktopConfig {
    /// Snapshot games when they exit.
    pub auto_snapshot: bool,
    /// Leave the backend alone.
    pub sync_paused: bool,
    /// What to prune.
    pub retention: RetentionChoice,
}

impl Default for DesktopConfig {
    fn default() -> Self {
        Self { auto_snapshot: true, sync_paused: false, retention: RetentionChoice::KeepAll }
    }
}

/// Kind of storage backend.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackendKind {
    /// The local store only.
    #[default]
    Local,
    /// WebDAV, through rclone.
    Webdav,
    /// S3-compatible, through rclone.
    S3,
}

/// `[backend]`. Secrets are referred to by `credential_ref`, never stored here.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackendConfig {
    /// Which backend.
    pub kind: BackendKind,
    /// Server URL.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// S3 bucket.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bucket: Option<String>,
    /// Folder within the bucket or share.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    /// S3 region.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    /// rclone's name for the S3 provider; `Other` if unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// rclone's name for the WebDAV server software; `other` if unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    /// Name of the credentials, e.g. `saveharbour/s3/default`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential_ref: Option<String>,
    /// Keys this version does not know. Values are dropped: they may be secrets.
    #[serde(flatten, skip_serializing)]
    pub unknown: BTreeMap<String, serde::de::IgnoredAny>,
}

impl BackendConfig {
    /// Check that the section is complete and holds no secrets.
    pub fn validate(&self) -> Result<()> {
        let bad = |why: String| Err(Error::Invalid(format!("[backend]: {why}")));
        if let Some(key) = self.unknown.keys().next() {
            return bad(format!(
                "unknown setting `{key}`; secrets do not belong in config.toml, use credential_ref"
            ));
        }
        if self.kind == BackendKind::Local {
            return Ok(());
        }
        // The values are not repeated: a URL may have a password in it.
        let Some(rest) = self
            .endpoint
            .as_deref()
            .and_then(|e| e.strip_prefix("https://").or_else(|| e.strip_prefix("http://")))
        else {
            return bad("endpoint must be an http(s) URL".into());
        };
        let plain = |s: &str| s.chars().all(|c| c.is_ascii_graphic());
        if rest.is_empty() || !plain(rest) || rest.contains(['@', '?', '#']) {
            return bad("endpoint must be a plain URL without user, password or query".into());
        }
        if self.kind == BackendKind::S3 && !self.bucket.as_deref().is_some_and(valid_bucket) {
            return bad("bucket is missing or not a valid bucket name".into());
        }
        let prefix = self.prefix.as_deref().unwrap_or_default();
        crate::backend::check_prefix(prefix.trim_matches('/'))
            .map_err(|_| Error::Invalid("[backend]: prefix is not usable".into()))?;
        let word = |s: &str| {
            !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        };
        for v in [&self.region, &self.provider, &self.vendor].into_iter().flatten() {
            if !word(v) {
                return bad("region, provider and vendor must be simple names".into());
            }
        }
        match &self.credential_ref {
            Some(r) => crate::credentials::check_ref(r),
            None => bad("credential_ref is missing".into()),
        }
    }
}

fn valid_bucket(b: &str) -> bool {
    !b.is_empty()
        && !b.contains("..")
        && b.bytes().all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c))
}

/// Parsed configuration. Sections owned by other components are preserved.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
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
    /// Desktop app.
    pub desktop: DesktopConfig,
    /// Remote storage. Not validated on load, so that a bad entry cannot get in
    /// the way of local backups; see [`BackendConfig::validate`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend: Option<BackendConfig>,
}

impl Config {
    /// Load; a missing file is an empty config, a broken one is an error.
    pub fn load(path: &Path) -> Result<Self> {
        toml::from_str(&read(path)?).map_err(|e| Error::parse("config.toml", e.message()))
    }

    /// Override for a game, or the default.
    pub fn game(&self, id: &str) -> GameOverride {
        self.games.get(id).cloned().unwrap_or_default()
    }

    /// Persist `[backend]`, leaving the rest of the file untouched.
    pub fn save_backend(&mut self, path: &Path, fsx: &Fsx, value: BackendConfig) -> Result<()> {
        value.validate()?;
        let mut doc = parse_document(path)?;
        let t = toml_edit::ser::to_document(&value).map_err(|e| Error::parse("backend", e))?;
        doc.insert("backend", toml_edit::Item::Table(t.as_table().clone()));
        fsx.write_bytes(Site::Config, path, doc.to_string().as_bytes())?;
        self.backend = Some(value);
        Ok(())
    }

    /// Persist `[desktop]`, leaving the rest of the file untouched.
    pub fn save_desktop(&mut self, path: &Path, fsx: &Fsx, value: DesktopConfig) -> Result<()> {
        let mut doc = parse_document(path)?;
        let t = toml_edit::ser::to_document(&value).map_err(|e| Error::parse("desktop", e))?;
        doc.insert("desktop", toml_edit::Item::Table(t.as_table().clone()));
        fsx.write_bytes(Site::Config, path, doc.to_string().as_bytes())?;
        self.desktop = value;
        Ok(())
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
        let mut doc: toml_edit::DocumentMut = parse_document(path)?;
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

/// Without toml's source snippet, which could quote something secret.
fn parse_document(path: &Path) -> Result<toml_edit::DocumentMut> {
    read(path)?.parse().map_err(|e: toml_edit::TomlError| Error::parse("config.toml", e.message()))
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
