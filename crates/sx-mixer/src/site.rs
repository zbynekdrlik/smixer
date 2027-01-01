//! The site file: `[mixer]` is the engine's, `[dante]` the device's, and
//! `[computer]` says where the programs run. Other sections belong to other
//! programs.

use std::path::{Path, PathBuf};

use astack_host::{Home, Room, RoomError};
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
    pub computer: Computer,
}

/// What the programs may take of a computer that others use too: the mixer
/// itself, and the processes with its plug-ins.
///
/// ```toml
/// [computer]
/// mixer = { processors = [4, 5], priority = "above normal" }
/// plugins = { processors = [1, 4, 5], priority = "below normal" }
/// ```
///
/// Plug-ins made for another system are at home in racks. This is the command
/// that starts one, on Linux with plug-ins for Windows:
///
/// ```toml
/// [computer]
/// rack = ["wine", "/opt/smixer/smixer-engine.exe"]
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Computer {
    pub mixer: Room,
    pub plugins: Room,
    pub home: Home,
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
    #[error("[computer], {who}: {source}")]
    Computer {
        who: &'static str,
        source: RoomError,
    },
    #[error("[computer]: the plug-ins need processors too, or they run on the mixer's")]
    NoRoom,
    #[error("[computer], rack: the program that is to be started is not named")]
    NoRack,
    #[error("[mixer] has {mixer} frames a second and [dante] {dante}")]
    Rates { mixer: u32, dante: u32 },
    #[error("[dante] sends {0} channels; the stream needs two, and two more are the headphones")]
    Outputs(usize),
}

#[derive(Deserialize)]
struct File {
    mixer: Option<Site>,
    #[serde(default)]
    computer: Rooms,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Rooms {
    mixer: Written,
    plugins: Written,
    rack: Option<Vec<String>>,
}

/// A [`Room`] as it is written.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Written {
    processors: Option<Vec<u32>>,
    priority: Option<String>,
}

impl Written {
    fn room(&self, who: &'static str) -> Result<Room, SiteFileError> {
        let priority = self.priority.as_deref().map(str::parse).transpose();
        priority
            .and_then(|priority| Room::new(self.processors.as_deref(), priority))
            .map_err(|source| SiteFileError::Computer { who, source })
    }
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
        let file = toml::from_str::<File>(text)?;
        let mut mixer = file.mixer.ok_or(SiteFileError::NoMixer)?;
        let Rooms {
            mixer: own,
            plugins,
            rack,
        } = file.computer;
        let home = match rack {
            None => Home::Here,
            Some(command) if command.is_empty() => return Err(SiteFileError::NoRack),
            Some(command) => Home::Rack(command.into_iter().map(Into::into).collect()),
        };
        let computer = Computer {
            mixer: own.room("mixer")?,
            plugins: plugins.room("plugins")?,
            home,
        };
        // Windows gives a new process the processors of the one that starts it.
        if own.processors.is_some() && plugins.processors.is_none() {
            return Err(SiteFileError::NoRoom);
        }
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
        Ok(Self {
            mixer,
            dante,
            computer,
        })
    }

    /// The labels of the device's input channels.
    #[must_use]
    pub fn inputs(&self) -> Vec<String> {
        self.dante.receive.iter().map(|r| r.label.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use astack_host::Priority;

    use super::*;

    const SITE: &str = r#"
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

    fn read(outputs: usize, more: &str) -> Result<SiteFile, SiteFileError> {
        let output = |nth| format!("[[dante.transmit]]\nlabel = \"{nth}\"\n");
        let outputs: String = (0..outputs).map(output).collect();
        SiteFile::parse(&format!("{SITE}\n{outputs}\n{more}"), Path::new(""))
    }

    #[test]
    fn it_sends_the_stream_and_perhaps_the_headphones() {
        for good in [2, 4] {
            assert_eq!(read(good, "").unwrap().dante.transmit.len(), good);
        }
        for bad in [1, 3, 5] {
            let error = read(bad, "").unwrap_err();
            assert!(
                matches!(error, SiteFileError::Outputs(n) if n == bad),
                "{error}"
            );
        }
    }

    #[test]
    fn it_says_where_the_programs_run() {
        assert_eq!(read(2, "").unwrap().computer, Computer::default());
        let told = read(
            2,
            "[computer]\n\
             mixer = { processors = [0, 1], priority = \"high\" }\n\
             plugins = { processors = [0, 5], priority = \"below normal\" }\n",
        );
        let expected = Computer {
            mixer: Room::new(Some(&[0, 1]), Some(Priority::High)).unwrap(),
            plugins: Room::new(Some(&[0, 5]), Some(Priority::BelowNormal)).unwrap(),
            home: Home::Here,
        };
        assert_eq!(told.unwrap().computer, expected);
        let told = read(2, "[computer]\nplugins = { priority = \"normal\" }\n");
        let expected = Computer {
            plugins: Room::new(None, Some(Priority::Normal)).unwrap(),
            ..Computer::default()
        };
        assert_eq!(told.unwrap().computer, expected);
    }

    #[test]
    fn it_says_how_a_rack_is_started() {
        let told = read(2, "[computer]\nrack = [\"wine\", \"smixer-engine.exe\"]\n");
        let expected = Home::Rack(vec!["wine".into(), "smixer-engine.exe".into()]);
        assert_eq!(told.unwrap().computer.home, expected);
    }

    #[test]
    fn what_cannot_be_said_of_a_program_is_refused() {
        for (wrong, why) in [
            (
                "mixer = { processors = [64] }",
                "[computer], mixer: there is no processor 64",
            ),
            (
                "plugins = { processors = [] }",
                "[computer], plugins: processors are given",
            ),
            (
                "plugins = { priority = \"realtime\" }",
                "[computer], plugins: \"realtime\" is no",
            ),
            ("plugins = { processor = [1] }", "unknown field `processor`"),
            ("server = {}", "unknown field `server`"),
            ("rack = []", "rack: the program that is to be started"),
            (
                "mixer = { processors = [1] }\nplugins = { priority = \"normal\" }",
                "the plug-ins need processors too",
            ),
        ] {
            let error = read(2, &format!("[computer]\n{wrong}\n")).unwrap_err();
            assert!(error.to_string().contains(why), "{wrong}: {error}");
        }
    }
}
