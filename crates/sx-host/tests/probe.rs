//! `sx-probe` as it is run by hand: what it says when something is wrong, and
//! with the test plug-in in it.

#![allow(clippy::expect_used, clippy::panic)]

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

fn success(arguments: &[&str]) -> String {
    let output = probe(arguments);
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).expect("UTF-8")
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

#[test]
fn the_settings_are_told_in_the_plug_ins_own_words() {
    let folder = tempfile::tempdir().expect("a folder");
    let plugin = sx_testplug::install(folder.path()).expect("the test plug-in was built");
    let said = success(&["settings", text(&plugin)]);
    assert!(said.contains("0\t0\tGain\ttimes 0.500"), "{said}");
}

/// Checks the level of chain `number` in the last report of `sx-probe live`: as
/// many decibels as `gain` under `input`, as far as the plug-ins were heard.
fn check_level(said: &str, number: &str, input: f64, gain: f64) {
    let line: Vec<&str> = said
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .rfind(|words| words.first() == Some(&number) && words.last() == Some(&"dBFS"))
        .unwrap_or_else(|| panic!("no chain {number}: {said}"));
    let count = |index: usize| line[index].parse::<f64>().expect("a count");
    let heard: f64 = line[line.len() - 2].parse().expect("a level");
    let (dry, quanta) = (count(3), count(4));
    assert!((100.0..=187.0).contains(&quanta), "{said}");
    // The numbers are a few quanta old, and every change is half of each.
    let dry = ((2.0 * dry + 10.0) / quanta).min(1.0);
    let level = |energy: f64| input + 10.0 * energy.log10();
    let lowest = level(gain * gain) - 0.5;
    let highest = level(gain * gain + dry * (1.0 - gain * gain)) + 0.1;
    assert!((lowest..highest).contains(&heard), "{highest}: {said}");
}

#[test]
fn live_chains_run_side_by_side_and_are_told_apart() {
    let folder = tempfile::tempdir().expect("a folder");
    let plugin = sx_testplug::install(folder.path()).expect("the test plug-in was built");
    let plugin = text(&plugin);
    let said = success(&[
        "live",
        plugin,
        plugin,
        "+",
        plugin,
        "--seconds",
        "2",
        "--windows",
    ]);
    // The test plug-in has none.
    assert!(said.contains("chain 2: no window of sx-testplug"), "{said}");
    assert!(said.contains("chain 1: started, process "), "{said}");
    // Four quanta, and 480 frames for each plug-in in the row.
    assert!(said.contains(", 5056 frames of delay"), "{said}");
    assert!(said.contains(", 4576 frames of delay"), "{said}");
    check_level(&said, "1", -30.0, 0.25);
    check_level(&said, "2", -30.0, 0.5);
}

/// A WAV file with half a second of a square wave at half of full scale.
fn wav(path: &Path, rate: u32) {
    let format = hound::WavSpec {
        channels: 2,
        sample_rate: rate,
        bits_per_sample: 24,
        sample_format: hound::SampleFormat::Int,
    };
    let mut file = hound::WavWriter::create(path, format).expect("a file");
    for frame in 0..rate / 2 {
        let sample = if frame % 100 < 50 {
            1 << 22
        } else {
            -(1 << 22)
        };
        file.write_sample(sample).expect("written");
        file.write_sample(sample).expect("written");
    }
    file.finalize().expect("written");
}

#[test]
fn a_file_is_played_in_a_loop_at_its_level() {
    let folder = tempfile::tempdir().expect("a folder");
    let plugin = sx_testplug::install(folder.path()).expect("the test plug-in was built");
    let file = folder.path().join("sound.wav");
    wav(&file, 96_000);
    let said = success(&[
        "live",
        text(&plugin),
        "--input",
        text(&file),
        "--seconds",
        "2",
    ]);
    check_level(&said, "1", -6.02, 0.5);
}

#[test]
fn a_file_of_another_rate_is_refused_before_anything_is_loaded() {
    let folder = tempfile::tempdir().expect("a folder");
    let file = folder.path().join("sound.wav");
    wav(&file, 48_000);
    let said = failure(&["live", "some.vst3", "--input", text(&file)]);
    assert!(
        said.contains("2 channels at 48000 Hz, not 2 at 96000"),
        "{said}"
    );
}

#[test]
fn a_chain_without_plug_ins_is_refused_before_anything_is_loaded() {
    let said = failure(&["live", "some.vst3", "+"]);
    assert!(said.contains("a chain without plug-ins"), "{said}");
}
