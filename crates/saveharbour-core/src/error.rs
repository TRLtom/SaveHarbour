//! Error type shared by the whole engine.

use std::io;
use std::path::{Path, PathBuf};

/// Engine result.
pub type Result<T> = std::result::Result<T, Error>;

/// Everything that can go wrong in the engine.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// An I/O operation failed.
    #[error("{path}: {source}", path = path.display())]
    Io {
        /// Path being operated on.
        path: PathBuf,
        /// Underlying error.
        source: io::Error,
    },
    /// S2: the game is running, or cannot be shown not to be.
    #[error("{game}: game is running or its state is unknown; nothing was written")]
    GameRunning {
        /// Game id.
        game: String,
    },
    /// S12: the engine refuses to run as root.
    #[error("refusing to run as root")]
    RunningAsRoot,
    /// S12: the owner of a live file cannot be preserved.
    #[error("cannot preserve ownership of {}", .0.display())]
    Ownership(PathBuf),
    /// Stored data is missing, corrupt or inconsistent.
    #[error("integrity: {0}")]
    Integrity(String),
    /// S13: not enough free space.
    #[error("not enough space on {}: need {need} bytes, have {have}", path.display())]
    DiskSpace {
        /// Location checked.
        path: PathBuf,
        /// Bytes required.
        need: u64,
        /// Bytes available.
        have: u64,
    },
    /// The requested thing does not exist.
    #[error("not found: {0}")]
    NotFound(String),
    /// Caller supplied something unusable.
    #[error("invalid: {0}")]
    Invalid(String),
    /// A file could not be parsed.
    #[error("cannot parse {what}: {msg}")]
    Parse {
        /// What was being parsed.
        what: String,
        /// Why it failed.
        msg: String,
    },
    /// Another engine process, or another device's GC, holds the lock.
    #[error("locked: {0}")]
    Locked(String),
    /// A save location is not available, e.g. its SD card is not mounted.
    #[error("offline: {0}")]
    Offline(String),
    /// A storage backend failed in a way that may pass: network, 5xx.
    #[error("storage backend: {msg}")]
    Backend {
        /// HTTP status reported by the backend, if one was seen.
        status: Option<u16>,
        /// What happened. Never contains credentials.
        msg: String,
    },
    /// The backend cannot be used on this machine, e.g. rclone is missing.
    #[error("storage backend unavailable: {0}")]
    BackendUnavailable(String),
    /// The backend refused the credentials (401/403).
    #[error("credentials rejected: {0}")]
    CredentialsRejected(String),
    /// No usable credentials are stored.
    #[error("credentials missing: {0}")]
    CredentialsMissing(String),
    /// The backend is full (507, `QuotaExceeded`).
    #[error("storage quota exceeded: {0}")]
    QuotaExceeded(String),
    /// A file kept changing while it was being read or restored.
    #[error("{} changed during the operation", .0.display())]
    Changed(PathBuf),
    /// An interrupted restore could not be recovered yet.
    #[error("{game}: an interrupted restore still has to be recovered: {cause}")]
    RecoveryPending {
        /// Game id.
        game: String,
        /// Why recovery could not run (yet).
        cause: Box<Error>,
    },
}

impl Error {
    /// Stable machine-readable name.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Io { source, .. } if source.kind() == io::ErrorKind::StorageFull => "disk_space",
            Self::Io { .. } => "io",
            Self::GameRunning { .. } => "game_running",
            Self::RunningAsRoot => "root",
            Self::Ownership(_) => "ownership",
            Self::Integrity(_) => "integrity",
            Self::DiskSpace { .. } => "disk_space",
            Self::NotFound(_) => "not_found",
            Self::Invalid(_) => "invalid",
            Self::Parse { .. } => "parse",
            Self::Locked(_) => "locked",
            Self::Offline(_) => "offline",
            Self::Backend { .. } => "backend",
            Self::BackendUnavailable(_) => "backend_unavailable",
            Self::CredentialsRejected(_) => "credentials_rejected",
            Self::CredentialsMissing(_) => "credentials_missing",
            Self::QuotaExceeded(_) => "quota_exceeded",
            Self::Changed(_) => "changed",
            Self::RecoveryPending { .. } => "recovery_pending",
        }
    }

    /// Parse error helper.
    pub fn parse(what: impl Into<String>, err: impl std::fmt::Display) -> Self {
        Self::Parse { what: what.into(), msg: err.to_string() }
    }
}

/// Attach a path to an `io::Result`.
pub(crate) trait IoExt<T> {
    fn at(self, path: &Path) -> Result<T>;
}

impl<T> IoExt<T> for io::Result<T> {
    fn at(self, path: &Path) -> Result<T> {
        self.map_err(|source| Error::Io { path: path.to_owned(), source })
    }
}
