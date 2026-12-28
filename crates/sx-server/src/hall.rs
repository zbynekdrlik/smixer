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
use sx_proto::{Desk, SourceId, StripView};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::time::{MissedTickBehavior, interval, timeout};

use crate::engine::Engine;
use crate::helpers::ride;

/// Without a word for so long nobody knows what goes on.
const SILENT: Duration = Duration::from_secs(5);
/// Between two tries to connect.
const AGAIN: Duration = Duration::from_secs(2);
/// The longest word, in bytes.
const LONGEST: usize = 65_536;
const PATH: &str = "/api/happening";
/// Somebody who is the only one to be heard for so many seconds has the word.
const TURN: u32 = 3;
/// Turns of no more seconds than this, and no further apart, are one conversation:
/// a sermon with an interpreter.
const TALK: u32 = 60;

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
    /// The submaster of those who speak in the hall. What comes to its devices
    /// is made louder or softer, so that speech is as loud in the stream as the
    /// rider's settings say; without it nothing is turned here.
    #[serde(default)]
    pub speech: Option<String>,
    /// The microphones that both know.
    #[serde(default, rename = "microphone")]
    pub microphones: Vec<Microphone>,
    /// The strips here whose sound the hall's loudspeakers play too, and the hub
    /// says nothing of: films, songs from a computer. Every open microphone
    /// hears them.
    #[serde(default)]
    pub played: Vec<String>,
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
    /// The hub has just said this.
    #[cfg(test)]
    pub fn saying(said: Happening) -> Self {
        Self {
            said: Some((Instant::now(), said)),
            fault: None,
        }
    }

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

    /// The microphones that are heard while somebody speaks. One of several may only
    /// hear another one.
    pub fn microphones(&self, now: Instant) -> Vec<&HappeningSource> {
        let said = self.at(now).filter(|it| it.kind == HappeningKind::Speech);
        let all = said.into_iter().flat_map(|it| &it.speech);
        all.filter(|one| one.sounds).collect()
    }
}

/// A microphone that had the word.
#[derive(Debug)]
struct Had {
    microphone: HappeningSource,
    /// For so many seconds it was the only one to be heard, the last time.
    held: u32,
    /// For so many seconds it was not heard since.
    away: u32,
}

/// Whose turn it is to speak.
#[derive(Debug, Default)]
pub struct Turn {
    /// Those who had it lately; the last one has it now.
    had: Vec<Had>,
    /// Whether anybody ever had it.
    is_begun: bool,
    /// Another one that is the only one to be heard, and for how many seconds.
    next: Option<HappeningSource>,
    lasts: u32,
}

impl Turn {
    /// Once a second, with the microphones that are heard. Whether somebody has the
    /// word from now on who is no part of the conversation so far. A word from
    /// elsewhere in between, and a second in which none is heard or several are,
    /// change nothing.
    pub fn second(&mut self, heard: &[&HappeningSource]) -> bool {
        let is = |one: &HappeningSource, other: &HappeningSource| {
            (&one.instance, &one.label) == (&other.instance, &other.label)
        };
        for one in &mut self.had {
            let is_heard = heard.iter().any(|it| is(it, &one.microphone));
            one.away = if is_heard { 0 } else { one.away + 1 };
        }
        self.had.retain(|one| one.away <= TALK);
        let [heard] = heard else {
            return false;
        };
        if let Some(now) = self.had.last_mut().filter(|it| is(&it.microphone, heard)) {
            now.held = now.held.saturating_add(1);
            self.next = None;
            return false;
        }
        if !self.next.as_ref().is_some_and(|it| is(it, heard)) {
            self.next = Some((*heard).clone());
            self.lasts = 0;
        }
        self.lasts += 1;
        if self.lasts < TURN {
            return false;
        }
        self.next = None;
        let was = self.had.iter().position(|it| is(&it.microphone, heard));
        let was = was.map(|place| self.had.remove(place));
        self.had.push(Had {
            microphone: (*heard).clone(),
            held: TURN,
            away: 0,
        });
        // The first one takes it from nobody.
        std::mem::replace(&mut self.is_begun, true) && was.is_none_or(|it| it.held > TALK)
    }
}

