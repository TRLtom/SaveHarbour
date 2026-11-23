//! Combine installs, manifest and user overrides into backup candidates.

use super::{Install, InstallKind, installs};
use crate::config::{Config, GameOverride};
use crate::error::Result;
use crate::manifest::Manifest;
use crate::model::{Launcher, SaveSet};
use crate::platform::Host;
use crate::resolve::{Scan, save_set, scan};
use std::collections::BTreeSet;
use std::path::PathBuf;

/// A game on this device that has (or may have) saves.
#[derive(Debug)]
pub struct Candidate {
    /// Where its saves are.
    pub set: SaveSet,
    /// Files found, or why they could not be listed.
    pub scan: Result<Scan>,
    /// Steam Cloud already syncs it (§5).
    pub steam_cloud: bool,
    /// The manifest lists registry saves, which v1 cannot back up.
    pub has_registry: bool,
    /// Excluded by the user, or by default because of Steam Cloud.
    pub excluded: bool,
}

/// Result of [`discover`].
#[derive(Debug, Default)]
pub struct Discovery {
    /// Candidates sorted by id, then launcher.
    pub candidates: Vec<Candidate>,
    /// Problems worth showing.
    pub warnings: Vec<String>,
}

/// Find every candidate with save files present, plus every custom game and
/// every candidate whose scan failed (so that failures are visible).
pub fn discover(host: &Host, manifest: &Manifest, config: &Config) -> Discovery {
    let found = installs(host);
    let mut out = Discovery { warnings: found.warnings, ..Discovery::default() };
    for i in &found.installs {
        let Some(title) = match_title(manifest, i) else { continue };
        out.add(host, manifest, config, i, title);
    }
    for (id, over) in &config.games {
        let located = out.candidates.iter().any(|c| &c.set.game_id == id);
        if located || over.paths.is_empty() {
            continue;
        }
        let title = over.name.clone().or_else(|| manifest.title_for_id(id).map(str::to_owned));
        let title = title.unwrap_or_else(|| id.clone());
        let install = manual_install(&title);
        // Only the user's own paths: there is no install to resolve against.
        let set = save_set(&install, None, id.clone(), title, over, host);
        out.push(set, over, false, false);
    }
    out.candidates
        .sort_by(|a, b| (&a.set.game_id, a.set.launcher).cmp(&(&b.set.game_id, b.set.launcher)));
    // One install may be listed twice (e.g. two Steam users' shortcuts).
    out.candidates.dedup_by(|a, b| a.set == b.set);
    drop_subsets(&mut out.candidates);
    out
}

/// A Proton game's `<base>` saves are also visible through the native view of
/// the same install. Keep only the view that sees everything.
fn drop_subsets(all: &mut Vec<Candidate>) {
    let paths = |c: &Candidate| -> Option<BTreeSet<PathBuf>> {
        Some(c.scan.as_ref().ok()?.files.iter().map(|f| f.path.clone()).collect())
    };
    let seen: Vec<_> =
        all.iter().map(|c| (c.set.game_id.clone(), c.set.launcher, paths(c))).collect();
    let mut i = 0;
    all.retain(|_| {
        let (id, launcher, mine) = &seen[i];
        i += 1;
        let Some(mine) = mine else { return true };
        !seen.iter().any(|(other_id, other, theirs)| {
            other_id == id
                && theirs
                    .as_ref()
                    .is_some_and(|t| mine.is_subset(t) && (mine != t || other > launcher))
        })
    });
}

impl Discovery {
    fn add(&mut self, host: &Host, m: &Manifest, config: &Config, i: &Install, title: &str) {
        let Some(game) = m.get(title) else { return };
        let id = m.game_id(title);
        let over = config.game(&id);
        let set = save_set(i, Some(game), id, title.to_owned(), &over, host);
        let cloud = game.cloud.steam && i.store == "steam";
        self.push(set, &over, cloud, !game.registry.is_empty());
    }

    fn push(&mut self, set: SaveSet, over: &GameOverride, steam_cloud: bool, has_registry: bool) {
        let result = scan(&set);
        let present = match &result {
            Ok(s) => !s.files.is_empty() || !s.skipped.is_empty(),
            Err(_) => true,
        };
        if present || over.name.is_some() || !over.paths.is_empty() {
            self.candidates.push(Candidate {
                set,
                scan: result,
                steam_cloud,
                has_registry,
                excluded: over.exclude.unwrap_or(steam_cloud),
            });
        }
    }
}

fn manual_install(title: &str) -> Install {
    Install {
        launcher: Launcher::Manual,
        store: "other",
        title: title.to_owned(),
        store_game_id: None,
        install_dir: None,
        root: None,
        kind: InstallKind::Native,
    }
}

fn match_title<'m>(m: &'m Manifest, i: &Install) -> Option<&'m str> {
    let id = i.store_game_id.as_ref().and_then(|s| s.parse::<u64>().ok());
    let by_id = match i.store {
        "steam" => id.and_then(|id| m.by_steam(id)),
        "gog" => id.and_then(|id| m.by_gog(id)),
        _ => None,
    };
    by_id
        .or_else(|| m.by_title(&i.title))
        .or_else(|| m.by_install_dir(i.install_dir.as_ref()?.file_name()?.to_str()?))
}
