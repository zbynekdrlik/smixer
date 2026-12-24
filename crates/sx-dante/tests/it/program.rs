//! `sx-record` itself, as a process of its own that ends in every way it can.

use std::path::{Path, PathBuf};
use std::process::{Child, Command};

use sx_dante::record::{End, Recording};

use crate::recorder::check;
use crate::{RATE, hold, sender, site, unique, until};

/// The program, recording `source` into the folder's `out`.
fn program(folder: &Path, source: &str, more: &[&str]) -> Child {
    let file = folder.join("site.toml");
    std::fs::write(
        &file,
        site(&unique("recorder"), "", &[source.to_string()], &[]),
    )
    .unwrap();
    Command::new(env!("CARGO_BIN_EXE_sx-record"))
        .env("RUST_LOG", "error")
        .arg("record")
        .args(["--keep-free", "0", "--site"])
        .arg(file)
        .arg("--out")
        .arg(folder.join("out"))
        .args(more)
        .spawn()
        .unwrap()
}

/// The one recording in the folder's `out`, once it has a list.
fn recording(folder: &Path) -> Option<(PathBuf, Recording)> {
    let one = std::fs::read_dir(folder.join("out")).ok()?.next()?.unwrap();
    let list = Recording::read(&one.path()).ok()?;
    Some((one.path(), list))
}

/// The frames of the recording so far that are no hole.
fn sound(folder: &Path) -> u64 {
    recording(folder).map_or(0, |(_, list)| list.frames - list.channels[0].lost)
}

#[test]
fn a_killed_recorder_leaves_files_that_can_be_read() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let source = unique("source");
    let _device = sender(folder.path(), &source, "");
    let mut child = program(folder.path(), &format!("A@{source}"), &[]);
    until("two seconds are on the disk", || {
        sound(folder.path()) > 2 * RATE
    });
    child.kill().unwrap();
    assert!(!child.wait().unwrap().success());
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
    assert!(child.wait().unwrap().success());
    let (one, list) = recording(folder.path()).unwrap();
    assert_eq!((list.frames, list.ended), (5 * RATE, Some(End::Length)));
    let right = check(&one, &list).counts();
    assert!(right[0] > RATE, "{right:?}");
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
        until("a second is on the disk", || sound(folder.path()) > RATE);
        let sent = Command::new("kill")
            .args([signal, &child.id().to_string()])
            .status();
        assert!(sent.unwrap().success());
        assert!(child.wait().unwrap().success(), "{signal}");
        let (one, list) = recording(folder.path()).unwrap();
        assert_eq!(list.ended, Some(End::Stopped));
        let right = check(&one, &list).counts();
        assert!(right[0] > RATE, "{right:?}");
        device.stop().unwrap();
    }
}
