//! What goes on in the hall, from a hub that this test plays.

use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};

use serde_json::{Value, json};
use sx_proto::{SoundValues, SourceId, StripValues};

use crate::engine::Engine;
use crate::http::get;
use crate::{Server, free_port, until};

const SITE_TOKEN: &str = "Bearer the token";

/// Waits for the server, and reads what it asks.
fn come(hub: &TcpListener) -> (TcpStream, Vec<String>) {
    let (stream, _) = hub.accept().unwrap();
    let lines = BufReader::new(stream.try_clone().unwrap()).lines();
    let asked = lines
        .map(Result::unwrap)
        .take_while(|line| !line.is_empty());
    let asked = asked.collect();
    (stream, asked)
}

fn answer(stream: &mut TcpStream, head: &str) {
    write!(stream, "HTTP/1.1 {head}\r\n\r\n").unwrap();
}

/// Says one word, in two pieces, as the network may give it.
fn say(stream: &mut TcpStream, kind: &str) {
    say_all(stream, kind, &[]);
}

/// The same with the microphones it is judged by.
fn say_all(stream: &mut TcpStream, kind: &str, speech: &[Value]) {
    let state = json!({
        "kind": kind, "since_ms": 1, "at_ms": 2, "speech": speech, "music": [],
        "band": { "plays": null, "song": null, "beat": null }, "scene": null,
    });
    let word = format!("data: {state}\n\n");
    let (one, other) = word.split_at(20);
    for part in [one, other] {
        write!(stream, "{:x}\r\n{part}\r\n", part.len()).unwrap();
        stream.flush().unwrap();
    }
}

#[test]
fn the_rig_is_told_what_goes_on_in_the_hall() {
    let port = free_port();
    let listen = || TcpListener::bind((Ipv4Addr::LOCALHOST, port)).unwrap();
    let hub = listen();
    let hall = format!("[hall]\nhub = \"127.0.0.1:{port}\"\ntoken_file = \"token\"");
    let server = Server::start(free_port(), &hall);
    let told = |right: fn(&Value) -> bool| {
        until("the status", || {
            let hall = &get(server.address, "/api/status").json()["hall"];
            right(hall).then(|| hall.clone())
        })
    };

    // The hub does not know the token: it is asked again.
    let (mut stream, asked) = come(&hub);
    assert_eq!(asked[0], "GET /api/happening HTTP/1.1");
    let has = |line: &str| asked.iter().any(|one| one.eq_ignore_ascii_case(line));
    assert!(has(&format!("authorization: {SITE_TOKEN}")), "{asked:?}");
    assert!(has(&format!("host: 127.0.0.1:{port}")), "{asked:?}");
    answer(&mut stream, "401 Unauthorized\r\ncontent-length: 0");
    let hall = told(|hall| !hall["why_unknown"].is_null());
    assert_eq!(hall["why_unknown"], "it does not know the token");
    assert_eq!(
        (&hall["kind"], &hall["rider_db"], &hall["off_db"]),
        (&Value::Null, &json!(0.0), &Value::Null)
    );

    let (mut stream, _) = come(&hub);
    answer(
        &mut stream,
        "200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked",
    );
    for kind in ["none", "speech", "music"] {
        say(&mut stream, kind);
        let hall = until("the word", || {
            let hall = &get(server.address, "/api/status").json()["hall"];
            (hall["kind"] == kind).then(|| hall.clone())
        });
        assert_eq!(hall["why_unknown"], Value::Null);
    }
    // It says nothing more, though it is there: after five seconds nobody knows.
    let hall = told(|hall| hall["kind"].is_null() && !hall["why_unknown"].is_null());
    assert_eq!(hall["why_unknown"], "it says nothing");

    // It ends, and is there again.
    drop((hub, stream));
    let away = |hall: &Value| {
        let why = hall["why_unknown"].as_str().unwrap_or_default();
        why.starts_with("it is not reached: ")
    };
    told(away);
    let hub = listen();
    let (mut stream, _) = come(&hub);
    answer(&mut stream, "200 OK\r\ntransfer-encoding: chunked");
    say(&mut stream, "speech");
    told(|hall| hall["kind"] == "speech");
}

