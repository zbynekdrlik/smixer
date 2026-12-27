//! The evening of an operator: the hub beside the mixer, the hub in the hall
//! linked to it, and smixer where Live was.

use fohmixer_proto::client::ServerMsg;
use fohmixer_proto::stream_proof::HAND1_SYNC;
use serde_json::json;
use sx_proto::{Command, Fader};

use crate::hub::{HALL_TOKEN, Hub};
use crate::smixer::{Ear, Smixer};
use crate::{free_port, until};

/// The strips of the rehearsal, as fohmixer names them.
const STRIPS: [&str; 7] = [
    HAND1_SYNC,
    "Hand 2 st",
    "Moderator st",
    "AMBIENCE 1",
    "Band st",
    "Band 2 st",
    "CG st",
];

fn track(name: &str) -> String {
    format!("live_set tracks[name={name}]")
}

fn volume(name: &str) -> String {
    format!("live_set tracks[name={name}] mixer_device volume")
}

/// Smixer and both hubs, each of which sees it.
fn begin() -> (Smixer, Hub, Hub) {
    let smixer = Smixer::start();
    let link = free_port();
    let beside = Hub::beside(smixer.live, smixer.loudness, link);
    let hall = Hub::in_the_hall(link);
    beside.until_online(true);
    hall.until_online(true);
    (smixer, beside, hall)
}

#[test]
fn the_faders_of_both_hubs_move_smixer() {
    let (smixer, beside, hall) = begin();
    for hub in [&beside, &hall] {
        let is = hub.mixer();
        assert_eq!(is.set_name, "smixer");
        assert_eq!(is.script_version, env!("CARGO_PKG_VERSION"));
        assert_eq!(is.last_error, None);
        let expected = [
            "HAND 1",
            "HAND 2",
            "MOD",
            "CG",
            "BAND",
            "BAND 2",
            "ALL HANDS",
        ];
        until("the faders", || (hub.labels() == expected).then_some(()));
        let status = hub.status().layout;
        assert_eq!((status.error, status.markers.problems), (None, Vec::new()));
        assert_eq!(status.unresolved, []);
    }

    let (mut at_beside, mut at_hall) = (beside.page(), hall.page());
    let hand = volume("Hand 2 st");
    let (here, _) = at_beside.listen(&hand, "value");
    let (there, now) = at_hall.listen(&hand, "value");
    assert_eq!(now, 0.85);
    // Each sees what the other does, to the last digit.
    at_beside.set(&hand, "value", &json!(0.42));
    at_hall.told(&there, |value| *value == 0.42);
    at_hall.set(&hand, "value", &json!(0.61));
    let told = at_beside.told(&here, |value| *value == 0.61);
    assert_eq!(told.display.as_deref(), Some("-9.60 dB"));
    // And what somebody does on smixer's own page.
    let mut own = smixer.page();
    let of = Fader::Strip("hand-2".into());
    own.ask(&Command::Fader { of, db: 0.0 });
    for (page, key) in [(&mut at_beside, &here), (&mut at_hall, &there)] {
        let told = page.told(key, |value| *value == 0.85);
        assert_eq!(told.display.as_deref(), Some("0.00 dB"));
    }
    for (target, property, value) in [
        (track("Hand 2 st"), "mute", json!(true)),
        (track("Hands grp"), "mute", json!(true)),
        (track("Hands grp"), "mute", json!(false)),
        (volume("Hands grp"), "value", json!(0.7)),
        (
            format!("{} mixer_device panning", track("Hand 2 st")),
            "value",
            json!(-0.24),
        ),
    ] {
        let (key, _) = at_beside.listen(&target, property);
        at_hall.set(&target, property, &value);
        at_beside.told(&key, |is| *is == value);
    }

    // The level of a muted voice is seen, so that one knows it is there.
    for name in ["Hand 2 st", "CG st"] {
        let (key, _) = at_hall.listen(&track(name), "output_meter_level");
        for _ in 0..3 {
            at_hall.told(&key, |level| {
                level.as_f64().is_some_and(|is| 0.1 < is && is < 1.0)
            });
        }
    }

    // The hub calls smixer busy when it hears of it 150 ms late. While it mixes
    // and somebody at either hub is on the move, that may happen in a moment in
    // which this computer has other things to do. An engine that says too seldom
    // how it is would be busy nearly always.
    let mut busy = 0;
    for step in 0..60 {
        let value = json!(0.5 + f64::from(step) / 200.0);
        at_beside.set(&hand, "value", &value);
        at_hall.set(&volume("CG st"), "value", &value);
        busy += [&beside, &hall]
            .map(|hub| u32::from(hub.mixer().busy))
            .iter()
            .sum::<u32>();
    }
    assert!(busy < 30, "busy {busy} of 120 times");
}

