//! smixer on the Dante network: a device of its own, through dstack's `dlink`,
//! so that no sound card and no ASIO driver is needed (design 5.1).
//!
//! - [`site`]: the `[dante]` section of a site file.
//! - [`device`]: the device; any [`Process`] runs on it.
//!
//! The programs log through `tracing`.

pub mod device;
pub mod site;

pub use device::{Arrivals, Device, NetworkTime, StartError, Status, start, start_with};
pub use dlink::{Block, Process};
pub use site::{Section, SectionError};
