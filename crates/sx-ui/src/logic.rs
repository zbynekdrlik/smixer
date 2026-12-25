//! What the page says, worked out from what the engine tells. Nothing here
//! needs a browser.

pub mod knobs;

use sx_proto::{
    ChainState, ChainStatus, Desk, DeviceSettings, FADER_MAX_DB, FADER_MIN_DB, Health, InsertId,
    InsertView, Listen, Place, SILENCE_DB, ServerView, SourceView, State, Status, StripView,
    Values,
};

/// The lowest place of a fader on the page; there it is closed.
pub const FADER_BOTTOM: f64 = -60.0;

/// The parts of the time from a source to the stream, in milliseconds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Way {
    /// It arrives later than the others by this.
    pub late: f64,
    /// The network and our own devices.
    pub net: f64,
    /// What smixer adds, before the strip's fader and behind it. Less than
    /// nothing: it is heard too late by that.
    pub wait: f64,
    /// The plug-ins.
    pub plugins: f64,
    /// All of it together, as it is to be.
    pub total: f64,
}

impl Way {
    /// A part in percent of the whole.
    #[must_use]
    pub fn percent(&self, part: f64) -> f64 {
        if self.total > 0.0 {
            (part / self.total * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        }
    }

    #[must_use]
    pub fn is_too_late(&self) -> bool {
        self.wait < 0.0
    }
}

/// How late a source arrives: what was set, or else what the site says.
#[must_use]
pub fn late_ms(state: &State, strip: &str, source: &SourceView) -> f64 {
    let set = state.strips.get(strip);
    let set = set.and_then(|strip| strip.sources.get(&source.id));
    set.and_then(|set| set.late_ms).unwrap_or(source.late_ms)
}

/// A source's trim: what was set, or else what the site says.
#[must_use]
pub fn trim_db(state: &State, strip: &str, source: &SourceView) -> f64 {
    let set = state.strips.get(strip);
    let set = set.and_then(|strip| strip.sources.get(&source.id));
    set.and_then(|set| set.trim_db).unwrap_or(source.trim_db)
}

/// The place of the source that is heard among the strip's sources.
#[must_use]
pub fn chosen(state: &State, strip: &StripView) -> usize {
    let set = state.strips.get(&strip.id);
    let place = set.and_then(|set| strip.sources.iter().position(|s| s.id == set.source));
    place.unwrap_or(0)
}

/// The way of the source `nth` of the strip `place`; `None` while the engine
/// does not know it.
#[must_use]
pub fn way(desk: &Desk, state: &State, status: &Status, place: usize, nth: usize) -> Option<Way> {
    let strip = desk.strips.get(place)?;
    let source = strip.sources.get(nth)?;
    let before = *status.waits_ms.get(place)?.get(nth)?;
    // An engine before 0.8.0 holds nothing and says nothing of it.
    let held = status.held_ms.get(place).copied().unwrap_or(0.0);
    let on_the_way = |at: &Place| match at {
        Place::Source {
            strip: s,
            source: x,
        } => *s == strip.id && *x == source.id,
        Place::Strip(id) => *id == strip.id,
        Place::Submaster(id) => *id == strip.submaster,
    };
    let chains = status.chains.iter();
    let plugins: f64 = chains
        .filter(|chain| on_the_way(&chain.insert.at))
        .map(|chain| chain.latency_ms)
        .sum();
    let late = late_ms(state, &strip.id, source);
    Some(Way {
        late,
        net: (desk.total_ms - late - before - held - plugins).max(0.0),
        // What waits behind the fader makes nobody punctual.
        wait: if before < 0.0 { before } else { before + held },
        plugins,
        total: desk.total_ms,
    })
}

/// A plug-in's name without its maker's prefix.
#[must_use]
pub fn short(name: &str) -> &str {
    name.split_once(':').map_or(name, |(_, short)| short).trim()
}

/// How a device of ours is called.
#[must_use]
pub fn named(insert: &InsertView) -> &'static str {
    match insert {
        InsertView::Plugins { .. } => "Plug-ins",
        InsertView::Gate { keyed: false, .. } => "Gate",
        InsertView::Gate { keyed: true, .. } => "Ducking",
        InsertView::Compressor { .. } => "Compressor",
        InsertView::BrickWall { .. } => "Brick wall",
        InsertView::Equaliser { .. } => "Equaliser",
    }
}

