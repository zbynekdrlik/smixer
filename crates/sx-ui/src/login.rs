//! The door: who knows the PIN gets in.

use leptos::ev::SubmitEvent;
use leptos::prelude::*;
use wasm_bindgen_futures::spawn_local;

use wstack_login::Tried;

use crate::link::Link;

#[component]
pub fn Login() -> impl IntoView {
    let link = expect_context::<Link>();
    let pin = RwSignal::new(String::new());
    let trying = RwSignal::new(false);
    let said = RwSignal::new(String::new());
    let enter = move |event: SubmitEvent| {
        event.prevent_default();
        if trying.get_untracked() {
            return;
        }
        trying.set(true);
        spawn_local(async move {
            let tried = link.enter(pin.get_untracked()).await;
            // Nothing is left of this page once it is in.
            trying.try_set(false);
            pin.try_set(String::new());
            said.try_set(match tried {
                Tried::In(_) => String::new(),
                Tried::Wrong | Tried::Nobody => "That is not the PIN.".into(),
                Tried::NoPin => "No PIN was set on the computer yet.".into(),
                Tried::Wait(seconds) => format!("Too many tries. Wait {seconds} s."),
                Tried::NoServer => "The server does not answer.".into(),
            });
        });
    };
    view! {
        <main class="login">
            <form on:submit=enter>
                <h1>"SMIXER"</h1>
                // What a browser keeps the PIN for.
                <input type="text" autocomplete="username" value="smixer" hidden readonly />
                <input
                    type="password"
                    inputmode="numeric"
                    autocomplete="current-password"
                    aria-label="PIN"
                    placeholder="PIN"
                    autofocus
                    prop:value=move || pin.get()
                    on:input:target=move |event| pin.set(event.target().value())
                />
                <button class="ws-key go" disabled=move || trying.get() || pin.with(String::is_empty)>
                    "ENTER"
                </button>
                <p role="status">{move || said.get()}</p>
            </form>
        </main>
    }
}
