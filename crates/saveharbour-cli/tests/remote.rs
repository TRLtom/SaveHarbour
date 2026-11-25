//! The commands around sync, against a folder in the part of the server: no
//! network and no rclone. See `common`.

mod common;

use common::{Fx, spawn};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const GAME: &str = "custom-one";
const SECRET: &str = "hunter2-s3cr3t";
const ENDPOINT: &str = "https://s3.example";

/// A machine with a fake keyring, rclone and backend.
struct Machine {
    fx: Fx,
    server: PathBuf,
    keyring: String,
    rclone: bool,
}

impl Machine {
    /// With one game, and no backend yet.
    fn new() -> Self {
        let fx = Fx::new();
        let server = fx.root.join("server");
        fs::create_dir(&server).unwrap();
        fs::create_dir(fx.root.join("cfg")).unwrap();
        fs::create_dir_all(fx.home.join("my game")).unwrap();
        let config = format!("[games.{GAME}]\nname = \"My Game\"\npaths = [\"<home>/my game\"]\n");
        fs::write(fx.root.join("cfg/config.toml"), config).unwrap();
        let keyring = fx.root.join("keyring.json").to_str().unwrap().to_owned();
        Self { fx, server, keyring, rclone: true }
    }

    /// Another machine on the same server.
    fn beside(other: &Self) -> Self {
        Self { server: other.server.clone(), ..Self::new() }
    }

    fn configured() -> Self {
        Self::new().configure()
    }

    fn configure(self) -> Self {
        self.ok(&["backend", "set", "s3", "--endpoint", ENDPOINT, "--bucket", "saves"]);
        self.login();
        self
    }

