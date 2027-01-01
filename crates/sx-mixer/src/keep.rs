//! What outlives a restart, in a file of its own.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sx_engine::Trimmed;
use sx_proto::{InsertId, Listen, State, Tuning};
use wstack_keep::{Found, Pace};

/// A change is written this long after it was made, together with those that
/// followed it: a fader on its way makes hundreds. It is not waited until the
/// fader rests, so that a crash takes no more than this.
const SETTLE: Duration = Duration::from_millis(500);
const PACE: Pace = Pace {
    rest: SETTLE,
    most: SETTLE,
};

/// Everything that was set.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    /// Whether it is switched on.
    pub power: bool,
    pub state: State,
    /// The chains of plug-ins that were taken out of the sound.
    pub off: BTreeSet<InsertId>,
    /// What the tuning of now is compared with.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compared: Option<Compared>,
}

/// A tuning that was saved to compare with. The settings of the plug-ins are in
/// files of their own.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Compared {
    /// When it was saved, in seconds since 1970.
    pub at: u64,
    pub tuning: Tuning,
}

impl Default for Saved {
    fn default() -> Self {
        Self {
            power: true,
            state: State::default(),
            off: BTreeSet::new(),
            compared: None,
        }
    }
}

/// The file with what was set, and what is not written yet.
pub struct Keep {
    file: wstack_keep::Keep,
    pub saved: Saved,
    /// The tuning of now, while the saved one is heard and stands in
    /// [`saved`](Self::saved). The file always has this one: whoever starts
    /// from it plays what is set now.
    pub now: Option<Tuning>,
    /// The inputs that were brought to their points for a lesson, as long as
    /// nobody has said whether what it brought stays. The file has them as they
    /// were before.
    pub trimmed: Vec<Trimmed>,
    written: Saved,
}

impl Keep {
    /// Reads `file`. Without one nothing was ever set. One that cannot be
    /// understood is put aside, and the second value says so: the mixer starts
    /// all the same.
    pub fn open(file: PathBuf) -> io::Result<(Self, Option<String>)> {
        let (file, found) = wstack_keep::Keep::open(file, PACE)?;
        let (saved, problem) = match found {
            Found::State(saved) => (saved, None),
            Found::Nothing => (Saved::default(), None),
            Found::Unreadable { aside, why } => {
                let problem = format!(
                    "the saved settings could not be read ({why}): everything is as in the site file, and muted. They are kept as {}",
                    aside.display()
                );
                (Saved::default(), Some(problem))
            }
        };
        let keep = Self {
            file,
            written: saved.clone(),
            saved,
            now: None,
            trimmed: Vec::new(),
        };
        Ok((keep, problem))
    }

