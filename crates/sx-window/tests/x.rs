//! Windows on a display of X, as the plug-ins under Wine have them. Each test has
//! a display of its own in memory, so none meets the pointer of another one.
#![cfg(not(windows))]
#![allow(clippy::unwrap_used, clippy::panic)]

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use sx_window::{Area, Hand, Input, Key, NOTCH, Picture, Pictures, Settings, Spot};
use sx_window::{Window, WindowError};
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    AtomEnum, ConfigureWindowAux, ConnectionExt as _, CreateGCAux, CreateWindowAux, EventMask,
    InputFocus, PropMode, Rectangle, StackMode, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

/// For what comes at once, but not on a computer that has much else to do.
const LONG: Duration = Duration::from_secs(20);
/// Says to a test that it has its display.
const HAS_DISPLAY: &str = "SX_WINDOW_HAS_DISPLAY";

const RED: u32 = 0x00ff_0000;
const GREEN: u32 = 0x0000_ff00;
const BLUE: u32 = 0x0000_00ff;

/// Runs the test `name`, which this is called from, once more in a process with
/// a display, and `test` there. What it needs is `Xvfb`.
fn on_a_display(name: &str, test: impl FnOnce()) {
    if std::env::var_os(HAS_DISPLAY).is_some() {
        return test();
    }
    let mut server = Command::new("Xvfb")
        .args(["-displayfd", "1", "-screen", "0", "800x600x24"])
        .args(["-nolisten", "tcp"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap_or_else(|error| panic!("Xvfb, of the package xvfb: {error}"));
    let mut number = String::new();
    let mut said = BufReader::new(server.stdout.take().unwrap());
    said.read_line(&mut number).unwrap();
    let ended = again(name, &format!(":{}", number.trim()));
    let _ = server.kill();
    let _ = server.wait();
    assert!(ended, "it failed on its display");
}

fn again(name: &str, display: &str) -> bool {
    let mut test = Command::new(std::env::current_exe().unwrap());
    test.args([name, "--exact", "--nocapture"]);
    test.env(HAS_DISPLAY, "1").env("DISPLAY", display);
    test.status().unwrap().success()
}

fn at(x: i32, y: i32) -> Spot {
    Spot { x, y }
}

/// A program with windows, in this process.
struct Program {
    to: RustConnection,
    root: u32,
}

impl Program {
    fn new() -> Self {
        let (to, screen) = RustConnection::connect(None).unwrap();
        let root = to.setup().roots[screen].root;
        Self { to, root }
    }

    fn window(&self, area: Area, colour: u32, is_menu: bool) -> Window {
        let number = self.to.generate_id().unwrap();
        let events = EventMask::BUTTON_PRESS
            | EventMask::BUTTON_RELEASE
            | EventMask::POINTER_MOTION
            | EventMask::KEY_PRESS;
        let how = CreateWindowAux::new()
            .background_pixel(colour)
            .override_redirect(u32::from(is_menu))
            .event_mask(events);
        let (x, y) = (area.left as i16, area.top as i16);
        let (width, height) = (area.width as u16, area.height as u16);
        let class = WindowClass::INPUT_OUTPUT;
        self.to
            .create_window(0, number, self.root, x, y, width, height, 0, class, 0, &how)
            .unwrap()
            .check()
            .unwrap();
        let process = self.to.intern_atom(false, b"_NET_WM_PID").unwrap();
        let process = process.reply().unwrap().atom;
        let mine = [std::process::id()];
        self.to
            .change_property32(
                PropMode::REPLACE,
                number,
                process,
                AtomEnum::CARDINAL,
                &mine,
            )
            .unwrap();
        self.to.map_window(number).unwrap().check().unwrap();
        Window::numbered(number).unwrap()
    }

    /// Says which `frame` the window has, if `what` it says is of that: 2.
    fn frame(&self, window: Window, what: u32, frame: u32) {
        let hints = self.to.intern_atom(false, b"_MOTIF_WM_HINTS").unwrap();
        let hints = hints.reply().unwrap().atom;
        let number = window.handle as u32;
        // Of the five numbers the first says which of the others count.
        let says = [what, 0, frame, 0, 0];
        self.to
            .change_property32(PropMode::REPLACE, number, hints, hints, &says)
            .unwrap()
            .check()
            .unwrap();
    }

    fn takes_keyboard(&self, window: Window) {
        let number = window.handle as u32;
        self.to
            .set_input_focus(InputFocus::PARENT, number, x11rb::CURRENT_TIME)
            .unwrap()
            .check()
            .unwrap();
    }

    /// Paints all of the window.
    fn paint(&self, window: Window, colour: u32) {
        let number = window.handle as u32;
        let brush = self.to.generate_id().unwrap();
        let how = CreateGCAux::new().foreground(colour);
        self.to.create_gc(brush, number, &how).unwrap();
        let all = Rectangle {
            x: 0,
            y: 0,
            width: 800,
            height: 600,
        };
        self.to
            .poly_fill_rectangle(number, brush, &[all])
            .unwrap()
            .check()
            .unwrap();
    }

    fn configure(&self, window: Window, how: &ConfigureWindowAux) {
        let asked = self.to.configure_window(window.handle as u32, how);
        asked.unwrap().check().unwrap();
    }

    fn hide(&self, window: Window) {
        let asked = self.to.unmap_window(window.handle as u32);
        asked.unwrap().check().unwrap();
    }

    fn close(&self, window: Window) {
        let asked = self.to.destroy_window(window.handle as u32);
        asked.unwrap().check().unwrap();
    }

    /// What happened up to now, in words: in which window, and where in it.
    fn heard(&self) -> Vec<(u64, String)> {
        // The answer comes behind everything that happened before it.
        self.to.sync().unwrap();
        let mut heard = Vec::new();
        while let Some(event) = self.to.poll_for_event().unwrap() {
            let (window, what) = match event {
                Event::ButtonPress(it) => (it.event, ("down", it.detail, it.event_x, it.event_y)),
                Event::ButtonRelease(it) => (it.event, ("up", it.detail, it.event_x, it.event_y)),
                Event::MotionNotify(it) => (it.event, ("move", 0, it.event_x, it.event_y)),
                Event::KeyPress(it) => {
                    let shift = u16::from(it.state) & 1;
                    let keys = self.to.get_keyboard_mapping(it.detail, 1).unwrap();
                    let sign = keys.reply().unwrap().keysyms[usize::from(shift)];
                    heard.push((it.event.into(), format!("key {sign:#x}")));
                    continue;
                }
                _ => continue,
            };
            let (what, button, x, y) = what;
            heard.push((window.into(), format!("{what} {button} at {x}, {y}")));
        }
        heard
    }
}

const PLACE: Area = Area {
    left: 100,
    top: 80,
    width: 200,
    height: 120,
};

/// Whether a thread of this process listens to a display.
fn listens() -> bool {
    let threads = std::fs::read_dir("/proc/self/task").unwrap();
    threads.flatten().any(|thread| {
        // The system keeps the first 15 letters of a name, and one may have ended.
        std::fs::read_to_string(thread.path().join("comm"))
            .is_ok_and(|name| name.starts_with("window's displa"))
    })
}

fn pictures(window: Window) -> (Pictures, Receiver<Result<Picture, WindowError>>) {
    let settings = Settings {
        per_second: 60,
        ..Settings::default()
    };
    let (tell, told) = channel();
    let shown = Pictures::start(window, settings, move |picture| {
        let _ = tell.send(picture);
    });
    (shown.unwrap(), told)
}

/// Waits for a picture of this size that has this colour at `spot`.
fn wait_for(
    told: &Receiver<Result<Picture, WindowError>>,
    size: (u32, u32),
    spot: Spot,
    colour: u32,
) -> Picture {
    let mut seen = Vec::new();
    loop {
        match told.recv_timeout(LONG) {
            Ok(Ok(picture)) => {
                let is_now = pixel(&picture, spot);
                if (picture.width, picture.height) == size && is_now == Some(colour) {
                    return picture;
                }
                seen.push((picture.width, picture.height, is_now));
            }
            other => panic!("no such picture, but {other:?} after {seen:x?}"),
        }
    }
}

/// The colour at a place in the window: each part of it is there or not.
fn pixel(picture: &Picture, spot: Spot) -> Option<u32> {
    let mut decoder = jpeg_decoder::Decoder::new(&*picture.jpeg);
    let pixels = decoder.decode().unwrap();
    let x = u32::try_from(spot.x + picture.corner.x).ok()?;
    let y = u32::try_from(spot.y + picture.corner.y).ok()?;
    if x >= picture.width || y >= picture.height {
        return None;
    }
    let first = (y * picture.width + x) as usize * 3;
    let parts = pixels[first..first + 3].iter();
    Some(parts.fold(0, |all, part| (all << 8) + u32::from(*part > 128) * 0xff))
}

#[test]
fn a_window_behind_others_is_shown_as_it_changes() {
    on_a_display("a_window_behind_others_is_shown_as_it_changes", || {
        let program = Program::new();
        let window = program.window(PLACE, RED, false);
        assert_eq!(window.process, std::process::id());
        assert_eq!(window.area(), Ok(PLACE));
        assert_eq!(window.number_on_x(), None);
        assert_eq!(window.worked_here(), Ok(None));
        let other = program.window(PLACE, GREEN, false);
        window.to_the_back().unwrap();

        let (_shown, told) = pictures(window);
        let first = wait_for(&told, (200, 120), at(20, 20), RED);
        assert_eq!((first.number, first.corner), (1, at(0, 0)));
        program.paint(window, BLUE);
        wait_for(&told, (200, 120), at(199, 119), BLUE);
        // Each thing drawn rings anew.
        program.paint(window, GREEN);
        wait_for(&told, (200, 120), at(20, 20), GREEN);

        let larger = ConfigureWindowAux::new().width(300).height(150);
        program.configure(window, &larger);
        program.paint(window, BLUE);
        wait_for(&told, (300, 150), at(290, 140), BLUE);
        // Nobody else's window came forward or changed for it.
        assert_eq!(other.area(), Ok(PLACE));

        program.close(window);
        let end = loop {
            if let Err(error) = told.recv_timeout(LONG).unwrap() {
                break error;
            }
        };
        assert_eq!(end, WindowError::Gone);
    });
}

#[test]
fn a_window_that_stays_as_it_is_gives_one_picture() {
    on_a_display("a_window_that_stays_as_it_is_gives_one_picture", || {
        let program = Program::new();
        let window = program.window(PLACE, RED, false);
        let (shown, told) = pictures(window);
        wait_for(&told, (200, 120), at(20, 20), RED);
        assert!(listens());
        assert!(told.recv_timeout(Duration::from_millis(500)).is_err());
        drop(shown);
        // Its end is no error.
        assert_eq!(told.iter().count(), 0);
        let begun = Instant::now();
        while listens() {
            assert!(begun.elapsed() < LONG, "its thread is still there");
            std::thread::sleep(Duration::from_millis(10));
        }
    });
}

#[test]
fn a_menu_is_in_the_picture_and_can_be_pressed() {
    on_a_display("a_menu_is_in_the_picture_and_can_be_pressed", || {
        let program = Program::new();
        let window = program.window(PLACE, RED, false);
        let (_shown, told) = pictures(window);
        wait_for(&told, (200, 120), at(20, 20), RED);
        // It sticks out to the left and below.
        let place = Area {
            left: 90,
            top: 150,
            width: 60,
            height: 100,
        };
        let menu = program.window(place, BLUE, true);
        // A shadow lets the mouse through.
        let shade = program.window(PLACE, GREEN, true);
        let none = shape::SO::SET;
        let order = x11rb::protocol::xproto::ClipOrdering::UNSORTED;
        let kind = shape::SK::INPUT;
        program
            .to
            .shape_rectangles(none, kind, order, shade.handle as u32, 0, 0, &[])
            .unwrap()
            .check()
            .unwrap();
        assert_eq!(window.menus(), Ok(vec![place]));
        let picture = wait_for(&told, (210, 170), at(0, 80), BLUE);
        assert_eq!(picture.corner, at(10, 0));
        assert_eq!(pixel(&picture, at(20, 20)), Some(RED));

        program.heard();
        let mut hand = Hand::new(window).unwrap();
        hand.act(&Input::Press(at(-5, 100))).unwrap();
        hand.act(&Input::Release(at(-5, 101))).unwrap();
        let heard = program.heard();
        let words: Vec<_> = heard.iter().map(|(_, what)| &**what).collect();
        assert_eq!(
            words,
            [
                "move 0 at 5, 30",
                "down 1 at 5, 30",
                "move 0 at 5, 31",
                "up 1 at 5, 31"
            ]
        );
        assert!(heard.iter().all(|(window, _)| *window == menu.handle));

        // One that is put away is none, though it is still there.
        program.hide(menu);
        wait_for(&told, (200, 120), at(0, 80), RED);
        assert_eq!(window.menus(), Ok(vec![]));
        program.close(menu);
        assert_eq!(window.menus(), Ok(vec![]));
    });
}

/// The window hears nothing of what happens beside it.
#[test]
fn menus_beside_the_window_come_change_and_go() {
    on_a_display("menus_beside_the_window_come_change_and_go", || {
        let program = Program::new();
        let window = program.window(PLACE, RED, false);
        let (_shown, told) = pictures(window);
        wait_for(&told, (200, 120), at(20, 20), RED);
        let beside = |left| Area {
            left,
            top: 80,
            width: 40,
            height: 60,
        };
        let one = program.window(beside(310), BLUE, true);
        wait_for(&told, (250, 120), at(230, 20), BLUE);
        program.paint(one, GREEN);
        wait_for(&told, (250, 120), at(230, 20), GREEN);
        let other = program.window(beside(360), BLUE, true);
        wait_for(&told, (300, 120), at(280, 20), BLUE);
        program.close(other);
        wait_for(&told, (250, 120), at(230, 20), GREEN);
        program.close(one);
        wait_for(&told, (200, 120), at(20, 20), RED);
    });
}

#[test]
fn a_window_that_is_not_shown_says_why_there_is_no_picture() {
    let name = "a_window_that_is_not_shown_says_why_there_is_no_picture";
    on_a_display(name, || {
        let program = Program::new();
        let window = program.window(PLACE, RED, false);
        program.hide(window);
        let (_shown, told) = pictures(window);
        let error = told.recv_timeout(LONG).unwrap().unwrap_err();
        assert!(
            matches!(&error, WindowError::NoPicture(why) if why.contains("the display keeps no picture of it: ")),
            "{error}"
        );
    });
}

/// Wine has such a pop-up when it takes the keyboard: one that a window manager
/// may touch, but without a frame.
#[test]
fn a_field_that_pops_up_is_a_menu_and_keeps_the_keyboard() {
    let name = "a_field_that_pops_up_is_a_menu_and_keeps_the_keyboard";
    on_a_display(name, || {
        let program = Program::new();
        let window = program.window(PLACE, RED, false);
        // Another window of the same program, with a frame.
        let framed = program.window(PLACE, GREEN, false);
        program.frame(framed, 2, 1);
        let mute = program.window(PLACE, GREEN, false);
        program.frame(mute, 1, 0);
        let place = Area {
            left: 300,
            top: 150,
            width: 60,
            height: 20,
        };
        let field = program.window(place, BLUE, false);
        assert_eq!(window.menus(), Ok(vec![]));
        program.frame(field, 2, 0);
        assert_eq!(window.menus(), Ok(vec![place]));

        let mut hand = Hand::new(window).unwrap();
        hand.act(&Input::Press(at(205, 75))).unwrap();
        hand.act(&Input::Release(at(205, 75))).unwrap();
        let heard = program.heard();
        assert!(heard.iter().all(|(it, _)| *it == field.handle), "{heard:?}");
        let text = Input::Text("7".into());
        let to = |window: Window| [(window.handle, "key 0x37".to_owned())];
        for has in [field, framed] {
            program.takes_keyboard(has);
            hand.act(&text).unwrap();
            // Another window has nothing to do with it.
            let gets = if has == field { field } else { window };
            assert_eq!(program.heard(), to(gets));
        }
    });
}

#[test]
fn what_is_beyond_the_display_cannot_be_pressed() {
    on_a_display("what_is_beyond_the_display_cannot_be_pressed", || {
        let program = Program::new();
        let window = program.window(Area { left: 700, ..PLACE }, RED, false);
        let mut hand = Hand::new(window).unwrap();
        let beyond = at(120, 30);
        let nothing = Err(WindowError::Nothing(beyond));
        assert_eq!(hand.act(&Input::Press(beyond)), nothing);
        assert_eq!(program.heard(), []);
        hand.act(&Input::Press(at(99, 30))).unwrap();
    });
}

#[test]
fn a_hand_reaches_a_window_behind_others() {
    on_a_display("a_hand_reaches_a_window_behind_others", || {
        let program = Program::new();
        let window = program.window(PLACE, RED, false);
        let other = program.window(PLACE, GREEN, false);
        let mut hand = Hand::with_answers(window).unwrap();
        // Nothing was pressed yet that could take a key.
        assert_eq!(hand.act(&Input::Key(Key::Enter)), Err(WindowError::NoField));
        assert_eq!(
            hand.act(&Input::Press(at(200, 5))),
            Err(WindowError::Nothing(at(200, 5)))
        );
        hand.act(&Input::Press(at(20, 30))).unwrap();
        hand.act(&Input::Move(at(250, 40))).unwrap();
        // The release was lost, and somebody presses again.
        hand.act(&Input::Press(at(50, 60))).unwrap();
        hand.act(&Input::Release(at(51, 60))).unwrap();
        // One that holds nothing has nothing to let go.
        hand.act(&Input::Release(at(70, 60))).unwrap();
        hand.act(&Input::Wheel {
            at: at(51, 60),
            turn: -NOTCH - NOTCH / 2,
        })
        .unwrap();
        hand.act(&Input::Wheel {
            at: at(51, 60),
            turn: -NOTCH / 2,
        })
        .unwrap();
        hand.act(&Input::Wheel {
            at: at(51, 60),
            turn: NOTCH,
        })
        .unwrap();
        // Half a notch does nothing yet.
        hand.act(&Input::Wheel {
            at: at(51, 60),
            turn: NOTCH / 2,
        })
        .unwrap();
        hand.act(&Input::Text("-3.5\nB".into())).unwrap();
        hand.act(&Input::Key(Key::Enter)).unwrap();
        let heard = program.heard();
        assert!(
            heard.iter().all(|(it, _)| *it == window.handle),
            "{heard:?}"
        );
        let words: Vec<_> = heard.iter().map(|(_, what)| &**what).collect();
        assert_eq!(
            words,
            [
                "move 0 at 20, 30",
                "down 1 at 20, 30",
                "move 0 at 250, 40",
                "up 1 at 250, 40",
                "move 0 at 50, 60",
                "down 1 at 50, 60",
                "move 0 at 51, 60",
                "up 1 at 51, 60",
                "move 0 at 51, 60",
                "down 5 at 51, 60",
                "up 5 at 51, 60",
                "move 0 at 51, 60",
                "down 5 at 51, 60",
                "up 5 at 51, 60",
                "move 0 at 51, 60",
                "down 4 at 51, 60",
                "up 4 at 51, 60",
                "move 0 at 51, 60",
                "key 0x2d",
                "key 0x33",
                "key 0x2e",
                "key 0x35",
                // Shift.
                "key 0xffe1",
                "key 0x42",
                "key 0xff0d",
            ]
        );
        // All of a text, or nothing of it.
        let text = Input::Text("7\u{10d}".into());
        assert_eq!(hand.act(&text), Err(WindowError::NoKey('\u{10d}')));
        assert_eq!(program.heard(), []);
        // A keyboard that has it, on its last key.
        let last = program.to.setup().max_keycode;
        let keys = program
            .to
            .change_keyboard_mapping(1, last, 1, &[0x0100_010d]);
        keys.unwrap().check().unwrap();
        hand.act(&text).unwrap();
        let heard = program.heard();
        let words: Vec<_> = heard.iter().map(|(_, what)| &**what).collect();
        assert_eq!(words, ["key 0x37", "key 0x100010d"]);

        // What it holds is let go when it is taken away.
        hand.act(&Input::Press(at(20, 30))).unwrap();
        program.heard();
        drop(hand);
        let heard = program.heard();
        assert_eq!(heard, [(window.handle, "up 1 at 20, 30".into())]);
        program.close(other);
    });
}

#[test]
fn one_hand_at_a_time_holds_something() {
    on_a_display("one_hand_at_a_time_holds_something", || {
        let program = Program::new();
        let window = program.window(PLACE, RED, false);
        let beside = Area { left: 400, ..PLACE };
        let other = program.window(beside, GREEN, false);
        let mut one = Hand::new(window).unwrap();
        let mut two = Hand::new(other).unwrap();
        one.act(&Input::Press(at(20, 30))).unwrap();
        program.heard();
        assert_eq!(two.act(&Input::Press(at(20, 30))), Err(WindowError::Held));
        two.act(&Input::Move(at(20, 30))).unwrap();
        two.act(&Input::Release(at(20, 30))).unwrap();
        two.let_go().unwrap();
        assert_eq!(program.heard(), []);
        one.let_go().unwrap();
        // One that only passes where the plug-in is not goes nowhere.
        two.act(&Input::Move(at(-20, 30))).unwrap();
        two.act(&Input::Press(at(20, 30))).unwrap();
        let heard = program.heard();
        assert_eq!(
            heard,
            [
                (window.handle, "up 1 at 20, 30".into()),
                (other.handle, "move 0 at 20, 30".into()),
                (other.handle, "down 1 at 20, 30".into()),
            ]
        );
    });
}

#[test]
fn a_number_may_belong_to_another_window_now() {
    on_a_display("a_number_may_belong_to_another_window_now", || {
        let program = Program::new();
        let window = program.window(PLACE, RED, false);
        let mut hand = Hand::new(window).unwrap();
        let not_its = Window {
            process: window.process + 1,
            ..window
        };
        assert_eq!(not_its.area(), Err(WindowError::Gone));
        assert_eq!(Hand::new(not_its).err(), Some(WindowError::Gone));
        let below = ConfigureWindowAux::new().stack_mode(StackMode::BELOW);
        program.configure(window, &below);
        program.close(window);
        assert_eq!(window.area(), Err(WindowError::Gone));
        assert_eq!(window.menus(), Err(WindowError::Gone));
        assert_eq!(window.to_the_back(), Err(WindowError::Gone));
        assert_eq!(hand.act(&Input::Press(at(1, 1))), Err(WindowError::Gone));
        let number = window.handle as u32;
        assert_eq!(Window::numbered(number), Err(WindowError::Gone));
        let told = |_| panic!("there is no picture");
        let error = Pictures::start(window, Settings::default(), told).err();
        assert_eq!(error, Some(WindowError::Gone));
    });
}

#[test]
fn without_a_display_each_call_says_so() {
    if std::env::var_os(HAS_DISPLAY).is_none() {
        // A file that is not there.
        let name = "without_a_display_each_call_says_so";
        assert!(again(name, "unix:/nowhere/at/all"));
        return;
    }
    let window = Window {
        handle: 1,
        process: 1,
    };
    let is_said = |error| matches!(error, WindowError::Display(_));
    assert!(window.area().is_err_and(is_said));
    assert!(window.menus().is_err_and(is_said));
    assert!(window.to_the_back().is_err_and(is_said));
    assert!(Window::numbered(1).is_err_and(is_said));
    assert!(Hand::new(window).is_err_and(is_said));
}
