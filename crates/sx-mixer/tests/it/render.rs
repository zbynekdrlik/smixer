use std::path::{Path, PathBuf};
use std::process::Command;

use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use sx_engine::{State, state_for};
use sx_mixer::SiteFile;

use crate::write_site;

const RATE: u32 = 96_000;
/// Longer than the total delay, and no whole number of blocks.
const FRAMES: usize = 100_001;
const HALF_A_SECOND: usize = 48_000;
/// The mixer fades in at its start.
const FADE: usize = 4_800;

fn spec(rate: u32) -> WavSpec {
    WavSpec {
        channels: 1,
        sample_rate: rate,
        bits_per_sample: 24,
        sample_format: SampleFormat::Int,
    }
}

/// Noise that is the same every time.
fn sound() -> Vec<i32> {
    let mut x = 0x2545_f491_u32;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x as i32 >> 11
    };
    (0..FRAMES).map(|_| next()).collect()
}

/// A recording with one channel, a site for it, and everything open.
struct Stage {
    folder: tempfile::TempDir,
    site: PathBuf,
}

impl Stage {
    fn new(insert: &str, sound: &[i32], rate: u32) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let place = folder.path();
        sx_testplug::install(place).unwrap();
        let site = write_site(place, "nobody", "nobody-else", insert);
        for name in ["recording", "data"] {
            std::fs::create_dir(place.join(name)).unwrap();
        }
        let mut wav = WavWriter::create(place.join("recording/01 Voice.wav"), spec(rate)).unwrap();
        for sample in sound {
            wav.write_sample(*sample).unwrap();
        }
        wav.finalize().unwrap();
        let list = serde_json::json!({
            "program": "a test", "device": "nobody", "begun": "today",
            "rate": rate, "frames": sound.len(), "stretches": [],
            "channels": [
                { "label": "Voice", "source": null, "file": "01 Voice.wav", "lost": 0 },
            ],
            "holes": [], "holes_left_out": 0, "ended": "stopped",
        });
        std::fs::write(place.join("recording/recording.json"), list.to_string()).unwrap();
        let mixer = SiteFile::read(&site).unwrap().mixer;
        let mut state = state_for(&mixer, &State::default());
        state.strips.get_mut("voice").unwrap().muted = false;
        state.submasters.get_mut("speech").unwrap().muted = false;
        let saved = serde_json::json!({ "state": state });
        std::fs::write(place.join("data/state.json"), saved.to_string()).unwrap();
        Self { folder, site }
    }

    fn at(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    /// Runs the program; what it said, and whether it did it.
    fn render(&self) -> (bool, String) {
        let done = Command::new(env!("CARGO_BIN_EXE_sx-render"))
            .arg("--site")
            .arg(&self.site)
            .arg("--recording")
            .arg(self.at("recording"))
            .arg("--data")
            .arg(self.at("data"))
            .arg("--out")
            .arg(self.at("out"))
            .output()
            .unwrap();
        let said = [done.stdout, done.stderr].concat();
        let said = String::from_utf8_lossy(&said).into_owned();
        (done.status.success(), said)
    }

    fn stream(&self) -> [Vec<i32>; 2] {
        ["Stream L.wav", "Stream R.wav"].map(|name| read(&self.at("out").join(name)))
    }
}

fn read(file: &Path) -> Vec<i32> {
    let wav = WavReader::open(file).unwrap();
    assert_eq!(wav.spec(), spec(RATE));
    wav.into_samples().map(Result::unwrap).collect()
}

fn plugin(settings: &str) -> String {
    format!(
        "[[mixer.strip.insert]]\nkind = \"plugins\"\n\
         [[mixer.strip.insert.plugin]]\nfile = \"sx-testplug.vst3\"\n{settings}"
    )
}

/// `sound` half a second later and so many times as loud, to the last bit.
fn assert_later(heard: &[i32], sound: &[i32], gain: f64) {
    assert_eq!(heard.len(), sound.len());
    let (before, after) = heard.split_at(HALF_A_SECOND);
    assert!(
        before.iter().all(|x| *x == 0),
        "silent until it can be there"
    );
    for (at, (heard, sample)) in after.iter().zip(sound).enumerate().skip(FADE) {
        let expected = f64::from(*sample) * gain;
        let off = f64::from(*heard) - expected;
        assert!(off.abs() <= 1.0, "frame {at}: {heard}, not {expected}");
    }
}

