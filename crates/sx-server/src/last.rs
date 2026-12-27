//! The mixer as it was last, on the disk. A server that starts while no engine
//! runs shows it until the engine tells how it is: when the stream comes from
//! Ableton Live, its faders are moved from the page also then.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sx_proto::{Desk, State};
use tokio::time::{MissedTickBehavior, interval};

use crate::engine::Engine;

/// In the server's folder.
const FILE: &str = "last.json";
/// It is written at most so often.
const EVERY: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Last {
    pub desk: Desk,
    pub state: State,
}

/// What is kept in the folder `data`; nothing when it is not there or damaged:
/// the engine tells all of it anew.
pub fn read(data: &Path) -> Option<Last> {
    let kept = std::fs::read(data.join(FILE));
    kept.and_then(|kept| Ok(serde_json::from_slice(&kept)?))
        .inspect_err(|error| tracing::warn!(%error, "no mix is known from before"))
        .ok()
}

/// The file is the old one or the new one at any moment, whole.
fn write(data: &Path, last: &Last) -> io::Result<()> {
    let part = data.join(FILE).with_extension("part");
    std::fs::write(&part, serde_json::to_vec(last)?)?;
    std::fs::rename(&part, data.join(FILE))
}

/// What has to be written when `kept` is there and it is so `now`.
fn changed(kept: &mut Option<Last>, now: Option<Last>) -> Option<Last> {
    let now = now.filter(|now| kept.as_ref() != Some(now))?;
    Some(kept.insert(now).clone())
}

/// Keeps in `data` how the mixer is, for ever. `kept` is what is there already.
pub async fn keep(engine: Arc<Engine>, data: PathBuf, mut kept: Option<Last>) {
    let mut pace = interval(EVERY);
    pace.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        pace.tick().await;
        let Some(last) = changed(&mut kept, engine.last()) else {
            continue;
        };
        let data = data.clone();
        let written = tokio::task::spawn_blocking(move || write(&data, &last)).await;
        // It is tried again with the next change.
        if let Err(error) = written.unwrap_or_else(|error| Err(io::Error::other(error))) {
            tracing::error!(%error, "the mix cannot be kept");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn last(name: &str) -> Last {
        let desk = Desk {
            strips: vec![sx_proto::StripView {
                id: name.into(),
                ..Default::default()
            }],
            ..Desk::default()
        };
        let state = State::default();
        Last { desk, state }
    }

    #[test]
    fn what_was_written_is_read_and_replaced() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(read(folder.path()), None);
        for name in ["one", "two"] {
            write(folder.path(), &last(name)).unwrap();
            assert_eq!(read(folder.path()), Some(last(name)));
        }
        // Nothing else stays behind.
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);
        std::fs::write(folder.path().join(FILE), [0; 40]).unwrap();
        assert_eq!(read(folder.path()), None);
    }

    #[test]
    fn it_is_written_only_when_it_changes() {
        let mut kept = None;
        assert_eq!(changed(&mut kept, None), None);
        for name in ["one", "two", "one"] {
            assert_eq!(changed(&mut kept, Some(last(name))), Some(last(name)));
            assert_eq!(changed(&mut kept, Some(last(name))), None);
            assert_eq!(changed(&mut kept, None), None);
        }
    }
}
