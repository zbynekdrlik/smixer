//! `sx-record` itself, as a process of its own that ends in every way it can.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};

use sx_dante::record::{End, Recording};

use crate::recorder::{check, sound};
use crate::{RATE, hold, sender, site, unique, until};

/// The running program. A test that fails does not leave it behind.
struct Program(Child);

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Program {
    fn ended(&mut self) -> ExitStatus {
        until("the program ends", || self.0.try_wait().unwrap().is_some());
        self.0.wait().unwrap()
    }
}

/// The program, recording `source` into the folder's `out`.
fn program(folder: &Path, source: &str, more: &[&str]) -> Program {
    let file = folder.join("site.toml");
    std::fs::write(
        &file,
        site(&unique("recorder"), "", &[source.to_string()], &[]),
    )
    .unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_sx-record"))
        .env("RUST_LOG", "error")
        .arg("record")
        .args(["--keep-free", "0", "--site"])
        .arg(file)
        .arg("--out")
        .arg(folder.join("out"))
        .args(more)
        .spawn();
    Program(child.unwrap())
}

/// The one recording in the folder's `out`, once it has a list.
fn recording(folder: &Path) -> Option<(PathBuf, Recording)> {
    let one = std::fs::read_dir(folder.join("out")).ok()?.next()?.unwrap();
    let list = Recording::read(&one.path()).ok()?;
    Some((one.path(), list))
}

/// The first channel's frames of sound that are on the disk.
fn on_disk(folder: &Path) -> u64 {
    recording(folder).map_or(0, |(one, _)| sound(&one).1[0])
}

#[test]
fn a_killed_recorder_leaves_files_that_can_be_read() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let source = unique("source");
    let _device = sender(folder.path(), &source, "");
    let mut child = program(folder.path(), &format!("A@{source}"), &[]);
    until("two seconds are on the disk", || {
        on_disk(folder.path()) > 2 * RATE
    });
    child.0.kill().unwrap();
    assert!(!child.ended().success());
    let (one, list) = recording(folder.path()).unwrap();
    assert_eq!(list.ended, None);
    let right = check(&one, &list).counts();
    assert!(right[0] > RATE, "{right:?}");
}

#[test]
fn the_program_ends_by_itself_after_its_length() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let source = unique("source");
    let _device = sender(folder.path(), &source, "");
    let mut child = program(folder.path(), &format!("A@{source}"), &["--for", "5s"]);
    assert!(child.ended().success());
    let (one, list) = recording(folder.path()).unwrap();
    assert_eq!((list.frames, list.ended), (5 * RATE, Some(End::Length)));
    // How much of the five seconds came in is up to the network's name service.
    check(&one, &list);
}

/// Ctrl-C, and what a service manager sends.
#[cfg(unix)]
#[test]
fn an_interrupted_program_closes_its_files() {
    let _one = hold();
    for signal in ["-INT", "-TERM"] {
        let folder = tempfile::tempdir().unwrap();
        let source = unique("source");
        let device = sender(folder.path(), &source, "");
        let mut child = program(folder.path(), &format!("A@{source}"), &[]);
        until("a second is on the disk", || on_disk(folder.path()) > RATE);
        let sent = Command::new("kill")
            .args([signal, &child.0.id().to_string()])
            .status();
        assert!(sent.unwrap().success());
        assert!(child.ended().success(), "{signal}");
        let (one, list) = recording(folder.path()).unwrap();
        assert_eq!(list.ended, Some(End::Stopped));
        let right = check(&one, &list).counts();
        assert!(right[0] > RATE, "{right:?}");
        device.stop().unwrap();
    }
}
