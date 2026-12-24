//! The place in the sound for what may come only after the sound has begun:
//! plug-ins that did not start with the mixer. Until then the sound goes
//! through as it is, because a stream with one sound untreated is better than
//! none.

use rtrb::{Consumer, Producer, RingBuffer};
use sx_dsp::Insert;
use sx_dsp::ramp::{GAIN_MS, Ramp, samples};

/// A place for one insert. An empty one adds no delay.
pub struct Seat<I> {
    insert: Option<I>,
    /// It is here, and waits until the sound without it has faded out.
    next: Option<I>,
    coming: Consumer<I>,
    gain: Ramp,
}

impl<I: Insert> Seat<I> {
    /// An empty place, and the way to it from another thread.
    pub fn new(rate: u32) -> (Producer<I>, Self) {
        let (way, coming) = RingBuffer::new(1);
        let seat = Self {
            insert: None,
            next: None,
            coming,
            gain: Ramp::new(1.0, samples(GAIN_MS, f64::from(rate))),
        };
        (way, seat)
    }

    /// Takes what has come before there was any sound: nothing has to fade.
    pub fn take(&mut self) {
        self.insert = self.coming.pop().ok();
    }
}

/// What comes later delays the sound, which cannot be hurried: there is a hole
/// of that delay, with soft edges, and then every sound is in its place again.
impl<I: Insert> Insert for Seat<I> {
    fn latency(&self) -> usize {
        self.insert.as_ref().map_or(0, Insert::latency)
    }

    fn process(&mut self, [left, right]: [&mut [f64]; 2], key: [&[f64]; 2]) {
        if self.insert.is_none()
            && self.next.is_none()
            && let Ok(next) = self.coming.pop()
        {
            self.next = Some(next);
            self.gain.set(0.0);
        }
        if self.gain.is_moving() {
            for (left, right) in left.iter_mut().zip(right.iter_mut()) {
                let gain = self.gain.tick();
                *left *= gain;
                *right *= gain;
            }
        }
        if let Some(insert) = &mut self.insert {
            insert.process([left, right], key);
        } else if !self.gain.is_moving() && self.next.is_some() {
            // From the next block on the sound comes earlier by its delay.
            self.insert = self.next.take();
            self.gain.set(1.0);
        }
    }

    fn restart(&mut self) {
        if let Some(insert) = &mut self.insert {
            insert.restart();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 1_000;
    /// Frames of a fade.
    const FADE: usize = (GAIN_MS * RATE as f64 / 1_000.0) as usize;

    /// Counts how often it began anew, and marks the sound it had.
    #[derive(Default)]
    struct Marks {
        heard: Vec<f64>,
        restarts: usize,
    }

    impl Insert for Marks {
        fn latency(&self) -> usize {
            7
        }

        fn process(&mut self, [left, right]: [&mut [f64]; 2], key: [&[f64]; 2]) {
            assert_eq!(left, right);
            assert_eq!(key[0], [0.5]);
            self.heard.extend_from_slice(left);
            left.fill(9.0);
            right.fill(9.0);
        }

        fn restart(&mut self) {
            self.restarts += 1;
        }
    }

    /// Runs a block of ones through it and gives what came out.
    fn run(seat: &mut Seat<Marks>, frames: usize) -> Vec<f64> {
        let (mut left, mut right) = (vec![1.0; frames], vec![1.0; frames]);
        seat.process([&mut left, &mut right], [&[0.5], &[0.5]]);
        assert_eq!(left, right);
        left
    }

    fn falls(sound: &[f64]) -> bool {
        sound.is_sorted_by(|a, b| a > b)
    }

    #[test]
    fn the_sound_goes_through_an_empty_place_as_it_is() {
        let (_way, mut seat) = Seat::<Marks>::new(RATE);
        seat.take();
        assert_eq!(seat.latency(), 0);
        assert_eq!(run(&mut seat, 10), [1.0; 10]);
        seat.restart();
        assert_eq!(run(&mut seat, 10), [1.0; 10]);
    }

    #[test]
    fn what_was_there_before_the_sound_has_it_from_the_first_frame_on() {
        let (mut way, mut seat) = Seat::new(RATE);
        way.push(Marks::default()).ok().unwrap();
        seat.take();
        assert_eq!(seat.latency(), 7);
        assert_eq!(run(&mut seat, 3), [9.0; 3]);
        seat.restart();
        let marks = seat.insert.unwrap();
        assert_eq!((marks.heard, marks.restarts), (vec![1.0; 3], 1));
    }

    #[test]
    fn what_comes_later_takes_over_between_two_fades() {
        let (mut way, mut seat) = Seat::new(RATE);
        assert_eq!(run(&mut seat, 4), [1.0; 4]);
        way.push(Marks::default()).ok().unwrap();
        // The sound without it fades out first, over two blocks here, and its
        // delay does not count yet.
        let mut out = run(&mut seat, FADE - 1);
        assert_eq!(seat.latency(), 0);
        out.extend(run(&mut seat, 3));
        assert!(out[0] < 1.0 && falls(&out[..FADE]), "{out:?}");
        assert_eq!(out[FADE - 1..], [0.0; 3]);
        // Then it has the sound, which fades in.
        assert_eq!(seat.latency(), 7);
        assert_eq!(run(&mut seat, FADE + 2), [9.0; FADE + 2]);
        assert_eq!(run(&mut seat, 2), [9.0; 2]);
        let mut heard = seat.insert.unwrap().heard;
        assert_eq!(heard.split_off(FADE - 1), [1.0; 5]);
        heard.reverse();
        assert!(heard[FADE - 2] > 0.0 && falls(&heard), "{heard:?}");
    }
}
