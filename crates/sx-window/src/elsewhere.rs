//! Other systems than Windows: nothing of it works, and each call says so.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crate::answers::{Answers, COUNTS};
use crate::input::{Desktop, Post};
use crate::pictures::{Bell, Source};
use crate::raster::Raster;
use crate::{Area, Spot, Window, WindowError};

pub(crate) fn area(_: Window) -> Result<Area, WindowError> {
    Err(WindowError::System)
}

pub(crate) fn to_the_back(_: Window) -> Result<(), WindowError> {
    Err(WindowError::System)
}

pub(crate) fn worked_here(_: Window) -> Result<Option<Duration>, WindowError> {
    Err(WindowError::System)
}

pub(crate) fn menus(_: Window) -> Result<Vec<Area>, WindowError> {
    Err(WindowError::System)
}

pub(crate) fn answer(_: Answers, _: Vec<PathBuf>) -> Result<(), WindowError> {
    Err(WindowError::System)
}

pub(crate) fn counts(_: u32) -> Result<[u32; COUNTS], WindowError> {
    Err(WindowError::System)
}

/// There are none.
pub(crate) struct Pixels;

impl Pixels {
    pub(crate) fn open(_: Window, _: &Arc<Bell>) -> Result<Self, WindowError> {
        Err(WindowError::System)
    }
}

impl Source for Pixels {
    fn look(&mut self) -> Result<bool, WindowError> {
        Err(WindowError::System)
    }

    fn parts(&mut self) -> Result<Vec<(Area, Raster)>, WindowError> {
        Err(WindowError::System)
    }

    fn account(&self) -> String {
        WindowError::System.to_string()
    }
}

/// There is none.
pub(crate) struct Desk;

impl Desk {
    pub(crate) fn new(_: Window) -> Result<Self, WindowError> {
        Err(WindowError::System)
    }
}

impl Desktop for Desk {
    fn corner(&self) -> Result<Spot, WindowError> {
        Err(WindowError::System)
    }

    fn under(&self, _: Spot) -> Option<u64> {
        None
    }

    fn corner_of(&self, _: u64) -> Option<Spot> {
        None
    }

    fn keyboard(&self) -> Option<u64> {
        None
    }

    fn post(&self, _: u64, _: Post) -> Result<(), WindowError> {
        Err(WindowError::System)
    }
}
