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

impl Candidate {
    /// Whether there is something to show: files, or a reason for none.
    pub fn present(&self) -> bool {
        self.scan.as_ref().map_or(true, |s| !s.files.is_empty() || !s.skipped.is_empty())
    }
}

/// Result of [`discover`].
#[derive(Debug, Default)]
pub struct Discovery {
    /// Candidates sorted by id, then launcher.
    pub candidates: Vec<Candidate>,
    /// Problems worth showing.
    pub warnings: Vec<String>,
}

/// Every installed game the manifest or the user gives save locations for,
/// including those without saves yet (a restore target on a new device).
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
    let seen: Vec<_> = all.iter().map(|c| (c.set.clone(), paths(c))).collect();
    let mut i = 0;
    all.retain(|_| {
        let (set, mine) = &seen[i];
        i += 1;
        let Some(mine) = mine else { return true };
        !seen.iter().any(|(other, theirs)| {
            other.game_id == set.game_id
                && set.hints.install_dir.is_some()
                && other.hints.install_dir == set.hints.install_dir
                && theirs.as_ref().is_some_and(|t| {
                    mine.is_subset(t) && (mine != t || other.launcher > set.launcher)
                })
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
        if set.patterns.is_empty() {
            return; // nothing in the manifest applies to this OS and store
        }
        self.candidates.push(Candidate {
            scan: scan(&set),
            set,
            steam_cloud,
            has_registry,
            // Steam Cloud syncing is a warning, not a reason to skip: a save the
            // user expects to be backed up is worse than a duplicate. Opt out
            // with `override exclude`.
            excluded: over.exclude.unwrap_or(false),
        });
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
