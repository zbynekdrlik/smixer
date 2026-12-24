//! The set and what it says, without a connection.

use std::time::Instant;

use fohmixer_proto::meter::{live_value, post_fader};
use fohmixer_proto::stream_proof::{self, BUS, HAND1_SYNC, STREAM_TRACK, decide};
use fohmixer_proto::volume::{value2db, volume_of};
use serde_json::{Value, json};
use sx_proto::{
    Command, DanteStatus, Desk, EngineView, Fader, Loud, Sending, ServerView, SoundValues, State,
    Status, StreamValues, StripState, StripValues, StripView, SubmasterState, SubmasterView,
    Values,
};

use super::moment::{Moment, Written, change};
use super::set::{Is, Set, Sound};
use super::site::Section;
use crate::engine::Told;

/// Two hands and a band, one of the strips and one of the submasters without a
/// name in the site file.
fn desk() -> Desk {
    let submaster = |id: &str, name: &str| SubmasterView {
        id: id.into(),
        name: name.into(),
        ..SubmasterView::default()
    };
    let strip = |id: &str, name: &str, submaster: &str| StripView {
        id: id.into(),
        name: name.into(),
        submaster: submaster.into(),
        ..StripView::default()
    };
    Desk {
        submasters: vec![submaster("hands", "HANDS"), submaster("music", "MUSIC")],
        strips: vec![
            strip("hand-1", "HAND 1", "hands"),
            strip("band", "BAND", "music"),
            strip("hand-2", "HAND 2", "hands"),
        ],
        ..Desk::default()
    }
}

fn section() -> Section {
    toml::from_str(
        r#"
        port = 1
        [[track]]
        strip = "hand-1"
        name = "Hand1sync #"
        marker = '"HAND 1" +G:MBC:1 +LUFS:-14'
        [[track]]
        strip = "band"
        name = "Band st"
        marker = '"BAND" +G:MBC:3'
        [[track]]
        submaster = "music"
        name = "Music grp"
        marker = '"MUSIC" +G:MBC:4 +LUFS'
        [[track]]
        strip = "gone"
        name = "Gone"
        "#,
    )
    .unwrap()
}

fn state() -> State {
    let strip = |fader_db, pan, muted| StripState {
        fader_db,
        pan,
        muted,
        source: "cable".into(),
        sources: Default::default(),
    };
    let submaster = |fader_db, muted| SubmasterState { fader_db, muted };
    State {
        strips: [
            ("hand-1".into(), strip(0.0, 0.0, false)),
            ("hand-2".into(), strip(-6.0, 0.5, true)),
            ("band".into(), strip(-90.0, 0.0, false)),
        ]
        .into(),
        submasters: [
            ("hands".into(), submaster(0.0, false)),
            ("music".into(), submaster(-12.0, true)),
        ]
        .into(),
        ..State::default()
    }
}

fn values() -> Values {
    let sound = |after: [f32; 2], before: Option<[f32; 2]>, short_term| SoundValues {
        peak: after,
        before,
        loud: Loud {
            short_term: Some(short_term),
            ..Loud::default()
        },
    };
    let strip = |sound| StripValues {
        sound,
        ..StripValues::default()
    };
    Values {
        strips: vec![
            strip(sound([-20.0, -10.0], Some([-20.0, -10.0]), -21.0)),
            strip(sound([-120.0; 2], Some([-1.0; 2]), -22.0)),
            strip(sound([-120.0; 2], Some([-30.0, -40.0]), -23.0)),
        ],
        submasters: vec![
            sound([-9.0; 2], Some([-9.0; 2]), -24.0),
            sound([-120.0; 2], Some([-8.0; 2]), -25.0),
        ],
        stream: StreamValues {
            sound: sound([-3.0, -4.0], None, -14.0),
            ..StreamValues::default()
        },
    }
}

