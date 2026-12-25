//! A port for a program that a test starts, for the tests of several crates.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU32, Ordering};

use socket2::{Domain, Socket, Type};

/// The system gives the ports under 32768 to nobody by itself; one of its own
/// free ones could go to another test before the program opens it. Tests that
/// run in processes of their own begin apart.
#[allow(clippy::unwrap_used)]
pub fn free_port() -> u16 {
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
