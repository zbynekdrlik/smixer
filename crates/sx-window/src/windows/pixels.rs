//! Windows Graphics Capture of one window, after fohmixer 2.0.0
//! (`plugwin/wgc.rs`): Windows hands over a frame whenever the window changed,
//! also when it lies behind others, and reads nothing from the screen for it.
//! The frame stays on the graphics card until a picture is due.
//!
//! Windows 10 draws a yellow border around the window on the computer's own
//! screen and lets nobody switch it off. It is not in the picture.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureAccess,
    GraphicsCaptureAccessKind, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{HMODULE, HWND, RECT};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::Com::CoIncrementMTAUsage;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsWindowVisible};
use windows::core::Interface;

use super::{Scaling, area_of, client, menu, menus_of, shown};
use crate::pictures::{Bell, Source};
use crate::raster::{PIXEL, Raster};
use crate::{Area, Window, WindowError};

/// The frames Windows has room for: the newest one that waits for its picture,
/// the one being read, and the one Windows writes.
const FRAMES: i32 = 3;

/// By so many pixels a frame may be larger than Windows says the window is.
const SLACK: u32 = 2;

fn no_picture(what: &str) -> impl Fn(windows::core::Error) -> WindowError {
    move |error| WindowError::NoPicture(format!("{what}: {error}"))
}

/// One window's pixels. The order of the fields is the one they end in.
pub(crate) struct Pixels {
    window: Window,
    bell: Arc<Bell>,
    capture: Capture,
    /// The inside of the window as the newest frame had it.
    inside: Option<Raster>,
    menus: Vec<(HWND, Area)>,
    /// The menus that opened, closed or moved since the last picture.
    new_menus: bool,
    /// So many frames were looked at, and why the last one was left out.
    frames: u32,
    left_out: Option<String>,
    _scaling: Scaling,
}

impl Pixels {
    /// For the thread that takes the pictures. The bell rings with each frame.
    pub(crate) fn open(window: Window, bell: &Arc<Bell>) -> Result<Self, WindowError> {
        hold_the_runtime()?;
        let (found, _) = shown(window)?;
        let scaling = Scaling::of(found);
        Ok(Self {
            window,
            bell: Arc::clone(bell),
            capture: Capture::start(found, bell, None)?,
            inside: None,
            menus: Vec::new(),
            new_menus: false,
            frames: 0,
            left_out: None,
            _scaling: scaling,
        })
    }
}

impl Source for Pixels {
    fn look(&mut self) -> Result<bool, WindowError> {
        let (window, thread) = shown(self.window)?;
        let menus = menus_of(window, thread);
        self.new_menus |= menus != self.menus;
        self.menus = menus;
        Ok(self.new_menus || !self.menus.is_empty())
    }

    fn parts(&mut self) -> Result<Vec<(Area, Raster)>, WindowError> {
        let (window, _) = shown(self.window)?;
        let area = client(window).ok_or(WindowError::Gone)?;
        match self.capture.newest(window, &area)? {
            Newest::Raster(raster) => self.inside = Some(raster),
            // Only a new capture begins with a frame at once. One with more room
            // would wait until the window changes again.
            Newest::OtherSize(size) => {
                self.frames += 1;
                self.left_out = Some(format!(
                    "it was {} x {} and there was room for {} x {}",
                    size.Width, size.Height, self.capture.size.Width, self.capture.size.Height
                ));
                self.capture = Capture::start(window, &self.bell, Some(size))?;
            }
            Newest::LeftOut(why) => {
                self.frames += 1;
                self.left_out = Some(why);
            }
            Newest::None => {}
        }
        let Some(inside) = &self.inside else {
            return Ok(Vec::new());
        };
        let area = Area {
            width: inside.width,
            height: inside.height,
            ..area
        };
        let mut parts = vec![(area, inside.clone())];
        for (menu, area) in self.menus.iter().rev() {
            match menu::print(*menu, area) {
                Ok(raster) => parts.push((*area, raster)),
                // It may have closed just now.
                Err(error) if self.new_menus => {
                    tracing::warn!("a menu of a plug-in is not in the picture: {error}");
                }
                Err(_) => {}
            }
        }
        self.new_menus = false;
        Ok(parts)
    }

    fn account(&self) -> String {
        let window = format!(
            "the capture has room for {} x {}, the window {}",
            self.capture.size.Width,
            self.capture.size.Height,
            standing(self.window)
        );
        match &self.left_out {
            Some(why) => format!(
                "{} frames came and the last one was left out: {why}; {window}",
                self.frames
            ),
            None => format!("Windows handed over no frame; {window}"),
        }
    }
}

