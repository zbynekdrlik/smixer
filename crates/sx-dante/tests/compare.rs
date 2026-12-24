//! `sx-record compare` on files made here.

// clippy.toml allows these in test functions; here all is test code.
#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::process::{Command, Output};

use sx_dante::record::{Channel, End, Recording};

const RATE: u32 = 48_000;

fn compare(words: &[&str]) -> Output {
    record("compare", words)
}

fn record(what: &str, words: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sx-record"))
        .arg(what)
        .args(words)
        .output()
        .unwrap()
}

/// Ten seconds of noise that began `later` frames ago, or of silence.
fn write(path: &Path, later: Option<usize>) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: RATE,
        bits_per_sample: 24,
        sample_format: hound::SampleFormat::Int,
    };
    let mut state = 1u32;
    let noise = std::iter::repeat_with(|| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state.cast_signed() >> 10
    });
    let mut wav = hound::WavWriter::create(path, spec).unwrap();
    let silence = later.unwrap_or(usize::MAX).min(10 * RATE as usize);
    for sample in std::iter::repeat_n(0, silence)
        .chain(noise)
        .take(10 * RATE as usize)
    {
        wav.write_sample(sample).unwrap();
    }
    wav.finalize().unwrap();
}

/// A recording of a source, the stream that carries it, and a silent channel.
fn recording(folder: &Path) {
    let channel = |label: &str, file: &str| Channel {
        label: label.to_string(),
        source: None,
        file: file.to_string(),
        lost: 0,
    };
    let list = Recording {
        program: "test".to_string(),
        device: "recorder-a".to_string(),
        begun: "2026-01-02T03:04:05+01:00".to_string(),
        rate: RATE,
        frames: 10 * u64::from(RATE),
        stretches: vec![],
        channels: vec![
            channel("Speech 1", "01 Speech 1.wav"),
            channel("Stream L", "02 Stream L.wav"),
            channel("Speech 2", "03 Speech 2.wav"),
        ],
        holes: vec![],
        holes_left_out: 0,
        ended: Some(End::Stopped),
    };
    let text = serde_json::to_vec(&list).unwrap();
    std::fs::write(folder.join("recording.json"), text).unwrap();
    for (channel, later) in list.channels.iter().zip([Some(0), Some(4800), None]) {
        write(&folder.join(&channel.file), later);
    }
}

#[test]
fn two_channels_are_compared_by_label_by_number_and_by_file() {
    let folder = tempfile::tempdir().unwrap();
    recording(folder.path());
    let path = |name: &str| folder.path().join(name).to_str().unwrap().to_string();
    let (all, one, two) = (path(""), path("01 Speech 1.wav"), path("02 Stream L.wav"));
    for words in [
        ["--in", &all, "Speech 1", "Stream L"].as_slice(),
        &["--in", &all, "1", "2"],
        &[&one, &two, "--farthest", "1"],
    ] {
        let told = compare(words);
        let text = String::from_utf8(told.stdout).unwrap();
        assert!(told.status.success(), "{text}");
        assert!(
            text.contains("The second is 4800 frames = 100.000 ms behind the first."),
            "{text}"
        );
    }
}

#[test]
fn where_there_is_no_answer_the_program_fails() {
    let folder = tempfile::tempdir().unwrap();
    recording(folder.path());
    let all = folder.path().to_str().unwrap();
    let silent = compare(&["--in", all, "Speech 1", "Speech 2"]);
    assert!(!silent.status.success());
    let text = String::from_utf8(silent.stdout).unwrap();
    assert!(text.contains("No offset can be told"), "{text}");

    let wrong = compare(&["--in", all, "Speech 1", "Speech 3"]);
    assert!(!wrong.status.success());
    let text = String::from_utf8(wrong.stderr).unwrap();
    assert!(text.contains("no channel `Speech 3`"), "{text}");
}

#[test]
fn the_difference_is_told_with_the_offset_that_is_found_or_given() {
    let folder = tempfile::tempdir().unwrap();
    recording(folder.path());
    let all = folder.path().to_str().unwrap();
    let (one, two) = ("Speech 1", "Stream L");
    let same = "They are never more than 6 dB apart.";
    for (words, begins) in [
        (["--in", all, one, two].as_slice(), "  "),
        (&["--in", all, one, two, "--later", "4800"], "      octave"),
        (&["--in", all, two, one, "--later", "-4800"], "      octave"),
    ] {
        let told = record("difference", words);
        let text = String::from_utf8(told.stdout).unwrap();
        assert!(told.status.success(), "{text}");
        assert!(text.starts_with(begins), "{text}");
        assert!(text.contains("the second +0.00 dB."), "{text}");
        assert!(text.trim_end().ends_with(same), "{text}");
    }
    // The stream begins with a tenth of a second of silence.
    let beside = record("difference", &["--in", all, one, two, "--later", "0"]);
    let text = String::from_utf8(beside.stdout).unwrap();
    assert!(text.contains("  at 0:00:00.0 for 0."), "{text}");

    let silent = record("difference", &["--in", all, one, "Speech 2"]);
    assert!(!silent.status.success());
    let text = String::from_utf8(silent.stdout).unwrap();
    assert!(text.trim_end().ends_with("have sound in both."), "{text}");
}
