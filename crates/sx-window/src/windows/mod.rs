//! Windows' side: where the windows are, and the messages to them.
//!
//! All places are the ones that the window's own program is told. On a scaled
//! screen Windows gives a program that does not know of the scaling places of
//! its own making, as if the screen were not scaled, and so it does the plug-ins'
//! process (`vendor/README.md`). Whoever asks for a window's place, or posts it
//! one, has to count as the window does.
#![allow(unsafe_code)] // Windows' own functions.

mod answers;
mod menu;
mod pixels;
pub mod wine;

use std::ffi::c_void;
use std::time::Duration;

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    GetWindowDpiAwarenessContext, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::{
    CWP_SKIPDISABLED, CWP_SKIPINVISIBLE, CWP_SKIPTRANSPARENT, ChildWindowFromPointEx,
    EnumThreadWindows, GA_ROOT, GUITHREADINFO, GWL_EXSTYLE, GWL_STYLE, GetAncestor, GetClientRect,
    GetForegroundWindow, GetGUIThreadInfo, GetPropW, GetWindowLongW, GetWindowRect,
    GetWindowThreadProcessId, HWND_BOTTOM, IsIconic, IsWindowVisible, PostMessageW,
    SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos, WS_CAPTION,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{BOOL, w};

pub(crate) use answers::{answer, counts};
pub(crate) use pixels::Pixels;

use crate::messages::{self, Desktop, Post, packed};
use crate::{Area, Spot, Window, WindowError};

pub(crate) fn area(window: Window) -> Result<Area, WindowError> {
    let (window, _) = shown(window)?;
    let _scaling = Scaling::of(window);
    client(window).ok_or(WindowError::Gone)
}

pub(crate) fn to_the_back(window: Window) -> Result<(), WindowError> {
    let (window, _) = found(window)?;
    let how = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
    // SAFETY: a plain call; without waiting for the window's own thread.
    unsafe { SetWindowPos(window, Some(HWND_BOTTOM), 0, 0, 0, 0, how) }.map_err(refused)
}

pub(crate) fn worked_here(window: Window) -> Result<Option<Duration>, WindowError> {
    found(window)?;
    let mut process = 0;
    let mut last = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: plain questions; Windows fills the number and the structure, whose
    // size it is told.
    let now = unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&raw mut process));
        if process != window.process {
            return Ok(None);
        }
        GetLastInputInfo(&raw mut last).ok().map_err(refused)?;
        GetTickCount()
    };
    // Both begin anew after 49 days.
    let ago = now.wrapping_sub(last.dwTime);
    Ok(Some(Duration::from_millis(ago.into())))
}

pub(crate) fn menus(window: Window) -> Result<Vec<Area>, WindowError> {
    let (window, thread) = found(window)?;
    let _scaling = Scaling::of(window);
    let menus = menus_of(window, thread);
    Ok(menus.into_iter().map(|(_, area)| area).collect())
}

/// How places are counted on this thread for as long as it lives.
struct Scaling(DPI_AWARENESS_CONTEXT);

impl Scaling {
    /// As the program of `window` counts them.
    fn of(window: HWND) -> Self {
        // SAFETY: plain calls; Windows itself checks the handle, and the second
        // one is about this thread alone.
        Self(unsafe { SetThreadDpiAwarenessContext(GetWindowDpiAwarenessContext(window)) })
    }

    /// In the screen's own pixels.
    fn real() -> Self {
        // SAFETY: a plain call; it is about this thread alone.
        Self(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}

impl Drop for Scaling {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            // SAFETY: as in `real`, with what the thread had before.
            unsafe { SetThreadDpiAwarenessContext(self.0) };
        }
    }
}

fn refused(error: windows::core::Error) -> WindowError {
    WindowError::Refused(error.to_string())
}

fn handle(window: u64) -> HWND {
    HWND(window as usize as *mut c_void)
}

fn number(window: HWND) -> u64 {
    window.0 as usize as u64
}

