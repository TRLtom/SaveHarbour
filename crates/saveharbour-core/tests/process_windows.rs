//! The real Toolhelp32 watcher against a real child process.
#![cfg(windows)]

use saveharbour_core::model::ProcessHints;
use saveharbour_core::platform::{ProcessDetector, RunState, RunningDetector};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Not a test: what the copied binary runs as "the game".
#[test]
#[ignore = "helper"]
fn sleeper() {
    std::thread::sleep(Duration::from_secs(60));
}

#[test]
fn executable_under_install_dir() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("thegame.exe");
    std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
    let h = ProcessHints { install_dir: Some(dir.path().into()), ..Default::default() };
    let d = ProcessDetector::system(r"C:\nonexistent-home");
    let expect = |want| {
        let end = Instant::now() + Duration::from_secs(10);
        while d.state("g", &h) != want {
            assert!(Instant::now() < end, "want {want:?}, got {:?}", d.state("g", &h));
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    expect(RunState::Idle);
    let mut game = Command::new(&exe)
        .args(["--ignored", "--exact", "sleeper"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    expect(RunState::Running);
    game.kill().unwrap();
    game.wait().unwrap();
    expect(RunState::Idle);
}
