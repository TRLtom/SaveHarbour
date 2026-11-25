//! Decide from the process table whether a game is running. Pure matching; the
//! table comes from a [`ProcessSource`], so every rule can be tested anywhere.

use super::process::{RunState, RunningDetector};
use crate::model::ProcessHints;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How long the program names found in an install directory are remembered.
const NAMES_TTL: Duration = Duration::from_secs(3600);

/// One live process, as far as it could be read.
#[derive(Debug, Clone, Default)]
pub struct Process {
    /// Process id.
    pub pid: u32,
    /// Short name.
    pub name: String,
    /// Executable.
    pub exe: Option<PathBuf>,
    /// Command line, program first (Linux only).
    pub args: Vec<OsString>,
    /// Working directory (Linux only).
    pub cwd: Option<PathBuf>,
    /// Steam app ids it was started for (Linux only).
    pub steam_ids: Vec<u32>,
    /// Wine prefixes it uses (Linux only).
    pub prefixes: Vec<PathBuf>,
    /// Might belong to this user's game, but could not be inspected.
    pub opaque: bool,
}

/// A complete listing.
#[derive(Debug, Clone, Default)]
pub struct ProcessTable {
    /// Everything alive.
    pub processes: Vec<Process>,
    /// App id the Steam client says is running.
    pub steam_running: Option<u32>,
    /// Whether command lines and environments are part of the listing.
    pub detailed: bool,
}

/// Lists processes. An error, or an incomplete listing, must be an `Err`: it
/// makes every game's state unknown, which counts as running.
pub trait ProcessSource: Send + Sync {
    /// List now.
    fn list(&self) -> io::Result<ProcessTable>;
}

/// Program names below a directory, or `None` if they could not be listed.
type Names = (Instant, Option<HashSet<String>>);

/// [`RunningDetector`] over a [`ProcessSource`].
pub struct ProcessDetector {
    source: Box<dyn ProcessSource>,
    home: PathBuf,
    names: Mutex<HashMap<PathBuf, Names>>,
}

impl ProcessDetector {
    /// Detector for this machine. `home` guards against install directories so
    /// broad that everything would seem to run from them.
    pub fn system(home: impl Into<PathBuf>) -> Self {
        Self::new(Box::new(super::SystemProcesses), home)
    }

    /// Detector over any source.
    pub fn new(source: Box<dyn ProcessSource>, home: impl Into<PathBuf>) -> Self {
        Self { source, home: home.into(), names: Mutex::default() }
    }

    fn judge(&self, t: &ProcessTable, hints: &ProcessHints) -> RunState {
        let target = Target::new(hints, &self.home);
        let steam_up = || {
            t.processes
                .iter()
                .any(|p| p.name.eq_ignore_ascii_case("steam.exe") || p.name == "steam")
        };
        // The value survives a Steam crash, so it only counts while Steam runs.
        let hinted =
            hints.steam_app_id.is_some() && hints.steam_app_id == t.steam_running && steam_up();
        if hinted || t.processes.iter().any(|p| target.matches(p)) {
            return RunState::Running;
        }
        if !target.decisive(t.detailed)
            || t.processes.iter().any(|p| p.opaque && self.maybe(&target, p, t.detailed))
        {
            return RunState::Unknown;
        }
        RunState::Idle
    }

    /// Whether a process that could not be inspected may be this game.
    fn maybe(&self, target: &Target, p: &Process, detailed: bool) -> bool {
        if detailed {
            // An absolute program path was already compared, and a bare name was
            // found through PATH. A relative one is only ambiguous if it could
            // resolve inside the install directory: a launcher helper whose
            // argv[0] merely contains slashes (Decky's `CSS Loader (/path)`) is
            // a different program, and treating it as a possible match pins every
            // game at `Unknown` for the whole session.
            let Some(first) = p.args.first() else {
                return true;
            };
            let bytes = first.as_encoded_bytes();
            if bytes.first() == Some(&b'-') {
                return false;
            }
            let path = Path::new(first);
            if path.is_absolute() {
                return false;
            }
            // A bare name is resolved through PATH, so it says nothing here. Only
            // a relative path with a separator can point at a file beside an
            // unknown start directory.
            if !bytes.iter().any(|b| b"/\\".contains(b)) {
                return false;
            }
            return match p.cwd.as_deref() {
                Some(cwd) => target.inside(&normal(&cwd.join(path))),
                // The start directory cannot be read (a hardened service), so the
                // path cannot be resolved. Fall back to whether the program it
                // names exists in the install directory at all.
                None => match path.file_name().and_then(|n| n.to_str()).map(str::to_lowercase) {
                    Some(name) => target.dirs.iter().any(|d| match self.names(d) {
                        Some(found) if !found.is_empty() => found.contains(&name),
                        _ => true,
                    }),
                    None => true,
                },
            };
        }
        target.dirs.iter().any(|d| match self.names(d) {
            Some(found) if !found.is_empty() => found.contains(&p.name.to_lowercase()),
            _ => true,
        })
    }

