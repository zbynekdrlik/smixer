//! The mixer's faders as commands: one at a time when an operator moves them,
//! and as a list with their times when a recording is mixed again.

use std::iter::Peekable;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Map, Value};
use sx_engine::{ChangeError, Control};
use sx_proto::{Command, Fader};

/// Does what `command` asks of the faders, the sources and our own devices;
/// `None` when it is about something else.
pub(crate) fn change(control: &mut Control, command: &Command) -> Option<Result<(), ChangeError>> {
    Some(match command {
        Command::Fader { of, db } => match of {
            Fader::Strip(strip) => control.set_strip_fader(strip, *db),
            Fader::Submaster(submaster) => control.set_submaster_fader(submaster, *db),
        },
        Command::Glide { of, from, db } => {
            let now = match of {
                Fader::Strip(id) => control.state().strips.get(id).map(|it| it.fader_db),
                Fader::Submaster(id) => (control.state().submasters.get(id)).map(|it| it.fader_db),
            };
            if now.is_some_and(|now| now != *from) {
                return Some(Ok(()));
            }
            let (of, db) = (of.clone(), *db);
            return change(control, &Command::Fader { of, db });
        }
        Command::AtOnce { all } => {
            let moves = |it: &Command| {
                matches!(
                    it,
                    Command::Fader { .. }
                        | Command::Glide { .. }
                        | Command::Mute { .. }
                        | Command::Pan { .. }
                )
            };
            if !all.iter().all(moves) {
                return None;
            }
            control.at_once(|control| {
                let mut all = all.iter().filter_map(|it| change(control, it));
                all.try_for_each(|done| done)
            })
        }
        Command::Mute { of, muted } => match of {
            Fader::Strip(strip) => control.mute_strip(strip, *muted),
            Fader::Submaster(submaster) => control.mute_submaster(submaster, *muted),
        },
        Command::Pan { strip, pan } => control.set_pan(strip, *pan),
        Command::Choose { strip, source } => control.choose(strip, source),
        Command::Trim { strip, source, db } => control.set_trim(strip, source, *db),
        Command::Auto { strip, on } => control.set_auto(strip, *on),
        Command::Hold { submaster, on } => control.set_hold(submaster, *on),
        Command::Point { of, lufs } => control.set_point(of, *lufs),
        Command::Late { strip, source, ms } => control.set_late(strip, source, *ms),
        Command::Listen { to } => control.listen(to.clone()),
        Command::Device {
            insert,
            settings,
            on,
        } => control.set_device(insert, settings.clone(), *on),
        Command::MeasureAgain
        | Command::Plugins { .. }
        | Command::SaveTuning
        | Command::Compare { .. }
        | Command::UseSaved
        | Command::Learn { .. }
        | Command::EndLearning { .. }
        | Command::FindLag { .. }
        | Command::EndLag
        | Command::Window { .. }
        | Command::Power { .. }
        | Command::End => return None,
    })
}

/// Why a list of moves cannot be followed.
#[derive(Debug, thiserror::Error)]
#[error("{}, line {line}: {why}", .path.display())]
pub struct MovesError {
    path: PathBuf,
    /// From 1.
    line: usize,
    why: Why,
}

