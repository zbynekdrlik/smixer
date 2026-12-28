//! The desk that a service is run from: its strips in the order in which
//! whoever runs it knows them, and what each of them says.

use fohmixer_proto::volume::{value2db, volume_of};
use sx_proto::{
    Desk, FADER_MAX_DB, FADER_MIN_DB, Fader, ServerView, State, StripView, SubmasterView, Values,
};
use wstack_look::{Scale, Setting, Unit};

use super::input::{FINE, number, tenth, told};
use super::master::{Times, from_above, line};
use super::words;

/// A fader, on the way it has in Live and on fohmixer's page.
pub const FADER: Setting = Setting::new(LAW, Unit::Db);
/// That way, also for a level beside it.
pub const LAW: Scale = Scale::own((FADER_MIN_DB, FADER_MAX_DB), volume_of, db_of);
/// What is written beside it.
pub const MARKS: &[f64] = &[6.0, 0.0, -6.0, -12.0, -18.0, -24.0, -30.0, -40.0, -60.0];
/// A muted sound that is louder than this, in LUFS, is one somebody may have
/// forgotten.
const CALLS_LUFS: f32 = -50.0;
/// Faders that are closer to each other, in dB, stand in the same place.
pub const SAME_DB: f64 = 0.05;
/// A fader that goes by itself does so many dB at once, and every so many
/// milliseconds: 1 dB a second, as a careful hand.
pub const STEP_DB: f64 = 0.25;
pub const STEP_MS: u64 = 250;
/// Less than so many dB is not worth a press.
const LEAST_DB: f64 = 1.0;
/// How far back the line of the stream goes, in seconds.
pub const SHOWN_S: f64 = 60.0;
/// What its picture shows, in LUFS.
const EDGES: (f64, f64) = (-32.0, -8.0);

fn db_of(volume: f64) -> f64 {
    value2db(volume).max(FADER_MIN_DB)
}

