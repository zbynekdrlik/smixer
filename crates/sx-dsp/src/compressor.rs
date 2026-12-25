//! A compressor; with an infinite ratio and a look-ahead, a brick wall.
//!
//! After Giannoulis, Massberg and Reiss, "Digital Dynamic Range Compressor
//! Design" (2012): the peak level in decibels, a soft knee, and a reduction
//! that is smoothed in decibels with one pole down and one up. The settings
//! mean what they mean on Ableton Live's compressor in its peak mode.

use serde::{Deserialize, Deserializer, Serialize};

use crate::Insert;
use crate::dynamics::{Ahead, Level, Lowest, SettingError, Share, check, frames, gain, glide};
use crate::ramp::Ramp;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompressorSettings {
    /// The peak level above which it works, in dB of full scale.
    pub threshold_db: f64,
    /// How many dB over the threshold become one; `inf` lets nothing over it.
    #[serde(deserialize_with = "ratio")]
    pub ratio: f64,
    pub attack_ms: f64,
    pub release_ms: f64,
    /// How wide the bend at the threshold is, in dB.
    #[serde(default)]
    pub knee_db: f64,
    /// What the level is changed by behind it, in dB.
    #[serde(default)]
    pub gain_db: f64,
    #[serde(default)]
    pub look_ahead_ms: f64,
}

/// JSON has no infinity: it is written as nothing there.
fn ratio<'de, D: Deserializer<'de>>(from: D) -> Result<f64, D::Error> {
    Ok(Option::deserialize(from)?.unwrap_or(f64::INFINITY))
}

/// What is taken away of a dB over the threshold.
fn slope(ratio: f64) -> f64 {
    1.0 - 1.0 / ratio
}

/// How many dB the level `level_db` is lowered by.
fn curve(level_db: f64, threshold_db: f64, slope: f64, knee_db: f64) -> f64 {
    let over = level_db - threshold_db;
    let half = knee_db / 2.0;
    // The part in the knee bends, the part over it is straight.
    let within = (over + half).clamp(0.0, knee_db);
    let bend = within * within / (2.0 * knee_db).max(f64::MIN_POSITIVE);
    slope * (bend + (over - half).max(0.0))
}

impl CompressorSettings {
    /// # Errors
    ///
    /// Fails for the first setting out of its range.
    pub fn check(&self) -> Result<(), SettingError> {
        check(&[
            ("a threshold (dB) of", self.threshold_db, -100.0, 6.0),
            ("a ratio of", self.ratio, 1.0, f64::INFINITY),
            ("an attack (ms) of", self.attack_ms, 0.01, 1000.0),
            ("a release (ms) of", self.release_ms, 0.01, 3000.0),
            ("a knee (dB) of", self.knee_db, 0.0, 24.0),
            ("a gain (dB) of", self.gain_db, -36.0, 36.0),
            ("a look-ahead (ms) of", self.look_ahead_ms, 0.0, 20.0),
        ])
    }

    /// How many dB sound with the peak level `level_db` is lowered by, once it
    /// has lasted long enough.
    #[must_use]
    pub fn reduction_db(&self, level_db: f64) -> f64 {
        curve(level_db, self.threshold_db, slope(self.ratio), self.knee_db)
    }
}

pub struct Compressor {
    rate: u32,
    threshold: Ramp,
    slope: Ramp,
    knee: Ramp,
    after: Ramp,
    share: Share,
    level: Level,
    ahead: Ahead,
    /// What a peak asks for is kept until the peak is heard. Without that a
    /// short one would be let go within the look-ahead.
    lowest: Lowest,
}

impl Compressor {
    /// A compressor for sound at `rate`.
    ///
    /// # Errors
    ///
    /// Fails when a setting is out of range.
    pub fn new(settings: &CompressorSettings, rate: u32) -> Result<Self, SettingError> {
        settings.check()?;
        let ahead = Ahead::new(frames(settings.look_ahead_ms, rate));
        Ok(Self {
            rate,
            threshold: glide(settings.threshold_db, rate),
            slope: glide(slope(settings.ratio), rate),
            knee: glide(settings.knee_db, rate),
            after: glide(gain(settings.gain_db), rate),
            share: Share::new(true, rate),
            // The level goes down in the attack and up again in the release.
            level: Level::new(settings.release_ms, settings.attack_ms, rate, 0.0),
            lowest: Lowest::new(ahead.frames() + 1),
            ahead,
        })
    }

