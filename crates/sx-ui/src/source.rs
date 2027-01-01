//! A sound on its own: every step of its way as a key, with the headphones
//! between them, and below it what the chosen step does, how it is set and why
//! it is there.

use leptos::prelude::*;
use sx_proto::{
    ChainState, Command, Desk, FINDS_LAG, Fader as Of, InsertId, InsertView, LATE_MS, Listen,
    POINT_LUFS, Place as At, SourceId, SourceView, StripView, SubmasterView, TRIM_DB,
};
use wstack_look::page::{Asked, Fader, Stepper};
use wstack_look::{Scale, Setting, Unit};

use crate::app::{Place, Step, View, stream_loud};
use crate::card::Device;
use crate::compare::{can_tune, tuning};
use crate::control::{Headphones, Upright, asked, listening};
use crate::gauge::{Mend, Spring, auto_of, group_input, is_fine, kept, strip_input, trim_of};
use crate::link::Link;
use crate::logic::input::{
    ABOVE, BELOW, FINE, Input, as_point, down, is_silent, lines, now, number, signed,
};
use crate::logic::lag::{self, Compared, Other};
use crate::logic::{Way, arrives, brief, chain, device, inside, short, takes_ms, way, words};
use crate::map::{level, lowers};
use crate::window::Opened;

/// The gain of a source. No source that is used has less than its fader's
/// lowest; less than that can be set with the keys.
const GAIN: Setting =
    Setting::new(Scale::even(-20.0, TRIM_DB.1), Unit::Db).within(TRIM_DB.0, TRIM_DB.1);

/// The point of an input.
const POINT: Setting = Setting::new(Scale::even(POINT_LUFS.0, POINT_LUFS.1), Unit::Lufs);

/// How late a source arrives.
const LATE: Setting = Setting::new(Scale::even(LATE_MS.0, LATE_MS.1), Unit::Ms).decimals(1);

/// The strip that is shown, with its place and its group.
#[derive(Clone)]
struct One {
    nth: usize,
    strip: StripView,
    group: SubmasterView,
    group_nth: usize,
}

#[component]
pub fn Source(id: String) -> impl IntoView {
    let link = expect_context::<Link>();
    // Everything is made anew only when the mixer has another shape, or another
    // source is chosen.
    move || {
        link.desk.with(|desk| {
            let nth = desk.strips.iter().position(|strip| strip.id == id)?;
            let strip = desk.strips[nth].clone();
            let mut groups = desk.submasters.iter();
            let group_nth = groups.position(|group| group.id == strip.submaster)?;
            let one = One {
                nth,
                strip,
                group: desk.submasters[group_nth].clone(),
                group_nth,
            };
            Some(view_one(desk, &one))
        })
    }
}

fn view_one(desk: &Desk, one: &One) -> impl IntoView + use<> {
    let link = expect_context::<Link>();
    let place = expect_context::<Place>();
    let input = strip_input(link, one.nth, &one.strip);
    let shown = StoredValue::new((desk.clone(), one.clone()));
    let source = {
        let strip = one.strip.clone();
        Memo::new(move |_| link.state.with(|state| state.chosen(&strip)))
    };
    let way = {
        let nth = one.nth;
        Memo::new(move |_| {
            link.desk.with(|desk| {
                link.state.with(|state| {
                    link.status
                        .with(|status| way(desk, state, status.as_ref()?, nth, source.get()))
                })
            })
        })
    };
    // The devices of a source that is not heard any more are not on its way.
    Effect::new(move |_| {
        let now = shown.with_value(|(_, one)| places(one, source.get()));
        let Step::Device(id) = place.step.get_untracked() else {
            return;
        };
        if !now.contains(&Some(id.at)) {
            place.step.set(Step::Input);
        }
    });
    let steps =
        move || shown.with_value(|(desk, one)| view_steps(desk, one, source.get(), input, way));
    let middle = move || {
        let step = place.step.get();
        shown.with_value(|(desk, one)| match step {
            Step::Input => view_input(one, input).into_any(),
            Step::Sync => view_sync(desk, one, source.get(), way).into_any(),
            Step::Device(id) => view_insert(desk, one, id).into_any(),
        })
    };
    let why = move || {
        let step = place.step.get();
        shown.with_value(|(desk, one)| view_why(desk, one, &step))
    };
    let left = move || shown.with_value(|(desk, one)| view_gain(desk, one, source.get()));
    view! {
        <section class=format!("one c{}", one.group_nth % 6) aria-label=one.strip.name.clone()>
            <nav class="steps" aria-label="The way of the sound">{steps}</nav>
            <div class="pan gain">{left}</div>
            <div class="pan middle">{middle}</div>
            <div class="pan why">
                <h3>"Čo to robí a prečo"</h3>
                {why}
            </div>
        </section>
    }
}

