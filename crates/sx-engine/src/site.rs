//! What a mixer is made of: the `[mixer]` section of the site file.
//!
//! The real one names tracks and people and stays outside this repository.

use std::collections::BTreeSet;
use std::path::PathBuf;

use astack_core::SettingError;
use serde::{Deserialize, Serialize};
use sx_proto::{CompressorSettings, DeviceSettings, EqualiserSettings, GateSettings};
use sx_proto::{InsertId, LATE_MS, Listen, Place, Service, TRIM_DB};

/// The mixer of one site. The order of strips and submasters is the order in
/// which they are shown.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Site {
    /// Frames a second.
    pub rate: u32,
    /// From a sample's stamp at its sender to the same moment in the stream,
    /// in milliseconds. One value for the whole mixer; the picture is lined up
    /// to it.
    pub total_ms: f64,
    /// How long before its moment in the stream a sound passes the strips'
    /// faders, in milliseconds of the total delay. A move reaches the stream
    /// that much later, and meets sound that is that much younger: who mutes a
    /// voice after its last word does not cut the word. Where the inserts of a
    /// submaster and the network need longer, it is as long as they need.
    #[serde(default)]
    pub faders_ahead_ms: f64,
    #[serde(rename = "submaster")]
    pub submasters: Vec<SubmasterSite>,
    #[serde(rename = "strip")]
    pub strips: Vec<StripSite>,
}

/// A group of strips with its own sound and its own fader.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmasterSite {
    pub id: String,
    pub name: String,
    /// In what state its sounds come, and what is done for them here, in a
    /// sentence for whoever does not know the mixer. The page shows it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub about: String,
    /// The submasters whose sound steers this one's inserts (a ducking gate):
    /// the sum of them as they go to the stream, behind their faders.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub key: Vec<String>,
    #[serde(default, rename = "insert", skip_serializing_if = "Vec::is_empty")]
    pub inserts: Vec<InsertSite>,
}

/// One fader of the mixer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StripSite {
    pub id: String,
    pub name: String,
    pub submaster: String,
    /// Its sound comes behind the fader of whoever mixes in the hall. How strong
    /// it is belongs to the event, so nothing here holds it on a point by
    /// itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub led_by_hall: bool,
    /// While this runs the strip is silent in the stream, whatever its mute says,
    /// and also while nobody knows whether it does: the same cable brings
    /// something then that must not be in the stream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub silent_while: Option<Service>,
    #[serde(default, rename = "insert", skip_serializing_if = "Vec::is_empty")]
    pub inserts: Vec<InsertSite>,
    /// The places the strip's sound can come from: per venue, per way it
    /// arrives. Exactly one is chosen; the first one until someone chooses.
    #[serde(rename = "source")]
    pub sources: Vec<SourceSite>,
}

/// One place a strip's sound can come from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceSite {
    pub id: String,
    pub name: String,
    /// The labels of its input channels: one for both sides, or left and right.
    pub channels: Vec<String>,
    /// What its level is corrected by, in dB.
    #[serde(default)]
    pub trim_db: f64,
    /// How much later than the others it arrives, in milliseconds; less than
    /// nothing when it is early.
    #[serde(default)]
    pub late_ms: f64,
    #[serde(default, rename = "insert", skip_serializing_if = "Vec::is_empty")]
    pub inserts: Vec<InsertSite>,
}

/// Something in the way of the sound.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum InsertSite {
    /// Plug-ins in a row. The engine knows nothing of them; whoever starts it
    /// builds them.
    Plugins(PluginsSite),
    Gate(GateSettings),
    Compressor(CompressorSettings),
    Equaliser(EqualiserSettings),
}

impl InsertSite {
    /// How it is set, when it is a device of ours.
    #[must_use]
    pub fn device(&self) -> Option<DeviceSettings> {
        match self {
            Self::Plugins(_) => None,
            Self::Gate(settings) => Some(DeviceSettings::Gate(*settings)),
            Self::Compressor(settings) => Some(DeviceSettings::Compressor(*settings)),
            Self::Equaliser(settings) => Some(DeviceSettings::Equaliser(settings.clone())),
        }
    }

