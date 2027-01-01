//! The desk: a service is run from it alone. The strips are those of the page
//! that whoever runs it knows, in the same order, and on each stands what only
//! smixer knows: how strongly its sound comes against what its devices were
//! tuned for. In the middle is what all of it is done for.

use std::time::Duration;

use leptos::prelude::*;
use sx_proto::{Command, Desk, Fader as Of, Listen, State, SubmasterView};
use wstack_look::page::{Fader, Level};

use crate::app::{Place, Step, stream_loud};
use crate::control::{asked, listening};
use crate::gauge::{group_input, held, kept, mending, strip_input};
use crate::link::Link;
use crate::logic::input::{Aim, FINE, Input, now, number, on_target, signed, told};
use crate::logic::map::{Block, Group, map};
use crate::logic::mix::{
    Bay, FADER, Held, Hold, LAW, MARKS, Sound, Strip, Trail, bays, fader_words, far_off, height,
    hint, is_away, is_plain, is_silent, letters, shown, stands,
};
use crate::logic::{Doing, words};
use crate::map::lowers;

/// The stream's loudness is noted so often, in milliseconds.
const NOTED_MS: f64 = 250.0;
/// A strip of no use is folded away after this time.
const FOLDED_AFTER: Duration = Duration::from_secs(5);

#[component]
pub fn Mix() -> impl IntoView {
    let link = expect_context::<Link>();
    let groups = Memo::new(move |_| {
        link.desk.with(|desk| {
            link.state
                .with(|state| link.status.with(|status| map(desk, state, status.as_ref())))
        })
    });
    let chosen = RwSignal::new(None::<Strip>);
    let mix = Memo::new(move |_| link.server.with(|server| server.mix.clone()));
    let hold = held(link);
    let does = Memo::new(move |_| hold.with(|held| held.as_ref().map(|held| held.does)));
    let far = Memo::new(move |_| link.server.with(|server| far_off(server, does.get())));
    // Everything is made anew only when the mixer has another shape.
    let bays = Memo::new(move |_| link.desk.with(|desk| bays(desk, &mix.get())));
    let desk = move || {
        let mut all: Vec<AnyView> = link.desk.with_untracked(|desk| {
            bays.with(|bays| {
                let bays = bays.iter();
                bays.map(|bay| view_bay(desk, bay, groups, far, chosen).into_any())
                    .collect()
            })
        });
        // Behind those who speak, where the eyes are.
        all.insert(all.len().min(1), view! { <Stream /> }.into_any());
        all
    };
    view! {
        {move || {
            far.get()
                .map(|words| {
                    view! { <div class="notice" role="status" data-testid="far">{words}</div> }
                })
        }}
        <section class="desk" aria-label="Mix">{desk}</section>
        {move || chosen.get().map(|strip| view_sheet(strip, groups, chosen))}
    }
}