/// How the window stands on the desktop, for the log.
fn standing(window: Window) -> String {
    let (window, _) = match shown(window) {
        Ok(window) => window,
        Err(error) => return error.to_string(),
    };
    let place = |area: Result<Area, WindowError>| match area {
        Ok(area) => format!(
            "{} x {} at {}, {}",
            area.width, area.height, area.left, area.top
        ),
        Err(error) => error.to_string(),
    };
    let mut cloaked = 0_u32;
    // SAFETY: plain questions about the window; Windows fills the number, whose
    // size is given.
    let (is_visible, asked) = unsafe {
        (
            IsWindowVisible(window).as_bool(),
            DwmGetWindowAttribute(
                window,
                DWMWA_CLOAKED,
                (&raw mut cloaked).cast(),
                size_of::<u32>() as u32,
            ),
        )
    };
    let inside = client(window).ok_or(WindowError::Gone);
    format!(
        "is {}, its inside {}, visible: {is_visible}, cloaked: {}",
        place(bounds(window)),
        place(inside),
        asked.map_or_else(|error| error.to_string(), |()| cloaked.to_string())
    )
}

/// What the newest frame gave.
enum Newest {
    /// There was none.
    None,
    Raster(Raster),
    /// It does not show the window as it is now, and this is why.
    LeftOut(String),
    /// The window has another size than the capture has room for: this one.
    OtherSize(SizeInt32),
}

struct Capture {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    arrived: i64,
    waits: Arc<Mutex<Option<Direct3D11CaptureFrame>>>,
    size: SizeInt32,
}

impl Capture {
    /// With room for frames of `size`, or of the size Windows says.
    fn start(window: HWND, bell: &Arc<Bell>, size: Option<SizeInt32>) -> Result<Self, WindowError> {
        if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
            return Err(WindowError::NoPicture(
                "this Windows has no Windows Graphics Capture".into(),
            ));
        }
        let (device, context, for_capture) = graphics()?;
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .map_err(no_picture("no capture of windows"))?;
        // SAFETY: Windows itself checks the handle.
        let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(window) }
            .map_err(no_picture("it refuses this window"))?;
        let size = size
            .map_or_else(|| item.Size(), Ok)
            .map_err(no_picture("the window has no size"))?;
        let format = DirectXPixelFormat::B8G8R8A8UIntNormalized;
        let pool =
            Direct3D11CaptureFramePool::CreateFreeThreaded(&for_capture, format, FRAMES, size)
                .map_err(no_picture("no room for frames"))?;
        let session = pool
            .CreateCaptureSession(&item)
            .map_err(no_picture("no capture"))?;

        let waits: Arc<Mutex<Option<Direct3D11CaptureFrame>>> = Arc::default();
        let arrived = pool.FrameArrived(&TypedEventHandler::new({
            let (waits, bell) = (Arc::clone(&waits), Arc::clone(bell));
            move |pool: windows::core::Ref<'_, Direct3D11CaptureFramePool>, _| {
                if let Some(pool) = pool.as_ref() {
                    let older = lock(&waits).replace(pool.TryGetNextFrame()?);
                    bell.change();
                    if let Some(older) = older {
                        older.Close()?;
                    }
                }
                Ok(())
            }
        }));
        // From here on `drop` ends what was begun.
        let capture = Self {
            device,
            context,
            arrived: arrived.map_err(no_picture("no frames"))?,
            pool,
            session,
            waits,
            size,
        };
        // Where Windows does not know the one or refuses the other, the capture
        // goes on with its border.
        let borderless =
            GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless)
                .and_then(|asked| asked.join())
                .and_then(|_| capture.session.SetIsBorderRequired(false));
        if let Err(error) = borderless {
            tracing::debug!("the window has a yellow border while it is shown: {error}");
        }
        let started = capture
            .session
            .SetIsCursorCaptureEnabled(false)
            .and_then(|()| capture.session.StartCapture());
        started.map_err(no_picture("the capture does not start"))?;
        Ok(capture)
    }

    /// The part of the newest frame that shows `inside` of the window.
    fn newest(&self, window: HWND, inside: &Area) -> Result<Newest, WindowError> {
        let Some(frame) = lock(&self.waits).take() else {
            return Ok(Newest::None);
        };
        let failed = no_picture("a frame could not be read");
        let raster = (|| {
            let size = frame.ContentSize().map_err(&failed)?;
            if size != self.size {
                return Ok(Newest::OtherSize(size));
            }
            let whole = bounds(window)?;
            let side = |length: i32| u32::try_from(length).unwrap_or(0);
            let (width, height) = (side(size.Width), side(size.Height));
            if width.abs_diff(whole.width) > SLACK || height.abs_diff(whole.height) > SLACK {
                // From before the window got its size; the next one is on its way.
                return Ok(Newest::LeftOut(format!(
                    "it was {width} x {height} of a window of {} x {}",
                    whole.width, whole.height
                )));
            }
            let frame_area = Area {
                width,
                height,
                ..whole
            };
            let Some(part) = inside.in_picture_of(&frame_area) else {
                return Ok(Newest::LeftOut(format!(
                    "the inside {inside:?} is not in {frame_area:?}"
                )));
            };
            let surface = frame.Surface().map_err(&failed)?;
            let access: IDirect3DDxgiInterfaceAccess = surface.cast().map_err(&failed)?;
            // SAFETY: the surface of a frame of Direct3D 11 is such a texture.
            let texture: ID3D11Texture2D = unsafe { access.GetInterface() }.map_err(&failed)?;
            self.read(&texture, &part).map(Newest::Raster)
        })();
        // Windows gets the room back in any case.
        let _ = frame.Close();
        raster
    }

    /// Copies `part` out of the memory of the graphics card.
    fn read(&self, frame: &ID3D11Texture2D, part: &Area) -> Result<Raster, WindowError> {
        let failed = no_picture("a frame could not be read");
        let (left, top) = (part.left.cast_unsigned(), part.top.cast_unsigned());
        let (width, height) = (part.width, part.height);
        let format = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0.cast_unsigned(),
            ..Default::default()
        };
        let part = D3D11_BOX {
            left,
            top,
            front: 0,
            right: left + width,
            bottom: top + height,
            back: 1,
        };
        let mut copy = None;
        let mut rows = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: the copy has the size of the part, which lies inside the frame.
        // The rows are read between Map and Unmap only, each at the distance
        // that Direct3D says.
        let pixels = unsafe {
            self.device
                .CreateTexture2D(&raw const format, None, Some(&raw mut copy))
                .map_err(&failed)?;
            let copy = copy.ok_or_else(|| WindowError::NoPicture("no room for a copy".into()))?;
            self.context
                .CopySubresourceRegion(&copy, 0, 0, 0, 0, frame, 0, Some(&raw const part));
            self.context
                .Map(&copy, 0, D3D11_MAP_READ, 0, Some(&raw mut rows))
                .map_err(&failed)?;
            let length = width as usize * PIXEL;
            let mut pixels = Vec::with_capacity(length * height as usize);
            for row in 0..height as usize {
                let row = rows.pData.cast::<u8>().add(row * rows.RowPitch as usize);
                pixels.extend_from_slice(std::slice::from_raw_parts(row, length));
            }
            self.context.Unmap(&copy, 0);
            pixels
        };
        Ok(Raster {
            width,
            height,
            pixels,
        })
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        // What fails here is over already.
        let _ = self.pool.RemoveFrameArrived(self.arrived);
        let _ = self.session.Close();
        if let Some(frame) = lock(&self.waits).take() {
            let _ = frame.Close();
        }
        let _ = self.pool.Close();
    }
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The visible part of the window with its frame: what Windows captures.
fn bounds(window: HWND) -> Result<Area, WindowError> {
    let whole = || {
        let mut whole = RECT::default();
        // SAFETY: Windows itself checks the handle, and fills the rectangle.
        unsafe { GetWindowRect(window, &raw mut whole) }
            .map_err(no_picture("the window has no place"))?;
        Ok(area_of(whole))
    };
    let mut visible = RECT::default();
    // SAFETY: Windows fills the rectangle, whose size is given.
    unsafe {
        DwmGetWindowAttribute(
            window,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut visible).cast(),
            size_of::<RECT>() as u32,
        )
    }
    .map_err(no_picture("the window has no place"))?;
    let told = whole()?;
    let real = {
        let _scaling = Scaling::real();
        whole()?
    };
    // This one is in the screen's pixels, whoever asks.
    Ok(area_of(visible).as_in(&real, &told))
}