    fn check(&self) -> Result<(), SettingError> {
        self.device().map_or(Ok(()), |device| device.check())
    }

    /// Whether it may add delay.
    fn may_wait(&self) -> bool {
        (self.device()).is_none_or(|device| device.look_ahead_ms() != 0.0)
    }

    /// Whether it goes by the key of its submaster.
    fn is_keyed(&self) -> bool {
        matches!(self, Self::Gate(settings) if settings.keyed)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginsSite {
    #[serde(rename = "plugin")]
    pub plugins: Vec<PluginSite>,
}

/// A plug-in: the file it is installed in and the file with its settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginSite {
    pub file: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<PathBuf>,
}

/// Why a site cannot be a mixer.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum SiteError {
    #[error("a rate of {0} frames a second is not between 44100 and 192000")]
    Rate(u32),
    #[error("a total delay of {0} ms is not between 1 and 5000")]
    Total(f64),
    #[error("{what} has no id")]
    NoId { what: &'static str },
    #[error("the id {id:?} is given to two {what}s")]
    TwiceTheId { what: &'static str, id: String },
    #[error("there is no {0}")]
    Nothing(&'static str),
    #[error("{who} belongs to the submaster {submaster:?}, which does not exist")]
    NoSubmaster { who: String, submaster: String },
    #[error("the submaster {0:?} is steered by itself, straight or through others")]
    Circle(String),
    #[error("{who}: an insert has {error}")]
    Insert { who: String, error: SettingError },
    #[error("{0}: an insert goes by a key, and there is none")]
    NoKey(String),
    #[error("{0}: behind an insert that goes by a key there is one that adds delay")]
    KeyTooEarly(String),
    #[error("the strip {0:?} has no source")]
    NoSource(String),
    #[error("{who} has {found} channels; one or two are possible")]
    Channels { who: String, found: usize },
    #[error("{who} takes the input channel {channel:?}, which does not exist")]
    NoChannel { who: String, channel: String },
    #[error(
        "the strip {strip:?} is silent while something runs at {at:?}, which is no address with a port"
    )]
    NoAddress { strip: String, at: String },
    #[error("{who}: {what} {value} is not between {from} and {to}")]
    Range {
        who: String,
        what: &'static str,
        value: f64,
        from: f64,
        to: f64,
    },
}

/// `value` when it lies in `range`, ends included; not a number never does.
pub(crate) fn within(
    who: impl FnOnce() -> String,
    what: &'static str,
    value: f64,
    (from, to): (f64, f64),
) -> Result<f64, SiteError> {
    if (from..=to).contains(&value) {
        Ok(value)
    } else {
        Err(SiteError::Range {
            who: who(),
            what,
            value,
            from,
            to,
        })
    }
}

fn unique<'a>(what: &'static str, ids: impl Iterator<Item = &'a String>) -> Result<(), SiteError> {
    let mut seen = BTreeSet::new();
    for id in ids {
        if id.trim().is_empty() {
            return Err(SiteError::NoId { what });
        }
        if !seen.insert(id) {
            return Err(SiteError::TwiceTheId {
                what,
                id: id.clone(),
            });
        }
    }
    if seen.is_empty() {
        return Err(SiteError::Nothing(what));
    }
    Ok(())
}

/// Whether `at` is a name or an address, and a port.
fn is_address(at: &str) -> bool {
    let Some((host, port)) = at.rsplit_once(':') else {
        return false;
    };
    let inside = host.strip_prefix('[').and_then(|it| it.strip_suffix(']'));
    let is_host = inside.map_or_else(
        || {
            let fits = |c: char| c.is_ascii_alphanumeric() || "-._".contains(c);
            !host.is_empty() && host.chars().all(fits)
        },
        |six| six.parse::<std::net::Ipv6Addr>().is_ok(),
    );
    is_host && port.parse::<std::num::NonZeroU16>().is_ok()
}

