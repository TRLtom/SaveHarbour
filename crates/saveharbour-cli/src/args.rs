//! Command line definition.

use clap::{Args, Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

/// Back up and restore game saves.
#[derive(Parser)]
#[command(name = "saveharbour", version)]
pub struct Cli {
    /// Machine-readable output on stdout.
    #[arg(long, global = true)]
    pub json: bool,
    /// Device id, lock and journal directory.
    #[arg(long, global = true, value_name = "DIR")]
    pub state_dir: Option<PathBuf>,
    /// Snapshot store folder (default: `[store] path` in config, else in state).
    #[arg(long, global = true, value_name = "DIR")]
    pub store: Option<PathBuf>,
    /// Configuration file.
    #[arg(long, global = true, value_name = "FILE")]
    pub config: Option<PathBuf>,
    #[cfg(debug_assertions)]
    #[command(flatten)]
    pub debug: crate::debug::DebugArgs,
    /// What to do.
    #[command(subcommand)]
    pub command: Command,
}

/// Commands.
#[derive(Subcommand)]
pub enum Command {
    /// Find installed games and their saves.
    Scan {
        /// Never use the network; rely on the cached manifest.
        #[arg(long)]
        offline: bool,
        /// Check for the manifest now instead of at most weekly.
        #[arg(long, conflicts_with = "offline")]
        refresh: bool,
        /// Include installed games without any saves yet.
        #[arg(long)]
        all: bool,
    },
    /// Back up a game.
    Snapshot {
        #[command(flatten)]
        game: GameArgs,
        #[command(flatten)]
        idle: IdleArgs,
    },
    /// Back up games automatically when they exit. Runs until it is stopped.
    ///
    /// Keeps one automatic snapshot per game. With --json, prints one event per
    /// line (docs/events.md).
    Watch {
        /// Only these games (ids or titles) instead of all.
        games: Vec<String>,
    },
    /// Part of `watch`.
    #[command(hide = true)]
    Discover,
    /// List snapshots, oldest first.
    List {
        /// Game id.
        game: Option<String>,
    },
    /// Restore a snapshot. Undo by restoring the printed pre-restore snapshot.
    Restore {
        #[command(flatten)]
        game: GameArgs,
        /// Snapshot id.
        snapshot: String,
        /// Only list what would change.
        #[arg(long)]
        dry_run: bool,
        #[command(flatten)]
        idle: IdleArgs,
    },
    /// Check every snapshot and blob.
    Verify,
    /// Delete unreferenced data.
    Gc {
        /// Only list what would be deleted.
        #[arg(long)]
        dry_run: bool,
        /// Which snapshots to prune first.
        #[arg(long, value_enum, default_value_t = Policy::KeepAll)]
        retention: Policy,
    },
    /// Change how a game's saves are found.
    Override {
        #[command(subcommand)]
        action: Override,
    },
}

/// Which game.
#[derive(Args)]
pub struct GameArgs {
    /// Game id or title.
    pub game: String,
    /// Which install, if there are several (e.g. `steam-proton`, `heroic`).
    #[arg(long, value_name = "LAUNCHER")]
    pub source: Option<String>,
}

/// Running-game assertion.
#[derive(Args)]
pub struct IdleArgs {
    /// Confirm that the game is closed, for games whose processes cannot be
    /// recognised. Has no effect on a game that is seen running.
    #[arg(long)]
    pub assume_not_running: bool,
}

/// Retention policies.
#[derive(Clone, Copy, ValueEnum)]
pub enum Policy {
    /// Keep every snapshot.
    KeepAll,
    /// Keep the latest snapshot and the latest pre-restore snapshot per game.
    /// Heads, pinned and recent safety snapshots are always kept.
    Free,
}

/// Override actions. Paths may be absolute, `~/…`, `<placeholder>/…` or globs.
#[derive(Subcommand)]
pub enum Override {
    /// Show all overrides.
    Show,
    /// Add a game the manifest does not know. Prints its id.
    New {
        /// Display name.
        #[arg(long)]
        name: String,
        /// Save paths or globs.
        #[arg(required = true)]
        paths: Vec<String>,
    },
    /// Add save paths to a game.
    Add {
        /// Game id.
        game: String,
        /// Save paths or globs.
        #[arg(required = true)]
        paths: Vec<String>,
    },
    /// Use only these paths instead of the manifest's.
    Set {
        /// Game id.
        game: String,
        /// Save paths or globs.
        #[arg(required = true)]
        paths: Vec<String>,
    },
    /// Never back up, replace or remove these paths.
    ExcludePath {
        /// Game id.
        game: String,
        /// Paths or globs.
        #[arg(required = true)]
        paths: Vec<String>,
    },
    /// Exclude a game.
    Exclude {
        /// Game id.
        game: String,
    },
    /// Include a game, even if Steam Cloud also syncs it.
    Include {
        /// Game id.
        game: String,
    },
    /// Forget all overrides of a game (deletes a custom game's definition).
    Reset {
        /// Game id.
        game: String,
    },
}
