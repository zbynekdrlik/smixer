//! Plays a recording back: a device sends the recorded channels, in step and to
//! the sample as they were received (#9). Two mixers that receive them hear the
//! same at the same moment.
//!
//! It is [`crate::record`] the other way round: a thread reads the files ahead,
//! and a ring hands the sound over to the sound thread, which never waits.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::thread::JoinHandle;
use std::time::Duration;

use rtrb::{Consumer, Producer, RingBuffer};

use crate::compare::{Channel as Mono, CompareError};
use crate::device::{Device, StartError, Status, start};
use crate::record::{ListError, MARGIN, Recording};
use crate::{Block, Process, Section};

/// The seconds of sound that are read ahead.
const AHEAD: usize = 2;
/// Read from each file at once, in parts of a second.
const PIECE: usize = 10;
/// How long the reader sleeps while the ring is full.
const NAP: Duration = Duration::from_millis(20);

#[derive(Debug, thiserror::Error)]
pub enum PlayError {
    #[error("the site file has channels to receive: a player only sends")]
    Receives,
    #[error(transparent)]
    List(#[from] ListError),
    #[error("the recording has {recorded} Hz, the site file says {section} Hz")]
    Rate { recorded: u32, section: u32 },
    #[error("there is no sound in {}", .0.display())]
    Empty(PathBuf),
    #[error(transparent)]
    File(#[from] CompareError),
    #[error(transparent)]
    Device(#[from] StartError),
    #[error("the thread that reads the files is gone")]
    Reader,
}

/// How far it is, in frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Played {
    /// Sent so far; with every new beginning it goes on counting. What the device
    /// itself missed ([`crate::device::Blocks::lost`]) is not in it and is sent
    /// afterwards.
    pub frames: u64,
    /// In the recording.
    pub of: u64,
    /// Sent as silence, because the files were not read in time.
    pub late: u64,
}

#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    /// The last frame is in the ring.
    all_read: AtomicBool,
    played: AtomicU64,
    late: AtomicU64,
}

/// A device that plays a recording. Dropped, it stops.
pub struct Player {
    device: Device,
    reader: Option<JoinHandle<Result<(), PlayError>>>,
    shared: Arc<Shared>,
    of: u64,
}

impl Player {
    /// Sends the recording in `folder` on the transmit channels of `section`:
    /// each takes the recorded channel with its label. `again`: from the
    /// beginning again, until it is stopped.
    ///
    /// # Errors
    ///
    /// Fails for a channel that was not recorded, for another rate and for a
    /// section that receives.
    pub fn start(section: &Section, folder: &Path, again: bool) -> Result<Self, PlayError> {
        let files = Files::open(section, folder)?;
        let shared = Arc::new(Shared::default());
        let (deck, ring) = ring(section.transmit.len(), section.rate, &shared);
        let of = files.frames;
        let reading = Arc::clone(&shared);
        let reader = std::thread::Builder::new()
            .name("sx-play-reader".into())
            .spawn(move || files.read_into(ring, again, &reading))
            .map_err(|_| PlayError::Reader)?;
        let device =
            start(&unhurried(section), deck).inspect_err(|_| shared.stop.store(true, Relaxed))?;
        Ok(Self {
            device,
            reader: Some(reader),
            shared,
            of,
        })
    }

    pub fn status(&self) -> (Status, Played) {
        let played = Played {
            frames: self.shared.played.load(Relaxed),
            of: self.of,
            late: self.shared.late.load(Relaxed),
        };
        (self.device.status(), played)
    }

    /// It has played all of it, or cannot go on: [`Player::stop`] tells.
    pub fn ended(&self) -> bool {
        self.shared.played.load(Relaxed) >= self.of && self.shared.all_read.load(Relaxed)
            || self.reader.as_ref().is_none_or(JoinHandle::is_finished)
                && !self.shared.all_read.load(Relaxed)
    }

