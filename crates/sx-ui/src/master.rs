//! The mastering of a group on one page: how its sounds come, what its plug-ins
//! do to them, what they learned from, and how loud it leaves.

use leptos::prelude::*;
use leptos::web_sys;
use sx_proto::{
    ChainState, Change, Command, Desk, LessonState, Listen, Place as At, PluginStatus,
    SpectrumValues, StripView, SubmasterView,
};

use crate::app::{Place, Step, View, stream_loud};
use crate::compare::{at_time, learning, tuning};
use crate::control::{Headphones, listening};
use crate::gauge::{Lead, Mend, Silent, Spring, auto_of, group_input, is_fine, kept, strip_input};
use crate::link::Link;
use crate::logic::input::{Input, now as strength_now, number, on_target, signed, told};
use crate::logic::master::{Card, Kind, Lately, cards, group, groups, height, lesson, progress};
use crate::logic::{arrives, chain, late_ms_of, spectrum, words};
use crate::source::Power;
use crate::window::{Opened, SmallWindow};

/// The loudness is noted so often, in milliseconds.
const NOTED_MS: f64 = 250.0;
/// So many bands has a spectrum.
const BANDS: usize = 57;

#[component]
pub fn Master() -> impl IntoView {
    let link = expect_context::<Link>();
    let place = expect_context::<Place>();
    // Everything is made anew only when the mixer has another shape, or another
    // group is chosen.
    move || {
        let asked = place.group.get();
        link.desk.with(|desk| {
            // Before the engine has told it there is nothing to say.
            if desk.submasters.is_empty() {
                return None;
            }
            Some(match group(desk, asked.as_deref()) {
                Some((nth, group)) => view_group(desk, nth, group).into_any(),
                None => view! { <p class="pan">{words::NO_PLUGINS}</p> }.into_any(),
            })
        })
    }
}

fn view_group(desk: &Desk, nth: usize, group: &SubmasterView) -> impl IntoView + use<> {
    let link = expect_context::<Link>();
    let place = expect_context::<Place>();
    let tabs = groups(desk).into_iter().map(|other| {
        let (id, name) = {
            let group = &desk.submasters[other];
            (group.id.clone(), group.name.clone())
        };
        view! {
            <button
                class=format!("tab c{}", other % 6)
                class:on=other == nth
                aria-pressed=(other == nth).to_string()
                on:click=move |_| place.group.set(Some(id.clone()))
            >
                {name}
            </button>
        }
    });
    let cards = cards(desk, nth);
    let learners = StoredValue::new(cards.clone());
    let busy = busy(link);
    let ready = Memo::new(move |_| learners.with_value(|cards| can_learn(link, cards).is_empty()));
    let learn_all = move |_| {
        let plugins = learners.with_value(|cards| can_learn(link, cards));
        link.ask_for_all(Command::Learn { plugins });
    };
    let compared = (!group.inserts.is_empty()).then(|| {
        let at = At::Submaster(group.id.clone());
        view! { <Alike at=at name=group.name.clone() long=true /> }
    });
    let strips = desk.strips.iter().enumerate();
    let strips = strips.filter(|(_, strip)| strip.submaster == group.id);
    let strips = strips.map(|(nth, strip)| view_input(nth, strip));
    let rows = view! {
        {strips.collect_view()}
        {view_all(nth, group)}
    };
    let is_seen = seen();
    let cards = cards.into_iter().map(|card| view_card(card, is_seen));
    view! {
        <section class=format!("master c{}", nth % 6) aria-label=format!("Mastering of {}", group.name)>
            <div class="bar">
                <nav class="tabs" aria-label="Groups">{tabs.collect_view()}</nav>
                {compared}
                <button
                    class="ws-key go"
                    title=words::LEARN_ALL
                    disabled=move || busy.get() || ready.get()
                    on:click=learn_all
                >
                    "LEARN ALL"
                </button>
            </div>
            <Lessons />
            <div class="pan inputs">
                <h3>"Vstupy"</h3>
                {rows}
            </div>
            {(!group.inserts.is_empty()).then(|| view! { <Spectrum nth=nth /> })}
            <Loudness nth=nth />
            <div class="cards">{cards.collect_view()}</div>
            <p class="about-cards">{words::MASTER}</p>
        </section>
    }
}

