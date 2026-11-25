//! Plain data types shared by every module.

mod path;
mod save_set;
mod snapshot;

pub use path::{Os, PathEnv, StoredPath};
pub(crate) use path::{find_case_insensitive, is_too_broad, placeholder};
pub use save_set::{Launcher, ProcessHints, SaveSet};
pub(crate) use snapshot::same_files;
pub use snapshot::{FileEntry, Hash, Head, Snapshot, Trigger};

/// A fresh ULID string.
pub fn new_ulid() -> String {
    ulid::Ulid::generate().to_string()
}

/// Derive the stable `game_id` for a manifest title, e.g. `Hades II` → `hades-ii`.
///
/// A title that loses information when slugged (non-ASCII letters, nothing left,
/// a reserved device name, over-long) gets a short hash suffix so that it stays
/// unique and is a safe directory name on every OS.
pub fn slug(title: &str) -> String {
    let mut out = String::new();
    let mut lossy = false;
    for c in title.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else {
            lossy |= c.is_alphanumeric();
            // Apostrophes vanish so "Alwa's" becomes "alwas".
            if !matches!(c, '\'' | '’') && !out.is_empty() && !out.ends_with('-') {
                out.push('-');
            }
        }
    }
    let mut out = out.trim_end_matches('-').to_owned();
    if out.len() > 80 {
        out.truncate(80);
        lossy = true;
    }
    if lossy || out.is_empty() || is_windows_reserved(&out) || out.starts_with("custom-") {
        let hash = blake3::hash(title.as_bytes()).to_hex();
        let stem = if out.is_empty() { "game" } else { &out };
        return format!("{stem}-{}", &hash[..8]);
    }
    out
}

/// A title's slug with a hash suffix, used when two titles share a slug.
pub fn slug_disambiguated(title: &str) -> String {
    format!("{}-{}", slug(title), &blake3::hash(title.as_bytes()).to_hex()[..8])
}

/// Check that a game id is safe to use as a directory name.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !is_windows_reserved(id)
}

pub(crate) fn is_windows_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end().to_ascii_lowercase();
    matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
        || (stem.len() == 4
            && (stem.starts_with("com") || stem.starts_with("lpt"))
            && stem.as_bytes()[3].is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs() {
        assert_eq!(slug("Hades II"), "hades-ii");
        assert_eq!(slug("Alwa's Awakening"), "alwas-awakening");
        assert_eq!(slug("  -- Foo!!"), "foo");
        assert!(slug("原神").starts_with("game-"));
        assert_ne!(slug("原神"), slug("崩坏"));
        assert!(slug("CON").starts_with("con-"));
        for t in ["原神", "CON", "..", "custom-x", "../../etc"] {
            assert!(valid_id(&slug(t)), "{t}");
        }
        assert!(!valid_id("../x"));
    }
}
