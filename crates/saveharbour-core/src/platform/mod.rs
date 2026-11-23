//! Host facts: OS, known folders, privileges, free space, running games.

mod detect;
mod host;
mod process;
#[cfg(target_os = "linux")]
mod procfs;
mod system;
#[cfg(windows)]
mod toolhelp;

pub use detect::{Process, ProcessDetector, ProcessSource, ProcessTable};
pub use host::{Host, WinDirs};
pub use process::{FakeDetector, RunState, RunningDetector, UnknownDetector};
#[cfg(target_os = "linux")]
pub use procfs::SystemProcesses;
pub use system::{RealSystem, System};
#[cfg(windows)]
pub use toolhelp::SystemProcesses;
