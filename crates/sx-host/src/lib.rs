//! Loads audio plug-ins with their saved settings and runs sound through them.
//!
//! Each [`Chain`] lives in a process of its own, so a plug-in that crashes
//! takes only its chain with it. The hosting itself is plughost's; none of its
//! types leave this crate, so that it can be replaced (#1, design 5.3).
//!
//! An application that uses this crate calls [`run_if_helper`] first: the
//! process of a chain is the application's own executable, started again.

mod chain;
mod state;

pub use chain::{Chain, HostError, Parameter, Plugin, Rendered, Sound};
pub use state::{SavedState, StateError};

/// Runs this process as the home of a plug-in chain when it was started as one.
/// `None` means that it is the application itself, which then goes on.
#[must_use]
pub fn run_if_helper() -> Option<std::process::ExitCode> {
    plughost_helper::started_as_helper().then(plughost_helper::run)
}
