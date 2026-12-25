//! How much later one recorded channel is in another: how long the way from a
//! source to the stream takes, with everything else that is in the stream.
//!
//! Both channels are cut into windows spread over their whole length. In each
//! the two are cross-correlated: slid along each other to find where they are
//! most alike. Their spectra are flattened before that, so that neither the
//! level nor an equaliser on the way matters much, and a peak stays narrow. A
//! window counts only when its best place stands out from all others, and the
//! answer only when several windows agree on it; else there is none.

use std::fmt;
use std::fs::File;
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use hound::{SampleFormat, WavReader};
use realfft::num_complex::Complex;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

pub mod difference;

/// The length of a window, seconds, when the recording has room for it.
const WINDOW: f64 = 5.0;
/// The windows a long recording gets.
const MOST_WINDOWS: u64 = 24;
/// The windows that must agree for an answer.
const LEAST: usize = 3;
/// In each part of a long recording, so many places are listened to and the
/// loudest is taken: a microphone is silent most of the time.
const PLACES: u64 = 16;
/// Windows whose offsets are this close agree, seconds. An equaliser that
/// moves shifts the peak a little.
const CLOSE: f64 = 0.000_25;
/// Nearer than this to the best place, others belong to it, seconds.
const PEAK: f64 = 0.002;
/// The band by which the spectrum is flattened reaches so far to both sides,
/// Hz, and a tenth of its middle more.
const BAND: f64 = 20.0;
/// Below this level (-80 dB) a window is silent.
const SILENT: f64 = 1e-4;
/// A best place counts when it is so many times as high as the next best, and
/// so many times the level of the rest. Unrelated sounds reach 1.0 to 1.2 and,
/// over a million places, 5 to 6.
const OVER_NEXT: f64 = 1.3;
const OVER_REST: f64 = 7.0;
/// The shortest recording that can be compared, seconds.
const SHORTEST: f64 = 2.0;

/// The largest offset looked for unless another is given, seconds.
pub const FARTHEST: f64 = 2.0;

/// Why two channels cannot be compared at all.
#[derive(Debug, thiserror::Error)]
pub enum CompareError {
    #[error("{}: {source}", .path.display())]
    Wav { path: PathBuf, source: hound::Error },
    #[error("{}: {channels} channels; one file is one channel here", .path.display())]
    NotMono { path: PathBuf, channels: u16 },
    #[error("the rates differ: {0} and {1} Hz")]
    Rates(u32, u32),
    #[error("the shorter file has {0:.2} s; at least {SHORTEST:.0} s are needed")]
    Short(f64),
    #[error("only {0:.2} s can be compared")]
    Little(f64),
    #[error("{0} s is no offset to look for")]
    Farthest(f64),
    #[error("the transform: {0}")]
    Transform(#[from] realfft::FftError),
}

/// What a comparison found.
#[derive(Debug, Clone, PartialEq)]
pub struct Comparison {
    pub rate: u32,
    pub answer: Answer,
    /// Every window in which both channels have sound, in their order.
    pub windows: Vec<Window>,
    /// The windows looked at in all.
    pub looked: usize,
    /// The largest offset looked for both ways, in frames: what was asked for,
    /// but at most a quarter of the recording.
    pub farthest: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Offset(Offset),
    Unknown(Unknown),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Offset {
    /// So many frames the second channel is behind the first; negative when it
    /// is ahead.
    pub frames: i64,
    /// The windows that agree on it.
    pub agree: usize,
    /// How far they lie apart, in frames.
    pub spread: u64,
    /// It stayed the same over the recording: no two other windows agree on
    /// another offset, and those that agree on this one do not creep.
    pub steady: bool,
    /// The sound is upside down in the second channel.
    pub inverted: bool,
}

/// Why no offset can be told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unknown {
    /// Too few windows have sound in both channels.
    Silent,
    /// Too few windows show the one channel in the other.
    NotFound,
    /// The windows contradict each other.
    Contradiction,
}

/// One window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Window {
    /// Its first frame in the first channel.
    pub at: u64,
    /// The offset at which the channels are most alike.
    pub frames: i64,
    /// How much that stands out from the next best place. At 1 it does not.
    pub over_next: f64,
    /// How much it stands out from all others on average.
    pub over_rest: f64,
    pub inverted: bool,
}

impl Window {
    /// It says something: its best place is no accident.
    pub fn tells(&self) -> bool {
        self.over_next >= OVER_NEXT && self.over_rest >= OVER_REST
    }
}

