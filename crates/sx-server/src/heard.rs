//! Which strips can be heard in the stream, for whoever must know that it is
//! only this one. A fader acts on sound that is on its way still: what passed it
//! before a mute reaches the stream after that.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use sx_proto::{Desk, DeviceState};

use crate::engine::Told;

/// Beside the whole way through the mixer: the ramp of a mute and the
/// receiver's own wait.
const MORE_MS: f64 = 100.0;

/// The strips that let nothing through, and since when that is known.
#[derive(Clone, Default)]
pub struct Closed(BTreeMap<String, Instant>);

impl Closed {
    /// Only the strips `open` let something through at `now`. One that does not
    /// the first time may have been closed just before it.
    fn set(&mut self, now: Instant, desk: &Desk, open: &[&str]) {
        self.0.retain(|strip, _| !open.contains(&&**strip));
        for strip in &desk.strips {
            if !open.contains(&&*strip.id) {
                self.0.entry(strip.id.clone()).or_insert(now);
            }
        }
    }
}

impl Told {
    /// The strips that let something through: they are open, and nothing keeps
    /// them silent.
    fn open(&self) -> Option<Vec<&str>> {
        let mut open = self.state.as_ref()?.open(self.desk.as_ref()?)?;
        if let Some(status) = &self.status {
            open.retain(|strip| !status.silenced.contains_key(*strip));
        }
        Some(open)
    }

    /// The state or the status came at `now`.
    pub fn close(&mut self, now: Instant) {
        let mut closed = std::mem::take(&mut self.closed);
        if let Some(desk) = &self.desk {
            closed.set(now, desk, &self.open().unwrap_or_default());
        }
        self.closed = closed;
    }

