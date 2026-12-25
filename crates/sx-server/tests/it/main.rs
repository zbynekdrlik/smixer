//! The server's program with an engine that this test plays, over the network
//! as a browser and the rig's map use it.

// clippy.toml allows these in test functions; here all is test code.
#![allow(clippy::unwrap_used, clippy::panic)]

mod engine;
mod http;
mod live;
mod page;
mod rig;

use std::io::Write;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use socket2::{Domain, Socket, Type};

/// A bound on every wait: a fault fails, it does not hang.
const BOUND: Duration = Duration::from_secs(30);

const PIN: &str = "246813";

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

/// The running program; it ends with the test.
struct Server {
    process: Child,
    folder: tempfile::TempDir,
    address: SocketAddr,
}

fn program() -> Command {
    Command::new(env!("CARGO_BIN_EXE_smixer-server"))
}

fn set_pin(data: &Path, pin: &str) -> bool {
    let mut process = program()
        .args(["pin", "--data"])
        .arg(data)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = process.stdin.take().unwrap();
    writeln!(input, "{pin}").unwrap();
    drop(input);
    process.wait().unwrap().success()
}

impl Server {
    /// Starts it for an engine on `engine_port`; `more` is added to the site
    /// file, after its section.
    fn start(engine_port: u16, more: &str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        assert!(set_pin(&folder.path().join("data"), PIN));
        std::fs::write(folder.path().join("token"), "the token\n").unwrap();
        let port = free_port();
        let site = format!("[server]\nport = {port}\nengine_port = {engine_port}\n{more}\n");
        std::fs::write(folder.path().join("site.toml"), site).unwrap();
        let process = Self::run(folder.path());
        let server = Self {
            process,
            folder,
            address: (Ipv4Addr::LOCALHOST, port).into(),
        };
        server.wait();
        server
    }

    fn run(folder: &Path) -> Child {
        program()
            .arg("run")
            .arg("--site")
            .arg(folder.join("site.toml"))
            .arg("--data")
            .arg(folder.join("data"))
            .stdin(Stdio::null())
            .spawn()
            .unwrap()
    }

    fn wait(&self) {
        until("the server listens", || {
            std::net::TcpStream::connect(self.address).ok()
        });
    }

    /// Ends it and starts it again.
    fn again(&mut self) {
        self.process.kill().unwrap();
        self.process.wait().unwrap();
        self.process = Self::run(self.folder.path());
        self.wait();
    }

    fn data(&self) -> std::path::PathBuf {
        self.folder.path().join("data")
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // It may have ended already.
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}