/// The window, when it still belongs to its process, and the thread it lives on.
fn found(window: Window) -> Result<(HWND, u32), WindowError> {
    let found = handle(window.handle);
    let mut process = 0;
    // SAFETY: Windows itself checks the handle and fills the number.
    let thread = unsafe { GetWindowThreadProcessId(found, Some(&raw mut process)) };
    if thread == 0 || process != window.process {
        return Err(WindowError::Gone);
    }
    Ok((found, thread))
}

/// As [`found`], when it is not minimised: then it has neither a place nor a
/// picture.
fn shown(window: Window) -> Result<(HWND, u32), WindowError> {
    let found = found(window)?;
    // SAFETY: a plain question about the window.
    if unsafe { IsIconic(found.0) }.as_bool() {
        return Err(WindowError::Minimised);
    }
    Ok(found)
}

/// Where the inside of a window is on the desktop.
fn client(window: HWND) -> Option<Area> {
    let mut inside = RECT::default();
    // SAFETY: Windows itself checks the handle and fills the rectangle.
    unsafe { GetClientRect(window, &raw mut inside) }.ok()?;
    let corner = corner(window)?;
    Some(Area {
        left: corner.x,
        top: corner.y,
        width: u32::try_from(inside.right).ok()?,
        height: u32::try_from(inside.bottom).ok()?,
    })
}

fn corner(window: HWND) -> Option<Spot> {
    let mut corner = POINT::default();
    // SAFETY: as in `client`.
    let there = unsafe { ClientToScreen(window, &raw mut corner) }.as_bool();
    there.then_some(Spot {
        x: corner.x,
        y: corner.y,
    })
}

/// The rectangle that Windows gives with two corners.
fn area_of(rect: RECT) -> Area {
    Area {
        left: rect.left,
        top: rect.top,
        width: u32::try_from(rect.right - rect.left).unwrap_or(0),
        height: u32::try_from(rect.bottom - rect.top).unwrap_or(0),
    }
}

/// The menus and value fields that lie on the desktop beside `window`, from the
/// front to the back. Such a window has no title. The ones the mouse goes
/// through are shadows and hints.
fn menus_of(window: HWND, thread: u32) -> Vec<(HWND, Area)> {
    extern "system" fn note(window: HWND, windows: LPARAM) -> BOOL {
        // SAFETY: the address is that of `windows` below, which outlives the
        // call of EnumThreadWindows, and nobody else uses it meanwhile.
        let windows = unsafe { &mut *(windows.0 as *mut Vec<HWND>) };
        windows.push(window);
        true.into()
    }
    let mut windows: Vec<HWND> = Vec::new();
    let list = LPARAM(&raw mut windows as isize);
    // SAFETY: `note` gets the list, and only during this call. The answer is
    // false for a thread without windows, and then the list is empty.
    let _ = unsafe { EnumThreadWindows(thread, Some(note), list) };
    windows
        .into_iter()
        .filter(|other| *other != window && is_menu(*other))
        .filter_map(|menu| {
            let mut place = RECT::default();
            // SAFETY: as in `client`.
            unsafe { GetWindowRect(menu, &raw mut place) }.ok()?;
            let area = area_of(place);
            (area.width > 0 && area.height > 0).then_some((menu, area))
        })
        .collect()
}

fn is_menu(window: HWND) -> bool {
    // SAFETY: plain questions about a window.
    let (visible, style, more) = unsafe {
        (
            IsWindowVisible(window).as_bool(),
            GetWindowLongW(window, GWL_STYLE).cast_unsigned(),
            GetWindowLongW(window, GWL_EXSTYLE).cast_unsigned(),
        )
    };
    visible
        && style & WS_POPUP.0 != 0
        && style & WS_CAPTION.0 != WS_CAPTION.0
        && more & WS_EX_TRANSPARENT.0 == 0
}

