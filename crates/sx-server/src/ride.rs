//! Does what an engineer at the stream's fader would do who knows what goes on
//! in the hall ([`hall`](crate::hall)): somebody speaks, the band plays.
//!
//! HOLD: the sound of those who speak, one submaster, is brought to where speech
//! belongs, before the devices that are tuned for that strength. A microphone's
//! fader stays the operator's, and what the hall's engineer does within a phrase
//! or two is heard in the stream as it is there. Everything else is only told:
//! when the stream is far off for long, every page says so.

use std::sync::Arc;
use std::time::{Duration, Instant};

use astack_core::SettingError;
use astack_rider::{Kind, Range, Rider, RiderSettings};
use sx_proto::{Command, HallKind, HallView, LEAD_DB, SILENCE_DB};
use tokio::sync::watch;
use tokio::time::{MissedTickBehavior, interval};

use crate::engine::{Engine, Group};
use crate::hall::Hall;

/// So often, in seconds, it is written down while it goes on.
const EVERY: u32 = 10;
/// The stream is far off when so many dB are missing, and no more under the
/// second of them.
const FAR_DB: f64 = 4.0;
const NEAR_DB: f64 = 3.0;
/// So many seconds it is that before it is said: somebody may be at the fader
/// already.
const LONG: u32 = 60;
/// After a pause of so many seconds something else begins.
const PAUSE: u32 = 30;
/// Whoever speaks comes through the group when it is no more than so many LU
/// under the whole stream. Else it is somebody at a microphone of the band, and
/// the group has only what its open microphones hear of that.
const SHARE_LU: f64 = 6.0;
/// HOLD goes so many dB a second to where it should be while somebody speaks,
/// and while nobody does, or it was switched off.
const FAST_DB: f64 = 1.0;
const SLOW_DB: f64 = 0.3;
/// So many seconds after the last word it goes back to nothing: the next one who
/// speaks is another one.
const REST: u32 = 600;
/// So many seconds after the last word another event begins, and HOLD is on.
const OVER: u32 = 3_600;

/// Where speech and music belong in the stream, unless the site says otherwise:
/// as astack tried it on what the hall's history has of two services.
pub fn usual() -> RiderSettings {
    RiderSettings {
        speech: Range {
            from_lufs: -20.0,
            to_lufs: -18.0,
        },
        music: Range {
            from_lufs: -15.0,
            to_lufs: -12.5,
        },
        // More than HOLD does, so that what is missing is known.
        most_db: 20.0,
        // Who speaks softly for a while is a little softer in the stream too.
        mood: 0.5,
    }
}

/// What is heard in a second.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Heard {
    /// What goes on in the hall; nothing in a pause, and while nobody knows.
    kind: Option<Kind>,
    is_known: bool,
    /// How loud the stream is, in LUFS.
    loud: f64,
    /// Nothing when the site names no group, or no engine says it that can lead
    /// it.
    group: Option<Group>,
}

/// What it would do now, and what of it is done.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Would {
    pub kind: Option<Kind>,
    /// How loud the stream is, in LUFS.
    pub loud: f64,
    /// The gain it would give what is heard, in dB.
    pub gain_db: f64,
    /// What HOLD gives the group; nothing where there is none.
    pub lead_db: Option<f64>,
    /// What a page is told of it.
    pub view: HallView,
    /// An event is over since HOLD was switched off.
    is_over: bool,
}

/// Follows those who speak through the group.
struct Hold {
    settings: RiderSettings,
    rider: Rider,
    /// What the engine gave already when the rider began.
    base_db: f64,
    /// What it was told to give in the last seconds, as many as are in the
    /// loudness of the stream; the newest is the last.
    leads_db: [f64; 4],
    /// For so many seconds nobody spoke through the group, as far as is known.
    nobody: u32,
    /// Whether it was on.
    was_held: bool,
}

impl Hold {
    fn new(settings: &RiderSettings, lead_db: f64) -> Result<Self, SettingError> {
        Ok(Self {
            settings: *settings,
            rider: Rider::new(settings)?,
            base_db: lead_db,
            leads_db: [lead_db; 4],
            nobody: 0,
            was_held: true,
        })
    }

