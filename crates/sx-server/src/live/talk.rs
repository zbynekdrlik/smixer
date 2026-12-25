//! A connection of fohmixer's hub: greeted first, told every 100 ms that
//! everything is well, and answered in the order in which it asks.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::extract::ws::{CloseFrame, Message, WebSocket, close_code};
use fohmixer_proto::roles::MBC_INSTANCE;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{mpsc, watch};
use tokio::time::{MissedTickBehavior, interval, timeout};

use super::Live;
use super::commands::{Desk, Listeners, news};
use super::set::{NAME, Set};

/// The hub calls the mixer busy when it hears nothing for 300 ms.
const HEARTBEAT: Duration = Duration::from_millis(100);
/// Whoever reads nothing for so long is gone.
const STUCK: Duration = Duration::from_secs(3);
/// Why the connection is closed.
const GONE: &str = "the mixer is another one, or gone";

/// A message with the event `event`.
fn message(event: &str, data: &Value) -> Value {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    json!({ "event": event, "data": data, "ts": now.unwrap_or_default().as_millis() as u64 })
}

/// The same as an answer to the request `uuid`.
fn answer(event: &str, data: &Value, uuid: Option<&Value>) -> Value {
    let mut message = message(event, data);
    if let Some(uuid) = uuid {
        message["uuid"] = uuid.clone();
    }
    message
}

/// A request's commands and its number, or what is wrong with it.
fn request(text: &str) -> Result<(Option<Value>, Vec<Value>), Value> {
    let refuse = |why: String, uuid| Err(answer("error", &why.into(), uuid));
    let mut request: Value = match serde_json::from_str(text) {
        Ok(request) => request,
        Err(error) => return refuse(format!("invalid JSON: {error}"), None),
    };
    let uuid = request.get_mut("uuid").map(Value::take);
    match request.get_mut("commands").map(Value::take) {
        Some(Value::Array(commands)) => Ok((uuid, commands)),
        _ => refuse("missing or invalid commands array".into(), uuid.as_ref()),
    }
}

/// What a heartbeat says: how long the engine has said nothing (it tells the
/// levels 15 times a second), and how long ago the last heartbeat was.
fn heartbeat(silent: Duration, since: Duration) -> Value {
    let ms = |time: Duration| (time.as_secs_f64() * 10_000.0).round() / 10.0;
    message(
        "heartbeat",
        &json!({ "main_tick_age_ms": ms(silent), "gap_ms": ms(since) }),
    )
}

struct Out(SplitSink<WebSocket, Message>);

impl Out {
    async fn send(&mut self, message: Message) -> Result<(), axum::Error> {
        match timeout(STUCK, self.0.send(message)).await {
            Ok(sent) => sent,
            Err(_) => Err(axum::Error::new("it reads nothing")),
        }
    }

    async fn say(&mut self, message: &Value) -> Result<(), axum::Error> {
        self.send(Message::Text(message.to_string().into())).await
    }
}

/// Talks until the hub goes, the set is another one, or `end` says so.
pub(super) async fn talk(socket: WebSocket, live: &Live, set: &Arc<Set>, end: watch::Receiver<()>) {
    let (to_hub, from_hub) = socket.split();
    let mut out = Out(to_hub);
    let listeners = Mutex::new(Listeners::new());
    let (answers, answered) = mpsc::unbounded_channel();
    let desk = Desk {
        engine: &live.engine,
        set,
        written: &live.written,
        listeners: &listeners,
    };
    tracing::info!("fohmixer is there");
    let ended = tokio::select! {
        ended = tell(&mut out, live, set, &listeners, answered, end) => ended,
        ended = take(from_hub, &desk, &answers) => ended,
    };
    match ended {
        Ok(why) => tracing::info!(why, "fohmixer is gone"),
        Err(error) => tracing::info!(%error, "fohmixer is gone"),
    }
}

