//! Saving how the sound is tuned, and hearing what was saved beside what is set
//! now.

use leptos::prelude::*;
use sx_proto::{Command, TuningStatus};
use web_sys::js_sys::Date;
use wstack_look::page::Careful;

use crate::link::Link;
use crate::logic::master::learns;
use crate::logic::words;

/// How it is with the saved tuning, as every part of the page sees it.
pub fn tuning(link: Link) -> Memo<TuningStatus> {
    Memo::new(move |_| {
        link.status
            .with(|status| {
                let status = status.as_ref();
                status.and_then(|status| status.tuning.clone())
            })
            .unwrap_or_default()
    })
}

/// A time in seconds since 1970, as it is here, in words.
pub fn at_time(seconds: u64) -> String {
    let at = Date::new(&(seconds as f64 * 1_000.0).into());
    words::when(
        at.get_date(),
        at.get_month() + 1,
        at.get_hours(),
        at.get_minutes(),
    )
}

/// Whether plug-ins learn: until they have, nothing is saved or compared.
pub fn learning(link: Link) -> Memo<bool> {
    Memo::new(move |_| {
        link.status
            .with(|status| status.as_ref().is_some_and(|it| learns(&it.lessons)))
    })
}

/// Whether the engine can save, compare and hold an input: one from before 0.11
/// cannot.
pub fn can_tune(link: Link) -> Memo<bool> {
    Memo::new(move |_| {
        link.status
            .with(|status| status.as_ref().is_some_and(|it| it.tuning.is_some()))
    })
}

/// The two keys in the bar at the top. An engine that cannot save has none.
#[component]
pub fn CompareKeys() -> impl IntoView {
    let link = expect_context::<Link>();
    let now = tuning(link);
    let can = can_tune(link);
    let learning = learning(link);
    let busy = |now: &TuningStatus| now.is_saved || now.is_coming;
    // What is saved already is not saved again.
    let no_save = Memo::new(move |_| {
        let is_done = |now: &TuningStatus| now.saved_at.is_some() && !now.differs;
        learning.get() || now.with(|now| busy(now) || is_done(now))
    });
    // The first time there is nothing to lose.
    let over_old = Memo::new(move |_| !no_save.get() && now.with(|now| now.saved_at.is_some()));
    let save = move || link.ask_for_all(Command::SaveTuning);
    let saved = move || now.with(|now| now.is_saved);
    // While it is loaded, the key calls it off.
    let compare = move |_| {
        link.ask_for_all(Command::Compare {
            saved: !now.with_untracked(busy),
        });
    };
    let no_compare = move || {
        learning.get() || now.with(|now| !busy(now) && (now.saved_at.is_none() || !now.differs))
    };
    view! {
        <Show when=move || can.get()>
            {move || match over_old.get() {
                true => {
                    view! { <Careful label="SAVE" sure="OVER THE OLD ONE: SURE?" press=save /> }
                        .into_any()
                }
                false => {
                    view! {
                        <button class="ws-key" title=words::SAVE disabled=no_save on:click=move |_| save()>
                            "SAVE"
                        </button>
                    }
                        .into_any()
                }
            }}
            <button
                class="ws-key compare"
                class:ws-on=saved
                aria-pressed=move || saved().to_string()
                disabled=no_compare
                title=words::COMPARE
                on:click=compare
            >
                {move || now.with(|now| match (now.is_coming, now.is_saved) {
                    (true, _) => "COMPARE: LOADING",
                    (false, true) if now.is_learned => "COMPARE: LEARNED",
                    (false, true) => "COMPARE: SAVED",
                    (false, false) => "COMPARE: NOW",
                })}
            </button>
        </Show>
    }
}

/// While the saved tuning is heard, or about to be: what that means, and the
/// ways out.
#[component]
pub fn SavedLine() -> impl IntoView {
    let link = expect_context::<Link>();
    let now = tuning(link);
    let coming = Memo::new(move |_| now.with(|now| now.is_coming));
    let heard = Memo::new(move |_| now.with(|now| now.is_saved.then_some(now.saved_at).flatten()));
    let learned = Memo::new(move |_| now.with(|now| now.is_learned));
    let back = move |_| link.ask_for_all(Command::Compare { saved: false });
    move || {
        if coming.get() {
            let line = view! {
                <div class="saved" data-testid="saved"><p role="status">{words::COMPARE_COMES}</p></div>
            };
            return Some(line.into_any());
        }
        let at = at_time(heard.get()?);
        let learned = learned.get();
        let line = view! {
            <div class="saved" data-testid="saved">
                <p role="status">{words::hears_saved(&at, learned)}</p>
                <button class="ws-key go" on:click=back>"BACK TO NOW"</button>
                <button
                    class="ws-key"
                    title=words::USE
                    on:click=move |_| link.ask_for_all(Command::UseSaved)
                >
                    {if learned { "USE WHAT THEY LEARNED" } else { "USE THE SAVED ONE" }}
                </button>
            </div>
        };
        Some(line.into_any())
    }
}
