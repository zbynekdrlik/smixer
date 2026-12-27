//! What goes on in the hall, from a hub that this test plays.

use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};

use serde_json::{Value, json};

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
    let state = json!({
        "kind": kind, "since_ms": 1, "at_ms": 2, "speech": [], "music": [],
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
        (&hall["kind"], &hall["rider_db"]),
        (&Value::Null, &json!(0.0))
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
fn without_a_hall_nothing_is_said_of_it() {
    let server = Server::start(free_port(), "");
    let status = get(server.address, "/api/status").json();
    assert_eq!(status.get("hall"), None);
}
