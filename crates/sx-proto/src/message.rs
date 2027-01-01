//! The two directions between the engine and who is connected to it.

use serde::{Deserialize, Serialize};

use crate::{Command, Desk, SourceId, State, Status, Values};

/// The version of these messages. Raised when a program one version older
/// would misunderstand something.
pub const PROTO: u16 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ToEngine {
    /// The first message; `who` is for the log.
    Hello { proto: u16, who: String },
    /// The first message of whoever wants to hear what the headphones get, and
    /// nothing else. After the hello it is sent sound only, in frames of
    /// `iem-engine-proto`'s media, as long as the mixer runs.
    Hear { proto: u16, who: String },
    /// Asks for a change. The answer carries the same `id`; `by` says for the
    /// log who wants it.
    Do {
        id: u64,
        by: String,
        command: Command,
    },
    /// The hall says that somebody speaks into these sources, which are one
    /// microphone, and into no other one; or, with none, that this is not so. It
    /// holds for five seconds. For engines from [`KNOWS_ALONE`] on.
    Alone { sources: Vec<SourceId> },
    /// How much louder the sound of a submaster comes to its devices, in dB
    /// within [`LEAD_DB`](crate::LEAD_DB), in the place of what was told before.
    /// It is there after a second, and stays until something else is told or
    /// the mixer starts anew. For engines from [`KNOWS_LEAD`] on.
    Lead { submaster: String, db: f64 },
    /// Whether what keeps a strip silent runs
    /// ([`StripView::silent_while`](crate::StripView::silent_while)). It holds for
    /// two seconds; after them nobody knows, and the strip is silent. For
    /// engines from [`KNOWS_SERVICE`] on.
    Service { strip: String, runs: bool },
}

