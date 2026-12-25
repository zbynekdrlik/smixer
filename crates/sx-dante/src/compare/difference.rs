//! How two recordings of the same mix differ, such as the stream of the mixer
//! in use and that of the one that is to take its place: in level, in each
//! octave, and at which moments they are not the same sound.
//!
//! Both are laid on each other by the offset that [`compare`](super::compare)
//! found, and their levels are compared in short parts. What the difference
//! usually is where it is loud is no fault. The faults are looked for with that
//! taken off, in three ways that do not mix:
//!
//! - One is silent or far softer than the other, for 5 ms or more.
//! - Its level is another one than usual, for 85 ms or more.
//! - It is not the same sound, by what is left when one is taken from the
//!   other. That finds a click, a very short gap or a jump in time, but only
//!   when the two are otherwise alike to the sample: a filter that turns the
//!   phase leaves much as well.

use std::fmt;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};

use super::{Channel, CompareError};
use crate::record::clock_moment;
use faults::{Fault, Faults, Search, Unlike};

pub mod faults;

/// The longest piece whose spectrum is taken, seconds; a power of two of frames.
const PIECE: f64 = 0.7;
/// The parts of a piece whose levels are compared, of about 85 ms each.
const PARTS: usize = 8;
/// Where neither has more than this (-60 dB) it is silent.
const SOUND: f64 = 1e-6;
/// A usual difference from here on is named before the faults, dB.
const LARGE: f64 = 6.0;
/// Nothing is softer than this (-120 dB): silence has a level too.
const FLOOR: f64 = 1e-12;
/// The faults of one kind written out; of the others only the number is told.
const WRITTEN: usize = 20;

/// What two recordings of the same mix have in common and what not. Levels are
/// in dB below full scale.
#[derive(Debug, Clone, PartialEq)]
pub struct Difference {
    pub rate: u32,
    /// The frames compared, of those that both have.
    pub frames: u64,
    /// The frames left out because one of the two has a hole there.
    pub left_out: u64,
    pub levels: [f64; 2],
    /// None when there is no part in which both have sound.
    pub gain: Option<Gain>,
    /// What is left of the second one without the first, dB under the first.
    pub rest: f64,
    pub octaves: Vec<Octave>,
    pub faults: Faults,
}

/// How much louder the second one is in the parts in which both have sound, dB.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gain {
    /// Half of all power is in parts with less than this. So it is that of the
    /// loud parts, however long the soft ones are.
    pub usual: f64,
    /// The least and the most, and between them the numbers under which a
    /// twentieth of the parts is, and over which a twentieth is.
    pub all: [f64; 2],
    pub most: [f64; 2],
}

/// The level of both in an octave around `middle` Hz.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Octave {
    pub middle: f64,
    pub levels: [f64; 2],
}

