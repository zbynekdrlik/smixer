//! How two recordings of the same mix differ, such as the stream of the mixer
//! in use and that of the one that is to take its place: in level, in each
//! octave, and at which moments they are not the same sound.
//!
//! Both are laid on each other by the offset that [`compare`](super::compare)
//! found. Their levels are compared in short parts; the usual difference, half
//! of the parts being above it, is no fault. Faults are looked for in much
//! shorter moments, in two ways that do not mix:
//!
//! - The sound of one is missing: it is far softer than usual. That can always
//!   be told.
//! - It is not the same sound, by what is left when one is taken from the
//!   other. That finds a click, a very short gap or a jump in time, but only
//!   when the two are otherwise alike to the sample: a filter that turns the
//!   phase leaves much as well.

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
/// The sound of one is missing when it has only so much of the power of the
/// other, -12 dB, the usual difference taken off.
const ABSENT: f64 = 1.0 / 16.0;
/// It is not the same sound when what is left has so much of the louder one's
/// power, or its highest sample so much of the square of the louder one's
/// highest. A level that is half or twice as high leaves that much.
const UNLIKE: f64 = 0.25;
/// When as much as this is usually left, -12 dB, more of it tells nothing.
const ALIKE: f64 = 1.0 / 16.0;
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
    /// How much louder the second one is in the parts in which both have sound,
    /// dB: the least, a twentieth of the parts below it, half of them, a
    /// twentieth above it, the most. None when there is no such part.
    pub gain: Option<[f64; 5]>,
    /// What is left of the second one without the first, dB under the first.
    pub rest: f64,
    pub octaves: Vec<Octave>,
    /// Where the sound of one is missing.
    pub absent: Vec<Fault>,
    /// Where both have sound and it is not the same.
    pub unlike: Unlike,
}

/// The faults of the second kind, if they can be told.
#[derive(Debug, Clone, PartialEq)]
pub enum Unlike {
    At(Vec<Fault>),
    /// So much is usually left when one is taken from the other, dB under the
    /// louder one.
    Unknown(f64),
}

/// The level of both in an octave around `middle` Hz.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Octave {
    pub middle: f64,
    pub levels: [f64; 2],
}

/// A time in which something is wrong. Of several the heaviest is the first,
/// by how far what is left is above silence, and for how long.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fault {
    /// Its first frame, in the first recording.
    pub at: u64,
    pub frames: u64,
    /// The level of both, and of what is left when one is taken from the other
    /// and the usual difference is taken off.
    pub levels: [f64; 2],
    pub rest: f64,
    weight: f64,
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
    let mut faults = Faults::new(
        part / MOMENTS,
        gain.map_or(0.0, |[_, _, usual, _, _]| usual),
    );
    for at in &places {
        let [first, second] = both(*at)?;
        faults.look(from[0] + at, &first, &second);
    }
    let (absent, unlike) = faults.found(part as u64);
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
        absent,
        unlike,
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
    gains: Vec<f64>,
}

impl Levels {
    fn part(&mut self, one: &[f64], two: &[f64]) {
        let rest: Vec<f64> = one.iter().zip(two).map(|(one, two)| two - one).collect();
        let powers = [one, two, &rest].map(power);
        for (sum, power) in self.sums.iter_mut().zip(powers) {
            *sum += power * one.len() as f64;
        }
        if powers[0].min(powers[1]) >= SOUND {
            self.gains.push(db(powers[1]) - db(powers[0]));
        }
    }

    fn gain(&mut self) -> Option<[f64; 5]> {
        self.gains.sort_by(f64::total_cmp);
        let last = self.gains.len().checked_sub(1)?;
        Some([0, 5, 50, 95, 100].map(|percent| self.gains[last * percent / 100]))
    }
}

/// A moment that is a fault.
struct Moment {
    at: u64,
    /// The mean powers of both and of what is left.
    powers: [f64; 3],
    /// So many moments before it had the sound of both.
    sound: usize,
}

/// Looks for faults, moment by moment.
struct Faults {
    /// The frames of a moment.
    size: usize,
    /// By this the second one is as loud as the first one, usually.
    scale: f64,
    absent: Vec<Moment>,
    unlike: Vec<Moment>,
    /// How much was left in every moment with the sound of both, of the power
    /// of the louder one.
    left: Vec<f64>,
}