/// What a strip of the desk stands for, by its place in the engine's desk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    Strip(usize),
    Submaster(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Strip {
    pub of: Fader,
    pub sound: Sound,
    pub name: String,
}

/// The strips of a submaster.
#[derive(Clone, Debug, PartialEq)]
pub struct Bay {
    /// The submaster's place.
    pub nth: usize,
    pub strips: Vec<Strip>,
    /// The submaster's own fader, when it is none of those a service is run
    /// with. It is there to be seen when the whole group is muted or lowered.
    pub whole: Option<Strip>,
}

/// The desk: the faders `mix` in their order, by the submasters they belong to.
/// Without any it has every strip.
#[must_use]
pub fn bays(desk: &Desk, mix: &[Fader]) -> Vec<Bay> {
    let all: Vec<_>;
    let mix = if mix.is_empty() {
        all = desk
            .strips
            .iter()
            .map(|strip| Fader::Strip(strip.id.clone()))
            .collect();
        &all
    } else {
        mix
    };
    let all: Vec<_> = mix.iter().filter_map(|of| strip(desk, of)).collect();
    let bays = desk.submasters.iter().enumerate().map(|(nth, group)| {
        let strips = all.iter().filter(|(group, _)| *group == nth);
        let strips: Vec<_> = strips.map(|(_, strip)| strip.clone()).collect();
        let sound = Sound::Submaster(nth);
        let whole = strips.iter().all(|strip| strip.sound != sound);
        Bay {
            nth,
            strips,
            whole: whole.then(|| Strip {
                of: Fader::Submaster(group.id.clone()),
                sound,
                name: format!("ALL {}", group.name),
            }),
        }
    });
    bays.filter(|bay| !bay.strips.is_empty()).collect()
}

/// The strip of a fader, and the place of its submaster; nothing for one that
/// the engine does not have.
fn strip(desk: &Desk, of: &Fader) -> Option<(usize, Strip)> {
    let group = |id: &str| desk.submasters.iter().position(|group| group.id == id);
    let (nth, sound, name) = match of {
        Fader::Strip(id) => {
            let place = desk.strips.iter().position(|strip| strip.id == *id)?;
            let strip = &desk.strips[place];
            (group(&strip.submaster)?, Sound::Strip(place), &strip.name)
        }
        Fader::Submaster(id) => {
            let nth = group(id)?;
            (nth, Sound::Submaster(nth), &desk.submasters[nth].name)
        }
    };
    let strip = Strip {
        of: of.clone(),
        sound,
        name: name.clone(),
    };
    Some((nth, strip))
}

/// Where a fader stands, in dB, and whether it is muted.
#[must_use]
pub fn stands(state: &State, of: &Fader) -> (f64, bool) {
    known(state, of).unwrap_or((FADER_MIN_DB, true))
}

fn known(state: &State, of: &Fader) -> Option<(f64, bool)> {
    match of {
        Fader::Strip(id) => state.strips.get(id).map(|set| (set.fader_db, set.muted)),
        Fader::Submaster(id) => {
            let set = state.submasters.get(id);
            set.map(|set| (set.fader_db, set.muted))
        }
    }
}

/// Whether it is of no use now: muted, and its fader closed.
#[must_use]
pub fn is_away(state: &State, of: &Fader) -> bool {
    let (db, muted) = stands(state, of);
    muted && db <= FADER_MIN_DB
}

/// Whether a submaster lets everything through as it comes, as far as is known.
#[must_use]
pub fn is_plain(state: &State, of: &Fader) -> bool {
    known(state, of).is_none_or(|(db, muted)| !muted && db.abs() < SAME_DB)
}

/// The stream is far from its aim, and has been for long.
#[derive(Clone, Debug, PartialEq)]
pub struct Far {
    pub words: String,
    /// The group that is off, when somebody said which it is.
    pub group: Option<Fader>,
    /// What a press does about it.
    pub offer: Option<Ride>,
}

impl Far {
    /// Whether it is about this fader: as long as nobody said which group it is
    /// about that of each.
    #[must_use]
    pub fn asks_for(&self, of: &Fader) -> bool {
        self.group.as_ref().is_none_or(|group| group == of)
    }
}

/// The way of a group's fader that goes by itself.
#[derive(Clone, Debug, PartialEq)]
pub struct Ride {
    pub of: Fader,
    pub name: String,
    /// By so much, in dB, and where it is then.
    pub by: f64,
    pub to: f64,
}

impl Ride {
    /// By how much the stream lacks what it does, `off` dB, as far as the fader
    /// goes. Nothing when that is next to nothing, or nobody hears the group.
    fn new(group: &SubmasterView, state: &State, off: f64) -> Option<Self> {
        let of = Fader::Submaster(group.id.clone());
        let (db, muted) = known(state, &of)?;
        let to = (db + off).clamp(FADER_MIN_DB, FADER_MAX_DB);
        let is_heard = !muted && db > FADER_MIN_DB;
        (is_heard && (to - db).abs() >= LEAST_DB).then(|| Self {
            of,
            name: group.name.clone(),
            by: to - db,
            to,
        })
    }

    /// Where it goes next from `db`; nothing when it is there.
    #[must_use]
    pub fn next(&self, db: f64) -> Option<f64> {
        let left = self.to - db;
        (!is_same(self.to, db)).then(|| db + left.clamp(-STEP_DB, STEP_DB))
    }
}

/// Whether two faders stand in the same place.
#[must_use]
pub fn is_same(one: f64, other: f64) -> bool {
    (one - other).abs() < SAME_DB
}

#[must_use]
pub fn far_off(desk: &Desk, state: &State, server: &ServerView) -> Option<Far> {
    let hall = server.hall.as_ref()?;
    let (kind, off) = (hall.kind?, hall.off_db?);
    let group = hall.group.as_ref();
    let group = group.and_then(|id| desk.submasters.iter().find(|group| group.id == *id));
    let offer = group.and_then(|group| Ride::new(group, state, off.into()));
    let of = group.map(|group| Fader::Submaster(group.id.clone()));
    let is_at_end = of.as_ref().is_some_and(|of| {
        let (db, muted) = stands(state, of);
        off > 0 && !muted && db > FADER_MAX_DB - LEAST_DB
    });
    Some(Far {
        words: words::far_off(kind, off, is_at_end),
        group: of,
        offer,
    })
}

/// Whether a word of the name wants smaller letters to fit on a narrow strip.
#[must_use]
pub fn is_long(name: &str) -> bool {
    name.split(' ').any(|word| word.chars().count() > 8)
}

/// Whether nobody hears a strip, because it or its submaster is muted.
#[must_use]
pub fn is_silent(state: &State, strip: &StripView) -> bool {
    let group = state.submasters.get(&strip.submaster);
    let own = state.strips.get(&strip.id);
    own.is_none_or(|set| set.muted) || group.is_some_and(|set| set.muted)
}

/// A fader's place in words; closed it lets nothing through.
#[must_use]
pub fn fader_words(db: f64) -> String {
    if db <= FADER_MIN_DB {
        "\u{2212}\u{221e}".into()
    } else {
        number(db)
    }
}

/// What a strip's meter shows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shown {
    /// The higher side behind the fader, in dB; of a muted one what it would be.
    pub peak: f64,
    /// How loud it is before the fader, over three seconds, in LUFS.
    pub loud: Option<f64>,
    /// Whether it is muted and there is a sound.
    pub calls: bool,
}

