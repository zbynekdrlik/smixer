//! How much later one source hears what another one does: a hall's microphone
//! that hears whoever speaks into theirs. astack finds it out; the sound of the
//! two comes to a thread of its own, which nobody waits for.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use astack_align::Finder;
use sx_engine::{Heard, Pair};
use sx_proto::{LagStatus, SourceId};
use wstack_listen::{RATE, SIDES};

use crate::frames::Framer;

/// The largest lag looked for, in milliseconds. The first answer comes after 15
/// seconds in which both are heard, and twice that.
const FARTHEST_MS: f64 = 1_000.0;
/// Between two looks at the sound.
const LOOK: Duration = Duration::from_millis(100);

/// So long two sources are compared: long enough for a song's beginning or a few
/// sentences.
const COMPARES: Duration = Duration::from_secs(120);
/// When all of the last opinions agree nothing more has to be heard.
const SURE: u32 = 5;

/// Two sources that are compared, or were.
pub(crate) struct Lag {
    /// Of the comparison ([`Heard::Begins`]).
    pub number: u32,
    /// What the network adds to the way of `of` more than to that of `after`, in
    /// milliseconds, as it was when the comparison began.
    pub longer_ms: f64,
    until: Instant,
    pub told: LagStatus,
}

impl Lag {
    pub fn new(number: u32, of: SourceId, after: SourceId, longer_ms: f64, now: Instant) -> Self {
        tracing::info!(?of, ?after, longer_ms, "two sources are compared");
        Self {
            number,
            longer_ms,
            until: now + COMPARES,
            told: LagStatus {
                of,
                after,
                seconds: 0,
                later_ms: None,
                agree: 0,
                is_over: false,
            },
        }
    }

    /// Takes what was found until now, and is over once that is sure or its time
    /// is. What was found last stays, also when it does not hold any more.
    pub fn hear(&mut self, found: Found, now: Instant) {
        let told = &mut self.told;
        (told.seconds, told.agree) = (found.seconds, found.agree);
        told.is_over = now >= self.until || found.agree >= SURE;
        if let Some(ms) = found.later_ms {
            // What the network adds is not later where it comes from.
            told.later_ms = Some(ms - self.longer_ms);
        }
        if told.is_over
            && let Some(ms) = told.later_ms
        {
            let (of, after, agree) = (&told.of, &told.after, told.agree);
            tracing::info!(?of, ?after, ms, agree, "it hears the same so much later");
        }
    }
}

/// What is known of a comparison.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Found {
    /// So long both were listened to.
    pub seconds: u32,
    /// So much later the second source hears it, as it comes in; nothing while
    /// that is not known.
    pub later_ms: Option<f64>,
    /// So many of the last opinions agree on it.
    pub agree: u32,
}

/// The thread that compares. Dropped, it ends.
pub(crate) struct Compares {
    /// The number of the comparison ([`Heard::Begins`]), and what it found.
    found: Arc<Mutex<(u32, Found)>>,
    end: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Compares {
    /// Without it nothing is compared, and the mixer runs as well.
    pub fn start(pair: Pair) -> Option<Self> {
        let found = Arc::new(Mutex::new((0, Found::default())));
        let end = Arc::new(AtomicBool::new(false));
        let (to, ended) = (Arc::clone(&found), Arc::clone(&end));
        let thread = std::thread::Builder::new()
            .name("sx-lag".into())
            .spawn(move || run(pair, &to, &ended));
        let thread = thread.inspect_err(|error| {
            tracing::error!(%error, "no sources can be compared");
        });
        Some(Self {
            found,
            end,
            thread: Some(thread.ok()?),
        })
    }

    pub fn goes_on(&self) -> bool {
        self.thread.as_ref().is_some_and(|it| !it.is_finished())
    }

    /// What the comparison with this number has found until now.
    pub fn found(&self, number: u32) -> Found {
        let (of, found) = *lock(&self.found);
        if of == number {
            found
        } else {
            Found::default()
        }
    }
}

impl Drop for Compares {
    fn drop(&mut self) {
        self.end.store(true, Ordering::Relaxed);
        if self.thread.take().is_some_and(|it| it.join().is_err()) {
            tracing::error!("the thread that compares sources broke off");
        }
    }
}

fn lock(found: &Mutex<(u32, Found)>) -> MutexGuard<'_, (u32, Found)> {
    found.lock().unwrap_or_else(PoisonError::into_inner)
}

