//! AUTO: an input is held on its point, as somebody would do it who looks at
//! its strength all the time and is in no hurry.
//!
//! By the level alone nobody can tell a microphone that was changed from one that
//! only hears the others, so it does little. When it is said that somebody speaks
//! into this one and into no other, it goes as far as another microphone needs.

use std::collections::VecDeque;

use sx_proto::{ALONE_DB, AUTO_DB, SPILL_LU};

/// So near to its point a sound is as it should be, in LU, as on the page.
const FINE: f64 = 1.0;
/// How fast it goes to where it should be, in dB a second.
const SPEED: f64 = 0.25;
/// The same for a microphone that speaks alone, while it is far off.
const FAST: f64 = 1.0;
/// The same for taking back what was added and is far too much now, whoever
/// speaks.
const BACK: f64 = 3.0;
/// So long it holds that it speaks alone, in seconds.
const ALONE: f64 = 5.0;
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
    /// For so many seconds more it is known that somebody speaks into this one
    /// and into no other.
    alone: f64,
}

impl Hold {
    pub fn offset_db(&self) -> f64 {
        self.offset_db
    }

    /// Whether somebody speaks into this one and into no other, as said now.
    pub fn say_alone(&mut self, alone: bool) {
        self.alone = if alone { ALONE } else { 0.0 };
    }

    pub fn is_alone(&self) -> bool {
        self.alone > 0.0
    }

    /// Time goes on, whether something is heard or not.
    pub fn pass(&mut self, seconds: f64) {
        self.alone = (self.alone - seconds).max(0.0);
    }

