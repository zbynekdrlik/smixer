//! The windows of plug-ins that run under Wine, seen and worked from this side
//! (#50). It needs `SMIXER_TEST_WINE`, `SMIXER_TEST_WINDOWS` as the tests of
//! live chains do, and a display: CI's job `wine` runs it.
#![allow(clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use sx_host::{Home, Keeper, LiveChain, Plugin, Room, SavedState, Setting};
use sx_testplug::Settings;
use sx_window::{Hand, Input, NOTCH, Picture, Pictures, Spot, Window, WindowError};

const LONG: Duration = Duration::from_secs(60);

fn said(name: &str) -> PathBuf {
    let value = std::env::var_os(name).unwrap_or_else(|| panic!("{name} is not said"));
    PathBuf::from(value)
}

/// One plug-in with this gain in a rack under Wine. Each has its own `file`:
/// whoever writes over one that is loaded takes the plug-in's code from under it.
fn rack(file: PathBuf, gain: f64) -> (LiveChain, Keeper) {
    let windows = said("SMIXER_TEST_WINDOWS");
    std::fs::copy(windows.join("sx_testplug.dll"), &file).expect("it was built");
    let settings = Settings {
        gain,
        ..Settings::default()
    };
    let plugin = Plugin {
        file,
        state: Some(SavedState::raw(settings.to_state())),
    };
    let program = windows.join("sx-probe.exe");
    let setting = Setting {
        rate: 96_000,
        quantum: 1024,
        turn: (0, 1),
        room: Room::default(),
        variables: vec![(sx_testplug::WINDOW.into(), "1".into())],
        home: Home::Rack(vec![said("SMIXER_TEST_WINE").into(), program.into()]),
    };
    LiveChain::open(Path::new("not used"), &[plugin], &setting).expect("the chain starts")
}

/// The window as it is shown.
struct Shown {
    window: Window,
    told: Receiver<Result<Picture, WindowError>>,
    _pictures: Pictures,
}

impl Shown {
    fn open(keeper: &Keeper) -> Self {
        let window = keeper.open_window(0).expect("it has a window");
        let area = window.area().expect("it is on the display");
        assert_eq!((area.width, area.height), (200, 40));
        let (tell, told) = channel();
        let pictures = Pictures::start(window, sx_window::Settings::default(), move |picture| {
            let _ = tell.send(picture);
        });
        Self {
            window,
            told,
            _pictures: pictures.expect("it is shown"),
        }
    }

    /// Waits until the slider in the picture is red up to here, and blue from
    /// here on.
    fn until(&self, wanted: usize) {
        let mut seen = Vec::new();
        loop {
            match self.told.recv_timeout(LONG) {
                Ok(Ok(picture)) => {
                    let at = slider(&picture);
                    // A JPEG is not sharp to the pixel.
                    if at.abs_diff(wanted) <= 2 {
                        return;
                    }
                    seen.push(at);
                }
                other => panic!("never at {wanted}, only at {seen:?}, then {other:?}"),
            }
        }
    }
}

/// How many pixels of the middle row are red.
fn slider(picture: &Picture) -> usize {
    let mut decoder = jpeg_decoder::Decoder::new(&*picture.jpeg);
    let pixels = decoder.decode().expect("it is a JPEG");
    let row = picture.width as usize * 3;
    let middle = pixels.chunks_exact(row).nth(picture.height as usize / 2);
    let (middle, _) = middle.expect("it has rows").as_chunks::<3>();
    let is_red = |pixel: &&[u8; 3]| pixel[0] > 128 && pixel[2] < 128;
    middle.iter().filter(is_red).count()
}

/// Waits until the plug-in says this gain.
fn until_gain(keeper: &Keeper, wanted: f64) {
    let end = Instant::now() + LONG;
    loop {
        let knobs = keeper.knobs(0).expect("it runs");
        let gain = knobs.iter().find(|knob| knob.title == "Gain");
        let gain = gain.unwrap_or_else(|| panic!("no gain in {knobs:?}")).at;
        if (gain - wanted).abs() < 1e-3 {
            return;
        }
        assert!(Instant::now() < end, "the gain is {gain}, not {wanted}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn at(x: i32) -> Spot {
    Spot { x, y: 20 }
}

#[test]
fn the_windows_of_two_chains_under_wine_are_shown_and_worked() {
    let folder = tempfile::tempdir().expect("a folder");
    let (_one_sound, one) = rack(folder.path().join("one.vst3"), 0.25);
    let (_two_sound, two) = rack(folder.path().join("two.vst3"), 0.5);
    let first = Shown::open(&one);
    first.until(50);
    let second = Shown::open(&two);
    second.until(100);

    // The pointer goes to the one that is meant, whichever lies on top.
    for (keeper, shown) in [(&one, &first), (&two, &second), (&one, &first)] {
        let mut hand = Hand::with_answers(shown.window).expect("it can be worked");
        hand.act(&Input::Press(at(20))).expect("it is there");
        shown.until(20);
        hand.act(&Input::Move(at(150))).expect("it is held");
        shown.until(150);
        hand.act(&Input::Release(at(150))).expect("it lets go");
        until_gain(keeper, 0.75);
        // For this one it asks Windows where the pointer is.
        let wheel = Input::Wheel {
            at: at(150),
            turn: 5 * NOTCH,
        };
        hand.act(&wheel).expect("it is there");
        until_gain(keeper, 0.8);
    }

    one.close_window(0).expect("it runs");
    let end = loop {
        if let Err(error) = first.told.recv_timeout(LONG).expect("it is told") {
            break error;
        }
    };
    assert_eq!(end, WindowError::Gone);
    assert_eq!(first.window.area(), Err(WindowError::Gone));
    // And it opens again.
    Shown::open(&one).until(160);
}
