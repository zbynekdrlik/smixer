//! The headphones in this browser: the key, the volume, and what is said about
//! it. When to play and to connect is decided in `wstack_listen::rules`.

use std::time::Duration;

use futures_channel::oneshot::{Receiver, Sender, channel};
use futures_util::future::{Either, select};
use futures_util::pin_mut;
use gloo_net::websocket::{Message, futures::WebSocket};
use gloo_timers::future::sleep;
use leptos::prelude::*;
use wasm_bindgen_futures::spawn_local;
use wstack_listen::play;
use wstack_listen::rules::{AGAIN_MS, Act, Listen, Phase, VOLUME, gain};

use crate::control::Headphones;
use crate::link::{Link, address, next};
use crate::logic::words;

/// Whether this browser sounds, and how loud.
#[derive(Clone, Copy)]
pub struct Hearing {
    rules: RwSignal<Listen>,
    volume: RwSignal<f64>,
    /// Dropped, it ends the connection.
    connection: StoredValue<Option<Sender<()>>>,
}

impl Hearing {
    /// Nothing sounds yet. It ends with whoever made it.
    pub fn new() -> Self {
        let hearing = Self {
            rules: RwSignal::default(),
            volume: RwSignal::new(VOLUME),
            connection: StoredValue::default(),
        };
        play::set_gain(gain(VOLUME));
        // Once the mixer is back, that there was no server is no news any more.
        let link = expect_context::<Link>();
        Effect::new(move |was_there: Option<bool>| {
            let is_there = link.status.with(Option::is_some);
            let was_away = is_there && was_there == Some(false);
            let says_so = |rules: &Listen| *rules.phase() == Phase::NoServer;
            if was_away && hearing.rules.with_untracked(says_so) {
                hearing.rules.set(Listen::default());
            }
            is_there
        });
        // A browser lets the page sound again only then.
        let events = ["visibilitychange", "pointerup"];
        let events = events.map(|name| window_event_listener_untyped(name, |_| play::resume()));
        on_cleanup(move || {
            events.into_iter().for_each(WindowListenerHandle::remove);
            play::stop();
        });
        hearing
    }

    fn press(self) {
        let acts = self.rules.try_update(|rules| rules.press(play::can()));
        self.act(acts);
    }

    fn act(self, acts: Option<Vec<Act>>) {
        for act in acts.into_iter().flatten() {
            match act {
                Act::Play => play::start(),
                Act::Silence => play::stop(),
                Act::Open => self.connect(),
                Act::OpenAgain(turn) => spawn_local(async move {
                    sleep(Duration::from_millis(AGAIN_MS.into())).await;
                    let due = self.rules.try_with_untracked(|rules| rules.is_due(turn));
                    if due == Some(true) {
                        self.connect();
                    }
                }),
                Act::Close => self.connection.set_value(None),
            }
        }
    }

    fn connect(self) {
        let (hold, ended) = channel();
        self.connection.set_value(Some(hold));
        spawn_local(self.follow(ended));
    }

    /// Plays what comes until `ended`, or until the connection is.
    async fn follow(self, mut ended: Receiver<()>) {
        let socket = address("/ws/listen").and_then(|address| WebSocket::open(&address).ok());
        if let Some(mut socket) = socket {
            loop {
                let message = {
                    let message = next(&mut socket);
                    pin_mut!(message);
                    match select(message, &mut ended).await {
                        Either::Left((Some(message), _)) => message,
                        Either::Left(_) => break,
                        // Nobody wants it any more.
                        Either::Right(_) => return,
                    }
                };
                match message {
                    Message::Bytes(packet) => {
                        play::feed(&packet);
                        // Told only when it changes: they come fifty times a
                        // second.
                        let acts = self.rules.try_maybe_update(|rules| {
                            let before = rules.clone();
                            rules.opened();
                            let acts = rules.packet(play::player());
                            (*rules != before, acts)
                        });
                        self.act(acts);
                    }
                    Message::Text(why) => {
                        self.rules.try_update(|rules| {
                            rules.opened();
                            rules.told(why);
                        });
                    }
                }
            }
        }
        let acts = self.rules.try_update(Listen::closed);
        self.act(acts);
    }
}

/// The key that has this browser sound.
#[component]
pub fn ListenKey() -> impl IntoView {
    let hearing = expect_context::<Hearing>();
    let on = Memo::new(move |_| hearing.rules.with(Listen::is_on));
    view! {
        <button
            class="ws-key browser"
            class:ws-on=on
            aria-pressed=move || on.get().to_string()
            aria-label="Listen in this browser"
            title=words::LISTEN
            on:click=move |_| hearing.press()
        >
            <Headphones />
            "IN BROWSER"
        </button>
    }
}

/// What it does now, and how loud; nothing before the key is pressed.
#[component]
pub fn ListenLine() -> impl IntoView {
    let hearing = expect_context::<Hearing>();
    let turn = move |event| {
        let Ok(volume) = event_target_value(&event).parse() else {
            return;
        };
        hearing.volume.set(volume);
        play::set_gain(gain(volume));
    };
    let phase = Memo::new(move |_| hearing.rules.with(|rules| rules.phase().clone()));
    move || {
        let (well, said) = words::listening(&phase.get())?;
        Some(view! {
            <div class="hearing" data-testid="hearing">
                <p role="status" class:bad=!well>{said}</p>
                <label>
                    "VOLUME"
                    <input
                        type="range"
                        class="ws-slider"
                        min="0"
                        max="1"
                        step="0.01"
                        prop:value=move || hearing.volume.get()
                        on:input=turn
                    />
                </label>
            </div>
        })
    }
}
