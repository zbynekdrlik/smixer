//! The hand, the pictures and the answers with a real window of another
//! process: the example `window`. It is built with all of the crate's tests, but
//! not anew for `--test window` alone.
//!
//! Where Windows gives no pictures their test checks that it says why, and
//! passes. `--nocapture` shows which it was.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::panic)]

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use sx_window::WindowError;
use sx_window::answers::{self, Answers};
use sx_window::{Area, Hand, Input, Key, NOTCH, Picture, Pictures, Settings, Spot, Window};

/// For what comes at once, but not on a computer that has much else to do.
const LONG: Duration = Duration::from_secs(20);

struct Sample {
    program: Child,
    lines: Receiver<String>,
    window: Window,
}

fn sample_file() -> PathBuf {
    // This test is in the folder "deps" beside the examples.
    let test = std::env::current_exe().unwrap();
    let built = test.parent().unwrap().parent().unwrap();
    built.join("examples").join("window.exe")
}

impl Sample {
    /// One that believes the messages.
    fn new() -> Self {
        Self::start(&mut Command::new(sample_file()))
    }

    /// One that asks Windows, and is answered.
    fn asking(answers: Answers) -> Self {
        let file = sample_file();
        let mut command = Command::new(&file);
        command.arg("asks");
        command.env(answers::VARIABLE, answers.variable([&*file]));
        Self::start(&mut command)
    }

    fn start(command: &mut Command) -> Self {
        let mut program = command.stdout(Stdio::piped()).spawn().unwrap();
        let output = BufReader::new(program.stdout.take().unwrap());
        let (sender, lines) = channel();
        std::thread::spawn(move || {
            for line in output.lines().map_while(Result::ok) {
                let _ = sender.send(line);
            }
        });
        let first = lines.recv_timeout(LONG).unwrap();
        let handle = first.strip_prefix("window ").unwrap().parse().unwrap();
        let window = Window {
            handle,
            process: program.id(),
        };
        Self {
            program,
            lines,
            window,
        }
    }

    /// Waits for `line`, and gives everything that was said up to it.
    fn says(&self, line: &str) -> Vec<String> {
        let mut said = Vec::new();
        while said.last().is_none_or(|last| last != line) {
            match self.lines.recv_timeout(LONG) {
                Ok(line) => said.push(line),
                Err(error) => panic!("no `{line}` ({error}), only {said:?}"),
            }
        }
        said
    }
}

impl Drop for Sample {
    fn drop(&mut self) {
        let _ = self.program.kill();
        let _ = self.program.wait();
    }
}

fn at(x: i32, y: i32) -> Spot {
    Spot { x, y }
}

/// Slowly: Windows has time to say that its own pointer is elsewhere.
fn act(hand: &mut Hand, inputs: impl IntoIterator<Item = Input>) {
    for input in inputs {
        hand.act(&input).unwrap();
        std::thread::sleep(Duration::from_millis(80));
    }
}

/// From 10 to 100 on the slider.
fn drag() -> impl Iterator<Item = Input> {
    let moves = (3..=11).map(|step| Input::Move(at(step * 10, 30)));
    std::iter::once(Input::Press(at(30, 30)))
        .chain(moves)
        .chain([Input::Release(at(120, 30))])
}

/// The values the slider went through.
fn values(said: &[String]) -> Vec<i32> {
    said.iter()
        .filter_map(|line| line.strip_prefix("slider ")?.parse().ok())
        .collect()
}

#[test]
fn a_slider_follows_the_hand() {
    let sample = Sample::new();
    let mut hand = Hand::new(sample.window).unwrap();
    act(&mut hand, drag());
    let expected: Vec<i32> = (1..=10).map(|step| step * 10).collect();
    assert_eq!(values(&sample.says("released")), expected);

    act(
        &mut hand,
        [Input::Press(at(50, 30)), Input::Move(at(900, -50))],
    );
    sample.says("slider 200");
    // The hand goes away with the button down.
    drop(hand);
    sample.says("released");
}

#[test]
fn a_wheel_turns_what_is_under_it() {
    let sample = Sample::new();
    let mut hand = Hand::new(sample.window).unwrap();
    let turn = |notches: i16| Input::Wheel {
        at: at(100, 30),
        turn: notches * NOTCH,
    };
    act(&mut hand, [turn(3), turn(-1)]);
    assert_eq!(values(&sample.says("slider 2")), [3, 2]);
}