/// The places with devices on the way of the strip's source `nth`.
fn places(one: &One, nth: usize) -> [Option<At>; 3] {
    let source = one.strip.sources.get(nth).map(|source| At::Source {
        strip: one.strip.id.clone(),
        source: source.id.clone(),
    });
    let own = At::Strip(one.strip.id.clone());
    [source, Some(own), Some(At::Submaster(one.group.id.clone()))]
}

/// The way from the input to the stream as keys.
fn view_steps(
    desk: &Desk,
    one: &One,
    nth: usize,
    input: Signal<Input>,
    way: Memo<Option<Way>>,
) -> impl IntoView + use<> {
    let link = expect_context::<Link>();
    let place = expect_context::<Place>();
    let mut before = false;
    let devices = places(one, nth).into_iter().flatten().map(|at| {
        let inserts = desk.inserts(&at);
        // What comes out of one place goes into the next one; only a group's
        // input is another sound, because all of its sources are in it.
        let is_group = matches!(at, At::Submaster(_));
        let first = (!before || (is_group && !inserts.is_empty())).then(|| view_tap(desk, &at, 0));
        before = true;
        let steps = inserts.iter().enumerate().map(|(nth, insert)| {
            let id = InsertId {
                at: at.clone(),
                nth,
            };
            let name = if is_group {
                format!("{}: {}", one.group.name, brief(insert))
            } else {
                brief(insert)
            };
            view! {
                {view_device_step(desk, id, insert, name, is_group)}
                {view_tap(desk, &at, nth + 1)}
            }
        });
        view! { {first} {steps.collect_view()} }.into_any()
    });
    let devices: Vec<_> = devices.collect();
    let waits = move || match way.get() {
        None => "-".into(),
        Some(way) if way.is_too_late() => format!("{:.0} ms late", -way.before),
        Some(way) => format!("waits {:.0} ms", way.before),
    };
    let late = Memo::new(move |_| way.get().is_some_and(|way| way.is_too_late()));
    view! {
        <Key step=Step::Input name="INPUT">
            <small class:fine=move || input.with(is_fine)>{move || input.with(now)} " LUFS"</small>
        </Key>
        <Key step=Step::Sync name="SYNC">
            <small class:bad=late data-testid="wait">{waits}</small>
        </Key>
        {devices}
        <button class="st shared" on:click=move |_| place.view.set(View::Map)>
            "STREAM"
            <small>{move || stream_loud(link).map_or("\u{2212}\u{221e}".into(), number)} " LUFS"</small>
        </button>
    }
}

/// A step of the way.
#[component]
fn Key(
    step: Step,
    #[prop(into)] name: String,
    #[prop(optional)] group: bool,
    children: Children,
) -> impl IntoView {
    let place = expect_context::<Place>();
    let this = step.clone();
    let on = Memo::new(move |_| place.step.with(|step| *step == this));
    view! {
        <button
            class="st"
            class:on=on
            class:shared=group
            aria-pressed=move || on.get().to_string()
            on:click=move |_| place.step.set(step.clone())
        >
            {name}
            {children()}
        </button>
    }
}

