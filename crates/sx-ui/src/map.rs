//! The map: a row for every sound, from its strength at the input over its way
//! in time to the stream. The rows of a group come together in what the group
//! does.

use leptos::prelude::*;
use sx_proto::{Command, Desk, Fader, InsertView, Listen, Place as At, SILENCE_DB};

use crate::app::{Place, Step, stream_loud};
use crate::control::{Upright, listening};
use crate::gauge::{Arriving, Lead, Mend, Spring, is_fine, kept, strip_input};
use crate::link::Link;
use crate::logic::input::{now, number, on_target};
use crate::logic::map::{Block, Group, Row, line, map, times};
use crate::logic::{Doing, arrives, ms, told, words};

#[component]
pub fn Map() -> impl IntoView {
    let link = expect_context::<Link>();
    let groups = Memo::new(move |_| {
        link.desk.with(|desk| {
            link.state
                .with(|state| link.status.with(|status| map(desk, state, status.as_ref())))
        })
    });
    let total = Memo::new(move |_| link.desk.with(|desk| desk.total_ms));
    let times = move || {
        let times = link.desk.with(times).into_iter();
        let times = times.map(|(at, ms)| {
            view! { <span style:left=format!("{at:.2}%")>{ms}</span> }
        });
        times.collect_view()
    };
    view! {
        <section class="map" aria-label="Map">
            <div class="hd who">"SOURCE"<small>"meno = MUTE"</small></div>
            <div class="hd strong">
                "INPUT STRENGTH"<small>"pásik = čo príde, čiara = bod"</small>
            </div>
            <div class="hd through">
                "THE WAY OF THE SOUND"
                <small>
                    {move || {
                        format!(
                            "od pódia po stream, šírka je čas; všetko dorazí naraz po {:.0} ms",
                            total.get(),
                        )
                    }}
                </small>
            </div>
            <div class="groups">
                {move || {
                    link.desk
                        .with(|desk| {
                            groups
                                .with(|groups| {
                                    let groups = groups.iter().filter(|group| !group.rows.is_empty());
                                    groups.map(|group| view_group(desk, group)).collect_view()
                                })
                        })
                }}
            </div>
            <div class="axis" aria-hidden="true">
                <span class="start">"pódium"</span>
                {times}
                <span class="end">{move || format!("stream {:.0} ms", total.get())}</span>
            </div>
            <Stream />
        </section>
    }
}

fn view_group(desk: &Desk, group: &Group) -> impl IntoView + use<> {
    let place = expect_context::<Place>();
    let link = expect_context::<Link>();
    let submaster = &desk.submasters[group.nth];
    let muted = group.muted;
    let mute = Command::Mute {
        of: Fader::Submaster(submaster.id.clone()),
        muted: !muted,
    };
    let rows = group.rows.iter().map(|row| view_row(desk, row));
    let ways = group.rows.iter().map(|row| {
        let line = line(row, group);
        let middle = format!("{:.2}", row.middle());
        view! {
            <g class:mut=row.muted || muted>
                {(row.late > 0.05)
                    .then(|| {
                        view! {
                            <line class="late" x1="0" x2=format!("{:.2}", row.enter) y1=middle.clone() y2=middle.clone()></line>
                        }
                    })}
                <polyline points=line></polyline>
            </g>
        }
    });
    let together = format!("{:.2}", group.middle);
    let on_rows = group.rows.iter().map(|row| view_way(desk, row, group));
    // Whoever opens what the group does comes from the first sound that is heard
    // in it.
    let first = group.rows.iter().find(|row| !row.muted);
    let first = first.or(group.rows.first());
    let first = first.map(|row| desk.strips[row.strip].id.clone());
    let blocks = group.blocks.iter().map(|block| {
        let (step, first) = (Step::Device(block.id.clone()), first.clone());
        let open = move |_| {
            if let Some(first) = &first {
                place.open(first, step.clone());
            }
        };
        view_block(desk, block, group.middle, "big", open)
    });
    let silent = muted || group.rows.iter().all(|row| row.muted);
    view! {
        <section
            class=format!("grp c{}", group.nth % 6)
            class:mut=muted
            style=("--rows", format!("{:.2}", group.weight))
            aria-label=submaster.name.clone()
        >
            <h3>
                <button
                    aria-pressed=muted.to_string()
                    aria-label=format!("Mute {}", submaster.name)
                    title="Stlmí celú skupinu"
                    on:click=move |_| link.ask(mute.clone())
                >
                    {submaster.name.clone()}
                    {muted.then(|| view! { <b>"MUTED"</b> })}
                </button>
                <Lead nth=group.nth />
                <small>{submaster.about.clone()}</small>
            </h3>
            <div class="rows">
                {rows.collect_view()}
                <div class="ways">
                    <svg viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">
                        {ways.collect_view()}
                        <line
                            class="sum"
                            class:mut=silent
                            x1=format!("{:.2}", group.join)
                            x2="100"
                            y1=together.clone()
                            y2=together
                        ></line>
                    </svg>
                    {on_rows.collect_view()}
                    {blocks.collect_view()}
                </div>
            </div>
        </section>
    }
}

