//! Knows what an engineer at the stream's fader would do who knows what goes on
//! in the hall ([`hall`](crate::hall)): somebody speaks, the band plays.
//!
//! Speech that comes through one group is led by [`Hold`]. Everything else is
//! only told: when the stream is far off for long, every page says so.

use std::sync::Arc;
use std::time::{Duration, Instant};

use astack_core::SettingError;
use astack_rider::{Kind, Range, Rider, RiderSettings};
use sx_proto::{Command, HallKind, HallView, SILENCE_DB};
use tokio::sync::watch;
use tokio::time::{MissedTickBehavior, interval};

use crate::engine::{Engine, Group};
use crate::hall::{Hall, Turn};
use crate::helpers::hold::{Hold, Lately, Voice};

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
/// It is alone in the stream, or nearly, when it is no more than so many LU
/// under it.
const ALONE_LU: f64 = 1.0;
/// Softer than this nobody speaks and nothing plays, in LUFS, as fohmixer's hub
/// has it.
const QUIET: f64 = -45.0;
/// Softer than this, in LUFS, it is nobody at a microphone of the group: one of
/// them is open and hears the hall.
const SPILL: f64 = -40.0;
/// An engine that says nothing for so many seconds was not only started anew:
/// what it was told is forgotten.
const GONE: u32 = 60;
/// After so many seconds in which nothing goes on another event begins, and HOLD
/// is on.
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
    /// Whether somebody at another microphone has begun to speak.
    is_another: bool,
    /// How loud the stream is, in LUFS, and the words in it, without the pauses
    /// between them: speech belongs where those are.
    loud: f64,
    words: f64,
    /// Nothing when the site names no group, or no engine says it that can lead
    /// it.
    group: Option<Group>,
}

impl Heard {
    /// How loud what goes on is. What is compared with something else goes by
    /// [`Heard::loud`], of the stream as of the group.
    fn of_it(&self) -> f64 {
        match self.kind {
            Some(Kind::Speech) => self.words,
            Some(Kind::Music) | None => self.loud,
        }
    }
}

/// What it knows now, and what is done.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Would {
    pub kind: Option<Kind>,
    /// How loud what goes on is, in LUFS, and what it lacks, in dB.
    pub loud: f64,
    pub gain_db: f64,
    /// What comes through the group.
    pub voice: Option<Voice>,
    /// What HOLD gives the group; nothing where there is none.
    pub lead_db: Option<f64>,
    /// What a page is told of it.
    pub view: HallView,
    /// An event is over since HOLD was switched off.
    is_over: bool,
}

/// Goes along with the stream.
pub struct Ride {
    settings: RiderSettings,
    /// The submaster of those who speak.
    speech: Option<String>,
    /// From when on the engine says what it gives the group.
    hold: Option<Hold>,
    /// For so many seconds no engine said it.
    gone: u32,
    /// For so many seconds nothing went on since HOLD was switched off.
    idle: u32,
    was_off: bool,
    /// For the whole stream as it is heard. It is only told.
    rider: Rider,
    /// How loud what goes on was, and what that lacks, in dB: the rider remembers
    /// for longer what somebody at a fader has mended.
    louds: Lately,
    lacks_db: f64,
    /// And what of that HOLD will not do.
    missing_db: f64,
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
            gone: 0,
            idle: 0,
            was_off: true,
            // What is told has no mood.
            rider: Rider::new(&RiderSettings {
                mood: 0.0,
                ..*settings
            })?,
            louds: Lately::default(),
            lacks_db: 0.0,
            missing_db: 0.0,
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

    /// Whether an event is over since HOLD was switched off.
    fn is_over(&mut self, heard: &Heard) -> bool {
        let is_off = heard.group.map(|group| group.by_hand);
        let is_new = is_off == Some(true) && !self.was_off;
        self.was_off = is_off.unwrap_or(self.was_off);
        if heard.kind.is_some() || is_new {
            self.idle = 0;
        } else if heard.is_known || heard.loud < QUIET {
            self.idle = self.idle.saturating_add(1);
        }
        is_off == Some(true) && self.idle >= OVER
    }