    /// Works by `settings` from now on, or not at all. The look-ahead stays
    /// what it was: the sound keeps its place in time.
    pub(crate) fn set(&mut self, settings: &CompressorSettings, on: bool) {
        self.threshold.set(settings.threshold_db);
        self.slope.set(slope(settings.ratio));
        self.knee.set(settings.knee_db);
        self.after.set(gain(settings.gain_db));
        self.share.set(on);
        self.level
            .set_speeds(settings.release_ms, settings.attack_ms, self.rate);
    }

    pub(crate) fn take_lowest(&mut self) -> f64 {
        self.share.take_lowest()
    }
}

impl Insert for Compressor {
    fn latency(&self) -> usize {
        self.ahead.frames()
    }

    fn process(&mut self, sound: [&mut [f64]; 2], _key: [&[f64]; 2]) {
        let [left, right] = sound;
        for (l, r) in left.iter_mut().zip(right) {
            let level_db = 20.0 * l.abs().max(r.abs()).log10();
            let (threshold, slope) = (self.threshold.tick(), self.slope.tick());
            let reduction = curve(level_db, threshold, slope, self.knee.tick());
            let lowers = self.level.towards(self.lowest.next(-reduction));
            let gain = self.share.of(lowers, self.after.tick());
            let (out_l, out_r) = self.ahead.next((*l, *r));
            *l = out_l * gain;
            *r = out_r * gain;
        }
    }

