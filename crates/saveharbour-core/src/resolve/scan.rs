//! Enumerate a save set's files on disk. Never opens or changes anything (S7).

use super::matcher::{Part, compile, covers, name_matches};
use crate::error::{Error, IoExt, Result};
use crate::fsx::is_engine_name;
use crate::model::{SaveSet, StoredPath, find_case_insensitive, placeholder};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, Metadata};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// A save file that exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveFile {
    /// Portable path.
    pub stored: StoredPath,
    /// Real path.
    pub path: PathBuf,
    /// Size in bytes.
    pub size: u64,
    /// Modification time.
    pub mtime: SystemTime,
}

/// Why something under a save root is not captured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SkipReason {
    /// Symbolic links below a save root are never followed.
    Symlink,
    /// Socket, FIFO, device.
    Special,
}

/// Something under a save root that is not captured. Always reported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Skipped {
    /// Real path.
    pub path: PathBuf,
    /// Why.
    pub reason: SkipReason,
}

/// Result of [`scan`].
#[derive(Debug, Clone, Default)]
pub struct Scan {
    /// Files, sorted by path.
    pub files: Vec<LiveFile>,
    /// What was left out.
    pub skipped: Vec<Skipped>,
    /// The store user id, when exactly one was seen.
    pub store_user_id: Option<String>,
}

impl Scan {
    /// Total bytes.
    pub fn total_size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
}

struct Hit {
    /// Stored form, `<storeUserId>` still literal where `user_id` applies.
    stored: Vec<String>,
    user_id: Option<(usize, String)>,
    meta: Metadata,
}

struct Walker<'a> {
    set: &'a SaveSet,
    hits: BTreeMap<PathBuf, Hit>,
    skipped: Vec<Skipped>,
}

/// Find every save file of `set`. An unreadable directory is an error rather
/// than a silently partial result.
pub fn scan(set: &SaveSet) -> Result<Scan> {
    let mut w = Walker { set, hits: BTreeMap::new(), skipped: Vec::new() };
    for pattern in &set.patterns {
        let Some((base, parts)) = compile(&set.env, pattern) else { continue };
        check_online(set, pattern, base)?;
        let mut comps: Vec<&str> = pattern.split('/').collect();
        let stored = vec![comps.remove(0).to_owned()];
        w.expand(base, &stored, &parts, &comps, None, false)?;
    }
    let ids: BTreeSet<&String> =
        w.hits.values().filter_map(|h| Some(&h.user_id.as_ref()?.1)).collect();
    let only_id = (ids.len() == 1).then(|| ids.into_iter().next().cloned()).flatten();
    let mut out = Scan { skipped: w.skipped, store_user_id: only_id.clone(), ..Scan::default() };
    for (path, mut hit) in w.hits {
        // With several accounts the literal id is kept so they cannot collide.
        if let (Some((i, _)), Some(_)) = (&hit.user_id, &only_id) {
            hit.stored[*i] = "<storeUserId>".into();
        }
        out.files.push(LiveFile {
            stored: StoredPath::new(hit.stored.join("/"))?,
            size: hit.meta.len(),
            mtime: hit.meta.modified().at(&path)?,
            path,
        });
    }
    Ok(out)
}

/// R12: a vanished library must not look like "all saves deleted".
fn check_online(set: &SaveSet, pattern: &str, base: &Path) -> Result<()> {
    let head = pattern.split('/').next().unwrap_or_default();
    if matches!(head, "<base>" | "<root>") && !base.is_dir() {
        return Err(Error::Offline(format!("{}: {}", set.title, base.display())));
    }
    if head == "<abs>" || head.starts_with("<drive") {
        let (_, parts) = compile(&set.env, pattern).unwrap_or((base, Vec::new()));
        let dir = parts.iter().take(parts.len().saturating_sub(1)).map_while(|p| match p {
            Part::Literal(l) => Some(l),
            _ => None,
        });
        let dir = dir.fold(base.to_owned(), |d, c| d.join(c));
        if !dir.is_dir() {
            return Err(Error::Offline(format!("{}: {}", set.title, dir.display())));
        }
    }
    Ok(())
}

