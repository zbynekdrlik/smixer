//! The page as a whole: the door, the bar at the top, and what is chosen below
//! it.

use leptos::prelude::*;
use sx_proto::{Command, InsertId, Listen, PIN_DIGITS};
use wstack_look::page::PinPage;

use crate::compare::{CompareKeys, SavedLine};
use crate::engine::Engine;
use crate::link::{Entry, Link, now};
use crate::listen::{Hearing, ListenKey, ListenLine};
use crate::logic::input::{Aim, told};
use crate::logic::mix::{is_silent, kept_silent};
use crate::logic::{headline, heard, words};
use crate::map::Map;
use crate::master::{LearnsLine, Master};
use crate::mix::Mix;
use crate::source::Source;
use crate::window::{Opened, PluginWindow};

const VERSION: &str = concat!("v", env!("CARGO_PKG_VERSION"));

/// What is shown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum View {
    /// The desk that a service is run from.
    #[default]
    Mix,
    /// Every sound's way.
    Map,
    /// The way of the strip with this id.
    Source(String),
    /// The mastering of a group.
    Master,
    /// The program itself, and what is wrong.
    Engine,
}

/// The step of a sound's way that is looked at.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Step {
    #[default]
    Input,
    Sync,
    Device(InsertId),
}

/// Where somebody is on the page.
#[derive(Clone, Copy)]
pub struct Place {
    pub view: RwSignal<View>,
    /// The view of all sounds that was looked at last: the way back leads there.
    pub from: RwSignal<View>,
    /// What the stream is held to.
    pub aim: RwSignal<Aim>,
    pub step: RwSignal<Step>,
    /// The group whose mastering was looked at last.
    pub group: RwSignal<Option<String>>,
    /// The window of a plug-in that is open over it.
    pub window: RwSignal<Option<Opened>>,
}

impl Place {
    /// Goes to `step` of the strip `id`.
    pub fn open(self, id: &str, step: Step) {
        self.step.set(step);
        self.view.set(View::Source(id.to_owned()));
    }

    /// Goes to the view of all sounds that it came from.
    pub fn back(self) {
        self.view.set(self.from.get_untracked());
    }

    /// Goes to the mastering of the submaster `id`.
    pub fn master(self, id: &str) {
        self.group.set(Some(id.to_owned()));
        self.view.set(View::Master);
    }
}

#[component]
pub fn App() -> impl IntoView {
    let link = Link::start();
    provide_context(link);
    provide_context(Place {
        view: RwSignal::default(),
        from: RwSignal::default(),
        aim: RwSignal::default(),
        step: RwSignal::default(),
        group: RwSignal::default(),
        window: RwSignal::default(),
    });
    // A connection that comes back leaves the page as it is, with all that is
    // open in it.
    let entry = Memo::new(move |_| match link.entry.get() {
        // Nothing is known of the mixer before the server's first word.
        Entry::In if link.server.with(|server| server.version.is_empty()) => Entry::Unknown,
        entry => entry,
    });
    move || match entry.get() {
        Entry::Unknown => {
            let said = move || {
                if link.there.get() {
                    words::LOADS
                } else {
                    words::NO_SERVER
                }
            };
            // As late as the loader's words, which it takes the place of; behind
            // the PIN it begins anew.
            let is_behind_pin = link.entry.get_untracked() == Entry::In;
            let since = if is_behind_pin { 0.0 } else { now() };
            let late = format!("{:.0}ms", 600.0 - since);
            view! {
                <p id="waits" role="status" lang="sk" style:animation-delay=late>
                    {said}
                </p>
            }
            .into_any()
        }
        // The page that all our mixers have.
        Entry::Out => view! {
            <PinPage
                name="smixer"
                version=VERSION
                digits=PIN_DIGITS
                enter=move |pin| async move { link.enter(pin).await.refused() }
            />
        }
        .into_any(),
        Entry::In => view! { <Desk /> }.into_any(),
    }
}

#[component]
fn Desk() -> impl IntoView {
    let link = expect_context::<Link>();
    let place = expect_context::<Place>();
    provide_context(Hearing::new());
    // The hall says when it is another one now; until then a press chooses.
    let kind = Memo::new(move |_| {
        link.server
            .with(|server| server.hall.and_then(|hall| hall.kind))
    });
    Effect::new(move |_| {
        if let Some(kind) = kind.get() {
            place.aim.set(kind.into());
        }
    });
    // Whoever goes to where they are finds everything as it was.
    let view = Memo::new(move |_| place.view.get());
    let refused = move || {
        let why = link.refused.get()?;
        let close = move |_| link.refused.set(None);
        Some(view! { <button class="toast" role="alert" on:click=close>{why}</button> })
    };
    let escape = window_event_listener(leptos::ev::keydown, move |event| {
        if event.key() == "Escape" {
            if place.window.with_untracked(Option::is_some) {
                place.window.set(None);
            } else {
                place.back();
            }
        }
    });
    on_cleanup(move || escape.remove());
    // The plug-in may be another one in another mixer.
    Effect::new(move |before: Option<()>| {
        link.desk.track();
        if before.is_some() {
            place.window.set(None);
        }
    });
    let window = move || {
        let opened = place.window.get()?;
        Some(view! { <PluginWindow opened=opened close=move || place.window.set(None) /> })
    };
    view! {
        <main class="app">
            <Top />
            <SavedLine />
            <LearnsLine />
            <ListenLine />
            <Show when=move || !link.there.get()>
                <div class="gone" role="alert">"The server does not answer. Looking for it."</div>
            </Show>
            {move || {
                // Of another mixer everything is another: what was chosen in it,
                // and what was taken from its site file.
                link.desk.track();
                match view.get() {
                    View::Mix => view! { <Mix /> }.into_any(),
                    View::Map => view! { <Map /> }.into_any(),
                    View::Source(id) => view! { <Source id=id /> }.into_any(),
                    View::Master => view! { <Master /> }.into_any(),
                    View::Engine => view! { <Engine /> }.into_any(),
                }
            }}
            {window}
            {refused}
        </main>
    }
}

