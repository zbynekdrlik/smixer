//! The port on the computer itself, where the server and other programs
//! connect: length-prefixed JSON in both directions, `sx-proto`'s messages.
//!
//! Every connection has a thread that reads and one that writes, so nobody
//! waits for a slow one: whoever does not take what it is sent is cut off, and
//! only leaves out [`Values`](sx_proto::Values) while it is a little behind.

use std::io::{self, BufReader, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, TrySendError, sync_channel};
use std::time::Duration;

use iem_engine_proto::{FrameError, negotiate, read_frame, write_frame};
use serde::Deserialize;
use sx_proto::{Command, FromEngine, PROTO, ToEngine};

/// How long a new connection may take to say hello.
const HELLO: Duration = Duration::from_secs(5);
/// How long a peer may take nothing.
const STALL: Duration = Duration::from_secs(5);
/// Messages that wait for a peer; with more it is cut off.
const WAITING: usize = 256;
/// Of those, how many may wait before values are left out.
const BEHIND: usize = 8;
/// Connections at the same time.
const PEERS: usize = 16;

/// What comes from the connections.
pub enum Event {
    Came(Peer),
    /// Somebody asks for a change.
    Asked {
        peer: u64,
        id: u64,
        by: String,
        command: Command,
    },
    /// Somebody asked for something this version does not know.
    Unknown {
        peer: u64,
        id: u64,
        why: String,
    },
    Gone(u64),
}

/// A connection, as the one who answers has it.
pub struct Peer {
    pub id: u64,
    pub who: String,
    out: SyncSender<Arc<[u8]>>,
    waiting: Arc<AtomicUsize>,
    stream: TcpStream,
}

/// A message as it goes over the wire, made once for everyone.
pub fn frame(message: &FromEngine) -> Result<Arc<[u8]>, FrameError> {
    let mut frame = Vec::new();
    write_frame(&mut frame, message)?;
    Ok(frame.into())
}

impl Peer {
    /// Sends a frame. False: the peer is gone, or was too slow and is cut off.
    pub fn send(&self, frame: &Arc<[u8]>) -> bool {
        self.waiting.fetch_add(1, Ordering::Relaxed);
        match self.out.try_send(Arc::clone(frame)) {
            Ok(()) => true,
            Err(error) => {
                if matches!(error, TrySendError::Full(_)) {
                    tracing::warn!(who = self.who, "does not take what it is sent, cut off");
                }
                false
            }
        }
    }

    /// Whether so much waits for it that values are better left out.
    pub fn is_behind(&self) -> bool {
        self.waiting.load(Ordering::Relaxed) > BEHIND
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        // Ends both of its threads. An error means that it is gone already.
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

/// Listens on `port` of the computer itself (0: any free one) and gives the
/// address. `event` makes the listener's events into the receiver's own.
pub fn listen<E: Send + 'static>(
    port: u16,
    run: &str,
    events: &Sender<E>,
    event: fn(Event) -> E,
) -> io::Result<SocketAddr> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    let address = listener.local_addr()?;
    let hello = Arc::new(Hello {
        run: run.to_owned(),
        next: AtomicU64::new(1),
        peers: AtomicUsize::new(0),
    });
    let events = events.clone();
    std::thread::Builder::new()
        .name("sx-listen".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let stream = match stream {
                    Ok(stream) => stream,
                    Err(error) => {
                        tracing::warn!(%error, "a connection failed");
                        std::thread::sleep(Duration::from_millis(100));
                        continue;
                    }
                };
                let (hello, events) = (Arc::clone(&hello), events.clone());
                let started = std::thread::Builder::new()
                    .name("sx-peer".into())
                    .spawn(move || hello.peer(stream, &events, event));
                if let Err(error) = started {
                    tracing::error!(%error, "no thread for a connection");
                }
            }
        })?;
    Ok(address)
}

struct Hello {
    run: String,
    next: AtomicU64,
    peers: AtomicUsize,
}

/// Enough of a message to answer it when the rest is not understood.
#[derive(Deserialize)]
struct Asked {
    id: u64,
}

