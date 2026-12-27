//! A chain of plug-ins in a process of its own.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use plughost::file::{FileError, WavFormat, WavOptions, render_wav};
use plughost::{
    BundleScan, ChainSlot, HostIdentity, Layout, ParameterEvent, PluginState, ProcessMode,
    ScanOutcome, Scanner, SpawnOptions, StatePurpose, Timeouts,
};

use serde::{Deserialize, Serialize};

use crate::{Room, SavedState, room};

/// A plug-in to load: the file it is installed in, and its settings. Without
/// settings it starts as the maker delivers it.
#[derive(Clone, Debug, Serialize, Deserialize)]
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
#[derive(Clone, Debug, PartialEq)]
pub struct Parameter {
    pub id: u64,
    pub title: String,
    /// The value with its unit, if the plug-in writes it there.
    pub value: String,
    /// Where the value lies in its range, 0 to 1.
    pub at: f64,
    /// The unit by itself. Many plug-ins give none, and write it into the value.
    pub unit: String,
    /// The steps from the least value to the greatest. 0 is none: any value.
    pub steps: u32,
    /// The plug-in lets it be changed while it plays.
    pub automatic: bool,
}

/// One setting as a number, without the plug-in's words for it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Knob {
    pub id: u64,
    pub title: String,
    /// Where the value lies in its range, 0 to 1.
    pub at: f64,
    /// The steps from the least value to the greatest. 0 is none: any value.
    pub steps: u32,
    /// The plug-in lets it be changed while it plays.
    pub automatic: bool,
}

impl Knob {
    /// Whether it is the switch with which the plug-in learns. All of those of
    /// the stream call it so that it begins like this: "Learning On/Off" in one,
    /// "Learn On/Off" in another.
    #[must_use]
    pub fn learns(&self) -> bool {
        self.steps == 1 && self.title.starts_with("Learn")
    }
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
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
    Thread(String),
    #[error("the rack of the plug-ins: {0}")]
    Rack(String),
    #[error("the plug-ins do not run just now")]
    Down,
    #[error("{name} opened no window that this program knows of")]
    NoWindow { name: String },
}

impl HostError {
    pub(crate) fn thread(error: impl std::fmt::Display) -> Self {
        Self::Thread(error.to_string())
    }

    pub(crate) fn rack(problem: impl std::fmt::Display) -> Self {
        Self::Rack(problem.to_string())
    }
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
        Self::open_with(application, plugins, sound, Vec::new())
    }

    /// [`open`](Self::open), with environment variables for the plug-ins'
    /// process besides those of this one.
    ///
    /// # Errors
    ///
    /// As [`open`](Self::open).
    pub fn open_with(
        application: &Path,
        plugins: &[Plugin],
        sound: Sound,
        variables: Vec<(OsString, OsString)>,
    ) -> Result<Self, HostError> {
        let mut options = SpawnOptions::new(HostIdentity::default(), Timeouts::default());
        options.environment = variables;
        Self::spawn(application, plugins, sound, &options)
    }

    /// [`open_with`](Self::open_with), with the times the plug-ins have for an
    /// answer, and where their process runs.
    pub(crate) fn start(
        application: &Path,
        plugins: &[Plugin],
        sound: Sound,
        timeouts: &Timeouts,
        room: &Room,
        variables: &[(OsString, OsString)],
    ) -> Result<Self, HostError> {
        let mut options = SpawnOptions::new(HostIdentity::default(), *timeouts);
        options.environment = variables.to_vec();
        if !room.is_open() {
            let told = (room::VARIABLE.into(), room.to_variable().into());
            options.environment.push(told);
        }
        Self::spawn(application, plugins, sound, &options)
    }

    fn spawn(
        application: &Path,
        plugins: &[Plugin],
        sound: Sound,
        options: &SpawnOptions,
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
        let mut inner = plughost::Chain::spawn(application, &slots, options)?;
        let outputs = vec![Layout::Stereo; slots.len()];
        let mut config =
            inner.main_bus_config(f64::from(sound.rate), sound.block, Layout::Stereo, &outputs)?;
        if sound.live {
            config.mode = ProcessMode::Realtime;
        }
        inner.prepare_audio(&config)?;
        Ok(Self { inner, names })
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
                value: self.words(slot, info.id, value)?,
                at: value,
                unit: info.units,
                steps: info.step_count,
                automatic: info.flags.automatable,
                title: info.title,
            });
        }
        Ok(parameters)
    }

    /// The settings of the plug-in at `slot` that have a value, as numbers: one
    /// question for all of them, where [`parameters`](Self::parameters) asks for
    /// every one.
    ///
    /// # Errors
    ///
    /// Fails when the plug-in's process is gone.
    pub fn knobs(&mut self, slot: usize) -> Result<Vec<Knob>, HostError> {
        let knobs = self.inner.parameters(slot)?.into_iter();
        let knobs = knobs.filter_map(|(info, value)| {
            Some(Knob {
                id: info.id,
                title: info.title,
                at: value?,
                steps: info.step_count,
                automatic: info.flags.automatable,
            })
        });
        Ok(knobs.collect())
    }

    /// The plug-in's words for the value that lies at `at` in the range of the
    /// setting `id`, 0 to 1.
    ///
    /// # Errors
    ///
    /// Fails when the plug-in has no words for it, and when its process is gone.
    pub fn words(&mut self, slot: usize, id: u64, at: f64) -> Result<String, HostError> {
        Ok(self.inner.parameter_text(slot, id, at)?)
    }

    /// Changes the setting `id`, as a hand in the plug-in's window would.
    ///
    /// # Errors
    ///
    /// Fails when the plug-in has no such setting or lets nobody change it, and
    /// when its process is gone.
    pub fn set(&mut self, slot: usize, id: u64, at: f64) -> Result<(), HostError> {
        Ok(self.inner.set_parameter(slot, id, at)?)
    }

    /// The settings that changed in the plug-in's window since the last call,
    /// each with its value from 0 to 1. Of two values of one setting only the
    /// newer one is there.
    ///
    /// # Errors
    ///
    /// Fails when the plug-in's process is gone.
    pub fn changes(&mut self, slot: usize) -> Result<Vec<(u64, f64)>, HostError> {
        let events = self.inner.take_parameter_events(slot)?.events;
        let values = events.into_iter().filter_map(|event| match event {
            ParameterEvent::Value { id, normalized } => Some((id, normalized)),
            _ => None,
        });
        Ok(values.collect())
    }

    /// Opens the window of the plug-in at `slot`, without giving it the
    /// keyboard, and gives Windows' handle of it. It opens in front of the
    /// others.
    ///
    /// # Errors
    ///
    /// Fails when the plug-in has no window, and when its process is gone.
    pub fn open_window(&mut self, slot: usize) -> Result<u64, HostError> {
        self.inner.open_editor_without_focus(slot)?;
        if let Some(window) = self.inner.editor_window(slot)? {
            return Ok(window);
        }
        // Nobody could find it, so nobody would close it.
        self.close_window(slot)?;
        Err(HostError::NoWindow {
            name: self.names.get(slot).cloned().unwrap_or_default(),
        })
    }

    /// Closes it.
    ///
    /// # Errors
    ///
    /// Fails when the plug-in's process is gone.
    pub fn close_window(&mut self, slot: usize) -> Result<(), HostError> {
        Ok(self.inner.close_editor(slot)?)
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
