//! What is below the tracks: the way of the chosen one's sound from its input
//! on, device after device, with everything that can be set on it.

use leptos::html::Section;
use leptos::prelude::*;
use sx_proto::{
    ChainState, ChainStatus, Command, Desk, Fader, InsertId, InsertView, LATE_MS, Listen, Loud,
    Place, SourceView, StripView, TRIM_DB,
};

use crate::app::Shown;
use crate::card::view_device;
use crate::control::{Careful, Headphones, Held, Listening, Slider, Stepper, listening};
use crate::link::Link;
use crate::logic::{
    Way, arrives, chain, chosen, for_time, inside, late_ms, lit, ms, named, number, pan, short,
    told, trim_db, way,
};
use crate::tracks::Upright;

#[component]
pub fn Below() -> impl IntoView {
    let link = expect_context::<Link>();
    let shown = expect_context::<RwSignal<Shown>>();
    let panel = NodeRef::<Section>::new();
    // On a small screen this may be under its lower edge: whoever picks a track
    // is taken to it.
    Effect::watch(
        move || shown.get(),
        move |_, _, _| {
            let height = window().inner_height().ok().and_then(|h| h.as_f64());
            if let (Some(panel), Some(height)) = (panel.get_untracked(), height)
                && panel.get_bounding_client_rect().top() > height * 0.6
            {
                panel.scroll_into_view();
            }
        },
        false,
    );
    view! {
        <section class="below" aria-label="Devices" node_ref=panel>
            {move || {
                link.desk
                    .with(|desk| match shown.get() {
                        Shown::Stream => view! { <Stream /> }.into_any(),
                        Shown::Of(Fader::Strip(id)) => view_strip(desk, &id),
                        Shown::Of(Fader::Submaster(id)) => view_submaster(desk, &id),
                    })
            }}
        </section>
    }
}

fn view_strip(desk: &Desk, id: &str) -> AnyView {
    let link = expect_context::<Link>();
    let Some(place) = desk.strips.iter().position(|strip| strip.id == id) else {
        return ().into_any();
    };
    let strip = desk.strips[place].clone();
    let group = desk.submasters.iter().position(|s| s.id == strip.submaster);
    let onward = group.map(|nth| view_onward(desk, nth));
    let own = view_inserts(desk, &Place::Strip(strip.id.clone()), None, Shows::Behind);
    let name = strip.name.clone();
    let of = strip.id.clone();
    let pan_now = Signal::derive(move || {
        link.state
            .with(|state| state.strips.get(&of).map_or(0.0, |strip| strip.pan))
    });
    let of = strip.id.clone();
    let panned = Held::new(link, pan_now, move |pan| Command::Pan {
        strip: of.clone(),
        pan,
    });
    let strip = StoredValue::new(strip);
    let nth = Memo::new(move |_| {
        link.state
            .with(|state| strip.with_value(|s| chosen(state, s)))
    });
    let way = Memo::new(move |_| {
        link.desk.with(|desk| {
            link.state.with(|state| {
                link.status
                    .with(|status| way(desk, state, status.as_ref()?, place, nth.get()))
            })
        })
    });
    let source = move || {
        strip.with_value(|strip| {
            let source = strip.sources.get(nth.get())?;
            let at = Place::Source {
                strip: strip.id.clone(),
                source: source.id.clone(),
            };
            let card = view_input(place, strip, nth);
            Some(link.desk.with(|desk| {
                view! { {card} {view_inserts(desk, &at, None, Shows::Both)} }
            }))
        })
    };
    let loud = Signal::derive(move || {
        let loud = link
            .values
            .with(|v| v.strips.get(place).map(|s| s.sound.loud));
        loud.unwrap_or_default()
    });
    view! {
        <div class=format!("c{}", group.unwrap_or(0) % 6)>
            <div class="head">
                <h2>{name}</h2>
                <Loudness loud=loud />
                {move || view_way(way.get())}
            </div>
            <div class="devices">
                {source} {own}
                <div class="card">
                    <h3>"Out"</h3>
                    <Slider label="Pan" held=panned range=(-1.0, 1.0) step=0.02 words=pan />
                    {onward}
                </div>
            </div>
        </div>
    }
    .into_any()
}

