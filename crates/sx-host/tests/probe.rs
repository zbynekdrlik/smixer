//! `sx-probe` as it is run by hand, as far as it goes without a plug-in: it
//! starts the process a plug-in would live in and says what is wrong.

#![allow(clippy::expect_used)]

use std::path::Path;
use std::process::{Command, Output};

fn probe(arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sx-probe"))
        .args(arguments)
        .output()
        .expect("sx-probe starts")
}

fn failure(arguments: &[&str]) -> String {
    let output = probe(arguments);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    String::from_utf8(output.stderr).expect("UTF-8")
}

fn text(path: &Path) -> &str {
    path.to_str().expect("UTF-8")
}

#[test]
fn a_missing_plug_in_is_named_with_the_reason() {
    let folder = tempfile::tempdir().expect("a folder");
    let missing = folder.path().join("missing.vst3");
    let said = failure(&["load", text(&missing)]);
    assert!(said.contains("missing.vst3"), "{said}");
    assert!(said.contains("it does not exist"), "{said}");
}

#[test]
fn a_file_that_is_no_plug_in_gets_another_reason_than_a_missing_one() {
    let folder = tempfile::tempdir().expect("a folder");
    let garbage = folder.path().join("garbage.vst3");
    std::fs::write(&garbage, "not a plug-in").expect("written");
    let said = failure(&["load", text(&garbage)]);
    assert!(said.contains("garbage.vst3"), "{said}");
    assert!(!said.contains("it does not exist"), "{said}");
}

#[test]
fn settings_that_are_cut_off_are_refused_before_anything_is_loaded() {
    let folder = tempfile::tempdir().expect("a folder");
    let state = folder.path().join("cut.bin");
    std::fs::write(&state, b"VstW\0\0\0\x08\0\0\0\x01\0\0\0\0CcnK\0\0\0\x09abc").expect("written");
    let said = failure(&["load", &format!("some.vst3={}", text(&state))]);
    assert!(said.contains("cut.bin"), "{said}");
    assert!(said.contains("27 bytes long, its header says 33"), "{said}");
}
