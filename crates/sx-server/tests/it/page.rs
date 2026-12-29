//! As a browser uses it.

use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use sx_proto::{
    Ask, ChainState, ChainStatus, Command, Ended, FromWindow, InsertId, Place, ToPage, ToWindow,
    WindowView,
};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::WebSocket;
use tokio_tungstenite::tungstenite::{Error, Message, client};

use crate::engine::Engine;
use crate::http::{ask, get, log_in};
use crate::{BOUND, PIN, Server, free_port, set_pin, until};

pub struct Page {
    socket: WebSocket<TcpStream>,
}

impl Page {
    /// Opens the socket with the given headers; the HTTP code when it is
    /// refused.
    pub fn open(to: SocketAddr, headers: &[(&'static str, &str)]) -> Result<Self, u16> {
        Self::open_at(to, "/ws", headers)
    }

    fn open_at(to: SocketAddr, path: &str, headers: &[(&'static str, &str)]) -> Result<Self, u16> {
        let mut request = format!("ws://{to}{path}").into_client_request().unwrap();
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

    pub fn wait<T>(&mut self, mut pick: impl FnMut(ToPage) -> Option<T>) -> T {
        until("a message", || pick(self.next()))
    }

    pub fn ask(&mut self, id: u64, command: Command) {
        let text = serde_json::to_string(&Ask { id, command }).unwrap();
        self.socket.send(Message::text(text)).unwrap();
    }

    /// Waits until the server ends the connection.
    fn is_left(&mut self) {
        let failed = until("it is left", || self.socket.read().err());
        let timed_out = |kind| matches!(kind, ErrorKind::WouldBlock | ErrorKind::TimedOut);
        let timed_out = matches!(&failed, Error::Io(error) if timed_out(error.kind()));
        assert!(!timed_out, "it is not left");
    }

    pub fn answer(&mut self, to: u64) -> Option<String> {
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
        ask(to, "GET /api/session", &[&cookie], "").json() == "everybody"
    };
    assert!(get(to, "/api/session").json().is_null());
    assert_eq!(log_in(to, "000000").code, 401);
    assert_eq!(Page::open(to, &[]).err(), Some(401));
    let entered = log_in(to, PIN);
    assert_eq!(entered.code, 200);
    let set = entered.header("set-cookie").unwrap();
    assert!(
        set.contains("HttpOnly") && set.contains("SameSite=Strict"),
        "{set}"
    );
    assert!(set.ends_with("Max-Age=31536000"), "a year: {set}");
    let cookie = entered.cookie();
    assert!(session(&cookie));
    Page::open(to, &[("cookie", &cookie)]).unwrap();
    // A page of another site sends the cookie too.
    let foreign = [("cookie", cookie.as_str()), ("origin", "http://elsewhere")];
    assert_eq!(Page::open(to, &foreign).err(), Some(403));

    server.again();
    assert!(session(&cookie));
    // Every page of that login ends with it, also one that is open elsewhere.
    let old = log_in(to, PIN).cookie();
    let mut page = Page::open(to, &[("cookie", &cookie)]).unwrap();
    let mut other = Page::open(to, &[("cookie", &old)]).unwrap();
    let headers = format!("Cookie: {cookie}");
    assert_eq!(ask(to, "POST /api/logout", &[&headers], "").code, 204);
    assert!(!session(&cookie));
    page.is_left();

    // Another PIN counts at once.
    assert!(!set_pin(&server.data(), "12"), "that is no PIN");
    other.ask(1, Command::MeasureAgain);
    assert!(other.answer(1).is_some(), "there is no engine");
    assert!(set_pin(&server.data(), "1357"));
    assert!(!session(&old));
    other.is_left();
    assert_eq!(log_in(to, "1357").code, 200);
}

#[test]
fn the_pin_of_the_version_before_opens_the_page_also_after_a_power_cut() {
    // "2468", as smixer 0.11 kept it.
    const OLD: &str = "$argon2id$v=19$m=19456,t=2,p=1$cIbgD81mgMbhR7NQR6t4/g$XK7WAepmSdgNdquNSFXMgizWu5lE4esyA1vxJTCbezU";
    let mut server = Server::start(free_port(), "");
    std::fs::remove_file(server.data().join("pins.json")).unwrap();
    std::fs::write(server.data().join("pin"), OLD).unwrap();
    server.again();
    assert_eq!(log_in(server.address, "2468").code, 200);
    std::fs::write(server.data().join("pins.json"), [0; 97]).unwrap();
    server.again();
    assert_eq!(log_in(server.address, "2468").code, 200);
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
    // Each answer goes to who asked for it, and the first has none yet.
    engine.change(|now| now.deaf = true);
    page.ask(9, Command::MeasureAgain);
    until("it is asked", || (engine.asked().len() == 2).then_some(()));
    engine.change(|now| now.deaf = false);
    page.ask(2, Command::MeasureAgain);
    let first = page.wait(|message| match message {
        ToPage::Done { id, error } => Some((id, error)),
        _ => None,
    });
    assert_eq!(first, (2, Some("not now".into())));
    assert_eq!(engine.asked()[0].0, "page 127.0.0.1");

    // The engine goes, and comes again by itself.
    engine.cut();
    for there in [false, true] {
        // The server says it now and then too, also when nothing has changed.
        page.wait(|message| match message {
            ToPage::Server(server) => (server.engine.is_some() == there).then_some(()),
            _ => None,
        });
    }
    page.ask(3, Command::Power { on: true });
    assert_eq!(page.answer(3), None);

    // A command may be long; what is far too long ends the page.
    let long = |blanks: usize| {
        let ask = Ask {
            id: 4,
            command: Command::Power { on: true },
        };
        Message::text(serde_json::to_string(&ask).unwrap() + &" ".repeat(blanks))
    };
    page.socket.send(long(10_000)).unwrap();
    assert_eq!(page.answer(4), None);
    page.socket.send(long(20_000)).unwrap();
    page.is_left();

    // One that speaks another version is of no use.
    engine.change(|now| now.proto += 1);
    engine.cut();
    until("it is not taken", || {
        let problems = &get(server.address, "/api/status").json()["problems"];
        (problems[0] == "the engine does not run").then_some(())
    });
    std::thread::sleep(Duration::from_secs(1));
    let status = get(server.address, "/api/status").json();
    assert_eq!(status["health"], "bad");
}

#[test]
fn a_page_hears_of_the_server_when_nothing_happens() {
    // Without an engine there is nothing else to tell.
    let server = Server::start(free_port(), "");
    let cookie = log_in(server.address, PIN).cookie();
    let mut page = Page::open(server.address, &[("cookie", &cookie)]).unwrap();
    let begun = Instant::now();
    for _ in 0..4 {
        let ToPage::Server(there) = page.next() else {
            panic!("something else");
        };
        assert_eq!(there.version, env!("CARGO_PKG_VERSION"));
    }
    // A page looks for another one after five seconds without a word.
    let took = begun.elapsed().as_secs_f64();
    assert!((1.0..5.0).contains(&took), "{took} s");
}

/// Asks for the window of the plug-in `plugin` until it ends, and says why.
fn window(server: &Server, cookie: &str, plugin: usize) -> Ended {
    let mut page = Page::open_at(server.address, "/ws/window", &[("cookie", cookie)]).unwrap();
    let show = ToWindow::Show {
        insert: chain(),
        plugin,
        small: false,
    };
    let show = serde_json::to_string(&show).unwrap();
    // On a slow network it takes a moment.
    std::thread::sleep(Duration::from_millis(300));
    page.socket.send(Message::text(show)).unwrap();
    until("its end", || match page.socket.read().unwrap() {
        Message::Text(text) => match serde_json::from_str(&text).unwrap() {
            FromWindow::Ended { why } => Some(why),
            FromWindow::There => None,
            FromWindow::Missed { why } => panic!("{why:?}"),
        },
        _ => None,
    })
}

fn chain() -> InsertId {
    InsertId {
        at: Place::Strip("voice".into()),
        nth: 0,
    }
}

/// Waits for a packet, or for the reason why there is none.
fn heard(page: &mut Page) -> Result<usize, String> {
    until("something heard", || match page.socket.read().unwrap() {
        Message::Binary(packet) => Some(Ok(packet.len())),
        // An empty one says only that the server is there.
        Message::Text(why) if !why.is_empty() => Some(Err(why.to_string())),
        _ => None,
    })
}

#[test]
fn every_page_hears_the_headphones_over_one_connection_that_ends_with_the_last() {
    let engine = Engine::start(0);
    let server = Server::start(engine.port, "");
    let open =
        |headers: &[(&'static str, &str)]| Page::open_at(server.address, "/ws/listen", headers);
    assert_eq!(open(&[]).err(), Some(401));
    let cookie = log_in(server.address, PIN).cookie();
    let elsewhere = [("cookie", &*cookie), ("origin", "https://else.where")];
    assert_eq!(open(&elsewhere).err(), Some(403));
    let ours = [("cookie", &*cookie)];
    assert_eq!(engine.hearing(), (0, 0));

    let (mut one, mut other) = (open(&ours).unwrap(), open(&ours).unwrap());
    for page in [&mut one, &mut other] {
        // It may come before the engine is there.
        let packet = until("a packet", || heard(page).ok());
        assert!((20..1_000).contains(&packet), "{packet} bytes");
    }
    let so_far = engine.hearing();
    assert_eq!(so_far.0 - so_far.1, 1);

    // Switched off, it says so; on again, it sounds without another press.
    engine.change(|now| now.power = false);
    let why = until("a reason", || heard(&mut one).err());
    assert_eq!(why, r#""off""#);
    engine.change(|now| now.power = true);
    until("a packet", || heard(&mut one).ok());
    assert_eq!(engine.hearing(), so_far, "still the same connection");

    drop(one);
    until("the other hears on", || heard(&mut other).ok());
    drop(other);
    until("nobody hears any more", || {
        let (began, ended) = engine.hearing();
        (began == ended).then_some(())
    });
}

#[test]
fn who_is_logged_out_or_gone_without_a_word_hears_nothing_more() {
    let engine = Engine::start(0);
    let server = Server::start(engine.port, "");
    let cookie = log_in(server.address, PIN).cookie();
    let listen = || {
        let open = Page::open_at(server.address, "/ws/listen", &[("cookie", &cookie)]);
        let mut page = open.unwrap();
        until("a packet", || heard(&mut page).ok());
        page
    };
    let nobody = || {
        until("nobody hears any more", || {
            let (began, ended) = engine.hearing();
            (began == ended).then_some(())
        });
    };
    // It is still connected, but answers nothing: a tablet that fell asleep.
    let asleep = listen();
    nobody();
    drop(asleep);

    let mut page = listen();
    let headers = format!("Cookie: {cookie}");
    let left = ask(server.address, "POST /api/logout", &[&headers], "");
    assert_eq!(left.code, 204);
    page.is_left();
    nobody();
}

#[test]
fn an_engine_too_old_to_be_heard_is_told() {
    let engine = Engine::start(0);
    engine.change(|now| now.hears = 0);
    let server = Server::start(engine.port, "");
    let cookie = log_in(server.address, PIN).cookie();
    until("the engine is there", || {
        let status = get(server.address, "/api/status").json();
        (status["health"] == "ok").then_some(())
    });
    let mut page = Page::open_at(server.address, "/ws/listen", &[("cookie", &cookie)]).unwrap();
    // Again and again, so that the page knows that somebody is there.
    for _ in 0..3 {
        assert_eq!(heard(&mut page).unwrap_err(), r#""older""#);
    }
    // It will not learn it, so it was asked once.
    engine.change(|now| assert_eq!(now.refused, 1));
    // One that can be heard is tried at once.
    engine.change(|now| now.hears = 1);
    engine.cut();
    until("a packet", || heard(&mut page).ok());
}

/// The chain with its plug-ins running, and a window of theirs.
fn running(window: Option<WindowView>) -> ChainStatus {
    ChainStatus {
        insert: chain(),
        state: ChainState::Running,
        latency_ms: 0.0,
        problem: None,
        restarts: 0,
        missed: 0,
        dry: 0,
        window,
        plugins: Vec::new(),
    }
}

#[test]
fn while_a_window_takes_long_to_open_the_page_hears_that_somebody_is_there() {
    let engine = Engine::start(0);
    let server = Server::start(engine.port, "");
    let cookie = log_in(server.address, PIN).cookie();
    until("the engine is there", || {
        let status = get(server.address, "/api/status").json();
        (status["health"] == "ok").then_some(())
    });
    engine.change(|now| now.chains = vec![running(None)]);
    engine.change(|now| now.deaf = true);
    let mut page = Page::open_at(server.address, "/ws/window", &[("cookie", &cookie)]).unwrap();
    let show = ToWindow::Show {
        insert: chain(),
        plugin: 1,
        small: true,
    };
    let show = serde_json::to_string(&show).unwrap();
    page.socket.send(Message::text(show)).unwrap();
    let mut said = || {
        until("something said", || match page.socket.read().unwrap() {
            Message::Text(text) => Some(serde_json::from_str::<FromWindow>(&text).unwrap()),
            _ => None,
        })
    };
    for _ in 0..3 {
        assert_eq!(said(), FromWindow::There);
    }
    engine.cut();
    let why = until("its end", || match said() {
        FromWindow::Ended { why } => Some(why),
        _ => None,
    });
    assert_eq!(why, Ended::NotOpened);
    // Else what was said last can be lost on the way.
    let last = page.socket.read();
    assert!(matches!(last, Ok(Message::Close(_))), "{last:?}");
}

#[test]
fn a_plug_ins_window_is_opened_for_who_looks_and_closed_after_them() {
    let engine = Engine::start(0);
    let server = Server::start(engine.port, "");
    let at = |headers: &[(&'static str, &str)]| {
        Page::open_at(server.address, "/ws/window", headers).err()
    };
    assert_eq!(at(&[]), Some(401));
    let cookie = log_in(server.address, PIN).cookie();
    let elsewhere = [("cookie", &*cookie), ("origin", "https://else.where")];
    assert_eq!(at(&elsewhere), Some(403));
    until("the engine is there", || {
        let status = get(server.address, "/api/status").json();
        (status["health"] == "ok").then_some(())
    });

    // The engine says why not. It is asked to close it all the same: it may only
    // have taken longer than was waited for.
    assert_eq!(window(&server, &cookie, 1), Ended::NotOpened);
    let asked = |open| {
        let command = Command::Window {
            insert: chain(),
            plugin: 1,
            open,
            looks: open,
        };
        ("page 127.0.0.1".to_owned(), command)
    };
    assert_eq!(engine.asked(), [asked(true), asked(false)]);

    // One that does not say where the window is closes it again.
    engine.change(|now| now.chains = vec![running(None)]);
    assert_eq!(window(&server, &cookie, 1), Ended::Older);
    assert_eq!(engine.asked()[2..], [asked(true), asked(false)]);

    // There is no such window on this computer.
    let nowhere = WindowView {
        plugin: 7,
        handle: 1,
        process: 1,
    };
    engine.change(|now| now.chains = vec![running(Some(nowhere))]);
    assert_eq!(window(&server, &cookie, 1), Ended::Gone);
    assert_eq!(engine.asked()[4..], [asked(true), asked(false)]);

    // Whoever does not say what they want is left.
    let mut page = Page::open_at(server.address, "/ws/window", &[("cookie", &cookie)]).unwrap();
    page.socket.send(Message::text("{}")).unwrap();
    page.is_left();
}

#[test]
fn an_engine_that_does_not_run_is_started() {
    let port = free_port();
    let folder = tempfile::tempdir().unwrap();
    let mark = folder.path().join("asked for");
    // The command only notes that it was asked; the engine is the test's.
    let shell = if cfg!(windows) {
        "\"cmd\", \"/c\", "
    } else {
        ""
    };
    let command = format!("[{shell}\"mkdir\", '{}']", mark.display());
    let server = Server::start(port, &format!("start_engine = {command}"));
    until("it is started", || mark.exists().then_some(()));
    // It has time to come up before it is started once more.
    std::fs::remove_dir(&mark).unwrap();
    std::thread::sleep(Duration::from_millis(1_500));
    assert!(!mark.exists());
    let _engine = Engine::start(port);
    until("it is there", || {
        (get(server.address, "/api/status").json()["health"] == "ok").then_some(())
    });
}

/// Windows tries a refused connection for two seconds, also on this computer.
/// Meanwhile a stream whose engine crashed would have no sound.
#[test]
fn an_engine_that_is_gone_is_started_within_a_second() {
    let folder = tempfile::tempdir().unwrap();
    let mark = folder.path().join("asked for");
    let shell = if cfg!(windows) {
        "\"cmd\", \"/c\", "
    } else {
        ""
    };
    let command = format!("[{shell}\"mkdir\", '{}']", mark.display());
    let _server = Server::start(free_port(), &format!("start_engine = {command}"));
    let listens = Instant::now();
    until("it is started", || mark.exists().then_some(()));
    let took = listens.elapsed();
    assert!(took < Duration::from_millis(1_200), "{took:?}");
}

#[test]
fn a_command_that_hangs_does_not_keep_the_engine_away() {
    let port = free_port();
    let command = if cfg!(windows) {
        r#"["cmd", "/c", "ping -n 60 127.0.0.1 >nul"]"#
    } else {
        r#"["sleep", "60"]"#
    };
    let server = Server::start(port, &format!("start_engine = {command}"));
    std::thread::sleep(Duration::from_secs(1));
    // Something else starts it.
    let _engine = Engine::start(port);
    until("it is there", || {
        (get(server.address, "/api/status").json()["health"] == "ok").then_some(())
    });
}

#[test]
fn what_a_browser_fetches_comes_packed() {
    let server = Server::start(free_port(), "");
    let schema = |headers: &[&str]| ask(server.address, "GET /api/schema", headers, "");
    assert_eq!(schema(&[]).header("content-encoding"), None);
    let packed = schema(&["Accept-Encoding: gzip, deflate"]);
    assert_eq!(packed.code, 200);
    assert_eq!(packed.header("content-encoding"), Some("gzip"));
}

#[test]
fn what_is_no_file_of_the_page_is_not_found() {
    let server = Server::start(free_port(), "");
    for path in ["/nothing", "/../Cargo.toml", "/api/nothing"] {
        assert_eq!(get(server.address, path).code, 404, "{path}");
    }
    let told = get(server.address, "/nothing").body;
    assert_eq!(told, "there is no such file");
}

/// The loader is there also in a build without the page; `e2e/` asks for the
/// page itself.
#[test]
fn a_file_of_the_page_comes_once_and_says_what_it_may_do() {
    let server = Server::start(free_port(), "");
    let loader = |headers: &[&str]| ask(server.address, "GET /wstack-load.js", headers, "");
    let first = loader(&[]);
    assert_eq!(first.code, 200);
    assert_eq!(first.header("cache-control"), Some("no-cache"));
    let kind = first.header("content-type").unwrap();
    assert!(kind.starts_with("text/javascript"), "{kind}");
    let mark = first.header("etag").unwrap();
    let again = loader(&[&format!("If-None-Match: {mark}")]);
    assert_eq!((again.code, again.body.as_str()), (304, ""));
    for answer in [&first, &again, &get(server.address, "/nothing")] {
        let policy = answer.header("content-security-policy").unwrap();
        assert!(policy.contains("frame-ancestors 'none'"), "{policy}");
        assert!(policy.contains("default-src 'self'"), "{policy}");
        assert_eq!(answer.header("x-content-type-options"), Some("nosniff"));
        assert_eq!(answer.header("referrer-policy"), Some("no-referrer"));
    }
}
