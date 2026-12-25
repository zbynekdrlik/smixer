//! Somebody connected to the engine.

use std::io::{BufReader, Read};
use std::net::{SocketAddr, TcpStream};
use std::sync::mpsc::{Receiver, channel};

use iem_engine_proto::{FrameError, MediaHeader, read_frame, read_media, write_frame};
use sx_proto::{Command, FromEngine, PROTO, State, Status, ToEngine};

use crate::BOUND;

pub struct Client {
    pub stream: TcpStream,
    reader: BufReader<TcpStream>,
    /// What came, when somebody takes it all the time.
    taken: Option<Receiver<Result<FromEngine, FrameError>>>,
    asked: u64,
    /// The last state that was told.
    pub state: Option<State>,
}

fn take(from: &mut impl Read) -> Result<FromEngine, FrameError> {
    let mut body = Vec::new();
    read_frame(from, &mut body)?;
    Ok(serde_json::from_slice(&body).unwrap())
}

impl Client {
    pub fn connect(address: SocketAddr) -> Self {
        let stream = TcpStream::connect(address).unwrap();
        stream.set_read_timeout(Some(BOUND)).unwrap();
        Self {
            reader: BufReader::new(stream.try_clone().unwrap()),
            stream,
            taken: None,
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

    /// Connected and greeted, and it takes what comes also while the test
    /// waits for something else: the engine cuts off who does not.
    pub fn listening(address: SocketAddr) -> Self {
        let mut client = Self::greeted(address);
        let (to, taken) = channel();
        // What was read together with the greeting is part of it.
        let rest = client.reader.buffer().to_vec();
        let mut reader =
            BufReader::new(std::io::Cursor::new(rest).chain(client.stream.try_clone().unwrap()));
        std::thread::spawn(move || {
            loop {
                let message = take(&mut reader);
                let ended = message.is_err();
                if to.send(message).is_err() || ended {
                    return;
                }
            }
        });
        client.taken = Some(taken);
        client
    }

    pub fn hello(&mut self, proto: u16) {
        let hello = ToEngine::Hello {
            proto,
            who: "test".into(),
        };
        write_frame(&mut self.stream, &hello).unwrap();
    }

    /// The next frame of the headphones.
    pub fn hear(&mut self) -> (MediaHeader, Vec<f32>) {
        let mut sound = Vec::new();
        let header = read_media(&mut self.reader, &mut sound).unwrap();
        (header, sound)
    }

    pub fn read(&mut self) -> Result<FromEngine, FrameError> {
        let message = match &self.taken {
            Some(taken) => taken.recv_timeout(BOUND).unwrap()?,
            None => take(&mut self.reader)?,
        };
        if let FromEngine::State(state) = &message {
            self.state = Some(state.clone());
        }
        Ok(message)
    }

    /// The first message that `pick` takes.
    #[track_caller]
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
    #[track_caller]
    pub fn status(&mut self, good: impl Fn(&Status) -> bool) -> Status {
        self.wait(|message| match message {
            FromEngine::Status(status) => good(&status).then_some(status),
            _ => None,
        })
    }

    /// Asks for a change and gives the answer.
    #[track_caller]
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

    #[track_caller]
    pub fn answer(&mut self, to: u64) -> Result<(), String> {
        self.wait(|message| match message {
            FromEngine::Done { id, error } if id == to => Some(error.map_or(Ok(()), Err)),
            _ => None,
        })
    }
}
