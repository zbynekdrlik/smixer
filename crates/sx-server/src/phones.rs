//! The operator's headphones in the browser. The engine sends their sound over a
//! connection of its own, here it becomes Opus, and every page that listens gets
//! the same. All of it is there only while a page listens.

use std::io::{self, BufRead, BufReader, ErrorKind};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use iem_engine_proto::{FrameError, negotiate, read_frame, read_media, write_frame};
use sx_proto::{FromEngine, PROTO, Status, ToEngine, Unheard};
use tokio::sync::broadcast::{self, Receiver, Sender};
use wstack_listen::encode::Encoder;

use crate::engine::Engine;
use crate::lock;

/// Between two tries to hear the engine.
const AGAIN: Duration = Duration::from_millis(500);
/// How long the engine may take for an answer, and between two frames: with
/// nothing for so long there is no sound.
const SILENT: Duration = Duration::from_secs(1);
/// Packets that are kept for a page that is slow: a second. One that is far
/// behind goes on with the newest of them (`let_hear` in web.rs).
const WAITING: usize = 50;

/// What a page that listens is told.
#[derive(Clone, Debug, PartialEq)]
pub enum Heard {
    /// 20 ms of sound.
    Packet(Bytes),
    /// Why there is no sound, until the next packet.
    Nothing(Unheard),
}

/// The headphones, for every page.
pub struct Phones {
    engine: Arc<Engine>,
    port: u16,
    /// While somebody listens.
    heard: Mutex<Option<Sender<Heard>>>,
}

impl Phones {
    /// Hears the engine on `port`.
    pub fn new(engine: Arc<Engine>, port: u16) -> Arc<Self> {
        Arc::new(Self {
            engine,
            port,
            heard: Mutex::default(),
        })
    }

    /// What is heard from now on.
    ///
    /// # Errors
    ///
    /// Fails when the computer gives no thread for it.
    pub fn listen(self: &Arc<Self>) -> io::Result<Receiver<Heard>> {
        let mut heard = lock(&self.heard);
        if let Some(heard) = &*heard {
            return Ok(heard.subscribe());
        }
        let (tell, pages) = broadcast::channel(WAITING);
        let (phones, to) = (Arc::clone(self), tell.clone());
        std::thread::Builder::new()
            .name("sx-phones".into())
            .spawn(move || phones.run(&to))?;
        *heard = Some(tell);
        Ok(pages)
    }

    /// Whether nobody listens any more. Then the next one begins anew.
    fn is_over(&self, to: &Sender<Heard>) -> bool {
        // Under the lock, so that nobody comes in between.
        let mut heard = lock(&self.heard);
        let over = to.receiver_count() == 0;
        if over {
            *heard = None;
        }
        over
    }

    fn run(&self, to: &Sender<Heard>) {
        tracing::info!("a page listens to the headphones");
        let mut last = None;
        while !self.is_over(to) {
            let Err(error) = self.hear(to) else {
                break;
            };
            let why = self.why(&error);
            if last.replace(why) != Some(why) {
                tracing::warn!(%error, ?why, "the headphones are not heard");
            }
            // An engine that does not know what it is asked will not learn it.
            let older = (why == Unheard::Older).then(|| self.run_of_engine());
            loop {
                // Without a page nobody needs it.
                let _ = to.send(Heard::Nothing(why));
                std::thread::sleep(AGAIN);
                let same = older.as_ref() == Some(&self.run_of_engine());
                if !same || to.receiver_count() == 0 {
                    break;
                }
            }
        }
        tracing::info!("no page listens to the headphones any more");
    }

    /// Hears the engine until nobody listens.
    fn hear(&self, to: &Sender<Heard>) -> io::Result<()> {
        let other = |error: String| io::Error::other(error);
        let mut encoder = Encoder::new().map_err(|error| other(error.to_string()))?;
        let engine = SocketAddr::from((Ipv4Addr::LOCALHOST, self.port));
        let mut stream = TcpStream::connect_timeout(&engine, SILENT)?;
        stream.set_read_timeout(Some(SILENT))?;
        let hear = ToEngine::Hear {
            proto: PROTO,
            who: "server".into(),
        };
        write_frame(&mut stream, &hear).map_err(|error| other(error.to_string()))?;
        let mut stream = BufReader::new(stream);
        let mut body = Vec::new();
        match read_frame(&mut stream, &mut body) {
            Ok(()) => {}
            Err(FrameError::Io(error)) => return Err(error),
            // An engine that does not know what is asked ends the connection.
            Err(_) => return Err(ErrorKind::Unsupported.into()),
        }
        let Ok(FromEngine::Hello { proto, .. }) = serde_json::from_slice(&body) else {
            return Err(ErrorKind::Unsupported.into());
        };
        if negotiate(PROTO, proto) != Some(proto) {
            return Err(ErrorKind::Unsupported.into());
        }
        let mut sound = Vec::new();
        loop {
            // It waits before a frame, never in one: a frame comes whole.
            match stream.fill_buf() {
                Ok([]) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(_) => {
                    let read = read_media(&mut stream, &mut sound);
                    read.map_err(|error| other(error.to_string()))?;
                    let packet = encoder.encode(&sound);
                    let packet = packet.map_err(|error| other(error.to_string()))?;
                    let _ = to.send(Heard::Packet(packet.into()));
                }
                Err(error) if is_limit(&error) => {
                    let _ = to.send(Heard::Nothing(self.why(&error)));
                }
                Err(error) => return Err(error),
            }
            if self.is_over(to) {
                return Ok(());
            }
        }
    }

    /// Which start of the engine it is; nothing while there is none.
    fn run_of_engine(&self) -> Option<String> {
        self.engine.told().server.engine.map(|engine| engine.run)
    }

    fn why(&self, error: &io::Error) -> Unheard {
        why(self.engine.told().status.as_ref(), error)
    }
}

/// Why nothing is heard of an engine that tells `status` of itself, when a try
/// to hear it ended with `error`.
fn why(status: Option<&Status>, error: &io::Error) -> Unheard {
    match status {
        None => Unheard::NoEngine,
        Some(_) if error.kind() == ErrorKind::Unsupported => Unheard::Older,
        Some(status) if !status.power => Unheard::Off,
        Some(status) if status.dante.is_none() => Unheard::Starts,
        Some(_) => Unheard::Silent,
    }
}

/// Whether nothing came for as long as a read may wait.
fn is_limit(error: &io::Error) -> bool {
    matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

#[cfg(test)]
mod tests {
    use sx_proto::DanteStatus;

    use super::*;

    #[test]
    fn what_keeps_the_sound_away_is_told() {
        let off = Status::default();
        let starts = Status {
            power: true,
            ..off.clone()
        };
        let on = Status {
            dante: Some(DanteStatus::default()),
            ..starts.clone()
        };
        let quiet = io::Error::from(ErrorKind::WouldBlock);
        for (status, expected) in [
            (None, Unheard::NoEngine),
            (Some(&off), Unheard::Off),
            (Some(&starts), Unheard::Starts),
            (Some(&on), Unheard::Silent),
        ] {
            assert_eq!(why(status, &quiet), expected);
        }
        let ended = io::Error::from(ErrorKind::Unsupported);
        assert_eq!(why(Some(&on), &ended), Unheard::Older);
    }
}
