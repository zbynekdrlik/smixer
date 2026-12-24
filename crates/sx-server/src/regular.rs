//! How regularly the engine is heard while it mixes. fohmixer's hub calls a
//! mixer busy whose last word is older than [`BUSY`].

use std::time::{Duration, Instant};

const BUSY: Duration = Duration::from_millis(150);
/// How often it is told.
const EVERY: Duration = Duration::from_secs(600);

/// What there is to tell of the last [`EVERY`].
#[derive(Debug, PartialEq)]
pub struct Told {
    /// The longest time between two words.
    pub longest: Duration,
    /// How many times it was longer than [`BUSY`].
    pub busy: u32,
}

#[derive(Default)]
pub struct Regular {
    /// Since when it is counted, and the last word. None while it does not mix.
    heard: Option<(Instant, Instant)>,
    longest: Duration,
    busy: u32,
}

impl Regular {
    /// The engine said something at `now`.
    pub fn hear(&mut self, now: Instant) -> Option<Told> {
        let (since, last) = self.heard.unwrap_or((now, now));
        let silent = now - last;
        self.longest = self.longest.max(silent);
        self.busy += u32::from(silent > BUSY);
        if now - since < EVERY {
            self.heard = Some((since, now));
            return None;
        }
        self.heard = Some((now, now));
        Some(Told {
            longest: std::mem::take(&mut self.longest),
            busy: std::mem::take(&mut self.busy),
        })
    }

    /// The engine does not mix: that it says nothing is as it should be.
    pub fn rest(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn a_silence_that_fohmixer_sees_is_counted() {
        let begun = Instant::now();
        let mut regular = Regular::default();
        let mut said = Vec::new();
        for at in [0, 66, 216, 367, 1_000, 1_066, 599_999 + 66] {
            said.extend(regular.hear(begun + at * MS));
        }
        // 151 ms, 633 ms and the long one; 150 ms are in time.
        let told = Told {
            longest: 598_999 * MS,
            busy: 3,
        };
        assert_eq!(said, [told]);
        // The next ten minutes begin anew.
        for at in [600_100, 1_200_064] {
            assert_eq!(regular.hear(begun + at * MS), None);
        }
        let told = regular.hear(begun + 1_200_065 * MS);
        let expected = Told {
            longest: 599_964 * MS,
            busy: 1,
        };
        assert_eq!(told, Some(expected));
    }

    #[test]
    fn an_engine_that_is_switched_off_may_be_silent() {
        let begun = Instant::now();
        let mut regular = Regular::default();
        assert_eq!(regular.hear(begun), None);
        regular.rest();
        // Only what comes after it counts, from the first word on.
        for at in [700_000, 700_066, 1_299_999] {
            assert_eq!(regular.hear(begun + at * MS), None);
        }
        let told = regular.hear(begun + 1_300_000 * MS).unwrap();
        assert_eq!(told.busy, 1);
        assert_eq!(told.longest, 599_933 * MS);
    }
}
