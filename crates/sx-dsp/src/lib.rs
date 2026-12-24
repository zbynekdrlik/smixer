//! What smixer does to sound, sample by sample. Nothing here knows of a mixer,
//! a network or a plug-in; the mixer is `sx-engine`.
//!
//! Sound is stereo and `f64`: two slices of equal length, left and right.
//! Whatever runs in the sound thread allocates nothing, locks nothing, waits
//! for nothing and cannot panic.

mod insert;

pub use insert::Insert;
