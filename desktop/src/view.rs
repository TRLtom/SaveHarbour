//! What the window and the tray show. Pure: built from the service's state.

use saveharbour_core::Error;
use saveharbour_core::model::{Snapshot, Trigger};
use saveharbour_core::sync::{BackendStatus, GameState, GameStatus, Review, SyncStatus};
use saveharbour_core::watch::Listing;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use time::OffsetDateTime;

/// A failure, as the window gets it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Failure {
    /// [`Error::kind`].
    pub kind: String,
    /// For people.
    pub message: String,
}

impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        // An interrupted restore is about what keeps it from being recovered.
        Self { kind: e.kind().to_owned(), message: e.to_string() }
    }
}

/// Colour of the tray icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Light {
    /// Green.
    Ok,
    /// Amber: something waits, for the backend or for the user.
    Pending,
    /// Red: will not get better by itself.
    Error,
}

/// The automatic snapshots.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase", tag = "state", content = "error")]
pub enum Watch {
    /// Turned off.
    #[default]
    Off,
    /// Watching here.
    On,
    /// Holding `watch.lock` for sync only.
    Idle,
    /// The CLI, the Decky plugin or another session does it.
    External,
    /// Cannot run.
    Failed(Failure),
}

/// One snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Snap {
    pub id: String,
    pub game: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    pub trigger: Trigger,
    pub files: usize,
    pub bytes: u64,
}

impl From<&Snapshot> for Snap {
    fn from(s: &Snapshot) -> Self {
        Self {
            id: s.id.clone(),
            game: s.game_id.clone(),
            created_at: s.created_at,
            trigger: s.trigger,
            files: s.files.len(),
            bytes: s.total_size(),
        }
    }
}

/// Everything the service knows.
#[derive(Debug, Default)]
pub struct State {
    /// The app cannot work at all.
    pub fatal: Option<Failure>,
    /// Latest discovery.
    pub listing: Option<Listing>,
    pub discovery_error: Option<Failure>,
    /// Oldest first, `None` until read once.
    pub history: Option<Vec<Snap>>,
    pub unreadable: usize,
    pub store_error: Option<Failure>,
    pub watch: Watch,
    pub running: BTreeSet<String>,
    /// Last failure of local work, per game.
    pub game_errors: BTreeMap<String, Failure>,
    /// Whether a remote backend is set up.
    pub configured: bool,
    pub paused: bool,
    pub syncing: bool,
    /// Why sync is not even tried.
    pub sync_blocked: Option<Failure>,
    pub sync: Option<SyncStatus>,
    pub reviews: BTreeMap<String, Review>,
}

/// A conflict in the panel's shape: the engine's fields plus `sides`.
#[derive(Debug, Serialize)]
struct Conflict<'a> {
    local: &'a str,
    remote: &'a str,
    remote_device: &'a str,
    sides: Option<&'a Review>,
}

#[derive(Debug, Serialize)]
struct SyncGame<'a> {
    game: &'a str,
    title: &'a str,
    state: GameState,
    pending_uploads: usize,
    last_error: Option<&'static str>,
    conflict: Option<Conflict<'a>>,
}

#[derive(Debug, Serialize)]
struct SyncView<'a> {
    games: Vec<SyncGame<'a>>,
    pending_uploads: usize,
    backend: BackendStatus,
    #[serde(with = "time::serde::rfc3339::option")]
    next_retry: Option<OffsetDateTime>,
    last_error: Option<&'static str>,
    skew_ms: i64,
    skew_trusted: bool,
    skew_warning: bool,
}

/// One install.
#[derive(Debug, Serialize)]
struct Game<'a> {
    id: &'a str,
    title: &'a str,
    source: Option<&'static str>,
    present: bool,
    excluded: bool,
    steam_cloud: bool,
    running: bool,
    error: Option<&'a Failure>,
    #[serde(with = "time::serde::rfc3339::option")]
    last_snapshot: Option<OffsetDateTime>,
    /// Newest first.
    snapshots: Vec<&'a Snap>,
}

/// The whole window.
#[derive(Debug, Serialize)]
pub struct View<'a> {
    version: &'static str,
    light: Light,
    summary: String,
    fatal: Option<&'a Failure>,
    looking: bool,
    discovery_error: Option<&'a Failure>,
    store_error: Option<&'a Failure>,
    warnings: &'a [String],
    unreadable: usize,
    watch: &'a Watch,
    configured: bool,
    paused: bool,
    syncing: bool,
    sync_blocked: Option<&'a Failure>,
    sync: Option<SyncView<'a>>,
    games: Vec<Game<'a>>,
}

impl State {
    /// Snapshots waiting for upload.
    pub fn pending(&self) -> usize {
        self.sync.as_ref().filter(|_| self.configured).map_or(0, |s| s.pending_uploads)
    }

    fn conflicts(&self) -> usize {
        let games = self.sync.iter().flat_map(|s| &s.games);
        games.filter(|g| g.conflict_pending()).count()
    }

