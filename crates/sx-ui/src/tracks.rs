//! The tracks beside each other, as on Ableton Live's screen: each with its
//! fader, its level and its devices as marks, the submasters behind what goes
//! into them, and the stream at the end.

use leptos::prelude::*;
use sx_proto::{
    Command, Desk, FADER_MAX_DB, FADER_MIN_DB, Fader, Listen, Place, SILENCE_DB, SoundValues,
    StripView, SubmasterView,
};

use crate::app::Shown;
use crate::control::{Held, Listening};
use crate::link::Link;
use crate::logic::{Doing, FADER_BOTTOM, arrives, chosen, devices, fader_db, gain, lit, number};

#[component]
pub fn Tracks() -> impl IntoView {
    let link = expect_context::<Link>();
    // Everything is made anew only when the mixer has another shape.
    move || {
        link.desk.with(|desk| {
            let groups = desk.submasters.iter().enumerate();
            let groups = groups.map(|(nth, group)| view_group(desk, nth, group));
            view! {
                <section class="tracks" aria-label="Tracks">
                    {groups.collect_view()}
                    <div class="set stream">
                        <Stream />
                    </div>
                </section>
            }
        })
    }
}

fn view_group(desk: &Desk, nth: usize, group: &SubmasterView) -> impl IntoView + use<> {
    let strips = desk.strips.iter().enumerate();
    let strips = strips.filter(|(_, strip)| strip.submaster == group.id);
    let strips = strips.map(|(place, strip)| view_strip(place, strip));
    view! {
        <div class=format!("set c{}", nth % 6)>
            {strips.collect_view()}
            {view_submaster(nth, group)}
        </div>
    }
}

fn view_strip(place: usize, strip: &StripView) -> impl IntoView + use<> {
    let link = expect_context::<Link>();
    let of = StoredValue::new(strip.clone());
    let nth = Memo::new(move |_| {
        link.state
            .with(|state| of.with_value(|strip| chosen(state, strip)))
    });
    let silent = Memo::new(move |_| {
        let there = link.status.with(|status| {
            of.with_value(|strip| arrives(status.as_ref()?, strip.sources.get(nth.get())?))
        });
        there == Some(false)
    });
    let places = Signal::derive(move || {
        of.with_value(|strip| {
            let source = strip.sources.get(nth.get()).map(|source| Place::Source {
                strip: strip.id.clone(),
                source: source.id.clone(),
            });
            let own = Place::Strip(strip.id.clone());
            source.into_iter().chain([own]).collect::<Vec<_>>()
        })
    });
    let sound = Signal::derive(move || {
        let strip = link.values.with(|v| v.strips.get(place).map(|s| s.sound));
        strip.unwrap_or_default()
    });
    view! {
        <Track
            of=Fader::Strip(strip.id.clone())
            name=strip.name.clone()
            places=places
            sound=sound
            silent=silent
        />
    }
}

fn view_submaster(nth: usize, group: &SubmasterView) -> impl IntoView + use<> {
    let link = expect_context::<Link>();
    let place = Place::Submaster(group.id.clone());
    let sound = Signal::derive(move || {
        let group = link.values.with(|v| v.submasters.get(nth).copied());
        group.unwrap_or_default()
    });
    view! {
        <Track
            of=Fader::Submaster(group.id.clone())
            name=group.name.clone()
            places=Signal::stored(vec![place])
            sound=sound
            silent=Signal::stored(false)
        />
    }
}

/// Whether a track is the one whose devices are shown, and what picks it.
fn picked(this: Shown) -> (Memo<bool>, impl Fn() + Copy) {
    let shown = expect_context::<RwSignal<Shown>>();
    let this = StoredValue::new(this);
    let is = Memo::new(move |_| shown.with(|shown| this.with_value(|this| shown == this)));
    (is, move || shown.set(this.get_value()))
}