/// Says what the hub is to know, until there is nothing more to say.
async fn tell(
    out: &mut Out,
    live: &Live,
    set: &Arc<Set>,
    listeners: &Mutex<Listeners>,
    mut answered: mpsc::UnboundedReceiver<Value>,
    mut end: watch::Receiver<()>,
) -> Result<&'static str, axum::Error> {
    // Before the set is looked at, so that nothing is missed.
    let (_, mut engine) = live.engine.listen();
    let connect = json!({
        "instance": MBC_INSTANCE,
        "set_name": NAME,
        "script_version": env!("CARGO_PKG_VERSION"),
        "live_version": concat!("smixer ", env!("CARGO_PKG_VERSION")),
        "proto": 1,
    });
    out.say(&message("connect", &connect)).await?;
    let mut beat = interval(HEARTBEAT);
    beat.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut last = Instant::now();
    // As long as the mixer plays, and is the one the hub asked about.
    let now = || {
        let now = live.now().filter(|(is, _)| Arc::ptr_eq(is, set));
        now.map(|(_, moment)| moment)
    };
    loop {
        // A heartbeat first, then what is new, then answers: the hub gives
        // what it was told last to whoever reads back what was set. A value
        // that comes before the answer with its key is kept by the hub.
        tokio::select! {
            biased;
            _ = end.changed() => return bye(out, "the server ends").await,
            _ = beat.tick() => {
                let Some(moment) = now() else {
                    return bye(out, GONE).await;
                };
                let since = last.elapsed();
                last = Instant::now();
                out.say(&heartbeat(moment.heard.elapsed(), since)).await?;
            }
            told = engine.recv() => {
                match told {
                    // The latest is asked for in any case.
                    Ok(_) | Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => return bye(out, "the server ends").await,
                }
                let Some(moment) = now() else {
                    return bye(out, GONE).await;
                };
                let news = news(set, &moment, &live.written, listeners);
                if !news.is_empty() {
                    out.say(&message("values", &news.into())).await?;
                }
            }
            Some(answer) = answered.recv() => out.say(&answer).await?,
        }
    }
}

/// Says that nothing more comes. The hub connects again until somebody is
/// there, and asks for everything anew.
async fn bye(out: &mut Out, why: &'static str) -> Result<&'static str, axum::Error> {
    out.say(&message("disconnect", &Value::Null)).await?;
    let close = CloseFrame {
        code: close_code::AWAY,
        reason: why.into(),
    };
    out.send(Message::Close(Some(close))).await?;
    Ok(why)
}

/// Carries out what the hub asks for, one after the other.
async fn take(
    mut from_hub: SplitStream<WebSocket>,
    desk: &Desk<'_>,
    answers: &mpsc::UnboundedSender<Value>,
) -> Result<&'static str, axum::Error> {
    while let Some(message) = from_hub.next().await {
        let asked = match message? {
            Message::Text(text) => request(&text),
            Message::Binary(_) => {
                let why = "binary frames are not supported".into();
                Err(answer("error", &why, None))
            }
            Message::Close(_) => break,
            Message::Ping(_) | Message::Pong(_) => continue,
        };
        let answer = match asked {
            Ok((uuid, commands)) => {
                let mut results = Vec::with_capacity(commands.len());
                for command in &commands {
                    results.push(desk.answer(command).await);
                }
                answer("result", &results.into(), uuid.as_ref())
            }
            Err(refusal) => refusal,
        };
        // The other side of the connection lives as long as this one.
        let _ = answers.send(answer);
    }
    Ok("it closed the connection")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_heartbeat_says_how_long_ago_the_engine_was_heard() {
        let us = Duration::from_micros;
        let mut beat = heartbeat(us(31_249), us(100_050));
        // Of this century, in ms.
        let ts = beat["ts"].take().as_u64().unwrap();
        assert!((1_790_000_000_000..4_000_000_000_000).contains(&ts), "{ts}");
        let data = json!({ "main_tick_age_ms": 31.2, "gap_ms": 100.1 });
        let expected = json!({ "event": "heartbeat", "data": data, "ts": null });
        assert_eq!(beat, expected);
    }

    #[test]
    fn a_request_is_commands_and_a_number() {
        let read = request(r#"{"uuid":"c7","commands":[1,2]}"#);
        assert_eq!(read, Ok((Some("c7".into()), vec![1.into(), 2.into()])));
        assert_eq!(request(r#"{"commands":[]}"#), Ok((None, Vec::new())));
        let refused = request(r#"{"uuid":"c8"}"#).unwrap_err();
        assert_eq!(
            (&refused["event"], &refused["uuid"]),
            (&"error".into(), &"c8".into())
        );
        assert_eq!(request("{").unwrap_err().get("uuid"), None);
    }
}
