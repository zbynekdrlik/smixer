//! Levels and loudness, many times a second.

use serde::{Deserialize, Serialize};

/// Everything under this level is told as this one, in dB.
pub const SILENCE_DB: f32 = -120.0;

/// A linear level in dB of full scale, to a tenth.
#[must_use]
pub fn level(linear: f64) -> f32 {
    let db = 20.0 * linear.max(0.0).log10();
    ((db * 10.0).round() / 10.0).max(f64::from(SILENCE_DB)) as f32
}

/// In the order of the [`crate::Desk`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Values {
    pub strips: Vec<StripValues>,
    pub submasters: Vec<SoundValues>,
    pub stream: StreamValues,
    /// In the order of [`crate::Desk::all_inserts`].
    pub inserts: Vec<InsertValues>,
    /// How much louder HOLD makes what comes to the devices of each submaster,
    /// in dB; nothing while it does so at none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub leads_db: Vec<f32>,
    /// Of the submasters with inserts. A few times a second: in the other values
    /// there are none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub spectra: Vec<SpectrumValues>,
}

/// The band of a spectrum around 1 kHz, and how many of them an octave has.
pub const BAND_1_KHZ: f64 = 30.0;
pub const BANDS_AN_OCTAVE: f64 = 6.0;

/// How strong the sound of a submaster is by frequency, in dB in each band.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpectrumValues {
    /// Its place in [`crate::Desk::submasters`].
    pub of: usize,
    /// As it comes to its inserts, from the lowest band on.
    pub before: Vec<f32>,
    /// Behind them.
    pub behind: Vec<f32>,
}

/// The sound at an insert: the highest levels since the values before, left
/// and right, in dB.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct InsertValues {
    pub before: [f32; 2],
    pub behind: [f32; 2],
    /// The most a device of ours lowered it by, in dB: nothing or less. A
    /// plug-in does not tell.
    pub lowers_db: f32,
}

/// A sound: the highest level since the values before, left and right, in dB,
/// and its loudness.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundValues {
    pub peak: [f32; 2],
    /// The same before the fader, pan and mute; nothing from an engine that
    /// does not tell it yet, and for the stream, which has no fader.
    pub before: Option<[f32; 2]>,
    /// Before the fader, behind the inserts.
    pub loud: Loud,
    /// As it comes to the inserts: of a strip the chosen source behind its
    /// trim, of a submaster the sum of its strips. Nothing for the stream, and
    /// from an engine older than 0.9.
    pub input: Loud,
}

impl SoundValues {
    /// What a meter shows, left and right, in dB: the levels behind the fader,
    /// and of one that is muted what they would be with the fader at `db`.
    #[must_use]
    pub fn shown(&self, db: f64, muted: bool) -> [f32; 2] {
        match self.before.filter(|_| muted) {
            Some(before) => before.map(|peak| peak + db as f32),
            None => self.peak,
        }
    }
}

/// Loudness in LUFS; nothing for silence and before enough was heard.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Loud {
    /// Over 400 ms.
    pub momentary: Option<f32>,
    /// Over three seconds.
    pub short_term: Option<f32>,
    /// Of the voice in the three seconds, without its pauses.
    pub voice: Option<f32>,
    /// Of the three seconds as EBU R128 has a whole programme: the pauses
    /// between words do not count, however loud somebody speaks. Nothing from an
    /// engine older than 0.30.1.
    pub words: Option<f32>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StripValues {
    pub sound: SoundValues,
    /// The levels of all its sources, chosen or not, after trim and inserts.
    pub sources: Vec<[f32; 2]>,
    /// What AUTO adds to the trim of the chosen source right now, in dB.
    pub auto_db: f32,
    /// Whether the chosen source is known to be the only microphone somebody
    /// speaks into ([`crate::ToEngine::Alone`]).
    pub alone: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StreamValues {
    pub sound: SoundValues,
    /// Since the start or the last [`crate::Command::MeasureAgain`], in LUFS.
    pub integrated: Option<f32>,
    /// The same, in dB.
    pub true_peak: Option<f32>,
    /// What the safety limiter takes away, in dB; nothing in normal use.
    pub limiter_db: f32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_is_told_to_a_tenth_and_never_as_nothing() {
        assert_eq!(level(1.0), 0.0);
        assert_eq!(level(2.0), 6.0);
        assert_eq!(level(0.501_187_233_627_272_2), -6.0);
        assert_eq!(level(0.5), -6.0);
        assert_eq!(level(0.45), -6.9);
        assert_eq!(level(1.1e-6), -119.2);
        for silent in [1e-9, 0.0, -1.0, f64::NAN] {
            assert_eq!(level(silent), SILENCE_DB);
        }
    }

    #[test]
    fn a_muted_sound_shows_what_it_would_be() {
        let sound = SoundValues {
            peak: [-20.0, -10.0],
            before: Some([-8.0, -5.0]),
            ..SoundValues::default()
        };
        assert_eq!(sound.shown(-6.0, false), [-20.0, -10.0]);
        assert_eq!(sound.shown(-6.0, true), [-14.0, -11.0]);
        // An older engine does not say what comes to the fader.
        let sound = SoundValues {
            before: None,
            ..sound
        };
        assert_eq!(sound.shown(-6.0, true), [-20.0, -10.0]);
    }
}