#[test]
fn text_and_keys_arrive_in_the_field() {
    let sample = Sample::new();
    let mut hand = Hand::new(sample.window).unwrap();
    let text = Input::Text("-12.5".into());
    assert_eq!(hand.act(&text), Err(WindowError::NoField));
    hand.act(&Input::Press(at(30, 70))).unwrap();
    hand.act(&Input::Release(at(30, 70))).unwrap();
    hand.act(&text).unwrap();
    sample.says("text -12.5");
    hand.act(&Input::Key(Key::Backspace)).unwrap();
    sample.says("text -12.");
    hand.act(&Input::Key(Key::Left)).unwrap();
    hand.act(&Input::Text("7".into())).unwrap();
    sample.says("text -127.");
}

#[test]
fn a_menu_is_found_and_takes_a_press() {
    let sample = Sample::new();
    let mut hand = Hand::new(sample.window).unwrap();
    assert_eq!(sample.window.menus(), Ok(vec![]));
    hand.act(&Input::Press(at(250, 30))).unwrap();
    hand.act(&Input::Release(at(250, 30))).unwrap();
    sample.says("menu opened");
    let area = sample.window.area().unwrap();
    assert_eq!((area.width, area.height), (320, 120));
    let menu = Area {
        left: area.left - 40,
        top: area.top + 30,
        width: 100,
        height: 60,
    };
    assert_eq!(sample.window.menus(), Ok(vec![menu]));
    hand.act(&Input::Press(at(-30, 55))).unwrap();
    sample.says("chosen 1");
    hand.act(&Input::Release(at(-30, 55))).unwrap();
    assert_eq!(sample.window.menus(), Ok(vec![]));
}

#[test]
fn a_window_that_is_gone_is_said() {
    let sample = Sample::new();
    let window = sample.window;
    let mut hand = Hand::new(window).unwrap();
    window.to_the_back().unwrap();
    let nothing = Err(WindowError::Nothing(at(320, 5)));
    assert_eq!(hand.act(&Input::Press(at(320, 5))), nothing);

    let other = Window {
        process: window.process + 1,
        ..window
    };
    assert_eq!(other.area(), Err(WindowError::Gone));
    drop(sample);
    assert_eq!(window.area(), Err(WindowError::Gone));
    assert_eq!(hand.act(&Input::Move(at(5, 5))), Err(WindowError::Gone));
    assert_eq!(Hand::new(window).err(), Some(WindowError::Gone));
    let started = Pictures::start(window, Settings::default(), |_| {});
    assert_eq!(started.err(), Some(WindowError::Gone));
}

/// A window that asks Windows where the pointer is gets the place of the hand.
fn asks(answers: Answers) -> (Sample, Hand) {
    let sample = Sample::asking(answers);
    let mut hand = Hand::with_answers(sample.window).unwrap();
    act(&mut hand, drag());
    let expected: Vec<i32> = (1..=10).map(|step| step * 10).collect();
    assert_eq!(values(&sample.says("released")), expected, "{answers:?}");
    let turn = Input::Wheel {
        at: at(100, 30),
        turn: NOTCH,
    };
    act(&mut hand, [turn]);
    sample.says("slider 101");

    let report = answers::report(sample.window.process).unwrap();
    assert_eq!(report.files, 1);
    let function = |name: &str| {
        let mut functions = report.functions.iter();
        functions.find(|function| function.name == name).unwrap()
    };
    for name in ["GetMessagePos", "TrackMouseEvent"] {
        let function = function(name);
        assert_eq!(function.answered_in, 1, "{report:?}");
        assert!(function.asked > 0, "{report:?}");
        assert_eq!(function.answered, function.asked, "{report:?}");
    }
    assert_eq!(function("SetCursorPos").answered_in, 0, "{report:?}");
    (sample, hand)
}

#[test]
fn a_window_that_asks_is_answered_while_it_handles_an_input() {
    asks(Answers::Input);
}

#[test]
fn a_window_that_asks_is_answered_as_long_as_the_hand_is_there() {
    let (sample, mut hand) = asks(Answers::Hand);
    let open = |hand: &mut Hand| {
        act(
            hand,
            [Input::Press(at(250, 30)), Input::Release(at(250, 30))],
        );
        sample.says("menu opened");
    };
    open(&mut hand);
    // The menu asks twenty times a second whether its program is in front.
    std::thread::sleep(Duration::from_millis(500));
    act(&mut hand, [Input::Press(at(-30, 75))]);
    sample.says("chosen 2");

    open(&mut hand);
    drop(hand);
    sample.says("menu closed");
}

