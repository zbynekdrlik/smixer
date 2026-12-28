//! The `[dante]` section of a site file: the device's name, where it is on
//! the network, and its channels. The site file itself stays outside the
//! repository.

use std::fmt;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

use dlink::slots::SLOTS;
use serde::{Deserialize, Serialize};

/// The rate of the site's Dante network, Hz, unless the section says another.
pub const RATE: u32 = 96_000;

/// A checked `[dante]` section ([`Section::read`]).
///
/// ```toml
/// [dante]
/// name = "mixer-a"               # the device's name on the network
/// interface = "eth1"             # or: address = "192.0.2.10"
/// state = "mixer-a-state.toml"   # what Dante Controller sets; beside the site file
/// # slot = 3                     # its own control ports beside other Dante devices of
///                                # this computer: ARC 4440 + 3, CMC 8800 + 3 (dstack's slots)
/// # rate = 96000
/// # network_latency_ns = 1000000 # the latency terms, dlink's defaults unless set
/// # receive_buffer_ns = 8000000
/// # work_margin_ns = 6000000
///
/// [[dante.receive]]
/// label = "Speech 1"
/// source = "Out 1@stagebox"      # channel@device; without it Dante Controller subscribes
///
/// [[dante.transmit]]
/// label = "Mix L"
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub name: String,
    pub place: Place,
    /// The slot whose control ports are its own (`dlink::slots`). Others it takes
    /// only when another program has these.
    pub slot: Option<u16>,
    /// Where the device keeps what Dante Controller sets on it.
    pub state: PathBuf,
    pub rate: u32,
    pub receive: Vec<Receive>,
    pub transmit: Vec<Transmit>,
    pub latency: Latency,
}

/// Where the device is on the network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// The interface of this name, with its one IPv4 address.
    Interface(String),
    Address(Ipv4Addr),
}

/// A channel the device receives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receive {
    pub label: String,
    /// What it subscribes to from the first start on. A subscription made in
    /// Dante Controller is kept in the state file and wins.
    pub source: Option<Source>,
}

/// A channel the device sends.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transmit {
    pub label: String,
}

/// A channel of another device, written `channel@device`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct Source {
    pub channel: String,
    pub device: String,
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", self.channel, self.device)
    }
}

impl From<Source> for String {
    fn from(source: Source) -> String {
        source.to_string()
    }
}

impl TryFrom<String> for Source {
    type Error = String;

    fn try_from(text: String) -> Result<Source, String> {
        match text.split_once('@') {
            Some((channel, device)) if !channel.is_empty() && !device.is_empty() => Ok(Source {
                channel: channel.to_string(),
                device: device.to_string(),
            }),
            _ => Err(format!("`{text}` is not `channel@device`")),
        }
    }
}

/// The latency terms the section sets, ns; the others are dlink's defaults
/// (`dlink::Config`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Latency {
    pub network_ns: Option<u64>,
    pub buffer_ns: Option<u64>,
    pub margin_ns: Option<u64>,
}

/// Why a section cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum SectionError {
    #[error("{}: {source}", .path.display())]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{0}")]
    Syntax(#[from] toml::de::Error),
    #[error("there is no [dante] section")]
    Missing,
    #[error("[dante]: {}", .0.join("; "))]
    Problems(Vec<String>),
}

