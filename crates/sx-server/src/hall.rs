//! What goes on in the hall, as fohmixer's hub there tells it: somebody speaks,
//! the band plays, or neither.
//!
//! One connection is kept, on which the hub says it every second and at every
//! change. Whoever asks here gets the newest word, or nothing when that one is
//! too old: nobody knows then, and nothing is guessed.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use astack_rider::{Kind, RiderSettings};
use fohmixer_proto::happening::{Happening, HappeningKind};
use http_body_util::{BodyExt as _, Empty};
use hyper::body::Bytes;
use hyper::client::conn::http1;
use hyper::{Request, StatusCode, header};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::time::timeout;

use crate::ride;

/// Without a word for so long nobody knows what goes on.
const SILENT: Duration = Duration::from_secs(5);
/// Between two tries to connect.
const AGAIN: Duration = Duration::from_secs(2);
/// The longest word, in bytes.
const LONGEST: usize = 65_536;
const PATH: &str = "/api/happening";

/// Where the hub of the hall is, and what a rider would be set to that hears it.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Section {
    /// Its name or address, and the port.
    pub hub: String,
    /// A file with the token that opens it.
    pub token_file: PathBuf,
    #[serde(default = "ride::usual")]
    pub rider: RiderSettings,
}

/// Why the hub is not heard.
#[derive(Debug, thiserror::Error)]
enum Fault {
    #[error("the token cannot be read: {0}")]
    Token(std::io::Error),
    #[error("the token is not one")]
    NoToken,
    #[error("it is not reached: {0}")]
    Away(std::io::Error),
    #[error("it does not know the token")]
    Refused,
    #[error("it answers {0}")]
    Answer(StatusCode),
    #[error("the connection broke off: {0}")]
    Broken(#[from] hyper::Error),
    #[error("it says nothing")]
    Silent,
    #[error("what it says is not understood: {0}")]
    Json(#[from] serde_json::Error),
    #[error("it says too much at once")]
    TooLong,
    #[error("it has ended")]
    Ended,
}

/// The newest word of the hub.
#[derive(Clone, Debug, Default)]
pub struct Hall {
    said: Option<(Instant, Happening)>,
    /// Why there is no newer one.
    pub fault: Option<String>,
}

impl Hall {
    /// What goes on at `now`; nothing while nobody knows.
    pub fn at(&self, now: Instant) -> Option<&Happening> {
        let (when, said) = self.said.as_ref()?;
        (now.duration_since(*when) < SILENT).then_some(said)
    }

    /// Who is to be led: nobody in a pause, and while nobody knows.
    pub fn kind(&self, now: Instant) -> Option<Kind> {
        match self.at(now)?.kind {
            HappeningKind::Speech => Some(Kind::Speech),
            HappeningKind::Music => Some(Kind::Music),
            HappeningKind::None => None,
        }
    }
}

/// The words in a stream of server-sent events: what stands behind `data:`.
#[derive(Default)]
struct Words(Vec<u8>);

impl Words {
    /// Takes what came. `word` gets every line that is whole now.
    fn take(
        &mut self,
        came: &[u8],
        mut word: impl FnMut(&[u8]) -> Result<(), Fault>,
    ) -> Result<(), Fault> {
        for part in came.split_inclusive(|byte| *byte == b'\n') {
            if self.0.len() + part.len() > LONGEST {
                return Err(Fault::TooLong);
            }
            self.0.extend_from_slice(part);
            if part.ends_with(b"\n") {
                let line = std::mem::take(&mut self.0);
                if let Some(data) = line.trim_ascii_end().strip_prefix(b"data:") {
                    word(data)?;
                }
            }
        }
        Ok(())
    }
}

/// Listens to the hub for ever.
pub async fn listen(section: Section, hall: watch::Sender<Hall>) {
    loop {
        let Err(fault) = hear(&section, &hall).await;
        let why = fault.to_string();
        hall.send_if_modified(|hall| {
            let is_news = hall.fault.as_ref() != Some(&why);
            if is_news {
                tracing::warn!(why, "what goes on in the hall is not known");
                hall.fault = Some(why);
            }
            is_news
        });
        tokio::time::sleep(AGAIN).await;
    }
}

/// Listens on one connection until it is over.
async fn hear(
    section: &Section,
    hall: &watch::Sender<Hall>,
) -> Result<std::convert::Infallible, Fault> {
    // Read each time: a new one needs no new start.
    let token = std::fs::read_to_string(&section.token_file).map_err(Fault::Token)?;
    let request = Request::get(PATH)
        .header(header::HOST, &section.hub)
        .header(header::AUTHORIZATION, format!("Bearer {}", token.trim()))
        .body(Empty::<Bytes>::new())
        .map_err(|_| Fault::NoToken)?;
    let stream = timeout(SILENT, TcpStream::connect(&section.hub)).await;
    let stream = stream.map_err(|_| Fault::Silent)?.map_err(Fault::Away)?;
    let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await?;
    let said = async {
        let answer = timeout(SILENT, sender.send_request(request)).await;
        let mut answer = answer.map_err(|_| Fault::Silent)??;
        match answer.status() {
            StatusCode::OK => {}
            StatusCode::UNAUTHORIZED => return Err(Fault::Refused),
            other => return Err(Fault::Answer(other)),
        }
        let mut words = Words::default();
        loop {
            let frame = timeout(SILENT, answer.frame()).await;
            let frame = frame.map_err(|_| Fault::Silent)?.ok_or(Fault::Ended)??;
            let Some(came) = frame.data_ref() else {
                continue;
            };
            words.take(came, |word| {
                let said: Happening = serde_json::from_slice(word)?;
                hall.send_modify(|hall| {
                    if hall.said.is_none() || hall.fault.is_some() {
                        tracing::info!(kind = ?said.kind, "it is known what goes on in the hall");
                    }
                    *hall = Hall {
                        said: Some((Instant::now(), said)),
                        fault: None,
                    };
                });
                Ok(())
            })?;
        }
    };
    tokio::pin!(connection);
    tokio::select! {
        said = said => said,
        ended = &mut connection => Err(ended.map_or_else(Fault::Broken, |()| Fault::Ended)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fohmixer_proto::happening::HappeningSource;

    fn said(kind: HappeningKind) -> Happening {
        Happening {
            kind,
            ..Happening::default()
        }
    }

    #[test]
    fn a_word_holds_for_five_seconds() {
        let now = Instant::now();
        let hall = |kind| Hall {
            said: Some((now, said(kind))),
            fault: None,
        };
        let later = |ms| now + Duration::from_millis(ms);
        assert_eq!(Hall::default().kind(now), None);
        assert_eq!(hall(HappeningKind::Music).kind(now), Some(Kind::Music));
        let speech = hall(HappeningKind::Speech);
        assert_eq!(speech.kind(later(4_999)), Some(Kind::Speech));
        assert_eq!(speech.kind(later(5_000)), None);
        assert!(speech.at(later(5_000)).is_none());
        let pause = hall(HappeningKind::None);
        assert!(pause.kind(now).is_none() && pause.at(now).is_some());
    }

    #[test]
    fn words_are_whole_however_they_come() {
        let mut one = said(HappeningKind::Speech);
        one.speech.push(HappeningSource {
            instance: "mbc".into(),
            label: "Hand1 \u{159}".into(),
            open: Some(true),
            sounds: true,
        });
        let json = serde_json::to_string(&one).unwrap();
        let text = format!("data: {json}\r\n\r\n: still here\n\ndata:{json}\n\nevent: x\n");
        for step in [1, 7, text.len()] {
            let mut words = Words::default();
            let mut heard = Vec::new();
            for part in text.as_bytes().chunks(step) {
                let taken = words.take(part, |word| {
                    heard.push(serde_json::from_slice::<Happening>(word)?);
                    Ok(())
                });
                taken.unwrap();
            }
            assert_eq!(heard, [one.clone(), one.clone()], "{step} bytes at a time");
        }
    }

    #[test]
    fn a_line_without_an_end_is_not_kept_for_ever() {
        let mut words = Words::default();
        let mut take = |len| words.take(&vec![b'x'; len], |_| Ok(()));
        assert!(take(LONGEST).is_ok());
        assert!(matches!(take(1), Err(Fault::TooLong)));
    }
}