/// The bar at the top: where one is, what the headphones get, and how the whole
/// is.
#[component]
fn Top() -> impl IntoView {
    let link = expect_context::<Link>();
    let place = expect_context::<Place>();
    let key = move |view: View, name: &'static str| {
        let this = view.clone();
        let on = Memo::new(move |_| place.view.with(|view| *view == this));
        view! {
            <button
                class="ws-key"
                class:ws-on=on
                aria-pressed=move || on.get().to_string()
                on:click=move |_| {
                    if matches!(view, View::Mix | View::Map) {
                        place.from.set(view.clone());
                    }
                    place.view.set(view.clone());
                }
            >
                {name}
            </button>
        }
    };
    let left = move || match place.view.get() {
        View::Source(id) => {
            link.desk.track();
            view! { <Name id=id /> }.into_any()
        }
        _ => view! {
            <span class="brand">
                "SMIXER"<small data-testid="version">{VERSION}</small>
            </span>
            {key(View::Mix, "MIX")}
            {key(View::Map, "MAP")}
            {key(View::Master, "MASTERING")}
            {key(View::Engine, "ENGINE")}
        }
        .into_any(),
    };
    let ears = move || {
        link.state
            .with(|state| link.desk.with(|desk| heard(desk, &state.listen)))
    };
    let elsewhere = move || link.state.with(|state| state.listen != Listen::Stream);
    let off = inputs_off(link);
    let said = Memo::new(move |_| {
        link.server.with(|server| {
            link.status
                .with(|status| headline(server, status.as_ref(), off.get()))
        })
    });
    // What is wrong is told there; an input is mended on the desk.
    let go = move |_| {
        let fine = link.status.with_untracked(|status| {
            status
                .as_ref()
                .is_some_and(|status| status.power && status.problems.is_empty())
        });
        if fine {
            place.back();
        } else {
            place.view.set(View::Engine);
        }
    };
    view! {
        <header class="top">
            {left}
            <button
                class="ws-key"
                disabled=move || link.undo.with(crate::logic::undo::Undo::is_empty)
                on:click=move |_| link.take_back()
            >
                "UNDO"
            </button>
            <CompareKeys />
            <button
                class="ears"
                class:elsewhere=elsewhere
                title="Back to the stream"
                on:click=move |_| {
                    if elsewhere() {
                        link.ask(Command::Listen { to: Listen::Stream });
                    }
                }
            >
                "Headphones: "<b>{ears}</b>
            </button>
            <ListenKey />
            <button
                class=move || format!("well {}", said.get().0)
                data-testid="state"
                on:click=go
            >
                {move || said.get().1}
            </button>
        </header>
    }
}

/// The chosen sound, the way back, and the ones beside it.
#[component]
fn Name(id: String) -> impl IntoView {
    let link = expect_context::<Link>();
    let place = expect_context::<Place>();
    let of = link.desk.with_untracked(|desk| {
        let nth = desk.strips.iter().position(|strip| strip.id == id)?;
        let strip = &desk.strips[nth];
        let mut groups = desk.submasters.iter();
        let group = groups.position(|group| group.id == strip.submaster)?;
        // In the order of the map.
        let order = desk.submasters.iter().flat_map(|group| {
            let strips = desk.strips.iter();
            strips.filter(|strip| strip.submaster == group.id)
        });
        let order: Vec<_> = order.map(|strip| strip.id.clone()).collect();
        let at = order.iter().position(|other| *other == id)?;
        let beside = |by: usize| order[(at + by) % order.len()].clone();
        let sides = (beside(order.len() - 1), beside(1));
        let about = desk.submasters[group].about.clone();
        Some((strip.name.clone(), group, about, sides))
    });
    let (name, group, about, (before, behind)) = of.unwrap_or_default();
    let go = move |id: String| move |_| place.open(&id, Step::Input);
    view! {
        <button class="ws-key go" on:click=move |_| place.back()>
            {move || if place.from.get() == View::Map { "← BACK TO MAP" } else { "← BACK TO MIX" }}
        </button>
        <h2 class=format!("pill c{}", group % 6)>{name}</h2>
        <span class="about">{about}</span>
        <button class="ws-key" on:click=go(before)>"PREVIOUS"</button>
        <button class="ws-key" on:click=go(behind)>"NEXT"</button>
    }
}

/// How many sounds that are heard do not come as strong as they should.
fn inputs_off(link: Link) -> Memo<usize> {
    Memo::new(move |_| {
        link.desk.with(|desk| {
            let strips = desk.strips.iter().enumerate();
            let off = strips.filter(|(nth, strip)| {
                let is_silent = link.state.with(|state| {
                    let is_kept = |status: &Option<_>| kept_silent(status.as_ref(), state, strip);
                    is_silent(state, strip) || link.status.with(is_kept).is_some()
                });
                !is_silent && crate::gauge::strip_lately(link, *nth, strip).is_off()
            });
            off.count()
        })
    })
}

/// The stream's loudness over the last three seconds.
pub fn stream_loud(link: Link) -> Option<f64> {
    told(
        link.values
            .with(|values| values.stream.sound.loud.short_term),
    )
}
