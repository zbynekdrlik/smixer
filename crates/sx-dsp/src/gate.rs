//! A gate: it lowers what is quiet, or, turned round, what is there while
//! something else is loud.
//!
//! The settings mean what they mean on Ableton Live's gate, so that today's
//! values can be entered as they are. Where Live's manual leaves the exact
//! course open, this follows Giannoulis, Massberg and Reiss, "Digital Dynamic
//! Range Compressor Design" (2012): levels move in decibels, smoothed by one
//! pole.

use serde::{Deserialize, Serialize};

use crate::Insert;
use crate::dynamics::{Ahead, Level, SettingError, Share, check, frames, gain, glide};
use crate::ramp::Ramp;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateSettings {
    /// The gate opens at this peak level, in dB of full scale.
    pub threshold_db: f64,
    /// It closes this much under the threshold.
    #[serde(default)]
    pub return_db: f64,
    /// How fast it opens.
    pub attack_ms: f64,
    /// How long the level has to stay low before it counts as low.
    pub hold_ms: f64,
    /// How fast it closes.
    pub release_ms: f64,
    /// What the closed gate does to the sound, in dB.
    pub floor_db: f64,
    #[serde(default)]
    pub look_ahead_ms: f64,
    /// Turned round: open while the level is low, closed while it is high.
    #[serde(default)]
    pub flip: bool,
    /// Whether it goes by the key instead of its own sound.
    #[serde(default)]
    pub keyed: bool,
}

impl GateSettings {
    /// # Errors
    ///
    /// Fails for the first setting out of its range.
    pub fn check(&self) -> Result<(), SettingError> {
        check(&[
            ("a threshold (dB) of", self.threshold_db, -100.0, 6.0),
            ("a return (dB) of", self.return_db, 0.0, 24.0),
            ("an attack (ms) of", self.attack_ms, 0.01, 1000.0),
            ("a hold (ms) of", self.hold_ms, 0.0, 1000.0),
            ("a release (ms) of", self.release_ms, 0.01, 1000.0),
            ("a floor (dB) of", self.floor_db, -120.0, 0.0),
            ("a look-ahead (ms) of", self.look_ahead_ms, 0.0, 20.0),
        ])
    }
}

pub struct Gate {
    rate: u32,
    keyed: bool,
    flip: bool,
    opens_at: f64,
    closes_at: f64,
    floor_db: Ramp,
    share: Share,
    hold: usize,
    /// Whether the level counts as high, and for how many more frames it does
    /// so without being high.
    high: bool,
    held: usize,
    level: Level,
    ahead: Ahead,
}

impl Gate {
    /// A gate for sound at `rate`; it starts as if it had been quiet.
    ///
    /// # Errors
    ///
    /// Fails when a setting is out of range.
    pub fn new(settings: &GateSettings, rate: u32) -> Result<Self, SettingError> {
        settings.check()?;
        let rest = if settings.flip {
            0.0
        } else {
            settings.floor_db
        };
        Ok(Self {
            rate,
            keyed: settings.keyed,
            flip: settings.flip,
            opens_at: gain(settings.threshold_db),
            closes_at: gain(settings.threshold_db - settings.return_db),
            floor_db: glide(settings.floor_db, rate),
            share: Share::new(true, rate),
            hold: frames(settings.hold_ms, rate),
            high: false,
            held: 0,
            level: Level::new(settings.attack_ms, settings.release_ms, rate, rest),
            ahead: Ahead::new(frames(settings.look_ahead_ms, rate)),
        })
    }

    /// Works by `settings` from now on, or not at all. The look-ahead stays
    /// what it was, and so does what the gate goes by.
    pub(crate) fn set(&mut self, settings: &GateSettings, on: bool) {
        self.opens_at = gain(settings.threshold_db);
        self.closes_at = gain(settings.threshold_db - settings.return_db);
        self.floor_db.set(settings.floor_db);
        self.hold = frames(settings.hold_ms, self.rate);
        self.held = self.held.min(self.hold);
        self.share.set(on);
        self.level
            .set_speeds(settings.attack_ms, settings.release_ms, self.rate);
    }

    pub(crate) fn take_lowest(&mut self) -> f64 {
        self.share.take_lowest()
    }

    /// Whether the level counts as high after a frame with the peak `peak`.
    fn is_high(&mut self, peak: f64) -> bool {
        if peak >= self.opens_at || (self.high && peak >= self.closes_at) {
            self.high = true;
            self.held = self.hold;
        } else if self.held > 0 {
            self.held -= 1;
        } else {
            self.high = false;
        }
        self.high
    }
}

impl Insert for Gate {
    fn latency(&self) -> usize {
        self.ahead.frames()
    }

