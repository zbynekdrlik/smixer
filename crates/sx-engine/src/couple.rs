//! Two sources as they come in, for a thread away from the sound that finds out
//! how much later one of them hears what the other one does.

use rtrb::{Consumer, Producer, RingBuffer};

/// How much sound fits between the two threads. With each window the other one
/// is at its numbers for some tenths of a second.
const RING_MS: usize = 2_000;

/// Which two sources, each by its strip and its place there. Every comparison
/// has a number of its own, so that nothing of the one before is taken for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Compared {
    pub number: u32,
    pub sources: [(usize, usize); 2],
}

/// The sound thread's side.
pub(crate) struct Couple {
    of: Option<Compared>,
    /// Whether the next frame follows the last one that was handed over.
    follows: bool,
    /// The two sources of this block, each as one side.
    sides: [Vec<f32>; 2],
    sound: Producer<f32>,
}

impl Couple {
    pub fn new(rate: u32, block: usize) -> (Self, Pair) {
        let (to, sound) = RingBuffer::new(rate as usize * RING_MS / 1000 * 2);
        let couple = Self {
            of: None,
            follows: false,
            sides: [vec![0.0; block], vec![0.0; block]],
            sound: to,
        };
        (couple, Pair { rate, sound })
    }

    pub fn turn(&mut self, of: Option<Compared>) {
        if self.of != of {
            self.of = of;
            self.restart();
        }
    }

    /// The next frame has nothing to do with the last one.
    pub fn restart(&mut self) {
        self.follows = false;
    }

    /// The sound of the source `place` in this block, as it came.
    pub fn hear(&mut self, place: (usize, usize), [left, right]: [&[f64]; 2]) {
        let Some(of) = self.of else {
            return;
        };
        let sides = self.sides.iter_mut().zip(of.sources);
        for (side, _) in sides.filter(|(_, source)| *source == place) {
            for (to, (l, r)) in side.iter_mut().zip(left.iter().zip(right)) {
                *to = f64::midpoint(*l, *r) as f32;
            }
        }
    }

    /// Hands both over to the other thread. When that one is behind it begins
    /// anew with what comes after the gap, and nobody else hears of it.
    pub fn give(&mut self, frames: usize) {
        let Some(of) = self.of else {
            return;
        };
        let begins = (!self.follows).then_some([f32::NAN, of.number as f32]);
        let wanted = 2 * (frames + begins.iter().len());
        self.follows = false;
        if let Ok(room) = self.sound.write_chunk_uninit(wanted) {
            let [first, second] = &self.sides;
            let both = first.iter().zip(second).take(frames);
            let both = both.map(|(first, second)| [*first, *second]);
            room.fill_from_iter(begins.into_iter().chain(both).flatten());
            self.follows = true;
        }
    }
}

/// What [`Pair::take`] gives.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Heard {
    /// What comes now belongs to the comparison with this number, and does not
    /// follow what was before.
    Begins(u32),
    /// A sample of the first source and the one the second had just then.
    Frame([f32; 2]),
}

/// The side that compares. It belongs to a thread of its own.
pub struct Pair {
    rate: u32,
    sound: Consumer<f32>,
}

impl Pair {
    #[must_use]
    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Gives what came since the last call.
    pub fn take(&mut self, mut each: impl FnMut(Heard)) {
        let there = self.sound.slots();
        let Ok(sound) = self.sound.read_chunk(there) else {
            return;
        };
        let mut sound = sound.into_iter();
        while let (Some(first), Some(second)) = (sound.next(), sound.next()) {
            each(if first.is_nan() {
                Heard::Begins(second as u32)
            } else {
                Heard::Frame([first, second])
            });
        }
    }
}