/// How much later the channel in the file `b` is than the one in `a`, looked
/// for up to `farthest` seconds both ways, or a quarter of the shorter file if
/// that is less ([`Comparison::farthest`]). Frame 0 of both files is taken as
/// the same moment, as it is in one recording.
pub fn compare(a: &Path, b: &Path, farthest: f64) -> Result<Comparison, CompareError> {
    let (mut a, mut b) = (Channel::open(a)?, Channel::open(b)?);
    if a.rate != b.rate {
        return Err(CompareError::Rates(a.rate, b.rate));
    }
    if !(farthest > 0.0 && farthest <= 60.0) {
        return Err(CompareError::Farthest(farthest));
    }
    let rate = f64::from(a.rate);
    let frames = a.frames.min(b.frames);
    if (frames as f64) < SHORTEST * rate {
        return Err(CompareError::Short(frames as f64 / rate));
    }
    let Cut { far, length, parts } = cut(frames, rate, farthest);
    let correlator = Correlator::new(length as usize, far as usize, rate);
    let mut windows = Vec::new();
    for &(from, to) in &parts {
        let at = a.loudest(from, to, length)?;
        let first = a.read(at, length as usize)?;
        let second = b.read(at - far, (length + 2 * far) as usize)?;
        if level(&first) >= SILENT && level(&second) >= SILENT {
            windows.push(Window {
                at,
                ..correlator.window(first, second)?
            });
        }
    }
    Ok(Comparison {
        rate: a.rate,
        answer: answer(&windows, (CLOSE * rate).ceil() as u64),
        windows,
        looked: parts.len(),
        farthest: far,
    })
}

/// How a recording is cut into windows.
#[derive(Debug, PartialEq)]
struct Cut {
    /// The largest offset looked for, frames.
    far: u64,
    /// A window's length.
    length: u64,
    /// Per window the first and the last frame at which it may begin. Around
    /// every one there is room for the largest offset.
    parts: Vec<(u64, u64)>,
}

fn cut(frames: u64, rate: f64, farthest: f64) -> Cut {
    let far = ((farthest * rate) as u64).min(frames / 4);
    let room = frames - 2 * far;
    let length = ((WINDOW * rate) as u64).min(room / LEAST as u64);
    let looks = (room / length).min(MOST_WINDOWS);
    Cut {
        far,
        length,
        parts: (0..looks)
            .map(|part| {
                let from = far + part * room / looks;
                (from, far + (part + 1) * room / looks - length)
            })
            .collect(),
    }
}

/// What the windows say together; offsets at most `close` frames apart agree.
fn answer(windows: &[Window], close: u64) -> Answer {
    if windows.len() < LEAST {
        return Answer::Unknown(Unknown::Silent);
    }
    let mut telling: Vec<&Window> = windows.iter().filter(|w| w.tells()).collect();
    if telling.len() < LEAST {
        return Answer::Unknown(Unknown::NotFound);
    }
    telling.sort_by_key(|window| window.frames);
    let groups: Vec<&[&Window]> = telling
        .chunk_by(|one, next| next.frames.abs_diff(one.frames) <= close)
        .collect();
    let agreeing: usize = (groups.iter().map(|group| group.len()))
        .filter(|windows| *windows >= LEAST)
        .sum();
    match groups.iter().max_by_key(|group| group.len()) {
        // One window in three may be wrong.
        Some(most) if most.len() >= LEAST && agreeing * 3 >= telling.len() * 2 => {
            // One that stands alone is an accident, two that agree are not.
            let offsets = groups.iter().filter(|group| group.len() > 1).count();
            let inverted = most.iter().filter(|window| window.inverted).count();
            let at = |n: usize| most.get(n).map_or(0, |window| window.frames);
            let spread = at(most.len() - 1).abs_diff(at(0));
            Answer::Offset(Offset {
                frames: at(most.len() / 2),
                agree: most.len(),
                spread,
                steady: offsets == 1 && spread <= close,
                inverted: inverted * 2 > most.len(),
            })
        }
        _ => Answer::Unknown(Unknown::Contradiction),
    }
}

/// A mono file, read in pieces: a service has gigabytes.
pub(crate) struct Channel {
    path: PathBuf,
    wav: WavReader<BufReader<File>>,
    rate: u32,
    pub(crate) frames: u64,
    format: SampleFormat,
    full: f64,
}

