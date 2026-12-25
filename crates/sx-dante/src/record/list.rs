//! `recording.json`: what is in a recording's folder.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::timeline::Stretch;
use super::track::{Track, Why};
use crate::site::Source;

/// The file's name in the folder.
pub const LIST: &str = "recording.json";

/// The content of `recording.json`. All files are equally long, and a frame
/// number means the same moment in all of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recording {
    /// The program that wrote it.
    pub program: String,
    /// The recording device's name on the network.
    pub device: String,
    /// The local time at which the recorder was started.
    pub begun: String,
    /// Frames per second.
    pub rate: u32,
    /// The frames in every file; of a killed recording, at least so many.
    pub frames: u64,
    /// The media time of the first frame, and anew wherever it does not run on
    /// with the frames ([`super::timeline::LONGEST_HOLE`]).
    pub stretches: Vec<Stretch>,
    pub channels: Vec<Channel>,
    /// What is silence because it was not received or not written, by frame.
    pub holes: Vec<Hole>,
    /// Holes beyond those listed; the channels' `lost` has their frames too.
    pub holes_left_out: u64,
    /// Why it ended; `null` while it runs, and when the program was killed.
    pub ended: Option<End>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channel {
    pub label: String,
    pub source: Option<Source>,
    /// The file in the recording's folder.
    pub file: String,
    /// The frames that are silence because they are missing.
    pub lost: u64,
}

/// A part in which frames are missing, in the channels in which it is the
/// same.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hole {
    pub frame: u64,
    pub frames: u64,
    /// The frames missing between the first and the last.
    pub lost: u64,
    pub why: Why,
    /// Their numbers, from 1.
    pub channels: Vec<usize>,
}

/// Why a recording ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum End {
    /// It was told to stop.
    Stopped,
    /// It has the frames it was asked for.
    Length,
    /// A WAV file holds no more ([`super::track::LONGEST`]).
    Full,
    /// The disk is as full as it may get.
    Disk,
    /// A file could not be written.
    Failed,
}

/// Why a recording's list cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum ListError {
    #[error("{}: {source}", .path.display())]
    Read { path: PathBuf, source: io::Error },
    #[error("{}: {source}", .path.display())]
    Content {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("no channel `{asked}` in the recording; there are {there}")]
    NoChannel { asked: String, there: String },
}

impl Recording {
    /// The recording in `folder`.
    pub fn read(folder: &Path) -> Result<Recording, ListError> {
        let path = folder.join(LIST);
        match std::fs::read(&path) {
            Ok(text) => {
                serde_json::from_slice(&text).map_err(|source| ListError::Content { path, source })
            }
            Err(source) => Err(ListError::Read { path, source }),
        }
    }

    /// The channel of this label or, failing that, of this number from 1.
    pub fn channel(&self, asked: &str) -> Result<&Channel, ListError> {
        self.labelled(asked).or_else(|error| {
            let number = asked.parse::<usize>().ok();
            let index = number.and_then(|number| number.checked_sub(1));
            index
                .and_then(|index| self.channels.get(index))
                .ok_or(error)
        })
    }

    /// The channel of this label.
    pub fn labelled(&self, asked: &str) -> Result<&Channel, ListError> {
        let mut all = self.channels.iter();
        all.find(|channel| channel.label == asked)
            .ok_or_else(|| ListError::NoChannel {
                asked: asked.to_string(),
                there: (self.channels.iter())
                    .map(|channel| format!("`{}`", channel.label))
                    .collect::<Vec<_>>()
                    .join(", "),
            })
    }

    /// The holes in this `channel`, as far as they are listed.
    pub fn holes_of(&self, channel: &Channel) -> impl Iterator<Item = &Hole> {
        let at = self.channels.iter().position(|is| is.file == channel.file);
        (self.holes.iter())
            .filter(move |hole| at.is_some_and(|at| hole.channels.contains(&(at + 1))))
    }