/// The name, which mutes, and the strength at the input.
fn view_row(desk: &Desk, row: &Row) -> impl IntoView + use<> {
    let link = expect_context::<Link>();
    let place = expect_context::<Place>();
    let strip = desk.strips[row.strip].clone();
    let muted = row.muted;
    let mute = Command::Mute {
        of: Fader::Strip(strip.id.clone()),
        muted: !muted,
    };
    let source = strip.sources.get(row.source).cloned();
    let silent = Memo::new(move |_| {
        let there = link
            .status
            .with(|status| arrives(status.as_ref()?, source.as_ref()?));
        there == Some(false)
    });
    let input = strip_input(link, row.strip, &strip);
    let kept = kept(link, strip.clone());
    let is_kept = Memo::new(move |_| kept.with(Option::is_some));
    let id = strip.id.clone();
    let held = Memo::new(move |_| input.with(|input| input.auto.is_some() && !input.needs_hand()));
    let mend = (!muted).then(|| {
        let of = strip.clone();
        view! {
            <Show when=move || !is_kept.get()>
                <Mend strip=of.clone() input=input />
            </Show>
            <Show when=move || held.get()>
                <small class="auto" title=words::AUTO>"AUTO"</small>
            </Show>
        }
    });
    view! {
        <div
            class="row"
            class:mut=muted
            data-testid="row"
            style:top=format!("{:.2}%", row.top)
            style:height=format!("{:.2}%", row.high)
        >
            <button
                class="nm"
                aria-pressed=muted.to_string()
                aria-label=format!("Mute {}", strip.name)
                on:click=move |_| link.ask(mute.clone())
            >
                {strip.name.clone()}
                <Show when=move || silent.get() && !muted && !is_kept.get()>
                    <small class="no">"NO SIGNAL"</small>
                </Show>
                {move || kept.get().map(|why| view! { <small class="no" title=why>"SILENT"</small> })}
            </button>
            <button
                class="gauge"
                aria-label=format!("Input of {}", strip.name)
                on:click=move |_| place.open(&id, Step::Input)
            >
                <span class="num" class:fine=move || input.with(is_fine) data-testid="now">
                    {move || input.with(now)}
                </span>
                <span class="lane">
                    {(!muted).then(|| view! { <Spring input=input /> })}
                    <Arriving strip=row.strip source=row.source />
                </span>
            </button>
            {mend}
            {muted.then(|| view! { <small class="off">"MUTED"</small> })}
        </div>
    }
}

/// What lies on the way of a row: when it comes, how long it waits, its devices,
/// and the word that goes along all ways at the same moment.
fn view_way(desk: &Desk, row: &Row, group: &Group) -> impl IntoView + use<> {
    let place = expect_context::<Place>();
    let middle = row.middle();
    let first = row.first();
    let enter = view! {
        <i class="enter" class:mut=row.muted style:left=format!("{:.2}%", row.enter) style:top=format!("{middle:.2}%")></i>
    };
    if row.muted {
        return enter.into_any();
    }
    let moves = !group.muted;
    let say = |from: f64, to: f64, class: &'static str, words: String| {
        // Where there is no room it is in the source's own view.
        (to - from > 11.0).then(|| {
            view! {
                <span
                    class=format!("what {class}")
                    style:left=format!("{from:.2}%")
                    style:width=format!("{:.2}%", to - from)
                    style:top=format!("{middle:.2}%")
                >
                    {words}
                </span>
            }
        })
    };
    let late =
        say(0.0, row.enter, "", format!("{:.0} ms neskôr", row.late)).filter(|_| row.late > 0.05);
    let waits = row.waits.and_then(|waits| {
        if waits < 0.0 {
            say(0.0, first, "bad", format!("o {:.0} ms neskoro!", -waits))
        } else {
            say(row.enter, first, "", format!("čaká {waits:.0} ms"))
        }
    });
    let id = desk.strips[row.strip].id.clone();
    let blocks = row.blocks.iter().map(|block| {
        let (step, id) = (Step::Device(block.id.clone()), id.clone());
        view_block(desk, block, middle, "", move |_| {
            place.open(&id, step.clone())
        })
    });
    let going = [
        ("--y", middle),
        ("--to", group.middle),
        ("--bend", row.bend),
        ("--join", group.join),
    ];
    let going = going
        .map(|(name, value)| format!("{name}:{value:.2}"))
        .join(";");
    let hidden = (moves && row.late > 0.05).then(|| {
        view! {
            <span class="veil" style:clip-path=format!("inset(0 {:.2}% 0 0)", 100.0 - row.enter)>
                <i class="word ghost" style=going.clone()></i>
            </span>
        }
    });
    view! {
        {late} {waits}
        {hidden}
        {moves
            .then(|| {
                view! {
                    <span class="veil" style:clip-path=format!("inset(0 0 0 {:.2}%)", row.enter)>
                        <i class="word" style=going></i>
                    </span>
                }
            })}
        {enter}
        {blocks.collect_view()}
    }
    .into_any()
}

