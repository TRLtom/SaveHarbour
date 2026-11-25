//! Life of the rclone process.

use super::classify::Scrubber;
use super::env::{self, RemoteEnv};
use super::rc::{Endpoint, token};
use crate::error::{Error, Result};
use crate::secret::Secret;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// Restarts in a row before giving up.
const MAX_RESTARTS: u32 = 3;
const START_TIMEOUT: Duration = Duration::from_secs(15);
/// Longest line of rclone's log that is looked at.
const MAX_LINE: u64 = 8 * 1024;

pub(super) enum LaunchError {
    /// Trying again is pointless.
    Absent(Error),
    /// It did not come up.
    Failed(String),
}

type Launched = std::result::Result<Box<dyn Sidecar>, LaunchError>;

pub(super) trait Launcher: Send + Sync {
    fn launch(&self) -> Launched;
}

/// A started rclone, stopped on drop.
pub(super) trait Sidecar: Send {
    fn endpoint(&self) -> Arc<Endpoint>;
    /// Whether the process is there at all.
    fn alive(&mut self) -> bool;
    /// Whether it answers.
    fn healthy(&self) -> bool {
        self.endpoint().healthy()
    }
}

#[derive(Default)]
struct State {
    sidecar: Option<Box<dyn Sidecar>>,
    started: bool,
    suspect: bool,
    restarts: u32,
    stopped: bool,
}

/// Starts rclone when it is first needed, and again when it is gone or hangs:
/// at most [`MAX_RESTARTS`] times without a single answer in between, after
/// which this backend stays unavailable.
pub(super) struct Supervisor {
    launcher: Box<dyn Launcher>,
    state: Mutex<State>,
    sleep: fn(Duration),
}

impl Supervisor {
    pub(super) fn new(launcher: Box<dyn Launcher>) -> Self {
        Self { launcher, state: Mutex::default(), sleep: std::thread::sleep }
    }

    pub(super) fn endpoint(&self) -> Result<Arc<Endpoint>> {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if st.stopped {
            return Err(Error::BackendUnavailable("rclone: it was stopped".into()));
        }
        if let Some(s) = &mut st.sidecar {
            let endpoint = s.endpoint();
            if s.alive() && (!st.suspect || st.sidecar.as_ref().is_some_and(|s| s.healthy())) {
                st.suspect = false;
                return Ok(endpoint);
            }
        }
        st.sidecar = None;
        let mut why = "it keeps failing".to_owned();
        loop {
            if st.started {
                if st.restarts >= MAX_RESTARTS {
                    return Err(Error::BackendUnavailable(format!("rclone: {why}")));
                }
                st.restarts += 1;
                (self.sleep)(Duration::from_millis(500) * 2u32.pow(st.restarts - 1));
            }
            match self.launcher.launch() {
                Err(LaunchError::Absent(e)) => return Err(e),
                Err(LaunchError::Failed(e)) => why = e,
                Ok(s) if s.healthy() => {
                    let endpoint = s.endpoint();
                    (st.sidecar, st.started, st.suspect) = (Some(s), true, false);
                    return Ok(endpoint);
                }
                Ok(_) => why = "it does not answer".into(),
            }
            st.started = true;
        }
    }

    /// No rclone from here on.
    pub(super) fn stop(&self) {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        (st.sidecar, st.stopped) = (None, true);
    }

    /// rclone answered, if only with an error.
    pub(super) fn note_answer(&self) {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        st.restarts = 0;
    }

    /// rclone did not answer: check it before it is used again.
    pub(super) fn note_silence(&self) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).suspect = true;
    }
}

/// An rclone somebody else started.
pub(super) struct Attached(Arc<Endpoint>);

impl Attached {
    pub(super) fn new(endpoint: Endpoint) -> Self {
        Self(Arc::new(endpoint))
    }
}

impl Launcher for Attached {
    fn launch(&self) -> Launched {
        Ok(Box::new(Self(self.0.clone())))
    }
}

impl Sidecar for Attached {
    fn endpoint(&self) -> Arc<Endpoint> {
        self.0.clone()
    }

    fn alive(&mut self) -> bool {
        true
    }
}

/// Starts `rclone rcd`.
pub(super) struct Process {
    remote: RemoteEnv,
    scrubber: Scrubber,
    find: fn() -> Result<PathBuf>,
}

impl Process {
    pub(super) fn new(remote: RemoteEnv, scrubber: Scrubber) -> Self {
        Self { remote, scrubber, find: super::find }
    }
}

