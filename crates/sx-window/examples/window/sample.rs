#![allow(unsafe_code)] // Windows' own functions.

use std::cell::Cell;
use std::time::Instant;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect,
    PAINTSTRUCT, ScreenToClient,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_UNAWARE, SetThreadDpiAwarenessContext};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    EN_CHANGE, GetClientRect, GetForegroundWindow, GetMessagePos, GetMessageW, GetParent,
    GetWindowTextW, GetWindowThreadProcessId, HMENU, MSG, PostMessageW, PostQuitMessage,
    RegisterClassW, SW_SHOW, SW_SHOWNOACTIVATE, SetTimer, ShowWindow, TranslateMessage,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_ACTIVATE, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_ERASEBKGND,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_TIMER, WNDCLASSW,
    WNDPROC, WS_CAPTION, WS_CHILD, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    WS_SYSMENU, WS_VISIBLE, WindowFromPoint,
};
use windows::core::{PCWSTR, Result, w};

/// The inside of the window, and what is in it.
const SIZE: (i32, i32) = (320, 120);
const SLIDER: Place = (20, 20, 200, 20);
const FIELD: Place = (20, 60, 200, 24);
const BUTTON: Place = (240, 20, 60, 20);
const OPENER: Place = (240, 60, 60, 24);
/// It sticks out to the left. Each of its three lines is 20 high.
const MENU: Place = (-40, 30, 100, 60);
/// It sticks out below.
const POPUP: Place = (240, 100, 100, 24);

type Place = (i32, i32, i32, i32);

const RED: COLORREF = COLORREF(0x0000_00ff);
const GREEN: COLORREF = COLORREF(0x0000_ff00);
const BLUE: COLORREF = COLORREF(0x00ff_0000);
const WHITE: COLORREF = COLORREF(0x00ff_ffff);

const MOUSE_LEAVE: u32 = 0x2a3;

thread_local! {
    static ASKS: Cell<bool> = const { Cell::new(false) };
    static VALUE: Cell<i32> = const { Cell::new(0) };
    static HELD: Cell<bool> = const { Cell::new(false) };
    static INSIDE: Cell<bool> = const { Cell::new(false) };
}

/// Waits for so many pictures of the display.
const PICTURES: u32 = 30;

pub fn wait_for_pictures() -> Result<()> {
    // SAFETY: a window of Windows' own, and plain questions about the first
    // display.
    unsafe {
        // Which nobody sees: who waits for pictures has something to draw them in.
        make(w!("STATIC"), WINDOW_EX_STYLE(0), WS_POPUP, MENU, None)?;
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let display = factory.EnumAdapters(0)?.EnumOutputs(0)?;
        let begun = Instant::now();
        for _ in 0..PICTURES {
            display.WaitForVBlank()?;
        }
        let long = begun.elapsed().as_millis();
        println!("{PICTURES} pictures in {long} ms");
    }
    Ok(())
}

/// What a program has before anybody looks at it: a window without a size, for
/// messages. It goes on with the next line it is told.
pub fn wait_without_a_window() -> std::io::Result<()> {
    // SAFETY: a window of Windows' own.
    unsafe {
        make(
            w!("STATIC"),
            WINDOW_EX_STYLE(0),
            WS_POPUP,
            (0, 0, 0, 0),
            None,
        )?
    };
    println!("nothing to see yet");
    std::io::stdin().read_line(&mut String::new())?;
    Ok(())
}

pub fn run(asks: bool) -> Result<()> {
    ASKS.set(asks);
    // SAFETY: the classes and the windows are ones of this thread, the texts are
    // constants, and the window functions below have the form Windows wants.
    unsafe {
        // As the window around a plug-in (`vendor/README.md`).
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_UNAWARE);
        class(w!("sample"), Some(window));
        class(w!("sample.slider"), Some(slider));
        class(w!("sample.button"), Some(button));
        class(w!("sample.menu"), Some(menu));
        class(w!("sample.opener"), Some(opener));
        class(w!("sample.popup"), Some(popup));

        let style = WS_CAPTION | WS_SYSMENU;
        let mut whole = RECT {
            right: SIZE.0,
            bottom: SIZE.1,
            ..Default::default()
        };
        AdjustWindowRectEx(&raw mut whole, style, false, WINDOW_EX_STYLE(0))?;
        let size = (whole.right - whole.left, whole.bottom - whole.top);
        let outer = make(
            w!("sample"),
            WINDOW_EX_STYLE(0),
            style,
            (60, 60, size.0, size.1),
            None,
        )?;
        let child = WS_CHILD | WS_VISIBLE;
        for (class, place) in [
            (w!("sample.slider"), SLIDER),
            (w!("EDIT"), FIELD),
            (w!("sample.button"), BUTTON),
            (w!("sample.opener"), OPENER),
        ] {
            make(class, WINDOW_EX_STYLE(0), child, place, Some(outer))?;
        }
        let _ = ShowWindow(outer, SW_SHOWNOACTIVATE);
        println!("window {}", outer.0 as usize);
        let own = sx_window::Window {
            handle: outer.0 as u64,
            process: GetCurrentProcessId(),
        };
        // Only Wine gives it one.
        if let Some(number) = own.number_on_x() {
            println!("on X {number}");
        }

        let mut message = MSG::default();
        while GetMessageW(&raw mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&raw const message);
            DispatchMessageW(&raw const message);
        }
    }
    Ok(())
}

