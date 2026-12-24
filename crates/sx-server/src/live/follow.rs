//! Follows the faders of Ableton Live, as long as both mix the same sources
//! and are compared.
//!
//! The control script in Live serves many at once. This is one more beside
//! fohmixer's hub: it asks for the volume, the mute and the pan of every track
//! that the site file names, is told each change of them, and has the engine do
//! the same. In Live nothing is changed.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::time::Duration;

use fohmixer_proto::path::escape_name;
use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use sx_proto::{Fader, ToPage};
use tokio::net::TcpStream;
use tokio::sync::broadcast::error::RecvError;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{WebSocketStream, client_async};

use super::moment::change;
use super::set::Is;
use super::site::{Section, Track};
use crate::engine::Engine;

/// Who moves a fader, in the engine's log.
const WHO: &str = "Live";
/// How long until it is tried again.
const AGAIN: Duration = Duration::from_secs(1);
/// The script says something ten times a second.
const SILENT: Duration = Duration::from_secs(5);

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

/// Follows Live for ever; for ever nothing when the site file does not ask for
/// it.
pub(super) async fn follow(engine: &Engine, section: &Section) {
    let Some(port) = section.follow else {
        return std::future::pending().await;
    };
    let followed = followed(&section.tracks);
    let mut last = String::new();
    loop {
        let ended = match listen(engine, &followed, port).await {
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

/// The next message of the script.
async fn next(script: &mut Script) -> Result<Value, Ended> {
    loop {
        let message = timeout(SILENT, script.next()).await;
        let message = message.map_err(|_| Ended::Silent)?.ok_or(Ended::Gone)??;
        if let Message::Text(text) = message {
            return Ok(serde_json::from_str(&text).unwrap_or_default());
        }
    }
}

/// Follows until the connection ends.
async fn listen(
    engine: &Engine,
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
    let greeting = next(&mut script).await?;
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
        let message = next(&mut script).await?;
        if message["event"] == "result" {
            break message;
        }
    };
    let mut keys = HashMap::<String, usize>::new();
    let mut values = vec![Value::Null; followed.len()];
    for (nth, it) in followed.iter().enumerate() {
        let answer = &answers["data"][nth];
        if let Some(key) = answer["data"]["key"].as_str() {
            keys.insert(key.to_owned(), nth);
            values[nth] = answer["data"]["value"].clone();
        } else {
            let why = answer["error"].as_str().unwrap_or_default();
            tracing::error!(target = it.target, why, "Live has nothing to follow there");
        }
    }
    tracing::info!(port, version, values = keys.len(), "Live is followed");

    let mut news = engine.listen().1;
    tell_all(engine, followed, &values).await;
    loop {
        tokio::select! {
            message = next(&mut script) => {
                let message = message?;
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
                    values[*nth] = item["value"].clone();
                    tell(engine, &followed[*nth], &values[*nth]).await;
                }
            }
            came = news.recv() => {
                // An engine that begins knows only what it kept.
                let begins = match came {
                    Ok(news) => matches!(&*news.message, ToPage::Server(it) if it.engine.is_some()),
                    Err(RecvError::Lagged(_)) => true,
                    Err(RecvError::Closed) => return Err(Ended::Gone),
                };
                if begins {
                    tell_all(engine, followed, &values).await;
                }
            }
        }
    }
}

/// Has the engine do everything that Live says.
async fn tell_all(engine: &Engine, followed: &[Followed], values: &[Value]) {
    let known = followed.iter().zip(values);
    for (it, value) in known.filter(|(_, value)| !value.is_null()) {
        tell(engine, it, value).await;
    }
}

/// Has the engine do what was done in Live. While there is none it is told
/// when it comes.
async fn tell(engine: &Engine, it: &Followed, value: &Value) {
    let command = match change(it.property, &it.is, value) {
        Ok(change) => change.command,
        Err(why) => {
            tracing::error!(target = it.target, %value, %why, "Live says something unknown");
            return;
        }
    };
    if engine.told().server.engine.is_none() {
        return;
    }
    if let Err(why) = engine.ask(WHO, command).await {
        tracing::error!(target = it.target, %value, why, "the engine does not follow Live");
    }
}
