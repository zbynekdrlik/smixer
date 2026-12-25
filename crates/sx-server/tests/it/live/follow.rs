//! Beside Live: what is done to its faders is done here too.

use std::net::{Ipv4Addr, TcpListener, TcpStream};

use serde_json::{Value, json};
use sx_proto::{Command, Fader};
use tokio_tungstenite::tungstenite::protocol::WebSocket;
use tokio_tungstenite::tungstenite::{Message, accept};

use super::{begin, desk};
use crate::engine::Engine;
use crate::http::get;
use crate::{BOUND, free_port, until};

/// Live's control script, as far as somebody who listens needs it. The test
/// says what it answers.
struct Script {
    listener: TcpListener,
}

struct Listener(WebSocket<TcpStream>);

impl Script {
    fn start() -> (Self, u16) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        (Self { listener }, port)
    }

    /// The next one who comes, greeted by a Live of this version.
    fn greet(&self, version: &str) -> Listener {
        let (stream, _) = until("somebody comes", || self.listener.accept().ok());
        stream.set_nonblocking(false).unwrap();
        stream.set_read_timeout(Some(BOUND)).unwrap();
        let mut listener = Listener(accept(stream).unwrap());
        listener.say(&json!({
            "event": "connect",
            "data": { "instance": "mbc", "set_name": "smixer", "live_version": version, "proto": 1 },
        }));
        listener
    }
}

impl Listener {
    fn say(&mut self, message: &Value) {
        self.0.send(Message::text(message.to_string())).unwrap();
    }

    /// Answers what it asks to be told: with these values, by the target and
    /// the property. One that is not among them is not in the set.
    fn answer(&mut self, values: &[(&str, &str, Value)]) -> Vec<String> {
        let Message::Text(text) = self.0.read().unwrap() else {
            panic!("no text");
        };
        let asked: Value = serde_json::from_str(&text).unwrap();
        let mut targets = Vec::new();
        let answers = asked["commands"].as_array().unwrap().iter().map(|it| {
            assert_eq!(it["name"], "add_listener");
            let (target, property) = (it["target"].as_str().unwrap(), &it["args"]["prop"]);
            targets.push(target.to_owned());
            let found = values
                .iter()
                .find(|(at, name, _)| target == *at && property == name);
            match found {
                Some((at, name, value)) => {
                    json!({ "ok": true, "data": { "key": format!("{at}.{name}"), "value": value } })
                }
                None => json!({ "ok": false, "error": "not found", "errorType": "PathError" }),
            }
        });
        let answers: Vec<_> = answers.collect();
        // It tells what else there is before it answers.
        self.say(&json!({ "event": "heartbeat", "data": { "main_tick_age_ms": 1.0 } }));
        self.say(&json!({ "event": "result", "uuid": asked["uuid"], "data": answers }));
        targets
    }

    fn tell(&mut self, items: &Value) {
        self.say(&json!({ "event": "values", "data": items }));
    }

    /// Waits until it has taken everything that was said.
    fn settled(&mut self) {
        self.0.send(Message::Ping("all".into())).unwrap();
        while !self.0.read().unwrap().is_pong() {}
    }
}

const HAND: &str = "live_set tracks[name=Hand one]";
const HAND_VOLUME: &str = "live_set tracks[name=Hand one] mixer_device volume";
const HAND_PAN: &str = "live_set tracks[name=Hand one] mixer_device panning";
const HANDS_VOLUME: &str = "live_set tracks[name=Hands] mixer_device volume";

fn hand() -> Fader {
    Fader::Strip("hand-1".into())
}

/// Waits until the engine was asked for as many things as these, and compares.
fn asked(engine: &Engine, expected: &[Command]) {
    let asked = until("the engine is asked", || {
        let asked = engine.asked();
        (asked.len() >= expected.len()).then_some(asked)
    });
    assert!(asked.iter().all(|(by, _)| by == "Live"), "{asked:?}");
    let asked: Vec<_> = asked.into_iter().map(|(_, command)| command).collect();
    assert_eq!(asked, expected);
}

#[test]
fn the_faders_go_with_those_of_live() {
    let (script, port) = Script::start();
    let (engine, server, _) = begin(&format!("follow = {port}"));
    until("the engine is there", || {
        (get(server.address, "/api/status").json()["health"] == "ok").then_some(())
    });
    let mut live = script.greet("12.2.5");
    // The set has no fader of the hands, and nothing to mute there.
    let targets = live.answer(&[
        (HAND_VOLUME, "value", json!(0.85)),
        (HAND_PAN, "value", json!(-0.5)),
        (HAND, "mute", json!(true)),
    ]);
    let hands = HANDS_VOLUME.split_once(" mixer").unwrap().0;
    assert_eq!(targets, [HAND_VOLUME, HAND_PAN, HAND, HANDS_VOLUME, hands]);
    let mute = |muted| Command::Mute { of: hand(), muted };
    let fader = |db| Command::Fader { of: hand(), db };
    let pan = Command::Pan {
        strip: "hand-1".into(),
        pan: -0.5,
    };
    let mut done = vec![fader(0.0), pan.clone(), mute(true)];
    asked(&engine, &done);

    // One change after the other, among others that nobody asked for.
    live.tell(&json!([{ "key": "another", "value": 1 }]));
    live.tell(&json!([
        { "key": format!("{HAND}.mute"), "value": false },
        { "key": format!("{HAND_VOLUME}.value"), "value": 0.6 },
    ]));
    done.extend([mute(false), fader(-10.0)]);
    asked(&engine, &done);

    // An engine that was away is told everything as it is now.
    engine.cut();
    done.extend([fader(-10.0), pan.clone(), mute(false)]);
    asked(&engine, &done);

    // So it is when Live was away.
    drop(live);
    let mut live = script.greet("12.2.5");
    live.answer(&[(HAND, "mute", json!(true))]);
    done.push(mute(true));
    asked(&engine, &done);

    // A track that was deleted: the others may be others now.
    live.tell(&json!([{ "key": format!("{HAND}.mute"), "error": "gone" }]));
    let mut live = script.greet("12.2.5");
    live.answer(&[(HAND, "mute", json!(false))]);
    done.push(mute(false));
    asked(&engine, &done);
}

