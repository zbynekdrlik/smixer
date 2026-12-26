//! The same requests to smixer and to fohmixer's control script, which runs
//! on fohmixer's simulator of Live with the same set: the same answers.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};

use fohmixer_proto::stream_proof::{BUS, HAND1_SYNC, STREAM_TRACK};
use fohmixer_proto::volume::value2db;
use serde_json::{Value, json};
use sx_proto::FADER_MIN_DB;

use crate::http::Socket;
use crate::smixer::Smixer;
use crate::{fohmixer, until};

/// The rehearsal's set, as the simulator is told it.
fn set() -> Value {
    let device = |name: &str, class: &str| json!({ "name": name, "class_name": class });
    let marker = |text: &str| device(text, "Tuner");
    let loudness = || device("FohMixer LUFS", "MxDeviceAudioEffect");
    let group = |name: &str, devices: Value, children: Value| {
        json!({
            "name": name, "devices": devices, "children": children,
            "input": { "type": "No Input" },
        })
    };
    let plain = |name: &str, devices: Value| json!({ "name": name, "devices": devices });
    let hands = json!([
        plain(
            HAND1_SYNC,
            json!([marker("\"HAND 1\" +G:MBC:1 +LUFS:-18"), loudness()])
        ),
        plain(
            "Hand 2 st",
            json!([marker("\"HAND 2\" +G:MBC:2 +LUFS:-18"), loudness()])
        ),
        plain("Moderator st", json!([marker("\"MOD\" +G:MBC:3 +MG")])),
    ]);
    let ready = json!([
        plain("Band 2 st", json!([marker("\"BAND 2\" +G:MBC:6")])),
        plain("CG st", json!([marker("\"CG\" +G:MBC:4 +HOME:-6")])),
    ]);
    let band = json!([plain(
        "Band st",
        json!([marker("\"BAND\" +G:MBC:5 +LUFS"), loudness()])
    )]);
    let room = json!([plain("AMBIENCE 1", json!([]))]);
    let mut bus = group(
        BUS,
        json!([]),
        json!([
            group(
                "Hands grp",
                json!([marker("\"ALL HANDS\" +G:MBC:7")]),
                hands
            ),
            group("AMBIENCE", json!([]), room),
            group("BAND", json!([]), band),
            group("ALREADY MASTERED", json!([]), ready),
        ]),
    );
    bus["output"] = json!({ "type": STREAM_TRACK });
    json!({
        "name": "smixer",
        "tracks": [bus, {
            "name": STREAM_TRACK,
            "devices": [marker("+CTRL:stream"), loudness()],
            "input": { "type": "No Input" },
            "output": { "type": "Ext. Out", "channel": "1/2 Stream L Stream R" },
        }],
        "returns": [],
        "master": { "name": "Main", "output": { "type": "No Output" } },
    })
}

/// fohmixer's control script on its simulator of Live.
struct Simulator {
    process: Child,
    port: u16,
}

