//! The window of a plug-in, for somebody who sits elsewhere: pictures of it,
//! and what they do with the mouse, a finger and the keyboard.
//!
//! The window belongs to another process and lies behind whatever else is on
//! the screen. [`Pictures`] shows it from there, with the menus it opens. A
//! [`Hand`] works it with messages, as Windows itself would send them. Neither
//! takes the computer's own pointer, its keyboard or the place in front: those
//! belong to whoever sits at that computer.
//!
//! A plug-in may ask Windows where the pointer is instead of reading it from the
//! message. [`answers`] is for that, inside the plug-in's own process.
//!
//! That is on Windows. On Linux the plug-ins run under Wine, on a display of
//! smixer's own (`x`), and a hand is the pointer and the keyboard of that one.
//! `wine` is for what a plug-in lacks there.
//!
//! The way the pictures are taken on Windows comes from fohmixer 2.0.0 (`plugwin`), which
//! shows the windows of Ableton Live's plug-ins so. There it is tied to Live,
//! so it was copied, not shared (#7).

use std::time::Duration;

pub mod answers;
mod imports;
mod input;
#[cfg(any(windows, test))]
mod messages;
mod pace;
mod pictures;
mod place;
mod raster;
#[cfg(windows)]
#[path = "windows/mod.rs"]
mod system;
#[cfg(not(windows))]
#[path = "x/mod.rs"]
mod system;

#[cfg(windows)]
pub use system::wine;

pub use input::{Hand, Input, Key, NOTCH};
pub use pace::{Pace, Reader};
pub use pictures::{Picture, Pictures, Settings};
pub use place::{Area, Spot};

/// A window on the desktop, and the process it belongs to. Windows gives the
/// handle of a closed window to another one, and X its number, so both are looked
/// at before each use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Window {
    pub handle: u64,
    pub process: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum WindowError {
    #[error("only on Windows can a plug-in be answered where the pointer is")]
    System,
    #[error("the display with the windows of the plug-ins: {0}")]
    Display(String),
    #[error("the window is gone")]
    Gone,
    #[error("the window is minimised, and Windows gives no picture of it")]
    Minimised,
    #[error("Windows gives no picture of the window: {0}")]
    NoPicture(String),
    #[error("nothing of the plug-in is at {}, {}", .0.x, .0.y)]
    Nothing(Spot),
    #[error("the plug-in has no field for the keyboard; one has to be pressed first")]
    NoField,
    #[error("the keyboard of the display has no key for {0}")]
    NoKey(char),
    #[error("somebody holds something in another window")]
    Held,
    #[error("it was refused: {0}")]
    Refused(String),
}

impl Window {
    /// The window of a plug-in under Wine, by its number on the display that the
    /// plug-in's process has. That process says it with
    /// [`number_on_x`](Self::number_on_x).
    ///
    /// # Errors
    ///
    /// Fails when there is no such window, when there is no display, and on
    /// Windows.
    pub fn numbered(number: u32) -> Result<Self, WindowError> {
        system::numbered(number)
    }

    /// The number that X has for this window of Windows, when that Windows is
    /// Wine. None on a real one, and where there is no Windows at all.
    #[must_use]
    pub fn number_on_x(&self) -> Option<u32> {
        system::number_on_x(*self)
    }

    /// Where the plug-in's part of the window is on the desktop: without the
    /// frame and the title.
    ///
    /// # Errors
    ///
    /// Fails when the window is gone, and without a display.
    pub fn area(&self) -> Result<Area, WindowError> {
        system::area(*self)
    }

    /// Puts the window behind all others, without giving it the keyboard.
    ///
    /// # Errors
    ///
    /// As [`area`](Self::area), and when Windows refuses.
    pub fn to_the_back(&self) -> Result<(), WindowError> {
        system::to_the_back(*self)
    }

    /// How long ago somebody at the computer itself used its mouse or its
    /// keyboard, if that is for the program of this window now. What a
    /// [`Hand`] does does not count. On a display of smixer's own nobody does.
    ///
    /// # Errors
    ///
    /// As [`area`](Self::area), on Windows.
    pub fn worked_here(&self) -> Result<Option<Duration>, WindowError> {
        system::worked_here(*self)
    }

    /// Where the windows are that the plug-in opened besides its own: menus and
    /// fields to type a value into. The one in front comes first.
    ///
    /// Such a window does not say which plug-in it belongs to. With the windows
    /// of two plug-ins of one process open, both have the menus of both.
    ///
    /// # Errors
    ///
    /// As [`area`](Self::area).
    pub fn menus(&self) -> Result<Vec<Area>, WindowError> {
        system::menus(*self)
    }
}
