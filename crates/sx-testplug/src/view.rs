//! The plug-in's window: a slider for the gain, as large as the window.
//!
//! It takes a drag from the messages, but asks Windows where the pointer is at
//! the wheel and when the pointer left it, as the plug-ins built with JUCE do.
//! As those it says its new size at once on a screen of another scale, and has
//! it only when the host tells it.

// As `plugin.rs`, which is why.
#![allow(unsafe_code)]

use std::cell::Cell;
use std::ffi::{CStr, c_void};
use std::sync::Mutex;

use vst3::Steinberg::{
    FIDString, IPlugFrame, IPlugFrameTrait, IPlugView, IPlugViewContentScaleSupport,
    IPlugViewContentScaleSupportTrait, IPlugViewTrait, TBool, ViewRect, kInvalidArgument,
    kResultFalse, kResultOk, tresult,
};
use vst3::{Class, ComPtr, ComRef, ComWrapper};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect, PAINTSTRUCT,
    ScreenToClient,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetClientRect, GetMessagePos,
    GetParent, GetWindowLongPtrW, GetWindowRect, PostMessageW, RegisterClassW, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOZORDER, SendMessageW, SetWindowLongPtrW, SetWindowPos, WM_APP, WM_DPICHANGED,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY, WM_PAINT, WNDCLASSW,
    WS_CHILD, WS_VISIBLE,
};
use windows::core::w;

use crate::SCREEN;
use crate::plugin::{Gain, lock};

const WIDTH: i32 = 200;
const HEIGHT: i32 = 40;
const LEAVE: u32 = 0x2a3;
/// Our own: from now on the screen has so many dots an inch.
const SCREEN_CHANGES: u32 = WM_APP;

pub(crate) struct View {
    gain: Gain,
    /// The window while the host shows it, as a number: a handle is no Send.
    window: Mutex<Option<usize>>,
    /// Its width and height, as it says them.
    size: Mutex<(i32, i32)>,
    frame: Mutex<Option<ComPtr<IPlugFrame>>>,
    /// Itself as the host has it, as a number: it does not keep itself alive.
    me: Mutex<usize>,
}

impl View {
    pub(crate) fn new(gain: Gain) -> Self {
        Self {
            gain,
            window: Mutex::new(None),
            size: Mutex::new((WIDTH, HEIGHT)),
            frame: Mutex::new(None),
            me: Mutex::new(0),
        }
    }

    /// What the host is given.
    pub(crate) fn into_view(self) -> *mut IPlugView {
        let view = ComWrapper::new(self);
        let given = view.to_com_ptr::<IPlugView>();
        let given = given.map_or(std::ptr::null_mut(), ComPtr::into_raw);
        *lock(&view.me) = given as usize;
        given
    }
}

/// Says to the host's window what Windows says to one that comes to a screen
/// where so many dots are an inch. Windows lets nobody post that.
fn come_to(dots: usize, slider: HWND) {
    let mut place = RECT::default();
    // SAFETY: plain questions, and a message to the window that the slider lies
    // in, which is this thread's own and is done with the rectangle when it
    // answers.
    unsafe {
        if let Ok(parent) = GetParent(slider)
            && GetWindowRect(parent, &raw mut place).is_ok()
        {
            let (both, there) = (WPARAM(dots << 16 | dots), LPARAM(&raw const place as isize));
            SendMessageW(parent, WM_DPICHANGED, Some(both), Some(there));
        }
    }
}

fn rectangle((right, bottom): (i32, i32)) -> ViewRect {
    ViewRect {
        left: 0,
        top: 0,
        right,
        bottom,
    }
}

impl Class for View {
    type Interfaces = (IPlugView, IPlugViewContentScaleSupport);
}

impl IPlugViewContentScaleSupportTrait for View {
    unsafe fn setContentScaleFactor(&self, factor: f32) -> tresult {
        let scaled = |length: i32| (f64::from(length) * f64::from(factor)).round() as i32;
        let size = (scaled(WIDTH), scaled(HEIGHT));
        if std::mem::replace(&mut *lock(&self.size), size) == size {
            return kResultOk;
        }
        let (frame, me) = (lock(&self.frame).clone(), *lock(&self.me));
        if let Some(frame) = frame {
            let mut wanted = rectangle(size);
            // SAFETY: the frame is held here, and the host holds this view, which
            // it calls right now.
            unsafe { frame.resizeView(me as *mut IPlugView, &raw mut wanted) };
        }
        kResultOk
    }
}