/// How the channel in the file `b` differs from the one in `a`, when it is
/// `later` frames behind it. Around the `holes` of either, whose frames are not
/// what was played, nothing is compared.
pub fn difference(
    a: &Path,
    b: &Path,
    later: i64,
    holes: [&[Range<u64>]; 2],
) -> Result<Difference, CompareError> {
    let (mut a, mut b) = (Channel::open(a)?, Channel::open(b)?);
    if a.rate != b.rate {
        return Err(CompareError::Rates(a.rate, b.rate));
    }
    let rate = f64::from(a.rate);
    // The one that is ahead is read from later on.
    let from = [later.min(0), later.max(0)].map(i64::unsigned_abs);
    let left = |channel: &Channel, from: u64| channel.frames.saturating_sub(from);
    let frames = left(&a, from[0]).min(left(&b, from[1]));
    let size = piece(rate);
    let whole = |at: u64| {
        holes.iter().zip(from).all(|(holes, from)| {
            let (begin, end) = (from + at, from + at + size as u64);
            holes
                .iter()
                .all(|hole| hole.end <= begin || end <= hole.start)
        })
    };
    let (places, left_out): (Vec<u64>, Vec<u64>) = (0..frames / size as u64)
        .map(|piece| piece * size as u64)
        .partition(|at| whole(*at));
    let left_out = (left_out.len() * size) as u64;
    if places.is_empty() {
        return Err(CompareError::Little((frames - left_out) as f64 / rate));
    }

    let part = size / PARTS;
    let mut spectra = Spectra::new(size);
    let mut levels = Levels::default();
    let mut both = |at: u64| -> Result<[Vec<f64>; 2], CompareError> {
        Ok([a.read(from[0] + at, size)?, b.read(from[1] + at, size)?])
    };
    for at in &places {
        let [first, second] = both(*at)?;
        for (one, two) in first.chunks(part).zip(second.chunks(part)) {
            levels.part(one, two);
        }
        spectra.add([first, second])?;
    }
    let gain = levels.gain();
    // Once more, now that the usual difference is known.
    let mut search = Search::new(part, rate, gain.map_or(0.0, |gain| gain.usual));
    for at in &places {
        let [first, second] = both(*at)?;
        search.piece(from[0] + at, &first, &second);
    }
    let pieces = places.len() as u64;
    let frames = pieces * size as u64;
    let [one, two, rest] = levels.sums.map(|sum| db(sum / frames as f64));
    Ok(Difference {
        rate: a.rate,
        frames,
        left_out,
        levels: [one, two],
        gain,
        rest: rest - one,
        octaves: spectra.octaves(rate, pieces),
        faults: search.found(),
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

/// The square of the highest of `samples`.
fn height(samples: &[f64]) -> f64 {
    samples.iter().map(|x| x * x).fold(0.0, f64::max)
}

fn db(power: f64) -> f64 {
    10.0 * power.max(FLOOR).log10()
}

/// What the parts said so far.
#[derive(Default)]
struct Levels {
    /// The sums of the squares of both and of what is left.
    sums: [f64; 3],
    /// How much louder the second one is in a part, dB, and the power of it.
    gains: Vec<(f64, f64)>,
}

impl Levels {
    fn part(&mut self, one: &[f64], two: &[f64]) {
        let rest: Vec<f64> = one.iter().zip(two).map(|(one, two)| two - one).collect();
        let powers = [one, two, &rest].map(power);
        for (sum, power) in self.sums.iter_mut().zip(powers) {
            *sum += power * one.len() as f64;
        }
        if powers[0].min(powers[1]) >= SOUND {
            let gain = db(powers[1]) - db(powers[0]);
            self.gains.push((gain, powers[0].max(powers[1])));
        }
    }

    fn gain(&mut self) -> Option<Gain> {
        self.gains.sort_by(|one, two| one.0.total_cmp(&two.0));
        let last = self.gains.len().checked_sub(1)?;
        let at = |percent: usize| self.gains[last * percent / 100].0;
        let half = self.gains.iter().map(|(_, power)| power).sum::<f64>() / 2.0;
        let mut below = 0.0;
        let usual = self.gains.iter().find(|(_, power)| {
            below += power;
            below >= half
        });
        Some(Gain {
            usual: usual?.0,
            all: [at(0), at(100)],
            most: [at(5), at(95)],
        })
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
        let clock = |frames: u64| clock_moment(frames, self.rate);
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
        if self.left_out > 0 {
            writeln!(
                f,
                "{} are not compared: the recorder lost frames there.",
                clock(self.left_out)
            )?;
        }
        let usual = self.gain.map_or(0.0, |gain| gain.usual);
        if let Some(Gain { all, most, .. }) = self.gain {
            writeln!(
                f,
                "From moment to moment the second is usually {usual:+.2} dB, nine in ten between \
                 {:+.2} and {:+.2} dB, all between {:+.2} and {:+.2} dB.",
                most[0], most[1], all[0], all[1]
            )?;
        }
        writeln!(
            f,
            "Taken from each other they leave {:.1} dB, seen from the first.",
            self.rest
        )?;
        let list = |f: &mut fmt::Formatter<'_>, faults: &[Fault], what: &str| {
            let times = match faults.len() {
                1 => "Once".to_string(),
                times => format!("{times} times"),
            };
            let all = seconds(faults.iter().map(|fault| fault.frames).sum());
            write!(f, "{times} {what}, {all:.3} s in all:")?;
            for fault in faults.iter().take(WRITTEN) {
                let [one, two] = fault.levels;
                write!(
                    f,
                    "\n  at {} of the first, for {:.3} s: {one:.1} dB and {two:.1} dB, {:.1} dB are left",
                    clock(fault.at),
                    seconds(fault.frames),
                    fault.rest
                )?;
            }
            match faults.len().checked_sub(WRITTEN) {
                None | Some(0) => Ok(()),
                Some(more) => write!(f, "\n  and {more} lighter ones"),
            }
        };
        if usual.abs() >= LARGE {
            writeln!(
                f,
                "Usually the second is {usual:+.1} dB: what follows is what differs from that."
            )?;
        }
        let Faults {
            absent,
            level,
            unlike,
        } = &self.faults;
        if absent.is_empty() {
            write!(f, "Nowhere is one silent or far softer than the other.")?;
        } else {
            list(f, absent, "one is silent or far softer than the other")?;
        }
        writeln!(f)?;
        if !level.is_empty() {
            let what = "the second is at least 6 dB louder or softer than usual";
            list(f, level, what)?;
            writeln!(f)?;
        }
        match unlike {
            Unlike::At(faults) if faults.is_empty() => {
                write!(f, "Everywhere else it is the same sound.")
            }
            Unlike::At(faults) => list(f, faults, "it is not the same sound"),
            Unlike::Unknown(usual) => write!(
                f,
                "Clicks and gaps under a hundredth of a second cannot be told: \
                 the two are mostly not alike, {usual:.1} dB are usually left."
            ),
        }
    }
}

#[cfg(test)]
mod tests;
