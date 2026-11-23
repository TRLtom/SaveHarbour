//! Store: round-trip, dedupe, corruption, retention and GC safety.

mod common;
use common::*;
use proptest::prelude::*;
use saveharbour_core::fsx::Fsx;
use saveharbour_core::model::*;
use saveharbour_core::store::*;
use saveharbour_core::{Error, capture};
use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::Arc;
use time::Duration;

struct Fx {
    _dir: tempfile::TempDir,
    home: PathBuf,
    root: PathBuf,
    clock: Arc<TestClock>,
    faults: Arc<FaultAt>,
    store: Store,
    set: SaveSet,
}

impl Fx {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (home, root) = (dir.path().join("home"), dir.path().join("store"));
        let clock = Arc::new(TestClock::new());
        let faults = Arc::new(FaultAt::new());
        let store = Store::open(&root, "d-1", Fsx::new(faults.clone()), clock.clone()).unwrap();
        let set = set_for(&home);
        Self { _dir: dir, home, root, clock, faults, store, set }
    }
    fn save(&self, items: &[(&str, &str)]) {
        write_tree(&self.home.join("game"), &tree_of(items));
    }
    fn snap(&self, trigger: Trigger) -> Snapshot {
        self.clock.advance(Duration::seconds(1));
        capture(&self.store, &self.set, trigger, None).unwrap().snapshot
    }
    fn gc(&self, r: Retention) -> GcReport {
        self.store.gc(r, &HashSet::new(), false).unwrap()
    }
    fn other_device(&self) -> Store {
        Store::open(&self.root, "d-2", Fsx::default(), self.clock.clone()).unwrap()
    }
}

#[test]
fn layout_matches_scope() {
    let fx = Fx::new();
    fx.save(&[("a.sav", "hello")]);
    let s = fx.snap(Trigger::Manual);
    fx.store.set_head("game", &s.id, None).unwrap();
    fx.store.write_device("Deck", "linux").unwrap();
    let hex = Hash::of(b"hello").hex();
    let blob = fs::read(fx.root.join(format!("blobs/{}/{hex}.zst", &hex[..2]))).unwrap();
    assert_eq!(&blob[..5], b"SSB1\x01");
    assert_eq!(zstd::decode_all(&blob[5..]).unwrap(), b"hello");
    for p in [
        "STORE.json".to_owned(),
        format!("snapshots/game/{}.json", s.id),
        "heads/game/d-1.json".into(),
        "devices/d-1.json".into(),
    ] {
        assert!(fx.root.join(&p).is_file(), "{p}");
    }
    let raw = fs::read(fx.root.join(format!("snapshots/game/{}.json", s.id))).unwrap();
    let json: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(json["schema"], 1);
    assert_eq!(json["trigger"], "manual");
    assert_eq!(json["files"][0]["path"], "<home>/game/a.sav");
    assert_eq!(json["files"][0]["hash"], format!("b3:{hex}"));
}

#[test]
fn uncompressed_blobs_are_readable_and_unknown_flags_refused() {
    let fx = Fx::new();
    let h = fx.store.put_bytes(b"data").unwrap();
    let p = fx.store.blob_path(&h);
    fs::write(&p, b"SSB1\x00data").unwrap();
    assert_eq!(fx.store.check_blob(&h, Some(4)).unwrap(), 4);
    fs::write(&p, b"SSB1\x02data").unwrap(); // reserved: encryption
    assert!(matches!(fx.store.check_blob(&h, None), Err(Error::Integrity(_))));
}

#[test]
fn dedupes_across_snapshots() {
    let fx = Fx::new();
    fx.save(&[("a", "one"), ("b", "two"), ("copy-of-a", "one")]);
    fx.snap(Trigger::Manual);
    assert_eq!(blob_files(&fx.root).len(), 2);
    let before = tree(&fx.root.join("blobs"));
    fx.snap(Trigger::Manual);
    assert_eq!(tree(&fx.root.join("blobs")), before); // FR-7: 0 bytes
    fx.save(&[("a", "one"), ("b", "changed")]);
    fx.snap(Trigger::Manual);
    assert_eq!(blob_files(&fx.root).len(), 3);
}

#[test]
fn s7_capture_does_not_touch_saves() {
    let fx = Fx::new();
    fx.save(&[("a", "one"), ("d/b", "two")]);
    let files = [fx.home.join("game/a"), fx.home.join("game/d/b"), fx.home.join("game")];
    let stat = || -> Vec<_> {
        files
            .iter()
            .map(|f| fs::metadata(f).unwrap())
            .map(|m| (m.modified().unwrap(), m.len(), m.permissions()))
            .collect()
    };
    let (before, content) = (stat(), tree(&fx.home));
    fx.snap(Trigger::Manual);
    assert_eq!(stat(), before);
    assert_eq!(tree(&fx.home), content);
}

