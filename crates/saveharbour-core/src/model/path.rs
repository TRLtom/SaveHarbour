//! Placeholder paths. Semantics follow Ludusavi (MIT, see NOTICE).

use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

/// Operating system a game *believes* it runs on. A Proton game is `Windows`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[allow(missing_docs)]
pub enum Os {
    Linux,
    Windows,
}

/// Validated portable path: `<placeholder>/component/…`.
///
/// Validation happens on construction *and* deserialisation, so a snapshot from
/// another device can never smuggle in `..` or an absolute path (R9).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct StoredPath(String);

impl StoredPath {
    /// Validate and wrap.
    pub fn new(s: impl Into<String>) -> Result<Self> {
        let s = s.into();
        let mut parts = s.split('/');
        let head_ok = parts.next().and_then(placeholder).is_some();
        let rest: Vec<&str> = parts.collect();
        let bad = |c: &&str| c.is_empty() || *c == "." || *c == ".." || c.contains('\0');
        if !head_ok || rest.is_empty() || rest.iter().any(bad) {
            return Err(Error::Invalid(format!("unsafe stored path {s:?}")));
        }
        Ok(Self(s))
    }

    /// The path as written in snapshots.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for StoredPath {
    type Error = Error;
    fn try_from(s: String) -> Result<Self> {
        Self::new(s)
    }
}

impl From<StoredPath> for String {
    fn from(p: StoredPath) -> String {
        p.0
    }
}

/// `<name>` → `name`.
pub(crate) fn placeholder(component: &str) -> Option<&str> {
    let name = component.strip_prefix('<')?.strip_suffix('>')?;
    (!name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric())).then_some(name)
}

/// What the placeholders mean for one game install on this device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathEnv {
    /// OS the game sees.
    pub os: Os,
    /// Directory placeholders (first path component).
    pub dirs: BTreeMap<String, PathBuf>,
    /// Text placeholders (any later component).
    pub values: BTreeMap<String, String>,
}

impl PathEnv {
    /// Whether names compare case-insensitively (Windows and Wine prefixes).
    pub fn case_insensitive(&self) -> bool {
        self.os == Os::Windows
    }

    /// Directory for a `<placeholder>` component.
    pub fn dir(&self, component: &str) -> Option<&Path> {
        self.dirs.get(placeholder(component)?).map(PathBuf::as_path)
    }

    /// Replace text placeholders in a component. `None` if one is unknown.
    pub fn substitute(&self, component: &str) -> Option<String> {
        let mut out = component.to_owned();
        for (k, v) in &self.values {
            out = out.replace(&format!("<{k}>"), v);
        }
        let unresolved = out.find('<').is_some_and(|i| out[i..].contains('>'));
        (!unresolved).then_some(out)
    }

    /// Map stored paths to concrete paths on this device.
    ///
    /// In a case-insensitive environment an existing on-disk spelling is reused,
    /// unless the stored set itself contains names differing only by case.
    pub fn concretize(&self, stored: &[StoredPath]) -> Result<Vec<PathBuf>> {
        let folded: HashSet<String> = stored.iter().map(|p| p.0.to_lowercase()).collect();
        let reuse_spelling = self.case_insensitive() && folded.len() == stored.len();
        let out: Vec<PathBuf> =
            stored.iter().map(|p| self.concrete(p, reuse_spelling)).collect::<Result<_>>()?;
        let key = |p: &PathBuf| match cfg!(windows) {
            true => PathBuf::from(p.to_string_lossy().to_lowercase()),
            false => p.clone(),
        };
        let mut seen = HashSet::new();
        for p in &out {
            if !seen.insert(key(p)) {
                return Err(Error::Invalid(format!("two snapshot files map to {}", p.display())));
            }
        }
        Ok(out)
    }