#[must_use]
pub fn shown(values: &Values, sound: Sound, (db, muted): (f64, bool)) -> Shown {
    let sound = match sound {
        Sound::Strip(nth) => values.strips.get(nth).map(|strip| strip.sound),
        Sound::Submaster(nth) => values.submasters.get(nth).copied(),
    };
    let Some(sound) = sound else {
        return Shown {
            peak: FADER_MIN_DB,
            ..Shown::default()
        };
    };
    let higher = |[left, right]: [f32; 2]| f64::from(left.max(right));
    let peak = match sound.before.filter(|_| muted) {
        Some(before) => higher(before) + db,
        None => higher(sound.peak),
    };
    let loud = sound.loud.short_term;
    Shown {
        peak: peak.max(FADER_MIN_DB),
        loud: told(loud),
        calls: muted && loud.is_some_and(|loud| loud > CALLS_LUFS),
    }
}

/// How loud the stream was in the last minute.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Trail(Times<Option<f64>>);

impl Trail {
    /// At the time `at`, in seconds, it is so loud.
    pub fn add(&mut self, at: f64, loud: Option<f64>) {
        self.0.add(at, loud, SHOWN_S);
    }

    /// Its line for a picture of 100 by 100.
    #[must_use]
    pub fn line(&self) -> String {
        line(&self.0, SHOWN_S, |loud| loud.map(height))
    }
}

/// Where a loudness lies in that picture, in percent from above.
#[must_use]
pub fn height(lufs: f64) -> f64 {
    from_above(lufs, EDGES)
}

