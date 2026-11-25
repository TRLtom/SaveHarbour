//! Test-only switches (SCOPE §13). Not compiled into release builds.

use clap::Args;
use saveharbour_core::seam::{FaultHook, Point};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Hidden flags.
#[derive(Args, Default)]
pub struct DebugArgs {
    /// Kill the process at the n-th hit of a point, e.g. `live.rename:2`.
    #[arg(long, global = true, hide = true)]
    pub fault: Option<String>,
    /// Pretend a game is running.
    #[arg(long, global = true, hide = true)]
    pub fake_running: Option<String>,
    /// Let `watch` poll, settle, look for games and send heartbeats this often.
    #[arg(long, global = true, hide = true, value_name = "MS")]
    pub watch_ms: Option<u64>,
    /// Use this manifest instead of the cache.
    #[arg(long, global = true, hide = true)]
    pub manifest_file: Option<PathBuf>,
}

/// Dies on the spot, without running destructors or cleanup.
pub struct AbortAt {
    point: String,
    nth: usize,
    hits: AtomicUsize,
}

impl AbortAt {
    /// Parse `point[:n]`.
    pub fn parse(s: &str) -> anyhow::Result<Self> {
        let (point, nth) = match s.split_once(':') {
            Some((p, n)) => (p, n.parse()?),
            None => (s, 1),
        };
        Ok(Self { point: point.to_owned(), nth, hits: AtomicUsize::new(0) })
    }
}

impl FaultHook for AbortAt {
    fn check(&self, point: Point) -> io::Result<()> {
        if point.to_string() == self.point
            && self.hits.fetch_add(1, Ordering::SeqCst) + 1 == self.nth
        {
            std::process::abort();
        }
        Ok(())
    }
}