fn check_inserts(
    who: impl Fn() -> String,
    inserts: &[InsertSite],
    key: bool,
) -> Result<(), SiteError> {
    let mut keyed = false;
    for insert in inserts {
        // The key is in its place behind all inserts. By what an insert behind
        // the keyed one adds, the key would come too late.
        if keyed && insert.may_wait() {
            return Err(SiteError::KeyTooEarly(who()));
        }
        keyed = keyed || insert.is_keyed();
        insert
            .check()
            .map_err(|error| SiteError::Insert { who: who(), error })?;
        if insert.is_keyed() && !key {
            return Err(SiteError::NoKey(who()));
        }
    }
    Ok(())
}

impl SourceSite {
    /// The places of its channels among the input channels `inputs`, left and
    /// right.
    pub(crate) fn inputs(&self, inputs: &[String]) -> [usize; 2] {
        [0, 1].map(|side| {
            let label = self.channels.get(side).or(self.channels.first());
            let place = inputs.iter().position(|c| Some(c) == label);
            place.unwrap_or(usize::MAX)
        })
    }

    /// How a message calls this source.
    pub(crate) fn called(&self, strip: &StripSite) -> String {
        format!("the source {:?} of the strip {:?}", self.id, strip.id)
    }
}

impl Site {
    /// Checks that the site fits together and to the input channels `inputs`.
    ///
    /// # Errors
    ///
    /// Fails with the first thing that does not fit.
    pub fn check(&self, inputs: &[String]) -> Result<(), SiteError> {
        if !(44_100..=192_000).contains(&self.rate) {
            return Err(SiteError::Rate(self.rate));
        }
        if !(1.0..=5000.0).contains(&self.total_ms) {
            return Err(SiteError::Total(self.total_ms));
        }
        within(
            || "the mixer".to_owned(),
            "a time (ms) from the strips' faders to the stream of",
            self.faders_ahead_ms,
            (0.0, self.total_ms),
        )?;
        unique("submaster", self.submasters.iter().map(|s| &s.id))?;
        unique("strip", self.strips.iter().map(|s| &s.id))?;
        self.order()?;
        for submaster in &self.submasters {
            let who = || format!("the submaster {:?}", submaster.id);
            check_inserts(who, &submaster.inserts, !submaster.key.is_empty())?;
        }
        for strip in &self.strips {
            check_inserts(
                || format!("the strip {:?}", strip.id),
                &strip.inserts,
                false,
            )?;
            self.submaster(&strip.submaster, || format!("the strip {:?}", strip.id))?;
            if let Some(service) = &strip.silent_while
                && !is_address(&service.at)
            {
                return Err(SiteError::NoAddress {
                    strip: strip.id.clone(),
                    at: service.at.clone(),
                });
            }
            if strip.sources.is_empty() {
                return Err(SiteError::NoSource(strip.id.clone()));
            }
            unique("source", strip.sources.iter().map(|s| &s.id))?;
            for source in &strip.sources {
                let who = || source.called(strip);
                if !(1..=2).contains(&source.channels.len()) {
                    return Err(SiteError::Channels {
                        who: who(),
                        found: source.channels.len(),
                    });
                }
                if let Some(channel) = source.channels.iter().find(|c| !inputs.contains(c)) {
                    return Err(SiteError::NoChannel {
                        who: who(),
                        channel: channel.clone(),
                    });
                }
                check_inserts(who, &source.inserts, false)?;
                within(who, "a trim (dB) of", source.trim_db, TRIM_DB)?;
                within(who, "a lateness (ms) of", source.late_ms, LATE_MS)?;
            }
        }
        Ok(())
    }

    /// Every insert, in the order the sound goes through them: sources and
    /// strips in their order, then the submasters.
    pub fn inserts(&self) -> impl Iterator<Item = (InsertId, &InsertSite)> {
        let strips = self.strips.iter().flat_map(|strip| {
            let sources = strip.sources.iter().map(|source| {
                let at = Place::Source {
                    strip: strip.id.clone(),
                    source: source.id.clone(),
                };
                (at, &source.inserts)
            });
            sources.chain([(Place::Strip(strip.id.clone()), &strip.inserts)])
        });
        let submasters = self.submasters.iter();
        let submasters = submasters.map(|s| (Place::Submaster(s.id.clone()), &s.inserts));
        strips.chain(submasters).flat_map(|(at, inserts)| {
            inserts.iter().enumerate().map(move |(nth, insert)| {
                let at = at.clone();
                (InsertId { at, nth }, insert)
            })
        })
    }

