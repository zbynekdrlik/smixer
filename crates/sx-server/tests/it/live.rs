//! As fohmixer's hub talks with it: the messages of Live's control script.

use std::net::{Ipv4Addr, TcpStream, UdpSocket};
use std::time::{Duration, Instant};

use fohmixer_proto::lufs::wire;
use fohmixer_proto::meter::live_value;
use fohmixer_proto::volume::value2db;
use serde_json::{Value, json};
use sx_proto::{
    Command, Desk, Fader, Loud, SoundValues, StreamValues, StripValues, StripView, SubmasterView,
    Values,
};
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

fn hand_1() -> Fader {
    Fader::Strip("hand-1".into())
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

#[test]
fn the_hub_is_greeted_and_kept_informed() {
    let (_engine, _server, port) = begin("");
    let (mut hub, greeting) = Hub::there(port);
    assert_eq!(greeting["instance"], "mbc");
    assert_eq!(greeting["set_name"], "smixer");
    assert_eq!(greeting["script_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(hub.get("live_set", "name"), "smixer");
    // Ten heartbeats a second, each soon after the engine was heard.
    let begun = Instant::now();
    for _ in 0..10 {
        let age = hub.wait("a heartbeat", |message| {
            assert!(message["ts"].as_u64().unwrap() > 1_700_000_000_000);
            let is_one = message["event"] == "heartbeat";
            is_one.then(|| message["data"]["main_tick_age_ms"].as_f64().unwrap())
        });
        assert!((0.0..5_000.0).contains(&age), "{age}");
    }
    let took = begun.elapsed();
    assert!(took > Duration::from_millis(800), "{took:?}");
    // A page of a browser on the same computer must not move the faders.
    let page = [("origin", "http://127.0.0.1")];
    assert_eq!(Hub::open(port, &page).err(), Some(400));
}

#[test]
fn an_engine_that_hangs_makes_the_heartbeats_say_so() {
    let (engine, _server, port) = begin("");
    let (mut hub, _) = Hub::there(port);
    engine.change(|now| now.silent = true);
    let mut last = 0.0;
    hub.wait("a heartbeat that says so", |message| {
        if message["event"] != "heartbeat" {
            return None;
        }
        last = message["data"]["main_tick_age_ms"].as_f64().unwrap();
        (last > 1_000.0).then_some(())
    });
}

#[test]
fn a_fader_moves_from_both_sides() {
    let (engine, _server, port) = begin("");
    let (mut hub, _) = Hub::there(port);
    let (key, now) = hub.listen(VOLUME, "value", true);
    assert_eq!(now["display"], "0.00 dB");
    let volume = 0.421_234_567_891_234;
    hub.set(VOLUME, "value", volume.into());
    let command = Command::Fader {
        of: hand_1(),
        db: value2db(volume),
    };
    assert_eq!(engine.asked(), [("fohmixer".to_owned(), command)]);
    // The number comes back as it was, also to whoever wrote it.
    assert_eq!(hub.told(&key)["value"], volume);
    assert_eq!(hub.get(VOLUME, "value"), volume);
    let (mut other, _) = Hub::there(port);
    assert_eq!(other.get(VOLUME, "value"), volume);
    // Somebody moves it on smixer's page.
    engine.change(|now| now.state.strips.get_mut("hand-1").unwrap().fader_db = 6.0);
    let told = hub.told(&key);
    let expected = json!({ "key": key, "value": 1.0, "display": "6.00 dB" });
    assert_eq!(told, expected);

    let track = "live_set tracks[name=Hand one]";
    let (mute, now) = hub.listen(track, "mute", false);
    assert_eq!(now, json!({ "key": mute, "value": false }));
    hub.set(track, "mute", true.into());
    assert_eq!(hub.told(&mute), json!({ "key": mute, "value": true }));
    let pan = "live_set tracks[name=Hand one] mixer_device panning";
    hub.set(pan, "value", (-0.123_456_789).into());
    assert_eq!(hub.get(pan, "value"), -0.123_456_789);
    hub.set("live_set tracks[name=Hands]", "mute", true.into());
    let of = Fader::Submaster("hands".into());
    let command = Command::Mute { of, muted: true };
    assert_eq!(engine.asked().pop().unwrap().1, command);
}

#[test]
fn levels_are_told_when_they_change() {
    let (engine, _server, port) = begin("");
    let level = |now: &mut crate::engine::Now, db: f32| {
        now.values = Values {
            strips: vec![StripValues {
                sound: SoundValues {
                    peak: [db, -60.0],
                    ..SoundValues::default()
                },
                ..StripValues::default()
            }],
            ..Values::default()
        };
    };
    engine.change(|now| level(now, -20.0));
    let (mut hub, _) = Hub::there(port);
    let track = "live_set tracks[name=Hand one]";
    until("the level", || {
        (hub.get(track, "output_meter_level") == live_value(-20.0)).then_some(())
    });
    let (key, _) = hub.listen(track, "output_meter_level", false);
    engine.change(|now| level(now, -10.0));
    let told = hub.told(&key);
    assert_eq!(told, json!({ "key": key, "value": live_value(-10.0) }));
    // What stays as it is is not told again.
    for _ in 0..20 {
        let next = hub.next();
        assert_eq!(next["event"], "heartbeat", "{next}");
    }
    // Nor is anything to who listens no more.
    let answer = hub.one(
        track,
        "remove_listener",
        json!({ "prop": "output_meter_level" }),
    );
    assert_eq!(answer["ok"], true);
    engine.change(|now| level(now, -30.0));
    for _ in 0..5 {
        assert_eq!(hub.next()["event"], "heartbeat");
    }
}

#[test]
fn every_command_is_answered_in_the_words_of_the_script() {
    let (engine, _server, port) = begin("");
    let (mut hub, _) = Hub::there(port);
    let command =
        |name: &str, args: Value| json!({ "target": "live_set", "name": name, "args": args });
    let refused = [
        (json!(5), "malformed command: a command must be an object"),
        (
            json!({ "target": "live_set" }),
            "malformed command: name must be a non-empty string",
        ),
        (
            json!({ "name": "get_prop" }),
            "malformed command: target is missing",
        ),
        (
            command("", json!({})),
            "malformed command: name must be a non-empty string",
        ),
        (command("_x", json!({})), "forbidden: _x"),
        (command("undo", json!([])), "no such function: undo"),
        (
            command("get_prop", json!([])),
            "bad args: get_prop takes an object",
        ),
        (
            command("get_prop", json!({})),
            "bad args: get_prop needs prop",
        ),
        (
            command("set_prop", json!({ "prop": "name" })),
            "bad args: set_prop needs value",
        ),
        (
            command("add_listener", Value::Null),
            "bad args: add_listener needs prop",
        ),
        (
            command("get_prop", json!({ "prop": "name", "y": 1, "x": 1 })),
            "bad args: get_prop does not take x, y",
        ),
        (
            command("describe", json!({ "x": 1 })),
            "bad args: describe does not take x",
        ),
        (
            command("get_prop", json!({ "prop": "" })),
            "bad args: prop must be a non-empty string",
        ),
        (
            command("get_prop", json!({ "prop": 5 })),
            "bad args: prop must be a non-empty string",
        ),
        (
            command("get_prop", json!({ "prop": "_x" })),
            "forbidden: _x",
        ),
        (
            command("get_prop", json!({ "prop": "x" })),
            "no such property: x",
        ),
        (
            command("set_prop", json!({ "prop": "x", "value": 1 })),
            "no such property: x",
        ),
        (
            command("add_listener", json!({ "prop": "name" })),
            "not observable: name",
        ),
        (
            command("add_listener", json!({ "prop": "x" })),
            "not observable: x",
        ),
        (
            command("remove_listener", json!({ "prop": "tracks" })),
            "not subscribed: live_0.tracks",
        ),
    ];
    let commands: Vec<_> = refused.iter().map(|(command, _)| command.clone()).collect();
    // One refusal does not stop the others.
    let results = hub.ask(&commands.into());
    assert_eq!(results.len(), refused.len());
    for (result, (command, text)) in results.iter().zip(&refused) {
        let expected = json!({ "ok": false, "error": text, "errorType": "OpError" });
        assert_eq!(*result, expected, "{command}");
    }
    let missing = hub.one(
        "live_set tracks[name=No]",
        "get_prop",
        json!({ "prop": "name" }),
    );
    assert_eq!(missing["errorType"], "PathError");
    assert_eq!(missing["error"], "not found: tracks[name=No]");
    let too_high = json!({ "prop": "value", "value": 1.5 });
    let too_high = hub.one(VOLUME, "set_prop", too_high);
    let expected = "live error: Invalid value";
    assert_eq!(
        too_high,
        json!({ "ok": false, "error": expected, "errorType": "RuntimeError" })
    );
    assert!(engine.asked().is_empty());

    let described = hub.one(VOLUME, "describe", json!({}));
    let expected = json!({
        "class": "DeviceParameter",
        "observable": ["name", "value"],
        "properties": ["default_value", "max", "min", "name", "value"],
        "functions": [],
    });
    assert_eq!(described["data"], expected);
    let with_text = hub.one(
        VOLUME,
        "get_prop",
        json!({ "prop": "value", "display": true }),
    );
    assert_eq!(with_text["data"]["display"], "0.00 dB");
    let without = hub.one(
        VOLUME,
        "get_prop",
        json!({ "prop": "value", "display": false }),
    );
    assert!(without["data"].is_number(), "{without}");

    // Whoever asked for the text once gets it from then on.
    let (key, now) = hub.listen(VOLUME, "value", false);
    assert_eq!(now.get("display"), None);
    hub.listen(VOLUME, "value", true);
    let (_, now) = hub.listen(VOLUME, "value", false);
    assert_eq!(now["display"], "0.00 dB");
    hub.set(VOLUME, "value", 0.7.into());
    assert_eq!(hub.told(&key)["display"], "-6.00 dB");
}

#[test]
fn what_is_no_request_is_refused_and_the_connection_goes_on() {
    let (_engine, _server, port) = begin("");
    let (mut hub, _) = Hub::there(port);
    let refusal = |message: &Value| (message["event"] == "error").then(|| message.clone());
    for (text, uuid, why) in [
        ("{", None, "invalid JSON: "),
        ("[]", None, "missing or invalid commands array"),
        (
            r#"{"uuid":"c7"}"#,
            Some("c7"),
            "missing or invalid commands array",
        ),
        (
            r#"{"uuid":"c8","commands":5}"#,
            Some("c8"),
            "missing or invalid commands array",
        ),
    ] {
        hub.say(text);
        let error = hub.wait("a refusal", refusal);
        assert!(error["data"].as_str().unwrap().starts_with(why), "{error}");
        assert_eq!(error.get("uuid").and_then(Value::as_str), uuid, "{error}");
    }
    hub.socket.send(Message::binary(vec![1, 2])).unwrap();
    let error = hub.wait("a refusal", refusal);
    assert_eq!(error["data"], "binary frames are not supported");
    assert_eq!(hub.get("live_set", "is_playing"), false);
}

#[test]
fn a_slow_answer_does_not_hold_up_the_heartbeats() {
    let (engine, _server, port) = begin("");
    let (mut hub, _) = Hub::there(port);
    engine.change(|now| now.deaf = true);
    let args = json!({ "prop": "value", "value": 0.5 });
    let set = json!({ "target": VOLUME, "name": "set_prop", "args": args });
    hub.say(json!({ "uuid": "s", "commands": [set] }).to_string());
    until("it is asked", || engine.asked().pop());
    for _ in 0..5 {
        assert_eq!(hub.next()["event"], "heartbeat");
    }
    // The engine goes without a word.
    engine.cut();
    hub.says_goodbye();
}

#[test]
fn it_is_there_while_the_mixer_plays() {
    let (engine, server, port) = begin("");
    let (hub, _) = Hub::there(port);
    let power = |on| {
        let body = json!({ "state": if on { "on" } else { "off" } }).to_string();
        crate::http::ask(server.address, "PUT /api/state", &[], &body)
    };
    assert_eq!(power(false).code, 202);
    hub.says_goodbye();
    assert_eq!(Hub::open(port, &[]).err(), Some(503));
    assert_eq!(power(true).code, 202);
    let (hub, _) = Hub::there(port);
    engine.cut();
    hub.says_goodbye();
    // It comes back by itself. Another mixer has other tracks: whoever knows
    // the old ones has to ask anew.
    let (hub, _) = Hub::there(port);
    engine.change(|now| now.desk.strips[0].name = "Another".into());
    engine.cut();
    hub.says_goodbye();
    let (_hub, _) = Hub::there(port);
    drop(engine);
}

#[test]
#[cfg(unix)]
fn the_server_says_goodbye_before_it_ends() {
    let (_engine, mut server, port) = begin("");
    let (hub, _) = Hub::there(port);
    let id = server.process.id().to_string();
    let told = std::process::Command::new("kill")
        .arg(&id)
        .status()
        .unwrap();
    assert!(told.success());
    hub.says_goodbye();
    assert!(server.process.wait().unwrap().success());
}

#[test]
fn loudness_is_sent_when_the_site_file_says_so() {
    let sound = |short_term, voice| SoundValues {
        loud: Loud {
            momentary: None,
            short_term,
            voice,
        },
        ..SoundValues::default()
    };
    let values = Values {
        strips: vec![StripValues {
            sound: sound(Some(-20.5), Some(-18.0)),
            ..StripValues::default()
        }],
        submasters: vec![SoundValues::default()],
        stream: StreamValues {
            sound: sound(Some(-14.2), None),
            ..StreamValues::default()
        },
    };
    let hub = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let to = format!("loudness = \"{}\"", hub.local_addr().unwrap());
    let read = |bound: Duration| {
        hub.set_read_timeout(Some(bound)).unwrap();
        let mut datagram = [0; 1024];
        let (length, _) = hub.recv_from(&mut datagram).ok()?;
        Some(wire::parse(&datagram[..length]).unwrap())
    };
    // Off as long as nobody says otherwise: Live may be there still.
    let (engine, server, port) = begin(&to);
    engine.change(|now| now.values = values.clone());
    drop(Hub::there(port));
    assert_eq!(read(Duration::from_secs(1)), None);
    drop(server);

    let (engine, _server, port) = begin(&format!("{to}\nsend_loudness = true"));
    engine.change(|now| now.values = values);
    let (mut asked, _) = Hub::there(port);
    let last = |track: &str, first: i16| {
        until("the reading", || {
            let reading = read(BOUND)?;
            let found =
                reading.track_and_set() == Some((track, "smixer")) && reading.first == first;
            found.then_some(reading)
        })
    };
    assert_eq!(last("Hand one", -205).second, -180);
    let stream = last(fohmixer_proto::stream_proof::STREAM_TRACK, -142);
    assert_eq!(stream.second, -700);
    let begun = Instant::now();
    for _ in 0..5 {
        last("Hand one", -205);
    }
    let took = begun.elapsed();
    assert!(took > Duration::from_millis(700), "{took:?}");
    // The hub looks for the device on the track before it believes a reading.
    let devices = "live_set tracks[name=Hand one] devices[name=FohMixer LUFS]";
    assert_eq!(asked.get(devices, "class_name"), "MxDeviceAudioEffect");
}

#[test]
fn a_taken_port_ends_the_server() {
    let taken = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = taken.local_addr().unwrap().port();
    let folder = tempfile::tempdir().unwrap();
    let site = format!(
        "[server]\nport = {}\n[fohmixer]\nport = {port}\n",
        free_port()
    );
    std::fs::write(folder.path().join("site.toml"), site).unwrap();
    let mut server = Server::run(folder.path());
    let ended = until("it ends", || server.try_wait().unwrap());
    assert!(!ended.success());
}
