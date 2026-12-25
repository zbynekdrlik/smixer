//! One channel's file: a mono WAV of 24 bits, in which a missing part is
//! silence of its own length and is noted.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use hound::{SampleFormat, WavSpec, WavWriter};
use serde::{Deserialize, Serialize};

/// The bytes one frame takes in a file.
pub const FRAME_BYTES: u64 = 3;

/// The frames a WAV file can hold: its lengths are 32-bit numbers. 4 h 8 min
/// at 96 kHz.
pub const LONGEST: u64 = (u32::MAX as u64 - 1024) / FRAME_BYTES;

/// The holes noted per channel. A source that stutters through a whole service
/// has more; those are only counted.
const MOST_HOLES: usize = 1000;

/// Why a part of a channel is silence that did not come from its source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Why {
    /// The device skipped blocks: its sound thread came too late.
    Skipped,
    /// The recorder's own ring was full: the disk was too slow.
    Ring,
    /// The network's clock was away.
    Clock,
    /// Nothing came from the source, or not in time.
    Network,
    /// The channel is behind the others and ends with them.
    End,
}

impl Why {
    /// Whether the source may have been there: only the recorder does not know
    /// what it was.
    pub fn is_recorders(self) -> bool {
        match self {
            Why::Skipped | Why::Ring | Why::Clock | Why::End => true,
            Why::Network => false,
        }
    }
}

/// A stretch of one file with frames missing in it. Holes of one kind less than
/// a tenth of a second apart are noted as one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Gap {
    pub frame: u64,
    pub frames: u64,
    /// The frames missing between the first and the last.
    pub lost: u64,
    pub why: Why,
}

/// A channel's file while it is written.
pub struct Track {
    wav: WavWriter<BufWriter<File>>,
    /// Holes nearer than this are one.
    near: u64,
    written: u64,
    gaps: Vec<Gap>,
    lost: u64,
    left_out: u64,
}

impl Track {
    pub fn create(file: &Path, rate: u32) -> Result<Track, hound::Error> {
        let spec = WavSpec {
            channels: 1,
            sample_rate: rate,
            bits_per_sample: 24,
            sample_format: SampleFormat::Int,
        };
        Ok(Track {
            wav: WavWriter::create(file, spec)?,
            near: u64::from(rate) / 10,
            written: 0,
            gaps: Vec::new(),
            lost: 0,
            left_out: 0,
        })
    }

    /// Writes `samples` at the frame `at`, up to the frame `limit`. What is
    /// missing before it becomes silence, noted as `why`; what the file already
    /// has is left out. `missing` of the samples are silence because nothing
    /// came.
    pub fn put(
        &mut self,
        at: i64,
        samples: &[i32],
        missing: u64,
        why: Why,
        limit: u64,
    ) -> Result<(), hound::Error> {
        let before = at.saturating_sub_unsigned(self.written);
        if let Ok(hole) = u64::try_from(before) {
            self.silence(hole.min(limit.saturating_sub(self.written)), why)?;
        }
        let has = usize::try_from(before.saturating_neg()).unwrap_or(0);
        let room = usize::try_from(limit.saturating_sub(self.written)).unwrap_or(usize::MAX);
        let samples = samples.get(has..).unwrap_or_default();
        let samples = samples.get(..room).unwrap_or(samples);
        for &sample in samples {
            self.wav.write_sample(sample)?;
        }
        let frames = samples.len() as u64;
        self.note(Gap {
            frame: self.written,
            frames,
            lost: missing.min(frames),
            why: Why::Network,
        });
        self.written += frames;
        Ok(())
    }

    /// Writes `frames` of silence, noted as `why`.
    pub fn silence(&mut self, frames: u64, why: Why) -> Result<(), hound::Error> {
        for _ in 0..frames {
            self.wav.write_sample(0)?;
        }
        self.note(Gap {
            frame: self.written,
            frames,
            lost: frames,
            why,
        });
        self.written += frames;
        Ok(())
    }

    fn note(&mut self, gap: Gap) {
        if gap.lost == 0 {
            return;
        }
        self.lost += gap.lost;
        if let Some(last) = self.gaps.last_mut()
            && last.why == gap.why
            && gap.frame - (last.frame + last.frames) <= self.near
        {
            last.frames = gap.frame + gap.frames - last.frame;
            last.lost += gap.lost;
        } else if self.gaps.len() < MOST_HOLES {
            self.gaps.push(gap);
        } else {
            self.left_out += 1;
        }
    }

    /// Brings the file's header up to date: from here on it can be read even
    /// when the program is killed.
    pub fn flush(&mut self) -> Result<(), hound::Error> {
        self.wav.flush()
    }

    pub fn finish(self) -> Result<(), hound::Error> {
        self.wav.finalize()
    }

    pub fn written(&self) -> u64 {
        self.written
    }

    pub fn gaps(&self) -> &[Gap] {
        &self.gaps
    }

    /// The missing frames, noted or not.
    pub fn lost(&self) -> u64 {
        self.lost
    }