    /// What HOLD gives the group. Without word from the engine it stays where it
    /// is, there and here.
    fn hold(&mut self, voice: Option<Voice>, heard: &Heard) -> Option<f64> {
        let (Some(voice), Some(group)) = (voice, heard.group) else {
            self.gone = self.gone.saturating_add(1);
            if self.gone >= GONE {
                self.hold = None;
            }
            return None;
        };
        self.gone = 0;
        if self.hold.is_none() {
            // The engine may be led already: this server is a new one then.
            self.hold = Hold::new(&self.settings, group.lead_db).ok();
        }
        let hold = self.hold.as_mut()?;
        if heard.is_another {
            hold.begin();
        }
        Some(hold.second(voice, !group.by_hand))
    }

    /// So many dB louder what is heard should be, or softer. In a pause that stays
    /// as it was.
    fn lacks(&mut self, heard: &Heard) -> f64 {
        let loud = heard.of_it();
        let gain_db = self.rider.second(heard.kind, loud);
        let Some(kind) = heard.kind else {
            return self.lacks_db;
        };
        self.louds.push(loud);
        let lately = self.louds.loud().unwrap_or(loud);
        let Range { from_lufs, to_lufs } = match kind {
            // Together they are as loud as music may be.
            Kind::Speech if is_over_a_band(heard) => Range {
                to_lufs: self.settings.music.to_lufs,
                ..self.settings.speech
            },
            Kind::Speech => self.settings.speech,
            Kind::Music => self.settings.music,
        };
        self.lacks_db = gain_db.clamp((to_lufs - lately).min(0.0), (from_lufs - lately).max(0.0));
        self.lacks_db
    }

    /// What somebody at a fader has to do, of what is lacking, in dB. In a pause
    /// that stays as it was.
    fn missing(&mut self, heard: &Heard, voice: Option<Voice>) -> f64 {
        if heard.kind.is_some() {
            let is_held = heard.group.is_some_and(|group| !group.by_hand);
            let speaks = matches!(voice, Some(Voice::Speaks(_)));
            let hold = self.hold.as_ref().filter(|_| is_held && speaks);
            let still = hold.map_or(0.0, Hold::still_db);
            let lacks = self.lacks_db;
            self.missing_db = (lacks - still).clamp(lacks.min(0.0), lacks.max(0.0));
        }
        self.missing_db
    }

