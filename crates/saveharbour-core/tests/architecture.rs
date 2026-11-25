//! Module boundaries of SCOPE §15, enforced on the source text.

use std::fs;
use std::path::{Path, PathBuf};

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            sources(&p, out);
        } else {
            out.push(p);
        }
    }
}

fn offenders(needles: &[&str], allowed: impl Fn(&str) -> bool) -> Vec<String> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&src, &mut files);
    assert!(files.len() > 20);
    let mut out = Vec::new();
    for f in files {
        let rel = f.strip_prefix(&src).unwrap().to_str().unwrap().replace('\\', "/");
        let text = fs::read_to_string(&f).unwrap();
        let code = text.split("#[cfg(test)]").next().unwrap();
        if !allowed(&rel) {
            let hits = needles.iter().filter(|n| code.contains(**n));
            out.extend(hits.map(|n| format!("{rel}: {n}")));
        }
    }
    out
}

#[test]
fn only_fsx_mutates_the_filesystem() {
    let bad = offenders(
        &[
            "fs::write",
            "fs::rename",
            "fs::remove",
            "fs::create_dir",
            "fs::copy",
            "fs::set_perm",
            "File::create",
            "File::options",
            "OpenOptions",
            "set_modified",
            "set_permissions",
            "hard_link",
            "fs::symlink",
        ],
        // The engine opens its own lock file.
        |f| f == "fsx.rs" || f == "engine.rs",
    );
    assert!(bad.is_empty(), "{bad:?}");
}

#[test]
fn only_restore_touches_save_roots() {
    let bad = offenders(&["Site::Live", "Site::Staging", "LiveWriter"], |f| {
        f.starts_with("restore/") || f == "fsx.rs"
    });
    assert!(bad.is_empty(), "{bad:?}");
    let bad = offenders(&["Site::Live"], |f| f == "restore/live.rs");
    assert!(bad.is_empty(), "{bad:?}");
}

#[test]
fn store_never_imports_platform() {
    let bad = offenders(&["crate::platform"], |f| !f.starts_with("store/"));
    assert!(bad.is_empty(), "{bad:?}");
}

#[test]
fn backends_are_independent_of_platform_and_saves() {
    let bad = offenders(&["crate::platform", "crate::restore", "crate::discovery"], |f| {
        !f.starts_with("backend/")
    });
    assert!(bad.is_empty(), "{bad:?}");
}

/// §15: sync goes through engine, store and backends.
#[test]
fn sync_never_touches_files_or_the_platform() {
    let bad = offenders(
        &["std::fs", "fs::", "crate::fsx", "crate::platform", "crate::restore", "std::path"],
        |f| !f.starts_with("sync/"),
    );
    assert!(bad.is_empty(), "{bad:?}");
    let pure = offenders(&["SystemClock", "now_utc", "SystemTime", "Instant"], |f| {
        !f.starts_with("sync/") && f != "skew.rs"
    });
    assert!(pure.is_empty(), "{pure:?}");
}

/// Secrets are opened where they are stored, and where rclone is given them.
#[test]
fn secrets_are_exposed_in_few_places() {
    let bad = offenders(&[".expose()"], |f| {
        f == "credentials.rs" || f.starts_with("backend/rclone/") && f != "backend/rclone/mod.rs"
    });
    assert!(bad.is_empty(), "{bad:?}");
    let bad = offenders(&["Clone for Secret", "Serialize for Secret"], |_| false);
    assert!(bad.is_empty(), "{bad:?}");
}
