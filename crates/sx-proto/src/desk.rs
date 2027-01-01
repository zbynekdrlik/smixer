//! What the mixer is made of, as everyone but the engine sees it.

use crate::{CompressorSettings, DeviceSettings, EqualiserSettings, GateSettings};
use serde::{Deserialize, Serialize};

/// The mixer as its site file describes it, in the order in which it is shown.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Desk {
    /// Frames a second.
    pub rate: u32,
    /// From a sample's stamp at its sender to the same moment in the stream.
    pub total_ms: f64,
    pub submasters: Vec<SubmasterView>,
    pub strips: Vec<StripView>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SubmasterView {
    pub id: String,
    pub name: String,
    /// In what state its sounds come, and what is done for them here, in a
    /// sentence for whoever does not know the mixer.
    pub about: String,
    /// The ids of the submasters whose sound steers this one's inserts.
    pub key: Vec<String>,
    pub inserts: Vec<InsertView>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StripView {
    pub id: String,
    pub name: String,
    /// The id of the submaster it goes to.
    pub submaster: String,
    /// Whoever mixes in the hall sets how strong it is: it cannot have AUTO.
    pub led_by_hall: bool,
    /// While this runs it is silent in the stream, whatever its mute says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub silent_while: Option<Service>,
    pub inserts: Vec<InsertView>,
    pub sources: Vec<SourceView>,
}

/// Something that runs on another machine of the rig, which tells of it by the
/// rig's service contract.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Service {
    /// The machine's address, and the port where it tells what runs there.
    pub at: String,
    /// The id of the service there.
    pub service: String,
    /// What it is like while that runs, in words for the page, which come
    /// behind "because" and behind "nobody knows whether".
    pub says: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SourceView {
    pub id: String,
    pub name: String,
    /// The labels of its input channels.
    pub channels: Vec<String>,
    /// What the site file says; [`crate::State`] may say something else.
    pub trim_db: f64,
    pub late_ms: f64,
    pub inserts: Vec<InsertView>,
}

/// What stands in the way of a sound. A device of ours comes with its settings
/// in the site file; an engine older than 0.9 does not tell them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum InsertView {
    /// Plug-ins in a row, by their names.
    Plugins { names: Vec<String> },
    Gate {
        keyed: bool,
        #[serde(default)]
        site: Option<GateSettings>,
    },
    Compressor {
        #[serde(default)]
        site: Option<CompressorSettings>,
    },
    /// A compressor with an infinite ratio.
    BrickWall {
        #[serde(default)]
        site: Option<CompressorSettings>,
    },
    Equaliser {
        #[serde(default)]
        site: Option<EqualiserSettings>,
    },
}

impl InsertView {
    /// What the site file sets a device of ours to.
    #[must_use]
    pub fn site(&self) -> Option<DeviceSettings> {
        match self {
            Self::Plugins { .. } => None,
            Self::Gate { site, .. } => site.map(DeviceSettings::Gate),
            Self::Compressor { site } | Self::BrickWall { site } => {
                site.map(DeviceSettings::Compressor)
            }
            Self::Equaliser { site } => site.clone().map(DeviceSettings::Equaliser),
        }
    }
}

/// A fader: a strip's or a submaster's.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Fader {
    Strip(String),
    Submaster(String),
}

/// A source of a strip.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceId {
    pub strip: String,
    pub source: String,
}

/// Where inserts sit.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Place {
    Source { strip: String, source: String },
    Strip(String),
    Submaster(String),
}

impl std::fmt::Display for Place {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Source { strip, source } => {
                write!(f, "the source {source:?} of the strip {strip:?}")
            }
            Self::Strip(id) => write!(f, "the strip {id:?}"),
            Self::Submaster(id) => write!(f, "the submaster {id:?}"),
        }
    }
}

/// An insert: where it sits, and which one it is there, from 0.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct InsertId {
    pub at: Place,
    pub nth: usize,
}

