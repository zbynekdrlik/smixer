//! HOLD: the sound of those who speak, one submaster, is brought to where speech
//! belongs, before the devices that are tuned for that strength.
//!
//! It goes by the group alone, before its fader: a band under somebody who
//! speaks does not count, and the group's fader stays the operator's. What the
//! hall's engineer does within a phrase or two is heard in the stream as it is
//! there.

use astack_core::SettingError;
use astack_rider::{Kind, Range, Rider, RiderSettings};
use sx_proto::{LEAD_DB, SILENCE_DB};

/// It leads to the middle of where speech may be, and rests so many dB around
/// it.
const HALF_DB: f64 = 0.5;
/// Whoever is so many dB louder than that is not the one it followed.
const LOUDER_DB: f64 = 4.0;
/// So many dB a second such a one is led down, and it goes back to nothing.
const DOWN_DB: f64 = 1.0;
const BACK_DB: f64 = 0.3;
/// So many seconds after the last word it goes back: the next one who speaks is
/// another one.
const REST: u32 = 600;

/// What is heard through the group in a second.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Voice {
    /// Somebody speaks, so loud before the group's fader, in LUFS.
    Speaks(f64),
    Nobody,
    /// Nobody knows what goes on in the hall.
    Unknown,
}

/// Follows those who speak through the group.
pub struct Hold {
    settings: RiderSettings,
    rider: Rider,
    /// What the engine was told to give in the last seconds, as many as are in
    /// the loudness it says; the newest is the last.
    leads_db: [f64; 4],
    /// For so many seconds nobody spoke, as far as is known.
    nobody: u32,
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
            rider: rider_at(&settings, lead_db)?,
            leads_db: [lead_db; 4],
            nobody: 0,
            was_held: true,
        })
    }

    /// Whoever speaks next is another one. It goes on from `lead_db`.
    fn begin(&mut self, lead_db: f64) {
        // The settings were good enough for the first one.
        if let Ok(rider) = rider_at(&self.settings, lead_db) {
            self.rider = rider;
        }
    }

    /// What was added to what is heard now, in dB.
    pub fn lately(&self) -> f64 {
        self.leads_db.iter().sum::<f64>() / self.leads_db.len() as f64
    }

    /// Once a second. Gives what the group should get, in dB.
    pub fn second(&mut self, voice: Voice, is_held: bool) -> f64 {
        let [_, second, third, last] = self.leads_db;
        let speaks = matches!(voice, Voice::Speaks(_));
        if is_held && !self.was_held || speaks && self.nobody >= REST {
            self.begin(last);
        }
        self.was_held = is_held;
        self.nobody = match voice {
            Voice::Speaks(_) => 0,
            Voice::Nobody => self.nobody.saturating_add(1),
            Voice::Unknown => self.nobody,
        };
        let lead = if is_held && self.nobody < REST {
            self.follow(voice, last)
        } else {
            0.0_f64.clamp(last - BACK_DB, last + BACK_DB)
        };
        self.leads_db = [second, third, last, lead];
        lead
    }

    fn follow(&mut self, voice: Voice, last: f64) -> f64 {
        let Voice::Speaks(loud) = voice else {
            return self.rider.second(None, SILENCE_DB.into());
        };
        // The rider wants to know how loud it is without what is added here.
        let raw = loud - self.lately();
        if raw + last > self.settings.speech.to_lufs + LOUDER_DB {
            self.begin(last - DOWN_DB);
            return self.rider.gain_db();
        }
        self.rider.second(Some(Kind::Speech), raw)
    }
}

/// A rider that gives `gain_db` already, and is about to hear somebody new.
fn rider_at(settings: &RiderSettings, gain_db: f64) -> Result<Rider, SettingError> {
    const AT: f64 = -20.0;
    // It is led there by one who needs just that, at the pace for somebody new.
    let mut rider = Rider::new(&RiderSettings {
        speech: Range {
            from_lufs: AT,
            to_lufs: AT,
        },
        mood: 0.0,
        ..*settings
    })?;
    for _ in 0..20 {
        rider.second(Some(Kind::Speech), AT - gain_db);
    }
    rider.set(settings)?;
    for _ in 0..6 {
        rider.second(None, SILENCE_DB.into());
    }
    Ok(rider)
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
        assert!(loud[3] > -11.0 && loud[10] < -14.5, "{loud:?}");
        near(loud[119], -18.5);
        // Who is as loud as that himself.
        one.speaks(120, -5.0);
        assert_eq!(one.lead(), -LEAD_DB);
    }

    #[test]
    fn the_edge_of_who_is_a_louder_one() {
        for (over, step) in [(LOUDER_DB - 0.01, 0.0), (LOUDER_DB + 0.01, -DOWN_DB)] {
            let mut one = Speaker::new(5.0);
            one.speaks(1, -18.5 - 5.0 + over);
            near(one.lead(), 5.0 + step);
        }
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
        one.hear(100, Voice::Unknown);
        near(one.lead(), 3.0);
        assert!(one.gave.iter().all(|db| (db - 3.0).abs() < 0.001));
    }

    #[test]
    fn long_after_the_last_word_it_goes_back() {
        let mut one = Speaker::new(0.0);
        one.speaks(120, -29.5);
        near(one.lead(), 10.0);
        one.hear(REST as usize - 1, Voice::Nobody);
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
