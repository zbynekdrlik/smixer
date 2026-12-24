//! Blocks of any size on one side, quanta of one size on the other.

/// One quantum, left and right.
pub(crate) type Quantum = [Vec<f64>; 2];

/// The same as the plug-ins get and give it.
pub(crate) type Single = [Vec<f32>; 2];

pub(crate) fn to_single(from: &Quantum, to: &mut Single) {
    for (to, from) in to.iter_mut().zip(from) {
        for (to, from) in to.iter_mut().zip(from) {
            *to = *from as f32;
        }
    }
}

/// Whether every sample is a number. One that is not would stay in the mix for
/// good.
pub(crate) fn is_sound(samples: &Single) -> bool {
    samples.iter().flatten().all(|sample| sample.is_finite())
}

/// Gathers the mixer's blocks into quanta, and gives back meanwhile what was
/// made of an earlier one. A sample so comes back one quantum later than it
/// went in, whatever the blocks are.
pub(crate) struct Gather {
    coming: Quantum,
    playing: Quantum,
    /// Frames of the current quantum that are through.
    filled: usize,
}

impl Gather {
    pub(crate) fn new(quantum: usize) -> Self {
        let silence = || [vec![0.0; quantum], vec![0.0; quantum]];
        Self {
            coming: silence(),
            playing: silence(),
            filled: 0,
        }
    }

    /// Begins again with an empty quantum and silence.
    pub(crate) fn restart(&mut self) {
        self.filled = 0;
        self.playing
            .iter_mut()
            .for_each(|channel| channel.fill(0.0));
    }

    /// Runs one block through, in place. `next` gets every quantum that is full
    /// and says what plays during the one after it.
    pub(crate) fn run(
        &mut self,
        sound: [&mut [f64]; 2],
        mut next: impl FnMut(&Quantum, &mut Quantum),
    ) {
        let [left, right] = sound;
        let quantum = self.coming[0].len();
        let frames = left.len().min(right.len());
        let mut done = 0;
        while done < frames {
            let take = (quantum - self.filled).min(frames - done);
            let (here, there) = (done..done + take, self.filled..self.filled + take);
            for (channel, sound) in [&mut *left, &mut *right].into_iter().enumerate() {
                self.coming[channel][there.clone()].copy_from_slice(&sound[here.clone()]);
                sound[here.clone()].copy_from_slice(&self.playing[channel][there.clone()]);
            }
            done += take;
            self.filled += take;
            if self.filled == quantum {
                self.filled = 0;
                next(&self.coming, &mut self.playing);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_restart_drops_what_was_gathered_and_begins_a_new_quantum() {
        let mut gather = Gather::new(4);
        let mut quanta = Vec::new();
        let mut run = |gather: &mut Gather, from: usize, frames: usize| {
            let mut left: Vec<f64> = (from..from + frames).map(|frame| frame as f64).collect();
            let mut right = left.clone();
            gather.run([&mut left, &mut right], |coming, playing| {
                quanta.push(coming[0].clone());
                playing.clone_from(coming);
            });
            assert_eq!(left, right);
            left
        };
        run(&mut gather, 1, 6);
        gather.restart();
        let heard = run(&mut gather, 11, 8);
        assert_eq!(heard, [0.0, 0.0, 0.0, 0.0, 11.0, 12.0, 13.0, 14.0]);
        assert_eq!(
            quanta,
            [
                [1.0, 2.0, 3.0, 4.0],
                [11.0, 12.0, 13.0, 14.0],
                [15.0, 16.0, 17.0, 18.0]
            ]
        );
    }

    #[test]
    fn a_sample_comes_back_one_quantum_later_in_blocks_of_any_size() {
        let mut gather = Gather::new(8);
        let mut quanta = 0;
        let mut heard = Vec::new();
        let mut sent = 0;
        for block in [1, 7, 3, 8, 20, 0, 5, 4] {
            let mut left: Vec<f64> = (sent..sent + block).map(f64::from).collect();
            let mut right: Vec<f64> = left.iter().map(|sample| -sample).collect();
            gather.run([&mut left, &mut right], |coming, playing| {
                quanta += 1;
                playing.clone_from(coming);
            });
            assert!(left.iter().zip(&right).all(|(left, right)| *left == -right));
            heard.extend(left);
            sent += block;
        }
        assert_eq!(quanta, 6);
        let expected: Vec<f64> = (0..sent).map(|at| f64::from((at - 8).max(0))).collect();
        assert_eq!(heard, expected);
    }
}
