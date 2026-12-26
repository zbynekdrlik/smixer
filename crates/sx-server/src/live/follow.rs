//! Keeps the faders of Ableton Live and those of smixer the same, as long as
//! both mix the same sources: to compare them, and so that Live is a way back.
//!
//! The control script in Live serves many at once. This is one more beside
//! fohmixer's hub: it asks for the volume, the mute and the pan of every track
//! that the site file names, and is told each change of them. Whoever has the
//! hub leads. As long as the hub is at Live, the engine does what is done
//! there, and in Live nothing is changed. While it is here, Live is given what
//! is done here.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::time::Duration;

use fohmixer_proto::path::escape_name;
use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use sx_proto::Fader;
use tokio::net::TcpStream;
use tokio::time::{Instant, MissedTickBehavior, interval, timeout, timeout_at};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{WebSocketStream, client_async};

use super::Live;
use super::moment::change;
use super::set::Is;
use super::site::Track;
use crate::lock;

/// Who moves a fader, in the engine's log.
const WHO: &str = "Live";
/// How long until it is tried again.
const AGAIN: Duration = Duration::from_secs(1);
/// The script says something ten times a second.
const SILENT: Duration = Duration::from_secs(5);
/// How often Live is given what is new, at most.
const PACE: Duration = Duration::from_millis(100);
/// A volume that is no further away is the same: 0.02 dB. The place of a fader
/// that somebody moved on smixer's page is worked out of its dB.
const HAIR: f64 = 0.0005;