    /// # Errors
    ///
    /// Fails when a file could not be read.
    pub fn stop(mut self) -> Result<(), PlayError> {
        self.shared.stop.store(true, Relaxed);
        let reader = self.reader.take().ok_or(PlayError::Reader)?;
        reader.join().unwrap_or(Err(PlayError::Reader))
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shared.stop.store(true, Relaxed);
    }
}

/// The files of the channels, in the order in which they are sent.
struct Files {
    files: Vec<Mono>,
    frames: u64,
    rate: u32,
}

/// The section with as much time in hand as a recorder has, unless it says
/// otherwise: what comes from a file is no later for it, and on a computer that
/// does much else 6 ms were too few, sixty times in nine minutes.
fn unhurried(section: &Section) -> Section {
    let mut section = section.clone();
    let margin = &mut section.latency.margin_ns;
    margin.get_or_insert(MARGIN * 1_000_000_000 / u64::from(section.rate.max(1)));
    section
}

impl Files {
    fn open(section: &Section, folder: &Path) -> Result<Self, PlayError> {
        if !section.receive.is_empty() {
            return Err(PlayError::Receives);
        }
        let list = Recording::read(folder)?;
        if list.rate != section.rate {
            return Err(PlayError::Rate {
                recorded: list.rate,
                section: section.rate,
            });
        }
        if list.frames == 0 {
            return Err(PlayError::Empty(folder.to_path_buf()));
        }
        let files = section.transmit.iter().map(|channel| {
            let channel = list.labelled(&channel.label)?;
            Ok(Mono::open(&folder.join(&channel.file))?)
        });
        Ok(Self {
            files: files.collect::<Result<_, PlayError>>()?,
            frames: list.frames,
            rate: list.rate,
        })
    }

