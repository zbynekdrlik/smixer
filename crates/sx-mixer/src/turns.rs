//! How much a chain of plug-ins turns the sound down. None of them tells it, so
//! it is measured: as strong as the sound comes out, against the same moment of
//! it before, and that against the most it let through lately. What a plug-in
//! adds all the time, its make-up gain, is so left out without knowing it.

use std::collections::VecDeque;

/// So much sound is compared, in seconds: what an eye can follow.
const WINDOW: f64 = 0.4;
/// The most it let through is looked for in so many seconds. A plug-in that
/// works without a pause for longer is said to turn down less than it does.
const LATELY: f64 = 30.0;
/// Weaker sound, in dB of full scale, says nothing: a plug-in may add noise of
/// its own to it.
const SILENCE: f64 = -60.0;

/// The sums of the squares of a sound so far, before the chain and behind it.
pub type Energy = [f64; 2];

/// One chain, from one look to the next.
#[derive(Default)]
pub struct Turns {
    /// By the time, in frames.
    sums: VecDeque<(u64, Energy)>,
    /// What the chain did to the sound, in dB.
    gains: VecDeque<(u64, f64)>,
    latency: u64,
    gaps: u64,
    /// What was said last.
    said: f64,
}

impl Turns {
    /// At the time `at` the sums were these, and the chain adds `latency`
    /// frames. By how many dB it turns down now, as 0 or less.
    ///
    /// `gaps` grows whenever sound was missing, or a plug-in did not come in
    /// time: what came out then says nothing about what went in. It is measured
    /// anew from there on, and what was said last holds until then.
    pub fn look(&mut self, rate: u32, at: u64, energy: Energy, latency: u64, gaps: u64) -> f64 {
        let last = self.sums.back().map(|(last, _)| *last);
        if latency != self.latency || last.is_some_and(|last| at < last) {
            *self = Self {
                latency,
                gaps,
                ..Self::default()
            };
        }
        if gaps != self.gaps {
            self.gaps = gaps;
            self.sums.clear();
        }
        let last = self.sums.back().map(|(last, _)| *last);
        if last != Some(at) {
            self.sums.push_back((at, energy));
        }
        let rate = f64::from(rate);
        let window = (WINDOW * rate) as u64;
        // The oldest that is needed lies before the one that is asked for.
        let oldest = at.saturating_sub(latency + window);
        while self.sums.get(1).is_some_and(|(next, _)| *next <= oldest) {
            self.sums.pop_front();
        }
        let lately = at.saturating_sub((LATELY * rate) as u64);
        while self.gains.front().is_some_and(|(at, _)| *at < lately) {
            self.gains.pop_front();
        }
        if let Some(gain) = self.gain(at, window) {
            self.said = gain.map_or(0.0, |gain| {
                self.gains.push_back((at, gain));
                let most = self.gains.iter().map(|(_, gain)| *gain);
                gain - most.fold(gain, f64::max)
            });
        }
        self.said
    }

    /// The gain in the `window` that ends now, of which there is none in
    /// silence. Nothing before enough was heard.
    fn gain(&self, at: u64, window: u64) -> Option<Option<f64>> {
        let within = |side: usize, end: Option<u64>| {
            let end = end?;
            let begin = self.sum(side, end.checked_sub(window)?)?;
            Some((self.sum(side, end)? - begin) / window as f64)
        };
        let before = within(0, at.checked_sub(self.latency))?;
        let behind = within(1, Some(at))?;
        let is_sound = before > 10_f64.powf(SILENCE / 10.0) && behind > 0.0;
        Some(is_sound.then(|| 10.0 * (behind / before).log10()))
    }