    /// The inserts at `place`, when there is such a place.
    pub(crate) fn inserts_at(&self, place: &Place) -> Option<&[InsertSite]> {
        let strip = |id: &String| self.strips.iter().find(|s| s.id == *id);
        match place {
            Place::Source { strip: id, source } => {
                let source = strip(id)?.sources.iter().find(|s| s.id == *source)?;
                Some(&source.inserts)
            }
            Place::Strip(id) => Some(&strip(id)?.inserts),
            Place::Submaster(id) => {
                let submaster = self.submasters.iter().find(|s| s.id == *id)?;
                Some(&submaster.inserts)
            }
        }
    }

    /// Whether the headphones can go to `to`.
    pub(crate) fn has(&self, to: &Listen) -> bool {
        match to {
            Listen::Stream => true,
            Listen::Strip(id) => self.strips.iter().any(|s| s.id == *id),
            Listen::Submaster(id) => self.submasters.iter().any(|s| s.id == *id),
            Listen::Inside { at, behind } => {
                (self.inserts_at(at)).is_some_and(|inserts| *behind <= inserts.len())
            }
            // How loud the sources are nobody measures.
            Listen::Alike { at, .. } => {
                !matches!(at, Place::Source { .. }) && self.inserts_at(at).is_some()
            }
        }
    }

    /// Every plug-in, to complete the paths of its files.
    pub fn plugins_mut(&mut self) -> impl Iterator<Item = &mut PluginSite> {
        let strips = self.strips.iter_mut().flat_map(|strip| {
            let sources = strip.sources.iter_mut().map(|source| &mut source.inserts);
            sources.chain([&mut strip.inserts])
        });
        let submasters = self.submasters.iter_mut().map(|s| &mut s.inserts);
        strips.chain(submasters).flatten().flat_map(|insert| {
            let plugins = match insert {
                InsertSite::Plugins(plugins) => plugins.plugins.as_mut_slice(),
                _ => &mut [],
            };
            plugins.iter_mut()
        })
    }

    /// The place of the submaster `id`.
    pub(crate) fn submaster(
        &self,
        id: &str,
        who: impl FnOnce() -> String,
    ) -> Result<usize, SiteError> {
        self.submasters
            .iter()
            .position(|s| s.id == id)
            .ok_or_else(|| SiteError::NoSubmaster {
                who: who(),
                submaster: id.to_owned(),
            })
    }

    /// The places of the submasters that steer each submaster.
    pub(crate) fn keys(&self) -> Result<Vec<Vec<usize>>, SiteError> {
        let of = |submaster: &SubmasterSite| {
            let who = || format!("the key of {:?}", submaster.id);
            let keys = submaster.key.iter();
            keys.map(|key| self.submaster(key, who)).collect()
        };
        self.submasters.iter().map(of).collect()
    }