/// The site file as far as this crate reads it; the other sections are the
/// other crates'.
#[derive(Deserialize)]
struct File {
    dante: Option<Written>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
    name: String,
    interface: Option<String>,
    address: Option<Ipv4Addr>,
    slot: Option<u16>,
    state: PathBuf,
    rate: Option<u32>,
    network_latency_ns: Option<u64>,
    receive_buffer_ns: Option<u64>,
    work_margin_ns: Option<u64>,
    #[serde(default)]
    receive: Vec<WrittenReceive>,
    #[serde(default)]
    transmit: Vec<Transmit>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WrittenReceive {
    label: String,
    source: Option<String>,
}

impl Section {
    /// The section of the site file at `path`; a relative `state` is beside
    /// that file.
    pub fn read(path: &Path) -> Result<Section, SectionError> {
        let text = std::fs::read_to_string(path).map_err(|source| SectionError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        Section::parse(&text, path.parent().unwrap_or(Path::new("")))
    }

    /// The section in a site file's `text`; a relative `state` is in `folder`.
    /// Every problem is listed, not only the first.
    pub fn parse(text: &str, folder: &Path) -> Result<Section, SectionError> {
        let written = toml::from_str::<File>(text)?
            .dante
            .ok_or(SectionError::Missing)?;
        let mut problems = Vec::new();
        let place = match (written.interface, written.address) {
            (Some(name), None) => Some(Place::Interface(name)),
            (None, Some(address)) => Some(Place::Address(address)),
            (None, None) => {
                problems.push("name the network: `interface` or `address`".to_string());
                None
            }
            (Some(_), Some(_)) => {
                problems.push("`interface` and `address` together: only one of them".to_string());
                None
            }
        };
        if let Some(slot) = written.slot.filter(|slot| *slot >= SLOTS) {
            problems.push(format!("slot {slot}: there are 0 to {}", SLOTS - 1));
        }
        if written.receive.is_empty() && written.transmit.is_empty() {
            problems.push("no channel: neither `receive` nor `transmit`".to_string());
        }
        let receive = (1..)
            .zip(written.receive)
            .map(|(n, channel)| {
                let source = channel.source.map(Source::try_from).transpose();
                Receive {
                    source: source.unwrap_or_else(|problem| {
                        problems.push(format!("receive {n} ({}): {problem}", channel.label));
                        None
                    }),
                    label: channel.label,
                }
            })
            .collect();
        let section = Section {
            name: written.name,
            // The stand-in is never used: without a place there is a problem.
            place: place.unwrap_or(Place::Address(Ipv4Addr::UNSPECIFIED)),
            slot: written.slot,
            state: folder.join(written.state),
            rate: written.rate.unwrap_or(RATE),
            receive,
            transmit: written.transmit,
            latency: Latency {
                network_ns: written.network_latency_ns,
                buffer_ns: written.receive_buffer_ns,
                margin_ns: written.work_margin_ns,
            },
        };
        // Names, rates and latencies are Dante's and dlink's to judge.
        if let Err(more) = section.config().device() {
            problems.extend(more);
        }
        if problems.is_empty() {
            Ok(section)
        } else {
            Err(SectionError::Problems(problems))
        }
    }

    /// The device as dlink takes it.
    pub(crate) fn config(&self) -> dlink::Config {
        let mut config = dlink::Config::new(&self.name, &self.state)
            .product("smixer", "sx-dante")
            .sample_rate(self.rate)
            // Its threads keep their priority where Windows' service for sound
            // is off. Without it they woke up to 12 ms late there (#9).
            .main_audio(true)
            .rx(self.receive.iter().map(|channel| &channel.label))
            .tx(self.transmit.iter().map(|channel| &channel.label));
        if let Some(ns) = self.latency.network_ns {
            config = config.network_latency_ns(ns);
        }
        if let Some(ns) = self.latency.buffer_ns {
            config = config.receive_buffer_ns(ns);
        }
        if let Some(ns) = self.latency.margin_ns {
            config = config.work_margin_ns(ns);
        }
        for (rx, channel) in (1..).zip(&self.receive) {
            if let Some(source) = &channel.source {
                config = config.subscribe(rx, &source.channel, &source.device);
            }
        }
        config
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHOLE: &str = r#"
[engine]
anything = "of another crate"

[dante]
name = "mixer-a"
interface = "eth1"
state = "mixer-a-state.toml"
receive_buffer_ns = 9000000
slot = 14

[[dante.receive]]
label = "Speech 1"
source = "Out 1@stagebox"

[[dante.receive]]
label = "Speech 2"

[[dante.transmit]]
label = "Mix L"
"#;

    fn problems(text: &str) -> String {
        match Section::parse(text, Path::new("/site")) {
            Ok(section) => panic!("taken: {section:?}"),
            Err(error) => error.to_string(),
        }
    }

    #[test]
    fn a_whole_section_is_read() {
        let section = Section::parse(WHOLE, Path::new("/site")).unwrap();
        assert_eq!(
            section,
            Section {
                name: "mixer-a".into(),
                place: Place::Interface("eth1".into()),
                slot: Some(14),
                state: Path::new("/site").join("mixer-a-state.toml"),
                rate: 96_000,
                receive: vec![
                    Receive {
                        label: "Speech 1".into(),
                        source: Some(Source {
                            channel: "Out 1".into(),
                            device: "stagebox".into(),
                        }),
                    },
                    Receive {
                        label: "Speech 2".into(),
                        source: None,
                    },
                ],
                transmit: vec![Transmit {
                    label: "Mix L".into()
                }],
                latency: Latency {
                    buffer_ns: Some(9_000_000),
                    ..Latency::default()
                },
            }
        );
    }

    #[test]
    fn the_device_gets_what_the_section_says() {
        let section = Section::parse(WHOLE, Path::new("/site")).unwrap();
        let device = section.config().device().unwrap();
        assert_eq!(device.name, "mixer-a");
        assert_eq!(device.sample_rate, 96_000);
        assert!(device.main_audio);
        assert_eq!(device.latency_ns, 10_000_000);
        assert_eq!(device.rx, ["Speech 1", "Speech 2"]);
        assert_eq!(device.tx, ["Mix L"]);
        assert_eq!(device.subscribe.len(), 1);
        assert_eq!(
            (device.subscribe[0].rx, &*device.subscribe[0].tx_channel),
            (1, "Out 1")
        );
        assert_eq!(device.subscribe[0].tx_device, "stagebox");
    }

    #[test]
    fn a_source_is_a_channel_at_a_device() {
        let source = |text: &str| Source::try_from(text.to_string());
        assert_eq!(source("Out 1@stagebox").unwrap().device, "stagebox");
        for text in ["Out 1", "@stagebox", "Out 1@", "@"] {
            assert_eq!(
                source(text).unwrap_err(),
                format!("`{text}` is not `channel@device`")
            );
        }
    }

    #[test]
    fn a_file_without_the_section_says_so() {
        assert_eq!(problems("[engine]\n"), "there is no [dante] section");
    }

    #[test]
    fn every_problem_is_listed_at_once() {
        let text = r#"
[dante]
name = "not a device name!"
state = "s.toml"
receive_buffer_ns = 1000
slot = 15

[[dante.receive]]
label = "Speech 1"
source = "no device in it"

[[dante.receive]]
label = "speech 1"
"#;
        let told = problems(text);
        for part in [
            "name the network: `interface` or `address`",
            "receive 1 (Speech 1): `no device in it` is not `channel@device`",
            "RX channel 2: the same name as channel 1",
            "device name",
            "receive_buffer_ns",
            "slot 15: there are 0 to 14",
        ] {
            assert!(told.contains(part), "{part:?} is not in {told}");
        }
    }

    #[test]
    fn a_wrong_key_is_named_with_its_line() {
        let told = problems(&WHOLE.replace("receive_buffer_ns", "receive_bufer_ns"));
        assert!(
            told.contains("line 9") && told.contains("receive_bufer_ns"),
            "{told}"
        );
    }

    #[test]
    fn two_places_and_no_channels_are_refused() {
        let told = problems(
            "[dante]\nname = \"a\"\nstate = \"s\"\ninterface = \"eth1\"\naddress = \"192.0.2.1\"\n",
        );
        assert!(told.contains("only one of them"), "{told}");
        assert!(told.contains("no channel"), "{told}");
    }
}
