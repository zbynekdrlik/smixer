//! What the page says, worked out from what the engine tells. Nothing here
//! needs a browser.

pub mod input;
pub mod knobs;
pub mod map;
pub mod undo;
pub mod window;
pub mod words;

use sx_proto::{
    ChainState, ChainStatus, Desk, DeviceSettings, Health, InsertId, InsertView, Listen, Place,
    SILENCE_DB, ServerView, SourceView, State, Status, StripView, Values,
};

/// The parts of the time from a source to the stream, in milliseconds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Way {
    /// It arrives later than the others by this.
    pub late: f64,
    /// The network and the sound card.
    pub net: f64,
    /// What smixer adds before the source's devices. Less than nothing: it is
    /// heard too late by that.
    pub before: f64,
    /// What smixer adds behind the strip's fader, so that all faders act at the
    /// same moment.
    pub held: f64,
    /// The devices.
    pub devices: f64,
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
        self.before < 0.0
    }
}

/// How late the source `nth` of a strip arrives.
#[must_use]
pub fn late_ms_of(state: &State, strip: &StripView, nth: usize) -> f64 {
    let source = strip.sources.get(nth);
    source.map_or(0.0, |source| state.late_ms(&strip.id, source))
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
    let inserts = desk.all_inserts().filter(|(id, _)| on_the_way(&id.at));
    let devices: f64 = inserts
        .map(|(id, insert)| takes_ms(Some(status), &id, insert))
        .sum();
    let late = state.late_ms(&strip.id, source);
    Some(Way {
        late,
        net: (desk.total_ms - late - before - held - devices).max(0.0),
        before,
        held,
        devices,
        total: desk.total_ms,
    })
}