    /// The submasters in an order in which each comes after those that steer
    /// it.
    pub(crate) fn order(&self) -> Result<Vec<usize>, SiteError> {
        let keys = self.keys()?;
        let mut order: Vec<usize> = Vec::with_capacity(keys.len());
        while order.len() < keys.len() {
            let next = keys.iter().enumerate().position(|(place, keys)| {
                !order.contains(&place) && keys.iter().all(|key| order.contains(key))
            });
            let Some(next) = next else {
                let left = self.submasters.iter().enumerate();
                let stuck = left
                    .filter(|(place, _)| !order.contains(place))
                    .map(|(_, s)| s.id.clone());
                return Err(SiteError::Circle(stuck.take(1).collect()));
            };
            order.push(next);
        }
        Ok(order)
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    const TEXT: &str = r#"
        rate = 96000
        total_ms = 1000.0

        [[submaster]]
        id = "room"
        name = "Room"
        key = ["speech"]

        [[submaster]]
        id = "speech"
        name = "Speech"
        [[submaster.insert]]
        kind = "plugins"
        [[submaster.insert.plugin]]
        file = "compressor.vst3"
        settings = "speech-compressor.bin"
        [[submaster.insert.plugin]]
        file = "limiter.vst3"
        [[submaster.insert]]
        kind = "compressor"
        threshold_db = -10.0
        ratio = inf
        attack_ms = 0.1
        release_ms = 100.0

        [[strip]]
        id = "voice"
        name = "Voice"
        submaster = "speech"
        [[strip.source]]
        id = "cable"
        name = "Cable"
        channels = ["Voice"]
        trim_db = 17.0
        [[strip.source]]
        id = "radio"
        name = "Radio"
        channels = ["Radio L", "Radio R"]
        late_ms = 169.0

        [[strip]]
        id = "hall"
        name = "Hall"
        submaster = "room"
        [[strip.source]]
        id = "hall"
        name = "Hall"
        channels = ["Voice"]
        late_ms = -8.0
        [[strip.source.insert]]
        kind = "gate"
        threshold_db = -40.0
        attack_ms = 3.5
        hold_ms = 50.0
        release_ms = 20.0
        floor_db = -5.0
        [[strip.source.insert]]
        kind = "equaliser"
        [[strip.source.insert.band]]
        shape = "low-shelf"
        hz = 40.0
        gain_db = 0.5
    "#;

    fn site() -> Site {
        toml::from_str(TEXT).unwrap()
    }

    fn inputs() -> Vec<String> {
        ["Voice", "Radio L", "Radio R"].map(String::from).to_vec()
    }

    fn refused(change: impl FnOnce(&mut Site)) -> String {
        let mut site = site();
        change(&mut site);
        site.check(&inputs()).unwrap_err().to_string()
    }

    #[test]
    fn a_site_file_is_read_whole_and_fits() {
        let site = site();
        assert_eq!(site.check(&inputs()), Ok(()));
        let InsertSite::Plugins(chain) = &site.submasters[1].inserts[0] else {
            panic!("no plug-ins");
        };
        assert_eq!(chain.plugins[0].file, PathBuf::from("compressor.vst3"));
        assert_eq!(chain.plugins[1].settings, None);
        let InsertSite::Compressor(wall) = &site.submasters[1].inserts[1] else {
            panic!("no compressor");
        };
        assert_eq!((wall.ratio, wall.knee_db), (f64::INFINITY, 0.0));
        let kinds = &site.strips[1].sources[0].inserts;
        assert!(matches!(
            kinds[..],
            [InsertSite::Gate(_), InsertSite::Equaliser(_)]
        ));
        assert_eq!(site.strips[0].sources[1].late_ms, 169.0);
        assert_eq!(site.strips[0].sources[1].trim_db, 0.0);
        let written = toml::to_string(&site).unwrap();
        assert_eq!(toml::from_str::<Site>(&written).unwrap(), site);
    }

    #[test]
    fn a_word_nobody_knows_is_refused() {
        for (from, to) in [
            ("total_ms", "total"),
            ("trim_db", "trim"),
            ("settings", "setting"),
            ("\"plugins\"", "\"reverb\""),
            ("key", "keys"),
            ("floor_db", "floor"),
            ("\"low-shelf\"", "\"shelf\""),
        ] {
            assert!(
                toml::from_str::<Site>(&TEXT.replace(from, to)).is_err(),
                "{to}"
            );
        }
    }

    #[test]
    fn what_a_strip_is_silent_for_has_an_address() {
        let runs_at = |at: &str| {
            let table = format!(
                "[strip.silent_while]\nat = \"{at}\"\nservice = \"talk\"\nsays = \"they talk\"\n"
            );
            let source = "[[strip.source]]\n        id = \"cable\"";
            let text = TEXT.replacen(source, &(table + source), 1);
            toml::from_str::<Site>(&text).unwrap()
        };
        let site = runs_at("camera.example:8893");
        let service = site.strips[0].silent_while.as_ref().unwrap();
        assert_eq!((&*service.service, &*service.says), ("talk", "they talk"));
        assert_eq!(site.strips[1].silent_while, None);
        for at in ["10.0.0.1:1", "[::1]:8893", "camera.example:8893"] {
            assert_eq!(runs_at(at).check(&inputs()), Ok(()), "{at}");
        }
        for at in [
            "camera.example",
            ":8893",
            "camera.example:",
            "camera:70000",
            "camera:0",
            "http://camera:8893",
            "camera :8893",
            "::1",
            "[camera]:8893",
        ] {
            let said = runs_at(at).check(&inputs()).unwrap_err().to_string();
            let expected = format!(
                "the strip \"voice\" is silent while something runs at {at:?}, which is no \
                 address with a port"
            );
            assert_eq!(said, expected);
        }
    }

    #[test]
    fn a_submaster_comes_after_the_one_that_steers_it() {
        assert_eq!(site().order(), Ok(vec![1, 0]));
        let mut free = site();
        free.submasters[0].key.clear();
        assert_eq!(free.order(), Ok(vec![0, 1]));
        // Behind all of them, wherever they stand in the file.
        let mut last = free.submasters[1].clone();
        last.id = "music".into();
        free.submasters.push(last);
        free.submasters[0].key = vec!["speech".into(), "music".into()];
        free.submasters[1].key = vec!["music".into()];
        assert_eq!(free.order(), Ok(vec![2, 1, 0]));
    }

    /// Changes the gate of the hall's source.
    fn gate(site: &mut Site, change: impl FnOnce(&mut GateSettings)) -> InsertSite {
        let insert = &mut site.strips[1].sources[0].inserts[0];
        if let InsertSite::Gate(gate) = insert {
            change(gate);
        }
        insert.clone()
    }

    #[test]
    fn every_insert_is_known_by_its_place() {
        let mut site = site();
        let wall = site.submasters[1].inserts[1].clone();
        site.strips[1].inserts.push(wall);
        let source = |strip: &str, source: &str| Place::Source {
            strip: strip.into(),
            source: source.into(),
        };
        let places: Vec<_> = site.inserts().map(|(id, _)| (id.at, id.nth)).collect();
        // The way of the sound: the sources, their strip, the submasters.
        let expected = [
            (source("hall", "hall"), 0),
            (source("hall", "hall"), 1),
            (Place::Strip("hall".into()), 0),
            (Place::Submaster("speech".into()), 0),
            (Place::Submaster("speech".into()), 1),
        ];
        assert_eq!(places, expected);
        for plugin in site.plugins_mut() {
            plugin.file = PathBuf::from("plug-ins").join(&plugin.file);
        }
        let mut plugins = site.plugins_mut().map(|plugin| plugin.file.clone());
        let first = plugins.next().unwrap();
        assert_eq!(first, PathBuf::from("plug-ins/compressor.vst3"));
        assert_eq!(plugins.count(), 1);
    }

    /// The same insert with a look-ahead.
    fn ahead(mut insert: InsertSite) -> InsertSite {
        match &mut insert {
            InsertSite::Gate(gate) => gate.look_ahead_ms = 1.5,
            InsertSite::Compressor(compressor) => compressor.look_ahead_ms = 1.5,
            _ => {}
        }
        insert
    }

    #[test]
    fn a_key_is_only_where_a_submaster_has_one() {
        let mut site = site();
        let keyed = gate(&mut site, |g| g.keyed = true);
        let said = site.check(&inputs()).unwrap_err().to_string();
        assert_eq!(
            said,
            "the source \"hall\" of the strip \"hall\": an insert goes by a key, and there is none"
        );
        gate(&mut site, |g| g.keyed = false);
        site.submasters[0].inserts = vec![keyed.clone()];
        assert_eq!(site.check(&inputs()), Ok(()));
        let behind = |last: InsertSite| {
            let mut site = site.clone();
            site.submasters[0].inserts.push(last);
            site.check(&inputs()).map_err(|e| e.to_string())
        };
        let wrong = "the submaster \"room\": behind an insert that goes by a key there is one that adds delay";
        let [plugins, wall] = [0, 1].map(|k| site.submasters[1].inserts[k].clone());
        assert_eq!(behind(plugins), Err(wrong.into()));
        assert_eq!(behind(wall.clone()), Ok(()));
        assert_eq!(behind(ahead(wall)), Err(wrong.into()));
        let [gate, equaliser] = [0, 1].map(|k| site.strips[1].sources[0].inserts[k].clone());
        assert_eq!(behind(gate.clone()), Ok(()));
        assert_eq!(behind(ahead(gate)), Err(wrong.into()));
        assert_eq!(behind(equaliser), Ok(()));
        site.submasters[1].inserts = vec![keyed.clone()];
        assert_eq!(
            site.check(&inputs()),
            Err(SiteError::NoKey("the submaster \"speech\"".into()))
        );
        site.submasters[1].inserts.clear();
        site.strips[0].inserts = vec![keyed];
        assert_eq!(
            site.check(&inputs()),
            Err(SiteError::NoKey("the strip \"voice\"".into()))
        );
    }

    #[test]
    fn what_does_not_fit_is_named() {
        for (said, wanted) in [
            (refused(|s| s.rate = 8_000), "8000"),
            (refused(|s| s.total_ms = f64::NAN), "NaN ms"),
            (refused(|s| s.total_ms = 5000.5), "5000.5 ms"),
            (
                refused(|s| s.faders_ahead_ms = 1000.5),
                "faders to the stream of 1000.5 is not between 0 and 1000",
            ),
            (refused(|s| s.faders_ahead_ms = -0.5), "-0.5 is not"),
            (refused(|s| s.faders_ahead_ms = f64::NAN), "NaN is not"),
            (refused(|s| s.strips.clear()), "there is no strip"),
            (refused(|s| s.submasters.clear()), "there is no submaster"),
            (
                refused(|s| s.strips[1].id = "voice".into()),
                "\"voice\" is given to two strips",
            ),
            (refused(|s| s.strips[1].id = " ".into()), "strip has no id"),
            (
                refused(|s| s.strips[0].submaster = "x".into()),
                "the strip \"voice\" belongs to the submaster \"x\"",
            ),
            (
                refused(|s| s.submasters[0].key = vec!["speech".into(), "x".into()]),
                "the key of \"room\" belongs to the submaster \"x\"",
            ),
            (
                refused(|s| s.submasters[0].key = vec!["speech".into(), "room".into()]),
                "\"room\" is steered by itself",
            ),
            (
                refused(|s| s.submasters[1].key = vec!["room".into()]),
                "is steered by itself",
            ),
            (
                refused(|s| s.strips[0].sources.clear()),
                "\"voice\" has no source",
            ),
            (
                refused(|s| s.strips[0].sources[1].id = "cable".into()),
                "two sources",
            ),
            (
                refused(|s| s.strips[0].sources[1].channels.clear()),
                "\"radio\" of the strip \"voice\" has 0 channels",
            ),
            (
                refused(|s| s.strips[0].sources[1].channels.push("Voice".into())),
                "has 3 channels",
            ),
            (
                refused(|s| s.strips[1].sources[0].channels[0] = "Nobody".into()),
                "\"Nobody\"",
            ),
            (
                refused(|s| s.strips[0].sources[0].trim_db = 40.1),
                "a trim (dB) of 40.1",
            ),
            (
                refused(|s| s.strips[0].sources[0].trim_db = f64::NAN),
                "a trim (dB) of NaN",
            ),
            (
                refused(|s| {
                    gate(s, |g| g.attack_ms = 0.0);
                }),
                "\"hall\": an insert has an attack (ms) of 0",
            ),
            (
                refused(|s| s.strips[0].sources[0].late_ms = -1000.1),
                "a lateness (ms) of -1000.1",
            ),
        ] {
            assert!(said.contains(wanted), "{said:?} does not say {wanted:?}");
        }
    }
}