fn view_device_step(
    desk: &Desk,
    id: InsertId,
    insert: &InsertView,
    name: String,
    group: bool,
) -> impl IntoView + use<> {
    let link = expect_context::<Link>();
    let nth = desk.all_inserts().position(|(other, _)| other == id);
    let step = Step::Device(id.clone());
    let how = if let InsertView::Plugins { .. } = insert {
        let now = Memo::new(move |_| {
            link.status
                .with(|status| chain(status.as_ref()?, &id).map(|c| (c.state, c.latency_ms)))
        });
        let words = move || match now.get() {
            Some((ChainState::Running, ms)) => format!("{ms:.0} ms"),
            Some((ChainState::Off, _)) => "off".into(),
            Some((ChainState::Starting, _)) => "starting".into(),
            Some((ChainState::Failed, _)) => "failed".into(),
            None => "-".into(),
        };
        let bad = move || {
            matches!(
                now.get(),
                Some((ChainState::Starting | ChainState::Failed, _))
            )
        };
        view! { <small class:bad=bad>{words}</small> }.into_any()
    } else {
        let insert = insert.clone();
        let told = lowers(&insert);
        let on = Memo::new(move |_| {
            link.state
                .with(|state| device(state, &id, &insert).is_none_or(|(_, on)| on))
        });
        let words = move || {
            let lowers = link
                .values
                .with(|v| v.inserts.get(nth?).map(|i| i.lowers_db));
            Some(match lowers {
                _ if !on.get() => "off".into(),
                _ if !told => "on".into(),
                Some(db) => format!("lowers {} dB", number(f64::from(-db))),
                None => "-".into(),
            })
        };
        view! { <small>{words}</small> }.into_any()
    };
    view! {
        <Key step=step name=name group=group>
            {how}
        </Key>
    }
}

/// The level between two steps, and the headphones for it.
fn view_tap(desk: &Desk, at: &At, behind: usize) -> impl IntoView + use<> {
    let link = expect_context::<Link>();
    // An engine before 0.9 tells no levels here, and cannot listen here.
    let deaf = move || link.is_older();
    let words = match at {
        At::Submaster(_) if behind == 0 => "Listen to the whole group before its devices".into(),
        _ => format!("Listen {}", inside(desk.inserts(at), behind)),
    };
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
            <Upright peak=level(desk, at, behind) />
            <Headphones />
        </button>
    }
}

/// What sets the source `nth` of the strip: `read` tells what it is, `command`
/// asks for another.
fn held(
    strip: &StripView,
    nth: usize,
    read: fn(&sx_proto::State, &str, &SourceView) -> f64,
    command: fn(String, String, f64) -> Command,
) -> Option<Asked<f64>> {
    let link = expect_context::<Link>();
    let source = strip.sources.get(nth)?.clone();
    let (of, id) = (strip.id.clone(), source.id.clone());
    let told = {
        let of = of.clone();
        Signal::derive(move || link.state.with(|state| read(state, &of, &source)))
    };
    Some(asked(link, told, move |value| {
        command(of.clone(), id.clone(), value)
    }))
}

