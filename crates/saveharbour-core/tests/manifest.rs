//! Manifest parsing, acceptance and offline cache. No network.

use saveharbour_core::fsx::Fsx;
use saveharbour_core::manifest::*;
use saveharbour_core::{Error, Result};
use std::cell::{Cell, RefCell};
use time::macros::datetime;

const FIXTURE: &str = include_str!("fixtures/manifest.yaml");
const NOW: time::OffsetDateTime = datetime!(2026-11-23 12:00 UTC);

struct Fake {
    body: RefCell<Option<String>>,
    calls: Cell<u32>,
    last_etag: RefCell<Option<String>>,
}

impl Fake {
    fn new(body: &str) -> Self {
        Self { body: RefCell::new(Some(body.into())), calls: Cell::new(0), last_etag: None.into() }
    }
    fn set(&self, body: Option<&str>) {
        *self.body.borrow_mut() = body.map(str::to_owned);
    }
}

impl Fetcher for Fake {
    fn fetch(&self, _: &str, etag: Option<&str>) -> Result<FetchOutcome> {
        self.calls.set(self.calls.get() + 1);
        *self.last_etag.borrow_mut() = etag.map(str::to_owned);
        match &*self.body.borrow() {
            Some(b) => {
                Ok(FetchOutcome::Body { bytes: b.clone().into_bytes(), etag: Some("e1".into()) })
            }
            None => Ok(FetchOutcome::NotModified),
        }
    }
}

struct Offline;
impl Fetcher for Offline {
    fn fetch(&self, _: &str, _: Option<&str>) -> Result<FetchOutcome> {
        Err(Error::Offline("test".into()))
    }
}

fn entries(n: usize) -> String {
    (0..n).map(|i| format!("Game {i}: {{}}\n")).collect()
}

#[test]
fn lookups() {
    let m = Manifest::parse(FIXTURE).unwrap();
    assert_eq!(m.by_steam(1001), Some("Proton Quest"));
    assert_eq!(m.by_gog(2001), Some("GOG Tale"));
    assert_eq!(m.by_title("old gog tale"), Some("GOG Tale"));
    assert_eq!(m.by_title("proton: quest"), Some("Proton Quest"));
    assert_eq!(m.by_install_dir("protonquest"), Some("Proton Quest"));
    assert_eq!(m.game_id("Proton Quest"), "proton-quest");
    assert_eq!(m.title_for_id("proton-quest"), Some("Proton Quest"));
    // Colliding slugs get distinct, stable ids.
    assert_ne!(m.game_id("Clash!"), m.game_id("Clash?"));
    assert_eq!(m.title_for_id(&m.game_id("Clash?")), Some("Clash?"));
}

#[test]
fn malformed_entry_rejects_document() {
    assert!(Manifest::parse("A: {files: [1, 2]}").is_err());
    assert!(Manifest::parse("A: {steam: {id: x}}").is_err());
}

#[test]
fn caches_pins_and_works_offline() {
    let dir = tempfile::tempdir().unwrap();
    let cache = ManifestCache::new(dir.path().join("m"), Fsx::default());
    assert!(cache.load().unwrap().is_none());
    let fake = Fake::new(FIXTURE);
    assert_eq!(cache.refresh(&fake, "rev1", NOW, false).unwrap(), RefreshResult::Updated);
    // Weekly at most.
    assert_eq!(cache.refresh(&fake, "rev1", NOW, false).unwrap(), RefreshResult::Fresh);
    assert_eq!(fake.calls.get(), 1);
    // Stale: conditional request.
    fake.set(None);
    let later = NOW + time::Duration::days(8);
    assert_eq!(cache.refresh(&fake, "rev1", later, false).unwrap(), RefreshResult::NotModified);
    assert_eq!(fake.last_etag.borrow().as_deref(), Some("e1"));
    assert_eq!(cache.refresh(&fake, "rev1", later, false).unwrap(), RefreshResult::Fresh);
    // A different pin fetches at once and unconditionally.
    fake.set(Some(FIXTURE));
    cache.refresh(&fake, "rev2", later, false).unwrap();
    assert_eq!(*fake.last_etag.borrow(), None);
    // Offline: refresh fails, cache still loads.
    assert!(cache.refresh(&Offline, "rev2", later, true).is_err());
    let (m, meta) = cache.load().unwrap().unwrap();
    assert_eq!(m.len(), Manifest::parse(FIXTURE).unwrap().len());
    assert!(meta.sha256.starts_with("sha256:"));
    assert!(cache.refresh(&fake, "../x", later, true).is_err());
}

#[test]
fn rejects_shrunken_or_broken_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let cache = ManifestCache::new(dir.path(), Fsx::default());
    let fake = Fake::new(&entries(100));
    cache.refresh(&fake, "r", NOW, true).unwrap();
    for bad in [entries(94), "A: [".into(), "A: {files: 3}".into(), String::new()] {
        fake.set(Some(&bad));
        assert!(cache.refresh(&fake, "r", NOW, true).is_err(), "{bad:.20}");
        assert_eq!(cache.load().unwrap().unwrap().0.len(), 100);
    }
    fake.set(Some(&entries(95)));
    cache.refresh(&fake, "r", NOW, true).unwrap();
}

#[test]
fn corrupt_cache_is_detected_and_heals() {
    let dir = tempfile::tempdir().unwrap();
    let cache = ManifestCache::new(dir.path(), Fsx::default());
    let fake = Fake::new(FIXTURE);
    cache.refresh(&fake, "r", NOW, true).unwrap();
    let sha = cache.meta().unwrap().unwrap().sha256;
    let doc = dir.path().join(format!("{}.yaml", &sha[7..]));
    std::fs::write(&doc, "Tampered: {}").unwrap();
    assert!(matches!(cache.load(), Err(Error::Integrity(_))));
    assert_eq!(cache.refresh(&fake, "r", NOW, false).unwrap(), RefreshResult::Updated);
    assert!(cache.load().is_ok());
}

/// Out-of-band check against a real manifest:
/// `SAVEHARBOUR_REAL_MANIFEST=path cargo test -- --ignored real_manifest`
#[test]
#[ignore = "needs a downloaded manifest"]
fn real_manifest_parses() {
    let path = std::env::var("SAVEHARBOUR_REAL_MANIFEST").unwrap();
    let m = Manifest::parse(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert!(m.len() > 50_000, "{}", m.len());
    assert!(m.by_title("Celeste").is_some());
}
