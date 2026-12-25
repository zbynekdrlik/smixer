//! AUTO: an input is held on its point, as somebody would do it who looks at
//! its strength all the time and is in no hurry.

use std::collections::VecDeque;

use sx_proto::{AUTO_DB, SPILL_LU};

/// So near to its point a sound is as it should be, in LU, as on the page.
const FINE: f64 = 1.0;
/// How fast it goes to where it should be, in dB a second.
const SPEED: f64 = 0.25;
/// What is judged: the middle of so many values, so that a shout does nothing.
const JUDGED: usize = 10;
/// Fewer say nothing.
const LEAST: usize = 3;
/// From one value to the next, in seconds in which something is heard.
const EVERY: f64 = 2.0;
/// The loudness is that of three seconds. So long after a change it is that of
/// both, the sound before and the one behind it, and a whole tuning may need
/// another second until it is there.
const MIXED: f64 = 4.0;

/// Holds one source.
#[derive(Clone, Debug, Default)]
pub(crate) struct Hold {
    /// How loud it was before any gain, the newest last.
    heard: VecDeque<f64>,
    /// Until the next value, in seconds.
    wait: f64,
    /// What is added to the trim.
    offset_db: f64,
    is_moving: bool,
}

impl Hold {
    pub fn offset_db(&self) -> f64 {
        self.offset_db
    }

    /// The gain was changed by hand.
    pub fn changed(&mut self) {
        self.wait = MIXED;
    }

    /// Another sound begins.
    pub fn begin(&mut self) {
        self.heard.clear();
        self.changed();
    }

    /// Gives away what it adds: that is part of the trim now.
    pub fn take(&mut self) -> f64 {
        std::mem::take(&mut self.offset_db)
    }

    /// `voice` was heard, in LUFS, behind this trim and what is `added` to it,
    /// `seconds` after the last call. Whether that is the sound that has this
    /// point.
    pub fn hear(
        &mut self,
        seconds: f64,
        voice: Option<f64>,
        [trim_db, added]: [f64; 2],
        point: f64,
    ) -> bool {
        let sound = voice.map(|voice| voice - trim_db - added);
        let Some(sound) = sound.filter(|sound| sound + trim_db >= point - SPILL_LU) else {
            return false;
        };
        self.wait -= seconds;
        if self.wait <= 0.0 {
            self.wait = EVERY;
            self.heard.push_back(sound);
            if self.heard.len() > JUDGED {
                self.heard.pop_front();
            }
        }
        true
    }

    /// Goes on for `seconds` to where the sound is on its point. Whether it adds
    /// something else now.
    pub fn go(&mut self, seconds: f64, trim_db: f64, point: f64) -> bool {
        let Some(off) = self.off(trim_db, point) else {
            return false;
        };
        self.is_moving |= off.abs() > FINE;
        if !self.is_moving {
            return false;
        }
        let step = SPEED * seconds;
        self.offset_db += off.clamp(-step, step);
        self.is_moving = off.abs() > step;
        true
    }

    /// Is at once where it would go.
    pub fn settle(&mut self, trim_db: f64, point: f64) {
        self.offset_db += self.off(trim_db, point).unwrap_or(0.0);
        self.is_moving = false;
    }

    /// How far it is from where it should be; nothing while nobody knows.
    fn off(&self, trim_db: f64, point: f64) -> Option<f64> {
        let aim = point - self.middle()? - trim_db;
        Some(aim.clamp(-AUTO_DB, AUTO_DB) - self.offset_db)
    }

