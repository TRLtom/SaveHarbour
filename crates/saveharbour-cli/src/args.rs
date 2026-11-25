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
    /// Report on stderr what is being done. Never shows secrets.
    #[arg(long, short, global = true)]
    pub verbose: bool,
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
    /// Set up and test the place that other devices sync with.
    Backend {
        #[command(subcommand)]
        action: Backend,
    },
    /// Sync with the other devices: push, pull, or report a conflict, per game.
    ///
    /// Running games are left alone. A conflict is not an error: see `conflict`.
    Sync {
        /// Only these games (ids or titles) instead of all.
        #[arg(long = "game", value_name = "GAME")]
        games: Vec<String>,
        #[command(flatten)]
        idle: IdleArgs,
    },
    /// Choose between two versions that both have new progress.
    Conflict {
        #[command(subcommand)]
        action: Conflict,
    },
    /// Check the installation. Changes nothing, and shows no secrets.
    Doctor,
    /// List the devices that share saves with this one.
    Devices {
        #[command(subcommand)]
        action: Option<Devices>,
    },
}

/// Backend actions.
#[derive(Subcommand)]
pub enum Backend {
    /// Choose a backend. Options that are not given keep their value while the
    /// kind stays the same; an empty value clears one.
    Set {
        /// `local` means no sync.
        #[arg(value_enum)]
        kind: Kind,
        #[command(flatten)]
        options: BackendOptions,
    },
    /// Write, read and delete a probe object, and compare clocks.
    Test,
    /// Show the configuration, without secrets.
    Show,
    /// Store the user name and password, or access key and secret key.
    ///
    /// The secret is asked for, or read from stdin if that is not a terminal. It
    /// is never taken from the command line.
    Login(Login),
    /// The same as `login`, for scripts.
    Credential {
        #[command(subcommand)]
        action: Credential,
    },
}

/// Credential actions.
#[derive(Subcommand)]
pub enum Credential {
    /// Store the credentials of the backend.
    Set(Login),
}

/// What credentials are for. Never the secret itself.
#[derive(Args)]
pub struct Login {
    /// User name (WebDAV) or access key id (S3).
    #[arg(long, value_name = "NAME")]
    pub user: Option<String>,
    /// Catches secrets given by mistake, which clap would repeat.
    #[arg(hide = true)]
    pub extra: Vec<String>,
}

/// Backend kinds.
#[derive(Clone, Copy, ValueEnum)]
pub enum Kind {
    /// This machine only.
    Local,
    /// A WebDAV server, e.g. Nextcloud.
    Webdav,
    /// S3 or anything compatible, e.g. MinIO.
    S3,
}

/// `[backend]` settings.
#[derive(Args)]
pub struct BackendOptions {
    /// Server URL, without user and password.
    #[arg(long, value_name = "URL")]
    pub endpoint: Option<String>,
    /// S3 bucket. Has to exist.
    #[arg(long)]
    pub bucket: Option<String>,
    /// Folder within the bucket or share.
    #[arg(long)]
    pub prefix: Option<String>,
    /// S3 region.
    #[arg(long)]
    pub region: Option<String>,
    /// rclone's name for the S3 provider, e.g. `Minio`.
    #[arg(long)]
    pub provider: Option<String>,
    /// rclone's name for the WebDAV server software, e.g. `nextcloud`.
    #[arg(long)]
    pub vendor: Option<String>,
    /// Name of the credentials [default: one per server].
    #[arg(long, value_name = "NAME")]
    pub credential_ref: Option<String>,
}

/// Conflict actions.
#[derive(Subcommand)]
pub enum Conflict {
    /// List the games that wait for a choice.
    List,
    /// Compare both versions.
    Show {
        /// Game id or title.
        game: String,
    },
    /// Use one version. The other one is archived and can be restored.
    Use {
        #[command(flatten)]
        game: GameArgs,
        #[command(flatten)]
        which: Which,
        #[command(flatten)]
        idle: IdleArgs,
    },
    /// Decide later. The game stays paused; other games go on.
    Defer {
        /// Game id or title.
        game: String,
    },
}

/// A version.
#[derive(Args)]
#[group(required = true, multiple = false)]
pub struct Which {
    /// This device's version, or the other device's.
    #[arg(long, value_enum)]
    pub side: Option<Side>,
    /// The version of the device with this id.
    #[arg(long, value_name = "ID")]
    pub device: Option<String>,
}

/// Sides of a conflict.
#[derive(Clone, Copy, ValueEnum)]
pub enum Side {
    /// This device.
    Local,
    /// The other device.
    Remote,
}

/// Device actions.
#[derive(Subcommand)]
pub enum Devices {
    /// Continue as a device that existed before, e.g. after a reinstall. Must
    /// not be one that is still in use.
    Adopt {
        /// Id from `devices`.
        id: String,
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
