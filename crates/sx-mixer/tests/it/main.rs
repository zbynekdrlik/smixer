//! The engine's program, whole: on a Dante device of its own that hears a
//! stage and is heard by it, on this computer's loopback
//! (`DSTACK_TEST_LOOPBACK`, set in `.cargo/config.toml`).

// clippy.toml allows these in test functions; here all is test code.
#![allow(clippy::unwrap_used, clippy::panic)]

mod client;
mod compare;
#[path = "../../../../tests-common/free_port.rs"]
mod free_port;
mod lag;
mod learn;
mod mixer;
mod port;
mod program;
mod render;
mod stage;

use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// A bound on every wait: a fault fails, it does not hang.
const BOUND: Duration = Duration::from_secs(60);

/// The devices of all tests meet on one address: one test at a time.
fn hold() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    // What the engine logs is shown with a test that fails. The first test
    // starts it for all.
    let _ = tracing_subscriber::fmt().with_test_writer().try_init();
    ONE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A name no other run of these tests on the computer has.
fn unique(name: &str) -> String {
    format!("{name}-{}", std::process::id())
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < BOUND, "waited in vain: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Writes a site with one voice that comes from the device `stage`, and gives
/// the file. `insert` is what its strip has in it.
fn write_site(folder: &Path, name: &str, stage: &str, insert: &str) -> std::path::PathBuf {
    let text = format!(
        r#"
        [mixer]
        rate = 96000
        total_ms = 500.0
        faders_ahead_ms = 250.0
        [[mixer.submaster]]
        id = "speech"
        name = "Speech"
        [[mixer.strip]]
        id = "voice"
        name = "Voice"
        submaster = "speech"
        {insert}
        [[mixer.strip.source]]
        id = "cable"
        name = "Cable"
        channels = ["Voice"]

        [dante]
        name = "{name}"
        state = "{name}.toml"
        address = "127.0.0.1"
        work_margin_ns = 40_000_000
        [[dante.receive]]
        label = "Voice"
        source = "Voice@{stage}"
        [[dante.transmit]]
        label = "Stream L"
        [[dante.transmit]]
        label = "Stream R"
        "#
    );
    let file = folder.join("site.toml");
    std::fs::write(&file, text).unwrap();
    file
}
