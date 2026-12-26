//! All of smixer on this computer: the rehearsal, as sx-mixer plays it.

use std::net::{Ipv4Addr, UdpSocket};
use std::path::Path;
use std::process::{Child, Command, Stdio};

use serde_json::{Value, json};

use crate::http::{Socket, ask};
use crate::{free_port, until};

const PIN: &str = "2468";

/// Ends with the test, and with it everything it started.
pub struct Program(pub Child);

impl Drop for Program {
    fn drop(&mut self) {
        // The rehearsal has to end its own programs, so it is asked to end.
        let id = self.0.id().to_string();
        let _ = Command::new("kill").arg(id).status();
        let _ = self.0.wait();
    }
}

/// The rehearsal, with its page, its engine, fohmixer and the loudness on
/// these ports, and with the one of a Live that it follows.
fn play(ports: [u16; 4], follow: Option<u16>) -> Program {
    // This test is in the folder "deps" beside the examples.
    let me = std::env::current_exe().unwrap();
    let built = me.parent().and_then(Path::parent).unwrap();
    let program = Command::new(built.join("examples/rehearsal"))
        .args(ports.into_iter().chain(follow).map(|port| port.to_string()))
        // What cargo runs in this repository does so, and only then is it
        // sure that no Dante device shows up in the network.
        .env("DSTACK_TEST_LOOPBACK", "1")
        .stdin(Stdio::null())
        .spawn()
        .expect("run.sh builds the rehearsal");
    Program(program)
}

pub struct Smixer {
    page: u16,
    engine: u16,
    /// Where it stands in the place of Live.
    pub live: u16,
    /// Where it sends the loudness.
    pub loudness: u16,
    program: Program,
}

impl Smixer {
    pub fn start() -> Self {
        Self::beside(None)
    }

    /// Beside a Live whose control script is there: it follows that one.
    pub fn beside(live_script: impl Into<Option<u16>>) -> Self {
        let [page, engine, live] = [(); 3].map(|()| free_port());
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let loudness = socket.local_addr().unwrap().port();
        Self {
            page,
            engine,
            live,
            loudness,
            program: play([page, engine, live, loudness], live_script.into()),
        }
    }

    /// Ends all of it and starts it again.
    pub fn again(self) -> Self {
        drop(self.program);
        Self {
            program: play([self.page, self.engine, self.live, self.loudness], None),
            ..self
        }
    }

    /// Somebody at smixer's own page.
    pub fn page(&self) -> Page {
        let pin = json!({ "pin": PIN }).to_string();
        let entered = until("smixer's page", || {
            ask(self.page, "POST /api/login", &[], &pin).filter(|(code, ..)| *code == 200)
        });
        let mut head = entered.1.lines();
        let cookie = head.find_map(|line| line.strip_prefix("set-cookie: "));
        let cookie = cookie.unwrap().split(';').next().unwrap();
        let socket = Socket::open(self.page, "/ws", &[("cookie", cookie)]).unwrap();
        Page { socket, asked: 0 }
    }
}

pub struct Page {
    socket: Socket,
    asked: u64,
}

impl Page {
    pub fn ask(&mut self, command: &sx_proto::Command) {
        self.asked += 1;
        let id = self.asked;
        self.socket.say(&json!({ "id": id, "command": command }));
        self.socket.wait("the answer to the page", |message| {
            let done = message["type"] == "done" && message["id"] == id;
            done.then(|| assert_eq!(message["error"], json!(null), "{command:?}"))
        });
    }
    /// Waits for a state of the mixer that is as `is` says.
    pub fn shows(&mut self, what: &str, mut is: impl FnMut(&Value) -> bool) {
        self.socket.wait(what, |message| {
            (message["type"] == "state" && is(message)).then_some(())
        });
    }
}
