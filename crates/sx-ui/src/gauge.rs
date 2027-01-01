//! How strongly a sound comes to its devices: the spring between the point they
//! were tuned for and what comes, as fohmixer draws it for the loudness.

use leptos::prelude::*;
use sx_proto::{Command, Fader, State, Status, StripView, Values};
use wstack_look::Scale;
use wstack_look::page::Level;

use crate::link::Link;
use crate::logic::input::{FINE, Input, along, arriving, lately, signed, spring, told};
use crate::logic::mix::{Held, Hold, hold, kept_silent};
use crate::logic::words;

/// The trim of the source that a strip is heard from.
pub fn trim_of(link: Link, strip: &StripView) -> f64 {
    link.state.with(|state| {
        let source = strip.sources.get(state.chosen(strip));
        source.map_or(0.0, |source| state.trim_db(&strip.id, source))
    })
}

/// Why a strip that nobody muted is silent in the stream.
pub fn kept(link: Link, strip: StripView) -> Memo<Option<String>> {
    Memo::new(move |_| {
        link.status.with(|status| {
            link.state
                .with(|state| kept_silent(status.as_ref(), state, &strip))
        })
    })
}

/// Beside the name of a strip that is kept silent: that it is, and why.
#[component]
pub fn Silent(why: Memo<Option<String>>) -> impl IntoView {
    move || {
        why.get().map(|why| {
            view! { <small class="no" title=words::silent_in_stream(&why)>"SILENT"</small> }
        })
    }
}

/// What AUTO adds to the trim of the strip `nth` right now; nothing while it is
/// off.
pub fn auto_of(link: Link, nth: usize, strip: &StripView) -> Option<f64> {
    let on = |state: &State| state.strips.get(&strip.id).is_some_and(|set| set.auto);
    let adds = |values: &Values| values.strips.get(nth).map(|strip| f64::from(strip.auto_db));
    link.state
        .with(on)
        .then(|| link.values.with(adds).unwrap_or_default())
}

/// What a decision about the strip `nth` rests on. It changes every other
/// second.
pub fn strip_lately(link: Link, nth: usize, strip: &StripView) -> Input {
    let was = link
        .history
        .with(|history| history.strips.get(nth).and_then(lately));
    let point = link
        .state
        .with(|state| state.strips.get(&strip.id)?.point_lufs);
    let auto = auto_of(link, nth, strip);
    let gain = trim_of(link, strip) + auto.unwrap_or_default();
    Input {
        now: None,
        lately: was.map(|was| was + gain),
        point,
        auto,
        alone: link
            .values
            .with(|values| values.strips.get(nth).is_some_and(|strip| strip.alone)),
        led_by_hall: strip.led_by_hall,
        cut: is_cut(link, nth, strip),
        untold: link.is_older(),
    }
}

/// Whether the source that the strip `nth` is heard from came with more than fits
/// in the last minute.
fn is_cut(link: Link, nth: usize, strip: &StripView) -> bool {
    let source = link.state.with(|state| state.chosen(strip));
    let cut = |status: &Status| status.cut.get(nth)?.get(source).copied();
    link.status
        .with(|status| status.as_ref().and_then(cut))
        .unwrap_or_default()
}

/// The strip `nth` as it is heard now.
pub fn strip_input(link: Link, nth: usize, strip: &StripView) -> Signal<Input> {
    let strip = strip.clone();
    let was = Memo::new(move |_| strip_lately(link, nth, &strip));
    Signal::derive(move || {
        let voice = link
            .values
            .with(|values| values.strips.get(nth).and_then(|s| s.sound.input.voice));
        Input {
            now: told(voice),
            ..was.get()
        }
    })
}

/// The submaster `nth` with the id `id`, as all of it comes to its devices.
pub fn group_input(link: Link, nth: usize, id: String) -> Signal<Input> {
    let of = Fader::Submaster(id.clone());
    let led_by_hall = Memo::new(move |_| link.desk.with(|desk| desk.is_led_by_hall(&of)));
    let was = Memo::new(move |_| Input {
        now: None,
        lately: link
            .history
            .with(|history| history.submasters.get(nth).and_then(lately)),
        point: link
            .state
            .with(|state| state.submasters.get(&id)?.point_lufs),
        led_by_hall: led_by_hall.get(),
        untold: link.is_older(),
        ..Input::default()
    });
    Signal::derive(move || {
        let voice = link
            .values
            .with(|values| values.submasters.get(nth).and_then(|s| s.input.voice));
        Input {
            now: told(voice),
            ..was.get()
        }
    })
}

/// What HOLD does with those who speak; nothing where it does not exist.
pub fn held(link: Link) -> Memo<Option<Held>> {
    Memo::new(move |_| {
        link.server.with(|server| {
            link.desk.with(|desk| {
                link.state
                    .with(|state| link.values.with(|values| hold(server, desk, state, values)))
            })
        })
    })
}