    /// What the file shall have: what somebody has set, without what is only
    /// tried.
    pub fn content(&self) -> Cow<'_, Saved> {
        if self.now.is_none() && self.trimmed.is_empty() {
            return Cow::Borrowed(&self.saved);
        }
        let mut saved = self.saved.clone();
        if let Some(now) = &self.now {
            now.put(&mut saved.state, &mut saved.off);
        }
        // The last one first: another one may have been before it.
        for trimmed in self.trimmed.iter().rev() {
            trimmed.back_in(&mut saved.state);
        }
        Cow::Owned(saved)
    }

    /// Nothing is tried any more: what is in the file counts.
    pub fn go_back(&mut self) {
        self.saved = self.content().into_owned();
        self.now = None;
        self.trimmed.clear();
    }

    /// Writes what changed once it has settled. When it fails it is tried again
    /// after the same time.
    pub fn tick(&mut self, now: Instant) -> io::Result<()> {
        // A change that went back to what is in the file is settled all the same.
        if *self.content() != self.written {
            self.file.changed(now);
        }
        if self.file.is_due(now) {
            return self.write_at(now);
        }
        Ok(())
    }

    /// Writes what changed at once.
    pub fn write(&mut self) -> io::Result<()> {
        if *self.content() == self.written {
            return Ok(());
        }
        self.write_at(Instant::now())
    }

    fn write_at(&mut self, now: Instant) -> io::Result<()> {
        let content = self.content().into_owned();
        let mut saved = content.clone();
        // An engine before 0.9 does not know the places inside a path, and
        // would put the whole file aside.
        if let Listen::Inside { .. } | Listen::Alike { .. } = saved.state.listen {
            saved.state.listen = Listen::Stream;
        }
        self.file.write(&saved, now)?;
        self.written = content;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sx_proto::{Place, SourceState, StripState};

    fn changed() -> Saved {
        Saved {
            power: false,
            state: State {
                listen: Listen::Strip("voice".into()),
                ..State::default()
            },
            off: BTreeSet::from([InsertId {
                at: Place::Strip("voice".into()),
                nth: 2,
            }]),
            compared: Some(Compared {
                at: 1_800_000_000,
                tuning: Tuning::default(),
            }),
        }
    }

    #[test]
    fn what_was_set_is_written_once_it_settles_and_comes_back() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("state.json");
        let (mut keep, problem) = Keep::open(file.clone()).unwrap();
        assert_eq!((&keep.saved, problem), (&Saved::default(), None));
        assert!(keep.saved.power, "a new mixer is on");
        let start = Instant::now();
        keep.tick(start).unwrap();
        assert!(!file.exists(), "nothing was set");
        keep.saved = changed();
        let at = |ms: u64| start + Duration::from_millis(1_000 + ms);
        keep.tick(at(0)).unwrap();
        keep.tick(at(499)).unwrap();
        assert!(!file.exists(), "it may still change");
        keep.tick(at(500)).unwrap();
        assert_eq!(Keep::open(file.clone()).unwrap().0.saved, changed());
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);

        // What goes back to where it was leaves nothing for the next change.
        keep.saved.power = true;
        keep.tick(at(1_000)).unwrap();
        keep.saved.power = false;
        keep.tick(at(1_100)).unwrap();
        keep.tick(at(1_500)).unwrap();
        keep.saved.power = true;
        keep.tick(at(9_000)).unwrap();
        assert!(!Keep::open(file.clone()).unwrap().0.saved.power);
        keep.write().unwrap();
        assert!(Keep::open(file).unwrap().0.saved.power);
    }

    #[test]
    fn an_older_engine_understands_what_is_written() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("state.json");
        let (mut keep, _) = Keep::open(file.clone()).unwrap();
        keep.saved = changed();
        let at = Place::Strip("voice".into());
        for listen in [
            Listen::Alike {
                at: at.clone(),
                behind: true,
            },
            Listen::Inside { at, behind: 1 },
        ] {
            keep.saved.state.listen = listen;
            keep.write().unwrap();
            let written = Keep::open(file.clone()).unwrap().0.saved;
            assert_eq!(written.state.listen, Listen::Stream);
        }
        let written = Keep::open(file).unwrap().0.saved;
        assert_eq!(written.off, changed().off);
    }

    #[test]
    fn while_the_saved_tuning_is_heard_the_file_has_the_one_of_now() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("state.json");
        let (mut keep, _) = Keep::open(file.clone()).unwrap();
        let mut saved = changed();
        let now = Tuning::of(&saved.state, &saved.off);
        saved.off.clear();
        (keep.saved, keep.now) = (saved, Some(now));
        keep.write().unwrap();
        assert_eq!(Keep::open(file.clone()).unwrap().0.saved, changed());
        // It becomes the one of now, and nothing else changes.
        keep.now = None;
        keep.write().unwrap();
        assert!(Keep::open(file).unwrap().0.saved.off.is_empty());
    }

    #[test]
    fn an_input_is_in_the_file_as_it_was_before_the_lesson() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("state.json");
        let (mut keep, _) = Keep::open(file.clone()).unwrap();
        let trim = |state: &mut State, trim_db| {
            let set = SourceState {
                trim_db,
                ..SourceState::default()
            };
            let voice = StripState {
                fader_db: 0.0,
                pan: 0.0,
                muted: false,
                source: "cable".into(),
                sources: [("cable".into(), set)].into(),
                point_lufs: None,
                auto: false,
            };
            state.strips.insert("voice".into(), voice);
        };
        let trimmed = |before, after| Trimmed {
            strip: "voice".into(),
            source: "cable".into(),
            before: Some(before),
            after: Some(after),
        };
        let mut before = changed();
        trim(&mut before.state, Some(1.0));
        keep.saved = before.clone();
        trim(&mut keep.saved.state, Some(5.5));
        // One lesson after the other.
        keep.trimmed = vec![trimmed(1.0, 4.0), trimmed(4.0, 5.5)];
        keep.write().unwrap();
        assert_eq!(Keep::open(file.clone()).unwrap().0.saved, before);
        // Also while the saved tuning is heard.
        keep.now = Some(Tuning::of(&keep.saved.state, &keep.saved.off));
        trim(&mut keep.saved.state, Some(-3.0));
        assert_eq!(*keep.content(), before);
        keep.go_back();
        assert_eq!(keep.saved, before);
        assert!(keep.now.is_none() && keep.trimmed.is_empty());
        // Somebody wants it as it is.
        trim(&mut keep.saved.state, Some(5.5));
        keep.write().unwrap();
        assert_eq!(Keep::open(file).unwrap().0.saved, keep.saved);
    }

    #[test]
    fn a_file_nobody_understands_is_put_aside() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("state.json");
        std::fs::write(&file, "{\"power\": fal").unwrap();
        let (keep, problem) = Keep::open(file.clone()).unwrap();
        assert_eq!(keep.saved, Saved::default());
        let aside = folder.path().join("state.json.unreadable1");
        assert!(problem.unwrap().contains(aside.to_str().unwrap()));
        assert_eq!(std::fs::read(aside).unwrap(), b"{\"power\": fal");
        assert!(!file.exists());
    }

    /// JSON has no infinite number: the file would be there, and at the next
    /// start nothing of it would be read.
    #[test]
    fn what_could_not_be_read_again_is_not_written() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("state.json");
        let (mut keep, _) = Keep::open(file.clone()).unwrap();
        keep.saved = changed();
        keep.write().unwrap();
        let voice = StripState {
            fader_db: f64::NEG_INFINITY,
            pan: 0.0,
            muted: false,
            source: "cable".into(),
            sources: [("cable".into(), SourceState::default())].into(),
            point_lufs: None,
            auto: false,
        };
        keep.saved.state.strips.insert("voice".into(), voice);
        keep.write().unwrap_err();
        assert_eq!(Keep::open(file).unwrap().0.saved, changed());
    }

    /// Each time is a line in the log.
    #[test]
    fn what_could_not_be_written_is_tried_again_after_a_while_also_when_it_went_back() {
        let folder = tempfile::tempdir().unwrap();
        let place = folder.path().join("place");
        std::fs::create_dir(&place).unwrap();
        let (mut keep, _) = Keep::open(place.join("state.json")).unwrap();
        std::fs::remove_dir(&place).unwrap();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        keep.saved = changed();
        keep.tick(start).unwrap();
        keep.tick(at(500)).unwrap_err();
        keep.saved = Saved::default();
        keep.tick(at(566)).unwrap();
        keep.tick(at(1_000)).unwrap_err();
        keep.tick(at(1_066)).unwrap();
    }

    #[test]
    fn a_folder_that_is_not_there_is_an_error_when_something_is_to_be_written() {
        let folder = tempfile::tempdir().unwrap();
        let (mut keep, _) = Keep::open(folder.path().join("gone/state.json")).unwrap();
        keep.write().unwrap();
        keep.saved = changed();
        keep.write().unwrap_err();
    }

    #[test]
    fn settings_that_are_there_and_cannot_be_read_are_not_taken_for_none() {
        let folder = tempfile::tempdir().unwrap();
        // They would be written over.
        assert!(Keep::open(folder.path().to_owned()).is_err());
    }
}
