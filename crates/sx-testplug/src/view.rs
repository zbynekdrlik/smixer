//! The plug-in's window: a slider for the gain, as large as the window.
//!
//! It takes a drag from the messages, but asks Windows where the pointer is at
//! the wheel and when the pointer left it, as the plug-ins built with JUCE do.

// As `plugin.rs`, which is why.
#![allow(unsafe_code)]

use std::cell::Cell;
use std::ffi::{CStr, c_void};
use std::sync::Mutex;

use vst3::Class;
use vst3::Steinberg::{
    FIDString, IPlugFrame, IPlugView, IPlugViewTrait, TBool, ViewRect, kInvalidArgument,
    kResultFalse, kResultOk, tresult,
};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect, PAINTSTRUCT,
    ScreenToClient,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetMessagePos,
    GetWindowLongPtrW, RegisterClassW, SetWindowLongPtrW, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY, WM_PAINT, WNDCLASSW, WS_CHILD, WS_VISIBLE,
};
use windows::core::w;

use crate::plugin::{Gain, lock};

const WIDTH: i32 = 200;
const HEIGHT: i32 = 40;
const LEAVE: u32 = 0x2a3;

pub(crate) struct View {
    gain: Gain,
    /// The window while the host shows it, as a number: a handle is no Send.
    window: Mutex<Option<usize>>,
}

impl View {
    pub(crate) fn new(gain: Gain) -> Self {
        Self {
            gain,
            window: Mutex::new(None),
        }
    }
}

impl Class for View {
    type Interfaces = (IPlugView,);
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
        *size = ViewRect {
            left: 0,
            top: 0,
            right: WIDTH,
            bottom: HEIGHT,
        };
        kResultOk
    }

    unsafe fn onSize(&self, _size: *mut ViewRect) -> tresult {
        kResultOk
    }

    unsafe fn onFocus(&self, _state: TBool) -> tresult {
        kResultOk
    }

    unsafe fn setFrame(&self, _frame: *mut IPlugFrame) -> tresult {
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

impl Slider {
    fn put(&self, window: HWND, x: i32) {
        self.gain.set(f64::from(x) / f64::from(WIDTH));
        // SAFETY: the window is ours.
        let _ = unsafe { InvalidateRect(Some(window), None, false) };
    }

    fn paint(&self, window: HWND) {
        let value = (self.gain.get() * f64::from(WIDTH)) as i32;
        let mut paint = PAINTSTRUCT::default();
        // SAFETY: the window is ours, and each brush goes after its use.
        unsafe {
            let context = BeginPaint(window, &raw mut paint);
            for (colour, left, right) in [(0x0000_00ff, 0, value), (0x00ff_0000, value, WIDTH)] {
                let brush = CreateSolidBrush(COLORREF(colour));
                let part = RECT {
                    left,
                    top: 0,
                    right,
                    bottom: HEIGHT,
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
                let there = pointer(window);
                if (0..WIDTH).contains(&there.x) && (0..HEIGHT).contains(&there.y) {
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