/// Why no microphone is the only one that somebody speaks into.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
enum Nobody {
    #[error("the hall does not say anything")]
    Unknown,
    #[error("nobody speaks")]
    Speaks,
    #[error("several are open, or may be: {0}")]
    Several(String),
    #[error("something is played, and every open one hears it")]
    Played,
    #[error("{0:?} does not come here")]
    Elsewhere(String),
}

/// The sources here of the one microphone that somebody speaks into. None while
/// a second one is open, which may only hear the first, and while something is
/// played, here (`plays`) or by the band.
fn alone(
    said: &Happening,
    microphones: &[Microphone],
    plays: bool,
) -> Result<Vec<SourceId>, Nobody> {
    // Of one whose mixer is away nobody knows.
    let open = said.speech.iter().filter(|one| one.open != Some(false));
    let open: Vec<_> = open.collect();
    if plays || said.kind == HappeningKind::Music || said.music.iter().any(|it| it.sounds) {
        return Err(Nobody::Played);
    }
    let one = match open.as_slice() {
        [] => return Err(Nobody::Speaks),
        [one] => one,
        several => {
            let names: Vec<_> = several.iter().map(|one| one.label.as_str()).collect();
            return Err(Nobody::Several(names.join(", ")));
        }
    };
    if said.kind != HappeningKind::Speech || !one.sounds {
        return Err(Nobody::Speaks);
    }
    let here = microphones
        .iter()
        .filter(|it| (&it.instance, &it.label) == (&one.instance, &one.label));
    let here = here.map(|it| SourceId {
        strip: it.strip.clone(),
        source: it.source.clone(),
    });
    let here: Vec<_> = here.collect();
    if here.is_empty() {
        return Err(Nobody::Elsewhere(one.label.clone()));
    }
    Ok(here)
}

/// Tells the engine once a second which microphone somebody speaks into alone,
/// for ever.
pub async fn tell(
    engine: Arc<Engine>,
    hall: watch::Receiver<Hall>,
    microphones: Vec<Microphone>,
    played: Vec<String>,
    speech: Option<String>,
) {
    let mut second = interval(Duration::from_secs(1));
    second.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut before = Err(Nobody::Unknown);
    let mut unknown = Vec::new();
    let mut desk = None;
    loop {
        second.tick().await;
        let now = Instant::now();
        let is = {
            let hall = hall.borrow();
            let said = hall.at(now);
            if let Some(said) = said {
                name_unknown(said, &microphones, &mut unknown);
            }
            let plays = engine.sounds(&played, now);
            said.map_or(Err(Nobody::Unknown), |said| {
                alone(said, &microphones, plays)
            })
        };
        if is != before {
            match &is {
                Ok(sources) => tracing::info!(?sources, "one microphone is spoken into alone"),
                Err(why) => tracing::info!(%why, "no microphone is spoken into alone"),
            }
        }
        // That there is none is said once: it is nothing that must be kept up.
        if is.is_ok() || before.is_ok() {
            engine.tell_alone(is.clone().unwrap_or_default());
        }
        before = is;
        // The names stand in the site file, and the mixer may be another one now.
        let there = engine.look(|told| told.desk.clone());
        if there != desk {
            for what in there
                .iter()
                .flat_map(|desk| missing(desk, &microphones, &played, speech.as_ref()))
            {
                tracing::error!(what, "the site file names what the mixer does not have");
            }
            desk = there;
        }
    }
}

