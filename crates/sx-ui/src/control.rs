//! What a value is set with, as far as it is not `wstack-look`'s.

use leptos::prelude::*;
use sx_proto::{Command, Listen};
use wstack_look::Scale;
use wstack_look::page::{Asked, Level};

use crate::link::Link;
use crate::logic::{read, step as step_from};

/// A value that the engine keeps, while it is being set. `told` is the value as
/// the engine tells it, `command` asks for another.
pub fn asked<T: Clone + PartialEq + Send + Sync>(
    link: Link,
    told: impl Into<Signal<T>>,
    command: impl Fn(T) -> Command + 'static,
) -> Asked<T> {
    Asked::new(told, move |value, answer| {
        link.ask_then(command(value), move |_| drop(answer));
    })
}

/// A number with a button on each side; it can be typed too. `wstack-look` has
/// one, but no LUFS yet, and no tenths for a long time (wstack#14).
#[component]
pub fn Stepper(
    label: &'static str,
    held: Asked<f64>,
    range: (f64, f64),
    step: f64,
) -> impl IntoView {
    let shown = move || format!("{:.1}", held.shown() + 0.0);
    let by = move |by: f64| held.set(step_from(untrack(|| held.shown()), by, range));
    view! {
        <div class="ws-stepper">
            <button class="ws-key" aria-label=format!("{label} -") on:click=move |_| by(-step)>"-"</button>
            <input
                type="text"
                class="ws-typed"
                inputmode="decimal"
                aria-label=label
                prop:value=shown
                on:change:target=move |event| {
                    if let Some(value) = read(&event.target().value(), range) {
                        held.set(value);
                    }
                    event.target().set_value(&untrack(shown));
                }
            />
            <button class="ws-key" aria-label=format!("{label} +") on:click=move |_| by(step)>"+"</button>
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

/// The louder side of a level, upright.
#[component]
pub fn Upright(peak: Signal<[f32; 2]>) -> impl IntoView {
    const SHOWN: Scale = Scale::even(-60.0, 0.0);
    let louder = Signal::derive(move || {
        let [left, right] = peak.get();
        f64::from(left.max(right))
    });
    view! { <Level scale=SHOWN value=louder /> }
}
