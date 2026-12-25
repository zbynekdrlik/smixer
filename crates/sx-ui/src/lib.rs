//! smixer's page.
//!
//! It takes the place of the screen of Ableton Live, and is laid out like it:
//! the tracks with their faders above, the devices of the chosen one below. The
//! faders of the day are moved in fohmixer; here the sound is worked on.
//!
//! The engine owns everything. The page shows what it tells ([`link`]) and
//! asks for changes; what it makes of it is in [`logic`].

mod app;
mod below;
mod card;
mod control;
pub mod link;
pub mod logic;
mod login;
mod tracks;

pub use app::App;
