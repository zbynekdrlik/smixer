//! The window of a plug-in, over the page: its pictures as they come, and
//! everything a finger, a mouse or the keyboard does in it.

use std::time::Duration;

use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures_util::future::Either;
use futures_util::{SinkExt, StreamExt, future, pin_mut};
use gloo_net::websocket::{Message, futures::WebSocket};
use leptos::ev;
use leptos::html::Img;
use leptos::prelude::*;
use sx_proto::{ChainState, FromWindow, InsertId, Missed, PictureHead, ToWindow, WindowKey};
use wasm_bindgen_futures::spawn_local;
use web_sys::{Blob, BlobPropertyBag, Url, js_sys};

use crate::compare::tuning;
use crate::link::{Link, address, next};
use crate::logic::chain;
use crate::logic::window::{Over, key, notches, spot};
use crate::logic::words;

/// Which window is open in the page.
#[derive(Clone, Debug, PartialEq)]
pub struct Opened {
    pub insert: InsertId,
    pub plugin: usize,
    pub name: String,
}

/// What came of it.
#[derive(Clone, Copy)]
struct Shown {
    /// The newest picture, and where the browser has it.
    picture: RwSignal<Option<(PictureHead, String)>>,
    /// Why the last thing was not done.
    missed: RwSignal<Option<Missed>>,
    ended: RwSignal<Option<Over>>,
}

impl Shown {
    fn new() -> Self {
        Self {
            picture: RwSignal::default(),
            missed: RwSignal::default(),
            ended: RwSignal::default(),
        }
    }

    /// Shows the window until `asked` is over, or the pictures are.
    async fn follow(self, first: ToWindow, asked: UnboundedReceiver<ToWindow>) {
        let socket = address("/ws/window").and_then(|address| WebSocket::open(&address).ok());
        let Some(socket) = socket else {
            return self.ended.set(Some(Over::Lost));
        };
        let (mut write, mut read) = socket.split();
        let send = async {
            let mut asked = futures_util::stream::iter([first]).chain(asked);
            while let Some(message) = asked.next().await {
                let Ok(text) = serde_json::to_string(&message) else {
                    continue;
                };
                if write.send(Message::Text(text)).await.is_err() {
                    break;
                }
            }
        };
        let hear = async {
            // The server says every second that it is there.
            while let Some(message) = next(&mut read).await {
                match message {
                    Message::Bytes(bytes) => self.see(&bytes),
                    Message::Text(text) => match serde_json::from_str(&text) {
                        Ok(FromWindow::Missed { why }) => self.missed.set(Some(why)),
                        Ok(FromWindow::Ended { why }) => return Over::Ended(why),
                        Ok(FromWindow::There) | Err(_) => {}
                    },
                }
            }
            Over::Lost
        };
        pin_mut!(send, hear);
        // The sending is over when nobody looks any more: then nothing is told.
        if let Either::Right((why, _)) = future::select(send, hear).await {
            self.ended.set(Some(why));
        }
    }

    fn see(self, message: &[u8]) {
        let Some((head, jpeg)) = PictureHead::read(message) else {
            return;
        };
        let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(jpeg));
        let kind = BlobPropertyBag::new();
        kind.set_type("image/jpeg");
        let url = Blob::new_with_u8_array_sequence_and_options(&parts, &kind)
            .and_then(|blob| Url::create_object_url_with_blob(&blob));
        match url {
            Ok(url) => self.picture.set(Some((head, url))),
            Err(error) => leptos::logging::error!("a picture is not shown: {error:?}"),
        }
    }
}

fn forget(url: &str) {
    // It was made here, so it can be given back.
    let _ = Url::revoke_object_url(url);
}

/// How long a small picture is looked at before the next one may come, and how
/// long after a window that did not come it is tried again: that long, and twice
/// as long after each further time, up to the longest.
const LOOKS: Duration = Duration::from_secs(1);
const AGAIN: Duration = Duration::from_secs(4);
const LONGEST: Duration = Duration::from_secs(64);

/// The window of a plug-in as a small picture. The server sends a new one when it
/// is out of date, and one a second while somebody works in the window. What is
/// around it says what a press on it does.
#[component]
pub fn SmallWindow(opened: Opened) -> impl IntoView {
    // Every try has its own connection.
    let again = Trigger::new();
    let wait = StoredValue::new(AGAIN);
    move || {
        again.track();
        view_small(&opened, again, wait)
    }
}

