//! The program itself: what is wrong, how it runs, and its own switches.

use leptos::prelude::*;
use sx_proto::Command;
use wstack_look::page::Careful;

use crate::link::Link;
use crate::logic::{for_time, plugins};

#[component]
pub fn Engine() -> impl IntoView {
    let link = expect_context::<Link>();
    let status = link.status;
    let problems = Memo::new(move |_| {
        status.with(|status| status.as_ref().map(|status| status.problems.clone()))
    });
    let power =
        Memo::new(move |_| status.with(|status| status.as_ref().map(|status| status.power)));
    let engine = Memo::new(move |_| link.server.with(|server| server.engine.clone()));
    let version = move || engine.with(|e| e.as_ref().map_or("-".into(), |e| e.version.clone()));
    let older = move || {
        engine.with(|e| {
            e.as_ref()
                .is_some_and(|e| e.version != env!("CARGO_PKG_VERSION"))
        })
    };
    let of = move |what: fn(&sx_proto::Status) -> String| {
        status.with(|status| status.as_ref().map_or("-".into(), what))
    };
    let clock = |status: &sx_proto::Status| {
        let clock = status.dante.as_ref().map(|dante| dante.clock);
        clock
            .map_or("-", |there| if there { "locked" } else { "missing" })
            .to_owned()
    };
    let running = move || {
        status.with(|status| match status {
            Some(status) => {
                let (run, all) = link.desk.with(|desk| plugins(desk, status));
                format!("{run} of {all} run")
            }
            None => "-".into(),
        })
    };
    view! {
        <section class="engine" aria-label="Engine">
            <div class="pan">
                <h3>"What is wrong"</h3>
                <ul class="problems" data-testid="problems">
                    {move || match problems.get() {
                        None => view! { <li>"The engine does not answer."</li> }.into_any(),
                        Some(problems) if problems.is_empty() => {
                            view! { <li>"Nothing."</li> }.into_any()
                        }
                        Some(problems) => {
                            let problems = problems.into_iter();
                            problems
                                .map(|problem| view! { <li>{problem}</li> })
                                .collect_view()
                                .into_any()
                        }
                    }}
                </ul>
            </div>
            <div class="pan">
                <h3>"The engine"</h3>
                <div class="line">"Version" <strong>{version}</strong></div>
                <div class="line">"Runs for" <strong>{move || of(|s| for_time(s.uptime_s))}</strong></div>
                <div class="line">"Clock" <strong>{move || of(clock)}</strong></div>
                <div class="line">"Plug-ins" <strong>{running}</strong></div>
                <div class="line">
                    "Lost frames" <strong>{move || of(|s| s.lost_frames.to_string())}</strong>
                </div>
                <Show when=older>
                    <Careful
                        label="CHANGE TO THE NEW VERSION"
                        sure="NO SOUND FOR A MOMENT: SURE?"
                        press=move || link.ask(Command::End)
                    />
                </Show>
                {move || {
                    power
                        .get()
                        .map(|on| {
                            if on {
                                view! {
                                    <Careful
                                        label="SWITCH OFF"
                                        sure="THE STREAM GOES SILENT: SURE?"
                                        press=move || link.ask(Command::Power { on: false })
                                    />
                                }
                                    .into_any()
                            } else {
                                let press = move |_| link.ask(Command::Power { on: true });
                                view! { <button class="ws-key go" on:click=press>"SWITCH ON"</button> }
                                    .into_any()
                            }
                        })
                }}
                <button class="ws-key" on:click=move |_| link.leave()>"LOG OUT"</button>
            </div>
        </section>
    }
}
