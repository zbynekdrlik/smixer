//! Quanta between the engine and a rack, in a file that both have in their
//! memory. It works between two programs of one computer, whatever system each
//! of them was built for: one under Wine reads what one of Linux wrote.
//!
//! Quantum `n` travels in lane `n % LANES`. The engine writes it there and then
//! its number; the rack writes what came back, and the number again. So each
//! lane belongs to one of them at a time, and neither waits for the other.

use std::fs::File;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};

use memmap2::{MmapOptions, MmapRaw};

use crate::gather::Single;
use crate::way::{Answer, Came, Since};

/// More than there may be on the way in time, so that a rack that stood still
/// for a moment finds what came meanwhile.
pub(crate) const LANES: u64 = 8;

/// The words before the first lane, of which two are used, one for each program.
/// They are so far apart that the two do not share a line of the processor's
/// memory.
const HEAD: usize = 16;
/// The number of the newest quantum.
const NEWEST: usize = 0;
/// How many rings of the bell the rack has heard.
const RUNG: usize = 8;

// The words of a lane.
/// The number of the quantum that was handed over.
const HANDED: usize = 0;
/// The number of the quantum that came back.
const DONE: usize = 1;
/// What came back, and whether its delay is settled.
const CAME: usize = 2;
const LATENCY: usize = 3;
/// How long the plug-ins have been getting the sound: 0 [`Since::Opened`], 1
/// [`Since::Always`], from 2 on [`Since::Again`].
const SINCE: usize = 4;
/// Where the sound begins: one word for a frame there, and one back.
const SOUND: usize = 8;

const SETTLED: u64 = 1 << 8;

/// The words of the smallest page of memory.
const PAGE: usize = 4096 / 8;

pub(crate) struct Ring {
    file: MmapRaw,
    quantum: usize,
}

fn lane_words(quantum: usize) -> usize {
    SOUND + 2 * quantum
}

/// How long the file is.
pub(crate) fn bytes(quantum: usize) -> u64 {
    8 * (HEAD + LANES as usize * lane_words(quantum)) as u64
}

impl Ring {
    /// Of a file with [`bytes`] zeros in it, which the other side opens too.
    pub(crate) fn new(file: &File, quantum: usize) -> io::Result<Self> {
        if file.metadata()?.len() != bytes(quantum) {
            return Err(io::Error::other("the file for the sound has another size"));
        }
        let file = MmapOptions::new().map_raw(file)?;
        let ring = Self { file, quantum };
        // The system gives the memory at the first use. That is now, and not
        // when the sound comes.
        for word in ring.words().iter().step_by(PAGE) {
            word.fetch_add(0, Ordering::Relaxed);
        }
        Ok(ring)
    }

    pub(crate) fn quantum(&self) -> usize {
        self.quantum
    }

    fn words(&self) -> &[AtomicU64] {
        let (first, bytes) = (self.file.as_mut_ptr(), self.file.len());
        // SAFETY: a mapping begins with a page, so its words are aligned, lives
        // as long as `self` and may be written. Only this type touches the file,
        // on both sides and by these atomics alone; whoever made it has its name
        // for themselves, and nobody cuts it off.
        #[allow(unsafe_code)]
        unsafe {
            std::slice::from_raw_parts(first.cast::<AtomicU64>(), bytes / 8)
        }
    }

    fn lane(&self, quantum: u64) -> &[AtomicU64] {
        let words = lane_words(self.quantum);
        let from = HEAD + (quantum % LANES) as usize * words;
        &self.words()[from..from + words]
    }

    /// The engine hands quantum `number` over; they are counted from 1. False
    /// when the rack is so far behind that there is no room: then this one is
    /// missing.
    pub(crate) fn hand(&self, number: u64, sound: &Single) -> bool {
        let lane = self.lane(number);
        let free = lane[DONE].load(Ordering::Acquire) + LANES >= number;
        if free {
            write(&lane[SOUND..SOUND + self.quantum], sound);
            lane[HANDED].store(number, Ordering::Release);
        }
        self.words()[NEWEST].store(number, Ordering::Release);
        free
    }

