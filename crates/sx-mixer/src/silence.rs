//! The strips that are silent in the stream while something runs on another
//! machine: the cable that brings their sound brings something else then. The
//! server looks there and says what it found; here it is known how long that
//! holds. Whatever is gone, the server or that machine or the network, ends in
//! silence.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use sx_proto::{Desk, Service, Silenced};

/// So long the server's word holds. It says it twice a second.
const HOLDS: Duration = Duration::from_secs(2);

struct Guard {
    strip: String,
    service: Service,
    /// Whether it runs, and when that was said.
    word: Option<(Instant, bool)>,
    /// Why the strip is silent; nothing when its mute counts.
    why: Option<Silenced>,
}

impl Guard {
    fn why(&self, now: Instant) -> Option<Silenced> {
        let word = self.word;
        match word.filter(|(at, _)| now.saturating_duration_since(*at) < HOLDS) {
            Some((_, true)) => Some(Silenced::Runs),
            Some((_, false)) => None,
            None => Some(Silenced::Unknown),
        }
    }
}

/// All of these strips.
pub struct Guards(Vec<Guard>);

impl Guards {
    /// Those of `desk`. At first nobody knows.
    pub fn new(desk: &Desk) -> Self {
        let guard = |strip: &sx_proto::StripView| {
            Some(Guard {
                strip: strip.id.clone(),
                service: strip.silent_while.clone()?,
                word: None,
                why: Some(Silenced::Unknown),
            })
        };
        Self(desk.strips.iter().filter_map(guard).collect())
    }

    /// Takes the server's word on what keeps `strip` silent.
    pub fn hear(&mut self, now: Instant, strip: &str, runs: bool) {
        match self.0.iter_mut().find(|guard| guard.strip == strip) {
            Some(guard) => guard.word = Some((now, runs)),
            None => tracing::warn!(strip, "nothing keeps this strip silent"),
        }
    }

    /// Goes by what is known now. Whether that changed anything.
    pub fn settle(&mut self, now: Instant) -> bool {
        let mut changed = false;
        for guard in &mut self.0 {
            let why = guard.why(now);
            if why == guard.why {
                continue;
            }
            let (strip, Service { at, service, .. }) = (&guard.strip, &guard.service);
            match why {
                Some(Silenced::Runs) => {
                    tracing::info!(strip, service, at, "silent in the stream: it runs there");
                }
                Some(Silenced::Unknown) => {
                    tracing::warn!(
                        strip,
                        service,
                        at,
                        "silent in the stream: nobody knows whether it runs there"
                    );
                }
                None => tracing::info!(strip, service, at, "its mute counts: it does not run"),
            }
            guard.why = why;
            changed = true;
        }
        changed
    }

    /// Each of them, and whether it is silent.
    pub fn each(&self) -> impl Iterator<Item = (&str, bool)> {
        self.0.iter().map(|it| (&*it.strip, it.why.is_some()))
    }

    /// Those that are silent, and why.
    pub fn silenced(&self) -> BTreeMap<String, Silenced> {
        let silent = self.0.iter();
        let silent = silent.filter_map(|guard| Some((guard.strip.clone(), guard.why?)));
        silent.collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sx_proto::StripView;

    #[test]
    fn a_word_holds_for_two_seconds_and_without_one_it_is_silent() {
        let strip = |id: &str, silent_while| StripView {
            id: id.into(),
            silent_while,
            ..StripView::default()
        };
        let desk = Desk {
            strips: vec![
                strip("voice", None),
                strip("jack", Some(Service::default())),
            ],
            ..Desk::default()
        };
        let mut guards = Guards::new(&desk);
        let begin = Instant::now();
        let at = |ms| begin + Duration::from_millis(ms);
        let is = |guards: &Guards, why: Option<Silenced>| {
            let silent = why.map(|why| ("jack".to_owned(), why));
            assert_eq!(guards.silenced(), silent.into_iter().collect());
            let each: Vec<_> = guards.each().collect();
            assert_eq!(each, [("jack", why.is_some())]);
        };
        is(&guards, Some(Silenced::Unknown));
        assert!(!guards.settle(at(0)));

        guards.hear(at(0), "jack", false);
        // A strip that nothing keeps silent stays as it is.
        guards.hear(at(0), "voice", true);
        assert!(guards.settle(at(0)));
        is(&guards, None);
        assert!(!guards.settle(at(1_999)));
        is(&guards, None);
        assert!(guards.settle(at(2_000)));
        is(&guards, Some(Silenced::Unknown));

        guards.hear(at(3_000), "jack", true);
        assert!(guards.settle(at(3_000)));
        is(&guards, Some(Silenced::Runs));
        guards.hear(at(3_500), "jack", false);
        assert!(guards.settle(at(3_500)));
        is(&guards, None);
    }
}
