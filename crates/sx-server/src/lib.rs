//! smixer's server.
//!
//! It shows the engine to people and to the rig: the page and its login
//! ([`web`]) with the plug-ins' windows ([`window`]) and small pictures of them
//! ([`stills`]), the rig's service contract ([`rig`]), and fohmixer, for which it
//! stands in the place of Ableton Live ([`live`]). Programs with faders of their own
//! work it over an interface ([`surface`]). It hears what goes on in the
//! hall ([`hall`]), looks what runs on other machines ([`elsewhere`]), and helps
//! whoever mixes the stream ([`helpers`]). It owns
//! nothing of the sound. The engine ([`engine`]) plays on without it, so the
//! server can be exchanged at any time.

mod elsewhere;
mod engine;
mod hall;
mod heard;
mod helpers;
mod https;
mod lately;
mod live;
mod phones;
mod pin;
mod regular;
mod rig;
mod site;
mod stills;
mod surface;
mod web;
mod window;

use std::sync::{Mutex, MutexGuard, PoisonError};

pub use https::set_token;
pub use pin::{PinError, set_pin};
pub use site::{Section, SectionError, Site};
pub use web::{Server, StartError};

/// What is behind the lock, also after somebody broke off while holding it:
/// every change made under a lock here is whole at any moment.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