impl Simulator {
    fn start(folder: &Path) -> Self {
        let site = folder.join("set.json");
        std::fs::write(&site, set().to_string()).unwrap();
        let mut process = Command::new("python3")
            .arg(fohmixer().join("sim/host.py"))
            .args(["--port", "0", "--instance", "mbc", "--site"])
            .arg(&site)
            .arg("--log-dir")
            .arg(folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(process.stdout.take().unwrap()).lines();
        let port = until("the simulator", || {
            let line = lines.next().expect("the simulator runs").unwrap();
            line.strip_prefix("READY ")?.parse().ok()
        });
        Self { process, port }
    }
}

impl Drop for Simulator {
    fn drop(&mut self) {
        // It may have ended already.
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

struct Script(Socket);

impl Script {
    fn open(port: u16) -> Self {
        let mut socket = until("the script", || Socket::open(port, "/", &[]));
        let greeting = socket.next();
        assert_eq!(greeting["event"], "connect");
        assert_eq!(greeting["data"]["instance"], "mbc");
        assert_eq!(greeting["data"]["set_name"], "smixer");
        assert_eq!(greeting["data"]["proto"], 1);
        Self(socket)
    }

    fn ask(&mut self, commands: &[Value]) -> Vec<Value> {
        self.0.say(&json!({ "uuid": "c1", "commands": commands }));
        self.0.wait("the answers", |message| {
            (message["event"] == "result").then(|| message["data"].as_array().unwrap().clone())
        })
    }

    /// What is told next about `key`.
    fn told(&mut self, key: &Value) -> Value {
        self.0.wait("a value", |message| {
            let items = message["data"].as_array()?.iter();
            items.into_iter().find(|item| item["key"] == *key).cloned()
        })
    }
}

/// Without the number of an object, as in "live_7.value". What is wrong with a
/// target that is no path, each says in its own words.
fn numberless(text: &str) -> String {
    if text.starts_with("syntax") {
        return "syntax".into();
    }
    let Some((before, after)) = text.split_once("live_") else {
        return text.to_owned();
    };
    let after = after.trim_start_matches(|c: char| c.is_ascii_digit());
    format!("{before}live_{after}")
}

/// Without the numbers by which a program knows its objects: each has its own.
fn plain(mut value: Value) -> Value {
    match &mut value {
        Value::Array(items) => {
            for item in items {
                *item = plain(item.take());
            }
        }
        Value::Object(fields) => {
            if let Some(reference) = fields.remove("$ref") {
                assert!(reference.as_str().unwrap().starts_with("live_"));
            }
            for name in ["key", "error"] {
                if let Some(Value::String(text)) = fields.get_mut(name) {
                    *text = numberless(text);
                }
            }
            for (_, field) in fields {
                *field = plain(field.take());
            }
        }
        _ => {}
    }
    value
}

fn get(target: &str, property: &str) -> Value {
    json!({ "target": target, "name": "get_prop", "args": { "prop": property } })
}

fn shown(target: &str, name: &str) -> Value {
    json!({ "target": target, "name": name, "args": { "prop": "value", "display": true } })
}

fn set_to(target: &str, property: &str, value: Value) -> Value {
    json!({ "target": target, "name": "set_prop", "args": { "prop": property, "value": value } })
}

/// Everything the hub reads of a set with so many tracks.
fn reads(tracks: usize) -> Vec<Value> {
    let mut reads = vec![
        get("live_set", "name"),
        get("live_set", "is_playing"),
        get("live_set", "tracks"),
        get("live_set", "visible_tracks"),
        get("live_set", "return_tracks"),
        get("live_set", "cue_points"),
        get("live_set", "master_track"),
        get("live_set master_track", "name"),
        get("live_set master_track", "devices"),
        get("live_set master_track output_routing_type", "display_name"),
        get("live_set tracks[name=Sections]", "arrangement_clips"),
    ];
    for track in 0..tracks {
        let at = format!("live_set tracks {track}");
        for property in ["name", "mute", "is_foldable", "group_track", "devices"] {
            reads.push(get(&at, property));
        }
        let group = format!("{at} group_track");
        reads.extend([get(&group, "name"), get(&group, "fold_state")]);
        for routing in [
            "output_routing_type",
            "output_routing_channel",
            "input_routing_type",
        ] {
            reads.push(get(&format!("{at} {routing}"), "display_name"));
        }
        let mixer = format!("{at} mixer_device");
        reads.push(get(&mixer, "sends"));
        for parameter in ["volume", "panning"] {
            let parameter = format!("{mixer} {parameter}");
            reads.push(shown(&parameter, "get_prop"));
            reads.push(shown(&parameter, "add_listener"));
            reads.push(get(&parameter, "min"));
            reads.push(get(&parameter, "max"));
        }
        for device in 0..2 {
            let device = format!("{at} devices {device}");
            reads.extend([get(&device, "name"), get(&device, "class_name")]);
        }
    }
    reads
}

/// What nobody should ask, and how it is refused.
fn mistakes() -> Vec<Value> {
    let volume = "live_set tracks 2 mixer_device volume";
    let command =
        |name: &str, args: Value| json!({ "target": "live_set", "name": name, "args": args });
    vec![
        json!(5),
        json!({ "target": "live_set" }),
        json!({ "name": "get_prop" }),
        command("", json!({})),
        command("_x", json!({})),
        command("nothing_like_it", json!([])),
        command("get_prop", json!([])),
        command("get_prop", json!({})),
        command("get_prop", json!({ "prop": "name", "y": 1, "x": 1 })),
        command("get_prop", json!({ "prop": "" })),
        command("get_prop", json!({ "prop": 5 })),
        command("get_prop", json!({ "prop": "_x" })),
        command("get_prop", json!({ "prop": "x" })),
        command("set_prop", json!({ "prop": "tracks" })),
        command("set_prop", json!({ "prop": "x", "value": 1 })),
        command("add_listener", json!({ "prop": "name" })),
        command("add_listener", json!({ "prop": "x" })),
        command("remove_listener", json!({ "prop": "visible_tracks" })),
        get("live_set tracks 99", "name"),
        get("live_set tracks[name=No]", "name"),
        get("live_set tracks[name=No", "name"),
        get("live_set tracks 0 group_track", "name"),
        get("live_set nothing", "name"),
        get("live_set _x", "name"),
        get("elsewhere", "name"),
        get("", "name"),
        json!({ "target": { "$ref": "live_99999" }, "name": "get_prop", "args": { "prop": "name" } }),
        json!({ "target": 5, "name": "get_prop", "args": { "prop": "name" } }),
        set_to(volume, "value", json!(1.5)),
        set_to(volume, "value", json!(-0.5)),
        set_to(
            "live_set tracks 2 mixer_device panning",
            "value",
            json!(1.5),
        ),
    ]
}

fn property(command: &Value) -> &str {
    command["args"]["prop"].as_str().unwrap_or_default()
}

fn without_path(mut answer: Value) -> Value {
    let told = match &mut answer["data"] {
        Value::Array(objects) => objects.iter_mut().collect(),
        object => vec![object],
    };
    for object in told {
        if let Value::Object(fields) = object {
            assert!(fields.remove("path").is_some());
        }
    }
    answer
}

/// Both answers to every command, side by side.
fn compare(commands: &[Value], ours: Vec<Value>, theirs: Vec<Value>) {
    assert_eq!((ours.len(), theirs.len()), (commands.len(), commands.len()));
    let mut other = Vec::new();
    for ((command, ours), theirs) in commands.iter().zip(ours).zip(theirs) {
        let (mut ours, mut theirs) = (plain(ours), plain(theirs));
        // Live names an object by the way somebody came to it, smixer always
        // by its place among the tracks. Both ways lead to it.
        if ["group_track", "visible_tracks"].contains(&property(command)) {
            ours = without_path(ours);
            theirs = without_path(theirs);
        }
        if ours != theirs {
            other.push(format!("{command}\n  smixer: {ours}\n  Live:   {theirs}"));
        }
    }
    assert!(other.is_empty(), "{}", other.join("\n"));
}

#[test]
fn smixer_answers_as_the_script_in_live() {
    let folder = tempfile::tempdir().unwrap();
    let simulator = Simulator::start(folder.path());
    let smixer = Smixer::start();
    let mut theirs = Script::open(simulator.port);
    let mut ours = Script::open(smixer.live);

    let tracks = &ours.ask(&[get("live_set", "tracks")])[0]["data"];
    let reads = reads(tracks.as_array().unwrap().len());
    compare(&reads, ours.ask(&reads), theirs.ask(&reads));
    let mistakes = mistakes();
    compare(&mistakes, ours.ask(&mistakes), theirs.ask(&mistakes));

    // What is written is told to who listens, also to who wrote it.
    let volume = "live_set tracks[name=Hand 2 st] mixer_device volume";
    let pan = "live_set tracks[name=Hand 2 st] mixer_device panning";
    let listen = [shown(volume, "add_listener"), shown(pan, "add_listener")];
    let keys = |answers: Vec<Value>| [0, 1].map(|nth| answers[nth]["data"]["key"].clone());
    let (our_keys, their_keys) = (keys(ours.ask(&listen)), keys(theirs.ask(&listen)));
    let steps = [
        1.0,
        0.85,
        0.421_234_567_891_234,
        0.4,
        0.39,
        0.2,
        0.1,
        0.01,
        0.0,
        0.61,
    ];
    let steps = (steps.iter().map(|step| (0, volume, *step)))
        .chain([-1.0, -0.5, 0.013, 0.5, 1.0, 0.0].map(|step| (1, pan, step)));
    for (nth, target, value) in steps {
        let write = [set_to(target, "value", value.into())];
        compare(&write, ours.ask(&write), theirs.ask(&write));
        let (ours, theirs) = (ours.told(&our_keys[nth]), theirs.told(&their_keys[nth]));
        assert_eq!(plain(ours), plain(theirs), "{target} {value}");
    }
}

#[test]
fn both_have_the_same_faders_whoever_has_the_hub() {
    let folder = tempfile::tempdir().unwrap();
    let simulator = Simulator::start(folder.path());
    let mut live = Script::open(simulator.port);
    let hand = "live_set tracks[name=Hand 2 st]";
    let volume = "live_set tracks[name=Hand 2 st] mixer_device volume";
    let pan = "live_set tracks[name=Hand 2 st] mixer_device panning";
    let hands = "live_set tracks[name=Hands grp] mixer_device volume";
    let ambience = "live_set tracks[name=AMBIENCE] mixer_device volume";
    // How it stands before smixer comes.
    live.ask(&[
        set_to(volume, "value", 0.42.into()),
        set_to(hand, "mute", true.into()),
        // The site file does not name it, so it is not followed.
        set_to(ambience, "value", 0.3.into()),
    ]);
    let smixer = Smixer::beside(simulator.port);

    // Without a hub Live leads. What smixer has is seen on its page.
    let mut page = smixer.page();
    let mut stands = |volume: f64, hands: f64, pan: f64, muted: bool| {
        page.shows("the faders of Live", |state| {
            let hand = &state["strips"]["hand-2"];
            let is = |of: &Value, volume| {
                let db = of["fader_db"].as_f64().unwrap();
                // Live keeps fewer digits.
                (db - value2db(volume).max(FADER_MIN_DB)).abs() < 1e-4
            };
            is(hand, volume)
                && is(&state["submasters"]["hands"], hands)
                && (hand["pan"].as_f64().unwrap() - pan).abs() < 1e-6
                && hand["muted"] == muted
                && state["submasters"]["ambience"]["fader_db"] == 0.0
        });
    };
    stands(0.42, 0.85, 0.0, true);
    for (write, is) in [
        (
            set_to(volume, "value", 0.61.into()),
            (0.61, 0.85, 0.0, true),
        ),
        (set_to(pan, "value", json!(-0.5)), (0.61, 0.85, -0.5, true)),
        (set_to(hands, "value", 0.0.into()), (0.61, 0.0, -0.5, true)),
        (set_to(hands, "value", 0.2.into()), (0.61, 0.2, -0.5, true)),
        (set_to(hand, "mute", false.into()), (0.61, 0.2, -0.5, false)),
    ] {
        live.ask(std::slice::from_ref(&write));
        stands(is.0, is.1, is.2, is.3);
    }

    // With a hub smixer leads.
    let mut ours = Script::open(smixer.live);
    let looks = [
        shown(volume, "get_prop"),
        shown(pan, "get_prop"),
        shown(hands, "get_prop"),
        get(hand, "mute"),
    ];
    // The text is what an operator reads.
    let read = |script: &mut Script| {
        let answers = script.ask(&looks).into_iter();
        let said = answers.map(|answer| match &answer["data"]["display"] {
            Value::Null => answer["data"].clone(),
            text => text.clone(),
        });
        said.collect::<Vec<_>>()
    };
    assert_eq!(read(&mut ours), read(&mut live));
    for (write, nth, says) in [
        (set_to(volume, "value", 0.42.into()), 0, json!("-17.2 dB")),
        (set_to(volume, "value", 1.0.into()), 0, json!("6.00 dB")),
        (set_to(pan, "value", 0.5.into()), 1, json!("25R")),
        (set_to(hands, "value", 0.0.into()), 2, json!("-inf dB")),
        (set_to(hands, "value", 0.7.into()), 2, json!("-6.00 dB")),
        (set_to(hand, "mute", true.into()), 3, json!(true)),
    ] {
        ours.ask(std::slice::from_ref(&write));
        let expected = read(&mut ours);
        assert_eq!(expected[nth], says);
        until("Live goes with it", || {
            (read(&mut live) == expected).then_some(())
        });
    }
    // Nobody asked for the fader that is not followed.
    let not_followed = &live.ask(&[get(ambience, "value")])[0]["data"];
    assert!((not_followed.as_f64().unwrap() - 0.3).abs() < 1e-6);

    // What is moved at Live once the hub has gone counts again.
    drop(ours);
    until("Live leads", || {
        live.ask(&[set_to(pan, "value", 0.0.into())]);
        live.ask(&[set_to(pan, "value", json!(-1.0))]);
        let mut now = None;
        smixer.page().shows("a state", |state| {
            now = state["strips"]["hand-2"]["pan"].as_f64();
            true
        });
        now.filter(|pan| *pan == -1.0)
    });
}
