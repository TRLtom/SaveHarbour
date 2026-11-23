//! Pure matching of concrete paths against placeholder patterns.

use crate::model::{PathEnv, SaveSet, placeholder};
use glob::{MatchOptions, Pattern};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// One component of a pattern, with placeholders substituted.
#[derive(Debug)]
pub(super) enum Part {
    Literal(String),
    Wild(Pattern),
    /// `<storeUserId>` as a whole component.
    UserId,
    /// `**`
    Any,
}

/// Split a pattern into its base directory and the remaining parts. `None` if it
/// cannot be resolved on this device.
pub(super) fn compile<'e>(env: &'e PathEnv, pattern: &str) -> Option<(&'e Path, Vec<Part>)> {
    let mut comps = pattern.split('/');
    let base = env.dir(comps.next()?)?;
    let parts = comps.map(|c| part(env, c)).collect::<Option<Vec<_>>>()?;
    Some((base, parts))
}

fn part(env: &PathEnv, c: &str) -> Option<Part> {
    if c == "**" {
        return Some(Part::Any);
    }
    if placeholder(c) == Some("storeUserId") && !env.values.contains_key("storeUserId") {
        return Some(Part::UserId);
    }
    let (c, wild_id) = match c.contains("<storeUserId>") && !env.values.contains_key("storeUserId")
    {
        true => (c.replace("<storeUserId>", "*"), true),
        false => (c.to_owned(), false),
    };
    let c = env.substitute(&c)?;
    if wild_id || c.contains(['*', '?', '[']) {
        // An unparsable glob such as "save[" is just a literal name.
        return Some(Pattern::new(&c).map_or(Part::Literal(c), Part::Wild));
    }
    Some(Part::Literal(c))
}

pub(super) fn name_matches(env: &PathEnv, part: &Part, name: &str) -> bool {
    let ci = env.case_insensitive();
    match part {
        Part::Any | Part::UserId => true,
        Part::Literal(l) => l == name || (ci && l.to_lowercase() == name.to_lowercase()),
        Part::Wild(p) => {
            let opts = MatchOptions { case_sensitive: !ci, ..MatchOptions::new() };
            // "[" may also be meant literally: "profile[0].sav".
            p.matches_with(name, opts) || p.as_str() == name
        }
    }
}

/// Whether `pattern` selects `path`, directly or via a directory above it.
pub fn covers(env: &PathEnv, pattern: &str, path: &Path) -> bool {
    let Some((base, parts)) = compile(env, pattern) else { return false };
    let Ok(rest) = path.strip_prefix(base) else { return false };
    let names: Vec<&OsStr> = rest.iter().collect();
    covers_parts(env, &parts, &names)
}

fn covers_parts(env: &PathEnv, parts: &[Part], names: &[&OsStr]) -> bool {
    match (parts, names) {
        ([], _) => true,
        ([Part::Any, rest @ ..], _) => {
            (0..=names.len()).any(|i| covers_parts(env, rest, &names[i..]))
        }
        ([p, rest @ ..], [n, names @ ..]) => {
            n.to_str().is_some_and(|n| name_matches(env, p, n)) && covers_parts(env, rest, names)
        }
        (_, []) => false,
    }
}

/// Deepest existing literal directory of the pattern covering `dest`: the save
/// root, used for staging so that renames stay on one filesystem. `None` if no
/// pattern covers `dest`.
pub fn staging_root(set: &SaveSet, dest: &Path) -> Option<PathBuf> {
    let pattern = set.patterns.iter().find(|p| covers(&set.env, p, dest))?;
    let (base, parts) = compile(&set.env, pattern)?;
    let rest = dest.strip_prefix(base).ok()?;
    let mut root = base.to_owned();
    for (part, name) in parts.iter().zip(rest) {
        let next = root.join(name);
        if !matches!(part, Part::Literal(_)) || next == dest || !next.is_dir() {
            break;
        }
        root = next;
    }
    Some(root)
}
