//! Runs the real binary against a temporary home directory.
//!
//! The engine refuses root, so when the suite itself runs as root (containers)
//! the binary is copied next to the fixture and run as an unprivileged user.

use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Fx {
    _dir: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    bin: PathBuf,
    #[cfg_attr(not(unix), expect(dead_code))]
    as_root: bool,
}

const MANIFEST: &str = r#"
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
    fn new() -> Self {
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

    fn put(&self, rel: &str, content: &str) {
        let p = self.home.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, content).unwrap();
        self.own();
    }

    /// Give everything to the user the binary will run as.
    fn own(&self) {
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

    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(&self.bin);
        c.env_clear()
            .env("HOME", &self.home)
            .env("USER", "deck")
            .current_dir(&self.root)
            .arg("--json")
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

    fn raw(&self, args: &[&str]) -> Output {
        let mut c = self.cmd(args);
        #[cfg(unix)]
        if self.as_root {
            use std::os::unix::process::CommandExt;
            c.uid(65534).gid(65534);
        }
        self.own();
        spawn(&mut c)
    }

    /// Run, check the exit code, parse stdout.
    fn run(&self, code: i32, args: &[&str]) -> Value {
        let o = self.raw(args);
        let err = String::from_utf8_lossy(&o.stderr);
        assert_eq!(o.status.code(), Some(code), "{args:?}: {err}");
        let out = String::from_utf8(o.stdout).unwrap();
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("{args:?}: {e}: {out} {err}"))
    }

    fn snapshot(&self, game: &str) -> String {
        let v = self.run(0, &["snapshot", game, "--assume-not-running"]);
        v["snapshot"].as_str().unwrap().to_owned()
    }

    fn custom_game(&self) -> String {
        let path = self.home.join("my game");
        fs::create_dir_all(&path).unwrap();
        let v = self.run(0, &["override", "new", "--name", "My Game", path.to_str().unwrap()]);
        v["game"].as_str().unwrap().to_owned()
    }

    fn saves(&self) -> BTreeMap<PathBuf, String> {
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

    fn write_saves(&self, files: &[(&str, &str)]) {
        let _ = fs::remove_dir_all(self.home.join("my game"));
        files.iter().for_each(|(k, v)| self.put(&format!("my game/{k}"), v));
    }
}

