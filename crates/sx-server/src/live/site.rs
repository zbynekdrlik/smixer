//! The site file's section `[fohmixer]`.

use std::collections::HashSet;
use std::net::{Ipv4Addr, SocketAddr};

use fohmixer_proto::lufs::wire::{DEFAULT_PORT, NO_PARENT};
use fohmixer_proto::markers;
use fohmixer_proto::stream_proof::{BUS, STREAM_TRACK};
use serde::Deserialize;
use sx_proto::Fader;

/// Names that mean something else to fohmixer: the group and the track of the
/// stream, and what a device says that is on no track.
pub(super) const RESERVED: [&str; 4] = [BUS, STREAM_TRACK, NO_PARENT, ""];

/// How smixer stands in for Ableton Live towards fohmixer. Without the section
/// it does not.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Section {
    /// Where fohmixer's hub on the same computer finds it.
    pub port: u16,
    /// Where that hub takes loudness. It is sent while a hub is connected.
    #[serde(default = "loudness")]
    pub loudness: SocketAddr,
    /// The port of the control script in Live, as long as Live mixes too: what
    /// is done to its faders, mutes and pans is done here as well.
    #[serde(default)]
    pub follow: Option<u16>,
    /// The names fohmixer knows. Every other strip and submaster is there too,
    /// under the name it has here, so that nothing is hidden from the proof of
    /// what the stream gets.
    #[serde(default, rename = "track")]
    pub tracks: Vec<Track>,
}

/// A track of the Live set that fohmixer sees.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(try_from = "TrackSite")]
pub struct Track {
    /// What it stands for.
    pub of: Fader,
    pub name: String,
    /// The text by which fohmixer makes a strip of the track, for instance
    /// `"HAND 1" +G:MBC:1 +LUFS:-14`.
    pub marker: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TrackSite {
    strip: Option<String>,
    submaster: Option<String>,
    name: String,
    marker: Option<String>,
}

fn loudness() -> SocketAddr {
    (Ipv4Addr::LOCALHOST, DEFAULT_PORT).into()
}

/// What is wrong with the section.
#[derive(Debug, thiserror::Error)]
pub enum SiteError {
    #[error("the track {0:?} needs either a strip or a submaster")]
    Either(String),
    #[error("a track cannot be named {0:?}: fohmixer takes that for something else")]
    Reserved(String),
    #[error("two tracks are named {0:?}")]
    Name(String),
    #[error("two tracks stand for the same fader: {0:?} is the second one")]
    Fader(String),
    #[error("two tracks have the label {0:?}")]
    Label(String),
    #[error("smixer cannot follow itself: `follow` is the port of Live's control script")]
    Itself,
    #[error("the marker of the track {name:?}: {why}")]
    Marker { name: String, why: String },
}

impl TryFrom<TrackSite> for Track {
    type Error = SiteError;

    fn try_from(site: TrackSite) -> Result<Self, SiteError> {
        let of = match (site.strip, site.submaster) {
            (Some(strip), None) => Fader::Strip(strip),
            (None, Some(submaster)) => Fader::Submaster(submaster),
            _ => return Err(SiteError::Either(site.name)),
        };
        Ok(Self {
            of,
            name: site.name,
            marker: site.marker,
        })
    }
}

/// The label in a marker; an error for a marker that fohmixer would complain
/// about.
fn label(marker: &str) -> Result<Option<String>, String> {
    let read = markers::parse(marker);
    if let Some(problem) = read.problems.first() {
        return Err(format!("{problem:?}"));
    }
    if !read.ctrls.is_empty() {
        return Err("the stream's own track carries +CTRL".into());
    }
    Ok(read.label)
}

impl Section {
    /// The faders fohmixer makes strips of, in their order: those whoever runs a
    /// service works with.
    pub(crate) fn mix(&self) -> Vec<Fader> {
        let shown = self.tracks.iter().filter(|track| track.marker.is_some());
        shown.map(|track| track.of.clone()).collect()
    }

