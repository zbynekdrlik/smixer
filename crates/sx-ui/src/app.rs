//! The page as a whole: the door, the headline and what is below it.

use leptos::prelude::*;
use sx_proto::Fader;

use crate::below::Below;
use crate::link::{Entry, Link};
use crate::logic::{headline, heard, ms, number, plugins};
use crate::login::Login;
use crate::tracks::Tracks;

/// The track whose way is shown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Shown {
    /// What goes out, with the engine itself and what is wrong.
    #[default]
    Stream,
    Of(Fader),
}

#[component]
pub fn App() -> impl IntoView {
    let link = Link::start();
    provide_context(link);
    provide_context(RwSignal::new(Shown::default()));
    move || match link.entry.get() {
        Entry::Unknown => ().into_any(),
        Entry::Out => view! { <Login /> }.into_any(),
        Entry::In => view! { <Desk /> }.into_any(),
    }
}

#[component]
fn Desk() -> impl IntoView {
    let link = expect_context::<Link>();
    let refused = move || {
        let why = link.refused.get()?;
        let close = move |_| link.refused.set(None);
        Some(view! { <button class="toast" role="alert" on:click=close>{why}</button> })
    };
    view! {
        <main class="app">
            <Top />
            <Show when=move || !link.there.get()>
                <div class="gone" role="alert">"The server does not answer. Looking for it."</div>
            </Show>
            <Tracks />
            <Below />
            {refused}
        </main>
    }
}

#[component]
fn Fact(#[prop(into)] name: String, #[prop(into)] value: Signal<String>) -> impl IntoView {
    view! {
        <div class="fact">
            <span>{name}</span>
            <strong>{value}</strong>
        </div>
    }
}

/// How the whole is, in one line.
#[component]
fn Top() -> impl IntoView {
    let link = expect_context::<Link>();
    let shown = expect_context::<RwSignal<Shown>>();
    let head = Memo::new(move |_| {
        link.server
            .with(|server| link.status.with(|status| headline(server, status.as_ref())))
    });
    let engine = move |_| shown.set(Shown::Stream);
    let ears = move || {
        link.state
            .with(|state| link.desk.with(|desk| heard(desk, &state.listen)))
    };
    let clock = move || {
        let there = link
            .status
            .with(|s| s.as_ref()?.dante.as_ref().map(|dante| dante.clock));
        match there {
            Some(true) => "locked",
            Some(false) => "missing",
            None => "-",
        }
        .to_owned()
    };
    let total = move || ms(link.desk.with(|desk| desk.total_ms));
    let running = move || {
        link.status.with(|status| match status {
            Some(status) => {
                let (run, all) = link.desk.with(|desk| plugins(desk, status));
                format!("{run} of {all} run")
            }
            None => "-".into(),
        })
    };
    let stream = move |pick: fn(&sx_proto::StreamValues) -> Option<f32>| {
        number(link.values.with(|values| pick(&values.stream)))
    };
    view! {
        <header class="top">
            <button class="brand" on:click=engine>
                "SMIXER"<small data-testid="version">{concat!("v", env!("CARGO_PKG_VERSION"))}</small>
            </button>
            <button class=move || format!("state {}", head.get().0) data-testid="state" on:click=engine>
                {move || head.get().1}
            </button>
            <Fact name="Headphones get" value=Signal::derive(ears) />
            <Fact name="Clock" value=Signal::derive(clock) />
            <Fact name="Total delay" value=Signal::derive(total) />
            <Fact name="Plug-ins" value=Signal::derive(running) />
            <Fact name="True peak, dBTP" value=Signal::derive(move || stream(|s| s.true_peak)) />
            <Fact name="Last 3 s, LUFS" value=Signal::derive(move || stream(|s| s.sound.loud.short_term)) />
            <div class="fact lufs">
                <span>"STREAM, LUFS"</span>
                <strong data-testid="integrated">{move || stream(|s| s.integrated)}</strong>
            </div>
        </header>
    }
}