fn told() -> Told {
    let send = |label: &str| Sending {
        label: label.into(),
        receivers: 0,
    };
    Told {
        server: ServerView {
            version: String::new(),
            engine: Some(EngineView {
                version: String::new(),
                run: String::new(),
            }),
        },
        desk: Some(desk()),
        state: Some(state()),
        status: Some(Status {
            dante: Some(DanteStatus {
                send: ["Out L", "Out R", "Ear L", "Ear R"].map(send).into(),
                ..DanteStatus::default()
            }),
            ..Status::default()
        }),
        values: Some((Instant::now(), values())),
    }
}

/// The set at a moment, to be asked.
struct Asked {
    set: Set,
    moment: Moment,
    written: Written,
}

fn asked(told: Told) -> Asked {
    let (desk, moment) = Moment::of(told).unwrap();
    Asked {
        set: Set::new(&desk, &section()),
        moment,
        written: Written::default(),
    }
}

impl Asked {
    fn is(&self, path: &str, property: &str) -> &Is {
        let id = self.set.find(&path.into()).unwrap().unwrap();
        let object = self.set.object(id).unwrap();
        &object.property(property).unwrap().is
    }

    fn get(&self, path: &str, property: &str) -> Value {
        let is = self.is(path, property);
        self.moment.read(&self.set, &self.written, is)
    }

    fn number(&self, path: &str, property: &str) -> f64 {
        self.get(path, property).as_f64().unwrap()
    }

    fn text(&self, path: &str) -> String {
        self.moment.text(self.is(path, "value")).unwrap()
    }

    fn error(&self, target: &Value) -> (&'static str, String) {
        let failure = self.set.find(target).unwrap_err();
        (failure.class, failure.to_string())
    }

    /// The names of a list.
    fn names(&self, path: &str, property: &str) -> Vec<String> {
        let list = self.get(path, property);
        let list = list.as_array().unwrap().iter();
        list.map(|object| object["name"].as_str().unwrap().into())
            .collect()
    }

    /// The proof fohmixer's hub makes of what it reads.
    fn proof(&self) -> Result<stream_proof::Proof, String> {
        let tracks = self.get("live_set", "tracks");
        let tracks = tracks.as_array().unwrap();
        let text = |path: &str, property| self.get(path, property).as_str().unwrap().to_owned();
        let output = |path: &str| stream_proof::Output {
            kind: text(&format!("{path} output_routing_type"), "display_name"),
            channel: text(&format!("{path} output_routing_channel"), "display_name"),
        };
        let read = tracks.iter().map(|track| {
            let path = track["path"].as_str().unwrap();
            let group = self.get(path, "group_track");
            stream_proof::Track {
                name: text(path, "name"),
                mute: self.get(path, "mute").as_bool().unwrap(),
                group: self.get(path, "is_foldable").as_bool().unwrap(),
                parent: tracks.iter().position(|is| is["$ref"] == group["$ref"]),
                output: output(path),
                sends: 0,
            }
        });
        let stream = format!("live_set tracks[name={STREAM_TRACK}] input_routing_type");
        decide(&stream_proof::Set {
            tracks: read.collect(),
            returns: Vec::new(),
            main: output("live_set master_track"),
            stream_input: Some(text(&stream, "display_name")),
        })
    }
}

#[test]
fn every_fader_is_a_track_in_its_group() {
    let asked = asked(told());
    assert_eq!(
        asked.names("live_set", "tracks"),
        [
            BUS,
            "HANDS",
            "Hand1sync #",
            "HAND 2",
            "Music grp",
            "Band st",
            STREAM_TRACK
        ]
    );
    assert_eq!(
        asked.get("live_set", "tracks"),
        asked.get("live_set", "visible_tracks")
    );
    assert_eq!(asked.set.missing, ["Gone"]);
    let group = |nth: usize| asked.get(&format!("live_set tracks {nth}"), "group_track");
    let groups: Vec<_> = (0..7).map(|nth| group(nth)["name"].clone()).collect();
    let none = Value::Null;
    let expected = [
        none.clone(),
        BUS.into(),
        "HANDS".into(),
        "HANDS".into(),
        BUS.into(),
    ];
    assert_eq!(groups[..5], expected);
    assert_eq!(groups[5..], ["Music grp".into(), none]);
    let foldable = |nth: usize| asked.get(&format!("live_set tracks {nth}"), "is_foldable");
    let foldable: Vec<_> = (0..7).map(foldable).collect();
    assert_eq!(foldable, [true, true, false, false, true, false, false]);
}