    /// Forgets whom it followed, and goes on from `lead_db`.
    fn begin(&mut self, lead_db: f64) {
        // The settings were good enough for the first one.
        if let Ok(rider) = Rider::new(&self.settings) {
            self.rider = rider;
            self.base_db = lead_db;
        }
    }

    /// Once a second. Gives what the group should get, and what it gets.
    fn second(&mut self, speaks: bool, heard: &Heard, is_held: bool) -> (f64, f64) {
        let [_, second, third, last] = self.leads_db;
        if is_held && !self.was_held {
            self.begin(last);
        }
        self.was_held = is_held;
        let lately = self.leads_db.iter().sum::<f64>() / self.leads_db.len() as f64;
        let kind = speaks.then_some(Kind::Speech);
        // The rider wants to know how loud it is without what it adds itself.
        self.rider.second(kind, heard.loud - lately + self.base_db);
        if speaks {
            self.nobody = 0;
        } else if heard.is_known {
            self.nobody = self.nobody.saturating_add(1);
            if self.nobody == REST {
                self.begin(0.0);
            }
        }
        let wanted = self.base_db + self.rider.gain_db();
        let to = if is_held { wanted } else { 0.0 };
        let pace = if speaks && is_held { FAST_DB } else { SLOW_DB };
        let lead = to.clamp(last - pace, last + pace).clamp(-LEAD_DB, LEAD_DB);
        self.leads_db = [second, third, last, lead];
        (wanted, lead)
    }
}

/// Goes along with the stream.
pub struct Ride {
    settings: RiderSettings,
    /// The submaster of those who speak.
    speech: Option<String>,
    /// From when on the engine says what it gives the group.
    hold: Option<Hold>,
    /// For all that does not come through the group. It is only told.
    rest: Rider,
    kind: Option<Kind>,
    /// Since the last line, in seconds.
    since: u32,
    /// What is led, also in a short pause, and for how many seconds there is one.
    led: Option<Kind>,
    paused: u32,
    /// For so many seconds of it the stream is far off.
    far: u32,
}

impl Ride {
    /// `speech`: the submaster of those who speak, when HOLD is to be done.
    ///
    /// # Errors
    ///
    /// Names a setting out of its range.
    pub fn new(settings: &RiderSettings, speech: Option<String>) -> Result<Self, SettingError> {
        Ok(Self {
            settings: *settings,
            speech,
            hold: None,
            rest: Rider::new(settings)?,
            kind: None,
            since: 0,
            led: None,
            paused: 0,
            far: 0,
        })
    }

    /// What a page is told while so many dB are missing.
    fn view(&mut self, kind: Option<Kind>, missing_db: f64) -> HallView {
        if kind.is_some() {
            self.paused = 0;
            if kind != self.led {
                self.led = kind;
                self.far = 0;
            }
            let much = if self.far < LONG { FAR_DB } else { NEAR_DB };
            self.far = if missing_db.abs() < much {
                0
            } else {
                LONG.min(self.far + 1)
            };
        } else if self.led.is_some() {
            self.paused += 1;
            if self.paused > PAUSE {
                self.led = None;
                self.far = 0;
            }
        }
        HallView {
            kind: self.led.map(|kind| match kind {
                Kind::Speech => HallKind::Speech,
                Kind::Music => HallKind::Music,
            }),
            off_db: (self.far == LONG).then(|| missing_db.round() as i32),
        }
    }

