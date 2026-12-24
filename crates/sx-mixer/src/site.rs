//! The site file: `[mixer]` is the engine's, `[dante]` the device's. Other
//! sections belong to other programs.

use std::path::{Path, PathBuf};

use serde::Deserialize;
use sx_dante::{Section, SectionError};
use sx_engine::{Site, SiteError};

/// How many channels the device may send: the stream, or the headphones too.
const OUTPUTS: [usize; 2] = [2, 4];

/// A site file whose parts fit together.
#[derive(Clone, Debug)]
pub struct SiteFile {
    pub mixer: Site,
    pub dante: Section,
}

/// Why there is no site.
#[derive(Debug, thiserror::Error)]
pub enum SiteFileError {
    #[error("{}: {source}", .path.display())]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{0}")]
    Syntax(#[from] toml::de::Error),
    #[error("there is no [mixer] section")]
    NoMixer,
    #[error(transparent)]
    Dante(#[from] SectionError),
    #[error("[mixer]: {0}")]
    Mixer(#[from] SiteError),
    #[error("[mixer] has {mixer} frames a second and [dante] {dante}")]
    Rates { mixer: u32, dante: u32 },
    #[error("[dante] sends {0} channels; the stream needs two, and two more are the headphones")]
    Outputs(usize),
}

#[derive(Deserialize)]
struct File {
    mixer: Option<Site>,
}

impl SiteFile {
    /// Reads the file at `path`; what it names without a whole path is beside
    /// it.
    ///
    /// # Errors
    ///
    /// Fails when the file cannot be read or its parts do not fit together.
    pub fn read(path: &Path) -> Result<Self, SiteFileError> {
        let text = std::fs::read_to_string(path).map_err(|source| SiteFileError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        Self::parse(&text, path.parent().unwrap_or(Path::new("")))
    }

    fn parse(text: &str, folder: &Path) -> Result<Self, SiteFileError> {
        let mut mixer = toml::from_str::<File>(text)?
            .mixer
            .ok_or(SiteFileError::NoMixer)?;
        let dante = Section::parse(text, folder)?;
        if mixer.rate != dante.rate {
            return Err(SiteFileError::Rates {
                mixer: mixer.rate,
                dante: dante.rate,
            });
        }
        let outputs = dante.transmit.len();
        if !OUTPUTS.contains(&outputs) {
            return Err(SiteFileError::Outputs(outputs));
        }
        let inputs: Vec<String> = dante.receive.iter().map(|r| r.label.clone()).collect();
        mixer.check(&inputs)?;
        for plugin in mixer.plugins_mut() {
            plugin.file = folder.join(&plugin.file);
            if let Some(settings) = &mut plugin.settings {
                *settings = folder.join(&settings);
            }
        }
        Ok(Self { mixer, dante })
    }

    /// The labels of the device's input channels.
    #[must_use]
    pub fn inputs(&self) -> Vec<String> {
        self.dante.receive.iter().map(|r| r.label.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_sends_the_stream_and_perhaps_the_headphones() {
        let read = |outputs: usize| {
            let site = r#"
                [mixer]
                rate = 96000
                total_ms = 500.0
                [[mixer.submaster]]
                id = "speech"
                name = "Speech"
                [[mixer.strip]]
                id = "voice"
                name = "Voice"
                submaster = "speech"
                [[mixer.strip.source]]
                id = "cable"
                name = "Cable"
                channels = ["Voice"]
                [dante]
                name = "mixer"
                state = "mixer.toml"
                address = "127.0.0.1"
                [[dante.receive]]
                label = "Voice"
                source = "Voice@stage"
            "#;
            let output = |nth| format!("[[dante.transmit]]\nlabel = \"{nth}\"\n");
            let outputs: String = (0..outputs).map(output).collect();
            SiteFile::parse(&format!("{site}\n{outputs}"), Path::new(""))
        };
        for good in [2, 4] {
            assert_eq!(read(good).unwrap().dante.transmit.len(), good);
        }
        for bad in [1, 3, 5] {
            let error = read(bad).unwrap_err();
            assert!(
                matches!(error, SiteFileError::Outputs(n) if n == bad),
                "{error}"
            );
        }
    }
}