    fn globals(&self) -> Vec<String> {
        let server = self.server.to_str().unwrap().to_owned();
        let mut v = vec!["--fake-backend".to_owned(), server];
        v.extend(["--fake-keyring".to_owned(), self.keyring.clone()]);
        let home = self.fx.home.to_str().unwrap();
        let home = home.strip_prefix(r"\\?\").unwrap_or(home).to_owned();
        v.extend(["--fake-home".to_owned(), home]);
        if self.rclone {
            v.extend(["--fake-rclone".to_owned(), "v1.68.2".to_owned()]);
        }
        v
    }

    fn cmd(&self, json: bool, args: &[&str]) -> Command {
        let globals = self.globals();
        let mut all: Vec<&str> = globals.iter().map(String::as_str).collect();
        all.extend(args);
        let mut c = if json { self.fx.cmd(&all) } else { self.fx.text_cmd(&all) };
        self.fx.prepare(&mut c);
        c
    }

    fn raw(&self, json: bool, args: &[&str], stdin: &str) -> Output {
        let mut c = self.cmd(json, args);
        let file = self.fx.root.join("stdin");
        fs::write(&file, stdin).unwrap();
        c.stdin(fs::File::open(&file).unwrap());
        fs::remove_file(&file).unwrap_or_default(); // Windows: still open
        spawn(&mut c)
    }

    fn run(&self, code: i32, args: &[&str]) -> Value {
        check(code, args, &self.raw(true, args, ""))
    }

    fn ok(&self, args: &[&str]) -> Value {
        self.run(0, args)
    }

    fn text(&self, code: i32, args: &[&str]) -> String {
        let o = self.raw(false, args, "");
        let err = String::from_utf8_lossy(&o.stderr);
        assert_eq!(o.status.code(), Some(code), "{args:?}: {err}");
        String::from_utf8(o.stdout).unwrap()
    }

    fn login(&self) -> Value {
        let args = ["backend", "login", "--user", "AKID"];
        check(0, &args, &self.raw(true, &args, &format!("{SECRET}\n")))
    }

    fn save(&self, text: &str) {
        self.fx.put("my game/slot", text);
    }

    fn saved(&self) -> String {
        fs::read_to_string(self.fx.home.join("my game/slot")).unwrap()
    }

    /// The one game's line, as exit code `code`.
    fn sync_as(&self, code: i32, extra: &[&str]) -> Value {
        let mut args = vec!["sync", "--assume-not-running"];
        args.extend(extra);
        let v = self.run(code, &args);
        assert_eq!(v["games"].as_array().unwrap().len(), 1, "{v}");
        v["games"][0].clone()
    }

    fn sync(&self) -> String {
        self.sync_as(0, &[])["outcome"].as_str().unwrap().to_owned()
    }

    fn device(&self) -> String {
        self.ok(&["devices"])["this"]["id"].as_str().unwrap().to_owned()
    }

    fn objects(&self) -> usize {
        fs::read_dir(&self.server).unwrap().count()
    }
}

fn check(code: i32, args: &[&str], o: &Output) -> Value {
    let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert_eq!(o.status.code(), Some(code), "{args:?}: {out} {err}");
    serde_json::from_str(&out).unwrap_or_else(|e| panic!("{args:?}: {e}: {out} {err}"))
}

/// Two machines that have both played.
fn conflicting() -> (Machine, Machine) {
    let a = Machine::configured();
    let b = Machine::beside(&a).configure();
    a.save("from a");
    b.save("from b!");
    assert_eq!(a.sync(), "pushed");
    assert_eq!(b.sync(), "conflict-pending");
    (a, b)
}

// ---- backend -------------------------------------------------------------

#[test]
fn backend_set_show_test() {
    let m = Machine::new();
    assert_eq!(m.ok(&["backend", "show"])["backend"]["kind"], "local");
    let v = m.ok(&["backend", "set", "s3", "--endpoint", ENDPOINT, "--bucket", "saves"]);
    assert_eq!(v["needs_login"], true);
    let first = v["backend"]["credential_ref"].clone();
    // The rest of the file is left alone.
    let config = fs::read_to_string(m.fx.root.join("cfg/config.toml")).unwrap();
    assert!(config.contains("[games.custom-one]"), "{config}");
    m.run(21, &["backend", "test"]);
    assert_eq!(m.login()["stored"], "keyring");
    let shown = m.ok(&["backend", "show"])["backend"].clone();
    assert_eq!(shown["credentials"], "in the OS keyring");
    assert_eq!((&shown["kind"], &shown["bucket"]), (&json!("s3"), &json!("saves")));
    let t = m.ok(&["backend", "test"]);
    assert_eq!((&t["ok"], &t["capabilities"]["atomic_replace"]), (&json!(true), &json!(true)));
    assert!(t["server_time"].is_string() && t["skew_ms"].as_i64().unwrap().abs() < 60_000, "{t}");
    assert_eq!(m.objects(), 0, "nothing is left behind");

    // Only what is given changes; an empty value clears.
    let v = m.ok(&["backend", "set", "s3", "--prefix", "deck"]);
    assert_eq!((&v["backend"]["bucket"], &v["needs_login"]), (&json!("saves"), &json!(false)));
    let v = m.ok(&["backend", "set", "s3", "--prefix", ""]);
    assert!(v["backend"].get("prefix").is_none(), "{v}");

    // The password stays with the server it was entered for.
    let v = m.ok(&["backend", "set", "s3", "--endpoint", "https://evil.example"]);
    assert_eq!(v["needs_login"], true);
    assert_ne!(v["backend"]["credential_ref"], first);
    m.run(21, &["sync"]);
    let v = m.ok(&["backend", "set", "s3", "--endpoint", ENDPOINT]);
    assert_eq!((&v["needs_login"], &v["backend"]["credential_ref"]), (&json!(false), &first));
    let v = m.ok(&["backend", "set", "webdav", "--endpoint", ENDPOINT]);
    assert_eq!(v["needs_login"], true);
    assert_ne!(v["backend"]["credential_ref"], first);

    m.ok(&["backend", "set", "local"]);
    assert_eq!(m.ok(&["backend", "show"])["backend"]["kind"], "local");
}

#[test]
fn backend_refuses_bad_settings() {
    let m = Machine::new();
    let before = fs::read(m.fx.root.join("cfg/config.toml")).unwrap();
    for args in [
        &["s3", "--endpoint", ENDPOINT][..],
        &["s3", "--endpoint", "ftp://x", "--bucket", "b"],
        &["webdav"],
        &["webdav", "--endpoint", ENDPOINT, "--credential-ref", "a b"],
        &["local", "--bucket", "b"],
        &["dropbox"],
    ] {
        let all = [&["backend", "set"], args].concat();
        assert_eq!(m.raw(true, &all, "").status.code(), Some(2), "{args:?}");
    }
    m.run(2, &["backend", "login", "--user", "x"]);
    m.run(2, &["sync"]);
    assert_eq!(fs::read(m.fx.root.join("cfg/config.toml")).unwrap(), before);
}

#[test]
fn backend_test_codes() {
    let m = Machine::configured();
    m.run(20, &["--fake-backend-fail", "network", "backend", "test"]);
    m.run(21, &["--fake-backend-fail", "auth", "backend", "test"]);
    m.run(40, &["--fake-backend-fail", "quota", "backend", "test"]);
    // The local one is the store folder.
    m.ok(&["backend", "set", "local"]);
    m.run(20, &["backend", "test"]);
    m.ok(&["list"]);
    assert_eq!(m.ok(&["backend", "test"])["kind"], "local");
}

#[test]
fn credentials_without_a_keyring_go_to_a_private_file() {
    let mut m = Machine::new();
    m.keyring = "none".into();
    m.ok(&["backend", "set", "webdav", "--endpoint", ENDPOINT]);
    let args = ["backend", "credential", "set", "--user", "tom"];
    let o = m.raw(true, &args, &format!("{SECRET}\r\n"));
    let v = check(0, &args, &o);
    assert_eq!(v["stored"], "fallback");
    assert!(v["warning"].as_str().unwrap().contains("unencrypted"));
    assert!(String::from_utf8_lossy(&o.stderr).contains("unencrypted"));
    let file = m.fx.root.join("cfg/credentials.toml");
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains(&format!("\"{SECRET}\"")), "without the line end: {text}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
    assert_eq!(
        m.ok(&["backend", "show"])["backend"]["credentials"],
        "in credentials.toml, unencrypted"
    );
    m.ok(&["backend", "test"]);
}

#[test]
fn login_needs_a_user_and_a_secret() {
    let m = Machine::new();
    m.ok(&["backend", "set", "webdav", "--endpoint", ENDPOINT]);
    for (args, stdin) in [
        (&["--user", "tom"][..], "\n"),
        (&["--user", ""], "x\n"),
        (&["--user", "tom"], "a\tb\n"),
        (&[], "x\n"),
    ] {
        let all = [&["backend", "login"], args].concat();
        check(2, &all, &m.raw(true, &all, stdin));
    }
    m.run(21, &["backend", "test"]);
}

// ---- sync ----------------------------------------------------------------

#[test]
fn push_pull_and_nothing_to_do() {
    let a = Machine::configured();
    let b = Machine::beside(&a).configure();
    assert_eq!(a.sync_as(0, &[])["reason"], "no saves");
    a.save("one");
    assert_eq!(a.sync(), "pushed");
    assert_eq!(a.sync(), "up-to-date");
    let pulled = b.sync_as(0, &["--game", "my GAME"]);
    assert_eq!((&pulled["outcome"], b.saved()), (&json!("pulled"), "one".into()));
    b.save("two");
    assert_eq!(b.sync(), "pushed");
    let pulled = a.sync_as(0, &["--game", GAME]);
    assert_eq!(a.saved(), "two");
    // A pull can be undone.
    let before = pulled["pre_restore"].as_str().unwrap();
    a.ok(&["restore", GAME, before, "--assume-not-running"]);
    assert_eq!(a.saved(), "one");
    a.run(2, &["sync", "--game", "nope"]);
    assert_eq!(a.ok(&["verify"])["ok"], true);
}

#[test]
fn running_games_are_left_alone() {
    let a = Machine::configured();
    let b = Machine::beside(&a).configure();
    a.save("one");
    assert_eq!(a.sync(), "pushed");
    b.save("playing");
    let g = b.sync_as(0, &["--fake-running", GAME]);
    assert_eq!((&g["outcome"], &g["kind"]), (&json!("skipped"), &json!("game_running")));
    // Cannot be told: the same.
    let v = b.run(0, &["sync"]);
    assert_eq!(v["games"][0]["outcome"], "skipped");
    assert_eq!(b.saved(), "playing");
    assert_eq!(b.ok(&["list"])["snapshots"], json!([]));
}

#[test]
fn sync_codes_and_lines_when_the_backend_fails() {
    let m = Machine::configured();
    m.save("one");
    for (fail, code, kind) in [
        ("network", 20, "backend"),
        ("auth", 21, "credentials_rejected"),
        ("quota", 40, "quota_exceeded"),
    ] {
        let v = m.run(code, &["--fake-backend-fail", fail, "sync", "--assume-not-running"]);
        assert_eq!(v["games"][0]["outcome"], "skipped", "{v}");
        assert_eq!(v["games"][0]["kind"], kind);
        assert_eq!(v["error"]["code"], code);
        assert_eq!(v["status"]["pending_uploads"], 1);
    }
    // The local side went on (S10), and catches up.
    assert_eq!(m.ok(&["list"])["snapshots"].as_array().unwrap().len(), 1);
    assert_eq!(m.sync(), "pushed");
}

#[test]
fn unusable_backend_format_is_a_hard_error() {
    let m = Machine::configured();
    m.save("one");
    fs::write(m.server.join("STORE.json"), r#"{"format": 99}"#).unwrap();
    let v = m.run(1, &["sync", "--assume-not-running"]);
    assert_eq!(v["status"]["last_error"], "invalid");
    assert_eq!(m.objects(), 1);
}

#[test]
fn sync_prints_a_line_per_game() {
    let m = Machine::configured();
    m.save("one");
    let text = m.text(0, &["sync", "--assume-not-running"]);
    assert_eq!(text, "custom-one: pushed\n");
    let text = m.text(0, &["sync"]);
    assert_eq!(text, "custom-one: skipped (running, or not known not to be)\n");
}

/// Ctrl-C during a transfer that hangs.
#[cfg(unix)]
#[test]
fn a_signal_ends_a_stalled_sync() {
    let m = Machine::configured();
    for args in [&["sync"][..], &["backend", "test"], &["devices"]] {
        let all = [&["--fake-backend-fail", "hang"], args].concat();
        let mut c = m.cmd(true, &all);
        let mut child = c.stdout(std::process::Stdio::piped()).spawn().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1500));
        assert!(child.try_wait().unwrap().is_none(), "{args:?} does not hang");
        let pid = child.id().to_string();
        assert!(Command::new("kill").args(["-INT", &pid]).status().unwrap().success());
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(130), "{args:?}");
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["interrupted"], true);
    }
}