/// How a device is doing, for its mark on a track.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Doing {
    Works,
    /// Taken out of the sound.
    Out,
    /// A plug-in that does not run, or not yet.
    Fails,
}

/// Every device at `place`, plug-ins one by one: its name, and how it is doing.
#[must_use]
pub fn devices(
    desk: &Desk,
    state: &State,
    status: Option<&Status>,
    place: &Place,
) -> Vec<(String, Doing)> {
    let inserts = desk.inserts(place).iter().enumerate();
    let of = inserts.map(|(nth, insert)| {
        let id = InsertId {
            at: place.clone(),
            nth,
        };
        let InsertView::Plugins { names } = insert else {
            let on = device(state, &id, insert).is_none_or(|(_, on)| on);
            let doing = if on { Doing::Works } else { Doing::Out };
            return vec![(named(insert).to_owned(), doing)];
        };
        let doing = match status.and_then(|status| chain(status, &id)) {
            Some(chain) if chain.state == ChainState::Running => Doing::Works,
            Some(chain) if chain.state == ChainState::Off => Doing::Out,
            _ => Doing::Fails,
        };
        let names = names.iter();
        names.map(|name| (short(name).to_owned(), doing)).collect()
    });
    of.flatten().collect()
}

/// What a device of ours is set to, and whether it is in the sound; `None` for
/// plug-ins, and from an engine that does not tell it.
#[must_use]
pub fn device(state: &State, id: &InsertId, insert: &InsertView) -> Option<(DeviceSettings, bool)> {
    let set = state.devices.iter().find(|set| set.insert == *id);
    set.map(|set| (set.settings.clone(), set.on))
        .or_else(|| Some((insert.site()?, true)))
}

/// Where the level inside a path is told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Told {
    /// Before and behind the insert of this number.
    Before(usize),
    Behind(usize),
    Source(usize, usize),
    Strip(usize),
    Submaster(usize),
}

/// Where the level at `at` behind the first `behind` of its inserts is told.
#[must_use]
pub fn told(desk: &Desk, at: &Place, behind: usize) -> Option<Told> {
    if let Some(first) = desk.all_inserts().position(|(id, _)| id.at == *at) {
        return Some(match behind.checked_sub(1) {
            None => Told::Before(first),
            Some(nth) => Told::Behind(first + nth),
        });
    }
    let strip = |id: &String| desk.strips.iter().position(|strip| strip.id == *id);
    match at {
        Place::Source { strip: id, source } => {
            let place = strip(id)?;
            let mut sources = desk.strips[place].sources.iter();
            Some(Told::Source(place, sources.position(|s| s.id == *source)?))
        }
        Place::Strip(id) => strip(id).map(Told::Strip),
        Place::Submaster(id) => {
            let mut submasters = desk.submasters.iter();
            submasters.position(|s| s.id == *id).map(Told::Submaster)
        }
    }
}

impl Told {
    /// The level there; nothing while it is not told.
    #[must_use]
    pub fn level(self, values: &Values) -> [f32; 2] {
        let level = match self {
            Self::Before(nth) => values.inserts.get(nth).map(|insert| insert.before),
            Self::Behind(nth) => values.inserts.get(nth).map(|insert| insert.behind),
            Self::Source(place, nth) => (values.strips.get(place))
                .and_then(|strip| strip.sources.get(nth))
                .copied(),
            Self::Strip(place) => values.strips.get(place).and_then(|s| s.sound.before),
            Self::Submaster(nth) => values.submasters.get(nth).and_then(|s| s.before),
        };
        level.unwrap_or([SILENCE_DB; 2])
    }
}