    /// Reads until the end, or until it is stopped.
    fn read_into(
        mut self,
        mut ring: Producer<f32>,
        again: bool,
        shared: &Shared,
    ) -> Result<(), PlayError> {
        let piece = self.rate as usize / PIECE;
        let mut at = 0;
        let mut line = Vec::with_capacity(piece * self.files.len());
        loop {
            let left = usize::try_from(self.frames - at).unwrap_or(usize::MAX);
            let frames = piece.min(left);
            let mut channels = Vec::with_capacity(self.files.len());
            for file in &mut self.files {
                // The files of a recorder that was killed may end apart.
                let there = file.frames.saturating_sub(at).min(frames as u64);
                let mut sound = file.read(at, there as usize)?;
                sound.resize(frames, 0.0);
                channels.push(sound);
            }
            line.clear();
            for frame in 0..frames {
                // 24 bits are whole numbers here too.
                line.extend(channels.iter().map(|sound| sound[frame] as f32));
            }
            while ring.push_entire_slice(&line).is_err() {
                if shared.stop.load(Relaxed) {
                    return Ok(());
                }
                std::thread::sleep(NAP);
            }
            at += frames as u64;
            if at == self.frames {
                if !again {
                    shared.all_read.store(true, Relaxed);
                    return Ok(());
                }
                at = 0;
            }
        }
    }
}

/// The ring between them, for `channels` in turn.
fn ring(channels: usize, rate: u32, shared: &Arc<Shared>) -> (Deck, Producer<f32>) {
    let (producer, sound) = RingBuffer::new(AHEAD * rate as usize * channels);
    let deck = Deck {
        sound,
        channels,
        shared: Arc::clone(shared),
    };
    (deck, producer)
}

/// The sound thread's end.
struct Deck {
    sound: Consumer<f32>,
    channels: usize,
    shared: Arc<Shared>,
}

impl Process for Deck {
    fn process(&mut self, block: &mut Block<'_>) {
        block.zero_outputs();
        if block.start().is_none() {
            // Without the network's clock nobody gets it.
            return;
        }
        let all_read = self.shared.all_read.load(Relaxed);
        let there = self.sound.slots() / self.channels;
        let frames = block.frames().min(there);
        let Ok(chunk) = self.sound.read_chunk(frames * self.channels) else {
            return;
        };
        let (first, second) = chunk.as_slices();
        let sound = first.iter().chain(second);
        for (nth, sample) in sound.enumerate() {
            block.output(nth % self.channels)[nth / self.channels] = f64::from(*sample);
        }
        chunk.commit_all();
        let played = self.shared.played.fetch_add(frames as u64, Relaxed) + frames as u64;
        // Before the first frame it is not late yet.
        if !all_read && played > 0 {
            let late = block.frames() - frames;
            self.shared.late.fetch_add(late as u64, Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 1_000;

    fn section(more: &str) -> Section {
        let text = format!(
            "[dante]\nname = \"player-a\"\nstate = \"s\"\naddress = \"192.0.2.1\"\nrate = 48000\n{more}"
        );
        let mut section = Section::parse(&text, Path::new("")).unwrap();
        section.rate = RATE;
        section
    }

    fn sends(labels: &[&str]) -> Section {
        let one = |label: &&str| format!("[[dante.transmit]]\nlabel = \"{label}\"\n");
        section(&labels.iter().map(one).collect::<String>())
    }

    /// What frame `n` of a channel is, in 24 bits.
    fn sample(channel: i32, n: u64) -> i32 {
        n as i32 * 1_000 + channel
    }

    /// A recording of A and B, B a little shorter.
    fn recording(frames: u64) -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: RATE,
            bits_per_sample: 24,
            sample_format: hound::SampleFormat::Int,
        };
        for (channel, file, frames) in [(1, "a.wav", frames), (2, "b.wav", frames - 3)] {
            let mut wav = hound::WavWriter::create(folder.path().join(file), spec).unwrap();
            for n in 0..frames {
                wav.write_sample(sample(channel, n)).unwrap();
            }
            wav.finalize().unwrap();
        }
        let list = serde_json::json!({
            "program": "sx-record", "device": "d", "begun": "now", "rate": RATE,
            "frames": frames, "stretches": [], "holes": [], "holes_left_out": 0, "ended": "stopped",
            "channels": [
                { "label": "A", "source": null, "file": "a.wav", "lost": 0 },
                { "label": "B", "source": null, "file": "b.wav", "lost": 0 },
            ],
        });
        std::fs::write(folder.path().join("recording.json"), list.to_string()).unwrap();
        folder
    }

    /// A block of `frames` for B and A, in 24 bits.
    fn play(deck: &mut Deck, frames: usize) -> [Vec<i32>; 2] {
        let mut out = vec![9.0; 2 * frames];
        let mut block = Block::new(frames, &[], &mut out).at(0);
        assert_no_alloc::assert_no_alloc(|| deck.process(&mut block));
        let bits = |x: &f64| (x * 8_388_608.0) as i32;
        let (b, a) = out.split_at(frames);
        [b.iter().map(bits).collect(), a.iter().map(bits).collect()]
    }

    #[test]
    fn a_recording_comes_out_to_the_sample_and_in_step() {
        let folder = recording(250);
        let files = Files::open(&sends(&["B", "A"]), folder.path()).unwrap();
        let shared = Arc::new(Shared::default());
        let (mut deck, ring) = ring(2, RATE, &shared);
        // Nothing is there yet, and nothing is late.
        assert_eq!(play(&mut deck, 5), [[0; 5], [0; 5]]);
        files.read_into(ring, false, &shared).unwrap();
        assert!(shared.all_read.load(Relaxed));
        // Without a clock it waits, and is silent.
        let mut out = [9.0; 10];
        deck.process(&mut Block::new(5, &[], &mut out));
        assert_eq!((out, shared.played.load(Relaxed)), ([0.0; 10], 0));
        let mut at = 0;
        for frames in [7, 128, 100] {
            let [b, a] = play(&mut deck, frames);
            let is = |channel| (at..at + frames as u64).map(move |n| sample(channel, n));
            assert!(a.into_iter().eq(is(1)) && b.into_iter().eq(is(2)), "{at}");
            at += frames as u64;
        }
        // B ends three frames before the recording does, and after it is silence.
        let [b, a] = play(&mut deck, 20);
        let end = |channel, ends| {
            let sound = (235..ends).map(move |n| sample(channel, n));
            sound.chain(std::iter::repeat(0)).take(20)
        };
        assert!(a.into_iter().eq(end(1, 250)) && b.into_iter().eq(end(2, 247)));
        let counts = [&shared.played, &shared.late].map(|count| count.load(Relaxed));
        assert_eq!(counts, [250, 0]);
    }

    #[test]
    fn it_begins_again_until_it_is_stopped_and_tells_what_is_late() {
        let folder = recording(90);
        let files = Files::open(&sends(&["B", "A"]), folder.path()).unwrap();
        let shared = Arc::new(Shared::default());
        let (mut deck, ring) = ring(2, RATE, &shared);
        let reading = Arc::clone(&shared);
        let reader = std::thread::spawn(move || files.read_into(ring, true, &reading));
        // Two seconds fit in, in whole pieces: 22 times all of it.
        while deck.sound.slots() < 2 * 1_980 {
            assert!(!reader.is_finished());
            std::thread::yield_now();
        }
        let [_, a] = play(&mut deck, 200);
        assert!(a.into_iter().eq((0..200).map(|n| sample(1, n % 90))));
        shared.stop.store(true, Relaxed);
        reader.join().unwrap().unwrap();
        assert!(!shared.all_read.load(Relaxed));
        let left = deck.sound.slots() / 2;
        play(&mut deck, left);
        assert_eq!(shared.late.load(Relaxed), 0);
        play(&mut deck, 11);
        let counts = [&shared.played, &shared.late].map(|count| count.load(Relaxed));
        assert_eq!(counts, [200 + left as u64, 11]);
    }

    #[test]
    fn a_recording_longer_than_what_is_read_ahead_comes_out_whole() {
        let folder = recording(2_500);
        let files = Files::open(&sends(&["B", "A"]), folder.path()).unwrap();
        let shared = Arc::new(Shared::default());
        let (mut deck, ring) = ring(2, RATE, &shared);
        let reading = Arc::clone(&shared);
        let reader = std::thread::spawn(move || files.read_into(ring, false, &reading));
        for at in (0..2_500).step_by(500) {
            while deck.sound.slots() < 2 * 500 {
                std::thread::yield_now();
            }
            let [_, a] = play(&mut deck, 500);
            assert!(a.into_iter().eq((at..at + 500).map(|n| sample(1, n))));
        }
        reader.join().unwrap().unwrap();
        assert_eq!(shared.late.load(Relaxed), 0);
    }

    #[test]
    fn the_player_has_forty_milliseconds_in_hand_unless_told_otherwise() {
        let mut asked = sends(&["A"]);
        asked.rate = 96_000;
        assert_eq!(unhurried(&asked).latency.margin_ns, Some(40_000_000));
        asked.latency.margin_ns = Some(9_000_000);
        assert_eq!(unhurried(&asked).latency.margin_ns, Some(9_000_000));
    }

    #[test]
    fn what_cannot_be_played_is_refused() {
        let folder = recording(90);
        let refused = |section: &Section| match Files::open(section, folder.path()) {
            Ok(_) => panic!("it can be played"),
            Err(error) => error.to_string(),
        };
        for other in ["C", "1"] {
            let said = refused(&sends(&["A", other]));
            assert!(said.contains(&format!("no channel `{other}`")), "{said}");
        }
        let receives = "[[dante.receive]]\nlabel = \"In\"\n[[dante.transmit]]\nlabel = \"A\"\n";
        assert!(refused(&section(receives)).contains("only sends"));
        let mut other = sends(&["A"]);
        other.rate = 96_000;
        assert!(refused(&other).contains("1000 Hz"));
        let file = folder.path().join("recording.json");
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, text.replace("\"frames\":90", "\"frames\":0")).unwrap();
        assert!(refused(&sends(&["A"])).contains("no sound"));
    }
}