// ---- conflict ------------------------------------------------------------

#[test]
fn conflicts_are_listed_shown_and_deferred() {
    let (a, b) = conflicting();
    assert_eq!(a.ok(&["conflict", "list"])["conflicts"], json!([]));
    a.run(2, &["conflict", "show", GAME]);
    let c = b.ok(&["conflict", "list"])["conflicts"][0].clone();
    assert_eq!((&c["game"], &c["conflict"]["remote_device"]), (&json!(GAME), &json!(a.device())));
    let s = b.ok(&["conflict", "show", "My Game"]);
    assert_eq!(s["review"]["local"]["bytes"], 7);
    assert_eq!(s["review"]["remote"]["bytes"], 6);
    let text = b.text(0, &["conflict", "show", GAME]);
    for part in ["local: unnamed [d-", "remote: [d-", "last played", "--side local|remote"] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert_eq!(b.ok(&["conflict", "defer", GAME])["deferred"], true);
    // Still there, still not an error, and nothing has moved.
    assert_eq!(b.sync(), "conflict-pending");
    assert_eq!((a.saved(), b.saved()), ("from a".into(), "from b!".into()));
    assert_eq!(b.ok(&["conflict", "list"])["conflicts"].as_array().unwrap().len(), 1);
}

/// Every way to choose; the loser can be restored, and both devices converge.
#[test]
fn conflicts_are_resolved_and_the_loser_is_archived() {
    for (by_device, local) in [(false, true), (false, false), (true, true), (true, false)] {
        let (a, b) = conflicting();
        let device = if local { b.device() } else { a.device() };
        let side = if local { "local" } else { "remote" };
        let which = if by_device { ["--device", &device] } else { ["--side", side] };
        let args = [&["conflict", "use", GAME], &which[..]].concat();
        b.run(10, &args);
        let mut idle = args.clone();
        idle.push("--assume-not-running");
        let busy = [&["--fake-running", GAME], &idle[..]].concat();
        b.run(10, &busy);
        // Works without the backend.
        let offline = [&["--fake-backend-fail", "network"], &idle[..]].concat();
        let v = b.ok(&offline);
        assert_eq!(v["kept"], side);
        let (won, lost) = if local { ("from b!", "from a") } else { ("from a", "from b!") };
        assert_eq!(b.saved(), won);
        b.run(2, &idle);
        b.sync();
        a.sync();
        assert_eq!((a.saved(), b.saved()), (won.into(), won.into()), "{which:?}");
        assert_eq!(b.sync(), "up-to-date");
        let archived = v["archived"].as_str().unwrap();
        let list = b.ok(&["list", GAME]);
        let snaps = list["snapshots"].as_array().unwrap();
        let loser = snaps.iter().find(|s| s["id"] == archived).unwrap();
        assert_eq!(loser["trigger"], "conflict-loser");
        b.ok(&["restore", GAME, archived, "--assume-not-running"]);
        assert_eq!(b.saved(), lost);
    }
}

