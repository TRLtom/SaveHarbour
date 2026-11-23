//! The daemon's event stream. `docs/events.md` documents it for consumers;
//! changes here must stay backwards compatible or bump [`SCHEMA`].

use crate::resolve::Skipped;
use crate::restore::Recovery;
use serde::Serialize;
use std::fmt;
use std::path::PathBuf;

/// Version of the event schema.
pub const SCHEMA: u32 = 1;

/// A game in an event.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct GameRef {
    /// Game id.
    pub game: String,
    /// Display name.
    pub title: String,
}

/// Why a game is not watched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// Steam Cloud already syncs it, and the user did not include it.
    SteamCloud,
    /// Excluded by the user.
    Excluded,
    /// Nothing identifies its processes (e.g. a custom game).
    NotDetectable,
    /// Named on the command line, but not found.
    NotFound,
}

/// A game that is not watched.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Unwatched {
    /// Which.
    #[serde(flatten)]
    pub game: GameRef,
    /// Why.
    pub reason: Why,
}

/// What failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// An automatic snapshot. Tried again when the game exits next.
    Snapshot,
    /// Opening the store. Tried again for the next snapshot.
    Store,
    /// Looking for games. Tried again later.
    Discovery,
    /// A game's state has been unknown for a while.
    Detection,
    /// Removing replaced snapshots or unused data. Tried again later.
    Cleanup,
    /// Recovering an interrupted restore. Tried again later.
    Recovery,
}

/// Why nothing was snapshotted although nothing failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Skip {
    /// Identical to the current snapshot.
    Unchanged,
    /// There are no save files.
    NoSaves,
    /// Excluded while it was running.
    Excluded,
}

/// One event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// The daemon is up. Always first.
    Ready {
        /// Engine version.
        version: String,
        /// Process id.
        pid: u32,
    },
    /// What is watched. After `ready`, and whenever it changes.
    Games {
        /// Watched games.
        watched: Vec<GameRef>,
        /// Known games that are not watched.
        unwatched: Vec<Unwatched>,
        /// Problems found while looking for games.
        warnings: Vec<String>,
    },
    /// A game was seen running.
    GameStarted {
        /// Which.
        #[serde(flatten)]
        game: GameRef,
    },
    /// All processes of a game are gone.
    GameStopped {
        /// Which.
        #[serde(flatten)]
        game: GameRef,
    },
    /// An automatic snapshot was committed.
    SnapshotTaken {
        /// Which.
        #[serde(flatten)]
        game: GameRef,
        /// Snapshot id.
        snapshot: String,
        /// Number of files.
        files: usize,
        /// Uncompressed size.
        bytes: u64,
        /// Automatic snapshots it replaced.
        replaced: Vec<String>,
        /// Files that were not backed up.
        skipped: Vec<PathBuf>,
    },
    /// There was nothing to snapshot.
    SnapshotSkipped {
        /// Which.
        #[serde(flatten)]
        game: GameRef,
        /// Why.
        reason: Skip,
    },
    /// An interrupted restore was recovered.
    Recovered {
        /// Game id.
        game: String,
        /// What was done.
        result: Recovery,
    },
    /// Something failed; the daemon goes on.
    Error {
        /// What.
        scope: Scope,
        /// Game id, if it is about one game.
        game: Option<String>,
        /// Stable error name, see [`crate::Error::kind`].
        kind: String,
        /// For humans.
        message: String,
    },
    /// Sign of life.
    Heartbeat {
        /// Ids of the games that are running.
        running: Vec<String>,
    },
    /// The daemon is going down in an orderly way. Always last.
    Stopped {
        /// `signal` or `output_closed`.
        reason: String,
    },
}

impl Event {
    /// Build an error event.
    pub fn error(scope: Scope, game: Option<&str>, e: &crate::Error) -> Self {
        Self::Error {
            scope,
            game: game.map(str::to_owned),
            kind: e.kind().to_owned(),
            message: e.to_string(),
        }
    }
}

pub(super) fn paths(skipped: &[Skipped]) -> Vec<PathBuf> {
    skipped.iter().map(|s| s.path.clone()).collect()
}

/// One line for humans.
impl fmt::Display for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ready { version, .. } => write!(f, "SaveHarbour {version} is watching"),
            Self::Games { watched, unwatched, warnings } => {
                write!(f, "{} games watched, {} not", watched.len(), unwatched.len())?;
                warnings.iter().try_for_each(|w| write!(f, "\n  warning: {w}"))
            }
            Self::GameStarted { game } => write!(f, "{}: started", game.title),
            Self::GameStopped { game } => write!(f, "{}: stopped", game.title),
            Self::SnapshotTaken { game, snapshot, files, bytes, skipped, .. } => {
                write!(f, "{}: backed up {files} files, {bytes} bytes ({snapshot})", game.title)?;
                skipped.iter().try_for_each(|p| write!(f, "\n  not backed up: {}", p.display()))
            }
            Self::SnapshotSkipped { game, reason } => {
                write!(f, "{}: nothing to back up ({reason:?})", game.title)
            }
            Self::Recovered { game, result } => {
                write!(f, "{game}: interrupted restore recovered: {result:?}")
            }
            Self::Error { scope, game, message, .. } => {
                let game = game.as_deref().map(|g| format!("{g}: ")).unwrap_or_default();
                write!(f, "error ({scope:?}): {game}{message}")
            }
            Self::Heartbeat { running } => write!(f, "{} games running", running.len()),
            Self::Stopped { reason } => write!(f, "stopped ({reason})"),
        }
    }
}
