//! What a UI needs to know. Data only.

use super::state::Conflict;
use serde::Serialize;
use time::OffsetDateTime;

/// State of one game.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum GameState {
    /// Not looked at yet.
    Unknown,
    /// This device and the backend agree.
    InSync,
    /// Snapshots wait for the backend.
    Pending,
    /// Running, or not known not to be: left alone.
    Running,
    /// The user has to choose a version. Paused until then.
    ConflictPending,
    /// The saves are gone, probably with their disk: left alone.
    NoSaves,
    /// See `last_error`.
    Error,
}

/// The last thing sync did to a game.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case", tag = "kind")]
pub enum Action {
    /// Uploaded this device's version.
    Pushed,
    /// Restored another device's version.
    Pulled {
        /// Restores what was here before.
        pre_restore: String,
    },
    /// Resolved a conflict with this device's version.
    KeptLocal {
        /// The other version.
        archived: String,
    },
    /// Resolved a conflict with the other device's version.
    KeptRemote {
        /// This device's version.
        archived: String,
    },
}

/// One game.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GameStatus {
    /// Game id.
    pub game: String,
    /// Display name.
    pub title: String,
    /// State.
    pub state: GameState,
    /// Snapshots waiting for upload.
    pub pending_uploads: usize,
    /// [`crate::Error::kind`] of the last failure, until it succeeds.
    pub last_error: Option<&'static str>,
    /// The versions to choose between.
    pub conflict: Option<Conflict>,
    /// Last change.
    pub last_action: Option<Action>,
}

impl GameStatus {
    /// Whether the user has to choose a version.
    pub fn conflict_pending(&self) -> bool {
        self.conflict.is_some()
    }
}

/// State of the backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
#[allow(missing_docs)]
pub enum BackendStatus {
    Ready,
    Waiting,
    CredentialsRejected,
    QuotaExceeded,
}

/// Everything.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SyncStatus {
    /// Per game, in the order given.
    pub games: Vec<GameStatus>,
    /// Snapshots waiting for upload, all games.
    pub pending_uploads: usize,
    /// Backend.
    pub backend: BackendStatus,
    /// Next attempt, if one is scheduled.
    #[serde(with = "time::serde::rfc3339::option")]
    pub next_retry: Option<OffsetDateTime>,
    /// [`crate::Error::kind`] of the last backend-wide failure.
    pub last_error: Option<&'static str>,
    /// Smoothed clock skew.
    pub skew_ms: i64,
    /// Whether conflicts can be resolved by time.
    pub skew_trusted: bool,
    /// The clock is off by more than five minutes.
    pub skew_warning: bool,
    /// Some game waits for the user.
    pub conflict_pending: bool,
}