impl Channel {
    pub(crate) fn open(path: &Path) -> Result<Channel, CompareError> {
        let wav = WavReader::open(path).map_err(|source| CompareError::Wav {
            path: path.to_path_buf(),
            source,
        })?;
        let spec = wav.spec();
        if spec.channels != 1 {
            return Err(CompareError::NotMono {
                path: path.to_path_buf(),
                channels: spec.channels,
            });
        }
        Ok(Channel {
            path: path.to_path_buf(),
            rate: spec.sample_rate,
            frames: u64::from(wav.duration()),
            format: spec.sample_format,
            full: f64::from(spec.bits_per_sample - 1).exp2(),
            wav,
        })
    }

    pub(crate) fn read(&mut self, at: u64, frames: usize) -> Result<Vec<f64>, CompareError> {
        let read = || -> Result<Vec<f64>, hound::Error> {
            // A file holds at most 2^32 frames.
            self.wav.seek(at as u32)?;
            let full = self.full;
            match self.format {
                SampleFormat::Int => (self.wav.samples::<i32>().take(frames))
                    .map(|sample| Ok(f64::from(sample?) / full))
                    .collect(),
                SampleFormat::Float => (self.wav.samples::<f32>().take(frames))
                    .map(|sample| Ok(f64::from(sample?)))
                    .collect(),
            }
        };
        let read = { read }();
        read.and_then(|samples: Vec<f64>| {
            if samples.len() == frames {
                Ok(samples)
            } else {
                Err(io::Error::from(io::ErrorKind::UnexpectedEof).into())
            }
        })
        .map_err(|source| CompareError::Wav {
            path: self.path.clone(),
            source,
        })
    }

    /// Where between the frames `from` and `to` a window of `length` is
    /// loudest, by short samples of it.
    fn loudest(&mut self, from: u64, to: u64, length: u64) -> Result<u64, CompareError> {
        let mut best = (from, -1.0);
        for place in 0..PLACES {
            let at = from + (to - from) * place / (PLACES - 1);
            let mut sum = 0.0;
            for quarter in 0..4 {
                let probe = self.read(at + length * quarter / 4, (length / 64) as usize)?;
                sum += level(&probe).powi(2);
            }
            if sum > best.1 {
                best = (at, sum);
            }
        }
        Ok(best.0)
    }
}

/// The level (RMS) of `samples`, 1 at full scale.
fn level(samples: &[f64]) -> f64 {
    let sum: f64 = samples.iter().map(|x| x * x).sum();
    (sum / samples.len().max(1) as f64).sqrt()
}

/// Slides a window of the first channel along the second.
struct Correlator {
    far: usize,
    /// The places around the best one that belong to it.
    peak: usize,
    /// Half the bins of the band by which the lowest frequencies are flattened.
    band: usize,
    forward: Arc<dyn RealToComplex<f64>>,
    back: Arc<dyn ComplexToReal<f64>>,
}

impl Correlator {
    fn new(length: usize, far: usize, rate: f64) -> Correlator {
        // Long enough that the ends do not meet at any place looked at.
        let size = (length + 2 * far).next_power_of_two();
        let mut planner = RealFftPlanner::new();
        Correlator {
            far,
            peak: (PEAK * rate) as usize,
            band: (BAND * size as f64 / rate).ceil() as usize,
            forward: planner.plan_fft_forward(size),
            back: planner.plan_fft_inverse(size),
        }
    }

    /// The best place of `first` in `second`, which starts `far` earlier and
    /// ends `far` later.
    fn window(&self, first: Vec<f64>, second: Vec<f64>) -> Result<Window, CompareError> {
        let first = self.flat(first)?;
        let second = self.flat(second)?;
        let mut product: Vec<Complex<f64>> = (first.iter())
            .zip(&second)
            .map(|(one, two)| one.conj() * two)
            .collect();
        let mut alike = self.back.make_output_vec();
        self.back.process(&mut product, &mut alike)?;
        alike.truncate(2 * self.far + 1);
        let best = highest(&alike, |_| true);
        let around = best.saturating_sub(self.peak)..=best + self.peak;
        let next = highest(&alike, |place| !around.contains(&place));
        let rest: Vec<f64> = (alike.iter().enumerate())
            .filter(|(place, _)| !around.contains(place))
            .map(|(_, x)| *x)
            .collect();
        let over = |other: f64| {
            if other > 0.0 {
                alike[best].abs() / other
            } else {
                0.0
            }
        };
        Ok(Window {
            at: 0,
            frames: best as i64 - self.far as i64,
            over_next: over(alike[next].abs()),
            over_rest: over(level(&rest)),
            inverted: alike[best] < 0.0,
        })
    }

