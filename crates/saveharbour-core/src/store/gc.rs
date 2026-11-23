//! Prune and mark-and-sweep.
//!
//! Reference counts are derived from the snapshot manifests on every run, never
//! stored, so they cannot drift. If any manifest or head is unreadable nothing
//! is deleted.

use super::{Retention, Store, protected, prunable, read_json};
use crate::error::{Error, Result};
use crate::fsx::TMP_PREFIX;
use crate::model::{Hash, Trigger};
use crate::seam::Site;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use time::{Duration, OffsetDateTime};

/// A blob must have been unreferenced, and untouched, for this long.
pub const GC_GRACE: Duration = Duration::hours(48);
/// Validity of a GC lease.
pub const LEASE_TIME: Duration = Duration::minutes(15);

/// `gc/lease.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lease {
    /// Holder.
    pub device_id: String,
    /// Expiry.
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
}

/// What GC did, or would do.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct GcReport {
    /// Snapshots pruned, as `game/id`.
    pub pruned: Vec<String>,
    /// Blobs deleted.
    pub deleted_blobs: Vec<String>,
    /// Unreferenced blobs still inside the grace period.
    pub waiting_blobs: usize,
    /// Compressed bytes freed.
    pub freed_bytes: u64,
}

type Candidates = BTreeMap<String, i64>;

impl Store {
    /// How many files across all snapshots reference each blob.
    pub fn refcounts(&self) -> Result<HashMap<Hash, usize>> {
        let (snaps, bad) = self.snapshots(None)?;
        if let Some(b) = bad.first() {
            return Err(Error::Integrity(format!("{}: {}", b.path, b.reason)));
        }
        let mut refs = HashMap::new();
        for f in snaps.iter().flat_map(|s| &s.files) {
            *refs.entry(f.hash).or_default() += 1;
        }
        Ok(refs)
    }

    /// Prune snapshots by policy, then delete blobs nothing references.
    /// `in_use` lists snapshot ids needed by interrupted restores.
    pub fn gc(
        &self,
        policy: Retention,
        in_use: &HashSet<String>,
        dry_run: bool,
    ) -> Result<GcReport> {
        if dry_run {
            return self.gc_locked(policy, in_use, true);
        }
        self.acquire_lease()?;
        let report = self.gc_locked(policy, in_use, false);
        let released = self.fsx.remove_file(Site::Gc, &self.lease_path());
        report.and_then(|r| released.map(|()| r))
    }

    /// Free tier: remove this device's automatic snapshots of `game` other than
    /// `keep`. The floor (S11) wins, and as in [`Store::gc`] nothing is removed
    /// if anything is unreadable. Blobs are left to GC. Returns the removed ids.
    pub fn replace_automatic(
        &self,
        game: &str,
        keep: &str,
        in_use: &HashSet<String>,
    ) -> Result<Vec<String>> {
        let (snaps, bad) = self.snapshots(Some(game))?;
        if let Some(b) = bad.first() {
            return Err(Error::Integrity(format!("{}: {}", b.path, b.reason)));
        }
        let mut refs = in_use.clone();
        refs.insert(keep.to_owned());
        for (_, h) in self.all_heads()? {
            refs.insert(h.snapshot_id);
            refs.extend(h.base_id);
        }
        let now = self.clock.now();
        let old: Vec<String> = snaps
            .into_iter()
            .filter(|s| s.trigger == Trigger::Exit && s.device_id == self.device_id)
            .filter(|s| !protected(s, &refs, now))
            .map(|s| s.id)
            .collect();
        if old.is_empty() {
            return Ok(old);
        }
        self.acquire_lease()?;
        let removed = old.iter().try_for_each(|id| {
            self.check_lease()?;
            self.fsx.remove_file(Site::Gc, &self.snapshot_path(game, id)?)
        });
        let released = self.fsx.remove_file(Site::Gc, &self.lease_path());
        removed.and(released).map(|()| old)
    }