fn view_small(
    opened: &Opened,
    again: Trigger,
    wait: StoredValue<Duration>,
) -> impl IntoView + use<> {
    let shown = Shown::new();
    let (to_window, asked) = unbounded();
    let first = ToWindow::Show {
        insert: opened.insert.clone(),
        plugin: opened.plugin,
        small: true,
    };
    spawn_local(shown.follow(first, asked));
    let to_window = StoredValue::new(Some(to_window));
    // The one before is on the screen until the new one is there.
    let before = StoredValue::new(None::<String>);
    let timer = StoredValue::new(None::<TimeoutHandle>);
    let later = move |what: Box<dyn FnOnce()>, after| {
        if let Some(timer) = timer.get_value() {
            timer.clear();
        }
        let handle = set_timeout_with_handle(what, after);
        timer.set_value(handle.ok());
    };
    on_cleanup(move || {
        to_window.set_value(None::<UnboundedSender<ToWindow>>);
        if let Some(timer) = timer.get_value() {
            timer.clear();
        }
        // The one on the screen, and the next one that is not there yet.
        let next = shown.picture.get_untracked().map(|(_, url)| url);
        let before = before.get_value().filter(|url| next.as_ref() != Some(url));
        next.iter().chain(&before).for_each(|url| forget(url));
    });
    let there = move |_| {
        let Some((head, url)) = shown.picture.get_untracked() else {
            return;
        };
        if let Some(old) = before.get_value().filter(|old| *old != url) {
            forget(&old);
        }
        before.set_value(Some(url));
        wait.set_value(AGAIN);
        later(Box::new(move || ask_seen(to_window, head.number)), LOOKS);
    };
    Effect::new(move |_| {
        if shown.ended.with(Option::is_some) {
            let after = wait.get_value();
            wait.set_value((after * 2).min(LONGEST));
            later(Box::new(move || again.notify()), after);
        }
    });
    let source = move || {
        shown
            .picture
            .with(|it| it.as_ref().map(|(_, url)| url.clone()))
    };
    let none = move || shown.picture.with(Option::is_none);
    let said = move || {
        none().then(|| match shown.ended.get() {
            None => words::PICTURE_COMES,
            Some(why) => words::over_small(why),
        })
    };
    view! {
        <img src=source alt="" draggable="false" hidden=none on:load=there />
        {move || said().map(|said| view! { <span>{said}</span> })}
    }
}

/// The window of a plug-in; `close` when it is not needed any more.
#[component]
pub fn PluginWindow(
    opened: Opened,
    close: impl Fn() + Copy + Send + Sync + 'static,
) -> impl IntoView {
    // Every try has its own connection.
    let again = Trigger::new();
    let link = expect_context::<Link>();
    let is_ready = {
        let insert = opened.insert.clone();
        Memo::new(move |_| {
            link.status.with(|status| {
                status.as_ref().is_some_and(|status| {
                    let chain = chain(status, &insert);
                    // Of a mixer that is switched off the engine says why not.
                    !status.power || chain.is_some_and(|chain| chain.state != ChainState::Starting)
                })
            })
        })
    };
    // Asked before that, the engine refuses it, so it is owed until then; and one
    // that was gone knows nothing of this window. Not when its chain alone was
    // gone: a plug-in that dies of its window would die again and again.
    let is_owed = StoredValue::new(false);
    Effect::new(move |_| {
        if link.status.with(Option::is_none) {
            is_owed.set_value(true);
        }
        if is_ready.get() && is_owed.get_value() {
            is_owed.set_value(false);
            again.notify();
        }
    });
    let title = opened.name.clone();
    let inside = move || {
        again.track();
        if is_ready.get_untracked() {
            view_window(&opened).into_any()
        } else {
            is_owed.set_value(true);
            let said = move || {
                if link.there.get() {
                    words::WINDOW_WAITS
                } else {
                    words::over(Over::Lost)
                }
            };
            view! { <div class="glass"><p class="coming">{said}</p></div> }.into_any()
        }
    };
    view! {
        <section class="window" role="dialog" aria-label=format!("The window of {title}")>
            <header>
                <strong>{title.clone()}</strong>
                <p>{words::WINDOW}</p>
                <button class="ws-key" on:click=move |_| again.notify()>"RELOAD"</button>
                <button class="ws-key go" on:click=move |_| close()>"CLOSE"</button>
            </header>
            {inside}
        </section>
    }
}

