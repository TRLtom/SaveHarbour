//! When to retry a backend (§9). Pure: the caller brings clock and randomness.

use crate::error::Error;
use std::collections::BTreeSet;
use time::{Duration, OffsetDateTime};

/// Shortest wait after a failure.
pub const MIN_DELAY: Duration = Duration::seconds(30);
/// Longest wait after a failure.
pub const MAX_DELAY: Duration = Duration::hours(1);

/// How a failure is handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// May pass by itself.
    Retryable,
    /// 401/403, or no credentials at all: needs the user.
    CredentialsRejected,
    /// The backend is full: needs the user.
    QuotaExceeded,
}

impl From<&Error> for Failure {
    /// Anything not known to be permanent is retried; at one attempt per hour a
    /// hopeless one does no harm.
    fn from(e: &Error) -> Self {
        match e {
            Error::CredentialsRejected(_) | Error::CredentialsMissing(_) => {
                Self::CredentialsRejected
            }
            Error::QuotaExceeded(_) => Self::QuotaExceeded,
            _ => Self::Retryable,
        }
    }
}

/// State of a [`RetryPolicy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryState {
    /// Nothing in the way.
    Ready,
    /// Backing off.
    Waiting {
        /// Failures in a row.
        failures: u32,
        /// Next attempt.
        until: OffsetDateTime,
    },
    /// Stopped for good until [`RetryPolicy::reset`].
    CredentialsRejected,
    /// Uploads stopped until [`RetryPolicy::reset`]; downloads may go on.
    QuotaExceeded,
}

/// Decides when a backend may be used, and tracks what is waiting for it. Local
/// snapshots are never affected (S10).
#[derive(Debug, Clone)]
pub struct RetryPolicy {
    state: RetryState,
    pending: BTreeSet<String>,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self { state: RetryState::Ready, pending: BTreeSet::new() }
    }
}

impl RetryPolicy {
    /// Current state.
    pub fn state(&self) -> RetryState {
        self.state
    }

    /// A snapshot waits for upload. Adding it twice counts once.
    pub fn add_pending(&mut self, id: impl Into<String>) {
        self.pending.insert(id.into());
    }

    /// Snapshots waiting for upload, for "N pending".
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// Snapshots waiting for upload.
    pub fn pending(&self) -> impl Iterator<Item = &str> {
        self.pending.iter().map(String::as_str)
    }

    /// Whether to upload now.
    pub fn may_upload(&self, now: OffsetDateTime) -> bool {
        match self.state {
            RetryState::Ready => true,
            // A wait longer than any we set means the clock was turned back.
            RetryState::Waiting { until, .. } => now >= until || until - now > MAX_DELAY,
            RetryState::CredentialsRejected | RetryState::QuotaExceeded => false,
        }
    }

    /// Whether to download now.
    pub fn may_download(&self, now: OffsetDateTime) -> bool {
        self.state == RetryState::QuotaExceeded || self.may_upload(now)
    }

    /// When the next attempt is scheduled, if one is.
    pub fn next_retry(&self) -> Option<OffsetDateTime> {
        match self.state {
            RetryState::Waiting { until, .. } => Some(until),
            _ => None,
        }
    }

    /// A snapshot was uploaded. Does not lift a permanent error: the upload may
    /// have started before it.
    pub fn on_uploaded(&mut self, id: &str) {
        self.pending.remove(id);
        self.on_success();
    }

    /// Some other operation succeeded.
    pub fn on_success(&mut self) {
        if matches!(self.state, RetryState::Waiting { .. }) {
            self.state = RetryState::Ready;
        }
    }

    /// An operation failed. `jitter` is a random number in `0..=1`.
    pub fn on_failure(&mut self, failure: Failure, now: OffsetDateTime, jitter: f64) {
        self.state = match (self.state, failure) {
            (_, Failure::CredentialsRejected) | (RetryState::CredentialsRejected, _) => {
                RetryState::CredentialsRejected
            }
            (_, Failure::QuotaExceeded) | (RetryState::QuotaExceeded, _) => {
                RetryState::QuotaExceeded
            }
            (state, Failure::Retryable) => {
                let before = match state {
                    RetryState::Waiting { failures, .. } => failures,
                    _ => 0,
                };
                RetryState::Waiting {
                    failures: before.saturating_add(1),
                    until: now + delay(before, jitter),
                }
            }
        };
    }

    /// The user changed the credentials, made room or asked to try again.
    pub fn reset(&mut self) {
        self.state = RetryState::Ready;
    }
}

