//! `sx-record` itself, as a process of its own that ends in every way it can.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};

use sx_dante::record::{Channel, End, Recording};

use crate::recorder::{check, recorder, sound};
use crate::{RATE, code, decode, hold, sender, site, unique, until};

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

/// The frames of [`coded`].
const CODED: u64 = 8 * RATE;

/// A recording of eight seconds of [`code`], whose channel B is a second ahead
/// of A.
fn coded(folder: &Path) -> PathBuf {
    let from = folder.join("from");
    std::fs::create_dir(&from).unwrap();
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: RATE as u32,
        bits_per_sample: 24,
        sample_format: hound::SampleFormat::Int,
    };
    let channel = |label: &str, ahead| {
        let file = format!("{label}.wav");
        let mut wav = hound::WavWriter::create(from.join(&file), spec).unwrap();
        for n in 0..CODED {
            wav.write_sample(code(n + ahead)).unwrap();
        }
        wav.finalize().unwrap();
        Channel {
            label: label.to_string(),
            source: None,
            file,
            lost: 0,
        }
    };
    let list = Recording {
        program: String::new(),
        device: String::new(),
        begun: String::new(),
        rate: RATE as u32,
        frames: CODED,
        stretches: vec![],
        channels: vec![channel("A", 0), channel("B", RATE)],
        holes: vec![],
        holes_left_out: 0,
        ended: Some(End::Stopped),
    };
    let text = serde_json::to_string(&list).unwrap();
    std::fs::write(from.join("recording.json"), text).unwrap();
    from
}

/// The program that plays the recording `from`, as the device `name`.
fn player(folder: &Path, name: &str, from: &Path, more: &[&str]) -> Program {
    let file = folder.join("player.toml");
    std::fs::write(&file, site(name, "", &[], &["B", "A"])).unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_sx-record"))
        .env("RUST_LOG", "error")
        .args(["play", "--site"])
        .arg(&file)
        .arg("--from")
        .arg(from)
        .args(more)
        .spawn();
    Program(child.unwrap())
}

/// What came in on A and on B, frame by frame.
fn heard(folder: &Path, list: &Recording) -> Vec<[Option<u64>; 2]> {
    let [a, b] = [0, 1].map(|nth: usize| {
        let wav = hound::WavReader::open(folder.join(&list.channels[nth].file)).unwrap();
        wav.into_samples::<i32>()
            .map(|sample| decode(sample.unwrap()))
            .collect::<Vec<_>>()
    });
    a.into_iter().zip(b).map(|(a, b)| [a, b]).collect()
}

/// Played by the program and recorded again, every sample is there, and both
/// channels are in step.
#[test]
fn what_the_program_plays_arrives_as_it_was_recorded() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let from = coded(folder.path());
    let name = unique("player");
    let sources = ["A", "B"].map(|label| format!("{label}@{name}"));
    let recorder = recorder(folder.path(), &sources, "");
    let player = player(folder.path(), &name, &from, &["--again"]);
    let one = folder.path().join("one");
    until("three seconds of both came in", || {
        sound(&one).1.iter().all(|sound| *sound > 3 * RATE)
    });
    drop(player);
    let heard = heard(&one, &recorder.stop().unwrap());
    let both = heard.iter().filter_map(|[a, b]| a.zip(*b));
    assert!(both.clone().count() as u64 > 2 * RATE);
    assert!(both.clone().all(|(a, b)| b == a + RATE));
    // One frame follows the other but where it began again.
    let breaks = heard.windows(2).filter(|two| match two {
        [[Some(one), _], [Some(next), _]] => *next != one + 1 && *next != 0,
        _ => false,
    });
    assert_eq!(breaks.count(), 0);
}

/// Played once, all of it is sent, and the program ends by itself.
#[test]
fn a_recording_is_played_once_to_its_end() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let from = coded(folder.path());
    let name = unique("player");
    let sources = ["A", "B"].map(|label| format!("{label}@{name}"));
    let recorder = recorder(folder.path(), &sources, "");
    let one = folder.path().join("one");
    let mut played = 0;
    // Who gets no answer to the first request for a channel asks again after
    // nine seconds: by then all of it was played.
    until("A came in", || {
        assert!(player(folder.path(), &name, &from, &[]).ended().success());
        played += 1;
        sound(&one).1[0] > 0
    });
    let heard = heard(&one, &recorder.stop().unwrap());
    let last = heard.iter().filter_map(|[a, _]| *a).next_back();
    assert_eq!(last, Some(CODED - 1));
    let beginnings = heard.iter().filter(|[a, _]| *a == Some(0));
    assert!(beginnings.count() <= played);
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
