//! The commands of the hub, their answers, and what it is told.

use fohmixer_proto::meter::live_value;
use fohmixer_proto::volume::value2db;
use serde_json::{Value, json};
use sx_proto::{Command, Fader, SoundValues, StripValues, Values};
use tokio_tungstenite::tungstenite::Message;

use super::{Hub, VOLUME, begin};
use crate::engine::Now;
use crate::until;

#[test]
fn a_fader_moves_from_both_sides() {
    let (engine, _server, port) = begin("");
    let (mut hub, _) = Hub::there(port);
    let (key, now) = hub.listen(VOLUME, "value", true);
    assert_eq!(now["display"], "0.00 dB");
    let volume = 0.421_234_567_891_234;
    hub.set(VOLUME, "value", volume.into());
    let command = Command::Fader {
        of: Fader::Strip("hand-1".into()),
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

/// The hub keeps what it was told last, and gives that to whoever reads back
/// what was set just now.
#[test]
fn what_was_set_is_told_before_the_answer() {
    let (_engine, _server, port) = begin("");
    let (mut hub, _) = Hub::there(port);
    let track = "live_set tracks[name=Hand one]";
    let (key, _) = hub.listen(track, "mute", false);
    for nth in 0..200 {
        let new = json!({ "key": key, "value": nth % 2 == 0 });
        hub.came.clear();
        hub.set(track, "mute", new["value"].clone());
        let mut told = hub.came.iter().filter_map(|it| it["data"].as_array());
        assert!(told.any(|items| items.contains(&new)), "{nth}");
    }
}

#[test]
fn levels_are_told_when_they_change() {
    let (engine, _server, port) = begin("");
    let level = |now: &mut Now, db: f32| {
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