#[test]
fn an_object_is_told_as_live_tells_it() {
    let asked = asked(told());
    assert_eq!(
        asked.get("live_set tracks 3", "group_track"),
        json!({
            "$ref": "live_2",
            "path": "live_set tracks 1",
            "class": "Track",
            "name": "HANDS",
        })
    );
    let mixer = asked.get("live_set tracks 3", "mixer_device");
    assert_eq!(mixer["path"], "live_set tracks 3 mixer_device");
    assert_eq!(
        (&mixer["class"], mixer.get("name")),
        (&"MixerDevice".into(), None)
    );
    // What stands for an object finds it again, and nothing else.
    let mut seen = std::collections::HashSet::new();
    for id in 0.. {
        let told = asked.set.tell(id);
        let Some(reference) = told["$ref"].as_str() else {
            break;
        };
        assert!(seen.insert(reference.to_owned()), "{told}");
        assert_eq!(asked.set.find(&told), Ok(Some(id)), "{told}");
        assert_eq!(asked.set.find(&told["path"]), Ok(Some(id)), "{told}");
        assert_eq!(
            asked.set.find(&json!({ "path": told["path"] })),
            Ok(Some(id))
        );
    }
    assert!(seen.len() > 60);
}

#[test]
fn a_marked_track_has_the_devices_fohmixer_looks_for() {
    let asked = asked(told());
    let devices = |track: &str| {
        let path = format!("live_set tracks[name={track}]");
        let count = asked.get(&path, "devices").as_array().unwrap().len();
        let device = |nth| {
            let path = format!("{path} devices {nth}");
            let text = |property| asked.get(&path, property).as_str().unwrap().to_owned();
            (text("name"), text("class_name"))
        };
        (0..count).map(device).collect::<Vec<_>>()
    };
    let marker = |text: &str| (text.to_owned(), "Tuner".to_owned());
    let loudness = ("FohMixer LUFS".to_owned(), "MxDeviceAudioEffect".to_owned());
    assert_eq!(devices("HANDS"), []);
    assert_eq!(devices("Band st"), [marker("\"BAND\" +G:MBC:3")]);
    assert_eq!(
        devices("Hand1sync #"),
        [marker("\"HAND 1\" +G:MBC:1 +LUFS:-14"), loudness.clone()]
    );
    assert_eq!(devices(STREAM_TRACK), [marker("+CTRL:stream"), loudness]);
    let meters: Vec<_> = asked.set.meters.iter().collect();
    let told: Vec<_> = meters
        .iter()
        .map(|meter| (meter.track.as_str(), meter.sound))
        .collect();
    assert_eq!(
        told,
        [
            ("Hand1sync #", Sound::Strip(0)),
            ("Music grp", Sound::Submaster(1)),
            (STREAM_TRACK, Sound::Stream),
        ]
    );
    for meter in meters {
        assert_eq!(asked.set.tell(meter.device)["name"], "FohMixer LUFS");
    }
}

