//! The engine as the server sees it. The test says what it answers.

use std::io::BufReader;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use iem_engine_proto::{read_frame, write_frame};
use sx_proto::{
    Command, DanteStatus, Desk, FromEngine, Health, PROTO, SourceView, State, Status, StripState,
    StripView, ToEngine,
};

pub const TOTAL_MS: f64 = 500.0;

/// One strip with two sources.
fn desk() -> Desk {
    let source = |id: &str| SourceView {
        id: id.into(),
        name: id.into(),
        ..SourceView::default()
    };
    Desk {
        rate: 96_000,
        total_ms: TOTAL_MS,
        strips: vec![StripView {
            id: "voice".into(),
            name: "Voice".into(),
            sources: vec![source("cable"), source("radio")],
            ..StripView::default()
        }],
        ..Desk::default()
    }
}

struct Now {
    state: State,
    power: bool,
    asked: Vec<(String, Command)>,
    stream: Option<TcpStream>,
}

/// An engine that keeps what it is told and does nothing.
#[derive(Clone)]
pub struct Engine {
    pub port: u16,
    now: Arc<Mutex<Now>>,
}

impl Engine {
    pub fn start(port: u16) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).unwrap();
        let mut state = State::default();
        let voice = StripState {
            fader_db: 0.0,
            pan: 0.0,
            muted: false,
            source: "cable".into(),
            sources: Default::default(),
        };
        state.strips.insert("voice".into(), voice);
        let engine = Self {
            port: listener.local_addr().unwrap().port(),
            now: Arc::new(Mutex::new(Now {
                state,
                power: true,
                asked: Vec::new(),
                stream: None,
            })),
        };
        let served = engine.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                served.serve(stream.unwrap());
            }
        });
        engine
    }

    /// Everything it was asked, and by whom.
    pub fn asked(&self) -> Vec<(String, Command)> {
        self.now.lock().unwrap().asked.clone()
    }

    /// Cuts the connection.
    pub fn cut(&self) {
        if let Some(stream) = self.now.lock().unwrap().stream.take() {
            stream.shutdown(std::net::Shutdown::Both).unwrap();
        }
    }

    fn status(now: &Now) -> FromEngine {
        FromEngine::Status(Status {
            power: now.power,
            health: Health::Ok,
            dante: now.power.then(DanteStatus::default),
            ..Status::default()
        })
    }

    fn serve(&self, mut stream: TcpStream) {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut body = Vec::new();
        read_frame(&mut reader, &mut body).unwrap();
        let hello: ToEngine = serde_json::from_slice(&body).unwrap();
        assert!(matches!(hello, ToEngine::Hello { proto: PROTO, .. }));
        let greeting = {
            let mut now = self.now.lock().unwrap();
            now.stream = Some(stream.try_clone().unwrap());
            [
                FromEngine::Hello {
                    proto: PROTO,
                    version: "7.7.7".into(),
                    run: "run".into(),
                },
                FromEngine::Desk(desk()),
                FromEngine::State(now.state.clone()),
                Self::status(&now),
            ]
        };
        for message in greeting {
            write_frame(&mut stream, &message).unwrap();
        }
        while read_frame(&mut reader, &mut body).is_ok() {
            let Ok(ToEngine::Do { id, by, command }) = serde_json::from_slice(&body) else {
                panic!("not a command");
            };
            let mut now = self.now.lock().unwrap();
            now.asked.push((by, command.clone()));
            let mut error = None;
            match command {
                Command::Choose { strip, source } => {
                    now.state.strips.get_mut(&strip).unwrap().source = source;
                }
                Command::Power { on } => now.power = on,
                Command::MeasureAgain => error = Some("not now".to_owned()),
                _ => {}
            }
            let answers = [
                FromEngine::State(now.state.clone()),
                Self::status(&now),
                FromEngine::Done { id, error },
            ];
            for message in answers {
                write_frame(&mut stream, &message).unwrap();
            }
        }
    }
}