#[test]
fn what_comes_before_the_engine_is_done_when_it_comes() {
    let (script, port) = Script::start();
    let mixer = free_port();
    let section = format!(
        "[fohmixer]\nport = {}\nfollow = {port}\n{}",
        free_port(),
        super::TRACKS
    );
    let _server = crate::Server::start(mixer, &section);
    let mut live = script.greet("12.2.5");
    live.answer(&[(HANDS_VOLUME, "value", json!(0.0))]);
    live.tell(&json!([{ "key": format!("{HANDS_VOLUME}.value"), "value": 1.0 }]));
    live.settled();
    let engine = Engine::with(mixer, desk());
    let of = Fader::Submaster("hands".into());
    asked(&engine, &[Command::Fader { of, db: 6.0 }]);
}

#[test]
fn smixer_does_not_follow_a_smixer() {
    let (script, port) = Script::start();
    let (engine, _server, _) = begin(&format!("follow = {port}"));
    for _ in 0..2 {
        let mut live = script.greet("smixer 0.4.0");
        // It leaves without a word, and looks again.
        live.0.read().unwrap_err();
    }
    assert!(engine.asked().is_empty());
}

#[test]
fn an_engine_that_is_switched_on_gets_the_faders_of_live() {
    let (script, port) = Script::start();
    let (engine, server, _) = begin(&format!("follow = {port}"));
    let is = |state: &str| {
        until("the server knows the engine's state", || {
            (get(server.address, "/api/status").json()["state"] == state).then_some(())
        });
    };
    is("on");
    // So it is while its plug-ins are loaded too: it refuses everything.
    engine.change(|now| now.power = false);
    is("off");
    let mut live = script.greet("12.2.5");
    live.answer(&[(HANDS_VOLUME, "value", json!(0.0))]);
    live.tell(&json!([{ "key": format!("{HANDS_VOLUME}.value"), "value": 1.0 }]));
    live.settled();
    engine.change(|now| now.power = true);
    let of = Fader::Submaster("hands".into());
    asked(&engine, &[Command::Fader { of, db: 6.0 }]);
}

#[test]
fn many_faders_are_told_once() {
    let (script, port) = Script::start();
    let ids: Vec<String> = (0..60).map(|nth| format!("strip-{nth}")).collect();
    let mut desk = desk();
    let strip = desk.strips.remove(0);
    let strips = ids.iter().map(|id| sx_proto::StripView {
        id: id.clone(),
        ..strip.clone()
    });
    desk.strips = strips.collect();
    let track = |id: &String| format!("[[fohmixer.track]]\nstrip = \"{id}\"\nname = \"{id}\"\n");
    let tracks: String = ids.iter().map(track).collect();
    let engine = Engine::with(0, desk);
    let section = format!(
        "[fohmixer]\nport = {}\nfollow = {port}\n{tracks}",
        free_port()
    );
    let server = crate::Server::start(engine.port, &section);
    until("the engine is there", || {
        (get(server.address, "/api/status").json()["health"] == "ok").then_some(())
    });
    let mut live = script.greet("12.2.5");
    let at = |id: &String| format!("live_set tracks[name={id}]");
    let targets: Vec<_> = ids
        .iter()
        .map(|id| (at(id), at(id) + " mixer_device volume"))
        .collect();
    let mut values = Vec::new();
    let mut done = Vec::new();
    for ((track, volume), id) in targets.iter().zip(&ids) {
        let of = Fader::Strip(id.clone());
        values.push((volume.as_str(), "value", json!(0.6)));
        values.push((track.as_str(), "mute", json!(true)));
        done.push(Command::Fader {
            of: of.clone(),
            db: -10.0,
        });
        done.push(Command::Mute { of, muted: true });
    }
    live.answer(&values);
    asked(&engine, &done);
    // The engine tells its state after each of them. That is no reason to begin
    // again.
    live.tell(&json!([{ "key": format!("{}.mute", at(&ids[0])), "value": false }]));
    done.push(Command::Mute {
        of: Fader::Strip(ids[0].clone()),
        muted: false,
    });
    asked(&engine, &done);
    std::thread::sleep(std::time::Duration::from_millis(500));
    asked(&engine, &done);
}

#[test]
fn a_live_that_says_nothing_any_more_is_looked_for_again() {
    let (script, port) = Script::start();
    // The engine goes on telling levels all the time.
    let (_engine, _server, _) = begin(&format!("follow = {port}"));
    let mut live = script.greet("12.2.5");
    live.answer(&[(HAND, "mute", json!(true))]);
    script.greet("12.2.5");
}