/// A group: what its devices do, and its strips.
fn view_bay(
    desk: &Desk,
    bay: &Bay,
    groups: Memo<Vec<Group>>,
    far: Memo<Option<String>>,
    chosen: RwSignal<Option<Strip>>,
) -> impl IntoView + use<> {
    let link = expect_context::<Link>();
    let nth = bay.nth;
    let is_open = RwSignal::new(false);
    let folded: Vec<_> = bay
        .strips
        .iter()
        .map(|strip| folded(link, &strip.of, is_away))
        .collect();
    // The fader of the whole group is there when it keeps something back: who
    // looks for a sound that is missing finds it beside it. And when the stream
    // is far off, which asks for it.
    let whole = bay.whole.clone();
    let plain = whole.as_ref().map(|whole| {
        crate::mix::folded(link, &whole.of, move |state, of| {
            far.with(Option::is_none) && is_plain(state, of)
        })
    });
    let whole = whole
        .zip(plain)
        .map(|(whole, plain)| view_strip(desk, &whole, plain.into(), chosen));
    let group = Of::Submaster(desk.submasters[nth].id.clone());
    let is_muted = Memo::new(move |_| link.state.with(|state| stands(state, &group).1));
    let views = bay.strips.iter().zip(&folded).map(|(strip, folded)| {
        let folded = *folded;
        let hidden = Memo::new(move |_| folded.get() && !is_open.get());
        view_strip(desk, strip, hidden.into(), chosen)
    });
    let views = views.collect_view();
    let all = folded.len();
    let away = Memo::new(move |_| folded.iter().filter(|folded| folded.get()).count());
    let shown = move || {
        let whole = usize::from(plain.is_some_and(|plain| !plain.get()));
        whole + if is_open.get() { all } else { all - away.get() }
    };
    let more = move || {
        (away.get() > 0).then(|| {
            view! {
                <button
                    class="more"
                    title="Stlmené a stiahnuté vstupy, ktoré sa teraz nepoužívajú"
                    aria-expanded=move || is_open.get().to_string()
                    on:click=move |_| is_open.update(|is_open| *is_open = !*is_open)
                >
                    {move || if is_open.get() { "LESS".into() } else { format!("{} MORE", away.get()) }}
                </button>
            }
        })
    };
    view! {
        <section
            class=format!("bay c{}", nth % 6)
            class:single=move || shown() == 1
            class:none=move || shown() == 0
            class:mut=is_muted
            style=("--n", move || shown().to_string())
            aria-label=desk.submasters[nth].name.clone()
        >
            {view_head(desk, nth, &desk.submasters[nth], groups)}
            <div class="strips">{views}{whole}{more}</div>
        </section>
    }
}

/// Whether a strip is out of the way because it `is_away`. One that has only just
/// become so stays a while: it may still be under a finger.
fn folded(
    link: Link,
    of: &Of,
    is_away: impl Fn(&State, &Of) -> bool + Send + Sync + 'static,
) -> RwSignal<bool> {
    let of = of.clone();
    let away = Memo::new(move |_| link.state.with(|state| is_away(state, &of)));
    let folded = RwSignal::new(away.get_untracked());
    Effect::new(move |waits: Option<Option<TimeoutHandle>>| {
        if let Some(waits) = waits.flatten() {
            waits.clear();
        }
        if !away.get() {
            folded.set(false);
            return None;
        }
        // The page may show something else by then.
        let fold = move || {
            let _ = folded.try_set(true);
        };
        set_timeout_with_handle(fold, FOLDED_AFTER).ok()
    });
    folded
}

/// The name of a group with its devices, which leads to its mastering.
fn view_head(
    desk: &Desk,
    nth: usize,
    group: &SubmasterView,
    groups: Memo<Vec<Group>>,
) -> impl IntoView + use<> {
    let link = expect_context::<Link>();
    let place = expect_context::<Place>();
    let id = group.id.clone();
    let has_devices = !group.inserts.is_empty();
    // In one row, so that nothing jumps while it is loud and soft.
    let change = Memo::new(move |_| {
        link.values.with(|values| {
            let sound = values.submasters.get(nth)?;
            let (before, behind) = (told(sound.input.short_term)?, told(sound.loud.short_term)?);
            Some(signed(behind - before))
        })
    });
    let ours: Vec<_> = group.inserts.iter().map(lowers).collect();
    let first = desk
        .all_inserts()
        .position(|(id, _)| id.at == sx_proto::Place::Submaster(group.id.clone()));
    let chips = move || {
        let blocks = groups.with(|groups| groups.get(nth).map(|group| group.blocks.clone()));
        let blocks = blocks.unwrap_or_default().into_iter().enumerate();
        let chips = blocks.map(|(place, block)| {
            let ours = ours.get(place).copied().unwrap_or_default();
            view_chip(&block, first.filter(|_| ours).map(|first| first + place))
        });
        chips.collect_view()
    };
    view! {
        <button
            class="head"
            aria-label=format!("Mastering of {}", group.name)
            title=group.about.clone()
            disabled=!has_devices
            on:click=move |_| place.master(&id)
        >
            <b>{group.name.clone()}</b>
            {has_devices
                .then(|| {
                    view! {
                        <small title=words::CHANGE>
                            {move || change.get().map(|change| format!("{change} dB"))}
                        </small>
                    }
                })}
            <span class="chips">{chips}</span>
        </button>
    }
}