/// 30 s doubling to 1 h, spread by a quarter so devices do not stay in step.
fn delay(failures_before: u32, jitter: f64) -> Duration {
    let jitter = if jitter.is_finite() { jitter.clamp(0.0, 1.0) } else { 0.0 };
    let doubled = MIN_DELAY * 2i32.pow(failures_before.min(10));
    doubled.min(MAX_DELAY / 1.25) * (1.0 + jitter / 4.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    const NOW: OffsetDateTime = datetime!(2026-11-25 12:00 UTC);
    const ALL: [Failure; 3] =
        [Failure::Retryable, Failure::CredentialsRejected, Failure::QuotaExceeded];

    fn waiting(p: &RetryPolicy) -> bool {
        matches!(p.state(), RetryState::Waiting { .. })
    }

    fn after(failures: &[Failure]) -> RetryPolicy {
        let mut p = RetryPolicy::default();
        failures.iter().for_each(|f| p.on_failure(*f, NOW, 0.5));
        p
    }

    #[test]
    fn backoff_doubles_from_30s_to_1h() {
        let mut p = RetryPolicy::default();
        for want in [30, 60, 120, 240, 480, 960, 1920, 2880, 2880, 2880] {
            p.on_failure(Failure::Retryable, NOW, 0.0);
            assert_eq!(p.next_retry(), Some(NOW + Duration::seconds(want)));
        }
        for n in [0, 1, 6, 7, 10, 11, 1000, u32::MAX] {
            for jitter in [0.0, 0.3, 1.0, -5.0, 99.0, f64::NAN, f64::INFINITY] {
                let d = delay(n, jitter);
                assert!((MIN_DELAY..=MAX_DELAY).contains(&d), "{n} {jitter}: {d}");
            }
            assert!(delay(n, 1.0) > delay(n, 0.0));
        }
        assert_eq!(delay(99, 1.0), MAX_DELAY);
    }

    #[test]
    fn waiting_ends_by_time_success_or_a_clock_turned_back() {
        let mut p = after(&[Failure::Retryable]);
        let until = p.next_retry().unwrap();
        assert!(!p.may_upload(NOW) && !p.may_download(NOW));
        assert!(!p.may_upload(until - Duration::SECOND));
        assert!(p.may_upload(until) && p.may_download(until));
        assert!(p.may_upload(NOW - Duration::DAY));
        p.on_success();
        assert_eq!(p.state(), RetryState::Ready);
        p.on_failure(Failure::Retryable, NOW, 0.0);
        assert_eq!(p.next_retry(), Some(NOW + MIN_DELAY), "success restarts the backoff");
    }

    /// Every state × every event.
    #[test]
    fn transitions() {
        use Failure as F;
        use RetryState as S;
        for f in ALL {
            let p = after(&[f]);
            match f {
                F::Retryable => assert!(waiting(&p)),
                F::CredentialsRejected => assert_eq!(p.state(), S::CredentialsRejected),
                F::QuotaExceeded => assert_eq!(p.state(), S::QuotaExceeded),
            }
            assert_ne!(after(&[F::Retryable, f]).state(), S::Ready);
            assert_eq!(waiting(&after(&[F::Retryable, f])), f == F::Retryable);
            // Permanent errors are never replaced by lesser ones.
            assert_eq!(after(&[F::CredentialsRejected, f]).state(), S::CredentialsRejected);
            let want = match f {
                F::CredentialsRejected => S::CredentialsRejected,
                _ => S::QuotaExceeded,
            };
            assert_eq!(after(&[F::QuotaExceeded, f]).state(), want);
        }
        let mut p = after(&[]);
        p.on_success();
        p.reset();
        assert_eq!(p.state(), S::Ready);
        assert!(p.may_upload(NOW) && p.may_download(NOW));
        for f in ALL {
            let mut p = after(&[f]);
            p.on_success();
            assert_eq!(p.state() == S::Ready, f == F::Retryable, "{f:?}");
            p.reset();
            assert_eq!(p.state(), S::Ready);
            assert!(p.may_upload(NOW));
        }
    }

    #[test]
    fn permanent_errors_never_schedule_a_retry() {
        for permanent in [Failure::CredentialsRejected, Failure::QuotaExceeded] {
            for other in ALL {
                for p in [after(&[permanent, other]), after(&[other, permanent])] {
                    assert_eq!(p.next_retry(), None);
                    for later in [NOW, NOW + MAX_DELAY, NOW + Duration::days(365)] {
                        assert!(!p.may_upload(later));
                        let full = p.state() == RetryState::QuotaExceeded;
                        assert_eq!(p.may_download(later), full);
                    }
                }
            }
        }
    }

    #[test]
    fn pending_is_kept_until_uploaded() {
        let mut p = RetryPolicy::default();
        for id in ["a", "b", "a"] {
            p.add_pending(id);
        }
        for f in ALL {
            p.on_failure(f, NOW, 0.5);
            assert_eq!(p.pending_count(), 2);
        }
        p.reset();
        assert_eq!(p.pending_count(), 2);
        p.on_uploaded("a");
        p.on_uploaded("a");
        assert_eq!(p.pending().collect::<Vec<_>>(), ["b"]);
    }

    #[test]
    fn errors_are_classified() {
        let server = Error::Backend { status: Some(503), msg: String::new() };
        assert_eq!(Failure::from(&server), Failure::Retryable);
        assert_eq!(Failure::from(&Error::Offline("x".into())), Failure::Retryable);
        for e in [Error::CredentialsRejected("x".into()), Error::CredentialsMissing("x".into())] {
            assert_eq!(Failure::from(&e), Failure::CredentialsRejected);
        }
        assert_eq!(Failure::from(&Error::QuotaExceeded("x".into())), Failure::QuotaExceeded);
    }
}
