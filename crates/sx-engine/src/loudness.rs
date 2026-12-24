//! Loudness (EBU R128), computed away from the sound thread.

use std::sync::Arc;

use ebur128::{EbuR128, Mode};
use rtrb::Consumer;

use crate::engine::measured;
use crate::shared::Shared;

/// How loud a sound is, in LUFS; `None` while there is too little of it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Loud {
    /// Over the last 400 ms.
    pub momentary: Option<f64>,
    /// Over the last three seconds.
    pub short_term: Option<f64>,
}

/// How loud the stream is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StreamLoud {
    pub now: Loud,
    /// Over everything since the start or the last [`Loudness::begin_again`].
    pub integrated: Option<f64>,
    /// The highest true peak over the same time, in dBTP.
    pub true_peak: Option<f64>,
}

/// Every sound of the mixer: strips and submasters before their faders, in the
/// order of the site file, and the stream as it is sent.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Loudnesses {
    pub strips: Vec<Loud>,
    pub submasters: Vec<Loud>,
    pub stream: StreamLoud,
}

/// The side that measures. It belongs to a thread of its own, which calls
/// [`Loudness::update`] several times a second.
pub struct Loudness {
    sound: Consumer<f32>,
    shared: Arc<Shared>,
    strips: usize,
    meters: Vec<EbuR128>,
    left: Vec<f32>,
    right: Vec<f32>,
}

/// How much sound fits between the two threads.
const RING_MS: usize = 500;
/// Frames measured at once.
const CHUNK: usize = 1024;

/// The ring for `sounds` sounds at `rate`.
pub(crate) fn ring(rate: u32, sounds: usize) -> (rtrb::Producer<f32>, Consumer<f32>) {
    rtrb::RingBuffer::new(rate as usize * RING_MS / 1000 * sounds * 2)
}

fn real(value: Result<f64, ebur128::Error>) -> Option<f64> {
    value.ok().filter(|v| v.is_finite())
}

fn loud(meter: &EbuR128) -> Loud {
    Loud {
        momentary: real(meter.loudness_momentary()),
        short_term: real(meter.loudness_shortterm()),
    }
}

impl Loudness {
    pub(crate) fn new(
        rate: u32,
        strips: usize,
        submasters: usize,
        sound: Consumer<f32>,
        shared: Arc<Shared>,
    ) -> Result<Self, ebur128::Error> {
        let sounds = measured(strips, submasters);
        let meters = (1..=sounds).map(|place| {
            let mode = if place == sounds {
                Mode::M | Mode::S | Mode::I | Mode::TRUE_PEAK | Mode::HISTOGRAM
            } else {
                Mode::M | Mode::S
            };
            EbuR128::new(2, rate, mode)
        });
        Ok(Self {
            sound,
            shared,
            strips,
            meters: meters.collect::<Result<_, _>>()?,
            left: Vec::with_capacity(CHUNK),
            right: Vec::with_capacity(CHUNK),
        })
    }

    /// Measures all sound that came since the last call.
    ///
    /// # Errors
    ///
    /// Fails when the library that measures refuses the sound.
    pub fn update(&mut self) -> Result<Loudnesses, ebur128::Error> {
        let width = self.meters.len() * 2;
        loop {
            let frames = (self.sound.slots() / width).min(CHUNK);
            if frames == 0 {
                break;
            }
            let Ok(chunk) = self.sound.read_chunk(frames * width) else {
                break;
            };
            let (first, second) = chunk.as_slices();
            for (place, meter) in self.meters.iter_mut().enumerate() {
                for (side, into) in [&mut self.left, &mut self.right].into_iter().enumerate() {
                    let all = first.iter().chain(second);
                    into.clear();
                    into.extend(all.skip(place * 2 + side).step_by(width));
                }
                meter.add_frames_planar_f32(&[&self.left, &self.right])?;
            }
            chunk.commit_all();
        }
        let now: Vec<Loud> = self.meters.iter().map(loud).collect();
        let (strips, rest) = now.split_at(self.strips);
        let stream = self.meters.last().map(|meter| {
            let peaks = [0, 1].map(|side| meter.true_peak(side).unwrap_or(0.0));
            StreamLoud {
                now: loud(meter),
                integrated: real(meter.loudness_global()),
                true_peak: real(Ok(20.0 * peaks[0].max(peaks[1]).log10())),
            }
        });
        Ok(Loudnesses {
            strips: strips.to_vec(),
            submasters: rest
                .split_last()
                .map(|(_, s)| s.to_vec())
                .unwrap_or_default(),
            stream: stream.unwrap_or_default(),
        })
    }

    /// Starts the integrated loudness and the true peak of the stream anew.
    pub fn begin_again(&mut self) {
        if let Some(stream) = self.meters.last_mut() {
            stream.reset();
        }
    }

    /// Frames that were not measured because this side was behind.
    #[must_use]
    pub fn missed(&self) -> u64 {
        self.shared
            .unmeasured
            .load(std::sync::atomic::Ordering::Relaxed)
    }
}
