//! A chain of plug-ins in a process of its own.

use std::path::{Path, PathBuf};

use plughost::file::{FileError, WavFormat, WavOptions, render_wav};
use plughost::{
    BundleScan, ChainSlot, HostIdentity, Layout, PluginState, ProcessMode, ScanOutcome, Scanner,
    SpawnOptions, StatePurpose, Timeouts,
};

use crate::{Room, SavedState, room};

/// A plug-in to load: the file it is installed in, and its settings. Without
/// settings it starts as the maker delivers it.
#[derive(Clone, Debug)]
pub struct Plugin {
    pub file: PathBuf,
    pub state: Option<SavedState>,
}

/// The sound a chain is loaded for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sound {
    /// Frames a second.
    pub rate: u32,
    /// The most frames in one block.
    pub block: usize,
    /// What the plug-ins are told: that they play live, or that a file is
    /// rendered, where a plug-in may take more time for a better result.
    pub live: bool,
}

/// One setting of a loaded plug-in, as the plug-in itself words it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parameter {
    pub id: u64,
    pub title: String,
    pub value: String,
}

/// What [`Chain::render`] wrote.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rendered {
    pub frames: u64,
    /// Frames a second in the file; [`frames`](Self::frames) counts them.
    pub rate: u32,
    /// Frames of delay the plug-ins added, at the chain's rate, already taken
    /// out of the file.
    pub latency: u32,
}

#[derive(Debug, thiserror::Error)]
pub enum HostError {
    #[error("no plug-in can be loaded from {}: {reason}", .file.display())]
    NoPlugin { file: PathBuf, reason: String },
    #[error("the settings given to {name} are those of another plug-in")]
    OtherSettings { name: String },
    #[error("the plug-in: {0}")]
    Plugin(String),
    #[error("the sound file: {0}")]
    File(String),
    #[error("the plug-ins delay the sound by {frames} frames, more than can be made up for")]
    TooLong { frames: usize },
    #[error("a thread does not start: {0}")]
    Thread(std::io::Error),
    #[error("the plug-ins do not run just now")]
    Down,
}

impl From<plughost::Error> for HostError {
    fn from(error: plughost::Error) -> Self {
        Self::Plugin(whole(&error))
    }
}

impl From<FileError> for HostError {
    fn from(error: FileError) -> Self {
        let text = whole(&error);
        match error {
            FileError::Render(_) => Self::Plugin(text),
            _ => Self::File(text),
        }
    }
}

/// An error with everything that caused it; plughost's own text is only the
/// headline.
pub(crate) fn whole(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        text.push_str(": ");
        text.push_str(&error.to_string());
        cause = error.source();
    }
    text
}

/// Why a scan found nothing to load.
fn nothing_found(scan: &BundleScan) -> HostError {
    let reason = match &scan.outcome {
        _ if !scan.path.exists() => "it does not exist".into(),
        ScanOutcome::Found(_) => {
            "the file is a plug-in module, but there is no plug-in in it".into()
        }
        ScanOutcome::UnsupportedArchitecture => "it is made for another kind of computer".into(),
        ScanOutcome::InvalidBundle => "it is not a plug-in".into(),
        ScanOutcome::Failed(failure) => whole(failure),
        ScanOutcome::Crashed(status) => format!("it crashed while it was loaded ({status})"),
        ScanOutcome::TimedOut => {
            "it does not answer; it may be waiting for a click in a window, a licence for example"
                .into()
        }
        other => format!("{other:?}"),
    };
    HostError::NoPlugin {
        file: scan.path.clone(),
        reason,
    }
}

/// Plug-ins in a row, the first one's output feeding the next one.
pub struct Chain {
    pub(crate) inner: plughost::Chain,
    pub(crate) sound: Sound,
    names: Vec<String>,
}

impl Chain {
    /// Starts a process with `plugins` in it, stereo, for `sound`.
    /// `application` is the executable that calls
    /// [`run_if_helper`](crate::run_if_helper).
    ///
    /// # Errors
    ///
    /// Fails when a file holds no plug-in, when the settings are another
    /// plug-in's, and when a plug-in does not load, refuses its settings or
    /// does not run in stereo at that rate.
    pub fn open(application: &Path, plugins: &[Plugin], sound: Sound) -> Result<Self, HostError> {
        let times = Timeouts::default();
        Self::start(application, plugins, sound, &times, &Room::default())
    }

