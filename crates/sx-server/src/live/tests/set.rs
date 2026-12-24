//! Which objects there are, and how they are found.

use std::collections::HashSet;

use fohmixer_proto::stream_proof::{BUS, HAND1_SYNC, STREAM_TRACK};
use serde_json::{Value, json};
use sx_proto::{Fader, StripView};

use super::super::set::Sound;
use super::{asked, asked_by, section, told};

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
fn no_two_tracks_have_the_same_name() {
    let mut told = told();
    let desk = told.desk.as_mut().unwrap();
    // The first hand is who the site file says, and nobody else.
    desk.submasters[1].name = BUS.into();
    desk.strips[2].name = HAND1_SYNC.into();
    let more = |id: &str, name: &str| StripView {
        id: id.into(),
        name: name.into(),
        submaster: "hands".into(),
        ..StripView::default()
    };
    desk.strips
        .extend([more("a", ""), more("b", "HANDS"), more("c", "HANDS")]);
    let mut section = section();
    section
        .tracks
        .retain(|track| track.of != Fader::Submaster("music".into()));
    let asked = asked_by(told, &section);
    assert_eq!(
        asked.names("live_set", "tracks"),
        [
            BUS,
            "HANDS",
            HAND1_SYNC,
            "Hand1sync # (hand-2)",
            " (a)",
            "HANDS (b)",
            "HANDS (c)",
            "ToStream 1s sync # (music)",
            "Band st",
            STREAM_TRACK,
        ]
    );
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
    let mut seen = HashSet::new();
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
    let asked = asked(told());
    for (path, class, text) in [
        ("live_set tracks 99", "PathError", "not found: tracks 99"),
        (
            "live_set tracks[name=No]",
            "PathError",
            "not found: tracks[name=No]",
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
        ("", "PathError", "syntax"),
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
