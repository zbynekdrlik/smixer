//! Plug-ins that are at home in a program of their own, `sx-rack`, which may be
//! one for another system: the Windows one under Wine, while the engine runs on
//! Linux (#50).
//!
//! A rack has one chain, in a process of its own as at home, so it goes through
//! everything a plug-in can do to it. What is heard is decided on the engine's
//! side alone. The sound goes over a file that both have in their memory
//! ([`ring`]); the engine's sound thread writes one byte into the rack's
//! standard input for each quantum, and never waits. Everything else is said
//! over a connection inside the computer ([`words`]). When either ends, the rack
//! does too: none is left when the engine dies.

mod engine;
mod program;
mod ring;
mod sound;
mod words;

pub use program::run_rack;

pub(crate) use engine::open;
pub(crate) use sound::Far;