fn view_submaster(desk: &Desk, id: &str) -> AnyView {
    let link = expect_context::<Link>();
    let Some(nth) = desk.submasters.iter().position(|group| group.id == id) else {
        return ().into_any();
    };
    let group = &desk.submasters[nth];
    let key = group.key.as_ref().map(|key| {
        let name = desk.submasters.iter().find(|group| group.id == *key);
        name.map_or(key, |group| &group.name).clone()
    });
    let loud = Signal::derive(move || {
        let loud = link.values.with(|v| v.submasters.get(nth).map(|s| s.loud));
        loud.unwrap_or_default()
    });
    let at = Place::Submaster(id.to_owned());
    view! {
        <div class=format!("c{}", nth % 6)>
            <div class="head">
                <h2>{group.name.clone()}</h2>
                <Loudness loud=loud />
                <p>"A group: everything in it goes through these devices together."</p>
            </div>
            <div class="devices">
                {view_inserts(desk, &at, key, Shows::Both)}
                <div class="card">
                    <h3>"Out"</h3>
                    <Onward to=Shown::Stream name="STREAM" through="the safety limiter" />
                </div>
            </div>
        </div>
    }
    .into_any()
}

#[component]
fn Loudness(loud: Signal<Loud>) -> impl IntoView {
    view! {
        <span class="fact">
            <span>"Now, LUFS"</span>
            <strong>{move || number(loud.get().momentary)}</strong>
        </span>
        <span class="fact">
            <span>"Last 3 s, LUFS"</span>
            <strong>{move || number(loud.get().short_term)}</strong>
        </span>
    }
}

/// The time from a source to the stream: late, on the network, waiting, in the
/// plug-ins.
fn view_way(way: Option<Way>) -> impl IntoView {
    let way = way?;
    let part = |class: &'static str, ms: f64, words: &'static str| {
        // Too narrow for words, or not there at all.
        (ms > 0.0).then(|| {
            let wide = way.percent(ms) >= 14.0;
            let said = format!("{words} {ms:.1} ms");
            view! {
                <span class=class title=said.clone() style:width=format!("{:.3}%", way.percent(ms))>
                    {if wide { said.clone() } else { format!("{ms:.0}") }}
                </span>
            }
        })
    };
    let wait = if way.is_too_late() {
        format!("{:.1} ms too late", -way.wait)
    } else {
        format!("waits {:.1} ms", way.wait)
    };
    Some(view! {
        <div class="time" class:tooLate=way.is_too_late() title="From the source to the stream">
            {part("late", way.late, "late")}
            {part("net", way.net, "network")}
            <span class="wait" data-testid="wait">
                {wait}
            </span>
            {part("proc", way.plugins, "plug-ins")}
        </div>
    })
}

