//! The page's connection to its server: what the engine tells, and what is
//! asked of it.

use std::collections::HashMap;

use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures_util::future::Either;
use futures_util::{SinkExt, Stream, StreamExt, future, pin_mut};
use gloo_net::http::Request;
use gloo_net::websocket::{Message, WebSocketError, futures::WebSocket};
use gloo_timers::future::TimeoutFuture;
use leptos::prelude::*;
use sx_proto::{
    Ask, Command, Desk, History, ServerView, State, Status, ToPage, TuningStatus, Values,
};
use wasm_bindgen_futures::spawn_local;

use crate::logic::undo::{Undo, back};

/// How long the page waits before it looks for a lost server again.
const AGAIN_MS: u32 = 1_000;
/// The server says something every second: after this long it is not there.
const SILENT_MS: u32 = 5_000;

/// Whether the browser is logged in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    Unknown,
    Out,
    In,
}

/// What became of a try to log in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tried {
    In,
    Wrong,
    /// No PIN was set yet.
    NoPin,
    /// Too many mistakes: so many seconds to wait.
    Wait(u32),
    NoServer,
}

type Then = Box<dyn FnOnce(bool)>;

/// What was asked and is not answered yet.
#[derive(Default)]
struct Open {
    to_server: Option<UnboundedSender<String>>,
    last: u64,
    waiting: HashMap<u64, Then>,
}

#[derive(Clone, Copy)]
pub struct Link {
    pub entry: RwSignal<Entry>,
    /// Whether the server is there.
    pub there: RwSignal<bool>,
    pub server: RwSignal<ServerView>,
    pub desk: RwSignal<Desk>,
    pub state: RwSignal<State>,
    /// Nothing while the engine does not answer.
    pub status: RwSignal<Option<Status>>,
    pub values: RwSignal<Values>,
    /// How loud everything came to its devices lately.
    pub history: RwSignal<History>,
    /// What was changed on this page and can be taken back.
    pub undo: RwSignal<Undo>,
    /// Why the last change was refused.
    pub refused: RwSignal<Option<String>>,
    open: StoredValue<Open, LocalStorage>,
}

impl Link {
    /// Connects, and connects again whenever the server was gone.
    #[must_use]
    pub fn start() -> Self {
        let link = Self {
            entry: RwSignal::new(Entry::Unknown),
            there: RwSignal::new(true),
            server: RwSignal::default(),
            desk: RwSignal::default(),
            state: RwSignal::default(),
            status: RwSignal::default(),
            values: RwSignal::default(),
            history: RwSignal::default(),
            undo: RwSignal::default(),
            refused: RwSignal::default(),
            open: StoredValue::new_local(Open::default()),
        };
        spawn_local(link.keep());
        link
    }

    async fn keep(self) {
        loop {
            match is_in().await {
                Some(true) => {
                    self.entry.set(Entry::In);
                    self.talk().await;
                    self.gone();
                }
                Some(false) => {
                    self.there.set(true);
                    return self.entry.set(Entry::Out);
                }
                None => self.there.set(false),
            }
            TimeoutFuture::new(AGAIN_MS).await;
        }
    }

    /// Hands messages on in both directions until the server is gone.
    async fn talk(self) {
        let Some(address) = address("/ws") else {
            return;
        };
        let Ok(socket) = WebSocket::open(&address) else {
            return;
        };
        let (to_server, asked) = unbounded();
        self.open
            .update_value(|open| open.to_server = Some(to_server));
        let (mut write, mut read) = socket.split();
        let send = async {
            let mut asked: UnboundedReceiver<String> = asked;
            while let Some(text) = asked.next().await {
                if write.send(Message::Text(text)).await.is_err() {
                    break;
                }
            }
        };
        let hear = async {
            loop {
                let Some(message) = next(&mut read).await else {
                    break;
                };
                let Message::Text(text) = message else {
                    continue;
                };
                match serde_json::from_str(&text) {
                    Ok(message) => self.hear(message),
                    Err(error) => leptos::logging::error!("not understood: {error}"),
                }
            }
        };
        pin_mut!(send, hear);
        future::select(send, hear).await;
    }

    fn hear(self, message: ToPage) {
        self.there.set(true);
        match message {
            ToPage::Server(server) => {
                if server.version != env!("CARGO_PKG_VERSION") {
                    renew(&server.version);
                }
                if server.engine.is_none() {
                    self.silent();
                }
                self.server.set(server);
            }
            ToPage::Desk(desk) => self.desk.set(desk),
            ToPage::State(state) => self.state.set(state),
            ToPage::Values(values) => self.values.set(values),
            ToPage::History(history) => self.history.set(history),
            ToPage::Heard(heard) => self.history.update(|history| history.hear(&heard)),
            ToPage::Status(status) => {
                // Nothing sounds, and no further values come.
                if status.dante.is_none() {
                    self.values.set(Values::default());
                }
                // The saved tuning has become the one of now: what was changed
                // before that cannot be taken back any more.
                let used = |now: &TuningStatus| !now.is_saved && !now.differs;
                let was = self.status.with_untracked(|status| {
                    let tuning = status.as_ref()?.tuning.as_ref()?;
                    Some(tuning.is_saved)
                });
                if was == Some(true) && status.tuning.as_ref().is_some_and(used) {
                    self.undo.set(Undo::default());
                }
                self.status.set(Some(status));
            }
            ToPage::Done { id, error } => {
                let then = self.open.try_update_value(|open| open.waiting.remove(&id));
                if let Some(then) = then.flatten() {
                    then(error.is_none());
                }
                if error.is_some() {
                    self.refused.set(error);
                }
            }
        }
    }