    /// The spectrum of `samples`, every part of it equally loud on average.
    fn flat(&self, samples: Vec<f64>) -> Result<Vec<Complex<f64>>, CompareError> {
        let mut samples = faded(samples);
        samples.resize(self.forward.len(), 0.0);
        let mut spectrum = self.forward.make_output_vec();
        self.forward.process(&mut samples, &mut spectrum)?;
        // Sums of the powers up to each bin: a band's mean is a difference.
        let mut sums = Vec::with_capacity(spectrum.len() + 1);
        let mut sum = 0.0;
        sums.push(0.0);
        for x in &spectrum {
            sum += x.norm_sqr();
            sums.push(sum);
        }
        let bins = spectrum.len();
        let mean = |bin: usize| {
            let (from, to) = around(bin, self.band, bins);
            ((sums[to] - sums[from]) / (to - from) as f64).max(0.0)
        };
        let loudest = (0..bins).map(mean).fold(0.0, f64::max);
        for (bin, x) in spectrum.iter_mut().enumerate() {
            // Where a sound has nothing (80 dB below its loudest), it is not
            // made of noise.
            *x /= (mean(bin) + loudest * 1e-8).sqrt().max(f64::MIN_POSITIVE);
        }
        Ok(spectrum)
    }
}

/// The band whose mean is the level at `bin`: from the first bin to the one
/// after the last, `least` and a tenth of `bin` to both sides, as far as there
/// are `bins`.
fn around(bin: usize, least: usize, bins: usize) -> (usize, usize) {
    let half = bin / 10 + least;
    (bin.saturating_sub(half), (bin + half + 1).min(bins))
}

/// `samples` without their mean, faded in and out over a fiftieth of their
/// length each: a hard edge is a click, and clicks are alike.
fn faded(mut samples: Vec<f64>) -> Vec<f64> {
    let mean = samples.iter().sum::<f64>() / samples.len().max(1) as f64;
    let fade = samples.len() / 50;
    for x in &mut samples {
        *x -= mean;
    }
    for n in 0..fade {
        let part = std::f64::consts::PI * n as f64 / fade as f64;
        let gain = 0.5 - 0.5 * part.cos();
        let last = samples.len() - 1 - n;
        samples[n] *= gain;
        samples[last] *= gain;
    }
    samples
}

/// Where `values` is farthest from 0 among the places `of`.
fn highest(values: &[f64], of: impl Fn(usize) -> bool) -> usize {
    (values.iter().enumerate())
        .filter(|(place, _)| of(*place))
        .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
        .map_or(0, |(place, _)| place)
}

impl Comparison {
    fn ms(&self, frames: i64) -> f64 {
        frames as f64 * 1000.0 / f64::from(self.rate)
    }
}

impl fmt::Display for Comparison {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for window in &self.windows {
            write!(
                f,
                "  {:>9.1} s  {:>9} frames {:>10.3} ms  {:>5.2} times the next best",
                window.at as f64 / f64::from(self.rate),
                window.frames,
                self.ms(window.frames),
                window.over_next
            )?;
            writeln!(
                f,
                "{}",
                if window.tells() {
                    ""
                } else {
                    "  (says nothing)"
                }
            )?;
        }
        let telling = self.windows.iter().filter(|window| window.tells()).count();
        writeln!(
            f,
            "{} windows, {} with sound in both, {telling} that say something; \
             offsets looked for up to {:.0} ms",
            self.looked,
            self.windows.len(),
            self.ms(self.farthest.cast_signed())
        )?;
        match &self.answer {
            Answer::Offset(offset) => {
                writeln!(
                    f,
                    "The second is {} frames = {:.3} ms {} the first{}.",
                    offset.frames.unsigned_abs(),
                    self.ms(offset.frames).abs(),
                    if offset.frames < 0 {
                        "ahead of"
                    } else {
                        "behind"
                    },
                    if offset.inverted {
                        ", and upside down"
                    } else {
                        ""
                    }
                )?;
                write!(
                    f,
                    "{} of {telling} windows agree, within {} frames. {}",
                    offset.agree,
                    offset.spread,
                    if offset.steady {
                        "It stays the same over the recording."
                    } else {
                        "It does NOT stay the same over the recording, see above."
                    }
                )
            }
            Answer::Unknown(why) => write!(
                f,
                "No offset can be told: {}.",
                match why {
                    Unknown::Silent => "too few windows have sound in both",
                    Unknown::NotFound => "the one is not found in the other",
                    Unknown::Contradiction => "the windows contradict each other",
                }
            ),
        }
    }
}

#[cfg(test)]
mod tests;
