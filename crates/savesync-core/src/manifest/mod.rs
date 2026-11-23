//! Ludusavi manifest: typed parse, title/id index, pinned on-disk cache.

mod cache;
#[cfg(feature = "fetch")]
mod http;

pub use cache::{CacheMeta, FetchOutcome, Fetcher, ManifestCache, RefreshResult};
#[cfg(feature = "fetch")]
pub use http::HttpFetcher;

use crate::error::{Error, Result};
use crate::model::{slug, slug_disambiguated};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Commit of `mtkennerly/ludusavi-manifest` used unless the user pins another.
pub const DEFAULT_REV: &str = "139a8458187949232045f77b237efdb18a4aaeaa";

/// URL of the manifest at a revision.
pub fn manifest_url(rev: &str) -> String {
    format!(
        "https://raw.githubusercontent.com/mtkennerly/ludusavi-manifest/{rev}/data/manifest.yaml"
    )
}

/// One manifest game. Unknown fields are ignored; wrong types are an error.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Game {
    /// Save and config locations by placeholder pattern.
    pub files: BTreeMap<String, FileRule>,
    /// Registry locations (unsupported in v1, presence is reported).
    pub registry: BTreeMap<String, serde_yaml_ng::Value>,
    /// Possible install directory names.
    pub install_dir: BTreeMap<String, serde_yaml_ng::Value>,
    /// Steam ids.
    pub steam: StoreId,
    /// GOG ids.
    pub gog: StoreId,
    /// Additional ids.
    pub id: ExtraIds,
    /// Stores with native cloud saves.
    pub cloud: Cloud,
    /// Title this entry is another name for.
    pub alias: Option<String>,
}

/// Tags and constraints of one location.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct FileRule {
    /// `save` and/or `config`.
    pub tags: BTreeSet<String>,
    /// Any one of these must match; empty means always.
    pub when: Vec<Constraint>,
}

/// OS/store constraint.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Constraint {
    /// `windows`, `linux`, `mac`, `dos`.
    pub os: Option<String>,
    /// `steam`, `gog`, `epic`, …
    pub store: Option<String>,
}

/// A store's numeric id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct StoreId {
    /// The id.
    pub id: Option<u64>,
}

/// Further ids of the same game.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ExtraIds {
    /// Extra Steam app ids.
    pub steam_extra: Vec<u64>,
    /// Extra GOG ids.
    pub gog_extra: Vec<u64>,
}

/// Native cloud support flags.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Cloud {
    /// Steam Cloud.
    pub steam: bool,
}

/// Parsed manifest with lookup indexes.
#[derive(Debug, Default)]
pub struct Manifest {
    games: BTreeMap<String, Game>,
    ids: HashMap<String, String>,
    by_id: HashMap<String, String>,
    by_steam: HashMap<u64, String>,
    by_gog: HashMap<u64, String>,
    by_norm: HashMap<String, String>,
    by_dir: HashMap<String, Option<String>>,
}

impl Manifest {
    /// Parse the whole document; any malformed entry rejects it (§8).
    pub fn parse(yaml: &str) -> Result<Self> {
        let games: BTreeMap<String, Game> =
            serde_yaml_ng::from_str(yaml).map_err(|e| Error::parse("manifest", e))?;
        Ok(Self::index(games))
    }

    fn index(games: BTreeMap<String, Game>) -> Self {
        let mut slugs: HashMap<String, usize> = HashMap::new();
        for (t, _) in games.iter().filter(|(_, g)| g.alias.is_none()) {
            *slugs.entry(slug(t)).or_default() += 1;
        }
        let mut m = Self::default();
        for (title, game) in &games {
            let canonical = resolve_alias(&games, title);
            let target = canonical.to_owned();
            m.by_norm.entry(normalise(title)).or_insert_with(|| target.clone());
            if game.alias.is_some() {
                continue;
            }
            let id = match slugs[&slug(title)] {
                1 => slug(title),
                _ => slug_disambiguated(title),
            };
            m.by_id.insert(id.clone(), target.clone());
            m.ids.insert(target.clone(), id);
            for s in game.steam.id.iter().chain(&game.id.steam_extra) {
                m.by_steam.entry(*s).or_insert_with(|| target.clone());
            }
            for s in game.gog.id.iter().chain(&game.id.gog_extra) {
                m.by_gog.entry(*s).or_insert_with(|| target.clone());
            }
            for d in game.install_dir.keys() {
                // Ambiguous directory names must not guess.
                m.by_dir
                    .entry(d.to_lowercase())
                    .and_modify(|v| *v = None)
                    .or_insert(Some(target.clone()));
            }
        }
        m.games = games;
        m
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.games.len()
    }

    /// Whether there are no entries.
    pub fn is_empty(&self) -> bool {
        self.games.is_empty()
    }

    /// Entry by exact title.
    pub fn get(&self, title: &str) -> Option<&Game> {
        self.games.get(title)
    }

    /// Store id for a canonical title.
    pub fn game_id(&self, title: &str) -> String {
        self.ids.get(title).cloned().unwrap_or_else(|| slug(title))
    }

    /// Canonical title for a store id.
    pub fn title_for_id(&self, game_id: &str) -> Option<&str> {
        self.by_id.get(game_id).map(String::as_str)
    }

    /// Canonical title by Steam app id.
    pub fn by_steam(&self, id: u64) -> Option<&str> {
        self.by_steam.get(&id).map(String::as_str)
    }

    /// Canonical title by GOG product id.
    pub fn by_gog(&self, id: u64) -> Option<&str> {
        self.by_gog.get(&id).map(String::as_str)
    }

    /// Canonical title by display name, ignoring case and punctuation.
    pub fn by_title(&self, title: &str) -> Option<&str> {
        if let Some((t, _)) = self.games.get_key_value(title) {
            return Some(resolve_alias(&self.games, t));
        }
        self.by_norm.get(&normalise(title)).map(String::as_str)
    }

    /// Canonical title by install directory name, if unambiguous.
    pub fn by_install_dir(&self, name: &str) -> Option<&str> {
        self.by_dir.get(&name.to_lowercase())?.as_deref()
    }
}

fn resolve_alias<'a>(games: &'a BTreeMap<String, Game>, title: &'a str) -> &'a str {
    let mut t = title;
    for _ in 0..8 {
        match games.get(t).and_then(|g| g.alias.as_deref()) {
            Some(next) if games.contains_key(next) => t = next,
            _ => break,
        }
    }
    t
}

fn normalise(title: &str) -> String {
    title.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}
