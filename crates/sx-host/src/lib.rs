//! Loads audio plug-ins with their saved settings and runs sound through them.
//!
//! Each chain lives in a process of its own, so a plug-in that crashes takes
//! only its chain with it. A [`Chain`] is asked and renders files. A
//! [`LiveChain`] is what the mixer's sound runs through, with a [`Keeper`] that
//! looks after its process; a [`SteadyChain`] is the same for a render.
//!
//! The hosting itself is plughost's; none of its types leave this crate, so
//! that it can be replaced (#1, design 5.3).
//!
//! An application that uses this crate calls [`run_if_helper`] first: the
//! process of a chain is the application's own executable, started again. On
//! another system than the plug-ins are made for they are at home in a program
//! for theirs ([`Home::Rack`]).

mod chain;
mod cover;
mod events;
mod gain;
mod gather;
mod here;
mod keeper;
mod live;
mod rack;
mod retries;
mod room;
mod state;
mod steady;
mod way;

pub use chain::{Chain, HostError, Knob, Parameter, Plugin, Rendered, Sound};
pub use events::{Event, Failure, Status};
pub use keeper::Keeper;
pub use live::{Home, LiveChain, QUANTUM, Setting};
pub use room::{Priority, Room, RoomError};
pub use state::{SavedState, StateError};
pub use steady::SteadyChain;

/// Runs this process as the home of a plug-in chain, or as a rack, when it was
/// started as one. `None` means that it is the application itself, which then
/// goes on.
#[must_use]
pub fn run_if_helper() -> Option<std::process::ExitCode> {
    // The home of a chain in a rack finds in its environment what the rack does.
    if !plughost_helper::started_as_helper() {
        return rack::run_if_rack();
    }
    // Before a plug-in is loaded. One in the wrong place is better than none.
    if let Ok(room) = std::env::var(room::VARIABLE)
        && let Err(problem) = Room::from_variable(&room).and_then(|room| room.enter())
    {
        eprintln!("the plug-ins run where they were started: {problem}");
    }
    Some(plughost_helper::run())
}
