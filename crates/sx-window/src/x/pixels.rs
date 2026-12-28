//! The pixels of one window: X keeps a picture of it, also of what lies behind
//! other windows, and says when something was drawn into it.

use std::sync::Arc;
use std::thread::JoinHandle;

use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::composite::{ConnectionExt as _, Redirect};
use x11rb::protocol::damage::{ConnectionExt as _, ReportLevel};
use x11rb::protocol::xproto::{
    ChangeWindowAttributesAux, ConnectionExt as _, CreateWindowAux, EventMask, ImageFormat,
    ImageOrder, WindowClass,
};

use super::{Display, there};
use crate::pictures::{Bell, Source};
use crate::raster::{PIXEL, Raster};
use crate::{Area, Window, WindowError};

pub(crate) struct Pixels {
    display: Arc<Display>,
    window: Window,
    /// What was drawn into the window since the last picture, as X counts it.
    drawn: u32,
    /// A window of ours that is never seen: its end ends the listener.
    end: u32,
    listener: Option<JoinHandle<()>>,
    menus: Vec<(u32, Area)>,
    /// The menus that opened, closed or moved since the last picture.
    new_menus: bool,
    /// Why there was no picture the last time.
    left_out: Option<String>,
}

impl Pixels {
    /// For the thread that takes the pictures. The bell rings when something was
    /// drawn.
    pub(crate) fn open(window: Window, bell: &Arc<Bell>) -> Result<Self, WindowError> {
        let display = Display::open()?;
        let (to, root) = (&display.to, display.root);
        let own = display.found(window)?;
        let format = to.setup().pixmap_formats.iter().find(|it| it.depth == 24);
        let bits = format.map(|format| usize::from(format.bits_per_pixel));
        if (to.setup().image_byte_order, bits) != (ImageOrder::LSB_FIRST, Some(8 * PIXEL)) {
            return Err(WindowError::NoPicture(
                "the display has other pixels than blue, green and red in four bytes".into(),
            ));
        }
        to.composite_query_version(0, 4)?.reply()?;
        to.damage_query_version(1, 1)?.reply()?;
        keep(&display, own)?;
        let listens = ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY);
        to.change_window_attributes(own, &listens)?.check()?;
        let drawn = to.generate_id()?;
        to.damage_create(drawn, own, ReportLevel::NON_EMPTY)?
            .check()?;
        let end = to.generate_id()?;
        let hidden = CreateWindowAux::new().event_mask(EventMask::STRUCTURE_NOTIFY);
        to.create_window(
            0,
            end,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            0,
            &hidden,
        )?
        .check()?;
        let display = Arc::new(display);
        let listener = std::thread::Builder::new().name("window's display".into());
        let listener = listener.spawn({
            let (display, bell) = (Arc::clone(&display), Arc::clone(bell));
            move || listen(&display, &bell)
        });
        let listener = listener.map_err(|error| WindowError::Refused(error.to_string()))?;
        bell.change();
        Ok(Self {
            display,
            window,
            drawn,
            end,
            listener: Some(listener),
            menus: Vec::new(),
            new_menus: false,
            left_out: None,
        })
    }

    /// The window as it is now; none while it is not on the display.
    fn picture(&mut self, window: u32) -> Result<Option<(Area, Raster)>, WindowError> {
        let to = &self.display.to;
        let Area { left, top, .. } = self.display.area(window)?;
        // X keeps another picture for each size the window had.
        let kept = to.generate_id()?;
        if let Err(error) = to.composite_name_window_pixmap(window, kept)?.check() {
            self.left_out = Some(WindowError::from(error).to_string());
            return Ok(None);
        }
        let picture = self.pixels(kept);
        to.free_pixmap(kept)?.ignore_error();
        let raster = picture?;
        self.left_out = None;
        let area = Area {
            left,
            top,
            width: raster.width,
            height: raster.height,
        };
        Ok(Some((area, raster)))
    }

    fn pixels(&self, kept: u32) -> Result<Raster, WindowError> {
        let to = &self.display.to;
        let size = to.get_geometry(kept)?.reply()?;
        let (width, height) = (size.width, size.height);
        let all = to.get_image(ImageFormat::Z_PIXMAP, kept, 0, 0, width, height, !0)?;
        let pixels = all.reply()?.data;
        if pixels.len() != usize::from(width) * usize::from(height) * PIXEL {
            let what = format!("{} bytes for {width} x {height}", pixels.len());
            return Err(WindowError::NoPicture(what));
        }
        Ok(Raster {
            width: width.into(),
            height: height.into(),
            pixels,
        })
    }
}

/// Has X keep a picture of the window for as long as we are there.
fn keep(display: &Display, window: u32) -> Result<(), WindowError> {
    let kept = display
        .to
        .composite_redirect_window(window, Redirect::AUTOMATIC)?;
    // A window that is gone is seen at the next look.
    there(kept.check()).map(|_| ())
}

/// Rings until the window is gone, or the one that is there to end this.
fn listen(display: &Display, bell: &Bell) {
    loop {
        match display.to.wait_for_event() {
            // The next look at the window says why.
            Ok(Event::DestroyNotify(_)) | Err(_) => return,
            Ok(Event::DamageNotify(_) | Event::ConfigureNotify(_) | Event::MapNotify(_)) => {
                bell.change();
            }
            Ok(_) => {}
        }
    }
}

impl Source for Pixels {
    fn look(&mut self) -> Result<bool, WindowError> {
        self.display.found(self.window)?;
        let menus = self.display.menus_of(self.window)?;
        for (menu, _) in &menus {
            if !self.menus.iter().any(|(known, _)| known == menu) {
                keep(&self.display, *menu)?;
            }
        }
        self.new_menus |= menus != self.menus;
        self.menus = menus;
        Ok(self.new_menus || !self.menus.is_empty())
    }

    fn parts(&mut self) -> Result<Vec<(Area, Raster)>, WindowError> {
        let window = self.display.found(self.window)?;
        // What is drawn from here on rings again.
        let seen = self.display.to.damage_subtract(self.drawn, 0u32, 0u32)?;
        seen.check()?;
        let Some(inside) = self.picture(window)? else {
            return Ok(Vec::new());
        };
        let mut parts = vec![inside];
        for (menu, _) in self.menus.clone().into_iter().rev() {
            match self.picture(menu) {
                Ok(picture) => parts.extend(picture),
                // It closed meanwhile.
                Err(WindowError::Gone | WindowError::Refused(_)) => {}
                Err(error) => return Err(error),
            }
        }
        self.new_menus = false;
        Ok(parts)
    }

    fn account(&self) -> String {
        match &self.left_out {
            Some(why) => format!("the display keeps no picture of it: {why}"),
            None => "nothing was drawn".into(),
        }
    }
}

impl Drop for Pixels {
    fn drop(&mut self) {
        // Without a connection the listener has ended by itself.
        if let Ok(asked) = self.display.to.destroy_window(self.end) {
            let _ = asked.check();
        }
        if let Some(listener) = self.listener.take()
            && listener.join().is_err()
        {
            tracing::error!("the thread that listens to the display broke");
        }
    }
}
