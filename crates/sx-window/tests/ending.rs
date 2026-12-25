//! The end of the pictures, in a process where nothing else is going on: that
//! is when Windows takes away what they needed.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::panic)]

mod sample;

use std::sync::mpsc::channel;
use std::time::Duration;

use sample::{LONG, Sample};
use sx_window::{Hand, Input, Pictures, Settings, Spot, WindowError};

/// Whoever looks at a window may leave at any moment, also while Windows hands
/// over a frame. A fault there ends this process.
#[test]
fn the_pictures_may_end_while_the_window_changes() {
    let sample = Sample::new();
    let mut hand = Hand::new(sample.window).unwrap();
    hand.act(&Input::Press(Spot { x: 30, y: 30 })).unwrap();
    let settings = Settings {
        per_second: 60,
        ..Settings::default()
    };
    for round in 0..60 {
        let (sender, pictures) = channel();
        let shown = Pictures::start(sample.window, settings, move |picture| {
            let _ = sender.send(picture);
        })
        .unwrap();
        match pictures.recv_timeout(LONG).unwrap() {
            Ok(_) => {}
            Err(WindowError::NoPicture(why)) => {
                assert!(!why.is_empty());
                eprintln!("no pictures on this computer: {why}");
                return;
            }
            Err(error) => panic!("{error}"),
        }
        for step in 0..20 + round {
            let x = 20 + (step * 7) % 180;
            hand.act(&Input::Move(Spot { x, y: 30 })).unwrap();
            std::thread::sleep(Duration::from_millis(1));
        }
        drop(shown);
    }
}
