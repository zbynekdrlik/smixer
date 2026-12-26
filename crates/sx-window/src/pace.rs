//! How often a picture is taken, and when it goes to somebody.

use std::time::{Duration, Instant};

/// The pace of the pictures: never more than so many a second.
#[derive(Clone, Copy, Debug)]
pub struct Pace {
    gap: Duration,
    last: Option<Instant>,
}

impl Pace {
    /// At most `per_second` pictures a second; none makes no sense and counts
    /// as one.
    #[must_use]
    pub fn new(per_second: u32) -> Self {
        Self {
            gap: Duration::from_secs(1) / per_second.max(1),
            last: None,
        }
    }

    /// From now on at most so many a second.
    pub fn at_most(&mut self, per_second: u32) {
        self.gap = Self::new(per_second).gap;
    }

    /// The least time between two pictures.
    #[must_use]
    pub fn gap(&self) -> Duration {
        self.gap
    }

    /// How long the next picture has to wait yet at `now`.
    #[must_use]
    pub fn wait(&self, now: Instant) -> Duration {
        self.last.map_or(Duration::ZERO, |last| {
            (last + self.gap).saturating_duration_since(now)
        })
    }

    /// A picture was taken at `now`.
    pub fn taken(&mut self, now: Instant) {
        self.last = Some(now);
    }
}

/// Somebody who looks at the pictures of one window. Only one picture is on its
/// way to them: over a slow network more of them would pile up, and everything
/// they do would be answered seconds later. What came meanwhile is left out, the
/// newest one goes next.
///
/// The numbers are those of the pictures.
#[derive(Clone, Copy, Debug, Default)]
pub struct Reader {
    sent: u64,
    seen: u64,
}

impl Reader {
    /// Whether the picture `newest` goes to them now.
    #[must_use]
    pub fn takes(&self, newest: u64) -> bool {
        self.seen == self.sent && newest > self.sent
    }

    /// The picture `number` is on its way.
    pub fn sent(&mut self, number: u64) {
        self.sent = number;
    }

    /// They have the picture `number`. Nothing else than the one on its way
    /// counts.
    pub fn seen(&mut self, number: u64) {
        if number == self.sent {
            self.seen = number;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(milliseconds: u64) -> Duration {
        Duration::from_millis(milliseconds)
    }

    #[test]
    fn the_first_picture_comes_at_once_and_the_next_one_in_its_time() {
        let start = Instant::now();
        let mut pace = Pace::new(10);
        assert_eq!(pace.gap(), ms(100));
        assert_eq!(pace.wait(start), ms(0));
        pace.taken(start);
        assert_eq!(pace.wait(start), ms(100));
        assert_eq!(pace.wait(start + ms(30)), ms(70));
        assert_eq!(pace.wait(start + ms(100)), ms(0));
        assert_eq!(pace.wait(start + ms(5000)), ms(0));
    }

    #[test]
    fn the_pace_can_change() {
        let start = Instant::now();
        let mut pace = Pace::new(10);
        pace.taken(start);
        pace.at_most(1);
        assert_eq!(pace.wait(start), ms(1000));
        pace.at_most(20);
        assert_eq!(pace.wait(start), ms(50));
    }

    #[test]
    fn a_late_picture_does_not_bring_the_next_one_sooner() {
        let start = Instant::now();
        let mut pace = Pace::new(4);
        pace.taken(start);
        pace.taken(start + ms(400));
        assert_eq!(pace.wait(start + ms(500)), ms(150));
    }

    #[test]
    fn no_picture_a_second_counts_as_one() {
        assert_eq!(Pace::new(0).gap(), ms(1000));
    }

    #[test]
    fn one_picture_is_on_its_way_and_the_newest_goes_next() {
        let mut reader = Reader::default();
        assert!(!reader.takes(0), "there is none yet");
        assert!(reader.takes(3));
        reader.sent(3);
        assert!(!reader.takes(3));
        assert!(!reader.takes(4), "3 is not there yet");
        reader.seen(3);
        assert!(!reader.takes(3), "they have it");
        assert!(reader.takes(7));
        reader.sent(7);
        reader.seen(3);
        reader.seen(8);
        assert!(!reader.takes(9), "neither was the one on its way");
        reader.seen(7);
        assert!(reader.takes(9));
    }
}