/// A device of a group: whether it works, and how much it lowers when it is one
/// that tells it, the `nth` of all.
fn view_chip(block: &Block, nth: Option<usize>) -> impl IntoView + use<> {
    let link = expect_context::<Link>();
    let is = match block.doing {
        Doing::Works | Doing::Rests => "",
        Doing::Out => "OFF",
        Doing::Starts => "STARTS",
        Doing::Fails => "FAILS",
    };
    let lowers = move || {
        let lowers = nth.and_then(|nth| {
            link.values
                .with(|values| values.inserts.get(nth).map(|insert| insert.lowers_db))
        });
        lowers.map(|db| number(db.into()))
    };
    view! {
        <span class="chip" class:out=is == "OFF" class:fails=matches!(is, "STARTS" | "FAILS")>
            {block.name.clone()}
            {if is.is_empty() {
                view! { <i>{lowers}</i> }.into_any()
            } else {
                view! { <i>{is}</i> }.into_any()
            }}
        </span>
    }
}

/// A strip: its name mutes it, then where its fader is, how loud it is, how
/// strongly it comes, and the fader.
fn view_strip(
    desk: &Desk,
    strip: &Strip,
    hidden: Signal<bool>,
    chosen: RwSignal<Option<Strip>>,
) -> impl IntoView + use<> {
    let link = expect_context::<Link>();
    let (sound, name) = (strip.sound, strip.name.clone());
    let stands = {
        let of = strip.of.clone();
        Memo::new(move |_| link.state.with(|state| stands(state, &of)))
    };
    let muted = Memo::new(move |_| stands.get().1);
    let level = Memo::new(move |_| {
        link.values
            .with(|values| shown(values, sound, stands.get()))
    });
    let loud = Memo::new(move |_| level.get().loud.map_or("\u{2212}\u{221e}".into(), number));
    // A submaster has nothing that keeps it silent.
    let kept = match sound {
        Sound::Strip(nth) => desk.strips.get(nth).map(|strip| kept(link, strip.clone())),
        Sound::Submaster(_) => None,
    };
    let kept = Signal::derive(move || kept.and_then(|kept| kept.get()));
    let of = strip.of.clone();
    let mute = move |_| {
        link.ask(Command::Mute {
            of: of.clone(),
            muted: !muted.get_untracked(),
        });
    };
    let of = strip.of.clone();
    let db = asked(link, Signal::derive(move || stands.get().0), move |db| {
        Command::Fader { of: of.clone(), db }
    });
    let this = strip.clone();
    let is_chosen = Memo::new(move |_| chosen.with(|chosen| chosen.as_ref() == Some(&this)));
    let this = strip.clone();
    let choose = move |_| {
        let this = (!is_chosen.get_untracked()).then(|| this.clone());
        chosen.set(this);
    };
    view! {
        <article
            class="strip"
            class:mut=muted
            class:calls=move || level.get().calls
            class:sel=is_chosen
            hidden=hidden
            data-testid="strip"
            aria-label=name.clone()
        >
            <button
                class="name"
                style=format!("--letters: {:.2}", letters(&name))
                aria-pressed=move || muted.get().to_string()
                aria-label=format!("Mute {name}")
                on:click=mute
            >
                {name.clone()}
                {move || muted.get().then(|| view! { <small>"MUTED"</small> })}
                {move || {
                    kept.with(Option::is_some).then(|| view! { <small class="kept">"SILENT"</small> })
                }}
            </button>
            <span class="db">{move || fader_words(db.shown())}</span>
            {move || match kept.get() {
                // It is another sound then: how loud that is concerns nobody.
                Some(why) => {
                    let title = format!("V streame ticho: {why}");
                    view! { <span class="because" title=title data-testid="why">{why}</span> }.into_any()
                }
                None => {
                    view! {
                        <span class="loud" data-testid="loud">{loud}<small>"LUFS"</small></span>
                    }
                        .into_any()
                }
            }}
            {view_strength(desk, strip)}
            <Fader
                label=format!("Fader {name}")
                setting=FADER
                value=Signal::derive(move || db.shown())
                set=move |to| db.set(to)
                home=0.0
                marks=MARKS
            >
                <Level scale=LAW value=Signal::derive(move || level.get().peak) />
            </Fader>
            <button
                class="ws-key"
                class:ws-on=is_chosen
                aria-pressed=move || is_chosen.get().to_string()
                aria-label=format!("Select {name}")
                on:click=choose
            >
                "SEL"
            </button>
        </article>
    }
}

