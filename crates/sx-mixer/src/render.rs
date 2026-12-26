//! The mixer run from a recording: what the stream would have been, computed
//! from the recorded sources without a network. The site, the settings and the
//! plug-ins are the ones of the live mixer, so the result can be laid beside a
//! recording of the stream, frame by frame.

use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex, PoisonError};

use astack_core::Insert;
use astack_core::sanitize::sanitize;
use astack_dynamics::TruePeakLimiter;
use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use sx_dante::record::{ListError, Recording};
use sx_dante::{Block, Process};
use sx_engine::{
    BuildError, InsertSite, PluginsSite, STREAM_OUTPUTS, Site, State, StreamLoud, Surroundings,
    build,
};
use sx_host::{HostError, QUANTUM, SteadyChain};
use sx_proto::{InsertId, Place};

use crate::hand;
use crate::keep::Saved;
use crate::moves::{Moves, MovesError};
use crate::seat::Seat;
use crate::site::SiteFile;

/// The block it computes in. The chains gather their own quanta, so another
/// one gives the same sound.
const BLOCK: usize = 1_024;
/// Full scale of the files, which have 24 bits.
const FULL: f64 = 8_388_608.0;

/// What is computed, and with what.
#[derive(Clone, Debug)]
pub struct Plan {
    /// The folder of a recording that has every channel the site has a source for.
    pub recording: PathBuf,
    /// The folder with what was set (`state.json`) and the changed settings of
    /// the plug-ins, as the engine keeps it.
    pub data: PathBuf,
    /// A file with what was moved during the recording: a change of a strip or a
    /// submaster (`sx_proto::Command`) a line, with its `second` in the files.
    /// All else stays as `data` has it.
    pub moves: Option<PathBuf>,
    /// The submasters whose last plug-in, their limiter, gives way to astack's.
    pub limiters: Vec<OwnLimiter>,
    /// The folder the stream is written into, a file for each side.
    pub out: PathBuf,
    /// The program itself: the plug-ins run in further processes of it.
    pub application: PathBuf,
}

/// astack's limiter in the place of a submaster's last plug-in, to be heard
/// beside it.
#[derive(Clone, Debug, PartialEq)]
pub struct OwnLimiter {
    /// The submaster's `id` in the site file.
    pub submaster: String,
    /// What the sound is raised by in front of it: that decides how much it limits.
    pub gain_db: f64,
    pub ceiling_db: f64,
}

impl FromStr for OwnLimiter {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let number = |text: &str| text.parse().ok().filter(|number: &f64| number.is_finite());
        let parts: Vec<_> = text.split(':').collect();
        if let [submaster, gain, ceiling] = parts[..]
            && let (Some(gain_db), Some(ceiling_db)) = (number(gain), number(ceiling))
        {
            return Ok(Self {
                submaster: submaster.to_owned(),
                gain_db,
                ceiling_db,
            });
        }
        Err("not <submaster>:<gain in dB>:<ceiling in dB>")
    }
}