/// The graphics card, or Windows' own stand-in on a computer without one; and
/// the same for the capture.
fn graphics() -> Result<(ID3D11Device, ID3D11DeviceContext, IDirect3DDevice), WindowError> {
    let made = |driver| {
        let (mut device, mut context) = (None, None);
        // SAFETY: Windows fills both.
        unsafe {
            D3D11CreateDevice(
                None,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&raw mut device),
                None,
                Some(&raw mut context),
            )
        }?;
        device.zip(context).ok_or_else(windows::core::Error::empty)
    };
    let failed = no_picture("no graphics card");
    let (device, context) = made(D3D_DRIVER_TYPE_HARDWARE)
        .or_else(|_| made(D3D_DRIVER_TYPE_WARP))
        .map_err(&failed)?;
    // The capture uses it from threads of its own.
    let several: ID3D11Multithread = context.cast().map_err(&failed)?;
    // SAFETY: a plain switch.
    let _ = unsafe { several.SetMultithreadProtected(true) };
    let shared: IDXGIDevice = device.cast().map_err(&failed)?;
    // SAFETY: the device is one of Direct3D 11.
    let for_capture = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&shared) }
        .and_then(|device| device.cast())
        .map_err(&failed)?;
    Ok((device, context, for_capture))
}

/// Has the Windows Runtime, which the capture belongs to, stay for as long as
/// this process lives. Were it to go with the thread that takes the pictures,
/// Windows would unload the capture while a thread of the capture's own is still
/// in it, and this process would break off.
fn hold_the_runtime() -> Result<(), WindowError> {
    static HELD: Mutex<bool> = Mutex::new(false);
    let mut held = lock(&HELD);
    if !*held {
        // SAFETY: a plain call. What it gives is for giving the runtime back.
        unsafe { CoIncrementMTAUsage() }.map_err(no_picture("no Windows Runtime"))?;
        *held = true;
    }
    Ok(())
}