#[test]
fn conflict_usage_errors_change_nothing() {
    let (_a, b) = conflicting();
    for args in [
        &["use", GAME][..],
        &["use", GAME, "--side", "both"],
        &["use", GAME, "--side", "local", "--device", "d-1"],
        &["use", GAME, "--device", "d-1", "--assume-not-running"],
        &["use", "nope", "--side", "local"],
        &["show", "nope"],
        &["defer", "nope"],
    ] {
        let all = [&["conflict"], args].concat();
        assert_eq!(b.raw(true, &all, "").status.code(), Some(2), "{args:?}");
    }
    assert_eq!(b.saved(), "from b!");
    assert_eq!(b.ok(&["conflict", "list"])["conflicts"].as_array().unwrap().len(), 1);
}

// ---- devices -------------------------------------------------------------

#[test]
fn devices_are_listed_and_adopted() {
    let a = Machine::configured();
    a.save("one");
    a.sync();
    let old = a.device();
    let b = Machine::beside(&a).configure();
    let me = b.device();
    let v = b.ok(&["devices"]);
    let ids: Vec<_> = v["devices"].as_array().unwrap().iter().map(|d| d["id"].clone()).collect();
    assert!(ids.len() == 2 && ids.contains(&json!(old)) && ids.contains(&json!(me)), "{v}");
    let text = b.text(0, &["devices"]);
    assert!(text.contains(&format!("* {me}")) && text.contains("(this device)"), "{text}");

    b.run(2, &["devices", "adopt", "d-nope"]);
    b.run(2, &["devices", "adopt", "../x"]);
    // It cannot be told whether the id is real.
    b.run(20, &["--fake-backend-fail", "network", "devices", "adopt", &old]);
    assert_eq!(b.device(), me);
    let v = b.ok(&["devices", "adopt", &old]);
    assert_eq!((&v["id"], &v["previous"]), (&json!(old), &json!(me)));
    assert_eq!(b.device(), old);
    assert_eq!(b.ok(&["devices", "adopt", &old])["previous"], old);
    // Its saves come back.
    assert_eq!(b.sync(), "pulled");
    assert_eq!(b.saved(), "one");
}

