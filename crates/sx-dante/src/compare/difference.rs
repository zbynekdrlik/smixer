//! How two recordings of the same mix differ, such as the stream of the mixer
//! in use and that of the one that is to take its place: in level, in each
//! octave, and at which moments they are not the same sound.
//!
//! Both are laid on each other by the offset that [`compare`](super::compare)
//! found. Their levels are compared in short parts. Faults are looked for in
//! much shorter moments, by what is left when the one is taken from the other:
//! there a dropout, a click, turned polarity or a jump in time leaves much,
//! whatever the levels are.

use std::fmt;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};

use super::{Channel, CompareError};
use crate::record::clock_time;

/// The longest piece whose spectrum is taken, seconds; a power of two of frames.
const PIECE: f64 = 0.7;
/// The parts of a piece whose levels are compared, of about 85 ms each.
const PARTS: usize = 8;
/// The moments of a part that are searched for faults, of about 5 ms each.
const MOMENTS: usize = 16;
/// Where neither has more than this (-60 dB) it is silent.
const SOUND: f64 = 1e-6;
/// A moment is a fault when what is left has so much of the louder one's
/// power, or its highest sample so much of the square of the louder one's
/// highest. A level that is half or twice as high, 6 dB, leaves that much.
const FAR: f64 = 0.25;
/// Nothing is softer than this (-120 dB): silence has a level too.
const FLOOR: f64 = 1e-12;
/// The faults written out; of the others only the number is told.
const WRITTEN: usize = 20;

/// What two recordings of the same mix have in common and what not. Levels are
/// in dB below full scale.
#[derive(Debug, Clone, PartialEq)]
pub struct Difference {
    pub rate: u32,
    /// The frames compared, of those that both have.
    pub frames: u64,
    /// The frames left out because one of the two has a hole there.
    pub missing: u64,
    pub levels: [f64; 2],
    /// How much louder the second one is in the parts in which both have sound,
    /// dB: the least, a twentieth of the parts below it, half of them, a
    /// twentieth above it, the most. None when there is no such part.
    pub gain: Option<[f64; 5]>,
    /// What is left of the second one without the first, dB under the first.
    pub rest: f64,
    pub octaves: Vec<Octave>,
    /// The heaviest first: the one that leaves the most, by level and length.
    pub faults: Vec<Fault>,
}

/// The level of both in an octave around `middle` Hz.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Octave {
    pub middle: f64,
    pub levels: [f64; 2],
}