/// How the stream is against its aim, for whoever has a finger on a fader.
#[must_use]
pub fn hint(loud: Option<f64>, aim: f64) -> String {
    let Some(loud) = loud else {
        return "nič nehrá".into();
    };
    let off = tenth(loud - aim);
    if off.abs() <= FINE {
        "v cieli".into()
    } else {
        let side = if off.is_sign_negative() { "pod" } else { "nad" };
        format!("o {} {side} cieľom", number(off.abs()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sx_proto::{
        HallKind, HallView, Loud, SoundValues, StripState, StripValues, StripView, SubmasterState,
        SubmasterView,
    };

    fn desk() -> Desk {
        let strip = |id: &str, group: &str| StripView {
            id: id.into(),
            name: id.to_uppercase(),
            submaster: group.into(),
            ..StripView::default()
        };
        let group = |id: &str| SubmasterView {
            id: id.into(),
            name: id.to_uppercase(),
            ..SubmasterView::default()
        };
        Desk {
            submasters: vec![group("hands"), group("empty"), group("hall")],
            strips: vec![
                strip("sync", "hands"),
                strip("one", "hands"),
                strip("left", "hall"),
            ],
            ..Desk::default()
        }
    }

    fn names(bays: &[Bay]) -> Vec<(usize, Vec<&str>)> {
        let of = bays.iter().map(|bay| {
            let names = bay.strips.iter().map(|strip| &*strip.name);
            (bay.nth, names.collect())
        });
        of.collect()
    }

    #[test]
    fn the_desk_has_the_faders_of_the_service_in_their_order() {
        let desk = desk();
        assert_eq!(
            names(&bays(&desk, &[])),
            [(0, vec!["SYNC", "ONE"]), (2, vec!["LEFT"])]
        );
        let mix = [
            // The whole hall has one fader, and its microphones none.
            Fader::Submaster("hall".into()),
            Fader::Strip("one".into()),
            Fader::Strip("gone".into()),
            Fader::Strip("sync".into()),
        ];
        let bays = bays(&desk, &mix);
        assert_eq!(names(&bays), [(0, vec!["ONE", "SYNC"]), (2, vec!["HALL"])]);
        assert_eq!(bays[0].strips[0].sound, Sound::Strip(1));
        assert_eq!(bays[1].strips[0].sound, Sound::Submaster(2));
        assert_eq!(bays[1].strips[0].of, mix[0]);
        // The one of a whole group is there beside the others, but only once.
        let whole = bays[0].whole.as_ref().unwrap();
        assert_eq!(whole.of, Fader::Submaster("hands".into()));
        assert_eq!(
            (whole.sound, &*whole.name),
            (Sound::Submaster(0), "ALL HANDS")
        );
        assert_eq!(bays[1].whole, None);
    }

    #[test]
    fn a_fader_goes_the_way_it_has_in_live() {
        for (db, part) in [(6.0, 1.0), (0.0, 0.85), (-18.0, 0.4), (-90.0, 0.0)] {
            assert!((LAW.part(db) - part).abs() < 0.001, "{db}");
        }
        assert_eq!(FADER.at(0.0), FADER_MIN_DB);
        // What is written beside it goes from its top down.
        assert!(MARKS.is_sorted_by(|a, b| a > b), "{MARKS:?}");
        assert_eq!((MARKS[0], LAW.part(MARKS[0])), (6.0, 1.0));
        assert_eq!((FADER.at(0.85), FADER.at(1.0)), (0.0, 6.0));
        let words = [-90.0, -89.9, -6.25, 0.0, 3.0].map(fader_words);
        assert_eq!(
            words,
            [
                "\u{2212}\u{221e}",
                "\u{2212}89.9",
                "\u{2212}6.3",
                "0.0",
                "3.0"
            ]
        );
    }

    fn state(db: f64, muted: bool) -> State {
        let mut state = State::default();
        let strip = StripState {
            fader_db: db,
            pan: 0.0,
            muted,
            source: String::new(),
            sources: Default::default(),
            point_lufs: None,
            auto: false,
        };
        state.strips.insert("one".into(), strip);
        let hall = SubmasterState {
            fader_db: db,
            muted,
            point_lufs: None,
        };
        state.submasters.insert("hall".into(), hall);
        state
    }

    #[test]
    fn what_is_muted_and_closed_is_out_of_the_way() {
        for of in [Fader::Strip("one".into()), Fader::Submaster("hall".into())] {
            assert_eq!(stands(&state(-3.0, true), &of), (-3.0, true));
            assert!(is_away(&state(-90.0, true), &of));
            assert!(!is_away(&state(-89.0, true), &of));
            assert!(!is_away(&state(-90.0, false), &of));
        }
        // Nobody hears what the engine does not tell.
        assert!(is_away(&State::default(), &Fader::Strip("one".into())));
    }

    #[test]
    fn a_group_is_plain_when_it_lets_all_through() {
        let hall = Fader::Submaster("hall".into());
        for (db, muted, is_plain_then) in [
            (0.0, false, true),
            (-0.04, false, true),
            (0.05, false, false),
            (-3.0, false, false),
            (0.0, true, false),
        ] {
            assert_eq!(
                is_plain(&state(db, muted), &hall),
                is_plain_then,
                "{db} {muted}"
            );
        }
        // Before the state is there nobody is told that something is missing.
        assert!(is_plain(&State::default(), &hall));
    }

    /// The stream is off by so much, the band's or the hands' fader being at `db`.
    fn far(
        kind: Option<HallKind>,
        off_db: Option<i32>,
        group: Option<&str>,
        (db, muted): (f64, bool),
    ) -> Option<Far> {
        let desk = Desk {
            submasters: ["hands", "band"]
                .map(|id| SubmasterView {
                    id: id.into(),
                    name: id.to_uppercase(),
                    ..SubmasterView::default()
                })
                .into(),
            ..Desk::default()
        };
        let set = SubmasterState {
            fader_db: db,
            muted,
            point_lufs: None,
        };
        let state = State {
            submasters: [("hands".to_owned(), set)].into(),
            ..State::default()
        };
        let group = group.map(Into::into);
        let hall = Some(HallView {
            kind,
            off_db,
            group,
        });
        far_off(
            &desk,
            &state,
            &ServerView {
                hall,
                ..ServerView::default()
            },
        )
    }

    #[test]
    fn a_stream_far_from_its_aim_is_told_with_what_mends_it() {
        let of = |kind, off_db| far(kind, off_db, None, (0.0, false));
        let (speech, music) = (Some(HallKind::Speech), Some(HallKind::Music));
        let said = of(speech, Some(9)).unwrap().words;
        assert!(said.starts_with("Reč ") && said.contains("tichá"), "{said}");
        assert!(
            said.ends_with("pridaj asi 9 dB celej skupine mikrofónov, nie jednému z nich."),
            "{said}"
        );
        let said = of(music, Some(-5)).unwrap().words;
        assert!(
            said.starts_with("Hudba ") && said.contains("hlasná"),
            "{said}"
        );
        assert!(said.ends_with("uber asi 5 dB kapele."), "{said}");
        for nothing in [of(speech, None), of(None, Some(9)), of(None, None)] {
            assert_eq!(nothing, None);
        }
        let nobody = far_off(&Desk::default(), &State::default(), &ServerView::default());
        assert_eq!(nobody, None);
    }

    #[test]
    fn the_group_that_is_off_is_offered_its_fader_as_far_as_that_goes() {
        let speech = Some(HallKind::Speech);
        let hands = Fader::Submaster("hands".into());
        let offer = |off, at| far(speech, Some(off), Some("hands"), at).unwrap();
        for (off, db, to, key) in [
            (9, 0.0, 6.0, "RAISE HANDS BY 6 DB"),
            (4, -1.5, 2.5, "RAISE HANDS BY 4 DB"),
            (-5, 2.0, -3.0, "LOWER HANDS BY 5 DB"),
            (3, 5.0, 6.0, "RAISE HANDS BY 1 DB"),
            (-5, -88.0, -90.0, "LOWER HANDS BY 2 DB"),
        ] {
            let far = offer(off, (db, false));
            let ride = far.offer.unwrap();
            assert_eq!((&ride.of, ride.to, ride.by), (&hands, to, to - db));
            assert_eq!(words::offer(&ride), key);
            assert!(!far.words.contains("na konci"), "{}", far.words);
        }
        // At its end, muted or closed there is nothing to offer.
        for (off, at, is_at_end) in [
            (9, (6.0, false), true),
            (9, (5.1, false), true),
            (9, (6.0, true), false),
            (9, (FADER_MIN_DB, false), false),
        ] {
            let far = offer(off, at);
            assert_eq!(far.offer, None, "{at:?}");
            assert_eq!(far.words.contains("na konci"), is_at_end, "{at:?}");
        }
        assert!(!offer(-5, (6.0, false)).words.contains("na konci"));
        // An engine that does not have it, or has not said where it stands.
        for group in ["choir", "band"] {
            let far = far(speech, Some(9), Some(group), (0.0, false)).unwrap();
            assert_eq!(far.offer, None);
        }
    }

    #[test]
    fn the_fader_that_is_asked_for_is_that_of_the_group_or_of_each() {
        let speech = Some(HallKind::Speech);
        let [hands, band] = ["hands", "band"].map(|id| Fader::Submaster(id.into()));
        let one = far(speech, Some(9), Some("hands"), (0.0, false)).unwrap();
        assert!(one.asks_for(&hands) && !one.asks_for(&band));
        let any = far(speech, Some(9), None, (0.0, false)).unwrap();
        assert!(any.asks_for(&hands) && any.asks_for(&band));
    }

    #[test]
    fn a_fader_that_goes_by_itself_arrives() {
        for (by, steps) in [(6.0, 24), (-5.1, 21), (1.0, 4)] {
            let ride = Ride {
                of: Fader::Submaster("hands".into()),
                name: String::new(),
                by,
                to: by,
            };
            let way: Vec<_> = std::iter::successors(ride.next(0.0), |db| ride.next(*db)).collect();
            assert_eq!(way.len(), steps, "{way:?}");
            assert!(way.windows(2).all(|two| (two[1] - two[0]).abs() <= STEP_DB));
            assert!((way[steps - 1] - by).abs() < 1e-9);
        }
    }

    #[test]
    fn a_name_is_long_by_its_longest_word() {
        for (name, is) in [
            ("BAND", false),
            ("ALL HAND MICS", false),
            ("NEARLY12", false),
        ] {
            assert_eq!(is_long(name), is, "{name}");
        }
        assert!(is_long("MODERATOR"));
        assert!(is_long("ALL MODERATOR"));
    }

    #[test]
    fn a_strip_is_silent_by_itself_or_with_its_group() {
        let strip = |id: &str, group: &str| StripView {
            id: id.into(),
            submaster: group.into(),
            ..StripView::default()
        };
        let (open, muted) = (state(0.0, false), state(0.0, true));
        assert!(!is_silent(&open, &strip("one", "hall")));
        assert!(is_silent(&muted, &strip("one", "other")));
        let mut group = open.clone();
        group
            .submasters
            .insert("hall".into(), muted.submasters["hall"].clone());
        assert!(is_silent(&group, &strip("one", "hall")));
        assert!(!is_silent(&group, &strip("one", "other")));
        assert!(is_silent(&open, &strip("gone", "hall")));
    }

    #[test]
    fn a_muted_strip_shows_what_it_holds_back() {
        let sound = |short_term| SoundValues {
            peak: [-20.0, -10.0],
            before: Some([-8.0, -5.0]),
            loud: Loud {
                short_term,
                ..Loud::default()
            },
            ..SoundValues::default()
        };
        let values = Values {
            strips: vec![StripValues {
                sound: sound(Some(-30.0)),
                ..StripValues::default()
            }],
            submasters: vec![sound(Some(-50.0)), sound(None)],
            ..Values::default()
        };
        let open = shown(&values, Sound::Strip(0), (-6.0, false));
        assert_eq!(
            (open.peak, open.loud, open.calls),
            (-10.0, Some(-30.0), false)
        );
        let muted = shown(&values, Sound::Strip(0), (-6.0, true));
        assert_eq!((muted.peak, muted.calls), (-11.0, true));
        // So soft it is nobody who speaks.
        assert!(!shown(&values, Sound::Submaster(0), (0.0, true)).calls);
        let silent = shown(&values, Sound::Submaster(1), (-90.0, true));
        assert_eq!(
            (silent.peak, silent.loud, silent.calls),
            (-90.0, None, false)
        );
        let gone = shown(&values, Sound::Strip(1), (0.0, false));
        assert_eq!((gone.peak, gone.loud), (-90.0, None));
    }

    #[test]
    fn the_line_of_the_stream_goes_back_a_minute() {
        let mut trail = Trail::default();
        assert_eq!(trail.line(), "");
        trail.add(10.0, Some(-8.0));
        trail.add(40.0, Some(-20.0));
        trail.add(50.0, None);
        trail.add(70.0, Some(-32.0));
        assert_eq!(trail.line(), "M0.00,0.00 L50.00,50.00 M100.00,100.00 ");
        trail.add(70.5, Some(-32.0));
        assert!(trail.line().starts_with("M49.17,"), "{}", trail.line());
    }

    #[test]
    fn the_stream_is_told_against_its_aim() {
        assert_eq!(hint(None, -19.0), "nič nehrá");
        for lufs in [-20.0, -19.0, -18.0] {
            assert_eq!(hint(Some(lufs), -19.0), "v cieli");
        }
        assert_eq!(hint(Some(-21.5), -19.0), "o 2.5 pod cieľom");
        assert_eq!(hint(Some(-12.0), -14.0), "o 2.0 nad cieľom");
    }
}
