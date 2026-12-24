//! A delay line that goes by media time.
//!
//! Every frame of a source has a time of its own, given by its sender. The
//! line keeps frames by that time, not by how many came: when a block is lost
//! on the way, its place stays empty and everything after it is heard when it
//! should be. A line that counted would play the rest early for good, and the
//! sound would no longer fit the picture. For the same reason nothing that
//! came is thrown away when time makes a jump: a frame is heard at its time.

use core::cmp::Ordering;

/// How long the first sound takes to come in.
const FADE_MS: usize = 50;
/// How long a change of the wait takes, from the old place to the new one.
const MOVE_MS: usize = 20;
/// Frames of a hole whose places are silenced within one block. The rest waits
/// for the next blocks, so that a long hole costs no more than a short one.
const SILENCED_AT_ONCE: u64 = 4096;

/// A stereo delay line. Samples are kept as `f32`, which holds the 24 bits of
/// a network's sample exactly.
pub struct Delay {
    /// As many frames as a power of two, so that a time finds its place fast.
    left: Box<[f32]>,
    right: Box<[f32]>,
    longest: u64,
    /// The time of the frame after the last one written.
    end: Option<u64>,
    /// Nothing before this time is in the line; the sound comes in from here.
    since: u64,
    /// Times that never came, from one on and up to another, whose places
    /// still hold something older.
    hole: (u64, u64),
    wait: u64,
    /// The wait asked for; reached by a move once the one before is done.
    asked: u64,
    /// The wait moved to, and the frames of the move that are left.
    moving: Option<(u64, u32)>,
    move_frames: u32,
    fade: u64,
}

impl Delay {
    /// A line for waits up to `longest` frames and blocks up to `block`
    /// frames at `rate`, that waits `wait` frames.
    #[must_use]
    pub fn new(rate: u32, longest: usize, block: usize, wait: usize) -> Self {
        let frames = longest.saturating_add(block).max(1).next_power_of_two();
        let ms = rate as usize / 1000;
        let wait = wait.min(longest) as u64;
        Self {
            left: silence(frames),
            right: silence(frames),
            longest: longest as u64,
            end: None,
            since: 0,
            hole: (0, 0),
            wait,
            asked: wait,
            moving: None,
            move_frames: u32::try_from(MOVE_MS * ms).unwrap_or(u32::MAX).max(1),
            fade: (FADE_MS * ms) as u64,
        }
    }

    /// Waits `frames` from now on, at most what the line was made for. The
    /// sound moves there by a crossfade.
    pub fn set_wait(&mut self, frames: usize) {
        self.asked = (frames as u64).min(self.longest);
    }

    /// The wait asked for, in frames.
    #[must_use]
    pub fn wait(&self) -> usize {
        self.asked as usize
    }

    /// Takes the block `sound`, whose first frame has the time `start`, and
    /// gives in its place what is due at that time. No block may be longer
    /// than the line was made for.
    pub fn process(&mut self, start: u64, sound: [&mut [f64]; 2]) {
        let [left, right] = sound;
        let frames = left.len().min(right.len()) as u64;
        self.follow(start);
        write(&mut self.left, start, left);
        write(&mut self.right, start, right);
        self.end = Some(start.saturating_add(frames));
        self.silence(SILENCED_AT_ONCE);
        if self.moving.is_none() && self.asked != self.wait {
            self.moving = Some((self.asked, self.move_frames));
        }
        for (at, (l, r)) in times(start).zip(left.iter_mut().zip(right.iter_mut())) {
            let (mut out_l, mut out_r) = self.read(at, self.wait);
            if let Some((goal, rest)) = &mut self.moving {
                *rest -= 1;
                let (goal, rest) = (*goal, *rest);
                let (new_l, new_r) = self.read(at, goal);
                let old = f64::from(rest) / f64::from(self.move_frames);
                out_l = out_l * old + new_l * (1.0 - old);
                out_r = out_r * old + new_r * (1.0 - old);
                if rest == 0 {
                    self.wait = goal;
                    self.moving = None;
                }
            }
            *l = out_l;
            *r = out_r;
        }
    }

    /// Goes to the time `start`, the next one to be written.
    fn follow(&mut self, start: u64) {
        let Some(end) = self.end else {
            self.since = start;
            return;
        };
        match start.cmp(&end) {
            Ordering::Equal => {}
            Ordering::Greater => {
                self.silence(u64::MAX);
                self.hole = (end, start);
            }
            Ordering::Less => {
                // The same times come again. What lies before them is still
                // good, as far as the line reaches back.
                let oldest = end.saturating_sub(self.left.len() as u64);
                self.since = self.since.max(oldest).min(start);
                self.hole.1 = self.hole.1.min(start);
            }
        }
    }

