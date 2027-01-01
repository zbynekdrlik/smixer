//! The server's program with an engine that this test plays, over the network
//! as a browser and the rig's map use it.

// clippy.toml allows these in test functions; here all is test code.
#![allow(clippy::unwrap_used, clippy::panic)]

mod elsewhere;
mod engine;
#[path = "../../../../tests-common/free_port.rs"]
mod free_port;
mod hall;
mod http;
mod https;
mod live;
mod page;
mod rig;
mod surface;

use std::io::Write;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use free_port::free_port;

/// A bound on every wait: a fault fails, it does not hang. The longest thing
/// waited for is a page that says nothing any more, which wstack takes for gone
/// after 30 seconds.
const BOUND: Duration = Duration::from_secs(60);

const PIN: &str = "2468";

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
    keep("pin", data, pin)
}

/// Gives it a secret as an operator does.
fn keep(what: &str, data: &Path, secret: &str) -> bool {
    let mut process = program()
        .args([what, "--data"])
        .arg(data)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = process.stdin.take().unwrap();
    writeln!(input, "{secret}").unwrap();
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
        std::fs::write(folder.path().join("key"), "a-key-that-nobody-guesses\n").unwrap();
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