fn run(mut pair: Pair, found: &Mutex<(u32, Found)>, end: &AtomicBool) {
    let mut comparison = None;
    while !end.load(Ordering::Relaxed) {
        // It begins anew with each number.
        let mut pieces = vec![(None, Vec::new())];
        pair.take(|heard| match heard {
            Heard::Begins(number) => pieces.push((Some(number), Vec::new())),
            Heard::Frame(frame) => {
                if let Some((_, sound)) = pieces.last_mut() {
                    sound.extend(frame);
                }
            }
        });
        for (number, sound) in pieces {
            if let Some(number) = number {
                comparison = Comparison::new(pair.rate())
                    .inspect_err(|error| tracing::error!(error, "the sources cannot be compared"))
                    .ok();
                *lock(found) = (number, Found::default());
            }
            if let Some(it) = &mut comparison
                && !sound.is_empty()
            {
                match it.take(&sound) {
                    Ok(now) => lock(found).1 = now,
                    Err(error) => {
                        tracing::error!(error, "the comparison of two sources broke off");
                        comparison = None;
                    }
                }
            }
        }
        std::thread::sleep(LOOK);
    }
}

/// Listens to two sources.
struct Comparison {
    /// Down to a rate that has all the finder goes by.
    framer: Framer,
    finder: Finder,
    frames: u64,
}

impl Comparison {
    fn new(rate: u32) -> Result<Self, String> {
        Ok(Self {
            framer: Framer::new(rate).map_err(|error| error.to_string())?,
            finder: Finder::new(RATE, FARTHEST_MS).map_err(|error| error.to_string())?,
            frames: 0,
        })
    }

