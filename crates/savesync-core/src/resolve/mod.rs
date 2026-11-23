//! Turn an install plus a manifest entry into a [`SaveSet`], and a [`SaveSet`]
//! into the files that exist. Read-only.

mod matcher;
mod scan;

pub use matcher::{covers, staging_root};
pub use scan::{LiveFile, Scan, SkipReason, Skipped, scan};

use crate::config::GameOverride;
use crate::discovery::{Install, InstallKind};
use crate::manifest::{FileRule, Game};
use crate::model::{Os, PathEnv, SaveSet, StoredPath};
use crate::platform::Host;

/// Placeholder values for an install.
pub fn install_env(install: &Install, host: &Host) -> PathEnv {
    let mut env = match &install.kind {
        InstallKind::Native => host.native_env(),
        InstallKind::Prefix(p) => host.prefix_env(p),
    };
    if let Some(d) = &install.install_dir {
        env.dirs.insert("base".into(), d.clone());
        if let Some(n) = d.file_name().and_then(|n| n.to_str()) {
            env.values.insert("game".into(), n.to_owned());
        }
    }
    if let Some(r) = &install.root {
        env.dirs.insert("root".into(), r.clone());
    }
    if let Some(id) = &install.store_game_id {
        env.values.insert("storeGameId".into(), id.clone());
    }
    env
}

/// Save patterns of a manifest entry that apply to this OS and store.
pub fn manifest_patterns(game: &Game, os: Os, store: &str) -> Vec<String> {
    game.files
        .iter()
        .filter(|(_, r)| r.tags.contains("save") && rule_applies(r, os, store))
        .filter_map(|(p, _)| clean_pattern(p))
        .collect()
}

fn rule_applies(rule: &FileRule, os: Os, store: &str) -> bool {
    let os = match os {
        Os::Linux => "linux",
        Os::Windows => "windows",
    };
    rule.when.is_empty()
        || rule.when.iter().any(|c| {
            c.os.as_deref().is_none_or(|o| o == os) && c.store.as_deref().is_none_or(|s| s == store)
        })
}

/// Normalise a manifest pattern, dropping any that are unsafe or too broad.
fn clean_pattern(p: &str) -> Option<String> {
    let p = p.replace('\\', "/");
    let parts: Vec<&str> = p.split('/').filter(|c| !c.is_empty() && *c != ".").collect();
    let p = parts.join("/");
    let ok = StoredPath::new(p.clone()).is_ok() && !crate::model::is_too_broad(&p);
    ok.then_some(p)
}

/// Build the save set for an install, applying the user's override (which wins
/// over the manifest, FR-4).
pub fn save_set(
    install: &Install,
    game: Option<&Game>,
    game_id: String,
    title: String,
    over: &GameOverride,
    host: &Host,
) -> SaveSet {
    let env = install_env(install, host);
    let mut patterns = match game {
        Some(g) if !over.replace => manifest_patterns(g, env.os, install.store),
        _ => Vec::new(),
    };
    for p in &over.paths {
        if !patterns.contains(p) {
            patterns.push(p.clone());
        }
    }
    SaveSet {
        game_id,
        title,
        launcher: install.launcher,
        env,
        patterns,
        excludes: over.exclude_paths.clone(),
        hints: install.hints(),
    }
}
