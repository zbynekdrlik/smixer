//! HOLD: the sound of those who speak, one submaster, is brought to where speech
//! belongs, before the devices that are tuned for that strength.
//!
//! It goes by the group alone, before its fader: a band under somebody who
//! speaks does not count, and the group's fader stays the operator's. What the
//! hall's engineer does within a phrase or two is heard in the stream as it is
//! there.

use std::collections::VecDeque;

use astack_core::SettingError;
use astack_rider::{Kind, Range, Rider, RiderSettings};
use sx_proto::{LEAD_DB, SILENCE_DB};

/// It leads to the middle of where speech may be, and rests so many dB around
/// it.
const HALF_DB: f64 = 0.5;
/// Whatever is so many dB louder than that for so many seconds is not the one it
/// followed, also when nobody knows who speaks.
const LOUDER_DB: f64 = 4.0;
const LOUDER: u32 = 6;
/// It goes no faster than so many dB a second.
const MOST_DB: f64 = 1.0;
/// So many dB a second it goes back to nothing.
pub const BACK_DB: f64 = 0.3;
/// So many seconds after the last word it goes back: the next one who speaks is
/// another one.
const REST: u32 = 600;

/// What is heard through the group in a second.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Voice {
    /// Somebody speaks, with words so loud before the group's fader, in LUFS.
    Speaks(f64),
    /// Nobody speaks, and so loud is what comes to the group all the same:
    /// applause, a band in an open microphone, or anything while it is closed.
    Other(f64),
    Nobody,
    /// Something is heard, so loud, and nobody knows what goes on in the hall.
    Unknown(f64),
}

/// So many seconds are what is heard lately.
pub const LATELY: usize = 20;

/// How loud it was lately.
#[derive(Default)]
pub struct Lately(VecDeque<f64>);

impl Lately {
    /// A second of it, in LUFS.
    pub fn push(&mut self, loud: f64) {
        self.0.truncate(LATELY - 1);
        self.0.push_front(10_f64.powf(loud / 10.0));
    }

    /// The mean, in LUFS; nothing before the first second.
    pub fn loud(&self) -> Option<f64> {
        let mean = self.0.iter().sum::<f64>() / self.0.len() as f64;
        (!self.0.is_empty()).then(|| 10.0 * mean.log10())
    }
}

/// Follows those who speak through the group.
pub struct Hold {
    settings: RiderSettings,
    rider: Rider,
    /// What the engine was told to give in the last seconds, as many as are in
    /// the loudness it says; the newest is the last.
    leads_db: [f64; 4],
    /// How loud this one was lately without that.
    raws: Lately,
    /// How loud the newest second was without that, whoever it was.
    newest: f64,
    /// For so many seconds nobody spoke, as far as is known.
    nobody: u32,
    /// For so many seconds something unknown was louder than whom it followed.
    louder: u32,
    /// Whether it was on.
    was_held: bool,
}

impl Hold {
    /// Goes on from `lead_db`, which the engine gives already. The rest is as in
    /// `settings`.
    ///
    /// # Errors
    ///
    /// Names a setting out of its range.
    pub fn new(settings: &RiderSettings, lead_db: f64) -> Result<Self, SettingError> {
        let Range { from_lufs, to_lufs } = settings.speech;
        let middle = from_lufs.midpoint(to_lufs);
        let settings = RiderSettings {
            speech: Range {
                from_lufs: from_lufs.max(middle - HALF_DB),
                to_lufs: to_lufs.min(middle + HALF_DB),
            },
            most_db: settings.most_db.min(LEAD_DB),
            ..*settings
        };
        Ok(Self {
            settings,
            rider: Rider::at(&settings, lead_db)?,
            leads_db: [lead_db; 4],
            raws: Lately::default(),
            newest: SILENCE_DB.into(),
            nobody: 0,
            louder: 0,
            was_held: true,
        })
    }

    /// Whoever speaks from now on is another one.
    pub fn begin(&mut self) {
        let [.., last] = self.leads_db;
        self.begin_at(last);
    }

    fn begin_at(&mut self, lead_db: f64) {
        self.raws = Lately::default();
        // The settings were good enough for the first one.
        if let Ok(mut rider) = Rider::at(&self.settings, lead_db) {
            // What is heard first of whoever speaks now may hold a rest of that.
            rider.second(None, self.newest);
            self.rider = rider;
        }
    }

