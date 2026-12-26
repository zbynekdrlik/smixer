//! What is heard of a chain: the plug-ins' sound while it is there, and while
//! it is not, the dry sound from the same place in time.

use crate::gain::Energy;
use crate::gather::{Quantum, Single};

/// The past of one channel, to play it later. Before it there is silence.
struct Line {
    ring: Vec<f64>,
    /// Where the next sample goes.
    end: usize,
    /// How many samples there are; those further back are older than the past.
    held: usize,
    /// So many of the next ones are not sound yet, and older than the past too.
    empty: usize,
}

impl Line {
    fn push(&mut self, sound: &[f64]) {
        for &sample in sound {
            self.ring[self.end] = sample;
            self.end = (self.end + 1) % self.ring.len();
        }
        let empty = self.empty.min(sound.len());
        self.empty -= empty;
        self.held = (self.held + sound.len() - empty).min(self.ring.len());
    }

    /// The sample that came `back` frames before the next one to come.
    fn back(&self, back: usize) -> f64 {
        if back > self.held {
            return 0.0;
        }
        let length = self.ring.len();
        self.ring[(self.end + length - back) % length]
    }
}

/// Chooses between the two sounds quantum by quantum. Every change takes one
/// quantum, so that nothing clicks.
pub(crate) struct Cover {
    past: [Line; 2],
    /// The last sample heard.
    last: [f64; 2],
    /// The last quantum ended with the plug-ins' sound.
    wet: bool,
}

impl Cover {
    /// For delays up to `longest` frames. It begins with the plug-ins' sound.
    pub(crate) fn new(longest: usize) -> Self {
        let line = || Line {
            // One more than the longest delay, for the sample before the first.
            ring: vec![0.0; longest + 1],
            end: 0,
            held: 0,
            empty: 0,
        };
        Self {
            past: [line(), line()],
            last: [0.0; 2],
            wet: true,
        }
    }

    /// Forgets the sound before now. There is silence until the next sound had
    /// its time to get through, whatever the plug-ins still have from before.
    /// `empty` frames of the next quantum come before that sound.
    pub(crate) fn restart(&mut self, empty: usize) {
        // The rings are long. What is in them stays, out of reach.
        for past in &mut self.past {
            (past.held, past.empty) = (0, empty);
        }
        self.last = [0.0; 2];
        self.wet = true;
    }

