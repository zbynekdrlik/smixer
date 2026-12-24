//! smixer in the place of Ableton Live, against fohmixer as it is released:
//! its hub on the mixing computer, the one in the hall that is linked to it,
//! and, to compare the answers, its simulator of Live with its control script.

// clippy.toml allows these in test functions; here all is test code.
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]

mod answers;
mod http;
mod hub;
mod mixing;
mod smixer;

use std::net::{Ipv4Addr, TcpListener};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// A bound on every wait: a fault fails, it does not hang.
const BOUND: Duration = Duration::from_secs(60);

fn until<T>(what: &str, mut done: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(found) = done() {
            return found;
        }
        assert!(started.elapsed() < BOUND, "waited in vain: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn free_port() -> u16 {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.local_addr().unwrap().port()
}

/// The folder with fohmixer's sources and its hub.
fn fohmixer() -> PathBuf {
    let folder = std::env::var_os("FOHMIXER_BUILT");
    folder.expect("run.sh says where fohmixer is").into()
}