    /// Is again as it was `then`, but for who speaks now.
    pub fn go_back(&mut self, then: Self) {
        *self = Self {
            alone: self.alone,
            ..then
        };
        self.changed();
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
        // What was added beyond that belongs to a microphone that was changed.
        let usual = added.clamp(-AUTO_DB, AUTO_DB);
        let is_own = |voice: &f64| self.is_alone() || voice - usual >= point - SPILL_LU;
        let Some(voice) = voice.filter(is_own) else {
            return false;
        };
        let sound = voice - trim_db - added;
        self.wait -= seconds;
        if self.wait <= 0.0 {
            self.wait = EVERY;
            if added > AUTO_DB && voice > point + AUTO_DB {
                // So much was added for something softer than what comes now:
                // that does not count any more.
                self.heard.retain(|before| before + AUTO_DB > sound);
                let missing = LEAST.saturating_sub(self.heard.len() + 1);
                self.heard.extend(std::iter::repeat_n(sound, missing));
            }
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
        let speed = if off < -AUTO_DB && self.offset_db > AUTO_DB {
            BACK
        } else if off.abs() > AUTO_DB && self.is_alone() {
            FAST
        } else {
            SPEED
        };
        let step = speed * seconds;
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
        let most = if self.is_alone() { ALONE_DB } else { AUTO_DB };
        // What a changed microphone was given stays when nobody says any more
        // who speaks: nothing says that it is another one again.
        let from = self.offset_db.min(-most);
        let to = self.offset_db.max(most);
        Some(aim.clamp(from, to) - self.offset_db)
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
            let most = if before > AUTO_DB { BACK } else { SPEED };
            assert!(step <= most * TICK + 1e-12, "{step} dB at once");
            assert_eq!(is_other, step > 0.0);
            assert!(hold.offset_db().abs() <= AUTO_DB.max(before.abs()));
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

    /// The same with a microphone somebody speaks into alone. The word comes
    /// once a second.
    fn hold_alone(auto: &mut Hold, sound: f64, seconds: usize) {
        for _ in 0..seconds {
            auto.say_alone(true);
            for _ in 0..10 {
                auto.pass(0.1);
                let before = auto.offset_db();
                if auto.hear(0.1, Some(sound + before), [0.0, before], POINT) {
                    auto.go(0.1, 0.0, POINT);
                }
                let step = (auto.offset_db() - before).abs();
                assert!(step <= FAST * 0.1 + 1e-12, "{step} dB at once");
            }
        }
    }

    #[test]
    fn a_microphone_that_was_changed_is_brought_back_when_it_speaks_alone() {
        // The numbers of astack's measurement: 15 dB softer, 12 dB louder.
        for by in [-15.0, 12.0] {
            let mut auto = Hold::default();
            hold_alone(&mut auto, POINT, 30);
            is(&auto, 0.0);
            let mut guard = auto.clone();
            hold_alone(&mut auto, POINT + by, 45);
            assert!((auto.offset_db() + by).abs() < 3.0, "{}", auto.offset_db());
            hold_alone(&mut auto, POINT + by, 20);
            is(&auto, -by);
            // Nobody says who speaks: it is as it was.
            guard.say_alone(false);
            hold(&mut guard, Some(POINT + by), 0.0, 65.0);
            assert!(guard.offset_db().abs() <= AUTO_DB);
            // Nor any more: what it was given stays, as long as it is needed.
            for seconds in [1.0, 5.0, 60.0] {
                auto.pass(seconds);
                hold(&mut auto, Some(POINT + by), 0.0, seconds);
                is(&auto, -by);
            }
            assert!(!auto.is_alone());
            // The old one is back, and nobody says so.
            hold(&mut auto, Some(POINT), 0.0, 120.0);
            is(&auto, 0.0);
        }
    }

    /// A microphone that only heard the loudspeakers was lifted, and then
    /// somebody speaks into it.
    #[test]
    fn what_is_far_too_much_is_taken_back_at_once() {
        for alone in [true, false] {
            let mut auto = Hold::default();
            hold_alone(&mut auto, POINT - 15.0, 60);
            is(&auto, 15.0);
            let mut seconds = 0.0;
            while auto.offset_db() > AUTO_DB {
                auto.say_alone(alone);
                let before = auto.offset_db();
                if auto.hear(0.1, Some(POINT + before), [0.0, before], POINT) {
                    auto.go(0.1, 0.0, POINT);
                }
                let step = before - auto.offset_db();
                assert!(step <= BACK * 0.1 + 1e-12, "{step} dB at once");
                seconds += 0.1;
                // Two until it is heard, and three on the way.
                assert!(seconds < 5.2, "{seconds}");
            }
        }
        // Little more than there should be is no such thing.
        let mut auto = Hold::default();
        hold_alone(&mut auto, POINT - 15.0, 60);
        let heard = auto.heard.clone();
        let mut after = auto.clone();
        for _ in 0..3 {
            after.hear(EVERY, Some(POINT + AUTO_DB), [0.0, 15.0], POINT);
        }
        assert_eq!(after.heard.len(), JUDGED);
        assert_eq!(after.heard.front(), heard.get(3));
        // Nor is it one when AUTO added no more than it may for everybody.
        let mut auto = Hold::default();
        hold(&mut auto, Some(POINT - 5.0), 0.0, 60.0);
        is(&auto, 5.0);
        assert_eq!(hold(&mut auto, Some(POINT + 5.0), 0.0, 3.0), None);
    }

    /// One that adds `offset_db` and has heard this.
    fn after<const N: usize>(offset_db: f64, heard: [f64; N]) -> Hold {
        Hold {
            offset_db,
            heard: heard.into(),
            ..Hold::default()
        }
    }

    #[test]
    fn only_what_was_added_for_something_softer_is_far_too_much() {
        // What is more than 6 dB softer than what comes now does not count any
        // more, and there are three values at once.
        let mut auto = after(15.0, [POINT - 7.0, POINT - 6.0, POINT - 5.5]);
        assert!(auto.hear(EVERY, Some(POINT + 15.0), [0.0, 15.0], POINT));
        assert_eq!(auto.heard, [POINT - 5.5, POINT, POINT]);
        // As much as it may add for everybody is not beyond that.
        let mut auto = after(AUTO_DB, [POINT - 9.0; 3]);
        assert!(auto.hear(EVERY, Some(POINT + 9.0), [0.0, AUTO_DB], POINT));
        assert_eq!(auto.heard.len(), 4);
        for (offset, aim, speed) in [
            (AUTO_DB, -0.5, SPEED),
            (AUTO_DB + 0.5, 0.5, SPEED),
            (AUTO_DB + 0.5, 0.0, BACK),
        ] {
            let mut auto = after(offset, [POINT - aim; 3]);
            assert!(auto.go(1.0, 0.0, POINT));
            is(&auto, offset - speed);
        }
    }

    #[test]
    fn a_changed_microphone_is_held_on_when_nobody_says_who_speaks() {
        let mut auto = Hold::default();
        hold_alone(&mut auto, POINT - 15.0, 60);
        auto.say_alone(false);
        // Its speaker gets louder. Softer again, it is not lifted any more than
        // it is: for that somebody has to say who speaks.
        for sound in [-11.0, -15.0] {
            hold(&mut auto, Some(POINT + sound), 0.0, 60.0);
            is(&auto, 11.0);
        }
        hold_alone(&mut auto, POINT - 15.0, 60);
        is(&auto, 15.0);
        // What it hears of others is as much softer as with any microphone.
        auto.say_alone(false);
        let spill = POINT - 9.0 - SPILL_LU;
        assert_eq!(hold(&mut auto, Some(spill - 0.1), 0.0, 60.0), None);
        is(&auto, 15.0);
    }

    #[test]
    fn who_speaks_now_is_not_forgotten_by_going_back() {
        let mut auto = Hold::default();
        hold_alone(&mut auto, POINT - 15.0, 60);
        let then = auto.clone();
        assert!(then.is_alone());
        auto.say_alone(false);
        auto.begin();
        auto.go_back(then.clone());
        assert!(!auto.is_alone());
        is(&auto, 15.0);
        assert_eq!((auto.heard, auto.wait), (then.heard, MIXED));
    }

    #[test]
    fn it_is_fast_only_while_it_is_far_off() {
        let mut auto = Hold::default();
        hold_alone(&mut auto, POINT - 10.0, 5);
        let began = auto.offset_db();
        assert!(began > 0.0);
        hold_alone(&mut auto, POINT - 10.0, 2);
        assert!((auto.offset_db() - began - 2.0 * FAST).abs() < 1e-9);
        hold_alone(&mut auto, POINT - 10.0, 2);
        let slow = auto.offset_db();
        assert!((4.0..5.5).contains(&slow), "{slow}");
        hold_alone(&mut auto, POINT - 10.0, 2);
        assert!((auto.offset_db() - slow - 2.0 * SPEED).abs() < 1e-9);
        // As far as it may go for everybody it is in no hurry.
        for (off, step) in [(AUTO_DB, SPEED), (AUTO_DB + 0.5, FAST)] {
            let mut auto = Hold::default();
            auto.say_alone(true);
            for _ in 0..LEAST {
                assert!(auto.hear(EVERY, Some(POINT - off), [0.0, 0.0], POINT));
            }
            assert!(auto.go(1.0, 0.0, POINT));
            is(&auto, step);
        }
    }

    #[test]
    fn also_alone_it_goes_no_farther_than_it_may() {
        for (sound, wanted) in [(POINT - 30.0, ALONE_DB), (POINT + 22.0, -ALONE_DB)] {
            let mut auto = Hold::default();
            hold_alone(&mut auto, sound, 120);
            is(&auto, wanted);
        }
    }

    #[test]
    fn that_it_speaks_alone_is_forgotten_after_five_seconds() {
        let mut auto = Hold::default();
        assert!(!auto.is_alone());
        auto.say_alone(true);
        auto.pass(4.9);
        assert!(auto.is_alone());
        auto.pass(0.2);
        assert!(!auto.is_alone());
        auto.say_alone(true);
        auto.say_alone(false);
        assert!(!auto.is_alone());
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