/// Mute, the gain at the input with the level behind it, and where the sound
/// comes from.
fn view_gain(desk: &Desk, one: &One, nth: usize) -> impl IntoView + use<> {
    let link = expect_context::<Link>();
    let id = one.strip.id.clone();
    let muted = Memo::new(move |_| {
        link.state
            .with(|state| state.strips.get(&id).is_some_and(|set| set.muted))
    });
    let group = one.group.id.clone();
    let group_muted = move || {
        let muted = link
            .state
            .with(|state| state.submasters.get(&group).is_some_and(|set| set.muted));
        muted.then(|| view! { <small class="bad">"THE GROUP IS MUTED"</small> })
    };
    let kept = kept(link, one.strip.clone());
    let of = Of::Strip(one.strip.id.clone());
    let mute = move |_| {
        link.ask(Command::Mute {
            of: of.clone(),
            muted: !muted.get_untracked(),
        });
    };
    let trim = held(
        &one.strip,
        nth,
        |state, strip, source| state.trim_db(strip, source),
        |strip, source, db| Command::Trim { strip, source, db },
    );
    let adds = {
        let (place, strip) = (one.nth, one.strip.clone());
        Memo::new(move |_| auto_of(link, place, &strip))
    };
    let at = places(one, nth)[0].clone();
    let peak = at.map(|at| level(desk, &at, 0));
    let gain = trim.map(|trim| {
        let words = move || format!("{} dB", signed(trim.shown()));
        view! {
            <strong class="db">{words}</strong>
            {move || adds.get().map(|adds| view! { <small class="auto">{format!("AUTO {} dB", signed(adds))}</small> })}
            <Fader
                label="Input gain"
                setting=GAIN
                value=Signal::derive(move || trim.shown())
                set=move |db| trim.set(db)
                marks=&[40.0, 30.0, 20.0, 10.0, 0.0, -10.0, -20.0]
            >
                {peak.map(|peak| view! { <Upright peak=peak /> })}
            </Fader>
        }
    });
    // With one source there is nothing to choose.
    let sources = (one.strip.sources.len() > 1).then(|| view_sources(one, nth));
    view! {
        <button
            class="mute"
            class:on=muted
            aria-pressed=move || muted.get().to_string()
            on:click=mute
        >
            {move || if muted.get() { "MUTED" } else { "MUTE" }}
        </button>
        {group_muted}
        {move || {
            kept.get()
                .map(|why| view! { <small class="kept">{format!("V streame ticho: {why}")}</small> })
        }}
        <small>"INPUT GAIN"</small>
        {gain}
        {sources}
    }
}

fn view_sources(one: &One, chosen: usize) -> impl IntoView + use<> {
    let link = expect_context::<Link>();
    let place = one.nth;
    let sources = one.strip.sources.iter().enumerate().map(|(nth, source)| {
        let choose = Command::Choose {
            strip: one.strip.id.clone(),
            source: source.id.clone(),
        };
        let name = source.name.clone();
        let source = source.clone();
        let silent = Memo::new(move |_| {
            let there = link
                .status
                .with(|status| arrives(status.as_ref()?, &source));
            there == Some(false)
        });
        let peak = Signal::derive(move || {
            let peak = link
                .values
                .with(|values| values.strips.get(place)?.sources.get(nth).copied());
            peak.unwrap_or([sx_proto::SILENCE_DB; 2])
        });
        view! {
            <button
                class="ws-key from"
                class:ws-on=chosen == nth
                aria-pressed=(chosen == nth).to_string()
                on:click=move |_| link.ask(choose.clone())
            >
                <span>{name} {move || silent.get().then_some(": no signal")}</span>
                <Upright peak=peak />
            </button>
        }
    });
    view! {
        <small>"SOUND FROM"</small>
        {sources.collect_view()}
    }
}