impl IPlugViewTrait for View {
    unsafe fn isPlatformTypeSupported(&self, kind: FIDString) -> tresult {
        // SAFETY: the host passes a text that ends with a zero.
        if unsafe { CStr::from_ptr(kind) } == c"HWND" {
            kResultOk
        } else {
            kResultFalse
        }
    }

    unsafe fn attached(&self, parent: *mut c_void, _kind: FIDString) -> tresult {
        let class = WNDCLASSW {
            lpfnWndProc: Some(slider),
            lpszClassName: w!("sx-testplug"),
            ..Default::default()
        };
        // SAFETY: the host passes its window. The slider belongs to ours, which
        // takes it down in its last message.
        unsafe {
            // Known already from the second time on.
            RegisterClassW(&raw const class);
            let window = CreateWindowExW(
                Default::default(),
                w!("sx-testplug"),
                None,
                WS_CHILD | WS_VISIBLE,
                0,
                0,
                WIDTH,
                HEIGHT,
                Some(HWND(parent)),
                None,
                None,
                None,
            );
            let Ok(window) = window else {
                return kResultFalse;
            };
            let slider = Box::new(Slider {
                gain: self.gain.clone(),
                held: Cell::new(false),
                inside: Cell::new(false),
            });
            SetWindowLongPtrW(window, GWLP_USERDATA, Box::into_raw(slider) as isize);
            *lock(&self.window) = Some(window.0 as usize);
        }
        let screen = std::env::var(SCREEN).ok();
        let percent = screen.and_then(|percent| percent.parse::<usize>().ok());
        if let (Some(percent), Some(window)) = (percent, *lock(&self.window)) {
            // Only once the host is done with opening it.
            let (window, dots) = (HWND(window as *mut c_void), WPARAM(96 * percent / 100));
            // SAFETY: the window is ours.
            if unsafe { PostMessageW(Some(window), SCREEN_CHANGES, dots, LPARAM(0)) }.is_err() {
                return kResultFalse;
            }
        }
        kResultOk
    }

    unsafe fn removed(&self) -> tresult {
        if let Some(window) = lock(&self.window).take() {
            // SAFETY: the window is ours, and this is its thread.
            let _ = unsafe { DestroyWindow(HWND(window as *mut c_void)) };
        }
        kResultOk
    }

    unsafe fn onWheel(&self, _distance: f32) -> tresult {
        kResultFalse
    }

    unsafe fn onKeyDown(&self, _key: u16, _code: i16, _modifiers: i16) -> tresult {
        kResultFalse
    }

    unsafe fn onKeyUp(&self, _key: u16, _code: i16, _modifiers: i16) -> tresult {
        kResultFalse
    }

    unsafe fn getSize(&self, size: *mut ViewRect) -> tresult {
        // SAFETY: the host passes a rectangle to fill, or null.
        let Some(size) = (unsafe { size.as_mut() }) else {
            return kInvalidArgument;
        };
        *size = rectangle(*lock(&self.size));
        kResultOk
    }

    unsafe fn onSize(&self, size: *mut ViewRect) -> tresult {
        // SAFETY: the host passes the size, or null.
        let Some(size) = (unsafe { size.as_ref() }) else {
            return kInvalidArgument;
        };
        let (width, height) = (size.right - size.left, size.bottom - size.top);
        *lock(&self.size) = (width, height);
        if let Some(window) = *lock(&self.window) {
            let how = SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE;
            // SAFETY: the window is ours, and this is its thread.
            let _ = unsafe {
                SetWindowPos(HWND(window as *mut c_void), None, 0, 0, width, height, how)
            };
        }
        kResultOk
    }

    unsafe fn onFocus(&self, _state: TBool) -> tresult {
        kResultOk
    }

    unsafe fn setFrame(&self, frame: *mut IPlugFrame) -> tresult {
        // SAFETY: the host passes its frame, or null, which gives `None`.
        let frame = unsafe { ComRef::from_raw(frame) };
        *lock(&self.frame) = frame.map(|frame| frame.to_com_ptr());
        kResultOk
    }