    /// Programs in an install directory, cached for [`NAMES_TTL`].
    fn names(&self, d: &Path) -> Option<HashSet<String>> {
        let mut cache = self.names.lock().unwrap_or_else(PoisonError::into_inner);
        if !cache.get(d).is_some_and(|(at, _)| at.elapsed() < NAMES_TTL) {
            cache.insert(d.to_owned(), (Instant::now(), program_names(d).ok()));
        }
        cache.get(d).and_then(|(_, names)| names.clone())
    }
}

impl RunningDetector for ProcessDetector {
    fn state(&self, _: &str, hints: &ProcessHints) -> RunState {
        match self.source.list() {
            Ok(t) => self.judge(&t, hints),
            Err(_) => RunState::Unknown,
        }
    }

    fn states(&self, games: &[&ProcessHints]) -> Vec<RunState> {
        match self.source.list() {
            Ok(t) => games.iter().map(|h| self.judge(&t, h)).collect(),
            Err(_) => vec![RunState::Unknown; games.len()],
        }
    }

    fn can_watch(&self, hints: &ProcessHints) -> bool {
        Target::new(hints, &self.home).decisive(!cfg!(windows))
    }
}

/// [`ProcessHints`] with paths in every spelling a process may report.
struct Target {
    app: Option<u32>,
    dirs: Vec<PathBuf>,
    prefixes: Vec<PathBuf>,
}

impl Target {
    fn new(h: &ProcessHints, home: &Path) -> Self {
        let dirs = h.install_dir.as_deref().filter(|d| !too_broad(d, home));
        Self {
            app: h.steam_app_id.filter(|i| *i != 0),
            dirs: dirs.map(spellings).unwrap_or_default(),
            prefixes: h.wine_prefix.as_deref().map(spellings).unwrap_or_default(),
        }
    }

    /// Whether "no match" proves that the game is not running.
    fn decisive(&self, detailed: bool) -> bool {
        !self.dirs.is_empty() || (detailed && !self.prefixes.is_empty())
    }

    fn matches(&self, p: &Process) -> bool {
        self.app.is_some_and(|a| p.steam_ids.contains(&a))
            || p.exe.as_deref().is_some_and(|e| self.inside(e))
            || p.prefixes.iter().any(|x| self.same_prefix(x))
            || self.args_match(p)
    }

    fn inside(&self, path: &Path) -> bool {
        self.dirs.iter().any(|d| starts_with(path, d))
    }

    fn same_prefix(&self, used: &Path) -> bool {
        // Proton-style prefixes keep `drive_c` in `pfx`; launchers name either.
        !self.prefixes.is_empty()
            && [used.to_owned(), used.join("pfx")]
                .iter()
                .flat_map(|u| spellings(u))
                .any(|u| self.prefixes.contains(&u))
    }

    /// Scripts, jars and Windows programs: the executable is an interpreter or
    /// Wine, and the game itself is an argument.
    fn args_match(&self, p: &Process) -> bool {
        !self.dirs.is_empty()
            && p.args.iter().enumerate().any(|(i, a)| {
                let Some(path) = arg_path(a, p.cwd.as_deref()) else { return false };
                // A bare name only names a file here if there is one.
                let named = i == 0 && a.as_encoded_bytes().iter().any(|b| b"/\\".contains(b));
                self.inside(&path) && (named || path.is_file())
            })
    }
}

/// The file an argument may name: absolute, relative, or on Wine's `Z:` drive.
fn arg_path(arg: &OsString, cwd: Option<&Path>) -> Option<PathBuf> {
    if arg.is_empty() || arg.as_encoded_bytes()[0] == b'-' {
        return None;
    }
    if let Some(s) = arg.to_str()
        && s.get(..2).is_some_and(|d| d.eq_ignore_ascii_case("z:"))
    {
        return Some(normal(Path::new(&s[2..].replace('\\', "/"))));
    }
    let path = Path::new(arg);
    match path.is_absolute() {
        true => Some(normal(path)),
        false => Some(normal(&cwd?.join(path))),
    }
}

/// Resolve `.` and `..` textually.
fn normal(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => drop(out.pop()),
            c => out.push(c),
        }
    }
    out
}