/// The number that X has for the window: Wine writes it on each of its own.
pub(crate) fn number_on_x(window: Window) -> Option<u32> {
    let (window, _) = found(window).ok()?;
    // SAFETY: a plain question about the window; the name is ours and ends as
    // Windows wants it.
    let number = unsafe { GetPropW(window, w!("__wine_x11_whole_window")) };
    u32::try_from(number.0 as usize)
        .ok()
        .filter(|number| *number != 0)
}

pub(crate) fn numbered(_: u32) -> Result<Window, WindowError> {
    Err(WindowError::Display("Windows has no display of X".into()))
}

pub(crate) type Grip = messages::Grip<Desk>;

pub(crate) fn grip(window: Window, marks: bool) -> Result<Grip, WindowError> {
    Desk::new(window).map(|desk| Grip::new(desk, marks))
}

/// The desktop as the hand sees it.
pub(crate) struct Desk(Window);

impl Desk {
    pub(crate) fn new(window: Window) -> Result<Self, WindowError> {
        found(window)?;
        Ok(Self(window))
    }

    /// The innermost window at `spot`. Windows is asked and not the plug-in, so
    /// one that hangs holds nobody up.
    fn innermost(mut window: HWND, spot: Spot) -> HWND {
        loop {
            let mut inside = POINT {
                x: spot.x,
                y: spot.y,
            };
            let skip = CWP_SKIPINVISIBLE | CWP_SKIPDISABLED | CWP_SKIPTRANSPARENT;
            // SAFETY: Windows itself checks the handles; the place is ours.
            let child = unsafe {
                if !ScreenToClient(window, &raw mut inside).as_bool() {
                    return window;
                }
                ChildWindowFromPointEx(window, inside, skip)
            };
            if child.is_invalid() || child == window {
                return window;
            }
            window = child;
        }
    }
}

impl Desktop for Desk {
    fn corner(&self) -> Result<Spot, WindowError> {
        area(self.0).map(|area| Spot {
            x: area.left,
            y: area.top,
        })
    }

    fn under(&self, spot: Spot) -> Option<u64> {
        let (window, thread) = found(self.0).ok()?;
        let _scaling = Scaling::of(window);
        let menus = menus_of(window, thread);
        let menu = menus.into_iter().find(|(_, area)| area.has(spot));
        let outer = match menu {
            Some((menu, _)) => menu,
            None => client(window)
                .filter(|area| area.has(spot))
                .map(|_| window)?,
        };
        Some(number(Self::innermost(outer, spot)))
    }

    fn corner_of(&self, window: u64) -> Option<Spot> {
        let window = Window {
            handle: window,
            process: self.0.process,
        };
        let (window, _) = found(window).ok()?;
        let _scaling = Scaling::of(window);
        // SAFETY: a plain question about the window.
        let visible = unsafe { IsWindowVisible(window) }.as_bool();
        visible.then(|| corner(window))?
    }

    fn keyboard(&self) -> Option<u64> {
        let (window, thread) = found(self.0).ok()?;
        let mut state = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: Windows fills the structure, which says its size.
        unsafe { GetGUIThreadInfo(thread, &raw mut state) }.ok()?;
        let field = state.hwndFocus;
        // SAFETY: a plain question about the window.
        let outer = unsafe { GetAncestor(field, GA_ROOT) };
        let ours = outer == window
            || menus_of(window, thread)
                .iter()
                .any(|(menu, _)| *menu == outer);
        (!field.is_invalid() && ours).then(|| number(field))
    }

    fn post(&self, window: u64, post: Post) -> Result<(), WindowError> {
        let (kind, first, second) = match post {
            Post::Own(kind, first, second) => (kind, first, second),
            Post::Mark(mark, spot) => (answers::message()?, mark.number(), packed(spot)),
        };
        // SAFETY: a message without pointers, put into the queue of a window of
        // the plug-in; it does not wait for it.
        unsafe { PostMessageW(Some(handle(window)), kind, WPARAM(first), LPARAM(second)) }
            .map_err(refused)
    }
}