    /// # Errors
    ///
    /// Fails when fohmixer could not tell the tracks apart or would not take a
    /// marker.
    pub(crate) fn check(&self) -> Result<(), SiteError> {
        if self.follow == Some(self.port) {
            return Err(SiteError::Itself);
        }
        let mut names = HashSet::new();
        let mut faders = HashSet::new();
        let mut labels = HashSet::new();
        for track in &self.tracks {
            let name = &track.name;
            if RESERVED.contains(&name.as_str()) {
                return Err(SiteError::Reserved(name.clone()));
            }
            if !names.insert(name) {
                return Err(SiteError::Name(name.clone()));
            }
            if !faders.insert(&track.of) {
                return Err(SiteError::Fader(name.clone()));
            }
            let marker = |why| SiteError::Marker {
                name: name.clone(),
                why,
            };
            let label = track.marker.as_deref().map(label);
            let label = label.transpose().map_err(marker)?.flatten();
            if let Some(label) = label
                && !labels.insert(label.clone())
            {
                return Err(SiteError::Label(label));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(tracks: &str) -> Result<Section, String> {
        let section: Section =
            toml::from_str(&format!("port = 39103\n{tracks}")).map_err(|e| e.to_string())?;
        section.check().map_err(|error| error.to_string())?;
        Ok(section)
    }

    #[test]
    fn it_names_the_tracks_fohmixer_knows() {
        let section = read(
            r#"
            [[track]]
            strip = "hand-1"
            name = "Hand one"
            marker = '"HAND 1" +G:MBC:1 +LUFS:-14'
            [[track]]
            submaster = "hands"
            name = "Hands"
            "#,
        )
        .unwrap();
        assert_eq!(section.loudness.to_string(), "127.0.0.1:39110");
        assert_eq!(section.follow, None);
        let of: Vec<_> = section.tracks.iter().map(|track| &track.of).collect();
        assert_eq!(
            of,
            [
                &Fader::Strip("hand-1".into()),
                &Fader::Submaster("hands".into())
            ]
        );
        assert_eq!(section.mix(), [Fader::Strip("hand-1".into())]);
    }

    #[test]
    fn what_fohmixer_would_not_understand_is_refused() {
        let track = |what: &str, name: &str, marker: &str| {
            format!("[[track]]\n{what}\nname = '{name}'\nmarker = '{marker}'\n")
        };
        let good = track("strip = 'a'", "A", "\"A\" +G:MBC:1");
        read(&good).unwrap();
        for (more, why) in [
            (track("", "B", "\"B\" +G:MBC"), "either"),
            (
                track("strip = 'b'\nsubmaster = 'b'", "B", "\"B\" +G:MBC"),
                "either",
            ),
            (track("strip = 'b'\nsubmistress = 'b'", "B", ""), "unknown"),
            (track("strip = 'b'", BUS, "\"B\" +G:MBC"), "something else"),
            (
                track("strip = 'b'", STREAM_TRACK, "\"B\" +G:MBC"),
                "something else",
            ),
            (track("strip = 'b'", "", "\"B\" +G:MBC"), "something else"),
            (track("strip = 'b'", "A", "\"B\" +G:MBC"), "are named \"A\""),
            (track("strip = 'a'", "B", "\"B\" +G:MBC"), "same fader"),
            (track("strip = 'b'", "B", "\"A\" +G:MBC"), "the label \"A\""),
            (track("strip = 'b'", "B", "\"B\""), "NoGroup"),
            (track("strip = 'b'", "B", "\"B\" +G:MBC +LUFS:9"), "BadLufs"),
            (track("strip = 'b'", "B", "+CTRL:stream"), "own track"),
        ] {
            let error = read(&format!("{good}{more}")).unwrap_err();
            assert!(error.contains(why), "{error}, not {why}");
        }
        let error = read(&format!("follow = 39103\n{good}")).unwrap_err();
        assert!(error.contains("follow itself"), "{error}");
        // A strip and a submaster may have the same id: they are two faders.
        read(&format!(
            "{good}{}",
            track("submaster = 'a'", "B", "\"B\" +G:MBC")
        ))
        .unwrap();
    }
}