/// Why Live is not followed any more.
#[derive(Debug, thiserror::Error)]
enum Ended {
    #[error("{0}")]
    Connection(#[from] tokio_tungstenite::tungstenite::Error),
    #[error("it says nothing")]
    Silent,
    #[error("it is gone")]
    Gone,
    #[error("that is a smixer, not Live")]
    Smixer,
    #[error("a track is there no more")]
    Track,
}

/// Something in Live that is followed: what it stands for, and where it is.
struct Followed {
    is: Is,
    property: &'static str,
    target: String,
}

fn followed(tracks: &[Track]) -> Vec<Followed> {
    let mut all = Vec::new();
    for track in tracks {
        let target = format!("live_set tracks[name={}]", escape_name(&track.name));
        all.push(Followed {
            is: Is::Volume(Some(track.of.clone())),
            property: "value",
            target: format!("{target} mixer_device volume"),
        });
        if let Fader::Strip(strip) = &track.of {
            all.push(Followed {
                is: Is::Pan(Some(strip.clone())),
                property: "value",
                target: format!("{target} mixer_device panning"),
            });
        }
        all.push(Followed {
            is: Is::Mute(track.of.clone()),
            property: "mute",
            target,
        });
    }
    all
}

/// Goes with Live, or has Live go with smixer, for ever; for ever nothing when
/// the site file does not ask for it.
pub(super) async fn follow(live: &Live) {
    let Some(port) = live.section.follow else {
        return std::future::pending().await;
    };
    let followed = followed(&live.section.tracks);
    let mut last = String::new();
    loop {
        let ended = match listen(live, &followed, port).await {
            Ok(never) => match never {},
            Err(ended) => ended.to_string(),
        };
        if ended != last {
            tracing::warn!(port, why = ended, "Live is not followed");
            last = ended;
        }
        tokio::time::sleep(AGAIN).await;
    }
}

type Script = WebSocketStream<TcpStream>;

/// The next message of the script, which was heard last at `heard`.
async fn next(script: &mut Script, heard: &mut Instant) -> Result<Value, Ended> {
    loop {
        let message = timeout_at(*heard + SILENT, script.next()).await;
        let message = message.map_err(|_| Ended::Silent)?.ok_or(Ended::Gone)??;
        *heard = Instant::now();
        if let Message::Text(text) = message {
            return Ok(serde_json::from_str(&text).unwrap_or_default());
        }
    }
}

/// Follows or leads until the connection ends.
async fn listen(
    live: &Live,
    followed: &[Followed],
    port: u16,
) -> Result<std::convert::Infallible, Ended> {
    let to = (Ipv4Addr::LOCALHOST, port);
    let stream = TcpStream::connect(to).await;
    let stream = stream.map_err(tokio_tungstenite::tungstenite::Error::Io)?;
    let greeted = timeout(
        SILENT,
        client_async(format!("ws://127.0.0.1:{port}/"), stream),
    )
    .await;
    let (mut script, _) = greeted.map_err(|_| Ended::Silent)??;
    let mut heard = Instant::now();
    let greeting = next(&mut script, &mut heard).await?;
    let version = greeting["data"]["live_version"].as_str();
    if version.is_some_and(|version| version.starts_with(super::set::NAME)) {
        return Err(Ended::Smixer);
    }

    let asks = followed.iter().map(|it| {
        json!({ "target": it.target, "name": "add_listener", "args": { "prop": it.property } })
    });
    let asks = json!({ "uuid": "follow", "commands": asks.collect::<Vec<_>>() });
    script.send(Message::text(asks.to_string())).await?;
    let answers = loop {
        let message = next(&mut script, &mut heard).await?;
        if message["event"] == "result" {
            break message;
        }
    };
    let mut keys = HashMap::<String, usize>::new();
    let mut theirs = vec![Value::Null; followed.len()];
    for (nth, it) in followed.iter().enumerate() {
        let answer = &answers["data"][nth];
        if let Some(key) = answer["data"]["key"].as_str() {
            keys.insert(key.to_owned(), nth);
            theirs[nth] = answer["data"]["value"].clone();
        } else {
            let why = answer["error"].as_str().unwrap_or_default();
            tracing::error!(target = it.target, why, "Live has nothing to follow there");
        }
    }
    tracing::info!(port, version, values = keys.len(), "Live is followed");

    let mut faders = Faders {
        live,
        followed,
        theirs,
        given: None,
    };
    let mut mixes = live.engine.mixes();
    // Only once the engine has done what Live said.
    let mut mixing = *mixes.borrow_and_update();
    // A Live that comes back while smixer leads has the faders of its file.
    if mixing && !live.is_asked() {
        faders.tell_all().await;
    }
    let mut pace = interval(PACE);
    pace.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // Since when Live owes an answer to what it was given.
    let mut owes: Option<Instant> = None;
    loop {
        tokio::select! {
            // Before anything is written, what was heard counts.
            biased;
            message = next(&mut script, &mut heard) => {
                let message = message?;
                if message["event"] == "result" {
                    owes = None;
                    refused(&message["data"]);
                }
                if message["event"] != "values" {
                    continue;
                }
                for item in message["data"].as_array().into_iter().flatten() {
                    let Some(nth) = item["key"].as_str().and_then(|key| keys.get(key)) else {
                        continue;
                    };
                    if item.get("error").is_some() {
                        return Err(Ended::Track);
                    }
                    faders.hear(*nth, &item["value"]).await;
                }
            }
            changed = mixes.changed() => {
                changed.map_err(|_| Ended::Gone)?;
                // One that begins to mix knows only what it kept.
                mixing = *mixes.borrow_and_update();
                if mixing {
                    faders.tell_all().await;
                }
            }
            _ = pace.tick() => {
                if let Some(since) = owes {
                    if since.elapsed() >= SILENT {
                        return Err(Ended::Silent);
                    }
                    continue;
                }
                let news = faders.news(mixing && live.is_asked());
                if !news.is_empty() {
                    let news = json!({ "uuid": "lead", "commands": news }).to_string();
                    let sent = timeout(SILENT, script.send(Message::text(news))).await;
                    sent.map_err(|_| Ended::Silent)??;
                    owes = Some(Instant::now());
                }
            }
        }
    }
}

/// Says what Live did not take. It is not tried again before the fader moves.
fn refused(answers: &Value) {
    for answer in answers.as_array().into_iter().flatten() {
        if answer["ok"] != true {
            let why = answer["error"].as_str().unwrap_or_default();
            tracing::error!(why, "Live does not take a fader of smixer");
        }
    }
}

/// The faders that both have.
struct Faders<'a> {
    live: &'a Live,
    followed: &'a [Followed],
    /// What Live said last; nothing for what it does not have.
    theirs: Vec<Value>,
    /// What Live was given last, while smixer leads.
    given: Option<Vec<Value>>,
}