#[test]
fn devices_say_when_the_list_is_incomplete() {
    let m = Machine::configured();
    let v = m.run(20, &["--fake-backend-fail", "network", "devices"]);
    assert_eq!(v["devices"].as_array().unwrap().len(), 1);
    assert_eq!(v["error"]["code"], 20);
    // Without a backend there is nothing to miss.
    m.ok(&["backend", "set", "local"]);
    assert_eq!(m.ok(&["devices"])["devices"].as_array().unwrap().len(), 1);
}

#[test]
fn names_of_other_devices_cannot_control_the_terminal() {
    let a = Machine::configured();
    fs::create_dir_all(a.server.join("devices")).unwrap();
    let file = json!({ "name": "x\u{1b}[2Jy", "platform": "linux", "clock_skew_ms": 0,
        "last_seen": "2026-11-25T12:00:00Z" });
    fs::write(a.server.join("devices/d-evil.json"), file.to_string()).unwrap();
    let text = a.text(0, &["devices"]);
    assert!(text.contains("x [2Jy") && !text.contains('\u{1b}'), "{text:?}");
}

// ---- doctor --------------------------------------------------------------

/// Compare with `tests/snapshots`. Set `UPDATE_SNAPSHOTS` to write them anew.
fn assert_snapshot(name: &str, m: &Machine, code: i32, args: &[&str]) {
    let root = m.fx.root.to_str().unwrap();
    let text = m.text(code, args).replace(root, "ROOT").replace('\\', "/");
    let mut masked = String::new();
    let mut digits = false;
    // Times, sizes and so on.
    for c in text.chars() {
        if c.is_ascii_digit() {
            if !digits {
                masked.push('N');
            }
            digits = true;
        } else {
            masked.push(c);
            digits = false;
        }
    }
    let masked = masked.replace("skew -", "skew +");
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/snapshots/{name}.txt"));
    if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, &masked).unwrap();
    }
    let want = fs::read_to_string(&file).unwrap_or_default().replace('\r', "");
    assert_eq!(masked, want, "{name}");
    // The same in JSON.
    let v = m.run(code, args);
    assert_eq!(v["ok"], code == 0);
    for c in v["checks"].as_array().unwrap() {
        assert!(c["name"].is_string() && c["status"].is_string() && c["detail"].is_string());
    }
}