/// A time in which the two are not the same sound.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fault {
    /// Its first frame, in the first recording.
    pub at: u64,
    pub frames: u64,
    /// The level of both, and of what is left when one is taken from the other.
    pub levels: [f64; 2],
    pub rest: f64,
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
    let (places, missing): (Vec<u64>, Vec<u64>) = (0..frames / size as u64)
        .map(|piece| piece * size as u64)
        .partition(|at| whole(*at));
    let missing = (missing.len() * size) as u64;
    if places.is_empty() {
        return Err(CompareError::Little((frames - missing) as f64 / rate));
    }

    let mut spectra = Spectra::new(size);
    let mut found = Found::default();
    let part = size / PARTS;
    let moment = part / MOMENTS;
    for at in &places {
        let first = a.read(from[0] + at, size)?;
        let second = b.read(from[1] + at, size)?;
        let rest: Vec<f64> = first.iter().zip(&second).map(|(a, b)| b - a).collect();
        for (one, two) in first.chunks(part).zip(second.chunks(part)) {
            found.part([power(one), power(two)]);
        }
        let both = first.chunks(moment).zip(second.chunks(moment));
        for (nth, ((one, two), rest)) in both.zip(rest.chunks(moment)).enumerate() {
            let at = from[0] + at + (nth * moment) as u64;
            found.moment(at, part as u64, [one, two, rest]);
        }
        spectra.add([first, second])?;
    }
    let pieces = places.len() as u64;
    let frames = pieces * size as u64;
    let [one, two, rest] = found.sums.map(|sum| db(sum / frames as f64));
    Ok(Difference {
        rate: a.rate,
        frames,
        missing,
        levels: [one, two],
        gain: found.gain(),
        rest: rest - one,
        octaves: spectra.octaves(rate, pieces),
        faults: found.faults(),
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

/// What the parts and the moments said so far.
#[derive(Default)]
struct Found {
    /// The sums of the squares of both and of what is left.
    sums: [f64; 3],
    gains: Vec<f64>,
    faults: Vec<Sums>,
}

/// A fault that may still go on.
struct Sums {
    /// Its first frame, and the first one after it.
    at: u64,
    end: u64,
    /// The frames of its moments, and the sums of the squares in them.
    frames: u64,
    sums: [f64; 3],
}

impl Found {
    fn part(&mut self, powers: [f64; 2]) {
        if powers.iter().all(|power| *power >= SOUND) {
            self.gains.push(db(powers[1]) - db(powers[0]));
        }
    }

    /// Takes the samples of both, and what is left, from the frame `at` on. A
    /// fault that begins less than `near` frames after another belongs to it.
    fn moment(&mut self, at: u64, near: u64, samples: [&[f64]; 3]) {
        let powers = samples.map(power);
        let frames = samples[0].len() as u64;
        let sums = powers.map(|power| power * frames as f64);
        add(&mut self.sums, sums);
        let far = |[one, two, rest]: [f64; 3]| rest >= FAR * one.max(two);
        if powers[0].max(powers[1]) < SOUND || !(far(powers) || far(samples.map(height))) {
            return;
        }
        let end = at + frames;
        match self.faults.last_mut() {
            Some(last) if at - last.end < near => {
                last.end = end;
                last.frames += frames;
                add(&mut last.sums, sums);
            }
            _ => self.faults.push(Sums {
                at,
                end,
                frames,
                sums,
            }),
        }
    }

    fn gain(&mut self) -> Option<[f64; 5]> {
        self.gains.sort_by(f64::total_cmp);
        let last = self.gains.len().checked_sub(1)?;
        Some([0, 5, 50, 95, 100].map(|percent| self.gains[last * percent / 100]))
    }

    fn faults(mut self) -> Vec<Fault> {
        self.faults
            .sort_by(|one, two| two.sums[2].total_cmp(&one.sums[2]));
        let fault = |fault: &Sums| {
            let [one, two, rest] = fault.sums.map(|sum| db(sum / fault.frames as f64));
            Fault {
                at: fault.at,
                frames: fault.end - fault.at,
                levels: [one, two],
                rest,
            }
        };
        self.faults.iter().map(fault).collect()
    }
}

fn add(sums: &mut [f64; 3], more: [f64; 3]) {
    for (sum, more) in sums.iter_mut().zip(more) {
        *sum += more;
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
            let rate = u64::from(self.rate);
            let whole = clock_time(Duration::from_secs(frames / rate));
            format!("{whole}.{:03}", frames % rate * 1000 / rate)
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
        if self.missing > 0 {
            writeln!(
                f,
                "{} are not compared: the recorder lost frames there.",
                clock(self.missing)
            )?;
        }
        if let Some([least, low, middle, high, most]) = self.gain {
            writeln!(
                f,
                "From moment to moment the second {middle:+.2} dB, nine in ten between \
                 {low:+.2} and {high:+.2} dB, all between {least:+.2} and {most:+.2} dB."
            )?;
        }
        writeln!(
            f,
            "Taken from each other they leave {:.1} dB, seen from the first.",
            self.rest
        )?;
        if self.faults.is_empty() {
            return write!(f, "No faults: nowhere do they differ by half or more.");
        }
        let count = self.faults.len();
        write!(
            f,
            "{count} fault{}, {:.3} s in all, where they differ by half or more:",
            if count == 1 { "" } else { "s" },
            seconds(self.faults.iter().map(|fault| fault.frames).sum())
        )?;
        for fault in self.faults.iter().take(WRITTEN) {
            let [one, two] = fault.levels;
            write!(
                f,
                "\n  at {} of the first, for {:.3} s: {one:.1} dB and {two:.1} dB, {:.1} dB are left",
                clock(fault.at),
                seconds(fault.frames),
                fault.rest
            )?;
        }
        if count > WRITTEN {
            write!(f, "\n  and {} lighter ones", count - WRITTEN)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
