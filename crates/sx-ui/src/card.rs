//! A device of ours: a picture of what it does, what it does right now, and
//! its settings.

use leptos::prelude::*;
use sx_proto::{Command, DeviceSettings, InsertId, InsertView};
use wstack_look::page::Turn;

use crate::control::asked;
use crate::link::Link;
use crate::logic::knobs::{PICTURE, across, curve, knobs, turned};
use crate::logic::{device, named};
use crate::source::Power;

/// The device `insert`, the `nth` of all inserts.
#[component]
pub fn Device(id: InsertId, insert: InsertView, nth: Option<usize>, rate: u32) -> impl IntoView {
    let link = expect_context::<Link>();
    let name = named(&insert);
    let Some(site) = insert.site() else {
        // An engine before 0.9.
        return view! {
            <h3>{name}</h3>
            <p>"The engine that runs is older than the page and does not tell its settings."</p>
        }
        .into_any();
    };
    let values = Memo::new(move |_| link.values.with(|values| values.inserts.get(nth?).copied()));
    let told = {
        let (id, insert, site) = (id.clone(), insert.clone(), site.clone());
        Signal::derive(move || {
            let set = link.state.with(|state| device(state, &id, &insert));
            set.unwrap_or_else(|| (site.clone(), true))
        })
    };
    let held = asked(link, told, move |(settings, on)| Command::Device {
        insert: id.clone(),
        settings,
        on,
    });
    let on = Memo::new(move |_| held.shown().1);
    let switch = move || {
        let (settings, on) = untrack(|| held.shown());
        held.set((settings, !on));
    };

    let turns = knobs(&site).into_iter().enumerate().map(|(nth, knob)| {
        let value = Memo::new(move |_| knobs(&held.shown().0)[nth].value);
        let set = move |value| {
            let (settings, on) = untrack(|| held.shown());
            held.set((turned(&settings, nth, value), on));
        };
        view! { <Turn label=knob.label setting=knob.setting value=value set=set /> }
    });
    let turns = turns.collect_view();
    let lowers = (!matches!(site, DeviceSettings::Equaliser(_))).then(|| {
        let db = Signal::derive(move || values.get().map_or(0.0, |values| values.lowers_db));
        view! { <Lowers db=db /> }
    });

    let picture = Memo::new(move |_| curve(&held.shown().0, rate));
    // Where the sound is right now, for a device that goes by its own level.
    let by_level = match &site {
        DeviceSettings::Gate(gate) => !gate.keyed,
        DeviceSettings::Compressor(_) => true,
        DeviceSettings::Equaliser(_) => false,
    };
    let now = by_level.then(|| {
        let at = move || {
            let [left, right] = values.get()?.before;
            Some(format!("{:.1}", across(left.max(right))))
        };
        view! { <line class="now" x1=at x2=at y1="0" y2=PICTURE.1></line> }
    });
    let changed = Memo::new({
        let site = site.clone();
        move |_| held.shown().0 != site
    });
    let reset = move |_| {
        let (_, on) = untrack(|| held.shown());
        held.set((site.clone(), on));
    };
    view! {
        <h3 data-testid="device">
            {name}
            <Show when=move || changed.get()>
                <button class="ws-key" title="Back to what the site file says" on:click=reset.clone()>
                    "RESET"
                </button>
            </Show>
            <Power on=on name=name press=switch />
        </h3>
        <div class="set" class:off=move || !on.get()>
            <svg class="curve" viewBox=format!("0 0 {} {}", PICTURE.0, PICTURE.1) preserveAspectRatio="none" aria-hidden="true">
                <path class="rest" d=move || picture.get().rest></path>
                {now}
                <path class="line" d=move || picture.get().line></path>
            </svg>
            {lowers}
            <div class="turns">{turns}</div>
        </div>
    }
    .into_any()
}

/// How much a device lowers the sound.
#[component]
fn Lowers(db: Signal<f32>) -> impl IntoView {
    let wide = move || format!("scaleX({:.3})", (-db.get() / 24.0).clamp(0.0, 1.0));
    view! {
        <div class="line lowers">
            "Lowers" <span class="meter"><span style:transform=wide></span></span>
            <strong>{move || format!("{:.1} dB", -db.get() + 0.0)}</strong>
        </div>
    }
}
