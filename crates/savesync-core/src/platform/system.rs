use std::io;
use std::path::Path;

/// Privilege and disk facts, replaceable in tests.
pub trait System: Send + Sync {
    /// Whether the process runs as root (S12).
    fn is_root(&self) -> bool;
    /// Bytes available to this user on the filesystem of `path`.
    fn free_space(&self, path: &Path) -> io::Result<u64>;
}

/// The actual machine.
#[derive(Debug, Default)]
pub struct RealSystem;

impl System for RealSystem {
    #[cfg(unix)]
    fn is_root(&self) -> bool {
        rustix::process::geteuid().is_root()
    }

    /// Elevated Windows tokens are fine: files keep their ACLs either way.
    #[cfg(not(unix))]
    fn is_root(&self) -> bool {
        false
    }

    fn free_space(&self, path: &Path) -> io::Result<u64> {
        // The path may not exist yet; its nearest ancestor is on the same disk.
        let existing = path.ancestors().find(|p| p.exists()).unwrap_or(path);
        fs4::available_space(existing)
    }
}
