//! How loud everything came to its inserts lately, for a page that is opened
//! only now.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use sx_proto::{Desk, HEARD_S, HISTORY_S, Heard, History, Silenced, State, ToPage, Values};

/// The strips that are kept silent, as the engine tells.
pub type Silent = BTreeMap<String, Silenced>;

const EVERY: Duration = Duration::from_secs(HEARD_S as u64);
/// So long a loudness still holds sound from before a change of the source or
/// its trim, or from while the strip was silenced: it goes over three seconds.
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
    /// The source's id.
    source: Option<String>,
    trim_db: f64,
    /// What comes is another sound now, for which the strip is kept silent.
    is_silenced: bool,
    /// When one of them changed.
    changed: Option<Instant>,
}

impl Lately {
    pub fn history(&self) -> &History {
        &self.history
    }

    /// The mixer is set to `state` at `now`. Gives what the pages have to know at
    /// once: a strip that is heard from another source has no past.
    pub fn set(
        &mut self,
        now: Instant,
        desk: &Desk,
        state: &State,
        silenced: &Silent,
    ) -> Option<ToPage> {
        self.look(now, desk, state, silenced).then(|| self.whole())
    }

    /// The engine told `values` at `now`. Gives what the pages have to know, when
    /// there is something.
    pub fn hear(
        &mut self,
        now: Instant,
        desk: &Desk,
        state: &State,
        silenced: &Silent,
        values: &Values,
    ) -> Option<ToPage> {
        self.look(now, desk, state, silenced);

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
        };
        // More than the history holds are of no use.
        for _ in 1..steps.min(u64::from(HISTORY_S)) {
            self.history.hear(&silent);
        }
        let heard = self.heard(now, values);
        self.history.hear(&heard);
        Some(if steps == 1 && since.is_some() {
            ToPage::Heard(heard)
        } else {
            self.whole()
        })
    }

    fn whole(&self) -> ToPage {
        ToPage::History(self.history.clone())
    }

    /// Notes what changed on the inputs, and whether a strip lost its past.
    fn look(&mut self, now: Instant, desk: &Desk, state: &State, silenced: &Silent) -> bool {
        let strips = desk.strips.iter().map(|strip| strip.id.clone()).collect();
        let submasters = desk.submasters.iter().map(|one| one.id.clone()).collect();
        let of = (strips, submasters);
        if self.of != of {
            *self = Self {
                of,
                ..Self::default()
            };
        }
        let first = self.inputs.is_empty();
        let mut lost = false;
        for (nth, strip) in desk.strips.iter().enumerate() {
            let source = strip.sources.get(state.chosen(strip));
            let trim_db = source.map_or(0.0, |source| state.trim_db(&strip.id, source));
            let source = source.map(|source| source.id.clone());
            let is_silenced = silenced.contains_key(&strip.id);
            if first {
                self.inputs.push(Input {
                    source,
                    trim_db,
                    is_silenced,
                    changed: None,
                });
                continue;
            }
            let Some(input) = self.inputs.get_mut(nth) else {
                continue;
            };
            if input.source != source
                && let Some(past) = self.history.strips.get_mut(nth)
            {
                past.clear();
                lost = true;
            }
            if (&input.source, input.trim_db, input.is_silenced) != (&source, trim_db, is_silenced)
            {
                input.changed = Some(now);
                (input.source, input.trim_db, input.is_silenced) = (source, trim_db, is_silenced);
            }
        }
        lost
    }

    fn heard(&self, now: Instant, values: &Values) -> Heard {
        let strips = self.inputs.iter().enumerate().map(|(nth, input)| {
            let changed = input.changed;
            if input.is_silenced || changed.is_some_and(|at| now.duration_since(at) < MIXED) {
                return None;
            }
            let strip = values.strips.get(nth)?;
            let gain = input.trim_db + f64::from(strip.auto_db);
            Some(tenth(f64::from(strip.sound.input.voice?) - gain))
        });
        let strips = strips.collect();
        let submasters = 0..self.of.1.len();
        let submasters = submasters.map(|nth| values.submasters.get(nth)?.input.voice);
        Heard {
            strips,
            submasters: submasters.collect(),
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
    const NONE: Silent = Silent::new();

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
            auto: false,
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
        let told = lately.hear(begun, &desk(), &state, &NONE, &values(Some(-20.0)));
        let whole = History {
            strips: vec![[Some(-30.0)].into()],
            submasters: vec![[Some(-20.0)].into()],
        };
        assert_eq!(told, Some(ToPage::History(whole.clone())));
        assert_eq!(*lately.history(), whole);
        (begun, lately, state)
    }

    fn strip(told: Option<ToPage>) -> Option<Option<f32>> {
        match told? {
            ToPage::Heard(heard) => Some(heard.strips[0]),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_value_is_taken_every_two_seconds_as_before_the_trim() {
        let (begun, mut lately, state) = begun();
        let mut hear = |ms: u32, voice| {
            let told = lately.hear(begun + MS * ms, &desk(), &state, &NONE, &values(voice));
            strip(told)
        };
        assert_eq!(hear(1_999, Some(-1.0)), None);
        assert_eq!(hear(2_060, Some(-20.04)), Some(Some(-30.0)));
        // Two seconds after the last one was due, not after it came.
        assert_eq!(hear(4_000, None), Some(None));
        assert_eq!(hear(5_999, Some(-1.0)), None);
        assert_eq!(lately.history().strips[0].len(), 3);
    }

    #[test]
    fn what_auto_adds_is_no_part_of_the_sound() {
        let (begun, mut lately, state) = begun();
        let mut held = values(Some(-20.0));
        held.strips[0].auto_db = 2.5;
        let told = lately.hear(begun + MS * 2_000, &desk(), &state, &NONE, &held);
        assert_eq!(strip(told), Some(Some(-32.5)));
    }

    #[test]
    fn a_time_without_a_word_is_silence() {
        let (begun, mut lately, state) = begun();
        let told = lately.hear(
            begun + MS * 8_100,
            &desk(),
            &state,
            &NONE,
            &values(Some(-20.0)),
        );
        let silent = [Some(-30.0), None, None, None, Some(-30.0)];
        assert_eq!(told, Some(ToPage::History(lately.history().clone())));
        assert_eq!(lately.history().strips[0], silent);
        assert_eq!(lately.history().submasters[0].len(), 5);
        // The next one is due as if nothing had been left out.
        let told = lately.hear(
            begun + MS * 9_999,
            &desk(),
            &state,
            &NONE,
            &values(Some(-20.0)),
        );
        assert_eq!(told, None);
        // For years it takes no longer.
        let years = Duration::from_secs(100_000_000);
        lately.hear(begun + years, &desk(), &state, &NONE, &values(None));
        assert_eq!(lately.history().strips[0].len(), 300);
    }

    #[test]
    fn what_is_mixed_with_another_trim_does_not_count() {
        let (begun, mut lately, _) = begun();
        let higher = state("cable", Some(16.0));
        let mut hear = |ms: u32| {
            let told = lately.hear(
                begun + MS * ms,
                &desk(),
                &higher,
                &NONE,
                &values(Some(-14.0)),
            );
            strip(told)
        };
        assert_eq!(hear(1_000), None);
        assert_eq!(hear(2_000), Some(None));
        assert_eq!(hear(4_499), Some(None));
        assert_eq!(hear(6_000), Some(Some(-30.0)));
        // To the millisecond.
        let (begun, mut lately, _) = self::begun();
        assert_eq!(lately.set(begun + MS * 500, &desk(), &higher, &NONE), None);
        let mut hear = |ms: u32| {
            let told = lately.hear(
                begun + MS * ms,
                &desk(),
                &higher,
                &NONE,
                &values(Some(-14.0)),
            );
            strip(told)
        };
        assert_eq!(hear(3_999), Some(None));
        assert_eq!(hear(4_000), Some(Some(-30.0)));
    }

    #[test]
    fn what_comes_while_the_strip_is_kept_silent_is_another_sound() {
        let (begun, mut lately, state) = begun();
        let mut hear = |ms: u32, why: Option<Silenced>| {
            let silent = why.map(|why| ("voice".to_owned(), why));
            let silent = silent.into_iter().collect();
            let now = begun + MS * ms;
            strip(lately.hear(now, &desk(), &state, &silent, &values(Some(-9.0))))
        };
        assert_eq!(hear(2_000, Some(Silenced::Runs)), Some(None));
        // For however long.
        assert_eq!(hear(4_000, Some(Silenced::Runs)), Some(None));
        assert_eq!(hear(6_000, Some(Silenced::Unknown)), Some(None));
        assert_eq!(hear(8_000, Some(Silenced::Unknown)), Some(None));
        // Some of it is still in the loudness then.
        assert_eq!(hear(10_000, None), Some(None));
        assert_eq!(hear(12_000, None), Some(None));
        assert_eq!(hear(14_000, None), Some(Some(-19.0)));
    }

    #[test]
    fn another_source_begins_anew() {
        let (begun, mut lately, _) = begun();
        let radio = state("radio", None);
        // At once: what the page works out of the past and the new trim would
        // be wrong until the next value.
        let told = lately.set(begun + MS * 1_000, &desk(), &radio, &NONE);
        assert_eq!(told, Some(ToPage::History(lately.history().clone())));
        assert!(lately.history().strips[0].is_empty());
        assert_eq!(lately.set(begun + MS * 1_001, &desk(), &radio, &NONE), None);
        let mut hear = |ms: u32| {
            let told = lately.hear(
                begun + MS * ms,
                &desk(),
                &radio,
                &NONE,
                &values(Some(-14.0)),
            );
            strip(told)
        };
        assert_eq!(hear(2_000), Some(None));
        assert_eq!(hear(4_000), Some(None));
        assert_eq!(hear(6_000), Some(Some(-14.0)));
        assert_eq!(lately.history().strips[0], [None, None, Some(-14.0)]);
        assert_eq!(lately.history().submasters[0].len(), 4);
    }

    #[test]
    fn another_source_in_the_place_of_the_old_one_has_no_past() {
        let (begun, mut lately, state) = begun();
        let mut other = desk();
        other.strips[0].sources[0].id = "satellite".into();
        assert!(lately.set(begun + MS, &other, &state, &NONE).is_some());
        assert!(lately.history().strips[0].is_empty());
        // Another trim takes nothing away.
        let (begun, mut lately, _) = self::begun();
        let higher = self::state("cable", Some(16.0));
        assert_eq!(lately.set(begun + MS, &desk(), &higher, &NONE), None);
        assert_eq!(lately.history().strips[0].len(), 1);
    }

    #[test]
    fn a_mixer_of_another_shape_has_no_past() {
        let (begun, mut lately, state) = begun();
        let mut other = desk();
        other.strips[0].id = "choir".into();
        let told = lately.hear(begun + MS, &other, &state, &NONE, &values(Some(-20.0)));
        assert_eq!(told, Some(ToPage::History(lately.history().clone())));
        assert_eq!(lately.history().strips[0].len(), 1);
    }
}