/// How strongly the sound comes against its point. A press mends it, or leads to
/// where a point is set. What comes to a muted strip is nobody's voice: it is
/// not mended by that. Where the hall sets the strength it says only that.
fn view_strength(desk: &Desk, strip: &Strip) -> impl IntoView + use<> {
    let link = expect_context::<Link>();
    let place = expect_context::<Place>();
    let gone = Memo::new(move |_| link.server.with(|server| server.engine.is_none()));
    let view = move |input: Signal<Input>, by: Signal<Option<f64>>, press: Box<dyn Fn()>| {
        let is_led = Memo::new(move |_| input.with(|input| input.led_by_hall));
        let says = Memo::new(move |_| match (by.get(), input.get()) {
            (_, input) if input.led_by_hall => "HALL".into(),
            (Some(by), _) => format!("{} dB", signed(by)),
            (_, input) if input.auto.is_some() => "AUTO".into(),
            (_, input) if input.off().is_some() => "OK".into(),
            _ => "\u{2013}".into(),
        });
        let is_fine = move || {
            by.get().is_none() && input.with(|input| input.off().is_some() && !input.led_by_hall)
        };
        view! {
            <button
                class="points"
                class:off=move || by.get().is_some()
                class:fine=is_fine
                title=move || if is_led.get() { words::LED_BY_HALL } else { words::STRENGTH }
                aria-label=format!("Input of {}", strip.name)
                disabled=gone
                on:click=move |_| press()
            >
                "INPUT"
                <b>{says}</b>
            </button>
        }
    };
    match strip.sound {
        Sound::Strip(nth) => {
            let of = desk.strips[nth].clone();
            let id = of.id.clone();
            let input = strip_input(link, nth, &of);
            let (by, mend) = mending(link, of.clone(), input);
            let kept = kept(link, of.clone());
            let is_silent = Memo::new(move |_| {
                link.state.with(|state| is_silent(state, &of)) || kept.with(Option::is_some)
            });
            let by = Signal::derive(move || by.get().filter(|_| !is_silent.get()));
            let press = move || {
                if by.get_untracked().is_some() {
                    mend();
                } else {
                    place.open(&id, Step::Input);
                }
            };
            view(input, by, Box::new(press)).into_any()
        }
        Sound::Submaster(nth) => {
            let id = desk.submasters[nth].id.clone();
            let input = group_input(link, nth, id.clone());
            // All of it has no gain of its own: its inputs are over there.
            let off = move || input.with(|input| input.off().filter(|_| input.is_off()));
            let of = strip.of.clone();
            let is_muted = Memo::new(move |_| link.state.with(|state| stands(state, &of).1));
            let by = Signal::derive(move || off().filter(|_| !is_muted.get()).map(|off| -off));
            view(input, by, Box::new(move || place.master(&id))).into_any()
        }
    }
}