    /// Takes over what the tracks have so far.
    pub(super) fn update(&mut self, tracks: &[Track], stretches: &[Stretch]) {
        self.frames = tracks.iter().map(Track::written).min().unwrap_or(0);
        self.stretches = stretches.to_vec();
        self.holes_left_out = tracks.iter().map(Track::left_out).sum();
        let mut holes: BTreeMap<_, Vec<usize>> = BTreeMap::new();
        for ((number, track), channel) in (1..).zip(tracks).zip(&mut self.channels) {
            channel.lost = track.lost();
            for gap in track.gaps() {
                holes.entry(*gap).or_default().push(number);
            }
        }
        self.holes = (holes.into_iter())
            .map(|(gap, channels)| Hole {
                frame: gap.frame,
                frames: gap.frames,
                lost: gap.lost,
                why: gap.why,
                channels,
            })
            .collect();
    }

    /// Writes the list into `folder`. A reader never sees half of it: it
    /// replaces the old one when it is whole.
    pub(super) fn write(&self, folder: &Path) -> io::Result<()> {
        let part = folder.join(format!("{LIST}.part"));
        std::fs::write(&part, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&part, folder.join(LIST))
    }
}

/// The name of the file of channel `number`, from 1: the label as far as every
/// system takes it.
pub(super) fn file_name(number: usize, label: &str) -> String {
    let label: String = label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || " -_".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{number:02} {}.wav", label.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recording(labels: &[&str]) -> Recording {
        Recording {
            program: "test".into(),
            device: "recorder-a".into(),
            begun: "2026-01-02T03:04:05+01:00".into(),
            rate: 96_000,
            frames: 0,
            stretches: vec![],
            channels: (1..)
                .zip(labels)
                .map(|(number, label)| Channel {
                    label: (*label).into(),
                    source: None,
                    file: file_name(number, label),
                    lost: 0,
                })
                .collect(),
            holes: vec![],
            holes_left_out: 0,
            ended: None,
        }
    }

    #[test]
    fn a_hole_all_channels_have_is_listed_once() {
        let folder = tempfile::tempdir().unwrap();
        let mut list = recording(&["a", "b", "c"]);
        let mut tracks: Vec<Track> = (list.channels.iter())
            .map(|channel| Track::create(&folder.path().join(&channel.file), 1000).unwrap())
            .collect();
        for (n, track) in tracks.iter_mut().enumerate() {
            let missing = if n == 1 { 2 } else { 0 };
            track.put(0, &[0; 4], missing, Why::Skipped, 100).unwrap();
            track.put(6, &[0; 4], 0, Why::Skipped, 100).unwrap();
        }
        let stretches = [Stretch { frame: 0, media: 9 }];
        list.update(&tracks, &stretches);
        assert_eq!((list.frames, &*list.stretches), (10, &stretches[..]));
        assert_eq!(
            list.holes,
            [
                Hole {
                    frame: 0,
                    frames: 4,
                    lost: 2,
                    why: Why::Network,
                    channels: vec![2],
                },
                Hole {
                    frame: 4,
                    frames: 2,
                    lost: 2,
                    why: Why::Skipped,
                    channels: vec![1, 2, 3],
                },
            ]
        );
        let of =
            |channel: usize| -> Vec<&Hole> { list.holes_of(&list.channels[channel]).collect() };
        assert_eq!(of(1), [&list.holes[0], &list.holes[1]]);
        assert_eq!(of(2), [&list.holes[1]]);
        let lost: Vec<u64> = list.channels.iter().map(|channel| channel.lost).collect();
        assert_eq!(lost, [2, 4, 2]);
        list.write(folder.path()).unwrap();
        assert_eq!(Recording::read(folder.path()).unwrap(), list);
    }

    #[test]
    fn a_channel_is_found_by_label_before_number() {
        let list = recording(&["Speech 1", "1", "Mix L"]);
        assert_eq!(list.channel("1").unwrap().file, "02 1.wav");
        assert_eq!(list.channel("3").unwrap().label, "Mix L");
        for asked in ["0", "4", "mix l"] {
            let told = list.channel(asked).unwrap_err().to_string();
            assert!(told.contains("`Speech 1`, `1`, `Mix L`"), "{told}");
        }
    }

    #[test]
    fn a_label_becomes_a_name_every_system_takes() {
        assert_eq!(file_name(3, "Mix: L/R*"), "03 Mix_ L_R_.wav");
        assert_eq!(file_name(12, "CON"), "12 CON.wav");
    }
}