#[derive(Debug, thiserror::Error)]
enum Why {
    #[error("{0}")]
    Text(String),
    #[error("its `second` is no time in the recording")]
    Time,
    #[error("it is earlier than the one before")]
    Back,
    #[error("nothing knows {0:?} there")]
    Field(String),
    #[error("that is nothing that is moved in a mix")]
    Other,
    #[error(transparent)]
    Change(#[from] ChangeError),
}

impl From<serde_json::Error> for Why {
    fn from(error: serde_json::Error) -> Self {
        // Its place is in a text of one line, and would be taken for the list's.
        let text = error.to_string();
        let end = text.rfind(" at line ").unwrap_or(text.len());
        Self::Text(text[..end].into())
    }
}

/// A move, and where in the recording and in the list it is.
#[derive(Clone)]
struct Move {
    frame: u64,
    line: usize,
    command: Command,
}

/// What was moved during a recording.
#[derive(Clone)]
pub(crate) struct Moves {
    path: PathBuf,
    list: Peekable<std::vec::IntoIter<Move>>,
}

impl Moves {
    /// The whole list as `text` has it: a [`Command`] a line, with the `second`
    /// of the recording it was given in. The recording has `frames`, `rate` of
    /// them a second. The file at `path` is where the text comes from.
    pub(crate) fn parse(
        text: &str,
        path: &Path,
        rate: u32,
        frames: u64,
    ) -> Result<Self, MovesError> {
        // Windows' own programs begin a text with a mark.
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut list: Vec<Move> = Vec::new();
        let lines = (1..).zip(text.lines());
        for (line, text) in lines.filter(|(_, text)| !text.trim().is_empty()) {
            let before = list.last().map_or(0, |last| last.frame);
            let (frame, command) = one(text, rate)
                .and_then(|(frame, command)| match frame {
                    _ if frame >= frames => Err(Why::Time),
                    _ if frame < before => Err(Why::Back),
                    _ => Ok((frame, command)),
                })
                .map_err(|why| MovesError {
                    path: path.to_path_buf(),
                    line,
                    why,
                })?;
            list.push(Move {
                frame,
                line,
                command,
            });
        }
        Ok(Self {
            path: path.to_path_buf(),
            list: list.into_iter().peekable(),
        })
    }

    /// Does everything that was done up to `frame`, and not yet.
    pub(crate) fn until(&mut self, frame: u64, control: &mut Control) -> Result<(), MovesError> {
        while let Some(next) = self.list.next_if(|next| next.frame <= frame) {
            let done = match change(control, &next.command) {
                Some(done) => done.map_err(Why::Change),
                None => Err(Why::Other),
            };
            done.map_err(|why| MovesError {
                path: self.path.clone(),
                line: next.line,
                why,
            })?;
        }
        Ok(())
    }
}

/// A line of the list.
#[derive(Deserialize)]
struct Line {
    second: f64,
    #[serde(flatten)]
    command: Command,
}

/// The frame of a line, and what was done.
fn one(text: &str, rate: u32) -> Result<(u64, Command), Why> {
    let Line { second, command } = serde_json::from_str(text)?;
    if second < 0.0 {
        return Err(Why::Time);
    }
    // Reading a command passes over what it does not know.
    let known = serde_json::to_value(&command)?;
    let given: Map<String, Value> = serde_json::from_str(text)?;
    let mut given = given.into_iter().map(|(field, _)| field);
    match given.find(|field| field != "second" && known.get(field).is_none()) {
        Some(field) => Err(Why::Field(field)),
        None => Ok(((second * f64::from(rate)).round() as u64, command)),
    }
}

#[cfg(test)]
mod tests {
    use sx_engine::{Site, State, Surroundings, build};
    use sx_proto::{DeviceSettings, InsertId, Listen, Place};

    use super::*;

    const SITE: &str = r#"
        rate = 96000
        total_ms = 500.0
        [[submaster]]
        id = "speech"
        name = "Speech"
        [[submaster.insert]]
        kind = "gate"
        threshold_db = -40.0
        attack_ms = 1.0
        hold_ms = 50.0
        release_ms = 20.0
        floor_db = -5.0
        [[strip]]
        id = "voice"
        name = "Voice"
        submaster = "speech"
        [[strip.source]]
        id = "cable"
        name = "Cable"
        channels = ["Voice"]
        [[strip.source]]
        id = "wifi"
        name = "Wi-Fi"
        channels = ["Voice"]
    "#;