/// Where the sound comes from: the choice of its sources, and what is corrected
/// on the one that is heard.
fn view_input(place: usize, strip: &StripView, chosen: Memo<usize>) -> impl IntoView + use<> {
    let link = expect_context::<Link>();
    let source = strip.sources.get(chosen.get_untracked())?.clone();
    let sources = strip.sources.iter().enumerate().map(|(nth, source)| {
        let choose = Command::Choose {
            strip: strip.id.clone(),
            source: source.id.clone(),
        };
        let source = source.clone();
        let name = source.name.clone();
        let silent = Memo::new(move |_| {
            link.status
                .with(|status| arrives(status.as_ref()?, &source))
                == Some(false)
        });
        let peak = Signal::derive(move || {
            let peak = link
                .values
                .with(|values| values.strips.get(place)?.sources.get(nth).copied());
            peak.unwrap_or([sx_proto::SILENCE_DB; 2])
        });
        view! {
            <button
                class="b source"
                class:on=move || chosen.get() == nth
                aria-pressed=move || (chosen.get() == nth).to_string()
                on:click=move |_| link.ask(choose.clone())
            >
                <span>{name} {move || silent.get().then_some(": no sound comes")}</span>
                <Meter peak=peak />
            </button>
        }
    });
    let held = |read: fn(&sx_proto::State, &str, &SourceView) -> f64,
                command: fn(String, String, f64) -> Command| {
        let (of, id) = (strip.id.clone(), source.id.clone());
        let shown = source.clone();
        let told = {
            let of = of.clone();
            Signal::derive(move || link.state.with(|state| read(state, &of, &shown)))
        };
        Held::new(link, told, move |value| {
            command(of.clone(), id.clone(), value)
        })
    };
    let late = held(late_ms, |strip, source, ms| Command::Late {
        strip,
        source,
        ms,
    });
    let trim = held(trim_db, |strip, source, db| Command::Trim {
        strip,
        source,
        db,
    });
    Some(view! {
        <div class="card">
            <h3>"Input"</h3>
            {sources.collect_view()}
            <p>"Arrives late by, ms"</p>
            <Stepper label="Arrives late by" held=late range=LATE_MS step=1.0 />
            <p>"Level corrected by, dB"</p>
            <Stepper label="Level corrected by" held=trim range=TRIM_DB step=0.5 />
        </div>
    })
}

/// A level lying down.
#[component]
fn Meter(peak: Signal<[f32; 2]>) -> impl IntoView {
    view! {
        <span class="meter">
            <span style:transform=move || format!("scaleX({:.3})", lit(peak.get()))></span>
        </span>
    }
}

/// Which places between the devices are shown.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shows {
    /// Before the first one, and behind each.
    Both,
    /// Behind each: the one before is what another place ends with.
    Behind,
}

/// The devices at `at` one after the other, with the places between them.
fn view_inserts(
    desk: &Desk,
    at: &Place,
    key: Option<String>,
    shows: Shows,
) -> impl IntoView + use<> {
    let inserts = desk.inserts(at);
    let before = (shows == Shows::Both).then(|| view_tap(desk, at, 0));
    let inserts = inserts.iter().enumerate().map(|(nth, insert)| {
        let id = InsertId {
            at: at.clone(),
            nth,
        };
        let card = match insert {
            InsertView::Plugins { names } => view_chain(id, names).into_any(),
            ours => view_device(desk, id, ours, key.clone()).into_any(),
        };
        view! { {card} {view_tap(desk, at, nth + 1)} }
    });
    view! { {before} {inserts.collect_view()} }
}

/// The level at a place between the devices, and the headphones for it.
fn view_tap(desk: &Desk, at: &Place, behind: usize) -> impl IntoView + use<> {
    let link = expect_context::<Link>();
    let told = told(desk, at, behind);
    let many = desk.all_inserts().count();
    // An engine before 0.9 tells no levels here, and cannot listen here.
    let deaf = move || link.values.with(|values| values.inserts.len() != many);
    let peak = Signal::derive(move || {
        let level = link.values.with(|values| Some(told?.level(values)));
        level.unwrap_or([sx_proto::SILENCE_DB; 2])
    });
    let words = format!("Listen {}", inside(desk.inserts(at), behind));
    let (on, press) = listening(Listen::Inside {
        at: at.clone(),
        behind,
    });
    view! {
        <button
            class="tap"
            class:on=on
            disabled=deaf
            aria-pressed=move || on.get().to_string()
            aria-label=words.clone()
            title=words
            on:click=press
        >
            <Upright peak=peak />
            <Headphones />
        </button>
    }
}

/// The submaster `nth` that a track goes on to.
fn view_onward(desk: &Desk, nth: usize) -> impl IntoView + use<> {
    let group = &desk.submasters[nth];
    let through = group.inserts.iter().map(|insert| match insert {
        InsertView::Plugins { names } => {
            let names: Vec<_> = names.iter().map(|name| short(name)).collect();
            names.join(", ")
        }
        ours => named(ours).to_lowercase(),
    });
    let through: Vec<_> = through.collect();
    view! {
        <Onward
            to=Shown::Of(Fader::Submaster(group.id.clone()))
            name=group.name.clone()
            through=through.join(", ")
        />
    }
}

