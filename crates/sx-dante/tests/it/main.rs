//! Whole devices, one sending and one receiving, on this computer's loopback:
//! nothing leaves it, and no privileges are needed. The clock is the
//! computer's own (`DSTACK_TEST_LOOPBACK`, set in `.cargo/config.toml`).
//!
//! Every sender codes into each sample the media time it is stamped with, so
//! that a receiver, a file or a packet tells by itself where its sound belongs.

// clippy.toml allows these in test functions; here all is test code.
#![allow(clippy::unwrap_used, clippy::panic)]

mod names;
mod network;
mod program;
mod recorder;

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use sx_dante::{Block, Device, Process, Section, start};

const RATE: u64 = 96_000;

/// The codes begin again after so many samples (10.9 s).
const WRAP: u64 = 1 << 20;

/// A bound on every wait: a fault fails, it does not hang.
const BOUND: Duration = Duration::from_secs(60);

/// The devices of all tests meet on one address and in one name service, and
/// late sound threads are measured: one test at a time.
fn hold() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The 24-bit sample that says it is stamped `media`. Never 0, which is
/// silence: the codes are odd.
fn code(media: u64) -> i32 {
    (media % WRAP) as i32 * 4 - (1 << 21) + 1
}

/// The media time, up to [`WRAP`], that a sample says; `None` for silence.
fn decode(sample: i32) -> Option<u64> {
    let code = i64::from(sample) + (1 << 21) - 1;
    (code >= 0 && code % 4 == 0).then_some(code as u64 / 4)
}

/// Codes its outputs. The frame `i` of a block goes out stamped with the
/// block's start + `i` + `offset`.
struct Coder {
    offset: Arc<AtomicU64>,
}

impl Process for Coder {
    fn process(&mut self, block: &mut Block<'_>) {
        let offset = self.offset.load(Ordering::Relaxed);
        let start = block.start().filter(|_| offset > 0);
        for channel in 0..block.outputs() {
            for (i, y) in (0..).zip(block.output(channel)) {
                *y = start.map_or(0.0, |start| {
                    f64::from(code(start + i + offset)) / 8_388_608.0
                });
            }
        }
    }
}

/// A name no other run of these tests on the computer has.
fn unique(name: &str) -> String {
    format!("{name}-{}", std::process::id())
}

/// A device's site file: its text, with a generous margin for late threads
/// unless `latency` says another.
fn site(name: &str, latency: &str, receive: &[String], transmit: &[&str]) -> String {
    let latency = if latency.is_empty() {
        "work_margin_ns = 40_000_000"
    } else {
        latency
    };
    let mut text = format!(
        "[dante]\nname = \"{name}\"\nstate = \"{name}.toml\"\naddress = \"127.0.0.1\"\n{latency}\n"
    );
    for (n, source) in receive.iter().enumerate() {
        text += &format!(
            "[[dante.receive]]\nlabel = \"In {}\"\nsource = \"{source}\"\n",
            n + 1
        );
    }
    for label in transmit {
        text += &format!("[[dante.transmit]]\nlabel = \"{label}\"\n");
    }
    text
}

/// A sending device with coded channels `A` and `B`.
fn sender(folder: &Path, name: &str, latency: &str) -> Device {
    let section = Section::parse(&site(name, latency, &[], &["A", "B"]), folder).unwrap();
    let offset = Arc::new(AtomicU64::new(0));
    let coder = Coder {
        offset: Arc::clone(&offset),
    };
    let device = start(&section, coder).unwrap();
    until("the sender runs", || device.network().is_some());
    let network = device.network().unwrap();
    offset.store(network.receive + network.send, Ordering::Relaxed);
    device
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < BOUND, "waited in vain: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}
