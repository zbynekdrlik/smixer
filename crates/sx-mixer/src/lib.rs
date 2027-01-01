//! smixer's engine as a program.
//!
//! It puts the parts together: the mixer (`sx-engine`) runs on a Dante device
//! of its own (`sx-dante`), with plug-ins in processes of their own
//! (`astack-host`). It is the only owner of the site file and of what the operator
//! has set, and plays on with nobody connected. Whoever wants to see or change
//! something connects over TCP on the computer itself and speaks `sx-proto`
//! ([`serve`]).

mod alike;
pub mod desk;
mod frames;
mod hand;
mod health;
mod keep;
mod lag;
mod learn;
mod lesson;
mod losses;
mod moves;
pub mod phones;
pub mod render;
mod running;
mod seat;
pub mod serve;
mod silence;
mod site;
mod turns;
mod view;

pub use site::{Computer, SiteFile, SiteFileError};