#[test]
fn what_is_not_there_is_refused_in_the_words_of_the_script() {
    let mut told = told();
    // Two tracks of one name cannot be told apart.
    told.desk.as_mut().unwrap().strips[2].name = "HANDS".into();
    let asked = asked(told);
    for (path, class, text) in [
        ("live_set tracks 99", "PathError", "not found: tracks 99"),
        (
            "live_set tracks[name=No]",
            "PathError",
            "not found: tracks[name=No]",
        ),
        (
            "live_set tracks[name=HANDS]",
            "PathError",
            "ambiguous: tracks[name=HANDS]",
        ),
        ("live_set nothing", "PathError", "not found: nothing"),
        (
            "live_set tracks 0 group_track name",
            "PathError",
            "not found: name",
        ),
        ("live_set name 0", "PathError", "not found: name 0"),
        ("live_set _x", "PathError", "forbidden: _x"),
        ("elsewhere", "PathError", "bad root: elsewhere"),
    ] {
        assert_eq!(asked.error(&path.into()), (class, text.into()), "{path}");
    }
    for (target, class, text) in [
        (
            json!({ "$ref": "live_9999" }),
            "UnknownRef",
            "unknown id: live_9999",
        ),
        (json!({ "$ref": "9" }), "UnknownRef", "unknown id: 9"),
        (json!({ "$ref": 5 }), "UnknownRef", "bad id: 5"),
        (
            json!({ "$ref": "live_1", "class": "Song" }),
            "StaleRef",
            "class changed: live_1 is Track, not Song",
        ),
        (json!(5), "PathError", "bad target: 5"),
    ] {
        assert_eq!(asked.error(&target), (class, text.into()), "{target}");
    }
    // The group of a track that is in none is nothing, and no fault.
    let nothing = "live_set tracks 0 group_track";
    assert_eq!(asked.set.find(&nothing.into()), Ok(None));
    assert_eq!(asked.set.find(&"live_set tracks".into()), Ok(None));
    let app = asked.set.find(&"live_app".into()).unwrap().unwrap();
    assert_eq!(asked.set.object(app).unwrap().class, "Application");
}

#[test]
fn faders_pans_and_mutes_say_what_the_engine_says() {
    let asked = asked(told());
    let volume = |track: &str| {
        let path = format!("live_set tracks[name={track}] mixer_device volume");
        (asked.number(&path, "value"), asked.text(&path))
    };
    let near = |(is, text): (f64, String), wanted: f64, said: &str| {
        assert!((is - wanted).abs() < 1e-4, "{is}, not {wanted}");
        assert_eq!(text, said);
    };
    near(volume("Hand1sync #"), 0.85, "0.00 dB");
    near(volume("HAND 2"), 0.7, "-6.00 dB");
    near(volume("Band st"), 0.0, "-inf dB");
    near(volume("Music grp"), 0.55, "-12.0 dB");
    // What smixer has no fader for lets the sound through as it is.
    near(volume(BUS), 0.85, "0.00 dB");
    near(volume(STREAM_TRACK), 0.85, "0.00 dB");
    let pan = |track: &str| {
        let path = format!("live_set tracks[name={track}] mixer_device panning");
        (asked.number(&path, "value"), asked.text(&path))
    };
    assert_eq!(pan("HAND 2"), (0.5, "25R".into()));
    assert_eq!(pan("Music grp"), (0.0, "C".into()));
    let mutes: Vec<_> = (0..7)
        .map(|nth| asked.get(&format!("live_set tracks {nth}"), "mute"))
        .collect();
    assert_eq!(mutes, [false, false, false, true, true, false, false]);
}

#[test]
fn a_muted_track_shows_the_sound_it_holds_back() {
    let mut told = told();
    let level = |asked: &Asked, track: &str| {
        let path = format!("live_set tracks[name={track}]");
        ["left", "right", "level"].map(|side| asked.number(&path, &format!("output_meter_{side}")))
    };
    let heard = asked(told.clone());
    let (low, high) = (live_value(-20.0), live_value(-10.0));
    assert_eq!(level(&heard, "Hand1sync #"), [low, high, high]);
    let (left, right) = post_fader(-300, -400, volume_of(-6.0), 0.5);
    assert!(left > 0.0 && right > 0.0);
    assert_eq!(level(&heard, "HAND 2"), [left, right, left.max(right)]);
    let (left, _) = post_fader(-80, -80, volume_of(-12.0), 0.0);
    assert_eq!(level(&heard, "Music grp"), [left; 3]);
    let (left, right) = (live_value(-3.0), live_value(-4.0));
    for track in [BUS, STREAM_TRACK] {
        assert_eq!(level(&heard, track), [left, right, left]);
    }
    // An engine that does not tell what is before the fader.
    told.values.as_mut().unwrap().1.strips[2].sound.before = None;
    assert_eq!(level(&asked(told), "HAND 2"), [0.0; 3]);
}

