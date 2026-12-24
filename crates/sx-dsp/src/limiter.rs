//! The safety limiter at the end of the mixer.
//!
//! It is there for the moment something goes wrong, a plug-in chain that is
//! gone for example. In normal use it changes nothing, not even the last bit.

/// How long after a peak the level is back, to about a third of the way.
const RELEASE_MS: f64 = 80.0;
/// A gain this near to one is one.
const AT_REST: f64 = 1.0 - 1e-7;

/// Keeps both sides under a ceiling. It looks ahead, so the level goes down
/// before the peak and not in it.
pub struct Limiter {
    ceiling: f64,
    back: f64,
    /// The gain the sound asks for, let go slowly.
    asked: f64,
    /// The sound that waits, with one place for each frame of the window.
    left: Box<[f64]>,
    right: Box<[f64]>,
    at: usize,
    /// The lowest gain asked for within the window: candidates in rising
    /// order, each with the count of its frame.
    lowest: Box<[(u64, f64)]>,
    head: usize,
    len: usize,
    count: u64,
    /// The last window of those lowest gains, and how much they are under one
    /// together. Their mean is the gain.
    held: Box<[f64]>,
    under: f64,
    /// How many of them are under one.
    busy: usize,
}

impl Limiter {
    /// A limiter at `ceiling` (linear) that looks `ahead` frames ahead (at
    /// least one), for sound at `rate`.
    #[must_use]
    pub fn new(rate: u32, ceiling: f64, ahead: usize) -> Self {
        let window = ahead.saturating_add(1).max(2);
        Self {
            ceiling,
            back: 1.0 - (-1000.0 / (RELEASE_MS * f64::from(rate))).exp(),
            asked: 1.0,
            left: vec![0.0; window].into(),
            right: vec![0.0; window].into(),
            at: 0,
            lowest: vec![(0, 1.0); window].into(),
            head: 0,
            len: 0,
            count: 0,
            held: vec![1.0; window].into(),
            under: 0.0,
            busy: 0,
        }
    }

    /// Frames of delay it adds.
    #[must_use]
    pub fn latency(&self) -> usize {
        self.left.len() - 1
    }

