use std::ffi::OsStr;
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
        self.render_with(&[])
    }

    /// The same with the faders moved as `moves` say, a line each.
    fn render_moved(&self, moves: &str) -> (bool, String) {
        let file = self.at("moves");
        std::fs::write(&file, moves).unwrap();
        self.render_with(&["--moves".as_ref(), file.as_ref()])
    }

    fn render_with(&self, more: &[&OsStr]) -> (bool, String) {
        let done = Command::new(env!("CARGO_BIN_EXE_sx-render"))
            .args(more)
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
        ..sx_testplug::Settings::default()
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

/// The submaster's plug-ins `settings`, one after the other.
fn with_plugins(stage: &Stage, settings: &[&str]) {
    let plugin = |name: &&str| {
        format!(
            "[[mixer.submaster.insert.plugin]]\nfile = \"sx-testplug.vst3\"\n\
             settings = \"{name}\"\n"
        )
    };
    let plugins: String = settings.iter().map(plugin).collect();
    let insert = format!("[[mixer.submaster.insert]]\nkind = \"plugins\"\n{plugins}");
    let text = std::fs::read_to_string(&stage.site).unwrap();
    let text = text.replacen("[[mixer.strip]]", &format!("{insert}[[mixer.strip]]"), 1);
    std::fs::write(&stage.site, text).unwrap();
}

#[test]
fn our_limiter_takes_the_place_of_a_submasters_last_plug_in() {
    let sound = sound();
    // Twice as loud, to the last bit of a sample.
    let twice = 20.0 * 2.0_f64.log10();
    for (plugins, gain) in [(&["half", "silent"][..], 1.0), (&["silent"], 2.0)] {
        let stage = Stage::new("", &sound, RATE);
        for (name, gain) in [("half", 0.5), ("silent", 0.0)] {
            let settings = sx_testplug::Settings {
                gain,
                delay: 6_144,
                ..sx_testplug::Settings::default()
            };
            std::fs::write(stage.at(name), settings.to_state()).unwrap();
        }
        with_plugins(&stage, plugins);
        let limited = |ceiling: f64| {
            let own = format!("speech:{twice}:{ceiling}");
            let (done, said) = stage.render_with(&["--limiter".as_ref(), own.as_ref()]);
            assert!(done, "{said}");
            stage.stream()
        };
        // Under the ceiling it comes out as it went in, at the same moment.
        for side in limited(-1.0) {
            assert_later(&side, &sound, gain);
        }
        let ceiling = 8_388_608.0 * 10_f64.powf(-30.0 / 20.0);
        for side in limited(-30.0) {
            let highest = side.iter().map(|x| x.abs()).max().unwrap();
            let highest = f64::from(highest) / ceiling;
            // Noise is higher between its samples than at them, by some dB.
            assert!((0.5..1.03).contains(&highest), "{highest} of the ceiling");
        }
    }
}

#[test]
fn a_limiter_without_a_place_is_refused_before_anything_is_computed() {
    let stage = Stage::new(&plugin(""), &sound(), RATE);
    let not = "not <submaster>:<gain in dB>:<ceiling in dB>";
    for (own, why) in [
        // Its plug-ins are the strip's.
        ("speech:0:-1", "the submaster \"speech\" has no plug-ins"),
        ("voice:0:-1", "the submaster \"voice\" has no plug-ins"),
        ("speech:0", not),
        ("speech:0:-1:0", not),
        ("speech:loud:-1", not),
        ("speech:0:inf", not),
    ] {
        let (done, said) = stage.render_with(&["--limiter".as_ref(), own.as_ref()]);
        assert!(!done, "{own}: {said}");
        assert!(said.contains(why), "{own}: {said}");
        assert!(!stage.at("out/Stream L.wav").exists(), "{own}");
    }
}

#[test]
fn a_plug_in_that_fails_on_the_way_ends_it() {
    let mut sound = sound();
    sound[60_000] = 8_388_607;
    let stage = Stage::new(&plugin(""), &sound, RATE);
    let broken = sx_testplug::Settings {
        gain: f64::INFINITY,
        delay: 0,
        ..sx_testplug::Settings::default()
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

#[test]
fn the_faders_move_when_they_were_moved() {
    let sound = sound();
    let stage = Stage::new("", &sound, RATE);
    // Half as loud from the begin on, muted 0.64 seconds after it, at the very
    // begin of a block of 1024 frames, and back in full from 0.8 seconds on. The
    // list is as Windows' own programs write one.
    let half = -20.0 * 2.0_f64.log10();
    let moves = format!(
        "{feff}{{\"second\":0,\"do\":\"fader\",\"of\":{{\"strip\":\"voice\"}},\"db\":{half}}}\r\n\
         {{\"second\":0.64,\"do\":\"mute\",\"of\":{{\"submaster\":\"speech\"}},\"muted\":true}}\r\n\r\n\
         {{\"second\":0.7,\"do\":\"fader\",\"of\":{{\"strip\":\"voice\"}},\"db\":0}}\r\n\
         {{\"second\":0.8,\"do\":\"mute\",\"of\":{{\"submaster\":\"speech\"}},\"muted\":false}}\r\n",
        feff = '\u{feff}',
    );
    let (done, said) = stage.render_moved(&moves);
    assert!(done, "{said}");
    let frame = |second: f64| (second * f64::from(RATE)) as usize;
    // A move takes effect at the next block, and then fades.
    let done = 1_024 + FADE;
    for side in stage.stream() {
        let near = |from: usize, to: usize, gain: f64| {
            for at in from..to {
                let expected = f64::from(sound[at - HALF_A_SECOND]) * gain;
                let off = f64::from(side[at]) - expected;
                assert!(off.abs() <= 1.0, "frame {at}: {}, not {expected}", side[at]);
            }
        };
        let muted = frame(0.64);
        near(HALF_A_SECOND + FADE, muted, 0.5);
        let mut block = muted..muted + 1_024;
        assert!(block.any(|at| (side[at] - sound[at - HALF_A_SECOND] / 2).abs() > 1));
        near(muted + done, frame(0.8), 0.0);
        // The strip's fader stands a quarter of a second before the stream.
        near(frame(0.8) + done, frame(0.95), 0.5);
        near(frame(0.95) + done, FRAMES, 1.0);
    }
}

#[test]
fn a_list_that_does_not_fit_is_refused_before_anything_is_computed() {
    let stage = Stage::new("", &sound(), RATE);
    let mute = "{\"second\":0.5,\"do\":\"mute\",\"of\":{\"strip\":\"voice\"},\"muted\":true}\n";
    for (line, why) in [
        ("{\"second\":0.5}", "missing field `do`\n"),
        ("{\"do\":\"end\"}", "missing field `second`\n"),
        (
            &mute.replace("}\n", ",\"muted\":false}"),
            "duplicate field `muted`\n",
        ),
        (&mute.replace("0.5", "-1"), "its `second` is no time in the"),
        // The recording has 100001 frames.
        (
            &mute.replace("0.5", "1.0417"),
            "its `second` is no time in the",
        ),
        (
            &mute.replace("0.5", "0"),
            "it is earlier than the one before",
        ),
        (
            "{\"second\":1,\"do\":\"end\"}",
            "that is nothing that is moved",
        ),
        (
            &mute.replace("voice", "nobody"),
            "there is no strip \"nobody\"",
        ),
        (
            &mute.replace("}\n", ",\"db\":1}"),
            "nothing knows \"db\" there",
        ),
    ] {
        let (done, said) = stage.render_moved(&format!("{mute}\n{line}"));
        assert!(!done, "{line}: {said}");
        assert!(said.contains(&format!(", line 3: {why}")), "{line}: {said}");
        assert!(!stage.at("out/Stream L.wav").exists(), "{line}");
    }
    let (done, said) = stage.render_with(&["--moves".as_ref(), stage.at("none").as_ref()]);
    assert!(!done && said.contains("none: "), "{said}");
    // The last frame is still in it.
    let (done, said) = stage.render_moved(&mute.replace("0.5", "1.041666"));
    assert!(done, "{said}");
}
