//! How loud everything came to its inserts lately, for a page that is opened
//! only now.

use std::time::{Duration, Instant};

use sx_proto::{Desk, HEARD_S, HISTORY_S, Heard, History, State, ToPage, Values};

const EVERY: Duration = Duration::from_secs(HEARD_S as u64);
/// So long a loudness still holds sound from before a change of the source or
/// its trim: it goes over three seconds.
const MIXED: Duration = Duration::from_millis(3_500);

#[derive(Default)]
pub struct Lately {
    history: History,
    /// The ids of the strips and the submasters it is of.
    of: (Vec<String>, Vec<String>),
    /// When the last value was taken.
    last: Option<Instant>,
    inputs: Vec<Input>,
}

/// What a strip is heard from.
struct Input {
    source: usize,
    trim_db: f64,
    /// When one of them changed.
    changed: Option<Instant>,
    /// The source changed, and no value was taken since.
    anew: bool,
}

impl Lately {
    pub fn history(&self) -> &History {
        &self.history
    }

    /// The engine told `values` at `now`. Gives what the pages have to know, when
    /// there is something.
    pub fn hear(
        &mut self,
        now: Instant,
        desk: &Desk,
        state: &State,
        values: &Values,
    ) -> Option<ToPage> {
        let strips = desk.strips.iter().map(|strip| strip.id.clone()).collect();
        let submasters = desk.submasters.iter().map(|one| one.id.clone()).collect();
        let of = (strips, submasters);
        if self.of != of {
            *self = Self {
                of,
                ..Self::default()
            };
        }
        self.look(now, desk, state);

        let since = self.last.map(|last| now.duration_since(last));
        let steps = since.map_or(1, |since| since.as_secs() / EVERY.as_secs());
        if steps == 0 {
            return None;
        }
        // On from the last one, not from now: every value of the engine is a
        // little late.
        let passed = |last: Instant| last + EVERY * u32::try_from(steps).unwrap_or(u32::MAX);
        self.last = Some(self.last.map_or(now, passed));
        // While nothing was told, nothing was heard.
        let silent = Heard {
            strips: vec![None; desk.strips.len()],
            submasters: vec![None; desk.submasters.len()],
            anew: Vec::new(),
        };
        for _ in 1..steps.min(u64::from(HISTORY_S / HEARD_S)) {
            self.history.hear(&silent);
        }
        let heard = self.heard(now, values);
        self.history.hear(&heard);
        Some(if steps == 1 && since.is_some() {
            ToPage::Heard(heard)
        } else {
            ToPage::History(self.history.clone())
        })
    }

    /// Notes what changed on the inputs.
    fn look(&mut self, now: Instant, desk: &Desk, state: &State) {
        let first = self.inputs.is_empty();
        for (nth, strip) in desk.strips.iter().enumerate() {
            let source = state.chosen(strip);
            let trim_db = strip.sources.get(source);
            let trim_db = trim_db.map_or(0.0, |source| state.trim_db(&strip.id, source));
            if first {
                self.inputs.push(Input {
                    source,
                    trim_db,
                    changed: None,
                    anew: false,
                });
                continue;
            }
            let Some(input) = self.inputs.get_mut(nth) else {
                continue;
            };
            if (input.source, input.trim_db) != (source, trim_db) {
                input.anew |= input.source != source;
                input.changed = Some(now);
                (input.source, input.trim_db) = (source, trim_db);
            }
        }
    }

    fn heard(&mut self, now: Instant, values: &Values) -> Heard {
        let mut anew = Vec::new();
        let strips = self.inputs.iter_mut().enumerate().map(|(nth, input)| {
            if std::mem::take(&mut input.anew) {
                anew.push(nth);
            }
            if input
                .changed
                .is_some_and(|at| now.duration_since(at) < MIXED)
            {
                return None;
            }
            let voice = values.strips.get(nth)?.sound.input.voice?;
            Some(tenth(f64::from(voice) - input.trim_db))
        });
        let strips = strips.collect();
        let submasters = 0..self.of.1.len();
        let submasters = submasters.map(|nth| values.submasters.get(nth)?.input.voice);
        Heard {
            strips,
            submasters: submasters.collect(),
            anew,
        }
    }
}

