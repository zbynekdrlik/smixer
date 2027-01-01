//! The port on the computer itself, where the server and other programs
//! connect: length-prefixed JSON in both directions, `sx-proto`'s messages.
//!
//! Every connection has a thread that reads and one that writes, so nobody
//! waits for a slow one: whoever does not take what it is sent is cut off, and
//! only leaves out [`Values`](sx_proto::Values) while it is a little behind.

use std::io::{self, BufReader, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError, sync_channel};
use std::time::Duration;

use iem_engine_proto::{FrameError, negotiate, read_frame, write_frame};
use serde::Deserialize;
use sx_proto::{Command, FromEngine, PROTO, SourceId, ToEngine};

use crate::phones::Phones;

/// How long a new connection may take to say hello.
const HELLO: Duration = Duration::from_secs(5);
/// How often a read that waits looks whether the connection was cut.
const LOOK: Duration = Duration::from_secs(1);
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
    /// Somebody speaks into these sources and into no other.
    Alone(Vec<SourceId>),
    /// See [`ToEngine::Lead`].
    Lead {
        submaster: String,
        db: f64,
    },
    /// See [`ToEngine::Service`].
    Service {
        strip: String,
        runs: bool,
    },
    Gone(u64),
}

/// A connection, as the one who answers has it.
pub struct Peer {
    pub id: u64,
    pub who: String,
    out: SyncSender<Arc<[u8]>>,
    waiting: Arc<AtomicUsize>,
    cut: Arc<AtomicBool>,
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
        self.cut.store(true, Ordering::Relaxed);
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

/// What a peer sends. On Windows a read that waits does not hear that the
/// connection was shut down on this side, so it looks from time to time.
struct Incoming {
    stream: TcpStream,
    cut: Arc<AtomicBool>,
    /// Only then it may be quiet for longer than the stream's limit.
    greeted: bool,
}

impl Read for Incoming {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            let read = self.stream.read(buffer);
            let limit = read.as_ref().is_err_and(is_limit);
            let waits = self.greeted && !self.cut.load(Ordering::Relaxed);
            if !(limit && waits) {
                return read;
            }
        }
    }
}