#[component]
fn Onward(to: Shown, #[prop(into)] name: String, #[prop(into)] through: String) -> impl IntoView {
    let shown = expect_context::<RwSignal<Shown>>();
    let through = if through.is_empty() {
        "It has no devices.".to_owned()
    } else {
        format!("There it goes through {through}.")
    };
    view! {
        <p>{through}</p>
        <button class="b" on:click=move |_| shown.set(to.clone())>
            {format!("GO ON TO {name}")}
        </button>
    }
}

/// A chain of plug-ins: how it is, a switch, and the plug-ins' own windows.
fn view_chain(id: InsertId, names: &[String]) -> impl IntoView + use<> {
    let link = expect_context::<Link>();
    let now = {
        let id = id.clone();
        Memo::new(move |_| {
            link.status
                .with(|status| chain(status.as_ref()?, &id).cloned())
        })
    };
    let state = Memo::new(move |_| now.with(|now| now.as_ref().map(|now| now.state)));
    let usable = move || matches!(state.get(), Some(ChainState::Running | ChainState::Off));
    let windows = names.iter().enumerate().map(|(plugin, name)| {
        let window = |open| Command::Window {
            insert: id.clone(),
            plugin,
            open,
        };
        let (open, close) = (window(true), window(false));
        let name = short(name).to_owned();
        let said = name.clone();
        view! {
            <li>
                <strong>{name}</strong>
                <button
                    class="b"
                    disabled=move || !usable()
                    aria-label=format!("Open the window of {said}")
                    on:click=move |_| link.ask(open.clone())
                >
                    "OPEN AT THE MIXER"
                </button>
                <button
                    class="b"
                    disabled=move || !usable()
                    aria-label=format!("Close the window of {said}")
                    on:click=move |_| link.ask(close.clone())
                >
                    "CLOSE"
                </button>
            </li>
        }
    });
    let windows = windows.collect_view();
    let is_on = move || state.get().is_some_and(|state| state != ChainState::Off);
    let switch = move |_| {
        link.ask(Command::Plugins {
            insert: id.clone(),
            on: state.get_untracked() == Some(ChainState::Off),
        });
    };
    view! {
        <div class="card" class:off=move || state.get() == Some(ChainState::Off) data-testid="chain">
            <h3>
                "Plug-ins"
                <button
                    class="power"
                    class:on=is_on
                    aria-pressed=move || is_on().to_string()
                    aria-label="Plug-ins on"
                    disabled=move || state.get().is_none()
                    on:click=switch
                >
                    "I/O"
                </button>
            </h3>
            <ul>{windows}</ul>
            <small class:failed=move || {
                state.get() == Some(ChainState::Failed)
            }>{move || now.with(|now| now.as_ref().map(say_chain))}</small>
        </div>
    }
}

fn say_chain(chain: &ChainStatus) -> String {
    let state = match chain.state {
        ChainState::Running => "heard",
        ChainState::Off => "taken out",
        ChainState::Starting => "starting",
        ChainState::Failed => "failed",
    };
    let mut said = format!("{state}, {}", ms(chain.latency_ms));
    if chain.missed > 0 {
        said += &format!(", late {} times", chain.missed);
    }
    if chain.restarts > 0 {
        said += &format!(", started again {} times", chain.restarts);
    }
    if let Some(problem) = &chain.problem {
        said += &format!(". Last: {problem}");
    }
    said
}

