//! How late a source is, found out by listening: with which others it can be
//! compared, and what comes of it.

use sx_proto::{Command, Desk, LATE_MS, SourceId, State, Status, StripView};

/// The lateness is set in so many steps a millisecond. Later or earlier by less
/// is the same.
const STEPS: f64 = 10.0;

/// Another source that may hear the same.
#[derive(Clone, Debug, PartialEq)]
pub struct Other {
    pub id: SourceId,
    pub name: String,
    /// Its place among the strips, and in its own.
    pub place: (usize, usize),
}

/// With which sources the source `nth` of the strip `place` can be compared: the
/// others of its strip, which hear the same person, and then what is heard of the
/// other strips.
#[must_use]
pub fn others(desk: &Desk, state: &State, place: usize, nth: usize) -> Vec<Other> {
    let own = desk.strips.get(place).into_iter().flat_map(|strip| {
        let others = (0..strip.sources.len()).filter(|other| *other != nth);
        others.filter_map(move |other| other_of(strip, (place, other)))
    });
    let strips = desk.strips.iter().enumerate();
    let rest = strips.filter(|(other, _)| *other != place);
    let rest = rest.filter_map(|(other, strip)| {
        let set = state.strips.get(&strip.id)?;
        let chosen = strip.sources.iter().position(|it| it.id == set.source)?;
        other_of(strip, (other, chosen))
    });
    own.chain(rest).collect()
}

fn other_of(strip: &StripView, place: (usize, usize)) -> Option<Other> {
    let source = strip.sources.get(place.1)?;
    Some(Other {
        id: SourceId {
            strip: strip.id.clone(),
            source: source.id.clone(),
        },
        name: named(strip, &source.name),
        place,
    })
}

/// A source by the name of its strip, and its own where the strip has more.
fn named(strip: &StripView, source: &str) -> String {
    match strip.sources.len() {
        0 | 1 => strip.name.clone(),
        _ => format!("{}: {source}", strip.name),
    }
}

/// What the comparison of a source has come to.
#[derive(Clone, Debug, PartialEq)]
pub struct Compared {
    /// With which one.
    pub after: SourceId,
    pub name: String,
    pub seconds: u32,
    pub is_over: bool,
    pub found: Option<Found>,
}

/// How late it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Found {
    /// It hears the same so much later than the other one.
    pub later_ms: f64,
    /// So late the other one is set.
    pub after_ms: f64,
    /// So late this one arrives, if the other one is set right.
    pub right_ms: f64,
    /// As it is set.
    pub set_ms: f64,
    /// So many of the last five pieces agree on it; none when it does not hold
    /// any more.
    pub agree: u32,
}

impl Found {
    /// Whether it is set as it was found.
    #[must_use]
    pub fn is_set(&self) -> bool {
        let [right, set] = [self.right_ms, self.set_ms].map(|ms| (ms * STEPS).round());
        right == set
    }

    /// What sets it so; nothing when it is so already, cannot be, or does not
    /// hold.
    #[must_use]
    pub fn take(&self, of: &SourceId) -> Option<Command> {
        let can = (LATE_MS.0..=LATE_MS.1).contains(&self.right_ms);
        let can = can && self.agree > 0 && !self.is_set();
        can.then(|| Command::Late {
            strip: of.strip.clone(),
            source: of.source.clone(),
            ms: self.right_ms,
        })
    }
}

/// What is known of the source `of`; nothing while it was not compared.
#[must_use]
pub fn compared(desk: &Desk, state: &State, status: &Status, of: &SourceId) -> Option<Compared> {
    let lag = status.lag.as_ref().filter(|lag| lag.of == *of)?;
    let (set_ms, _) = late(desk, state, of)?;
    let (after_ms, name) = late(desk, state, &lag.after)?;
    Some(Compared {
        after: lag.after.clone(),
        name,
        seconds: lag.seconds,
        is_over: lag.is_over,
        found: lag.later_ms.map(|later_ms| Found {
            later_ms,
            after_ms,
            right_ms: ((after_ms + later_ms) * STEPS).round() / STEPS,
            set_ms,
            agree: lag.agree,
        }),
    })
}

/// How late a source is set, and its name.
fn late(desk: &Desk, state: &State, of: &SourceId) -> Option<(f64, String)> {
    let strip = desk.strips.iter().find(|strip| strip.id == of.strip)?;
    let source = strip.sources.iter().find(|it| it.id == of.source)?;
    let ms = state.late_ms(&strip.id, source);
    Some((ms, named(strip, &source.name)))
}

#[cfg(test)]
mod tests {
    use sx_proto::{LagStatus, SourceState, SourceView, StripState};

    use super::*;

    fn id(strip: &str, source: &str) -> SourceId {
        SourceId {
            strip: strip.into(),
            source: source.into(),
        }
    }

