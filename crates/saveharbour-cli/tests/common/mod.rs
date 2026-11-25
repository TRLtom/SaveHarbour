//! Runs the real binary against a temporary home directory.
//!
//! The engine refuses root, so when the suite itself runs as root (containers)
//! the binary is copied next to the fixture and run as an unprivileged user.
#![allow(dead_code)]

use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

pub struct Fx {
    _dir: tempfile::TempDir,
    pub root: PathBuf,
    pub home: PathBuf,
    pub bin: PathBuf,
    pub as_root: bool,
}

pub const MANIFEST: &str = r#"
Proton Quest:
  files:
    <winAppData>/PQ/saves: {tags: [save], when: [{os: windows}]}
  steam: {id: 1001}
Cloudy:
  files:
    <xdgData>/cloudy: {tags: [save]}
  cloud: {steam: true}
  steam: {id: 1002}
"#;

impl Fx {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let home = root.join("home");
        fs::create_dir(&home).unwrap();
        fs::write(root.join("manifest.yaml"), MANIFEST).unwrap();
        let name = if cfg!(windows) { "saveharbour.exe" } else { "saveharbour" };
        let bin = root.join(name);
        fs::copy(env!("CARGO_BIN_EXE_saveharbour"), &bin).unwrap();
        Self { root, home, bin, as_root: running_as_root(dir.path()), _dir: dir }
    }

    pub fn put(&self, rel: &str, content: &str) {
        let p = self.home.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, content).unwrap();
        self.own();
    }

    /// Give everything to the user the binary will run as.
    pub fn own(&self) {
        #[cfg(unix)]
        if self.as_root {
            fn walk(p: &Path) {
                std::os::unix::fs::lchown(p, Some(65534), Some(65534)).unwrap();
                if p.is_dir() && !p.is_symlink() {
                    fs::read_dir(p).unwrap().flatten().for_each(|e| walk(&e.path()));
                }
            }
            walk(&self.root);
        }
    }

    pub fn cmd(&self, args: &[&str]) -> Command {
        let mut c = self.text_cmd(&["--json"]);
        c.args(args);
        c
    }

    /// Without `--json`.
    pub fn text_cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(&self.bin);
        c.env_clear()
            .env("HOME", &self.home)
            .env("USER", "deck")
            .current_dir(&self.root)
            .arg("--state-dir")
            .arg(self.root.join("state"))
            .arg("--store")
            .arg(self.root.join("store"))
            .arg("--config")
            .arg(self.root.join("cfg/config.toml"))
            .arg("--manifest-file")
            .arg(self.root.join("manifest.yaml"))
            .args(args);
        #[cfg(windows)]
        for k in ["SystemRoot", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "TEMP"] {
            if let Some(v) = std::env::var_os(k) {
                c.env(k, v);
            }
        }
        c
    }

    pub fn raw(&self, args: &[&str]) -> Output {
        let mut c = self.cmd(args);
        self.prepare(&mut c);
        spawn(&mut c)
    }

    /// Have `c` run as the right user.
    pub fn prepare(&self, c: &mut Command) {
        #[cfg(unix)]
        if self.as_root {
            use std::os::unix::process::CommandExt;
            c.uid(65534).gid(65534);
        }
        #[cfg(not(unix))]
        let _ = c;
        self.own();
    }

    /// Run, check the exit code, parse stdout.
    pub fn run(&self, code: i32, args: &[&str]) -> Value {
        let o = self.raw(args);
        let err = String::from_utf8_lossy(&o.stderr);
        assert_eq!(o.status.code(), Some(code), "{args:?}: {err}");
        let out = String::from_utf8(o.stdout).unwrap();
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("{args:?}: {e}: {out} {err}"))
    }

    pub fn snapshot(&self, game: &str) -> String {
        let v = self.run(0, &["snapshot", game, "--assume-not-running"]);
        v["snapshot"].as_str().unwrap().to_owned()
    }

    pub fn custom_game(&self) -> String {
        let path = self.home.join("my game");
        fs::create_dir_all(&path).unwrap();
        let v = self.run(0, &["override", "new", "--name", "My Game", path.to_str().unwrap()]);
        v["game"].as_str().unwrap().to_owned()
    }

    pub fn saves(&self) -> BTreeMap<PathBuf, String> {
        fn walk(p: &Path, out: &mut BTreeMap<PathBuf, String>) {
            for e in fs::read_dir(p).into_iter().flatten().flatten() {
                match e.path() {
                    p if p.is_dir() => walk(&p, out),
                    p => drop(out.insert(p.clone(), fs::read_to_string(&p).unwrap())),
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(&self.home.join("my game"), &mut out);
        out
    }

    pub fn write_saves(&self, files: &[(&str, &str)]) {
        let _ = fs::remove_dir_all(self.home.join("my game"));
        files.iter().for_each(|(k, v)| self.put(&format!("my game/{k}"), v));
    }
}

/// Another test thread may fork while our copy of the binary is still open for
/// writing in its child; exec then briefly fails with ETXTBSY.
pub fn spawn(c: &mut Command) -> Output {
    loop {
        match c.output() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            r => return r.unwrap(),
        }
    }
}

#[cfg(unix)]
pub fn running_as_root(dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(dir).unwrap().uid() == 0
}

#[cfg(not(unix))]
pub fn running_as_root(_: &Path) -> bool {
    false
}
