//! smixer on the Dante network: a device of its own, through dstack's `dlink`,
//! so that no sound card and no ASIO driver is needed (design 5.1).
//!
//! - [`site`]: the `[dante]` section of a site file.
//! - [`device`]: the device; any [`Process`] runs on it.
//! - [`record`]: a device that only receives and writes every channel into a
//!   file of its own, all on one time line.
//! - [`play`]: a device that sends such a recording.
//! - [`compare`]: how much later one recorded channel is in another, and how
//!   two recordings of the same mix differ.
//!
//! The programs log through `tracing`.

pub mod compare;
pub mod device;
pub mod play;
pub mod record;
pub mod site;

pub use device::{Device, Lost, NetworkTime, StartError, Status, start};
pub use dlink::{Block, Process};
pub use site::{Section, SectionError};

/// Counts what the sound thread allocates, in the tests that look at it.
#[cfg(test)]
#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;