/// A strip or a submaster.
#[component]
fn Track(
    of: Fader,
    #[prop(into)] name: String,
    /// Where its devices sit, in the order of the sound.
    places: Signal<Vec<Place>>,
    sound: Signal<SoundValues>,
    #[prop(into)] silent: Signal<bool>,
) -> impl IntoView {
    let link = expect_context::<Link>();
    let (is, pick) = picked(Shown::Of(of.clone()));
    let is_sum = matches!(of, Fader::Submaster(_));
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
    let muted = Memo::new(move |_| set.get().is_some_and(|(_, muted)| muted));
    let moved = of.clone();
    let fader = Held::new(link, db, move |db| Command::Fader {
        of: moved.clone(),
        db,
    });
    let marks = Memo::new(move |_| {
        link.desk.with(|desk| {
            link.state.with(|state| {
                link.status.with(|status| {
                    let places = places.get();
                    let all = places
                        .iter()
                        .flat_map(|at| devices(desk, state, status.as_ref(), at));
                    all.collect::<Vec<_>>()
                })
            })
        })
    });
    let marks = move || {
        let marks = marks.get().into_iter().map(|(name, doing)| {
            let (class, how) = match doing {
                Doing::Works => ("", ""),
                Doing::Out => ("out", ": off"),
                Doing::Fails => ("fails", ": does not run"),
            };
            view! { <i class=class title=format!("{name}{how}")></i> }
        });
        marks.collect_view()
    };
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
    let slid = move |text: String| {
        if let Ok(place) = text.parse() {
            fader.set(fader_db(place));
        }
    };
    let words = move || gain(fader.shown());
    view! {
        <div class="track" class:sum=is_sum class:picked=is class:muted=muted class:silent=silent on:click=move |_| pick()>
            <button class="nm" aria-pressed=move || is.get().to_string()>{name.clone()}</button>
            <span class="marks">{marks}</span>
            <span class="fader">
                <Upright peak=Signal::derive(move || peak(sound.get())) />
                <input
                    type="range"
                    aria-label=format!("Fader of {name}")
                    min=FADER_BOTTOM
                    max=FADER_MAX_DB
                    step=0.1
                    prop:value=move || fader.shown().max(FADER_BOTTOM).to_string()
                    aria-valuetext=words
                    on:input:target=move |event| slid(event.target().value())
                />
            </span>
            <span class="db">{words}</span>
            <span class="lu" title="The last three seconds, in LUFS">
                {move || number(sound.get().loud.short_term)}
            </span>
            <span class="pair" on:click=|event| event.stop_propagation()>
                <button
                    class="b mute"
                    class:on=muted
                    aria-pressed=move || muted.get().to_string()
                    aria-label=format!("Mute {name}")
                    on:click=mute
                >
                    "M"
                </button>
                <Listening to=to of=name.clone() />
            </span>
        </div>
    }
}

/// What goes out: no fader, because its level is what the submasters make.
#[component]
fn Stream() -> impl IntoView {
    let link = expect_context::<Link>();
    let (is, pick) = picked(Shown::Stream);
    let sound = Signal::derive(move || link.values.with(|values| values.stream.sound));
    view! {
        <div class="track sum" class:picked=is on:click=move |_| pick()>
            <button class="nm" aria-pressed=move || is.get().to_string()>"STREAM"</button>
            <span class="marks"><i title="Safety limiter"></i></span>
            <span class="fader">
                <Upright peak=Signal::derive(move || peak(sound.get())) />
            </span>
            <span class="db"></span>
            <span class="lu" title="The last three seconds, in LUFS">
                {move || number(sound.get().loud.short_term)}
            </span>
            <span class="pair" on:click=|event| event.stop_propagation()>
                <Listening to=Listen::Stream of="the stream" />
            </span>
        </div>
    }
}

fn peak(sound: SoundValues) -> [f32; 2] {
    // While nothing sounds there are zeros, which would be full scale.
    if sound == SoundValues::default() {
        [SILENCE_DB; 2]
    } else {
        sound.peak
    }
}

/// A level, upright.
#[component]
pub fn Upright(peak: Signal<[f32; 2]>) -> impl IntoView {
    let dark = move || format!("inset({:.1}% 0 0 0)", 100.0 - 100.0 * lit(peak.get()));
    view! {
        <span class="upright">
            <span style:clip-path=dark></span>
        </span>
    }
}
