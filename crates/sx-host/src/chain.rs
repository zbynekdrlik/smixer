//! A chain of plug-ins in a process of its own.

use std::path::{Path, PathBuf};

use plughost::file::{FileError, WavOptions, render_wav};
use plughost::{ChainSlot, Layout, PluginState, Scanner, SpawnOptions, StatePurpose};

use crate::SavedState;

/// A plug-in to load: the file it is installed in, and its settings. Without
/// settings it starts as the maker delivers it.
#[derive(Clone, Debug)]
pub struct Plugin {
    pub file: PathBuf,
    pub state: Option<SavedState>,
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
    /// Frames of delay the plug-ins added, already taken out of the file.
    pub latency: u32,
}

#[derive(Debug, thiserror::Error)]
pub enum HostError {
    #[error("{0} holds no plug-in that can be loaded")]
    NoPlugin(PathBuf),
    #[error("the plug-in host: {0}")]
    Host(#[from] plughost::Error),
    #[error("the sound file: {0}")]
    File(#[from] FileError),
}

/// Plug-ins in a row, the first one's output feeding the next one.
pub struct Chain {
    inner: plughost::Chain,
    names: Vec<String>,
}

impl Chain {
    /// Starts a process with `plugins` in it, stereo, for sound at `rate` in
    /// blocks of up to `block` frames. `application` is the executable that
    /// calls [`run_if_helper`](crate::run_if_helper).
    ///
    /// # Errors
    ///
    /// Fails when a file holds no plug-in, and when a plug-in does not load,
    /// refuses its settings or does not run in stereo at that rate.
    pub fn open(
        application: &Path,
        plugins: &[Plugin],
        rate: u32,
        block: usize,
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
                .ok_or_else(|| HostError::NoPlugin(plugin.file.clone()))?;
            let slot = ChainSlot::new(reference);
            slots.push(match &plugin.state {
                Some(state) => {
                    slot.with_state(PluginState::new(info, state.as_bytes().to_vec(), None))
                }
                None => slot,
            });
            names.push(format!("{} {}", info.name, info.version));
        }
        let mut inner = plughost::Chain::spawn(application, &slots, &SpawnOptions::default())?;
        let outputs = vec![Layout::Stereo; slots.len()];
        let config = inner.main_bus_config(f64::from(rate), block, Layout::Stereo, &outputs)?;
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

    /// Every setting of the plug-in at `slot`, in the plug-in's own words.
    ///
    /// # Errors
    ///
    /// Fails when the plug-in's process is gone.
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
    /// goes, with the plug-ins' delay taken out.
    ///
    /// # Errors
    ///
    /// Fails for a file that cannot be read or written or is not in stereo, and
    /// when a plug-in fails on the way; `output` is then left as it was.
    pub fn render(&mut self, input: &Path, output: &Path) -> Result<Rendered, HostError> {
        let rendered = render_wav(&mut self.inner, input, output, &WavOptions::default())?;
        Ok(Rendered {
            frames: rendered.frames,
            latency: rendered.latency,
        })
    }
}
