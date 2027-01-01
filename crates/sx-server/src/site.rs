//! What the server reads of the site file: the sections `[server]`,
//! `[fohmixer]` and `[hall]`.

use std::path::{Path, PathBuf};

use astack_rider::Rider;
use serde::Deserialize;
use sx_proto::Fader;
use wstack_mixer::serve::Keys;

use crate::{hall, https, live};

/// What the server is told by the site file.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Section {
    /// Where the page is, on every address of the computer.
    #[serde(default = "page_port")]
    pub port: u16,
    /// The page's address for other computers, which the icon in the taskbar
    /// copies; without one it is the computer's own address.
    #[serde(default)]
    pub url: Option<String>,
    /// Where the engine listens on the computer itself.
    #[serde(default = "engine_port")]
    pub engine_port: u16,
    /// The command that starts the engine when it does not run. It has to
    /// return at once.
    #[serde(default)]
    pub start_engine: Vec<String>,
    /// The rig's name of the computer.
    #[serde(default)]
    pub machine: Option<String>,
    /// A file with the token whoever sets something for the rig has to know.
    /// Without one every program in the network may, but no page in a browser.
    #[serde(default)]
    pub token_file: Option<PathBuf>,
    /// A file with the key of the programs that work the faders from a page of
    /// their own, such as the mixer of the hall: 20 characters or more. Without
    /// one there is nothing for them.
    #[serde(default)]
    pub surface_key_file: Option<PathBuf>,
    /// The page over HTTPS under its public name, beside [`port`](Self::port).
    #[serde(default)]
    pub https: Option<https::Section>,
    /// The faders a service is run with, in the order in which the page shows
    /// them. Without any it shows every strip.
    #[serde(default)]
    pub mix: Vec<Fader>,
}

fn page_port() -> u16 {
    8490
}

fn engine_port() -> u16 {
    39301
}

