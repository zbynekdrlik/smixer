//! The recorder: a device that only receives, and writes every channel into a
//! file of its own, all on one time line.
//!
//! A recording is a folder with a mono 24-bit WAV per channel and
//! `recording.json` ([`Recording`]). Every frame is placed by the media time
//! its sender stamped it with, so a frame number means the same moment in all
//! files, whatever way the sound came. What is missing is silence of the same
//! length and is listed.
//!
//! The sound thread ([`tap`]) hands the blocks to a writer thread. Every two
//! seconds that brings the files' headers and the list up to date, so that a
//! killed recorder leaves files that can be read, and looks at the disk.

mod list;
pub(crate) mod tap;
mod timeline;
mod track;

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub use list::{Channel, End, Hole, LIST, ListError, Recording};
pub use timeline::{LONGEST_HOLE, Stretch};
pub use track::Why;

use crate::device::{Device, StartError, Status, start_with};
use crate::site::{Section, Source};
use tap::{Head, Taps, ring};
use timeline::{Follows, TimeLine};
use track::{FRAME_BYTES, LONGEST, Track};

/// The device latency of a recorder, ns, unless its section sets another. A
/// recording does not mind being late, and up to 42 ms (this less dlink's
/// hand-off lead) every source is read at one point, however slow it is.
const BUFFER_NS: u64 = 59_000_000;

/// How late the sound thread may come before blocks are lost, in frames: 40 ms
/// at 96 kHz. dstack takes up to 4096.
pub(crate) const MARGIN: u64 = 3840;

/// How often the headers, the list and the disk are looked after.
const CARE: Duration = Duration::from_secs(2);

/// How long the writer sleeps between two looks at the ring.
const NAP: Duration = Duration::from_millis(10);

/// The seconds of sound that must fit on the disk beside what is to stay free.
/// While it runs, the disk is looked at far more often than that.
const ROOM: u64 = 10;

/// What is to be recorded where.
#[derive(Debug, Clone)]
pub struct Plan {
    /// The recording's folder; it must not exist yet.
    pub folder: PathBuf,
    /// The frames after which it ends by itself.
    pub frames: Option<u64>,
    /// The bytes that stay free on the disk.
    pub keep_free: u64,
}

/// Why nothing can be recorded, or not on.
#[derive(Debug, thiserror::Error)]
pub enum RecordError {
    #[error(
        "a recorder only receives, and this [dante] section has transmit channels: give the recorder a site file of its own"
    )]
    Transmits,
    #[error("a WAV file holds {} at this rate, not more", .0)]
    TooLong(String),
    #[error("{}: {source}", .path.display())]
    File { path: PathBuf, source: io::Error },
    #[error("not enough room on the disk: {} MB are free, the recording needs {} MB", .free / 1_000_000, .needed / 1_000_000)]
    Disk { free: u64, needed: u64 },
    #[error("{}: {source}", .path.display())]
    Wav { path: PathBuf, source: hound::Error },
    #[error(transparent)]
    Device(#[from] StartError),
    #[error("the writer thread is gone")]
    Writer,
}

/// The free bytes of the disk the recording goes to.
type Free = Box<dyn FnMut() -> io::Result<u64> + Send>;

/// A running recording. Dropped, it stops, and its files are whole.
pub struct Recorder {
    device: Device,
    /// `None` once it has been waited for.
    writer: Option<JoinHandle<Result<Recording, RecordError>>>,
    shared: Arc<Shared>,
}

/// Between the control side and the writer.
#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    progress: Mutex<Progress>,
    /// What the channels are subscribed to: Dante Controller may differ from
    /// the site file.
    sources: Mutex<Vec<Option<Source>>>,
}

/// How far the files are, as of the last look at them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Progress {
    pub frames: u64,
    /// Per channel, the frames missing so far.
    pub lost: Vec<u64>,
    pub free_bytes: Option<u64>,
}

fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Recorder {
    /// Makes the folder and its files and starts the device of `section`. The
    /// recording's first frame is the first block with a media time, whether
    /// or not its sources come in yet.
    pub fn start(section: &Section, plan: &Plan) -> Result<Recorder, RecordError> {
        if !section.transmit.is_empty() {
            return Err(RecordError::Transmits);
        }
        let mut section = section.clone();
        section.latency.buffer_ns.get_or_insert(BUFFER_NS);
        section
            .latency
            .margin_ns
            .get_or_insert(MARGIN * 1_000_000_000 / u64::from(section.rate.max(1)));
        let shared = Arc::new(Shared::default());
        // The device takes the ring's one end, the writer the other.
        let mut taps = None;
        let frames = usize::try_from(dlink::BLOCK).unwrap_or(usize::MAX);
        let writer = Writer::create(&section, plan, Arc::clone(&shared), free_at(&plan.folder))?;
        let device = start_with(&section, |arrivals| {
            let (tap, other) = ring(section.receive.len(), section.rate, frames, arrivals);
            taps = Some(other);
            tap
        })
        .inspect_err(|_| {
            // Made just now, and nothing was recorded.
            let _ = std::fs::remove_dir_all(&plan.folder);
        })?;
        let taps = taps.ok_or(RecordError::Writer)?;
        let writer = std::thread::Builder::new()
            .name("sx-record-writer".to_string())
            .spawn(move || writer.run(taps))
            .map_err(|_| RecordError::Writer)?;
        Ok(Recorder {
            device,
            writer: Some(writer),
            shared,
        })
    }

    /// The device and its channels, and how far the files are.
    pub fn status(&self) -> (Status, Progress) {
        let status = self.device.status();
        *lock(&self.shared.sources) = (status.receive.iter())
            .map(|channel| channel.source.clone())
            .collect();
        (status, lock(&self.shared.progress).clone())
    }

    /// It has ended by itself: [`Recorder::stop`] tells why.
    pub fn ended(&self) -> bool {
        self.writer.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Ends the recording: what was received is written and every file closed.
    pub fn stop(mut self) -> Result<Recording, RecordError> {
        self.end()
    }

    fn end(&mut self) -> Result<Recording, RecordError> {
        self.shared.stop.store(true, Ordering::Release);
        let writer = self.writer.take().ok_or(RecordError::Writer)?;
        writer.join().unwrap_or(Err(RecordError::Writer))
    }
}

impl Drop for Recorder {
    /// The device stops with it.
    fn drop(&mut self) {
        if self.writer.is_some()
            && let Err(error) = self.end()
        {
            tracing::error!(%error, "the recording did not end as it should");
        }
    }
}

fn free_at(folder: &Path) -> Free {
    let folder = folder.to_path_buf();
    Box::new(move || fs4::available_space(&folder))
}

/// The thread that writes the files.
struct Writer {
    folder: PathBuf,
    list: Recording,
    tracks: Vec<Track>,
    line: TimeLine,
    /// The frame at which the recording ends by itself, and what that is.
    limit: (u64, End),
    free: Free,
    /// Below this many free bytes it ends.
    least_free: u64,
    shared: Arc<Shared>,
}

impl Writer {
    fn create(
        section: &Section,
        plan: &Plan,
        shared: Arc<Shared>,
        mut free: Free,
    ) -> Result<Writer, RecordError> {
        let limit = match plan.frames {
            Some(frames) if frames > LONGEST => {
                let hours = Duration::from_secs(LONGEST / u64::from(section.rate));
                return Err(RecordError::TooLong(clock_time(hours)));
            }
            Some(frames) => (frames, End::Length),
            None => (LONGEST, End::Full),
        };
        let file = |path: &Path| {
            let path = path.to_path_buf();
            move |source| RecordError::File { path, source }
        };
        if let Some(parent) = plan.folder.parent() {
            std::fs::create_dir_all(parent).map_err(file(parent))?;
        }
        std::fs::create_dir(&plan.folder).map_err(file(&plan.folder))?;
        let frame = FRAME_BYTES * section.receive.len() as u64;
        let least_free = (plan.keep_free).saturating_add(frame * u64::from(section.rate) * ROOM);
        let needed = least_free.saturating_add(frame * plan.frames.unwrap_or(0));
        let there = free().map_err(file(&plan.folder))?;
        if there < needed {
            // Nothing is in it yet.
            let _ = std::fs::remove_dir(&plan.folder);
            return Err(RecordError::Disk {
                free: there,
                needed,
            });
        }
        let channels: Vec<Channel> = (1..)
            .zip(&section.receive)
            .map(|(number, channel)| Channel {
                label: channel.label.clone(),
                source: channel.source.clone(),
                file: list::file_name(number, &channel.label),
                lost: 0,
            })
            .collect();
        let tracks = channels
            .iter()
            .map(|channel| {
                let path = plan.folder.join(&channel.file);
                Track::create(&path, section.rate)
                    .map_err(|source| RecordError::Wav { path, source })
            })
            .collect::<Result<_, _>>()?;
        let writer = Writer {
            folder: plan.folder.clone(),
            list: Recording {
                program: concat!("sx-record ", env!("CARGO_PKG_VERSION")).to_string(),
                device: section.name.clone(),
                begun: chrono::Local::now().to_rfc3339(),
                rate: section.rate,
                frames: 0,
                stretches: Vec::new(),
                channels,
                holes: Vec::new(),
                holes_left_out: 0,
                ended: None,
            },
            tracks,
            line: TimeLine::new(section.rate),
            limit,
            free,
            least_free,
            shared,
        };
        writer
            .list
            .write(&writer.folder)
            .map_err(file(&writer.folder.join(LIST)))?;
        Ok(writer)
    }

    fn run(mut self, mut taps: Taps) -> Result<Recording, RecordError> {
        let written = self.write(&mut taps);
        // Whatever happened, every file is closed as well as it can be.
        let mut closed = self.level();
        self.note();
        for (track, channel) in (self.tracks.drain(..)).zip(&self.list.channels) {
            let one = track.finish().map_err(|source| RecordError::Wav {
                path: self.folder.join(&channel.file),
                source,
            });
            closed = closed.and(one);
        }
        let ended = written.and_then(|end| closed.map(|()| end));
        self.list.ended = Some(*ended.as_ref().unwrap_or(&End::Failed));
        let listed = self.finish_list();
        ended?;
        listed?;
        Ok(self.list)
    }

    /// Writes the list for good. Windows does not replace a file that somebody
    /// is just reading, so it is tried for a second.
    fn finish_list(&self) -> Result<(), RecordError> {
        for _ in 0..10 {
            match self.list.write(&self.folder) {
                Ok(()) => return Ok(()),
                Err(error) => tracing::warn!(%error, "{LIST} is not finished yet"),
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        (self.list.write(&self.folder)).map_err(|source| RecordError::File {
            path: self.folder.join(LIST),
            source,
        })
    }

    /// Writes what comes until it is to end.
    fn write(&mut self, taps: &mut Taps) -> Result<End, RecordError> {
        let mut cared = Instant::now();
        loop {
            // Read before the ring: what was received until the stop is written.
            let stop = self.shared.stop.load(Ordering::Acquire);
            for _ in 0..taps.waiting() {
                let Some(head) = taps.next() else { break };
                self.block(&head, taps)?;
            }
            if self
                .tracks
                .iter()
                .all(|track| track.written() >= self.limit.0)
            {
                return Ok(self.limit.1);
            }
            if stop {
                return Ok(End::Stopped);
            }
            if cared.elapsed() >= CARE {
                cared = Instant::now();
                if !self.care()? {
                    return Ok(End::Disk);
                }
            }
            std::thread::sleep(NAP);
        }
    }

    fn block(&mut self, head: &Head, taps: &mut Taps) -> Result<(), RecordError> {
        let longest = self.longest();
        let follows = self.line.take(head.start, head.frames as u64, longest);
        if follows == Follows::Anew {
            self.level()?;
        }
        let why = match follows {
            Follows::AfterHole if head.refused > 0 => Why::Ring,
            Follows::AfterHole if head.unclocked > 0 => Why::Clock,
            Follows::AfterHole => Why::Skipped,
            // Only one source's own way through the network got shorter.
            Follows::Directly | Follows::Anew => Why::Network,
        };
        let at = self.line.frame(head.start);
        for (track, channel) in self.tracks.iter_mut().zip(&self.list.channels) {
            let Some((part, samples)) = taps.part(head) else {
                return Err(RecordError::Writer);
            };
            track
                .put(
                    at.saturating_sub_unsigned(part.later),
                    samples,
                    part.missing,
                    why,
                    self.limit.0,
                )
                .map_err(|source| RecordError::Wav {
                    path: self.folder.join(&channel.file),
                    source,
                })?;
        }
        Ok(())
    }

    fn longest(&self) -> u64 {
        self.tracks.iter().map(Track::written).max().unwrap_or(0)
    }

    /// Makes all files as long as the longest: a source that comes later than
    /// the others is behind them.
    fn level(&mut self) -> Result<(), RecordError> {
        let longest = self.longest();
        for (track, channel) in self.tracks.iter_mut().zip(&self.list.channels) {
            track
                .silence(longest - track.written(), Why::End)
                .map_err(|source| RecordError::Wav {
                    path: self.folder.join(&channel.file),
                    source,
                })?;
        }
        Ok(())
    }

    /// Brings the headers, the list and the progress up to date; `false` when
    /// the disk is as full as it may get.
    fn care(&mut self) -> Result<bool, RecordError> {
        for (track, channel) in self.tracks.iter_mut().zip(&self.list.channels) {
            track.flush().map_err(|source| RecordError::Wav {
                path: self.folder.join(&channel.file),
                source,
            })?;
        }
        self.note();
        // A reader that holds the list open for a moment, or a disk that does
        // not tell its room once, does not end a recording.
        if let Err(error) = self.list.write(&self.folder) {
            tracing::warn!(%error, "{LIST} could not be brought up to date; it is tried again");
        }
        let free = (self.free)()
            .inspect_err(|error| tracing::warn!(%error, "the disk does not tell its free room"))
            .ok();
        *lock(&self.shared.progress) = Progress {
            frames: self.list.frames,
            lost: self.list.channels.iter().map(|c| c.lost).collect(),
            free_bytes: free,
        };
        Ok(free.is_none_or(|free| free >= self.least_free))
    }

    fn note(&mut self) {
        self.list.update(&self.tracks, self.line.stretches());
        let sources = lock(&self.shared.sources);
        for (channel, source) in self.list.channels.iter_mut().zip(sources.iter()) {
            channel.source.clone_from(source);
        }
    }
}

/// `time` as hours, minutes and seconds.
pub fn clock_time(time: Duration) -> String {
    let seconds = time.as_secs();
    format!(
        "{}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// The time of the frame `frame` with its thousandths of a second.
pub fn clock_moment(frame: u64, rate: u32) -> String {
    let rate = u64::from(rate);
    let whole = clock_time(Duration::from_secs(frame / rate));
    format!("{whole}.{:03}", frame % rate * 1000 / rate)
}

#[cfg(test)]
mod tests;
