//! The panel at the side: a strip, a submaster, or the engine itself, with
//! everything that can be set on it.

use leptos::html::Aside;
use leptos::prelude::*;
use sx_proto::{
    ChainState, ChainStatus, Command, Desk, FADER_MAX_DB, FADER_MIN_DB, Fader, InsertId,
    InsertView, LATE_MS, Listen, Place, SourceView, StripView, SubmasterView, TRIM_DB,
};

use crate::app::Shown;
use crate::control::{Careful, Held, Slider, Stepper};
use crate::link::Link;
use crate::list::Meter;
use crate::logic::{
    FADER_BOTTOM, arrives, chain, chosen, fader_db, for_time, gain, late_ms, ms, named, number,
    pan, short, trim_db, way,
};

#[component]
pub fn Side() -> impl IntoView {
    let link = expect_context::<Link>();
    let shown = expect_context::<RwSignal<Shown>>();
    let panel = NodeRef::<Aside>::new();
    // On a small screen the panel is below the list: whoever picks something
    // there is taken to it.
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
        <aside class="side" node_ref=panel>
            {move || {
                link.desk
                    .with(|desk| match shown.get() {
                        Shown::Engine => view! { <Engine /> }.into_any(),
                        Shown::Of(Fader::Strip(id)) => view_strip(desk, &id),
                        Shown::Of(Fader::Submaster(id)) => view_submaster(desk, &id),
                    })
            }}
        </aside>
    }
}

/// What is wrong, and the engine's own switches.
#[component]
fn Engine() -> impl IntoView {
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
    let limiter = move || {
        let db = link.values.with(|values| values.stream.limiter_db);
        format!("{db:.1} dB")
    };
    let peak = Signal::derive(move || {
        link.values
            .with(|values| sounding(values.stream.sound.peak, status.with(Option::is_some)))
    });
    view! {
        <h2>"STREAM"</h2>
        <Meter peak=peak />
        <div class="pair">
            <button class="b" on:click=move |_| link.ask(Command::MeasureAgain)>"MEASURE AGAIN"</button>
            <Listening to=Listen::Stream />
        </div>
        <h3>"What is wrong"</h3>
        <ul class="problems" data-testid="problems">
            {move || match problems.get() {
                None => view! { <li>"The engine does not answer."</li> }.into_any(),
                Some(problems) if problems.is_empty() => view! { <li>"Nothing."</li> }.into_any(),
                Some(problems) => {
                    problems.into_iter().map(|problem| view! { <li>{problem}</li> }).collect_view().into_any()
                }
            }}
        </ul>
        <h3>"The engine"</h3>
        <div class="line">"Version" <strong>{version}</strong></div>
        <div class="line">"Runs for" <strong>{up}</strong></div>
        <div class="line">"Lost frames" <strong>{lost}</strong></div>
        <div class="line">"Safety limiter takes" <strong>{limiter}</strong></div>
        <Show when=older>
            <Careful
                label="CHANGE TO THE NEW VERSION"
                sure="NO SOUND FOR A MOMENT: SURE?"
                press=move || link.ask(Command::End)
            />
        </Show>
        {move || power.get().map(|on| {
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
                view! { <button class="b main" on:click=press>"SWITCH ON"</button> }.into_any()
            }
        })}
        <button class="b" on:click=move |_| link.leave()>"LOG OUT"</button>
    }
}

/// Before anything was heard there are zeros, which would be full scale.
fn sounding(peak: [f32; 2], there: bool) -> [f32; 2] {
    if there {
        peak
    } else {
        [sx_proto::SILENCE_DB; 2]
    }
}