/// How strong the sound comes, against the point its devices were tuned for.
fn view_input(one: &One, input: Signal<Input>) -> impl IntoView + use<> {
    let link = expect_context::<Link>();
    let (nth, strip) = (one.nth, StoredValue::new(one.strip.clone()));
    let judged = Memo::new(move |_| Input {
        now: None,
        ..input.get()
    });
    let gain = Memo::new(move |_| {
        strip.with_value(|strip| {
            trim_of(link, strip) + auto_of(link, nth, strip).unwrap_or_default()
        })
    });
    let middle = Memo::new(move |_| {
        let input = judged.get();
        input.point.or(input.lately).unwrap_or(-23.0)
    });
    let path = move || {
        link.history.with(|history| {
            let strip = history.strips.get(nth);
            strip.map(|strip| lines(strip, gain.get(), middle.get()))
        })
    };
    let empty = move || {
        link.history
            .with(|history| history.strips.get(nth).is_none_or(is_silent))
    };
    let of = Of::Strip(one.strip.id.clone());
    let keep = {
        let of = of.clone();
        move |_| {
            let lufs = judged.get_untracked().lately.map(as_point);
            if lufs.is_some() {
                link.ask(Command::Point {
                    of: of.clone(),
                    lufs,
                });
            }
        }
    };
    let told = Signal::derive(move || judged.get().point.unwrap_or(0.0));
    let point = asked(link, told, move |lufs| Command::Point {
        of: of.clone(),
        lufs: Some(lufs),
    });
    let known = Memo::new(move |_| judged.get().point.is_some());
    let auto = Memo::new(move |_| judged.get().auto.is_some());
    let can = can_tune(link);
    let led = one.strip.led_by_hall;
    let hold = move |_| {
        link.ask(Command::Auto {
            strip: strip.with_value(|strip| strip.id.clone()),
            on: !auto.get_untracked(),
        });
    };
    view! {
        <h3>"Sila na vstupe, posledných 10 minút"</h3>
        <div class="says">
            <strong class:fine=move || input.with(is_fine)>{move || input.with(now)}</strong>
            <span data-testid="strength">{move || words::strength(&judged.get())}</span>
        </div>
        <div class="line2">
            <Spring input=input />
            <Mend strip=one.strip.clone() input=input long=true />
        </div>
        {led.then(|| view! { <p>{words::LED_BY_HALL}</p> })}
        <Picture path=Signal::derive(move || path().unwrap_or_default()) middle=middle.into() known=known.into() empty=Signal::derive(empty) />
        <div class="line2">
            <button
                class="ws-key"
                title="Zapamätá si silu, ktorá sem teraz prichádza, ako vyladenú"
                disabled=move || judged.get().lately.is_none()
                on:click=keep
            >
                "THIS IS THE POINT"
            </button>
            <Show when=move || can.get() && !led>
                <button
                    class="ws-key"
                    class:ws-on=auto
                    aria-pressed=move || auto.get().to_string()
                    title=words::AUTO
                    disabled=move || !known.get()
                    on:click=hold
                >
                    {move || {
                        if auto.get() {
                            format!("AUTO: HOLDS IT, ±{:.0} dB", judged.with(Input::most))
                        } else {
                            "AUTO: OFF".into()
                        }
                    }}
                </button>
            </Show>
            <Show when=move || known.get()>
                <span class="by">
                    "Bod"
                    <Stepper
                        label="Point"
                        setting=POINT
                        value=Signal::derive(move || point.shown())
                        set=move |lufs| point.set(lufs)
                        by=0.5
                    />
                </span>
            </Show>
        </div>
    }
}

/// The last ten minutes around the point.
#[component]
fn Picture(
    path: Signal<String>,
    middle: Signal<f64>,
    known: Signal<bool>,
    empty: Signal<bool>,
) -> impl IntoView {
    // Lines every three LU from the point.
    let grid = [9.0, 6.0, 3.0, -3.0, -6.0, -9.0, -12.0, -15.0].map(|off| {
        let y = format!("{:.2}", down(off, 0.0));
        view! { <line class="grid" x1="0" x2="100" y1=y.clone() y2=y></line> }
    });
    let labels = [9.0, 6.0, 3.0, 0.0, -3.0, -6.0, -9.0, -12.0, -15.0].map(|off| {
        view! {
            <i style:top=format!("{:.2}%", down(off, 0.0))>{move || number(middle.get() + off)}</i>
        }
    });
    let point = format!("{:.2}", down(0.0, 0.0));
    let zone = 2.0 * FINE / (ABOVE + BELOW) * 100.0;
    view! {
        <div class="scr">
            <svg viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">
                {grid.collect_view()}
                <Show when=move || known.get()>
                    <rect class="zone" x="0" width="100" y=down(FINE, 0.0) height=zone></rect>
                </Show>
                <line class="point" x1="0" x2="100" y1=point.clone() y2=point.clone()></line>
                <path data-testid="history" d=path></path>
            </svg>
            <span class="levels" aria-hidden="true">{labels.collect_view()}</span>
            <span class="tag">
                <span>"pred 10 min"</span>
                <span>
                    {move || {
                        if empty.get() {
                            "Za posledných 10 minút tu nebolo nič silnejšie než \u{2212}40."
                        } else {
                            "Pri terajšom zosilnení. Pohni ním a pohne sa celá krivka."
                        }
                    }}
                </span>
                <span>"teraz"</span>
            </span>
        </div>
    }
}

