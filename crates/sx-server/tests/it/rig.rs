//! As the rig's map reads and sets it.

use std::time::{Duration, Instant};

use serde_json::json;
use sx_proto::Command;

use crate::engine::{Engine, TOTAL_MS};
use crate::http::{ask, get};
use crate::{Server, free_port, until};

fn with_engine(more: &str) -> (Engine, Server) {
    let engine = Engine::start(0);
    let server = Server::start(engine.port, more);
    until("the engine is there", || {
        (get(server.address, "/api/status").json()["health"] == "ok").then_some(())
    });
    (engine, server)
}

#[test]
fn the_map_reads_everything_and_sets_a_source() {
    let (engine, server) = with_engine("machine = \"mixer\"");
    let to = server.address;
    let status = get(to, "/api/status").json();
    for (key, value) in [
        ("app", json!("smixer")),
        ("version", json!(env!("CARGO_PKG_VERSION"))),
        ("engine_version", json!("7.7.7")),
        ("contract", json!(2)),
        ("state", json!("on")),
        ("switchable", json!(true)),
        ("problems", json!([])),
        ("total_ms", json!(TOTAL_MS)),
    ] {
        assert_eq!(status[key], value, "{key}");
    }
    assert_eq!(status["machine"]["name"], "mixer");

    let config = get(to, "/api/config");
    let etag = format!("If-Match: {}", config.header("etag").unwrap());
    let mut asked = config.json();
    assert_eq!(asked["source"], json!({ "voice": "cable" }));
    asked["source"]["voice"] = json!("radio");
    let put = |etag: &str, body: &str| ask(to, "PUT /api/config", &[etag], body);
    assert_eq!(put("If-Match: \"old\"", &asked.to_string()).code, 412);
    let applied = put(&etag, &asked.to_string());
    assert_eq!((applied.code, applied.json()), (200, asked.clone()));
    let command = Command::Choose {
        strip: "voice".into(),
        source: "radio".into(),
    };
    let (by, done) = engine.asked().pop().unwrap();
    assert_eq!(done, command);
    assert!(by.starts_with("127.0.0.1:"), "{by}");

    let etag = format!("If-Match: {}", applied.header("etag").unwrap());
    asked["source"]["voice"] = json!("wire");
    let refused = put(&etag, &asked.to_string());
    assert_eq!(refused.code, 400);
    let why = refused.json()["error"].to_string();
    assert!(why.contains("source.voice"), "{why}");
    assert_eq!(engine.asked().len(), 1);

    let schema = get(to, "/api/schema").json();
    let voice = &schema["properties"]["source"]["properties"]["voice"];
    assert_eq!(voice["enum"], json!(["cable", "radio"]));
    assert_eq!(get(to, "/api/sources").json(), json!({ "errors": [] }));
}

#[test]
fn it_is_switched_off_and_on_by_who_knows_the_token() {
    let (engine, server) = with_engine("token_file = \"token\"");
    let to = server.address;
    let switch = |headers: &[&str], state: &str| {
        let body = json!({ "state": state }).to_string();
        ask(to, "PUT /api/state", headers, &body)
    };
    assert_eq!(switch(&[], "off").code, 401);
    assert!(engine.asked().is_empty());
    let token = ["Authorization: Bearer the token"];
    for state in ["off", "on"] {
        let answer = switch(&token, state);
        assert_eq!((answer.code, &answer.json()["state"]), (202, &json!(state)));
    }
    let on = Command::Power { on: true };
    assert_eq!(engine.asked().pop().unwrap().1, on);

    // It is off when its device is gone.
    engine.change(|now| now.ending = true);
    let ends = engine.clone();
    let device = std::thread::spawn(move || {
        until("it is asked", || {
            let off = Command::Power { on: false };
            (ends.asked().pop()?.1 == off).then_some(())
        });
        std::thread::sleep(Duration::from_millis(500));
        let gone = Instant::now();
        ends.change(|now| now.ending = false);
        gone
    });
    assert_eq!(switch(&token, "off").code, 202);
    let answered = Instant::now();
    assert!(answered > device.join().unwrap(), "too early");
}

#[test]
fn without_an_engine_it_says_so_and_sets_nothing() {
    let server = Server::start(free_port(), "");
    let to = server.address;
    let status = get(to, "/api/status").json();
    assert_eq!(status["health"], "bad");
    assert_eq!(status["problems"], json!(["the engine does not run"]));
    let config = get(to, "/api/config");
    let etag = format!("If-Match: {}", config.header("etag").unwrap());
    let refused = ask(to, "PUT /api/config", &[&etag], &config.body);
    assert_eq!(refused.code, 400);
    assert_eq!(refused.json()["error"], "the engine does not run");
}

#[test]
fn a_page_in_a_browser_switches_nothing() {
    let (engine, server) = with_engine("");
    let to = server.address;
    let switch = |headers: &[&str]| ask(to, "PUT /api/state", headers, "{\"state\":\"off\"}").code;
    // Any page can give its own name this computer's address: then it asks its
    // own server, as far as the browser knows.
    let own = format!("Origin: http://{to}");
    assert_eq!(switch(&[&own]), 403);
    assert!(engine.asked().is_empty());
    let read = ask(to, "GET /api/status", &[&own], "");
    assert_eq!(read.code, 200);
    // The rig's map is no browser.
    assert_eq!(switch(&[]), 202);
}