/// The path as given and with symlinks resolved.
fn spellings(p: &Path) -> Vec<PathBuf> {
    let mut v = vec![normal(p)];
    if let Ok(c) = p.canonicalize() {
        let text = c.to_str().and_then(|s| s.strip_prefix(r"\\?\"));
        let c = match text {
            Some(s) if cfg!(windows) && !s.starts_with("UNC") => PathBuf::from(s),
            _ => c,
        };
        if !v.contains(&c) {
            v.push(c);
        }
    }
    v
}

fn starts_with(path: &Path, dir: &Path) -> bool {
    if cfg!(windows) {
        let low = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
        return low(path).starts_with(low(dir));
    }
    path.starts_with(dir)
}

/// Shortcuts may name any start directory. From these, unrelated programs run.
fn too_broad(dir: &Path, home: &Path) -> bool {
    let dir = normal(dir);
    let shared = ["/usr", "/bin", "/sbin", "/lib", "/lib64", "/app"];
    starts_with(home, &dir)
        || dir.parent().is_none()
        || shared.iter().any(|s| dir == Path::new(s) || dir.parent() == Some(Path::new(s)))
        || ["/usr/local/bin", "/opt", "/usr/share"].iter().any(|s| dir == Path::new(s))
        || (cfg!(windows)
            && ["program files", "program files (x86)", "windows", "system32"]
                .iter()
                .any(|n| dir.file_name().is_some_and(|f| f.eq_ignore_ascii_case(n))))
}

/// Lower-case names of all programs below `dir`.
fn program_names(dir: &Path) -> io::Result<HashSet<String>> {
    let (mut out, mut todo) = (HashSet::new(), vec![dir.to_owned()]);
    while let Some(d) = todo.pop() {
        let entries = match std::fs::read_dir(&d) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            r => r?,
        };
        for e in entries {
            let e = e?;
            if e.file_type()?.is_dir() {
                todo.push(e.path());
            } else {
                let name = e.file_name().to_string_lossy().to_lowercase();
                // Windows programs carry `.exe`; native binaries usually have no
                // extension at all.
                if name.ends_with(".exe") || !name.contains('.') {
                    out.insert(name);
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed(Mutex<Option<ProcessTable>>);
    impl ProcessSource for Fixed {
        fn list(&self) -> io::Result<ProcessTable> {
            self.0.lock().unwrap().clone().ok_or_else(|| io::Error::other("no listing"))
        }
    }

    fn state_in(table: Option<ProcessTable>, h: &ProcessHints) -> RunState {
        ProcessDetector::new(Box::new(Fixed(Mutex::new(table))), "/home/deck").state("g", h)
    }

    fn state(p: Process, h: &ProcessHints) -> RunState {
        let t = ProcessTable { processes: vec![p], detailed: true, ..Default::default() };
        state_in(Some(t), h)
    }

    fn dir(d: &str) -> ProcessHints {
        ProcessHints { install_dir: Some(d.into()), ..Default::default() }
    }

    #[cfg(unix)]
    fn args(a: &[&str]) -> Vec<OsString> {
        a.iter().map(Into::into).collect()
    }

    #[test]
    fn nothing_is_idle_only_with_proof() {
        let idle = |h| state(Process::default(), &h);
        assert_eq!(idle(dir("/games/x")), RunState::Idle);
        assert_eq!(idle(ProcessHints::default()), RunState::Unknown);
        let id = ProcessHints { steam_app_id: Some(5), ..Default::default() };
        assert_eq!(idle(id), RunState::Unknown);
        assert_eq!(state_in(None, &dir("/games/x")), RunState::Unknown);
        for d in ["/", "/home", "/home/deck", "/usr/bin", "/opt"] {
            assert_eq!(idle(dir(d)), RunState::Unknown, "{d}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn unix_paths_match_on_component_borders() {
        let exe = |e: &str| Process { exe: Some(e.into()), ..Default::default() };
        assert_eq!(state(exe("/games/x/bin/g"), &dir("/games/x")), RunState::Running);
        assert_eq!(state(exe("/games/xy/g"), &dir("/games/x")), RunState::Idle);
        let wine = Process { args: args(&[r"Z:\games\x\g.exe"]), ..Default::default() };
        assert_eq!(state(wine, &dir("/games/x")), RunState::Running);
    }

    #[cfg(unix)]
    #[test]
    fn script_arguments_match_files_only() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        std::fs::write(root.join("run.sh"), "").unwrap();
        let h = ProcessHints { install_dir: Some(root.clone()), ..Default::default() };
        let p = |a: &[&str]| Process {
            args: args(a),
            cwd: Some(root.clone()),
            exe: Some(std::env::temp_dir().join("sh-elsewhere")),
            ..Default::default()
        };
        assert_eq!(state(p(&["sh", "run.sh"]), &h), RunState::Running);
        assert_eq!(state(p(&["sh", "./run.sh"]), &h), RunState::Running);
        assert_eq!(state(p(&["ls", root.to_str().unwrap()]), &h), RunState::Idle);
    }

    #[test]
    fn steam_ids_and_prefixes() {
        let h = ProcessHints {
            steam_app_id: Some(7),
            wine_prefix: Some("/c/7/pfx".into()),
            ..Default::default()
        };
        let id = |n| Process { steam_ids: vec![n], ..Default::default() };
        assert_eq!(state(id(7), &h), RunState::Running);
        assert_eq!(state(id(8), &h), RunState::Idle);
        let pfx = |p: &str| Process { prefixes: vec![p.into()], ..Default::default() };
        assert_eq!(state(pfx("/c/7/pfx"), &h), RunState::Running);
        assert_eq!(state(pfx("/c/7"), &h), RunState::Running);
        assert_eq!(state(pfx("/c/8"), &h), RunState::Idle);
    }

    #[cfg(unix)]
    #[test]
    fn opaque_unix_processes() {
        let p = |a: &[&str]| Process { opaque: true, args: args(a), ..Default::default() };
        let h = dir("/games/x");
        assert_eq!(state(p(&["gamescope"]), &h), RunState::Idle);
        assert_eq!(state(p(&["/usr/bin/ssh-agent"]), &h), RunState::Idle);
        assert_eq!(state(p(&["/games/x/g"]), &h), RunState::Running);
        // No start directory: cannot rule the game out.
        assert_eq!(state(p(&["bin/g"]), &h), RunState::Unknown);
        assert_eq!(state(p(&[]), &h), RunState::Unknown);
    }

    /// A help screen that mentions a path is not a relative program path.
    /// Decky's CSS Loader announces itself as `CSS Loader (/…/main.py)` and has an
    /// unreadable start directory; treating that as a possible game pinned every
    /// game at `Unknown` for the whole session on a real CachyOS box.
    #[cfg(unix)]
    #[test]
    fn opaque_helper_with_a_path_in_its_title_is_not_a_match() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("bin")).unwrap();
        std::fs::write(root.join("bin/g"), "").unwrap();
        let h = ProcessHints { install_dir: Some(root.clone()), ..Default::default() };
        let helper = Process {
            opaque: true,
            args: args(&["CSS Loader (/home/deck/homebrew/plugins/SDH-CssLoader/main.py)"]),
            cwd: Some("/home/deck".into()),
            ..Default::default()
        };
        assert_eq!(state(helper.clone(), &h), RunState::Idle);
        // Nor is it one when the start directory cannot be read at all.
        let no_cwd = Process { cwd: None, ..helper.clone() };
        assert_eq!(state(no_cwd, &h), RunState::Idle);
        // Without a start directory, a name that does exist in the install is still
        // too close to call.
        let maybe_game = Process {
            opaque: true,
            args: args(&["./g"]),
            cwd: Some(root.clone()),
            ..Default::default()
        };
        assert_eq!(state(maybe_game, &h), RunState::Running);
        let named_only =
            Process { opaque: true, args: args(&["sub/g"]), cwd: None, ..Default::default() };
        assert_eq!(state(named_only, &h), RunState::Unknown);
        // Resolving outside the install directory rules it out.
        let elsewhere = Process {
            opaque: true,
            args: args(&["bin/g"]),
            cwd: Some("/games/y".into()),
            ..Default::default()
        };
        assert_eq!(state(elsewhere, &h), RunState::Idle);
        // A flag is not a program.
        let flagged = Process {
            opaque: true,
            args: args(&["--css-loader"]),
            cwd: Some("/games/x".into()),
            ..Default::default()
        };
        assert_eq!(state(flagged, &h), RunState::Idle);
    }

    /// Windows rules: no command lines, opaque processes judged by name.
    #[test]
    fn name_only_tables() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("bin")).unwrap();
        std::fs::write(tmp.path().join("bin/Game.EXE"), "").unwrap();
        let h = ProcessHints {
            steam_app_id: Some(7),
            install_dir: Some(tmp.path().into()),
            ..Default::default()
        };
        let named = |n: &str, opaque| Process { name: n.into(), opaque, ..Default::default() };
        let t = |p, steam| ProcessTable {
            processes: vec![p],
            steam_running: steam,
            ..Default::default()
        };
        assert_eq!(state_in(Some(t(named("game.exe", true), None)), &h), RunState::Unknown);
        assert_eq!(state_in(Some(t(named("svc.exe", true), None)), &h), RunState::Idle);
        assert_eq!(state_in(Some(t(named("steam.exe", false), Some(7))), &h), RunState::Running);
        assert_eq!(state_in(Some(t(named("steam.exe", false), Some(8))), &h), RunState::Idle);
        // Stale registry value: Steam is gone.
        assert_eq!(state_in(Some(t(named("svc.exe", false), Some(7))), &h), RunState::Idle);
        let pfx = ProcessHints { wine_prefix: Some("/p".into()), ..Default::default() };
        assert_eq!(state_in(Some(t(named("svc.exe", false), None)), &pfx), RunState::Unknown);
    }
}