impl Walker<'_> {
    fn excluded(&self, path: &Path) -> bool {
        self.set.excludes.iter().any(|p| covers(&self.set.env, p, path))
    }

    /// `dynamic` is true once a wildcard was crossed: from then on symlinks are
    /// not followed. Literal components may be symlinks the user set up.
    fn expand(
        &mut self,
        path: &Path,
        stored: &[String],
        parts: &[Part],
        raw: &[&str],
        user_id: Option<(usize, String)>,
        dynamic: bool,
    ) -> Result<()> {
        let Some((part, rest)) = parts.split_first() else {
            return self.take(path, stored, user_id, dynamic);
        };
        match part {
            Part::Literal(name) => {
                let exact = path.join(name);
                // Ask the directory first: on a case-insensitive filesystem `exact`
                // exists even when the entry is spelled differently.
                let on_disk = match self.set.env.case_insensitive() {
                    true => find_case_insensitive(path, name),
                    false => None,
                };
                let next = match on_disk {
                    Some(p) => p,
                    None if exists(&exact)? => exact,
                    None => return Ok(()),
                };
                if dynamic && self.skip_link(&next)? {
                    return Ok(());
                }
                // A whole-component placeholder stays one in the stored path.
                let keep = matches!(placeholder(raw[0]), Some("osUserName" | "storeGameId"));
                let comp = if keep { raw[0].to_owned() } else { utf8_name(&next)?.to_owned() };
                self.expand(&next, &push(stored, comp), rest, &raw[1..], user_id, dynamic)
            }
            Part::Any => {
                self.expand(path, stored, rest, &raw[1..], user_id.clone(), true)?;
                for next in read_dir(path)? {
                    if next.is_dir() && !self.ignored(&next) && !self.skip_link(&next)? {
                        let st = push(stored, utf8_name(&next)?.to_owned());
                        self.expand(&next, &st, parts, raw, user_id.clone(), true)?;
                    }
                }
                Ok(())
            }
            Part::Wild(_) | Part::UserId => {
                for next in read_dir(path)? {
                    let name = next.file_name().unwrap_or_default().to_string_lossy();
                    if self.ignored(&next) || !name_matches(&self.set.env, part, &name) {
                        continue;
                    }
                    if self.excluded(&next) || self.skip_link(&next)? {
                        continue;
                    }
                    let name = utf8_name(&next)?.to_owned();
                    let id = match part {
                        Part::UserId => Some((stored.len(), name.clone())),
                        _ => user_id.clone(),
                    };
                    self.expand(&next, &push(stored, name), rest, &raw[1..], id, true)?;
                }
                Ok(())
            }
        }
    }

    fn take(
        &mut self,
        path: &Path,
        stored: &[String],
        user_id: Option<(usize, String)>,
        dynamic: bool,
    ) -> Result<()> {
        if self.excluded(path) || self.ignored(path) || (dynamic && self.skip_link(path)?) {
            return Ok(());
        }
        let meta = match fs::metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e).at(path),
        };
        if meta.is_dir() {
            for next in read_dir(path)? {
                if self.ignored(&next) || self.excluded(&next) {
                    continue;
                }
                let st = push(stored, utf8_name(&next)?.to_owned());
                self.take(&next, &st, user_id.clone(), true)?;
            }
        } else if path.symlink_metadata().at(path)?.is_symlink() {
            // Replacing a symlinked *file* would break the user's link.
            self.skip(path, SkipReason::Symlink);
        } else if meta.is_file() {
            self.hits.entry(path.to_owned()).or_insert(Hit {
                stored: stored.to_vec(),
                user_id,
                meta,
            });
        } else {
            self.skip(path, SkipReason::Special);
        }
        Ok(())
    }

    fn ignored(&self, path: &Path) -> bool {
        path.file_name().is_some_and(|n| is_engine_name(&n.to_string_lossy()))
    }

    fn skip_link(&mut self, path: &Path) -> Result<bool> {
        let link = match path.symlink_metadata() {
            Ok(m) => m.is_symlink(),
            Err(e) if e.kind() == ErrorKind::NotFound => false,
            Err(e) => return Err(e).at(path),
        };
        if link {
            self.skip(path, SkipReason::Symlink);
        }
        Ok(link)
    }

    fn skip(&mut self, path: &Path, reason: SkipReason) {
        let s = Skipped { path: path.to_owned(), reason };
        if !self.skipped.contains(&s) {
            self.skipped.push(s);
        }
    }
}

fn push(stored: &[String], comp: String) -> Vec<String> {
    let mut v = stored.to_vec();
    v.push(comp);
    v
}

fn exists(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(false),
        // E.g. a literal name that is illegal on Windows.
        Err(e) if matches!(e.kind(), ErrorKind::InvalidFilename | ErrorKind::InvalidInput) => {
            Ok(false)
        }
        Err(e) => Err(e).at(path),
    }
}

fn read_dir(path: &Path) -> Result<Vec<PathBuf>> {
    let iter = match fs::read_dir(path) {
        Ok(i) => i,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(Vec::new());
        }
        Err(e) => return Err(e).at(path),
    };
    let mut out =
        iter.map(|e| e.map(|e| e.path())).collect::<std::io::Result<Vec<_>>>().at(path)?;
    out.sort();
    Ok(out)
}

/// The file name as it will be stored. Names that could not be restored
/// faithfully are refused rather than captured wrongly.
fn utf8_name(path: &Path) -> Result<&str> {
    let name = path.file_name().and_then(|n| n.to_str()).ok_or_else(|| {
        Error::Invalid(format!("file name is not valid Unicode: {}", path.display()))
    })?;
    match placeholder(name) {
        Some(_) => Err(Error::Invalid(format!("file name looks like a placeholder: {name}"))),
        None => Ok(name),
    }
}