/// When the source comes, and how long it waits for the others.
fn view_sync(desk: &Desk, one: &One, nth: usize, way: Memo<Option<Way>>) -> impl IntoView + use<> {
    let late = held(
        &one.strip,
        nth,
        |state, strip, source| state.late_ms(strip, source),
        |strip, source, ms| Command::Late { strip, source, ms },
    );
    let says = move || way.get().map(|way| words::sync(&way));
    view! {
        <h3>"Zosúladenie v čase"</h3>
        <p>{says}</p>
        {move || way.get().map(|way| view_time(&way))}
        {late
            .map(|late| {
                view! {
                    <div class="line2">
                        <span class="by">
                            "Mešká o"
                            <Stepper
                                label="Arrives late by"
                                setting=LATE
                                value=Signal::derive(move || late.shown())
                                set=move |ms| late.set(ms)
                                by=1.0
                            />
                        </span>
                    </div>
                }
            })}
        {view_lag(desk, one, nth)}
    }
}

/// How late the source is by its sound: with which others it can be compared,
/// what has come of it, and a key that sets it so. An engine from before cannot.
fn view_lag(desk: &Desk, one: &One, nth: usize) -> Option<impl IntoView + use<>> {
    let link = expect_context::<Link>();
    let place = one.nth;
    let of = SourceId {
        strip: one.strip.id.clone(),
        source: one.strip.sources.get(nth)?.id.clone(),
    };
    let can = Memo::new(move |_| {
        link.server.with(|server| {
            let engine = server.engine.as_ref();
            engine.is_some_and(|engine| engine.is_from(FINDS_LAG))
        })
    });
    let desk = StoredValue::new(desk.clone());
    let others = Memo::new(move |_| {
        desk.with_value(|desk| {
            link.state
                .with(|state| lag::others(desk, state, place, nth))
        })
    });
    let told = {
        let of = of.clone();
        Memo::new(move |_| {
            desk.with_value(|desk| {
                link.state.with(|state| {
                    link.status
                        .with(|status| lag::compared(desk, state, status.as_ref()?, &of))
                })
            })
        })
    };
    let says = move || told.with(|told| told.as_ref().map_or(words::LAG.into(), words::lag));
    let take = {
        let of = of.clone();
        Memo::new(move |_| told.with(|told| told.as_ref()?.found?.take(&of)))
    };
    let takes = move || {
        let Command::Late { ms, .. } = take.get()? else {
            return None;
        };
        let set = move |_| {
            if let Some(command) = take.get_untracked() {
                link.ask(command);
            }
        };
        Some(view! {
            <button class="ws-key go" on:click=set>{format!("TAKE {} MS", number(ms))}</button>
        })
    };
    let of = StoredValue::new(of);
    let keys = move || {
        let others = others.get().into_iter();
        others
            .map(|other| view_other(link, other, of, told))
            .collect_view()
    };
    Some(view! {
        <Show when=move || can.get()>
            <div class="says lag">
                <span role="status">{says}</span>
                {takes}
            </div>
            <div class="others" role="group" aria-label="Measure against">{keys}</div>
        </Show>
    })
}

