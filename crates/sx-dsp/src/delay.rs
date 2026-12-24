//! A delay line that goes by media time.
//!
//! Every frame of a source has a time of its own, given by its sender. The
//! line keeps frames by that time, not by how many came: when a block is lost
//! on the way, its place stays empty and everything after it is heard when it
//! should be. A line that counted would play the rest early for good, and the
//! sound would no longer fit the picture.

/// A hole up to this long is filled with silence, so that the sound before it
/// is still heard. After a longer one the line starts again empty: filling it
/// would take too long in the sound thread.
const FILL_MS: usize = 100;
/// How long a change of the wait takes, from the old place to the new one.
const MOVE_MS: usize = 20;

/// A stereo delay line. Samples are kept as `f32`, which holds the 24 bits of
/// a network's sample exactly.
pub struct Delay {
    /// As many frames as a power of two, so that a time finds its place fast.
    left: Box<[f32]>,
    right: Box<[f32]>,
    longest: u64,
    /// The time of the frame after the last one written.
    end: u64,
    /// Nothing was written before this time.
    since: u64,
    begun: bool,
    wait: u64,
    /// The wait asked for; reached by a move once the one before is done.
    asked: u64,
    /// The wait moved to, and the frames of the move that are left.
    moving: Option<(u64, u32)>,
    fill: u64,
    move_frames: u32,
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
            left: vec![0.0; frames].into(),
            right: vec![0.0; frames].into(),
            longest: longest as u64,
            end: 0,
            since: 0,
            begun: false,
            wait,
            asked: wait,
            moving: None,
            fill: (FILL_MS * ms).min(frames) as u64,
            move_frames: u32::try_from(MOVE_MS * ms).unwrap_or(u32::MAX).max(1),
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
        self.catch_up(start);
        write(&mut self.left, start, left);
        write(&mut self.right, start, right);
        self.end = start.saturating_add(frames);
        if self.moving.is_none() && self.asked != self.wait {
            self.moving = Some((self.asked, self.move_frames));
        }
        for (at, (l, r)) in (start..).zip(left.iter_mut().zip(right.iter_mut())) {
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

    /// Makes the line ready for a block that begins at `start`.
    fn catch_up(&mut self, start: u64) {
        if !self.begun {
            self.begun = true;
            self.since = start;
        } else if start < self.end || start - self.end > self.fill {
            // Time went back, or the hole is long: what is in the line has no
            // place on the new time line.
            self.since = start;
        } else {
            for at in self.end..start {
                put(&mut self.left, at, 0.0);
                put(&mut self.right, at, 0.0);
            }
        }
    }

    /// The frame that is `wait` older than the time `at`.
    fn read(&self, at: u64, wait: u64) -> (f64, f64) {
        match at.checked_sub(wait) {
            Some(time) if time >= self.since => (get(&self.left, time), get(&self.right, time)),
            _ => (0.0, 0.0),
        }
    }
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
    for (at, sample) in (start..).zip(sound) {
        put(line, at, *sample as f32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 96_000;

    /// Sound in which every frame says its own time.
    fn block(start: u64, frames: usize) -> (Vec<f64>, Vec<f64>) {
        let left: Vec<f64> = (0..frames).map(|k| (start + k as u64) as f64).collect();
        let right = left.iter().map(|x| -x).collect();
        (left, right)
    }

    fn run(line: &mut Delay, start: u64, frames: usize) -> (Vec<f64>, Vec<f64>) {
        let (mut left, mut right) = block(start, frames);
        line.process(start, [&mut left, &mut right]);
        (left, right)
    }

    #[test]
    fn every_frame_comes_out_when_it_is_due() {
        let mut line = Delay::new(RATE, 1000, 128, 300);
        let mut start = 5_000;
        for frames in [128, 1, 77, 128, 128, 128, 128, 0, 64, 128, 128, 128] {
            let (left, right) = run(&mut line, start, frames);
            for (at, (l, r)) in (start..).zip(left.iter().zip(&right)) {
                let due = if at < 5_300 { 0.0 } else { (at - 300) as f64 };
                assert_eq!((*l, *r), (due, -due), "at {at}");
            }
            start += frames as u64;
        }
    }

    #[test]
    fn the_shortest_and_the_longest_wait_work() {
        for wait in [0, 1000] {
            let mut line = Delay::new(RATE, 1000, 128, wait);
            for k in 0..40 {
                let start = 1 + k * 128;
                let (left, _) = run(&mut line, start, 128);
                for (at, l) in (start..).zip(left) {
                    let due = at.checked_sub(wait as u64).filter(|t| *t >= 1).unwrap_or(0);
                    assert_eq!(l, due as f64);
                }
            }
        }
    }

    #[test]
    fn a_lost_block_leaves_a_hole_and_nothing_moves() {
        let mut line = Delay::new(RATE, 1000, 128, 300);
        let mut heard = Vec::new();
        for k in (0..30).filter(|k| *k != 7) {
            let start = k * 128;
            heard.extend((start..).zip(run(&mut line, start, 128).0));
        }
        for (at, l) in heard {
            let due = at.saturating_sub(300);
            let lost = (7 * 128..8 * 128).contains(&due);
            assert_eq!(l, if lost { 0.0 } else { due as f64 }, "at {at}");
        }
    }

    #[test]
    fn after_a_long_hole_or_a_step_back_the_line_starts_empty() {
        for restart in [100_000, 10] {
            let mut line = Delay::new(RATE, 1000, 128, 300);
            for k in 0..10 {
                run(&mut line, 20_000 + k * 128, 128);
            }
            for k in 0..10 {
                let start = restart + k * 128;
                for (at, l) in (start..).zip(run(&mut line, start, 128).0) {
                    let due = if at < restart + 300 { 0 } else { at - 300 };
                    assert_eq!(l, due as f64, "restart {restart} at {at}");
                }
            }
        }
    }

    #[test]
    fn the_longest_hole_that_is_filled_keeps_the_sound_before_it() {
        let hole = 9_600;
        let mut line = Delay::new(RATE, 20_000, 128, 15_000);
        for k in 0..100 {
            run(&mut line, k * 128, 128);
        }
        let start = 12_800 + hole;
        assert_eq!(run(&mut line, start, 128).0[0], (start - 15_000) as f64);
        let mut line = Delay::new(RATE, 20_000, 128, 15_000);
        for k in 0..100 {
            run(&mut line, k * 128, 128);
        }
        assert_eq!(run(&mut line, start + 1, 128).0[0], 0.0);
    }

    #[test]
    fn a_new_wait_is_reached_in_twenty_milliseconds_without_a_jump() {
        let mut line = Delay::new(RATE, 1000, 128, 300);
        for k in 0..10 {
            run(&mut line, k * 128, 128);
        }
        line.set_wait(500);
        assert_eq!(line.wait(), 500);
        let mut before = (1280 - 1 - 300) as f64;
        for k in 10..40 {
            let start = k * 128;
            for (at, l) in (start..).zip(run(&mut line, start, 128).0) {
                let moved = at - 1280 + 1;
                if moved >= 1920 {
                    assert_eq!(l, (at - 500) as f64, "at {at}");
                } else {
                    // The sound rises by one a frame; the move takes 200 off
                    // over 1920 frames.
                    assert!(
                        (l - before - 1.0 + 200.0 / 1920.0).abs() < 1e-6,
                        "at {at}: {l}"
                    );
                }
                before = l;
            }
        }
    }

    #[test]
    fn a_wait_asked_for_during_a_move_is_reached_after_it() {
        let mut line = Delay::new(RATE, 1000, 128, 300);
        run(&mut line, 0, 128);
        line.set_wait(500);
        run(&mut line, 128, 128);
        line.set_wait(100);
        for k in 2..40 {
            run(&mut line, k * 128, 128);
        }
        assert_eq!(run(&mut line, 40 * 128, 1).0, [(40 * 128 - 100) as f64]);
    }

    #[test]
    fn a_wait_longer_than_the_line_is_cut_to_it() {
        let mut line = Delay::new(RATE, 1000, 128, 0);
        line.set_wait(5000);
        for k in 0..60 {
            run(&mut line, k * 128, 128);
        }
        assert_eq!(line.wait(), 1000);
        assert_eq!(run(&mut line, 60 * 128, 1).0, [(60 * 128 - 1000) as f64]);
    }
}