    /// Nothing is known of the engine any more.
    fn silent(self) {
        self.status.set(None);
        self.values.set(Values::default());
    }

    /// The server is gone, and with it every answer that was to come.
    fn gone(self) {
        self.there.set(false);
        self.server.set(ServerView::default());
        self.silent();
        let open = self.open.try_update_value(std::mem::take);
        for then in open.into_iter().flat_map(|open| open.waiting.into_values()) {
            then(false);
        }
    }

    /// Asks for a change.
    pub fn ask(self, command: Command) {
        self.ask_then(command, |_| {});
    }

    /// Asks for a change; `then` hears whether it was made. What came of it is
    /// in [`state`](Self::state) by then.
    pub fn ask_then(self, command: Command, then: impl FnOnce(bool) + 'static) {
        let back = self.desk.with_untracked(|desk| {
            self.state.with_untracked(|state| {
                self.status
                    .with_untracked(|status| back(desk, state, status.as_ref(), &command))
            })
        });
        self.send(command, move |done| {
            if let Some(back) = back.filter(|_| done) {
                self.undo.update(|undo| undo.did(back, now()));
            }
            then(done);
        });
    }

    /// Takes the last change of this page back.
    pub fn take_back(self) {
        let back = self.undo.try_update(Undo::take).flatten();
        if let Some(back) = back {
            let again = back.clone();
            self.send(back, move |done| {
                if !done {
                    self.undo.update(|undo| undo.keep(again));
                }
            });
        }
    }

    fn send(self, command: Command, then: impl FnOnce(bool) + 'static) {
        self.refused.set(None);
        let mut then: Option<Then> = Some(Box::new(then));
        self.open.update_value(|open| {
            let Some(to_server) = &open.to_server else {
                return;
            };
            open.last += 1;
            let ask = Ask {
                id: open.last,
                command,
            };
            let text = serde_json::to_string(&ask);
            if text.is_ok_and(|text| to_server.unbounded_send(text).is_ok())
                && let Some(then) = then.take()
            {
                open.waiting.insert(open.last, then);
            }
        });
        if let Some(then) = then {
            then(false);
        }
    }

    /// Tries to log in with `pin`.
    pub async fn enter(self, pin: String) -> Tried {
        let tried = enter(&pin).await.unwrap_or(Tried::NoServer);
        if tried == Tried::In {
            spawn_local(self.keep());
        }
        tried
    }

    /// Logs out, and starts the page anew.
    pub fn leave(self) {
        spawn_local(async {
            if Request::post("/api/logout").send().await.is_ok() {
                reload();
            }
        });
    }
}

async fn is_in() -> Option<bool> {
    let answer = Request::get("/api/session").send().await.ok()?;
    answer.json().await.ok()
}

async fn enter(pin: &str) -> Option<Tried> {
    let body = serde_json::json!({ "pin": pin });
    let request = Request::post("/api/login").json(&body).ok()?;
    let answer = request.send().await.ok()?;
    Some(match answer.status() {
        204 => Tried::In,
        401 => Tried::Wrong,
        409 => Tried::NoPin,
        429 => {
            let seconds = answer.headers().get("retry-after");
            Tried::Wait(seconds.and_then(|s| s.parse().ok()).unwrap_or(1))
        }
        _ => return None,
    })
}

/// The next message of the server; nothing when it is gone. A connection that
/// broke off is not always told to the browser.
pub async fn next(
    from: &mut (impl Stream<Item = Result<Message, WebSocketError>> + Unpin),
) -> Option<Message> {
    match future::select(from.next(), TimeoutFuture::new(SILENT_MS)).await {
        Either::Left((message, _)) => message?.ok(),
        Either::Right(_) => None,
    }
}

/// Where a socket of the server is.
pub fn address(path: &str) -> Option<String> {
    let location = window().location();
    let secure = location.protocol().ok()? == "https:";
    let host = location.host().ok()?;
    let scheme = if secure { "wss" } else { "ws" };
    Some(format!("{scheme}://{host}{path}"))
}

impl Link {
    /// Whether the engine that runs is older than 0.9, and tells neither the
    /// strength at the inputs nor the levels between the devices. An update
    /// leaves it as it is until somebody changes it.
    pub fn is_older(self) -> bool {
        let inserts = self.desk.with(|desk| desk.all_inserts().count());
        self.values.with(|values| {
            let told = !values.strips.is_empty();
            told && values.inserts.len() != inserts
        })
    }
}

/// The time in milliseconds since the page was opened.
fn now() -> f64 {
    window().performance().map_or(0.0, |clock| clock.now())
}

fn reload() {
    if let Err(error) = window().location().reload() {
        leptos::logging::error!("the page does not load again: {error:?}");
    }
}

/// The server has another version than this page, so it has a newer page. It is
/// loaded once: were it the same again, the page would load for ever.
fn renew(version: &str) {
    const KEY: &str = "smixer-loaded-for";
    let Ok(Some(storage)) = window().session_storage() else {
        return;
    };
    if storage.get_item(KEY).ok().flatten().as_deref() == Some(version) {
        return;
    }
    if storage.set_item(KEY, version).is_ok() {
        reload();
    }
}
