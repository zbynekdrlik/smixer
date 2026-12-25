//! What a value is set with.

use std::rc::Rc;
use std::time::Duration;

use leptos::prelude::*;
use sx_proto::{Command, Listen};

use crate::link::Link;
use crate::logic::knobs::{Knob, WAY};
use crate::logic::{read, step as step_from};

/// How long a careful button waits for the second press.
const SURE: Duration = Duration::from_secs(5);

/// A value that is being set. While the engine has not answered, what was asked
/// for is shown, and only the newest of what was asked meanwhile is sent next:
/// a slider moves faster than the network.
pub struct Held<T: Send + Sync + 'static> {
    link: Link,
    told: Signal<T>,
    held: RwSignal<Option<T>>,
    command: StoredValue<Rc<dyn Fn(T) -> Command>, LocalStorage>,
}

impl<T: Send + Sync> Clone for Held<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: Send + Sync> Copy for Held<T> {}

impl<T: Clone + PartialEq + Send + Sync> Held<T> {
    /// `told` is the value as the engine tells it, `command` asks for another.
    pub fn new(link: Link, told: Signal<T>, command: impl Fn(T) -> Command + 'static) -> Self {
        Self {
            link,
            told,
            held: RwSignal::new(None),
            command: StoredValue::new_local(Rc::new(command)),
        }
    }

    pub fn shown(self) -> T {
        self.held.get().unwrap_or_else(|| self.told.get())
    }

    pub fn now(self) -> T {
        untrack(|| self.shown())
    }

    pub fn set(self, value: T) {
        let on_the_way = self.held.get_untracked().is_some();
        self.held.set(Some(value.clone()));
        if !on_the_way {
            self.send(value);
        }
    }

    fn send(self, value: T) {
        let Some(command) = self.command.try_get_value() else {
            return;
        };
        self.link.ask_then(command(value.clone()), move |done| {
            // Something else may be shown by now.
            let Some(held) = self.held.try_get_untracked() else {
                return;
            };
            match held {
                Some(newer) if done && newer != value => self.send(newer),
                _ => self.held.set(None),
            }
        });
    }
}

/// A slider with its value in words above it.
#[component]
pub fn Slider(
    label: &'static str,
    held: Held<f64>,
    range: (f64, f64),
    step: f64,
    words: fn(f64) -> String,
) -> impl IntoView {
    let moved = move |text: String| {
        if let Ok(value) = text.parse() {
            held.set(value);
        }
    };
    view! {
        <label class="slide">
            <span class="line">{label} <strong>{move || words(held.shown())}</strong></span>
            <input
                type="range"
                aria-label=label
                min=range.0
                max=range.1
                step=step
                prop:value=move || held.shown().to_string()
                aria-valuetext=move || words(held.shown())
                on:input:target=move |event| moved(event.target().value())
            />
        </label>
    }
}

/// A setting of a device: a slider, and its value to be typed. The arrow keys
/// go in small steps.
#[component]
pub fn Turn(knob: Signal<Knob>, set: impl Fn(f64) + Copy + 'static) -> impl IntoView {
    let now = move || knob.get_untracked();
    let label = now().label;
    let moved = move |text: String| {
        if let Ok(place) = text.parse() {
            set(now().at(place));
        }
    };
    let keys = move |event: leptos::ev::KeyboardEvent| {
        let up = match event.key().as_str() {
            "ArrowUp" | "ArrowRight" => true,
            "ArrowDown" | "ArrowLeft" => false,
            _ => return,
        };
        event.prevent_default();
        set(now().step(up));
    };
    let words = move || knob.with(Knob::words);
    view! {
        <div class="turn">
            <span>{label.clone()}</span>
            <input
                type="range"
                aria-label=label.clone()
                min=0
                max=WAY
                step="any"
                prop:value=move || knob.with(Knob::place).to_string()
                aria-valuetext=words
                on:input:target=move |event| moved(event.target().value())
                on:keydown=keys
            />
            <input
                type="text"
                aria-label=format!("{label} in numbers")
                prop:value=words
                on:focus:target=|event| event.target().select()
                on:change:target=move |event| {
                    match now().read(&event.target().value()) {
                        Some(value) => set(value),
                        None => event.target().set_value(&untrack(words)),
                    }
                }
            />
        </div>
    }
}

/// A number with a button on each side; it can be typed too.
#[component]
pub fn Stepper(
    label: &'static str,
    held: Held<f64>,
    range: (f64, f64),
    step: f64,
) -> impl IntoView {
    let shown = move || format!("{:.1}", held.shown() + 0.0);
    let by = move |by: f64| held.set(step_from(held.now(), by, range));
    view! {
        <div class="steps">
            <button class="b" aria-label=format!("{label}: less") on:click=move |_| by(-step)>"-"</button>
            <input
                type="text"
                inputmode="decimal"
                aria-label=label
                prop:value=shown
                on:change:target=move |event| {
                    match read(&event.target().value(), range) {
                        Some(value) => held.set(value),
                        None => event.target().set_value(&untrack(shown)),
                    }
                }
            />
            <button class="b" aria-label=format!("{label}: more") on:click=move |_| by(step)>"+"</button>
        </div>
    }
}

/// Whether the headphones get `to`, and what puts it there; pressed again, the
/// stream is there.
pub fn listening(to: Listen) -> (Memo<bool>, impl Fn(leptos::ev::MouseEvent) + 'static) {
    let link = expect_context::<Link>();
    let this = to.clone();
    let on = Memo::new(move |_| link.state.with(|state| state.listen == this));
    let press = move |_| {
        let to = if on.get_untracked() {
            Listen::Stream
        } else {
            to.clone()
        };
        link.ask(Command::Listen { to });
    };
    (on, press)
}

/// Puts something on the headphones.
#[component]
pub fn Listening(to: Listen, #[prop(into)] of: String) -> impl IntoView {
    let (on, press) = listening(to);
    view! {
        <button
            class="b"
            class:on=on
            aria-pressed=move || on.get().to_string()
            aria-label=format!("Listen to {of}")
            on:click=press
        >
            <Headphones />
        </button>
    }
}

#[component]
pub fn Headphones() -> impl IntoView {
    view! {
        <svg class="phones" viewBox="0 0 24 24" aria-hidden="true">
            <path d="M4 15v-2a8 8 0 0 1 16 0v2"></path>
            <rect x="3" y="14" width="4" height="7" rx="1.5"></rect>
            <rect x="17" y="14" width="4" height="7" rx="1.5"></rect>
        </svg>
    }
}

/// A button for what silences the stream: it wants a second press.
#[component]
pub fn Careful(
    label: &'static str,
    sure: &'static str,
    press: impl Fn() + 'static,
) -> impl IntoView {
    let asked = RwSignal::new(false);
    let pressed = move |_| {
        if asked.get_untracked() {
            asked.set(false);
            press();
        } else {
            asked.set(true);
            set_timeout(
                move || {
                    asked.try_set(false);
                },
                SURE,
            );
        }
    };
    view! {
        <button class="b mute" class:on=asked on:click=pressed>
            {move || if asked.get() { sure } else { label }}
        </button>
    }
}