    fn gc_locked(
        &self,
        policy: Retention,
        in_use: &HashSet<String>,
        dry_run: bool,
    ) -> Result<GcReport> {
        let now = self.clock.now();
        let mut report = GcReport::default();
        // Fails here, before any deletion, if anything is unreadable.
        self.refcounts()?;
        let mut keep: HashSet<String> = in_use.clone();
        for (_, h) in self.all_heads()? {
            keep.insert(h.snapshot_id);
            keep.extend(h.base_id);
        }
        let (snaps, _) = self.snapshots(None)?;
        let mut games: BTreeMap<String, Vec<_>> = BTreeMap::new();
        for s in snaps {
            games.entry(s.game_id.clone()).or_default().push(s);
        }
        let mut gone = HashSet::new();
        for snaps in games.values() {
            for s in prunable(snaps, policy, &keep, now) {
                if !dry_run {
                    self.check_lease()?;
                    self.fsx.remove_file(Site::Gc, &self.snapshot_path(&s.game_id, &s.id)?)?;
                }
                gone.insert(s.id.clone());
                report.pruned.push(format!("{}/{}", s.game_id, s.id));
            }
        }
        let live: HashSet<Hash> = games
            .values()
            .flatten()
            .filter(|s| !gone.contains(&s.id))
            .flat_map(|s| s.files.iter().map(|f| f.hash))
            .collect();
        self.sweep(&live, dry_run, &mut report)?;
        Ok(report)
    }

    fn sweep(&self, live: &HashSet<Hash>, dry_run: bool, report: &mut GcReport) -> Result<()> {
        let now = self.clock.now();
        let path = self.root.join("gc").join("candidates.json");
        let old: Candidates = read_json(&path)?.unwrap_or_default();
        let mut next = Candidates::new();
        let mut doomed = Vec::new();
        for (hash, meta) in self.blobs()?.into_iter().filter(|(h, _)| !live.contains(h)) {
            let since = *old.get(&hash.hex()).unwrap_or(&now.unix_timestamp());
            let waited = now.unix_timestamp() - since > GC_GRACE.whole_seconds();
            let untouched = meta.modified().is_ok_and(|m| now - OffsetDateTime::from(m) > GC_GRACE);
            if waited && untouched {
                doomed.push((hash, meta.len()));
            } else {
                report.waiting_blobs += 1;
            }
            next.insert(hash.hex(), since);
        }
        if !dry_run && next != old {
            self.write_json(Site::Gc, &path, &next)?;
        }
        for (hash, size) in doomed {
            if !dry_run {
                self.check_lease()?;
                // Another device may have referenced it since the mark phase.
                if self.refcounts()?.contains_key(&hash) {
                    continue;
                }
                self.fsx.remove_file(Site::Gc, &self.blob_path(&hash))?;
            }
            report.freed_bytes += size;
            report.deleted_blobs.push(hash.to_string());
        }
        if !dry_run {
            self.sweep_temp_files()?;
        }
        Ok(())
    }

    /// Remove temp files left by a crash, once too old to be in flight anywhere.
    fn sweep_temp_files(&self) -> Result<()> {
        let mut dirs = Vec::new();
        for top in ["blobs", "snapshots", "heads"] {
            dirs.extend(super::list(&self.root.join(top))?);
        }
        for dir in dirs.iter().filter(|d| d.is_dir()) {
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let old = e
                    .metadata()
                    .and_then(|m| m.modified())
                    .is_ok_and(|m| self.clock.now() - OffsetDateTime::from(m) > GC_GRACE);
                if old && e.file_name().to_string_lossy().starts_with(TMP_PREFIX) {
                    self.fsx.remove_file(Site::Gc, &e.path())?;
                }
            }
        }
        Ok(())
    }

    fn lease_path(&self) -> PathBuf {
        self.root.join("gc").join("lease.json")
    }

    fn acquire_lease(&self) -> Result<()> {
        let now = self.clock.now();
        if let Some(l) = read_json::<Lease>(&self.lease_path())?
            && l.device_id != self.device_id
            && l.expires_at > now
        {
            return Err(Error::Locked(format!("GC lease held by {}", l.device_id)));
        }
        let lease = Lease { device_id: self.device_id.clone(), expires_at: now + LEASE_TIME };
        self.write_json(Site::Gc, &self.lease_path(), &lease)?;
        self.check_lease()
    }

    /// Re-read before every deletion: lost or nearly expired means stop.
    fn check_lease(&self) -> Result<()> {
        let mine = read_json::<Lease>(&self.lease_path())?.is_some_and(|l| {
            l.device_id == self.device_id && l.expires_at > self.clock.now() + Duration::minutes(1)
        });
        match mine {
            true => Ok(()),
            false => Err(Error::Locked("GC lease was lost".into())),
        }
    }
}
