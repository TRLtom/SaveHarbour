//! Storage backends: conformance, upload order, failures.

mod common;
use common::backend::*;
use common::{FaultAt, tree};
use saveharbour_core::Error;
use saveharbour_core::backend::*;
use saveharbour_core::fsx::Fsx;
use std::fs;
use std::sync::Arc;
use time::OffsetDateTime;
use time::macros::datetime;

const NOW: OffsetDateTime = datetime!(2026-11-25 12:00 UTC);

#[test]
fn fake_conforms() {
    conformance(&FakeBackend::default());
}

#[test]
fn local_conforms() {
    let dir = tempfile::tempdir().unwrap();
    conformance(&LocalBackend::new(dir.path(), Fsx::default()));
}

#[test]
fn local_missing_root_is_offline_not_empty() {
    let dir = tempfile::tempdir().unwrap();
    let b = LocalBackend::new(&dir.path().join("unmounted"), Fsx::default());
    let offline = |e: Error| assert!(matches!(e, Error::Offline(_)), "{e:?}");
    offline(b.list("").unwrap_err());
    offline(b.stat(&key("a")).unwrap_err());
    offline(b.put(&key("a"), Body::Bytes(b"x")).unwrap_err());
    offline(b.probe().unwrap_err());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn local_put_is_atomic_at_every_step() {
    let dir = tempfile::tempdir().unwrap();
    let plain = LocalBackend::new(dir.path(), Fsx::default());
    plain.put(&key("heads/a/d.json"), Body::Bytes(b"old")).unwrap();
    let before = tree(dir.path());
    for step in ["create", "write", "meta", "sync", "rename"] {
        let faults = Arc::new(FaultAt::new());
        faults.arm_all(&format!("object.{step}"), std::io::ErrorKind::StorageFull);
        let b = LocalBackend::new(dir.path(), Fsx::new(faults));
        assert!(b.put(&key("heads/a/d.json"), Body::Bytes(b"new content")).is_err(), "{step}");
        assert_eq!(tree(dir.path()), before, "{step}");
    }
}

#[test]
fn local_lists_only_objects() {
    let dir = tempfile::tempdir().unwrap();
    let b = LocalBackend::new(dir.path(), Fsx::default());
    b.put(&key("a/b"), Body::Bytes(b"x")).unwrap();
    for foreign in [".saveharbour-tmp-1", ".tmp-1", "a/with space"] {
        fs::write(dir.path().join(foreign), "x").unwrap();
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.path().join("a"), dir.path().join("link")).unwrap();
    let all = b.list("").unwrap();
    assert_eq!(all.len(), 1, "{all:?}");
}

#[test]
fn keys_are_safe() {
    for ok in ["a", "STORE.json", "heads/hades-ii/d-1.json", "blobs/ab/ab_1.zst"] {
        assert_eq!(Key::new(ok).unwrap().as_str(), ok);
    }
    let long = "x".repeat(600);
    for bad in [
        "", "/", "/a", "a/", "a//b", ".", "..", "a/../b", "a\\b", "C:a", "a b", "é", ".tmp-1",
        "a/.tmp-1", "a.", "a\0", "a\n", &long,
    ] {
        assert!(Key::new(bad).is_err(), "{bad:?}");
    }
}

fn upload() -> Upload<'static> {
    Upload {
        objects: vec![
            (key("blobs/aa/aa.zst"), Body::Bytes(b"a")),
            (key("blobs/bb/bb.zst"), Body::Bytes(b"b")),
            (key("snapshots/g/s1.json"), Body::Bytes(b"{}")),
        ],
        head: (key("heads/g/d-1.json"), Body::Bytes(b"s1")),
    }
}

/// One attempt, as the sync loop will make it.
fn attempt(b: &FakeBackend, policy: &mut RetryPolicy, now: OffsetDateTime) {
    if !policy.may_upload(now) {
        return;
    }
    match upload().run(b) {
        Ok(_) => policy.on_uploaded("s1"),
        Err(e) => policy.on_failure(Failure::from(&e), now, 0.0),
    }
}

fn pending() -> RetryPolicy {
    let mut p = RetryPolicy::default();
    p.add_pending("s1");
    p
}

#[test]
fn interrupted_upload_leaves_no_visible_head_and_resumes() {
    for at in 0..4 {
        let b = FakeBackend::default();
        let mut steps = vec![None; at];
        steps.push(Some(Fail::Network));
        b.script(&steps);
        assert!(upload().run(&b).is_err());
        assert_eq!(b.list("heads").unwrap(), [], "failed at {at}");
        let report = upload().run(&b).unwrap();
        assert_eq!(report, UploadReport { uploaded: 3 - at.min(3), skipped: at.min(3) });
        assert_eq!(read(&b, "heads/g/d-1.json").unwrap(), b"s1");
        let puts = b.puts.lock().unwrap();
        assert_eq!(puts.last().unwrap().as_str(), "heads/g/d-1.json");
        assert_eq!(puts.len(), 4, "nothing is uploaded twice: {puts:?}");
    }
}

#[test]
fn immutable_objects_are_never_overwritten() {
    let b = FakeBackend::default();
    b.put(&key("blobs/aa/aa.zst"), Body::Bytes(b"by another device")).unwrap();
    upload().run(&b).unwrap();
    assert_eq!(read(&b, "blobs/aa/aa.zst").unwrap(), b"by another device");
}

#[test]
fn server_error_is_retried_until_it_succeeds() {
    let b = FakeBackend::default();
    b.script(&[None, Some(Fail::Status(500)), Some(Fail::Status(503))]);
    let mut p = pending();
    let mut now = NOW;
    for failures in 1..=2 {
        attempt(&b, &mut p, now);
        assert!(matches!(p.state(), RetryState::Waiting { failures: f, .. } if f == failures));
        let attempts = *b.attempts.lock().unwrap();
        attempt(&b, &mut p, now);
        assert_eq!(*b.attempts.lock().unwrap(), attempts, "not before its time");
        assert_eq!(p.pending_count(), 1);
        now = p.next_retry().unwrap();
    }
    attempt(&b, &mut p, now);
    assert_eq!((p.state(), p.pending_count()), (RetryState::Ready, 0));
    assert_eq!(b.list("").unwrap().len(), 4);
}

#[test]
fn rejected_credentials_and_full_backend_stop() {
    for (status, state) in [
        (401, RetryState::CredentialsRejected),
        (403, RetryState::CredentialsRejected),
        (507, RetryState::QuotaExceeded),
    ] {
        let b = FakeBackend::default();
        b.script(&[None, Some(Fail::Status(status))]);
        let mut p = pending();
        for days in 0..5 {
            attempt(&b, &mut p, NOW + time::Duration::days(days));
        }
        assert_eq!(*b.attempts.lock().unwrap(), 2, "{status}: tried again");
        assert_eq!((p.state(), p.next_retry(), p.pending_count()), (state, None, 1));
        assert_eq!(b.list("heads").unwrap(), []);
        // The user fixes it.
        p.reset();
        attempt(&b, &mut p, NOW);
        assert_eq!(p.pending_count(), 0);
    }
}
