//! The example `window` in a process of its own, for the tests.
// Not every test needs all of it.
#![allow(dead_code)]

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use sx_window::answers::{self, Answers};
use sx_window::{Picture, Spot, Window};

/// For what comes at once, but not on a computer that has much else to do.
pub const LONG: Duration = Duration::from_secs(20);

pub fn at(x: i32, y: i32) -> Spot {
    Spot { x, y }
}

/// The colour of a pixel, as a letter.
pub fn colour(picture: &Picture, spot: Spot) -> char {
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

pub struct Sample {
    program: Child,
    lines: Receiver<String>,
    pub window: Window,
}

pub fn sample_file() -> PathBuf {
    // This test is in the folder "deps" beside the examples.
    let test = std::env::current_exe().unwrap();
    let built = test.parent().unwrap().parent().unwrap();
    built.join("examples").join("window.exe")
}

impl Sample {
    /// One that believes the messages.
    pub fn new() -> Self {
        Self::start(&mut Command::new(sample_file()))
    }

    /// One that asks Windows, and is answered.
    pub fn asking(answers: Answers) -> Self {
        let file = sample_file();
        let mut command = Command::new(&file);
        command.arg("asks");
        command.env(answers::VARIABLE, answers.variable([&*file]));
        Self::start(&mut command)
    }

    pub fn start(command: &mut Command) -> Self {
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
        let window = if cfg!(windows) {
            Window {
                handle,
                process: program.id(),
            }
        } else {
            // It runs under Wine.
            let second = lines.recv_timeout(LONG).unwrap();
            let number = second.strip_prefix("on X ").unwrap().parse().unwrap();
            Window::numbered(number).unwrap()
        };
        Self {
            program,
            lines,
            window,
        }
    }

    /// Waits for `line`, and gives everything that was said up to it.
    pub fn says(&self, line: &str) -> Vec<String> {
        self.says_that(line, |said| said == line)
    }

    /// Waits for a line that `is_it`, `what` in words.
    pub fn says_that(&self, what: &str, is_it: impl Fn(&str) -> bool) -> Vec<String> {
        let mut said: Vec<String> = Vec::new();
        while !said.last().is_some_and(|last| is_it(last)) {
            match self.lines.recv_timeout(LONG) {
                Ok(line) => said.push(line),
                Err(error) => panic!("no `{what}` ({error}), only {said:?}"),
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