/// What the site file names for the hall and `desk` does not have.
fn missing(
    desk: &Desk,
    microphones: &[Microphone],
    played: &[String],
    speech: Option<&String>,
) -> Vec<String> {
    let strip = |id: &String| desk.strips.iter().find(|strip| strip.id == *id);
    let microphones = microphones.iter().filter(|it| {
        let has = |strip: &StripView| strip.sources.iter().any(|one| one.id == it.source);
        !strip(&it.strip).is_some_and(has)
    });
    let microphones =
        microphones.map(|it| format!("the source {:?} of the strip {:?}", it.source, it.strip));
    let played = played.iter().filter(|id| strip(id).is_none());
    let played = played.map(|id| format!("the strip {id:?}"));
    let speech = speech.filter(|id| !desk.submasters.iter().any(|it| it.id == **id));
    let speech = speech.map(|id| format!("the submaster {id:?}"));
    microphones.chain(played).chain(speech).collect()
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
    use sx_proto::SubmasterView;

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
        let speaks = |label: &str,
                      others: &[HappeningSource],
                      change: fn(&mut Happening)|
         -> Result<Vec<String>, Nobody> {
            let mut said = said(HappeningKind::Speech);
            said.speech.push(source(label, Some(true), true));
            said.speech.extend_from_slice(others);
            said.music.push(source("Band", Some(true), false));
            change(&mut said);
            let strips = alone(&said, &ours, false)?.into_iter();
            Ok(strips.map(|it| it.strip).collect::<Vec<_>>())
        };
        let closed = source("H3", Some(false), false);
        let closed = [closed.clone(), closed];
        let strips = |all: &[&str]| Ok(all.iter().map(|it| (*it).to_owned()).collect::<Vec<_>>());
        assert_eq!(speaks("H1", &closed[..1], |_| ()), strips(&["one", "sync"]));
        assert_eq!(speaks("H2", &closed, |_| ()), strips(&["two"]));
        let elsewhere = Err(Nobody::Elsewhere("H3".into()));
        assert_eq!(speaks("H3", &[], |_| ()), elsewhere);
        // A second one is open, or may be.
        for open in [Some(true), None] {
            let several = Err(Nobody::Several("H1, H3".into()));
            assert_eq!(speaks("H1", &[source("H3", open, false)], |_| ()), several);
        }
        let others: [(fn(&mut Happening), _); 5] = [
            (|said| said.kind = HappeningKind::Music, Nobody::Played),
            (|said| said.kind = HappeningKind::None, Nobody::Speaks),
            (|said| said.music[0].sounds = true, Nobody::Played),
            (|said| said.speech[0].sounds = false, Nobody::Speaks),
            (|said| said.speech.clear(), Nobody::Speaks),
        ];
        for (change, why) in others {
            assert_eq!(speaks("H1", &[], change), Err(why));
        }
        // A film is played here.
        let mut one = said(HappeningKind::Speech);
        one.speech.push(source("H1", Some(true), true));
        assert!(alone(&one, &ours, false).is_ok());
        assert_eq!(alone(&one, &ours, true), Err(Nobody::Played));
    }

    #[test]
    fn whose_turn_it_is() {
        let at = |label: &str| HappeningSource {
            instance: "pa".into(),
            label: label.into(),
            open: Some(true),
            sounds: true,
        };
        // Who is heard in each second: a letter for each one alone, a dash for
        // nobody, an asterisk for A and B at a time.
        let turns = |heard: &str| -> String {
            let mut turn = Turn::default();
            let one = |second: char| {
                let heard = match second {
                    '-' => Vec::new(),
                    '*' => vec![at("A"), at("B")],
                    one => vec![at(&one.to_string())],
                };
                turn.second(&heard.iter().collect::<Vec<_>>())
            };
            let turns = heard.chars().map(one);
            turns.map(|it| if it { '!' } else { '.' }).collect()
        };
        for (heard, is) in [
            ("AAAAAA", "......"),
            ("AAABBBB", ".....!."),
            // Not after a word, and not after two words in one.
            ("AAABBAABB", "........."),
            ("AAABBCBB", "........"),
            // Gaps between the words do not count.
            ("AAA-B-B--B-B", ".........!.."),
            ("AAA*B*B**B*B", ".........!.."),
            ("AAABBBCCC", ".....!..!"),
            // Whoever had it lately is a part of it.
            ("AAABBBAAABBBCCCABC", ".....!........!..."),
        ] {
            assert_eq!(turns(heard), is, "{heard}");
        }
        let talk = TALK as usize;
        let ends = |parts: &[(&str, usize)]| {
            let heard: String = parts
                .iter()
                .map(|(who, times)| who.repeat(*times))
                .collect();
            let turns = turns(&heard);
            turns[turns.len() - 3..].to_owned()
        };
        // Not for so long.
        assert_eq!(ends(&[("A", 9), ("B", talk), ("A", 3)]), "...");
        assert_eq!(ends(&[("A", 9), ("B", talk + 1), ("A", 3)]), "..!");
        assert_eq!(
            ends(&[("A", 9), ("B", 9), ("-", talk - 9), ("A", 3)]),
            "..."
        );
        assert_eq!(
            ends(&[("A", 9), ("B", 9), ("-", talk - 8), ("A", 3)]),
            "..!"
        );
        // It is not away while it is heard with another one.
        assert_eq!(ends(&[("A", 9), ("*", talk + 1), ("A", 3)]), "...");
        assert_eq!(
            ends(&[("A", 9), ("B", 9), ("*", talk + 1), ("A", 3)]),
            "..."
        );
        // Nor after it held a speech, whoever asked something in between.
        assert_eq!(ends(&[("A", talk), ("B", 9), ("A", 3)]), "...");
        assert_eq!(ends(&[("A", talk + 1), ("B", 9), ("A", 3)]), "..!");
        assert_eq!(ends(&[("A", talk + 1), ("B", 2), ("A", 3)]), "...");
        // Two mixers may have one of the same name.
        let mut turn = Turn::default();
        let other = HappeningSource {
            instance: "band".into(),
            ..at("A")
        };
        assert!((0..9).all(|_| !turn.second(&[&at("A")])));
        assert!((0..3).any(|_| turn.second(&[&other])));
    }

    #[test]
    fn the_microphones_that_are_heard() {
        let source = |label: &str, sounds| HappeningSource {
            instance: "pa".into(),
            label: label.into(),
            open: Some(true),
            sounds,
        };
        let is = |kind, speech: &[(&str, bool)]| {
            let speech = speech.iter().map(|(label, sounds)| source(label, *sounds));
            let hall = Hall::saying(Happening {
                speech: speech.collect(),
                ..said(kind)
            });
            let heard = hall.microphones(Instant::now());
            heard.iter().map(|it| it.label.clone()).collect::<String>()
        };
        let speech = HappeningKind::Speech;
        let two = [("A", false), ("B", true)];
        assert_eq!(is(speech, &two), "B");
        assert_eq!(is(speech, &[("A", true), ("B", true)]), "AB");
        assert_eq!(is(speech, &[("A", false)]), "");
        assert_eq!(is(HappeningKind::Music, &two), "");
        assert!(Hall::default().microphones(Instant::now()).is_empty());
    }

    #[test]
    fn what_the_mixer_does_not_have_is_named() {
        let desk = Desk {
            strips: vec![StripView {
                id: "one".into(),
                sources: vec![sx_proto::SourceView {
                    id: "cable".into(),
                    ..Default::default()
                }],
                ..StripView::default()
            }],
            ..Desk::default()
        };
        let here = |strip: &str, source: &str| Microphone {
            instance: "pa".into(),
            label: "H1".into(),
            strip: strip.into(),
            source: source.into(),
        };
        let ours = [
            here("one", "cable"),
            here("one", "air"),
            here("two", "cable"),
        ];
        assert_eq!(
            missing(
                &desk,
                &ours,
                &["one".into(), "film".into()],
                Some(&"hall".into())
            ),
            [
                r#"the source "air" of the strip "one""#,
                r#"the source "cable" of the strip "two""#,
                r#"the strip "film""#,
                r#"the submaster "hall""#,
            ]
        );
        let there = Desk {
            submasters: vec![SubmasterView {
                id: "hall".into(),
                ..Default::default()
            }],
            ..Desk::default()
        };
        assert!(missing(&there, &[], &[], Some(&"hall".into())).is_empty());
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
