//! What goes on in the hall, as fohmixer's hub there tells it: somebody speaks,
//! the band plays, or neither.
//!
//! One connection is kept, on which the hub says it every second and at every
//! change. Whoever asks here gets the newest word, or nothing when that one is
//! too old: nobody knows then, and nothing is guessed.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use astack_rider::{Kind, RiderSettings};
use fohmixer_proto::happening::{Happening, HappeningKind, HappeningSource};
use http_body_util::{BodyExt as _, Empty};
use hyper::body::Bytes;
use hyper::client::conn::http1;
use hyper::{Request, StatusCode, header};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use sx_proto::SourceId;
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::time::{MissedTickBehavior, interval, timeout};

use crate::engine::Engine;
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
    /// The microphones that both know.
    #[serde(default, rename = "microphone")]
    pub microphones: Vec<Microphone>,
}

/// A microphone of the hall, and a source here that it comes to. One that comes
/// to several is there several times.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Microphone {
    /// How the hub names it.
    pub instance: String,
    pub label: String,
    /// Where it is here.
    pub strip: String,
    pub source: String,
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

/// The sources here of the one microphone that somebody speaks into. None while
/// a second one is open, which may only hear the first, and while the band
/// plays, which every open microphone hears.
fn alone(said: &Happening, microphones: &[Microphone]) -> Vec<SourceId> {
    // Of one whose mixer is away nobody knows.
    let mut open = said.speech.iter().filter(|one| one.open != Some(false));
    let (Some(one), None) = (open.next(), open.next()) else {
        return Vec::new();
    };
    let is_plain = said.kind == HappeningKind::Speech && one.sounds;
    if !is_plain || said.music.iter().any(|it| it.sounds) {
        return Vec::new();
    }
    let here = microphones
        .iter()
        .filter(|it| (&it.instance, &it.label) == (&one.instance, &one.label));
    here.map(|it| SourceId {
        strip: it.strip.clone(),
        source: it.source.clone(),
    })
    .collect()
}

/// Tells the engine once a second which microphone somebody speaks into alone,
/// for ever.
pub async fn tell(engine: Arc<Engine>, hall: watch::Receiver<Hall>, microphones: Vec<Microphone>) {
    let mut second = interval(Duration::from_secs(1));
    second.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut is_told = false;
    let mut unknown = Vec::new();
    loop {
        second.tick().await;
        let sources = {
            let hall = hall.borrow();
            let said = hall.at(Instant::now());
            if let Some(said) = said {
                name_unknown(said, &microphones, &mut unknown);
            }
            said.map_or_else(Vec::new, |said| alone(said, &microphones))
        };
        // That there is none is said once: it is nothing that must be kept up.
        if is_told || !sources.is_empty() {
            is_told = !sources.is_empty();
            engine.tell_alone(sources);
        }
    }
}

/// Writes down, once each, the microphones the hub says nothing of.
fn name_unknown(said: &Happening, microphones: &[Microphone], named: &mut Vec<Microphone>) {
    for it in microphones {
        let is_it =
            |one: &HappeningSource| (&one.instance, &one.label) == (&it.instance, &it.label);
        if !said.speech.iter().any(is_it) && !named.contains(it) {
            let Microphone {
                instance, label, ..
            } = it;
            tracing::error!(instance, label, "the hall knows no such microphone");
            named.push(it.clone());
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
    fn a_microphone_is_alone_when_nothing_else_could_be_heard_in_it() {
        let source = |label: &str, open, sounds| HappeningSource {
            instance: "pa".into(),
            label: label.into(),
            open,
            sounds,
        };
        let here = |label: &str, strip: &str| Microphone {
            instance: "pa".into(),
            label: label.into(),
            strip: strip.into(),
            source: "cable".into(),
        };
        // The first one comes to two strips.
        let ours = [here("H1", "one"), here("H2", "two"), here("H1", "sync")];
        let speaks = |label: &str, others: &[HappeningSource], change: fn(&mut Happening)| {
            let mut said = said(HappeningKind::Speech);
            said.speech.push(source(label, Some(true), true));
            said.speech.extend_from_slice(others);
            said.music.push(source("Band", Some(true), false));
            change(&mut said);
            let strips = alone(&said, &ours).into_iter();
            strips.map(|it| it.strip).collect::<Vec<_>>()
        };
        let closed = source("H3", Some(false), false);
        let closed = [closed.clone(), closed];
        assert_eq!(speaks("H1", &closed[..1], |_| ()), ["one", "sync"]);
        assert_eq!(speaks("H2", &closed, |_| ()), ["two"]);
        let nobody = Vec::<String>::new();
        // One that is not here speaks.
        assert_eq!(speaks("H3", &[], |_| ()), nobody);
        // A second one is open, or may be.
        for open in [Some(true), None] {
            assert_eq!(speaks("H1", &[source("H3", open, false)], |_| ()), nobody);
        }
        let others: [fn(&mut Happening); 5] = [
            |said| said.kind = HappeningKind::Music,
            |said| said.kind = HappeningKind::None,
            |said| said.music[0].sounds = true,
            |said| said.speech[0].sounds = false,
            |said| said.speech.clear(),
        ];
        for change in others {
            assert_eq!(speaks("H1", &[], change), nobody);
        }
    }

    #[test]
    fn a_microphone_the_hall_does_not_know_is_named_once() {
        let mut one = said(HappeningKind::None);
        one.speech.push(HappeningSource {
            instance: "pa".into(),
            label: "H1".into(),
            open: None,
            sounds: false,
        });
        let here = |instance: &str, label: &str| Microphone {
            instance: instance.into(),
            label: label.into(),
            strip: "one".into(),
            source: "cable".into(),
        };
        let ours = [here("pa", "H1"), here("pa", "H2"), here("mbc", "H1")];
        let mut named = Vec::new();
        for _ in 0..2 {
            name_unknown(&one, &ours, &mut named);
            assert_eq!(named, ours[1..]);
        }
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
