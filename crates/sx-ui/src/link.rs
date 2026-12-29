//! The page's connection to its server: what the engine tells, and what is
//! asked of it.

use std::collections::HashMap;

use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures_util::future::Either;
use futures_util::{SinkExt, Stream, StreamExt, future, pin_mut};
use gloo_net::websocket::{Message, WebSocketError, futures::WebSocket};
use gloo_timers::future::TimeoutFuture;
use leptos::prelude::*;
use sx_proto::{Ask, Command, Desk, History, ServerView, State, Status, ToPage, Values};
use wasm_bindgen_futures::spawn_local;
use wstack_login::{Tried, page};

use crate::logic::moves::Moves;
use crate::logic::undo::{Change, Undo, back, is_left};
use crate::logic::words;

/// How long the page waits before it looks for a lost server again.
const AGAIN_MS: u32 = 1_000;
/// The server says something every second: after this long it is not there.
const SILENT_MS: u32 = 5_000;
/// How long an answer is still waited for after that. A browser keeps the same
/// question back for 20 s while an earlier one is open: asked again sooner, it
/// would never be answered.
const LATE_MS: u32 = 25_000;
/// How long a login may take.
const LOGIN_MS: u32 = 10_000;

/// Whether the browser is logged in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    Unknown,
    Out,
    In,
}

type Then = Box<dyn FnOnce(bool)>;
type Next = Box<dyn FnOnce()>;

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
    moves: StoredValue<Moves<Next>, LocalStorage>,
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
            moves: StoredValue::new_local(Moves::default()),
        };
        spawn_local(link.keep());
        link
    }

    async fn keep(self) {
        loop {
            match self.who().await {
                Some(Some(_)) => {
                    self.entry.set(Entry::In);
                    self.talk().await;
                    self.gone();
                }
                Some(None) => {
                    self.there.set(true);
                    return self.entry.set(Entry::Out);
                }
                None => self.there.set(false),
            }
            TimeoutFuture::new(AGAIN_MS).await;
        }
    }

    /// Who is logged in here, if anybody; nothing when the server does not say it.
    async fn who(self) -> Option<Option<String>> {
        let who = page::who();
        pin_mut!(who);
        for wait in [SILENT_MS, LATE_MS] {
            match future::select(&mut who, TimeoutFuture::new(wait)).await {
                Either::Left((who, _)) => return who.ok(),
                Either::Right(_) => self.there.set(false),
            }
        }
        None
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
            // It comes with each connection, and everything is built upon it.
            ToPage::Desk(desk) => {
                if self.desk.with_untracked(|now| *now != desk) {
                    self.desk.set(desk);
                }
            }
            ToPage::State(state) => self.state.set(state),
            ToPage::Values(values) => self.values.set(values),
            ToPage::History(history) => self.history.set(history),
            ToPage::Heard(heard) => self.history.update(|history| history.hear(&heard)),
            ToPage::Status(status) => {
                // Nothing sounds, and no further values come.
                if status.dante.is_none() {
                    self.values.set(Values::default());
                }
                let used = status.tuning.as_ref().map_or(0, |now| now.used);
                self.server.with_untracked(|server| {
                    if let Some(engine) = &server.engine {
                        let run = &engine.run;
                        self.undo.update(|undo| undo.follow(run, used));
                    }
                });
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

    /// Does `this` each time the engine is back, also when it was the server or
    /// the network that was gone.
    pub fn when_back(self, this: impl Fn() + 'static) {
        Effect::new(move |was_there: Option<bool>| {
            let is_there = self.status.with(Option::is_some);
            if is_there && was_there == Some(false) {
                this();
            }
            is_there
        });
    }

    /// Nothing is known of the engine any more.
    fn silent(self) {
        self.status.set(None);
        self.values.set(Values::default());
    }

    /// The server is gone, and with it every answer that was to come.
    fn gone(self) {
        self.there.set(false);
        // Which faders there are does not change by that: they stay under the
        // finger where they are.
        self.server.update(|server| server.engine = None);
        self.silent();
        let open = self.open.try_update_value(std::mem::take);
        for then in open.into_iter().flat_map(|open| open.waiting.into_values()) {
            then(false);
        }
    }

    /// Asks for a change.
    pub fn ask(self, command: Command) {
        self.ask_in_move(command, || {});
    }

    /// Asks for a change that concerns all that is set, once every value that is
    /// being set here has arrived.
    pub fn ask_for_all(self, command: Command) {
        self.after_moves(move || self.ask(command));
    }

    fn after_moves(self, next: impl FnOnce() + 'static) {
        self.moves.update_value(|moves| moves.after(Box::new(next)));
        self.go_on();
    }

    /// One after the other: each may begin a move of its own.
    fn go_on(self) {
        while let Some(next) = self.moves.try_update_value(Moves::ready).flatten() {
            next();
        }
    }

    /// Asks for a change, which may be the next value of a move; `then` hears
    /// that it was made, or refused, and may ask for the one after it. What came
    /// of it is in [`state`](Self::state) by then.
    pub fn ask_in_move(self, command: Command, then: impl FnOnce() + 'static) {
        let back = self.desk.with_untracked(|desk| {
            self.state.with_untracked(|state| {
                self.status
                    .with_untracked(|status| back(desk, state, status.as_ref(), &command))
            })
        });
        let set = command.clone();
        self.send_as_move(command, move |done| {
            if let Some(back) = back.filter(|_| done) {
                self.undo
                    .update(|undo| undo.did(Change { set, back }, now()));
            }
            then();
        });
    }

    /// Takes the last change of this page back, unless somebody else has
    /// changed the same since: that one is theirs.
    pub fn take_back(self) {
        self.undo.update(Undo::ask);
        self.after_moves(move || {
            let Some(change) = self.undo.try_update(Undo::take).flatten() else {
                return;
            };
            let is_left = self.desk.with_untracked(|desk| {
                self.state
                    .with_untracked(|state| is_left(desk, state, &change.set))
            });
            if !is_left {
                return self.refused.set(Some(words::NOT_UNDONE.into()));
            }
            self.send_as_move(change.back.clone(), move |done| {
                if !done {
                    self.undo.update(|undo| undo.keep(change));
                }
            });
        });
    }

    /// What waits for the moves waits for the answer to this one too.
    fn send_as_move(self, command: Command, then: impl FnOnce(bool) + 'static) {
        self.moves.update_value(Moves::begin);
        self.send(command, move |done| {
            then(done);
            self.moves.update_value(Moves::end);
            self.go_on();
        });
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
        let tried = page::enter(None, &pin);
        pin_mut!(tried);
        let tried = match future::select(tried, TimeoutFuture::new(LOGIN_MS)).await {
            Either::Left((tried, _)) => tried,
            Either::Right(_) => Tried::NoServer,
        };
        if matches!(tried, Tried::In(_)) {
            self.entry.set(Entry::In);
            spawn_local(self.keep());
        }
        tried
    }

    /// Logs out, and starts the page anew.
    pub fn leave(self) {
        spawn_local(async {
            if page::leave().await {
                reload();
            }
        });
    }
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
pub fn now() -> f64 {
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