fn view_window(opened: &Opened) -> impl IntoView + use<> {
    let shown = Shown::new();
    let (to_window, asked) = unbounded();
    let first = ToWindow::Show {
        insert: opened.insert.clone(),
        plugin: opened.plugin,
        small: false,
    };
    spawn_local(shown.follow(first, asked));
    // With the last sender the connection ends too.
    let to_window = StoredValue::new(Some(to_window));
    on_cleanup(move || {
        to_window.set_value(None::<UnboundedSender<ToWindow>>);
        if let Some((_, url)) = shown.picture.get_untracked() {
            forget(&url);
        }
    });
    let link = expect_context::<Link>();
    let saved = tuning(link);
    let saved = Memo::new(move |_| saved.with(|saved| saved.is_saved));
    let ask = move |message: ToWindow| {
        // What is changed here is the tuning of now, which nobody hears then.
        if saved.get_untracked() && !matches!(message, ToWindow::Release { .. }) {
            return;
        }
        // Whoever passes over it or lifts the finger still wants to read it.
        if !matches!(message, ToWindow::Move { .. } | ToWindow::Release { .. }) {
            shown.missed.set(None);
        }
        to_window.with_value(|to| {
            if let Some(to) = to {
                // Ended, there is nobody to hear it, which the page says.
                let _ = to.unbounded_send(message);
            }
        });
    };

    let image: NodeRef<Img> = NodeRef::new();
    let at = move |x: i32, y: i32| {
        let image = image.get_untracked()?;
        let size = (
            f64::from(image.client_width()),
            f64::from(image.client_height()),
        );
        shown.picture.with_untracked(|picture| {
            let (head, _) = picture.as_ref()?;
            spot(head, (f64::from(x), f64::from(y)), size)
        })
    };
    // The finger that pressed: another one beside it, or a palm, does nothing.
    let holds = StoredValue::new(None::<i32>);
    let is_free = move |event: &ev::PointerEvent| {
        holds.with_value(|holds| holds.is_none_or(|finger| finger == event.pointer_id()))
    };
    let press = move |event: ev::PointerEvent| {
        if event.button() != 0 || !is_free(&event) {
            return;
        }
        if let (Some(image), Some((x, y))) = (
            image.get_untracked(),
            at(event.offset_x(), event.offset_y()),
        ) {
            // So that a drag goes on beside the picture. Without it, it ends there.
            let _ = image.set_pointer_capture(event.pointer_id());
            holds.set_value(Some(event.pointer_id()));
            ask(ToWindow::Press { x, y });
        }
    };
    let go = move |event: ev::PointerEvent| {
        if !is_free(&event) {
            return;
        }
        if let Some((x, y)) = at(event.offset_x(), event.offset_y()) {
            ask(ToWindow::Move { x, y });
        }
    };
    let let_go = move |event: ev::PointerEvent| {
        if holds.get_value() != Some(event.pointer_id()) {
            return;
        }
        holds.set_value(None);
        if let Some((x, y)) = at(event.offset_x(), event.offset_y()) {
            ask(ToWindow::Release { x, y });
        }
    };
    let turn = move |event: ev::WheelEvent| {
        event.prevent_default();
        if let Some((x, y)) = at(event.offset_x(), event.offset_y()) {
            let notches = notches(event.delta_y(), event.delta_mode());
            ask(ToWindow::Wheel { x, y, notches });
        }
    };
    let typed = move |event: ev::KeyboardEvent| {
        let with_control = event.ctrl_key() || event.meta_key();
        if let Some(message) = key(&event.key(), with_control) {
            event.prevent_default();
            event.stop_propagation();
            ask(message);
        }
    };
    // The one before is given back when the new one is there: until then it is
    // on the screen.
    let before = StoredValue::new(None::<String>);
    let there = move |_| {
        let Some((head, url)) = shown.picture.get_untracked() else {
            return;
        };
        if let Some(old) = before.get_value().filter(|old| *old != url) {
            forget(&old);
        }
        before.set_value(Some(url));
        ask_seen(to_window, head.number);
    };
    let value = RwSignal::new(String::new());
    let enter = move |event: ev::SubmitEvent| {
        event.prevent_default();
        let text = value.get_untracked();
        value.set(String::new());
        ask(ToWindow::Text { text });
        ask(ToWindow::Key {
            key: WindowKey::Enter,
        });
    };
    let source = move || {
        shown
            .picture
            .with(|it| it.as_ref().map(|(_, url)| url.clone()))
    };
    let coming = move || {
        let waits = shown.picture.with(Option::is_none) && shown.ended.with(Option::is_none);
        waits.then(|| view! { <p class="coming">{words::WINDOW_COMES}</p> })
    };
    let said = move || {
        let over = shown.ended.get();
        let bad = over.is_some();
        let missed = || shown.missed.get().map(words::missed);
        let is_saved = || saved.get().then_some(words::WINDOW_SAVED);
        let why = over.map(words::over).or_else(is_saved).or_else(missed)?;
        Some(view! { <p role="status" class:bad=bad>{why}</p> })
    };
    view! {
        <div class="glass" tabindex="0" on:keydown=typed class:over=move || shown.ended.with(Option::is_some)>
            {coming}
            <img
                node_ref=image
                src=source
                alt="The plug-in's window"
                draggable="false"
                hidden=move || shown.picture.with(Option::is_none)
                on:load=there
                on:pointerdown=press
                on:pointermove=go
                on:pointerup=let_go
                on:pointercancel=let_go
                on:wheel=turn
                on:contextmenu=move |event| event.prevent_default()
            />
        </div>
        <footer>
            <form on:submit=enter>
                <label>
                    "TYPE A VALUE"
                    <input
                        type="text"
                        inputmode="text"
                        autocomplete="off"
                        prop:value=value
                        on:input=move |event| value.set(event_target_value(&event))
                    />
                </label>
                <button class="ws-key">"ENTER"</button>
            </form>
            {said}
        </footer>
    }
}

/// Says that the picture `number` is there, which is no reason to forget what
/// was not done.
fn ask_seen(to: StoredValue<Option<UnboundedSender<ToWindow>>>, number: u64) {
    to.with_value(|to| {
        if let Some(to) = to {
            let _ = to.unbounded_send(ToWindow::Seen { picture: number });
        }
    });
}
