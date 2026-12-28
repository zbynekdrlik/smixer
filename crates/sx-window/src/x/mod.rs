//! X's side, for the plug-ins under Wine: each window of theirs is a window of
//! X as well, without the frame and the title.
//!
//! The display is smixer's own. Nobody sits at it, on a computer without a
//! screen it is one in memory (`Xvfb`), and so the hand is its real pointer and
//! its real keyboard. A plug-in that asks where the pointer is hears the truth
//! and needs no [`answers`](crate::answers).

mod grip;
mod pixels;

use std::path::PathBuf;
use std::time::Duration;

use x11rb::connection::Connection as _;
use x11rb::errors::{ConnectionError, ReplyError, ReplyOrIdError};
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    AtomEnum, ConfigureWindowAux, ConnectionExt as _, MapState, StackMode, WindowClass,
};
use x11rb::rust_connection::RustConnection;

pub(crate) use grip::{Grip, grip};
pub(crate) use pixels::Pixels;

use crate::answers::{Answers, COUNTS};
use crate::{Area, Spot, Window, WindowError};

pub(crate) fn area(window: Window) -> Result<Area, WindowError> {
    let display = Display::open()?;
    let window = display.found(window)?;
    display.area(window)
}

pub(crate) fn to_the_back(window: Window) -> Result<(), WindowError> {
    let display = Display::open()?;
    let window = display.found(window)?;
    let how = ConfigureWindowAux::new().stack_mode(StackMode::BELOW);
    let asked = display.to.configure_window(window, &how)?;
    asked.check().map_err(WindowError::from)
}

/// Nobody sits at this display.
#[expect(clippy::unnecessary_wraps, reason = "on Windows it can fail")]
pub(crate) fn worked_here(_: Window) -> Result<Option<Duration>, WindowError> {
    Ok(None)
}

pub(crate) fn menus(window: Window) -> Result<Vec<Area>, WindowError> {
    let display = Display::open()?;
    display.found(window)?;
    let menus = display.menus_of(window)?;
    Ok(menus.into_iter().map(|(_, area)| area).collect())
}

/// The window with this number, and the process that made it.
pub(crate) fn numbered(number: u32) -> Result<Window, WindowError> {
    let process = Display::open()?.process_of(number)?;
    Ok(Window {
        handle: number.into(),
        process: process.ok_or(WindowError::Gone)?,
    })
}

/// This is not Windows, so there is no Wine around it.
pub(crate) fn number_on_x(_: Window) -> Option<u32> {
    None
}

pub(crate) fn answer(_: Answers, _: Vec<PathBuf>) -> Result<(), WindowError> {
    Err(WindowError::System)
}

pub(crate) fn counts(_: u32) -> Result<[u32; COUNTS], WindowError> {
    Err(WindowError::System)
}

impl From<ConnectionError> for WindowError {
    fn from(error: ConnectionError) -> Self {
        Self::Display(error.to_string())
    }
}

impl From<ReplyError> for WindowError {
    fn from(error: ReplyError) -> Self {
        match error {
            ReplyError::ConnectionError(error) => error.into(),
            ReplyError::X11Error(error) => Self::Refused(format!("{:?}", error.error_kind)),
        }
    }
}

impl From<ReplyOrIdError> for WindowError {
    fn from(error: ReplyOrIdError) -> Self {
        match error {
            ReplyOrIdError::ConnectionError(error) => error.into(),
            ReplyOrIdError::X11Error(error) => ReplyError::X11Error(error).into(),
            ReplyOrIdError::IdsExhausted => Self::Display("it has no numbers left".into()),
        }
    }
}

/// What an answer about a window is worth: none when the window is gone.
fn there<T>(answer: Result<T, ReplyError>) -> Result<Option<T>, WindowError> {
    match answer {
        Ok(answer) => Ok(Some(answer)),
        Err(ReplyError::X11Error(_)) => Ok(None),
        Err(ReplyError::ConnectionError(error)) => Err(error.into()),
    }
}

/// A connection to the display that `DISPLAY` names.
struct Display {
    to: RustConnection,
    root: u32,
    /// X's word for the process of a window.
    process: u32,
    /// And the one for whether a window has a frame.
    frame: u32,
}

