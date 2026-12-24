//! What a value is set with.

use std::rc::Rc;
use std::time::Duration;

use leptos::prelude::*;
use sx_proto::Command;

use crate::link::Link;
use crate::logic::{read, step as step_from};

/// How long a careful button waits for the second press.
const SURE: Duration = Duration::from_secs(5);

/// A value that is being set. While the engine has not answered, what was asked
/// for is shown, and only the newest of what was asked meanwhile is sent next:
/// a slider moves faster than the network.
#[derive(Clone, Copy)]
pub struct Held {
    link: Link,
    told: Signal<f64>,
    held: RwSignal<Option<f64>>,
    command: StoredValue<Rc<dyn Fn(f64) -> Command>, LocalStorage>,
}

impl Held {
    /// `told` is the value as the engine tells it, `command` asks for another.
    pub fn new(link: Link, told: Signal<f64>, command: impl Fn(f64) -> Command + 'static) -> Self {
        Self {
            link,
            told,
            held: RwSignal::new(None),
            command: StoredValue::new_local(Rc::new(command)),
        }
    }

    pub fn shown(self) -> f64 {
        self.held.get().unwrap_or_else(|| self.told.get())
    }

    fn now(self) -> f64 {
        untrack(|| self.shown())
    }

    pub fn set(self, value: f64) {
        let on_the_way = self.held.get_untracked().is_some();
        self.held.set(Some(value));
        if !on_the_way {
            self.send(value);
        }
    }

    fn send(self, value: f64) {
        let Some(command) = self.command.try_get_value() else {
            return;
        };
        self.link.ask_then(command(value), move |done| {
            // The panel may show something else by now.
            let Some(held) = self.held.try_get_untracked() else {
                return;
            };
            match held {
                Some(newer) if done && newer.to_bits() != value.to_bits() => self.send(newer),
                _ => self.held.set(None),
            }
        });
    }
}

/// A slider with its value in words above it.
#[component]
pub fn Slider(
    label: &'static str,
    held: Held,
    range: (f64, f64),
    step: f64,
    words: fn(f64) -> String,
    to_slider: fn(f64) -> f64,
    from_slider: fn(f64) -> f64,
) -> impl IntoView {
    let moved = move |text: String| {
        if let Ok(place) = text.parse() {
            held.set(from_slider(place));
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
                prop:value=move || to_slider(held.shown()).to_string()
                aria-valuetext=move || words(held.shown())
                on:input:target=move |event| moved(event.target().value())
            />
        </label>
    }
}

/// A number with a button on each side; it can be typed too.
#[component]
pub fn Stepper(label: &'static str, held: Held, range: (f64, f64), step: f64) -> impl IntoView {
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