    /// Colour of the tray icon.
    pub fn light(&self) -> Light {
        self.local_light().max(self.sync_light())
    }

    fn local_light(&self) -> Light {
        let broken = self.fatal.is_some()
            || self.store_error.is_some()
            || self.discovery_error.is_some()
            || !self.game_errors.is_empty()
            || matches!(self.watch, Watch::Failed(_));
        if broken { Light::Error } else { Light::Ok }
    }

    fn sync_light(&self) -> Light {
        let Some(s) = self.sync.as_ref().filter(|_| self.configured) else { return Light::Ok };
        let stopped =
            matches!(s.backend, BackendStatus::CredentialsRejected | BackendStatus::QuotaExceeded);
        // The network comes back by itself; rclone or a password does not.
        let broken = matches!(s.last_error, Some(e) if e != "backend");
        let failed = |g: &GameStatus| {
            g.state == GameState::Error && g.last_error.is_none_or(|e| e != "backend")
        };
        if stopped || broken || s.games.iter().any(failed) {
            return Light::Error;
        }
        let waits = s.pending_uploads > 0
            || s.backend == BackendStatus::Waiting
            || s.conflict_pending
            || s.skew_warning
            || s.games.iter().any(|g| g.state == GameState::Error);
        if waits { Light::Pending } else { Light::Ok }
    }

    /// One line, for the tray's tooltip.
    pub fn summary(&self) -> String {
        let n = |count: usize, what: &str| {
            format!("{count} {what}{}", if count == 1 { "" } else { "s" })
        };
        let mut parts = Vec::new();
        if let Some(f) = self.fatal.as_ref().or(self.store_error.as_ref()) {
            parts.push(f.message.clone());
        }
        if !self.game_errors.is_empty() {
            parts.push(n(self.game_errors.len(), "game") + " with errors");
        }
        if self.configured {
            match self.conflicts() {
                0 => {}
                c => parts.push(n(c, "conflict")),
            }
            match self.pending() {
                0 => {}
                p => parts.push(format!("{p} pending")),
            }
            if self.sync_light() == Light::Error {
                parts.push("sync needs attention".into());
            }
            if self.paused {
                parts.push("sync paused".into());
            }
        }
        if parts.is_empty() {
            let text = match self.light() {
                Light::Ok => "everything is backed up",
                Light::Pending => "waiting for your storage",
                Light::Error => "needs attention",
            };
            parts.push(text.into());
        }
        parts.join(", ")
    }

