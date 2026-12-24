//! As a browser uses it.

use std::net::{SocketAddr, TcpStream};

use sx_proto::{Ask, Command, ToPage};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::WebSocket;
use tokio_tungstenite::tungstenite::{Error, Message, client};

use crate::engine::Engine;
use crate::http::{ask, get, log_in};
use crate::{BOUND, PIN, Server, free_port, set_pin, until};

struct Page {
    socket: WebSocket<TcpStream>,
}

impl Page {
    /// Opens the socket with the given headers; the HTTP code when it is
    /// refused.
    fn open(to: SocketAddr, headers: &[(&'static str, &str)]) -> Result<Self, u16> {
        let mut request = format!("ws://{to}/ws").into_client_request().unwrap();
        for (name, value) in headers {
            request.headers_mut().insert(*name, value.parse().unwrap());
        }
        let stream = TcpStream::connect(to).unwrap();
        stream.set_read_timeout(Some(BOUND)).unwrap();
        match client(request, stream) {
            Ok((socket, _)) => Ok(Self { socket }),
            Err(error) => match error {
                tokio_tungstenite::tungstenite::HandshakeError::Failure(Error::Http(answer)) => {
                    Err(answer.status().as_u16())
                }
                error => panic!("{error}"),
            },
        }
    }

    fn next(&mut self) -> ToPage {
        loop {
            if let Message::Text(text) = self.socket.read().unwrap() {
                return serde_json::from_str(&text).unwrap();
            }
        }
    }

    fn wait<T>(&mut self, mut pick: impl FnMut(ToPage) -> Option<T>) -> T {
        until("a message", || pick(self.next()))
    }

    fn ask(&mut self, id: u64, command: Command) {
        let text = serde_json::to_string(&Ask { id, command }).unwrap();
        self.socket.send(Message::text(text)).unwrap();
    }

    fn answer(&mut self, to: u64) -> Option<String> {
        self.wait(|message| match message {
            ToPage::Done { id, error } if id == to => Some(error),
            _ => None,
        })
    }
}

#[test]
fn only_who_knows_the_pin_gets_in_and_stays_in_over_a_restart() {
    let mut server = Server::start(free_port(), "");
    let to = server.address;
    let session = |cookie: &str| {
        let cookie = format!("Cookie: {cookie}");
        ask(to, "GET /api/session", &[&cookie], "").code
    };
    assert_eq!(get(to, "/api/session").code, 401);
    assert_eq!(log_in(to, "000000").code, 401);
    assert_eq!(Page::open(to, &[]).err(), Some(401));
    let entered = log_in(to, PIN);
    assert_eq!(entered.code, 204);
    let set = entered.header("set-cookie").unwrap();
    assert!(
        set.contains("HttpOnly") && set.contains("SameSite=Strict"),
        "{set}"
    );
    let cookie = entered.cookie();
    assert_eq!(session(&cookie), 204);
    Page::open(to, &[("cookie", &cookie)]).unwrap();
    // A page of another site sends the cookie too.
    let foreign = [("cookie", cookie.as_str()), ("origin", "http://elsewhere")];
    assert_eq!(Page::open(to, &foreign).err(), Some(403));

    server.again();
    assert_eq!(session(&cookie), 204);
    let headers = format!("Cookie: {cookie}");
    assert_eq!(ask(to, "POST /api/logout", &[&headers], "").code, 204);
    assert_eq!(session(&cookie), 401);

    // Another PIN counts at once.
    let old = log_in(to, PIN).cookie();
    assert!(!set_pin(&server.data(), "12"), "that is no PIN");
    assert!(set_pin(&server.data(), "1357"));
    assert_eq!(session(&old), 401);
    assert_eq!(log_in(to, "1357").code, 204);
}

#[test]
fn guessing_is_slowed_down() {
    let server = Server::start(free_port(), "");
    for _ in 0..3 {
        assert_eq!(log_in(server.address, "1").code, 401);
    }
    let slowed = log_in(server.address, PIN);
    assert_eq!(
        (slowed.code, slowed.header("retry-after")),
        (429, Some("1"))
    );
}

#[test]
fn the_page_hears_the_engine_and_has_it_do_things() {
    let engine = Engine::start(0);
    let server = Server::start(engine.port, "");
    let cookie = log_in(server.address, PIN).cookie();
    let mut page = Page::open(server.address, &[("cookie", &cookie)]).unwrap();
    let mut version = None;
    // The engine may come only after the page.
    let desk = page.wait(|message| match message {
        ToPage::Server(server) => {
            assert_eq!(server.version, env!("CARGO_PKG_VERSION"));
            version = server.engine.map(|engine| engine.version);
            None
        }
        ToPage::Desk(desk) => Some(desk),
        _ => None,
    });
    assert_eq!(version.as_deref(), Some("7.7.7"));
    assert_eq!(desk.strips[0].name, "Voice");

    page.ask(
        1,
        Command::Choose {
            strip: "voice".into(),
            source: "radio".into(),
        },
    );
    // The new state comes before the answer.
    let mut source = String::new();
    let answer = page.wait(|message| match message {
        ToPage::State(state) => {
            source.clone_from(&state.strips["voice"].source);
            None
        }
        ToPage::Done { id: 1, error } => Some(error),
        _ => None,
    });
    assert_eq!((source.as_str(), answer), ("radio", None));
    page.ask(2, Command::MeasureAgain);
    assert_eq!(page.answer(2).as_deref(), Some("not now"));
    assert_eq!(engine.asked()[0].0, "page 127.0.0.1");

    // The engine goes, and comes again by itself.
    engine.cut();
    let there = |message| match message {
        ToPage::Server(server) => Some(server.engine.is_some()),
        _ => None,
    };
    assert!(!page.wait(there));
    assert!(page.wait(there));
    page.ask(3, Command::Power { on: true });
    assert_eq!(page.answer(3), None);
}

#[test]
fn an_engine_that_does_not_run_is_started() {
    let port = free_port();
    let mark = tempfile::tempdir().unwrap();
    let mark = mark.path().join("asked for");
    // The command only notes that it was asked; the engine is the test's.
    let command = if cfg!(windows) {
        format!("[\"cmd\", \"/c\", 'type nul > \"{}\"']", mark.display())
    } else {
        format!("[\"touch\", '{}']", mark.display())
    };
    std::fs::create_dir_all(mark.parent().unwrap()).unwrap();
    let server = Server::start(port, &format!("start_engine = {command}"));
    until("it is started", || mark.exists().then_some(()));
    let _engine = Engine::start(port);
    until("it is there", || {
        (get(server.address, "/api/status").json()["health"] == "ok").then_some(())
    });
}

#[test]
fn what_is_no_file_of_the_page_is_not_found() {
    let server = Server::start(free_port(), "");
    for path in ["/nothing", "/../Cargo.toml", "/api/nothing"] {
        assert_eq!(get(server.address, path).code, 404, "{path}");
    }
}