    /// What came back for quantum `number`, and its sound; nothing while it is
    /// not done.
    pub(crate) fn take(&self, number: u64, sound: &mut Single) -> Option<Answer> {
        let lane = self.lane(number);
        if lane[DONE].load(Ordering::Acquire) != number {
            return None;
        }
        let came = lane[CAME].load(Ordering::Relaxed);
        let since = lane[SINCE].load(Ordering::Relaxed);
        let answer = Answer {
            came: match came & !SETTLED {
                0 => Came::Sound,
                1 => Came::NotYet,
                2 => Came::Late,
                _ => Came::Nothing,
            },
            since: match since {
                0 => Since::Opened,
                1 => Since::Always,
                _ => Since::Again(since - 2),
            },
            settled: came & SETTLED != 0,
            latency: usize::try_from(lane[LATENCY].load(Ordering::Relaxed)).unwrap_or(usize::MAX),
        };
        if answer.came == Came::Sound {
            read(&lane[SOUND + self.quantum..], sound);
        }
        Some(answer)
    }

    /// The number of the newest quantum, for the rack.
    pub(crate) fn newest(&self) -> u64 {
        self.words()[NEWEST].load(Ordering::Acquire)
    }

    /// How many rings of the bell the rack has not heard yet, of `rung`.
    pub(crate) fn unheard(&self, rung: u64) -> u64 {
        rung.saturating_sub(self.words()[RUNG].load(Ordering::Acquire))
    }

    /// The rack heard so many more.
    pub(crate) fn heard(&self, rings: usize) {
        self.words()[RUNG].fetch_add(rings as u64, Ordering::Release);
    }

    /// The rack takes the sound of quantum `number`. False when it is missing.
    pub(crate) fn coming(&self, number: u64, sound: &mut Single) -> bool {
        let lane = self.lane(number);
        let there = lane[HANDED].load(Ordering::Acquire) == number;
        if there {
            read(&lane[SOUND..SOUND + self.quantum], sound);
        }
        there
    }

    /// The rack gives back what came of quantum `number`. It does so for every
    /// one up to the newest, in their order.
    pub(crate) fn give(&self, number: u64, answer: Answer, sound: &Single) {
        let lane = self.lane(number);
        if answer.came == Came::Sound {
            write(&lane[SOUND + self.quantum..], sound);
        }
        let came = match answer.came {
            Came::Sound => 0,
            Came::NotYet => 1,
            Came::Late => 2,
            Came::Nothing => 3,
        };
        let settled = if answer.settled { SETTLED } else { 0 };
        let since = match answer.since {
            Since::Opened => 0,
            Since::Always => 1,
            Since::Again(quanta) => 2 + quanta,
        };
        lane[CAME].store(came | settled, Ordering::Relaxed);
        lane[SINCE].store(since, Ordering::Relaxed);
        lane[LATENCY].store(answer.latency as u64, Ordering::Relaxed);
        lane[DONE].store(number, Ordering::Release);
    }
}

/// A frame is one word: left in its lower half, right in the upper one.
fn write(words: &[AtomicU64], [left, right]: &Single) {
    for (word, (left, right)) in words.iter().zip(left.iter().zip(right)) {
        let frame = u64::from(left.to_bits()) | u64::from(right.to_bits()) << 32;
        word.store(frame, Ordering::Relaxed);
    }
}

fn read(words: &[AtomicU64], [left, right]: &mut Single) {
    for (word, (left, right)) in words.iter().zip(left.iter_mut().zip(right)) {
        let frame = word.load(Ordering::Relaxed);
        *left = f32::from_bits(frame as u32);
        *right = f32::from_bits((frame >> 32) as u32);
    }
}

