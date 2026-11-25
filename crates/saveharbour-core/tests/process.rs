//! The real `/proc` watcher against real child processes.
#![cfg(target_os = "linux")]

use saveharbour_core::model::ProcessHints;
use saveharbour_core::platform::{ProcessDetector, RunState, RunningDetector};
use std::fs;
use std::io;
use std::path::Path;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

struct Kill(Child);
impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn detector() -> ProcessDetector {
    ProcessDetector::system("/nonexistent-home")
}

fn spawn(c: &mut Command) -> Kill {
    loop {
        match c.spawn() {
            Err(e) if e.kind() == io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(Duration::from_millis(10));
            }
            r => return Kill(r.unwrap()),
        }
    }
}

/// `spawn` may return before the child's new program is visible in `/proc`.
#[track_caller]
fn expect(want: RunState, hints: &ProcessHints) {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        let got = detector().state("g", hints);
        if got == want {
            return;
        }
        assert!(Instant::now() < end, "{got:?}, want {want:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn hints(dir: &Path, app: u32) -> ProcessHints {
    ProcessHints { steam_app_id: Some(app), install_dir: Some(dir.into()), wine_prefix: None }
}

#[test]
fn steam_environment() {
    let dir = tempfile::tempdir().unwrap();
    let h = hints(dir.path(), 4_100_000_001);
    expect(RunState::Idle, &h);
    for var in ["SteamAppId", "SteamGameId"] {
        let child = spawn(Command::new("sleep").arg("60").env(var, "4100000001"));
        expect(RunState::Running, &h);
        drop(child);
        expect(RunState::Idle, &h);
    }
}

#[test]
fn zombies_are_not_running() {
    let dir = tempfile::tempdir().unwrap();
    let h = hints(dir.path(), 4_100_000_002);
    let mut child = spawn(Command::new("sleep").arg("60").env("SteamAppId", "4100000002"));
    expect(RunState::Running, &h);
    child.0.kill().unwrap(); // not waited for: stays in /proc as a zombie
    expect(RunState::Idle, &h);
}

#[test]
fn executable_under_install_dir_even_through_a_symlink() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    fs::create_dir_all(real.join("bin")).unwrap();
    let exe = real.join("bin/sleep");
    fs::copy("/bin/sleep", &exe).unwrap();
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let h = ProcessHints { install_dir: Some(link), ..Default::default() };
    expect(RunState::Idle, &h);
    // Keeps its name: coreutils may be a multi-call binary.
    let child = spawn(Command::new(&exe).arg("60"));
    expect(RunState::Running, &h);
    fs::remove_file(&exe).unwrap(); // updated while running
    expect(RunState::Running, &h);
    drop(child);
    expect(RunState::Idle, &h);
}

#[test]
fn wine_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let pfx = dir.path().join("pfx");
    fs::create_dir(&pfx).unwrap();
    let h = ProcessHints { wine_prefix: Some(pfx), ..Default::default() };
    expect(RunState::Idle, &h);
    let child = spawn(Command::new("sleep").arg("60").env("WINEPREFIX", dir.path()));
    expect(RunState::Running, &h);
    drop(child);
    expect(RunState::Idle, &h);
}