impl Faders<'_> {
    /// Live says a value.
    async fn hear(&mut self, nth: usize, value: &Value) {
        self.theirs[nth] = value.clone();
        // A hub that has just gone may be at Live already. What Live says then
        // may still be what it was given.
        let is_ours = |given: &Vec<Value>| self.live.is_asked() || !is_another(&given[nth], value);
        if !self.given.as_ref().is_some_and(is_ours) {
            self.tell(nth).await;
        }
    }

    /// Has the engine do everything that Live says.
    async fn tell_all(&mut self) {
        // Then both are compared anew.
        self.given = None;
        for nth in 0..self.followed.len() {
            if !self.theirs[nth].is_null() {
                self.tell(nth).await;
            }
        }
    }

    /// Has the engine do what was done in Live. While it does not mix it would
    /// refuse it; it is told when it does.
    async fn tell(&self, nth: usize) {
        let (it, value) = (&self.followed[nth], &self.theirs[nth]);
        let change = match change(it.property, &it.is, value) {
            Ok(change) => change,
            Err(why) => {
                tracing::error!(target = it.target, %value, %why, "Live says something unknown");
                return;
            }
        };
        let engine = &self.live.engine;
        if !*engine.mixes().borrow() {
            return;
        }
        if let Some((fader, volume, db)) = change.volume {
            // So that the fader has the very place it has in Live.
            lock(&self.live.written).remember(fader, volume, db);
        }
        if let Err(why) = engine.ask(WHO, change.command).await {
            tracing::error!(target = it.target, %value, why, "the engine does not follow Live");
        }
    }

    /// The commands that give Live what is new here; none while Live leads.
    /// Only what changes here is given: a fader that somebody moves in Live, or
    /// that Live rounds, is not fought over.
    fn news(&mut self, leads: bool) -> Vec<Value> {
        if !leads {
            if self.given.take().is_some() {
                tracing::info!("smixer goes with Live");
            }
            return Vec::new();
        }
        let Some((set, moment)) = self.live.now() else {
            return Vec::new();
        };
        let begins = self.given.is_none();
        let given = self.given.get_or_insert_with(|| self.theirs.clone());
        let written = lock(&self.live.written);
        let mut news = Vec::new();
        for (it, given) in self.followed.iter().zip(given) {
            let ours = moment.read(&set, &written, &it.is);
            if is_another(given, &ours) {
                news.push(json!({
                    "target": it.target,
                    "name": "set_prop",
                    "args": { "prop": it.property, "value": ours },
                }));
                *given = ours;
            }
        }
        if begins {
            tracing::info!(values = news.len(), "Live goes with smixer");
        }
        news
    }
}

/// Whether two values are more than a hair apart. What Live does not have is
/// never another one.
fn is_another(theirs: &Value, ours: &Value) -> bool {
    let number = |value: &Value| value.as_f64().or_else(|| value.as_bool().map(f64::from));
    let both = number(theirs).zip(number(ours));
    both.is_some_and(|(theirs, ours)| (theirs - ours).abs() > HAIR)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hair_is_no_difference() {
        let is = |theirs: Value, ours: Value| is_another(&theirs, &ours);
        assert!(!is(json!(0.6), json!(0.6004)));
        assert!(is(json!(0.6), json!(0.6006)));
        assert!(is(json!(0.6), json!(0.5994)));
        assert!(is(json!(false), json!(true)));
        assert!(!is(json!(true), json!(true)));
        // Live says a mute as a number, too.
        assert!(!is(json!(1), json!(true)));
        assert!(!is(Value::Null, json!(0.6)));
        assert!(!is(Value::Null, json!(true)));
    }
}
