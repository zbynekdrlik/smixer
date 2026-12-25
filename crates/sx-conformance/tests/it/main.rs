//! smixer in the place of Ableton Live, against fohmixer as it is released:
//! its hub on the mixing computer, the one in the hall that is linked to it,
//! and, to compare the answers, its simulator of Live with its control script.

// clippy.toml allows these in test functions; here all is test code.
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]

mod answers;
mod http;
mod hub;
mod mixing;
mod smixer;

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use socket2::{Domain, Socket, Type};

/// A bound on every wait: a fault fails, it does not hang.
const BOUND: Duration = Duration::from_secs(60);

fn until<T>(what: &str, mut done: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(found) = done() {
            return found;
        }
        assert!(started.elapsed() < BOUND, "waited in vain: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A port for a program that a test starts. The system gives those under 32768
/// to nobody by itself; one of its own free ones could go to another test before
/// the program opens it. Tests that run in processes of their own begin apart.
fn free_port() -> u16 {
    static GIVEN: AtomicU32 = AtomicU32::new(0);
    loop {
        let nth = GIVEN.fetch_add(1, Ordering::Relaxed);
        let place = std::process::id().wrapping_mul(16).wrapping_add(nth) % 8_000;
        let port = 10_000 + u16::try_from(place).unwrap();
        // Bound, but never listened on: a program that another test starts at
        // this moment holds a copy of the socket until it runs, and a port
        // that somebody listens on is given to nobody else.
        let socket = Socket::new(Domain::IPV4, Type::STREAM, None).unwrap();
        #[cfg(unix)]
        socket.set_reuse_address(true).unwrap();
        let at = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        if socket.bind(&at.into()).is_ok() {
            return port;
        }
    }
}

/// The folder with fohmixer's sources and its hub.
fn fohmixer() -> PathBuf {
    let folder = std::env::var_os("FOHMIXER_BUILT");
    folder.expect("run.sh says where fohmixer is").into()
}
