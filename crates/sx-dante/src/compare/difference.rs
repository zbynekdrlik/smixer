//! How two recordings of the same mix differ, such as the stream of the mixer
//! in use and that of the one that is to take its place: in level, in each
//! octave, and at which moments only one of them has sound.
//!
//! Both are laid on each other by the offset that [`compare`](super::compare)
//! found, and cut into short parts. A part in which both have sound tells how
//! much louder the second one is; one in which they are far apart is a fault.

use std::fmt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};

use super::{Channel, CompareError};
use crate::record::clock_time;

/// The longest piece whose spectrum is taken, seconds; a power of two of frames.
const PIECE: f64 = 0.7;
/// The parts of a piece whose levels are compared.
const PARTS: usize = 8;
/// A part in which neither has more than this (-60 dB) is silent.
const SOUND: f64 = 1e-6;
/// Levels so far apart are a fault, dB.
const FAR: f64 = 6.0;
/// Nothing is softer than this (-120 dB): silence has a level too.
const FLOOR: f64 = 1e-12;
/// The faults written out; the others are counted.
const WRITTEN: usize = 20;

/// What two recordings of the same mix have in common and what not. Levels are
/// in dB below full scale.
#[derive(Debug, Clone, PartialEq)]
pub struct Difference {
    pub rate: u32,
    /// The frames that both have.
    pub frames: u64,
    pub levels: [f64; 2],
    /// How much louder the second one is where both have sound, dB: a twentieth
    /// of the parts is below the first number, half of them below the second,
    /// a twentieth above the third. None when there is no such part.
    pub gain: Option<[f64; 3]>,
    /// What is left of the second one without the first, dB under the first.
    pub rest: f64,
    pub octaves: Vec<Octave>,
    pub faults: Vec<Fault>,
}

/// The level of both in an octave around `middle` Hz.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Octave {
    pub middle: f64,
    pub levels: [f64; 2],
}

/// A moment at which the levels are far apart.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fault {
    /// Its first frame, counted from the first one that both have.
    pub at: u64,
    pub frames: u64,
    /// How much louder the second one is at its worst, dB.
    pub gain: f64,
}

/// How the channel in the file `b` differs from the one in `a`, when it is
/// `later` frames behind it.
pub fn difference(a: &Path, b: &Path, later: i64) -> Result<Difference, CompareError> {
    let (mut a, mut b) = (Channel::open(a)?, Channel::open(b)?);
    if a.rate != b.rate {
        return Err(CompareError::Rates(a.rate, b.rate));
    }
    let rate = f64::from(a.rate);
    // The one that is ahead is read from later on.
    let (from_a, from_b) = (later.min(0).unsigned_abs(), later.max(0).unsigned_abs());
    let left = |channel: &Channel, from: u64| channel.frames.saturating_sub(from);
    let frames = left(&a, from_a).min(left(&b, from_b));
    let size = piece(rate);
    let pieces = frames / size as u64;
    if pieces == 0 {
        return Err(CompareError::Little(frames as f64 / rate));
    }

    let mut spectra = Spectra::new(size);
    let mut found = Found::default();
    let mut rest = 0.0;
    for at in (0..pieces).map(|piece| piece * size as u64) {
        let first = a.read(from_a + at, size)?;
        let second = b.read(from_b + at, size)?;
        let part = size / PARTS;
        for (nth, (one, two)) in first.chunks(part).zip(second.chunks(part)).enumerate() {
            let at = at + (nth * part) as u64;
            found.part(at, part as u64, [power(one), power(two)]);
        }
        let apart = first.iter().zip(&second).map(|(one, two)| two - one);
        rest += apart.map(|x| x * x).sum::<f64>() / size as f64;
        spectra.add([first, second])?;
    }
    let parts = (pieces * PARTS as u64) as f64;
    Ok(Difference {
        rate: a.rate,
        frames: pieces * size as u64,
        levels: found.powers.map(|sum| db(sum / parts)),
        gain: found.gain(),
        rest: db(rest / pieces as f64) - db(found.powers[0] / parts),
        octaves: spectra.octaves(rate, pieces),
        faults: found.faults,
    })
}

/// The frames of a piece: the largest power of two that is not too long.
fn piece(rate: f64) -> usize {
    1 << (PIECE * rate).log2() as u32
}

/// The mean power of `samples`, 1 at full scale.
fn power(samples: &[f64]) -> f64 {
    samples.iter().map(|x| x * x).sum::<f64>() / samples.len() as f64
}

fn db(power: f64) -> f64 {
    10.0 * power.max(FLOOR).log10()
}

/// What the parts said so far.
#[derive(Default)]
struct Found {
    powers: [f64; 2],
    gains: Vec<f64>,
    faults: Vec<Fault>,
}

