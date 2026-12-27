//! Beside Live: what is done to its faders is done here too, or the other way
//! round while a hub is here.

use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sx_proto::{Command, Fader, LiveView, ServerView, State, ToPage};
use tokio_tungstenite::tungstenite::protocol::WebSocket;
use tokio_tungstenite::tungstenite::{Message, accept};

use super::{Hub, begin, desk};
use crate::engine::Engine;
use crate::http::{get, log_in};
use crate::page::Page;
use crate::{BOUND, PIN, free_port, until};

/// Live's control script, as far as somebody who listens needs it. The test
/// says what it answers.
struct Script {
    listener: TcpListener,
}

/// The connection, and the name of what it was given last.
struct Listener(WebSocket<TcpStream>, Value);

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
        let mut listener = Listener(accept(stream).unwrap(), Value::Null);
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

    /// What it is given next: the targets, the properties and the values. It
    /// waits for the answer.
    fn given(&mut self) -> Vec<(String, String, Value)> {
        let message = loop {
            if let Message::Text(text) = self.0.read().unwrap() {
                break serde_json::from_str::<Value>(&text).unwrap();
            }
        };
        self.1 = message["uuid"].clone();
        let given = message["commands"].as_array().unwrap().iter().map(|it| {
            assert_eq!(it["name"], "set_prop");
            let text = |value: &Value| value.as_str().unwrap().to_owned();
            let args = &it["args"];
            (
                text(&it["target"]),
                text(&args["prop"]),
                args["value"].clone(),
            )
        });
        given.collect()
    }

    /// Takes what it was given, and tells it as every change: the real script
    /// answers first, and tells at the end of its tick.
    fn take(&mut self, given: &[(String, String, Value)]) {
        let items = given.iter().map(|(target, property, value)| {
            // It keeps fewer digits.
            let value = value.as_f64().map_or(value.clone(), |v| (v as f32).into());
            json!({ "key": format!("{target}.{property}"), "value": value })
        });
        let done = vec![json!({ "ok": true, "data": null }); given.len()];
        let items = items.collect();
        self.say(&json!({ "event": "result", "uuid": self.1, "data": done }));
        self.tell(&items);
    }

    /// The same, when it has to be exactly this.
    fn takes(&mut self, expected: &[(&str, &str, Value)]) {
        let given = self.given();
        let is = given
            .iter()
            .map(|(at, name, value)| (&**at, &**name, value.clone()));
        assert_eq!(is.collect::<Vec<_>>(), expected);
        self.take(&given);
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

/// What the engine was asked for because of Live.
fn asked_by_live(engine: &Engine) -> Vec<Command> {
    let asked = engine.asked().into_iter();
    let by_live = asked.filter(|(by, _)| by == "Live");
    by_live.map(|(_, command)| command).collect()
}

/// Waits until the engine was asked for as many things as these, and compares.
fn asked(engine: &Engine, expected: &[Command]) {
    let asked = until("the engine is asked", || {
        let asked = asked_by_live(engine);
        (asked.len() >= expected.len()).then_some(asked)
    });
    assert_eq!(asked, expected);
}

fn mute(muted: bool) -> Command {
    Command::Mute { of: hand(), muted }
}

fn fader(db: f64) -> Command {
    Command::Fader { of: hand(), db }
}

fn pan(pan: f64) -> Command {
    let strip = "hand-1".into();
    Command::Pan { strip, pan }
}

/// Waits until the server knows whether the engine mixes.
fn is(server: &crate::Server, state: &str) {
    until("the server knows the engine's state", || {
        (get(server.address, "/api/status").json()["state"] == state).then_some(())
    });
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
    let mut done = vec![fader(0.0), pan(-0.5), mute(true)];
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
    done.extend([fader(-10.0), pan(-0.5), mute(false)]);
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
    is(&server, "on");
    // So it is while its plug-ins are loaded too: it refuses everything.
    engine.change(|now| now.power = false);
    is(&server, "off");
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
    std::thread::sleep(Duration::from_millis(500));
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

/// How the hand stands in Live.
fn stands(volume: f64, pan: f64, muted: bool) -> [(&'static str, &'static str, Value); 3] {
    [
        (HAND_VOLUME, "value", volume.into()),
        (HAND_PAN, "value", pan.into()),
        (HAND, "mute", muted.into()),
    ]
}

#[test]
fn live_goes_with_smixer_while_a_hub_is_here() {
    let (script, port) = Script::start();
    let (engine, server, hubs) = begin(&format!("follow = {port}"));
    is(&server, "on");
    let mut live = script.greet("12.2.5");
    live.answer(&stands(0.85, 0.0, false));
    let mut done = vec![fader(0.0), pan(0.0), mute(false)];
    asked(&engine, &done);

    // Somebody at smixer's own page. Live is given it when the hub comes.
    engine.change(|now| now.state.strips.get_mut("hand-1").unwrap().muted = true);
    let (mut hub, _) = Hub::there(hubs);
    let given = live.given();
    assert_eq!(given, [(HAND.into(), "mute".into(), json!(true))]);
    // While it is busy with that, a fader moves on. It gets the last place, in
    // its own numbers, and nothing of a fader that it does not have.
    hub.set(HANDS_VOLUME, "value", json!(0.2));
    hub.set(HAND_VOLUME, "value", json!(0.3));
    hub.set(HAND_VOLUME, "value", json!(0.390_123_456));
    live.take(&given);
    live.takes(&[(HAND_VOLUME, "value", json!(0.390_123_456))]);

    // What somebody does in Live now is not done here, and not undone there.
    live.tell(&json!([{ "key": format!("{HAND}.mute"), "value": false }]));
    live.settled();
    hub.set(HAND_PAN, "value", json!(-0.5));
    let given = live.given();
    assert_eq!(given, [(HAND_PAN.into(), "value".into(), json!(-0.5))]);
    // What it does not take is not tried for ever.
    let no = json!({ "ok": false, "error": "live error", "errorType": "RuntimeError" });
    live.say(&json!({ "event": "result", "uuid": "lead", "data": [no] }));
    hub.set(HAND_PAN, "value", json!(0.25));
    live.takes(&[(HAND_PAN, "value", json!(0.25))]);
    asked(&engine, &done);

    // The hub is at Live again: that gets the mix people worked with until now,
    // and from then on what is done there counts. What it told before is known.
    live.settled();
    drop(hub);
    live.takes(&[(HAND, "mute", json!(true))]);
    done.push(mute(true));
    asked(&engine, &done);
    live.tell(&json!([{ "key": format!("{HAND_VOLUME}.value"), "value": 0.6 }]));
    done.push(fader(-10.0));
    asked(&engine, &done);
}

#[test]
fn a_live_that_comes_back_is_given_the_faders_of_smixer() {
    let (script, port) = Script::start();
    let (engine, server, hubs) = begin(&format!("follow = {port}"));
    is(&server, "on");
    let (mut hub, _) = Hub::there(hubs);
    hub.set(HAND_VOLUME, "value", json!(0.6));
    hub.set(HAND, "mute", json!(true));
    // With what the file of its set says.
    for _ in 0..2 {
        let mut live = script.greet("12.2.5");
        live.answer(&stands(0.85, 0.0, false));
        live.takes(&[
            (HAND_VOLUME, "value", json!(0.6)),
            (HAND, "mute", json!(true)),
        ]);
    }
    asked(&engine, &[]);
}

#[test]
fn an_engine_that_begins_to_mix_takes_the_faders_of_live_first() {
    let (script, port) = Script::start();
    let (engine, server, hubs) = begin(&format!("follow = {port}"));
    is(&server, "on");
    engine.change(|now| now.power = false);
    is(&server, "off");
    let mut live = script.greet("12.2.5");
    live.answer(&stands(0.6, 0.0, true));
    live.settled();
    // The hub waits for it.
    engine.change(|now| now.power = true);
    let (mut hub, _) = Hub::there(hubs);
    asked(&engine, &[fader(-10.0), pan(0.0), mute(true)]);
    hub.set(HAND_PAN, "value", json!(0.5));
    // Nothing of what the engine had kept.
    live.takes(&[(HAND_PAN, "value", json!(0.5))]);
    assert_eq!(hub.get(HAND_VOLUME, "value"), 0.6);
}

#[test]
fn a_live_that_takes_nothing_is_looked_for_again() {
    let (script, port) = Script::start();
    let (engine, server, hubs) = begin(&format!("follow = {port}"));
    is(&server, "on");
    let mut live = script.greet("12.2.5");
    live.answer(&stands(0.85, 0.0, false));
    asked(&engine, &[fader(0.0), pan(0.0), mute(false)]);
    let (mut hub, _) = Hub::there(hubs);
    hub.set(HAND, "mute", json!(true));
    assert_eq!(live.given().len(), 1);
    // Its script goes on telling that it is there.
    std::thread::spawn(move || {
        let beat = json!({ "event": "heartbeat", "data": { "main_tick_age_ms": 9_999.0 } });
        while live.0.send(Message::text(beat.to_string())).is_ok() {
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    script.greet("12.2.5");
}

/// A page that is logged in.
fn page(server: &crate::Server) -> Page {
    let cookie = log_in(server.address, PIN).cookie();
    Page::open(server.address, &[("cookie", &cookie)]).unwrap()
}

impl Page {
    /// Waits until the server says that Live is so.
    fn hears_of(&mut self, live: Option<LiveView>) -> ServerView {
        self.wait(|message| match message {
            ToPage::Server(server) if server.live == live => Some(server),
            _ => None,
        })
    }

    /// Waits until both were done. Those of two faders wait for nobody.
    fn hears_both(&mut self, mut asked: [u64; 2]) {
        self.wait(|message| {
            if let ToPage::Done { id, error } = message {
                assert_eq!(error, None);
                asked = asked.map(|it| if it == id { 0 } else { it });
            }
            (asked == [0, 0]).then_some(())
        });
    }

    /// Waits for a state of which this is true.
    fn sees(&mut self, is: impl Fn(&State) -> bool) {
        self.wait(|message| match message {
            ToPage::State(state) if is(&state) => Some(()),
            _ => None,
        });
    }
}

const LEADS: Option<LiveView> = Some(LiveView {
    leads: true,
    gone: false,
});
const FOLLOWS: Option<LiveView> = Some(LiveView {
    leads: false,
    gone: false,
});
/// The site file names it, and it does not answer.
const GONE: Option<LiveView> = Some(LiveView {
    leads: false,
    gone: true,
});

#[test]
fn a_page_moves_the_faders_of_live_while_live_leads() {
    let (script, port) = Script::start();
    let (engine, server, hubs) = begin(&format!("follow = {port}"));
    is(&server, "on");
    let mut page = page(&server);
    let told = page.hears_of(GONE);
    // The hands have no marker, and so no strip in fohmixer.
    assert_eq!(told.mix, [hand()]);
    let mut live = script.greet("12.2.5");
    live.answer(&stands(0.85, 0.0, false));
    let mut done = vec![fader(0.0), pan(0.0), mute(false)];
    asked(&engine, &done);
    page.hears_of(LEADS);

    // The page has its answer once the engine has done it too, also before Live
    // tells it as every change; that is nothing new then.
    page.ask(1, fader(-10.0));
    let given = live.given();
    assert_eq!(given, [(HAND_VOLUME.into(), "value".into(), json!(0.6))]);
    live.say(&json!({ "event": "result", "uuid": live.1, "data": [{ "ok": true }] }));
    page.sees(|state| state.strips["hand-1"].fader_db == -10.0);
    assert_eq!(page.answer(1), None);
    live.tell(&json!([{ "key": format!("{HAND_VOLUME}.value"), "value": 0.6_f32 }]));
    live.settled();
    done.push(fader(-10.0));
    asked(&engine, &done);
    page.ask(2, pan(0.5));
    page.ask(3, mute(true));
    live.takes(&[(HAND_PAN, "value", json!(0.5))]);
    live.takes(&[(HAND, "mute", json!(true))]);
    page.hears_both([2, 3]);
    // The engine went with it, and heard nothing of the page itself.
    done.extend([pan(0.5), mute(true)]);
    asked(&engine, &done);
    assert!(engine.asked().iter().all(|(by, _)| by == "Live"));

    // What it does not take, the page is told.
    page.ask(4, mute(false));
    assert_eq!(live.given().len(), 1);
    let no = json!({ "ok": false, "error": "live error", "errorType": "RuntimeError" });
    live.say(&json!({ "event": "result", "uuid": live.1, "data": [no] }));
    assert_eq!(page.answer(4).as_deref(), Some("live error"));

    // What Live does not have is the engine's alone, as is what is no fader.
    let hands = Command::Mute {
        of: Fader::Submaster("hands".into()),
        muted: true,
    };
    page.ask(5, hands.clone());
    assert_eq!(page.answer(5), None);
    let last = engine.asked().pop().unwrap();
    assert!(last.0.starts_with("page") && last.1 == hands, "{last:?}");

    // So is everything while a hub is here, and Live is given it.
    let (_hub, _) = Hub::there(hubs);
    page.hears_of(FOLLOWS);
    page.ask(6, mute(false));
    assert_eq!(page.answer(6), None);
    assert_eq!(engine.asked().pop().unwrap().1, mute(false));
    live.takes(&[(HAND, "mute", json!(false))]);

    drop(live);
    page.hears_of(GONE);
}

#[test]
fn a_page_works_with_live_when_the_engine_is_gone() {
    let (script, port) = Script::start();
    let (engine, server, _) = begin(&format!("follow = {port}"));
    is(&server, "on");
    let mut live = script.greet("12.2.5");
    live.answer(&stands(0.85, 0.0, false));
    asked(&engine, &[fader(0.0), pan(0.0), mute(false)]);
    let mut page = page(&server);
    page.hears_of(LEADS);
    engine.end();
    page.wait(|message| match message {
        ToPage::Server(server) => server.engine.is_none().then_some(()),
        _ => None,
    });

    page.ask(1, mute(true));
    live.takes(&[(HAND, "mute", json!(true))]);
    page.sees(|state| state.strips["hand-1"].muted);
    // What is done in Live itself is seen too.
    live.tell(&json!([
        { "key": format!("{HAND_VOLUME}.value"), "value": 0.6 },
        { "key": format!("{HAND_PAN}.value"), "value": -0.5 },
    ]));
    page.sees(|state| {
        let strip = &state.strips["hand-1"];
        strip.muted && strip.fader_db == -10.0 && strip.pan == -0.5
    });
    // There is nobody for the rest.
    page.ask(2, Command::MeasureAgain);
    assert!(page.answer(2).is_some());
}

#[test]
fn a_page_whose_live_takes_nothing_hears_of_it() {
    let (script, port) = Script::start();
    let (engine, server, _) = begin(&format!("follow = {port}"));
    is(&server, "on");
    let mut live = script.greet("12.2.5");
    live.answer(&stands(0.85, 0.0, false));
    asked(&engine, &[fader(0.0), pan(0.0), mute(false)]);
    let mut page = page(&server);
    page.hears_of(LEADS);
    page.ask(1, mute(true));
    assert_eq!(live.given().len(), 1);
    std::thread::spawn(move || {
        let beat = json!({ "event": "heartbeat", "data": { "main_tick_age_ms": 9_999.0 } });
        while live.0.send(Message::text(beat.to_string())).is_ok() {
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    let why = page.answer(1).unwrap();
    assert!(why.contains("Ableton Live"), "{why}");
}

#[test]
fn an_engine_that_hangs_holds_up_nothing_for_live() {
    let (script, port) = Script::start();
    let (engine, server, _) = begin(&format!("follow = {port}"));
    is(&server, "on");
    let mut live = script.greet("12.2.5");
    live.answer(&stands(0.85, 0.0, false));
    let mut done = vec![fader(0.0), pan(0.0), mute(false)];
    asked(&engine, &done);
    let mut page = page(&server);
    page.hears_of(LEADS);

    // It goes on telling levels, and answers nobody.
    engine.change(|now| now.deaf = true);
    let begun = Instant::now();
    page.ask(1, fader(-10.0));
    live.takes(&[(HAND_VOLUME, "value", json!(0.6))]);
    // What Live has taken, the page is told: its next value is for Live, too.
    page.ask(2, mute(true));
    live.takes(&[(HAND, "mute", json!(true))]);
    page.hears_both([1, 2]);
    page.ask(3, fader(-6.0));
    live.takes(&[(HAND_VOLUME, "value", json!(0.7))]);
    assert_eq!(page.answer(3), None);
    // Of the engine it would hear after twenty seconds.
    assert!(begun.elapsed() < Duration::from_secs(10), "it is held up");
    // The engine was given all of it, in its order.
    done.extend([fader(-10.0), mute(true), fader(-6.0)]);
    asked(&engine, &done);
}

#[test]
fn a_move_that_live_takes_while_the_hub_comes_back_is_done_here_too() {
    let (script, port) = Script::start();
    let (engine, server, hubs) = begin(&format!("follow = {port}"));
    is(&server, "on");
    let mut live = script.greet("12.2.5");
    live.answer(&stands(0.85, 0.0, false));
    let mut done = vec![fader(0.0), pan(0.0), mute(false)];
    asked(&engine, &done);
    let mut page = page(&server);
    page.hears_of(LEADS);

    // Live is given the move, and the hub is here before it has answered.
    page.ask(1, fader(-10.0));
    let given = live.given();
    let (mut hub, _) = Hub::there(hubs);
    page.hears_of(FOLLOWS);
    live.take(&given);
    page.sees(|state| state.strips["hand-1"].fader_db == -10.0);
    assert_eq!(page.answer(1), None);
    done.push(fader(-10.0));
    asked(&engine, &done);
    // Both have it: Live is given nothing but what is new.
    hub.set(HAND_PAN, "value", json!(0.5));
    live.takes(&[(HAND_PAN, "value", json!(0.5))]);
}

#[test]
fn what_the_hub_moves_on_is_not_taken_back_by_an_older_move() {
    let (script, port) = Script::start();
    let (engine, server, hubs) = begin(&format!("follow = {port}"));
    is(&server, "on");
    let mut live = script.greet("12.2.5");
    live.answer(&stands(0.85, 0.0, false));
    let done = [fader(0.0), pan(0.0), mute(false)];
    asked(&engine, &done);
    let mut page = page(&server);
    page.hears_of(LEADS);
    page.ask(1, fader(-10.0));
    let given = live.given();
    let of_the_page = live.1.clone();
    let (mut hub, _) = Hub::there(hubs);
    hub.set(HAND_VOLUME, "value", json!(0.7));
    // It has both now, the older one first.
    let newer = live.given();
    assert_eq!(newer, [(HAND_VOLUME.into(), "value".into(), json!(0.7))]);
    let of_the_hub = std::mem::replace(&mut live.1, of_the_page);
    live.take(&given);
    assert_eq!(page.answer(1), None);
    live.1 = of_the_hub;
    live.take(&newer);
    // Live took the older one last as far as anybody knows here: once more.
    live.takes(&[(HAND_VOLUME, "value", json!(0.7))]);
    assert_eq!(hub.get(HAND_VOLUME, "value"), 0.7);
    asked(&engine, &done);
}

#[test]
fn a_press_on_the_page_always_has_its_effect_in_both() {
    let (script, port) = Script::start();
    let (engine, server, hubs) = begin(&format!("follow = {port}"));
    is(&server, "on");
    let mut live = script.greet("12.2.5");
    live.answer(&stands(0.85, 0.0, false));
    let mut done = vec![fader(0.0), pan(0.0), mute(false)];
    asked(&engine, &done);
    let mut page = page(&server);
    let (mut hub, _) = Hub::there(hubs);
    page.hears_of(FOLLOWS);
    hub.set(HAND, "mute", json!(true));
    page.sees(|state| state.strips["hand-1"].muted);
    live.takes(&[(HAND, "mute", json!(true))]);
    live.tell(&json!([{ "key": format!("{HAND}.mute"), "value": false }]));
    live.settled();
    // Live does not even take it back when the hub goes.
    drop(hub);
    assert_eq!(live.given(), [(HAND.into(), "mute".into(), json!(true))]);
    let no = json!({ "ok": false, "error": "live error", "errorType": "RuntimeError" });
    live.say(&json!({ "event": "result", "uuid": live.1, "data": [no] }));
    asked(&engine, &done);

    // It is open there and muted here, and the page shows what is here.
    page.ask(1, mute(false));
    live.takes(&[(HAND, "mute", json!(false))]);
    page.sees(|state| !state.strips["hand-1"].muted);
    assert_eq!(page.answer(1), None);
    done.push(mute(false));
    asked(&engine, &done);
}

#[test]
fn live_gets_the_last_mix_when_the_engine_ends_under_the_hub() {
    let (script, port) = Script::start();
    let (engine, server, hubs) = begin(&format!("follow = {port}"));
    is(&server, "on");
    let mut live = script.greet("12.2.5");
    live.answer(&stands(0.85, 0.0, false));
    let done = [fader(0.0), pan(0.0), mute(false)];
    asked(&engine, &done);
    let mut page = page(&server);
    let (mut hub, _) = Hub::there(hubs);
    page.hears_of(FOLLOWS);
    hub.set(HAND_PAN, "value", json!(0.5));
    let given = live.given();
    // While Live is busy with that, a microphone is closed, and the engine goes.
    hub.set(HAND, "mute", json!(true));
    engine.cut();
    let of_the_hub = live.1.clone();
    assert_eq!(
        live.given(),
        [(HAND_PAN.into(), "value".into(), json!(0.5))]
    );
    let again = std::mem::replace(&mut live.1, of_the_hub);
    live.take(&given);
    live.1 = again;
    live.take(&given);
    live.takes(&[(HAND, "mute", json!(true))]);
    // An engine that is there again gets it from Live, and never an open one.
    page.hears_of(LEADS);
    page.sees(|state| state.strips["hand-1"].muted);
    until("the engine is told", || {
        (asked_by_live(&engine).len() >= done.len() + 3).then_some(())
    });
    let told = asked_by_live(&engine).split_off(done.len());
    assert!(!told.contains(&mute(false)), "{told:?}");
    assert!(!told.contains(&pan(0.0)), "{told:?}");
    assert!(told.contains(&mute(true)), "{told:?}");
    // From now on Live counts.
    live.tell(&json!([{ "key": format!("{HAND}.mute"), "value": false }]));
    until("the engine follows Live", || {
        (asked_by_live(&engine).last() == Some(&mute(false))).then_some(())
    });
}

#[test]
fn an_engine_switched_off_and_on_under_the_hub_keeps_the_mix_of_the_hub() {
    let (script, port) = Script::start();
    let (engine, server, hubs) = begin(&format!("follow = {port}"));
    is(&server, "on");
    let mut live = script.greet("12.2.5");
    live.answer(&stands(0.85, 0.0, false));
    let done = [fader(0.0), pan(0.0), mute(false)];
    asked(&engine, &done);
    let (mut hub, _) = Hub::there(hubs);
    hub.set(HAND, "mute", json!(true));
    live.takes(&[(HAND, "mute", json!(true))]);
    // Somebody opens it in Live, which does not count now.
    live.tell(&json!([{ "key": format!("{HAND}.mute"), "value": false }]));
    live.settled();
    // So quickly that the hub may not even notice.
    engine.change(|now| now.power = false);
    engine.change(|now| now.power = true);
    until("the engine is told", || {
        (asked_by_live(&engine).len() >= done.len() + 3).then_some(())
    });
    let told = asked_by_live(&engine).split_off(done.len());
    assert!(told.contains(&mute(true)), "{told:?}");
    assert!(!told.contains(&mute(false)), "{told:?}");
}

#[test]
fn an_older_echo_of_live_does_not_undo_what_it_is_handed() {
    let (script, port) = Script::start();
    let (engine, server, hubs) = begin(&format!("follow = {port}"));
    is(&server, "on");
    let mut live = script.greet("12.2.5");
    live.answer(&stands(0.85, 0.0, false));
    let mut done = vec![fader(0.0), pan(0.0), mute(false)];
    asked(&engine, &done);
    let (mut hub, _) = Hub::there(hubs);
    hub.set(HAND_VOLUME, "value", json!(0.6));
    let older = live.given();
    let of_the_hub = live.1.clone();
    hub.set(HAND_VOLUME, "value", json!(0.7));
    drop(hub);
    let newer = live.given();
    assert_eq!(newer, [(HAND_VOLUME.into(), "value".into(), json!(0.7))]);
    let handed = std::mem::replace(&mut live.1, of_the_hub);
    live.take(&older);
    live.settled();
    live.1 = handed;
    live.take(&newer);
    live.settled();
    done.push(fader(-6.0));
    asked(&engine, &done);
}

#[test]
fn moves_of_two_faders_at_once_are_done_once_each() {
    let (script, port) = Script::start();
    let (engine, server, _) = begin(&format!("follow = {port}"));
    is(&server, "on");
    let mut live = script.greet("12.2.5");
    live.answer(&stands(0.85, 0.0, false));
    let mut done = vec![fader(0.0), pan(0.0), mute(false)];
    asked(&engine, &done);
    let mut page = page(&server);
    page.hears_of(LEADS);
    page.ask(1, fader(-10.0));
    page.ask(2, pan(0.5));
    // Live takes both in one tick, and tells both at its end.
    for _ in 0..2 {
        assert_eq!(live.given().len(), 1);
        live.say(&json!({ "event": "result", "uuid": live.1, "data": [{ "ok": true }] }));
    }
    live.tell(&json!([
        { "key": format!("{HAND_VOLUME}.value"), "value": 0.6_f32 },
        { "key": format!("{HAND_PAN}.value"), "value": 0.5 },
    ]));
    page.hears_both([1, 2]);
    done.extend([fader(-10.0), pan(0.5)]);
    asked(&engine, &done);
    // Somebody moves one of them in Live, back to where it was before.
    live.tell(&json!([{ "key": format!("{HAND_VOLUME}.value"), "value": 0.85 }]));
    live.tell(&json!([{ "key": format!("{HAND_VOLUME}.value"), "value": 0.6_f32 }]));
    let last = until("the engine follows Live", || {
        let asked = asked_by_live(&engine);
        (asked.len() >= done.len() + 2).then_some(asked)
    });
    assert_eq!(last.len(), done.len() + 2);
    assert_eq!(last[done.len()], fader(0.0));
    // It is not given back what it said itself.
    std::thread::sleep(Duration::from_millis(300));
    page.ask(3, mute(true));
    live.takes(&[(HAND, "mute", json!(true))]);
}

#[test]
fn what_a_page_moves_while_live_is_away_is_given_to_it() {
    let (script, port) = Script::start();
    let (engine, server, _) = begin(&format!("follow = {port}"));
    is(&server, "on");
    let mut live = script.greet("12.2.5");
    live.answer(&stands(0.85, 0.0, false));
    let mut done = vec![fader(0.0), pan(0.0), mute(false)];
    asked(&engine, &done);
    let mut page = page(&server);
    page.hears_of(LEADS);
    drop(live);
    page.hears_of(GONE);
    // The engine alone does it now.
    for (id, command) in [(1, mute(true)), (2, fader(-10.0)), (3, fader(-6.0))] {
        page.ask(id, command.clone());
        assert_eq!(page.answer(id), None);
        let (by, last) = engine.asked().pop().unwrap();
        assert!(by.starts_with("page") && last == command, "{by}: {last:?}");
    }

    // It comes back with what its file says. That counts for the pan alone.
    let mut live = script.greet("12.2.5");
    live.answer(&stands(0.85, 0.25, false));
    live.takes(&[(HAND_VOLUME, "value", json!(0.7))]);
    live.takes(&[(HAND, "mute", json!(true))]);
    page.hears_of(LEADS);
    until("Live's answers are done", || {
        (asked_by_live(&engine).len() == done.len() + 3).then_some(())
    });
    done.extend([pan(0.25), fader(-6.0), mute(true)]);
    asked(&engine, &done);

    // Once, not every time it comes back.
    drop(live);
    let mut live = script.greet("12.2.5");
    live.answer(&stands(0.85, 0.0, false));
    done.extend([fader(0.0), pan(0.0), mute(false)]);
    asked(&engine, &done);
}

#[test]
fn what_nobody_could_do_is_not_given_to_live_later() {
    let (script, port) = Script::start();
    let (engine, server, _) = begin(&format!("follow = {port}"));
    is(&server, "on");
    let mut page = page(&server);
    page.hears_of(GONE);
    engine.change(|now| now.power = false);
    is(&server, "off");
    page.ask(1, mute(true));
    assert!(page.answer(1).is_some());
    let mut live = script.greet("12.2.5");
    live.answer(&stands(0.85, 0.0, false));
    page.hears_of(LEADS);
    page.ask(2, pan(0.5));
    live.takes(&[(HAND_PAN, "value", json!(0.5))]);
    assert_eq!(page.answer(2), None);
}

#[test]
fn live_is_handed_what_a_hub_did_while_it_was_away() {
    let (script, port) = Script::start();
    let (engine, server, hubs) = begin(&format!("follow = {port}"));
    is(&server, "on");
    let mut page = page(&server);
    page.hears_of(GONE);
    page.ask(1, fader(-10.0));
    assert_eq!(page.answer(1), None);
    let (mut hub, _) = Hub::there(hubs);
    hub.set(HAND_VOLUME, "value", json!(0.7));
    hub.set(HAND, "mute", json!(true));
    drop(hub);
    // The hub's is newer than the page's, and this is newer than the hub's.
    page.ask(2, mute(false));
    assert_eq!(page.answer(2), None);
    let mut live = script.greet("12.2.5");
    live.answer(&stands(0.85, 0.25, true));
    for (at, name, value) in [
        (HAND_VOLUME, "value", json!(0.7)),
        (HAND_PAN, "value", json!(0.0)),
        (HAND, "mute", json!(false)),
    ] {
        live.takes(&[(at, name, value)]);
    }
    asked(&engine, &[fader(-6.0), pan(0.0), mute(false)]);
}

#[test]
fn a_server_that_starts_without_an_engine_knows_the_last_mix() {
    let (script, port) = Script::start();
    let (engine, mut server, _) = begin(&format!("follow = {port}"));
    is(&server, "on");
    let mut live = script.greet("12.2.5");
    live.answer(&stands(0.6625, 0.0, false));
    let file = server.data().join("last.json");
    until("the mix is on the disk", || {
        live.say(&json!({ "event": "heartbeat", "data": { "main_tick_age_ms": 1.0 } }));
        let kept = std::fs::read_to_string(&file).ok()?;
        kept.contains("-7.5").then_some(())
    });
    engine.end();
    server.again();
    let mut page = page(&server);
    let known = page.wait(|message| match message {
        ToPage::Desk(desk) => Some(desk),
        _ => None,
    });
    assert_eq!(known, desk());
    page.sees(|state| state.strips["hand-1"].fader_db == -7.5);

    // So the page has faders for Live.
    let mut live = script.greet("12.2.5");
    live.answer(&stands(0.85, 0.0, false));
    page.sees(|state| state.strips["hand-1"].fader_db == 0.0);
    page.ask(1, mute(true));
    live.takes(&[(HAND, "mute", json!(true))]);
    page.sees(|state| state.strips["hand-1"].muted);

    // A file that is broken stops nothing.
    std::fs::write(&file, "{ \"desk\": ").unwrap();
    server.again();
    let mut page = self::page(&server);
    page.ask(1, mute(true));
    let mut known = false;
    page.wait(|message| {
        known |= matches!(message, ToPage::Desk(_));
        matches!(message, ToPage::Done { .. }).then_some(())
    });
    assert!(!known);
}

#[test]
fn what_the_engine_has_not_done_yet_is_not_undone_in_live() {
    let (script, port) = Script::start();
    let (engine, server, hubs) = begin(&format!("follow = {port}"));
    is(&server, "on");
    let mut live = script.greet("12.2.5");
    live.answer(&stands(0.85, 0.0, false));
    asked(&engine, &[fader(0.0), pan(0.0), mute(false)]);
    let mut page = page(&server);
    page.hears_of(LEADS);
    // Live has closed a microphone, and the engine does not get to it.
    engine.change(|now| now.deaf = true);
    page.ask(1, mute(true));
    live.takes(&[(HAND, "mute", json!(true))]);
    assert_eq!(page.answer(1), None);
    let (_hub, _) = Hub::there(hubs);
    page.hears_of(FOLLOWS);
    let stream = live.0.get_ref();
    let long = Some(Duration::from_millis(500));
    stream.set_read_timeout(long).unwrap();
    let given = live.0.read();
    assert!(given.is_err(), "{given:?}");
}