    fn concrete(&self, stored: &StoredPath, reuse_spelling: bool) -> Result<PathBuf> {
        let mut parts = stored.0.split('/');
        let head = parts.next().unwrap_or_default();
        let mut path = self
            .dir(head)
            .ok_or_else(|| Error::Invalid(format!("{head} has no location on this device")))?
            .to_owned();
        for part in parts {
            // Only a whole-component placeholder is meaningful in a stored path;
            // anything else is a literal file name that may contain '<'.
            let name = match placeholder(part) {
                Some(key) => self.values.get(key).cloned().ok_or_else(|| {
                    Error::Invalid(format!(
                        "{part} is not known on this device; run the game once, then retry"
                    ))
                })?,
                None => part.to_owned(),
            };
            check_component(&name)?;
            let exact = path.join(&name);
            // On a case-insensitive filesystem the lowercase spelling of an existing
            // directory still opens, so "does the exact path exist?" is not a usable
            // test for "should I look up the on-disk spelling?". Always ask the
            // directory: find_case_insensitive returns None when nothing matches, in
            // which case the literal name is correct (the entry is created on restore).
            path = match reuse_spelling {
                true => find_case_insensitive(&path, &name).unwrap_or(exact),
                false => exact,
            };
        }
        Ok(path)
    }

    /// Express a user-supplied path or glob with placeholders, so it stays valid
    /// on other devices. Accepts `<placeholder>/…`, `~/…` and absolute paths.
    pub fn to_pattern(&self, input: &str) -> Result<String> {
        let input = if cfg!(windows) { input.replace('\\', "/") } else { input.to_owned() };
        let input = input.trim_end_matches('/');
        // Windows verbatim form, `\\?\C:\…`.
        let input = input.strip_prefix("//?/").unwrap_or(input);
        let pattern = if input.starts_with('<') {
            input.to_owned()
        } else if let Some(rest) = input.strip_prefix("~/") {
            format!("<home>/{rest}")
        } else {
            // A folder that contains the home or any other well-known folder.
            let swallows = |d: &PathBuf| d.parent().is_some() && d.starts_with(input);
            if self.dirs.values().any(swallows) {
                return Err(Error::Invalid(format!("{input} is too broad to be a save location")));
            }
            let best = self
                .dirs
                .iter()
                .filter(|(k, _)| *k != "abs" && !k.starts_with("drive"))
                .filter_map(|(k, d)| {
                    let d = d.to_string_lossy().replace('\\', "/");
                    let rest = input.strip_prefix(d.as_str())?.strip_prefix('/')?;
                    Some((d.len(), format!("<{k}>/{rest}")))
                })
                .max_by_key(|(len, _)| *len);
            match best {
                Some((_, p)) => p,
                None => absolute_pattern(input)?,
            }
        };
        StoredPath::new(pattern.clone())?;
        if is_too_broad(&pattern) {
            return Err(Error::Invalid(format!("{pattern} is too broad to be a save location")));
        }
        Ok(pattern)
    }
}

fn absolute_pattern(input: &str) -> Result<String> {
    if let Some(rest) = input.strip_prefix('/') {
        return Ok(format!("<abs>/{rest}"));
    }
    let b = input.as_bytes();
    if b.len() > 3 && b[0].is_ascii_alphabetic() && &b[1..3] == b":/" {
        return Ok(format!("<drive{}>/{}", b[0].to_ascii_uppercase() as char, &input[3..]));
    }
    Err(Error::Invalid(format!("{input:?} is not an absolute path")))
}

/// Patterns that would sweep up far more than one game's saves.
pub(crate) fn is_too_broad(pattern: &str) -> bool {
    const BROAD: &[&str] = &[
        "<home>/.config",
        "<home>/.local",
        "<home>/.local/share",
        "<home>/AppData",
        "<home>/AppData/Local",
        "<home>/AppData/LocalLow",
        "<home>/AppData/Roaming",
        "<home>/Desktop",
        "<home>/Documents",
        "<home>/Documents/My Games",
        "<home>/Documents/*",
        "<home>/Saved Games",
        "<home>/Downloads",
        "<winDocuments>/My Games",
        "<root>/userdata",
        "<abs>/home",
        "<abs>/run/media",
    ];
    let generic = |c: &str| {
        !c.chars().any(char::is_alphanumeric) || c == "<storeUserId>" || c == "<osUserName>"
    };
    pattern.split('/').skip(1).all(generic) || BROAD.iter().any(|b| b.eq_ignore_ascii_case(pattern))
}