/// A source that this one can be compared with.
fn view_other(
    link: Link,
    other: Other,
    of: StoredValue<SourceId>,
    told: Memo<Option<Compared>>,
) -> impl IntoView + use<> {
    let (strip, source) = other.place;
    let peak = Signal::derive(move || {
        let peak = link
            .values
            .with(|values| values.strips.get(strip)?.sources.get(source).copied());
        peak.unwrap_or([sx_proto::SILENCE_DB; 2])
    });
    let after = other.id;
    let on = {
        let after = after.clone();
        Memo::new(move |_| {
            told.with(|told| {
                told.as_ref()
                    .is_some_and(|it| !it.is_over && it.after == after)
            })
        })
    };
    let press = move |_| {
        link.ask(if on.get_untracked() {
            Command::EndLag
        } else {
            Command::FindLag {
                of: of.get_value(),
                after: after.clone(),
            }
        });
    };
    view! {
        <button
            class="ws-key from"
            class:ws-on=on
            aria-pressed=move || on.get().to_string()
            on:click=press
        >
            <span>{other.name}</span>
            <Upright peak=peak />
        </button>
    }
}

/// The time from the stage to the stream in its parts.
fn view_time(way: &Way) -> impl IntoView + use<> {
    let parts = [
        ("late", way.late, "mešká"),
        ("net", way.net, "sieť a zvuková karta"),
        ("wait", way.before, "čaká na ostatných"),
        ("proc", way.devices, "efekty"),
        ("wait", way.held, "čaká, aby fadre zabrali naraz"),
    ];
    let bar = parts.iter().map(|(class, ms, _)| {
        view! { <span class=*class style:width=format!("{:.3}%", way.percent(*ms))></span> }
    });
    let list = parts.iter().filter(|(_, ms, _)| *ms > 0.05);
    let list = list.map(|(class, ms, words)| {
        view! {
            <li>
                <i class=*class></i>
                {*words}
                <strong>{format!("{} ms", number(*ms))}</strong>
            </li>
        }
    });
    view! {
        <div class="time" aria-hidden="true">{bar.collect_view()}</div>
        <ul class="parts">
            {list.collect_view()}
            <li>"spolu od pódia po stream" <strong>{format!("{} ms", number(way.total))}</strong></li>
        </ul>
    }
}

/// A device of ours with its settings, or a chain of plug-ins.
fn view_insert(desk: &Desk, one: &One, id: InsertId) -> impl IntoView + use<> {
    let link = expect_context::<Link>();
    let insert = desk.inserts(&id.at).get(id.nth)?.clone();
    let into = matches!(id.at, At::Submaster(_)).then(|| {
        let input = group_input(link, one.group_nth, one.group.id.clone());
        let judged = Memo::new(move |_| Input {
            now: None,
            ..input.get()
        });
        let of = Of::Submaster(one.group.id.clone());
        let keep = move |_| {
            let lufs = judged.get_untracked().lately.map(as_point);
            link.ask(Command::Point {
                of: of.clone(),
                lufs,
            });
        };
        view! {
            <div class="says">
                <strong class:fine=move || input.with(is_fine)>{move || input.with(now)}</strong>
                <span>{move || words::strength(&judged.get())}</span>
                <button class="ws-key" disabled=move || judged.get().lately.is_none() on:click=keep>
                    "THIS IS THE POINT"
                </button>
            </div>
        }
    });
    let what = match &insert {
        InsertView::Plugins { names } => view_chain(id, names).into_any(),
        ours => {
            let nth = desk.all_inserts().position(|(other, _)| other == id);
            view! { <Device id=id insert=ours.clone() nth=nth rate=desk.rate /> }.into_any()
        }
    };
    Some(view! { {what} {into} })
}

