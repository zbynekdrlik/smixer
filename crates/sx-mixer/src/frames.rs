//! Stereo of any rate as frames of 20 ms at 48 kHz.

use dstack_resample::{ConvertError, Converter, Fixed};
use wstack_listen::{FRAME, RATE, SIDES};

/// Cuts a sound into frames.
pub struct Framer {
    converter: Converter,
    /// What came and is no whole frame yet, left and right in turn.
    waiting: Vec<f32>,
    /// The same for the converter: all of the left side, then all of the right.
    input: Vec<f64>,
    output: Vec<f64>,
    frame: Vec<f32>,
}

impl Framer {
    /// For a sound of `rate`.
    ///
    /// # Errors
    ///
    /// Fails for a rate that cannot be converted.
    pub fn new(rate: u32) -> Result<Self, ConvertError> {
        let converter = Converter::new(rate, RATE, SIDES, FRAME, Fixed::Output)?;
        let room = converter.output_frames_max();
        Ok(Self {
            converter,
            waiting: Vec::new(),
            input: Vec::new(),
            output: vec![0.0; room * SIDES],
            frame: Vec::with_capacity(FRAME * SIDES),
        })
    }

    /// Takes `sound`, left and right in turn, and gives every frame that is
    /// whole now to `each`.
    ///
    /// # Errors
    ///
    /// Fails when the converter does.
    pub fn take(
        &mut self,
        sound: &[f32],
        mut each: impl FnMut(&[f32]),
    ) -> Result<(), ConvertError> {
        self.waiting.extend_from_slice(sound);
        loop {
            let frames = self.converter.input_frames_next();
            let Some(next) = self.waiting.get(..frames * SIDES) else {
                return Ok(());
            };
            self.input.clear();
            for side in 0..SIDES {
                let side = next.iter().skip(side).step_by(SIDES);
                self.input.extend(side.map(|x| f64::from(*x)));
            }
            let room = self.output.len() / SIDES;
            let (_, made) = self
                .converter
                .process(&self.input, frames, &mut self.output, room)?;
            self.waiting.drain(..frames * SIDES);
            let (left, right) = self.output.split_at(room);
            let pairs = left.iter().zip(right).take(made);
            self.frame.clear();
            self.frame
                .extend(pairs.flat_map(|(l, r)| [*l as f32, *r as f32]));
            each(&self.frame);
        }
    }

    /// Forgets what waits: what comes next is another sound.
    pub fn begin_again(&mut self) {
        self.waiting.clear();
        self.converter.reset();
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use super::*;

    /// A second of 1 kHz on the left and of 3 kHz, half as loud, on the right,
    /// handed over in pieces that fit nothing.
    fn frames(rate: u32, framer: &mut Framer) -> Vec<f32> {
        let tone = |hz: f64, n: u32| (TAU * hz * f64::from(n) / f64::from(rate)).sin() as f32;
        let sound: Vec<_> = (0..rate)
            .flat_map(|n| [0.5 * tone(1000.0, n), 0.25 * tone(3000.0, n)])
            .collect();
        let mut all = Vec::new();
        for piece in sound.chunks(2 * 333) {
            let whole = |frame: &[f32]| {
                assert_eq!(frame.len(), FRAME * SIDES);
                all.extend_from_slice(frame);
            };
            framer.take(piece, whole).unwrap();
        }
        all
    }

    /// How much of `hz` is in one side of the last half of a second.
    fn part(sound: &[f32], side: usize, hz: f64) -> f64 {
        let half = &sound[sound.len() - RATE as usize..];
        let (mut re, mut im) = (0.0, 0.0);
        for (n, x) in half.iter().skip(side).step_by(SIDES).enumerate() {
            let (sin, cos) = (TAU * hz * n as f64 / f64::from(RATE)).sin_cos();
            re += f64::from(*x) * cos;
            im += f64::from(*x) * sin;
        }
        re.hypot(im) * 4.0 / f64::from(RATE)
    }

    #[test]
    fn each_side_keeps_its_tone_at_every_rate() {
        for rate in [96_000, 48_000, 44_100] {
            let sound = frames(rate, &mut Framer::new(rate).unwrap());
            // The filter holds a little of it back.
            let short = RATE as usize - sound.len() / SIDES;
            assert!(short <= 2 * FRAME, "{rate}: {short}");
            for (side, hz, loud) in [(0, 1000.0, 0.5), (1, 3000.0, 0.25)] {
                let found = part(&sound, side, hz);
                assert!((found - loud).abs() < 1e-3, "{rate}, {hz} Hz: {found}");
                let other = part(&sound, 1 - side, hz);
                assert!(other < 1e-3, "{rate}, {hz} Hz on the other side: {other}");
            }
        }
    }

    #[test]
    fn begun_again_nothing_of_the_sound_before_is_left() {
        let mut used = Framer::new(96_000).unwrap();
        frames(96_000, &mut used);
        used.take(&[0.5; 100], |_| {}).unwrap();
        assert!(!used.waiting.is_empty());
        used.begin_again();
        let fresh = frames(96_000, &mut Framer::new(96_000).unwrap());
        assert_eq!(frames(96_000, &mut used), fresh);
    }
}