impl Launcher for Process {
    fn launch(&self) -> Launched {
        let bin = (self.find)().map_err(LaunchError::Absent)?;
        let base = env::base(|n| std::env::var_os(n));
        let (user, pass) = match (token(), token()) {
            (Ok(u), Ok(p)) => (u, p),
            (Err(e), _) | (_, Err(e)) => return Err(LaunchError::Absent(e)),
        };
        let clear = self.remote.clear_password.as_ref();
        let obscured = clear.map(|p| obscure(&bin, &base, p)).transpose()?;
        let vars = self.remote.vars(&base, obscured.as_ref(), &user, &pass);

        let mut cmd = command(&bin);
        // No config file. With authentication, `--rc-serve` is for us alone.
        cmd.args(["rcd", "--rc-addr", "127.0.0.1:0", "--rc-no-auth=false", "--rc-serve"]);
        cmd.arg("--config=");
        cmd.envs(vars.iter().map(|(k, v)| (k, v.expose())));
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
        let child = cmd.spawn().map_err(|e| failed(&e))?;
        // From here on dropping it stops it.
        let mut child = Running(child);
        let lines = child.0.stderr.take().map(follow);
        let port = lines.ok_or_else(|| "no log".to_owned()).and_then(|l| wait_for_port(&l));
        match port {
            Ok(port) => {
                let endpoint = Arc::new(Endpoint::new(port, &user, &pass));
                Ok(Box::new(Started { endpoint, child }))
            }
            Err(why) => Err(LaunchError::Failed(self.scrubber.scrub(&why))),
        }
    }
}

/// rclone's reversible encoding of passwords, done by rclone.
fn obscure(
    bin: &Path,
    base: &[(String, OsString)],
    clear: &Secret<String>,
) -> std::result::Result<Secret<String>, LaunchError> {
    if clear.expose().contains(['\n', '\r']) {
        // rclone reads one line.
        let msg = "the password contains a line break".into();
        return Err(LaunchError::Absent(Error::Invalid(msg)));
    }
    let mut cmd = command(bin);
    cmd.args(["obscure", "-", "--config="]);
    cmd.envs(base.iter().map(|(k, v)| (k, v)));
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = Running(cmd.spawn().map_err(|e| failed(&e))?);
    if let Some(mut w) = child.0.stdin.take() {
        // If it does not read, it does not answer either.
        let _ = w.write_all(clear.expose().as_bytes()).and_then(|()| w.write_all(b"\n"));
    }
    match reply(&mut child) {
        Some(text) if !text.trim().is_empty() => Ok(text.trim().to_owned().into()),
        _ => Err(LaunchError::Failed("`rclone obscure` failed".into())),
    }
}

/// What a short-lived rclone prints.
fn reply(child: &mut Running) -> Option<String> {
    let (tx, rx) = mpsc::channel();
    let stdout = child.0.stdout.take();
    std::thread::spawn(move || {
        let mut text = String::new();
        let read = stdout.map(|o| o.take(MAX_LINE).read_to_string(&mut text));
        let _ = tx.send(read.is_some_and(|r| r.is_ok()).then_some(text));
    });
    rx.recv_timeout(START_TIMEOUT).ok().flatten()
}

pub(super) fn version(bin: &Path) -> Result<String> {
    let bad = |why: String| Error::BackendUnavailable(format!("{}: {why}", bin.display()));
    let mut cmd = command(bin);
    cmd.args(["version", "--config="]).envs(env::base(|n| std::env::var_os(n)));
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = Running(cmd.spawn().map_err(|e| bad(format!("cannot be started: {e}")))?);
    let text = reply(&mut child).unwrap_or_default();
    let version = text.lines().next().and_then(|l| l.trim().strip_prefix("rclone "));
    let version = version.filter(|v| v.chars().all(|c| c.is_ascii_graphic()));
    version.map(str::to_owned).ok_or_else(|| bad("does not say its version".into()))
}

/// With an empty environment.
fn command(bin: &Path) -> Command {
    let mut cmd = Command::new(bin);
    cmd.env_clear().current_dir(std::env::temp_dir());
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::os::windows::process::CommandExt::creation_flags(&mut cmd, CREATE_NO_WINDOW);
    }
    cmd
}

fn failed(e: &std::io::Error) -> LaunchError {
    LaunchError::Failed(format!("cannot be started: {e}"))
}

