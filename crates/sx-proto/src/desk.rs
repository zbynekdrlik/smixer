//! What the mixer is made of, as everyone but the engine sees it.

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
    /// The submaster whose sound steers this one's inserts.
    pub key: Option<String>,
    pub inserts: Vec<InsertView>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StripView {
    pub id: String,
    pub name: String,
    /// The id of the submaster it goes to.
    pub submaster: String,
    pub inserts: Vec<InsertView>,
    pub sources: Vec<SourceView>,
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum InsertView {
    /// Plug-ins in a row, by their names.
    Plugins {
        names: Vec<String>,
    },
    Gate {
        keyed: bool,
    },
    Compressor,
    /// A compressor with an infinite ratio.
    BrickWall,
    Equaliser,
}

/// A fader: a strip's or a submaster's.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Fader {
    Strip(String),
    Submaster(String),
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

impl Desk {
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
                    inserts: vec![InsertView::Equaliser],
                    sources: vec![
                        source("cable", vec![plugins("a"), InsertView::Compressor]),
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
                inserts: vec![InsertView::Gate { keyed: true }],
                ..SubmasterView::default()
            }],
            ..Desk::default()
        }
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
