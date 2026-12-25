//! What smixer does to sound, sample by sample. Nothing here knows of a mixer,
//! a network or a plug-in; the mixer is `sx-engine`.
//!
//! Sound is stereo and `f64`: two slices of equal length, left and right.
//! Whatever runs in the sound thread allocates nothing, locks nothing, waits
//! for nothing and cannot panic.
//!
//! Ramps, peak meters, the guard against broken samples and the equaliser are
//! iemmixer's (`iem-dsp`), given on here so that the mixer has one place to
//! take them from.

#![cfg_attr(not(test), deny(clippy::indexing_slicing))]

mod compressor;
mod delay;
mod device;
mod dynamics;
mod equaliser;
mod gate;
mod insert;
mod limiter;
mod loudness;
mod moment;
mod pan;

pub use compressor::{Compressor, CompressorSettings};
pub use delay::Delay;
pub use device::{Device, DeviceSettings};
pub use dynamics::SettingError;
pub use equaliser::{BandSettings, Equaliser, EqualiserSettings, Shape};
pub use gate::{Gate, GateSettings};
pub use iem_dsp::{meter, ramp, sanitize};
pub use insert::Insert;
pub use limiter::Limiter;
pub use loudness::LoudnessWindow;
pub use moment::{Choice, is_due};
pub use pan::pan;
