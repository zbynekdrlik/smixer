//! How much a chain of plug-ins turns the sound down. None of them tells it, so
//! what the chain does to the sound now is held against the most it let through
//! lately. What a plug-in adds all the time, its make-up gain, is so left out
//! without knowing it.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// The most it let through is looked for in so long a time. A plug-in that works
/// without a pause for longer is said to turn down less than it does.
const LATELY: Duration = Duration::from_secs(30);

/// One chain, from one look to the next.
#[derive(Default)]
pub struct Turns {
    /// Which of its two sets of plug-ins is heard.
    place: usize,
    /// What they did to the sound, in dB.
    gains: VecDeque<(Instant, f64)>,
}

impl Turns {
    /// The plug-ins in `place` are heard, and at the time `now` the sound comes
    /// out stronger by `gain` dB than it went in, which nobody knows in silence.
    /// By how many dB they turn it down, as 0 or less.
    pub fn look(&mut self, now: Instant, place: usize, gain: Option<f64>) -> f64 {
        if place != self.place {
            // How much others let through has nothing to do with these.
            (self.place, self.gains) = (place, VecDeque::new());
        }
        let is_old = |then: Instant| now.saturating_duration_since(then) > LATELY;
        while self.gains.front().is_some_and(|(then, _)| is_old(*then)) {
            self.gains.pop_front();
        }
        gain.map_or(0.0, |gain| {
            self.gains.push_back((now, gain));
            let most = self.gains.iter().map(|(_, gain)| *gain);
            gain - most.fold(gain, f64::max)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_says_how_much_less_comes_through_than_before() {
        let (begun, mut turns) = (Instant::now(), Turns::default());
        let mut look = |second, place, gain| {
            let now = begun + Duration::from_secs(second);
            turns.look(now, place, gain)
        };
        // What it adds all the time is not counted.
        assert_eq!(look(0, 0, Some(4.0)), 0.0);
        assert_eq!(look(1, 0, Some(4.0)), 0.0);
        assert_eq!(look(2, 0, Some(-1.5)), -5.5);
        assert_eq!(look(3, 0, None), 0.0);
        assert_eq!(look(4, 0, Some(3.0)), -1.0);
        // Half a minute later nobody knows of the time before.
        assert_eq!(look(31, 0, Some(-1.5)), -5.5);
        assert_eq!(look(32, 0, Some(-1.5)), -4.5);
        assert_eq!(look(35, 0, Some(-1.5)), 0.0);
        // Others let less through all the time, and turn down too.
        assert_eq!(look(36, 1, Some(-12.0)), 0.0);
        assert_eq!(look(37, 1, Some(-14.0)), -2.0);
        assert_eq!(look(38, 0, Some(-1.5)), 0.0);
        assert_eq!(look(39, 0, Some(-2.5)), -1.0);
    }
}