/// Another test thread may fork while our copy of the binary is still open for
/// writing in its child; exec then briefly fails with ETXTBSY.
fn spawn(c: &mut Command) -> Output {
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
fn running_as_root(dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(dir).unwrap().uid() == 0
}

#[cfg(not(unix))]
fn running_as_root(_: &Path) -> bool {
    false
}

const OLD: &[(&str, &str)] = &[("slot1", "old"), ("gone", "bye"), ("keep", "k")];
const NEW: &[(&str, &str)] = &[("slot1", "NEW!"), ("sub/added", "hi"), ("keep", "k")];

#[test]
fn full_cycle_with_custom_game() {
    let fx = Fx::new();
    let game = fx.custom_game();
    fx.write_saves(NEW);
    let new = fx.saves();
    let id = fx.snapshot("my game"); // by title, any case
    fx.write_saves(OLD);
    let old = fx.saves();

    let scan = fx.run(0, &["scan", "--offline"]);
    assert_eq!(scan["games"][0]["id"], *game);
    assert_eq!(scan["games"][0]["files"].as_array().unwrap().len(), 3);

    let dry = fx.run(0, &["restore", &game, &id, "--dry-run"]);
    assert_eq!(dry["changes"].as_array().unwrap().len(), 3);
    assert_eq!(fx.saves(), old);

    let r = fx.run(0, &["restore", &game, &id, "--assume-not-running"]);
    assert_eq!(r["changes"], dry["changes"]);
    assert_eq!(fx.saves(), new);
    let undo = r["pre_restore"].as_str().unwrap();
    fx.run(0, &["restore", &game, undo, "--assume-not-running"]);
    assert_eq!(fx.saves(), old);

    let list = fx.run(0, &["list", &game]);
    let triggers: Vec<_> =
        list["snapshots"].as_array().unwrap().iter().map(|s| s["trigger"].clone()).collect();
    assert_eq!(triggers, ["manual", "pre-restore", "pre-restore"]);
    assert_eq!(fx.run(0, &["verify"])["ok"], true);
    let gc = fx.run(0, &["gc", "--retention", "free", "--dry-run"]);
    assert_eq!(gc["report"]["deleted_blobs"].as_array().unwrap().len(), 0);
    fx.run(0, &["gc"]);
    assert_eq!(fx.run(0, &["verify"])["ok"], true);
}

#[test]
fn exit_codes() {
    let fx = Fx::new();
    let game = fx.custom_game();
    fx.write_saves(OLD);
    let id = fx.snapshot(&game);
    let before = fx.saves();
    // 2: usage
    assert_eq!(fx.raw(&["no-such-command"]).status.code(), Some(2));
    assert_eq!(fx.run(2, &["snapshot", "nope"])["error"]["code"], 2);
    fx.run(2, &["restore", &game, "01JNOPE", "--assume-not-running"]);
    fx.run(2, &["restore", &game, "../x", "--assume-not-running"]);
    fx.run(2, &["override", "new", "--name", "X", "~/"]);
    // 10: unknown counts as running, and a known running game beats the flag
    fx.run(10, &["restore", &game, &id]);
    fx.run(10, &["snapshot", &game]);
    fx.run(10, &["--fake-running", &game, "restore", &game, &id, "--assume-not-running"]);
    assert_eq!(fx.saves(), before);
    // 30: integrity
    let blobs = fx.root.join("store/blobs");
    let dir = fs::read_dir(&blobs).unwrap().flatten().next().unwrap().path();
    let blob = fs::read_dir(&dir).unwrap().flatten().next().unwrap().path();
    fs::write(&blob, "junk").unwrap();
    let v = fx.run(30, &["verify"]);
    assert_eq!(v["ok"], false);
    assert!(!v["report"]["blobs"][0]["snapshots"].as_array().unwrap().is_empty());
    fx.run(30, &["restore", &game, &id, "--assume-not-running"]);
    assert_eq!(fx.saves(), before);
}

/// R1 with real process death: abort at every reachable fault point of a
/// restore, restart, and expect the full old or the full new state.
#[test]
fn killed_restore_recovers_on_next_start() {
    let fx = Fx::new();
    let game = fx.custom_game();
    fx.write_saves(NEW);
    let (new, id) = (fx.saves(), fx.snapshot(&game));
    fx.write_saves(OLD);
    let old = fx.saves();
    let sites = ["blob", "snapshot", "journal", "staging", "live", "head"];
    let steps = ["mkdir", "create", "write", "meta", "sync", "rename", "dirsync", "remove"];
    let (mut killed, mut kept, mut done) = (0, 0, 0);
    for (site, step) in sites.iter().flat_map(|a| steps.iter().map(move |b| (a, b))) {
        for n in 1.. {
            fx.write_saves(OLD);
            let fault = format!("{site}.{step}:{n}");
            let restore = ["--fault", &fault, "restore", &game, &id, "--assume-not-running"];
            let o = fx.raw(&restore);
            if o.status.code().is_some_and(|c| c == 0) {
                assert_eq!(fx.saves(), new);
                break;
            }
            killed += 1;
            // `list` has no idle assertion, so it must leave the saves alone.
            let before = fx.saves();
            fx.run(0, &["list"]);
            assert_eq!(fx.saves(), before, "{fault}");
            // Any command that knows the game is closed triggers recovery.
            fx.run(2, &["restore", &game, "01JNOPE", "--assume-not-running"]);
            let now = fx.saves();
            assert!(now == old || now == new, "{fault}: {now:?}");
            if now == old {
                kept += 1
            } else {
                done += 1
            }
            let journals = fs::read_dir(fx.root.join("state/journal"));
            let left = journals.into_iter().flatten().flatten();
            assert_eq!(
                left.filter(|e| e.path().extension().is_some_and(|x| x == "json")).count(),
                0
            );
        }
    }
    assert!(killed > 30 && kept > 0 && done > 0, "{killed} {kept} {done}");
    assert_eq!(fx.run(0, &["verify"])["ok"], true);
}

#[test]
fn overrides_round_trip() {
    let fx = Fx::new();
    let game = fx.custom_game();
    fx.write_saves(&[("a.sav", "x"), ("b.log", "y")]);
    let skip = fx.home.join("my game/*.log");
    fx.run(0, &["override", "exclude-path", &game, skip.to_str().unwrap()]);
    let files = |fx: &Fx| fx.run(0, &["scan", "--offline"])["games"][0]["files"].clone();
    assert_eq!(files(&fx).as_array().unwrap().len(), 1);
    fx.run(0, &["override", "exclude", &game]);
    fx.run(2, &["snapshot", &game, "--assume-not-running"]);
    fx.run(0, &["override", "include", &game]);
    fx.snapshot(&game);
    let shown = fx.run(0, &["override", "show"]);
    assert_eq!(shown["games"][&game]["exclude"], false);
    fx.run(0, &["override", "reset", &game]);
    assert_eq!(fx.run(0, &["scan", "--offline"])["games"], Value::Array(vec![]));
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;

    const STEAM: &str = ".local/share/Steam/steamapps";

    fn steam(fx: &Fx, id: u32, dir: &str) {
        fx.put(
            &format!("{STEAM}/appmanifest_{id}.acf"),
            &format!("\"AppState\" {{ \"appid\" \"{id}\" \"installdir\" \"{dir}\" }}"),
        );
        fx.put(&format!("{STEAM}/common/{dir}/game.exe"), "");
    }

    #[test]
    fn proton_game_end_to_end() {
        let fx = Fx::new();
        steam(&fx, 1001, "PQ");
        let save = format!(
            "{STEAM}/compatdata/1001/pfx/drive_c/users/steamuser/AppData/Roaming/PQ/saves/1.sav"
        );
        fx.put(&save, "level 10");
        let scan = fx.run(0, &["scan", "--offline"]);
        assert_eq!(scan["games"][0]["source"], "steam-proton");
        assert_eq!(scan["games"][0]["files"][0]["stored"], "<winAppData>/PQ/saves/1.sav");
        let id = fx.snapshot("proton-quest");
        fs::remove_file(fx.home.join(&save)).unwrap();
        // Restoring onto an install without any saves.
        fx.run(0, &["restore", "proton-quest", &id, "--assume-not-running"]);
        assert_eq!(fs::read_to_string(fx.home.join(&save)).unwrap(), "level 10");
    }

    #[test]
    fn steam_cloud_games_are_backed_up_by_default() {
        let fx = Fx::new();
        steam(&fx, 1002, "Cloudy");
        fx.put(".local/share/cloudy/s", "x");
        let flags = fx.run(0, &["scan", "--offline"])["games"][0]["flags"].clone();
        assert_eq!(flags, serde_json::json!(["steam-cloud"]));
        // No `override include` needed any more.
        fx.snapshot("cloudy");
        fx.run(0, &["override", "exclude", "cloudy"]);
        fx.run(2, &["snapshot", "cloudy", "--assume-not-running"]);
    }

    /// R2 with real permissions: the store is read-only.
    #[test]
    fn read_only_store_aborts_restore() {
        use std::os::unix::fs::PermissionsExt;
        let fx = Fx::new();
        let game = fx.custom_game();
        fx.write_saves(NEW);
        let id = fx.snapshot(&game);
        fx.write_saves(OLD);
        let old = fx.saves();
        let dir = fx.root.join("store/snapshots").join(&game);
        let chmod = |m| fs::set_permissions(&dir, fs::Permissions::from_mode(m)).unwrap();
        chmod(0o555);
        fx.run(1, &["restore", &game, &id, "--assume-not-running"]);
        assert_eq!(fx.saves(), old);
        chmod(0o755);
        fx.run(0, &["restore", &game, &id, "--assume-not-running"]);
    }

    /// S12 against the real uid. Only meaningful when the suite runs as root.
    #[test]
    fn s12_binary_refuses_root() {
        let fx = Fx::new();
        if !fx.as_root {
            eprintln!("skipped: not root");
            return;
        }
        let o = spawn(&mut fx.cmd(&["list"]));
        assert_eq!(o.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&o.stderr).contains("root"));
        assert!(!fx.root.join("state").exists() && !fx.root.join("store").exists());
    }

    /// A running daemon and everything it has printed.
    struct Daemon {
        child: std::process::Child,
        lines: std::sync::mpsc::Receiver<String>,
        seen: Vec<Value>,
    }

    impl Daemon {
        fn start(fx: &Fx) -> Self {
            use std::io::BufRead;
            let mut child = spawn_child(fx, fx.cmd(&["--watch-ms", "150", "watch"]), true);
            let out = child.stdout.take().unwrap();
            let (tx, lines) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                for l in std::io::BufReader::new(out).lines().map_while(Result::ok) {
                    if tx.send(l).is_err() {
                        break;
                    }
                }
            });
            Self { child, lines, seen: vec![] }
        }

        fn wait_for(&mut self, event: &str) -> Value {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
            loop {
                let left = end.saturating_duration_since(std::time::Instant::now());
                let l = self.lines.recv_timeout(left);
                let l = l.unwrap_or_else(|_| panic!("no {event}: {:?}", self.seen));
                let v: Value = serde_json::from_str(&l).unwrap();
                assert_eq!(v["v"], 1);
                assert!(v["time"].is_string());
                if v["event"] != "heartbeat" {
                    self.seen.push(v.clone());
                }
                if v["event"] == event {
                    return v;
                }
            }
        }

        fn stop(mut self) -> (i32, Vec<Value>) {
            let pid = self.child.id().to_string();
            assert!(Command::new("kill").arg(pid).status().unwrap().success());
            self.wait_for("stopped");
            let code = self.child.wait().unwrap().code().unwrap();
            (code, std::mem::take(&mut self.seen))
        }
    }

    impl Drop for Daemon {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn spawn_child(fx: &Fx, mut c: Command, pipe: bool) -> std::process::Child {
        use std::os::unix::process::CommandExt;
        fx.own();
        if fx.as_root {
            c.uid(65534).gid(65534);
        }
        if pipe {
            c.stdout(std::process::Stdio::piped());
        }
        loop {
            match c.spawn() {
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                r => return r.unwrap(),
            }
        }
    }

    /// A game: a real process that Steam started, saving just before it exits.
    fn play(fx: &Fx, id: u32, text: &str) {
        let script = format!("sleep 1; echo {text} > \"$HOME/.local/share/wq/s\"");
        let mut c = Command::new("sh");
        c.args(["-c", &script]).env("SteamAppId", id.to_string()).env("HOME", &fx.home);
        assert!(spawn_child(fx, c, false).wait().unwrap().success());
    }

    fn exit_snapshots(fx: &Fx) -> Vec<String> {
        let list = fx.run(0, &["list", "watch-quest"]);
        let all = list["snapshots"].as_array().unwrap().iter();
        all.filter(|s| s["trigger"] == "exit").map(|s| s["id"].as_str().unwrap().into()).collect()
    }

    /// Tests run in parallel and see each other's processes: one id for each.
    fn watched(id: u32) -> Fx {
        let fx = Fx::new();
        let files = "files: {<xdgData>/wq: {tags: [save]}}";
        let manifest = format!("Watch Quest: {{{files}, steam: {{id: {id}}}}}");
        fs::write(fx.root.join("manifest.yaml"), manifest).unwrap();
        steam(&fx, id, "WQ");
        fx.put(".local/share/wq/s", "start");
        fx
    }

    /// Real binary, real `/proc`, real child process, real signal.
    #[test]
    fn daemon_notices_start_and_exit_and_snapshots_once() {
        const ID: u32 = 4_100_001_001;
        let fx = watched(ID);
        let mut d = Daemon::start(&fx);
        assert_eq!(d.wait_for("games")["watched"][0]["game"], "watch-quest");
        play(&fx, ID, "one");
        let first = d.wait_for("snapshot_taken")["snapshot"].as_str().unwrap().to_owned();
        // Several poll rounds later there is still only one.
        std::thread::sleep(std::time::Duration::from_secs(1));
        play(&fx, ID, "two");
        let second = d.wait_for("snapshot_taken");
        assert_eq!(second["replaced"], serde_json::json!([first]));
        play(&fx, ID, "two");
        assert_eq!(d.wait_for("snapshot_skipped")["reason"], "unchanged");
        let (code, seen) = d.stop();
        assert_eq!(code, 0);
        let names: Vec<_> = seen.iter().map(|v| v["event"].as_str().unwrap()).collect();
        let session = |end| ["game_started", "game_stopped", end];
        let mut want = vec!["ready", "games"];
        want.extend(session("snapshot_taken"));
        want.extend(session("snapshot_taken"));
        want.extend(session("snapshot_skipped"));
        want.push("stopped");
        assert_eq!(names, want);

        assert_eq!(exit_snapshots(&fx), [second["snapshot"].as_str().unwrap()]);
        fx.put(".local/share/wq/s", "broken");
        let id = second["snapshot"].as_str().unwrap();
        // No assertion needed any more: the process watcher knows it is closed.
        fx.run(0, &["restore", "watch-quest", id]);
        let now = fs::read_to_string(fx.home.join(".local/share/wq/s")).unwrap();
        assert_eq!(now, "two\n");
    }

    #[test]
    fn running_game_is_detected_by_every_command() {
        const ID: u32 = 4_100_001_002;
        let fx = watched(ID);
        let id = fx.run(0, &["snapshot", "watch-quest"])["snapshot"].as_str().unwrap().to_owned();
        let mut c = Command::new("sleep");
        c.arg("60").env("SteamGameId", ID.to_string());
        let mut game = spawn_child(&fx, c, false);
        std::thread::sleep(std::time::Duration::from_millis(200));
        fx.run(10, &["snapshot", "watch-quest", "--assume-not-running"]);
        fx.run(10, &["restore", "watch-quest", &id, "--assume-not-running"]);
        game.kill().unwrap();
        game.wait().unwrap();
        fx.run(0, &["restore", "watch-quest", &id]);
    }

    #[test]
    fn daemon_is_single_instance() {
        let fx = watched(4_100_001_003);
        let mut d = Daemon::start(&fx);
        d.wait_for("ready");
        let v = fx.run(1, &["watch"]);
        assert_eq!((&v["event"], &v["kind"]), (&"fatal".into(), &"locked".into()));
        assert_eq!(d.stop().0, 0);
    }

    /// Asked to stop between a game's exit and its snapshot: still taken.
    #[test]
    fn daemon_finishes_a_settling_game_on_sigterm() {
        const ID: u32 = 4_100_001_004;
        let fx = watched(ID);
        let mut d = Daemon::start(&fx);
        d.wait_for("games");
        let mut c = Command::new("sleep");
        c.arg("60").env("SteamAppId", ID.to_string());
        let mut game = spawn_child(&fx, c, false);
        d.wait_for("game_started");
        game.kill().unwrap();
        game.wait().unwrap();
        assert!(d.stop().1.iter().any(|v| v["event"] == "snapshot_taken"));
        assert_eq!(exit_snapshots(&fx).len(), 1);
    }

    /// The plugin died: make room for the next one.
    #[test]
    fn daemon_ends_when_nobody_reads() {
        let fx = watched(4_100_001_005);
        let mut d = Daemon::start(&fx);
        d.wait_for("games");
        drop(std::mem::replace(&mut d.lines, std::sync::mpsc::channel().1));
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while d.child.try_wait().unwrap().is_none() {
            assert!(std::time::Instant::now() < end);
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert_eq!(d.child.wait().unwrap().code(), Some(0));
    }

    /// A store that cannot be written must not end the daemon.
    #[test]
    fn daemon_survives_a_failed_snapshot() {
        const ID: u32 = 4_100_001_006;
        let fx = watched(ID);
        let mut d = Daemon::start(&fx);
        d.wait_for("games");
        let (store, away) = (fx.root.join("store"), fx.root.join("away"));
        fs::rename(&store, &away).unwrap();
        fs::create_dir(&store).unwrap();
        play(&fx, ID, "one");
        let e = d.wait_for("error");
        assert_eq!((&e["scope"], &e["kind"]), (&"snapshot".into(), &"offline".into()));
        fs::remove_dir(&store).unwrap();
        fs::rename(&away, &store).unwrap();
        play(&fx, ID, "two");
        d.wait_for("snapshot_taken");
        assert_eq!(d.stop().0, 0);
        assert_eq!(exit_snapshots(&fx).len(), 1);
    }
}