#[test]
fn verify_names_affected_snapshots() {
    let fx = Fx::new();
    fx.save(&[("a", "one"), ("b", "two")]);
    let s1 = fx.snap(Trigger::Manual);
    fx.save(&[("b", "two"), ("c", "three")]);
    let s2 = fx.snap(Trigger::Manual);
    assert!(fx.store.verify().unwrap().ok());
    let blob = |c: &[u8]| fx.store.blob_path(&Hash::of(c));
    let good = fs::read(blob(b"two")).unwrap();
    let mut flipped = good.clone();
    *flipped.last_mut().unwrap() ^= 1;
    for (damage, label) in [
        (Some(good[..good.len() - 1].to_vec()), "truncated"),
        (Some(good[..3].to_vec()), "header"),
        (Some(Vec::new()), "empty"),
        (Some(flipped), "bit flip"),
        (Some(b"XXXX\x01".to_vec()), "magic"),
        (Some(fs::read(blob(b"one")).unwrap()), "other content"),
        (None, "missing"),
    ] {
        match &damage {
            Some(d) => fs::write(blob(b"two"), d).unwrap(),
            None => fs::remove_file(blob(b"two")).unwrap(),
        }
        let r = fx.store.verify().unwrap();
        assert!(!r.ok(), "{label}");
        assert_eq!(r.blobs.len(), 1, "{label}");
        let mut want = vec![format!("game/{}", s1.id), format!("game/{}", s2.id)];
        want.sort();
        assert_eq!(r.blobs[0].snapshots, want, "{label}");
    }
}

#[test]
fn recapture_heals_a_corrupt_blob_without_overwriting_it() {
    let fx = Fx::new();
    fx.save(&[("a", "one")]);
    fx.snap(Trigger::Manual);
    let p = fx.store.blob_path(&Hash::of(b"one"));
    fs::write(&p, b"SSB1\x01garbage").unwrap();
    fx.snap(Trigger::Manual);
    assert!(fx.store.verify().unwrap().ok());
    let aside = tree(&fx.root.join("blobs")).keys().filter(|k| k.contains(".corrupt-")).count();
    assert_eq!(aside, 1);
}

#[test]
fn malformed_snapshots_are_refused() {
    let fx = Fx::new();
    fx.save(&[("a", "one")]);
    let s = fx.snap(Trigger::Manual);
    let path = fx.root.join(format!("snapshots/game/{}.json", s.id));
    let good = fs::read_to_string(&path).unwrap();
    for bad in [
        good.replace("<home>/game/a", "<home>/../../etc/passwd"),
        good.replace("<home>/game/a", "/etc/passwd"),
        good.replace("\"schema\": 1", "\"schema\": 2"),
        good.replace(&s.id, "01JDOTHER"),
        good[..good.len() / 2].to_owned(),
    ] {
        assert_ne!(bad, good);
        fs::write(&path, bad).unwrap();
        assert!(fx.store.snapshot("game", &s.id).is_err());
        let r = fx.store.verify().unwrap();
        assert_eq!(r.bad_snapshots.len(), 1);
        // Unknown references: GC must not delete anything.
        fx.clock.advance(Duration::days(400));
        assert!(fx.store.gc(Retention::Free, &HashSet::new(), false).is_err());
        assert_eq!(blob_files(&fx.root).len(), 1);
    }
    assert!(fx.store.snapshot("../x", &s.id).is_err());
    assert!(fx.store.snapshot("game", "../x").is_err());
}

#[test]
fn s8_snapshots_and_blobs_are_immutable() {
    let fx = Fx::new();
    fx.save(&[("a", "one")]);
    let mut s = fx.snap(Trigger::Manual);
    s.tags.push("changed".into());
    assert!(fx.store.commit(&s).is_err());
    assert!(fx.store.snapshot("game", &s.id).unwrap().tags.is_empty());
}

#[test]
fn commit_requires_all_blobs() {
    let fx = Fx::new();
    fx.save(&[("a", "one")]);
    let mut s = fx.snap(Trigger::Manual);
    fs::remove_file(fx.store.blob_path(&s.files[0].hash)).unwrap();
    s.id = new_ulid();
    assert!(matches!(fx.store.commit(&s), Err(Error::Integrity(_))));
}

#[test]
fn refuses_foreign_folder_and_unknown_format() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("photo.jpg"), "x").unwrap();
    let open = || Store::open(dir.path(), "d-1", Fsx::default(), Arc::new(TestClock::new()));
    assert!(open().is_err());
    fs::write(dir.path().join("STORE.json"), r#"{"format":2,"created_by":"","created_at":""}"#)
        .unwrap();
    assert!(open().is_err());
    fs::write(dir.path().join("STORE.json"), "junk").unwrap();
    assert!(open().is_err());
    assert_eq!(fs::read(dir.path().join("STORE.json")).unwrap(), b"junk");
}

