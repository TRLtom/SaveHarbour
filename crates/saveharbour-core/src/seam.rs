//! Seams between the engine and the outside world, so tests can control time
//! and inject failures without `unsafe` or patched syscalls.

use std::fmt;
use std::io;
use std::sync::Arc;
use time::OffsetDateTime;

/// What a write is for. Together with [`Step`] this names every fault point.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(missing_docs)]
pub enum Site {
    Config,
    Cache,
    State,
    Blob,
    Snapshot,
    Head,
    Gc,
    Journal,
    Staging,
    Live,
    Object,
    Credentials,
}

/// Which step of a write is about to happen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(missing_docs)]
pub enum Step {
    Mkdir,
    Create,
    Write,
    Meta,
    Sync,
    Rename,
    DirSync,
    Remove,
}

/// A named fault point, e.g. `blob.rename`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Point {
    /// What is being written.
    pub site: Site,
    /// The step about to run.
    pub step: Step,
}

impl fmt::Display for Point {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = format!("{:?}.{:?}", self.site, self.step).to_lowercase();
        f.write_str(&s)
    }
}

/// Called before every mutating filesystem step. Returning an error makes that
/// step fail; a failed `Write` additionally leaves half the buffer on disk.
pub trait FaultHook: Send + Sync {
    /// Permit or fail the step.
    fn check(&self, point: Point) -> io::Result<()>;
}

/// Production hook: never fails.
#[derive(Debug, Default)]
pub struct NoFaults;

impl FaultHook for NoFaults {
    fn check(&self, _: Point) -> io::Result<()> {
        Ok(())
    }
}

/// Wall clock.
pub trait Clock: Send + Sync {
    /// Current time, UTC.
    fn now(&self) -> OffsetDateTime;
}

/// System clock.
#[derive(Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> OffsetDateTime {
        OffsetDateTime::now_utc()
    }
}

/// Shared hook handle.
pub type Hook = Arc<dyn FaultHook>;
