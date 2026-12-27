//! What the server says to its page and the page to the server, as JSON over
//! a WebSocket. What comes from the engine goes to the page as it came.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

use crate::{Command, Desk, Fader, State, Status, Values};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ToPage {
    /// The first message, and again when the engine comes or goes.
    Server(ServerView),
    Desk(Desk),
    State(State),
    Values(Values),
    Status(Status),
    /// How loud everything came to its inserts lately, at the start and when the
    /// mixer has another shape.
    History(History),
    /// The next value of each in the history.
    Heard(Heard),
    /// The answer to [`Ask`]: done, or why not.
    Done {
        id: u64,
        error: Option<String>,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerView {
    /// The version of the server and of its page.
    pub version: String,
    /// Nothing while the engine does not answer.
    pub engine: Option<EngineView>,
    /// The faders a service is run with, in the order in which whoever runs it
    /// knows them. Without any it is every strip.
    pub mix: Vec<Fader>,
    /// Nothing when no Ableton Live is meant to have the same faders.
    pub live: Option<LiveView>,
    /// Nothing when nobody tells what goes on in the hall.
    pub hall: Option<HallView>,
}

/// What goes on in the hall, and how the stream is to that.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HallView {
    /// Kept in a short pause; nothing in a long one, and while nobody knows.
    pub kind: Option<HallKind>,
    /// So many dB louder the stream should be, or softer: only when it has been
    /// far from where such a sound belongs for long.
    pub off_db: Option<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HallKind {
    Speech,
    Music,
}

/// Ableton Live beside smixer, with the same faders.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LiveView {
    /// Whether its faders are the ones that count: the stream comes from it, and
    /// what is asked of a fader here is done there.
    pub leads: bool,
    /// Whether it does not answer: it ended, hangs, or was not started. A fader
    /// that a page moves meanwhile moves in smixer alone, and Live is given it
    /// when it is back.
    pub gone: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EngineView {
    /// Its version; an update of the server leaves it as it is until somebody
    /// changes it.
    pub version: String,
    /// Another one after every start.
    pub run: String,
}

impl EngineView {
    /// Whether it is of this version, its first two numbers, or a later one, and
    /// understands what came with it.
    #[must_use]
    pub fn is_from(&self, since: (u32, u32)) -> bool {
        let mut parts = self.version.split('.').map(str::parse::<u32>);
        let (Some(Ok(major)), Some(Ok(minor))) = (parts.next(), parts.next()) else {
            return false;
        };
        (major, minor) >= since
    }
}

/// How loud the strips' and the submasters' sounds came to their inserts in the
/// last [`HISTORY_S`] of play, in LUFS without the pauses of a voice; nothing
/// for silence. The oldest comes first.
///
/// A strip's is that of the source that is heard, before its trim: with the trim
/// added it says how loud all of it would have come with what is set now.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct History {
    /// In the order of the [`Desk`].
    pub strips: Vec<VecDeque<Option<f32>>>,
    pub submasters: Vec<VecDeque<Option<f32>>>,
}

/// One value of each in a [`History`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Heard {
    pub strips: Vec<Option<f32>>,
    pub submasters: Vec<Option<f32>>,
}

/// How long the PIN is. The page tries it with its last digit, as the one of
/// fohmixer does.
pub const PIN_DIGITS: usize = 4;

/// From one value of a history to the next, in seconds.
pub const HEARD_S: u32 = 2;
/// How long a history goes back, in seconds.
pub const HISTORY_S: u32 = 600;

impl History {
    /// Takes the next values in, and lets go of the oldest.
    pub fn hear(&mut self, heard: &Heard) {
        let longest = (HISTORY_S / HEARD_S) as usize;
        for (all, new) in [
            (&mut self.strips, &heard.strips),
            (&mut self.submasters, &heard.submasters),
        ] {
            all.resize(new.len(), VecDeque::new());
            for (all, new) in all.iter_mut().zip(new) {
                all.push_back(*new);
                while all.len() > longest {
                    all.pop_front();
                }
            }
        }
    }
}

/// A change the page asks for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ask {
    pub id: u64,
    pub command: Command,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FromEngine;

    #[test]
    fn a_history_keeps_the_newest() {
        let mut history = History::default();
        let values = |value: f32| Heard {
            strips: vec![Some(value), None],
            submasters: vec![Some(-value)],
        };
        for value in 0..301 {
            history.hear(&values(value as f32));
        }
        let long: Vec<_> = history.strips.iter().map(VecDeque::len).collect();
        assert_eq!((long, history.submasters[0].len()), (vec![300, 300], 300));
        let ends = |of: &VecDeque<_>| (of[0], of[299]);
        assert_eq!(ends(&history.strips[0]), (Some(1.0), Some(300.0)));
        assert_eq!(ends(&history.submasters[0]), (Some(-1.0), Some(-300.0)));
        assert!(history.strips[1].iter().all(Option::is_none));
    }

    #[test]
    fn an_engine_understands_what_came_with_it_or_before() {
        for (version, wanted) in [
            ("0.17.9", false),
            ("0.18.0", true),
            ("0.20.1", true),
            ("1.0.0", true),
            ("", false),
            ("x.18", false),
            ("0", false),
        ] {
            let engine = EngineView {
                version: version.into(),
                run: String::new(),
            };
            assert_eq!(engine.is_from((0, 18)), wanted, "{version}");
        }
    }

    /// The server hands the engine's messages on without looking into them.
    #[test]
    fn the_page_reads_what_the_engine_writes() {
        let status = Status {
            power: true,
            lost_frames: 3,
            ..Status::default()
        };
        let error = Some("no".to_owned());
        let pairs = [
            (
                FromEngine::Desk(Desk::default()),
                ToPage::Desk(Desk::default()),
            ),
            (
                FromEngine::State(State::default()),
                ToPage::State(State::default()),
            ),
            (
                FromEngine::Values(Values::default()),
                ToPage::Values(Values::default()),
            ),
            (
                FromEngine::Status(status.clone()),
                ToPage::Status(status.clone()),
            ),
            (
                FromEngine::Done {
                    id: 2,
                    error: error.clone(),
                },
                ToPage::Done { id: 2, error },
            ),
        ];
        for (engine, page) in pairs {
            let written = serde_json::to_string(&engine).unwrap();
            assert_eq!(serde_json::from_str::<ToPage>(&written).unwrap(), page);
        }
    }
}