#[test]
fn gc_waits_for_grace_and_spares_rereferenced_blobs() {
    let fx = Fx::new();
    fx.save(&[("a", "old")]);
    let s1 = fx.snap(Trigger::Manual);
    fx.save(&[("a", "new")]);
    let s2 = fx.snap(Trigger::Manual);
    fx.store.set_head("game", &s2.id, None).unwrap();
    let dry = fx.store.gc(Retention::Free, &HashSet::new(), true).unwrap();
    assert_eq!(dry.pruned, [format!("game/{}", s1.id)]);
    assert!(fx.store.snapshot("game", &s1.id).is_ok());

    let r = fx.gc(Retention::Free);
    assert_eq!((r.pruned.len(), r.deleted_blobs.len(), r.waiting_blobs), (1, 0, 1));
    fx.clock.advance(Duration::hours(47));
    assert!(fx.gc(Retention::Free).deleted_blobs.is_empty());
    // Re-referenced just before the deadline (dedupe hit): must survive.
    fx.save(&[("a", "old")]);
    let s3 = fx.snap(Trigger::Manual);
    fx.store.set_head("game", &s3.id, None).unwrap();
    fx.clock.advance(Duration::hours(100));
    fx.gc(Retention::KeepAll);
    assert!(fx.store.verify().unwrap().ok());
    // "new" loses its last reference; gone only after the full grace period.
    fx.gc(Retention::Free);
    fx.clock.advance(Duration::hours(49));
    assert_eq!(fx.gc(Retention::Free).deleted_blobs, [Hash::of(b"new").to_string()]);
    assert!(fx.store.verify().unwrap().ok());
    assert!(!fx.root.join("gc/lease.json").exists());
}

#[test]
fn gc_never_deletes_blobs_of_an_uncommitted_snapshot() {
    let fx = Fx::new();
    fx.store.put_bytes(b"in flight").unwrap();
    fx.gc(Retention::Free);
    fx.clock.advance(Duration::hours(47));
    fx.gc(Retention::Free);
    assert_eq!(blob_files(&fx.root).len(), 1);
}

/// Dedupe hit on a blob that is already due for deletion, by a snapshot that is
/// not committed yet.
#[test]
fn gc_spares_a_blob_reused_moments_ago() {
    let fx = Fx::new();
    fx.store.put_bytes(b"reused").unwrap();
    fx.gc(Retention::Free);
    fx.clock.advance(Duration::days(30));
    fx.store.put_bytes(b"reused").unwrap();
    assert!(fx.gc(Retention::Free).deleted_blobs.is_empty());
    fx.clock.advance(Duration::days(3));
    assert_eq!(fx.gc(Retention::Free).deleted_blobs.len(), 1);
}

#[test]
fn gc_respects_lease_and_refcounts() {
    let fx = Fx::new();
    let other = fx.other_device();
    let expires_at = fx.store.now() + LEASE_TIME;
    let lease = Lease { device_id: "d-2".into(), expires_at };
    fs::create_dir_all(fx.root.join("gc")).unwrap();
    fs::write(fx.root.join("gc/lease.json"), serde_json::to_vec(&lease).unwrap()).unwrap();
    assert!(matches!(fx.store.gc(Retention::Free, &HashSet::new(), false), Err(Error::Locked(_))));
    fx.clock.advance(Duration::minutes(16)); // expired leases may be taken over
    fx.gc(Retention::Free);
    other.gc(Retention::Free, &HashSet::new(), false).unwrap();
    fx.save(&[("a", "x"), ("b", "x"), ("c", "y")]);
    fx.snap(Trigger::Manual);
    let refs = fx.store.refcounts().unwrap();
    assert_eq!((refs[&Hash::of(b"x")], refs[&Hash::of(b"y")]), (2, 1));
}

#[test]
fn failed_blob_write_leaves_no_snapshot_and_no_blob() {
    for kind in [ErrorKind::StorageFull, ErrorKind::PermissionDenied] {
        for point in ["blob.create", "blob.write", "blob.sync", "blob.rename", "snapshot."] {
            let fx = Fx::new();
            fx.save(&[("a", "one")]);
            fx.faults.arm_all(point, kind);
            assert!(capture(&fx.store, &fx.set, Trigger::Manual, None).is_err(), "{point}");
            fx.faults.disarm();
            assert!(fx.store.snapshots(None).unwrap().0.is_empty());
            assert!(fx.store.verify().unwrap().ok(), "{point}");
            fx.snap(Trigger::Manual);
            assert!(fx.store.verify().unwrap().ok());
        }
    }
}

