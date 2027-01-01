//! What runs on another machine, from one that this test plays.

use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use sx_proto::{Desk, Service, Silenced, StripView, SubmasterView};

use crate::engine::{Engine, TOTAL_MS};
use crate::http::get;
use crate::{Server, free_port, until};

/// A machine that says of `talk` what it is told to.
#[derive(Clone)]
struct Machine {
    port: u16,
    /// The status and the body of its answer; nothing while it says nothing.
    says: Arc<Mutex<Option<(u16, String)>>>,
    /// Hangs up after each answer.
    is_short: bool,
    connections: Arc<AtomicUsize>,
    answers: Arc<AtomicUsize>,
}

fn talk(active: &str) -> Option<(u16, String)> {
    let body = json!({
        "app": "machine",
        "services": [{ "id": "other", "active": "active" }, { "id": "talk", "active": active }],
    });
    Some((200, body.to_string()))
}

impl Machine {
    fn start() -> Self {
        Self::which(false)
    }

    fn which(is_short: bool) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let machine = Self {
            port: listener.local_addr().unwrap().port(),
            says: Arc::new(Mutex::new(talk("inactive"))),
            is_short,
            connections: Arc::default(),
            answers: Arc::default(),
        };
        let serving = machine.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                serving.connections.fetch_add(1, Relaxed);
                let serving = serving.clone();
                std::thread::spawn(move || serving.serve(stream.unwrap()));
            }
        });
        machine
    }

    fn serve(&self, mut stream: TcpStream) {
        let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
        // Until the server hangs up.
        while let Some(Ok(asked)) = lines.next() {
            assert_eq!(asked, "GET /api/status HTTP/1.1");
            let head: Vec<_> = (lines.by_ref().map(Result::unwrap))
                .take_while(|line| !line.is_empty())
                .collect();
            let host = format!("host: 127.0.0.1:{}", self.port);
            assert!(head.contains(&host), "{head:?}");
            let Some((code, body)) = self.says.lock().unwrap().clone() else {
                continue;
            };
            let length = body.len();
            let ends = if self.is_short {
                "connection: close\r\n"
            } else {
                ""
            };
            let head = format!("HTTP/1.1 {code} Any\r\n{ends}content-length: {length}\r\n\r\n");
            if stream.write_all((head + &body).as_bytes()).is_err() {
                return;
            }
            self.answers.fetch_add(1, Relaxed);
            if self.is_short {
                return;
            }
        }
    }

    fn say(&self, what: Option<(u16, String)>) {
        *self.says.lock().unwrap() = what;
    }
}

/// An engine with a strip that is silent while `talk` runs at `at`.
fn engine(at: &str) -> Engine {
    let strip = |id: &str, silent_while| StripView {
        id: id.into(),
        submaster: "all".into(),
        silent_while,
        ..StripView::default()
    };
    let service = Service {
        at: at.into(),
        service: "talk".into(),
        says: "they talk".into(),
    };
    Engine::with(
        0,
        Desk {
            total_ms: TOTAL_MS,
            strips: vec![strip("voice", None), strip("jack", Some(service))],
            submasters: vec![SubmasterView {
                id: "all".into(),
                ..SubmasterView::default()
            }],
            ..Desk::default()
        },
    )
}

fn told(engine: &Engine) -> Vec<(String, bool)> {
    let mut told = Vec::new();
    engine.change(|now| told.clone_from(&now.services));
    told
}

#[test]
fn the_engine_is_told_again_and_again_whether_it_runs() {
    let machine = Machine::start();
    let engine = engine(&format!("127.0.0.1:{}", machine.port));
    engine.change(|now| now.version = "0.30.0".into());
    let _server = Server::start(engine.port, "");
    let comes = |runs: bool| {
        let before = told(&engine).len();
        until("it is told of it", || {
            let told = told(&engine);
            let new = told.get(before..)?;
            let last = new.last()?;
            assert_eq!(last.0, "jack", "only the strip that asks for it");
            (new.len() >= 3 && last.1 == runs).then_some(())
        });
    };
    comes(false);
    machine.say(talk("active"));
    comes(true);
    machine.say(talk("deactivating"));
    comes(true);
    machine.say(talk("failed"));
    comes(false);
    // All of it on one connection.
    assert_eq!(machine.connections.load(Relaxed), 1);

    // What cannot be understood is not told on, and it is asked again.
    let nothing_comes = |says: Option<(u16, String)>| {
        machine.say(says);
        // What was on its way before.
        std::thread::sleep(Duration::from_millis(200));
        let (before, connections) = (told(&engine).len(), machine.connections.load(Relaxed));
        until("it is asked on another connection", || {
            (machine.connections.load(Relaxed) > connections).then_some(())
        });
        assert_eq!(told(&engine).len(), before);
        machine.say(talk("inactive"));
        comes(false);
    };
    nothing_comes(talk("unknown"));
    nothing_comes(Some((200, r#"{"services":[]}"#.into())));
    nothing_comes(Some((500, talk("inactive").unwrap().1)));
    nothing_comes(Some((200, " ".repeat(300_000))));
    nothing_comes(None);

    // Another engine may have the machine elsewhere, or no such strip.
    let other = Machine::start();
    other.say(talk("active"));
    engine.change(|now| {
        let service = now.desk.strips[1].silent_while.as_mut().unwrap();
        service.at = format!("127.0.0.1:{}", other.port);
    });
    until("the other one is asked", || {
        (other.answers.load(Relaxed) > 0).then_some(())
    });
    comes(true);
    engine.change(|now| now.desk.strips[1].silent_while = None);
    std::thread::sleep(Duration::from_secs(1));
    let before = other.answers.load(Relaxed);
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(other.answers.load(Relaxed), before);
}

#[test]
fn a_machine_that_hangs_up_after_each_answer_is_understood_as_well() {
    let machine = Machine::which(true);
    let engine = engine(&format!("127.0.0.1:{}", machine.port));
    engine.change(|now| now.version = "0.30.0".into());
    let _server = Server::start(engine.port, "");
    until("the engine is told of each answer", || {
        (told(&engine).len() >= 5).then_some(())
    });
    // One more may be on its way.
    assert!(machine.answers.load(Relaxed) <= told(&engine).len() + 1);
}

#[test]
fn an_engine_from_before_is_not_told_what_runs() {
    let machine = Machine::start();
    let engine = engine(&format!("127.0.0.1:{}", machine.port));
    engine.change(|now| now.version = "0.29.9".into());
    let _server = Server::start(engine.port, "");
    until("the machine is asked", || {
        (machine.answers.load(Relaxed) >= 3).then_some(())
    });
    assert_eq!(told(&engine), []);
}

#[test]
fn a_strip_that_is_kept_silent_is_not_heard() {
    let engine = engine(&format!("127.0.0.1:{}", free_port()));
    let server = Server::start(engine.port, "");
    let is_heard = |strips: serde_json::Value| {
        until("it is said who is heard", || {
            let status = get(server.address, "/api/status").json();
            (status["heard"] == strips).then_some(())
        });
    };
    is_heard(json!(["voice", "jack"]));
    let silent = |why: Option<Silenced>| {
        let silent = why.map(|why| ("jack".to_owned(), why));
        engine.change(|now| now.silenced = silent.into_iter().collect());
    };
    silent(Some(Silenced::Runs));
    is_heard(json!(["voice"]));
    silent(None);
    is_heard(json!(["voice", "jack"]));
    silent(Some(Silenced::Unknown));
    is_heard(json!(["voice"]));
}