impl Found {
    fn part(&mut self, at: u64, frames: u64, powers: [f64; 2]) {
        for (sum, power) in self.powers.iter_mut().zip(powers) {
            *sum += power;
        }
        if powers.iter().all(|power| *power < SOUND) {
            return;
        }
        self.judge(at, frames, db(powers[1]) - db(powers[0]));
    }

    fn judge(&mut self, at: u64, frames: u64, gain: f64) {
        if gain.abs() < FAR {
            self.gains.push(gain);
            return;
        }
        match self.faults.last_mut() {
            // It goes on.
            Some(last) if last.at + last.frames == at && last.gain.signum() == gain.signum() => {
                last.frames += frames;
                last.gain = last.gain.abs().max(gain.abs()).copysign(gain);
            }
            _ => self.faults.push(Fault { at, frames, gain }),
        }
    }

    fn gain(&mut self) -> Option<[f64; 3]> {
        self.gains.sort_by(f64::total_cmp);
        let last = self.gains.len().checked_sub(1)?;
        Some([5, 50, 95].map(|percent| self.gains[last * percent / 100]))
    }
}

/// The sums of the powers of both in every bin.
struct Spectra {
    forward: Arc<dyn RealToComplex<f64>>,
    window: Vec<f64>,
    bins: Vec<Complex<f64>>,
    sums: [Vec<f64>; 2],
}

impl Spectra {
    fn new(size: usize) -> Spectra {
        let forward = RealFftPlanner::new().plan_fft_forward(size);
        let turn = std::f64::consts::TAU / size as f64;
        Spectra {
            // Hann's; its mean power is 3/8.
            window: (0..size)
                .map(|n| 0.5 - 0.5 * (turn * n as f64).cos())
                .collect(),
            bins: forward.make_output_vec(),
            sums: [(); 2].map(|()| vec![0.0; size / 2 + 1]),
            forward,
        }
    }

    fn add(&mut self, both: [Vec<f64>; 2]) -> Result<(), CompareError> {
        for (mut samples, sums) in both.into_iter().zip(&mut self.sums) {
            for (x, window) in samples.iter_mut().zip(&self.window) {
                *x *= window;
            }
            self.forward.process(&mut samples, &mut self.bins)?;
            for (sum, bin) in sums.iter_mut().zip(&self.bins) {
                *sum += bin.norm_sqr();
            }
        }
        Ok(())
    }

    /// The octaves around 31.25 Hz, 62.5 Hz and so on that fit under half the
    /// rate, after so many `pieces`.
    fn octaves(&self, rate: f64, pieces: u64) -> Vec<Octave> {
        let size = self.window.len() as f64;
        // A bin has the power of its mirror too.
        let whole = pieces as f64 * size * size * 3.0 / 16.0;
        let bin = |hz: f64| (hz * size / rate).ceil() as usize;
        std::iter::successors(Some(31.25), |middle| Some(middle * 2.0))
            .map(|middle: f64| (middle, bin(middle / 2f64.sqrt()), bin(middle * 2f64.sqrt())))
            .take_while(|(_, _, to)| *to <= self.sums[0].len())
            .map(|(middle, from, to)| Octave {
                middle,
                levels: [0, 1].map(|of| db(self.sums[of][from..to].iter().sum::<f64>() / whole)),
            })
            .collect()
    }
}

impl fmt::Display for Difference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let seconds = |frames: u64| frames as f64 / f64::from(self.rate);
        let clock = |frames: u64| {
            let tenths = frames * 10 / u64::from(self.rate) % 10;
            format!(
                "{}.{tenths}",
                clock_time(Duration::from_secs_f64(seconds(frames)))
            )
        };
        writeln!(f, "      octave      first     second")?;
        for Octave { middle, levels } in &self.octaves {
            let [one, two] = levels;
            let more = two - one;
            writeln!(
                f,
                "{middle:>9.0} Hz {one:>7.1} dB {two:>7.1} dB {more:>+7.2} dB"
            )?;
        }
        let [one, two] = self.levels;
        writeln!(
            f,
            "{} compared: {one:.2} dB and {two:.2} dB, the second {:+.2} dB.",
            clock(self.frames),
            two - one
        )?;
        if let Some([low, middle, high]) = self.gain {
            writeln!(
                f,
                "From moment to moment: {middle:+.2} dB, nine in ten between {low:+.2} and {high:+.2} dB."
            )?;
        }
        writeln!(
            f,
            "Taken from each other they leave {:.1} dB, seen from the first.",
            self.rest
        )?;
        for fault in self.faults.iter().take(WRITTEN) {
            writeln!(
                f,
                "  at {} for {:.2} s the second {:+.1} dB",
                clock(fault.at),
                seconds(fault.frames),
                fault.gain
            )?;
        }
        match self.faults.len() {
            0 => write!(f, "They are never more than {FAR} dB apart."),
            faults => write!(f, "{faults} times they are more than {FAR} dB apart."),
        }
    }
}

#[cfg(test)]
mod tests;
