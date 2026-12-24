//! The safety limiter at the end of the mixer.
//!
//! It is there for the moment something goes wrong, a plug-in chain that is
//! gone for example. In normal use it changes nothing, not even the last bit.

use crate::dynamics::{Ahead, Lowest, left_after_a_frame};

/// How long after a peak the level is back, to about a third of the way.
const RELEASE_MS: f64 = 80.0;
/// The steps a loss of level is counted in. Whole steps add up exactly, so the
/// gain comes back to exactly one, however long the limiter has run.
const STEPS: f64 = (1_u64 << 32) as f64;

/// Keeps both sides under a ceiling. It looks ahead, so the level goes down
/// before the peak and not in it.
pub struct Limiter {
    ceiling: f64,
    back: f64,
    /// The gain the sound asks for, let go slowly.
    asked: f64,
    ahead: Ahead,
    /// The lowest gain asked for within the window: the look-ahead and the
    /// frame that is heard.
    lowest: Lowest,
    /// How far the last window of those lowest gains is under one, in steps,
    /// and all of that together. The mean is what the level loses.
    held: Box<[u64]>,
    at: usize,
    under: u64,
}

impl Limiter {
    /// A limiter at `ceiling` (linear) that looks `ahead` frames ahead (at
    /// least one), for sound at `rate`.
    #[must_use]
    pub fn new(rate: u32, ceiling: f64, ahead: usize) -> Self {
        let ahead = ahead.max(1);
        let window = ahead.saturating_add(1);
        Self {
            ceiling,
            back: 1.0 - left_after_a_frame(RELEASE_MS, rate),
            asked: 1.0,
            ahead: Ahead::new(ahead),
            lowest: Lowest::new(window),
            held: vec![0; window].into(),
            at: 0,
            under: 0,
        }
    }

    /// Frames of delay it adds.
    #[must_use]
    pub fn latency(&self) -> usize {
        self.ahead.frames()
    }

    /// Forgets the sound that waits.
    pub fn restart(&mut self) {
        self.ahead.clear();
    }

    /// Runs one block through it, in place. The lowest gain it used comes
    /// back: one when it changed nothing.
    pub fn process(&mut self, sound: [&mut [f64]; 2]) -> f64 {
        let [left, right] = sound;
        let mut deepest = 1.0_f64;
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let gain = self.gain(l.abs().max(r.abs()));
            deepest = deepest.min(gain);
            let (out_l, out_r) = self.ahead.next((*l, *r));
            *l = out_l * gain;
            *r = out_r * gain;
        }
        deepest
    }

    /// Takes the level of the newest frame; gives the gain of the oldest one.
    fn gain(&mut self, level: f64) -> f64 {
        self.asked += (1.0 - self.asked) * self.back;
        self.asked = self.asked.min(self.ceiling / level);
        let under = ((1.0 - self.lowest.next(self.asked)) * STEPS).round() as u64;
        if let Some(slot) = self.held.get_mut(self.at) {
            self.under += under;
            self.under -= core::mem::replace(slot, under);
        }
        self.at += 1;
        if self.at == self.held.len() {
            self.at = 0;
        }
        1.0 - self.under as f64 / (STEPS * self.held.len() as f64)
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
            let (left, right) = run(&mut limiter, &sound, 1 + seed as usize * 7);
            assert!(left.iter().zip(&right).all(|(l, r)| *l == -*r));
            let peak = left.iter().fold(0.0_f64, |m, x| m.max(x.abs()));
            assert!(peak <= 0.9 + 1e-8, "seed {seed}: {peak}");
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
    fn a_third_of_the_way_back_is_left_after_the_release() {
        let mut limiter = Limiter::new(RATE, 1.0, AHEAD);
        let mut sound = vec![0.5; 30_000];
        sound[1_000] = 4.0;
        let (left, _) = run(&mut limiter, &sound, 128);
        let lost = |at: usize| 0.5 - left[AHEAD + at];
        let release = 96 * 80;
        for at in [1_200, 5_000, 12_000] {
            let share = lost(at + release) / lost(at);
            assert!((share - (-1.0_f64).exp()).abs() < 1e-6, "{at}: {share}");
        }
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
    fn it_forgets_the_sound_that_waits() {
        let mut limiter = Limiter::new(RATE, 1.0, AHEAD);
        run(&mut limiter, &[0.5; 300], 128);
        limiter.restart();
        let (left, _) = run(&mut limiter, &[0.25; 300], 128);
        assert!(left[..AHEAD].iter().all(|x| *x == 0.0));
        assert!(left[AHEAD..].iter().all(|x| *x == 0.25));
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
