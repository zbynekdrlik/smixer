//! The example `window` in a process of its own, for the tests.
// Not every test needs all of it.
#![allow(dead_code)]

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use sx_window::Window;
use sx_window::answers::{self, Answers};

/// For what comes at once, but not on a computer that has much else to do.
pub const LONG: Duration = Duration::from_secs(20);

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
    pub fn says(&self, line: &str) -> Vec<String> {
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
