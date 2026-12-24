//! From the sound thread to the writer: every block goes into a ring, whole or
//! not at all. The sound thread allocates nothing and never waits; a block
//! that finds no room is counted, and its sound is a hole in the recording.

use rtrb::{Consumer, Producer, RingBuffer};

use crate::device::Arrivals;
use crate::{Block, Process};

/// The seconds of sound the ring holds while the disk is busy.
const RING: usize = 4;

/// Full scale of a 24-bit sample.
const FULL: f64 = 8_388_608.0;

/// In front of each channel's samples: how late and how much of it is missing.
const PREFIX: usize = 2;

/// One block in the ring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Head {
    /// The media time of its first frame.
    pub start: u64,
    pub frames: usize,
    /// The blocks before it that found the ring full.
    pub refused: u64,
    /// The blocks before it that had no media time.
    pub unclocked: u64,
}

/// One channel's part of a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Part {
    /// The frames its sound is older than the block ([`Arrivals::later`]).
    pub later: u64,
    /// The frames that did not come ([`Arrivals::missing`]).
    pub missing: u64,
}

/// The sound thread's end.
pub struct Tap {
    heads: Producer<Head>,
    sound: Producer<i32>,
    arrivals: Arrivals,
    channels: usize,
    /// One channel's part of a block, prefix and samples.
    line: Vec<i32>,
    refused: u64,
    unclocked: u64,
}

/// The writer's end.
pub struct Taps {
    heads: Consumer<Head>,
    sound: Consumer<i32>,
    line: Vec<i32>,
}

/// A ring for `channels` at `rate`, in blocks of `frames`.
pub fn ring(channels: usize, rate: u32, frames: usize, arrivals: Arrivals) -> (Tap, Taps) {
    let blocks = (RING * rate as usize).div_ceil(frames.max(1));
    ring_of(channels, blocks, frames, arrivals)
}

fn ring_of(channels: usize, blocks: usize, frames: usize, arrivals: Arrivals) -> (Tap, Taps) {
    let (heads_in, heads_out) = RingBuffer::new(blocks);
    let (sound_in, sound_out) = RingBuffer::new(blocks * channels * (PREFIX + frames));
    let line = vec![0; PREFIX + frames];
    (
        Tap {
            heads: heads_in,
            sound: sound_in,
            arrivals,
            channels,
            line: line.clone(),
            refused: 0,
            unclocked: 0,
        },
        Taps {
            heads: heads_out,
            sound: sound_out,
            line,
        },
    )
}

/// A sample as 24 bits; exact for what came in 24 bits.
fn to_24(x: f64) -> i32 {
    (x * FULL).round().clamp(-FULL, FULL - 1.0) as i32
}

impl Process for Tap {
    fn process(&mut self, block: &mut Block<'_>) {
        block.zero_outputs();
        let Some(start) = block.start() else {
            self.unclocked += 1;
            return;
        };
        let frames = block.frames();
        let room = self.channels * (PREFIX + frames);
        let Some(line) = self.line.get_mut(..PREFIX + frames) else {
            self.refused += 1;
            return;
        };
        if self.heads.is_full() || self.sound.slots() < room {
            self.refused += 1;
            return;
        }
        for channel in 0..self.channels {
            let prefix = [self.arrivals.later(channel), self.arrivals.missing(channel)];
            for (to, from) in line.iter_mut().zip(prefix) {
                *to = i32::try_from(from).unwrap_or(i32::MAX);
            }
            for (to, &from) in line[PREFIX..].iter_mut().zip(block.input(channel)) {
                *to = to_24(from);
            }
            // There is room: looked up above, and only this thread fills it.
            let _ = self.sound.push_entire_slice(line);
        }
        let _ = self.heads.push(Head {
            start,
            frames,
            refused: self.refused,
            unclocked: self.unclocked,
        });
        self.refused = 0;
        self.unclocked = 0;
    }
}

impl Taps {
    /// The blocks waiting now.
    pub fn waiting(&self) -> usize {
        self.heads.slots()
    }

    /// The next block; [`Taps::part`] then gives its channels, all of them, in
    /// order.
    pub fn next(&mut self) -> Option<Head> {
        self.heads.pop().ok()
    }