    /// The sum of a side at the time `at`, on the line between two looks.
    fn sum(&self, side: usize, at: u64) -> Option<f64> {
        let next = self.sums.partition_point(|(time, _)| *time < at);
        let (after, high) = self.sums.get(next)?;
        if *after == at {
            return Some(high[side]);
        }
        let (before, low) = self.sums.get(next.checked_sub(1)?)?;
        let share = (at - before) as f64 / (after - before) as f64;
        Some(low[side] + (high[side] - low[side]) * share)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 1_000;
    /// Between two looks.
    const LOOK: u64 = 66;

    /// A chain that comes `late` frames later, looked at from the time `at` on.
    struct Chain {
        turns: Turns,
        late: u64,
        at: u64,
        sums: Energy,
        gaps: u64,
    }

    impl Chain {
        fn new(late: u64) -> Self {
            Self {
                turns: Turns::default(),
                late,
                at: 1_000_000,
                sums: [5.0, 7.0],
                gaps: 0,
            }
        }

        /// Goes on for `looks`; `sound` and `gain` say how strong the sound is
        /// at a time, and what the chain does to it, both in dB.
        fn run(
            &mut self,
            looks: usize,
            sound: impl Fn(u64) -> f64,
            gain: impl Fn(u64) -> f64,
        ) -> Vec<f64> {
            let square = |db: f64| 10_f64.powf(db / 10.0);
            let look = |_| {
                for frame in self.at..self.at + LOOK {
                    self.sums[0] += square(sound(frame));
                    let then = frame - self.late;
                    self.sums[1] += square(sound(then) + gain(then));
                }
                self.at += LOOK;
                (self.turns).look(RATE, self.at, self.sums, self.late, self.gaps)
            };
            (0..looks).map(look).collect()
        }
    }

    fn near(is: f64, wanted: f64) {
        assert!((is - wanted).abs() < 0.05, "{is}, not {wanted}");
    }

    #[test]
    fn what_a_chain_adds_all_the_time_is_not_counted() {
        for late in [0, 7, 250] {
            let mut chain = Chain::new(late);
            let told = chain.run(100, |_| -20.0, |_| 9.0);
            assert!(
                told.iter().all(|db| (-0.001..=0.0).contains(db)),
                "{told:?}"
            );
        }
    }

    #[test]
    fn the_same_moment_of_the_sound_is_compared() {
        let mut chain = Chain::new(250);
        // Loud and soft in turn: a third of a second each.
        let sound = |at: u64| {
            if (at / 333).is_multiple_of(2) {
                -10.0
            } else {
                -40.0
            }
        };
        let told = chain.run(100, sound, |_| 6.0);
        // Between two looks the way is a line, which it is not.
        assert!(told.iter().all(|db| *db > -1.0), "{told:?}");
    }

    #[test]
    fn it_says_how_much_less_comes_through_than_before() {
        let mut chain = Chain::new(100);
        let turned = chain.at + 6_600;
        let gain = |at| if at < turned { 4.0 } else { -1.5 };
        let told = chain.run(200, |_| -20.0, gain);
        near(told[99], 0.0);
        near(told[199], -5.5);
        // Half a minute later nobody knows of the time before.
        let told = chain.run(500, |_| -20.0, gain);
        near(told[499], 0.0);
        let still = |told: &[f64]| told.iter().take_while(|db| **db < -5.0).count() as u64;
        let seconds = (100 + still(&told)) * LOOK / 1_000;
        assert!((29..=31).contains(&seconds), "{seconds}");
    }

    #[test]
    fn silence_says_nothing() {
        let mut chain = Chain::new(0);
        chain.run(20, |_| -20.0, |_| 0.0);
        assert_eq!(chain.run(20, |_| -61.0, |_| -30.0)[19], 0.0);
        near(chain.run(20, |_| -59.0, |_| -30.0)[19], -30.0);
        // Nothing comes out.
        assert_eq!(chain.run(20, |_| -20.0, |_| f64::NEG_INFINITY)[19], 0.0);
    }

    #[test]
    fn another_way_is_measured_anew() {
        let mut chain = Chain::new(0);
        chain.run(20, |_| -20.0, |_| 6.0);
        chain.late = 10;
        near(chain.run(20, |_| -20.0, |_| 0.0)[19], 0.0);
        // The time was set back.
        chain.run(20, |_| -20.0, |_| 6.0);
        chain.at -= 5_000;
        near(chain.run(20, |_| -20.0, |_| 0.0)[19], 0.0);
        // No sound came since the last look.
        let (at, sums) = (chain.at, chain.sums);
        near(chain.turns.look(RATE, at, sums, 10, 0), 0.0);
    }

    #[test]
    fn a_gap_in_the_sound_is_not_taken_for_a_turn() {
        let mut chain = Chain::new(250);
        let turned = chain.at + 6_600;
        let gain = |at| if at < turned { 0.0 } else { -4.0 };
        near(chain.run(200, |_| -20.0, gain)[199], -4.0);
        // The time goes on without any sound, and what was in the chain is gone:
        // it is silent for as long as it is late.
        chain.at += 3_000;
        chain.gaps += 1;
        let begins = chain.at;
        let after = |at| if at < begins { -200.0 } else { -20.0 };
        let told = chain.run(50, after, gain);
        assert!(
            told.iter().all(|db| (-4.05..=-3.95).contains(db)),
            "{told:?}"
        );
        // It is measured again from then on.
        let louder = chain.at;
        let told = chain.run(50, after, |at| if at < louder { -4.0 } else { -1.0 });
        near(told[49], -1.0);
    }
}