/// What the headphones get, in words.
#[must_use]
pub fn heard(desk: &Desk, listen: &Listen) -> String {
    let strip = |id: &String| {
        let found = desk.strips.iter().find(|strip| strip.id == *id);
        found.map_or(id, |strip| &strip.name).clone()
    };
    let submaster = |id: &String| {
        let found = desk.submasters.iter().find(|group| group.id == *id);
        found.map_or(id, |group| &group.name).clone()
    };
    match listen {
        Listen::Stream => "the stream".into(),
        Listen::Strip(id) => strip(id),
        Listen::Submaster(id) => submaster(id),
        Listen::Inside { at, behind } => {
            let name = match at {
                Place::Source { strip: id, .. } | Place::Strip(id) => strip(id),
                Place::Submaster(id) => submaster(id),
            };
            format!("{name}, {}", inside(desk.inserts(at), *behind))
        }
    }
}

/// A place between the devices, in words.
#[must_use]
pub fn inside(inserts: &[InsertView], behind: usize) -> String {
    match behind.checked_sub(1).and_then(|nth| inserts.get(nth)) {
        None => "before the devices".into(),
        Some(InsertView::Plugins { names }) => {
            let names: Vec<_> = names.iter().map(|name| short(name)).collect();
            format!("behind {}", names.join(" and "))
        }
        Some(insert) => format!("behind the {}", named(insert).to_lowercase()),
    }
}

/// How the chain of plug-ins at `insert` is.
#[must_use]
pub fn chain<'a>(status: &'a Status, insert: &InsertId) -> Option<&'a ChainStatus> {
    status.chains.iter().find(|chain| chain.insert == *insert)
}

/// Whether sound comes from the network for all channels of a source; `None`
/// while the device does not run.
#[must_use]
pub fn arrives(status: &Status, source: &SourceView) -> Option<bool> {
    let dante = status.dante.as_ref()?;
    let mut channels = source.channels.iter();
    Some(channels.all(|label| {
        let mut receive = dante.receive.iter();
        receive.any(|channel| channel.label == *label && channel.receiving)
    }))
}

/// Milliseconds as they are written.
#[must_use]
pub fn ms(value: f64) -> String {
    // No "-0.0".
    format!("{:.1} ms", (value * 10.0).round() / 10.0 + 0.0)
}

/// A gain in dB as it is written, with its sign.
#[must_use]
pub fn gain(db: f64) -> String {
    if db <= FADER_MIN_DB {
        return "off".into();
    }
    let db = (db * 10.0).round() / 10.0 + 0.0;
    if db > 0.0 {
        format!("+{db:.1} dB")
    } else {
        format!("{db:.1} dB")
    }
}

/// A level or a loudness; a dash for nothing.
#[must_use]
pub fn number(value: Option<f32>) -> String {
    match value {
        Some(value) if value > SILENCE_DB => format!("{value:.1}"),
        _ => "-".into(),
    }
}

/// Where a pan stands.
#[must_use]
pub fn pan(value: f64) -> String {
    let percent = (value * 50.0).round();
    if percent == 0.0 {
        "centre".into()
    } else {
        format!(
            "{} {}",
            percent.abs(),
            if percent < 0.0 { "L" } else { "R" }
        )
    }
}

/// The fader of a slider's place.
#[must_use]
pub fn fader_db(slider: f64) -> f64 {
    if slider <= FADER_BOTTOM {
        FADER_MIN_DB
    } else {
        slider.min(FADER_MAX_DB)
    }
}

/// How much of a meter is lit, from 0 to 1: 60 dB up to full scale.
#[must_use]
pub fn lit(peak: [f32; 2]) -> f32 {
    ((peak[0].max(peak[1]) + 60.0) / 60.0).clamp(0.0, 1.0)
}

/// One step further from `value`, on the grid of the steps, within `range`.
#[must_use]
pub fn step(value: f64, by: f64, (from, to): (f64, f64)) -> f64 {
    let size = by.abs();
    let on_grid = if by.is_sign_positive() {
        (value / size + 1e-6).floor()
    } else {
        (value / size - 1e-6).ceil()
    };
    ((on_grid + by.signum()) * size).clamp(from, to)
}

/// A number as somebody typed it, within `range`; a comma is a point too.
#[must_use]
pub fn read(text: &str, (from, to): (f64, f64)) -> Option<f64> {
    let value: f64 = text.trim().replace(',', ".").parse().ok()?;
    value.is_finite().then(|| value.clamp(from, to))
}