    /// For the window.
    pub fn view(&self) -> View<'_> {
        View {
            version: env!("CARGO_PKG_VERSION"),
            light: self.light(),
            summary: self.summary(),
            fatal: self.fatal.as_ref(),
            looking: self.listing.is_none() && self.discovery_error.is_none(),
            discovery_error: self.discovery_error.as_ref(),
            store_error: self.store_error.as_ref(),
            warnings: self.listing.as_ref().map_or(&[], |l| &l.warnings),
            unreadable: self.unreadable,
            watch: &self.watch,
            configured: self.configured,
            paused: self.paused,
            syncing: self.syncing,
            sync_blocked: self.sync_blocked.as_ref(),
            sync: self.sync.as_ref().filter(|_| self.configured).map(|s| self.sync_view(s)),
            games: self.games(),
        }
    }

    fn sync_view<'a>(&'a self, s: &'a SyncStatus) -> SyncView<'a> {
        let game = |g: &'a GameStatus| SyncGame {
            game: &g.game,
            title: &g.title,
            state: g.state,
            pending_uploads: g.pending_uploads,
            last_error: g.last_error,
            conflict: g.conflict.as_ref().map(|c| Conflict {
                local: &c.local,
                remote: &c.remote,
                remote_device: &c.remote_device,
                sides: self.reviews.get(&g.game),
            }),
        };
        SyncView {
            games: s.games.iter().map(game).collect(),
            pending_uploads: s.pending_uploads,
            backend: s.backend,
            next_retry: s.next_retry,
            last_error: s.last_error,
            skew_ms: s.skew_ms,
            skew_trusted: s.skew_trusted,
            skew_warning: s.skew_warning,
        }
    }

    fn games(&self) -> Vec<Game<'_>> {
        let mut snaps: BTreeMap<&str, Vec<&Snap>> = BTreeMap::new();
        for s in self.history.iter().flatten().rev() {
            snaps.entry(&s.game).or_default().push(s);
        }
        let mut out = Vec::new();
        for l in self.listing.iter().flat_map(|l| &l.installs) {
            let id = l.set.game_id.as_str();
            let snapshots = snaps.get(id).cloned().unwrap_or_default();
            if !l.present && snapshots.is_empty() {
                continue; // installed, never saved: nothing to show
            }
            out.push(Game {
                id,
                title: &l.set.title,
                source: Some(l.set.launcher.name()),
                present: l.present,
                excluded: l.excluded,
                steam_cloud: l.steam_cloud,
                running: self.running.contains(id),
                error: self.game_errors.get(id),
                last_snapshot: snapshots.first().map(|s| s.created_at),
                snapshots,
            });
        }
        let known: BTreeSet<_> = out.iter().map(|g| g.id).collect();
        // Not installed here any more: still listed, but not restorable.
        for (id, snapshots) in snaps.into_iter().filter(|(id, _)| !known.contains(id)) {
            out.push(Game {
                id,
                title: id,
                source: None,
                present: false,
                excluded: false,
                steam_cloud: false,
                running: false,
                error: self.game_errors.get(id),
                last_snapshot: snapshots.first().map(|s| s.created_at),
                snapshots,
            });
        }
        out.sort_by_key(|g| (g.title.to_lowercase(), g.source));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use saveharbour_core::sync::Conflict as EngineConflict;

    fn status() -> SyncStatus {
        SyncStatus {
            games: Vec::new(),
            pending_uploads: 0,
            backend: BackendStatus::Ready,
            next_retry: None,
            last_error: None,
            skew_ms: 0,
            skew_trusted: true,
            skew_warning: false,
            conflict_pending: false,
        }
    }

    fn with(f: impl FnOnce(&mut SyncStatus)) -> State {
        let mut s = status();
        f(&mut s);
        State { configured: true, sync: Some(s), ..State::default() }
    }

    #[test]
    fn colours() {
        use BackendStatus as B;
        let light = |f: fn(&mut SyncStatus)| with(f).light();
        assert_eq!(State::default().light(), Light::Ok);
        assert_eq!(light(|_| {}), Light::Ok);
        assert_eq!(light(|s| s.pending_uploads = 1), Light::Pending);
        assert_eq!(light(|s| s.skew_warning = true), Light::Pending);
        assert_eq!(light(|s| s.conflict_pending = true), Light::Pending);
        assert_eq!(light(|s| s.backend = B::CredentialsRejected), Light::Error);
        assert_eq!(light(|s| s.backend = B::QuotaExceeded), Light::Error);
        // Unreachable is amber, a missing rclone is red.
        let down = |s: &mut SyncStatus, e| (s.backend, s.last_error) = (B::Waiting, Some(e));
        assert_eq!(with(|s| down(s, "backend")).light(), Light::Pending);
        assert_eq!(with(|s| down(s, "backend_unavailable")).light(), Light::Error);
        // Local trouble outranks a healthy backend.
        let mut s = with(|_| {});
        s.game_errors.insert("a".into(), Error::Integrity("x".into()).into());
        assert_eq!(s.light(), Light::Error);
        // A backend that was turned off says nothing any more.
        let mut s = with(|s| s.backend = B::QuotaExceeded);
        s.configured = false;
        assert_eq!((s.light(), s.pending()), (Light::Ok, 0));
    }

    #[test]
    fn summary_counts_what_waits() {
        let mut s = with(|s| s.pending_uploads = 3);
        assert_eq!(s.summary(), "3 pending");
        s.paused = true;
        assert_eq!(s.summary(), "3 pending, sync paused");
        assert_eq!(State::default().summary(), "everything is backed up");
        let s = with(|s| s.backend = BackendStatus::Waiting);
        assert_eq!(s.summary(), "waiting for your storage");
    }

    #[test]
    fn conflicts_keep_the_panels_shape() {
        let s = with(|s| {
            s.conflict_pending = true;
            s.games.push(GameStatus {
                game: "g".into(),
                title: "G".into(),
                state: GameState::ConflictPending,
                pending_uploads: 1,
                last_error: None,
                conflict: Some(EngineConflict {
                    local: "L".into(),
                    remote: "R".into(),
                    remote_device: "d-2".into(),
                }),
                last_action: None,
            });
        });
        let v = serde_json::to_value(s.view()).unwrap();
        let c = &v["sync"]["games"][0]["conflict"];
        assert_eq!((&c["local"], &c["remote_device"]), (&"L".into(), &"d-2".into()));
        assert!(c["sides"].is_null());
        assert_eq!(v["sync"]["games"][0]["state"], "conflict-pending");
        assert_eq!(v["light"], "pending");
    }

    #[test]
    fn games_that_are_gone_still_show_their_snapshots_newest_first() {
        let snap = |id: &str, at: i64| Snap {
            id: id.into(),
            game: "old".into(),
            created_at: OffsetDateTime::from_unix_timestamp(at).unwrap(),
            trigger: Trigger::Manual,
            files: 1,
            bytes: 2,
        };
        let s = State { history: Some(vec![snap("a", 1), snap("b", 2)]), ..State::default() };
        let v = serde_json::to_value(s.view()).unwrap();
        assert_eq!(v["games"][0]["id"], "old");
        assert!(v["games"][0]["source"].is_null());
        assert_eq!(v["games"][0]["snapshots"][0]["id"], "b");
        assert_eq!(v["games"][0]["last_snapshot"], "1970-01-01T00:00:02Z");
    }
}
