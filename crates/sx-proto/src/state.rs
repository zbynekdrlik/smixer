//! What the operator sets: faders, mutes, pans, the chosen sources and what
//! was corrected on them.

use std::collections::BTreeMap;

use crate::DeviceSettings;
use serde::{Deserialize, Serialize};

use crate::desk::{Desk, InsertId, Place, PluginId, SourceView, StripView};

/// The highest a fader goes, in dB, as in Ableton Live.
pub const FADER_MAX_DB: f64 = 6.0;
/// At this level and under it a fader is closed.
pub const FADER_MIN_DB: f64 = -90.0;
/// What a source's level may be corrected by.
pub const TRIM_DB: (f64, f64) = (-60.0, 40.0);
/// AUTO adds at most so much to a trim, in dB, or takes it away.
pub const AUTO_DB: f64 = 6.0;
/// The same as long as it is known that somebody speaks into this microphone and
/// into no other one: enough for another microphone, or for one whose gain was
/// changed.
pub const ALONE_DB: f64 = 20.0;
/// HOLD makes what comes to a submaster's devices at most so much louder, or
/// softer, in dB.
pub const LEAD_DB: f64 = 12.0;
/// What is so far under the point, in LU, AUTO leaves alone: it is what others
/// spill into an open microphone.
pub const SPILL_LU: f64 = 10.0;
/// What a strip's or a submaster's plug-ins may be tuned for, in LUFS. Under the
/// lowest the engine takes a sound for a pause and tells no loudness.
pub const POINT_LUFS: (f64, f64) = (-40.0, 0.0);
/// How much later or earlier than the others a source may arrive.
pub const LATE_MS: (f64, f64) = (-1000.0, 5000.0);

/// Everything the operator sets, by the ids of the site file, so that it
/// outlives a change of the site.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub strips: BTreeMap<String, StripState>,
    pub submasters: BTreeMap<String, SubmasterState>,
    pub listen: Listen,
    /// Our own devices that were set to something else than the site file says.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<DeviceSet>,
    /// What plug-ins learned here.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub learned: Vec<Learned>,
}

impl State {
    /// The place of the source that is heard among the strip's sources.
    #[must_use]
    pub fn chosen(&self, strip: &StripView) -> usize {
        let set = self.strips.get(&strip.id);
        let place = set.and_then(|set| strip.sources.iter().position(|s| s.id == set.source));
        place.unwrap_or(0)
    }

    fn source(&self, strip: &str, source: &str) -> Option<&SourceState> {
        self.strips.get(strip)?.sources.get(source)
    }

    /// How late a source arrives: what was set, or else what the site says.
    #[must_use]
    pub fn late_ms(&self, strip: &str, source: &SourceView) -> f64 {
        let set = self.source(strip, &source.id);
        set.and_then(|set| set.late_ms).unwrap_or(source.late_ms)
    }

    /// A source's trim: what was set, or else what the site says.
    #[must_use]
    pub fn trim_db(&self, strip: &str, source: &SourceView) -> f64 {
        let set = self.source(strip, &source.id);
        set.and_then(|set| set.trim_db).unwrap_or(source.trim_db)
    }

    /// The strips that are open: neither they nor their submasters are muted or
    /// closed. One that was closed just now can still be heard for a moment.
    /// `None` when this is not the state of `desk`.
    #[must_use]
    pub fn open<'a>(&self, desk: &'a Desk) -> Option<Vec<&'a str>> {
        let mut open = Vec::new();
        for strip in &desk.strips {
            let set = self.strips.get(&strip.id)?;
            let submaster = self.submasters.get(&strip.submaster)?;
            let is_open = !set.muted && set.fader_db > FADER_MIN_DB;
            if is_open && !submaster.muted && submaster.fader_db > FADER_MIN_DB {
                open.push(strip.id.as_str());
            }
        }
        Some(open)
    }
}

/// What a device of ours was set to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviceSet {
    pub insert: InsertId,
    /// What the site file said when it was set. Once that is replaced, the new
    /// settings there count, as with a plug-in's.
    pub from: DeviceSettings,
    pub settings: DeviceSettings,
    pub on: bool,
}

/// A plug-in learned from the sound that came to it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Learned {
    pub plugin: PluginId,
    /// A mark of the settings the site file had for it then. Once those are
    /// replaced, the new ones count, and nothing is known of them.
    pub from: String,
    /// When, in seconds since 1970.
    pub at: u64,
    /// How loud the sound came to the first insert of its place meanwhile, in
    /// LUFS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lufs: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StripState {
    /// In dB, [`FADER_MIN_DB`] being closed.
    pub fader_db: f64,
    /// From -1 (left) to 1 (right).
    pub pan: f64,
    pub muted: bool,
    /// The id of the source that is heard.
    pub source: String,
    /// What was set on its sources, for those where it is not what the site
    /// file says.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sources: BTreeMap<String, SourceState>,
    /// How loud the sound shall come to its inserts, in LUFS: what they were
    /// tuned for. Nothing: nobody said it yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub point_lufs: Option<f64>,
    /// AUTO: the mixer holds the sound on its point by itself, within
    /// [`AUTO_DB`] of the trim.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto: bool,
}