unsafe fn class(name: PCWSTR, function: WNDPROC) {
    let class = WNDCLASSW {
        lpfnWndProc: function,
        lpszClassName: name,
        ..Default::default()
    };
    // SAFETY: see `run`.
    unsafe { RegisterClassW(&raw const class) };
}

unsafe fn make(
    class: PCWSTR,
    more: WINDOW_EX_STYLE,
    style: WINDOW_STYLE,
    place: Place,
    parent: Option<HWND>,
) -> Result<HWND> {
    let (left, top, width, height) = place;
    // SAFETY: see `run`.
    unsafe {
        CreateWindowExW(
            more,
            class,
            None,
            style,
            left,
            top,
            width,
            height,
            parent,
            None::<HMENU>,
            None,
            None,
        )
    }
}

/// The two places in the second value of a message.
fn place(value: isize) -> POINT {
    POINT {
        x: i32::from(value as i16),
        y: i32::from((value >> 16) as i16),
    }
}

/// As JUCE does: an input at `inside` is none when another window is on top
/// there.
fn is_covered(window: HWND, inside: POINT) -> bool {
    let mut there = inside;
    // SAFETY: plain questions.
    unsafe {
        let _ = ClientToScreen(window, &raw mut there);
        ASKS.get() && WindowFromPoint(there) != window
    }
}

/// Where Windows says the pointer is, in the window.
fn asked(window: HWND) -> POINT {
    // SAFETY: plain questions.
    unsafe {
        let mut there = place(GetMessagePos() as isize);
        let _ = ScreenToClient(window, &raw mut there);
        there
    }
}

fn paint(window: HWND, parts: &[(COLORREF, i32, i32)]) {
    let mut paint = PAINTSTRUCT::default();
    // SAFETY: the window is ours, and each brush goes after its use.
    unsafe {
        let context = BeginPaint(window, &raw mut paint);
        let mut inside = RECT::default();
        let _ = GetClientRect(window, &raw mut inside);
        for (colour, left, right) in parts {
            let brush = CreateSolidBrush(*colour);
            let part = RECT {
                left: *left,
                right: (*right).min(inside.right),
                ..inside
            };
            FillRect(context, &raw const part, brush);
            let _ = DeleteObject(brush.into());
        }
        let _ = EndPaint(window, &raw const paint);
    }
}

fn text(field: HWND) -> String {
    let mut text = [0; 64];
    // SAFETY: the field is ours, and Windows knows the size of the text.
    let length = unsafe { GetWindowTextW(field, &mut text) };
    String::from_utf16_lossy(&text[..length as usize])
}

extern "system" fn window(window: HWND, kind: u32, first: WPARAM, second: LPARAM) -> LRESULT {
    match kind {
        WM_PAINT => paint(window, &[(WHITE, 0, i32::MAX)]),
        WM_COMMAND if (first.0 >> 16) as u32 == EN_CHANGE => {
            println!("text {}", text(HWND(second.0 as _)));
        }
        // SAFETY: the end of this thread's messages.
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        // SAFETY: with what Windows gave.
        _ => return unsafe { DefWindowProcW(window, kind, first, second) },
    }
    LRESULT(0)
}

extern "system" fn slider(window: HWND, kind: u32, first: WPARAM, second: LPARAM) -> LRESULT {
    let set = |value: i32| {
        let value = value.clamp(0, SLIDER.2);
        if VALUE.replace(value) != value {
            println!("slider {value}");
            // SAFETY: the window is ours.
            let _ = unsafe { InvalidateRect(Some(window), None, false) };
        }
    };
    match kind {
        WM_PAINT => {
            let value = VALUE.get();
            paint(window, &[(RED, 0, value), (BLUE, value, i32::MAX)]);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_LBUTTONDOWN if !is_covered(window, place(second.0)) => {
            HELD.set(true);
            // SAFETY: the window is ours.
            unsafe { SetCapture(window) };
            set(place(second.0).x);
        }
        WM_LBUTTONUP => {
            HELD.set(false);
            // SAFETY: a plain call.
            let _ = unsafe { ReleaseCapture() };
            println!("released");
        }
        WM_MOUSEMOVE => {
            if ASKS.get() && !INSIDE.replace(true) {
                let mut leave = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: window,
                    dwHoverTime: 0,
                };
                // SAFETY: the structure says its size.
                let _ = unsafe { TrackMouseEvent(&raw mut leave) };
            }
            if HELD.get() {
                set(place(second.0).x);
            }
        }
        MOUSE_LEAVE => {
            INSIDE.set(false);
            // As JUCE does: the last move is one to where the pointer is now.
            if ASKS.get() && HELD.get() {
                set(asked(window).x);
            }
        }
        WM_MOUSEWHEEL => {
            let there = if ASKS.get() {
                asked(window)
            } else {
                let mut there = place(second.0);
                // SAFETY: the window is ours.
                let _ = unsafe { ScreenToClient(window, &raw mut there) };
                there
            };
            let inside = (0..SLIDER.2).contains(&there.x) && (0..SLIDER.3).contains(&there.y);
            if inside && !is_covered(window, there) {
                let turn = i32::from((first.0 >> 16) as i16);
                set(VALUE.get() + turn / 120);
            }
        }
        // SAFETY: with what Windows gave.
        _ => return unsafe { DefWindowProcW(window, kind, first, second) },
    }
    LRESULT(0)
}

