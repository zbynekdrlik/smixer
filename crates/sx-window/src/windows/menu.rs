//! The picture of a menu.
//!
//! Windows Graphics Capture takes no menus: Windows 10 refuses every window
//! that Alt+Tab would not list. So Windows prints them, from what it has of them
//! for the screen. It does not say when one changes, so this is done again and
//! again while a menu is open, and never otherwise.

use std::ffi::c_void;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, GdiFlush, HBITMAP, HDC, SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::UI::WindowsAndMessaging::{IsHungAppWindow, PW_RENDERFULLCONTENT};

use super::refused;
use crate::raster::{PIXEL, Raster};
use crate::{Area, WindowError};

/// The whole of `menu`, whose size is that of `area`.
pub(super) fn print(menu: HWND, area: &Area) -> Result<Raster, WindowError> {
    // SAFETY: a plain question about the window.
    if unsafe { IsHungAppWindow(menu) }.as_bool() {
        // Windows would wait for it.
        return Err(WindowError::NoPicture("the plug-in hangs".into()));
    }
    let sheet = Sheet::new(area.width, area.height)?;
    // SAFETY: the sheet is there, and as large as the window.
    let printed = unsafe {
        PrintWindow(
            menu,
            sheet.context,
            PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT),
        )
    };
    if !printed.as_bool() {
        return Err(refused(windows::core::Error::from_thread()));
    }
    let length = area.width as usize * area.height as usize * PIXEL;
    // SAFETY: Windows made the bitmap of this size, with four bytes for a pixel
    // and rows without gaps, and is done with it after GdiFlush. It lives as
    // long as the sheet.
    let pixels = unsafe {
        let _ = GdiFlush();
        std::slice::from_raw_parts(sheet.pixels.cast::<u8>(), length)
    };
    Ok(Raster {
        width: area.width,
        height: area.height,
        pixels: pixels.to_vec(),
    })
}

/// A bitmap to print on.
struct Sheet {
    context: HDC,
    bitmap: HBITMAP,
    pixels: *const c_void,
}

impl Sheet {
    fn new(width: u32, height: u32) -> Result<Self, WindowError> {
        let too_large = |_| WindowError::NoPicture("the menu is too large".into());
        let format = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: i32::try_from(width).map_err(too_large)?,
                // Negative: the first row is the upper one.
                biHeight: -i32::try_from(height).map_err(too_large)?,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = std::ptr::null_mut();
        // SAFETY: the format is complete, and Windows fills the address. What was
        // made is taken away in `drop`, also when the bitmap fails.
        unsafe {
            let context = CreateCompatibleDC(None);
            let mut sheet = Self {
                context,
                bitmap: HBITMAP::default(),
                pixels: std::ptr::null(),
            };
            sheet.bitmap = CreateDIBSection(
                Some(context),
                &raw const format,
                DIB_RGB_COLORS,
                &raw mut pixels,
                None,
                0,
            )
            .map_err(refused)?;
            sheet.pixels = pixels;
            SelectObject(context, sheet.bitmap.into());
            Ok(sheet)
        }
    }
}

impl Drop for Sheet {
    fn drop(&mut self) {
        // SAFETY: both are ours, and nobody uses them any more. The context goes
        // first because it holds the bitmap.
        unsafe {
            let _ = DeleteDC(self.context);
            let _ = DeleteObject(self.bitmap.into());
        }
    }
}
