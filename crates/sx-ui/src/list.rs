//! Every source on one second: when it arrives, what it waits, and what its
//! plug-ins need.

use leptos::prelude::*;
use sx_proto::{
    ChainState, Desk, Fader, InsertId, InsertView, Place, SoundValues, StripView, SubmasterView,
};

use crate::app::Shown;
use crate::link::Link;
use crate::logic::{Way, arrives, chain, chosen, lit, named, number, way};

#[component]
pub fn List() -> impl IntoView {
    let link = expect_context::<Link>();
    // Everything is made anew only when the mixer has another shape.
    move || {
        link.desk.with(|desk| {
            let ticks = (0..=4).map(|nth| {
                let at = desk.total_ms * f64::from(nth) / 4.0;
                let unit = if nth == 4 { " ms" } else { "" };
                view! { <span>{format!("{at:.0}{unit}")}</span> }
            });
            let groups = desk.submasters.iter().enumerate();
            let groups = groups.map(|(nth, group)| view_group(desk, nth, group));
            view! {
                <section class="list" aria-label="Sources">
                    <div class="scale">
                        <div>"Strip"</div>
                        <div>"Source"</div>
                        <div class="ticks">{ticks.collect_view()}</div>
                        <div>"Processing"</div>
                        <div class="lu">"LUFS"</div>
                    </div>
                    {groups.collect_view()}
                </section>
            }
        })
    }
}

/// A place in the list that can be shown at the side.
fn picked(of: Fader) -> (Signal<bool>, impl Fn(leptos::ev::MouseEvent)) {
    let shown = expect_context::<RwSignal<Shown>>();
    let of = Shown::Of(of);
    let this = of.clone();
    let pressed = Memo::new(move |_| shown.with(|shown| *shown == this));
    (pressed.into(), move |_| shown.set(of.clone()))
}

fn view_group(desk: &Desk, nth: usize, group: &SubmasterView) -> impl IntoView + use<> {
    let link = expect_context::<Link>();
    let (pressed, press) = picked(Fader::Submaster(group.id.clone()));
    let inserts: Vec<_> = group.inserts.iter().flat_map(named).collect();
    let inserts = if inserts.is_empty() {
        "no processing".to_owned()
    } else {
        inserts.join(" > ")
    };
    let id = group.id.clone();
    let muted = Memo::new(move |_| {
        link.state
            .with(|state| state.submasters.get(&id).is_some_and(|group| group.muted))
    });
    let loud = Memo::new(move |_| {
        link.values.with(|v| {
            number(
                v.submasters
                    .get(nth)
                    .and_then(|group| group.loud.short_term),
            )
        })
    });
    let strips = desk.strips.iter().enumerate();
    let rows = strips
        .filter(|(_, strip)| strip.submaster == group.id)
        .map(|(place, strip)| view_row(place, strip));
    view! {
        <div class=format!("c{}", nth % 6)>
            <button class="group" class:muted=muted aria-pressed=move || pressed.get().to_string() on:click=press>
                <b class="nm">{group.name.clone()}</b>
                <span>{inserts}</span>
                <i>{loud}" LUFS"</i>
            </button>
            {rows.collect_view()}
        </div>
    }
}

