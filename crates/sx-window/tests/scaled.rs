//! The pictures on a scaled screen, in a process of its own: the scale is that
//! of everybody at the computer. It wants a screen that Windows can scale, for
//! instance one of 1920 x 1080.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::panic)]
// Windows' own functions.
#![allow(unsafe_code)]

use std::sync::mpsc::channel;
use std::time::Duration;

use sx_window::{Hand, Input, Pictures, Settings};
use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_DEVICE_INFO_TYPE, DISPLAYCONFIG_MODE_INFO,
    DISPLAYCONFIG_PATH_INFO, DisplayConfigGetDeviceInfo, DisplayConfigSetDeviceInfo,
    GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};

mod sample;

use sample::{LONG, Sample, at, colour};

/// The scale of the first screen, as Windows' own settings read and set it; no
/// function that is written down does. It counts the steps from the scale that
/// Windows advises.
#[repr(C)]
#[derive(Default)]
struct Read {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    least: i32,
    is: i32,
    most: i32,
}

#[repr(C)]
#[derive(Default)]
struct Set {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    to: i32,
}

fn header(kind: i32, size: usize) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
    let (mut paths, mut modes) = (0, 0);
    // SAFETY: Windows fills the numbers and then as many places as it said.
    unsafe {
        let asked =
            GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &raw mut paths, &raw mut modes);
        asked.ok().unwrap();
        let mut path = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
        let mut mode = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
        let asked = QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &raw mut paths,
            path.as_mut_ptr(),
            &raw mut modes,
            mode.as_mut_ptr(),
            None,
        );
        asked.ok().unwrap();
        DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_TYPE(kind),
            size: u32::try_from(size).unwrap(),
            adapterId: path[0].sourceInfo.adapterId,
            id: path[0].sourceInfo.id,
        }
    }
}

/// The screen as it was, for when this is dropped.
struct Scaled(i32);

impl Scaled {
    /// One step larger than it is: 125 % where it was 100 %.
    fn up() -> Self {
        let mut read = Read {
            header: header(-3, size_of::<Read>()),
            ..Read::default()
        };
        // SAFETY: the header begins the structure and says its size.
        let asked = unsafe { DisplayConfigGetDeviceInfo((&raw mut read).cast()) };
        assert_eq!(asked, 0, "the screen's scale is not told");
        assert!(read.is < read.most, "this screen cannot be scaled further");
        Self::set(read.is + 1);
        Self(read.is)
    }

    fn set(to: i32) {
        let set = Set {
            header: header(-4, size_of::<Set>()),
            to,
        };
        // SAFETY: as in `up`.
        let done = unsafe { DisplayConfigSetDeviceInfo((&raw const set).cast()) };
        assert_eq!(done, 0, "the screen is not scaled");
        std::thread::sleep(Duration::from_secs(2));
    }
}

impl Drop for Scaled {
    fn drop(&mut self) {
        Self::set(self.0);
    }
}

#[test]
fn a_window_that_windows_enlarges_is_whole_in_the_pictures() {
    let _scaled = Scaled::up();
    let sample = Sample::new();
    let (sender, pictures) = channel();
    let _pictures = Pictures::start(sample.window, Settings::default(), move |picture| {
        let _ = sender.send(picture);
    })
    .unwrap();
    // Close to every side of the slider, which is 200 x 20 at 20, 20.
    let slider = [
        (23, 23, 'b'),
        (216, 36, 'b'),
        (16, 30, 'w'),
        (223, 30, 'w'),
        (120, 16, 'w'),
        (120, 43, 'w'),
    ];
    let picture = pictures.recv_timeout(LONG).unwrap().unwrap();
    assert_eq!((picture.width, picture.height), (320, 120));
    for (x, y, is) in slider {
        assert_eq!(colour(&picture, at(x, y)), is, "{x}, {y}");
    }

    let mut hand = Hand::new(sample.window).unwrap();
    for input in [Input::Press(at(250, 30)), Input::Release(at(250, 30))] {
        hand.act(&input).unwrap();
    }
    let menu = loop {
        let picture = pictures.recv_timeout(LONG).unwrap().unwrap();
        // It opens before it is painted.
        if picture.corner == at(40, 0) && colour(&picture, at(-20, 60)) == 'g' {
            break picture;
        }
    };
    assert_eq!((menu.width, menu.height), (360, 120));
    // Its three lines are 100 x 60 at -40, 30.
    for (x, y, is) in [(-37, 33, 'g'), (56, 86, 'g'), (63, 80, 'w'), (100, 30, 'b')] {
        assert_eq!(colour(&menu, at(x, y)), is, "{x}, {y}");
    }
}