    /// Silences the places of up to `frames` more frames that never came.
    fn silence(&mut self, frames: u64) {
        // What is older than the line is long has given its place away.
        let oldest = self.end.unwrap_or(0).saturating_sub(self.left.len() as u64);
        let from = self.hole.0.max(oldest);
        let to = from.saturating_add(frames).min(self.hole.1);
        for at in from..to {
            put(&mut self.left, at, 0.0);
            put(&mut self.right, at, 0.0);
        }
        self.hole.0 = from.max(to);
    }

    /// The frame that is `wait` older than the time `at`.
    fn read(&self, at: u64, wait: u64) -> (f64, f64) {
        let Some(time) = at.checked_sub(wait) else {
            return (0.0, 0.0);
        };
        let Some(age) = time.checked_sub(self.since) else {
            return (0.0, 0.0);
        };
        if (self.hole.0..self.hole.1).contains(&time) {
            return (0.0, 0.0);
        }
        let (left, right) = (get(&self.left, time), get(&self.right, time));
        if age < self.fade {
            let gain = age as f64 / self.fade as f64;
            return (left * gain, right * gain);
        }
        (left, right)
    }
}

/// A line of silence whose memory is really there, not only promised, so that
/// the sound thread is not the first to touch it.
fn silence(frames: usize) -> Box<[f32]> {
    let mut line = Vec::with_capacity(frames);
    line.resize(frames, 0.0);
    line.into()
}

/// The times from `start` on.
fn times(start: u64) -> impl Iterator<Item = u64> {
    (0..).map(move |k| start.wrapping_add(k))
}

/// The place of the time `at` in a line of `frames` frames, a power of two.
fn place(at: u64, frames: usize) -> usize {
    at as usize & (frames - 1)
}

fn put(line: &mut [f32], at: u64, value: f32) {
    let place = place(at, line.len());
    if let Some(slot) = line.get_mut(place) {
        *slot = value;
    }
}

fn get(line: &[f32], at: u64) -> f64 {
    line.get(place(at, line.len()))
        .copied()
        .map_or(0.0, f64::from)
}