    /// So many dB it will still add for whoever speaks now, once this one spoke
    /// for long enough.
    pub fn still_db(&self) -> f64 {
        let [.., last] = self.leads_db;
        let Range { from_lufs, to_lufs } = self.settings.speech;
        let most = self.settings.most_db;
        self.raws.loud().map_or(0.0, |raw| {
            last.clamp(from_lufs - raw, to_lufs - raw)
                .clamp(-most, most)
                - last
        })
    }

    /// Once a second. Gives what the group should get, in dB.
    pub fn second(&mut self, voice: Voice, is_held: bool) -> f64 {
        let [_, second, third, last] = self.leads_db;
        // Without the hub it may be somebody who speaks.
        let may_speak = matches!(voice, Voice::Speaks(_) | Voice::Unknown(_));
        if is_held && !self.was_held || may_speak && self.nobody >= REST {
            self.begin();
        }
        self.was_held = is_held;
        // The rider wants to know how loud it is without what is added here.
        let added = self.leads_db.iter().sum::<f64>() / self.leads_db.len() as f64;
        self.newest = match voice {
            Voice::Speaks(loud) | Voice::Other(loud) | Voice::Unknown(loud) => loud - added,
            Voice::Nobody => SILENCE_DB.into(),
        };
        self.nobody = if may_speak {
            0
        } else {
            self.nobody.saturating_add(1)
        };
        let lead = if is_held && self.nobody < REST {
            self.follow(voice, last)
        } else {
            back(last)
        };
        let lead = lead.clamp(last - MOST_DB, last + MOST_DB);
        self.leads_db = [second, third, last, lead];
        lead
    }

    fn follow(&mut self, voice: Voice, last: f64) -> f64 {
        if let Voice::Unknown(_) = voice {
            return self.give_way(last);
        }
        self.louder = 0;
        if let Voice::Speaks(_) = voice {
            self.raws.push(self.newest);
            self.rider.second(Some(Kind::Speech), self.newest)
        } else {
            self.rider.second(None, self.newest)
        }
    }

    /// Takes away what was added as long as what is heard is too loud with it:
    /// that was for somebody else.
    fn give_way(&mut self, last: f64) -> f64 {
        let over = self.newest + last - self.settings.speech.to_lufs;
        let is_louder = over > if self.louder < LOUDER { LOUDER_DB } else { 0.0 };
        self.louder = if is_louder { self.louder + 1 } else { 0 };
        if self.louder < LOUDER {
            return self.rider.second(None, self.newest);
        }
        let lead = last - over.min(last).clamp(0.0, MOST_DB);
        self.begin_at(lead);
        lead
    }
}

