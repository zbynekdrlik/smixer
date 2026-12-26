//! smixer's page.
//!
//! It looks and works like fohmixer, and does what fohmixer does not: there the
//! sounds are mixed with faders, here each is brought to the strength its
//! devices were tuned for, and all of them to the same moment. The map shows
//! every sound's way from the stage to the stream ([`logic::map`]); a sound on
//! its own has every step of its way, and why it is there.
//!
//! The engine owns everything. The page shows what it tells ([`link`]) and
//! asks for changes; what it makes of it is in [`logic`].

mod app;
mod card;
mod compare;
mod control;
mod engine;
mod gauge;
pub mod link;
mod listen;
pub mod logic;
mod map;
mod master;
mod source;
mod window;

pub use app::App;
