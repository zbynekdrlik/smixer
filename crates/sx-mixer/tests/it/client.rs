//! Somebody connected to the engine.

use std::io::BufReader;
use std::net::{SocketAddr, TcpStream};

use iem_engine_proto::{FrameError, read_frame, write_frame};
use sx_proto::{Command, FromEngine, PROTO, State, Status, ToEngine};

use crate::BOUND;

pub struct Client {
    pub stream: TcpStream,
    reader: BufReader<TcpStream>,
    asked: u64,
    /// The last state that was told.
    pub state: Option<State>,
}

impl Client {
    pub fn connect(address: SocketAddr) -> Self {
        let stream = TcpStream::connect(address).unwrap();
        stream.set_read_timeout(Some(BOUND)).unwrap();
        Self {
            reader: BufReader::new(stream.try_clone().unwrap()),
            stream,
            asked: 0,
            state: None,
        }
    }

    /// Connected and greeted.
    pub fn greeted(address: SocketAddr) -> Self {
        let mut client = Self::connect(address);
        client.hello(PROTO);
        assert!(matches!(client.read().unwrap(), FromEngine::Hello { .. }));
        client
    }

    pub fn hello(&mut self, proto: u16) {
        let hello = ToEngine::Hello {
            proto,
            who: "test".into(),
        };
        write_frame(&mut self.stream, &hello).unwrap();
    }

    pub fn read(&mut self) -> Result<FromEngine, FrameError> {
        let mut body = Vec::new();
        read_frame(&mut self.reader, &mut body)?;
        let message = serde_json::from_slice(&body).unwrap();
        if let FromEngine::State(state) = &message {
            self.state = Some(state.clone());
        }
        Ok(message)
    }

    /// The first message that `pick` takes.
    pub fn wait<T>(&mut self, mut pick: impl FnMut(FromEngine) -> Option<T>) -> T {
        let started = std::time::Instant::now();
        loop {
            assert!(started.elapsed() < BOUND, "it never came");
            if let Some(found) = pick(self.read().unwrap()) {
                return found;
            }
        }
    }

    /// The first status that is as `good` says.
    pub fn status(&mut self, good: impl Fn(&Status) -> bool) -> Status {
        self.wait(|message| match message {
            FromEngine::Status(status) => good(&status).then_some(status),
            _ => None,
        })
    }

    /// Asks for a change and gives the answer.
    pub fn ask(&mut self, command: Command) -> Result<(), String> {
        self.asked += 1;
        let id = self.asked;
        let ask = ToEngine::Do {
            id,
            by: "test".into(),
            command,
        };
        write_frame(&mut self.stream, &ask).unwrap();
        self.answer(id)
    }

    pub fn answer(&mut self, to: u64) -> Result<(), String> {
        self.wait(|message| match message {
            FromEngine::Done { id, error } if id == to => Some(error.map_or(Ok(()), Err)),
            _ => None,
        })
    }
}
