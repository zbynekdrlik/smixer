//! fohmixer's hub, and a page of it.

use std::io::Write;
use std::path::Path;
use std::process::{Child, Command, Stdio};

use fohmixer_proto::client::{HubStatus, InstanceStatus, ServerMsg, ValueItem, hub_key};
use fohmixer_proto::layout::{Control, LayoutResponse};
use fohmixer_proto::roles::MBC_INSTANCE;
use serde_json::{Value, json};

use crate::http::{Socket, ask, log_in};
use crate::{fohmixer, free_port, until};

const PIN: &str = "1357";
/// What both hubs know of each other: 32 bytes, of no meaning.
const LINK: &str = "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=";
const TOKEN: &str = "an-invented-token-for-the-proof-0123456789";
/// With it a hub says what goes on.
pub const HALL_TOKEN: &str = "an-invented-token-for-the-hall-0123456789";

pub struct Hub {
    process: Child,
    _data: tempfile::TempDir,
    pub port: u16,
    /// The login of its engineer.
    cookie: String,
}

impl Drop for Hub {
    fn drop(&mut self) {
        // It may have ended already.
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// The hub's own command, told `line` on its input.
fn tell(data: &Path, args: [&str; 2], line: &str) {
    let mut process = Command::new(fohmixer().join("fohmixer-hub"))
        .args(args)
        .env("FOHMIXER_DATA", data)
        .stdin(Stdio::piped())
        .spawn()
        .expect("run.sh builds the hub");
    writeln!(process.stdin.take().unwrap(), "{line}").unwrap();
    assert!(process.wait().unwrap().success(), "{args:?}");
}

impl Hub {
    /// The one beside the mixer, that comes to it on `mixer` and takes the
    /// loudness on `loudness`; the hub in the hall reaches it on `link`.
    pub fn beside(mixer: u16, loudness: u16, link: u16) -> Self {
        let rest = format!(
            "[lufs]\nport = {loudness}\n[[instances]]\nname = \"{MBC_INSTANCE}\"\nport = {mixer}\n\
             [link]\nlisten = \"127.0.0.1:{link}\"\ninstance = \"{MBC_INSTANCE}\"\n"
        );
        Self::start(&rest)
    }

    /// The one in the hall.
    pub fn in_the_hall(link: u16) -> Self {
        let rest = format!(
            "[lufs]\nport = {}\n[[instances]]\nname = \"{MBC_INSTANCE}\"\n\
             link = \"ws://127.0.0.1:{link}\"\n\
             [happening]\nsongs = \"{MBC_INSTANCE}\"\n\
             speech = [{{ instance = \"{MBC_INSTANCE}\", label = \"HAND 1\" }}, \
             {{ instance = \"{MBC_INSTANCE}\", label = \"HAND 2\" }}]\n\
             music = [{{ instance = \"{MBC_INSTANCE}\", label = \"BAND\" }}]\n",
            free_port()
        );
        Self::start(&rest)
    }

    fn start(rest: &str) -> Self {
        let data = tempfile::tempdir().unwrap();
        let at = data.path();
        let port = free_port();
        let config = format!(
            "http_port = {port}\nlayout = \"layout.json\"\nlayout_poll_ms = 200\n\
             [listen]\nport = 0\n[claps]\nport = 0\ndevice_port = 0\n[eq]\nbackend = \"off\"\n{rest}"
        );
        std::fs::write(at.join("fohmixer-hub.toml"), config).unwrap();
        // The page of the mixing computer.
        let frame = fohmixer().join("scripts/fohmixer-pc/mbc-frame.json");
        std::fs::copy(frame, at.join("layout.json")).unwrap();
        tell(at, ["pin", "set-engineer"], PIN);
        tell(at, ["link", "set-secret"], LINK);
        tell(at, ["automation", "set-token"], TOKEN);
        tell(at, ["happening", "set-token"], HALL_TOKEN);
        let process = Command::new(fohmixer().join("fohmixer-hub"))
            .env("FOHMIXER_DATA", at)
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let mut hub = Self {
            process,
            _data: data,
            port,
            cookie: String::new(),
        };
        hub.cookie = log_in(port, PIN);
        hub
    }

    /// What it answers to who brings `header`.
    fn get(&self, path: &str, header: String) -> Option<String> {
        let answer = ask(self.port, &format!("GET {path}"), &[header], "");
        answer
            .filter(|(code, ..)| *code == 200)
            .map(|(.., body)| body)
    }

    fn engineer(&self) -> String {
        format!("Cookie: {}", self.cookie)
    }

    pub fn status(&self) -> HubStatus {
        let body = self.get("/api/status", self.engineer()).unwrap();
        serde_json::from_str(&body).unwrap()
    }

    /// What it knows of smixer.
    pub fn mixer(&self) -> InstanceStatus {
        let mut instances = self.status().instances.into_iter();
        instances.find(|is| is.name == MBC_INSTANCE).unwrap()
    }

    pub fn until_online(&self, online: bool) {
        until("the hub knows whether smixer is there", || {
            (self.mixer().online == online).then_some(())
        });
    }

    /// The names under the faders, from left to right.
    pub fn labels(&self) -> Vec<String> {
        let Some(body) = self.get("/api/layout", self.engineer()) else {
            return Vec::new();
        };
        let served: LayoutResponse = serde_json::from_str(&body).unwrap();
        let controls = served.layout.pages.iter().flat_map(|page| page.controls());
        let strips = controls.filter_map(|control| match control {
            Control::Strip(strip) => strip.label.clone(),
            _ => None,
        });
        strips.collect()
    }

    /// What camera-box reads: whether only the first hand is open.
    pub fn proof(&self) -> Value {
        let bearer = format!("Authorization: Bearer {TOKEN}");
        let body = self.get("/api/mbc/stream-proof", bearer).unwrap();
        serde_json::from_str(&body).unwrap()
    }

    pub fn page(&self) -> Page {
        let cookie = [("cookie", self.cookie.as_str())];
        let socket = Socket::open(self.port, "/ws?proto=2", &cookie).unwrap();
        Page { socket, written: 0 }
    }
}

/// Somebody at the faders.
pub struct Page {
    socket: Socket,
    written: u64,
}

impl Page {
    pub fn wait<T>(&mut self, what: &str, pick: impl Fn(ServerMsg) -> Option<T>) -> T {
        self.socket.wait(what, |message| {
            pick(serde_json::from_value(message.clone()).unwrap())
        })
    }

    /// Listens; the key under which values come, and the value now.
    pub fn listen(&mut self, target: &str, property: &str) -> (String, Value) {
        let display = property == "value";
        self.socket.say(&json!({
            "type": "sub", "instance": MBC_INSTANCE, "target": target, "prop": property,
            "display": display,
        }));
        let key = hub_key(MBC_INSTANCE, target, property, display);
        let now = self.wait("the hub listens", |message| match message {
            ServerMsg::Subbed {
                sub, value, error, ..
            } if sub == key => {
                assert_eq!(error, None, "{sub}");
                Some(value)
            }
            _ => None,
        });
        // The first to listen is told as soon as smixer has answered.
        let now = now.unwrap_or_else(|| self.told(&key, |_| true).value.unwrap());
        (key, now)
    }

    /// The next value under `key` that is `right`.
    pub fn told(&mut self, key: &str, right: impl Fn(&Value) -> bool) -> ValueItem {
        self.wait(key, |message| match message {
            ServerMsg::Values { items } => items
                .into_iter()
                .find(|item| item.sub == key && item.value.as_ref().is_some_and(&right)),
            _ => None,
        })
    }

    /// Moves a control, as a finger does that then lets go; it is done when
    /// the hub says so. For about a second after smixer came the hub reads where
    /// the strips are, and takes nothing.
    pub fn set(&mut self, target: &str, property: &str, value: &Value) {
        until("the hub takes it", || {
            let Some(why) = self.write(target, property, value) else {
                return Some(());
            };
            assert!(why.ends_with("tracks are being read"), "{target}: {why}");
            None
        });
    }

    /// Why the hub does not write it, if so.
    fn write(&mut self, target: &str, property: &str, value: &Value) -> Option<String> {
        self.written += 1;
        let written = self.written;
        self.socket.say(&json!({
            "type": "set", "instance": MBC_INSTANCE, "target": target, "prop": property,
            "value": value, "seq": written, "t": 0.0, "final": true,
        }));
        let ack = self.wait("the hub answers", |message| match message {
            ServerMsg::Ack { items } => items.into_iter().find(|item| item.seq == written),
            _ => None,
        });
        ack.error
    }
}