/// One plug-in of a chain.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PluginId {
    /// The chain.
    pub insert: InsertId,
    /// Its place in it.
    pub plugin: usize,
}

impl Desk {
    /// Whether there is such a fader.
    #[must_use]
    pub fn has(&self, of: &Fader) -> bool {
        match of {
            Fader::Strip(id) => self.strips.iter().any(|strip| strip.id == *id),
            Fader::Submaster(id) => self.submasters.iter().any(|it| it.id == *id),
        }
    }

    /// Whether whoever mixes in the hall sets how strong it comes: a strip that is
    /// led by the hall, or a submaster with one in it.
    #[must_use]
    pub fn is_led_by_hall(&self, of: &Fader) -> bool {
        let mut led = self.strips.iter().filter(|strip| strip.led_by_hall);
        led.any(|strip| match of {
            Fader::Strip(id) => strip.id == *id,
            Fader::Submaster(id) => strip.submaster == *id,
        })
    }

    /// The inserts at `place`; none when there is no such place.
    #[must_use]
    pub fn inserts(&self, place: &Place) -> &[InsertView] {
        let strip = |id: &String| self.strips.iter().find(|s| s.id == *id);
        let found = match place {
            Place::Source { strip: id, source } => strip(id)
                .and_then(|s| s.sources.iter().find(|s| s.id == *source))
                .map(|s| &s.inserts),
            Place::Strip(id) => strip(id).map(|s| &s.inserts),
            Place::Submaster(id) => {
                let submaster = self.submasters.iter().find(|s| s.id == *id);
                submaster.map(|s| &s.inserts)
            }
        };
        found.map_or(&[], Vec::as_slice)
    }