/// Nobody tells more apart, and the message is shorter.
fn tenth(value: f64) -> f32 {
    ((value * 10.0).round() / 10.0) as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use sx_proto::{
        Loud, SoundValues, SourceState, SourceView, StripState, StripValues, StripView,
        SubmasterView,
    };

    const MS: Duration = Duration::from_millis(1);

    fn desk() -> Desk {
        let source = |id: &str, trim_db| SourceView {
            id: id.into(),
            trim_db,
            ..SourceView::default()
        };
        Desk {
            strips: vec![StripView {
                id: "voice".into(),
                sources: vec![source("cable", 10.0), source("radio", 0.0)],
                ..StripView::default()
            }],
            submasters: vec![SubmasterView::default()],
            ..Desk::default()
        }
    }

    fn state(source: &str, trim_db: Option<f64>) -> State {
        let set = SourceState {
            trim_db,
            late_ms: None,
        };
        let voice = StripState {
            fader_db: 0.0,
            pan: 0.0,
            muted: false,
            source: source.into(),
            sources: [(source.to_owned(), set)].into(),
            point_lufs: None,
        };
        State {
            strips: [("voice".to_owned(), voice)].into(),
            ..State::default()
        }
    }

    fn values(voice: Option<f32>) -> Values {
        let sound = SoundValues {
            input: Loud {
                voice,
                ..Loud::default()
            },
            ..SoundValues::default()
        };
        Values {
            strips: vec![StripValues {
                sound,
                ..StripValues::default()
            }],
            submasters: vec![sound],
            ..Values::default()
        }
    }

    /// The first word, and what a page is told next.
    fn begun() -> (Instant, Lately, State) {
        let (begun, mut lately, state) = (Instant::now(), Lately::default(), state("cable", None));
        let told = lately.hear(begun, &desk(), &state, &values(Some(-20.0)));
        let whole = History {
            strips: vec![[Some(-30.0)].into()],
            submasters: vec![[Some(-20.0)].into()],
        };
        assert_eq!(told, Some(ToPage::History(whole.clone())));
        assert_eq!(*lately.history(), whole);
        (begun, lately, state)
    }

    fn strip(told: Option<ToPage>) -> Option<(Option<f32>, Vec<usize>)> {
        match told? {
            ToPage::Heard(heard) => Some((heard.strips[0], heard.anew)),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_value_is_taken_every_two_seconds_as_before_the_trim() {
        let (begun, mut lately, state) = begun();
        let mut hear = |ms: u32, voice| {
            let told = lately.hear(begun + MS * ms, &desk(), &state, &values(voice));
            strip(told).map(|(value, _)| value)
        };
        assert_eq!(hear(1_999, Some(-1.0)), None);
        assert_eq!(hear(2_060, Some(-20.04)), Some(Some(-30.0)));
        // Two seconds after the last one was due, not after it came.
        assert_eq!(hear(4_000, None), Some(None));
        assert_eq!(hear(5_999, Some(-1.0)), None);
        assert_eq!(lately.history().strips[0].len(), 3);
    }

    #[test]
    fn a_time_without_a_word_is_silence() {
        let (begun, mut lately, state) = begun();
        let told = lately.hear(begun + MS * 8_100, &desk(), &state, &values(Some(-20.0)));
        let silent = [Some(-30.0), None, None, None, Some(-30.0)];
        assert_eq!(told, Some(ToPage::History(lately.history().clone())));
        assert_eq!(lately.history().strips[0], silent);
        assert_eq!(lately.history().submasters[0].len(), 5);
        // For years it takes no longer.
        let years = Duration::from_secs(100_000_000);
        lately.hear(begun + years, &desk(), &state, &values(None));
        assert_eq!(lately.history().strips[0].len(), 300);
    }

    #[test]
    fn what_is_mixed_with_another_trim_does_not_count() {
        let (begun, mut lately, _) = begun();
        let higher = state("cable", Some(16.0));
        let mut hear = |ms: u32| {
            let told = lately.hear(begun + MS * ms, &desk(), &higher, &values(Some(-14.0)));
            strip(told)
        };
        assert_eq!(hear(1_000), None);
        assert_eq!(hear(2_000), Some((None, vec![])));
        assert_eq!(hear(4_499), Some((None, vec![])));
        assert_eq!(hear(6_000), Some((Some(-30.0), vec![])));
    }

    #[test]
    fn another_source_begins_anew() {
        let (begun, mut lately, _) = begun();
        let radio = state("radio", None);
        let mut hear = |ms: u32| {
            let told = lately.hear(begun + MS * ms, &desk(), &radio, &values(Some(-14.0)));
            strip(told)
        };
        assert_eq!(hear(1_000), None);
        assert_eq!(hear(2_000), Some((None, vec![0])));
        assert_eq!(hear(4_000), Some((None, vec![])));
        assert_eq!(hear(6_000), Some((Some(-14.0), vec![])));
        assert_eq!(lately.history().strips[0], [None, None, Some(-14.0)]);
        assert_eq!(lately.history().submasters[0].len(), 4);
    }

    #[test]
    fn a_mixer_of_another_shape_has_no_past() {
        let (begun, mut lately, state) = begun();
        let mut other = desk();
        other.strips[0].id = "choir".into();
        let told = lately.hear(begun + MS, &other, &state, &values(Some(-20.0)));
        assert_eq!(told, Some(ToPage::History(lately.history().clone())));
        assert_eq!(lately.history().strips[0].len(), 1);
    }
}