/// The two sides of one file.
#[cfg(test)]
pub(crate) fn ring(quantum: usize) -> (Ring, Ring) {
    let file = tempfile::tempfile().unwrap();
    file.set_len(bytes(quantum)).unwrap();
    let side = || Ring::new(&file, quantum).unwrap();
    (side(), side())
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUANTUM: usize = 4;

    fn ring() -> (Ring, Ring) {
        super::ring(QUANTUM)
    }

    fn sound(number: u64) -> Single {
        let channel =
            |sign: f32| (0..QUANTUM).map(move |i| sign * (number as f32 + i as f32 / 8.0));
        [channel(1.0).collect(), channel(-1.0).collect()]
    }

    fn silence() -> Single {
        [vec![0.0; QUANTUM], vec![0.0; QUANTUM]]
    }

    fn answer(came: Came, settled: bool) -> Answer {
        Answer {
            came,
            since: Since::Always,
            settled,
            latency: 4_576,
        }
    }

    #[test]
    fn what_one_side_hands_over_the_other_has_and_gives_back() {
        let (engine, rack) = ring();
        assert_eq!(rack.newest(), 0);
        for number in 1..=3 * LANES {
            assert!(engine.hand(number, &sound(number)));
            assert_eq!(rack.newest(), number);
            let mut coming = silence();
            assert!(rack.coming(number, &mut coming));
            assert_eq!(coming, sound(number));
            let mut played = silence();
            assert_eq!(engine.take(number, &mut played), None);
            let done = answer(Came::Sound, true);
            rack.give(number, done, &sound(100 + number));
            assert_eq!(engine.take(number, &mut played), Some(done));
            assert_eq!(played, sound(100 + number));
        }
    }

    #[test]
    fn whatever_came_back_is_told_and_only_sound_is_taken() {
        let (engine, rack) = ring();
        let came = [Came::Sound, Came::NotYet, Came::Late, Came::Nothing];
        let all = came.map(|came| [answer(came, true), answer(came, false)]);
        for (number, done) in (1..).zip(all.into_iter().flatten()) {
            assert!(engine.hand(number, &sound(number)));
            rack.give(number, done, &sound(9));
            let mut played = silence();
            assert_eq!(engine.take(number, &mut played), Some(done));
            let is_sound = done.came == Came::Sound;
            assert_eq!(played, if is_sound { sound(9) } else { silence() });
        }
    }

    #[test]
    fn without_room_a_quantum_is_missing_and_those_after_it_come() {
        let (engine, rack) = ring();
        for number in 1..=LANES {
            assert!(engine.hand(number, &sound(number)));
        }
        for number in LANES + 1..=2 * LANES + 3 {
            assert!(!engine.hand(number, &sound(number)), "{number}");
        }
        let mut coming = silence();
        for number in 1..=rack.newest() {
            assert_eq!(rack.coming(number, &mut coming), number <= LANES);
            let expected = sound(number.min(LANES));
            assert_eq!(coming, expected, "{number}: what was there stays whole");
            rack.give(number, answer(Came::Nothing, true), &silence());
        }
        let next = rack.newest() + 1;
        assert!(engine.hand(next, &sound(next)));
        assert!(rack.coming(next, &mut coming));
        assert_eq!(coming, sound(next));
    }

    #[test]
    fn how_long_the_plug_ins_have_had_the_sound_is_told() {
        let (engine, rack) = ring();
        let all = [0, 1, 700, u64::from(u32::MAX)].map(Since::Again);
        for (number, since) in (1..).zip([Since::Opened, Since::Always].into_iter().chain(all)) {
            assert!(engine.hand(number, &sound(number)));
            let done = Answer {
                since,
                ..answer(Came::Late, true)
            };
            rack.give(number, done, &silence());
            assert_eq!(engine.take(number, &mut silence()), Some(done));
        }
    }

    #[test]
    fn the_rings_that_were_not_heard_are_known() {
        let (engine, rack) = ring();
        assert_eq!(engine.unheard(3), 3);
        rack.heard(2);
        assert_eq!(engine.unheard(3), 1);
        rack.heard(1);
        assert_eq!(engine.unheard(3), 0);
        rack.heard(1);
        assert_eq!(engine.unheard(3), 0);
    }

    #[test]
    fn a_file_of_another_size_is_refused() {
        let file = tempfile::tempfile().unwrap();
        file.set_len(bytes(QUANTUM)).unwrap();
        assert!(Ring::new(&file, QUANTUM + 1).is_err());
    }
}
