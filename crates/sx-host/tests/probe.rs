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

#[test]
fn a_plug_in_that_saves_other_bytes_each_time_is_told() {
    let folder = tempfile::tempdir().expect("a folder");
    let plugin = sx_testplug::install(folder.path()).expect("the test plug-in was built");
    let said = success(&["same", text(&plugin)]);
    let bytes = saved();
    let again = format!("saved again OTHERS: {bytes} bytes and {bytes}");
    assert!(said.contains(&again), "{said}");
    let anew = format!("from a new one OTHERS: {bytes} bytes");
    assert!(said.contains(&anew), "{said}");
}

/// So many bytes the test plug-in saves: two times behind its settings.
fn saved() -> usize {
    sx_testplug::Settings::default().to_state().len() + 32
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
fn a_plug_in_learns_from_a_file() {
    let folder = tempfile::tempdir().expect("a folder");
    let plugin = sx_testplug::install(folder.path()).expect("the test plug-in was built");
    let file = folder.path().join("sound.wav");
    wav(&file, 96_000);
    let arguments = |more: &[&'static str]| {
        let mut arguments = vec!["learn".to_owned(), text(&plugin).into()];
        arguments.extend(["--input", text(&file), "--seconds", "3", "--at", "1"].map(String::from));
        arguments.extend(more.iter().map(|&it| it.into()));
        arguments
    };
    let learns = |more: &[&'static str]| {
        let arguments = arguments(more);
        success(&arguments.iter().map(String::as_str).collect::<Vec<_>>())
    };
    let said = learns(&[]);
    assert!(said.contains("it learns by \"Learn On/Off\", 1"), "{said}");
    assert!(said.contains("that was in second 2"), "{said}");
    assert!(
        said.contains("it still learns after all of the sound"),
        "{said}"
    );
    let (_, in_all) = said.split_once("in all:").expect("the changes");
    for change in [
        "Gain\ttimes 0.500 -> times 1.000",
        "Learn On/Off\tOff -> On",
        "Cut\ttimes 0.000 -> times 0.500",
    ] {
        assert!(in_all.contains(change), "{change}: {said}");
    }
    // Turned off before it has heard enough, it has learned nothing.
    let said = learns(&["--turn", "1=0", "--set", "2=0.25"]);
    let (_, in_all) = said.split_once("in all:").expect("the changes");
    assert!(!in_all.contains("->"), "{said}");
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

/// The steps go wrong before a plug-in is loaded.
#[test]
fn a_line_that_is_no_step_is_named() {
    let folder = tempfile::tempdir().expect("a folder");
    let steps = folder.path().join("steps.txt");
    std::fs::write(&steps, "move 1 2\njump\n").expect("written");
    let out = text(folder.path());
    let said = failure(&["window", "some.vst3", "--out", out, "--steps", text(&steps)]);
    assert!(
        said.contains("steps.txt: line 2 is no step: jump"),
        "{said}"
    );
}

#[test]
fn a_list_has_everything_about_a_setting() {
    let folder = tempfile::tempdir().expect("a folder");
    let plugin = sx_testplug::install(folder.path()).expect("the test plug-in was built");
    let said = success(&["window", text(&plugin), "--list"]);
    assert!(
        said.contains("0\tGain\t\t0.5000\ttimes 0.500\t0\tyes"),
        "{said}"
    );
}

#[test]
fn a_plug_in_without_a_window_is_said() {
    let folder = tempfile::tempdir().expect("a folder");
    let plugin = sx_testplug::install(folder.path()).expect("the test plug-in was built");
    let output = probe(&["window", text(&plugin), "--out", text(folder.path())]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let said = String::from_utf8(output.stderr).expect("UTF-8");
    // This computer may have no screen; a plug-in without a window says so too.
    let reasons = ["no editor", "no display"];
    assert!(reasons.iter().any(|reason| said.contains(reason)), "{said}");
}

/// The gains the plug-in told in the step `line`.
#[cfg(windows)]
fn gains(said: &str, line: &str) -> Vec<f64> {
    said.lines()
        .skip_while(|other| *other != line)
        .find_map(|line| line.strip_prefix("  setting 0: "))
        .unwrap_or_else(|| panic!("nothing changed at `{line}`: {said}"))
        .split(" > ")
        .map(|value| value.trim_start_matches("times ").parse())
        .collect::<Result<_, _>>()
        .expect("gains")
}

/// A drag, a wheel and a setting from outside, with a plug-in that asks Windows
/// where the pointer is.
#[cfg(windows)]
#[test]
fn a_window_is_worked_and_the_settings_follow() {
    let folder = tempfile::tempdir().expect("a folder");
    let plugin = sx_testplug::install(folder.path()).expect("the test plug-in was built");
    let steps = folder.path().join("steps.txt");
    let lines = [
        "drag 20 20 120 20",
        "drag 120 20 40 20 at once",
        "wheel 40 20 3",
        "press 500 5",
        "set 0 0.75",
    ];
    std::fs::write(&steps, lines.join("\n")).expect("written");
    let saves = format!("  what it saves is different, {} bytes", saved());
    for answers in ["input", "hand"] {
        let out = folder.path().join(answers);
        let output = Command::new(env!("CARGO_BIN_EXE_sx-probe"))
            .args(["window", text(&plugin), "--answers", answers])
            .args(["--steps", text(&steps), "--out", text(&out)])
            .env(sx_testplug::WINDOW, "1")
            .output()
            .expect("sx-probe starts");
        let said = String::from_utf8_lossy(&output.stdout);

        let there = gains(&said, lines[0]);
        assert!(there.is_sorted(), "{said}");
        assert_eq!((there[0], there.last()), (0.1, Some(&0.6)), "{said}");
        let back = gains(&said, lines[1]);
        assert!(back.is_sorted_by(|one, next| one >= next), "{said}");
        assert_eq!(back.last(), Some(&0.2), "{said}");
        assert_eq!(gains(&said, lines[2]).last(), Some(&0.23), "{said}");
        assert_eq!(gains(&said, lines[4]), [0.75], "{said}");
        for line in [
            "  not done: nothing of the plug-in is at 500, 5",
            &saves,
            "  0 Gain: times 0.500 > times 0.750",
            "  GetMessagePos: in the table of 1, asked 3 times, answered with the hand 3 times",
            "  TrackMouseEvent: in the table of 1, asked 1 times, answered with the hand 1 times",
            "  GetCursorPos: in the table of 0, asked 0 times, answered with the hand 0 times",
        ] {
            assert!(
                said.lines().any(|other| other == line),
                "no `{line}`: {said}"
            );
        }

        // Not every computer has pictures. One without them says why.
        if output.status.success() {
            for (number, name) in (0..).zip(["window", "drag", "drag", "wheel", "press", "set"]) {
                let file = out.join(format!("{number:02}-{name}.jpg"));
                let picture = std::fs::read(&file).expect("a picture");
                assert!(picture.starts_with(&[0xff, 0xd8]), "{}", file.display());
            }
        } else {
            let why = "Windows gives no picture of the window: ";
            let errors = String::from_utf8_lossy(&output.stderr);
            assert!(errors.contains(why), "{errors}{said}");
            assert!(said.contains(&format!("NO MORE PICTURES: {why}")), "{said}");
        }
    }
}