#[test]
fn a_written_volume_comes_back_as_it_was_written() {
    let mut asked = asked(told());
    let path = "live_set tracks[name=Hand1sync #] mixer_device volume";
    let fader = Fader::Strip("hand-1".into());
    let stands = |asked: &mut Asked, db: f64| {
        let strip = asked.moment.state.strips.get_mut("hand-1").unwrap();
        strip.fader_db = db;
        asked.number(path, "value")
    };
    for volume in [0.421_234_567_891_234, 0.61, 0.0, 1.0] {
        let change = change("value", asked.is(path, "value"), &volume.into()).unwrap();
        let (of, written, db) = change.volume.unwrap();
        assert_eq!((&of, written), (&fader, volume));
        let command = Command::Fader { of: of.clone(), db };
        assert_eq!(change.command, command);
        asked.written.remember(of, written, db);
        assert_eq!(stands(&mut asked, db), volume);
    }
    // Written long ago, and not by the last one: still the same place.
    assert_eq!(stands(&mut asked, value2db(0.61)), 0.61);
    // Somebody else moved it.
    assert_eq!(stands(&mut asked, -7.0), volume_of(-7.0));
    // Only so many are kept.
    for _ in 0..8 {
        asked.written.remember(fader.clone(), 0.5, value2db(0.5));
    }
    assert_eq!(
        stands(&mut asked, value2db(0.61)),
        volume_of(value2db(0.61))
    );
    let other = Fader::Submaster("hand-1".into());
    asked.written.remember(other, 0.123, -7.0);
    assert_eq!(stands(&mut asked, -7.0), volume_of(-7.0));
}

#[test]
fn what_is_written_becomes_a_command_or_is_refused() {
    let asked = asked(told());
    let write = |path: &str, property: &str, value: Value| {
        let change = change(property, asked.is(path, property), &value);
        change.map(|change| change.command)
    };
    let volume = |track: usize| format!("live_set tracks {track} mixer_device volume");
    let pan = |track: usize| format!("live_set tracks {track} mixer_device panning");
    let strip = || Fader::Strip("hand-1".into());
    // The engine's lowest level is a closed fader: JSON knows no infinity.
    let closed = Command::Fader {
        of: strip(),
        db: -90.0,
    };
    assert_eq!(write(&volume(2), "value", json!(0)), Ok(closed));
    let of = Fader::Submaster("music".into());
    let open = Command::Fader { of, db: 6.0 };
    assert_eq!(write(&volume(4), "value", json!(1.0)), Ok(open));
    let left = Command::Pan {
        strip: "hand-1".into(),
        pan: -1.0,
    };
    assert_eq!(write(&pan(2), "value", json!(-1)), Ok(left));
    for (value, muted) in [(json!(true), true), (json!(0), false), (json!(1), true)] {
        let of = strip();
        let mute = Command::Mute { of, muted };
        assert_eq!(write("live_set tracks 2", "mute", value), Ok(mute));
    }
    for (path, property, value, class, text) in [
        (
            &volume(2),
            "value",
            json!(1.01),
            "RuntimeError",
            "Invalid value",
        ),
        (
            &volume(2),
            "value",
            json!(-0.01),
            "RuntimeError",
            "Invalid value",
        ),
        (
            &pan(2),
            "value",
            json!(-1.01),
            "RuntimeError",
            "Invalid value",
        ),
        (
            &volume(2),
            "value",
            json!("loud"),
            "TypeError",
            "a number is needed",
        ),
        (
            &"live_set tracks 2".into(),
            "mute",
            json!("yes"),
            "TypeError",
            "a bool is needed",
        ),
        (
            &volume(0),
            "value",
            json!(0.5),
            "RuntimeError",
            "smixer has nothing to set there",
        ),
        (
            &pan(1),
            "value",
            json!(0.5),
            "RuntimeError",
            "smixer has nothing to set there",
        ),
        (
            &"live_set tracks 0".into(),
            "mute",
            json!(true),
            "AttributeError",
            "can't set attribute 'mute'",
        ),
        (
            &"live_set tracks 2".into(),
            "name",
            json!("x"),
            "AttributeError",
            "can't set attribute 'name'",
        ),
    ] {
        let failure = write(path, property, value).unwrap_err();
        assert_eq!(failure.class, class, "{path} {property}");
        assert_eq!(failure.to_string(), format!("live error: {text}"));
    }
}

