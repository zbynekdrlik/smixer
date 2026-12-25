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

/// Played by the program and recorded again, every sample is there, and both
/// channels are in step.
#[test]
fn what_the_program_plays_arrives_as_it_was_recorded() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let from = folder.path().join("from");
    std::fs::create_dir(&from).unwrap();
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: RATE as u32,
        bits_per_sample: 24,
        sample_format: hound::SampleFormat::Int,
    };
    let frames = 8 * RATE;
    // B is a second ahead of A.
    for (file, ahead) in [("a.wav", 0), ("b.wav", RATE)] {
        let mut wav = hound::WavWriter::create(from.join(file), spec).unwrap();
        for n in 0..frames {
            wav.write_sample(code(n + ahead)).unwrap();
        }
        wav.finalize().unwrap();
    }
    let channel = |label, file| Channel {
        label: String::from(label),
        source: None,
        file: String::from(file),
        lost: 0,
    };
    let list = Recording {
        program: String::new(),
        device: String::new(),
        begun: String::new(),
        rate: RATE as u32,
        frames,
        stretches: vec![],
        channels: vec![channel("A", "a.wav"), channel("B", "b.wav")],
        holes: vec![],
        holes_left_out: 0,
        ended: Some(End::Stopped),
    };
    let text = serde_json::to_string(&list).unwrap();
    std::fs::write(from.join("recording.json"), text).unwrap();
    let name = unique("player");
    let file = folder.path().join("player.toml");
    std::fs::write(&file, site(&name, "", &[], &["B", "A"])).unwrap();
    let sources = ["A", "B"].map(|label| format!("{label}@{name}"));
    let recorder = recorder(folder.path(), &sources, "");
    let child = Command::new(env!("CARGO_BIN_EXE_sx-record"))
        .env("RUST_LOG", "error")
        .args(["play", "--again", "--site"])
        .arg(&file)
        .arg("--from")
        .arg(&from)
        .spawn();
    let player = Program(child.unwrap());
    let one = folder.path().join("one");
    until("three seconds of both came in", || {
        sound(&one).1.iter().all(|sound| *sound > 3 * RATE)
    });
    drop(player);
    let list = recorder.stop().unwrap();
    let [a, b] = [0, 1].map(|nth: usize| {
        let wav = hound::WavReader::open(one.join(&list.channels[nth].file)).unwrap();
        wav.into_samples::<i32>()
            .map(Result::unwrap)
            .collect::<Vec<_>>()
    });
    // Where both have sound they are in step, and one frame follows the other but
    // where the player lost a block or began again.
    let both = a.iter().zip(&b).map(|(a, b)| decode(*a).zip(decode(*b)));
    let both: Vec<_> = both.collect();
    let heard = both.iter().flatten().count() as u64;
    assert!(heard > 2 * RATE, "{heard}");
    assert!(both.iter().flatten().all(|(a, b)| *b == a + RATE));
    let breaks = both.windows(2).filter(|two| match two {
        [Some((one, _)), Some((next, _))] => *next != one + 1 && *next != 0,
        _ => false,
    });
    assert_eq!(breaks.count(), 0);
    let twice = both.iter().flatten().filter(|(a, _)| *a == 0).count();
    println!("{heard} frames, {twice} beginnings");
}

/// Played once, the program ends by itself.
#[test]
fn a_recording_is_played_once_and_the_program_ends() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let source = unique("source");
    let device = sender(folder.path(), &source, "");
    let mut child = program(folder.path(), &format!("A@{source}"), &["--for", "2s"]);
    assert!(child.ended().success());
    device.stop().unwrap();
    let (one, _) = recording(folder.path()).unwrap();
    let file = folder.path().join("player.toml");
    std::fs::write(&file, site(&unique("player"), "", &[], &["In 1"])).unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_sx-record"))
        .env("RUST_LOG", "error")
        .args(["play", "--site"])
        .arg(&file)
        .arg("--from")
        .arg(&one)
        .spawn();
    assert!(Program(child.unwrap()).ended().success());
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