impl Faults {
    /// For a second one that is usually `gain` dB louder.
    fn new(size: usize, gain: f64) -> Faults {
        Faults {
            size,
            scale: 10f64.powf(-gain / 20.0),
            absent: vec![],
            unlike: vec![],
            left: vec![],
        }
    }

    /// Takes the samples of both from the frame `at` on.
    fn look(&mut self, at: u64, first: &[f64], second: &[f64]) {
        let moments = first.chunks(self.size).zip(second.chunks(self.size));
        for (nth, (one, two)) in moments.enumerate() {
            self.moment(at + (nth * self.size) as u64, one, two);
        }
    }

    fn moment(&mut self, at: u64, one: &[f64], two: &[f64]) {
        let rest = one.iter().zip(two).map(|(one, two)| two * self.scale - one);
        let rest: Vec<f64> = rest.collect();
        let powers = [one, two, &rest].map(power);
        let alike = |one: f64, two: f64| (one, two * self.scale * self.scale);
        let (first, second) = alike(powers[0], powers[1]);
        let louder = first.max(second);
        if louder < SOUND {
            return;
        }
        let moment = Moment {
            at,
            powers,
            sound: self.left.len(),
        };
        if first.min(second) <= ABSENT * louder {
            self.absent.push(moment);
            return;
        }
        self.left.push(powers[2] / louder);
        let (first, second) = alike(height(one), height(two));
        if powers[2] >= UNLIKE * louder || height(&rest) >= UNLIKE * first.max(second) {
            self.unlike.push(moment);
        }
    }

    /// The faults of both kinds. Those of one kind that begin less than `near`
    /// frames after each other are one, and so are the moments without the
    /// sound of one when there is only silence between them.
    fn found(mut self, near: u64) -> (Vec<Fault>, Unlike) {
        let size = self.size as u64;
        let close = |one: &Moment, next: &Moment| next.at - one.at < near;
        let mut absent = joined(&self.absent, size, |one, next| {
            one.sound == next.sound || close(one, next)
        });
        // The moments in which it goes and comes back belong to it.
        self.unlike.retain(|moment| {
            let next = absent.partition_point(|fault| fault.at + fault.frames < moment.at);
            (absent.get(next)).is_none_or(|fault| moment.at + size < fault.at)
        });
        let mut unlike = joined(&self.unlike, size, close);
        for faults in [&mut absent, &mut unlike] {
            faults.sort_by(|one, two| two.weight.total_cmp(&one.weight));
        }
        self.left.sort_by(f64::total_cmp);
        let usual = self.left.get(self.left.len() / 2).copied();
        let unlike = match usual {
            Some(usual) if usual >= ALIKE => Unlike::Unknown(db(usual)),
            _ => Unlike::At(unlike),
        };
        (absent, unlike)
    }
}

/// The faults that these `moments` of `size` frames are, in their order; those
/// that `belong` together are one.
fn joined(moments: &[Moment], size: u64, belong: impl Fn(&Moment, &Moment) -> bool) -> Vec<Fault> {
    (moments.chunk_by(belong))
        .filter_map(|moments| {
            let (first, last) = (moments.first()?, moments.last()?);
            let mean = |of: usize| {
                let sum: f64 = moments.iter().map(|moment| moment.powers[of]).sum();
                db(sum / moments.len() as f64)
            };
            let above = |moment: &Moment| (db(moment.powers[2]) - db(SOUND)).max(0.0);
            Some(Fault {
                at: first.at,
                frames: last.at + size - first.at,
                levels: [mean(0), mean(1)],
                rest: mean(2),
                weight: moments.iter().map(above).sum(),
            })
        })
        .collect()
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
        if self.left_out > 0 {
            writeln!(
                f,
                "{} are not compared: the recorder lost frames there.",
                clock(self.left_out)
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
        if self.absent.is_empty() {
            write!(f, "Nowhere is one silent or far softer than the other.")?;
        } else {
            list(
                f,
                &self.absent,
                "one is silent or far softer than the other",
            )?;
        }
        writeln!(f)?;
        match &self.unlike {
            Unlike::At(faults) if faults.is_empty() => {
                write!(f, "Everywhere else it is the same sound.")
            }
            Unlike::At(faults) => list(f, faults, "it is not the same sound"),
            Unlike::Unknown(usual) => write!(
                f,
                "Clicks and gaps under a hundredth of a second cannot be told: \
                 the two are never quite alike, {usual:.1} dB are usually left."
            ),
        }
    }
}

#[cfg(test)]
mod tests;