    unsafe fn canResize(&self) -> tresult {
        kResultFalse
    }

    unsafe fn checkSizeConstraint(&self, _size: *mut ViewRect) -> tresult {
        kResultFalse
    }
}

struct Slider {
    gain: Gain,
    held: Cell<bool>,
    inside: Cell<bool>,
}

fn place(value: isize) -> POINT {
    POINT {
        x: i32::from(value as i16),
        y: i32::from((value >> 16) as i16),
    }
}

/// Where Windows says the pointer is.
fn pointer(window: HWND) -> POINT {
    // SAFETY: plain questions; the window is ours.
    unsafe {
        let mut there = place(GetMessagePos() as isize);
        let _ = ScreenToClient(window, &raw mut there);
        there
    }
}

/// How wide and high the window is.
fn inside(window: HWND) -> (i32, i32) {
    let mut inside = RECT::default();
    // SAFETY: a plain question; the window is ours.
    let _ = unsafe { GetClientRect(window, &raw mut inside) };
    (inside.right.max(1), inside.bottom)
}

impl Slider {
    fn put(&self, window: HWND, x: i32) {
        self.gain.set(f64::from(x) / f64::from(inside(window).0));
        // SAFETY: the window is ours.
        let _ = unsafe { InvalidateRect(Some(window), None, false) };
    }

    fn paint(&self, window: HWND) {
        let (width, height) = inside(window);
        let value = (self.gain.get() * f64::from(width)) as i32;
        let mut paint = PAINTSTRUCT::default();
        // SAFETY: the window is ours, and each brush goes after its use.
        unsafe {
            let context = BeginPaint(window, &raw mut paint);
            for (colour, left, right) in [(0x0000_00ff, 0, value), (0x00ff_0000, value, width)] {
                let brush = CreateSolidBrush(COLORREF(colour));
                let part = RECT {
                    left,
                    top: 0,
                    right,
                    bottom: height,
                };
                FillRect(context, &raw const part, brush);
                let _ = DeleteObject(brush.into());
            }
            let _ = EndPaint(window, &raw const paint);
        }
    }

    fn message(&self, window: HWND, kind: u32, first: usize, second: isize) -> bool {
        match kind {
            WM_PAINT => self.paint(window),
            WM_LBUTTONDOWN => {
                self.held.set(true);
                self.put(window, place(second).x);
            }
            WM_LBUTTONUP => self.held.set(false),
            SCREEN_CHANGES => come_to(first, window),
            WM_MOUSEMOVE => {
                if !self.inside.replace(true) {
                    let mut leave = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: window,
                        dwHoverTime: 0,
                    };
                    // SAFETY: the structure says its size.
                    let _ = unsafe { TrackMouseEvent(&raw mut leave) };
                }
                if self.held.get() {
                    self.put(window, place(second).x);
                }
            }
            LEAVE => {
                self.inside.set(false);
                if self.held.get() {
                    self.put(window, pointer(window).x);
                }
            }
            WM_MOUSEWHEEL => {
                let (there, (width, height)) = (pointer(window), inside(window));
                if (0..width).contains(&there.x) && (0..height).contains(&there.y) {
                    let notches = f64::from((first >> 16) as i16) / 120.0;
                    self.gain.set(self.gain.get() + notches / 100.0);
                }
            }
            _ => return false,
        }
        true
    }
}

extern "system" fn slider(window: HWND, kind: u32, first: WPARAM, second: LPARAM) -> LRESULT {
    // SAFETY: the number is 0, or the address of the slider that `attached` put
    // there. It is taken away in the last message the window gets.
    unsafe {
        let slider = GetWindowLongPtrW(window, GWLP_USERDATA) as *mut Slider;
        if kind == WM_NCDESTROY && !slider.is_null() {
            SetWindowLongPtrW(window, GWLP_USERDATA, 0);
            drop(Box::from_raw(slider));
        } else if let Some(slider) = slider.as_ref()
            && slider.message(window, kind, first.0, second.0)
        {
            return LRESULT(0);
        }
        DefWindowProcW(window, kind, first, second)
    }
}
