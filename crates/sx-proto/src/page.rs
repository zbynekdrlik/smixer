//! What the server says to its page and the page to the server, as JSON over
//! a WebSocket. What comes from the engine goes to the page as it came.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

use crate::{Command, Desk, State, Status, Values};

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
    /// The strips that are heard from another source now: what was before does
    /// not count any more.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub anew: Vec<usize>,
}

/// From one value of a history to the next, in seconds.
pub const HEARD_S: u32 = 2;
/// How long a history goes back, in seconds.
pub const HISTORY_S: u32 = 600;

impl History {
    /// Takes the next values in, and lets go of the oldest.
    pub fn hear(&mut self, heard: &Heard) {
        for strip in &heard.anew {
            if let Some(strip) = self.strips.get_mut(*strip) {
                strip.clear();
            }
        }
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
    fn a_history_keeps_the_newest_and_forgets_another_source() {
        let mut history = History::default();
        let values = |value: f32| Heard {
            strips: vec![Some(value), None],
            submasters: vec![Some(-value)],
            anew: Vec::new(),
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
        let anew = Heard {
            anew: vec![0, 7],
            ..values(5.0)
        };
        history.hear(&anew);
        assert_eq!(history.strips[0], [Some(5.0)]);
        assert_eq!(history.strips[1].len(), 300);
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