/// Those of `cards` that can learn right now.
fn can_learn(link: Link, cards: &[Card]) -> Vec<sx_proto::PluginId> {
    let can = |card: &&Card| {
        plugin(link, card).is_some_and(|(state, it)| state != ChainState::Failed && it.can_learn)
    };
    let cards = cards.iter().filter(can);
    cards.map(|card| card.plugin.clone()).collect()
}

/// Whether plug-ins learn or the saved tuning is heard: then nobody begins to
/// learn.
fn busy(link: Link) -> Memo<bool> {
    let (learning, tuning) = (learning(link), tuning(link));
    Memo::new(move |_| learning.get() || tuning.with(|it| it.is_saved || it.is_coming))
}

/// How the chain of a plug-in is, and what is known of the plug-in.
fn plugin(link: Link, card: &Card) -> Option<(ChainState, PluginStatus)> {
    link.status.with(|status| {
        let chain = chain(status.as_ref()?, &card.plugin.insert)?;
        let known = chain.plugins.get(card.plugin.plugin)?;
        Some((chain.state, known.clone()))
    })
}

/// Whether somebody can see the page at all: small pictures for nobody would
/// cost the mixing computer something all day.
fn seen() -> Memo<bool> {
    let is_seen = || !document().hidden();
    let now = RwSignal::new(is_seen());
    let told = window_event_listener_untyped("visibilitychange", move |_: web_sys::Event| {
        now.set(is_seen());
    });
    on_cleanup(move || told.remove());
    Memo::new(move |_| now.get())
}

/// Has the headphones hear a sound before its devices or behind them, equally
/// loud.
#[component]
fn Alike(at: At, name: String, #[prop(optional)] long: bool) -> impl IntoView {
    let key = |behind: bool, short: &'static str, words: &'static str| {
        let (on, press) = listening(Listen::Alike {
            at: at.clone(),
            behind,
        });
        let link = expect_context::<Link>();
        view! {
            <button
                class="ws-key"
                class:ws-on=on
                aria-pressed=move || on.get().to_string()
                aria-label=format!("Listen to {name} {}", words.to_lowercase())
                title=words::ALIKE
                disabled=move || link.is_older()
                on:click=press
            >
                {if long { words } else { short }}
            </button>
        }
    };
    let keys = view! {
        {key(false, "BEFORE", "WITHOUT DEVICES, AS LOUD")}
        {key(true, "BEHIND", "WITH DEVICES")}
    };
    view! { <span class="alike"><Headphones />{keys}</span> }
}