/// What everybody hears, against what it is meant to be.
#[component]
fn Stream() -> impl IntoView {
    let link = expect_context::<Link>();
    let place = expect_context::<Place>();
    let (on, listen) = listening(Listen::Stream);
    let trail = RwSignal::new(Trail::default());
    let last = StoredValue::new(f64::NEG_INFINITY);
    Effect::new(move |_| {
        let loud = stream_loud(link);
        let at = window().performance().map_or(0.0, |clock| clock.now());
        if at - last.get_value() >= NOTED_MS {
            last.set_value(at);
            trail.update(|trail| trail.add(at / 1_000.0, loud));
        }
    });
    let loud = Memo::new(move |_| stream_loud(link));
    let fine = move || {
        loud.get()
            .is_some_and(|loud| on_target(loud, place.aim.get()))
    };
    let aim = move |aim: Aim, name: &'static str| {
        let on = Memo::new(move |_| place.aim.get() == aim);
        let lufs = format!("\u{2212}{}", aim.lufs().abs());
        view! {
            <button
                class:on=on
                aria-pressed=move || on.get().to_string()
                on:click=move |_| place.aim.set(aim)
            >
                {name}
                <small>{lufs}</small>
            </button>
        }
    };
    let line = move |aim: Aim| {
        let on = Memo::new(move |_| place.aim.get() == aim);
        let at = format!("{:.2}", height(aim.lufs()));
        view! { <line class:on=on x1="0" x2="100" y1=at.clone() y2=at></line> }
    };
    let mark = |aim: Aim| {
        let top = format!("{:.2}%", height(aim.lufs()));
        view! { <i style:top=top>{format!("\u{2212}{}", aim.lufs().abs())}</i> }
    };
    let zone = move || {
        let aim = place.aim.get().lufs();
        let (top, bottom) = (height(aim + FINE), height(aim - FINE));
        view! { <rect class="zone" x="0" width="100" y=top height=bottom - top></rect> }
    };
    let of = move |pick: fn(&sx_proto::StreamValues) -> Option<f32>| {
        let value = link.values.with(|values| pick(&values.stream));
        value.map_or("\u{2013}".into(), |value| number(f64::from(value)))
    };
    view! {
        <aside class="sum" aria-label="Stream">
            <b>"STREAM"</b>
            <span class="big" class:fine=fine data-testid="stream">
                {move || loud.get().map_or("\u{2212}\u{221e}".into(), number)}
            </span>
            <small>"LUFS za 3 s, " {move || hint(loud.get(), place.aim.get().lufs())}</small>
            <div class="aims" role="group" aria-label="Aim" title=words::AIM>
                {aim(Aim::Speech, "SPEECH")}
                {aim(Aim::Music, "MUSIC")}
            </div>
            {hold_key(link)}
            <div class="trail">
                <svg
                    viewBox="0 0 100 100"
                    preserveAspectRatio="none"
                    role="img"
                    aria-label="Hlasitosť streamu za poslednú minútu"
                >
                    {zone}
                    {line(Aim::Speech)}
                    {line(Aim::Music)}
                    <path d=move || trail.with(Trail::line)></path>
                </svg>
                {mark(Aim::Speech)}
                {mark(Aim::Music)}
            </div>
            <div class="pair" title="Najvyššia špička od začiatku merania, dBTP">
                "Peak" <b>{move || of(|stream| stream.true_peak)}</b>
            </div>
            <div class="pair" title=words::LIMITER>
                "Limiter" <b>{move || of(|stream| Some(stream.limiter_db))}</b>
            </div>
            <button
                class="ws-key"
                class:ws-on=on
                aria-pressed=move || on.get().to_string()
                aria-label="Listen to the stream"
                on:click=listen
            >
                "LISTEN"
            </button>
        </aside>
    }
}

/// HOLD: keeps speech at its loudness, and tells what it adds for that.
fn hold_key(link: Link) -> impl IntoView {
    let held = held(link);
    let is_there = Memo::new(move |_| held.with(Option::is_some));
    let does = Memo::new(move |_| held.with(|held| held.as_ref().map(|held| held.does)));
    let is_on = Memo::new(move |_| does.get() != Some(Hold::Off));
    let adds = Memo::new(move |_| held.with(|held| held.as_ref().map(|held| signed(held.adds))));
    let press = move |_| {
        if let Some(Held { id, does, .. }) = held.get_untracked() {
            link.ask(Command::Hold {
                submaster: id,
                on: does == Hold::Off,
            });
        }
    };
    let key = move || {
        view! {
            <button
                class="hold"
                class:on=is_on
                class:end=move || does.get() == Some(Hold::AtEnd)
                aria-pressed=move || is_on.get().to_string()
                title=move || if is_on.get() { words::HOLD } else { words::HOLD_OFF }
                on:click=press
            >
                "HOLD SPEECH"
                <small>
                    {move || {
                        if is_on.get() {
                            adds.get().map(|adds| format!("{adds} dB"))
                        } else {
                            Some("OFF".into())
                        }
                    }}
                </small>
            </button>
        }
    };
    view! { <Show when=move || is_there.get()>{key}</Show> }
}