/// Read the log to its end, or rclone would block on a full pipe. Only lines
/// wanted by the receiver are kept.
fn follow(stderr: ChildStderr) -> Receiver<String> {
    let (tx, rx) = mpsc::sync_channel(64);
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stderr);
        let mut line = Vec::new();
        loop {
            line.clear();
            match reader.by_ref().take(MAX_LINE).read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let _ = tx.try_send(String::from_utf8_lossy(&line).trim().to_owned());
                }
            }
        }
    });
    rx
}

fn wait_for_port(lines: &Receiver<String>) -> std::result::Result<u16, String> {
    let deadline = std::time::Instant::now() + START_TIMEOUT;
    let mut last = "it did not say its port".to_owned();
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match lines.recv_timeout(left) {
            Ok(line) => match port_in(&line) {
                Some(port) => return Ok(port),
                None if !line.is_empty() => last = line,
                None => {}
            },
            Err(_) => return Err(last),
        }
    }
}

/// From `… Serving remote control on http://127.0.0.1:41823/`.
fn port_in(line: &str) -> Option<u16> {
    let (_, rest) = line.split_once("http://127.0.0.1:")?;
    let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    rest[..end].parse().ok().filter(|p| *p != 0)
}

/// Killed and reaped on drop.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Started {
    endpoint: Arc<Endpoint>,
    child: Running,
}

impl Sidecar for Started {
    fn endpoint(&self) -> Arc<Endpoint> {
        self.endpoint.clone()
    }

