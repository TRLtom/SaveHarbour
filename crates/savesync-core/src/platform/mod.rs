//! Host facts: OS, known folders, privileges, free space, running games.

mod host;
mod process;
mod system;

pub use host::{Host, WinDirs};
pub use process::{FakeDetector, RunState, RunningDetector, UnknownDetector};
pub use system::{RealSystem, System};