/// The first version of the engine that understands [`ToEngine::Alone`].
pub const KNOWS_ALONE: (u32, u32) = (0, 18);
/// The same of [`ToEngine::Lead`] and [`Command::Hold`].
pub const KNOWS_LEAD: (u32, u32) = (0, 26);
/// The same of [`ToEngine::Service`]. One from before has no such strips.
pub const KNOWS_SERVICE: (u32, u32) = (0, 30);
/// The same of [`Command::AtOnce`] and [`Command::Glide`].
pub const KNOWS_AT_ONCE: (u32, u32) = (0, 31);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum FromEngine {
    /// The answer to a hello: the version both speak, and which engine it is.
    /// `run` is another one after every start.
    Hello {
        proto: u16,
        version: String,
        run: String,
    },
    /// After the hello, and when the site was read anew.
    Desk(Desk),
    /// After the hello and after every change, whoever made it.
    State(State),
    Values(Values),
    Status(Status),
    /// The answer to [`ToEngine::Do`]: done, or why not.
    Done {
        id: u64,
        error: Option<String>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CompressorSettings, DeviceSettings, Fader, InsertId, Listen, Place, StripState};

    fn there_and_back<T>(message: &T, text: &str)
    where
        T: Serialize + for<'a> Deserialize<'a> + PartialEq + std::fmt::Debug,
    {
        assert_eq!(serde_json::to_string(message).unwrap(), text);
        assert_eq!(&serde_json::from_str::<T>(text).unwrap(), message);
    }

    /// What an older or newer program reads must stay as it is.
    #[test]
    fn the_messages_look_the_same_in_every_version() {
        let ask = |command| ToEngine::Do {
            id: 7,
            by: "page".into(),
            command,
        };
        there_and_back(
            &ToEngine::Hello {
                proto: 1,
                who: "x".into(),
            },
            r#"{"type":"hello","proto":1,"who":"x"}"#,
        );
        there_and_back(
            &ToEngine::Alone {
                sources: vec![SourceId {
                    strip: "voice".into(),
                    source: "cable".into(),
                }],
            },
            r#"{"type":"alone","sources":[{"strip":"voice","source":"cable"}]}"#,
        );
        there_and_back(
            &ToEngine::Service {
                strip: "voice".into(),
                runs: true,
            },
            r#"{"type":"service","strip":"voice","runs":true}"#,
        );
        there_and_back(
            &ask(Command::Fader {
                of: Fader::Submaster("speech".into()),
                db: -6.5,
            }),
            r#"{"type":"do","id":7,"by":"page","command":{"do":"fader","of":{"submaster":"speech"},"db":-6.5}}"#,
        );
        there_and_back(
            &ask(Command::Plugins {
                insert: InsertId {
                    at: Place::Source {
                        strip: "voice".into(),
                        source: "cable".into(),
                    },
                    nth: 1,
                },
                on: false,
            }),
            r#"{"type":"do","id":7,"by":"page","command":{"do":"plugins","insert":{"at":{"source":{"strip":"voice","source":"cable"}},"nth":1},"on":false}}"#,
        );
        for (looks, text) in [(false, ""), (true, r#","looks":true"#)] {
            let start = r#"{"type":"do","id":7,"by":"page","command":{"do":"window","insert":{"at":{"strip":"voice"},"nth":0},"plugin":1,"open":true"#;
            there_and_back(
                &ask(Command::Window {
                    insert: InsertId {
                        at: Place::Strip("voice".into()),
                        nth: 0,
                    },
                    plugin: 1,
                    open: true,
                    looks,
                }),
                &format!("{start}{text}}}}}"),
            );
        }
        there_and_back(
            &ask(Command::Listen {
                to: Listen::Strip("voice".into()),
            }),
            r#"{"type":"do","id":7,"by":"page","command":{"do":"listen","to":{"what":"strip","id":"voice"}}}"#,
        );
        there_and_back(
            &ask(Command::Listen {
                to: Listen::Inside {
                    at: Place::Strip("voice".into()),
                    behind: 1,
                },
            }),
            r#"{"type":"do","id":7,"by":"page","command":{"do":"listen","to":{"what":"inside","id":{"at":{"strip":"voice"},"behind":1}}}}"#,
        );
        there_and_back(
            &ask(Command::Listen {
                to: Listen::Alike {
                    at: Place::Submaster("speech".into()),
                    behind: true,
                },
            }),
            r#"{"type":"do","id":7,"by":"page","command":{"do":"listen","to":{"what":"alike","id":{"at":{"submaster":"speech"},"behind":true}}}}"#,
        );
        there_and_back(
            &ask(Command::Device {
                insert: InsertId {
                    at: Place::Strip("voice".into()),
                    nth: 0,
                },
                settings: DeviceSettings::Compressor(CompressorSettings {
                    threshold_db: -9.0,
                    ratio: f64::INFINITY,
                    attack_ms: 0.5,
                    release_ms: 100.0,
                    knee_db: 1.0,
                    gain_db: 0.0,
                    look_ahead_ms: 10.0,
                }),
                on: true,
            }),
            r#"{"type":"do","id":7,"by":"page","command":{"do":"device","insert":{"at":{"strip":"voice"},"nth":0},"settings":{"kind":"compressor","threshold_db":-9.0,"ratio":null,"attack_ms":0.5,"release_ms":100.0,"knee_db":1.0,"gain_db":0.0,"look_ahead_ms":10.0},"on":true}}"#,
        );
        for (lufs, told) in [(Some(-23.5), "-23.5"), (None, "null")] {
            let of = Fader::Strip("voice".into());
            there_and_back(
                &ask(Command::Point { of, lufs }),
                &format!(
                    r#"{{"type":"do","id":7,"by":"page","command":{{"do":"point","of":{{"strip":"voice"}},"lufs":{told}}}}}"#
                ),
            );
        }
        there_and_back(
            &ask(Command::MeasureAgain),
            r#"{"type":"do","id":7,"by":"page","command":{"do":"measure-again"}}"#,
        );
        there_and_back(
            &FromEngine::Done { id: 7, error: None },
            r#"{"type":"done","id":7,"error":null}"#,
        );
        let mut state = State::default();
        state.strips.insert(
            "voice".into(),
            StripState {
                auto: false,
                fader_db: 0.0,
                pan: 0.0,
                muted: true,
                source: "cable".into(),
                sources: Default::default(),
                point_lufs: None,
            },
        );
        there_and_back(
            &FromEngine::State(state),
            r#"{"type":"state","strips":{"voice":{"fader_db":0.0,"pan":0.0,"muted":true,"source":"cable"}},"submasters":{},"listen":{"what":"stream"}}"#,
        );
    }

    #[test]
    fn what_a_reader_does_not_know_is_left_out_and_what_is_missing_has_a_default() {
        let read = |text| serde_json::from_str::<FromEngine>(text).unwrap();
        assert_eq!(
            read(r#"{"type":"status","power":true,"weather":"fine"}"#),
            FromEngine::Status(Status {
                power: true,
                ..Status::default()
            })
        );
        assert_eq!(
            read(r#"{"type":"values"}"#),
            FromEngine::Values(Values::default())
        );
        assert_eq!(
            read(r#"{"type":"desk"}"#),
            FromEngine::Desk(Desk::default())
        );
    }
}
