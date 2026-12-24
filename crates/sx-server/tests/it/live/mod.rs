//! As fohmixer's hub talks with it: the messages of Live's control script.

mod follow;
mod talk;
mod there;

use std::net::{Ipv4Addr, TcpStream};
use std::time::Instant;

use serde_json::{Value, json};
use sx_proto::{Desk, StripView, SubmasterView};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocket};
use tokio_tungstenite::tungstenite::{Error, HandshakeError, Message, client};

use crate::engine::Engine;
use crate::{BOUND, Server, free_port, until};

const TRACKS: &str = r#"
    [[fohmixer.track]]
    strip = "hand-1"
    name = "Hand one"
    marker = '"HAND 1" +G:MBC:1 +LUFS'
    [[fohmixer.track]]
    submaster = "hands"
    name = "Hands"
"#;
const VOLUME: &str = "live_set tracks[name=Hand one] mixer_device volume";

fn desk() -> Desk {
    Desk {
        submasters: vec![SubmasterView {
            id: "hands".into(),
            name: "HANDS".into(),
            ..SubmasterView::default()
        }],
        strips: vec![StripView {
            id: "hand-1".into(),
            name: "HAND 1".into(),
            submaster: "hands".into(),
            ..StripView::default()
        }],
        ..Desk::default()
    }
}

/// The server beside an engine with one hand, and the port for the hub.
fn begin(more: &str) -> (Engine, Server, u16) {
    let engine = Engine::with(0, desk());
    let port = free_port();
    let section = format!("[fohmixer]\nport = {port}\n{more}\n{TRACKS}");
    let server = Server::start(engine.port, &section);
    (engine, server, port)
}

struct Hub {
    socket: WebSocket<TcpStream>,
    /// Read, and not asked for yet.
    came: Vec<Value>,
    number: u64,
}

impl Hub {
    /// Connects; the HTTP code when it is turned away.
    fn open(port: u16, headers: &[(&'static str, &str)]) -> Result<Self, u16> {
        let to = (Ipv4Addr::LOCALHOST, port);
        let mut request = format!("ws://127.0.0.1:{port}/")
            .into_client_request()
            .unwrap();
        for (name, value) in headers {
            request.headers_mut().insert(*name, value.parse().unwrap());
        }
        let stream = TcpStream::connect(to).unwrap();
        stream.set_read_timeout(Some(BOUND)).unwrap();
        match client(request, stream) {
            Ok((socket, _)) => Ok(Self {
                socket,
                came: Vec::new(),
                number: 0,
            }),
            Err(HandshakeError::Failure(Error::Http(answer))) => Err(answer.status().as_u16()),
            Err(error) => panic!("{error}"),
        }
    }

    /// Connects as soon as the mixer plays, and is greeted.
    fn there(port: u16) -> (Self, Value) {
        let mut hub = until("the mixer plays", || Self::open(port, &[]).ok());
        let greeting = hub.next();
        assert_eq!(greeting["event"], "connect", "{greeting}");
        (hub, greeting["data"].clone())
    }

    fn next(&mut self) -> Value {
        loop {
            match self.socket.read().unwrap() {
                Message::Text(text) => return serde_json::from_str(&text).unwrap(),
                Message::Close(frame) => panic!("closed: {frame:?}"),
                _ => {}
            }
        }
    }

    /// The next message that `pick` takes; values it does not take stay for
    /// the next who waits.
    fn wait<T>(&mut self, what: &str, mut pick: impl FnMut(&Value) -> Option<T>) -> T {
        for nth in 0..self.came.len() {
            if let Some(found) = pick(&self.came[nth]) {
                self.came.remove(nth);
                return found;
            }
        }
        let begun = Instant::now();
        loop {
            let message = self.next();
            if let Some(found) = pick(&message) {
                return found;
            }
            if message["event"] == "values" {
                self.came.push(message);
            }
            assert!(begun.elapsed() < BOUND, "waited in vain: {what}");
        }
    }

    fn say(&mut self, text: impl Into<String>) {
        self.socket.send(Message::text(text.into())).unwrap();
    }

    /// Sends commands and gives their results.
    fn ask(&mut self, commands: &Value) -> Vec<Value> {
        self.number += 1;
        let uuid = format!("c{}", self.number);
        self.say(json!({ "uuid": uuid, "commands": commands }).to_string());
        self.wait("the result", |message| {
            (message["event"] == "result" && message["uuid"] == uuid.as_str())
                .then(|| message["data"].as_array().unwrap().clone())
        })
    }

    fn one(&mut self, target: &str, name: &str, args: Value) -> Value {
        let command = json!([{ "target": target, "name": name, "args": args }]);
        self.ask(&command).remove(0)
    }

    fn get(&mut self, target: &str, property: &str) -> Value {
        let answer = self.one(target, "get_prop", json!({ "prop": property }));
        assert_eq!(answer["ok"], true, "{answer}");
        answer["data"].clone()
    }

    fn set(&mut self, target: &str, property: &str, value: Value) {
        let args = json!({ "prop": property, "value": value });
        let answer = self.one(target, "set_prop", args);
        assert_eq!(answer, json!({ "ok": true, "data": null }));
    }

    /// Listens to a property; its key and what it says now.
    fn listen(&mut self, target: &str, property: &str, text: bool) -> (String, Value) {
        let args = json!({ "prop": property, "display": text });
        let answer = self.one(target, "add_listener", args);
        assert_eq!(answer["ok"], true, "{answer}");
        let key = answer["data"]["key"].as_str().unwrap().to_owned();
        (key, answer["data"].clone())
    }

    /// The next thing told about `key`.
    fn told(&mut self, key: &str) -> Value {
        self.wait(key, |message| {
            let items = message["data"].as_array()?;
            items.iter().find(|item| item["key"] == key).cloned()
        })
    }

    /// Everything up to the end, and what the last frame says.
    fn end(mut self) -> (Vec<Value>, Option<CloseFrame>) {
        let mut said = Vec::new();
        loop {
            match self.socket.read().unwrap() {
                Message::Text(text) => said.push(serde_json::from_str(&text).unwrap()),
                Message::Close(frame) => return (said, frame),
                _ => {}
            }
        }
    }

    fn says_goodbye(self) {
        let (said, frame) = self.end();
        assert_eq!(said.last().unwrap()["event"], "disconnect");
        assert_eq!(u16::from(frame.unwrap().code), 1001);
    }
}
