//! What outlives a restart, in a file of its own.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sx_proto::{InsertId, Listen, State, Tuning};

/// A change is written this long after it was made, together with those that
/// followed it: a fader on its way makes hundreds.
const SETTLE: Duration = Duration::from_millis(500);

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
    file: PathBuf,
    pub saved: Saved,
    /// The tuning of now, while the saved one is heard and stands in
    /// [`saved`](Self::saved). The file always has this one: whoever starts
    /// from it plays what is set now.
    pub now: Option<Tuning>,
    written: Saved,
    since: Option<Instant>,
}

/// Writes a file whole or not at all: whoever reads it finds the old content or
/// the new one, also after a loss of power.
pub fn replace(file: &Path, content: &[u8]) -> io::Result<()> {
    let mut new = file.as_os_str().to_owned();
    new.push(".new");
    let new = PathBuf::from(new);
    let mut writer = File::create(&new)?;
    writer.write_all(content)?;
    writer.sync_all()?;
    drop(writer);
    std::fs::rename(&new, file)
}

impl Keep {
    /// Reads `file`. Without one nothing was ever set. One that cannot be
    /// understood is put aside, and the second value says so: the mixer starts
    /// all the same.
    pub fn open(file: PathBuf) -> io::Result<(Self, Option<String>)> {
        let (saved, problem) = match std::fs::read(&file) {
            Ok(content) => match serde_json::from_slice(&content) {
                Ok(saved) => (saved, None),
                Err(error) => {
                    let mut aside = file.as_os_str().to_owned();
                    aside.push(".unreadable");
                    std::fs::rename(&file, &aside)?;
                    let problem = format!(
                        "the saved settings could not be read ({error}): everything is as in the site file, and muted. They are kept as {}",
                        aside.display()
                    );
                    (Saved::default(), Some(problem))
                }
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => (Saved::default(), None),
            Err(error) => return Err(error),
        };
        let keep = Self {
            file,
            written: saved.clone(),
            saved,
            now: None,
            since: None,
        };
        Ok((keep, problem))
    }

    /// What the file shall have.
    fn content(&self) -> Cow<'_, Saved> {
        let Some(now) = &self.now else {
            return Cow::Borrowed(&self.saved);
        };
        let mut saved = self.saved.clone();
        now.put(&mut saved.state, &mut saved.off);
        Cow::Owned(saved)
    }

    /// Writes what changed once it has settled.
    pub fn tick(&mut self, now: Instant) -> io::Result<()> {
        if *self.content() == self.written {
            self.since = None;
            return Ok(());
        }
        let since = *self.since.get_or_insert(now);
        if now.saturating_duration_since(since) < SETTLE {
            return Ok(());
        }
        // Tried again after the same time when it fails.
        self.since = None;
        self.write()
    }

    /// Writes what changed at once.
    pub fn write(&mut self) -> io::Result<()> {
        let content = self.content();
        if *content != self.written {
            let content = content.into_owned();
            let mut saved = content.clone();
            // An engine before 0.9 does not know the places inside a path, and
            // would put the whole file aside.
            if let Listen::Inside { .. } | Listen::Alike { .. } = saved.state.listen {
                saved.state.listen = Listen::Stream;
            }
            let text = serde_json::to_vec_pretty(&saved).map_err(io::Error::other)?;
            replace(&self.file, &text)?;
            self.written = content;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sx_proto::Place;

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

        keep.saved.power = true;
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
    fn a_file_nobody_understands_is_put_aside() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("state.json");
        std::fs::write(&file, "{\"power\": fal").unwrap();
        let (keep, problem) = Keep::open(file.clone()).unwrap();
        assert_eq!(keep.saved, Saved::default());
        let aside = folder.path().join("state.json.unreadable");
        assert!(problem.unwrap().contains(aside.to_str().unwrap()));
        assert_eq!(std::fs::read(aside).unwrap(), b"{\"power\": fal");
        assert!(!file.exists());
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
