//! How soon something that goes wrong again and again is answered.

use std::time::{Duration, Instant};

/// Failures within this time belong together, and a chain that ran this long is
/// well again.
const MINUTE: Duration = Duration::from_secs(60);
/// How many of them are answered at once.
const AT_ONCE: usize = 3;
/// The first wait after those, which doubles with every further failure up to
/// [`MINUTE`].
const WAIT: Duration = Duration::from_secs(10);

/// Remembers a chain's failures. A plug-in that dies now and then is started
/// again at once; one that dies as soon as it runs does not keep the computer
/// busy with starting it. The same holds for whatever else takes the plug-ins
/// out for a moment and may come at once again.
#[derive(Default)]
pub(crate) struct Retries {
    /// The failures of the last minute.
    recent: Vec<Instant>,
    /// The last wait, while one failure still follows the other.
    wait: Option<Duration>,
    /// When the chain last ran again.
    since: Option<Instant>,
}

impl Retries {
    /// The chain runs again.
    pub(crate) fn started(&mut self, now: Instant) {
        self.since = Some(now);
    }

    /// The chain failed: how long to wait before it is started again.
    pub(crate) fn failed(&mut self, now: Instant) -> Duration {
        let ran = self.since.take().map(|since| now.duration_since(since));
        if ran.is_some_and(|ran| ran >= MINUTE) {
            self.wait = None;
        }
        self.recent
            .retain(|failure| now.duration_since(*failure) < MINUTE);
        self.recent.push(now);
        let wait = match self.wait {
            Some(wait) => (wait * 2).min(MINUTE),
            None if self.recent.len() > AT_ONCE => WAIT,
            None => return Duration::ZERO,
        };
        self.wait = Some(wait);
        wait
    }

    /// Something came that is over as soon as it is answered, but may come
    /// again at once: from when on the next of it is answered.
    pub(crate) fn answered(&mut self, now: Instant) -> Instant {
        let next = now + self.failed(now);
        // The wait is no time in which all was well.
        self.started(next);
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn three_failures_are_answered_at_once_and_then_the_waits_grow() {
        let mut retries = Retries::default();
        let mut now = Instant::now();
        let mut waits = Vec::new();
        for _ in 0..8 {
            let wait = retries.failed(now);
            waits.push(wait.as_secs());
            now += wait + SECOND;
            retries.started(now);
            now += SECOND;
        }
        assert_eq!(waits, [0, 0, 0, 10, 20, 40, 60, 60]);
    }

    #[test]
    fn a_start_that_fails_counts_like_a_crash() {
        let mut retries = Retries::default();
        let now = Instant::now();
        let waits = [(); 5].map(|()| retries.failed(now).as_secs());
        assert_eq!(waits, [0, 0, 0, 10, 20]);
    }

    #[test]
    fn failures_far_apart_never_wait() {
        let mut retries = Retries::default();
        let mut now = Instant::now();
        for _ in 0..10 {
            retries.started(now);
            now += 25 * SECOND;
            assert_eq!(retries.failed(now), Duration::ZERO);
        }
    }

    #[test]
    fn a_minute_without_a_failure_makes_it_well_again() {
        let mut retries = Retries::default();
        let mut now = Instant::now();
        for _ in 0..5 {
            retries.started(now);
            now += SECOND;
            retries.failed(now);
        }
        retries.started(now);
        now += 61 * SECOND;
        assert_eq!(retries.failed(now), Duration::ZERO);
    }

    #[test]
    fn what_never_stops_is_answered_once_a_minute_for_good() {
        let mut retries = Retries::default();
        let mut now = Instant::now();
        let mut waits = Vec::new();
        for _ in 0..12 {
            let next = retries.answered(now);
            waits.push(next.duration_since(now).as_secs());
            now = next + SECOND / 20;
        }
        assert_eq!(waits, [0, 0, 0, 10, 20, 40, 60, 60, 60, 60, 60, 60]);
    }

    #[test]
    fn a_failure_a_minute_ago_is_none_of_the_last_minute() {
        let mut retries = Retries::default();
        let start = Instant::now();
        for seconds in [0, 20, 40, 60, 80] {
            let wait = retries.failed(start + seconds * SECOND);
            assert_eq!(wait, Duration::ZERO, "{seconds}");
        }
    }
}
