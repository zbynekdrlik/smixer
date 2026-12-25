//! A device of ours: a picture of what it does, what it does right now, and
//! its settings.

use leptos::prelude::*;
use sx_proto::{Command, Desk, DeviceSettings, InsertId, InsertView};

use crate::below::Lowers;
use crate::control::{Held, Turn};
use crate::link::Link;
use crate::logic::knobs::{PICTURE, across, curve, knobs, turned};
use crate::logic::{device, named};

/// The device `insert`; `key` is the name of what steers it, if something
/// does.
pub fn view_device(desk: &Desk, id: InsertId, insert: &InsertView, key: Option<String>) -> AnyView {
    let link = expect_context::<Link>();
    let name = named(insert);
    let Some(site) = insert.site() else {
        // An engine before 0.9.
        return view! {
            <div class="card">
                <h3>{name}</h3>
                <p>"The engine that runs is older than the page and does not tell its settings."</p>
            </div>
        }
        .into_any();
    };
    let nth = desk.all_inserts().position(|(at, _)| at == id);
    let values = Memo::new(move |_| link.values.with(|values| values.inserts.get(nth?).copied()));
    let told = {
        let (id, insert, site) = (id.clone(), insert.clone(), site.clone());
        Signal::derive(move || {
            let set = link.state.with(|state| device(state, &id, &insert));
            set.unwrap_or_else(|| (site.clone(), true))
        })
    };
    let held = Held::new(link, told, move |(settings, on)| Command::Device {
        insert: id.clone(),
        settings,
        on,
    });
    let on = Memo::new(move |_| held.shown().1);
    let switch = move |_| {
        let (settings, on) = held.now();
        held.set((settings, !on));
    };

    let turns = (0..knobs(&site).len()).map(|nth| {
        let knob = Memo::new(move |_| knobs(&held.shown().0).swap_remove(nth));
        let set = move |value| {
            let (settings, on) = held.now();
            held.set((turned(&settings, nth, value), on));
        };
        view! { <Turn knob=knob.into() set=set /> }
    });
    let turns = turns.collect_view();
    let lowers = (!matches!(site, DeviceSettings::Equaliser(_))).then(|| {
        let db = Signal::derive(move || values.get().map_or(0.0, |values| values.lowers_db));
        view! { <Lowers db=db /> }
    });

    let rate = desk.rate;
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
        let (_, on) = held.now();
        held.set((site.clone(), on));
    };
    let steered = key.filter(|_| matches!(insert, InsertView::Gate { keyed: true, .. }));
    view! {
        <div class="card" class:off=move || !on.get() data-testid="device">
            <h3>
                {name}
                <button
                    class="power"
                    class:on=on
                    aria-pressed=move || on.get().to_string()
                    aria-label=format!("{name} on")
                    on:click=switch
                >
                    "I/O"
                </button>
            </h3>
            <svg class="curve" viewBox=format!("0 0 {} {}", PICTURE.0, PICTURE.1) preserveAspectRatio="none" aria-hidden="true">
                <path class="rest" d=move || picture.get().rest></path>
                {now}
                <path class="line" d=move || picture.get().line></path>
            </svg>
            {lowers}
            {turns}
            {steered.map(|key| view! { <p>{format!("{key} steers it.")}</p> })}
            <Show when=move || changed.get()>
                <button class="b" title="Back to what the site file says" on:click=reset.clone()>
                    "RESET"
                </button>
            </Show>
        </div>
    }
    .into_any()
}