    /// Once a second. What it does, and whether that is to be written down.
    fn second(&mut self, heard: Heard) -> (Would, bool) {
        let Heard {
            kind, loud, group, ..
        } = heard;
        if self.hold.is_none()
            && let Some(group) = group
        {
            // The engine may be led already: this server is a new one then.
            self.hold = Hold::new(&self.settings, group.lead_db).ok();
        }
        let through = |group: Group| group.loud.is_some_and(|it| it >= loud - SHARE_LU);
        let speaks = kind == Some(Kind::Speech) && group.is_some_and(through);
        let gain_db = self.rest.second(kind.filter(|_| !speaks), loud);
        let mut would = Would {
            kind,
            loud,
            gain_db,
            ..Would::default()
        };
        let mut missing_db = gain_db;
        // Without word from the engine it stays where it is, there and here.
        if let (Some(hold), Some(group)) = (&mut self.hold, group) {
            let (wanted, lead) = hold.second(speaks, &heard, !group.by_hand);
            would.lead_db = Some(lead);
            if speaks {
                would.gain_db = wanted;
                missing_db = wanted - lead;
            }
            would.is_over = group.by_hand && hold.nobody >= OVER;
        }
        would.view = self.view(kind, missing_db);
        let is_other = kind != self.kind;
        self.kind = kind;
        self.since += 1;
        let is_told = is_other || kind.is_some() && self.since >= EVERY;
        if is_told {
            self.since = 0;
        }
        (would, is_told)
    }
}

