//! smixer's server.
//!
//! It shows the engine to people and to the rig: the page and its login
//! ([`web`]), and the rig's service contract ([`rig`]). It owns nothing of the
//! sound. The engine ([`engine`]) plays on without it, so the server can be
//! exchanged at any time.

mod engine;
mod login;
mod rig;
mod site;
mod web;

pub use login::{PinError, set_pin};
pub use site::{Section, SectionError};
pub use web::{Server, StartError};