/// The switch of a device.
#[component]
pub fn Power(
    #[prop(into)] on: Signal<bool>,
    #[prop(into)] name: String,
    #[prop(into, optional)] dead: Signal<bool>,
    press: impl Fn() + 'static,
) -> impl IntoView {
    view! {
        <button
            class="ws-key power"
            class:ws-on=on
            aria-pressed=move || on.get().to_string()
            aria-label=format!("{name} on")
            disabled=dead
            on:click=move |_| press()
        >
            {move || if on.get() { "ON" } else { "OFF" }}
        </button>
    }
}

/// A chain of plug-ins: its switch, and the plug-ins' own windows.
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
    let place = expect_context::<Place>();
    let saved = tuning(link);
    let windows = names.iter().enumerate().map(|(plugin, name)| {
        let opened = Opened {
            insert: id.clone(),
            plugin,
            name: short(name),
        };
        let name = opened.name.clone();
        view! {
            <li>
                <strong>{name.clone()}</strong>
                <button
                    class="ws-key go"
                    disabled=move || !usable() || saved.with(|saved| saved.is_saved)
                    aria-label=format!("Open the window of {name}")
                    on:click=move |_| place.window.set(Some(opened.clone()))
                >
                    "OPEN ITS WINDOW"
                </button>
            </li>
        }
    });
    let windows = windows.collect_view();
    let is_on = Memo::new(move |_| state.get().is_some_and(|state| state != ChainState::Off));
    let switch = {
        let id = id.clone();
        move || {
            link.ask(Command::Plugins {
                insert: id.clone(),
                on: !is_on.get_untracked(),
            });
        }
    };
    let titles: Vec<_> = names.iter().map(|name| short(name)).collect();
    view! {
        <h3 data-testid="chain">
            {titles.join(" + ")}
            <Power
                on=is_on
                name="Plug-ins"
                dead=Signal::derive(move || state.get().is_none())
                press=switch
            />
        </h3>
        <p class:bad=move || matches!(state.get(), Some(ChainState::Failed)) data-testid="health">
            {move || match now.get() {
                Some(chain) => Some(words::health(&chain)),
                None => link.status.with(Option::is_some).then(|| words::RESTS.into()),
            }}
        </p>
        <ul class="windows">{windows}</ul>
    }
}

/// Why the step is there, for whoever did not build the mixer.
fn view_why(desk: &Desk, one: &One, step: &Step) -> impl IntoView + use<> {
    let link = expect_context::<Link>();
    let about = |text: &str| (!text.is_empty()).then(|| text.to_owned());
    let mut said: Vec<String> = Vec::new();
    match step {
        Step::Input => {
            // What to do about it is nobody's here where the hall leads it.
            let [why, how] = words::INPUT;
            said.push(why.into());
            said.extend((!one.strip.led_by_hall).then(|| how.into()));
            said.extend(about(&one.group.about));
        }
        Step::Sync => said.extend(words::SYNC.map(Into::into)),
        Step::Device(id) => {
            let Some(insert) = desk.inserts(&id.at).get(id.nth) else {
                return ().into_any();
            };
            let groups = desk.submasters.iter();
            let steer = groups.filter(|group| one.group.key.contains(&group.id));
            let names: Vec<_> = steer.map(|group| &*group.name).collect();
            said.extend(words::purpose(insert, &names));
            let name = match id.at {
                At::Submaster(_) => &one.group.name,
                _ => &one.strip.name,
            };
            said.push(words::whose(&id.at, name));
            let (id, insert) = (id.clone(), insert.clone());
            let ms = Memo::new(move |_| {
                link.status.with(|status| {
                    let status = status.as_ref();
                    let known = insert.site().is_some() || chain(status?, &id).is_some();
                    known.then(|| takes_ms(status, &id, &insert))
                })
            });
            let takes = move || words::takes(ms.get());
            let said = said.into_iter().map(|text| view! { <p>{text}</p> });
            return view! { {said.collect_view()} <p>{takes}</p> }.into_any();
        }
    }
    let said = said.into_iter().map(|text| view! { <p>{text}</p> });
    said.collect_view().into_any()
}
