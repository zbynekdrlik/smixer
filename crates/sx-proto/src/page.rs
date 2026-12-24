//! What the server says to its page and the page to the server, as JSON over
//! a WebSocket. What comes from the engine goes to the page as it came.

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