/// The name of a plug-in without its maker's word: `smart:comp 2` is `comp 2`,
/// and so is its file, `smartcomp2`.
#[must_use]
pub fn short(name: &str) -> String {
    let name = name.split_once(':').map_or(name, |(_, short)| short).trim();
    let rest = match name.split_at_checked(5) {
        Some((maker, rest)) if maker.eq_ignore_ascii_case("smart") && !rest.is_empty() => rest,
        _ => name,
    };
    let number = rest.trim_start_matches(char::is_alphabetic);
    let word = &rest[..rest.len() - number.len()];
    if !word.is_empty() && number.starts_with(|first: char| first.is_ascii_digit()) {
        format!("{word} {number}")
    } else {
        rest.to_owned()
    }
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

/// The name of an insert where there is little room.
#[must_use]
pub fn brief(insert: &InsertView) -> String {
    match insert {
        InsertView::Plugins { names } => {
            let names: Vec<_> = names
                .iter()
                .map(|name| short(name).to_uppercase())
                .collect();
            names.join(" + ")
        }
        InsertView::Gate { keyed: false, .. } => "GATE".into(),
        InsertView::Gate { keyed: true, .. } => "DUCK".into(),
        InsertView::Compressor { .. } => "COMP".into(),
        InsertView::BrickWall { .. } => "WALL".into(),
        InsertView::Equaliser { .. } => "EQ".into(),
    }
}

/// What a device takes, in milliseconds: a chain of plug-ins as it says itself,
/// one of ours its look-ahead.
#[must_use]
pub fn takes_ms(status: Option<&Status>, id: &InsertId, insert: &InsertView) -> f64 {
    match insert.site() {
        Some(ours) => ours.look_ahead_ms(),
        None => status
            .and_then(|status| chain(status, id))
            .map_or(0.0, |chain| chain.latency_ms),
    }
}

/// How a device is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Doing {
    Works,
    /// Taken out of the sound.
    Out,
    /// Plug-ins that are being loaded; the sound goes past them.
    Starts,
    /// Plug-ins that do not run, though they should.
    Fails,
    /// Nobody tells anything of the plug-ins: the mixer is off or does not
    /// answer.
    Rests,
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

/// The headline: how it is, in two or three words, and its colour's name. `off`
/// sounds do not come at their point, which is worth a word when nothing worse
/// is.
#[must_use]
pub fn headline(
    server: &ServerView,
    status: Option<&Status>,
    off: usize,
) -> (&'static str, String) {
    let said = |class, words: &str| (class, words.to_owned());
    let Some(status) = status.filter(|_| server.engine.is_some()) else {
        return said("bad", "ENGINE DOES NOT RUN");
    };
    if !status.power {
        return said("off", "SWITCHED OFF");
    }
    if status.dante.is_none() {
        return said("warn", "STARTING");
    }
    match (status.health, off) {
        (Health::Ok, 0) => said("ok", "ALL IS WELL"),
        (Health::Ok, 1) => said("warn", "1 INPUT OFF ITS POINT"),
        (Health::Ok, off) => ("warn", format!("{off} INPUTS OFF THEIR POINT")),
        (Health::Warn, _) => said("warn", "LOOK HERE"),
        (Health::Bad, _) => said("bad", "SOMETHING IS WRONG"),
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
pub(crate) mod tests {
    use super::*;
    use sx_proto::{
        DanteStatus, DeviceSet, EngineView, InsertValues, Receiving, SoundValues, SourceState,
        StripState, StripValues, SubmasterView,
    };

    fn chain_at(at: Place, state: ChainState, latency_ms: f64) -> ChainStatus {
        ChainStatus {
            insert: InsertId { at, nth: 0 },
            state,
            latency_ms,
            problem: None,
            restarts: 0,
            missed: 0,
            window: None,
        }
    }

    fn radio() -> Place {
        Place::Source {
            strip: "voice".into(),
            source: "radio".into(),
        }
    }

    /// One strip with a cable and a radio, plug-ins everywhere.
    pub(crate) fn desk() -> Desk {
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

    pub(crate) fn state() -> State {
        let mut state = State::default();
        let changed = SourceState {
            trim_db: Some(-3.0),
            late_ms: Some(170.0),
        };
        let voice = StripState {
            auto: false,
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

    /// A device of ours that looks 10 ms ahead.
    pub(crate) fn wall() -> InsertView {
        let settings = r#"{"threshold_db":-9.0,"ratio":null,"attack_ms":0.1,"release_ms":100.0,"look_ahead_ms":10.0}"#;
        InsertView::BrickWall {
            site: Some(serde_json::from_str(settings).unwrap()),
        }
    }

    /// It behind the plug-ins of the strip, taken out of the sound.
    pub(crate) fn out(wall: &InsertView) -> DeviceSet {
        let settings = wall.site().unwrap();
        DeviceSet {
            insert: InsertId {
                at: Place::Strip("voice".into()),
                nth: 1,
            },
            from: settings.clone(),
            settings,
            on: false,
        }
    }

    pub(crate) fn status() -> Status {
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
                before: 40.0,
                held: 20.0,
                devices: 220.0,
                total: 500.0
            })
        );
        // The cable does not go through the radio's own plug-ins.
        assert_eq!(of(0).map(|way| (way.devices, way.net)), Some((150.0, 50.0)));
        // What a device of ours takes is not the network's.
        let mut ours = desk.clone();
        ours.strips[0].inserts.push(wall());
        let with = way(&ours, &state, &status, 0, 0).unwrap();
        assert_eq!((with.devices, with.net), (160.0, 40.0));
        assert_eq!(of(2), None);
        assert_eq!(way(&desk, &state, &Status::default(), 0, 0), None);
        // The network takes no more because a source comes too late.
        let mut late = status.clone();
        late.waits_ms = vec![vec![280.0, -30.0]];
        late.held_ms = vec![90.0];
        let radio = way(&desk, &state, &late, 0, 1);
        let radio = radio.map(|way| (way.net, way.is_too_late()));
        assert_eq!(radio, Some((50.0, true)));
        // The engine of a version before 0.8.0.
        let mut old = status;
        old.waits_ms = vec![vec![300.0, 60.0]];
        old.held_ms.clear();
        let radio = way(&desk, &state, &old, 0, 1);
        let radio = radio.map(|way| (way.net, way.before, way.held));
        assert_eq!(radio, Some((50.0, 60.0, 0.0)));
    }

    #[test]
    fn parts_are_shown_in_percent_of_the_whole() {
        let way = Way {
            before: -1.0,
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
        let say = |status: &Status, off| headline(&running, Some(status), off);
        let is = |class, words: &str| (class, words.to_owned());
        let gone = is("bad", "ENGINE DOES NOT RUN");
        assert_eq!(headline(&ServerView::default(), Some(&status()), 1), gone);
        assert_eq!(headline(&running, None, 0), gone);
        assert_eq!(say(&Status::default(), 1), is("off", "SWITCHED OFF"));
        let starting = Status {
            power: true,
            ..Status::default()
        };
        assert_eq!(say(&starting, 1), is("warn", "STARTING"));
        for (health, off, class, words) in [
            (Health::Ok, 0, "ok", "ALL IS WELL"),
            (Health::Ok, 1, "warn", "1 INPUT OFF ITS POINT"),
            (Health::Ok, 3, "warn", "3 INPUTS OFF THEIR POINT"),
            (Health::Warn, 3, "warn", "LOOK HERE"),
            (Health::Bad, 3, "bad", "SOMETHING IS WRONG"),
        ] {
            let status = Status { health, ..status() };
            assert_eq!(say(&status, off), is(class, words));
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
    fn a_device_of_ours_is_as_the_site_says_until_it_is_set() {
        let (wall, mut state) = (wall(), state());
        let site = wall.site().unwrap();
        let of = |state: &State, nth| {
            let at = Place::Strip("voice".into());
            device(state, &InsertId { at, nth }, &wall)
        };
        assert_eq!(of(&state, 1), Some((site.clone(), true)));
        state.devices = vec![out(&wall)];
        assert_eq!(of(&state, 1), Some((site.clone(), false)));
        assert_eq!(of(&state, 0), Some((site, true)));
        let plugins = &desk().strips[0].inserts[0];
        let id = InsertId {
            at: Place::Strip("voice".into()),
            nth: 0,
        };
        assert_eq!(device(&state, &id, plugins), None);
    }

    #[test]
    fn a_level_in_a_path_is_told_beside_its_inserts() {
        let mut desk = desk();
        desk.strips[0].inserts.push(wall());
        let strip = |id: &str| Place::Strip(id.into());
        let speech = |id: &str| Place::Submaster(id.into());
        // Before them come those of the radio.
        for (at, behind, wanted) in [
            (radio(), 0, Told::Before(0)),
            (radio(), 1, Told::Behind(0)),
            (strip("voice"), 0, Told::Before(1)),
            (strip("voice"), 1, Told::Behind(1)),
            (strip("voice"), 2, Told::Behind(2)),
            (speech("speech"), 1, Told::Behind(3)),
        ] {
            assert_eq!(told(&desk, &at, behind), Some(wanted));
        }
        // Without inserts it is the level of the source, the strip or the group.
        desk.submasters[0].inserts.clear();
        desk.strips[0].inserts.clear();
        desk.strips[0].sources[1].inserts.clear();
        let mut choir = desk.strips[0].clone();
        choir.id = "choir".into();
        desk.strips.push(choir);
        let band = SubmasterView {
            id: "band".into(),
            ..SubmasterView::default()
        };
        desk.submasters.push(band);
        for (at, wanted) in [
            (radio(), Some(Told::Source(0, 1))),
            (strip("voice"), Some(Told::Strip(0))),
            (strip("choir"), Some(Told::Strip(1))),
            (strip("gone"), None),
            (speech("speech"), Some(Told::Submaster(0))),
            (speech("band"), Some(Told::Submaster(1))),
            (speech("gone"), None),
        ] {
            assert_eq!(told(&desk, &at, 0), wanted);
        }
    }

    #[test]
    fn a_level_is_read_where_it_is_told() {
        let sound = |db| SoundValues {
            before: Some([db, db - 1.0]),
            ..SoundValues::default()
        };
        let values = Values {
            strips: vec![StripValues {
                auto_db: 0.0,
                sound: sound(-20.0),
                sources: vec![[-30.0, -31.0], [-40.0, -41.0]],
            }],
            submasters: vec![sound(-50.0)],
            inserts: vec![InsertValues {
                before: [-60.0, -61.0],
                behind: [-70.0, -71.0],
                lowers_db: 0.0,
            }],
            ..Values::default()
        };
        for (told, db) in [
            (Told::Before(0), -60.0),
            (Told::Behind(0), -70.0),
            (Told::Source(0, 1), -40.0),
            (Told::Strip(0), -20.0),
            (Told::Submaster(0), -50.0),
        ] {
            assert_eq!(told.level(&values), [db, db - 1.0], "{told:?}");
            assert_eq!(told.level(&Values::default()), [SILENCE_DB; 2]);
        }
    }

    #[test]
    fn what_the_headphones_get_is_said_by_its_name() {
        let mut desk = desk();
        desk.strips[0].name = "VOICE".into();
        desk.submasters[0].name = "SPEECH".into();
        let inside = |at, behind| Listen::Inside { at, behind };
        for (listen, wanted) in [
            (Listen::Stream, "the stream"),
            (Listen::Strip("voice".into()), "VOICE"),
            (Listen::Strip("gone".into()), "gone"),
            (Listen::Submaster("speech".into()), "SPEECH"),
            (inside(radio(), 1), "VOICE, behind deess"),
            (
                inside(Place::Strip("voice".into()), 1),
                "VOICE, behind EQ 4",
            ),
            (
                inside(Place::Submaster("speech".into()), 1),
                "SPEECH, behind comp 2 and limit",
            ),
        ] {
            assert_eq!(heard(&desk, &listen), wanted);
        }
    }

    #[test]
    fn inserts_have_short_names() {
        let speech = &desk().submasters[0].inserts[0];
        assert_eq!(
            inside(std::slice::from_ref(speech), 1),
            "behind comp 2 and limit"
        );
        for (name, brief) in [
            ("Plain", "Plain"),
            ("smart:comp 2", "comp 2"),
            ("smartcomp2", "comp 2"),
            ("smartEQ4", "EQ 4"),
            ("smartdeess", "deess"),
            ("smart", "smart"),
            ("sx-testplug", "sx-testplug"),
            ("1176", "1176"),
        ] {
            assert_eq!(short(name), brief);
        }
        assert_eq!(brief(speech), "COMP 2 + LIMIT");
        let gate = |keyed| InsertView::Gate { keyed, site: None };
        let ours = [
            gate(false),
            gate(true),
            InsertView::Compressor { site: None },
            InsertView::BrickWall { site: None },
            InsertView::Equaliser { site: None },
        ];
        assert_eq!(
            ours.each_ref().map(named),
            ["Gate", "Ducking", "Compressor", "Brick wall", "Equaliser"]
        );
        assert_eq!(named(speech), "Plug-ins");
        let ours = ours.each_ref().map(brief);
        assert_eq!(ours, ["GATE", "DUCK", "COMP", "WALL", "EQ"]);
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
