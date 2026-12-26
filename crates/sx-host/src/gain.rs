//! How much stronger or weaker the sound is behind a chain than before it.

/// Two thirds of what is told are of the last so many seconds: what an eye can
/// follow.
const LATELY: f64 = 0.2;
/// Weaker sound, in dB of full scale, says nothing: a plug-in may add noise of
/// its own to it.
const SILENCE: f64 = -60.0;

/// The squares of the samples of a piece of sound, before the chain and behind
/// it: of the same moment, however long it is on its way through.
pub(crate) type Energy = [f64; 2];

/// Hears a chain, quantum by quantum.
#[derive(Default)]
pub(crate) struct Gain {
    energy: Energy,
    frames: f64,
}

impl Gain {
    /// Takes the next `frames` frames at `rate`, and nothing when the plug-ins
    /// were not all there is to hear. What comes back is the gain in dB; there
    /// is none of silence.
    pub(crate) fn add(&mut self, energy: Option<Energy>, frames: usize, rate: f64) -> Option<f64> {
        let frames = frames as f64;
        let stays = (-frames / (LATELY * rate)).exp();
        let more = energy.unwrap_or_default();
        for (sum, more) in self.energy.iter_mut().zip(more) {
            *sum = *sum * stays + more;
            // A broken sample is not held against all that comes after it.
            if !sum.is_finite() {
                *sum = 0.0;
            }
        }
        self.frames = self.frames * stays + frames;
        let [before, behind] = self.energy;
        let is_sound = before / self.frames > 10_f64.powf(SILENCE / 10.0) && behind > 0.0;
        is_sound.then(|| 10.0 * (behind / before).log10())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 1_000.0;
    const FRAMES: usize = 20;

    /// So many frames of sound of this strength, before the chain and behind
    /// it, in dB.
    fn sound(before: f64, behind: f64) -> Option<Energy> {
        Some([before, behind].map(|db| FRAMES as f64 * 10_f64.powf(db / 10.0)))
    }

    fn after(gain: &mut Gain, quanta: usize, energy: Option<Energy>) -> Option<f64> {
        let told = (0..quanta).map(|_| gain.add(energy, FRAMES, RATE));
        told.last().flatten()
    }

    fn near(is: Option<f64>, wanted: f64) {
        assert!((is.unwrap() - wanted).abs() < 0.01, "{is:?}, not {wanted}");
    }

    #[test]
    fn it_is_told_from_the_first_sound_on() {
        let mut gain = Gain::default();
        assert_eq!(after(&mut gain, 1, sound(-200.0, -200.0)), None);
        near(after(&mut gain, 1, sound(-20.0, -14.0)), 6.0);
        near(after(&mut gain, 100, sound(-20.0, -14.0)), 6.0);
        // After a fifth of a second two thirds are of the new sound.
        let new = 1.0 - (-1.0_f64).exp();
        let wanted = 10.0 * (4.0 * (1.0 - new) + new).log10();
        let told = after(&mut gain, 10, sound(-20.0, -20.0)).unwrap();
        assert!((told - wanted).abs() < 0.05, "{told}, not {wanted}");
    }

    #[test]
    fn silence_says_nothing() {
        let mut gain = Gain::default();
        near(after(&mut gain, 200, sound(-59.9, -80.0)), -20.1);
        assert_eq!(after(&mut gain, 200, sound(-60.1, -40.0)), None);
        // Nothing ever came out.
        let mut gain = Gain::default();
        assert_eq!(after(&mut gain, 200, sound(-20.0, f64::NEG_INFINITY)), None);
    }

    #[test]
    fn a_time_without_the_plug_ins_changes_nothing_and_a_long_one_is_silence() {
        let mut gain = Gain::default();
        after(&mut gain, 100, sound(-20.0, -23.0));
        near(after(&mut gain, 10, None), -3.0);
        near(after(&mut gain, 1, sound(-20.0, -23.0)), -3.0);
        assert_eq!(after(&mut gain, 100, None), None);
    }

    #[test]
    fn a_broken_sample_is_forgotten() {
        let mut gain = Gain::default();
        assert_eq!(after(&mut gain, 1, Some([f64::NAN, f64::INFINITY])), None);
        near(after(&mut gain, 1, sound(-20.0, -23.0)), -3.0);
    }
}