#[test]
fn crash_at_every_step_of_a_snapshot_keeps_the_store_consistent() {
    let probe = Fx::new();
    probe.save(&[("a", "one"), ("d/b", "two")]);
    probe.faults.disarm();
    probe.snap(Trigger::Manual);
    let steps = probe.faults.count();
    assert!(steps > 20);
    for n in 0..steps {
        let fx = Fx::new();
        fx.save(&[("a", "one"), ("d/b", "two")]);
        fx.faults.arm(n, Fault::Crash);
        // The very last fsync may fail after the rename already happened.
        let _ = capture(&fx.store, &fx.set, Trigger::Manual, None);
        fx.faults.disarm();
        let r = fx.store.verify().unwrap();
        assert!(r.ok(), "step {n}: {r:?}");
        fx.snap(Trigger::Manual);
        assert!(fx.store.verify().unwrap().ok(), "step {n}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 48, failure_persistence: None, ..Default::default() })]

    #[test]
    fn blob_round_trip(data in prop::collection::vec(any::<u8>(), 0..5000)) {
        let fx = Fx::new();
        let h = fx.store.put_bytes(&data).unwrap();
        let mut out = Vec::new();
        fx.store.read_blob(&h, Some(data.len() as u64), &mut out).unwrap();
        prop_assert_eq!(out, data);
    }

    #[test]
    fn any_single_byte_change_in_a_blob_is_harmless_or_detected(
        data in prop::collection::vec(any::<u8>(), 1..300), at in any::<prop::sample::Index>(), x in 1u8..
    ) {
        let fx = Fx::new();
        let h = fx.store.put_bytes(&data).unwrap();
        let p = fx.store.blob_path(&h);
        let mut raw = fs::read(&p).unwrap();
        let i = at.index(raw.len());
        raw[i] ^= x;
        fs::write(&p, raw).unwrap();
        let mut out = Vec::new();
        if fx.store.read_blob(&h, None, &mut out).is_ok() {
            prop_assert_eq!(out, data);
        }
    }

    #[test]
    fn capture_records_the_exact_tree(t in trees()) {
        let fx = Fx::new();
        write_tree(&fx.home.join("game"), &t);
        let s = fx.snap(Trigger::Manual);
        let got: Tree = s.files.iter().map(|f| {
            let mut out = Vec::new();
            fx.store.read_blob(&f.hash, Some(f.size), &mut out).unwrap();
            (f.path.as_str().strip_prefix("<home>/game/").unwrap().to_owned(), out)
        }).collect();
        prop_assert_eq!(got, t);
    }

    /// S11 plus "never delete a referenced blob", on random histories.
    #[test]
    fn s11_gc_never_violates_the_floor(
        ops in prop::collection::vec((0u8..6, 0u8..4, 0i64..3000), 1..25)
    ) {
        let fx = Fx::new();
        let mut committed: Vec<Snapshot> = Vec::new();
        let mut floor: HashSet<String> = HashSet::new();
        for (op, content, hours) in ops {
            fx.save(&[("a", &format!("v{content}")), ("b", "const")]);
            match op {
                0 => committed.push(fx.snap(Trigger::Manual)),
                1 => committed.push(fx.snap(Trigger::PreRestore)),
                2 => committed.push(fx.snap(Trigger::ConflictLoser)),
                3 => {
                    let mut s = fx.snap(Trigger::Manual);
                    // Same content, pinned, under a new id.
                    s.id = new_ulid();
                    s.tags = vec!["pinned".into()];
                    fx.store.commit(&s).unwrap();
                    floor.insert(s.id.clone());
                    committed.push(s);
                }
                4 => {
                    let s = fx.snap(Trigger::Manual);
                    fx.store.set_head("game", &s.id, None).unwrap();
                    committed.push(s);
                }
                _ => { fx.gc(Retention::Free); }
            }
            fx.clock.advance(Duration::hours(hours));
            fx.gc(Retention::Free);
            let now = fx.store.now();
            let mut must = floor.clone();
            must.extend(fx.store.head("game").unwrap().map(|h| h.snapshot_id));
            must.extend(committed.iter().filter(|s| match s.trigger {
                Trigger::PreRestore => now - s.created_at < Duration::days(30),
                Trigger::ConflictLoser => now - s.created_at < Duration::days(90),
                _ => false,
            }).map(|s| s.id.clone()));
            for id in must {
                prop_assert!(fx.store.snapshot("game", &id).is_ok(), "{} pruned", id);
            }
            let r = fx.store.verify().unwrap();
            prop_assert!(r.ok(), "{:?}", r);
        }
    }
}