fn status(v: &Value, name: &str) -> Value {
    let all = v["checks"].as_array().unwrap();
    let c = all.iter().find(|c| c["name"] == name).unwrap();
    json!([c["status"], c["kind"]])
}

#[test]
fn doctor_healthy() {
    let m = Machine::configured();
    m.save("one");
    m.sync();
    assert_snapshot("doctor-healthy", &m, 0, &["doctor"]);
}

#[test]
fn doctor_fresh_and_local() {
    let m = Machine::new();
    assert_snapshot("doctor-local", &m, 0, &["doctor"]);
    assert!(!m.fx.root.join("state").exists() && !m.fx.root.join("store").exists());
}

#[test]
fn doctor_no_credentials() {
    let m = Machine::new();
    let set = ["backend", "set", "s3", "--endpoint", ENDPOINT, "--bucket", "saves"];
    m.ok(&set);
    assert_snapshot("doctor-no-credentials", &m, 1, &["doctor"]);
    assert_eq!(
        status(&m.run(1, &["doctor"]), "credentials"),
        json!(["fail", "credentials_missing"])
    );
}

#[test]
fn doctor_unreachable_backend() {
    let m = Machine::configured();
    m.save("one");
    let fail = ["--fake-backend-fail", "network"];
    m.run(20, &[&fail[..], &["sync", "--assume-not-running"]].concat());
    let args = [&fail[..], &["doctor"]].concat();
    assert_snapshot("doctor-unreachable", &m, 1, &args);
    assert_eq!(status(&m.run(1, &args), "connection"), json!(["fail", "backend"]));
}

#[test]
fn doctor_rclone_missing() {
    let mut m = Machine::configured();
    m.rclone = false; // and there is no PATH
    assert_snapshot("doctor-rclone-missing", &m, 1, &["doctor"]);
    assert_eq!(status(&m.run(1, &["doctor"]), "rclone"), json!(["fail", "backend_unavailable"]));
}