/// Reject names that are not a single, writable component on this OS.
pub(crate) fn check_component(name: &str) -> Result<()> {
    let generic = name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0']);
    let windows = cfg!(windows)
        && (name.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
            || name.ends_with([' ', '.'])
            || super::is_windows_reserved(name));
    if generic || windows {
        return Err(Error::Invalid(format!("{name:?} is not a usable file name here")));
    }
    Ok(())
}

/// On-disk path of the entry of `dir` called `name`, ignoring case. An entry
/// spelled exactly like `name` wins over one that differs in case.
///
/// Scan and restore must both resolve names through this, or they disagree about
/// which file is which: on a case-insensitive filesystem the wrong spelling opens
/// too, and where both spellings exist the choice has to be the same.
pub(crate) fn find_case_insensitive(dir: &Path, name: &str) -> Option<PathBuf> {
    let want = name.to_lowercase();
    let mut hits: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().to_lowercase() == want)
        .map(|e| e.path())
        .collect();
    hits.sort_by_key(|p| (p.file_name() != Some(name.as_ref()), p.clone()));
    hits.into_iter().next()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(home: &str) -> PathEnv {
        PathEnv {
            os: Os::Linux,
            dirs: BTreeMap::from([
                ("home".into(), home.into()),
                ("xdgData".into(), format!("{home}/.local/share").into()),
                ("abs".into(), "/".into()),
            ]),
            values: BTreeMap::from([("osUserName".into(), "deck".into())]),
        }
    }

    #[test]
    fn unsafe_stored_paths_are_rejected() {
        for bad in [
            "",
            "/etc/passwd",
            "home/x",
            "<home>",
            "<home>/",
            "<home>/../x",
            "<home>/a//b",
            "<home>/./x",
            "<>/x",
            "<home>/a\0b",
            "<ho me>/x",
        ] {
            assert!(StoredPath::new(bad).is_err(), "{bad:?}");
            assert!(serde_json::from_value::<StoredPath>(bad.into()).is_err(), "{bad:?}");
        }
        assert!(StoredPath::new("<home>/a b/ü.sav").is_ok());
    }

    #[test]
    fn user_paths_become_placeholders() {
        let e = env("/home/deck");
        assert_eq!(e.to_pattern("~/x/*.sav").unwrap(), "<home>/x/*.sav");
        assert_eq!(e.to_pattern("/home/deck/.local/share/g/").unwrap(), "<xdgData>/g");
        assert_eq!(e.to_pattern("/mnt/g/save").unwrap(), "<abs>/mnt/g/save");
        for bad in ["~/", "/home/deck", "~/*", "~/Documents", "rel/path", "/home/deck/../x"] {
            assert!(e.to_pattern(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn windows_paths_become_drive_patterns() {
        assert_eq!(absolute_pattern("d:/Games/x").unwrap(), "<driveD>/Games/x");
    }

    #[test]
    fn text_placeholders_resolve_or_fail() {
        let e = env("/h");
        let p = |s: &str| StoredPath::new(s).unwrap();
        assert_eq!(
            e.concretize(&[p("<home>/<osUserName>/a")]).unwrap(),
            [PathBuf::from("/h/deck/a")]
        );
        assert!(e.concretize(&[p("<home>/<storeUserId>/a")]).is_err());
        assert!(e.concretize(&[p("<winAppData>/a")]).is_err());
    }

    #[test]
    fn case_is_reused_only_when_unambiguous() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir(t.path().join("Saves")).unwrap();
        let mut e = env(t.path().to_str().unwrap());
        e.os = Os::Windows;
        let p = |s: &str| StoredPath::new(s).unwrap();
        assert_eq!(e.concretize(&[p("<home>/saves/a")]).unwrap(), [t.path().join("Saves/a")]);
        if cfg!(unix) {
            let both = e.concretize(&[p("<home>/saves/a"), p("<home>/saves/A")]).unwrap();
            assert_eq!(both, [t.path().join("saves/a"), t.path().join("saves/A")]);
        }
    }
}