    /// A voice that comes by cable or by radio, 200 ms late, and two others with
    /// one source each, the second of them unknown to the state.
    fn site() -> (Desk, State) {
        let source = |id: &str, late_ms| SourceView {
            id: id.into(),
            name: id.to_uppercase(),
            late_ms,
            ..SourceView::default()
        };
        let strip = |id: &str, sources: Vec<SourceView>| StripView {
            id: id.into(),
            name: id.to_uppercase(),
            sources,
            ..StripView::default()
        };
        let desk = Desk {
            strips: vec![
                strip("hall", vec![source("mic", 0.0)]),
                strip("voice", vec![source("cable", 30.0), source("radio", 200.0)]),
                strip("new", vec![source("line", 0.0)]),
            ],
            ..Desk::default()
        };
        let set = |source: &str| StripState {
            auto: false,
            fader_db: 0.0,
            pan: 0.0,
            muted: false,
            source: source.into(),
            sources: std::collections::BTreeMap::new(),
            point_lufs: None,
        };
        let mut state = State::default();
        state.strips.insert("hall".into(), set("mic"));
        state.strips.insert("voice".into(), set("radio"));
        (desk, state)
    }

    #[test]
    fn a_source_is_compared_with_those_that_may_hear_the_same() {
        let (desk, state) = site();
        let offered = |place, nth| {
            let others = others(&desk, &state, place, nth).into_iter();
            let others = others.map(|it| (it.id, it.name, it.place));
            others.collect::<Vec<_>>()
        };
        let cable = (id("voice", "cable"), "VOICE: CABLE".to_owned(), (1, 0));
        let radio = (id("voice", "radio"), "VOICE: RADIO".to_owned(), (1, 1));
        let hall = (id("hall", "mic"), "HALL".to_owned(), (0, 0));
        assert_eq!(offered(1, 1), [cable, hall.clone()]);
        assert_eq!(offered(1, 0), [radio.clone(), hall]);
        // Of another strip only the one that is heard.
        assert_eq!(offered(0, 0), [radio]);
        assert_eq!(others(&Desk::default(), &state, 0, 0), []);
    }

    fn status(of: SourceId, after: SourceId, later_ms: Option<f64>) -> Status {
        let lag = LagStatus {
            of,
            after,
            seconds: 18,
            later_ms,
            agree: 4,
            is_over: true,
        };
        Status {
            lag: Some(Box::new(lag)),
            ..Status::default()
        }
    }

    #[test]
    fn it_is_as_late_as_the_other_one_and_what_lies_between() {
        let (desk, state) = site();
        let (hall, radio) = (id("hall", "mic"), id("voice", "radio"));
        let of = |state: &State, later_ms| {
            let status = status(hall.clone(), radio.clone(), later_ms);
            compared(&desk, state, &status, &hall).unwrap()
        };
        let told = of(&state, Some(5.44));
        assert_eq!((&told.after, &*told.name), (&radio, "VOICE: RADIO"));
        assert_eq!((told.seconds, told.is_over), (18, true));
        let found = told.found.unwrap();
        // Just as somebody would type it.
        assert_eq!((found.right_ms, found.set_ms), (205.4, 0.0));
        assert_eq!(
            (found.later_ms, found.after_ms, found.agree),
            (5.44, 200.0, 4)
        );
        assert_eq!(of(&state, None).found, None);
        // Of a source that was not compared nothing is told.
        let status = status(hall.clone(), radio.clone(), Some(1.0));
        assert_eq!(compared(&desk, &state, &status, &radio), None);
        assert_eq!(compared(&desk, &state, &Status::default(), &hall), None);
        // What somebody has set meanwhile counts.
        let mut other = state.clone();
        let sources = &mut other.strips.get_mut("voice").unwrap().sources;
        let late = SourceState {
            late_ms: Some(100.0),
            ..SourceState::default()
        };
        sources.insert("radio".into(), late);
        let found = of(&other, Some(-20.0)).found.unwrap();
        assert_eq!((found.after_ms, found.right_ms), (100.0, 80.0));
    }

    #[test]
    fn what_was_found_can_be_taken_unless_it_is_set_already() {
        let hall = id("hall", "mic");
        let found = Found {
            later_ms: 1.0,
            after_ms: 0.0,
            right_ms: 205.4,
            set_ms: 0.0,
            agree: 3,
        };
        let take = |right_ms, set_ms| {
            let found = Found {
                right_ms,
                set_ms,
                ..found
            };
            found.take(&hall)
        };
        let late = |ms| {
            Some(Command::Late {
                strip: "hall".into(),
                source: "mic".into(),
                ms,
            })
        };
        assert_eq!(take(205.4, 0.0), late(205.4));
        assert_eq!(take(205.4, 205.3), late(205.4));
        assert_eq!(take(205.4, 205.36), None);
        assert_eq!(take(LATE_MS.1, 0.0), late(LATE_MS.1));
        assert_eq!(take(LATE_MS.1 + 0.1, 0.0), None);
        assert_eq!(take(LATE_MS.0 - 0.1, 0.0), None);
        let gone = Found { agree: 0, ..found };
        assert_eq!(gone.take(&hall), None, "it does not hold any more");
    }
}