/// Goes along for ever.
pub async fn along(
    engine: Arc<Engine>,
    hall: watch::Receiver<Hall>,
    mut ride: Ride,
    would: watch::Sender<Would>,
) {
    let mut off = None;
    let mut second = interval(Duration::from_secs(1));
    second.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        second.tick().await;
        let moment = Instant::now();
        let speech = ride.speech.clone();
        let group = speech.as_ref().and_then(|id| engine.group(id, moment));
        let (kind, is_known) = {
            let hall = hall.borrow();
            (hall.kind(moment), hall.at(moment).is_some())
        };
        let loud = engine.stream_loud(moment).unwrap_or(SILENCE_DB);
        let (now, is_told) = ride.second(Heard {
            kind,
            is_known,
            loud: loud.into(),
            group,
        });
        if let (Some(id), Some(db)) = (&speech, now.lead_db) {
            engine.tell_lead(id, db);
            if now.is_over {
                let command = Command::Hold {
                    submaster: id.clone(),
                    on: true,
                };
                if let Err(error) = engine
                    .ask("HOLD, an hour after the last word", command)
                    .await
                {
                    tracing::warn!(error, "HOLD stays off");
                }
            }
        }
        if is_told {
            let Would {
                loud,
                gain_db,
                lead_db,
                ..
            } = now;
            let by_hand = group.is_some_and(|group| group.by_hand);
            tracing::info!(?kind, loud, gain_db, lead_db, by_hand, "what a rider wants");
        }
        if now.view.off_db.is_some() != off.is_some() {
            off = now.view.off_db;
            match off {
                Some(off_db) => tracing::warn!(?kind, off_db, "the stream is far off for long"),
                None => tracing::info!("the stream is not far off any more"),
            }
        }
        engine.tell_hall(now.view);
        would.send_replace(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without a group, as the rider judges what is not led.
    fn ride() -> Ride {
        Ride::new(&usual(), None).unwrap()
    }

    /// A stream with a group that is led, second by second.
    struct Stream {
        ride: Ride,
        /// What the engine gave in the last seconds.
        gave: Vec<f64>,
        by_hand: bool,
        is_known: bool,
        /// How loud everything beside the group is.
        others: f64,
        /// Whether the engine says how it is.
        is_there: bool,
    }

    impl Stream {
        /// The engine leads by `lead_db` already.
        fn new(lead_db: f64) -> Self {
            Self {
                ride: Ride::new(&usual(), Some("hands".into())).unwrap(),
                gave: vec![lead_db; 4],
                by_hand: false,
                is_known: true,
                others: -60.0,
                is_there: true,
            }
        }

        /// For so many seconds the group brings `raw` LUFS.
        fn run(&mut self, seconds: usize, kind: Option<Kind>, raw: f64) -> Vec<Would> {
            let mut all = Vec::new();
            for _ in 0..seconds {
                let lead = |back: usize| self.gave[self.gave.len() - back];
                let loud = raw + (lead(1) + lead(2) + lead(3)) / 3.0;
                let power = |db: f64| 10_f64.powf(db / 10.0);
                let group = Group {
                    loud: Some(loud),
                    lead_db: lead(1),
                    by_hand: self.by_hand,
                };
                let (would, _) = self.ride.second(Heard {
                    kind,
                    is_known: self.is_known,
                    loud: 10.0 * (power(loud) + power(self.others)).log10(),
                    group: Some(group).filter(|_| self.is_there),
                });
                self.gave.push(would.lead_db.unwrap_or(lead(1)));
                all.push(would);
            }
            all
        }

        fn lead(&self) -> f64 {
            *self.gave.last().unwrap()
        }
    }

    const SPEECH: Option<Kind> = Some(Kind::Speech);
    const MUSIC: Option<Kind> = Some(Kind::Music);

    fn near(is: f64, wanted: f64) {
        assert!((is - wanted).abs() < 0.05, "{is} is not {wanted}");
    }

    #[test]
    fn whoever_speaks_is_brought_to_where_speech_belongs() {
        let mut stream = Stream::new(0.0);
        // Every second it goes no further than is not noticed.
        let far = stream.run(120, SPEECH, -29.7);
        near(stream.lead(), 9.7);
        near(far[119].loud, -20.0);
        assert_eq!(far[119].view.off_db, None);
        let steps = stream.gave.windows(2).map(|two| two[1] - two[0]);
        assert!(steps.clone().all(|step| (-0.001..1.001).contains(&step)));
        // It is there within half a minute.
        assert!(far[30].loud > -21.0, "{:?}", far[30]);
        // A song and a pause leave it alone.
        stream.run(240, MUSIC, -29.7);
        stream.run(100, None, -60.0);
        near(stream.lead(), 9.7);
        // The next one is loud enough by himself.
        let loud = stream.run(120, SPEECH, -19.0);
        near(stream.lead(), 1.0);
        assert!(loud[20].loud < -16.5, "{:?}", loud[20]);
        // Or too loud.
        stream.run(10, None, -60.0);
        stream.run(120, SPEECH, -13.0);
        near(stream.lead(), -5.0);
    }

    #[test]
    fn what_is_missing_beyond_its_end_is_said() {
        let mut stream = Stream::new(0.0);
        let all = stream.run(200, SPEECH, -37.0);
        assert_eq!(stream.lead(), LEAD_DB);
        near(all[199].gain_db, 17.0);
        assert_eq!(all[199].view.off_db, Some(5));
        assert!(all[60].view.off_db.is_none());
    }

    #[test]
    fn switched_off_it_goes_away_and_comes_back_without_a_jump() {
        let mut stream = Stream::new(0.0);
        stream.run(120, SPEECH, -26.0);
        near(stream.lead(), 6.0);
        stream.by_hand = true;
        stream.run(10, SPEECH, -26.0);
        near(stream.lead(), 3.0);
        let off = stream.run(100, SPEECH, -26.0);
        assert_eq!(stream.lead(), 0.0);
        // What it would do is known all the same, and said.
        near(off[99].gain_db, 6.0);
        assert_eq!(off[99].view.off_db, Some(6));
        stream.by_hand = false;
        let on = stream.run(30, SPEECH, -26.0);
        assert!((5.7..6.1).contains(&stream.lead()), "{}", stream.lead());
        // It begins where it is, with whoever speaks now.
        assert_eq!(on[0].lead_db, Some(0.0));
        assert!(on[12].lead_db.unwrap() > 5.0, "{:?}", on[12]);
        assert!(on[29].view.off_db.is_none());
        stream.by_hand = true;
        stream.run(10, SPEECH, -26.0);
        stream.by_hand = false;
        let last = stream.lead();
        let on = stream.run(20, SPEECH, -26.0);
        assert!(last > 2.0 && on.iter().all(|it| it.lead_db.unwrap() >= last));
        // And so it stays while nobody speaks.
        stream.by_hand = true;
        stream.run(100, None, -60.0);
        stream.by_hand = false;
        stream.run(100, None, -60.0);
        assert_eq!(stream.lead(), 0.0);
    }

    #[test]
    fn a_new_server_goes_on_where_the_last_one_was() {
        let mut stream = Stream::new(8.0);
        let all = stream.run(120, SPEECH, -28.0);
        assert!(
            all.iter()
                .all(|it| (it.lead_db.unwrap() - 8.0).abs() < 0.05)
        );
        // The group's own end holds also from there.
        stream.run(300, SPEECH, -40.0);
        assert_eq!(stream.lead(), LEAD_DB);
    }

    #[test]
    fn what_does_not_come_through_the_group_does_not_move_it() {
        let mut stream = Stream::new(2.0);
        // Somebody speaks at the band's microphone; the group hears it a little.
        stream.others = -26.0;
        let all = stream.run(100, SPEECH, -35.0);
        assert_eq!(stream.lead(), 2.0);
        assert!(all[99].gain_db > 4.0 && all[99].view.off_db.is_some());
        // Soft keys under somebody who speaks change nothing of that.
        stream.others = -32.0;
        stream.run(100, SPEECH, -28.0);
        assert!(stream.lead() > 6.0);
        let (kind, last) = (MUSIC, stream.lead());
        stream.run(100, kind, -28.0);
        assert_eq!(stream.lead(), last);
    }

    #[test]
    fn the_edge_of_what_comes_through_the_group() {
        for (share, moves) in [(-SHARE_LU, true), (-SHARE_LU - 0.1, false)] {
            let mut ride = Ride::new(&usual(), Some("hands".into())).unwrap();
            let heard = Heard {
                kind: SPEECH,
                is_known: true,
                loud: -26.0,
                group: Some(Group {
                    loud: Some(-26.0 + share),
                    ..Group::default()
                }),
            };
            let last = (0..10).map(|_| ride.second(heard).0.lead_db).last();
            assert_eq!(last.unwrap().unwrap() > 1.0, moves, "{share}");
        }
    }

    #[test]
    fn long_after_the_last_word_the_next_one_begins_anew() {
        let mut stream = Stream::new(0.0);
        stream.run(120, SPEECH, -28.0);
        stream.run(REST as usize - 1, None, -60.0);
        near(stream.lead(), 8.0);
        // While nobody knows whether somebody speaks it stays.
        stream.is_known = false;
        stream.run(100, None, -60.0);
        near(stream.lead(), 8.0);
        stream.is_known = true;
        stream.run(11, None, -60.0);
        near(stream.lead(), 8.0 - 3.3);
        stream.run(20, None, -60.0);
        assert_eq!(stream.lead(), 0.0);
        let next = stream.run(60, SPEECH, -19.0);
        assert!(next.iter().all(|it| it.lead_db == Some(0.0)));
    }

    #[test]
    fn it_is_on_again_for_the_next_event() {
        let mut stream = Stream::new(0.0);
        stream.by_hand = true;
        let over = |all: &[Would]| all.iter().filter(|it| it.is_over).count();
        assert_eq!(over(&stream.run(100, SPEECH, -28.0)), 0);
        assert_eq!(over(&stream.run(OVER as usize - 1, MUSIC, -14.0)), 0);
        stream.is_known = false;
        assert_eq!(over(&stream.run(100, None, -60.0)), 0);
        stream.is_known = true;
        assert_eq!(over(&stream.run(1, None, -60.0)), 1);
        // A word later it is another event.
        assert_eq!(over(&stream.run(1, SPEECH, -28.0)), 0);
        // Where it is on there is nothing to be switched.
        stream.by_hand = false;
        assert_eq!(over(&stream.run(OVER as usize + 10, None, -60.0)), 0);
    }

    #[test]
    fn without_an_engine_that_is_led_it_is_only_told() {
        let mut stream = Stream::new(0.0);
        stream.is_there = false;
        let all = stream.run(100, SPEECH, -28.0);
        assert!(all.iter().all(|it| it.lead_db.is_none()));
        near(all[99].gain_db, 8.0);
        assert_eq!(all[99].view.off_db, Some(8));
        // One that goes away keeps what it was told last.
        stream.is_there = true;
        stream.run(100, SPEECH, -28.0);
        let last = stream.lead();
        near(last, 8.0);
        stream.is_there = false;
        stream.run(100, None, -60.0);
        stream.is_there = true;
        assert_eq!(stream.run(1, None, -60.0)[0].lead_db, Some(last));
    }

    #[test]
    fn a_quiet_speaker_would_be_led_to_where_speech_belongs() {
        let mut ride = ride();
        let mut told = Vec::new();
        let mut last = Would::default();
        let second_of = |kind, loud| Heard {
            kind,
            loud,
            ..Heard::default()
        };
        for second in 0..60 {
            let (would, is_told) = ride.second(second_of(Some(Kind::Speech), -26.0));
            if is_told {
                told.push(second);
            }
            last = would;
        }
        let then = last.loud + last.gain_db;
        assert!((-20.0..=-18.0).contains(&then), "{last:?}");
        assert_eq!(told, [0, 10, 20, 30, 40, 50]);
        // In a pause it stays where it is, and says so once.
        let pause: Vec<_> = (0..30)
            .map(|_| ride.second(second_of(None, -120.0)))
            .collect();
        assert!(pause.iter().all(|(would, _)| would.gain_db == last.gain_db));
        assert_eq!(pause.iter().filter(|(_, is_told)| *is_told).count(), 1);
    }

    /// What pages are told while the rider would give these gains.
    fn views(ride: &mut Ride, kind: Option<Kind>, gains: &[f64]) -> Vec<HallView> {
        gains.iter().map(|gain| ride.view(kind, *gain)).collect()
    }

    #[test]
    fn far_off_for_long_is_said_until_it_is_mended() {
        let mut ride = ride();
        let speech = Some(Kind::Speech);
        // Nobody says it of a minute that was fine once.
        for gains in [[4.0; 59], [3.9; 59], [-4.0; 59]] {
            let all = views(&mut ride, speech, &gains);
            assert!(all.iter().all(|view| view.off_db.is_none()));
            ride.view(speech, 0.0);
        }
        let last = |views: &[HallView]| views.last().unwrap().off_db;
        for (gains, off) in [
            (&[-4.6; 60][..], Some(-5)),
            // The one that turns the fader sees what is still missing.
            (&[-3.4, -3.0], Some(-3)),
            (&[-2.9], None),
            (&[-3.4; 60], None),
            (&[9.4; 59], None),
            (&[9.4], Some(9)),
        ] {
            assert_eq!(last(&views(&mut ride, speech, gains)), off, "{gains:?}");
        }
        assert_eq!(ride.view(speech, 9.0).kind, Some(HallKind::Speech));
    }

    #[test]
    fn a_short_pause_does_not_end_it_and_another_sound_begins_anew() {
        let mut ride = ride();
        assert_eq!(ride.view(None, 9.0), HallView::default());
        let far = |ride: &mut Ride, kind| views(ride, Some(kind), &[9.0; 60])[59];
        let speech = HallView {
            kind: Some(HallKind::Speech),
            off_db: Some(9),
        };
        assert_eq!(far(&mut ride, Kind::Speech), speech);
        for _ in 0..2 {
            // As long as a pause may be.
            let pause = views(&mut ride, None, &[9.0; 30]);
            assert!(pause.iter().all(|view| *view == speech));
            assert_eq!(ride.view(Some(Kind::Speech), 9.0), speech);
        }
        let music = ride.view(Some(Kind::Music), 9.0);
        assert_eq!((music.kind, music.off_db), (Some(HallKind::Music), None));
        assert_eq!(far(&mut ride, Kind::Music).off_db, Some(9));
        let pause = views(&mut ride, None, &[9.0; 31]);
        assert_eq!(pause[30], HallView::default());
        // Not even the same one goes on where it was.
        assert_eq!(ride.view(Some(Kind::Music), 9.0).off_db, None);
    }
}