#[test]
fn the_loudness_reaches_the_hall() {
    let (_smixer, beside, hall) = begin();
    // Of the stream and of the three voices whose marker asks for it.
    for hub in [&beside, &hall] {
        let status = until("the loudness", || {
            let status = hub.status().lufs;
            let read = status.strips.iter().filter(|strip| strip.tenths.is_some());
            (read.count() >= 3).then_some(status)
        });
        for strip in &status.strips {
            assert_eq!(strip.problem, None, "{strip:?}");
        }
        assert_eq!(status.devices.len(), 4, "{:?}", status.devices);
        for device in &status.devices {
            assert_eq!(device.state, "matched", "{device:?}");
        }
    }
    let mut page = hall.page();
    page.wait("the stream is heard", |message| match message {
        ServerMsg::Lufs { items } => items.into_iter().find(|item| {
            let loud = item.tenths.is_some_and(|is| (-500..-50).contains(&is));
            item.target == "live_set tracks 12" && loud
        }),
        _ => None,
    });
}

#[test]
fn smixer_hears_what_goes_on_in_the_hall() {
    let (_smixer, _beside, hall) = begin();
    let stranger = Ear::at(hall.port, "another-token");
    let ear = Ear::at(hall.port, HALL_TOKEN);
    let hears = |kind: &str| {
        until(kind, || {
            let heard = ear.hears()?;
            (heard["kind"] == kind).then_some(())
        });
    };
    let mut page = hall.page();
    let mut only = |open: Option<&str>| {
        for name in [HAND1_SYNC, "Hand 2 st", "Band st"] {
            page.set(&track(name), "mute", &json!(open != Some(name)));
        }
    };
    only(Some("Hand 2 st"));
    hears("speech");
    only(Some("Band st"));
    hears("music");
    only(None);
    hears("none");
    let why = until("the refusal", || {
        let heard = stranger.hears()?;
        heard["why_unknown"].as_str().map(str::to_owned)
    });
    assert_eq!(why, "it does not know the token");
}

#[test]
fn camera_box_is_told_what_can_be_heard() {
    let (_smixer, _beside, hall) = begin();
    let mut page = hall.page();
    let proves = |open: &[&str]| {
        // The hub gives an answer again for half a minute.
        until("the proof", || {
            let proof = hall.proof();
            assert_eq!(proof["ok"], true, "{proof}");
            (proof["open"] == json!(open)).then(|| proof["hand1_sync_only"].clone())
        })
    };
    assert_eq!(proves(&STRIPS), false);
    // The two states fohmixer sets for camera-box, as it does it: by mutes, and
    // then it reads all of them back. TEST: only the first hand is open.
    for name in &STRIPS[1..] {
        page.set(&track(name), "mute", &json!(true));
    }
    for (nth, name) in STRIPS.iter().enumerate() {
        assert_eq!(page.listen(&track(name), "mute").1, nth > 0, "{name}");
    }
    assert_eq!(proves(&[HAND1_SYNC]), true);
    // SERVICE: one more hand, at its level, and it is heard.
    let hand = track("Hand 2 st");
    page.set(&volume("Hand 2 st"), "value", &json!(0.715));
    page.set(&hand, "mute", &json!(false));
    assert_eq!(page.listen(&hand, "mute").1, false);
    assert_eq!(page.listen(&volume("Hand 2 st"), "value").1, 0.715);
    let (key, _) = page.listen(&hand, "output_meter_level");
    page.told(&key, |level| level.as_f64().is_some_and(|is| is > 0.1));
    assert_eq!(proves(&[HAND1_SYNC, "Hand 2 st"]), false);
}

#[test]
fn smixer_goes_and_comes_back() {
    let (smixer, beside, hall) = begin();
    let mut page = hall.page();
    let (key, _) = page.listen(&volume("Band st"), "value");
    let all = |online| [&beside, &hall].map(|hub| hub.until_online(online));

    let mut own = smixer.page();
    own.ask(&Command::Power { on: false });
    all(false);
    own.ask(&Command::Power { on: true });
    all(true);
    // Nobody has to open the page again.
    let level = |db| Command::Fader {
        of: Fader::Strip("band".into()),
        db,
    };
    own.ask(&level(6.0));
    page.told(&key, |value| *value == 1.0);

    drop(own);
    let smixer = smixer.again();
    all(false);
    all(true);
    smixer.page().ask(&level(-18.0));
    page.told(&key, |value| *value == 0.4);
    until("the faders", || (beside.labels().len() == 7).then_some(()));
}
