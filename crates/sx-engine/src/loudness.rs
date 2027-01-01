//! Loudness (EBU R128), computed away from the sound thread.

use std::sync::Arc;

use astack_loudness::LoudnessWindow;
use astack_spectrum::{BANDS, Spectrum};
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
    /// Of the voice in the last three seconds, without its pauses.
    pub voice: Option<f64>,
    /// Of the last three seconds as EBU R128 has a whole programme: what is much
    /// softer than the rest is a pause and does not count, however loud somebody
    /// speaks.
    pub words: Option<f64>,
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

/// Every sound of the mixer, in the order of the site file: strips and
/// submasters before their faders and as they come to their inserts, and the
/// stream as it is sent.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Loudnesses {
    pub strips: Vec<Loud>,
    pub submasters: Vec<Loud>,
    /// The chosen source of each strip behind its trim.
    pub strip_inputs: Vec<Loud>,
    /// The sum of the strips of each submaster.
    pub submaster_inputs: Vec<Loud>,
    pub stream: StreamLoud,
}

/// The side that measures. It belongs to a thread of its own, which calls
/// [`Loudness::update`] several times a second.
pub struct Loudness {
    sound: Consumer<f32>,
    shared: Arc<Shared>,
    strips: usize,
    submasters: usize,
    windows: Vec<LoudnessWindow>,
    /// Of the submasters whose sound is worked on: as it comes to the inserts,
    /// and behind them.
    spectra: Vec<Option<[Spectrum; 2]>>,
    /// The stream since the start or the last [`Loudness::begin_again`].
    programme: EbuR128,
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

/// Puts `sides` between each other, frame by frame of `width` samples, into
/// what the ring gave: up to its end, and on from its start. It holds whole
/// frames, so none is cut in two.
pub(crate) fn mesh<'a>(
    mut parts: [&mut [f32]; 2],
    width: usize,
    sides: impl Iterator<Item = &'a [f64]>,
) {
    let cut = parts[0].len() / width;
    for (place, side) in sides.enumerate() {
        let (early, late) = side.split_at(cut.min(side.len()));
        for (part, samples) in parts.iter_mut().zip([early, late]) {
            let slots = part.iter_mut().skip(place).step_by(width);
            for (slot, sample) in slots.zip(samples) {
                *slot = *sample as f32;
            }
        }
    }
}

fn real(value: Result<f64, ebur128::Error>) -> Option<f64> {
    value.ok().filter(|v| v.is_finite())
}

fn loud(window: &LoudnessWindow) -> Loud {
    Loud {
        momentary: window.momentary(),
        short_term: window.short_term(),
        voice: window.voice(),
        words: window.words(),
    }
}

impl Loudness {
    /// `submasters` says of each whether it has inserts.
    pub(crate) fn new(
        rate: u32,
        strips: usize,
        submasters: &[bool],
        sound: Consumer<f32>,
        shared: Arc<Shared>,
    ) -> Result<Self, ebur128::Error> {
        let sounds = measured(strips, submasters.len());
        let spectra = submasters.iter().map(|has_inserts| {
            // Nothing is shown at a rate that no spectrum is made for.
            let spectrum = || Spectrum::new(rate).ok();
            has_inserts.then(|| Some([spectrum()?, spectrum()?]))?
        });
        let whole = Mode::I | Mode::TRUE_PEAK | Mode::HISTOGRAM;
        Ok(Self {
            sound,
            shared,
            strips,
            submasters: submasters.len(),
            windows: (0..sounds).map(|_| LoudnessWindow::new(rate)).collect(),
            spectra: spectra.collect(),
            programme: EbuR128::new(2, rate, whole)?,
            left: Vec::with_capacity(CHUNK),
            right: Vec::with_capacity(CHUNK),
        })
    }

    /// Measures the sound that came since the last call. What comes while this
    /// measures waits for the next one: a computer too slow for all of it would
    /// never be done.
    ///
    /// # Errors
    ///
    /// Fails when the library that measures refuses the sound.
    pub fn update(&mut self) -> Result<Loudnesses, ebur128::Error> {
        let width = self.windows.len() * 2;
        let mut there = self.sound.slots() / width;
        while there > 0 {
            let frames = there.min(CHUNK);
            let Ok(chunk) = self.sound.read_chunk(frames * width) else {
                break;
            };
            there -= frames;
            let (first, second) = chunk.as_slices();
            for (place, window) in self.windows.iter_mut().enumerate() {
                for (side, into) in [&mut self.left, &mut self.right].into_iter().enumerate() {
                    into.clear();
                    // The ring holds whole frames, so none is cut in two.
                    for part in [first, second] {
                        into.extend(part.iter().skip(place * 2 + side).step_by(width));
                    }
                }
                window.feed(&self.left, &self.right);
                // The submasters behind their inserts come after the strips, and
                // both once more as they come to them.
                let behind = place.checked_sub(self.strips);
                let before = place.checked_sub(2 * self.strips + self.submasters);
                for (side, of) in [before, behind].into_iter().enumerate() {
                    let spectra = of.and_then(|of| self.spectra.get_mut(of)?.as_mut());
                    if let Some(spectrum) = spectra.and_then(|spectra| spectra.get_mut(side)) {
                        spectrum.feed(&self.left, &self.right);
                    }
                }
            }
            // The stream is the last one, so its sound still stands there.
            self.programme
                .add_frames_planar_f32(&[&self.left, &self.right])?;
            chunk.commit_all();
        }
        let mut now: Vec<Loud> = self.windows.iter().map(loud).collect();
        let stream = now.pop().unwrap_or_default();
        let mut strip_inputs = now.split_off(self.strips + self.submasters);
        let submaster_inputs = strip_inputs.split_off(self.strips);
        let submasters = now.split_off(self.strips);
        let peaks = [0, 1].map(|side| self.programme.true_peak(side).unwrap_or(0.0));
        Ok(Loudnesses {
            strips: now,
            submasters,
            strip_inputs,
            submaster_inputs,
            stream: StreamLoud {
                now: stream,
                integrated: real(self.programme.loudness_global()),
                true_peak: real(Ok(20.0 * peaks[0].max(peaks[1]).log10())),
            },
        })
    }