fn view_row(place: usize, strip: &StripView) -> impl IntoView + use<> {
    let link = expect_context::<Link>();
    let (pressed, press) = picked(Fader::Strip(strip.id.clone()));
    let name = strip.name.clone();
    let strip = StoredValue::new(strip.clone());
    let muted = Memo::new(move |_| {
        link.state.with(|state| {
            strip.with_value(|strip| state.strips.get(&strip.id).is_some_and(|set| set.muted))
        })
    });
    let nth = Memo::new(move |_| {
        link.state
            .with(|state| strip.with_value(|s| chosen(state, s)))
    });
    let source = move || {
        strip.with_value(|strip| {
            strip
                .sources
                .get(nth.get())
                .map(|source| source.name.clone())
        })
    };
    let silent = Memo::new(move |_| {
        let there = link.status.with(|status| {
            strip.with_value(|strip| arrives(status.as_ref()?, strip.sources.get(nth.get())?))
        });
        there == Some(false)
    });
    let of = Memo::new(move |_| {
        link.desk.with(|desk| {
            link.state.with(|state| {
                link.status
                    .with(|status| way(desk, state, status.as_ref()?, place, nth.get()))
            })
        })
    });
    let sound = move || {
        link.values.with(|v| {
            v.strips
                .get(place)
                .map(|strip| strip.sound)
                .unwrap_or_default()
        })
    };
    view! {
        <button
            class="row"
            class:muted=muted
            aria-pressed=move || pressed.get().to_string()
            on:click=press
        >
            <span class="nm">{name}</span>
            <span class="src" class:silent=silent>
                {source}
                {move || silent.get().then_some(": no sound comes")}
            </span>
            {move || view_way(of.get())}
            <span class="fx">{move || strip.with_value(|strip| view_inserts(link, strip, nth.get()))}</span>
            <span class="lu">
                {move || number(sound().loud.short_term)}
                <Meter peak=Signal::derive(move || peak(sound())) />
            </span>
        </button>
    }
}

fn peak(sound: SoundValues) -> [f32; 2] {
    // Before the first values come there are zeros, which would be full scale.
    if sound == SoundValues::default() {
        [sx_proto::SILENCE_DB; 2]
    } else {
        sound.peak
    }
}

#[component]
pub fn Meter(peak: Signal<[f32; 2]>) -> impl IntoView {
    view! {
        <span class="meter">
            <span style:transform=move || format!("scaleX({:.3})", lit(peak.get()))></span>
        </span>
    }
}

/// The band: late, on the network, waiting, in the plug-ins.
fn view_way(way: Option<Way>) -> impl IntoView {
    let Some(way) = way else {
        return view! { <span class="time"></span> }.into_any();
    };
    let part = |class: &'static str, ms: f64, words: &'static str| {
        // Too narrow for a number, or not there at all.
        (ms > 0.0).then(|| {
            let wide = way.percent(ms) >= 9.0;
            let title = format!("{words} {ms:.1} ms");
            view! {
                <span class=class title=title style:width=format!("{:.3}%", way.percent(ms))>
                    {wide.then(|| format!("{ms:.0}"))}
                </span>
            }
        })
    };
    let wait = if way.is_too_late() {
        format!("{:.1} ms too late", -way.wait)
    } else {
        format!("waits {:.1}", way.wait)
    };
    view! {
        <span class="time" class:tooLate=way.is_too_late()>
            {part("late", way.late, "arrives late by")}
            {part("net", way.net, "the network takes")}
            <span class="wait">{wait}</span>
            {part("proc", way.plugins, "the plug-ins take")}
        </span>
    }
    .into_any()
}

/// What shapes the source `nth` of a strip, one after the other.
fn view_inserts(link: Link, strip: &StripView, nth: usize) -> impl IntoView + use<> {
    let source = strip.sources.get(nth).map(|source| {
        let at = Place::Source {
            strip: strip.id.clone(),
            source: source.id.clone(),
        };
        (at, &source.inserts)
    });
    let all = source
        .into_iter()
        .chain([(Place::Strip(strip.id.clone()), &strip.inserts)]);
    let all = all.flat_map(|(at, inserts)| {
        inserts.iter().enumerate().map(move |(nth, insert)| {
            let id = InsertId {
                at: at.clone(),
                nth,
            };
            view_insert(link, id, insert)
        })
    });
    all.collect_view()
}

fn view_insert(link: Link, id: InsertId, insert: &InsertView) -> impl IntoView + use<> {
    let state = Memo::new(move |_| {
        link.status
            .with(|status| chain(status.as_ref()?, &id).map(|chain| chain.state))
    });
    let names = named(insert).into_iter().map(move |name| {
        view! {
            <span
                class:failed=move || state.get() == Some(ChainState::Failed)
                class:out=move || state.get() == Some(ChainState::Off)
            >
                {name}
            </span>
        }
    });
    names.collect_view()
}