/// A source of the group: when it comes and how strong, each with the key that
/// mends it.
fn view_input(nth: usize, strip: &StripView) -> impl IntoView + use<> {
    let link = expect_context::<Link>();
    let place = expect_context::<Place>();
    let input = strip_input(link, nth, strip);
    let here = StoredValue::new(strip.clone());
    let kept = kept(link, strip.clone());
    let is_kept = Memo::new(move |_| kept.with(Option::is_some));
    let late = move || {
        let ms = here.with_value(|strip| {
            link.state
                .with(|state| late_ms_of(state, strip, state.chosen(strip)))
        });
        format!("{} ms", number(ms))
    };
    let silent = Memo::new(move |_| {
        here.with_value(|strip| {
            let chosen = link.state.with(|state| state.chosen(strip));
            let source = strip.sources.get(chosen);
            let there = link
                .status
                .with(|status| arrives(status.as_ref()?, source?));
            there == Some(false)
        })
    });
    let muted = Memo::new(move |_| {
        here.with_value(|strip| {
            link.state
                .with(|state| state.strips.get(&strip.id).is_some_and(|set| set.muted))
        })
    });
    // It rests while the strip is kept silent.
    let auto = move || {
        here.with_value(|strip| auto_of(link, nth, strip))
            .filter(|_| !is_kept.get())
    };
    let open = |step: Step| {
        let id = strip.id.clone();
        move |_| place.open(&id, step.clone())
    };
    let has_devices = {
        let mut sources = strip.sources.iter();
        !strip.inserts.is_empty() || sources.any(|source| !source.inserts.is_empty())
    };
    let alike = has_devices.then(|| {
        let at = At::Strip(strip.id.clone());
        view! { <Alike at=at name=strip.name.clone() /> }
    });
    view! {
        <div class="in" data-testid="input" class:mut=muted>
            <button class="nm" on:click=open(Step::Input) aria-label=format!("Input of {}", strip.name)>
                {strip.name.clone()}
                {move || {
                    let is_lost = silent.get() && !is_kept.get();
                    is_lost.then(|| view! { <small class="no">"NO SIGNAL"</small> })
                }}
                <Silent why=kept />
                {move || (muted.get() && !silent.get()).then(|| view! { <small>"MUTED"</small> })}
            </button>
            <button class="late-by" title="Koľko zdroj mešká, ako je to nastavené" on:click=open(Step::Sync)>
                "mešká "<b>{late}</b>
            </button>
            <Strength input=input />
            <span class="mend">
                {move || auto().map(|db| view! { <small class="auto">{format!("AUTO {}", signed(db))}</small> })}
                <Mend strip=strip.clone() input=input long=true />
            </span>
            {alike}
        </div>
    }
}

/// All of them together, as they come to the group's own devices.
fn view_all(nth: usize, group: &SubmasterView) -> impl IntoView + use<> {
    let link = expect_context::<Link>();
    let input = group_input(link, nth, group.id.clone());
    (!group.inserts.is_empty()).then(|| {
        view! {
            <div class="in all" data-testid="input">
                <strong>"SPOLU"</strong>
                <span class="late-by">"do efektov skupiny"</span>
                <Strength input=input />
                <span class="mend"><Lead nth=nth /></span>
            </div>
        }
    })
}

#[component]
fn Strength(input: Signal<Input>) -> impl IntoView {
    view! {
        <span class="strength">
            <b class:fine=move || input.with(is_fine)>{move || input.with(strength_now)}</b>
            <Spring input=input />
            {move || input.with(|input| input.point.is_none()).then(|| view! { <small>{words::NO_POINT}</small> })}
        </span>
    }
}