    /// How strong the sound of each submaster with inserts is by frequency, in
    /// dB: as it comes to them, and behind them.
    pub fn spectra(&self) -> impl Iterator<Item = (usize, [&[f64; BANDS]; 2])> {
        let spectra = self.spectra.iter().enumerate();
        spectra.filter_map(|(of, spectra)| {
            let [before, behind] = spectra.as_ref()?;
            Some((of, [before.bands(), behind.bands()]))
        })
    }

    /// Starts the integrated loudness and the true peak of the stream anew.
    pub fn begin_again(&mut self) {
        self.programme.reset();
    }

    /// Frames that were not measured because this side was behind.
    #[must_use]
    pub fn missed(&self) -> u64 {
        self.shared
            .unmeasured
            .load(std::sync::atomic::Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_a_second_of_every_sound_fits_and_all_of_it_is_taken() {
        let sounds = measured(2, 1);
        let (mut sound, taken) = ring(48_000, sounds);
        assert_eq!(sound.slots(), 24_000 * 7 * 2);
        let shared = Arc::new(Shared::default());
        let mut loudness = Loudness::new(48_000, 2, &[false], taken, shared).unwrap();
        for _ in 0..3 * sounds * 2 {
            sound.push(0.0).unwrap();
        }
        let read = loudness.update().unwrap();
        assert_eq!((read.strips.len(), read.submasters.len()), (2, 1));
        assert_eq!(
            (read.strip_inputs.len(), read.submaster_inputs.len()),
            (2, 1)
        );
        assert_eq!(sound.slots(), 24_000 * 7 * 2, "even three frames are taken");
    }

    /// The page draws it by this.
    #[test]
    fn the_bands_lie_where_the_page_looks_for_them() {
        for band in [0, 30, 36, BANDS - 1] {
            let octaves = (band as f64 - sx_proto::BAND_1_KHZ) / sx_proto::BANDS_AN_OCTAVE;
            let middle = 1_000.0 * octaves.exp2();
            assert!((astack_spectrum::middle(band) / middle - 1.0).abs() < 1e-9);
        }
    }

    #[test]
    fn a_submaster_with_inserts_has_a_spectrum_before_them_and_behind() {
        const RATE: u32 = 48_000;
        let (mut sound, taken) = ring(RATE, measured(1, 2));
        let shared = Arc::new(Shared::default());
        let mut loudness = Loudness::new(RATE, 1, &[false, true], taken, shared).unwrap();
        // A strip and two submasters, once behind their inserts and once before
        // them, and the stream: each has a tone of its own.
        let tones: [f64; 7] = [125.0, 250.0, 500.0, 1_000.0, 2_000.0, 4_000.0, 8_000.0];
        for frame in 0..RATE {
            for tone in tones {
                let turn = f64::from(frame) / f64::from(RATE) * tone;
                let level = (turn * std::f64::consts::TAU).sin() as f32;
                sound.push(level).unwrap();
                sound.push(level).unwrap();
            }
            if frame % 1_000 == 0 {
                loudness.update().unwrap();
            }
        }
        loudness.update().unwrap();
        let spectra: Vec<_> = loudness.spectra().collect();
        assert_eq!(spectra.len(), 1);
        let (of, sides) = spectra[0];
        assert_eq!(of, 1);
        let loudest = sides.map(|bands| {
            let bands = bands.iter().enumerate();
            bands.max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0
        });
        // 4 kHz comes to them, and 500 Hz leaves them.
        assert_eq!(loudest, [42, 24]);
    }

    #[test]
    fn sounds_go_into_the_ring_over_its_end() {
        let sides: Vec<Vec<f64>> = (0..4_u32)
            .map(|side| (0..5).map(|frame| f64::from(10 * frame + side)).collect())
            .collect();
        for early in 0..=5 {
            let mut room = [-1.0; 20];
            let (first, second) = room.split_at_mut(4 * early);
            mesh([first, second], 4, sides.iter().map(Vec::as_slice));
            let wanted: Vec<f32> = (0..5_u8)
                .flat_map(|frame| (0..4).map(move |side| f32::from(10 * frame + side)))
                .collect();
            assert_eq!(room[..], wanted, "{early} frames before the end");
        }
    }

    /// A computer too slow for all the sound must still get its answer.
    #[test]
    fn it_measures_what_is_there_and_not_what_comes_meanwhile() {
        let (mut sound, taken) = ring(48_000, measured(2, 1));
        let whole = sound.slots();
        let shared = Arc::new(Shared::default());
        let mut loudness = Loudness::new(48_000, 2, &[false], taken, shared).unwrap();
        let mut came = 0;
        let mut fill = |sound: &mut rtrb::Producer<f32>| {
            while sound.push(0.0).is_ok() {
                came += 1;
            }
            came
        };
        fill(&mut sound);
        // The ring is given up after the one call, which ends the sound below.
        let measuring = std::thread::spawn(move || loudness.update().map(drop));
        let started = std::time::Instant::now();
        while !sound.is_abandoned() {
            assert!(started.elapsed().as_secs() < 10, "it never ends");
            fill(&mut sound);
        }
        measuring.join().unwrap().unwrap();
        // The ring is full again, and one ring of sound was taken out of it.
        assert_eq!(fill(&mut sound) - whole, whole);
    }
}
