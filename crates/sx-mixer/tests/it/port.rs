//! How the port deals with whoever connects.

use std::io::{ErrorKind, Read, Write};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use iem_engine_proto::write_frame;
use sx_mixer::phones::Phones;
use sx_mixer::serve::{Event, Peer, frame, listen};
use sx_proto::{Command, FromEngine, PROTO, ToEngine, Values};

use crate::BOUND;
use crate::client::Client;

fn next(events: &Receiver<Event>) -> Event {
    events.recv_timeout(BOUND).unwrap()
}

fn came(events: &Receiver<Event>) -> Peer {
    match next(events) {
        Event::Came(peer) => peer,
        _ => panic!("somebody was to come"),
    }
}

/// Whether the engine closes the connection.
fn closed(client: &mut Client) -> bool {
    let mut rest = Vec::new();
    match client.stream.read_to_end(&mut rest) {
        Ok(_) => true,
        Err(error) => error.kind() == ErrorKind::ConnectionReset,
    }
}

#[test]
fn a_peer_is_greeted_and_what_it_asks_arrives() {
    let (tell, events) = channel();
    let address = listen(0, "run 1", &Phones::default(), &tell, |event| event).unwrap();
    assert!(address.ip().is_loopback(), "nobody from outside");
    let mut client = Client::connect(address);
    // A newer one speaks as this one does.
    client.hello(PROTO + 7);
    let hello = client.read().unwrap();
    assert_eq!(
        hello,
        FromEngine::Hello {
            proto: PROTO,
            version: env!("CARGO_PKG_VERSION").into(),
            run: "run 1".into()
        }
    );
    let peer = came(&events);
    assert_eq!(peer.who, "test");
    let asker = std::thread::spawn(move || (client.ask(Command::MeasureAgain), client));
    let Event::Asked {
        peer: from,
        id,
        by,
        command,
    } = next(&events)
    else {
        panic!("somebody asked");
    };
    assert_eq!((from, by.as_str()), (peer.id, "test"));
    assert_eq!(command, Command::MeasureAgain);
    let done = |id, error| frame(&FromEngine::Done { id, error }).unwrap();
    assert!(peer.send(&done(id, Some("no".into()))));
    let (answer, mut client) = asker.join().unwrap();
    assert_eq!(answer, Err("no".into()));

    // A newer program asks for something this one does not know.
    let ask = br#"{"type":"do","id":9,"by":"page","command":{"do":"dance"}}"#;
    client
        .stream
        .write_all(&(ask.len() as u32).to_le_bytes())
        .unwrap();
    client.stream.write_all(ask).unwrap();
    let Event::Unknown {
        peer: from,
        id,
        why,
    } = next(&events)
    else {
        panic!("it is not known");
    };
    assert_eq!((from, id), (peer.id, 9));
    assert!(why.contains("dance"), "{why}");

    drop(client);
    assert!(matches!(next(&events), Event::Gone(id) if id == peer.id));
}

/// The server says nothing while nobody changes anything.
#[test]
fn who_was_greeted_may_be_quiet_for_as_long_as_it_likes() {
    let (tell, events) = channel();
    let address = listen(0, "", &Phones::default(), &tell, |event| event).unwrap();
    let mut client = Client::greeted(address);
    let peer = came(&events);
    // Longer than it would have had for its greeting.
    let quiet = events.recv_timeout(Duration::from_secs(6));
    assert!(quiet.is_err(), "it was left");
    let asker = std::thread::spawn(move || client.ask(Command::MeasureAgain));
    assert!(matches!(next(&events), Event::Asked { .. }));
    assert!(peer.send(&frame(&FromEngine::Done { id: 1, error: None }).unwrap()));
    asker.join().unwrap().unwrap();
}

#[test]
fn who_speaks_a_version_too_old_or_none_is_left() {
    let (tell, events) = channel();
    let address = listen(0, "", &Phones::default(), &tell, |event| event).unwrap();
    let mut old = Client::connect(address);
    old.hello(0);
    // It is told what is spoken here.
    let hello = old.read().unwrap();
    assert!(matches!(hello, FromEngine::Hello { proto: PROTO, .. }));
    assert!(closed(&mut old));
    let mut rude = Client::connect(address);
    rude.stream
        .write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n")
        .unwrap();
    assert!(closed(&mut rude));
    let mut unknown = Client::connect(address);
    unknown.stream.write_all(&2u32.to_le_bytes()).unwrap();
    unknown.stream.write_all(b"{}").unwrap();
    assert!(closed(&mut unknown));
    for _ in 0..3 {
        assert!(matches!(next(&events), Event::Gone(_)));
    }
}

#[test]
fn there_is_room_for_sixteen() {
    let (tell, events) = channel();
    let address = listen(0, "", &Phones::default(), &tell, |event| event).unwrap();
    let there: Vec<_> = (0..16)
        .map(|_| (Client::greeted(address), came(&events)))
        .collect();
    let mut one_more = Client::connect(address);
    let started = std::time::Instant::now();
    assert!(closed(&mut one_more));
    let took = started.elapsed();
    assert!(took < Duration::from_secs(4), "it was waited for: {took:?}");
    drop(there);
    for _ in 0..16 {
        assert!(matches!(next(&events), Event::Gone(_)));
    }
    // The places are free again, once the threads have ended.
    std::thread::sleep(Duration::from_millis(200));
    Client::greeted(address);
}

#[test]
fn who_wants_to_hear_gets_the_headphones_and_is_no_peer() {
    let (tell, events) = channel();
    let phones = Phones::default();
    let address = listen(0, "", &phones, &tell, |event| event).unwrap();
    let mut client = Client::connect(address);
    let hear = ToEngine::Hear {
        proto: PROTO,
        who: "test".into(),
    };
    write_frame(&mut client.stream, &hear).unwrap();
    assert!(matches!(client.read().unwrap(), FromEngine::Hello { .. }));
    // Nothing sounds, and it is not left for that.
    let quiet = events.recv_timeout(Duration::from_secs(3));
    assert!(quiet.is_err(), "somebody came, or it was left");
    drop(client);
    assert!(matches!(next(&events), Event::Gone(_)));
}

#[test]
fn who_takes_nothing_falls_behind_and_is_cut_off() {
    let (tell, events) = channel();
    let address = listen(0, "", &Phones::default(), &tell, |event| event).unwrap();
    let mut client = Client::greeted(address);
    let peer = came(&events);
    let values = frame(&FromEngine::Values(Values::default())).unwrap();
    assert!(peer.send(&values));
    client.read().unwrap();
    crate::until("it has caught up", || !peer.is_behind());

    // Far more than the computer keeps for a connection.
    let error = Some("x".repeat(500_000));
    let big = frame(&FromEngine::Done { id: 1, error }).unwrap();
    let mut sent = 0;
    while peer.send(&big) {
        sent += 1;
        assert!(sent < 1_000, "nobody is waited for so long");
    }
    assert!(peer.is_behind());
    drop(peer);
    assert!(matches!(next(&events), Event::Gone(_)));
}

#[test]
fn who_is_cut_off_is_gone_though_it_stays_connected() {
    let (tell, events) = channel();
    let address = listen(0, "", &Phones::default(), &tell, |event| event).unwrap();
    let _client = Client::greeted(address);
    let peer = came(&events);
    // By then the engine waits for what it asks.
    std::thread::sleep(Duration::from_millis(100));
    drop(peer);
    assert!(matches!(next(&events), Event::Gone(_)));
}
