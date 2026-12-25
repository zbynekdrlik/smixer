//! What can be asked of the engine.

use serde::{Deserialize, Serialize};
use sx_dsp::DeviceSettings;

use crate::desk::{Fader, InsertId};
use crate::state::Listen;

/// A change. It is made whole or not at all; the state sent after it says what
/// came of it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "kebab-case")]
pub enum Command {
    /// Moves a fader, in dB.
    Fader {
        of: Fader,
        db: f64,
    },
    Mute {
        of: Fader,
        muted: bool,
    },
    /// Places a strip between left (-1) and right (1).
    Pan {
        strip: String,
        pan: f64,
    },
    /// Chooses the source a strip is heard from.
    Choose {
        strip: String,
        source: String,
    },
    /// Corrects the level of a source.
    Trim {
        strip: String,
        source: String,
        db: f64,
    },
    /// Keeps how loud the sound comes to a strip's or a submaster's inserts when
    /// they do what they were tuned for, in LUFS; nothing forgets it.
    Point {
        of: Fader,
        lufs: Option<f64>,
    },
    /// Says how much later than the others a source arrives.
    Late {
        strip: String,
        source: String,
        ms: f64,
    },
    /// Chooses what the headphones get.
    Listen {
        to: Listen,
    },
    /// Begins the programme's loudness and its true peak anew.
    MeasureAgain,
    /// Takes a chain of plug-ins out of the sound or puts it back. The sound
    /// stays in its place in time.
    Plugins {
        insert: InsertId,
        on: bool,
    },
    /// Sets a device of ours, whole, and takes it out of the sound or puts it
    /// back.
    Device {
        insert: InsertId,
        settings: DeviceSettings,
        on: bool,
    },
    /// Opens a plug-in's window on the computer's screen, or closes it.
    Window {
        insert: InsertId,
        plugin: usize,
        open: bool,
    },
    /// On, or off: no Dante device, no plug-ins, no sound. It outlives a
    /// restart.
    Power {
        on: bool,
    },
    /// Ends the engine's program once everything that was set is saved: how a
    /// new version takes its place.
    End,
}