/// Why there is no section.
#[derive(Debug, thiserror::Error)]
pub enum SectionError {
    #[error("{}: {source}", .path.display())]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("the site file: {0}")]
    Syntax(#[from] toml::de::Error),
    #[error("[server]: `mix` has {0:?} twice")]
    Twice(Fader),
    #[error("[server.https]: {0:?} is no public name")]
    Name(String),
    #[error("[fohmixer]: {0}")]
    Fohmixer(#[from] live::SiteError),
    #[error("[hall.rider]: {0}")]
    Rider(#[from] astack_core::SettingError),
}

/// All the sections.
#[derive(Clone, Debug, PartialEq)]
pub struct Site {
    pub server: Section,
    /// Without it nothing is there for fohmixer.
    pub fohmixer: Option<live::Section>,
    /// Without it nobody knows what goes on in the hall.
    pub hall: Option<hall::Section>,
}

#[derive(Deserialize)]
struct File {
    server: Option<Section>,
    fohmixer: Option<live::Section>,
    hall: Option<hall::Section>,
}

impl Site {
    /// Reads the file at `path`. Without the section `[server]` everything of
    /// it is as usual.
    ///
    /// # Errors
    ///
    /// Fails when the file cannot be read or says something unknown.
    pub fn read(path: &Path) -> Result<Self, SectionError> {
        let text = std::fs::read_to_string(path).map_err(|source| SectionError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        let File {
            server,
            fohmixer,
            mut hall,
        } = toml::from_str(&text)?;
        let mut server = match server {
            Some(section) => section,
            None => toml::from_str("")?,
        };
        let folder = path.parent().unwrap_or(Path::new(""));
        let hall_token = hall.as_mut().map(|hall| &mut hall.token_file);
        let ours = [&mut server.token_file, &mut server.surface_key_file];
        for file in ours.into_iter().flatten().chain(hall_token) {
            *file = folder.join(&*file);
        }
        let name = server.https.as_ref().map(|https| &https.name);
        if let Some(name) = name.filter(|name| !wstack_https::is_public(name)) {
            return Err(SectionError::Name(name.clone()));
        }
        let mix = &server.mix;
        if let Some(twice) = (1..mix.len()).find(|&nth| mix[..nth].contains(&mix[nth])) {
            return Err(SectionError::Twice(mix[twice].clone()));
        }
        if let Some(section) = &hall {
            Rider::new(&section.rider)?;
        }
        if let Some(section) = &fohmixer {
            section.check()?;
        }
        Ok(Self {
            server,
            fohmixer,
            hall,
        })
    }
}

impl Section {
    /// The token, when there is to be one.
    pub(crate) fn token(&self) -> std::io::Result<Option<String>> {
        secret(self.token_file.as_deref())
    }

    /// The key of the surfaces, when there are to be any.
    pub(crate) fn surface_key(&self) -> std::io::Result<Option<Keys>> {
        let key = secret(self.surface_key_file.as_deref())?;
        let keys = key.map(|key| Keys::new(key, None)).transpose();
        keys.map_err(std::io::Error::other)
    }
}

/// What the file says, without the end of its line.
fn secret(file: Option<&Path>) -> std::io::Result<Option<String>> {
    let Some(file) = file else {
        return Ok(None);
    };
    let secret = std::fs::read_to_string(file)?.trim().to_owned();
    if secret.is_empty() {
        return Err(std::io::Error::other("it is empty"));
    }
    Ok(Some(secret))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Result<Section, SectionError> {
        site(text).map(|site| site.server)
    }

    fn site(text: &str) -> Result<Site, SectionError> {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("site.toml");
        std::fs::write(&file, text).unwrap();
        std::fs::write(folder.path().join("token"), " secret\n").unwrap();
        std::fs::write(folder.path().join("empty"), "\n").unwrap();
        let site = Site::read(&file)?;
        if site.server.token_file.is_some() {
            let token = site.server.token().ok().flatten();
            assert_eq!(token.as_deref(), Some("secret"));
        }
        Ok(site)
    }

    #[test]
    fn everything_has_a_usual_value() {
        let usual = read("[mixer]\nrate = 1").unwrap();
        assert_eq!((usual.port, usual.engine_port), (8490, 39301));
        assert!(usual.start_engine.is_empty());
        assert_eq!(usual.token().unwrap(), None);
        let said = read("[server]\nport = 80\ntoken_file = \"token\"").unwrap();
        assert_eq!(said.port, 80);
    }

    #[test]
    fn fohmixer_is_there_when_the_file_says_so() {
        assert_eq!(site("[server]\nport = 80").unwrap().fohmixer, None);
        let said = site("[fohmixer]\nport = 39104").unwrap();
        assert_eq!(said.fohmixer.unwrap().port, 39104);
        let track = "[[fohmixer.track]]\nstrip = \"a\"\nname = \"A\"\n";
        let error = site(&format!("[fohmixer]\nport = 1\n{track}{track}")).unwrap_err();
        assert!(error.to_string().starts_with("[fohmixer]: two"), "{error}");
    }

    #[test]
    fn the_page_shows_the_faders_that_the_file_names() {
        assert!(read("").unwrap().mix.is_empty());
        let mix = |more| {
            read(&format!(
                "[server]\nmix = [{{ strip = \"b\" }}, {{ submaster = \"a\" }}, {more}]"
            ))
        };
        let (strip, whole) = (
            |id: &str| Fader::Strip(id.into()),
            Fader::Submaster("a".into()),
        );
        // A strip and a submaster of the same name are two faders.
        let said = mix("{ strip = \"a\" }").unwrap().mix;
        assert_eq!(said, [strip("b"), whole, strip("a")]);
        let error = mix("{ strip = \"b\" }").unwrap_err().to_string();
        assert_eq!(error, "[server]: `mix` has Strip(\"b\") twice");
    }

    #[test]
    fn the_hall_is_heard_when_the_file_says_where() {
        assert_eq!(site("").unwrap().hall, None);
        let text = "[hall]\nhub = \"foh:8480\"\ntoken_file = \"token\"\n";
        let hall = site(text).unwrap().hall.unwrap();
        assert_eq!((hall.hub.as_str(), &hall.speech), ("foh:8480", &None));
        // Beside the site file.
        assert!(hall.token_file.is_absolute() && hall.token_file.ends_with("token"));
        assert_eq!(hall.rider.most_db, 20.0);
        let led = site(&format!("{text}speech = \"hands\"\n")).unwrap();
        assert_eq!(led.hall.unwrap().speech.as_deref(), Some("hands"));
        let rider = "[hall.rider]\nspeech = { from_lufs = -20, to_lufs = -18 }\n\
                     music = { from_lufs = -15, to_lufs = -13 }\nmost_db = 21\n";
        let error = site(&format!("{text}{rider}")).unwrap_err().to_string();
        assert!(error.starts_with("[hall.rider]: "), "{error}");
    }

    #[test]
    fn what_cannot_be_is_refused() {
        let error = read("[server]\nprt = 80").unwrap_err().to_string();
        assert!(error.contains("prt"), "{error}");
        let error = Site::read(Path::new("no such file")).unwrap_err();
        assert!(error.to_string().starts_with("no such file: "));
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("empty");
        std::fs::write(&file, "\n").unwrap();
        let section = Section {
            token_file: Some(file),
            ..read("").unwrap()
        };
        section.token().unwrap_err();
    }
}
