//! Linux process listing from `/proc`. Read-only, unprivileged.

use super::detect::{Process, ProcessSource, ProcessTable};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

/// The real process table.
#[derive(Debug, Default)]
pub struct SystemProcesses;

impl ProcessSource for SystemProcesses {
    fn list(&self) -> io::Result<ProcessTable> {
        if Path::new("/.flatpak-info").exists() {
            // A sandbox has its own /proc without the host's games.
            return Err(io::Error::other("the process table of the host is not visible"));
        }
        let me = std::process::id();
        let uid = rustix::process::geteuid().as_raw();
        let (mut processes, mut saw_self) = (Vec::new(), false);
        for e in fs::read_dir("/proc")? {
            let e = e?;
            let Some(pid) = e.file_name().to_str().and_then(|s| s.parse().ok()) else { continue };
            if pid == me {
                saw_self = true;
                continue;
            }
            if let Some(p) = read(&e.path(), pid, uid)? {
                processes.push(p);
            }
        }
        match saw_self {
            true => Ok(ProcessTable { processes, steam_running: None, detailed: true }),
            false => Err(io::Error::other("/proc does not show this process")),
        }
    }
}

/// `None` once the process is gone.
fn gone<T>(r: io::Result<T>) -> io::Result<Option<T>> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(3) => Ok(None),
        Err(e) => Err(e),
    }
}

fn denied<T>(r: &io::Result<T>) -> bool {
    r.as_ref().is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied)
}

fn read(dir: &Path, pid: u32, uid: u32) -> io::Result<Option<Process>> {
    let Some(status) = gone(fs::read(dir.join("status")))? else { return Ok(None) };
    let status = String::from_utf8_lossy(&status);
    let field =
        |k: &str| status.lines().find_map(|l| l.strip_prefix(k)).map(str::trim).unwrap_or_default();
    let dead = field("State:").starts_with(['Z', 'X']);
    // A zombie leader may still have running threads.
    if dead && field("Threads:").parse().unwrap_or(1) <= 1 {
        return Ok(None);
    }
    let mine = field("Uid:").split_whitespace().next().and_then(|u| u.parse().ok()) == Some(uid);
    let mut p = Process { pid, name: field("Name:").to_owned(), ..Process::default() };
    let Some(args) = gone(fs::read(dir.join("cmdline")))? else { return Ok(None) };
    p.args = split(&args).map(OsString::from_vec).collect();
    p.steam_ids.extend(reaper_id(&p.args));
    let exe = fs::read_link(dir.join("exe"));
    let environ = fs::read(dir.join("environ"));
    p.opaque = mine && (dead || (denied(&exe) && denied(&environ)));
    p.exe = exe.ok().map(strip_deleted);
    p.cwd = fs::read_link(dir.join("cwd")).ok();
    environment(&mut p, &environ.unwrap_or_default());
    Ok(Some(p))
}

fn split(b: &[u8]) -> impl Iterator<Item = Vec<u8>> + '_ {
    b.strip_suffix(b"\0")
        .unwrap_or(b)
        .split(|c| *c == 0)
        .filter(move |_| !b.is_empty())
        .map(<[u8]>::to_vec)
}

/// The kernel marks executables replaced by an update.
fn strip_deleted(p: PathBuf) -> PathBuf {
    match p.as_os_str().as_bytes().strip_suffix(b" (deleted)") {
        Some(b) => PathBuf::from(OsString::from_vec(b.to_vec())),
        None => p,
    }
}

/// `reaper SteamLaunch AppId=123 -- …` lives as long as the game does.
fn reaper_id(args: &[OsString]) -> Option<u32> {
    args.get(1).filter(|a| *a == "SteamLaunch")?;
    args.iter().take(8).find_map(|a| a.to_str()?.strip_prefix("AppId=")?.parse().ok())
}

fn environment(p: &mut Process, environ: &[u8]) {
    let (mut wine, mut home) = (false, None);
    for var in environ.split(|c| *c == 0) {
        let Some(eq) = var.iter().position(|c| *c == b'=') else { continue };
        let (key, value) = (&var[..eq], &var[eq + 1..]);
        let path = || Some(PathBuf::from(OsString::from_vec(value.to_vec())));
        match key {
            b"SteamAppId" | b"SteamGameId" | b"STEAM_COMPAT_APP_ID" => {
                p.steam_ids.extend(std::str::from_utf8(value).ok().and_then(app_id));
            }
            b"WINEPREFIX" if !value.is_empty() => {
                wine = true;
                p.prefixes.extend(path());
            }
            b"STEAM_COMPAT_DATA_PATH" if !value.is_empty() => p.prefixes.extend(path()),
            b"HOME" => home = path(),
            _ => {}
        }
    }
    let is_wine = p
        .exe
        .as_deref()
        .and_then(Path::file_name)
        .is_some_and(|n| n.as_bytes().starts_with(b"wine"));
    if is_wine && !wine {
        p.prefixes.extend(home.map(|h| h.join(".wine")));
    }
}

/// A plain app id, or a 64-bit game id: mods keep the app id in the low 24 bits,
/// shortcuts keep theirs in the high 32.
fn app_id(s: &str) -> Option<u32> {
    let id: u64 = s.trim().parse().ok()?;
    let id = match (u32::try_from(id), (id >> 24) & 0xff) {
        (Ok(small), _) => small,
        (_, 1) => (id & 0xff_ffff) as u32,
        _ => (id >> 32) as u32,
    };
    (id != 0).then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids() {
        assert_eq!(app_id("1145350"), Some(1_145_350));
        assert_eq!(app_id("0"), None);
        assert_eq!(app_id("default"), None);
        let shortcut = (u64::from(3_000_000_001u32) << 32) | 0x0200_0000;
        assert_eq!(app_id(&shortcut.to_string()), Some(3_000_000_001));
        let modded = (77u64 << 32) | 0x0100_0000 | 220;
        assert_eq!(app_id(&modded.to_string()), Some(220));
        // Shortcut ids above 2^31 appear as plain ids, too.
        assert_eq!(app_id("3000000001"), Some(3_000_000_001));
    }

    #[test]
    fn parsing() {
        let args: Vec<OsString> =
            split(b"/x/reaper\0SteamLaunch\0AppId=42\0--\0").map(OsString::from_vec).collect();
        assert_eq!(reaper_id(&args), Some(42));
        assert_eq!(split(b"").count(), 0);
        let mut p = Process::default();
        environment(&mut p, b"SteamAppId=0\0SteamGameId=9\0WINEPREFIX=/p\0junk\0");
        assert_eq!((p.steam_ids, p.prefixes), (vec![9], vec![PathBuf::from("/p")]));
        assert_eq!(strip_deleted("/a/b (deleted)".into()), Path::new("/a/b"));
    }
}