#[test]
fn the_engine_is_told_who_speaks_alone() {
    let engine = Engine::start(0);
    engine.change(|now| now.version = "0.18.0".into());
    let hub = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = hub.local_addr().unwrap().port();
    let server = Server::start(
        engine.port,
        &format!(
            "[hall]\nhub = \"127.0.0.1:{port}\"\ntoken_file = \"token\"\n\
             played = [\"voice\"]\n\
             [[hall.microphone]]\ninstance = \"pa\"\nlabel = \"H1\"\n\
             strip = \"voice\"\nsource = \"cable\""
        ),
    );
    let (mut stream, _) = come(&hub);
    answer(&mut stream, "200 OK\r\ntransfer-encoding: chunked");
    let speaks = |stream: &mut TcpStream, second: bool| {
        let one = |label: &str, open: bool| json!({ "instance": "pa", "label": label, "open": open, "sounds": open });
        say_all(stream, "speech", &[one("H1", true), one("H2", second)]);
    };
    // Said again and again, also when the hub has nothing new.
    let count = |engine: &Engine| {
        let mut count = 0;
        engine.change(|now| count = now.alone.len());
        count
    };
    let voice = [SourceId {
        strip: "voice".into(),
        source: "cable".into(),
    }];
    speaks(&mut stream, false);
    until("it is told twice", || (count(&engine) >= 2).then_some(()));
    engine.change(|now| assert!(now.alone.iter().all(|it| *it == voice), "{:?}", now.alone));
    // Beside it the rider goes along with the stream, which is too soft.
    engine.change(|now| now.values.stream.sound.loud.short_term = Some(-26.0));
    until("the rider would do something", || {
        speaks(&mut stream, false);
        let status = get(server.address, "/api/status").json();
        let gain = status["hall"]["rider_db"].as_f64().unwrap();
        (gain > 0.5).then_some(())
    });
    // A film is played, and then no more; a second one is open: that nobody is
    // alone is said once.
    let loud = |loud| {
        engine.change(|now| {
            let mut strip = StripValues::default();
            strip.sound.input.momentary = loud;
            now.values.strips = vec![strip];
        });
    };
    loud(Some(-30.0));
    let mut is_over = |over: bool| {
        until("the engine is told of it", || {
            speaks(&mut stream, false);
            let mut is_over = false;
            engine.change(|now| is_over = now.alone.last().is_some_and(Vec::is_empty));
            (is_over == over).then_some(())
        });
    };
    is_over(true);
    loud(None);
    is_over(false);
    speaks(&mut stream, true);
    until("nobody is alone", || {
        let mut is_over = false;
        engine.change(|now| is_over = now.alone.last().is_some_and(Vec::is_empty));
        is_over.then_some(())
    });
    let told = count(&engine);
    std::thread::sleep(std::time::Duration::from_millis(2_500));
    assert_eq!(count(&engine), told);

    // An engine from before would hang up.
    engine.change(|now| now.version = "0.17.0".into());
    engine.cut();
    until("it is there again", || {
        let status = get(server.address, "/api/status").json();
        (status["engine_version"] == "0.17.0").then_some(())
    });
    for _ in 0..3 {
        speaks(&mut stream, false);
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    assert_eq!(count(&engine), told);
}

/// An engine of this version, a server that leads the group of those who speak,
/// and what the hub says to it.
fn held(version: &str) -> (Engine, Server, TcpStream) {
    let engine = Engine::start(0);
    engine.change(|now| now.version = version.into());
    let hub = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = hub.local_addr().unwrap().port();
    let hall =
        format!("[hall]\nhub = \"127.0.0.1:{port}\"\ntoken_file = \"token\"\nspeech = \"speech\"");
    let server = Server::start(engine.port, &hall);
    let (mut stream, _) = come(&hub);
    answer(&mut stream, "200 OK\r\ntransfer-encoding: chunked");
    (engine, server, stream)
}

#[test]
fn nobody_is_made_louder_for_the_pauses_between_the_words() {
    let (engine, server, mut stream) = held("0.30.1");
    for _ in 0..80 {
        say_all(&mut stream, "speech", &[]);
        engine.change(|now| {
            let db = now.leads.last().map_or(0.0, |(_, db)| *db as f32);
            let mut group = SoundValues::default();
            // The words are as loud as speech belongs, and softer with the pauses.
            group.loud.words = Some(-19.0 + db);
            group.loud.short_term = Some(-22.0 + db);
            now.values.stream.sound.loud = group.loud;
            now.values.submasters = vec![group];
        });
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let mut last = None;
    engine.change(|now| last = now.leads.last().cloned());
    let (_, db) = last.unwrap();
    assert!(db.abs() < 0.1, "{db}");
    let status = get(server.address, "/api/status").json();
    let hall = &status["hall"];
    assert!(hall["rider_db"].as_f64().unwrap().abs() < 0.1, "{status}");
}

#[test]
fn speech_is_held_where_it_belongs() {
    let (engine, server, mut stream) = held("0.26.0");
    let speaks = |stream: &mut TcpStream| say_all(stream, "speech", &[]);
    // Somebody speaks through the group, 2 dB too softly without it.
    let lead = |engine: &Engine| {
        let mut last = None;
        engine.change(|now| {
            last = now.leads.last().cloned();
            let db = last.as_ref().map_or(0.0, |(_, db)| *db as f32);
            let mut group = SoundValues::default();
            group.loud.short_term = Some(-21.0 + db);
            now.values.stream.sound.loud = group.loud;
            now.values.submasters = vec![group];
        });
        last
    };
    let is_there = |db: f64| (1.4..2.6).contains(&db);
    let (id, _) = until("it is led to where speech belongs", || {
        speaks(&mut stream);
        lead(&engine).filter(|(_, db)| is_there(*db))
    });
    assert_eq!(id, "speech");
    // And no further.
    for _ in 0..40 {
        speaks(&mut stream);
        std::thread::sleep(std::time::Duration::from_millis(100));
        lead(&engine);
    }
    let (_, db) = lead(&engine).unwrap();
    assert!(is_there(db), "{db}");
    let status = get(server.address, "/api/status").json();
    assert!(
        status["hall"]["hold_db"].as_f64().unwrap() > 1.0,
        "{status}"
    );

    // Switched off it goes back, until nothing is left of it.
    engine.change(|now| now.state.submasters.get_mut("speech").unwrap().by_hand = true);
    until("it goes back", || {
        speaks(&mut stream);
        lead(&engine).filter(|(_, is)| *is < db - 0.5)
    });

    // An engine from before would hang up.
    engine.change(|now| now.version = "0.25.0".into());
    engine.cut();
    until("it is there again", || {
        let status = get(server.address, "/api/status").json();
        (status["engine_version"] == "0.25.0").then_some(())
    });
    let mut told = 0;
    engine.change(|now| told = now.leads.len());
    for _ in 0..3 {
        speaks(&mut stream);
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    engine.change(|now| assert_eq!(now.leads.len(), told));
    let status = get(server.address, "/api/status").json();
    assert!(status["hall"]["hold_db"].is_null(), "{status}");
}

#[test]
fn without_a_hall_nothing_is_said_of_it() {
    let server = Server::start(free_port(), "");
    let status = get(server.address, "/api/status").json();
    assert_eq!(status.get("hall"), None);
}