#[test]
fn a_recording_becomes_the_stream_half_a_second_later() {
    let sound = sound();
    let stage = Stage::new("", &sound, RATE);
    let (done, said) = stage.render();
    assert!(done, "{said}");
    assert!(said.contains("100001 frames, "), "{said}");
    for side in stage.stream() {
        assert_later(&side, &sound, 1.0);
    }
}

#[test]
fn its_plug_ins_are_heard_as_they_were_set_and_not_when_they_are_off() {
    let sound = sound();
    let stage = Stage::new(&plugin("settings = \"half\""), &sound, RATE);
    let half = sx_testplug::Settings {
        gain: 0.5,
        delay: 6_144,
    };
    std::fs::write(stage.at("half"), half.to_state()).unwrap();
    let (done, said) = stage.render();
    assert!(done, "{said}");
    for side in stage.stream() {
        assert_later(&side, &sound, 0.5);
    }

    let state = stage.at("data/state.json");
    let mut saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
    saved["off"] = serde_json::json!([{ "at": { "strip": "voice" }, "nth": 0 }]);
    std::fs::write(&state, saved.to_string()).unwrap();
    let (done, said) = stage.render();
    assert!(done, "{said}");
    assert_later(&stage.stream()[0], &sound, 1.0);
}

#[test]
fn a_plug_in_that_fails_on_the_way_ends_it() {
    let mut sound = sound();
    sound[60_000] = 8_388_607;
    let stage = Stage::new(&plugin(""), &sound, RATE);
    let broken = sx_testplug::Settings {
        gain: f64::INFINITY,
        delay: 0,
    };
    std::fs::write(stage.at("broken"), broken.to_state()).unwrap();
    let text = std::fs::read_to_string(&stage.site).unwrap();
    let text = text.replace("vst3\"", "vst3\"\nsettings = \"broken\"");
    std::fs::write(&stage.site, text).unwrap();
    let (done, said) = stage.render();
    assert!(!done, "{said}");
    assert!(
        said.contains("the plug-ins at the strip \"voice\" (0)"),
        "{said}"
    );
}

#[test]
fn an_input_nobody_sends_is_silent() {
    let sound = sound();
    let stage = Stage::new("", &sound, RATE);
    let text = std::fs::read_to_string(&stage.site).unwrap();
    let reserve = r#"
        [[mixer.strip]]
        id = "reserve"
        name = "Reserve"
        submaster = "speech"
        [[mixer.strip.source]]
        id = "cable"
        name = "Cable"
        channels = ["Reserve"]
        [[dante.receive]]
        label = "Reserve"
        "#;
    std::fs::write(&stage.site, format!("{text}{reserve}")).unwrap();
    let state = stage.at("data/state.json");
    let mut saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
    saved["state"]["strips"]["reserve"] = saved["state"]["strips"]["voice"].clone();
    std::fs::write(&state, saved.to_string()).unwrap();
    let (done, said) = stage.render();
    assert!(done, "{said}");
    assert!(
        said.contains("silent, nobody sends them: Reserve"),
        "{said}"
    );
    for side in stage.stream() {
        assert_later(&side, &sound, 1.0);
    }

    // One that somebody sends has to be there.
    let sent = format!("{text}{reserve}source = \"Reserve@nobody\"");
    std::fs::write(&stage.site, sent).unwrap();
    let (done, said) = stage.render();
    assert!(!done, "{said}");
    assert!(said.contains("Reserve"), "{said}");
}

#[test]
fn what_is_missing_is_said() {
    let sound = sound();
    let stage = Stage::new("", &sound, 48_000);
    let (done, said) = stage.render();
    assert!(!done);
    assert!(
        said.contains("48000 frames a second and the site 96000"),
        "{said}"
    );

    let stage = Stage::new("", &sound, RATE);
    std::fs::remove_file(stage.at("data/state.json")).unwrap();
    let (done, said) = stage.render();
    assert!(!done);
    assert!(said.contains("state.json: "), "{said}");

    let stage = Stage::new("", &sound, RATE);
    std::fs::remove_file(stage.at("recording/01 Voice.wav")).unwrap();
    let (done, said) = stage.render();
    assert!(!done);
    assert!(said.contains("01 Voice.wav: "), "{said}");
}