fn write(line: &mut [f32], start: u64, sound: &[f64]) {
    for (at, sample) in times(start).zip(sound) {
        put(line, at, *sample as f32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 96_000;
    /// The frames in which sound comes in.
    const FADE: u64 = 4_800;

    /// What the frame of the time `time` says in these tests, when the sound
    /// came in at `since`.
    fn said(time: u64, since: u64) -> f64 {
        match time.checked_sub(since) {
            None => 0.0,
            Some(age) => time as f64 * (age.min(FADE) as f64 / FADE as f64),
        }
    }

    /// Runs a block in which every frame says its own time, the right side
    /// with a minus; gives the left one.
    fn run(line: &mut Delay, start: u64, frames: usize) -> Vec<f64> {
        let mut left: Vec<f64> = (0..frames).map(|k| (start + k as u64) as f64).collect();
        let mut right: Vec<f64> = left.iter().map(|x| -x).collect();
        line.process(start, [&mut left, &mut right]);
        assert!(left.iter().zip(&right).all(|(l, r)| *l == -*r));
        left
    }

    /// Runs blocks from `from` up to `to`, which must be whole blocks apart,
    /// and checks each frame against `due`.
    fn check(line: &mut Delay, from: u64, to: u64, due: impl Fn(u64) -> f64) {
        for start in (from..to).step_by(128) {
            for (at, l) in (start..).zip(run(line, start, 128)) {
                assert!((l - due(at)).abs() < 1e-6, "at {at}: {l}, not {}", due(at));
            }
        }
    }

    #[test]
    fn every_frame_comes_out_when_it_is_due_and_the_first_ones_softly() {
        let mut line = Delay::new(RATE, 1000, 128, 300);
        let mut start = 5_000;
        for frames in [128, 1, 77, 128, 0, 64].into_iter().cycle().take(100) {
            let left = run(&mut line, start, frames);
            for (at, l) in (start..).zip(left) {
                let due = said(at - 300, 5_000);
                assert!((l - due).abs() < 1e-6, "at {at}: {l}");
            }
            start += frames as u64;
        }
        assert_eq!(run(&mut line, start, 1), [(start - 300) as f64]);
    }

    #[test]
    fn the_shortest_and_the_longest_wait_work() {
        for wait in [0, 1000] {
            let mut line = Delay::new(RATE, 1000, 128, wait as usize);
            check(&mut line, 1, 12_801, |at| said(at.saturating_sub(wait), 1));
        }
    }

    #[test]
    fn a_hole_of_any_length_moves_nothing_and_loses_nothing_that_came() {
        // The line holds 32768 frames.
        for hole in [128, 9_600, 9_728, 30_080, 32_768, 1_000_064] {
            let mut line = Delay::new(RATE, 20_000, 128, 15_000);
            check(&mut line, 0, 38_400, |at| {
                said(at.saturating_sub(15_000), 0)
            });
            let begins = 38_400 + hole;
            let due = |at: u64| {
                let lost = (38_400..begins).contains(&(at - 15_000));
                if lost { 0.0 } else { (at - 15_000) as f64 }
            };
            check(&mut line, begins, begins + 64_000, due);
        }
    }

    #[test]
    fn a_second_hole_right_after_a_long_one_is_silent_too() {
        let mut line = Delay::new(RATE, 20_000, 128, 15_000);
        check(&mut line, 0, 38_400, |at| {
            said(at.saturating_sub(15_000), 0)
        });
        // One block between a hole of 12800 frames and one of 1280.
        let came = |time: u64| time < 38_400 || (51_200..51_328).contains(&time) || time >= 52_608;
        let due = |at: u64| {
            if came(at - 15_000) {
                (at - 15_000) as f64
            } else {
                0.0
            }
        };
        check(&mut line, 51_200, 51_328, due);
        check(&mut line, 52_608, 102_528, due);
    }

    #[test]
    fn a_step_back_keeps_what_lies_before_it() {
        for back in [128, 5_120] {
            let mut line = Delay::new(RATE, 20_000, 128, 15_000);
            check(&mut line, 0, 38_400, |at| {
                said(at.saturating_sub(15_000), 0)
            });
            let again = 38_400 - back;
            check(&mut line, again, again + 64_000, |at| (at - 15_000) as f64);
        }
        // So far back that the line does not reach there any more: from the
        // oldest frame it still holds, the sound comes in again.
        let mut line = Delay::new(RATE, 20_000, 128, 15_000);
        check(&mut line, 0, 64_000, |at| {
            said(at.saturating_sub(15_000), 0)
        });
        let oldest = 64_000 - 32_768;
        check(&mut line, 38_400, 96_000, |at| said(at - 15_000, oldest));
        // And farther than the whole line: from the start.
        let mut line = Delay::new(RATE, 20_000, 128, 15_000);
        check(&mut line, 100_000, 164_000, |at| said(at - 15_000, 100_000));
        check(&mut line, 20_000, 52_000, |at| said(at - 15_000, 20_000));
    }

    #[test]
    fn a_step_back_into_a_hole_leaves_no_old_sound() {
        let mut line = Delay::new(RATE, 20_000, 128, 15_000);
        check(&mut line, 0, 64_000, |at| {
            said(at.saturating_sub(15_000), 0)
        });
        // A hole of 16000 frames; after one block, 8000 frames back into it.
        let first = |at: u64| {
            if at - 15_000 < 64_000 {
                (at - 15_000) as f64
            } else {
                0.0
            }
        };
        check(&mut line, 80_000, 80_128, first);
        let due = |at: u64| {
            let time = at - 15_000;
            let lost = (64_000..72_128).contains(&time);
            if lost { 0.0 } else { time as f64 }
        };
        check(&mut line, 72_128, 130_000, due);
    }

    #[test]
    fn a_new_wait_is_reached_in_twenty_milliseconds_without_a_jump() {
        let mut line = Delay::new(RATE, 1000, 128, 300);
        check(&mut line, 0, 6_400, |at| said(at.saturating_sub(300), 0));
        line.set_wait(500);
        assert_eq!(line.wait(), 500);
        // The sound rises by one a frame; the move takes 200 off over 1920.
        check(&mut line, 6_400, 12_800, |at| {
            let moved = (at - 6_400 + 1).min(1_920) as f64 / 1_920.0;
            (at - 300) as f64 - 200.0 * moved
        });
    }

    #[test]
    fn a_wait_asked_for_during_a_move_is_reached_after_it() {
        let mut line = Delay::new(RATE, 1000, 128, 300);
        check(&mut line, 0, 6_400, |at| said(at.saturating_sub(300), 0));
        line.set_wait(500);
        run(&mut line, 6_400, 128);
        line.set_wait(100);
        check(&mut line, 6_528, 6_400 + 1_920, |at| {
            (at - 300) as f64 - 200.0 * ((at - 6_400 + 1) as f64 / 1_920.0)
        });
        for start in (8_320..10_240).step_by(128) {
            run(&mut line, start, 128);
        }
        check(&mut line, 10_240, 12_800, |at| (at - 100) as f64);
    }

    #[test]
    fn a_wait_longer_than_the_line_is_cut_to_it() {
        let mut line = Delay::new(RATE, 1000, 128, 0);
        line.set_wait(5000);
        assert_eq!(line.wait(), 1000);
        for start in (0..7_680).step_by(128) {
            run(&mut line, start, 128);
        }
        check(&mut line, 7_680, 8_960, |at| (at - 1_000) as f64);
        assert_eq!(Delay::new(RATE, 1000, 128, 5000).wait(), 1000);
    }

    #[test]
    fn the_end_of_all_time_is_no_reason_to_stop() {
        let mut line = Delay::new(RATE, 1000, 128, 0);
        for start in [u64::MAX - 200, u64::MAX - 72, u64::MAX] {
            let (mut left, mut right) = ([0.5; 128], [0.5; 128]);
            line.process(start, [&mut left, &mut right]);
        }
    }
}