/// What was set on a source; the site file says the rest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SourceState {
    /// What its level is corrected by, in dB.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trim_db: Option<f64>,
    /// How much later than the others it arrives, in milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub late_ms: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SubmasterState {
    /// In dB, [`FADER_MIN_DB`] being closed.
    pub fader_db: f64,
    pub muted: bool,
    /// As [`StripState::point_lufs`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub point_lufs: Option<f64>,
    /// HOLD is off: how loud it is in the stream is led by hand, and by nobody
    /// else ([`crate::ToEngine::Lead`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_hand: bool,
}

/// What the operator's headphones get.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "what", content = "id")]
pub enum Listen {
    /// The stream, as it is sent.
    #[default]
    Stream,
    /// A strip before its fader, so a muted one can be heard too.
    Strip(String),
    /// A submaster before its fader.
    Submaster(String),
    /// The sound at `at` behind the first `behind` of its inserts; 0 is before
    /// them all. Of a source: also of one that is not chosen.
    Inside { at: Place, behind: usize },
    /// The sound at `at` before all of its inserts, or behind them, with the
    /// louder of the two brought down to the other: to hear what they do besides
    /// making it louder. Of strips and submasters; those of the source that is
    /// heard are the first ones of its strip.
    Alike { at: Place, behind: bool },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_set_wins_over_the_site() {
        let source = |id: &str, late_ms| SourceView {
            id: id.into(),
            trim_db: 1.0,
            late_ms,
            ..SourceView::default()
        };
        let strip = StripView {
            id: "voice".into(),
            sources: vec![source("cable", 0.0), source("radio", 169.0)],
            ..StripView::default()
        };
        let radio = SourceState {
            trim_db: Some(-3.0),
            late_ms: Some(170.0),
        };
        let voice = StripState {
            auto: false,
            fader_db: 0.0,
            pan: 0.0,
            muted: false,
            source: "radio".into(),
            sources: [("radio".to_owned(), radio)].into(),
            point_lufs: None,
        };
        let state = State {
            strips: [("voice".to_owned(), voice)].into(),
            ..State::default()
        };
        assert_eq!(state.chosen(&strip), 1);
        assert_eq!(State::default().chosen(&strip), 0);
        let of = |source| {
            (
                state.late_ms("voice", source),
                state.trim_db("voice", source),
            )
        };
        let told: Vec<_> = strip.sources.iter().map(of).collect();
        assert_eq!(told, [(0.0, 1.0), (170.0, -3.0)]);
    }

    #[test]
    fn heard_is_what_is_open_all_the_way_to_the_stream() {
        let strip = |id: &str, submaster: &str| StripView {
            id: id.into(),
            submaster: submaster.into(),
            ..StripView::default()
        };
        let desk = Desk {
            strips: vec![strip("voice", "speech"), strip("band", "music")],
            ..Desk::default()
        };
        let set = StripState {
            fader_db: -20.0,
            pan: 0.0,
            muted: false,
            source: "cable".into(),
            sources: BTreeMap::new(),
            point_lufs: None,
            auto: false,
        };
        let sum = SubmasterState {
            fader_db: 0.0,
            muted: false,
            point_lufs: None,
            by_hand: false,
        };
        let open = State {
            strips: ["voice", "band"].map(|id| (id.into(), set.clone())).into(),
            submasters: ["speech", "music"]
                .map(|id| (id.into(), sum.clone()))
                .into(),
            ..State::default()
        };
        assert_eq!(open.open(&desk), Some(vec!["voice", "band"]));
        let closed = |close: fn(&mut StripState, &mut SubmasterState)| {
            let mut state = open.clone();
            let band = state.strips.get_mut("band").unwrap();
            close(band, state.submasters.get_mut("music").unwrap());
            assert_eq!(state.open(&desk), Some(vec!["voice"]));
        };
        closed(|band, _| band.muted = true);
        closed(|band, _| band.fader_db = FADER_MIN_DB);
        closed(|_, music| music.muted = true);
        closed(|_, music| music.fader_db = FADER_MIN_DB);
        // Nobody may take what is not known for silence.
        let mut other = open.clone();
        other.submasters.remove("music");
        assert_eq!(other.open(&desk), None);
        assert_eq!(State::default().open(&desk), None);
    }

    #[test]
    fn everything_can_be_moved_both_ways_from_where_it_is() {
        for (from, to) in [(FADER_MIN_DB, FADER_MAX_DB), TRIM_DB, LATE_MS] {
            assert!((from..to).contains(&-1.0) && (from..to).contains(&1.0));
        }
        assert!((POINT_LUFS.0..POINT_LUFS.1).contains(&-23.0));
    }
}
