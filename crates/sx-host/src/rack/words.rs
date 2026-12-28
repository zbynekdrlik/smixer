//! What the engine and a rack say to each other besides the sound.

use std::io::{self, Read, Write};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::chain::{HostError, Knob, Plugin};
use crate::events::{Event, Status};
use crate::state::SavedState;

/// The variable by which a process knows that it is to be a rack. It says where
/// the engine is, with the secret by which that knows its rack.
pub(crate) const VARIABLE: &str = "SMIXER_RACK";

/// The first line from the rack: the secret, and which smixer it is of.
pub(crate) fn greeting(secret: &str) -> String {
    format!("{secret} {}\n", env!("CARGO_PKG_VERSION"))
}

/// No message is longer: settings are some hundred kilobytes.
const LONGEST: u32 = 64 << 20;

/// What a rack is asked for. It answers one after the other.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum Ask {
    /// First of all.
    Open(Open),
    Save,
    OpenWindow(usize),
    CloseWindow(usize),
    HasWindow,
    Knobs(usize),
    Words(usize, u64, f64),
    Turn(usize, u64, f64),
}

/// The chain it is to have.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Open {
    /// The file with the sound ([`Ring`](super::ring::Ring)).
    pub(crate) ring: String,
    pub(crate) plugins: Vec<Plugin>,
    pub(crate) rate: u32,
    pub(crate) quantum: usize,
    /// [`Room::to_variable`](crate::Room::to_variable)
    pub(crate) room: String,
    pub(crate) variables: Vec<(String, String)>,
}

/// What a rack tells.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum Tell {
    /// They still load. Again and again, so that a rack that hangs is known from
    /// one that needs its time.
    Loading,
    /// The plug-ins run, or why they do not. In the second case it ends.
    Opened(Result<Running, HostError>),
    /// To what it was asked for last.
    Answer(Result<Said, HostError>),
    Event(Event),
    /// Again and again.
    Status(Status),
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Running {
    pub(crate) names: Vec<String>,
    /// The way through the whole chain, in frames.
    pub(crate) latency: usize,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum Said {
    Done,
    Saved(Vec<Option<SavedState>>),
    /// The handle and the process of a window, and under Wine the number it has
    /// outside.
    Window(u64, u32, Option<u32>),
    HasWindow(bool),
    Knobs(Vec<Knob>),
    Words(String),
}

/// Sends a message as one piece.
pub(crate) fn send(to: &mut impl Write, message: &impl Serialize) -> io::Result<()> {
    let mut bytes = vec![0; 4];
    bytes = postcard::to_extend(message, bytes).map_err(io::Error::other)?;
    let length = u32::try_from(bytes.len() - 4).map_err(io::Error::other)?;
    bytes[..4].copy_from_slice(&length.to_le_bytes());
    to.write_all(&bytes)
}

/// Waits for the next message.
pub(crate) fn receive<T: DeserializeOwned>(from: &mut impl Read) -> io::Result<T> {
    let mut length = [0; 4];
    from.read_exact(&mut length)?;
    let length = u32::from_le_bytes(length);
    if length > LONGEST {
        return Err(io::Error::other("a message is too long to be one"));
    }
    let mut bytes = vec![0; length as usize];
    from.read_exact(&mut bytes)?;
    postcard::from_bytes(&bytes).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_come_one_after_the_other_as_they_were_sent() {
        let mut way = Vec::new();
        send(&mut way, &Ask::Turn(1, 70_000, 0.25)).unwrap();
        let states = vec![None, Some(SavedState::new(vec![7; 100_000]))];
        send(&mut way, &Tell::Answer(Ok(Said::Saved(states.clone())))).unwrap();
        send(&mut way, &Tell::Answer(Err(HostError::Down))).unwrap();

        let mut way = &way[..];
        let first: Ask = receive(&mut way).unwrap();
        assert!(matches!(first, Ask::Turn(1, 70_000, 0.25)));
        let second: Tell = receive(&mut way).unwrap();
        assert!(matches!(second, Tell::Answer(Ok(Said::Saved(all))) if all == states));
        let third: Tell = receive(&mut way).unwrap();
        assert!(matches!(third, Tell::Answer(Err(HostError::Down))));
        assert!(receive::<Tell>(&mut way).is_err(), "nothing is left");
    }

    #[test]
    fn what_is_no_message_takes_no_memory() {
        let error = receive::<Tell>(&mut &b"HTTP/1.1 400"[..]).unwrap_err();
        assert!(error.to_string().contains("too long"), "{error}");
    }
}
