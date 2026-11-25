//! Clock skew against a backend (§10). Pure.

use crate::model::Snapshot;
use serde::{Deserialize, Serialize};
use time::{Duration, OffsetDateTime};

/// Samples kept.
pub const SAMPLES: usize = 5;
/// Samples needed before they can be said to agree.
pub const MIN_SAMPLES: usize = 2;
/// Samples further apart than this do not agree.
pub const AGREE: Duration = Duration::seconds(60);
/// Beyond this the user is warned.
pub const WARN: Duration = Duration::minutes(5);

/// The last measurements of `local_now - server_time`, oldest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "Vec<i64>", into = "Vec<i64>")]
pub struct Skew(Vec<i64>);

impl From<Vec<i64>> for Skew {
    fn from(mut samples: Vec<i64>) -> Self {
        samples.drain(..samples.len().saturating_sub(SAMPLES));
        Self(samples)
    }
}

impl From<Skew> for Vec<i64> {
    fn from(s: Skew) -> Self {
        s.0
    }
}

impl Skew {
    /// Add a measurement. The request ran from `before` to `after`; if that took
    /// too long to tell the time by, or the clock was set meanwhile, it is dropped.
    pub fn add(&mut self, before: OffsetDateTime, after: OffsetDateTime, server: OffsetDateTime) {
        let took = after - before;
        if took.is_negative() || took > AGREE {
            return;
        }
        let middle: OffsetDateTime = before + took / 2;
        let ms = (middle - server).whole_milliseconds();
        self.0.push(i64::try_from(ms).unwrap_or(if ms < 0 { i64::MIN } else { i64::MAX }));
        self.0.drain(..self.0.len().saturating_sub(SAMPLES));
    }

    /// The measurements.
    pub fn samples_ms(&self) -> &[i64] {
        &self.0
    }

    /// Mean of the samples that agree with the median; 0 without samples.
    pub fn smoothed_ms(&self) -> i64 {
        let mut sorted = self.0.clone();
        sorted.sort_unstable();
        let Some(&median) = sorted.get(sorted.len().saturating_sub(1) / 2) else { return 0 };
        sorted.retain(|s| agree(*s, median));
        let sum: i128 = sorted.iter().map(|s| i128::from(*s)).sum();
        i64::try_from(sum / sorted.len() as i128).unwrap_or(median)
    }

    /// Whether all samples agree. One alone has nothing to agree with.
    pub fn trusted(&self) -> bool {
        match (self.0.iter().min(), self.0.iter().max()) {
            (Some(min), Some(max)) => self.0.len() >= MIN_SAMPLES && agree(*min, *max),
            _ => false,
        }
    }

    /// The skew, if it is large enough to warn about.
    pub fn warning_ms(&self) -> Option<i64> {
        let ms = self.smoothed_ms();
        (u128::from(ms.unsigned_abs()) > WARN.whole_milliseconds().unsigned_abs()).then_some(ms)
    }

    /// Whether the time of `snap`, made by the device with this skew, can be
    /// relied on: also the skew recorded in it must be the one measured.
    pub fn vouches_for(&self, snap: &Snapshot) -> bool {
        self.trusted() && agree(snap.skew_ms, self.smoothed_ms())
    }
}

fn agree(a: i64, b: i64) -> bool {
    u128::from(a.abs_diff(b)) <= AGREE.whole_milliseconds().unsigned_abs()
}

/// When a snapshot was made, by the backend's clock.
pub fn normalised(snap: &Snapshot) -> OffsetDateTime {
    let skew = Duration::milliseconds(snap.skew_ms);
    // Recorded by a device that may be broken: never out of range.
    snap.created_at.checked_sub(skew).unwrap_or(snap.created_at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    const T: OffsetDateTime = datetime!(2026-11-25 12:00 UTC);

    fn skew(ms: &[i64]) -> Skew {
        ms.to_vec().into()
    }

    #[test]
    fn sample_is_local_minus_server_at_the_middle_of_the_request() {
        let mut s = Skew::default();
        s.add(T, T + Duration::seconds(2), T - Duration::seconds(9));
        s.add(T, T, T + Duration::seconds(5));
        assert_eq!(s.samples_ms(), [10_000, -5_000]);
        s.add(T, T + Duration::seconds(61), T);
        s.add(T, T - Duration::SECOND, T);
        assert_eq!(s.samples_ms().len(), 2, "slow requests and clock jumps are dropped");
    }

    #[test]
    fn last_five_samples_count() {
        let mut s = Skew::default();
        for n in 0..8 {
            s.add(T + Duration::seconds(n), T + Duration::seconds(n), T);
        }
        assert_eq!(s.samples_ms(), [3000, 4000, 5000, 6000, 7000]);
        assert_eq!(s.smoothed_ms(), 5000);
        assert_eq!(skew(&[1, 2, 3, 4, 5, 6, 7]).samples_ms(), [3, 4, 5, 6, 7]);
    }

    #[test]
    fn outliers_are_rejected_but_cost_the_trust() {
        for at in 0..5 {
            for outlier in [i64::MIN, -900_000, 61_100, 3_600_000, i64::MAX] {
                let mut v = vec![900, 1000, 1000, 1100];
                v.insert(at, outlier);
                assert_eq!(skew(&v).smoothed_ms(), 1000, "{v:?}");
                assert!(!skew(&v).trusted(), "{v:?}");
            }
        }
        // It ages out.
        let mut s = skew(&[9_000_000, 0, 0, 0, 0]);
        s.add(T, T, T);
        assert!(s.trusted());
    }

    #[test]
    fn trust_ends_beyond_60_seconds() {
        for (samples, want) in [
            (&[][..], false),
            (&[0], false),
            (&[0, 0], true),
            (&[0, 59_999], true),
            (&[0, 60_000], true),
            (&[0, 60_001], false),
            (&[-30_000, 30_000], true),
            (&[-30_000, 30_001], false),
            (&[0, 30_000, 60_000, 60_000, 0], true),
            (&[0, 30_000, 60_001], false),
            (&[600_000, 600_000, 600_000], true),
            (&[i64::MIN, i64::MAX], false),
        ] {
            assert_eq!(skew(samples).trusted(), want, "{samples:?}");
        }
    }

    #[test]
    fn warning_starts_beyond_5_minutes() {
        for (ms, want) in [(0, false), (299_999, false), (300_000, false), (300_001, true)] {
            assert_eq!(skew(&[ms]).warning_ms(), want.then_some(ms), "{ms}");
            assert_eq!(skew(&[-ms]).warning_ms(), want.then_some(-ms), "-{ms}");
        }
        assert_eq!(skew(&[]).warning_ms(), None);
        assert!(skew(&[i64::MIN, i64::MIN]).warning_ms().is_some());
    }
}
