//! When it is there for the hub, and what it says of itself.

use std::net::{Ipv4Addr, UdpSocket};
use std::time::{Duration, Instant};

use fohmixer_proto::lufs::wire;
use fohmixer_proto::stream_proof::STREAM_TRACK;
use serde_json::json;
use sx_proto::{Loud, SoundValues, StreamValues, StripValues, Values};

use super::{Hub, VOLUME, begin};
use crate::{BOUND, Server, free_port, until};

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
    let mut youngest = f64::INFINITY;
    for _ in 0..10 {
        let age = hub.wait("a heartbeat", |message| {
            assert!(message["ts"].as_u64().unwrap() > 1_700_000_000_000);
            let is_one = message["event"] == "heartbeat";
            is_one.then(|| message["data"]["main_tick_age_ms"].as_f64().unwrap())
        });
        youngest = youngest.min(age);
    }
    // The engine tells the levels every 66 ms. This computer may be slow, but
    // not ten times in a row.
    assert!((0.0..100.0).contains(&youngest), "{youngest}");
    let took = begun.elapsed();
    assert!(took > Duration::from_millis(800), "{took:?}");
    // A page of a browser on the same computer must not move the faders.
    let page = [("origin", "http://127.0.0.1")];
    assert_eq!(Hub::open(port, &page).err(), Some(400));
}

#[test]
fn nothing_is_answered_for_an_engine_that_hangs() {
    let hub_takes_loudness = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let to = hub_takes_loudness.local_addr().unwrap();
    let (engine, _server, port) = begin(&format!("loudness = \"{to}\"\nsend_loudness = true"));
    let (mut hub, _) = Hub::there(port);
    engine.change(|now| now.silent = true);
    let silent = Instant::now();
    hub.wait("a heartbeat that says so", |message| {
        let age = message["data"]["main_tick_age_ms"].as_f64()?;
        (age > 1_000.0).then_some(())
    });
    // What it said last may be wrong by now: neither a proof nor a reading.
    let get = json!({ "target": VOLUME, "name": "get_prop", "args": { "prop": "value" } });
    hub.say(json!({ "uuid": "late", "commands": [get] }).to_string());
    hub_takes_loudness.set_nonblocking(true).unwrap();
    let readings = || std::iter::from_fn(|| hub_takes_loudness.recv(&mut [0; 1024]).ok());
    assert!(readings().count() > 0);
    for _ in 0..5 {
        assert_eq!(hub.next()["event"], "heartbeat");
    }
    assert_eq!(readings().count(), 0);
    // After five seconds the server gives it up, and there is nobody to ask.
    assert!(
        silent.elapsed() < Duration::from_secs(4),
        "too slow to tell"
    );
    engine.change(|now| now.silent = false);
    let answer = hub.wait("the answer", |message| {
        (message["uuid"] == "late").then(|| message["data"][0].clone())
    });
    assert_eq!(answer, json!({ "ok": true, "data": 0.85 }));
    until("the loudness", || (readings().count() > 0).then_some(()));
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
    // It comes back by itself.
    let (mut hub, _) = Hub::there(port);
    // Another mixer has other tracks: whoever knows the old ones has to ask
    // anew.
    let last = "live_set tracks 3";
    assert_eq!(hub.get(last, "name"), STREAM_TRACK);
    engine.change(|now| {
        let mut strip = now.desk.strips[0].clone();
        (strip.id, strip.name) = ("another".into(), "ANOTHER".into());
        now.desk.strips.push(strip);
    });
    hub.says_goodbye();
    let (mut hub, _) = Hub::there(port);
    assert_eq!(hub.get(last, "name"), "ANOTHER");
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
        ..Values::default()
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
    let stream = last(STREAM_TRACK, -142);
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