    /// The holes counted but not noted.
    pub fn left_out(&self) -> u64 {
        self.left_out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 1000;
    const FAR: u64 = u64::MAX;

    fn written(put: impl FnOnce(&mut Track)) -> (Vec<i32>, Vec<Gap>) {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a.wav");
        let mut track = Track::create(&file, RATE).unwrap();
        put(&mut track);
        let gaps = track.gaps().to_vec();
        let frames = track.written();
        track.finish().unwrap();
        let wav = hound::WavReader::open(&file).unwrap();
        assert_eq!(wav.spec().bits_per_sample, 24);
        let samples: Vec<i32> = wav.into_samples().map(Result::unwrap).collect();
        assert_eq!(samples.len() as u64, frames);
        (samples, gaps)
    }

    #[test]
    fn a_hole_is_silence_of_its_length_and_noted() {
        let (samples, gaps) = written(|track| {
            track.put(0, &[1, 2], 0, Why::Skipped, FAR).unwrap();
            track.put(5, &[3, -4], 0, Why::Skipped, FAR).unwrap();
        });
        assert_eq!(samples, [1, 2, 0, 0, 0, 3, -4]);
        assert_eq!(
            gaps,
            [Gap {
                frame: 2,
                frames: 3,
                lost: 3,
                why: Why::Skipped
            }]
        );
    }

    #[test]
    fn what_is_there_or_before_the_first_frame_is_left_out() {
        let (samples, gaps) = written(|track| {
            track.put(-3, &[1, 2], 0, Why::Network, FAR).unwrap();
            track.put(-1, &[3, 4, 5], 0, Why::Network, FAR).unwrap();
            track.put(1, &[6, 7, 8], 0, Why::Network, FAR).unwrap();
            track.put(0, &[9, 9], 0, Why::Network, FAR).unwrap();
        });
        assert_eq!(samples, [4, 5, 7, 8]);
        assert_eq!(gaps, []);
    }

    #[test]
    fn nothing_is_written_past_the_limit() {
        let (samples, gaps) = written(|track| {
            track.put(0, &[1, 2, 3], 0, Why::Skipped, 4).unwrap();
            track.put(3, &[4, 5], 0, Why::Skipped, 4).unwrap();
            track.put(9, &[6], 1, Why::Skipped, 4).unwrap();
        });
        assert_eq!(samples, [1, 2, 3, 4]);
        assert_eq!(gaps, []);
    }

    #[test]
    fn near_holes_of_one_kind_are_one_and_others_are_not() {
        let hole = |frame, frames, lost, why| Gap {
            frame,
            frames,
            lost,
            why,
        };
        let (_, gaps) = written(|track| {
            track.put(0, &[0; 10], 4, Why::Skipped, FAR).unwrap();
            track.put(10, &[1; 100], 0, Why::Skipped, FAR).unwrap();
            track.put(110, &[0; 10], 10, Why::Skipped, FAR).unwrap();
            track.put(130, &[1; 101], 0, Why::Ring, FAR).unwrap();
            track.put(231, &[0; 10], 1, Why::Ring, FAR).unwrap();
            track.put(241, &[1; 101], 0, Why::Ring, FAR).unwrap();
            track.put(342, &[0; 10], 2, Why::Ring, FAR).unwrap();
        });
        assert_eq!(
            gaps,
            [
                hole(0, 120, 14, Why::Network),
                hole(120, 10, 10, Why::Ring),
                hole(231, 10, 1, Why::Network),
                hole(342, 10, 2, Why::Network),
            ]
        );
    }

    #[test]
    fn holes_that_are_one_reach_from_the_first_to_the_last() {
        let (_, gaps) = written(|track| {
            track.put(0, &[1; 50], 0, Why::Skipped, FAR).unwrap();
            track.put(50, &[0; 10], 4, Why::Skipped, FAR).unwrap();
            track.put(60, &[1; 20], 0, Why::Skipped, FAR).unwrap();
            track.put(80, &[0; 10], 3, Why::Skipped, FAR).unwrap();
        });
        let one = Gap {
            frame: 50,
            frames: 40,
            lost: 7,
            why: Why::Network,
        };
        assert_eq!(gaps, [one]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_disk_full_at_the_end_is_told() {
        let mut track = Track::create(Path::new("/dev/full"), RATE).unwrap();
        track.put(0, &[1], 0, Why::Skipped, FAR).unwrap();
        assert!(track.finish().is_err());
    }

    #[test]
    fn the_lengths_in_the_longest_file_have_32_bits() {
        // With room for the header.
        u32::try_from(LONGEST * FRAME_BYTES + 1000).unwrap();
    }

    #[test]
    fn a_source_that_stutters_for_hours_does_not_grow_the_list() {
        let folder = tempfile::tempdir().unwrap();
        let mut track = Track::create(&folder.path().join("a.wav"), 1).unwrap();
        for n in 0..1500 {
            track.put(n * 4, &[1], 0, Why::Skipped, FAR).unwrap();
        }
        assert_eq!(track.gaps().len(), MOST_HOLES);
        assert_eq!(track.left_out(), 1499 - MOST_HOLES as u64);
        assert_eq!(track.lost(), 1499 * 3);
    }
}