/// What everybody hears, what is wrong, and the engine's own switches.
#[component]
fn Stream() -> impl IntoView {
    let link = expect_context::<Link>();
    let status = link.status;
    let problems = Memo::new(move |_| {
        status.with(|status| status.as_ref().map(|status| status.problems.clone()))
    });
    let power =
        Memo::new(move |_| status.with(|status| status.as_ref().map(|status| status.power)));
    let engine = Memo::new(move |_| link.server.with(|server| server.engine.clone()));
    let version = move || engine.with(|e| e.as_ref().map_or("-".into(), |e| e.version.clone()));
    let older = move || {
        engine.with(|e| {
            e.as_ref()
                .is_some_and(|e| e.version != env!("CARGO_PKG_VERSION"))
        })
    };
    let up = move || status.with(|s| s.as_ref().map_or("-".into(), |s| for_time(s.uptime_s)));
    let lost =
        move || status.with(|s| s.as_ref().map_or("-".into(), |s| s.lost_frames.to_string()));
    let limiter = move || link.values.with(|values| values.stream.limiter_db);
    let of = move |pick: fn(&sx_proto::StreamValues) -> Option<f32>| {
        number(link.values.with(|values| pick(&values.stream)))
    };
    view! {
        <div class="stream">
            <div class="head">
                <h2>"STREAM"</h2>
                <p>"What everybody hears."</p>
            </div>
            <div class="devices">
                <div class="card">
                    <h3>"Loudness"</h3>
                    <div class="line">"In all, LUFS" <strong>{move || of(|s| s.integrated)}</strong></div>
                    <div class="line">"Last 3 s, LUFS" <strong>{move || of(|s| s.sound.loud.short_term)}</strong></div>
                    <div class="line">"Now, LUFS" <strong>{move || of(|s| s.sound.loud.momentary)}</strong></div>
                    <div class="line">"True peak, dBTP" <strong>{move || of(|s| s.true_peak)}</strong></div>
                    <button class="b" on:click=move |_| link.ask(Command::MeasureAgain)>"MEASURE AGAIN"</button>
                </div>
                <div class="card">
                    <h3>"Safety limiter"</h3>
                    <p>"It catches what would be too loud, and does nothing in normal use."</p>
                    <Lowers db=Signal::derive(limiter) />
                    <Listening to=Listen::Stream of="what it lets out" />
                </div>
                <div class="card wide">
                    <h3>"What is wrong"</h3>
                    <ul class="problems" data-testid="problems">
                        {move || match problems.get() {
                            None => view! { <li>"The engine does not answer."</li> }.into_any(),
                            Some(problems) if problems.is_empty() => {
                                view! { <li>"Nothing."</li> }.into_any()
                            }
                            Some(problems) => {
                                problems
                                    .into_iter()
                                    .map(|problem| view! { <li>{problem}</li> })
                                    .collect_view()
                                    .into_any()
                            }
                        }}
                    </ul>
                </div>
                <div class="card">
                    <h3>"The engine"</h3>
                    <div class="line">"Version" <strong>{version}</strong></div>
                    <div class="line">"Runs for" <strong>{up}</strong></div>
                    <div class="line">"Lost frames" <strong>{lost}</strong></div>
                    <Show when=older>
                        <Careful
                            label="CHANGE TO THE NEW VERSION"
                            sure="NO SOUND FOR A MOMENT: SURE?"
                            press=move || link.ask(Command::End)
                        />
                    </Show>
                    {move || {
                        power
                            .get()
                            .map(|on| {
                                if on {
                                    view! {
                                        <Careful
                                            label="SWITCH OFF"
                                            sure="THE STREAM GOES SILENT: SURE?"
                                            press=move || link.ask(Command::Power { on: false })
                                        />
                                    }
                                        .into_any()
                                } else {
                                    let press = move |_| link.ask(Command::Power { on: true });
                                    view! { <button class="b main" on:click=press>"SWITCH ON"</button> }
                                        .into_any()
                                }
                            })
                    }}
                    <button class="b" on:click=move |_| link.leave()>"LOG OUT"</button>
                </div>
            </div>
        </div>
    }
}

/// How much a device lowers the sound.
#[component]
pub fn Lowers(db: Signal<f32>) -> impl IntoView {
    let wide = move || format!("scaleX({:.3})", (-db.get() / 24.0).clamp(0.0, 1.0));
    view! {
        <div class="line lowers">
            "Lowers" <span class="meter"><span style:transform=wide></span></span>
            <strong>{move || format!("{:.1} dB", -db.get() + 0.0)}</strong>
        </div>
    }
}