/// What HOLD adds before the devices of the submaster `nth`, beside its name;
/// nothing where it adds nothing.
#[component]
pub fn Lead(nth: usize) -> impl IntoView {
    let held = held(expect_context::<Link>());
    let adds = Memo::new(move |_| {
        let held = held.get().filter(|held| held.nth == nth)?;
        (held.does != Hold::Off || held.adds != 0.0).then(|| signed(held.adds))
    });
    move || {
        adds.get().map(|adds| {
            view! { <small class="auto" title=words::HOLD data-testid="lead">{format!("HOLD {adds} dB")}</small> }
        })
    }
}

/// Whether what comes now is at its point.
pub fn is_fine(input: &Input) -> bool {
    input.off_now().is_some_and(|off| off.abs() <= FINE)
}

/// The spring. Without a point there is none.
#[component]
pub fn Spring(input: Signal<Input>) -> impl IntoView {
    let known = Memo::new(move |_| input.with(|input| input.point.is_some()));
    let off = move || input.with(Input::off_now);
    let coil = move || off().map(spring).unwrap_or_default();
    let mark = move || off().map_or_else(|| "0".into(), |off| format!("{:.2}", along(off)));
    let line = |at: f64, class: &'static str| {
        let at = format!("{:.2}", along(at));
        view! { <line class=class x1=at.clone() x2=at y1="0" y2="100"></line> }
    };
    view! {
        <Show when=move || known.get()>
            <svg
                class="spring"
                class:fine=move || input.with(is_fine)
                viewBox="0 0 100 100"
                preserveAspectRatio="none"
                aria-hidden="true"
            >
                <rect class="zone" x=along(-FINE) width=along(FINE) - along(-FINE) y="0" height="100"></rect>
                {line(-12.0, "grid")}
                {line(-6.0, "grid")}
                {line(6.0, "grid")}
                {line(0.0, "point")}
                <Show when=move || off().is_some()>
                    <polyline class="coil" points=coil></polyline>
                    <line class="mark" x1=mark x2=mark y1="24" y2="76"></line>
                </Show>
            </svg>
        </Show>
    }
}

/// What comes in of the source `source` of the strip `strip` right now, muted
/// or not: whoever opens a sound sees before that it is there. Its highest value
/// has no mark, which would look like the point beside it.
#[component]
pub fn Arriving(strip: usize, source: usize) -> impl IntoView {
    const SHOWN: Scale = Scale::even(-60.0, 0.0);
    let link = expect_context::<Link>();
    let peak = Memo::new(move |_| link.values.with(|values| arriving(values, strip, source)));
    view! { <Level scale=SHOWN value=peak lying=true /> }
}

/// By how much the input is to change, in dB, when the sound was off its point
/// lately and AUTO does not bring it there; and what does it. Nothing while the
/// strip is kept silent: it is another sound then.
pub fn mending(
    link: Link,
    strip: StripView,
    input: Signal<Input>,
) -> (Memo<Option<f64>>, impl Fn() + Copy + 'static) {
    let kept = kept(link, strip.clone());
    let strip = StoredValue::new(strip);
    let mended = Memo::new(move |_| {
        let input = input.get();
        if !input.needs_hand() || kept.with(Option::is_some) {
            return None;
        }
        let trim = strip.with_value(|strip| trim_of(link, strip));
        let mended = input.mended(trim)?;
        // At the end of what can be trimmed there is nothing left to do.
        ((mended - trim).abs() >= 0.1).then_some((mended, mended - trim))
    });
    let mend = move || {
        let Some((db, _)) = mended.get_untracked() else {
            return;
        };
        let source = strip.with_value(|strip| {
            let nth = link.state.with_untracked(|state| state.chosen(strip));
            let source = strip.sources.get(nth)?.id.clone();
            Some((strip.id.clone(), source))
        });
        if let Some((strip, source)) = source {
            link.ask(Command::Trim { strip, source, db });
        }
    };
    (Memo::new(move |_| mended.get().map(|(_, by)| by)), mend)
}

/// Brings the sound to its point, when it was off it lately and AUTO does not.
/// Where the hall sets the strength there is nothing to bring back.
#[component]
pub fn Mend(strip: StripView, input: Signal<Input>, #[prop(optional)] long: bool) -> impl IntoView {
    let link = expect_context::<Link>();
    let name = strip.name.clone();
    let is_led = strip.led_by_hall;
    let (by, mend) = mending(link, strip, input);
    if is_led {
        return view! { <small class="auto" title=words::LED_BY_HALL>"HALL"</small> }.into_any();
    }
    let key = move || {
        by.get().map(|by| {
            let text = if long {
                format!("SET INPUT {} dB", signed(by))
            } else {
                signed(by)
            };
            view! {
                <button
                    class=if long { "ws-key go" } else { "fix" }
                    aria-label=format!("Set the input of {name} by {} dB", signed(by))
                    on:click=move |_| mend()
                >
                    {text}
                </button>
            }
        })
    };
    key.into_any()
}
