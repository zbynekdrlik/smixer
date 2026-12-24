//! smixer's page.
//!
//! It takes the place of the screen of Ableton Live: when each source arrives,
//! what shapes it, how loud the stream is, and whether all is well. The faders
//! of the day are moved in fohmixer; here they can be seen and set too.
//!
//! The engine owns everything. The page shows what it tells ([`link`]) and
//! asks for changes; what it makes of it is in [`logic`].

mod app;
mod control;
pub mod link;
mod list;
pub mod logic;
mod login;
mod side;

pub use app::App;