    /// Runs one block through it, in place. The lowest gain it used comes
    /// back: one when it changed nothing.
    pub fn process(&mut self, sound: [&mut [f64]; 2]) -> f64 {
        let [left, right] = sound;
        let mut deepest = 1.0_f64;
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let gain = self.gain(l.abs().max(r.abs()));
            deepest = deepest.min(gain);
            // The place written now is read again after a whole window; the
            // one after it holds the oldest frame.
            let next = if self.at + 1 == self.left.len() {
                0
            } else {
                self.at + 1
            };
            for (line, sample) in [(&mut self.left, l), (&mut self.right, r)] {
                if let Some(slot) = line.get_mut(self.at) {
                    *slot = *sample;
                }
                *sample = line.get(next).copied().unwrap_or(0.0) * gain;
            }
            self.at = next;
        }
        deepest
    }

    /// Takes the level of the newest frame; gives the gain of the oldest one.
    fn gain(&mut self, level: f64) -> f64 {
        let wanted = if level > self.ceiling {
            self.ceiling / level
        } else {
            1.0
        };
        self.asked += (1.0 - self.asked) * self.back;
        if self.asked > AT_REST {
            self.asked = 1.0;
        }
        self.asked = self.asked.min(wanted);
        let lowest = self.lowest_in_window(self.asked);
        let place = (self.count % self.held.len() as u64) as usize;
        self.count += 1;
        if let Some(slot) = self.held.get_mut(place) {
            let gone = core::mem::replace(slot, lowest);
            self.under += gone - lowest;
            self.busy += usize::from(lowest < 1.0);
            self.busy -= usize::from(gone < 1.0);
        }
        if self.busy == 0 {
            // What rounding left behind goes, so that rest is exactly one.
            self.under = 0.0;
        }
        (1.0 - self.under / self.held.len() as f64).clamp(0.0, 1.0)
    }

    /// The lowest of the last window of values, `value` being the newest.
    fn lowest_in_window(&mut self, value: f64) -> f64 {
        let window = self.lowest.len();
        while self.len > 0 {
            let last = (self.head + self.len - 1) % window;
            if self.lowest.get(last).is_some_and(|(_, v)| *v >= value) {
                self.len -= 1;
            } else {
                break;
            }
        }
        if self.len > 0
            && self
                .lowest
                .get(self.head)
                .is_some_and(|(frame, _)| frame + window as u64 <= self.count)
        {
            self.head = (self.head + 1) % window;
            self.len -= 1;
        }
        let place = (self.head + self.len) % window;
        if let Some(slot) = self.lowest.get_mut(place) {
            *slot = (self.count, value);
            self.len += 1;
        }
        self.lowest.get(self.head).map_or(value, |(_, v)| *v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 96_000;
    const AHEAD: usize = 144;

    /// A row of numbers between -1 and 1 that is always the same.
    fn noise(seed: u64) -> impl Iterator<Item = f64> {
        let mut state = seed | 1;
        std::iter::repeat_with(move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f64 / (1_u64 << 52) as f64 - 1.0
        })
    }

    fn run(limiter: &mut Limiter, sound: &[f64], block: usize) -> (Vec<f64>, Vec<f64>) {
        let (mut left, mut right) = (sound.to_vec(), sound.iter().map(|x| -x).collect::<Vec<_>>());
        for (l, r) in left.chunks_mut(block).zip(right.chunks_mut(block)) {
            limiter.process([l, r]);
        }
        (left, right)
    }

    #[test]
    fn under_the_ceiling_every_bit_stays() {
        let mut limiter = Limiter::new(RATE, 0.9, AHEAD);
        assert_eq!(limiter.latency(), AHEAD);
        let sound: Vec<f64> = noise(3).map(|x| x * 0.9).take(5_000).collect();
        let (left, right) = run(&mut limiter, &sound, 128);
        assert!(left[..AHEAD].iter().all(|x| *x == 0.0));
        assert_eq!(left[AHEAD..], sound[..5_000 - AHEAD]);
        assert!(left.iter().zip(&right).all(|(l, r)| *l == -*r));
    }

    #[test]
    fn nothing_gets_over_the_ceiling() {
        for seed in 1..40 {
            let mut limiter = Limiter::new(RATE, 0.9, AHEAD);
            let mut loud = noise(seed * 77);
            let sound: Vec<f64> = noise(seed)
                .take(20_000)
                .map(|x| {
                    if loud.next() > Some(0.99) {
                        x * 30.0
                    } else {
                        x
                    }
                })
                .collect();
            let (left, _) = run(&mut limiter, &sound, 1 + seed as usize * 7);
            let peak = left.iter().fold(0.0_f64, |m, x| m.max(x.abs()));
            assert!(peak <= 0.9 + 1e-9, "seed {seed}: {peak}");
            assert!(peak > 0.85, "seed {seed}: {peak}");
        }
    }

    #[test]
    fn a_peak_lowers_the_level_before_it_and_the_level_comes_back_whole() {
        let mut limiter = Limiter::new(RATE, 1.0, AHEAD);
        let mut sound = vec![0.5; 200_000];
        sound[10_000] = 4.0;
        let (left, _) = run(&mut limiter, &sound, 128);
        let heard = &left[AHEAD..];
        assert_eq!(heard[10_000 - AHEAD - 1], 0.5);
        assert!((heard[10_000] - 1.0).abs() < 1e-9);
        // Down in even steps, never in a jump.
        for pair in heard[10_000 - AHEAD - 1..10_000].windows(2) {
            assert!(pair[1] < pair[0] && pair[0] - pair[1] < 0.01, "{pair:?}");
        }
        for pair in heard[10_001..].windows(2) {
            assert!(pair[1] >= pair[0] - 1e-12);
        }
        assert_eq!(heard.last(), Some(&0.5));
    }

    #[test]
    fn the_size_of_the_blocks_makes_no_difference() {
        let sound: Vec<f64> = noise(9).map(|x| x * 3.0).take(6_000).collect();
        let whole = run(&mut Limiter::new(RATE, 0.9, AHEAD), &sound, 6_000);
        for block in [1, 7, 128, 1000] {
            assert_eq!(
                run(&mut Limiter::new(RATE, 0.9, AHEAD), &sound, block),
                whole
            );
        }
    }

    #[test]
    fn it_says_how_far_it_went_down() {
        let mut limiter = Limiter::new(RATE, 0.5, 10);
        let (mut l, mut r) = ([0.4; 32], [0.1; 32]);
        assert_eq!(limiter.process([&mut l, &mut r]), 1.0);
        let (mut l, mut r) = ([0.1; 32], [2.0; 32]);
        assert!((limiter.process([&mut l, &mut r]) - 0.25).abs() < 1e-9);
    }
}