    fn middle(&self) -> Option<f64> {
        let mut heard: Vec<f64> = self.heard.iter().copied().collect();
        heard.sort_by(f64::total_cmp);
        let half = heard.len() / 2;
        let above = heard.get(half)?;
        // Of an even number there are two in the middle.
        let below = heard.get(half - usize::from(heard.len().is_multiple_of(2)))?;
        (heard.len() >= LEAST).then(|| f64::midpoint(*above, *below))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const POINT: f64 = -23.0;
    /// As often as the mixer reads its loudness.
    const TICK: f64 = 0.066;

    /// Holds a sound that is `sound` LUFS loud before the gains for `seconds`.
    /// Gives how long it took until something was done.
    fn hold(hold: &mut Hold, sound: Option<f64>, trim: f64, seconds: f64) -> Option<f64> {
        let mut first = None;
        for tick in 0..(seconds / TICK) as usize {
            let before = hold.offset_db();
            let voice = sound.map(|sound| sound + trim + before);
            let there = hold.hear(TICK, voice, [trim, before], POINT);
            let is_other = there && hold.go(TICK, trim, POINT);
            let step = (hold.offset_db() - before).abs();
            assert!(step <= SPEED * TICK + 1e-12, "{step} dB at once");
            assert_eq!(is_other, step > 0.0);
            assert!(hold.offset_db().abs() <= AUTO_DB);
            if is_other {
                first.get_or_insert(tick as f64 * TICK);
            }
        }
        first
    }

    fn is(hold: &Hold, wanted: f64) {
        let offset = hold.offset_db();
        assert!((offset - wanted).abs() < 1e-9, "{offset}, not {wanted}");
    }

    #[test]
    fn a_sound_off_its_point_is_brought_to_it_slowly() {
        for (sound, trim, wanted) in [
            (-27.0, 0.0, 4.0_f64),
            (-30.0, 10.0, -3.0),
            (-24.5, 0.0, 1.5),
        ] {
            let mut auto = Hold::default();
            // The first value is there at once, the third one four seconds later.
            let first = hold(&mut auto, Some(sound), trim, 4.5).unwrap();
            assert!((3.9..4.3).contains(&first), "after {first} s");
            let half = 4.0 + wanted.abs() / SPEED / 2.0;
            hold(&mut auto, Some(sound), trim, half - 4.5);
            let offset = auto.offset_db() / wanted;
            assert!((0.4..0.6).contains(&offset), "{offset} of the way");
            hold(&mut auto, Some(sound), trim, half);
            is(&auto, wanted);
        }
    }

    #[test]
    fn a_sound_near_its_point_is_left_alone() {
        for sound in [POINT - FINE, POINT + FINE] {
            let mut auto = Hold::default();
            assert_eq!(hold(&mut auto, Some(sound), 0.0, 60.0), None);
        }
    }

    #[test]
    fn it_is_over_as_soon_as_it_is_there() {
        let mut auto = Hold::default();
        let mut second = || {
            let voice = POINT - 1.5 + auto.offset_db();
            auto.hear(1.0, Some(voice), [0.0, auto.offset_db()], POINT);
            auto.go(1.0, 0.0, POINT)
        };
        // Four seconds until it knows, then six steps of 0.25 dB.
        let moved: Vec<bool> = (0..12).map(|_| second()).collect();
        let first = moved.iter().position(|moved| *moved).unwrap();
        let after = &moved[first..];
        assert_eq!(
            after,
            [[true; 6].as_slice(), &vec![false; after.len() - 6]].concat()
        );
        is(&auto, 1.5);
    }

    #[test]
    fn it_goes_no_farther_than_it_may() {
        for (sound, wanted) in [(-32.0, AUTO_DB), (-5.0, -AUTO_DB)] {
            let mut auto = Hold::default();
            hold(&mut auto, Some(sound), 0.0, 60.0);
            is(&auto, wanted);
        }
    }

    #[test]
    fn it_rests_in_pauses_and_for_what_others_spill() {
        let mut auto = Hold::default();
        hold(&mut auto, Some(-27.0), 0.0, 10.0);
        let before = auto.offset_db();
        assert!(before > 1.0 && before < 4.0);
        for sound in [None, Some(POINT - SPILL_LU - 0.1)] {
            assert_eq!(hold(&mut auto, sound, 0.0, 300.0), None);
            is(&auto, before);
        }
        // What it does itself does not make it one of its own.
        hold(&mut auto, Some(-27.0), 0.0, 20.0);
        is(&auto, 4.0);
        assert_eq!(hold(&mut auto, Some(-33.1), 0.0, 300.0), None);
        is(&auto, 4.0);
        let mut other = Hold::default();
        hold(&mut other, Some(-32.9), 0.0, 60.0);
        is(&other, AUTO_DB);
    }

    #[test]
    fn a_shout_does_nothing() {
        let mut auto = Hold::default();
        hold(&mut auto, Some(POINT), 0.0, 20.0);
        assert_eq!(hold(&mut auto, Some(POINT + 15.0), 0.0, 7.0), None);
        assert_eq!(hold(&mut auto, Some(POINT), 0.0, 60.0), None);
        // Whoever goes on like that is the sound.
        hold(&mut auto, Some(POINT + 5.0), 0.0, 60.0);
        is(&auto, -5.0);
    }

    #[test]
    fn a_change_by_hand_is_waited_for() {
        let mut auto = Hold::default();
        hold(&mut auto, Some(POINT), 0.0, 30.0);
        auto.changed();
        // The window still has the sound from before.
        assert_eq!(hold(&mut auto, Some(POINT + 9.0), 0.0, 3.9), None);
        assert_eq!(auto.heard, [POINT; JUDGED]);
        // Against the new trim it judges at once: the sound is known.
        let first = hold(&mut auto, Some(POINT), 3.0, 1.0);
        assert_eq!(first, Some(0.0));
        auto.begin();
        // Four seconds, and then three values.
        assert_eq!(hold(&mut auto, Some(POINT + 5.0), 0.0, 7.9), None);
        assert!(hold(&mut auto, Some(POINT + 5.0), 0.0, 0.5).is_some());
    }

    #[test]
    fn who_only_listened_knows_at_once_where_to_go() {
        let mut auto = Hold::default();
        for _ in 0..200 {
            assert!(auto.hear(TICK, Some(-25.0), [1.0, 0.0], POINT));
        }
        is(&auto, 0.0);
        auto.settle(1.0, POINT);
        is(&auto, 2.0);
        assert_eq!(hold(&mut auto, Some(-26.0), 1.0, 10.0), None);
        // Without having heard anything it stays where it is.
        auto.begin();
        auto.settle(-9.0, POINT);
        is(&auto, 2.0);
    }

    #[test]
    fn what_it_added_is_given_away_once() {
        let mut auto = Hold::default();
        hold(&mut auto, Some(-26.0), 0.0, 60.0);
        assert!((auto.take() - 3.0).abs() < 1e-9);
        is(&auto, 0.0);
    }
}
