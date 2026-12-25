//! `sx-record compare` on files made here.

// clippy.toml allows these in test functions; here all is test code.
#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::process::{Command, Output};

use sx_dante::record::{Channel, End, Hole, Recording, Why};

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
    let silence = later.unwrap_or(usize::MAX).min(10 * RATE as usize);
    let samples: Vec<_> = (std::iter::repeat_n(0, silence).chain(noise()))
        .take(10 * RATE as usize)
        .collect();
    write_samples(path, &samples);
}

/// White, its highest samples at a quarter of full scale.
fn noise() -> impl Iterator<Item = i32> {
    let mut state = 1u32;
    std::iter::repeat_with(move || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state.cast_signed() >> 10
    })
}

fn write_samples(path: &Path, samples: &[i32]) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: RATE,
        bits_per_sample: 24,
        sample_format: hound::SampleFormat::Int,
    };
    let mut wav = hound::WavWriter::create(path, spec).unwrap();
    for sample in samples {
        wav.write_sample(*sample).unwrap();
    }
    wav.finalize().unwrap();
}

/// A recording of a source, the stream that carries it, and a silent channel.
fn recording(folder: &Path) {
    recording_with(folder, vec![], 0);
}

/// The same, whose recorder lists these `holes` and has `more`.
fn recording_with(folder: &Path, holes: Vec<Hole>, more: u64) {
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
        holes,
        holes_left_out: more,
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
    let same = ALL_ALIKE;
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
    assert!(
        text.contains("  at 0:00:00.000 of the first, for "),
        "{text}"
    );

    let silent = record("difference", &["--in", all, one, "Speech 2"]);
    assert!(!silent.status.success());
    let text = String::from_utf8(silent.stdout).unwrap();
    assert!(text.trim_end().ends_with("have sound in both."), "{text}");
}

/// What `sx-record difference` tells of two files with these samples.
fn difference(one: &[i32], two: &[i32], later: &str) -> String {
    let folder = tempfile::tempdir().unwrap();
    let path = |name: &str| folder.path().join(name).to_str().unwrap().to_string();
    let (first, second) = (path("a.wav"), path("b.wav"));
    write_samples(Path::new(&first), one);
    write_samples(Path::new(&second), two);
    let told = record("difference", &[&first, &second, "--later", later]);
    let text = String::from_utf8(told.stdout).unwrap();
    assert!(told.status.success(), "{text}");
    println!("{text}");
    text
}

/// What is told when there is nothing to tell.
const NONE_ABSENT: &str = "Nowhere is one silent or far softer than the other.";
const ALL_ALIKE: &str = "Everywhere else it is the same sound.";

/// The frame after so many milliseconds.
fn ms(ms: usize) -> usize {
    ms * RATE as usize / 1000
}

#[test]
fn dropouts_and_clicks_are_told_and_the_longest_first() {
    let one: Vec<i32> = noise().take(ms(10_000)).collect();
    let mut two = one.clone();
    two[ms(1013)..ms(1033)].fill(0);
    // Too short to leave a moment without sound, but not to be heard.
    two[ms(2000)..ms(2003)].fill(0);
    two[ms(3000)..ms(3000) + 3].fill(7_000_000);
    two[ms(7000)..ms(8000)].fill(0);
    let text = difference(&one, &two, "0");
    let at = |what: &str| text.find(what).unwrap_or_else(|| panic!("{what}: {text}"));
    let places = [
        "2 times one is silent or far softer than the other",
        "at 0:00:07.00",
        "at 0:00:01.01",
        "2 times it is not the same sound",
    ]
    .map(at);
    assert!(places.is_sorted(), "{text}");
    let other = places[3];
    assert!(other < at("at 0:00:02.000") && other < at("at 0:00:02.99"));
}

#[test]
fn the_time_of_a_fault_is_that_in_the_first_recording() {
    let mut one: Vec<i32> = noise().take(ms(10_000)).collect();
    let two = one[ms(1000)..].to_vec();
    one[ms(5120)..ms(5170)].fill(0);
    let text = difference(&one, &two, "-48000");
    assert!(text.contains("at 0:00:05.1"), "{text}");
}

#[test]
fn from_moment_to_moment_the_far_ones_count_too() {
    let one: Vec<i32> = noise().take(ms(10_000)).collect();
    let mut two = one.clone();
    // By 10 dB, for more than a third of the time.
    two[ms(6000)..].iter_mut().for_each(|x| *x = *x * 316 / 100);
    let text = difference(&one, &two, "0");
    assert!(text.contains(" and +9.99 dB"), "{text}");
}

/// What is told of a recording whose second channel is silent from 5 to 5.6
/// seconds, for the reason the recorder notes.
fn with_a_hole(why: Why) -> String {
    let folder = tempfile::tempdir().unwrap();
    let hole = Hole {
        frame: ms(5000) as u64,
        frames: ms(600) as u64,
        lost: ms(600) as u64,
        why,
        channels: vec![2],
    };
    recording_with(folder.path(), vec![hole], 0);
    let samples: Vec<i32> = noise().take(ms(10_000)).collect();
    write_samples(&folder.path().join("01 Speech 1.wav"), &samples);
    let mut lost = samples;
    lost[ms(5000)..ms(5600)].fill(0);
    write_samples(&folder.path().join("02 Stream L.wav"), &lost);
    let all = folder.path().to_str().unwrap();
    let told = record("difference", &["--in", all, "1", "2", "--later", "0"]);
    String::from_utf8(told.stdout).unwrap()
}

#[test]
fn what_the_recorder_lost_is_no_fault() {
    for why in [Why::Skipped, Why::Ring, Why::Clock, Why::End] {
        let text = with_a_hole(why);
        assert!(text.contains(NONE_ABSENT), "{text}");
        assert!(text.contains(ALL_ALIKE), "{text}");
        // Only the two pieces it is in.
        assert!(text.contains("0:00:01.365 are not compared"), "{text}");
        assert!(!text.contains("over the network"), "{text}");
    }
}