    /// Leaves everything as it was.
    fn several_at_once(control: &mut Control) {
        let before = control.state().clone();
        let at = |control: &Control| {
            let speech = &control.state().submasters["speech"];
            (control.state().strips["voice"].fader_db, speech.fader_db)
        };
        let glide = |of: &Fader, from, db| {
            let of = of.clone();
            Command::Glide { of, from, db }
        };
        let (voice, speech) = (
            Fader::Strip("voice".into()),
            Fader::Submaster("speech".into()),
        );
        let gone = Fader::Strip("gone".into());
        let all = vec![glide(&voice, -1.0, -4.0), glide(&speech, -2.0, -5.0)];
        let both = Command::AtOnce { all };
        assert!(both.glides());
        change(control, &both).unwrap().unwrap();
        assert_eq!(at(control), (-4.0, -5.0));
        // Somebody has moved them since.
        change(control, &both).unwrap().unwrap();
        assert_eq!(at(control), (-4.0, -5.0));
        // What is not there is told, and nothing of the rest is done.
        let fader = |of: &Fader, db| Command::Fader { of: of.clone(), db };
        let all = vec![
            fader(&voice, -1.0),
            glide(&gone, 0.0, -1.0),
            fader(&speech, -2.0),
        ];
        let some = Command::AtOnce { all };
        assert!(!some.glides());
        change(control, &some).unwrap().unwrap_err();
        assert_eq!(at(control), (-4.0, -5.0));
        let all = vec![fader(&voice, -1.0), fader(&speech, -2.0)];
        change(control, &Command::AtOnce { all }).unwrap().unwrap();
        // Only what is moved in a mix, and then nothing of it.
        let all = vec![fader(&voice, -9.0), Command::MeasureAgain];
        assert!(change(control, &Command::AtOnce { all }).is_none());
        assert_eq!(*control.state(), before);
    }

    #[test]
    fn each_command_changes_what_it_says() {
        let site: Site = toml::from_str(SITE).unwrap();
        let on = Surroundings {
            inputs: &["Voice".into()],
            block: 128,
            receive: 0,
            send: 0,
        };
        let state = State::default();
        let none = &mut |_: &_, _: &_| Err("there are no plug-ins".into());
        let (_engine, mut control, _loudness) = build(&site, &state, on, none).unwrap();
        let (strip, source) = (|| "voice".to_string(), || "wifi".to_string());
        let submaster = || Fader::Submaster("speech".into());
        let commands = [
            Command::Fader {
                of: Fader::Strip(strip()),
                db: -1.0,
            },
            Command::Fader {
                of: submaster(),
                db: -2.0,
            },
            Command::Mute {
                of: Fader::Strip(strip()),
                muted: false,
            },
            Command::Pan {
                strip: strip(),
                pan: 0.25,
            },
            Command::Choose {
                strip: strip(),
                source: source(),
            },
            Command::Trim {
                strip: strip(),
                source: source(),
                db: 3.0,
            },
            Command::Late {
                strip: strip(),
                source: source(),
                ms: 4.0,
            },
            Command::Listen {
                to: Listen::Strip(strip()),
            },
        ];
        for command in &commands {
            change(&mut control, command).unwrap().unwrap();
        }
        several_at_once(&mut control);
        let is = control.state();
        let voice = &is.strips["voice"];
        assert_eq!(
            (voice.fader_db, voice.muted, voice.pan),
            (-1.0, false, 0.25)
        );
        assert_eq!(voice.source, "wifi");
        let wifi = &voice.sources["wifi"];
        assert_eq!((wifi.trim_db, wifi.late_ms), (Some(3.0), Some(4.0)));
        let speech = &is.submasters["speech"];
        assert_eq!((speech.fader_db, speech.muted), (-2.0, true));
        assert_eq!(is.listen, Listen::Strip(strip()));
        let mute = Command::Mute {
            of: submaster(),
            muted: false,
        };
        change(&mut control, &mute).unwrap().unwrap();
        assert!(!control.state().submasters["speech"].muted);
        let gate = InsertId {
            at: Place::Submaster("speech".into()),
            nth: 0,
        };
        let mut settings = site.submasters[0].inserts[0].device().unwrap();
        let DeviceSettings::Gate(set) = &mut settings else {
            panic!("no gate: {settings:?}");
        };
        set.floor_db = -20.0;
        let device = Command::Device {
            insert: gate.clone(),
            settings: settings.clone(),
            on: false,
        };
        change(&mut control, &device).unwrap().unwrap();
        let [is] = &control.state().devices[..] else {
            panic!("not one device: {:?}", control.state().devices);
        };
        assert_eq!((&is.insert, &is.settings, is.on), (&gate, &settings, false));
        assert!(change(&mut control, &Command::End).is_none());
    }
}