    /// Takes the sound that came in last and says what is heard next. `latency`
    /// is the way through the chain in frames, which the dry sound takes too.
    /// `plugins` is their sound for the quantum to be heard, or `None` when
    /// there is none; `wanted` is false when the dry sound is heard all the
    /// same. What comes back is how strong the dry sound and theirs are, when
    /// only theirs is heard.
    pub(crate) fn play(
        &mut self,
        coming: &Quantum,
        plugins: Option<&Single>,
        wanted: bool,
        latency: usize,
        heard: &mut Quantum,
    ) -> Option<Energy> {
        let wet = wanted && plugins.is_some();
        let mut energy = [0.0; 2];
        for (channel, heard) in heard.iter_mut().enumerate() {
            let past = &mut self.past[channel];
            past.push(&coming[channel]);
            // How far the last sample was from the dry sound. Without the
            // plug-ins' sound to fade from, this is what fades.
            let step = self.last[channel] - past.back(latency + 1);
            let step = if step.is_finite() { step } else { 0.0 };
            let frames = heard.len();
            for (frame, heard) in heard.iter_mut().enumerate() {
                let back = latency.saturating_sub(frame);
                if back > past.held {
                    *heard = 0.0;
                    continue;
                }
                let dry = past.back(back);
                let share = (frame + 1) as f64 / frames as f64;
                *heard = match plugins {
                    Some(sound) => {
                        let sound = f64::from(sound[channel][frame]);
                        match (self.wet, wet) {
                            (true, true) => {
                                for (sum, sample) in energy.iter_mut().zip([dry, sound]) {
                                    *sum += sample * sample;
                                }
                                sound
                            }
                            (true, false) => sound + (dry - sound) * share,
                            (false, true) => dry + (sound - dry) * share,
                            (false, false) => dry,
                        }
                    }
                    None => dry + step * (1.0 - share),
                };
            }
            self.last[channel] = heard.last().copied().unwrap_or_default();
        }
        let only_wet = self.wet && wet;
        self.wet = wet;
        only_wet.then_some(energy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUANTUM: usize = 4;

    /// A chain that halves the sound, with one frame counted up as the sound.
    struct Rig {
        cover: Cover,
        frame: usize,
        /// What was said of the last quantum.
        energy: Option<Energy>,
    }

    impl Rig {
        fn new() -> Self {
            Self {
                cover: Cover::new(100),
                frame: 0,
                energy: None,
            }
        }

        /// The dry sound at `frame`: a count, so that every sample tells its
        /// place.
        fn dry(frame: usize, latency: usize) -> f64 {
            (frame as f64 - latency as f64).max(0.0)
        }

        /// What is heard in the quantum after the one that comes in now, with
        /// the dry sound beside it.
        fn next(
            &mut self,
            there: bool,
            wanted: bool,
            latency: usize,
        ) -> ([f64; QUANTUM], [f64; QUANTUM]) {
            let coming: Vec<f64> = (self.frame..self.frame + QUANTUM)
                .map(|frame| frame as f64)
                .collect();
            self.frame += QUANTUM;
            let dry: [f64; QUANTUM] =
                std::array::from_fn(|frame| Self::dry(self.frame + frame, latency));
            let halved: Vec<f32> = dry.iter().map(|sample| *sample as f32 / 2.0).collect();
            let mut heard = [vec![0.0; QUANTUM], vec![0.0; QUANTUM]];
            self.energy = self.cover.play(
                &[coming.clone(), coming],
                there.then_some(&[halved.clone(), halved]),
                wanted,
                latency,
                &mut heard,
            );
            assert_eq!(heard[0], heard[1]);
            (std::array::from_fn(|frame| heard[0][frame]), dry)
        }
    }

    fn half(dry: [f64; QUANTUM]) -> [f64; QUANTUM] {
        dry.map(|sample| sample / 2.0)
    }

    #[test]
    fn the_plug_ins_are_heard_as_they_are_while_they_are_there() {
        let mut rig = Rig::new();
        for _ in 0..5 {
            let (heard, dry) = rig.next(true, true, 6);
            assert_eq!(heard, half(dry));
            // Of both sides, and of the same moment.
            let dry: f64 = dry.iter().map(|sample| 2.0 * sample * sample).sum();
            assert_eq!(rig.energy, Some([dry, dry / 4.0]));
        }
    }

    #[test]
    fn without_the_plug_ins_the_last_sample_leads_over_to_the_dry_sound() {
        let mut rig = Rig::new();
        for _ in 0..3 {
            rig.next(true, true, 6);
        }
        // Heard last: frame 15, half of 9, so 4.5 below the dry sound.
        let (heard, dry) = rig.next(false, true, 6);
        assert_eq!(rig.energy, None);
        assert_eq!(dry, [10.0, 11.0, 12.0, 13.0]);
        assert_eq!(
            heard,
            [10.0 - 4.5 * 0.75, 11.0 - 4.5 * 0.5, 12.0 - 4.5 * 0.25, 13.0]
        );
        let (heard, dry) = rig.next(false, true, 6);
        assert_eq!(heard, dry);
        // Back again: from the dry sound to the plug-ins'.
        let (heard, dry) = rig.next(true, true, 6);
        assert_eq!(
            heard,
            [dry[0] * 0.875, dry[1] * 0.75, dry[2] * 0.625, dry[3] * 0.5]
        );
        assert_eq!(rig.energy, None, "both are heard");
        let (heard, dry) = rig.next(true, true, 6);
        assert_eq!(heard, half(dry));
    }

    #[test]
    fn switched_off_the_dry_sound_is_heard_from_the_same_place() {
        let mut rig = Rig::new();
        for _ in 0..3 {
            rig.next(true, true, 6);
        }
        let (heard, dry) = rig.next(true, false, 6);
        assert_eq!(
            heard,
            [dry[0] * 0.625, dry[1] * 0.75, dry[2] * 0.875, dry[3]]
        );
        // Whether the plug-ins are there makes no difference now.
        for there in [true, false, true] {
            let (heard, dry) = rig.next(there, false, 6);
            assert_eq!(heard, dry);
        }
    }

    #[test]
    fn a_longer_way_moves_the_dry_sound_without_a_step() {
        let mut rig = Rig::new();
        for _ in 0..4 {
            rig.next(false, true, 6);
        }
        let (heard, dry) = rig.next(false, true, 10);
        assert_eq!(dry, [10.0, 11.0, 12.0, 13.0]);
        // Heard last: 13, which is now 4 ahead of its place.
        assert_eq!(heard, [13.0, 13.0, 13.0, 13.0]);
        let (heard, dry) = rig.next(false, true, 10);
        assert_eq!(heard, dry);
    }

    #[test]
    fn after_a_restart_only_what_came_since_is_heard() {
        let mut cover = Cover::new(8);
        let quantum = |sample: f64| [vec![sample; QUANTUM], vec![sample; QUANTUM]];
        let plugins = [vec![7.0_f32; QUANTUM], vec![7.0_f32; QUANTUM]];
        // The way through takes six frames, a quantum and a half.
        let play = |cover: &mut Cover, sample: f64, there: bool| {
            let mut heard = quantum(9.0);
            let plugins = there.then_some(&plugins);
            cover.play(&quantum(sample), plugins, true, 6, &mut heard);
            assert_eq!(heard[0], heard[1]);
            heard[0].clone()
        };
        for there in [true, false] {
            for _ in 0..4 {
                play(&mut cover, 1.0, there);
            }
            cover.restart(0);
            // The plug-ins' own sound from before is not heard either.
            let sound = if there { 7.0 } else { 2.0 };
            assert_eq!(play(&mut cover, 2.0, there), [0.0, 0.0, sound, sound]);
            assert_eq!(play(&mut cover, 2.0, there), [sound; QUANTUM]);
            // A chain that takes its turn has three frames of nothing in its
            // first quantum, and they let nothing out.
            cover.restart(3);
            assert_eq!(play(&mut cover, 2.0, there), [0.0; QUANTUM]);
            assert_eq!(play(&mut cover, 2.0, there), [0.0, sound, sound, sound]);
            assert_eq!(play(&mut cover, 2.0, there), [sound; QUANTUM]);
        }
    }

    #[test]
    fn a_sample_that_is_no_number_is_gone_with_its_quantum() {
        let mut cover = Cover::new(8);
        let mut heard = [vec![0.0; 2], vec![0.0; 2]];
        let mut play = |sample: f64| {
            let coming = [vec![sample; 2], vec![sample; 2]];
            cover.play(&coming, None, true, 2, &mut heard);
            heard[0].clone()
        };
        assert!(play(f64::NAN).iter().all(|sample| sample.is_nan()));
        assert_eq!(play(1.0), [1.0, 1.0]);
    }
}
