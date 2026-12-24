//! What the server reads of the site file: the sections `[server]` and
//! `[fohmixer]`.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::live;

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
    #[error("[fohmixer]: {0}")]
    Fohmixer(#[from] live::SiteError),
}

/// Both sections.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Site {
    pub server: Section,
    /// Without it nothing is there for fohmixer.
    pub fohmixer: Option<live::Section>,
}

#[derive(Deserialize)]
struct File {
    server: Option<Section>,
    fohmixer: Option<live::Section>,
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
        let File { server, fohmixer } = toml::from_str(&text)?;
        let mut server = match server {
            Some(section) => section,
            None => toml::from_str("")?,
        };
        if let (Some(file), Some(folder)) = (&mut server.token_file, path.parent()) {
            *file = folder.join(&*file);
        }
        if let Some(section) = &fohmixer {
            section.check()?;
        }
        Ok(Self { server, fohmixer })
    }
}

impl Section {
    /// The token, when there is to be one.
    pub(crate) fn token(&self) -> std::io::Result<Option<String>> {
        let Some(file) = &self.token_file else {
            return Ok(None);
        };
        let token = std::fs::read_to_string(file)?.trim().to_owned();
        if token.is_empty() {
            return Err(std::io::Error::other("the token is empty"));
        }
        Ok(Some(token))
    }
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
