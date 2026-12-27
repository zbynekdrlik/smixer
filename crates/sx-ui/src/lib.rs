//! smixer's page.
//!
//! It looks and works like fohmixer, and does what fohmixer does not: each sound
//! is brought to the strength its devices were tuned for, and all of them to the
//! same moment. A service is run from the desk alone ([`logic::mix`]): its
//! faders and mutes, the stream against its aim, and on every strip the strength
//! at its input. The map shows every sound's way from the stage to the stream
//! ([`logic::map`]); a sound on its own has every step of its way, and why it is
//! there.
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
mod mix;
mod source;
mod window;

pub use app::App;