extern "system" fn button(window: HWND, kind: u32, first: WPARAM, second: LPARAM) -> LRESULT {
    match kind {
        WM_PAINT => paint(window, &[(GREEN, 0, i32::MAX)]),
        WM_LBUTTONDOWN => {
            let more = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
            // SAFETY: the windows are ours.
            unsafe {
                let mut corner = POINT {
                    x: MENU.0,
                    y: MENU.1,
                };
                if let Ok(outer) = GetParent(window) {
                    let _ = ClientToScreen(outer, &raw mut corner);
                }
                let place = (corner.x, corner.y, MENU.2, MENU.3);
                if let Ok(menu) = make(w!("sample.menu"), more, WS_POPUP, place, None) {
                    let _ = ShowWindow(menu, SW_SHOWNOACTIVATE);
                    SetTimer(Some(menu), 1, 50, None);
                    println!("menu opened");
                }
            }
        }
        // SAFETY: with what Windows gave.
        _ => return unsafe { DefWindowProcW(window, kind, first, second) },
    }
    LRESULT(0)
}

extern "system" fn menu(window: HWND, kind: u32, first: WPARAM, second: LPARAM) -> LRESULT {
    match kind {
        WM_PAINT => paint(window, &[(GREEN, 0, i32::MAX)]),
        WM_LBUTTONDOWN => {
            // SAFETY: the window is ours.
            let _ = unsafe { DestroyWindow(window) };
            println!("chosen {}", place(second.0).y / 20);
        }
        // As JUCE does: a menu is none for a program that is not in front.
        WM_TIMER if ASKS.get() => {
            let mut process = 0;
            // SAFETY: the window is ours, and Windows fills the number.
            unsafe {
                GetWindowThreadProcessId(GetForegroundWindow(), Some(&raw mut process));
                if process != GetCurrentProcessId() {
                    let _ = DestroyWindow(window);
                    println!("menu closed");
                }
            }
        }
        // SAFETY: with what Windows gave.
        _ => return unsafe { DefWindowProcW(window, kind, first, second) },
    }
    LRESULT(0)
}

/// Opens a field in a window of its own, which takes the keyboard.
extern "system" fn opener(window: HWND, kind: u32, first: WPARAM, second: LPARAM) -> LRESULT {
    match kind {
        WM_PAINT => paint(window, &[(WHITE, 0, i32::MAX)]),
        // On the release: the press belongs to this window yet.
        WM_LBUTTONUP => {
            // SAFETY: the windows are ours.
            unsafe {
                let mut corner = POINT {
                    x: POPUP.0,
                    y: POPUP.1,
                };
                if let Ok(outer) = GetParent(window) {
                    let _ = ClientToScreen(outer, &raw mut corner);
                }
                let (more, inside) = (WS_EX_TOOLWINDOW | WS_EX_TOPMOST, (0, 0, POPUP.2, POPUP.3));
                let place = (corner.x, corner.y, POPUP.2, POPUP.3);
                if let Ok(popup) = make(w!("sample.popup"), more, WS_POPUP, place, None)
                    && let Ok(field) = make(
                        w!("EDIT"),
                        WINDOW_EX_STYLE(0),
                        WS_CHILD | WS_VISIBLE,
                        inside,
                        Some(popup),
                    )
                {
                    let _ = ShowWindow(popup, SW_SHOW);
                    let _ = SetFocus(Some(field));
                    println!("field opened");
                }
            }
        }
        // SAFETY: with what Windows gave.
        _ => return unsafe { DefWindowProcW(window, kind, first, second) },
    }
    LRESULT(0)
}

/// The window of that field: it goes when another one gets the keyboard.
extern "system" fn popup(window: HWND, kind: u32, first: WPARAM, second: LPARAM) -> LRESULT {
    match kind {
        WM_COMMAND if (first.0 >> 16) as u32 == EN_CHANGE => {
            println!("value {}", text(HWND(second.0 as _)));
        }
        WM_ACTIVATE if first.0 & 0xffff == 0 => {
            println!("field closed");
            // SAFETY: the window is ours.
            let _ = unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
        // SAFETY: with what Windows gave.
        _ => return unsafe { DefWindowProcW(window, kind, first, second) },
    }
    LRESULT(0)
}
