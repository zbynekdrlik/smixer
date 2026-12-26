//! A port for a program that a test starts, for the tests of several crates.

use std::fs::File;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Mutex;

use socket2::{Domain, Socket, Type};

/// The system gives the ports under 32768 to nobody by itself; one of its own
/// free ones could go to another test before the program opens it. For the same
/// reason a process keeps its ports from the others as long as it runs.
#[allow(clippy::unwrap_used)]
pub fn free_port() -> u16 {
    static MINE: Mutex<(Vec<File>, Vec<u16>)> = Mutex::new((Vec::new(), Vec::new()));
    let mut mine = MINE.lock().unwrap();
    loop {
        let Some(port) = mine.1.pop() else {
            let (kept, ports) = some_ports();
            mine.0.push(kept);
            mine.1 = ports;
            continue;
        };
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

/// Sixteen ports that no other process has, and the file that says so.
#[allow(clippy::unwrap_used)]
fn some_ports() -> (File, Vec<u16>) {
    let folder = std::env::temp_dir().join("smixer-test-ports");
    std::fs::create_dir_all(&folder).unwrap();
    let begin = std::process::id() % 500;
    let mut places = (begin..500).chain(0..begin);
    let found = places.find_map(|place| {
        let file = File::create(folder.join(place.to_string())).unwrap();
        file.try_lock().ok()?;
        let first = 10_000 + 16 * u16::try_from(place).unwrap();
        Some((file, (first..first + 16).collect()))
    });
    found.unwrap()
}