/// Why there is no render.
#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    #[error(transparent)]
    List(#[from] ListError),
    #[error("{}: {source}", .path.display())]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{}: {source}", .path.display())]
    Settings {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("{}: {source}", .path.display())]
    Wav { path: PathBuf, source: hound::Error },
    #[error("{}: not one channel of 24 bits at {rate} Hz", .path.display())]
    Format { path: PathBuf, rate: u32 },
    #[error("the recording has {recorded} frames a second and the site {site}")]
    Rates { recorded: u32, site: u32 },
    #[error(transparent)]
    Build(#[from] BuildError),
    #[error(transparent)]
    Moves(#[from] MovesError),
    #[error("the plug-ins at {} ({}) from the frame {frame} on: {source}", .insert.at, .insert.nth)]
    Plugins {
        insert: InsertId,
        frame: u64,
        source: HostError,
    },
    #[error("the submaster \"{0}\" has no plug-ins, so none gives way to a limiter")]
    NoLimiter(String),
    #[error("loudness: {0}")]
    Loudness(#[from] ebur128::Error),
}

/// What came out.
#[derive(Clone, Debug, PartialEq)]
pub struct Rendered {
    pub frames: u64,
    pub files: Vec<PathBuf>,
    pub loudness: StreamLoud,
    /// The inputs that were silent: the recording does not have them, and the
    /// site knows nobody who sends them.
    pub silent: Vec<String>,
}

/// A chain the engine runs while it is asked from outside whether it is well.
struct Watched(Arc<Mutex<SteadyChain>>);

impl Watched {
    fn with<T>(&self, use_it: impl FnOnce(&mut SteadyChain) -> T) -> T {
        use_it(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Insert for Watched {
    fn latency(&self) -> usize {
        self.with(|chain| chain.latency())
    }

    fn process(&mut self, sound: [&mut [f64]; 2], key: [&[f64]; 2]) {
        self.with(|chain| chain.process(sound, key));
    }

    fn restart(&mut self) {
        self.with(|chain| chain.restart());
    }
}

/// What is left of a submaster's plug-ins, and our limiter behind them.
struct Limited {
    before: Option<Box<dyn Insert>>,
    gain: f64,
    limiter: TruePeakLimiter,
}

impl Limited {
    fn new(before: Option<Box<dyn Insert>>, own: &OwnLimiter, rate: u32) -> Self {
        let [gain, ceiling] = [own.gain_db, own.ceiling_db].map(|db| 10_f64.powf(db / 20.0));
        Self {
            before,
            gain,
            limiter: TruePeakLimiter::new(rate, ceiling),
        }
    }
}

impl Insert for Limited {
    fn latency(&self) -> usize {
        self.before.as_ref().map_or(0, |before| before.latency()) + self.limiter.latency()
    }

    fn process(&mut self, [left, right]: [&mut [f64]; 2], key: [&[f64]; 2]) {
        if let Some(before) = &mut self.before {
            before.process([&mut *left, &mut *right], key);
        }
        // It keeps a broken sample for good.
        sanitize([&mut *left, &mut *right]);
        for sample in left.iter_mut().chain(right.iter_mut()) {
            *sample *= self.gain;
        }
        self.limiter.process([left, right]);
    }

    fn restart(&mut self) {
        if let Some(before) = &mut self.before {
            before.restart();
        }
        self.limiter.restart();
    }
}

/// The plug-ins whose last one gives way to each of the limiters.
fn give_way(site: &Site, limiters: &[OwnLimiter]) -> Result<Vec<InsertId>, RenderError> {
    let of = |own: &OwnLimiter| {
        let at = Place::Submaster(own.submaster.clone());
        (site.inserts())
            .filter(|(id, insert)| id.at == at && matches!(insert, InsertSite::Plugins(_)))
            .last()
            .map(|(id, _)| id)
            .ok_or_else(|| RenderError::NoLimiter(own.submaster.clone()))
    };
    limiters.iter().map(of).collect()
}

fn saved(data: &Path) -> Result<Saved, RenderError> {
    let path = data.join(crate::desk::STATE);
    match std::fs::read(&path) {
        Ok(text) => {
            serde_json::from_slice(&text).map_err(|source| RenderError::Settings { path, source })
        }
        Err(source) => Err(RenderError::Read { path, source }),
    }
}

/// What was moved, tried on a mixer without plug-ins: what is wrong with the list
/// is said at once, and not when the render comes to it after an hour. Only a
/// source later than the plug-ins leave room for is found then.
fn moves(
    path: &Path,
    site: &Site,
    state: &State,
    on: Surroundings<'_>,
    frames: u64,
) -> Result<Moves, RenderError> {
    let text = std::fs::read_to_string(path).map_err(|source| RenderError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    let moves = Moves::parse(&text, path, site.rate, frames)?;
    let mut maker = |_: &InsertId, _: &PluginsSite| Ok(nothing(site.rate));
    let (_engine, mut control, _loudness) = build(site, state, on, &mut maker)?;
    moves.clone().until(frames, &mut control)?;
    Ok(moves)
}

type Samples = hound::WavIntoSamples<BufReader<File>, i32>;

/// A place for plug-ins that none ever come to.
fn nothing(rate: u32) -> Box<dyn Insert> {
    Box::new(Seat::<Watched>::new(rate, BLOCK).1)
}

/// The files of the recording in the order of the site's input channels;
/// nothing for a silent one.
type Sources = Vec<Option<(PathBuf, Samples)>>;

fn sources(site: &SiteFile, plan: &Plan) -> Result<(u64, Sources), RenderError> {
    let list = Recording::read(&plan.recording)?;
    let rate = site.mixer.rate;
    if list.rate != rate {
        return Err(RenderError::Rates {
            recorded: list.rate,
            site: rate,
        });
    }
    let mut frames = u64::MAX;
    let mut files = Vec::new();
    for input in &site.dante.receive {
        let path = match list.channel(&input.label) {
            Ok(channel) => plan.recording.join(&channel.file),
            Err(_) if input.source.is_none() => {
                files.push(None);
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        let wav = match WavReader::open(&path) {
            Ok(wav) => wav,
            Err(source) => return Err(RenderError::Wav { path, source }),
        };
        if wav.spec() != spec(rate) {
            return Err(RenderError::Format { path, rate });
        }
        frames = frames.min(u64::from(wav.duration()));
        files.push(Some((path, wav.into_samples())));
    }
    Ok((frames, files))
}

fn spec(rate: u32) -> WavSpec {
    WavSpec {
        channels: 1,
        sample_rate: rate,
        bits_per_sample: 24,
        sample_format: SampleFormat::Int,
    }
}

/// Computes the stream of a whole recording. A frame of the result stands for
/// the same moment as in the recording: a sound is the total delay later in it
/// than in its source.
///
/// `tell` is told now and then how many frames are done, of how many.
///
/// # Errors
///
/// Fails when something is missing, and when a plug-in fails on the way: a
/// render with a part of the sound untreated proves nothing.
pub fn render(
    site: &SiteFile,
    plan: &Plan,
    mut tell: impl FnMut(u64, u64),
) -> Result<Rendered, RenderError> {
    let rate = site.mixer.rate;
    let Saved { state, off, .. } = saved(&plan.data)?;
    let (frames, mut sources) = sources(site, plan)?;
    let given = give_way(&site.mixer, &plan.limiters)?;
    let inputs = site.inputs();
    let on = Surroundings {
        inputs: &inputs,
        block: BLOCK,
        // The files hold every sample at its stamp.
        receive: 0,
        send: 0,
    };
    let moved = plan.moves.as_deref();
    let moved = moved.map(|path| moves(path, &site.mixer, &state, on, frames));
    let mut moved = moved.transpose()?;
    let mut chains = Vec::new();
    let mut maker = |id: &InsertId, plugins: &PluginsSite| {
        if off.contains(id) {
            return Ok(nothing(rate));
        }
        let mut hosted = |plugins: &PluginsSite| {
            let chain = Arc::new(Mutex::new(open(id, plugins, rate, plan)?));
            chains.push((id.clone(), Arc::clone(&chain)));
            Ok(Box::new(Watched(chain)) as Box<dyn Insert>)
        };
        let Some((_, own)) = (given.iter().zip(&plan.limiters)).find(|(at, _)| *at == id) else {
            return hosted(plugins);
        };
        let mut left = plugins.clone();
        left.plugins.pop();
        let before = (!left.plugins.is_empty()).then(|| hosted(&left));
        let own = Limited::new(before.transpose()?, own, rate);
        Ok(Box::new(own) as Box<dyn Insert>)
    };
    let (mut engine, mut control, mut loudness) = build(&site.mixer, &state, on, &mut maker)?;

    let mut files = Vec::new();
    let mut writers = Vec::new();
    for output in STREAM_OUTPUTS {
        let label = site.dante.transmit.get(output).map(|t| t.label.as_str());
        let path = plan.out.join(format!("{}.wav", label.unwrap_or("Stream")));
        match WavWriter::create(&path, spec(rate)) {
            Ok(writer) => writers.push(writer),
            Err(source) => return Err(RenderError::Wav { path, source }),
        }
        files.push(path);
    }

    let outputs = site.dante.transmit.len();
    let mut coming = vec![0.0; sources.len() * BLOCK];
    let mut leaving = vec![0.0; outputs * BLOCK];
    let mut heard = loudness.update()?;
    let mut done = 0;
    while done < frames {
        let now = usize::try_from(frames - done).map_or(BLOCK, |left| left.min(BLOCK));
        for (source, channel) in sources.iter_mut().zip(coming.chunks_mut(now)) {
            let Some((path, samples)) = source else {
                channel.fill(0.0);
                continue;
            };
            for (to, sample) in channel.iter_mut().zip(samples) {
                match sample {
                    Ok(sample) => *to = f64::from(sample) / FULL,
                    Err(source) => {
                        let path = path.clone();
                        return Err(RenderError::Wav { path, source });
                    }
                }
            }
        }
        if let Some(moved) = &mut moved {
            moved.until(done, &mut control)?;
        }
        let count = sources.len() * now;
        let mut block = Block::new(now, &coming[..count], &mut leaving[..outputs * now]).at(done);
        engine.process(&mut block);
        for (insert, chain) in &chains {
            let mut chain = chain.lock().unwrap_or_else(PoisonError::into_inner);
            chain.check().map_err(|source| RenderError::Plugins {
                insert: insert.clone(),
                frame: done,
                source,
            })?;
        }
        for ((writer, path), channel) in writers.iter_mut().zip(&files).zip(leaving.chunks(now)) {
            write(writer, channel).map_err(|source| RenderError::Wav {
                path: path.clone(),
                source,
            })?;
        }
        heard = loudness.update()?;
        done += now as u64;
        tell(done, frames);
    }
    for (writer, path) in writers.into_iter().zip(&files) {
        writer.finalize().map_err(|source| RenderError::Wav {
            path: path.clone(),
            source,
        })?;
    }
    Ok(Rendered {
        frames,
        files,
        loudness: heard.stream,
        silent: (inputs.into_iter().zip(&sources))
            .filter_map(|(label, source)| source.is_none().then_some(label))
            .collect(),
    })
}

/// A sample as the file has it; what is over full scale stays at its end.
fn whole(sample: f64) -> i32 {
    (sample * FULL).round().clamp(-FULL, FULL - 1.0) as i32
}

fn write(writer: &mut WavWriter<BufWriter<File>>, channel: &[f64]) -> Result<(), hound::Error> {
    for sample in channel {
        writer.write_sample(whole(*sample))?;
    }
    Ok(())
}

fn open(
    id: &InsertId,
    site: &PluginsSite,
    rate: u32,
    plan: &Plan,
) -> Result<SteadyChain, Box<dyn std::error::Error + Send + Sync>> {
    let plugins = hand::plugins(id, site, &plan.data.join(crate::desk::PLUGINS))?;
    let plugins: Vec<_> = plugins.into_iter().map(|(_, plugin)| plugin).collect();
    Ok(SteadyChain::open(
        &plan.application,
        &plugins,
        rate,
        QUANTUM,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_have_24_bits_and_do_not_turn_over() {
        let whole = [-2.0, -1.0, -0.5, 0.0, 0.5, 1.0, 2.0].map(whole);
        let (low, high) = (-8_388_608, 8_388_607);
        assert_eq!(whole, [low, low, -4_194_304, 0, 4_194_304, high, high]);
    }

    #[test]
    fn a_limiter_behind_another_forgets_what_waits_in_both() {
        let own = OwnLimiter {
            submaster: "speech".into(),
            gain_db: 0.0,
            ceiling_db: 0.0,
        };
        let limited = |before| Limited::new(before, &own, 96_000);
        let one = limited(None).latency();
        let mut both = limited(Some(Box::new(limited(None))));
        assert_eq!(both.latency(), 2 * one);
        // A click, then silence for `frames`, in which it is in the first of them
        // or in the second.
        let click = |both: &mut Limited, frames: usize| {
            let mut sides = [vec![0.0; frames], vec![0.0; frames]];
            sides[0][0] = 0.5;
            let [left, right] = &mut sides;
            both.process([left, right], [&[], &[]]);
            sides[0].iter().position(|x| *x != 0.0)
        };
        for frames in [one / 2, one + one / 2] {
            assert_eq!(click(&mut both, frames), None);
            both.restart();
            let mut after = [vec![0.0; 3 * one], vec![0.0; 3 * one]];
            let [left, right] = &mut after;
            both.process([left, right], [&[], &[]]);
            assert!(after[0].iter().all(|x| *x == 0.0), "{frames}");
        }
        assert_eq!(click(&mut both, 3 * one), Some(2 * one));
    }
}
