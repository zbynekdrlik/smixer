//! smixer's server.
//!
//! It shows the engine to people and to the rig: the page and its login
//! ([`web`]), the rig's service contract ([`rig`]), and fohmixer, for which it
//! stands in the place of Ableton Live ([`live`]). It owns nothing of the
//! sound. The engine ([`engine`]) plays on without it, so the server can be
//! exchanged at any time.

mod engine;
mod live;
mod login;
mod rig;
mod site;
mod web;

pub use login::{PinError, set_pin};
pub use site::{Section, SectionError, Site};
pub use web::{Server, StartError};