    /// Once a second. What it does, and whether that is to be written down.
    fn second(&mut self, heard: Heard) -> (Would, bool) {
        let Heard { kind, group, .. } = heard;
        let voice = group.map(|group| voice(&heard, &group));
        let gain_db = self.lacks(&heard);
        let lead_db = self.hold(voice, &heard);
        let missing_db = self.missing(&heard, voice);
        let would = Would {
            kind,
            loud: heard.of_it(),
            gain_db,
            voice,
            lead_db,
            view: self.view(kind, missing_db),
            is_over: self.is_over(&heard),
        };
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

fn voice(heard: &Heard, group: &Group) -> Voice {
    let (Some(loud), Some(words)) = (group.loud, group.words) else {
        return Voice::Nobody;
    };
    if !group.is_open {
        return Voice::Other(loud);
    }
    let raw = loud - group.lead_db;
    if !heard.is_known {
        // Where nothing is heard it needs nobody to say so.
        return if raw >= QUIET {
            Voice::Unknown(loud)
        } else {
            Voice::Nobody
        };
    }
    let is_here = loud + group.fader_db >= heard.loud - SHARE_LU;
    if heard.kind == Some(Kind::Speech) && is_here && raw >= SPILL {
        Voice::Speaks(words)
    } else {
        Voice::Other(loud)
    }
}

/// Whether somebody speaks while more than the group is heard.
fn is_over_a_band(heard: &Heard) -> bool {
    let is_part = |group: Group| {
        let loud = group.loud.map(|loud| loud + group.fader_db);
        !group.is_open || loud.is_none_or(|loud| loud < heard.loud - ALONE_LU)
    };
    heard.kind == Some(Kind::Speech) && heard.group.is_some_and(is_part)
}

/// What is heard at `now`; `speech` is the submaster of those who speak.
fn hear(
    engine: &Engine,
    hall: &Hall,
    turn: &mut Turn,
    speech: Option<&str>,
    now: Instant,
) -> Heard {
    let [loud, words] = engine.stream_loud(now).unwrap_or([SILENCE_DB; 2]);
    Heard {
        kind: hall.kind(now),
        is_known: hall.at(now).is_some(),
        is_another: turn.second(&hall.microphones(now)),
        loud: loud.into(),
        words: words.into(),
        group: speech.and_then(|id| engine.group(id, now)),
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
    let mut turn = Turn::default();
    let mut second = interval(Duration::from_secs(1));
    second.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        second.tick().await;
        let speech = ride.speech.clone();
        let heard = hear(
            &engine,
            &hall.borrow(),
            &mut turn,
            speech.as_deref(),
            Instant::now(),
        );
        let (now, is_told) = ride.second(heard);
        engine.end_leads(speech.as_deref());
        if let (Some(id), Some(db)) = (&speech, now.lead_db) {
            engine.tell_lead(id, db);
            if now.is_over {
                let command = Command::Hold {
                    submaster: id.clone(),
                    on: true,
                };
                let by = "HOLD, an hour after the last event";
                if let Err(error) = engine.ask(by, command).await {
                    tracing::warn!(error, "HOLD stays off");
                }
            }
        }
        if is_told {
            let Would {
                kind,
                loud,
                gain_db,
                voice,
                lead_db,
                ..
            } = now;
            let is_held = heard.group.map(|group| !group.by_hand);
            tracing::info!(
                ?kind,
                loud,
                gain_db,
                ?voice,
                lead_db,
                is_held,
                "what a rider wants"
            );
        }
        if now.view.off_db.is_some() != off.is_some() {
            off = now.view.off_db;
            match off {
                Some(off_db) => {
                    tracing::warn!(kind = ?now.kind, off_db, "the stream is far off for long")
                }
                None => tracing::info!("the stream is not far off any more"),
            }
        }
        engine.tell_hall(now.view);
        would.send_replace(now);
    }
}

#[cfg(test)]
mod tests {
    use fohmixer_proto::happening::{Happening, HappeningKind, HappeningSource};
    use sx_proto::{
        Desk, EngineView, FADER_MIN_DB, LEAD_DB, Loud, SoundValues, State, StreamValues,
        SubmasterState, SubmasterView, Values,
    };
    use tokio::sync::mpsc;
    use tokio::time::timeout;

    use super::*;
    use crate::engine::Word;
    use crate::helpers::hold::LATELY;

    /// Without a group, as the rider judges what is not led.
    fn ride() -> Ride {
        Ride::new(&usual(), None).unwrap()
    }

    /// A stream with a group that is led, second by second.
    struct Stream {
        ride: Ride,
        /// What the engine gave in the last seconds.
        gave: Vec<f64>,
        /// Of the group.
        fader_db: f64,
        by_hand: bool,
        is_known: bool,
        /// In the next second somebody at another microphone begins.
        is_another: bool,
        /// How loud everything beside the group is.
        others: f64,
        /// So many LU the pauses between the words take from the loudness of
        /// three seconds.
        pauses: f64,
        /// Whether the engine says how it is.
        is_there: bool,
    }

    impl Stream {
        /// The engine leads by `lead_db` already.
        fn new(lead_db: f64) -> Self {
            Self {
                ride: Ride::new(&usual(), Some("hands".into())).unwrap(),
                gave: vec![lead_db; 4],
                fader_db: 0.0,
                by_hand: false,
                is_known: true,
                is_another: false,
                others: -60.0,
                pauses: 0.0,
                is_there: true,
            }
        }

        /// For so many seconds the group brings words of `raw` LUFS.
        fn run(&mut self, seconds: usize, kind: Option<Kind>, raw: f64) -> Vec<Would> {
            let mut all = Vec::new();
            for _ in 0..seconds {
                let lead = |back: usize| self.gave[self.gave.len() - back];
                let words = raw + (lead(1) + lead(2) + lead(3)) / 3.0;
                let loud = words - self.pauses;
                let power = |db: f64| 10_f64.powf(db / 10.0);
                let group = Group {
                    is_open: true,
                    loud: Some(loud),
                    words: Some(words),
                    fader_db: self.fader_db,
                    lead_db: lead(1),
                    by_hand: self.by_hand,
                };
                let whole = |group: f64| {
                    let all = power(group + self.fader_db) + power(self.others);
                    10.0 * all.log10()
                };
                let (would, _) = self.ride.second(Heard {
                    kind: kind.filter(|_| self.is_known),
                    is_known: self.is_known,
                    is_another: std::mem::take(&mut self.is_another),
                    loud: whole(loud),
                    words: whole(words),
                    group: self.is_there.then_some(group),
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

    /// A microphone that is heard.
    fn at(label: &str) -> HappeningSource {
        HappeningSource {
            instance: "pa".into(),
            label: label.into(),
            open: Some(true),
            sounds: true,
        }
    }

    const SPEECH: Option<Kind> = Some(Kind::Speech);
    const MUSIC: Option<Kind> = Some(Kind::Music);

    fn near(is: f64, wanted: f64) {
        assert!((is - wanted).abs() < 0.05, "{is} is not {wanted}");
    }

    fn is_said(all: &[Would]) -> bool {
        all.iter().any(|it| it.view.off_db.is_some())
    }

    #[test]
    fn what_is_led_is_not_asked_for() {
        let mut stream = Stream::new(0.0);
        // Two of 27.12.2026, and one who is too loud.
        for (raw, there) in [(-29.7, -19.5), (-24.4, -18.5), (-13.0, -18.5)] {
            let all = stream.run(300, SPEECH, raw);
            near(all[299].loud, there);
            assert!(!is_said(&all), "{raw}");
            // A song leaves the group alone.
            let last = stream.lead();
            stream.others = -14.0;
            stream.run(240, MUSIC, -50.0);
            stream.others = -60.0;
            stream.run(100, None, -60.0);
            assert_eq!(stream.lead(), last);
        }
    }

    /// One with long pauses ends as loud as one who makes none.
    #[test]
    fn speech_is_as_loud_as_its_words() {
        for pauses in [0.0, 0.5, 3.0, 5.0] {
            let mut stream = Stream::new(0.0);
            stream.pauses = pauses;
            for (raw, there) in [(-29.0, -19.5), (-15.0, -18.5)] {
                let all = stream.run(300, SPEECH, raw);
                near(all[299].loud, there);
                near(stream.lead(), there - raw);
                // What is told of the whole stream goes by the words too.
                near(all[299].gain_db, 0.0);
                assert!(!is_said(&all), "{pauses}");
            }
        }
    }

    /// A song has no pauses that should not count.
    #[test]
    fn music_is_as_loud_as_three_seconds_of_it() {
        let mut ride = ride();
        for kind in [MUSIC, None] {
            let heard = Heard {
                kind,
                loud: -17.0,
                words: -14.0,
                ..Heard::default()
            };
            let all: Vec<_> = (0..100).map(|_| ride.second(heard).0).collect();
            near(all[99].loud, -17.0);
            near(all[99].gain_db, 2.0);
        }
    }

    /// HOLD goes there over minutes, as it may be the same speaker in a prayer.
    #[test]
    fn what_hold_is_still_doing_is_not_asked_for() {
        for soft in [-27.0, -31.0] {
            let mut stream = Stream::new(0.0);
            stream.run(300, SPEECH, -19.0);
            let all = stream.run(400, SPEECH, soft);
            assert!(!is_said(&all), "{soft}");
            near(all[399].loud, -19.5);
        }
        // What the group's fader takes away stays the operator's all the time.
        let mut stream = Stream::new(0.0);
        stream.run(300, SPEECH, -19.0);
        stream.fader_db = -7.0;
        let all = stream.run(400, SPEECH, -27.0);
        assert!(all[120..].iter().all(|it| it.view.off_db >= Some(6)));
    }

    #[test]
    fn what_is_missing_beyond_its_end_is_said() {
        let mut stream = Stream::new(0.0);
        let all = stream.run(200, SPEECH, -37.0);
        assert_eq!(stream.lead(), LEAD_DB);
        assert_eq!(all[199].view.off_db, Some(5));
        assert!(!is_said(&all[..60]));
        // And while it is off.
        for (raw, off_db) in [(-26.0, 6), (-13.0, -5)] {
            let mut stream = Stream::new(0.0);
            stream.by_hand = true;
            let all = stream.run(200, SPEECH, raw);
            assert_eq!((stream.lead(), all[199].view.off_db), (0.0, Some(off_db)));
        }
    }

    #[test]
    fn a_band_under_somebody_who_speaks_does_not_count() {
        for (raw, band) in [(-19.0, -18.0), (-19.0, -15.0), (-19.0, -13.5)] {
            let mut stream = Stream::new(0.0);
            stream.others = band;
            let all = stream.run(200, SPEECH, raw);
            near(stream.lead(), 0.0);
            assert!(!is_said(&all), "{raw} over {band}");
        }
        // Somebody softer comes to where speech belongs, no further.
        let mut stream = Stream::new(0.0);
        stream.others = -20.0;
        stream.run(200, SPEECH, -24.0);
        near(stream.lead(), 4.5);
        // What is louder than music may be is said all the same.
        stream.others = -7.0;
        assert_eq!(stream.run(200, SPEECH, -19.0)[199].view.off_db, Some(-6));
    }

    #[test]
    fn the_fader_of_the_group_is_the_operators() {
        let mut stream = Stream::new(0.0);
        stream.run(100, SPEECH, -24.0);
        near(stream.lead(), 4.5);
        stream.fader_db = -6.5;
        let all = stream.run(300, SPEECH, -24.0);
        near(stream.lead(), 4.5);
        near(all[299].loud, -26.0);
        assert_eq!(all[299].view.off_db, Some(6));
    }

    /// A minute later nobody asks for it any more.
    #[test]
    fn whoever_does_what_is_asked_is_not_asked_again() {
        for (by_hand, fader_db, raw) in [(true, -6.0, -20.0), (false, -7.0, -25.0)] {
            let mut stream = Stream::new(0.0);
            stream.by_hand = by_hand;
            stream.fader_db = fader_db;
            assert!(is_said(&stream.run(300, SPEECH, raw)));
            stream.fader_db = 0.0;
            let all = stream.run(300, SPEECH, raw);
            assert!(!is_said(&all[LATELY..]), "{:?}", all[LATELY].view);
        }
        // Somebody loud after somebody who was too soft for all that HOLD can.
        let mut stream = Stream::new(0.0);
        stream.run(300, SPEECH, -37.0);
        assert!(!is_said(&stream.run(300, SPEECH, -19.0)[LATELY..]));
        // And of the song after somebody soft nothing is said that is not its own.
        let mut stream = Stream::new(0.0);
        stream.run(300, SPEECH, -29.0);
        stream.others = -17.0;
        assert!(!is_said(&stream.run(300, MUSIC, -50.0)));
        near(stream.run(1, None, -60.0)[0].gain_db, 2.0);
    }

    #[test]
    fn once_the_hub_is_gone_silence_ends_an_event_too() {
        let mut stream = Stream::new(0.0);
        stream.run(120, SPEECH, -29.0);
        near(stream.lead(), 9.5);
        // Somebody may still speak.
        stream.is_known = false;
        stream.run(700, None, -29.0);
        near(stream.lead(), 9.5);
        stream.run(700, None, -60.0);
        assert_eq!(stream.lead(), 0.0);
        stream.by_hand = true;
        assert!(stream.run(OVER as usize + 1, None, -60.0)[OVER as usize].is_over);
    }

    #[test]
    fn somebody_at_another_microphone_is_another_one_without_a_pause() {
        for (is_another, soon) in [(true, true), (false, false)] {
            let mut stream = Stream::new(0.0);
            stream.run(300, SPEECH, -19.0);
            stream.is_another = is_another;
            let all = stream.run(400, SPEECH, -29.0);
            assert_eq!(all[25].loud > -20.0, soon, "{}", all[25].loud);
            assert!(!is_said(&all));
            near(stream.lead(), 9.5);
        }
    }

    /// A sermon with an interpreter, each at a microphone.
    #[test]
    fn two_who_speak_in_turn_do_not_make_it_swing() {
        for (each, one, other) in [(15, -29.0, -19.0), (10, -24.0, -19.0), (25, -19.0, -25.0)] {
            let mut stream = Stream::new(0.0);
            let mut turn = Turn::default();
            let mut leads = Vec::new();
            for second in 0..1_200 {
                let is_one = second / each % 2 == 0;
                stream.is_another = turn.second(&[&at(if is_one { "A" } else { "B" })]);
                stream.run(1, SPEECH, if is_one { one } else { other });
                leads.push(stream.lead());
            }
            let late = &leads[300..];
            let most = late.iter().copied().fold(f64::MIN, f64::max);
            let least = late.iter().copied().fold(f64::MAX, f64::min);
            assert!(most - least < 3.0, "{each} s: {least} to {most}");
        }
    }

    /// Somebody asks and somebody else answers for long.
    #[test]
    fn every_answer_in_an_interview_is_as_loud_as_speech_is() {
        let mut stream = Stream::new(0.0);
        let mut turn = Turn::default();
        let mut soft = 0;
        for second in 0..1_200 {
            let is_host = second % 200 < 20;
            stream.is_another = turn.second(&[&at(if is_host { "A" } else { "B" })]);
            let all = stream.run(1, SPEECH, if is_host { -19.0 } else { -29.0 });
            soft += u32::from(all[0].loud < -21.0);
        }
        assert!(soft < 120, "{soft} s");
    }

    /// After an event nobody knows what goes on any more.
    #[test]
    fn what_was_given_long_ago_does_not_come_back_without_the_hub() {
        for loud in [-19.0, -44.0] {
            let mut stream = Stream::new(0.0);
            stream.run(120, SPEECH, -29.0);
            stream.run(700, None, -60.0);
            assert_eq!(stream.lead(), 0.0);
            stream.is_known = false;
            stream.run(60, None, loud);
            near(stream.lead(), 0.0);
        }
    }

    #[test]
    fn without_the_hub_pieces_of_silence_are_no_end() {
        let mut stream = Stream::new(0.0);
        stream.run(120, SPEECH, -29.0);
        stream.is_known = false;
        for _ in 0..10 {
            stream.run(100, None, -60.0);
            stream.run(5, None, -29.0);
        }
        near(stream.lead(), 9.5);
    }

    #[test]
    fn without_the_hub_nobody_stays_far_too_loud() {
        let mut stream = Stream::new(0.0);
        stream.run(120, SPEECH, -29.0);
        stream.is_known = false;
        let all = stream.run(60, None, -19.0);
        assert!(all[25].loud < -18.0, "{}", all[25].loud);
        // It takes away what it gave, and no more.
        stream.run(100, None, -10.0);
        assert_eq!(stream.lead(), 0.0);
        // Nor does it make anybody louder of whom nothing is known.
        stream.run(100, None, -30.0);
        assert_eq!(stream.lead(), 0.0);
    }

    #[test]
    fn what_is_heard_is_judged_without_what_is_added() {
        // The noise of a microphone that was left open is silence.
        let mut stream = Stream::new(0.0);
        stream.run(120, SPEECH, -32.0);
        assert_eq!(stream.lead(), LEAD_DB);
        stream.is_known = false;
        stream.run(700, None, -56.0);
        assert_eq!(stream.lead(), 0.0);
        // Somebody speaks who does not come here; an open microphone hears that.
        stream.is_known = true;
        stream.run(100, SPEECH, -44.0);
        assert_eq!(stream.lead(), 0.0);
    }

    #[test]
    fn what_does_not_come_through_the_group_does_not_move_it() {
        let mut stream = Stream::new(2.0);
        // Somebody speaks at the band's microphone; the group hears it a little.
        stream.others = -26.0;
        let all = stream.run(100, SPEECH, -35.0);
        assert_eq!(stream.lead(), 2.0);
        assert!(all[99].view.off_db.is_some());
        assert_eq!(all[99].voice, Some(Voice::Other(-33.0)));
    }

    #[test]
    fn who_speaks_through_the_group() {
        let heard = Heard {
            kind: SPEECH,
            is_known: true,
            is_another: false,
            loud: -26.0,
            words: -20.0,
            group: None,
        };
        // Its words are 2 LU louder than it is with their pauses.
        let group = |loud, fader_db| Group {
            is_open: true,
            loud: Some(loud),
            words: Some(loud + 2.0),
            fader_db,
            ..Group::default()
        };
        // By 7 dB, that is.
        let led = |loud| Group {
            lead_db: 7.0,
            ..group(loud, 0.0)
        };
        let soft = Heard {
            loud: -42.0,
            ..heard
        };
        let unknown = Heard {
            kind: None,
            is_known: false,
            ..heard
        };
        let edge = -26.0 - SHARE_LU;
        for (heard, group, is) in [
            (heard, group(edge, 0.0), Voice::Speaks(edge + 2.0)),
            (heard, group(edge - 0.1, 0.0), Voice::Other(edge - 0.1)),
            (heard, group(edge - 5.0, 5.0), Voice::Speaks(edge - 3.0)),
            (heard, group(edge + 4.9, -5.0), Voice::Other(edge + 4.9)),
            (heard, Group::default(), Voice::Nobody),
            (soft, group(SPILL, 0.0), Voice::Speaks(SPILL + 2.0)),
            (soft, group(SPILL - 0.1, 0.0), Voice::Other(SPILL - 0.1)),
            (soft, led(SPILL + 7.0), Voice::Speaks(SPILL + 9.0)),
            (soft, led(SPILL + 6.9), Voice::Other(SPILL + 6.9)),
            (unknown, led(QUIET + 7.0), Voice::Unknown(QUIET + 7.0)),
            (unknown, led(QUIET + 6.9), Voice::Nobody),
            (
                Heard {
                    kind: MUSIC,
                    ..heard
                },
                group(-26.0, 0.0),
                Voice::Other(-26.0),
            ),
        ] {
            assert_eq!(voice(&heard, &group), is, "{heard:?} {group:?}");
        }
    }

    #[test]
    fn it_is_on_again_for_the_next_event() {
        let over = |all: &[Would]| all.iter().filter(|it| it.is_over).count();
        let hour = OVER as usize;
        let mut stream = Stream::new(0.0);
        // Where it is on there is nothing to be switched.
        assert_eq!(over(&stream.run(hour + 100, None, -60.0)), 0);
        // Whoever switches it off then has the whole hour, and a song or a word
        // goes on with the event.
        stream.by_hand = true;
        assert_eq!(over(&stream.run(hour - 1, None, -60.0)), 0);
        for kind in [MUSIC, SPEECH] {
            assert_eq!(over(&stream.run(hour, kind, -20.0)), 0);
            assert_eq!(over(&stream.run(hour - 1, None, -60.0)), 0);
        }
        // Of what is not known it does not know that it is over.
        stream.is_known = false;
        assert_eq!(over(&stream.run(100, None, QUIET + 0.1)), 0);
        stream.is_known = true;
        assert_eq!(over(&stream.run(1, None, -60.0)), 1);
        // The mixer is switched off after an event, and on for the next one.
        assert_eq!(over(&stream.run(1, SPEECH, -20.0)), 0);
        stream.is_there = false;
        assert_eq!(over(&stream.run(hour, None, -60.0)), 0);
        stream.is_there = true;
        assert_eq!(over(&stream.run(1, None, -60.0)), 1);
    }

    #[test]
    fn an_engine_that_starts_anew_is_told_and_one_after_a_break_is_not() {
        for (seconds, lead) in [(GONE - 1, 9.5), (GONE, 0.0)] {
            let mut stream = Stream::new(0.0);
            stream.run(120, SPEECH, -29.0);
            near(stream.lead(), 9.5);
            stream.is_there = false;
            let all = stream.run(seconds as usize, None, -60.0);
            assert!(all.iter().all(|it| it.lead_db.is_none()));
            stream.is_there = true;
            stream.gave.push(0.0);
            stream.run(1, None, -60.0);
            near(stream.lead(), lead);
        }
    }

    /// An engine that leads two submasters already.
    fn engine(by_hand: bool, loud: Option<f32>) -> (Arc<Engine>, mpsc::Receiver<Word>) {
        let engine = Engine::new(Vec::new(), None);
        let of = |id: &str| SubmasterView {
            id: id.into(),
            ..SubmasterView::default()
        };
        let state = SubmasterState {
            fader_db: 0.0,
            muted: false,
            point_lufs: None,
            by_hand,
        };
        let ids = ["hands", "band"];
        let mut told = engine.told();
        told.server.engine = Some(EngineView {
            version: "0.26.0".into(),
            run: "1".into(),
        });
        told.desk = Some(Desk {
            submasters: ids.map(of).into(),
            ..Desk::default()
        });
        told.state = Some(State {
            submasters: ids.map(|id| (id.to_owned(), state.clone())).into(),
            ..State::default()
        });
        let sound = SoundValues {
            loud: Loud {
                short_term: loud,
                words: loud.map(|loud| loud + 1.5),
                ..Loud::default()
            },
            ..SoundValues::default()
        };
        let values = Values {
            submasters: vec![sound; 2],
            stream: StreamValues {
                sound,
                ..StreamValues::default()
            },
            leads_db: vec![4.0, 3.0],
            ..Values::default()
        };
        told.values = Some((Instant::now(), values));
        let asked = engine.stand_in(told);
        (engine, asked)
    }

    /// What the engine is told by a server that finds it so, at once.
    async fn told_at_once(mut ride: Ride, by_hand: bool) -> Vec<String> {
        let (engine, mut asked) = engine(by_hand, None);
        let (_hub, hall) = watch::channel(Hall::default());
        let (would, _) = watch::channel(Would::default());
        // Nothing goes on for an hour already.
        ride.idle = OVER;
        let task = tokio::spawn(along(engine, hall, ride, would));
        let mut all = Vec::new();
        let short = Duration::from_millis(500);
        while let Ok(Some(word)) = timeout(short, asked.recv()).await {
            all.push(match word {
                Word::Do(asked) => format!("{:?}", asked.command),
                Word::Alone(_) => "alone".into(),
                Word::Lead { submaster, db } => format!("{submaster} {db}"),
                Word::Service { strip, runs } => format!("{strip} {runs}"),
            });
        }
        task.abort();
        all
    }

    #[test]
    fn what_is_heard_comes_from_the_hall_and_from_the_engine() {
        let (engine, _asked) = engine(true, Some(-21.0));
        let mut turn = Turn::default();
        let mut hear = |hall: &Hall, speech| {
            let now = Instant::now();
            super::hear(&engine, hall, &mut turn, speech, now)
        };
        let says = |label: &str| {
            Hall::saying(Happening {
                kind: HappeningKind::Speech,
                speech: vec![at(label)],
                ..Happening::default()
            })
        };
        let group = Group {
            is_open: true,
            loud: Some(-21.0),
            words: Some(-19.5),
            fader_db: 0.0,
            lead_db: 4.0,
            by_hand: true,
        };
        let speaks = Heard {
            kind: SPEECH,
            is_known: true,
            is_another: false,
            loud: -21.0,
            words: -19.5,
            group: Some(group),
        };
        for (label, is_another) in [("A", [false; 3]), ("B", [false, false, true])] {
            for is_another in is_another {
                let heard = hear(&says(label), Some("hands"));
                assert_eq!(
                    heard,
                    Heard {
                        is_another,
                        ..speaks
                    }
                );
            }
        }
        let nobody_knows = Heard {
            kind: None,
            is_known: false,
            group: None,
            ..speaks
        };
        assert_eq!(hear(&Hall::default(), None), nobody_knows);
    }

    #[test]
    fn of_a_closed_group_nobody_is_heard_and_what_comes_to_it_is_known() {
        let (engine, _asked) = engine(false, Some(-21.0));
        let speaks = Hall::saying(Happening {
            kind: HappeningKind::Speech,
            ..Happening::default()
        });
        let of = |muted, fader_db| {
            let mut told = engine.told();
            let groups = &mut told.state.as_mut().unwrap().submasters;
            let hands = groups.get_mut("hands").unwrap();
            (hands.muted, hands.fader_db) = (muted, fader_db);
            drop(engine.stand_in(told));
            let mut turn = Turn::default();
            let heard = super::hear(&engine, &speaks, &mut turn, Some("hands"), Instant::now());
            // The stream is as soft as this fader makes the group.
            let heard = Heard {
                loud: heard.loud + fader_db,
                ..heard
            };
            (voice(&heard, &heard.group.unwrap()), is_over_a_band(&heard))
        };
        // It is all of the stream, and somebody speaks.
        let alone = (Voice::Speaks(-19.5), false);
        assert_eq!(
            (of(false, 0.0), of(false, FADER_MIN_DB + 0.1)),
            (alone, alone)
        );
        // What is in the stream comes from elsewhere.
        let closed = (Voice::Other(-21.0), true);
        assert_eq!((of(true, 0.0), of(false, FADER_MIN_DB)), (closed, closed));
    }

    #[tokio::test]
    async fn the_engine_is_told_what_is_led_and_that_hold_is_on_again() {
        let ride = |speech: Option<&str>| Ride::new(&usual(), speech.map(Into::into)).unwrap();
        // What another site file had led ends.
        let held = told_at_once(ride(Some("hands")), false).await;
        assert_eq!(held, ["band 2.7", "hands 4"]);
        let off = told_at_once(ride(Some("hands")), true).await;
        let on = r#"Hold { submaster: "hands", on: true }"#;
        assert_eq!(off, ["band 2.7", "hands 3.7", on]);
        let none = told_at_once(ride(None), true).await;
        assert_eq!(none, ["hands 3.7", "band 2.7"]);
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
