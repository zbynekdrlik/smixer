//! What the set says, and what becomes of a value written to it.

use fohmixer_proto::meter::{live_value, post_fader};
use fohmixer_proto::stream_proof::{BUS, HAND1_SYNC, STREAM_TRACK};
use fohmixer_proto::volume::{value2db, volume_of};
use serde_json::{Value, json};
use sx_proto::{Command, Fader, StripView};

use super::super::moment::{Moment, change};
use super::{Asked, Told, asked, told};

#[test]
fn faders_pans_and_mutes_say_what_the_engine_says() {
    let asked = asked(told());
    let volume = |track: &str| {
        let path = format!("live_set tracks[name={track}] mixer_device volume");
        (asked.number(&path, "value"), asked.text(&path))
    };
    assert_eq!(volume(HAND1_SYNC), (0.85, "0.00 dB".into()));
    assert_eq!(volume("HAND 2"), (0.7, "-6.00 dB".into()));
    assert_eq!(volume("Band st"), (0.0, "-inf dB".into()));
    assert_eq!(volume("Music grp"), (0.55, "-12.0 dB".into()));
    // What smixer has no fader for lets the sound through as it is.
    assert_eq!(volume(BUS), (0.85, "0.00 dB".into()));
    assert_eq!(volume(STREAM_TRACK), (0.85, "0.00 dB".into()));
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
    assert_eq!(level(&heard, HAND1_SYNC), [low, high, high]);
    let (left, right) = post_fader(-300, -400, 0.7, 0.5);
    assert!(left > 0.0 && right > 0.0);
    assert_eq!(level(&heard, "HAND 2"), [left, right, left.max(right)]);
    let (left, _) = post_fader(-80, -80, 0.55, 0.0);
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
    let path = &format!("live_set tracks[name={HAND1_SYNC}] mixer_device volume");
    let fader = Fader::Strip("hand-1".into());
    let stands = |asked: &mut Asked, db: f64| {
        let strip = asked.moment.state.strips.get_mut("hand-1").unwrap();
        strip.fader_db = db;
        asked.number(path, "value")
    };
    for volume in [0.421_234_567_891_234, 0.3, 0.0, 1.0] {
        let change = change("value", asked.is(path, "value"), &volume.into()).unwrap();
        let (of, written, db) = change.volume.unwrap();
        assert_eq!((&of, written), (&fader, volume));
        let command = Command::Fader { of: of.clone(), db };
        assert_eq!(change.command, command);
        asked.written.remember(of, written, db);
        assert_eq!(stands(&mut asked, db), volume);
    }
    // Written long ago, and not by the last one: still the same place.
    assert_eq!(stands(&mut asked, value2db(0.3)), 0.3);
    // Somebody else moved it.
    assert_eq!(stands(&mut asked, -7.0), 0.675);
    // Only so many are kept.
    for _ in 0..8 {
        asked.written.remember(fader.clone(), 0.5, value2db(0.5));
    }
    assert_eq!(stands(&mut asked, value2db(0.3)), volume_of(value2db(0.3)));
    let other = Fader::Submaster("hand-1".into());
    asked.written.remember(other, 0.123, -7.0);
    assert_eq!(stands(&mut asked, -7.0), 0.675);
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

/// The proof is there to find what should not be heard: what nobody knows
/// anything of is not silent.
#[test]
fn what_is_unknown_counts_as_open() {
    let mut told = told();
    let state = told.state.as_mut().unwrap();
    for strip in state.strips.values_mut() {
        strip.muted = true;
    }
    let open = |told: &Told| asked(told.clone()).proof().unwrap().open;
    assert_eq!(open(&told), [""; 0]);
    // A strip that goes to a submaster the engine does not name.
    let strip = StripView {
        id: "more".into(),
        name: "MORE".into(),
        submaster: "elsewhere".into(),
        ..StripView::default()
    };
    told.desk.as_mut().unwrap().strips.push(strip);
    assert_eq!(open(&told), ["MORE"]);
    // One without a word about its fader.
    told.state.as_mut().unwrap().strips.remove("hand-2");
    assert_eq!(open(&told), ["HAND 2", "MORE"]);
}