    /// The strips that can be heard in the stream at `now`: those that are open,
    /// and those whose last sound may not have left yet. `None` when nobody
    /// knows, and when nothing is sent.
    pub fn heard(&self, now: Instant) -> Option<Vec<&str>> {
        let dante = self.status.as_ref()?.dante.as_ref()?;
        if dante.state != DeviceState::Running || !dante.clock {
            return None;
        }
        let desk = self.desk.as_ref()?;
        let open = self.open()?;
        let way = Duration::try_from_secs_f64((desk.total_ms + MORE_MS) / 1000.0).ok()?;
        let leaves = |strip: &str| {
            let since = self.closed.0.get(strip);
            since.is_some_and(|since| now.saturating_duration_since(*since) < way)
        };
        let strips = desk.strips.iter().map(|strip| &*strip.id);
        Some(
            strips
                .filter(|strip| open.contains(strip) || leaves(strip))
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use sx_proto::{
        DanteStatus, FADER_MIN_DB, Silenced, State, Status, StripState, StripView, SubmasterState,
        SubmasterView,
    };

    use super::*;

    const MS: Duration = Duration::from_millis(1);

    fn desk() -> Desk {
        let strip = |id: &str| StripView {
            id: id.into(),
            submaster: "all".into(),
            ..StripView::default()
        };
        Desk {
            total_ms: 500.0,
            strips: vec![strip("voice"), strip("band"), strip("hall")],
            submasters: vec![SubmasterView {
                id: "all".into(),
                ..SubmasterView::default()
            }],
            ..Desk::default()
        }
    }

    /// The state with these strips open.
    fn open(strips: &[&str]) -> State {
        let of = |strip: &StripView| StripState {
            fader_db: 0.0,
            pan: 0.0,
            muted: !strips.contains(&&*strip.id),
            source: String::new(),
            sources: BTreeMap::new(),
            auto: false,
            point_lufs: None,
        };
        let all = SubmasterState {
            fader_db: 0.0,
            muted: false,
            point_lufs: None,
            by_hand: false,
        };
        State {
            strips: (desk().strips.iter())
                .map(|strip| (strip.id.clone(), of(strip)))
                .collect(),
            submasters: [("all".to_owned(), all)].into(),
            ..State::default()
        }
    }

    fn told() -> Told {
        Told {
            desk: Some(desk()),
            status: Some(Status {
                dante: Some(DanteStatus {
                    state: DeviceState::Running,
                    clock: true,
                    ..DanteStatus::default()
                }),
                ..Status::default()
            }),
            ..Told::default()
        }
    }

    impl Told {
        fn comes(&mut self, now: Instant, state: State) {
            self.state = Some(state);
            self.close(now);
        }

        /// The strip `voice` is kept silent from `now` on, or not any more.
        fn silence(&mut self, now: Instant, is_silent: bool) {
            let why = is_silent.then(|| ("voice".to_owned(), Silenced::Runs));
            self.status.as_mut().unwrap().silenced = why.into_iter().collect();
            self.close(now);
        }
    }

    #[test]
    fn a_strip_is_heard_for_the_whole_way_after_it_was_closed() {
        let begun = Instant::now();
        let mut told = told();
        // Of what was closed already nobody knows since when.
        told.comes(begun, open(&["voice", "band"]));
        let all = ["voice", "band", "hall"];
        assert_eq!(told.heard(begun).unwrap(), all);
        assert_eq!(told.heard(begun + 599 * MS).unwrap(), all);
        assert_eq!(told.heard(begun + 600 * MS).unwrap(), ["voice", "band"]);

        let muted = begun + 1000 * MS;
        told.comes(muted, open(&["band"]));
        // It is not closed anew by whatever else is changed.
        told.comes(muted + 300 * MS, open(&["band"]));
        assert_eq!(told.heard(muted + 599 * MS).unwrap(), ["voice", "band"]);
        assert_eq!(told.heard(muted + 600 * MS).unwrap(), ["band"]);

        // Opened, it is there at once, and its next mute counts from its own time.
        let again = muted + 1000 * MS;
        told.comes(again, open(&["voice", "band"]));
        assert_eq!(told.heard(again).unwrap(), ["voice", "band"]);
        told.comes(again + 100 * MS, open(&["band"]));
        assert_eq!(told.heard(again + 699 * MS).unwrap(), ["voice", "band"]);
        assert_eq!(told.heard(again + 700 * MS).unwrap(), ["band"]);
    }

    #[test]
    fn what_is_kept_silent_is_heard_as_long_as_after_a_mute() {
        let begun = Instant::now();
        let mut told = told();
        told.comes(begun, open(&["voice", "band"]));
        let silent = begun + 1000 * MS;
        told.silence(silent, true);
        assert_eq!(told.heard(silent + 599 * MS).unwrap(), ["voice", "band"]);
        assert_eq!(told.heard(silent + 600 * MS).unwrap(), ["band"]);
        // It says so again and again.
        told.silence(silent + 500 * MS, true);
        assert_eq!(told.heard(silent + 600 * MS).unwrap(), ["band"]);
        let again = silent + 1000 * MS;
        told.silence(again, false);
        assert_eq!(told.heard(again).unwrap(), ["voice", "band"]);
    }

    #[test]
    fn a_closed_submaster_and_a_fader_at_its_bottom_let_nothing_through() {
        let begun = Instant::now();
        let later = begun + 600 * MS;
        let mut one = told();
        let mut state = open(&["voice", "band"]);
        state.strips.get_mut("voice").unwrap().fader_db = FADER_MIN_DB;
        one.comes(begun, state);
        assert_eq!(one.heard(later).unwrap(), ["band"]);
        let mut none = told();
        let mut state = open(&["voice"]);
        state.submasters.get_mut("all").unwrap().muted = true;
        none.comes(begun, state);
        assert_eq!(none.heard(later).unwrap(), [""; 0]);
    }

    #[test]
    fn nobody_knows_it_while_nothing_is_sent() {
        let now = Instant::now();
        let mut there = told();
        there.comes(now, open(&["voice"]));
        let without = |change: fn(&mut Told)| {
            let mut told = there.clone();
            change(&mut told);
            told.heard(now).map(|heard| heard.len())
        };
        assert_eq!(without(|told| told.status = None), None);
        assert_eq!(without(|told| told.state = None), None);
        assert_eq!(without(|told| told.desk = None), None);
        let with = |change: fn(&mut DanteStatus)| {
            let mut told = there.clone();
            change(told.status.as_mut().unwrap().dante.as_mut().unwrap());
            told.heard(now).map(|heard| heard.len())
        };
        assert_eq!(with(|_| ()), Some(3));
        assert_eq!(with(|dante| dante.clock = false), None);
        assert_eq!(with(|dante| dante.state = DeviceState::Waiting), None);
        assert_eq!(with(|dante| dante.state = DeviceState::Retrying), None);
    }
}
