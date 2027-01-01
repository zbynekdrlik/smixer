//! What can be asked of the engine.

use crate::DeviceSettings;
use serde::{Deserialize, Serialize};

use crate::desk::{Fader, InsertId, PluginId, SourceId};
use crate::state::Listen;

/// The first version of the engine that understands [`Command::FindLag`].
pub const FINDS_LAG: (u32, u32) = (0, 19);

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
    /// Moves a fader that is on its way, if it still stands at `from`: whoever
    /// moved it meanwhile has it, and the state says so.
    Glide {
        of: Fader,
        from: f64,
        db: f64,
    },
    /// Several moves of faders, mutes and pans at once: one change for the sound,
    /// one line in the log and one state for everybody. When one of them cannot
    /// be done, none is.
    AtOnce {
        all: Vec<Command>,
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
    /// Has the mixer hold a strip's sound on its point by itself, or not any
    /// more. What it added then becomes part of the trim, so that nothing jumps.
    Auto {
        strip: String,
        on: bool,
    },
    /// Has the loudness of a submaster in the stream held, or led by hand alone.
    Hold {
        submaster: String,
        on: bool,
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
    /// Keeps the tuning as it is now, to compare with. The one saved before is
    /// forgotten.
    SaveTuning,
    /// Lets the saved tuning be heard, or again the one of now. Until then
    /// nothing of the tuning can be changed.
    Compare {
        saved: bool,
    },
    /// The saved tuning, which is heard, becomes the one of now, and that one
    /// the saved one: a second time leads back.
    UseSaved,
    /// Has these plug-ins learn from the sound that comes to them, each in a
    /// second one beside it that nobody hears. What came of it becomes the saved
    /// tuning.
    Learn {
        plugins: Vec<PluginId>,
    },
    /// Ends that early: what was learned by then is kept, or nothing.
    EndLearning {
        keep: bool,
    },
    /// Finds out how much later the source `of` hears what `after` does
    /// ([`crate::LagStatus`]). There is one such comparison at a time, and it ends
    /// by itself: once the answer is sure, or after two minutes.
    FindLag {
        of: SourceId,
        after: SourceId,
    },
    /// Ends that, and forgets it.
    EndLag,
    /// Opens a plug-in's window on the computer's screen, or closes it.
    Window {
        insert: InsertId,
        plugin: usize,
        open: bool,
        /// It is only looked at: nothing in it changes until it is asked for
        /// without this.
        #[serde(default, skip_serializing_if = "is_not")]
        looks: bool,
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

// serde wants it by reference.
#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_not(it: &bool) -> bool {
    !it
}

impl Command {
    /// Whether it is nothing but a step of faders on their way: there are 25 of
    /// them a second.
    #[must_use]
    pub fn glides(&self) -> bool {
        match self {
            Self::Glide { .. } => true,
            Self::AtOnce { all } => all.iter().all(Self::glides),
            _ => false,
        }
    }

    /// Whether it changes what is saved and compared ([`crate::Tuning`]).
    #[must_use]
    pub fn tunes(&self) -> bool {
        match self {
            Self::Trim { .. }
            | Self::Auto { .. }
            | Self::Point { .. }
            | Self::Late { .. }
            | Self::Plugins { .. }
            | Self::Device { .. } => true,
            Self::Fader { .. }
            | Self::Glide { .. }
            | Self::AtOnce { .. }
            | Self::Mute { .. }
            | Self::Pan { .. }
            | Self::Choose { .. }
            | Self::Hold { .. }
            | Self::Listen { .. }
            | Self::MeasureAgain
            | Self::SaveTuning
            | Self::Compare { .. }
            | Self::UseSaved
            | Self::Learn { .. }
            | Self::EndLearning { .. }
            | Self::FindLag { .. }
            | Self::EndLag
            | Self::Window { .. }
            | Self::Power { .. }
            | Self::End => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_steps_of_faders_on_their_way_glide() {
        let of = Fader::Strip("voice".into());
        let glide = Command::Glide {
            of: of.clone(),
            from: 0.0,
            db: -1.0,
        };
        let fader = Command::Fader { of, db: -1.0 };
        let both = |one: &Command, two: &Command| Command::AtOnce {
            all: vec![one.clone(), two.clone()],
        };
        assert!(glide.glides());
        assert!(both(&glide, &glide).glides());
        assert!(!fader.glides());
        assert!(!both(&glide, &fader).glides());
        assert!(!Command::MeasureAgain.glides());
    }
}
