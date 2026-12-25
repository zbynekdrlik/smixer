//! The mixer's faders as commands: one at a time when an operator moves them,
//! and as a list with their times when a recording is mixed again.

use std::path::{Path, PathBuf};

use serde::Deserialize;
use sx_engine::{ChangeError, Control};
use sx_proto::{Command, Fader};

/// Does what `command` asks of the faders and the sources; `None` when it is
/// about something else.
pub(crate) fn change(control: &mut Control, command: &Command) -> Option<Result<(), ChangeError>> {
    Some(match command {
        Command::Fader { of, db } => match of {
            Fader::Strip(strip) => control.set_strip_fader(strip, *db),
            Fader::Submaster(submaster) => control.set_submaster_fader(submaster, *db),
        },
        Command::Mute { of, muted } => match of {
            Fader::Strip(strip) => control.mute_strip(strip, *muted),
            Fader::Submaster(submaster) => control.mute_submaster(submaster, *muted),
        },
        Command::Pan { strip, pan } => control.set_pan(strip, *pan),
        Command::Choose { strip, source } => control.choose(strip, source),
        Command::Trim { strip, source, db } => control.set_trim(strip, source, *db),
        Command::Late { strip, source, ms } => control.set_late(strip, source, *ms),
        Command::Listen { to } => control.listen(to.clone()),
        Command::MeasureAgain
        | Command::Plugins { .. }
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
    Text(#[from] serde_json::Error),
    #[error("{0} is no time in a recording")]
    Time(f64),
    #[error("it is earlier than the line before")]
    Back,
    #[error("that moves no fader")]
    Other,
    #[error(transparent)]
    Change(#[from] ChangeError),
}

/// A line of the list: a command, and the second of the recording it was given
/// in.
#[derive(Deserialize)]
struct Line {
    second: f64,
    #[serde(flatten)]
    command: Command,
}

/// What was moved during a recording.
pub(crate) struct Moves {
    path: PathBuf,
    /// The frame, the line, and what is done.
    list: std::vec::IntoIter<(u64, usize, Command)>,
}

impl Moves {
    /// The whole list as `text` has it, for a recording with `rate` frames a
    /// second. The file at `path` is where it comes from.
    pub(crate) fn parse(text: &str, path: &Path, rate: u32) -> Result<Self, MovesError> {
        let failed = |line, why| MovesError {
            path: path.to_path_buf(),
            line,
            why,
        };
        let mut list: Vec<(u64, usize, Command)> = Vec::new();
        for (line, text) in (1..).zip(text.lines()) {
            let read = || -> Result<_, Why> {
                let Line { second, command } = serde_json::from_str(text)?;
                if !(second >= 0.0 && second.is_finite()) {
                    return Err(Why::Time(second));
                }
                Ok(((second * f64::from(rate)).round() as u64, command))
            };
            let (frame, command) = read().map_err(|why| failed(line, why))?;
            if list.last().is_some_and(|(before, ..)| frame < *before) {
                return Err(failed(line, Why::Back));
            }
            list.push((frame, line, command));
        }
        Ok(Self {
            path: path.to_path_buf(),
            list: list.into_iter(),
        })
    }

    /// Does everything that was done up to `frame`, and not yet.
    pub(crate) fn until(&mut self, frame: u64, control: &mut Control) -> Result<(), MovesError> {
        while let Some((at, line, command)) = self.list.as_slice().first() {
            if *at > frame {
                break;
            }
            let done = match change(control, command) {
                Some(done) => done.map_err(Why::Change),
                None => Err(Why::Other),
            };
            done.map_err(|why| MovesError {
                path: self.path.clone(),
                line: *line,
                why,
            })?;
            self.list.next();
        }
        Ok(())
    }
}