/// The way of the strip that is chosen, step by step, below the faders.
fn view_sheet(
    strip: Strip,
    groups: Memo<Vec<Group>>,
    chosen: RwSignal<Option<Strip>>,
) -> impl IntoView {
    let link = expect_context::<Link>();
    let place = expect_context::<Place>();
    let (to, id) = match &strip.of {
        Of::Strip(id) => (Listen::Strip(id.clone()), id.clone()),
        Of::Submaster(id) => (Listen::Submaster(id.clone()), id.clone()),
    };
    let (on, listen) = listening(to);
    let sound = strip.sound;
    let nth = move |groups: &[Group]| match sound {
        Sound::Submaster(nth) => Some(nth),
        Sound::Strip(strip) => {
            let mut all = groups.iter();
            all.position(|group| group.rows.iter().any(|row| row.strip == strip))
        }
    };
    let color = move || format!("sheet c{}", groups.with(|all| nth(all)).unwrap_or(0) % 6);
    let own = match sound {
        Sound::Submaster(_) => None,
        Sound::Strip(nth) => {
            let input = link
                .desk
                .with_untracked(|desk| desk.strips.get(nth).map(|of| strip_input(link, nth, of)));
            let row = move || {
                groups.with(|groups| {
                    let mut rows = groups.iter().flat_map(|group| &group.rows);
                    rows.find(|row| row.strip == nth).cloned()
                })
            };
            let waits = move || match row().and_then(|row| row.waits) {
                Some(waits) if waits < 0.0 => format!("o {:.0} ms neskoro!", -waits),
                Some(waits) => format!("čaká {waits:.0} ms"),
                None => "\u{2013}".into(),
            };
            let go = {
                let id = id.clone();
                move |step: Step| {
                    let id = id.clone();
                    move |_| place.open(&id, step.clone())
                }
            };
            let devices = {
                let go = go.clone();
                move || {
                    let blocks = row().map(|row| row.blocks).unwrap_or_default();
                    let blocks = blocks.into_iter().map(|block| {
                        let how = format!("{:.0} ms", block.ms);
                        let go = go(Step::Device(block.id));
                        view! { <button class="st" on:click=go>{block.name}<small>{how}</small></button> }
                    });
                    blocks.collect_view()
                }
            };
            Some(view! {
                <button class="st" on:click=go(Step::Input)>
                    "INPUT"
                    <small>{move || input.map(|input| input.with(now))} " LUFS"</small>
                </button>
                <button class="st" on:click=go(Step::Sync)>
                    "SYNC"
                    <small>{waits}</small>
                </button>
                {devices}
            })
        }
    };
    let together = move || {
        let (id, name, blocks) = groups.with(|groups| {
            let nth = nth(groups)?;
            let group = link.desk.with(|desk| {
                let group = desk.submasters.get(nth)?;
                Some((group.id.clone(), group.name.clone()))
            })?;
            Some((group.0, group.1, groups[nth].blocks.clone()))
        })?;
        let blocks = blocks.into_iter().map(|block| {
            let id = id.clone();
            view! {
                <button class="st shared" on:click=move |_| place.master(&id)>
                    {block.name}
                    <small>{format!("spolu za {name}")}</small>
                </button>
            }
        });
        Some(blocks.collect_view())
    };
    let name = strip.name.clone();
    view! {
        <section class=color aria-label=format!("The way of {name}")>
            <h2>{name.clone()}</h2>
            {own}
            {together}
            <button
                class="ws-key"
                class:ws-on=on
                aria-pressed=move || on.get().to_string()
                aria-label=format!("Listen to {name}")
                on:click=listen
            >
                "LISTEN"
            </button>
            <button class="ws-key" on:click=move |_| chosen.set(None)>"CLOSE"</button>
        </section>
    }
}