#[test]
fn a_file_that_is_not_the_plug_in_is_left_alone() {
    let mut command = Command::new(sample_file());
    let other = std::env::current_exe().unwrap();
    command.arg("asks");
    command.env(answers::VARIABLE, Answers::Hand.variable([&*other]));
    let sample = Sample::start(&mut command);
    let mut hand = Hand::with_answers(sample.window).unwrap();
    // The wheel is lost: the computer's own pointer is not over the slider.
    let turn = Input::Wheel {
        at: at(100, 30),
        turn: NOTCH,
    };
    act(&mut hand, [turn, Input::Press(at(30, 30))]);
    assert_eq!(values(&sample.says("slider 10")), [10]);
    let report = answers::report(sample.window.process).unwrap();
    assert_eq!(report.files, 0);
    let mut functions = report.functions.iter();
    assert!(functions.all(|function| function.answered_in == 0 && function.asked == 0));

    let silent = Sample::new();
    let error = answers::report(silent.window.process).unwrap_err();
    assert!(error.to_string().contains("does not answer"), "{error}");
}

/// The colour of a pixel, as a letter.
fn colour(picture: &Picture, spot: Spot) -> char {
    let mut decoder = jpeg_decoder::Decoder::new(&*picture.jpeg);
    let pixels = decoder.decode().unwrap();
    let info = decoder.info().unwrap();
    let size = (u32::from(info.width), u32::from(info.height));
    assert_eq!(size, (picture.width, picture.height));
    let (x, y) = (spot.x + picture.corner.x, spot.y + picture.corner.y);
    let first = (y as usize * usize::from(info.width) + x as usize) * 3;
    match pixels[first..first + 3]
        .iter()
        .map(|part| *part > 128)
        .collect::<Vec<_>>()[..]
    {
        [true, false, false] => 'r',
        [false, true, false] => 'g',
        [false, false, true] => 'b',
        [true, true, true] => 'w',
        _ => '?',
    }
}

#[test]
fn the_pictures_show_what_the_hand_did() {
    let sample = Sample::new();
    sample.window.to_the_back().unwrap();
    let (sender, pictures) = channel();
    let _pictures = Pictures::start(sample.window, Settings::default(), move |picture| {
        let _ = sender.send(picture);
    })
    .unwrap();
    // The first one, or why there is none. Not every computer can do it.
    let mut picture = match pictures.recv_timeout(LONG).unwrap() {
        Ok(picture) => picture,
        Err(WindowError::NoPicture(why)) => {
            assert!(!why.is_empty());
            eprintln!("no pictures on this computer: {why}");
            return;
        }
        Err(error) => panic!("{error}"),
    };
    let mut until = |what: &str, done: &dyn Fn(&Picture) -> bool| {
        while !done(&picture) {
            let next = pictures.recv_timeout(LONG);
            let next = next.unwrap_or_else(|error| panic!("no picture of {what}: {error}"));
            let next = next.unwrap();
            assert_eq!(next.number, picture.number + 1);
            picture = next;
        }
        (picture.width, picture.height)
    };
    let size = until("the slider", &|picture| {
        colour(picture, at(120, 30)) == 'b' && colour(picture, at(230, 50)) == 'w'
    });
    assert_eq!(size, (320, 120));

    let mut hand = Hand::new(sample.window).unwrap();
    act(&mut hand, drag());
    until("the slider after the drag", &|picture| {
        colour(picture, at(100, 30)) == 'r' && colour(picture, at(140, 30)) == 'b'
    });
    act(
        &mut hand,
        [Input::Press(at(250, 30)), Input::Release(at(250, 30))],
    );
    let size = until("the menu", &|picture| {
        picture.corner == at(40, 0) && colour(picture, at(-20, 60)) == 'g'
    });
    assert_eq!(size, (360, 120));
    act(&mut hand, [Input::Press(at(-30, 55))]);
    let size = until("the window without the menu", &|picture| {
        picture.corner == at(0, 0)
    });
    assert_eq!(size, (320, 120));
}
