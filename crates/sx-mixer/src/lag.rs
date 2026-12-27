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

/// Two sources that are compared, or were.
pub(crate) struct Lag {
    /// Of the comparison ([`Heard::Begins`]).
    pub number: u32,
    until: Instant,
    pub told: LagStatus,
}

impl Lag {
    pub fn new(number: u32, of: SourceId, after: SourceId, now: Instant) -> Self {
        tracing::info!(?of, ?after, "two sources are compared");
        Self {
            number,
            until: now + COMPARES,
            told: LagStatus {
                of,
                after,
                seconds: 0,
                later_ms: None,
                is_over: false,
            },
        }
    }

    /// Takes what was found until now, and is over after its time.
    pub fn hear(&mut self, found: Found, now: Instant) {
        let told = &mut self.told;
        told.is_over = now >= self.until;
        if let Some(ms) = found.later_ms
            && (told.later_ms.is_none() || told.is_over)
        {
            let (of, after) = (&told.of, &told.after);
            tracing::info!(?of, ?after, ms, "it hears the same so much later");
        }
        (told.seconds, told.later_ms) = (found.seconds, found.later_ms);
    }
}

/// What is known of a comparison.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Found {
    /// So long both were listened to.
    pub seconds: u32,
    /// So much later the second source hears it; nothing until that is known.
    pub later_ms: Option<f64>,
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
        // It begins anew with each number, and after a gap.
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
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            let later = found.later_ms.unwrap();
            let wanted = frames as f64 / 96.0;
            assert!((later - wanted).abs() < 0.03, "{later}, not {wanted}");
        }
    }

    #[test]
    fn a_comparison_tells_what_it_has_found_and_ends_after_two_minutes() {
        let source = |strip: &str| SourceId {
            strip: strip.into(),
            source: "cable".into(),
        };
        let now = Instant::now();
        let mut lag = Lag::new(3, source("hall"), source("voice"), now);
        let mut hear = |seconds: u32, later_ms| {
            let at = now + Duration::from_secs(seconds.into());
            lag.hear(Found { seconds, later_ms }, at);
            let told = &lag.told;
            assert_eq!((told.seconds, told.later_ms), (seconds, later_ms));
            told.is_over
        };
        assert!(!hear(5, None));
        assert!(!hear(20, Some(5.4)));
        // What was found may turn out to be nothing.
        assert!(!hear(119, None));
        assert!(hear(120, Some(5.5)));
        assert_eq!(
            (lag.told.of, lag.told.after),
            (source("hall"), source("voice"))
        );
    }

    #[test]
    fn of_two_that_hear_nothing_together_nothing_is_told() {
        let mut comparison = Comparison::new(96_000).unwrap();
        let found = listen(&mut comparison, 30, |at| noise(at + 90_000_000));
        assert_eq!(found.later_ms, None);
        assert!(found.seconds >= 29);
    }
}