    /// The next channel's part of the block `head`, with its samples.
    pub fn part(&mut self, head: &Head) -> Option<(Part, &[i32])> {
        let line = self.line.get_mut(..PREFIX + head.frames)?;
        self.sound.pop_entire_slice(line).ok()?;
        let count = |x: i32| u64::try_from(x).unwrap_or(0);
        let part = Part {
            later: count(line[0]),
            missing: count(line[1]),
        };
        Some((part, &line[PREFIX..]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block<'a>(input: &'a [f64], start: Option<u64>) -> Block<'a> {
        let block = Block::new(4, input, &mut []);
        match start {
            Some(at) => block.at(at),
            None => block,
        }
    }

    #[test]
    fn a_block_comes_out_as_it_went_in() {
        let arrivals = Arrivals::new(2);
        arrivals.note(0, 4, 0, 1);
        arrivals.note(1, 4, 256, 0);
        let (mut tap, mut taps) = ring_of(2, 2, 4, arrivals);
        let step = 1.0 / FULL;
        let input = [0.0, step, -step, 0.5, -1.0, 1.0, 2.0, 1.0 - step];
        tap.process(&mut block(&input, Some(77)));
        let head = taps.next().unwrap();
        assert_eq!((head.start, head.frames, head.refused), (77, 4, 0));
        let first = taps.part(&head).unwrap();
        assert_eq!(
            first.0,
            Part {
                later: 0,
                missing: 1
            }
        );
        assert_eq!(first.1, [0, 1, -1, 4_194_304]);
        let second = taps.part(&head).unwrap();
        assert_eq!(
            second.0,
            Part {
                later: 256,
                missing: 0
            }
        );
        assert_eq!(second.1, [-8_388_608, 8_388_607, 8_388_607, 8_388_607]);
        assert!(taps.next().is_none());
    }

    #[test]
    fn a_full_ring_and_a_block_without_media_time_are_told_with_the_next_one() {
        let (mut tap, mut taps) = ring_of(1, 2, 4, Arrivals::new(1));
        for start in [0, 4, 8, 12] {
            tap.process(&mut block(&[0.0; 4], Some(start)));
        }
        tap.process(&mut block(&[0.0; 4], None));
        for start in [0, 4] {
            let head = taps.next().unwrap();
            assert_eq!((head.start, head.refused, head.unclocked), (start, 0, 0));
            taps.part(&head).unwrap();
        }
        tap.process(&mut block(&[0.0; 4], Some(20)));
        tap.process(&mut block(&[0.0; 4], Some(24)));
        let head = taps.next().unwrap();
        assert_eq!((head.start, head.refused, head.unclocked), (20, 2, 1));
        taps.part(&head).unwrap();
        let head = taps.next().unwrap();
        assert_eq!((head.start, head.refused, head.unclocked), (24, 0, 0));
    }

    #[test]
    fn a_block_without_room_for_its_sound_is_refused() {
        let (mut tap, mut taps) = ring_of(1, 3, 4, Arrivals::new(1));
        for start in [0, 4, 8] {
            tap.process(&mut block(&[0.0; 4], Some(start)));
        }
        // The writer takes a block's head first, its sound after it.
        let first = taps.next().unwrap();
        tap.process(&mut block(&[0.0; 4], Some(12)));
        taps.part(&first).unwrap();
        tap.process(&mut block(&[0.0; 4], Some(16)));
        for (start, refused) in [(4, 0), (8, 0), (16, 1)] {
            let head = taps.next().unwrap();
            assert_eq!((head.start, head.refused), (start, refused));
            taps.part(&head).unwrap();
        }
    }

    #[test]
    fn a_block_longer_than_the_ring_was_made_for_is_refused() {
        let (mut tap, mut taps) = ring_of(1, 2, 3, Arrivals::new(1));
        tap.process(&mut block(&[0.0; 4], Some(0)));
        tap.process(&mut Block::new(3, &[0.0; 3], &mut []).at(4));
        let head = taps.next().unwrap();
        assert_eq!((head.start, head.frames, head.refused), (4, 3, 1));
        assert!(taps.next().is_none());
    }

    #[test]
    fn the_ring_holds_four_seconds() {
        let (tap, _taps) = ring(2, 96_000, 128, Arrivals::new(2));
        assert_eq!(tap.heads.buffer().capacity(), 3000);
        assert_eq!(tap.sound.buffer().capacity(), 3000 * 2 * (PREFIX + 128));
    }
}