    fn restart(&mut self) {
        self.ahead.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 96_000;
    const MS: usize = 96;

    fn settings() -> CompressorSettings {
        CompressorSettings {
            threshold_db: -20.0,
            ratio: 4.0,
            attack_ms: 5.0,
            release_ms: 40.0,
            knee_db: 6.0,
            gain_db: 0.0,
            look_ahead_ms: 0.0,
        }
    }

    fn wall() -> CompressorSettings {
        CompressorSettings {
            threshold_db: -10.0,
            ratio: f64::INFINITY,
            attack_ms: 0.016,
            release_ms: 100.0,
            knee_db: 1.0,
            gain_db: -0.5,
            look_ahead_ms: 10.0,
        }
    }

    fn db(gain: f64) -> f64 {
        20.0 * gain.log10()
    }

    fn run(compressor: &mut Compressor, level: f64, frames: usize) -> Vec<f64> {
        let (mut left, mut right) = (vec![level / 4.0; frames], vec![-level; frames]);
        compressor.process([&mut left, &mut right], [&[], &[]]);
        for (l, r) in left.iter().zip(&right) {
            assert!((4.0 * l + r).abs() < 1e-12, "one gain for both sides");
        }
        right.iter().map(|x| db(-x)).collect()
    }

    #[test]
    fn a_level_that_lasts_comes_out_as_the_curve_says() {
        // In and out in dB: under the knee, in it, over it.
        for (level, out) in [
            (-60.0, -60.0),
            (-23.0, -23.0),
            (-20.0, -20.0 - 0.75 * 9.0 / 12.0),
            (-18.0, -18.0 - 0.75 * 25.0 / 12.0),
            (-17.0, -17.0 - 0.75 * 3.0),
            (-12.0, -18.0),
            (0.0, -15.0),
        ] {
            let mut compressor = Compressor::new(&settings(), RATE).unwrap();
            let last = run(&mut compressor, gain(level), 200 * MS).pop().unwrap();
            assert!(
                (last - out).abs() < 1e-5,
                "{level} dB gives {last}, not {out}"
            );
        }
        let hard = CompressorSettings {
            knee_db: 0.0,
            ..settings()
        };
        assert_eq!(hard.reduction_db(-20.0), 0.0);
        assert_eq!(hard.reduction_db(-16.0), 3.0);
        assert_eq!(hard.reduction_db(f64::NEG_INFINITY), 0.0);
        assert_eq!(wall().reduction_db(-3.0), 7.0);
    }

    #[test]
    fn it_goes_down_in_its_attack_and_back_in_its_release() {
        let part = (-1.0_f64).exp();
        let mut compressor = Compressor::new(&settings(), RATE).unwrap();
        let down = run(&mut compressor, 1.0, 300 * MS);
        assert!((down[5 * MS - 1] + 15.0 * (1.0 - part)).abs() < 1e-9);
        let up = run(&mut compressor, 0.01, 2_000 * MS);
        assert!((up[40 * MS - 1] + 40.0 + 15.0 * part).abs() < 1e-4);
        assert_eq!(up.last(), Some(&db(0.01)));
    }

    #[test]
    fn under_the_knee_every_bit_stays() {
        let sound: Vec<f64> = (0..5_000).map(|k| 0.07 * f64::from(k).sin()).collect();
        let (mut left, mut right) = (sound.clone(), sound.clone());
        let mut compressor = Compressor::new(&settings(), RATE).unwrap();
        compressor.process([&mut left, &mut right], [&[], &[]]);
        assert!(left == sound && right == sound);
    }

    #[test]
    fn nothing_gets_over_a_wall() {
        let mut compressor = Compressor::new(&wall(), RATE).unwrap();
        assert_eq!(compressor.latency(), 960);
        let mut left: Vec<f64> = (0..100_000_u32)
            .map(|k| (k, f64::from(k * 7_919 % 2_003) / 1_001.0 - 1.0))
            .map(|(k, x)| {
                x * if k >= 5_000 && x.abs() > 0.99 {
                    3.0
                } else {
                    0.25
                }
            })
            .collect();
        let sound = left.clone();
        let mut right = vec![0.0; left.len()];
        compressor.process([&mut left, &mut right], [&[], &[]]);
        let peak = left.iter().fold(0.0_f64, |m, x| m.max(x.abs()));
        assert!((db(peak) + 10.5).abs() < 0.01, "{}", db(peak));
        // Nothing is lowered before a peak is as near as the look-ahead.
        for (out, x) in left[960..].iter().zip(&sound[..5_000 - 960]) {
            assert!((out - x * gain(-0.5)).abs() < 1e-12);
        }
    }

    #[test]
    fn the_gain_behind_it_is_there_at_rest() {
        let mut compressor = Compressor::new(&wall(), RATE).unwrap();
        let out = run(&mut compressor, 0.1, 2_000);
        assert!(out[959] == f64::NEG_INFINITY && (out[960] + 20.5).abs() < 1e-9);
        compressor.restart();
        let out = run(&mut compressor, 0.1, 2_000);
        assert!(out[959] == f64::NEG_INFINITY && (out[960] + 20.5).abs() < 1e-9);
    }

    #[test]
    fn the_size_of_the_blocks_makes_no_difference() {
        let sound: Vec<f64> = (0..30_000).map(|k| f64::from(k).sin()).collect();
        let run = |block: usize| {
            let mut compressor = Compressor::new(&settings(), RATE).unwrap();
            let (mut left, mut right) = (sound.clone(), sound.clone());
            for (l, r) in left.chunks_mut(block).zip(right.chunks_mut(block)) {
                compressor.process([l, r], [&[], &[]]);
            }
            (left, right)
        };
        let whole = run(30_000);
        assert!(run(1) == whole && run(128) == whole && run(333) == whole);
    }

    #[test]
    fn settings_out_of_range_are_refused() {
        assert!(settings().check().is_ok() && wall().check().is_ok());
        type Change = fn(&mut CompressorSettings);
        let changes: [(Change, &str); 7] = [
            (|s| s.threshold_db = -101.0, "a threshold (dB) of -101"),
            (|s| s.ratio = 0.9, "a ratio of 0.9"),
            (|s| s.attack_ms = 0.0, "an attack (ms) of 0"),
            (|s| s.release_ms = 0.0, "a release (ms) of 0"),
            (|s| s.knee_db = -1.0, "a knee (dB) of -1"),
            (|s| s.gain_db = 36.5, "a gain (dB) of 36.5"),
            (|s| s.look_ahead_ms = 21.0, "a look-ahead (ms) of 21"),
        ];
        for (change, said) in changes {
            let mut wrong = settings();
            change(&mut wrong);
            let error = Compressor::new(&wrong, RATE).err().unwrap().to_string();
            assert!(error.starts_with(said), "{error}");
        }
    }
}