#[test]
fn doctor_no_keyring() {
    let mut m = Machine::new();
    m.keyring = "none".into();
    let m = m.configure();
    assert_snapshot("doctor-no-keyring", &m, 0, &["doctor"]);
}

#[test]
fn doctor_broken_config() {
    let m = Machine::configured();
    fs::write(m.fx.root.join("cfg/config.toml"), format!("[backend\nx = \"{SECRET}\"")).unwrap();
    let text = m.text(1, &["doctor"]);
    assert!(text.starts_with("FAIL  config"), "{text}");
    assert!(!text.contains(SECRET), "{text}");
    assert_eq!(status(&m.run(1, &["doctor"]), "store"), json!(["skip", null]));
    // Everything else refuses it, as ever.
    m.run(1, &["list"]);
    fs::write(m.fx.root.join("cfg/config.toml"), "[backend]\nkind = \"s3\"\n").unwrap();
    assert_eq!(status(&m.run(1, &["doctor"]), "backend"), json!(["fail", "invalid"]));
}

#[cfg(target_os = "linux")]
#[test]
fn doctor_sees_locks_and_a_read_only_store() {
    let m = Machine::configured();
    m.ok(&["list"]);
    let held = fs::File::options().write(true).open(m.fx.root.join("state/store.lock")).unwrap();
    held.try_lock().unwrap();
    let v = m.ok(&["doctor"]);
    assert_eq!(status(&v, "lock"), json!(["warn", null]));
    let lock = v["checks"].as_array().unwrap().iter().find(|c| c["name"] == "lock").unwrap();
    assert!(lock["detail"].as_str().unwrap().starts_with("held by "), "{lock}");
    drop(held);
    assert_eq!(status(&m.ok(&["doctor"]), "lock"), json!(["ok", null]));

    use std::os::unix::fs::PermissionsExt;
    let store = m.fx.root.join("store");
    let chmod = |mode| fs::set_permissions(&store, fs::Permissions::from_mode(mode)).unwrap();
    chmod(0o555);
    assert_eq!(status(&m.run(1, &["doctor"]), "store"), json!(["fail", "io"]));
    chmod(0o755);
}

// ---- secrets -------------------------------------------------------------

/// Every file below `dir` that holds the secret, except the one that may.
fn leaks(dir: &Path, allowed: &[&str], out: &mut Vec<PathBuf>) {
    for e in fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            leaks(&p, allowed, out);
        } else if !allowed.iter().any(|a| p.ends_with(a))
            && fs::read(&p).unwrap().windows(SECRET.len()).any(|w| w == SECRET.as_bytes())
        {
            out.push(p);
        }
    }
}

#[track_caller]
fn assert_silent(m: &Machine, args: &[&str], stdin: &str) -> Option<i32> {
    let mut code = None;
    for json in [true, false] {
        let all = [&["--verbose"], args].concat();
        let o = m.raw(json, &all, stdin);
        for (name, bytes) in [("stdout", &o.stdout), ("stderr", &o.stderr)] {
            let text = String::from_utf8_lossy(bytes);
            assert!(!text.contains(SECRET), "{args:?}: {name}: {text}");
        }
        code = o.status.code();
        let bin = m.fx.bin.file_name().unwrap().to_str().unwrap();
        let mut found = Vec::new();
        leaks(&m.fx.root, &["keyring.json", "credentials.toml", "stdin", bin], &mut found);
        assert!(found.is_empty(), "{args:?}: {found:?}");
    }
    code
}