/// A time in its two biggest units.
#[must_use]
pub fn for_time(seconds: u64) -> String {
    let (minutes, hours, days) = (seconds / 60, seconds / 3_600, seconds / 86_400);
    if days > 0 {
        format!("{days} d {} h", hours % 24)
    } else if hours > 0 {
        format!("{hours} h {} min", minutes % 60)
    } else if minutes > 0 {
        format!("{minutes} min {} s", seconds % 60)
    } else {
        format!("{seconds} s")
    }
}

/// The headline: how it is, in two or three words, and its colour's name.
#[must_use]
pub fn headline(server: &ServerView, status: Option<&Status>) -> (&'static str, &'static str) {
    let Some(status) = status.filter(|_| server.engine.is_some()) else {
        return ("bad", "ENGINE DOES NOT RUN");
    };
    if !status.power {
        return ("off", "SWITCHED OFF");
    }
    if status.dante.is_none() {
        return ("warn", "STARTING");
    }
    match status.health {
        Health::Ok => ("ok", "ALL IS WELL"),
        Health::Warn => ("warn", "LOOK HERE"),
        Health::Bad => ("bad", "SOMETHING IS WRONG"),
    }
}

/// How many plug-ins run of how many: chains as they are, plug-ins counted.
#[must_use]
pub fn plugins(desk: &Desk, status: &Status) -> (usize, usize) {
    let count = |insert: &InsertView| match insert {
        InsertView::Plugins { names } => names.len(),
        _ => 0,
    };
    let of = |id: &InsertId| desk.inserts(&id.at).get(id.nth).map_or(0, count);
    let running = status
        .chains
        .iter()
        .filter(|chain| matches!(chain.state, ChainState::Running | ChainState::Off));
    (
        running.map(|chain| of(&chain.insert)).sum(),
        status.chains.iter().map(|chain| of(&chain.insert)).sum(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use sx_proto::{DanteStatus, EngineView, Receiving, SourceState, StripState, SubmasterView};

    fn chain_at(at: Place, state: ChainState, latency_ms: f64) -> ChainStatus {
        ChainStatus {
            insert: InsertId { at, nth: 0 },
            state,
            latency_ms,
            problem: None,
            restarts: 0,
            missed: 0,
        }
    }

    fn radio() -> Place {
        Place::Source {
            strip: "voice".into(),
            source: "radio".into(),
        }
    }

    /// One strip with a cable and a radio, plug-ins everywhere.
    fn desk() -> Desk {
        let plugins = |names: &[&str]| {
            vec![InsertView::Plugins {
                names: names.iter().map(|n| (*n).to_owned()).collect(),
            }]
        };
        let source = |id: &str, late_ms, inserts| SourceView {
            id: id.into(),
            name: id.into(),
            channels: vec![format!("{id} L"), format!("{id} R")],
            trim_db: 1.0,
            late_ms,
            inserts,
        };
        Desk {
            rate: 96_000,
            total_ms: 500.0,
            submasters: vec![SubmasterView {
                id: "speech".into(),
                inserts: plugins(&["smart:comp 2", "smart:limit"]),
                ..SubmasterView::default()
            }],
            strips: vec![StripView {
                id: "voice".into(),
                submaster: "speech".into(),
                inserts: plugins(&["smart:EQ 4"]),
                sources: vec![
                    source("cable", 0.0, vec![]),
                    source("radio", 169.0, plugins(&["smart:deess"])),
                ],
                ..StripView::default()
            }],
        }
    }

    fn state() -> State {
        let mut state = State::default();
        let changed = SourceState {
            trim_db: Some(-3.0),
            late_ms: Some(170.0),
        };
        let voice = StripState {
            fader_db: 0.0,
            pan: 0.0,
            muted: false,
            source: "radio".into(),
            sources: [("radio".to_owned(), changed)].into(),
            point_lufs: None,
        };
        state.strips.insert("voice".into(), voice);
        state
    }

    fn status() -> Status {
        let strip = Place::Strip("voice".into());
        let elsewhere = Place::Strip("choir".into());
        let speech = Place::Submaster("speech".into());
        Status {
            power: true,
            waits_ms: vec![vec![280.0, 40.0]],
            held_ms: vec![20.0],
            chains: vec![
                chain_at(radio(), ChainState::Running, 70.0),
                chain_at(strip, ChainState::Off, 50.0),
                chain_at(speech, ChainState::Failed, 100.0),
                chain_at(elsewhere, ChainState::Running, 1_000.0),
            ],
            dante: Some(DanteStatus {
                receive: ["cable L", "cable R", "radio L", "radio R"]
                    .map(|label| Receiving {
                        label: label.into(),
                        receiving: label != "radio R",
                        ..Receiving::default()
                    })
                    .into(),
                ..DanteStatus::default()
            }),
            ..Status::default()
        }
    }

    #[test]
    fn a_way_is_split_into_its_parts() {
        let (desk, state, status) = (desk(), state(), status());
        let of = |nth| way(&desk, &state, &status, 0, nth);
        assert_eq!(
            of(1),
            Some(Way {
                late: 170.0,
                net: 50.0,
                wait: 60.0,
                plugins: 220.0,
                total: 500.0
            })
        );
        // The cable does not go through the radio's own plug-ins.
        assert_eq!(of(0).map(|way| (way.plugins, way.net)), Some((150.0, 50.0)));
        assert_eq!(of(2), None);
        assert_eq!(way(&desk, &state, &Status::default(), 0, 0), None);
        // The network takes no more because a source comes too late, and one
        // that is just in time still waits behind the fader.
        for (before, held, wait) in [(-30.0, 90.0, -30.0), (0.0, 60.0, 60.0)] {
            let mut late = status.clone();
            late.waits_ms = vec![vec![280.0, before]];
            late.held_ms = vec![held];
            let radio = way(&desk, &state, &late, 0, 1);
            let radio = radio.map(|way| (way.net, way.wait));
            assert_eq!(radio, Some((50.0, wait)));
        }
        // The engine of a version before 0.8.0.
        let mut old = status;
        old.waits_ms = vec![vec![300.0, 60.0]];
        old.held_ms.clear();
        let radio = way(&desk, &state, &old, 0, 1);
        let radio = radio.map(|way| (way.net, way.wait));
        assert_eq!(radio, Some((50.0, 60.0)));
    }

    #[test]
    fn parts_are_shown_in_percent_of_the_whole() {
        let way = Way {
            wait: -1.0,
            total: 500.0,
            ..Way::default()
        };
        assert!(way.is_too_late());
        assert!(!Way::default().is_too_late());
        let percent = [50.0, -5.0, 900.0].map(|part| way.percent(part));
        assert_eq!(percent, [10.0, 0.0, 100.0]);
        assert_eq!(Way::default().percent(5.0), 0.0);
    }

    #[test]
    fn what_was_set_wins_over_the_site() {
        let (desk, state) = (desk(), state());
        let strip = &desk.strips[0];
        let [cable, radio] = &strip.sources[..] else {
            panic!("two sources");
        };
        assert_eq!(chosen(&state, strip), 1);
        assert_eq!(chosen(&State::default(), strip), 0);
        let of = |source| {
            (
                late_ms(&state, "voice", source),
                trim_db(&state, "voice", source),
            )
        };
        assert_eq!((of(cable), of(radio)), ((0.0, 1.0), (170.0, -3.0)));
    }

    #[test]
    fn a_source_arrives_when_all_its_channels_do() {
        let (desk, status) = (desk(), status());
        let sources = &desk.strips[0].sources;
        assert_eq!(arrives(&status, &sources[0]), Some(true));
        assert_eq!(arrives(&status, &sources[1]), Some(false));
        assert_eq!(arrives(&Status::default(), &sources[0]), None);
    }

    #[test]
    fn numbers_are_written_for_people() {
        assert_eq!(
            [ms(12.34), ms(-0.04), ms(500.0)],
            ["12.3 ms", "0.0 ms", "500.0 ms"]
        );
        assert_eq!(
            [gain(1.25), gain(0.0), gain(-0.04), gain(-6.0), gain(-90.0)],
            ["+1.3 dB", "0.0 dB", "0.0 dB", "-6.0 dB", "off"]
        );
        assert_eq!(
            [number(Some(-14.32)), number(Some(-120.0)), number(None)],
            ["-14.3", "-", "-"]
        );
        assert_eq!(
            [pan(0.0), pan(-1.0), pan(0.5), pan(0.004)],
            ["centre", "50 L", "25 R", "centre"]
        );
    }

    #[test]
    fn a_slider_at_its_end_closes_the_fader() {
        assert_eq!(
            [-60.0, -59.9, 0.0, 6.0, 7.0].map(fader_db),
            [-90.0, -59.9, 0.0, 6.0, 6.0]
        );
    }

    #[test]
    fn a_meter_shows_the_louder_side() {
        assert_eq!(lit([-120.0, -30.0]), 0.5);
        assert_eq!(lit([0.0, -30.0]), 1.0);
        assert_eq!(lit([3.0, 3.0]), 1.0);
        assert_eq!(lit([-120.0, -120.0]), 0.0);
    }

    #[test]
    fn steps_go_along_a_grid() {
        let range = (-10.0, 10.0);
        assert_eq!(step(2.0, 1.0, range), 3.0);
        assert_eq!(step(2.0, -1.0, range), 1.0);
        assert_eq!(step(2.3, 1.0, range), 3.0);
        assert_eq!(step(2.3, -1.0, range), 2.0);
        assert_eq!(step(-0.5, 0.5, range), 0.0);
        assert_eq!(step(0.3, 0.1, range), 0.4);
        assert_eq!(step(0.3, -0.1, range), 0.2);
        assert_eq!(step(10.0, 1.0, range), 10.0);
        assert_eq!(step(-9.7, -1.0, range), -10.0);
    }

    #[test]
    fn typed_numbers_are_read() {
        let read = |text| read(text, (-60.0, 40.0));
        assert_eq!(
            [read(" 1,5 "), read("-3"), read("99")],
            [Some(1.5), Some(-3.0), Some(40.0)]
        );
        assert_eq!([read(""), read("x"), read("NaN"), read("1 2")], [None; 4]);
    }

    #[test]
    fn times_are_told_in_two_units() {
        let told = [0, 59, 61, 3_599, 3_600, 7_325, 86_399, 90_000].map(for_time);
        assert_eq!(
            told,
            [
                "0 s",
                "59 s",
                "1 min 1 s",
                "59 min 59 s",
                "1 h 0 min",
                "2 h 2 min",
                "23 h 59 min",
                "1 d 1 h"
            ]
        );
    }

    #[test]
    fn the_headline_says_the_most_important_thing() {
        let running = ServerView {
            engine: Some(EngineView::default()),
            ..ServerView::default()
        };
        let say = |status: &Status| headline(&running, Some(status));
        let gone = ("bad", "ENGINE DOES NOT RUN");
        assert_eq!(headline(&ServerView::default(), Some(&status())), gone);
        assert_eq!(headline(&running, None), gone);
        assert_eq!(say(&Status::default()), ("off", "SWITCHED OFF"));
        let starting = Status {
            power: true,
            ..Status::default()
        };
        assert_eq!(say(&starting), ("warn", "STARTING"));
        for (health, class) in [
            (Health::Ok, "ok"),
            (Health::Warn, "warn"),
            (Health::Bad, "bad"),
        ] {
            let status = Status { health, ..status() };
            assert_eq!(say(&status).0, class);
        }
    }

    #[test]
    fn plug_ins_are_counted_not_chains() {
        assert_eq!(plugins(&desk(), &status()), (2, 4));
        let mut all = status();
        all.chains[2].state = ChainState::Starting;
        assert_eq!(plugins(&desk(), &all), (2, 4));
        all.chains[2].state = ChainState::Running;
        assert_eq!(plugins(&desk(), &all), (4, 4));
        assert_eq!(plugins(&Desk::default(), &all), (0, 0));
    }

    #[test]
    fn inserts_have_short_names() {
        let speech = &desk().submasters[0].inserts[0];
        assert_eq!(
            inside(std::slice::from_ref(speech), 1),
            "behind comp 2 and limit"
        );
        assert_eq!(short("Plain"), "Plain");
        let found = chain(
            &status(),
            &InsertId {
                at: radio(),
                nth: 0,
            },
        )
        .map(|c| c.latency_ms);
        assert_eq!(found, Some(70.0));
        assert_eq!(
            chain(
                &status(),
                &InsertId {
                    at: radio(),
                    nth: 1
                }
            ),
            None
        );
    }
}
