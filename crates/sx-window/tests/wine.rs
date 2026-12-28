//! The hand and the pictures with a real window of a program for Windows, the
//! example `window`, which runs under Wine here (#50). It needs a display, and
//! `SMIXER_TEST_WINE` and `SMIXER_TEST_WINDOWS` as the tests of live chains do:
//! CI's job `wine` runs it.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::channel;

use sx_window::{Area, Hand, Input, Key, NOTCH, Picture, Pictures, Settings, Spot, WindowError};

mod sample;

use sample::{LONG, Sample, at, colour};

fn said(name: &str) -> PathBuf {
    let value = std::env::var_os(name).unwrap_or_else(|| panic!("{name} is not said"));
    PathBuf::from(value)
}

fn click(hand: &mut Hand, spot: Spot) {
    hand.act(&Input::Press(spot)).unwrap();
    hand.act(&Input::Release(spot)).unwrap();
}

/// Wine says at once that it does not know when the display's next picture is.
/// JUCE 8 asks again without end then, and its window never closes.
#[test]
fn a_plug_in_that_waits_for_the_display_goes_on() {
    let mut command = Command::new(said("SMIXER_TEST_WINE"));
    command.arg(said("SMIXER_TEST_WINDOWS").join("examples/window.exe"));
    let told = command.arg("waits").output().unwrap();
    let error = String::from_utf8_lossy(&told.stderr);
    assert!(told.status.success(), "{error}");
    let told = String::from_utf8(told.stdout).unwrap();
    let long = told.trim().strip_prefix("30 pictures in ");
    let long = long.and_then(|long| long.strip_suffix(" ms"));
    let long: u32 = long.unwrap_or_else(|| panic!("{told}")).parse().unwrap();
    // 60 in a second, and not all at once.
    assert!(long > 450, "{long} ms");
}

/// The drivers of the graphics card take some 80 MB in every process that has
/// them, and most plug-ins run for days without anybody looking at them (#50).
#[test]
fn the_graphics_come_with_the_first_window() {
    let mut command = Command::new(said("SMIXER_TEST_WINE"));
    command.arg(said("SMIXER_TEST_WINDOWS").join("examples/window.exe"));
    command.arg("later");
    command.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut program = command.spawn().unwrap();
    let mut lines = BufReader::new(program.stdout.take().unwrap()).lines();
    // Wine is this process itself.
    let maps = format!("/proc/{}/maps", program.id());
    let drivers = || {
        let maps = std::fs::read_to_string(&maps).unwrap();
        let files = maps.lines().filter_map(|line| line.rsplit('/').next());
        let is_one = |file: &&str| {
            ["libEGL", "libGLX", "libvulkan"]
                .iter()
                .any(|start| file.starts_with(start))
        };
        let mut files: Vec<String> = files.filter(is_one).map(String::from).collect();
        files.dedup();
        files
    };
    assert_eq!(lines.next().unwrap().unwrap(), "nothing to see yet");
    let before = drivers();
    program.stdin.take().unwrap().write_all(b"now\n").unwrap();
    let window = lines.next().unwrap().unwrap();
    let after = drivers();
    program.kill().unwrap();
    program.wait().unwrap();
    assert!(window.starts_with("window "), "{window}");
    assert_eq!(before, Vec::<String>::new());
    assert!(
        !after.is_empty(),
        "this computer has no graphics to look for"
    );
}

/// All in one: the pointer of the display is there once.
#[test]
fn a_window_under_wine_is_seen_and_worked() {
    let mut command = Command::new(said("SMIXER_TEST_WINE"));
    command.arg(said("SMIXER_TEST_WINDOWS").join("examples/window.exe"));
    let sample = Sample::start(&mut command);
    let window = sample.window;
    let area = window.area().unwrap();
    assert_eq!((area.width, area.height), (320, 120));
    let (tell, told) = channel();
    let _pictures = Pictures::start(window, Settings::default(), move |picture| {
        let _ = tell.send(picture);
    })
    .unwrap();
    let until = |what: &str, done: &dyn Fn(&Picture) -> bool| {
        loop {
            let picture = told.recv_timeout(LONG);
            let picture = picture.unwrap_or_else(|error| panic!("no picture of {what}: {error}"));
            if done(&picture.unwrap()) {
                return;
            }
        }
    };
    until("the slider", &|picture| {
        colour(picture, at(120, 30)) == 'b' && colour(picture, at(230, 50)) == 'w'
    });
    let mut hand = Hand::new(window).unwrap();

    // The slider.
    hand.act(&Input::Press(at(30, 30))).unwrap();
    hand.act(&Input::Move(at(120, 90))).unwrap();
    hand.act(&Input::Release(at(120, 90))).unwrap();
    let said = sample.says("released");
    assert_eq!(said.first().map(String::as_str), Some("slider 10"));
    assert_eq!(
        said.iter().rev().nth(1).map(String::as_str),
        Some("slider 100")
    );
    until("the slider after the drag", &|picture| {
        colour(picture, at(100, 30)) == 'r' && colour(picture, at(140, 30)) == 'b'
    });
    let turn = 3 * NOTCH;
    hand.act(&Input::Wheel {
        at: at(60, 30),
        turn,
    })
    .unwrap();
    sample.says("slider 103");

    // The field in the window.
    click(&mut hand, at(30, 70));
    hand.act(&Input::Text("-12.5".into())).unwrap();
    sample.says("text -12.5");
    hand.act(&Input::Key(Key::Backspace)).unwrap();
    sample.says("text -12.");
    hand.act(&Input::Key(Key::Left)).unwrap();
    hand.act(&Input::Text("7".into())).unwrap();
    sample.says("text -127.");

    // The menu, which leaves the keyboard where it is.
    let beside = |left: i32, top: i32, width: u32, height: u32| Area {
        left: area.left + left,
        top: area.top + top,
        width,
        height,
    };
    assert_eq!(window.menus(), Ok(vec![]));
    click(&mut hand, at(250, 30));
    sample.says("menu opened");
    until("the menu", &|picture| {
        picture.corner == at(40, 0) && colour(picture, at(-20, 60)) == 'g'
    });
    assert_eq!(window.menus(), Ok(vec![beside(-40, 30, 100, 60)]));
    click(&mut hand, at(-30, 55));
    sample.says("chosen 1");
    until("the window without the menu", &|picture| {
        picture.corner == at(0, 0)
    });

    // The field in a window of its own, which has the keyboard then.
    click(&mut hand, at(250, 70));
    sample.says("field opened");
    until("the field below", &|picture| picture.height == 124);
    assert_eq!(window.menus(), Ok(vec![beside(240, 100, 100, 24)]));
    click(&mut hand, at(300, 115));
    hand.act(&Input::Text("4.5".into())).unwrap();
    sample.says("value 4.5");
    // And gives it back.
    click(&mut hand, at(30, 70));
    sample.says("field closed");
    until("the window without the field", &|picture| {
        picture.height == 120
    });
    hand.act(&Input::Text("9".into())).unwrap();
    let said = sample.says_that("text", |line| line.starts_with("text "));
    assert!(
        said.last().is_some_and(|line| line.contains('9')),
        "{said:?}"
    );

    drop(sample);
    assert_eq!(window.area(), Err(WindowError::Gone));
    assert_eq!(hand.act(&Input::Press(at(30, 30))), Err(WindowError::Gone));
}