    /// [`open`](Self::open), with the times the plug-ins have for an answer, and
    /// where their process runs.
    pub(crate) fn start(
        application: &Path,
        plugins: &[Plugin],
        sound: Sound,
        timeouts: &Timeouts,
        room: &Room,
    ) -> Result<Self, HostError> {
        let scanner = Scanner::without_cache(application);
        let mut slots = Vec::with_capacity(plugins.len());
        let mut names = Vec::with_capacity(plugins.len());
        for plugin in plugins {
            let scan = scanner.inspect(&plugin.file)?;
            let (reference, info) = scan
                .plugins()
                .into_iter()
                .next()
                .ok_or_else(|| nothing_found(&scan))?;
            let slot = ChainSlot::new(reference);
            slots.push(match &plugin.state {
                Some(state) if !state.belongs_to(info.id.class_id().as_str()) => {
                    return Err(HostError::OtherSettings {
                        name: info.name.clone(),
                    });
                }
                Some(state) => {
                    slot.with_state(PluginState::new(info, state.as_bytes().to_vec(), None))
                }
                None => slot,
            });
            names.push(format!("{} {}", info.name, info.version));
        }
        let mut options = SpawnOptions::new(HostIdentity::default(), *timeouts);
        if !room.is_open() {
            let told = (room::VARIABLE.into(), room.to_variable().into());
            options.environment.push(told);
        }
        let mut inner = plughost::Chain::spawn(application, &slots, &options)?;
        let outputs = vec![Layout::Stereo; slots.len()];
        let mut config =
            inner.main_bus_config(f64::from(sound.rate), sound.block, Layout::Stereo, &outputs)?;
        if sound.live {
            config.mode = ProcessMode::Realtime;
        }
        inner.prepare_audio(&config)?;
        Ok(Self {
            inner,
            sound,
            names,
        })
    }

    /// The plug-ins' names and versions, in their order.
    #[must_use]
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// The delay the whole chain adds, in frames, as the plug-ins report it.
    #[must_use]
    pub fn latency(&self) -> u32 {
        self.inner.latency()
    }

    /// The process the plug-ins run in.
    #[must_use]
    pub fn process_id(&self) -> u32 {
        self.inner.helper_monitor().process_id()
    }

    /// The settings of the plug-in at `slot`, as it would be saved now.
    ///
    /// # Errors
    ///
    /// Fails when the plug-in cannot save, or its process is gone.
    pub fn state(&mut self, slot: usize) -> Result<Vec<u8>, HostError> {
        let state = self.inner.save_state(slot, StatePurpose::Project)?;
        Ok(state.component().to_vec())
    }

    /// The settings of the plug-in at `slot` that have a value, in the
    /// plug-in's own words.
    ///
    /// # Errors
    ///
    /// Fails when the plug-in has no words for one of its values, and when its
    /// process is gone.
    pub fn parameters(&mut self, slot: usize) -> Result<Vec<Parameter>, HostError> {
        let mut parameters = Vec::new();
        for (info, value) in self.inner.parameters(slot)? {
            let Some(value) = value else { continue };
            parameters.push(Parameter {
                id: info.id,
                value: self.inner.parameter_text(slot, info.id, value)?,
                title: info.title,
            });
        }
        Ok(parameters)
    }

    /// Runs the WAV file `input` through the chain into `output`, as fast as it
    /// goes, with the plug-ins' delay taken out. `output` has 32-bit float
    /// samples, so nothing above full scale is cut off.
    ///
    /// # Errors
    ///
    /// Fails for a file that cannot be read or written or is not in stereo, and
    /// when a plug-in fails on the way; `output` is then left as it was.
    pub fn render(&mut self, input: &Path, output: &Path) -> Result<Rendered, HostError> {
        let mut options = WavOptions::default();
        options.format = Some(WavFormat::Float32);
        let rendered = render_wav(&mut self.inner, input, output, &options)?;
        Ok(Rendered {
            frames: rendered.frames,
            rate: rendered.sample_rate,
            latency: rendered.latency,
        })
    }
}