    fn alive(&mut self) -> bool {
        matches!(self.child.0.try_wait(), Ok(None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};

    /// What the fake process does.
    #[derive(Default)]
    struct World {
        launches: AtomicUsize,
        stopped: AtomicUsize,
        absent: AtomicBool,
        fails: AtomicBool,
        dead: AtomicBool,
        sick: AtomicBool,
    }

    struct Fake(Arc<World>);
    impl Launcher for Fake {
        fn launch(&self) -> Launched {
            if self.0.absent.load(SeqCst) {
                return Err(LaunchError::Absent(Error::BackendUnavailable("absent".into())));
            }
            self.0.launches.fetch_add(1, SeqCst);
            if self.0.fails.load(SeqCst) {
                return Err(LaunchError::Failed("boom".into()));
            }
            self.0.dead.store(false, SeqCst);
            Ok(Box::new(FakeChild(self.0.clone())))
        }
    }

    struct FakeChild(Arc<World>);
    impl Sidecar for FakeChild {
        fn endpoint(&self) -> Arc<Endpoint> {
            let t = || Secret::new(String::new());
            Arc::new(Endpoint::new(1, &t(), &t()))
        }
        fn alive(&mut self) -> bool {
            !self.0.dead.load(SeqCst)
        }
        fn healthy(&self) -> bool {
            !self.0.sick.load(SeqCst)
        }
    }
    impl Drop for FakeChild {
        fn drop(&mut self) {
            self.0.stopped.fetch_add(1, SeqCst);
        }
    }

    fn fixture() -> (Arc<World>, Supervisor) {
        let w = Arc::new(World::default());
        let launcher = Box::new(Fake(w.clone()));
        (w, Supervisor { launcher, state: Mutex::default(), sleep: |_| {} })
    }

    #[test]
    fn starts_lazily_once_and_stops_on_drop() {
        let (w, s) = fixture();
        assert_eq!(w.launches.load(SeqCst), 0);
        s.endpoint().unwrap();
        s.endpoint().unwrap();
        assert_eq!(w.launches.load(SeqCst), 1);
        drop(s);
        assert_eq!(w.stopped.load(SeqCst), 1);
    }

    #[test]
    fn stopped_for_good() {
        let (w, s) = fixture();
        s.endpoint().unwrap();
        s.stop();
        assert_eq!(w.stopped.load(SeqCst), 1);
        s.note_answer();
        assert!(matches!(s.endpoint(), Err(Error::BackendUnavailable(_))));
        assert_eq!(w.launches.load(SeqCst), 1);
    }

    #[test]
    fn absent_is_typed_and_not_counted() {
        let (w, s) = fixture();
        w.absent.store(true, SeqCst);
        for _ in 0..9 {
            assert!(matches!(s.endpoint(), Err(Error::BackendUnavailable(_))));
        }
        w.absent.store(false, SeqCst);
        s.endpoint().unwrap();
    }

    #[test]
    fn restarts_at_most_three_times() {
        for (fails, sick) in [(true, false), (false, true)] {
            let (w, s) = fixture();
            w.fails.store(fails, SeqCst);
            w.sick.store(sick, SeqCst);
            for _ in 0..3 {
                assert!(matches!(s.endpoint(), Err(Error::BackendUnavailable(_))));
                assert_eq!(w.launches.load(SeqCst), 4);
            }
            let unwanted = if fails { 0 } else { 4 };
            assert_eq!(w.stopped.load(SeqCst), unwanted, "no orphans");
        }
    }

    #[test]
    fn crashes_count_until_there_is_an_answer() {
        let (w, s) = fixture();
        s.endpoint().unwrap();
        for _ in 0..3 {
            w.dead.store(true, SeqCst);
            s.endpoint().unwrap();
        }
        w.dead.store(true, SeqCst);
        assert!(s.endpoint().is_err());
        assert_eq!(w.stopped.load(SeqCst), 4);

        let (w, s) = fixture();
        s.endpoint().unwrap();
        for _ in 0..20 {
            w.dead.store(true, SeqCst);
            s.endpoint().unwrap();
            s.note_answer();
        }
    }

    #[test]
    fn a_silent_one_is_checked_before_reuse() {
        let (w, s) = fixture();
        s.endpoint().unwrap();
        s.note_silence();
        s.endpoint().unwrap();
        assert_eq!(w.launches.load(SeqCst), 1, "it was fine");
        s.note_silence();
        w.sick.store(true, SeqCst);
        assert!(s.endpoint().is_err());
        assert_eq!(w.stopped.load(SeqCst), 4, "original and three restarts");
    }

    #[test]
    fn port_is_read_from_the_log() {
        let line = "2026/11/25 10:00:00 NOTICE: Serving remote control on http://127.0.0.1:41823/";
        assert_eq!(port_in(line), Some(41823));
        for bad in ["", "http://127.0.0.1:", "http://127.0.0.1:0/", "http://10.0.0.1:99/"] {
            assert_eq!(port_in(bad), None, "{bad}");
        }
        let (tx, rx) = mpsc::channel();
        tx.send("CRITICAL: no such flag".to_owned()).unwrap();
        drop(tx);
        assert_eq!(wait_for_port(&rx), Err("CRITICAL: no such flag".into()));
    }

    #[cfg(unix)]
    mod real_process {
        use super::super::*;
        use crate::config::{BackendConfig, BackendKind};
        use crate::credentials::Credentials;
        use std::os::unix::fs::PermissionsExt;

        /// Needs `/bin/sh`, so not part of CI.
        #[test]
        #[ignore = "starts a process"]
        fn environment_is_clean_and_the_process_is_stopped() {
            fn find() -> Result<PathBuf> {
                Ok(std::env::temp_dir().join(format!("saveharbour-rc-{}", std::process::id())))
            }
            let bin = find().unwrap();
            let out = bin.with_extension("out");
            let script = format!(
                "#!/bin/sh\nif [ \"$1\" = obscure ]; then read p; echo \"ob-$p\"; exit; fi\n\
                 {{ echo $$; echo \"$@\"; /usr/bin/env; }} > {}\n\
                 echo 'NOTICE: Serving remote control on http://127.0.0.1:9/' >&2\n\
                 exec /bin/sleep 60\n",
                out.display()
            );
            std::fs::write(&bin, script).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            let config = BackendConfig { kind: BackendKind::Webdav, ..Default::default() };
            let credentials =
                Credentials::Webdav { user: "u".into(), password: "pw".to_owned().into() };
            let process = Process {
                remote: RemoteEnv::new(&config, &credentials),
                scrubber: Scrubber::new(&credentials),
                find,
            };
            let Ok(mut started) = process.launch() else { panic!("not started") };
            assert!(started.alive());
            let seen = std::fs::read_to_string(&out).unwrap();
            assert!(seen.contains("RCLONE_CONFIG_SAVEHARBOUR_PASS=ob-pw\n"), "{seen}");
            assert!(seen.contains("rcd --rc-addr 127.0.0.1:0 --rc-no-auth=false"), "{seen}");
            assert!(!seen.contains("\nHOME=") && !seen.contains("CARGO"), "{seen}");
            let pid = seen.lines().next().unwrap().to_owned();
            let proc = PathBuf::from(format!("/proc/{pid}"));
            assert!(proc.exists());
            drop(started);
            assert!(!proc.exists(), "orphan");
            let _ = (std::fs::remove_file(&bin), std::fs::remove_file(&out));
        }
    }
}