/// It may be the mixer that went away.
#[test]
fn what_did_not_come_over_the_network_is_a_fault() {
    let text = with_a_hole(Why::Network);
    assert!(!text.contains("are not compared"), "{text}");
    assert!(
        text.contains("Once one is silent or far softer than the other, 0.59"),
        "{text}"
    );
    assert!(text.contains("at 0:00:05.0"), "{text}");
    let told =
        "`Stream L` did not come over the network once, 0.600 s in all, at first at 0:00:05.000";
    assert!(text.contains(told), "{text}");
}

/// A level that differs all the time does not hide it.
#[test]
fn a_second_without_sound_is_told_in_a_softer_mix() {
    let one: Vec<i32> = noise().take(ms(10_000)).collect();
    let mut two: Vec<i32> = one.iter().map(|x| x * 10 / 22).collect();
    two[ms(5000)..ms(6000)].fill(0);
    let text = difference(&one, &two, "0");
    assert!(
        text.contains("Once one is silent or far softer than the other, 0.99"),
        "{text}"
    );
    assert!(text.contains("at 0:00:05.00"), "{text}");
    assert!(text.contains(ALL_ALIKE), "{text}");
}

/// An all-pass filter: it turns the sound and leaves its level.
fn turned(samples: &[i32]) -> Vec<i32> {
    let mut before = [0.0; 2];
    (samples.iter())
        .map(|x| {
            let x = f64::from(*x);
            let y = -0.5 * x + before[0] + 0.5 * before[1];
            before = [x, y];
            y as i32
        })
        .collect()
}

#[test]
fn a_second_without_sound_or_softer_is_told_when_the_phase_differs() {
    let one: Vec<i32> = noise().take(ms(10_000)).collect();
    let mut two = turned(&one);
    two[ms(5000)..ms(6000)].fill(0);
    // By 7 dB.
    two[ms(8000)..ms(9000)]
        .iter_mut()
        .for_each(|x| *x = *x * 10 / 22);
    let text = difference(&one, &two, "0");
    for told in [
        "Once one is silent or far softer than the other, 0.99",
        "Once the second is at least 6 dB louder or softer than usual, ",
        "at 0:00:08.0",
        "Clicks and gaps under a hundredth of a second cannot be told",
    ] {
        assert!(text.contains(told), "{told}: {text}");
    }
}

/// Half a second of sound, half a second of a soft ground, over and over.
fn words(ground: i32) -> Vec<i32> {
    (noise().take(ms(10_000)).enumerate())
        .map(|(n, x)| {
            if (n / ms(500)).is_multiple_of(2) {
                x
            } else {
                x / ground
            }
        })
        .collect()
}

/// The pauses are more than the words, and softer in the second one.
#[test]
fn what_is_usual_is_told_by_the_loud_parts() {
    let (one, mut two) = (words(20), words(100));
    // Of one word 300 ms, so that the pauses are more.
    two[ms(5100)..ms(5400)].fill(0);
    let text = difference(&one, &two, "0");
    assert!(text.contains("the second is usually +0.00 dB"), "{text}");
    let list = text.find("far softer than the other").unwrap();
    let first = text[list..].lines().nth(1).unwrap();
    assert!(first.contains("at 0:00:05.10"), "{text}");
}

#[test]
fn what_lies_far_apart_is_not_one_fault() {
    let mut one: Vec<i32> = noise().take(ms(10_000)).collect();
    // Silence for five seconds between two gaps.
    one[ms(2000)..ms(7000)].fill(0);
    let mut two = one.clone();
    two[ms(1900)..ms(2000)].fill(0);
    two[ms(7000)..ms(7100)].fill(0);
    let text = difference(&one, &two, "0");
    assert!(text.contains("2 times one is silent"), "{text}");
    // In a pause of one second it is one, but not when the other one is away.
    one[ms(2000)..ms(6000)].copy_from_slice(&two[ms(8000)..ms(9000)].repeat(4));
    two[ms(2000)..ms(6000)].copy_from_slice(&one[ms(2000)..ms(6000)]);
    let text = difference(&one, &two, "0");
    assert!(text.contains("2 times one is silent"), "{text}");
    two[ms(5900)..ms(6000)].fill(0);
    let text = difference(&one, &two, "0");
    assert!(text.contains("2 times one is silent"), "{text}");
    two[ms(5900)..ms(6000)].copy_from_slice(&one[ms(5900)..ms(6000)]);
    one[ms(5900)..ms(6000)].fill(0);
    let text = difference(&one, &two, "0");
    assert!(text.contains("3 times one is silent"), "{text}");
}

#[test]
fn a_usual_difference_that_is_large_is_named_before_the_faults() {
    let one: Vec<i32> = noise().take(ms(10_000)).collect();
    let mut two = one.clone();
    two[ms(4000)..].iter_mut().for_each(|x| *x /= 30);
    let text = difference(&one, &two, "0");
    let remark = "Usually the second is -29.5 dB: what follows is what differs from that.";
    assert!(text.contains(remark), "{text}");
}

#[test]
fn holes_that_are_not_listed_are_told() {
    let folder = tempfile::tempdir().unwrap();
    let all = folder.path().to_str().unwrap();
    for (more, last) in [(0, ALL_ALIKE), (3, "a fault may be one of them.")] {
        recording_with(folder.path(), vec![], more);
        let told = record("difference", &["--in", all, "1", "1", "--later", "0"]);
        let text = String::from_utf8(told.stdout).unwrap();
        assert!(text.trim_end().ends_with(last), "{text}");
    }
}