/// A picture of two lines, before the devices and behind them. Where somebody
/// points, what they say there stands in the place of the legend.
#[component]
fn Lines(
    title: &'static str,
    /// The levels written at the left, and where, in percent from above.
    levels: Vec<(f64, f64)>,
    /// What is written below, and where, in percent from the left.
    #[prop(optional)]
    below: Vec<(f64, &'static str)>,
    /// The line before the devices, 0, and behind them, 1.
    #[prop(into)]
    line: Callback<usize, String>,
    /// What both say, from 0 at the left to 1 at the right.
    #[prop(into)]
    says: Callback<f64, Option<String>>,
) -> impl IntoView {
    let pointed = RwSignal::new(None);
    let point = move |event: web_sys::PointerEvent| {
        let width = event_target::<web_sys::Element>(&event).client_width();
        pointed.set(Some(f64::from(event.offset_x()) / f64::from(width.max(1))));
    };
    let lines = levels.iter().map(|(_, at)| {
        let y = format!("{at:.2}");
        view! { <line class="grid" x1="0" x2="100" y1=y.clone() y2=y></line> }
    });
    let uprights = below.iter().map(|(at, _)| {
        let x = format!("{at:.2}");
        view! { <line class="grid" x1=x.clone() x2=x y1="0" y2="100"></line> }
    });
    let grid = view! { {lines.collect_view()}{uprights.collect_view()} };
    let labels = levels.iter().map(|(level, at)| {
        let level = number(*level).trim_end_matches(".0").to_owned();
        view! { <i style:top=format!("{at:.2}%")>{level}</i> }
    });
    let marks = below
        .iter()
        .map(|(at, mark)| view! { <i style:left=format!("{at:.2}%")>{*mark}</i> });
    let marks = (!below.is_empty()).then(|| {
        view! { <div class="marks" aria-hidden="true">{marks.collect_view()}</div> }
    });
    let cross = move || {
        let x = pointed.get().map(|at| format!("{:.2}", at * 100.0))?;
        Some(view! { <line class="cross" x1=x.clone() x2=x y1="0" y2="100"></line> })
    };
    view! {
        <h3>
            {title}
            <span class="legend">
                {move || match pointed.get().and_then(|at| says.run(at)) {
                    Some(said) => said.into_any(),
                    None => view! { <i class="before"></i>"pred" <i class="behind"></i>"po" }.into_any(),
                }}
            </span>
        </h3>
        <div
            class="scr"
            on:pointermove=point
            on:pointerdown=point
            on:pointerleave=move |_| pointed.set(None)
            on:pointercancel=move |_| pointed.set(None)
        >
            <svg viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">
                {grid}
                {cross}
                <path class="before" data-testid="before" d=move || line.run(0)></path>
                <path class="behind" data-testid="behind" d=move || line.run(1)></path>
            </svg>
            <span class="levels" aria-hidden="true">{labels.collect_view()}</span>
        </div>
        {marks}
    }
}

/// How strong the group's sound is by frequency, as it comes to its devices and
/// behind them.
#[component]
fn Spectrum(nth: usize) -> impl IntoView {
    let link = expect_context::<Link>();
    // Most of the values bring none.
    let now = RwSignal::new(SpectrumValues::default());
    Effect::new(move |_| {
        link.values.with(|values| {
            if let Some(spectrum) = values.spectra.iter().find(|it| it.of == nth) {
                now.set(spectrum.clone());
            } else if values.submasters.is_empty() {
                // Nothing sounds, or nobody knows.
                now.set(SpectrumValues::default());
            }
        });
    });
    let levels = [-24.0, -36.0, -48.0, -60.0].map(|db| (db, spectrum::height(db)));
    let marks = [(100.0, "100"), (1_000.0, "1 kHz"), (10_000.0, "10 kHz")];
    let marks = marks.map(|(hertz, mark)| (spectrum::across(hertz, BANDS), mark));
    let line = move |side| {
        now.with(|now| spectrum::line(if side == 0 { &now.before } else { &now.behind }))
    };
    // An older engine tells none.
    let is_told = Memo::new(move |_| now.with(|now| !now.before.is_empty()));
    view! {
        <Show when=move || is_told.get()>
            <div class="pan loud" data-testid="spectrum">
                <Lines
                    title="Spektrum teraz"
                    levels=levels.to_vec()
                    below=marks.to_vec()
                    line=line
                    says=move |at| now.with(|now| spectrum::says(now, at))
                />
            </div>
        </Show>
    }
}

/// How loud the group leaves its devices, and how loud it came to them, in the
/// last half minute.
#[component]
fn Loudness(nth: usize) -> impl IntoView {
    let link = expect_context::<Link>();
    let place = expect_context::<Place>();
    let lately = RwSignal::new(Lately::default());
    let last = StoredValue::new(0.0);
    Effect::new(move |_| {
        link.values.with(|values| {
            let Some(sound) = values.submasters.get(nth) else {
                return;
            };
            let at = window().performance().map_or(0.0, |clock| clock.now());
            if at - last.get_value() < NOTED_MS {
                return;
            }
            last.set_value(at);
            let loud = [sound.input.short_term, sound.loud.short_term].map(told);
            let [left, right] = sound.before.unwrap_or(sound.peak);
            lately.update(|lately| lately.add(at / 1_000.0, loud, f64::from(left.max(right))));
        });
    });
    let now = Memo::new(move |_| {
        link.values
            .with(|values| told(values.submasters.get(nth)?.loud.short_term))
    });
    let words = |value: Option<f64>| value.map_or("\u{2013}".into(), number);
    let stream = Memo::new(move |_| stream_loud(link));
    let is_on_target = move || {
        stream
            .get()
            .is_some_and(|loud| on_target(loud, place.aim.get()))
    };
    let levels = [-10.0, -20.0, -30.0, -40.0, -50.0].map(|lufs| (lufs, height(lufs)));
    view! {
        <div class="pan loud" data-testid="loudness">
            <Lines
                title="Hlasitosť za 30 s"
                levels=levels.to_vec()
                line=move |side| lately.with(|it| it.line(side))
                says=move |at| lately.with(|it| it.says(at))
            />
            <dl class="four">
                <div><dt>"Skupina von"</dt><dd data-testid="out">{move || words(now.get())} <small>"LUFS"</small></dd></div>
                <div><dt>"Zmena spolu"</dt><dd>{move || lately.with(Lately::added).map_or("\u{2013}".into(), signed)} <small>"dB"</small></dd></div>
                <div><dt>"Najvyššia špička"</dt><dd>{move || words(lately.with(Lately::peak))} <small>"dB"</small></dd></div>
                <div>
                    <dt>{move || format!("Stream, cieľ \u{2212}{}", place.aim.get().lufs().abs())}</dt>
                    <dd class:fine=is_on_target>{move || words(stream.get())} <small>"LUFS"</small></dd>
                </div>
            </dl>
        </div>
    }
}

/// In the other views, while plug-ins learn: why nothing can be saved, the way to
/// them, and the way out.
#[component]
pub fn LearnsLine() -> impl IntoView {
    let link = expect_context::<Link>();
    let place = expect_context::<Place>();
    let learning = learning(link);
    let is_elsewhere = move || learning.get() && place.view.get() != View::Master;
    view! {
        <Show when=is_elsewhere>
            <div class="lessons" data-testid="learns">
                <p role="status">{words::LEARNS_NOW}</p>
                <button class="ws-key go" on:click=move |_| place.view.set(View::Master)>"SHOW THEM"</button>
                <button
                    class="ws-key"
                    title=words::CANCEL
                    on:click=move |_| link.ask(Command::EndLearning { keep: false })
                >
                    "CANCEL"
                </button>
            </div>
        </Show>
    }
}

/// How it goes with those who learn, and what is to be done with what they
/// learned.
#[component]
fn Lessons() -> impl IntoView {
    let link = expect_context::<Link>();
    let lessons = Memo::new(move |_| {
        link.status.with(|status| {
            let status = status.as_ref();
            status.map(|it| it.lessons.clone()).unwrap_or_default()
        })
    });
    let learning = learning(link);
    let tuning = tuning(link);
    let is_any = Memo::new(move |_| {
        let is_learned = |state| state == LessonState::Learned;
        lessons.with(|all| all.iter().any(|it| is_learned(it.state)))
    });
    let is_heard = move || tuning.with(|now| now.is_saved || now.is_coming);
    let loses = Memo::new(move |_| tuning.with(|now| now.saved_at.is_some() && now.differs));
    let end = move |keep| move |_| link.ask(Command::EndLearning { keep });
    let keys = move || {
        if learning.get() {
            view! {
                <Show when=move || is_any.get()>
                    <button class="ws-key" on:click=end(true)>"ENOUGH, KEEP THESE"</button>
                </Show>
                <button class="ws-key" title=words::CANCEL on:click=end(false)>"CANCEL"</button>
            }
            .into_any()
        } else {
            view! {
                <Show when=move || is_any.get() && tuning.with(|now| now.is_learned)>
                    <button
                        class="ws-key go"
                        on:click=move |_| link.ask_for_all(Command::Compare { saved: true })
                    >
                        "HEAR IT IN THE STREAM"
                    </button>
                </Show>
                <button
                    class="ws-key"
                    title=move || if is_any.get() { words::LEAVE } else { words::NOTHING_LEARNED }
                    on:click=end(false)
                >
                    "LEAVE IT AS IT WAS"
                </button>
            }
            .into_any()
        }
    };
    view! {
        <Show when=move || lessons.with(|all| !all.is_empty()) && !is_heard()>
            <div class="lessons" data-testid="lessons">
                <p role="status">{move || lessons.with(|all| words::lessons(all, loses.get()))}</p>
                <Show when=move || learning.get()>
                    <progress max="100" value=move || format!("{:.0}", lessons.with(|all| progress(all)))></progress>
                </Show>
                {keys}
            </div>
        </Show>
    }
}

/// A plug-in: its switch, its window, what it does now, and what it learned
/// from.
fn view_card(card: Card, is_seen: Memo<bool>) -> impl IntoView {
    let link = expect_context::<Link>();
    let place = expect_context::<Place>();
    let kind = card.kind;
    let card = StoredValue::new(card);
    let known = Memo::new(move |_| card.with_value(|card| plugin(link, card)));
    let state = Memo::new(move |_| {
        link.status.with(|status| {
            card.with_value(|card| Some(chain(status.as_ref()?, &card.plugin.insert)?.state))
        })
    });
    let opened = card.with_value(|card| Opened {
        insert: card.plugin.insert.clone(),
        plugin: card.plugin.plugin,
        name: card.name.clone(),
    });
    let is_on = Memo::new(move |_| state.get().is_some_and(|state| state != ChainState::Off));
    let switch = move || {
        link.ask(Command::Plugins {
            insert: card.with_value(|card| card.plugin.insert.clone()),
            on: !is_on.get_untracked(),
        });
    };
    let usable =
        Memo::new(move |_| matches!(state.get(), Some(ChainState::Running | ChainState::Off)));
    let picture = {
        let opened = opened.clone();
        move || {
            if usable.get() && known.with(Option::is_none) {
                // An engine that does not tell of it would take a look at the
                // window for work in it.
                view! { <span>{words::NO_PICTURE}</span> }.into_any()
            } else if usable.get() && is_seen.get() {
                view! { <SmallWindow opened=opened.clone() /> }.into_any()
            } else {
                view! { <span>{words::PICTURE_COMES}</span> }.into_any()
            }
        }
    };
    let (name, whose, shares) =
        card.with_value(|card| (card.name.clone(), card.whose.clone(), card.shares));
    let title = format!("{name} of {whose}");
    let have_learn = format!("Have {title} learn");
    let lowers = if shares > 1 {
        "Stišujú spolu"
    } else {
        "Stišuje"
    };
    let input = of_lesson(link, card);
    let busy = busy(link);
    let tuning = tuning(link);
    let is_heard = Memo::new(move |_| tuning.with(|now| now.is_saved));
    let can_learn =
        Memo::new(move |_| known.with(|it| it.as_ref().is_some_and(|it| it.1.can_learn)));
    let learn = move |_| {
        link.ask_for_all(Command::Learn {
            plugins: vec![card.with_value(|card| card.plugin.clone())],
        });
    };
    let large = {
        let opened = opened.clone();
        move |_| place.window.set(Some(opened.clone()))
    };
    let said = move || {
        known.with(|known| {
            let known = known.as_ref().map(|(_, known)| known);
            let at = known.and_then(|it| Some(at_time(it.learned.as_ref()?.at)));
            words::learned(kind, known, at.as_deref(), input.with(|input| input.lately))
        })
    };
    let said = Memo::new(move |_| said());
    view! {
        <article class="card" aria-label=title.clone() class:off=move || !is_on.get()>
            <header>
                <h3>{words::kind(kind)}<small>{name.clone()} " · " {whose}</small></h3>
                <Power on=is_on name=title.clone() dead=Signal::derive(move || state.get().is_none()) press=switch />
            </header>
            <button
                class="shot"
                class:over=is_heard
                disabled=move || !usable.get()
                aria-label=format!("Open the window of {title}")
                on:click=large
            >
                {picture}
                {move || is_heard.get().then(|| view! { <em>{words::PICTURE_OF_NOW}</em> })}
            </button>
            {(kind != Kind::Equaliser).then(|| view_lowers(card, known, lowers))}
            <p class="learned" class:warns=move || !said.get().0 data-testid="learned">{move || said.get().1}</p>
            <Show when=move || input.with(|input| input.point.is_some())>
                <Spring input=input />
            </Show>
            {view_lesson(card)}
            <Show
                when=move || known.with(Option::is_none) || can_learn.get()
                fallback=|| view! { <p class="hint">{words::LEARNS_INSIDE}</p> }
            >
                <button
                    class="ws-key"
                    title=words::LEARN
                    aria-label=have_learn.clone()
                    disabled=move || busy.get() || !can_learn.get() || !usable.get()
                    on:click=learn
                >
                    "LEARN"
                </button>
            </Show>
        </article>
    }
}

/// What the sound of a plug-in is against what it learned from.
fn of_lesson(link: Link, card: StoredValue<Card>) -> Signal<Input> {
    let (strip, plugin_) = card.with_value(|card| (card.strip, card.plugin.clone()));
    let shown = link.desk.with_untracked(|desk| {
        let strip = strip.and_then(|nth| Some((nth, desk.strips.get(nth)?.clone())));
        strip.ok_or_else(|| {
            let is_it =
                |group: &SubmasterView| plugin_.insert.at == At::Submaster(group.id.clone());
            desk.submasters.iter().position(is_it).unwrap_or_default()
        })
    });
    let input = match shown {
        Ok((nth, strip)) => strip_input(link, nth, &strip),
        Err(nth) => {
            let id = link
                .desk
                .with_untracked(|desk| desk.submasters.get(nth).map(|it| it.id.clone()));
            group_input(link, nth, id.unwrap_or_default())
        }
    };
    Signal::derive(move || Input {
        point: card.with_value(|card| plugin(link, card)?.1.learned?.lufs),
        ..input.get()
    })
}

/// By how much it turns the sound down right now.
fn view_lowers(
    card: StoredValue<Card>,
    known: Memo<Option<(ChainState, PluginStatus)>>,
    label: &'static str,
) -> impl IntoView {
    let link = expect_context::<Link>();
    let nth = card.with_value(|card| card.nth);
    let db = Memo::new(move |_| {
        // An engine that knows nothing of it tells nothing here either.
        let runs = known.with(|it| matches!(it, Some((ChainState::Running, _))));
        let told = link
            .values
            .with(|values| values.inserts.get(nth).map(|it| it.lowers_db));
        told.filter(|_| runs).map(|db| f64::from(db).abs())
    });
    let wide = move || {
        format!(
            "scaleX({:.3})",
            (db.get().unwrap_or(0.0) / 24.0).clamp(0.0, 1.0)
        )
    };
    view! {
        <div class="line lowers" data-testid="lowers">
            {label}
            <span class="meter"><span style:transform=wide></span></span>
            <strong>{move || db.get().map_or("\u{2013}".into(), |db| format!("{db:.1} dB"))}</strong>
        </div>
    }
}

/// How its lesson goes, and what it has set anew.
fn view_lesson(card: StoredValue<Card>) -> impl IntoView {
    let link = expect_context::<Link>();
    let mine = Memo::new(move |_| {
        link.status.with(|status| {
            let lessons = &status.as_ref()?.lessons;
            card.with_value(|card| lesson(lessons, &card.plugin).cloned())
        })
    });
    let row = |change: &Change| {
        view! {
            <li><span>{change.title.clone()}</span> {change.from.clone()} " → " <b>{change.to.clone()}</b></li>
        }
    };
    move || {
        mine.get().map(|mine| {
            let changes: Vec<_> = mine.changes.iter().map(row).collect();
            view! {
                <div class="lesson" class:bad=mine.state == LessonState::Failed data-testid="lesson">
                    <p>{words::lesson(&mine)}</p>
                    <ul>{changes}</ul>
                </div>
            }
        })
    }
}