/// A second later on the way from `lead_db` to nothing.
pub fn back(lead_db: f64) -> f64 {
    0.0_f64.clamp(lead_db - BACK_DB, lead_db + BACK_DB)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::helpers::ride::usual;

    /// The group of those who speak, second by second.
    struct Speaker {
        hold: Hold,
        /// What the engine gave in the last seconds.
        gave: Vec<f64>,
        is_held: bool,
        /// How much of what is added comes out of the devices.
        slope: f64,
    }

    impl Speaker {
        /// The engine leads by `lead_db` already.
        fn new(lead_db: f64) -> Self {
            Self {
                hold: Hold::new(&usual(), lead_db).unwrap(),
                gave: vec![lead_db; 4],
                is_held: true,
                slope: 1.0,
            }
        }

        fn lead(&self) -> f64 {
            self.gave[self.gave.len() - 1]
        }

        /// How loud the group is while somebody brings `raw` LUFS.
        fn loud(&self, raw: f64) -> f64 {
            let lately = &self.gave[self.gave.len() - 3..];
            raw + self.slope * lately.iter().sum::<f64>() / 3.0
        }

        /// For so many seconds. Gives how loud it was in each.
        fn speaks(&mut self, seconds: usize, raw: f64) -> Vec<f64> {
            let one = |this: &mut Self| {
                let loud = this.loud(raw);
                this.hear(1, Voice::Speaks(loud));
                loud
            };
            (0..seconds).map(|_| one(self)).collect()
        }

        fn hear(&mut self, seconds: usize, voice: Voice) {
            for _ in 0..seconds {
                self.gave.push(self.hold.second(voice, self.is_held));
            }
        }
    }

    fn near(is: f64, wanted: f64) {
        assert!((is - wanted).abs() < 0.05, "{is} is not {wanted}");
    }

    #[test]
    fn whoever_speaks_is_brought_to_where_speech_belongs() {
        let mut one = Speaker::new(0.0);
        // The second speaker of 27.12.2026.
        let loud = one.speaks(120, -29.7);
        near(loud[119], -19.5);
        assert!(loud[20] > -20.5, "{loud:?}");
        // No step is noticed.
        let mut steps = one.gave.windows(2).map(|two| two[1] - two[0]);
        assert!(steps.all(|step| (-0.001..1.001).contains(&step)));
        // The next one is loud enough.
        one.hear(10, Voice::Nobody);
        near(one.speaks(120, -17.0)[119], -18.5);
        near(one.lead(), -1.5);
    }

    #[test]
    fn a_louder_one_does_not_wait_for_a_pause() {
        let mut one = Speaker::new(0.0);
        // It does not go beyond its end, and is back from there at once.
        near(one.speaks(120, -37.0)[119], -25.0);
        assert_eq!(one.lead(), LEAD_DB);
        let loud = one.speaks(120, -20.0);
        assert!(loud[3] > -11.0 && loud[18] < -14.5, "{loud:?}");
        near(loud[119], -18.5);
        // Who is as loud as that himself.
        one.speaks(120, -5.0);
        assert_eq!(one.lead(), -LEAD_DB);
    }

    /// For so many seconds something unknown is heard, `over` where speech ends.
    fn unknown(one: &mut Speaker, seconds: usize, over: f64) {
        for _ in 0..seconds {
            let lately = one.gave[one.gave.len() - 4..].iter().sum::<f64>() / 4.0;
            let loud = -18.5 + over + lately - one.lead();
            one.hear(1, Voice::Unknown(loud));
        }
    }

    #[test]
    fn without_the_hub_only_what_is_too_loud_for_long_moves_it() {
        let seconds = LOUDER as usize;
        for (over, seconds, lead) in [
            (LOUDER_DB, seconds + 9, 9.0),
            (LOUDER_DB + 0.1, seconds - 1, 9.0),
            (LOUDER_DB + 0.1, seconds, 8.0),
            (LOUDER_DB + 0.1, seconds + 2, 6.0),
            (40.0, 100, 0.0),
        ] {
            let mut one = Speaker::new(9.0);
            unknown(&mut one, seconds, over);
            near(one.lead(), lead);
        }
        // A softer second in between, and somebody known.
        for between in [Voice::Unknown(-40.0), Voice::Nobody, Voice::Speaks(-19.0)] {
            let mut one = Speaker::new(9.0);
            unknown(&mut one, seconds - 1, 5.0);
            one.hear(1, between);
            unknown(&mut one, seconds - 1, 5.0);
            near(one.lead(), 9.0);
        }
        // Once it goes it goes all the way, by the rest at the end, and whoever
        // speaks then goes on from there.
        let mut one = Speaker::new(9.0);
        unknown(&mut one, seconds + 1, 5.0);
        near(one.lead(), 7.0);
        unknown(&mut one, 1, 0.4);
        near(one.lead(), 6.6);
        unknown(&mut one, 9, 0.0);
        near(one.lead(), 6.6);
        one.speaks(60, -25.6);
        near(one.lead(), 6.6);
        // What HOLD had made softer stays.
        let mut one = Speaker::new(-3.0);
        unknown(&mut one, 30, 9.0);
        near(one.lead(), -3.0);
    }

    /// What was heard last is still in the loudness of the first three seconds.
    #[test]
    fn a_rest_of_applause_is_not_who_speaks_after_it() {
        // The hub may be away for that long.
        for (seconds, unknown) in [(10, false), (LOUDER as usize - 1, true)] {
            let mut one = Speaker::new(0.0);
            one.speaks(300, -26.0);
            near(one.lead(), 6.5);
            let loud = one.loud(-12.0);
            let heard = if unknown {
                Voice::Unknown
            } else {
                Voice::Other
            };
            one.hear(seconds, heard(loud));
            one.speaks(3, -14.0);
            let next = one.gave.len();
            one.speaks(20, -26.0);
            let moved = one.gave[next..].iter().map(|db| (db - 6.5).abs());
            assert!(moved.fold(0.0, f64::max) < 0.05, "{:?}", &one.gave[next..]);
        }
    }

    /// So long that whoever speaks then is another one, who is followed anew.
    #[test]
    fn a_rest_of_a_song_is_not_who_speaks_after_it() {
        for (seconds, unknown) in [(REST as usize, false), (LOUDER as usize, true)] {
            let mut one = Speaker::new(0.0);
            for _ in 0..seconds {
                let loud = one.loud(-12.0);
                let heard = if unknown {
                    Voice::Unknown
                } else {
                    Voice::Other
                };
                one.hear(1, heard(loud));
            }
            one.speaks(3, -14.0);
            one.speaks(12, -29.0);
            assert!(one.lead() > 8.0, "{}", one.lead());
        }
    }

    /// After a silence there is no such rest, and he does not have to wait.
    #[test]
    fn whoever_speaks_after_a_silence_is_followed_a_second_sooner() {
        let waits = |before: fn(f64) -> Voice, is_held| {
            let mut one = Speaker::new(0.0);
            one.is_held = is_held;
            for _ in 0..REST {
                one.hear(1, before(one.loud(-12.0)));
            }
            one.is_held = true;
            let next = one.gave.len();
            one.speaks(20, -29.0);
            one.gave[next..].iter().position(|db| *db > 0.0).unwrap()
        };
        for is_held in [true, false] {
            let after_silence = waits(|_| Voice::Nobody, is_held);
            let after_a_song = waits(Voice::Other, is_held);
            assert_eq!(after_a_song, after_silence + 1, "{is_held}");
        }
    }

    #[test]
    fn it_knows_how_loud_the_newest_second_was_without_what_is_added() {
        for (voice, newest) in [
            (Voice::Speaks(-20.0), -23.0),
            (Voice::Other(-20.0), -23.0),
            (Voice::Unknown(-20.0), -23.0),
            (Voice::Nobody, SILENCE_DB.into()),
        ] {
            let mut one = Speaker::new(3.0);
            one.hear(1, Voice::Other(-10.0));
            one.hold.leads_db = [3.0; 4];
            one.hear(1, voice);
            assert_eq!(one.hold.newest, newest, "{voice:?}");
        }
    }

    #[test]
    fn it_knows_what_it_will_still_add() {
        let mut one = Speaker::new(0.0);
        assert_eq!(one.hold.still_db(), 0.0);
        one.speaks(300, -19.0);
        near(one.hold.still_db(), 0.0);
        // It counts what was heard lately, and what is given already is no more
        // to come.
        one.speaks(LATELY, -29.0);
        near(one.hold.still_db() + one.lead(), 9.5);
        assert!(one.hold.still_db() > 6.0);
        one.speaks(300, -29.0);
        assert!(one.hold.still_db().abs() < 0.1);
        // Not beyond its end, in either direction.
        one.speaks(LATELY, -40.0);
        near(one.hold.still_db() + one.lead(), LEAD_DB);
        one.speaks(LATELY, 0.0);
        near(one.hold.still_db() + one.lead(), -LEAD_DB);
        // Of another one it knows nothing yet.
        one.hold.begin();
        assert_eq!(one.hold.still_db(), 0.0);
    }

    #[test]
    fn lately_is_the_mean_of_twenty_seconds() {
        let mut lately = Lately::default();
        assert_eq!(lately.loud(), None);
        lately.push(-20.0);
        near(lately.loud().unwrap(), -20.0);
        lately.push(-10.0);
        near(lately.loud().unwrap(), -12.6);
        for _ in 0..LATELY - 1 {
            lately.push(-20.0);
        }
        near(lately.loud().unwrap(), -18.39);
        lately.push(-20.0);
        near(lately.loud().unwrap(), -20.0);
    }

    #[test]
    fn a_shout_and_a_laugh_change_nothing() {
        for (seconds, by_db) in [(1, 10.0), (4, 7.0)] {
            let mut one = Speaker::new(0.0);
            one.speaks(300, -26.0);
            let before = one.lead();
            // Its edges are softer, as three seconds are heard at once.
            let loud = -26.0 + by_db;
            for second in 0..seconds + 2 {
                let edge = second == 0 || second == seconds + 1;
                one.speaks(1, if edge { loud - 4.0 } else { loud });
            }
            let after = one.speaks(60, -26.0);
            assert!(before - one.lead() < 0.6, "{before} {}", one.lead());
            assert!(after[10..].iter().all(|loud| *loud > -20.5), "{after:?}");
        }
    }

    #[test]
    fn it_never_jumps() {
        // Set to less than what is there.
        let little = RiderSettings {
            most_db: 6.0,
            ..usual()
        };
        let mut one = Speaker::new(11.0);
        one.hold = Hold::new(&little, 11.0).unwrap();
        one.speaks(20, -30.0);
        near(one.lead(), 6.0);
        let mut steps = one.gave.windows(2).map(|two| two[1] - two[0]);
        assert!(steps.all(|step| step.abs() <= MOST_DB + 0.001));
        assert_eq!([back(1.0), back(0.2), back(-0.4)], [0.7, 0.0, 0.3 - 0.4]);
    }

    #[test]
    fn half_of_what_lasts_for_a_while_stays() {
        let mut one = Speaker::new(0.0);
        one.speaks(300, -26.0);
        near(one.lead(), 6.5);
        // Softer for a minute, as in a prayer.
        let soft = one.speaks(60, -30.0);
        assert!((-22.0..-21.0).contains(&soft[59]), "{}", soft[59]);
    }

    #[test]
    fn behind_devices_that_squeeze_it_comes_there_too() {
        let mut one = Speaker::new(0.0);
        one.slope = 0.8;
        for raw in [-27.0, -20.0, -29.0] {
            let there = one.speaks(240, raw)[239];
            assert!((-19.7..-18.3).contains(&there), "{raw}: {there}");
            one.hear(10, Voice::Nobody);
        }
    }

    #[test]
    fn nobody_and_nothing_known_leave_it_alone() {
        let mut one = Speaker::new(3.0);
        one.hear(REST as usize - 1, Voice::Nobody);
        one.hear(100, Voice::Unknown(-20.0));
        near(one.lead(), 3.0);
        assert!(one.gave.iter().all(|db| (db - 3.0).abs() < 0.001));
    }

    #[test]
    fn long_after_the_last_word_it_goes_back() {
        let mut one = Speaker::new(0.0);
        one.speaks(120, -29.5);
        near(one.lead(), 10.0);
        // Whatever else is heard is nobody who speaks.
        one.hear(300, Voice::Other(-20.0));
        one.hear(REST as usize - 301, Voice::Nobody);
        near(one.lead(), 10.0);
        one.hear(11, Voice::Nobody);
        near(one.lead(), 10.0 - 11.0 * BACK_DB);
        // Whoever begins on the way does not get softer first.
        let next = one.gave.len();
        one.speaks(30, -29.5);
        assert!(one.gave[next..].iter().all(|db| *db > 6.6));
        assert!(one.lead() > 9.9, "{}", one.lead());
        one.hear(REST as usize + 40, Voice::Nobody);
        assert_eq!(one.lead(), 0.0);
    }

    #[test]
    fn switched_off_it_goes_away_and_comes_back_without_a_jump() {
        let mut one = Speaker::new(0.0);
        one.speaks(120, -26.0);
        near(one.lead(), 6.5);
        one.is_held = false;
        one.speaks(10, -26.0);
        near(one.lead(), 3.5);
        // On again it goes on from there, with whoever speaks now.
        one.is_held = true;
        let next = one.gave.len();
        one.speaks(30, -26.0);
        near(one.gave[next], 3.5);
        near(one.lead(), 6.5);
        assert!(one.gave[next..].windows(2).all(|two| two[1] >= two[0]));
        one.is_held = false;
        one.hear(100, Voice::Nobody);
        assert_eq!(one.lead(), 0.0);
        one.is_held = true;
        one.hear(100, Voice::Nobody);
        near(one.lead(), 0.0);
    }

    #[test]
    fn a_new_server_goes_on_where_the_last_one_was() {
        for lead in [-12.0, -7.3, 0.0, 0.4, 9.7, 12.0] {
            let mut one = Speaker::new(lead);
            one.speaks(100, -19.0 - lead);
            let there = |db: &f64| (db - lead).abs() < 0.001;
            assert!(one.gave.iter().all(there), "{lead}: {:?}", one.gave);
        }
    }

    #[test]
    fn it_leads_to_the_middle_and_no_further_than_the_site_says() {
        let of = |from_lufs, to_lufs, most_db| RiderSettings {
            speech: Range { from_lufs, to_lufs },
            most_db,
            ..usual()
        };
        for (settings, from, to, most) in [
            (of(-24.0, -20.0, 20.0), -22.5, -21.5, LEAD_DB),
            (of(-19.2, -19.0, 6.0), -19.2, -19.0, 6.0),
        ] {
            let hold = Hold::new(&settings, 0.0).unwrap();
            let Range { from_lufs, to_lufs } = hold.settings.speech;
            assert_eq!((from_lufs, to_lufs), (from, to));
            assert_eq!(hold.settings.most_db, most);
        }
        assert!(Hold::new(&of(-18.0, -20.0, 12.0), 0.0).is_err());
    }
}
