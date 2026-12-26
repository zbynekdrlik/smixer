//! A device that plays an impulse every second and notes when it hears it.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use sx_dante::{Block, Device, Process, Section, start};

use crate::until;

pub const RATE: u64 = 96_000;
/// How loud the impulses are.
pub const PLAYED: f64 = 0.25;

/// An impulse as it came back: on which channel, how many frames after it was
/// stamped, within a second, and how loud.
pub type Heard = (usize, u64, f64);

struct Player {
    /// From a block's start to its output's stamp; 0 while it is not known.
    offset: Arc<AtomicU64>,
    heard: Arc<Mutex<Vec<Heard>>>,
    /// The level of a tone between the impulses, the bits of a number.
    hum: Arc<AtomicU64>,
    /// The loudest that came back, the same.
    loudest: Arc<AtomicU64>,
}

impl Process for Player {
    fn process(&mut self, block: &mut Block<'_>) {
        let start = block.start();
        let hum = f64::from_bits(self.hum.load(Ordering::Relaxed));
        for channel in 0..block.inputs() {
            let levels = block.input(channel).iter().map(|x| x.abs());
            // Bits of numbers that are not negative are in their order.
            let loudest = levels.fold(0.0, f64::max).to_bits();
            self.loudest.fetch_max(loudest, Ordering::Relaxed);
            for (i, x) in (0..).zip(block.input(channel)) {
                if x.abs() > 0.001
                    && hum == 0.0
                    && let Some(start) = start
                    && let Ok(mut heard) = self.heard.lock()
                {
                    heard.push((channel, (start + i) % RATE, *x));
                }
            }
        }
        let offset = self.offset.load(Ordering::Relaxed);
        for channel in 0..block.outputs() {
            for (i, y) in (0..).zip(block.output(channel)) {
                let stamped = start.map(|start| start + i + offset);
                let now = offset > 0 && stamped.is_some_and(|at| at % RATE == 0);
                let turn = (stamped.unwrap_or(0) % 96) as f64 / 96.0;
                *y = if now && hum == 0.0 {
                    PLAYED
                } else {
                    hum * (turn * std::f64::consts::TAU).sin()
                };
            }
        }
    }
}

pub struct Stage {
    device: Device,
    heard: Arc<Mutex<Vec<Heard>>>,
    hum: Arc<AtomicU64>,
    loudest: Arc<AtomicU64>,
}

impl Stage {
    /// Plays `Voice` and listens to the stream of the device `mixer`.
    pub fn start(folder: &Path, name: &str, mixer: &str) -> Self {
        let text = format!(
            r#"
            [dante]
            name = "{name}"
            state = "{name}.toml"
            address = "127.0.0.1"
            work_margin_ns = 40_000_000
            [[dante.receive]]
            label = "L"
            source = "Stream L@{mixer}"
            [[dante.receive]]
            label = "R"
            source = "Stream R@{mixer}"
            [[dante.transmit]]
            label = "Voice"
            "#
        );
        let section = Section::parse(&text, folder).unwrap();
        let (offset, heard, hum) = (Arc::default(), Arc::default(), Arc::default());
        let loudest = Arc::default();
        let player = Player {
            offset: Arc::clone(&offset),
            heard: Arc::clone(&heard),
            hum: Arc::clone(&hum),
            loudest: Arc::clone(&loudest),
        };
        let device = start(&section, player).unwrap();
        until("the stage runs", || device.network().is_some());
        let network = device.network().unwrap();
        offset.store(network.receive + network.send, Ordering::Relaxed);
        Self {
            device,
            heard,
            hum,
            loudest,
        }
    }

    /// Plays a tone of this level all the time and hears nothing; at 0 it goes
    /// on as before.
    pub fn hum(&self, level: f64) {
        if level == 0.0 {
            self.hum.store(f64::to_bits(1e-9), Ordering::Relaxed);
            // As long as the tone is on its way.
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        self.hum.store(level.to_bits(), Ordering::Relaxed);
    }

    /// Forgets what was heard before, and waits for the impulse on both
    /// channels.
    pub fn next(&self) -> [Heard; 2] {
        self.heard.lock().unwrap().clear();
        let heard = |channel| {
            let heard = self.heard.lock().unwrap();
            heard.iter().find(|heard| heard.0 == channel).copied()
        };
        until("the stage hears both channels", || {
            heard(0).is_some() && heard(1).is_some()
        });
        let later = self.device.network().unwrap().later;
        [0, 1].map(|channel| {
            let (channel, at, level) = heard(channel).unwrap();
            (channel, at - later[channel], level)
        })
    }

    /// The loudest that came back since this was asked last.
    pub fn loudest(&self) -> f64 {
        f64::from_bits(self.loudest.swap(0, Ordering::Relaxed))
    }

    /// Whether nothing at all is heard for two seconds.
    pub fn silent(&self) -> bool {
        self.heard.lock().unwrap().clear();
        std::thread::sleep(std::time::Duration::from_secs(2));
        self.heard.lock().unwrap().is_empty()
    }

    pub fn stop(self) {
        self.device.stop().unwrap();
    }
}