/// In what a window says of its frame: that it says something, and where.
const SAYS_FRAME: u32 = 2;
const FRAME: usize = 2;

impl Display {
    fn open() -> Result<Self, WindowError> {
        let (to, screen) = RustConnection::connect(None)
            .map_err(|error| WindowError::Display(error.to_string()))?;
        let root = to.setup().roots[screen].root;
        let process = to.intern_atom(false, b"_NET_WM_PID")?.reply()?.atom;
        let frame = to.intern_atom(false, b"_MOTIF_WM_HINTS")?.reply()?.atom;
        Ok(Self {
            to,
            root,
            process,
            frame,
        })
    }

    /// The window, when it still belongs to its process.
    fn found(&self, window: Window) -> Result<u32, WindowError> {
        let number = u32::try_from(window.handle).map_err(|_| WindowError::Gone)?;
        match self.process_of(number)? {
            Some(process) if process == window.process => Ok(number),
            _ => Err(WindowError::Gone),
        }
    }

    fn process_of(&self, window: u32) -> Result<Option<u32>, WindowError> {
        let asked = self
            .to
            .get_property(false, window, self.process, AtomEnum::CARDINAL, 0, 1)?;
        let said = there(asked.reply())?;
        Ok(said.and_then(|said| said.value32()?.next()))
    }

    /// Where the window is on the display.
    fn area(&self, window: u32) -> Result<Area, WindowError> {
        let size = self.to.get_geometry(window)?;
        let place = self.to.translate_coordinates(window, self.root, 0, 0)?;
        let (size, place) = (there(size.reply())?, there(place.reply())?);
        let (size, place) = size.zip(place).ok_or(WindowError::Gone)?;
        Ok(Area {
            left: place.dst_x.into(),
            top: place.dst_y.into(),
            width: size.width.into(),
            height: size.height.into(),
        })
    }

    /// The menus and value fields of the plug-in's process, from the front to
    /// the back: they have no frame. The ones the mouse goes through are shadows
    /// and hints.
    fn menus_of(&self, window: Window) -> Result<Vec<(u32, Area)>, WindowError> {
        let mut menus = Vec::new();
        let all = self.to.query_tree(self.root)?.reply()?.children;
        for other in all.into_iter().rev() {
            if u64::from(other) == window.handle
                || !self.is_menu(other)?
                || self.process_of(other)? != Some(window.process)
            {
                continue;
            }
            match self.area(other) {
                Ok(area) => menus.push((other, area)),
                Err(WindowError::Gone) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(menus)
    }

    fn is_menu(&self, window: u32) -> Result<bool, WindowError> {
        let Some(what) = there(self.to.get_window_attributes(window)?.reply())? else {
            return Ok(false);
        };
        if what.map_state != MapState::VIEWABLE
            || what.class != WindowClass::INPUT_OUTPUT
            || !what.override_redirect && self.has_frame(window)?
        {
            return Ok(false);
        }
        let takes_mouse = self
            .to
            .shape_get_rectangles(window, shape::SK::INPUT)?
            .reply();
        Ok(there(takes_mouse)?.is_some_and(|parts| !parts.rectangles.is_empty()))
    }

    /// Whether a window manager would give the window a frame. Wine lets none
    /// touch a menu, but one for a value field that takes the keyboard may.
    fn has_frame(&self, window: u32) -> Result<bool, WindowError> {
        let asked = self
            .to
            .get_property(false, window, self.frame, AtomEnum::ANY, 0, 5)?;
        let said = there(asked.reply())?;
        let said: Vec<u32> = said
            .and_then(|said| Some(said.value32()?.collect()))
            .unwrap_or_default();
        let says = said.first().is_some_and(|what| what & SAYS_FRAME != 0);
        Ok(!says || said.get(FRAME) != Some(&0))
    }

    /// The window that lies at `spot`: a menu of the plug-in, or its own one.
    fn under(&self, window: Window, spot: Spot) -> Result<Option<u32>, WindowError> {
        let own = self.found(window)?;
        let mut all = self.menus_of(window)?;
        all.push((own, self.area(own)?));
        let there = all.into_iter().find(|(_, area)| area.has(spot));
        Ok(there.map(|(window, _)| window))
    }
}