/// Whether it is told how much the device lowers the sound: an equaliser has no
/// such number, nor has an engine before 0.9.
pub fn lowers(insert: &InsertView) -> bool {
    insert.site().is_some() && !matches!(insert, InsertView::Equaliser { .. })
}

/// A device: its name, what it takes, and what it does right now.
fn view_block<O: Fn(leptos::ev::MouseEvent) + 'static>(
    desk: &Desk,
    block: &Block,
    top: f64,
    class: &'static str,
    open: O,
) -> impl IntoView + use<O> {
    let link = expect_context::<Link>();
    let nth = desk.all_inserts().position(|(id, _)| id == block.id);
    let ours = matches!(
        desk.inserts(&block.id.at).get(block.id.nth),
        Some(insert) if lowers(insert)
    );
    let down = (ours && class == "big").then(|| {
        let db = move || {
            let lowers = link
                .values
                .with(|v| v.inserts.get(nth?).map(|i| i.lowers_db));
            number(f64::from(lowers.unwrap_or(0.0)))
        };
        view! { <b>{db}" dB"</b> }
    });
    let how = match block.doing {
        Doing::Works => format!("{:.0} ms", block.ms),
        Doing::Out => "OFF".into(),
        Doing::Starts => "STARTS".into(),
        Doing::Fails => "FAILS".into(),
        Doing::Rests => "\u{2212}".into(),
    };
    let state = match block.doing {
        Doing::Works => "",
        Doing::Out | Doing::Rests => "out",
        Doing::Starts | Doing::Fails => "fails",
    };
    let zero = if block.ms > 0.0 { "" } else { "zero" };
    view! {
        <button
            class=format!("dev {class} {state} {zero}")
            title=format!("{}, {}", block.name, ms(block.ms))
            style:left=format!("{:.2}%", block.left)
            style:width=format!("{:.2}%", block.wide)
            style:top=format!("{top:.2}%")
            on:click=open
        >
            {block.name.clone()}
            <small>{how}</small>
            {down}
        </button>
    }
}

/// What everybody hears.
#[component]
fn Stream() -> impl IntoView {
    let link = expect_context::<Link>();
    let place = expect_context::<Place>();
    let (on, listen) = listening(Listen::Stream);
    let side = move |nth: usize| {
        Signal::derive(move || {
            let sound = link.values.with(|values| values.stream.sound);
            // While nothing sounds there are zeros, which would be full scale.
            let silent = sound == sx_proto::SoundValues::default();
            [if silent { SILENCE_DB } else { sound.peak[nth] }; 2]
        })
    };
    let of = move |pick: fn(&sx_proto::StreamValues) -> Option<f32>| {
        let value = link.values.with(|values| pick(&values.stream));
        value.map_or("-".into(), |value| number(f64::from(value)))
    };
    view! {
        <aside class="stream" aria-label="Stream">
            <b>"STREAM"</b>
            <span
                class="lufs"
                class:fine=move || stream_loud(link).is_some_and(|loud| on_target(loud, place.aim.get()))
                data-testid="stream"
            >
                {move || stream_loud(link).map_or("\u{2212}\u{221e}".into(), number)}
            </span>
            <small title=words::TARGET>
                "LUFS za 3 s" <br /> {move || format!("cieľ \u{2212}{}", place.aim.get().lufs().abs())}
            </small>
            <span class="tall">
                <Upright peak=side(0) />
                <Upright peak=side(1) />
            </span>
            <div class="pair" title="Hlasitosť od začiatku merania">
                "In all" <b data-testid="integrated">{move || of(|s| s.integrated)}</b>
            </div>
            <div class="pair" title="Najvyššia špička od začiatku merania, dBTP">
                "Peak" <b>{move || of(|s| s.true_peak)}</b>
            </div>
            <div class="pair" title=words::LIMITER>
                "Limiter" <b>{move || number(f64::from(link.values.with(|v| v.stream.limiter_db)))}</b>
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
            <button
                class="ws-key"
                title="Začne merať hlasitosť odznova"
                on:click=move |_| link.ask(Command::MeasureAgain)
            >
                "MEASURE"
            </button>
        </aside>
    }
}

/// The level behind the first `behind` devices at `at`.
pub fn level(desk: &Desk, at: &At, behind: usize) -> Signal<[f32; 2]> {
    let link = expect_context::<Link>();
    let told = told(desk, at, behind);
    Signal::derive(move || {
        let level = link.values.with(|values| Some(told?.level(values)));
        level.unwrap_or([SILENCE_DB; 2])
    })
}