fn view_strip(desk: &Desk, id: &str) -> AnyView {
    let link = expect_context::<Link>();
    let Some(place) = desk.strips.iter().position(|strip| strip.id == id) else {
        return ().into_any();
    };
    let strip = desk.strips[place].clone();
    let goes_to = desk.submasters.iter().find(|s| s.id == strip.submaster);
    let goes_to = goes_to.map(|s| s.name.clone());
    let name = strip.name.clone();
    let at = Place::Strip(strip.id.clone());
    let inserts = view_inserts(&at, &strip.inserts);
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
    let more = strip.with_value(|strip| strip.sources.len() > 1);
    view! {
        <h2>{name}</h2>
        <FaderOf of=Fader::Strip(id.to_owned()) />
        <Slider
            label="Pan"
            held=panned
            range=(-1.0, 1.0)
            step=0.02
            words=pan
            to_slider=|pan| pan
            from_slider=|slider| slider
        />
        <Show when=move || more>
            <h3>"Heard from"</h3>
            <ul>{move || strip.with_value(|strip| view_choice(place, strip, nth))}</ul>
        </Show>
        {move || strip.with_value(|strip| view_source(place, strip, nth.get()))}
        {inserts}
        <div class="line">"Goes to" <strong>{goes_to}</strong></div>
    }
    .into_any()
}

/// The strip's sources, to choose one of them.
fn view_choice(place: usize, strip: &StripView, chosen: Memo<usize>) -> impl IntoView + use<> {
    let link = expect_context::<Link>();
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
            <li>
                <button
                    class="b source"
                    class:on=move || chosen.get() == nth
                    aria-pressed=move || (chosen.get() == nth).to_string()
                    on:click=move |_| link.ask(choose.clone())
                >
                    <span>{name} {move || silent.get().then_some(": no sound comes")}</span>
                    <Meter peak=peak />
                </button>
            </li>
        }
    });
    sources.collect_view()
}

/// Everything about the source that is heard.
fn view_source(place: usize, strip: &StripView, nth: usize) -> impl IntoView + use<> {
    let link = expect_context::<Link>();
    let source = strip.sources.get(nth)?.clone();
    let at = Place::Source {
        strip: strip.id.clone(),
        source: source.id.clone(),
    };
    let inserts = view_inserts(&at, &source.inserts);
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
    let way = Memo::new(move |_| {
        link.desk.with(|desk| {
            link.state.with(|state| {
                link.status
                    .with(|status| way(desk, state, status.as_ref()?, place, nth))
            })
        })
    });
    let part = move |pick: fn(&crate::logic::Way) -> f64| {
        way.with(|way| way.as_ref().map_or("-".into(), |way| ms(pick(way))))
    };
    Some(view! {
        <h3>"Arrives late by, ms"</h3>
        <Stepper label="Arrives late by" held=late range=LATE_MS step=1.0 />
        <div class="line">"The network takes" <strong>{move || part(|way| way.net)}</strong></div>
        <div class="line">"Plug-ins take" <strong>{move || part(|way| way.plugins)}</strong></div>
        <div class="line">
            "smixer adds" <strong data-testid="wait">{move || part(|way| way.wait)}</strong>
        </div>
        <h3>"Level corrected by, dB"</h3>
        <Stepper label="Level corrected by" held=trim range=TRIM_DB step=0.5 />
        {inserts}
    })
}

fn view_submaster(desk: &Desk, id: &str) -> AnyView {
    let link = expect_context::<Link>();
    let Some(nth) = desk.submasters.iter().position(|group| group.id == id) else {
        return ().into_any();
    };
    let SubmasterView {
        name, key, inserts, ..
    } = desk.submasters[nth].clone();
    let key = key.map(|key| {
        let name = desk.submasters.iter().find(|group| group.id == key);
        name.map_or(key.clone(), |group| group.name.clone())
    });
    let loud = move |pick: fn(&sx_proto::Loud) -> Option<f32>| {
        let loud = link
            .values
            .with(|values| values.submasters.get(nth).map(|group| group.loud));
        number(loud.as_ref().and_then(pick))
    };
    view! {
        <h2>{name}</h2>
        <FaderOf of=Fader::Submaster(id.to_owned()) />
        {view_inserts(&Place::Submaster(id.to_owned()), &inserts)}
        {key.map(|key| view! { <div class="line">"Steered by" <strong>{key}</strong></div> })}
        <div class="line">"Now, LUFS" <strong>{move || loud(|l| l.momentary)}</strong></div>
        <div class="line">"Last 3 s, LUFS" <strong>{move || loud(|l| l.short_term)}</strong></div>
    }
    .into_any()
}

