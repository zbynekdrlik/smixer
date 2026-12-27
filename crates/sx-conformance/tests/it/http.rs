//! A request at a time, and a WebSocket.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::Instant;

use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::WebSocket;
use tokio_tungstenite::tungstenite::{Message, client};

use crate::{BOUND, until};

/// Asks a program on this computer. Its code, its head and its body; nothing
/// when nobody is there.
pub fn ask(port: u16, what: &str, headers: &[String], body: &str) -> Option<(u16, String, String)> {
    let to = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect(to).ok()?;
    stream.set_read_timeout(Some(BOUND)).unwrap();
    let headers: String = headers.iter().map(|h| format!("{h}\r\n")).collect();
    let length = body.len();
    write!(
        stream,
        "{what} HTTP/1.1\r\nHost: {to}\r\nConnection: close\r\n{headers}\
         Content-Type: application/json\r\nContent-Length: {length}\r\n\r\n{body}"
    )
    .ok()?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer).ok()?;
    let (head, body) = answer.split_once("\r\n\r\n")?;
    let code = head.split(' ').nth(1)?.parse().ok()?;
    Some((code, head.to_owned(), body.to_owned()))
}

/// Logs in with `pin`, as soon as the login is there; what the browser keeps of
/// it, as it sends it back.
pub fn log_in(port: u16, pin: &str) -> String {
    let pin = json!({ "pin": pin }).to_string();
    let (_, head, _) = until("the login", || {
        ask(port, "POST /api/login", &[], &pin).filter(|(code, ..)| *code == 200)
    });
    let set = head
        .lines()
        .find_map(|line| line.strip_prefix("set-cookie: "));
    set.unwrap().split(';').next().unwrap().to_owned()
}

pub struct Socket {
    socket: WebSocket<TcpStream>,
    /// Read, and not asked for yet.
    came: VecDeque<Value>,
}

impl Socket {
    /// Connects to `path`; nothing when it is turned away.
    pub fn open(port: u16, path: &str, headers: &[(&'static str, &str)]) -> Option<Self> {
        let to = (Ipv4Addr::LOCALHOST, port);
        let mut request = format!("ws://127.0.0.1:{port}{path}")
            .into_client_request()
            .unwrap();
        for (name, value) in headers {
            request.headers_mut().insert(*name, value.parse().unwrap());
        }
        let stream = TcpStream::connect(to).ok()?;
        stream.set_read_timeout(Some(BOUND)).unwrap();
        stream.set_nodelay(true).unwrap();
        let (socket, _) = client(request, stream).ok()?;
        let came = VecDeque::new();
        Some(Self { socket, came })
    }

    pub fn say(&mut self, message: &Value) {
        let text = message.to_string();
        self.socket.send(Message::text(text)).unwrap();
    }

    pub fn next(&mut self) -> Value {
        loop {
            if let Message::Text(text) = self.socket.read().unwrap() {
                return serde_json::from_str(&text).unwrap();
            }
        }
    }

    /// The next message that `pick` takes; the others stay for who waits next.
    pub fn wait<T>(&mut self, what: &str, mut pick: impl FnMut(&Value) -> Option<T>) -> T {
        for nth in 0..self.came.len() {
            if let Some(found) = pick(&self.came[nth]) {
                self.came.remove(nth);
                return found;
            }
        }
        let begun = Instant::now();
        loop {
            let message = self.next();
            if let Some(found) = pick(&message) {
                return found;
            }
            self.came.push_back(message);
            assert!(begun.elapsed() < BOUND, "waited in vain: {what}");
        }
    }
}