#[test]
fn secrets_never_show() {
    for keyring in [true, false] {
        let mut m = Machine::new();
        if !keyring {
            m.keyring = "none".into();
        }
        let m = m.configure();
        m.save("one");
        let line = format!("{SECRET}\n");
        assert_eq!(assert_silent(&m, &["backend", "login", "--user", "AKID"], &line), Some(0));
        let all: &[&[&str]] = &[
            &["backend", "show"],
            &["backend", "test"],
            &["backend", "set", "s3", "--prefix", "p"],
            &["sync", "--assume-not-running"],
            &["sync"],
            &["conflict", "list"],
            &["conflict", "show", GAME],
            &["conflict", "use", GAME, "--side", "local"],
            &["conflict", "defer", GAME],
            &["devices"],
            &["devices", "adopt", "d-x"],
            &["doctor"],
            &["scan", "--offline"],
            &["snapshot", GAME],
            &["list"],
            &["restore", GAME, "x"],
            &["verify"],
            &["gc"],
            &["override", "show"],
            &["discover"],
        ];
        for fail in [None, Some("network"), Some("auth"), Some("quota")] {
            for args in all {
                let fail = fail.map_or(vec![], |f| vec!["--fake-backend-fail", f]);
                assert_silent(&m, &[&fail[..], args].concat(), "");
            }
        }
        // Secrets in the wrong place are not repeated.
        let url = format!("https://u:{SECRET}@x");
        let query = format!("https://x/?k={SECRET}");
        let option = format!("--password={SECRET}");
        let spaced = format!("{SECRET} !");
        for args in [
            &["backend", "login", SECRET][..],
            &["backend", "credential", "set", SECRET],
            &["backend", "login", &option],
            &["backend", "set", "s3", &option],
            &["backend", "set", "s3", "--endpoint", &url],
            &["backend", "set", "s3", "--endpoint", &query],
            &["backend", "set", "s3", "--credential-ref", &spaced],
        ] {
            assert_eq!(assert_silent(&m, args, ""), Some(2), "{args:?}");
        }
    }
}

/// Edited by hand, and wrong.
#[test]
fn secrets_in_the_config_file_are_not_shown() {
    let url = format!("kind = \"webdav\"\nendpoint = \"https://u:{SECRET}@x\"");
    let key = format!("kind = \"s3\"\nsecret_access_key = \"{SECRET}\"\nbucket = \"b\"");
    for section in [url, key] {
        let m = Machine::new();
        fs::write(m.fx.root.join("cfg/config.toml"), format!("[backend]\n{section}\n")).unwrap();
        for args in [
            &["backend", "show"][..],
            &["backend", "test"],
            &["backend", "login", "--user", "x"],
            &["sync"],
            &["devices"],
            &["doctor"],
        ] {
            for json in [true, false] {
                let o = m.raw(json, &[&["--verbose"], args].concat(), "x\n");
                let text = [o.stdout, o.stderr].concat();
                let text = String::from_utf8_lossy(&text);
                assert!(!text.contains(SECRET), "{args:?}: {text}");
            }
        }
    }
}

/// The real way to rclone, with an rclone that prints all it knows and dies.
#[cfg(unix)]
#[test]
fn a_talkative_rclone_is_cleaned_up_after() {
    use std::os::unix::fs::PermissionsExt;
    let m = Machine::configured();
    let bin = m.fx.root.join("talkative");
    let script = "#!/bin/sh\n\
        [ \"$1\" = version ] && { echo 'rclone v1.2.3'; exit; }\n\
        echo \"key $RCLONE_CONFIG_SAVEHARBOUR_SECRET_ACCESS_KEY\" >&2\nexit 1\n";
    fs::write(&bin, script).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let real = |args: &[&str]| {
        let all = [&["--verbose", "--fake-keyring", &m.keyring], args].concat();
        let mut c = m.fx.cmd(&all);
        c.env("RCLONE_BIN", &bin);
        m.fx.prepare(&mut c);
        spawn(&mut c)
    };
    for (args, code) in [(&["backend", "test"][..], 20), (&["sync"], 20), (&["doctor"], 1)] {
        let o = real(args);
        let text = [&o.stdout[..], &o.stderr[..]].concat();
        let text = String::from_utf8_lossy(&text);
        assert_eq!(o.status.code(), Some(code), "{args:?}: {text}");
        assert!(text.contains("key ***") && !text.contains(SECRET), "{args:?}: {text}");
    }
    let v: Value = serde_json::from_slice(&real(&["doctor"]).stdout).unwrap();
    assert_eq!(status(&v, "rclone"), json!(["ok", null]));
}