#[test]
fn a_level_is_written_as_live_writes_it() {
    let mut asked = asked(told());
    let mut text = |db: f64| {
        asked
            .moment
            .state
            .strips
            .get_mut("hand-1")
            .unwrap()
            .fader_db = db;
        asked.text("live_set tracks 2 mixer_device volume")
    };
    for (db, said) in [
        (6.0, "6.00 dB"),
        (-0.811, "-0.811 dB"),
        (-0.0004, "0.00 dB"),
        (-5.996, "-6.00 dB"),
        (-12.3456, "-12.3 dB"),
        (-69.96, "-70.0 dB"),
        (-70.0, "-inf dB"),
        (-90.0, "-inf dB"),
    ] {
        assert_eq!(text(db), said, "{db}");
    }
    let mut text = |pan: f64| {
        asked.moment.state.strips.get_mut("hand-1").unwrap().pan = pan;
        asked.text("live_set tracks 2 mixer_device panning")
    };
    for (pan, said) in [(-1.0, "50L"), (-0.004, "C"), (0.02, "1R"), (1.0, "50R")] {
        assert_eq!(text(pan), said, "{pan}");
    }
}

#[test]
fn the_proof_of_the_stream_follows_the_mixer() {
    let mut told = told();
    let open = |told: &Told| {
        let proof = asked(told.clone()).proof().unwrap();
        assert_eq!(proof.outputs.stream_to.channel, "1/2 Out L Out R");
        assert_eq!(proof.outputs.others, []);
        (proof.open, proof.hand1_sync_only)
    };
    // The band's fader is closed, but it is not muted; its submaster is.
    assert_eq!(open(&told), (vec![HAND1_SYNC.into()], true));
    told.state
        .as_mut()
        .unwrap()
        .submasters
        .get_mut("music")
        .unwrap()
        .muted = false;
    assert_eq!(
        open(&told),
        (vec![HAND1_SYNC.into(), "Band st".into()], false)
    );
    told.state
        .as_mut()
        .unwrap()
        .strips
        .get_mut("band")
        .unwrap()
        .muted = true;
    told.state
        .as_mut()
        .unwrap()
        .strips
        .get_mut("hand-2")
        .unwrap()
        .muted = false;
    // A strip that fohmixer has no name for counts all the same.
    assert_eq!(
        open(&told),
        (vec![HAND1_SYNC.into(), "HAND 2".into()], false)
    );
    told.state
        .as_mut()
        .unwrap()
        .submasters
        .get_mut("hands")
        .unwrap()
        .muted = true;
    assert_eq!(open(&told), (vec![], false));

    // Whoever listens to the main track hears what the headphones get.
    let main = "live_set master_track output_routing_channel";
    let channel = |told: &Told| asked(told.clone()).get(main, "display_name");
    assert_eq!(channel(&told), "3/4 Ear L Ear R");
    let sends = |told: &mut Told, count| {
        let status = told.status.as_mut().unwrap();
        status.dante.as_mut().unwrap().send.truncate(count);
    };
    sends(&mut told, 3);
    assert_eq!(channel(&told), "");
    asked(told.clone()).proof().unwrap();
    // Without an output there is no stream, and no proof of it.
    sends(&mut told, 1);
    let error = asked(told).proof().unwrap_err();
    assert!(error.contains("No Output"), "{error}");
}

#[test]
fn it_is_there_only_while_the_mixer_plays() {
    assert!(Moment::of(told()).is_some());
    let without: [fn(&mut Told); 5] = [
        |told| told.server.engine = None,
        |told| told.desk = None,
        |told| told.state = None,
        |told| told.status.as_mut().unwrap().dante = None,
        |told| told.values = None,
    ];
    for take in without {
        let mut told = told();
        take(&mut told);
        assert!(Moment::of(told).is_none());
    }
}