    /// Takes the next sound of both, sample by sample in turn.
    fn take(&mut self, sound: &[f32]) -> Result<Found, String> {
        let taken = self.framer.take(sound, |frame| {
            let both = frame.as_chunks::<SIDES>().0;
            self.finder.feed(both.iter().map(|[a, b]| (*a, *b)));
            self.frames += both.len() as u64;
        });
        taken.map_err(|error| error.to_string())?;
        let offset = self.finder.offset();
        Ok(Found {
            seconds: (self.frames / u64::from(RATE)) as u32,
            later_ms: offset.map(|it| it.frames as f64 * 1_000.0 / f64::from(RATE)),
            agree: offset.map_or(0, |it| it.agree as u32),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sx_dante::{Block, Process};
    use sx_engine::{Control, Engine, Site, State, Surroundings, build};

    /// Noise that is the same at the same place, as loud as a voice.
    fn noise(at: i64) -> f32 {
        let mut x = (at as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        x ^= x >> 30;
        x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x ^= x >> 27;
        (x as i32) as f32 / i32::MAX as f32 * 0.1
    }

    fn listen(comparison: &mut Comparison, seconds: i64, second: impl Fn(i64) -> f32) -> Found {
        let mut found = Found::default();
        for tenth in 0..seconds * 10 {
            let part = tenth * 9_600..(tenth + 1) * 9_600;
            let both: Vec<_> = part.flat_map(|at| [noise(at), second(at)]).collect();
            found = comparison.take(&both).unwrap();
        }
        found
    }

    #[test]
    fn it_tells_how_much_later_the_second_one_hears_the_first() {
        // 5.4 ms later as in a hall, and earlier by a long delay.
        for frames in [518_i64, -61_440] {
            let mut comparison = Comparison::new(96_000).unwrap();
            // Another voice is louder in the second one now and then.
            let second = |at: i64| 0.3 * noise(at - frames) + 0.05 * noise(at + 90_000_000);
            assert_eq!(listen(&mut comparison, 10, second).later_ms, None);
            let found = listen(&mut Comparison::new(96_000).unwrap(), 22, second);
            assert_eq!(found.seconds, 21, "the converter keeps a little");
            assert_eq!(found.agree, 3);
            let later = found.later_ms.unwrap();
            let wanted = frames as f64 / 96.0;
            assert!((later - wanted).abs() < 0.03, "{later}, not {wanted}");
        }
    }

    /// A mixer of two sources, the voice's and the hall's.
    fn mixer() -> (Engine, Control) {
        let labels = ["voice", "hall"].map(String::from);
        let strips = labels.each_ref().map(|id| {
            format!(
                "[[strip]]\nid = \"{id}\"\nname = \"{id}\"\nsubmaster = \"all\"\n\
                 [[strip.source]]\nid = \"cable\"\nname = \"Cable\"\nchannels = [\"{id}\"]\n"
            )
        });
        let site = "rate = 96000\ntotal_ms = 500.0\n[[submaster]]\nid = \"all\"\nname = \"All\"\n";
        let site: Site = toml::from_str(&(site.to_owned() + &strips.concat())).unwrap();
        let on = Surroundings {
            inputs: &labels,
            block: 960,
            receive: 0,
            send: 0,
        };
        let built = build(&site, &State::default(), on, &mut |_, _| unreachable!());
        let (engine, control, _loudness) = built.unwrap();
        (engine, control)
    }

    #[test]
    fn it_is_told_when_nobody_compares_any_more() {
        let (_engine, mut control) = mixer();
        let compares = Compares::start(control.take_pair().unwrap()).unwrap();
        assert!(compares.goes_on());
        compares.end.store(true, Ordering::Relaxed);
        let begun = Instant::now();
        while compares.goes_on() {
            assert!(begun.elapsed() < Duration::from_secs(10));
            std::thread::sleep(LOOK);
        }
    }

    #[test]
    fn the_thread_finds_it_out_for_the_comparison_it_belongs_to_and_ends() {
        let (mut engine, mut control) = mixer();
        let compares = Compares::start(control.take_pair().unwrap()).unwrap();
        let ended = Arc::downgrade(&compares.found);
        let [voice, hall] = ["voice", "hall"].map(|strip| SourceId {
            strip: strip.into(),
            source: "cable".into(),
        });

        let mut at = 0_i64;
        let mut hear = |number: u32| {
            let begun = Instant::now();
            loop {
                let found = compares.found(number);
                if found.later_ms.is_some() {
                    return found;
                }
                assert!(begun.elapsed() < Duration::from_secs(60), "{found:?}");
                // A fifth of a second at once, ten times as fast as it sounds.
                for _ in 0..20 {
                    let frames = at..at + 960;
                    let first = frames.clone().map(|at| f64::from(noise(at)));
                    let second = frames.map(|at| f64::from(noise(at - 518)));
                    let coming: Vec<_> = first.chain(second).collect();
                    let mut leaving = vec![0.0; 2 * 960];
                    let mut block = Block::new(960, &coming, &mut leaving);
                    engine.process(&mut block);
                    at += 960;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let number = control.compare(Some([&voice, &hall])).unwrap();
        let found = hear(number);
        assert!((found.later_ms.unwrap() - 518.0 / 96.0).abs() < 0.03);
        assert!(found.seconds >= 15, "{found:?}");
        // The other way round it is another comparison, which begins with nothing.
        let next = control.compare(Some([&hall, &voice])).unwrap();
        assert_eq!(compares.found(next), Found::default());
        let found = hear(next);
        assert!((found.later_ms.unwrap() + 518.0 / 96.0).abs() < 0.03);
        assert_eq!(compares.found(number), Found::default());

        drop(compares);
        assert_eq!(ended.strong_count(), 0, "the thread is gone");
    }

    #[test]
    fn a_comparison_tells_what_it_has_found_and_ends_when_that_is_sure() {
        let source = |strip: &str| SourceId {
            strip: strip.into(),
            source: "cable".into(),
        };
        let now = Instant::now();
        // The network keeps the hall's sound a quarter of a millisecond longer.
        let begin = || Lag::new(3, source("hall"), source("voice"), 0.25, now);
        let hear = |lag: &mut Lag, seconds: u32, later_ms, agree| {
            let at = now + Duration::from_secs(seconds.into());
            let found = Found {
                seconds,
                later_ms,
                agree,
            };
            lag.hear(found, at);
            assert_eq!((lag.told.seconds, lag.told.agree), (seconds, agree));
            (lag.told.later_ms, lag.told.is_over)
        };
        let mut lag = begin();
        assert_eq!(hear(&mut lag, 5, None, 0), (None, false));
        assert_eq!(hear(&mut lag, 20, Some(5.5), 3), (Some(5.25), false));
        // It may not hold any more, and is told all the same.
        assert_eq!(hear(&mut lag, 119, None, 0), (Some(5.25), false));
        assert_eq!(hear(&mut lag, 120, None, 0), (Some(5.25), true));
        let mut lag = begin();
        assert_eq!(hear(&mut lag, 30, Some(5.5), 4), (Some(5.25), false));
        assert_eq!(hear(&mut lag, 31, Some(5.75), 5), (Some(5.5), true));
        assert_eq!(
            (lag.told.of, lag.told.after),
            (source("hall"), source("voice"))
        );
    }

    #[test]
    fn what_is_missing_in_both_changes_nothing() {
        let mut comparison = Comparison::new(96_000).unwrap();
        let mut found = Found::default();
        for tenth in 0..300_i64 {
            // After each second a tenth of one is missing.
            let at = tenth * 9_600 + tenth / 10 * 9_600;
            let both = (at..at + 9_600).flat_map(|at| [noise(at), noise(at - 518)]);
            found = comparison.take(&both.collect::<Vec<_>>()).unwrap();
        }
        assert!((found.later_ms.unwrap() - 518.0 / 96.0).abs() < 0.03);
        assert_eq!(found.agree, 5);
    }

    #[test]
    fn of_two_that_hear_nothing_together_nothing_is_told() {
        let mut comparison = Comparison::new(96_000).unwrap();
        let found = listen(&mut comparison, 30, |at| noise(at + 90_000_000));
        assert_eq!(found.later_ms, None);
        assert!(found.seconds >= 29);
    }
}