/// The fader, the mute and the headphones of a strip or a submaster.
#[component]
fn FaderOf(of: Fader) -> impl IntoView {
    let link = expect_context::<Link>();
    let set = {
        let of = of.clone();
        Memo::new(move |_| {
            link.state.with(|state| match &of {
                Fader::Strip(id) => state.strips.get(id).map(|s| (s.fader_db, s.muted)),
                Fader::Submaster(id) => state.submasters.get(id).map(|s| (s.fader_db, s.muted)),
            })
        })
    };
    let db = Signal::derive(move || set.get().map_or(FADER_MIN_DB, |(db, _)| db));
    let muted = Signal::derive(move || set.get().is_some_and(|(_, muted)| muted));
    let moved = of.clone();
    let held = Held::new(link, db, move |db| Command::Fader {
        of: moved.clone(),
        db,
    });
    let to = match &of {
        Fader::Strip(id) => Listen::Strip(id.clone()),
        Fader::Submaster(id) => Listen::Submaster(id.clone()),
    };
    let mute = move |_| {
        link.ask(Command::Mute {
            of: of.clone(),
            muted: !muted.get_untracked(),
        });
    };
    view! {
        <Slider
            label="Fader"
            held=held
            range=(FADER_BOTTOM, FADER_MAX_DB)
            step=0.1
            words=gain
            to_slider=|db| db.max(FADER_BOTTOM)
            from_slider=fader_db
        />
        <div class="pair">
            <button
                class="b mute"
                class:on=muted
                aria-pressed=move || muted.get().to_string()
                on:click=mute
            >
                "MUTE"
            </button>
            <Listening to=to />
        </div>
    }
}

/// Puts something on the headphones; pressed again, the stream is there.
#[component]
fn Listening(to: Listen) -> impl IntoView {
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
    view! {
        <button class="b" class:on=on aria-pressed=move || on.get().to_string() on:click=press>
            "HEADPHONES"
        </button>
    }
}

fn view_inserts(at: &Place, inserts: &[InsertView]) -> impl IntoView + use<> {
    let inserts = inserts.iter().enumerate().map(|(nth, insert)| {
        let id = InsertId {
            at: at.clone(),
            nth,
        };
        match insert {
            InsertView::Plugins { names } => view_chain(id, names).into_any(),
            built_in => {
                let name = named(built_in).concat();
                view! { <div class="chain"><b>{name}</b><small>"built in"</small></div> }.into_any()
            }
        }
    });
    inserts.collect_view()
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
            <li class="pair">
                <button
                    class="b"
                    disabled=move || !usable()
                    aria-label=format!("Open the window of {said}")
                    on:click=move |_| link.ask(open.clone())
                >
                    {name}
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
    let switch = move |_| {
        link.ask(Command::Plugins {
            insert: id.clone(),
            on: state.get_untracked() == Some(ChainState::Off),
        });
    };
    view! {
        <div class="chain" data-testid="chain">
            <div class="line">
                <b>"Plug-ins"</b>
                <button
                    class="b"
                    class:on=move || state.get().is_some_and(|state| state != ChainState::Off)
                    aria-pressed=move || (state.get() != Some(ChainState::Off)).to_string()
                    disabled=move || state.get().is_none()
                    on:click=switch
                >
                    {move || if state.get() == Some(ChainState::Off) { "OUT" } else { "IN" }}
                </button>
            </div>
            <small class:failed=move || {
                state.get() == Some(ChainState::Failed)
            }>{move || now.with(|now| now.as_ref().map(say_chain))}</small>
            <ul>{windows}</ul>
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