    /// Every insert, in the order the sound goes through them: sources and
    /// strips in their order, then the submasters.
    pub fn all_inserts(&self) -> impl Iterator<Item = (InsertId, &InsertView)> {
        let strips = self.strips.iter().flat_map(|strip| {
            let sources = strip.sources.iter().map(|source| Place::Source {
                strip: strip.id.clone(),
                source: source.id.clone(),
            });
            sources.chain([Place::Strip(strip.id.clone())])
        });
        let submasters = self.submasters.iter();
        let submasters = submasters.map(|submaster| Place::Submaster(submaster.id.clone()));
        strips.chain(submasters).flat_map(|at| {
            let inserts = self.inserts(&at).iter().enumerate();
            inserts.map(move |(nth, insert)| {
                let at = at.clone();
                (InsertId { at, nth }, insert)
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desk() -> Desk {
        let source = |id: &str, inserts| SourceView {
            id: id.into(),
            inserts,
            ..SourceView::default()
        };
        let plugins = |name: &str| InsertView::Plugins {
            names: vec![name.into()],
        };
        Desk {
            strips: vec![
                StripView {
                    id: "voice".into(),
                    submaster: "speech".into(),
                    inserts: vec![InsertView::Equaliser { site: None }],
                    sources: vec![
                        source(
                            "cable",
                            vec![plugins("a"), InsertView::Compressor { site: None }],
                        ),
                        source("radio", Vec::new()),
                    ],
                    ..StripView::default()
                },
                StripView {
                    id: "hall".into(),
                    sources: vec![source("cable", vec![plugins("b")])],
                    ..StripView::default()
                },
            ],
            submasters: vec![SubmasterView {
                id: "voice".into(),
                inserts: vec![InsertView::Gate {
                    keyed: true,
                    site: None,
                }],
                ..SubmasterView::default()
            }],
            ..Desk::default()
        }
    }

    #[test]
    fn a_group_is_led_by_the_hall_with_one_strip_of_it() {
        let mut desk = desk();
        let all = [
            Fader::Strip("voice".into()),
            Fader::Submaster("speech".into()),
            Fader::Strip("hall".into()),
            // Of the same name as a strip.
            Fader::Submaster("voice".into()),
        ];
        let led = |desk: &Desk| all.each_ref().map(|of| desk.is_led_by_hall(of));
        assert_eq!(led(&desk), [false; 4]);
        desk.strips[0].led_by_hall = true;
        assert_eq!(led(&desk), [true, true, false, false]);
    }

    #[test]
    fn every_insert_is_found_by_its_place() {
        let desk = desk();
        let all: Vec<_> = desk.all_inserts().collect();
        let cable = |strip: &str| Place::Source {
            strip: strip.into(),
            source: "cable".into(),
        };
        let expected = [
            (cable("voice"), 0),
            (cable("voice"), 1),
            (Place::Strip("voice".into()), 0),
            (cable("hall"), 0),
            (Place::Submaster("voice".into()), 0),
        ];
        assert_eq!(all.len(), expected.len());
        for ((id, insert), (at, nth)) in all.iter().zip(expected) {
            assert_eq!((&id.at, id.nth), (&at, nth));
            assert_eq!(desk.inserts(&id.at).get(id.nth), Some(*insert));
        }
        for nowhere in [
            Place::Strip("gone".into()),
            Place::Submaster("hall".into()),
            Place::Source {
                strip: "hall".into(),
                source: "radio".into(),
            },
        ] {
            assert!(desk.inserts(&nowhere).is_empty());
        }
    }

    #[test]
    fn a_device_says_what_the_site_file_sets_it_to() {
        let read = |text: &str| serde_json::from_str::<InsertView>(text).unwrap();
        let gate = r#""threshold_db":-40.0,"attack_ms":1.0,"hold_ms":2.0,"release_ms":3.0,"floor_db":-5.0"#;
        let compressor = r#""threshold_db":-9.0,"ratio":null,"attack_ms":1.0,"release_ms":2.0"#;
        let equaliser = r#""band":[{"shape":"bell","hz":90.0}]"#;
        for (kind, own, settings) in [
            ("gate", "gate", gate),
            ("compressor", "compressor", compressor),
            ("brick-wall", "compressor", compressor),
            ("equaliser", "equaliser", equaliser),
        ] {
            let keyed = if kind == "gate" {
                r#""keyed":true,"#
            } else {
                ""
            };
            let view = read(&format!(
                r#"{{"kind":"{kind}",{keyed}"site":{{{settings}}}}}"#
            ));
            let wanted = format!(r#"{{"kind":"{own}",{settings}}}"#);
            assert_eq!(
                view.site(),
                Some(serde_json::from_str(&wanted).unwrap()),
                "{kind}"
            );
            // As engines before 0.9 say it.
            let old = read(&format!(r#"{{"kind":"{kind}","keyed":true}}"#));
            assert_eq!(old.site(), None);
        }
        assert_eq!(read(r#"{"kind":"plugins","names":["a"]}"#).site(), None);
    }

    #[test]
    fn a_strip_and_a_submaster_of_the_same_name_are_two_faders() {
        let desk = Desk {
            strips: vec![StripView {
                id: "a".into(),
                ..StripView::default()
            }],
            submasters: vec![SubmasterView {
                id: "b".into(),
                ..SubmasterView::default()
            }],
            ..Desk::default()
        };
        let strip = ["a", "b"].map(|id| desk.has(&Fader::Strip(id.into())));
        let submaster = ["a", "b"].map(|id| desk.has(&Fader::Submaster(id.into())));
        assert_eq!((strip, submaster), ([true, false], [false, true]));
    }

    #[test]
    fn a_place_is_named_as_in_the_site_file() {
        let source = Place::Source {
            strip: "voice".into(),
            source: "cable".into(),
        };
        let names = [
            source,
            Place::Strip("a".into()),
            Place::Submaster("b".into()),
        ];
        let names = names.map(|place| place.to_string());
        let source = "the source \"cable\" of the strip \"voice\"";
        assert_eq!(names, [source, "the strip \"a\"", "the submaster \"b\""]);
    }
}
