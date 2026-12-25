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
    /// So many frames of the first quantum count as through when it begins.
    begin: usize,
}

impl Gather {
    pub(crate) fn new(quantum: usize) -> Self {
        let silence = || [vec![0.0; quantum], vec![0.0; quantum]];
        Self {
            coming: silence(),
            playing: silence(),
            filled: 0,
            begin: 0,
        }
    }

    /// Begins with a first quantum of which the share of `place` in `of` counts
    /// as through. Chains that began together and have a place of their own so
    /// take turns: their quanta are full one after the other. The delay is the
    /// same for all of them.
    pub(crate) fn take_turn(&mut self, place: usize, of: usize) {
        self.begin = self.coming[0].len() * (place % of.max(1)) / of.max(1);
        self.restart();
    }

    /// Begins again with silence.
    pub(crate) fn restart(&mut self) {
        self.filled = self.begin;
        for channel in self.coming.iter_mut().chain(&mut self.playing) {
            channel.fill(0.0);
        }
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
    fn a_turn_moves_the_quanta_and_not_the_sound() {
        let mut gather = Gather::new(4);
        gather.take_turn(1, 2);
        for from in [1, 21] {
            let mut quanta = Vec::new();
            let mut left: Vec<f64> = (from..from + 9).map(f64::from).collect();
            let mut right = left.clone();
            let sent = left.clone();
            gather.run([&mut left, &mut right], |coming, playing| {
                quanta.push(coming[0].clone());
                playing.clone_from(coming);
            });
            assert_eq!(
                quanta,
                [
                    vec![0.0, 0.0, sent[0], sent[1]],
                    sent[2..6].to_vec(),
                ]
            );
            assert_eq!(left[..4], [0.0; 4]);
            assert_eq!(left[4..], sent[..5]);
            // The next time nothing of this is left.
            gather.restart();
        }
    }

    #[test]
    fn of_eleven_chains_at_most_two_get_their_sound_in_one_block() {
        const BLOCK: usize = 128;
        let (quantum, chains) = (1024, 11);
        let mut gathers: Vec<Gather> = (0..chains).map(|_| Gather::new(quantum)).collect();
        for (place, gather) in gathers.iter_mut().enumerate() {
            gather.take_turn(place, chains);
        }
        let blocks = quantum / BLOCK;
        let full: Vec<usize> = (0..4 * blocks)
            .map(|_| {
                let mut full = 0;
                for gather in &mut gathers {
                    let (mut left, mut right) = ([1.0; BLOCK], [1.0; BLOCK]);
                    gather.run([&mut left, &mut right], |_, _| full += 1);
                }
                full
            })
            .collect();
        assert_eq!(full.iter().sum::<usize>(), 4 * chains);
        assert!(full.iter().all(|full| (1..=2).contains(full)), "{full:?}");
    }

    #[test]
    fn a_turn_that_is_not_there_is_the_first_one() {
        let mut gather = Gather::new(8);
        for (place, of, begin) in [(0, 0, 0), (3, 0, 0), (2, 2, 0), (3, 4, 6), (7, 4, 6)] {
            gather.take_turn(place, of);
            assert_eq!(gather.filled, begin, "{place} of {of}");
        }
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