    fn process(&mut self, sound: [&mut [f64]; 2], key: [&[f64]; 2]) {
        let [left, right] = sound;
        let [key_left, key_right] = key;
        let key = key_left
            .iter()
            .zip(key_right)
            .map(|(l, r)| l.abs().max(r.abs()));
        // Without a key a keyed gate hears silence.
        let mut key = key.chain(core::iter::repeat(0.0));
        for (l, r) in left.iter_mut().zip(right) {
            let key = key.next().unwrap_or(0.0);
            let peak = if self.keyed {
                key
            } else {
                l.abs().max(r.abs())
            };
            let open = self.is_high(peak) != self.flip;
            let floor_db = self.floor_db.tick();
            let lowers = self.level.towards(if open { 0.0 } else { floor_db });
            let gain = self.share.of(lowers, 1.0);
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
    /// Frames in a millisecond.
    const MS: usize = 96;

    fn settings() -> GateSettings {
        GateSettings {
            threshold_db: -40.0,
            return_db: 6.0,
            attack_ms: 2.0,
            hold_ms: 50.0,
            release_ms: 20.0,
            floor_db: -10.0,
            look_ahead_ms: 0.0,
            flip: false,
            keyed: false,
        }
    }

    fn db(gain: f64) -> f64 {
        20.0 * gain.log10()
    }

    /// The gain the gate gives to sound of the level `level`, frame by frame.
    fn gains(gate: &mut Gate, level: f64, frames: usize) -> Vec<f64> {
        let (mut left, mut right) = (vec![level; frames], vec![-level / 2.0; frames]);
        gate.process([&mut left, &mut right], [&[], &[]]);
        for (l, r) in left.iter().zip(&right) {
            assert!((l + 2.0 * r).abs() < 1e-15, "one gain for both sides");
        }
        left.iter().map(|x| x / level).collect()
    }

    #[test]
    fn it_opens_in_its_attack_holds_and_closes_in_its_release() {
        let mut gate = Gate::new(&settings(), RATE).unwrap();
        // Quiet: closed from the start.
        assert!(
            gains(&mut gate, 0.009, 1_000)
                .iter()
                .all(|g| (db(*g) + 10.0).abs() < 1e-9)
        );
        let part = (-1.0_f64).exp();
        let open = gains(&mut gate, 0.0101, 100 * MS);
        assert!((db(open[2 * MS - 1]) + 10.0 * part).abs() < 1e-9);
        assert_eq!(open.last(), Some(&1.0));
        // A little under the threshold it stays open for good.
        assert!(gains(&mut gate, 0.0052, 200 * MS).iter().all(|g| *g == 1.0));
        // Under the return it stays open for the hold and closes then.
        let close = gains(&mut gate, 0.0049, 300 * MS);
        assert!(close[..50 * MS].iter().all(|g| *g == 1.0));
        assert!(close[50 * MS] < 1.0);
        assert!((db(close[70 * MS - 1]) + 10.0 * (1.0 - part)).abs() < 1e-9);
        assert!((db(close[300 * MS - 1]) + 10.0).abs() < 1e-4);
        // From there the threshold counts again, not the return.
        assert!(
            gains(&mut gate, 0.0099, 10 * MS)
                .iter()
                .all(|g| db(*g) < -9.999)
        );
    }

    #[test]
    fn the_level_of_the_threshold_opens_and_that_of_the_return_holds() {
        let settings = GateSettings {
            hold_ms: 0.0,
            ..settings()
        };
        let mut gate = Gate::new(&settings, RATE).unwrap();
        gains(&mut gate, gain(-40.0), 100 * MS);
        assert_eq!(gains(&mut gate, gain(-46.0), 100 * MS).last(), Some(&1.0));
        assert!(gains(&mut gate, gain(-46.001), 1)[0] < 1.0);
    }

    #[test]
    fn a_short_loud_part_begins_the_hold_anew() {
        let mut gate = Gate::new(&settings(), RATE).unwrap();
        gains(&mut gate, 0.5, 100 * MS);
        for _ in 0..5 {
            assert!(gains(&mut gate, 0.001, 49 * MS).iter().all(|g| *g == 1.0));
            gains(&mut gate, 0.5, 1);
        }
        assert!(gains(&mut gate, 0.001, 51 * MS).last() < Some(&1.0));
    }

    #[test]
    fn turned_round_it_ducks_while_the_key_is_loud() {
        let settings = GateSettings {
            flip: true,
            keyed: true,
            attack_ms: 100.0,
            hold_ms: 200.0,
            ..settings()
        };
        let mut gate = Gate::new(&settings, RATE).unwrap();
        let mut run = |key: f64, frames: usize| {
            let (mut left, mut right) = (vec![0.5; frames], vec![0.5; frames]);
            let keys = (vec![0.0; frames], vec![key; frames]);
            gate.process([&mut left, &mut right], [&keys.0, &keys.1]);
            left.iter().map(|x| db(x / 0.5)).collect::<Vec<_>>()
        };
        let part = (-1.0_f64).exp();
        assert!(
            run(0.0, 1_000).iter().all(|g| *g == 0.0),
            "its own sound does not count"
        );
        let duck = run(-0.02, 400 * MS);
        assert!((duck[20 * MS - 1] + 10.0 * (1.0 - part)).abs() < 1e-9);
        assert!((duck[400 * MS - 1] + 10.0).abs() < 1e-5);
        let back = run(0.0, 2_500 * MS);
        assert!(back[..200 * MS].iter().all(|g| (g + 10.0).abs() < 1e-5));
        assert!((back[300 * MS - 1] + 10.0 * part).abs() < 1e-5);
        assert_eq!(back.last(), Some(&0.0));
    }

    #[test]
    fn a_keyed_gate_without_a_key_hears_silence() {
        let keyed = GateSettings {
            keyed: true,
            ..settings()
        };
        let mut gate = Gate::new(&keyed, RATE).unwrap();
        assert!(
            gains(&mut gate, 0.5, 1_000)
                .iter()
                .all(|g| (db(*g) + 10.0).abs() < 1e-9)
        );
    }

    #[test]
    fn the_look_ahead_is_its_delay_and_opens_before_the_sound() {
        let settings = GateSettings {
            look_ahead_ms: 1.5,
            attack_ms: 0.1,
            ..settings()
        };
        let mut gate = Gate::new(&settings, RATE).unwrap();
        assert_eq!(gate.latency(), 144);
        let mut left = vec![0.0; 1_000];
        left[300..].fill(0.5);
        let mut right = left.clone();
        gate.process([&mut left, &mut right], [&[], &[]]);
        assert_eq!(left[443], 0.0);
        assert!((left[444] - 0.5).abs() < 1e-6, "{}", left[444]);
        // What waited is forgotten when it starts again.
        gate.restart();
        gate.process([&mut left, &mut right], [&[], &[]]);
        assert!(left[..144].iter().chain(&right[..144]).all(|x| *x == 0.0));
        assert!(left[144..].iter().any(|x| *x != 0.0));
    }

    #[test]
    fn the_size_of_the_blocks_makes_no_difference() {
        let sound: Vec<f64> = (0..40_000)
            .map(|k: u32| {
                f64::from(k).sin()
                    * if (k / 9_000).is_multiple_of(2) {
                        0.5
                    } else {
                        0.001
                    }
            })
            .collect();
        let run = |block: usize| {
            let mut gate = Gate::new(&settings(), RATE).unwrap();
            let (mut left, mut right) = (sound.clone(), sound.clone());
            for (l, r) in left.chunks_mut(block).zip(right.chunks_mut(block)) {
                gate.process([l, r], [&[], &[]]);
            }
            (left, right)
        };
        let whole = run(40_000);
        assert!(run(1) == whole && run(128) == whole && run(333) == whole);
    }

    #[test]
    fn settings_out_of_range_are_refused() {
        assert_eq!(settings().check(), Ok(()));
        type Change = fn(&mut GateSettings);
        let changes: [(Change, &str); 7] = [
            (|s| s.threshold_db = 6.5, "a threshold (dB) of 6.5"),
            (|s| s.return_db = -1.0, "a return (dB) of -1"),
            (|s| s.attack_ms = 0.0, "an attack (ms) of 0"),
            (|s| s.hold_ms = -1.0, "a hold (ms) of -1"),
            (|s| s.release_ms = 0.0, "a release (ms) of 0"),
            (|s| s.floor_db = 1.0, "a floor (dB) of 1"),
            (|s| s.look_ahead_ms = 21.0, "a look-ahead (ms) of 21"),
        ];
        for (change, said) in changes {
            let mut wrong = settings();
            change(&mut wrong);
            let error = Gate::new(&wrong, RATE).err().unwrap().to_string();
            assert!(error.starts_with(said), "{error}");
        }
    }

    #[test]
    fn set_anew_it_opens_and_closes_at_the_new_levels() {
        let mut gate = Gate::new(&settings(), RATE).unwrap();
        let settings = GateSettings {
            threshold_db: -20.0,
            hold_ms: 0.0,
            ..settings()
        };
        gate.set(&settings, true);
        let mut last = |level| *gains(&mut gate, level, 300 * MS).last().unwrap();
        assert!(db(last(0.099)) < -9.9);
        assert_eq!(last(0.101), 1.0);
        assert_eq!(last(0.0502), 1.0);
        assert!(db(last(0.0500)) < -9.9);
    }
}