impl Hello {
    fn peer<E>(&self, stream: TcpStream, events: &Sender<E>, event: fn(Event) -> E) {
        if self.peers.fetch_add(1, Ordering::Relaxed) < PEERS {
            let id = self.next.fetch_add(1, Ordering::Relaxed);
            let ended = self.talk(id, stream, events, event);
            match ended {
                Ok(()) | Err(FrameError::Closed) => tracing::info!(peer = id, "disconnected"),
                Err(error) => tracing::info!(peer = id, %error, "disconnected"),
            }
            let _ = events.send(event(Event::Gone(id)));
        } else {
            tracing::warn!("a connection refused: there are {PEERS} already");
        }
        self.peers.fetch_sub(1, Ordering::Relaxed);
    }

    /// Greets the peer and reads what it asks until it is gone.
    fn talk<E>(
        &self,
        id: u64,
        stream: TcpStream,
        events: &Sender<E>,
        event: fn(Event) -> E,
    ) -> Result<(), FrameError> {
        stream.set_nodelay(true)?;
        stream.set_write_timeout(Some(STALL))?;
        let mut reader = BufReader::new(stream.try_clone()?);
        // On Windows each copy of a stream has a limit of its own: it is taken
        // away below where it is set here.
        reader.get_ref().set_read_timeout(Some(HELLO))?;
        let mut body = Vec::new();
        read_frame(&mut reader, &mut body)?;
        let refused = |why: String| FrameError::Io(io::Error::other(why));
        let (theirs, who) = match serde_json::from_slice(&body) {
            Ok(ToEngine::Hello { proto, who }) => (proto, who),
            _ => return Err(refused("no hello".into())),
        };
        let spoken = negotiate(PROTO, theirs);
        // Whoever speaks another version is told ours, and then left.
        let hello = frame(&FromEngine::Hello {
            proto: spoken.unwrap_or(PROTO),
            version: env!("CARGO_PKG_VERSION").into(),
            run: self.run.clone(),
        })?;
        (&stream).write_all(&hello)?;
        if spoken.is_none() {
            return Err(refused(format!(
                "{who} speaks version {theirs}, not {PROTO}"
            )));
        }
        reader.get_ref().set_read_timeout(None)?;
        tracing::info!(peer = id, who, "connected");

        let (out, frames) = sync_channel(WAITING);
        let waiting = Arc::new(AtomicUsize::new(0));
        let writer = (stream.try_clone()?, Arc::clone(&waiting));
        std::thread::Builder::new()
            .name("sx-peer-out".into())
            .spawn(move || write(&writer.0, &frames, &writer.1))?;
        let peer = Peer {
            id,
            who,
            out,
            waiting,
            stream,
        };
        let tell = |what| events.send(event(what)).map_err(|_| FrameError::Closed);
        tell(Event::Came(peer))?;
        loop {
            read_frame(&mut reader, &mut body)?;
            tell(match serde_json::from_slice(&body) {
                Ok(ToEngine::Do {
                    id: ask,
                    by,
                    command,
                }) => Event::Asked {
                    peer: id,
                    id: ask,
                    by,
                    command,
                },
                Ok(ToEngine::Hello { .. }) => continue,
                Err(error) => match serde_json::from_slice(&body) {
                    Ok(Asked { id: ask }) => Event::Unknown {
                        peer: id,
                        id: ask,
                        why: format!("this engine does not understand it: {error}"),
                    },
                    Err(_) => return Err(refused(format!("not a message: {error}"))),
                },
            })?;
        }
    }
}

fn write(mut stream: &TcpStream, frames: &Receiver<Arc<[u8]>>, waiting: &AtomicUsize) {
    for frame in frames {
        if stream.write_all(&frame).is_err() {
            // The reader sees the end too and tells it.
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
        waiting.fetch_sub(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn it_is_behind_when_more_than_a_few_messages_wait_and_ends_with_its_connection() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut theirs = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (stream, _) = listener.accept().unwrap();
        // Its threads have the connection too.
        let _held = stream.try_clone().unwrap();
        let (out, _frames) = sync_channel(WAITING);
        let peer = Peer {
            id: 1,
            who: "test".into(),
            out,
            waiting: Arc::default(),
            stream,
        };
        let frame: Arc<[u8]> = Arc::from([1, 2, 3]);
        for _ in 0..BEHIND {
            assert!(peer.send(&frame));
        }
        assert!(!peer.is_behind());
        assert!(peer.send(&frame));
        assert!(peer.is_behind());

        theirs
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        drop(peer);
        assert_eq!(theirs.read(&mut [0; 8]).unwrap(), 0, "it is closed");
    }
}