/// Listens on `port` of the computer itself (0: any free one) and gives the
/// address. `event` makes the listener's events into the receiver's own. Who
/// asks for the sound of the headphones gets that of `phones`, and no event says
/// that they came.
pub fn listen<E: Send + 'static>(
    port: u16,
    run: &str,
    phones: &Phones,
    events: &Sender<E>,
    event: fn(Event) -> E,
) -> io::Result<SocketAddr> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    let address = listener.local_addr()?;
    let hello = Arc::new(Hello {
        run: run.to_owned(),
        phones: phones.clone(),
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
    phones: Phones,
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
        let cut = Arc::new(AtomicBool::new(false));
        let mut reader = BufReader::new(Incoming {
            stream: stream.try_clone()?,
            cut: Arc::clone(&cut),
            greeted: false,
        });
        // On Windows each copy of a stream has a limit of its own: it is
        // changed below where it is set here.
        reader.get_ref().stream.set_read_timeout(Some(HELLO))?;
        let mut body = Vec::new();
        read_frame(&mut reader, &mut body)?;
        let refused = |why: String| FrameError::Io(io::Error::other(why));
        let (theirs, who, hears) = match serde_json::from_slice(&body) {
            Ok(ToEngine::Hello { proto, who }) => (proto, who, false),
            Ok(ToEngine::Hear { proto, who }) => (proto, who, true),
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
        if hears {
            tracing::info!(peer = id, who, "listens to the headphones");
            return Ok(give(&stream, &self.phones.listen())?);
        }
        reader.get_ref().stream.set_read_timeout(Some(LOOK))?;
        reader.get_mut().greeted = true;
        tracing::info!(peer = id, who, "connected");

        let (out, frames) = sync_channel(WAITING);
        let waiting = Arc::new(AtomicUsize::new(0));
        let writer = Writer {
            stream: stream.try_clone()?,
            waiting: Arc::clone(&waiting),
            cut: Arc::clone(&cut),
        };
        std::thread::Builder::new()
            .name("sx-peer-out".into())
            .spawn(move || writer.run(&frames))?;
        let peer = Peer {
            id,
            who,
            out,
            waiting,
            cut,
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
                Ok(ToEngine::Alone { sources }) => Event::Alone(sources),
                Ok(ToEngine::Lead { submaster, db }) => Event::Lead { submaster, db },
                Ok(ToEngine::Service { strip, runs }) => Event::Service { strip, runs },
                Ok(ToEngine::Hello { .. } | ToEngine::Hear { .. }) => continue,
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

/// Sends the frames of the headphones until the one who listens is gone.
fn give(mut stream: &TcpStream, frames: &Receiver<Arc<[u8]>>) -> io::Result<()> {
    loop {
        match frames.recv_timeout(LOOK) {
            Ok(frame) => stream.write_all(&frame)?,
            // It did not take them in time.
            Err(RecvTimeoutError::Disconnected) => return Err(ErrorKind::TimedOut.into()),
            // The mixer is off. It says nothing any more: what is read is its
            // end. Windows stretches the shortest wait to half a second, in
            // which the frames of a mixer switched on again would be too many.
            Err(RecvTimeoutError::Timeout) => {
                stream.set_nonblocking(true)?;
                let read = stream.read(&mut [0; 16]);
                stream.set_nonblocking(false)?;
                match read {
                    Err(error) if is_limit(&error) => {}
                    ended => return ended.map(|_| ()),
                }
            }
        }
    }
}

/// Whether nothing came for as long as a read may wait.
fn is_limit(error: &io::Error) -> bool {
    matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

struct Writer {
    stream: TcpStream,
    waiting: Arc<AtomicUsize>,
    cut: Arc<AtomicBool>,
}

impl Writer {
    fn run(mut self, frames: &Receiver<Arc<[u8]>>) {
        for frame in frames {
            if self.stream.write_all(&frame).is_err() {
                // The reader sees the end too and tells it.
                self.cut.store(true, Ordering::Relaxed);
                let _ = self.stream.shutdown(Shutdown::Both);
                return;
            }
            self.waiting.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    /// A connection: what comes over it, and its other side.
    fn incoming(cut: &Arc<AtomicBool>, greeted: bool) -> (Incoming, TcpStream) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let theirs = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (stream, _) = listener.accept().unwrap();
        let limit = Duration::from_millis(50);
        stream.set_read_timeout(Some(limit)).unwrap();
        let cut = Arc::clone(cut);
        let incoming = Incoming {
            stream,
            cut,
            greeted,
        };
        (incoming, theirs)
    }

    #[test]
    fn a_read_waits_for_who_was_greeted_until_the_connection_is_cut() {
        let cut = Arc::default();
        // Nobody waits long for a greeting.
        let (mut stranger, _theirs) = incoming(&cut, false);
        assert!(stranger.read(&mut [0; 8]).is_err());

        let (mut quiet, _theirs) = incoming(&cut, true);
        let (tell, told) = channel();
        std::thread::spawn(move || tell.send(quiet.read(&mut [0; 8]).is_err()));
        let early = told.recv_timeout(Duration::from_millis(300));
        assert!(early.is_err(), "it was not waited for");
        cut.store(true, Ordering::Relaxed);
        assert_eq!(told.recv_timeout(Duration::from_secs(10)), Ok(true));
    }

    #[test]
    fn a_connection_that_breaks_is_not_waited_for() {
        let (mut broken, theirs) = incoming(&Arc::default(), true);
        broken.stream.write_all(b"never read").unwrap();
        // It closes with something unread, which is a reset for this side.
        assert_eq!(theirs.peek(&mut [0; 1]).unwrap(), 1);
        drop(theirs);
        let error = broken.read(&mut [0; 8]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::ConnectionReset);
    }

    fn ended(given: std::thread::JoinHandle<io::Result<()>>) -> io::Result<()> {
        let begun = std::time::Instant::now();
        while !given.is_finished() {
            assert!(begun.elapsed() < Duration::from_secs(10), "it goes on");
            std::thread::sleep(Duration::from_millis(5));
        }
        given.join().unwrap()
    }

    #[test]
    fn who_listens_gets_the_frames_as_they_are_until_too_many_wait() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let connect = || {
            let theirs = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let limit = Some(Duration::from_secs(10));
            theirs.set_read_timeout(limit).unwrap();
            (listener.accept().unwrap().0, theirs)
        };
        let phones = Phones::default();
        let (stream, mut theirs) = connect();
        let frames = phones.listen();
        let given = std::thread::spawn(move || give(&stream, &frames));
        for frame in [[1, 2, 3], [4, 5, 6]] {
            phones.give(&Arc::from(frame));
            let mut heard = [0; 3];
            theirs.read_exact(&mut heard).unwrap();
            assert_eq!(heard, frame);
        }
        // Nothing sounds for a while, and it stays.
        std::thread::sleep(LOOK + LOOK / 2);
        assert!(!given.is_finished());
        drop(theirs);
        ended(given).unwrap();

        // Gone with a frame not taken, it broke off; that is an end too.
        let (stream, theirs) = connect();
        let frames = phones.listen();
        let given = std::thread::spawn(move || give(&stream, &frames));
        phones.give(&Arc::from([8]));
        theirs.peek(&mut [0]).unwrap();
        drop(theirs);
        ended(given).unwrap_err();

        // Whoever did not take them in time is let go once they have the rest.
        let (stream, mut theirs) = connect();
        let (to, frames) = sync_channel(1);
        to.send(Arc::from([7])).unwrap();
        drop(to);
        let ended = give(&stream, &frames).unwrap_err();
        assert_eq!(ended.kind(), ErrorKind::TimedOut);
        let mut heard = [0; 1];
        theirs.read_exact(&mut heard).unwrap();
        assert_eq!(heard, [7]);
    }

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
            cut: Arc::default(),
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
