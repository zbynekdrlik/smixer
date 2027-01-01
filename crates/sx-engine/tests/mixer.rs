//! What the stream gets, frame by frame.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use common::{
    BELL, DUCKING, Dice, INPUTS, LOUDER, NETWORK, RATE, RECEIVE, Rig, SEND, TOTAL, WALL, insert,
    inserts, open, rig, site, try_rig,
};
use dstack_audio_io::{Block, Process};
use sx_engine::{
    ChangeError, DeviceSet, Fader, Heard, InsertId, Listen, Loud, Pair, Place, State, StripState,
};
use sx_proto::{CompressorSettings, DeviceSettings, Learned, PluginId, SourceId, SourceState};

/// The media time at which a moment is heard: the block it leaves in carries
/// the time of its inputs.
fn heard(moment: u64) -> u64 {
    moment + TOTAL - NETWORK as u64
}

/// How much later than the others an input of the test site arrives.
fn late(input: &str) -> i64 {
    match input {
        "Radio" => 16_224,
        "Band L" | "Band R" => 9_440,
        "Hall L" | "Hall R" => -768,
        _ => 0,
    }
}

/// One loud frame in every input, at the same moment.
fn impulse(moment: u64) -> impl Fn(&str, u64) -> f64 {
    move |input, at| {
        let here = moment.checked_add_signed(late(input)) == Some(at);
        f64::from(u8::from(here)) * 0.125
    }
}

fn sine(hertz: f64) -> impl Fn(&str, u64) -> f64 {
    move |_, at| 0.1 * (std::f64::consts::TAU * hertz * at as f64 / f64::from(RATE)).sin()
}

fn near(a: [f64; 2], b: [f64; 2]) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-7)
}

#[test]
fn every_source_is_heard_at_the_same_moment() {
    let mut rig = rig(&site(), &[]);
    rig.run(80_000, &impulse(20_000));
    // The voice, the band and the hall: three times the same.
    let sounds = rig.sounds();
    assert_eq!(sounds.len(), 1, "{sounds:?}");
    assert_eq!(sounds[0].0, heard(20_000));
    assert!(near(sounds[0].1, [0.375; 2]), "{sounds:?}");
}

#[test]
fn what_plug_ins_add_is_taken_off_the_wait() {
    let mut site = site();
    site.strips[0].sources[0].inserts = vec![insert("a")];
    site.strips[0].inserts = vec![insert("b"), insert("c")];
    site.submasters[1].inserts = vec![insert("d")];
    site.submasters[0].inserts = vec![insert("e")];
    let late = [("a", 7), ("b", 4096), ("c", 6144), ("d", 9440), ("e", 1)];
    let mut rig = rig(&site, &late);
    rig.run(80_000, &impulse(20_000));
    let sounds = rig.sounds();
    assert_eq!(sounds.len(), 1, "{sounds:?}");
    assert_eq!(sounds[0].0, heard(20_000));
    let waits = rig.control.health().waits;
    assert_eq!(waits[0][0] - waits[0][1], 16_224 - 7);
    assert_eq!(waits[2][0] - waits[0][0], 768 + 7 + 4096 + 6144 + 9440 - 1);
}

#[test]
fn a_delay_that_changes_moves_the_wait_with_it() {
    let mut site = site();
    site.strips[0].inserts = vec![insert("a")];
    let mut rig = rig(&site, &[("a", 1000)]);
    rig.run(20_000, &impulse(100_000));
    rig.late["a"].store(3000, Relaxed);
    rig.run(180_000, &impulse(100_000));
    assert_eq!(rig.sounds().len(), 1);
    assert!(near(rig.stream(heard(100_000)), [0.375; 2]));
}

/// The voice alone, always the same.
fn voice(input: &str, _: u64) -> f64 {
    if input == "Voice" { 0.1 } else { 0.0 }
}

/// The first frame in which the stream is not what it was at `from`.
fn changes(rig: &common::Rig, from: u64) -> Option<u64> {
    let was = rig.stream(from);
    let after = rig.heard.iter().filter(|(at, _)| *at > from);
    let mut after = after.filter(|(_, h)| (h[0] - was[0]).abs() > 1e-7);
    after.next().map(|(at, _)| *at)
}

#[test]
fn a_strip_s_fader_meets_the_sound_a_set_time_before_the_stream() {
    let mut site = site();
    site.strips[0].inserts = vec![insert("b")];
    site.submasters[1].inserts = vec![insert("d")];
    site.submasters[0].inserts = vec![insert("e")];
    let late = [("b", 4_096), ("d", 9_440), ("e", 30_000)];
    let without = rig(&site, &late).control.health();
    assert_eq!(without.held, [0; 3]);
    site.faders_ahead_ms = 250.0;
    let mut rig = rig(&site, &late);
    // All that is waited is the same, and everything is heard when it was.
    let health = rig.control.health();
    let ahead = 24_000 - SEND as i64 - 144;
    assert_eq!(health.held, [ahead - 9_440, ahead, 0]);
    for ((waits, held), before) in health.waits.iter().zip(&health.held).zip(&without.waits) {
        let together: Vec<i64> = waits.iter().map(|wait| wait + held).collect();
        assert_eq!(&together, before);
    }
    rig.run(80_000, &impulse(20_000));
    let sounds = rig.sounds();
    assert_eq!(sounds.len(), 1, "{sounds:?}");
    assert_eq!(sounds[0].0, heard(20_000));

    // The limiter's look-ahead is a part of it, and what the network takes
    // behind the mixer. The hall's submaster needs longer by itself.
    let inside = 24_000 - SEND as u64;
    for (strip, ahead) in [("voice", inside), ("band", inside), ("hall", 30_144)] {
        let mut rig = common::rig(&site, &late);
        rig.run(99_968, &|_, _| 0.1);
        rig.control.mute_strip(strip, true).unwrap();
        rig.run(150_016, &|_, _| 0.1);
        assert_eq!(changes(&rig, 99_967), Some(99_968 + ahead), "{strip}");
        // Behind the submasters nothing waits.
        rig.control.mute_submaster("music", true).unwrap();
        rig.control.mute_submaster("speech", true).unwrap();
        rig.run(152_064, &|_, _| 0.1);
        assert_eq!(changes(&rig, 150_015), Some(150_016 + 144));
    }

    // A chain that becomes slower takes from what is held, not from the wait.
    rig.late["d"].store(12_000, Relaxed);
    rig.run(99_968, &|_, _| 0.0);
    let now = rig.control.health();
    assert_eq!(now.waits, health.waits);
    assert_eq!(now.held, [ahead - 12_000, ahead, 0]);
    rig.run(260_000, &impulse(200_000));
    assert_eq!(rig.sounds().last().unwrap().0, heard(200_000));
    rig.run(rig.at + 60_032, &voice);
    rig.control.mute_strip("voice", true).unwrap();
    let from = rig.at;
    rig.run(from + 40_064, &voice);
    assert_eq!(changes(&rig, from - 1), Some(from + inside));

    // So is it when the network takes longer than it was thought to. What is
    // told of that is so at once, not after the next block.
    let receive = [RECEIVE; INPUTS.len()];
    rig.control.set_network(&receive, 3_000);
    let now = rig.control.health();
    let less = 3_000 - SEND as i64;
    assert_eq!(now.waits[..2], health.waits[..2]);
    // Nothing is held for the hall: its source waits less.
    assert_eq!(now.waits[2], [health.waits[2][0] - less]);
    assert_eq!(now.held, [ahead - 12_000 - less, ahead - less, 0]);
    let room = health.waits[0][0];
    let most = |frames: i64| frames as f64 / 96.0;
    let set = |control: &mut sx_engine::Control, frames: i64| {
        control.set_late("voice", "cable", most(frames)).is_ok()
    };
    assert!(!set(&mut rig.control, room + 1) && set(&mut rig.control, room));
    assert!(set(&mut rig.control, 0));
    rig.control.mute_strip("voice", false).unwrap();
    rig.run(rig.at + 100_096, &voice);
    rig.control.mute_strip("voice", true).unwrap();
    let from = rig.at;
    rig.run(from + 40_064, &voice);
    assert_eq!(changes(&rig, from - 1), Some(from + 24_000 - 3_000));
}

/// Sound that is different in every frame of every input.
fn noise(input: &str, at: u64) -> f64 {
    let place = INPUTS.iter().position(|i| *i == input).unwrap() as u64;
    (((at * 7_919 + place * 104_729) % 2_003) as f64 / 2_003.0 - 0.5) * 0.2
}

/// The site with something on every path: plug-ins, a key and our own devices.
fn full_site() -> sx_engine::Site {
    let mut site = site();
    site.faders_ahead_ms = 100.0;
    site.strips[0].sources[0].inserts = vec![insert("a")];
    site.strips[0].inserts = vec![insert("b")];
    site.strips[1].inserts = inserts(WALL);
    site.strips[2].inserts = inserts(BELL);
    site.submasters[1].inserts = vec![insert("c")];
    site.submasters[0].inserts = vec![insert("d")];
    site.submasters[0].inserts.extend(inserts(DUCKING));
    site
}

const FULL: [(&str, usize); 4] = [("a", 700), ("b", 6_144), ("c", 4_096), ("d", 1)];

#[test]
fn lost_blocks_and_the_size_of_the_blocks_move_nothing() {
    // What never came is silence in the undisturbed run, to compare with.
    let mut dice = Dice(0x5eed);
    let mut blocks: Vec<(u64, u64)> = Vec::new();
    let mut lost: Vec<(u64, u64)> = Vec::new();
    let mut at = 0;
    while at < 190_000 {
        if dice.below(40) == 0 && at > 5_000 {
            let frames = [128, 256, 2_048][dice.below(3) as usize];
            lost.push((at, at + frames));
            at += frames;
        }
        let frames = 1 + dice.below(300);
        blocks.push((at, frames));
        at += frames;
    }
    let sound = |input: &str, at: u64| {
        let gone = lost.iter().any(|(from, to)| (*from..*to).contains(&at));
        if gone { 0.0 } else { noise(input, at) }
    };
    let mut whole = rig(&full_site(), &FULL);
    whole.run(192_000, &sound);
    let all: std::collections::BTreeMap<u64, [f64; 4]> = whole.heard.iter().copied().collect();

    let mut rig = rig(&full_site(), &FULL);
    for (at, frames) in blocks {
        rig.at = at;
        rig.block(frames as usize, &sound);
    }
    assert!(lost.len() > 10 && lost.iter().any(|(from, to)| to - from == 2_048));
    let missing: u64 = lost.iter().map(|(from, to)| to - from).sum();
    assert_eq!(rig.control.health().lost_frames, missing);
    assert!(rig.heard.len() > 150_000);
    for (at, heard) in &rig.heard {
        assert_eq!(heard, &all[at], "at {at}");
    }
}

#[test]
fn after_a_long_loss_or_a_step_back_everything_is_in_its_place_again() {
    let mut site = site();
    site.strips[0].sources[0].inserts = vec![insert("a")];
    site.strips[0].inserts = vec![insert("b")];
    site.submasters[1].inserts = vec![insert("c")];
    for jump in [2_049, 20_000, 500_000, -128, -9_000] {
        let mut rig = rig(&site, &FULL);
        rig.run(150_016, &noise);
        let before = rig.heard.len();
        let from = 150_016_u64.checked_add_signed(jump).unwrap();
        rig.at = from;
        rig.run(from + 120_000, &noise);
        // The run to compare with has silence where the other had a loss.
        let gone = 150_016..from.max(150_016);
        let sound = |input: &str, at: u64| {
            if gone.contains(&at) {
                0.0
            } else {
                noise(input, at)
            }
        };
        let mut whole = common::rig(&site, &FULL);
        whole.run(from + 121_000, &sound);
        let all: std::collections::BTreeMap<u64, [f64; 4]> = whole.heard.into_iter().collect();
        // The limiter begins anew, then what has no plug-ins is there, and the
        // voice once its plug-ins have given all they delay.
        for (at, heard) in &rig.heard[before..] {
            if *at < from + 144 {
                assert_eq!(heard, &[0.0; 4], "{jump}, at {at}");
            } else if *at >= from + 144 + 700 + 6_144 + 4_096 {
                assert_eq!(heard, &all[at], "{jump}, at {at}");
            }
        }
        let health = rig.control.health();
        let lost = u64::try_from(jump).unwrap_or(0);
        let back = u64::from(jump < 0);
        assert_eq!((health.lost_frames, health.restarts), (lost, back));
    }
}

#[test]
fn sound_that_waits_outlives_a_step_back() {
    for (ahead, back) in [(0.0, 128), (0.0, 60_000), (250.0, 128), (250.0, 60_000)] {
        let mut site = site();
        site.faders_ahead_ms = ahead;
        let mut rig = rig(&site, &[]);
        rig.run(150_016, &voice);
        let before = rig.heard.len();
        rig.at -= back;
        rig.run(200_000, &voice);
        // Only the limiter begins anew.
        let (silent, after) = rig.heard[before..].split_at(144);
        assert!(silent.iter().all(|(_, heard)| heard[0] == 0.0));
        let whole = after.iter().all(|(_, h)| near([h[0], h[1]], [0.1; 2]));
        assert!(whole, "{back} frames back, {ahead} ms");
    }
}

#[test]
fn sound_that_waits_outlives_a_long_loss() {
    let mut rig = rig(&site(), &[]);
    rig.run(100_096, &|_, _| 0.1);
    rig.at += 20_000;
    rig.run(200_000, &|_, _| 0.1);
    // The voice has waited 46356 frames; what came before the loss is heard to
    // its end, then the loss itself, then the rest.
    let voice = |at: u64| rig.stream(at)[0];
    assert!(near([voice(120_240); 2], [0.3; 2]));
    assert!(near([voice(heard(100_096) - 10_000); 2], [0.3; 2]));
    assert!(near([voice(heard(110_000)); 2], [0.0; 2]));
    assert!(near([voice(heard(130_000)); 2], [0.3; 2]));
}

#[test]
fn sound_behind_the_faders_outlives_a_long_loss_too() {
    let mut site = site();
    site.faders_ahead_ms = 250.0;
    let mut rig = rig(&site, &[]);
    rig.run(100_096, &voice);
    rig.at += 10_000;
    rig.run(200_000, &voice);
    // What was before the faders and what was behind them is heard at its
    // time. Nothing went through the faders during the loss, so there is a
    // second gap for it.
    for (at, level) in [
        (110_240, 0.1),
        (100_000 + 24_000 - SEND as u64, 0.1),
        (105_096 + 24_000 - SEND as u64, 0.0),
        (110_096 + 24_000 - SEND as u64 + 4_800, 0.1),
        (heard(100_096) - 2_000, 0.1),
        (heard(105_096), 0.0),
        (heard(120_000), 0.1),
    ] {
        assert!(near(rig.stream(at), [level; 2]), "at {at}");
    }
}

#[test]
fn blocks_without_a_time_go_on_from_the_last_and_are_no_loss() {
    let mut rig = rig(&site(), &[]);
    rig.timed = false;
    rig.run(1_280, &|_, _| 0.1);
    // The clock is there: a time from quite somewhere else.
    rig.timed = true;
    rig.at = 172_608_000_000_000;
    let start = rig.at;
    rig.run(start + 80_000, &impulse(start + 20_000));
    assert_eq!(rig.sounds().last().unwrap().0, heard(start + 20_000));
    let health = rig.control.health();
    assert_eq!((health.lost_frames, health.restarts), (0, 0));
    // It goes away and comes back a block later.
    rig.timed = false;
    rig.block(128, &|_, _| 0.0);
    rig.timed = true;
    rig.at += 128;
    rig.block(128, &|_, _| 0.0);
    rig.at += 128;
    rig.block(128, &|_, _| 0.0);
    assert_eq!(rig.control.health().lost_frames, 128);
}

#[test]
fn an_input_the_device_does_not_have_is_silent() {
    let mut rig = rig(&site(), &[]);
    rig.run(60_160, &|_, _| 0.1);
    rig.inputs = 1;
    rig.run(200_000, &|_, _| 0.1);
    assert!(near(rig.stream(199_000), [0.1; 2]));
}

#[test]
fn faders_pans_and_trims_do_what_they_say() {
    let mut site = site();
    site.strips[0].sources[0].trim_db = 6.0;
    let mut state = open(&site);
    state.strips.insert(
        "voice".into(),
        StripState {
            auto: false,
            fader_db: -6.0,
            pan: 1.0,
            muted: false,
            source: "cable".into(),
            sources: Default::default(),
            point_lufs: None,
        },
    );
    state.submasters.get_mut("speech").unwrap().fader_db = -20.0;
    state.strips.get_mut("band").unwrap().muted = true;
    state.submasters.get_mut("room").unwrap().muted = true;
    let mut rig = try_rig(&site, &state, &[]).unwrap();
    rig.run(80_000, &impulse(20_000));
    let right = 0.125 * 0.1 * 2_f64.sqrt();
    assert!(near(rig.stream(heard(20_000)), [0.0, right]));

    // The same by hand, while it runs.
    let mut state = open(&site);
    state.submasters.get_mut("room").unwrap().muted = true;
    let mut rig = try_rig(&site, &state, &[]).unwrap();
    rig.run(4_000, &impulse(20_000));
    let control = &mut rig.control;
    control.mute_strip("band", true).unwrap();
    control.set_strip_fader("voice", -6.0).unwrap();
    control.set_pan("voice", 1.0).unwrap();
    control.set_submaster_fader("speech", -20.0).unwrap();
    rig.run(80_000, &impulse(20_000));
    assert!(near(rig.stream(heard(20_000)), [0.0, right]));

    let control = &mut rig.control;
    control.set_trim("voice", "cable", 0.0).unwrap();
    control.set_trim("hall", "hall", 12.0).unwrap();
    control.set_pan("voice", 0.0).unwrap();
    control.set_strip_fader("voice", 0.0).unwrap();
    control.set_submaster_fader("speech", 0.0).unwrap();
    control.mute_submaster("room", false).unwrap();
    control.set_strip_fader("hall", -400.0).unwrap();
    rig.run(160_000, &impulse(100_000));
    assert!(near(rig.stream(heard(100_000)), [0.125; 2]));
    assert_eq!(rig.control.state().strips["hall"].fader_db, -90.0);
    rig.control.set_strip_fader("hall", 0.0).unwrap();
    rig.run(240_000, &impulse(180_000));
    let louder = 0.125 * (1.0 + 10_f64.powf(0.6));
    assert!(near(rig.stream(heard(180_000)), [louder; 2]));
    let set = &rig.control.state().strips["voice"].sources;
    assert_eq!(
        (set["cable"].trim_db, set["cable"].late_ms),
        (Some(0.0), None)
    );
}

#[test]
fn several_changes_are_one_for_the_sound() {
    let mut rig = rig(&site(), &[]);
    rig.run(99_968, &voice);
    let was = rig.stream(99_967)[0];
    let input: Vec<f64> = INPUTS.iter().flat_map(|it| [voice(it, 0); 128]).collect();
    let common::Rig {
        engine,
        control,
        at,
        ..
    } = &mut rig;
    let changed = control.at_once(|control| {
        control.set_strip_fader("voice", -20.0)?;
        control.mute_strip("band", true)?;
        // A block that comes in between has nothing of it.
        let mut output = vec![9.0; 4 * 128];
        engine.process(&mut Block::new(128, &input, &mut output).at(*at));
        *at += 128;
        assert!(output[..128].iter().all(|x| (x - was).abs() < 1e-9));
        control.set_submaster_fader("speech", -20.0)
    });
    changed.unwrap();
    rig.run(200_000, &voice);
    assert!((rig.stream(199_999)[0] - was * 0.01).abs() < 1e-9);

    // When one of them cannot be done, none is.
    let before = rig.control.state().clone();
    let changed = rig.control.at_once(|control| {
        control.set_strip_fader("voice", 0.0)?;
        control.mute_strip("nobody", true)
    });
    assert!(matches!(changed, Err(ChangeError::Unknown { .. })));
    assert_eq!(*rig.control.state(), before);
    rig.run(300_000, &voice);
    assert!((rig.stream(299_999)[0] - was * 0.01).abs() < 1e-9);
    // And the next one is heard again by itself.
    rig.control.set_submaster_fader("speech", 0.0).unwrap();
    rig.run(400_000, &voice);
    assert!((rig.stream(399_999)[0] - was * 0.1).abs() < 1e-9);
}

#[test]
fn a_stereo_source_keeps_its_sides() {
    let mut rig = rig(&site(), &[]);
    rig.run(80_000, &|input, at| match input {
        "Band L" if at == 29_440 => 0.25,
        "Band R" if at == 29_441 => 0.5,
        _ => 0.0,
    });
    assert!(near(rig.stream(heard(20_000)), [0.25, 0.0]));
    assert!(near(rig.stream(heard(20_001)), [0.0, 0.5]));
}

#[test]
fn another_source_is_as_punctual_as_the_first() {
    let mut rig = rig(&site(), &[]);
    let only = |moment: u64| {
        move |input: &str, at: u64| match input {
            "Voice" | "Radio" => {
                impulse(moment)(input, at) * if input == "Radio" { 2.0 } else { 1.0 }
            }
            _ => 0.0,
        }
    };
    rig.run(4_000, &only(20_000));
    rig.control.choose("voice", "radio").unwrap();
    assert_eq!(rig.control.state().strips["voice"].source, "radio");
    rig.run(80_000, &only(20_000));
    let sounds = rig.sounds();
    assert_eq!(sounds.len(), 1, "{sounds:?}");
    assert_eq!(sounds[0].0, heard(20_000));
    assert!(near(sounds[0].1, [0.25; 2]));
}

#[test]
fn a_new_lateness_is_reached_while_it_runs() {
    let mut rig = rig(&site(), &[]);
    rig.run(4_000, &impulse(20_000));
    rig.control.set_late("voice", "cable", -8.0).unwrap();
    rig.run(80_000, &|input, at| match input {
        "Voice" => impulse(20_000)("Hall L", at),
        _ => 0.0,
    });
    assert!(near(rig.stream(heard(20_000)), [0.125; 2]));
    let state = rig.control.state();
    assert_eq!(state.strips["voice"].sources["cable"].late_ms, Some(-8.0));
}

#[test]
fn what_is_set_as_in_the_site_file_is_not_kept() {
    let mut rig = rig(&site(), &[]);
    let late = site().strips[0].sources[1].late_ms;
    rig.control.set_late("voice", "radio", late + 1.0).unwrap();
    rig.control.set_trim("voice", "radio", 2.0).unwrap();
    // It comes back with the state, also under a site file with new values.
    let saved = rig.control.state().clone();
    let mut other = site();
    other.strips[0].sources[1].trim_db = -1.0;
    other.strips[0].sources[1].late_ms = late + 1.0;
    let set = |site: &sx_engine::Site| {
        let state = sx_engine::state_for(site, &saved);
        state.strips["voice"].sources["radio"]
    };
    assert_eq!(set(&site()).late_ms, Some(late + 1.0));
    assert_eq!(
        (set(&other).trim_db, set(&other).late_ms),
        (Some(2.0), None)
    );

    rig.control.set_late("voice", "radio", late).unwrap();
    assert_eq!(rig.control.state().strips["voice"].sources.len(), 1);
    rig.control.set_trim("voice", "radio", 0.0).unwrap();
    assert!(rig.control.state().strips["voice"].sources.is_empty());
}

#[test]
fn a_strip_is_made_louder_at_the_source_that_is_heard() {
    let mut rig = rig(&site(), &[]);
    let trims = |rig: &common::Rig| {
        let set = rig.control.state().strips["voice"].sources.clone();
        let trim = |source| set.get(source).and_then(|it: &SourceState| it.trim_db);
        (trim("cable"), trim("radio"))
    };
    let first = rig.control.trim_by("voice", 2.04).unwrap().unwrap();
    let second = rig.control.trim_by("voice", 1.04).unwrap().unwrap();
    assert_eq!(trims(&rig), (Some(3.0), None));
    // Each is taken back while it is what is set, whatever else is.
    rig.control.set_late("voice", "cable", 1.0).unwrap();
    rig.control.trim_back(&first).unwrap();
    assert_eq!(trims(&rig), (Some(3.0), None));
    rig.control.trim_back(&second).unwrap();
    assert_eq!(trims(&rig), (Some(2.0), None));
    rig.control.trim_back(&first).unwrap();
    assert_eq!(trims(&rig), (None, None));
    let cable = rig.control.state().strips["voice"].sources["cable"];
    assert_eq!(cable.late_ms, Some(1.0));
    let mut set = rig.control.state().clone();
    set.strips.get_mut("voice").unwrap().sources.clear();
    let bare = set.clone();
    assert!(!first.back_in(&mut set));
    rig.control.trim_by("voice", 2.0).unwrap();
    rig.control.set_late("voice", "cable", 0.0).unwrap();
    rig.control.trim_back(&first).unwrap();
    assert_eq!(rig.control.state(), &bare);
    set.strips.clear();
    assert!(!first.back_in(&mut set));

    rig.control.set_trim("voice", "cable", 3.0).unwrap();
    rig.control.choose("voice", "radio").unwrap();
    let all = rig.control.trim_by("voice", 100.0).unwrap();
    assert!(all.is_some());
    assert_eq!(trims(&rig), (Some(3.0), Some(sx_proto::TRIM_DB.1)));
    assert_eq!(rig.control.trim_by("voice", 1.0).unwrap(), None);
    rig.control.trim_by("voice", -100.0).unwrap();
    assert_eq!(trims(&rig), (Some(3.0), Some(sx_proto::TRIM_DB.0)));
    // AUTO brings it there, and would do it a second time.
    rig.control.set_auto("voice", true).unwrap();
    assert_eq!(rig.control.trim_by("voice", 5.0).unwrap(), None);
    assert_eq!(trims(&rig), (Some(3.0), Some(sx_proto::TRIM_DB.0)));
    rig.control.trim_by("room", 1.0).unwrap_err();
    assert_eq!(rig.control.state().learned, []);
    let learned = Learned {
        plugin: PluginId {
            insert: InsertId {
                at: Place::Strip("voice".into()),
                nth: 0,
            },
            plugin: 0,
        },
        from: String::new(),
        at: 1,
        lufs: None,
    };
    rig.control.know_learned(vec![learned.clone()]);
    assert_eq!(rig.control.state().learned, [learned]);
}

#[test]
fn the_waits_take_up_what_the_network_really_takes() {
    let mut rig = rig(&site(), &[]);
    let waits = rig.control.health().waits;
    let room = waits[0][0];
    // The rig was built for 1500 frames. One source comes 700 later, one 100
    // earlier; a channel nobody told of is as it was.
    let takes = [1_800, 1_000, 1_100];
    rig.control.set_network(&takes, 400);
    let now = rig.control.health().waits;
    assert_eq!(now[0][0], room - 700);
    assert_eq!(now[0][1], waits[0][1] + 100);
    assert_eq!(now[1], waits[1]);
    // What a source may be late is less by the same.
    let most = |frames: i64| frames as f64 / 96.0;
    assert!(
        rig.control
            .set_late("voice", "cable", most(room - 699))
            .is_err()
    );
    rig.control
        .set_late("voice", "cable", most(room - 700))
        .unwrap();
    assert_eq!(rig.control.health().waits[0][0], 0);
    rig.control.set_late("voice", "cable", 0.0).unwrap();
    // A sample stamped 20000 comes 700 frames later than the rig gives it, so
    // it is heard by that much earlier after it came.
    rig.run(4_000, &|_, _| 0.0);
    rig.run(80_000, &|input, at| match input {
        "Voice" => impulse(20_000)("Voice", at),
        _ => 0.0,
    });
    assert!(near(rig.stream(heard(20_000) - 700), [0.125; 2]));
    // What it takes behind the mixer, it takes for all of them.
    rig.control.set_network(&takes[..2], 500);
    let now = rig.control.health().waits;
    assert_eq!(now[0], [room - 800, waits[0][1]]);
    assert_eq!(now[1], [waits[1][0] - 100]);
}

#[test]
fn a_source_that_is_too_late_is_refused_or_heard_as_early_as_it_can_be() {
    // 48000 frames less the network's 1500, the limiter's 144 and the inserts'.
    let mut site = site();
    site.strips[0].sources[1].inserts = vec![insert("a")];
    site.strips[0].inserts = vec![insert("b")];
    site.submasters[1].inserts = vec![insert("c")];
    let room = 46_500 - 144 - 111;
    let mut rig = rig(&site, &[("a", 10), ("b", 100), ("c", 1)]);
    assert_eq!(rig.control.health().waits[0], [room + 10, room - 16_224]);
    // What is held behind the faders is not there for a late source.
    let mut held = site.clone();
    held.faders_ahead_ms = 400.0;
    let names = [("a", 10), ("b", 100), ("c", 1)];
    let mut tight = common::rig(&held, &names);
    // The network's 400 behind the mixer are a part of the 400 ms.
    let left = 46_500 + 400 - 38_400 - 110;
    let health = tight.control.health();
    assert_eq!(health.waits[0], [left + 10, left - 16_224]);
    assert_eq!(health.held[0], 38_400 - 400 - 144 - 1);
    let most = left as f64 / 96.0;
    tight.control.set_late("voice", "radio", most).unwrap();
    assert_eq!(tight.control.health().waits[0][1], 0);
    assert!(
        tight
            .control
            .set_late("voice", "radio", most + 0.02)
            .is_err()
    );
    let before = rig.control.state().clone();
    let error = rig.control.set_late("voice", "radio", 700.0).unwrap_err();
    assert_eq!(
        error.to_string(),
        "the source \"radio\" of the strip \"voice\" would need 218.3 ms more than the total delay of 500 ms has before the faders"
    );
    assert_eq!(rig.control.state(), &before);
    let most = room as f64 / 96.0;
    rig.control.set_late("voice", "radio", most).unwrap();
    assert!(rig.control.set_late("voice", "radio", most + 0.02).is_err());
    assert_eq!(rig.control.health().waits[0][1], 0);

    // A site file with such a value still gives a stream.
    site.strips[0].sources[1].late_ms = 700.0;
    let mut state = open(&site);
    state.strips.get_mut("voice").unwrap().source = "radio".into();
    let mut rig = try_rig(&site, &state, &[("a", 10), ("b", 100), ("c", 1)]).unwrap();
    assert_eq!(rig.control.health().waits[0][1], room - 67_200);
    rig.run(40_000, &|input, at| match (input, at) {
        ("Radio", 20_000) => 0.125,
        _ => 0.0,
    });
    assert!(near(rig.stream(20_000 + 111 + 144), [0.125; 2]));
}

#[test]
fn a_submaster_is_steered_by_the_others_as_they_go_to_the_stream() {
    let mut site = site();
    site.submasters[0].key = vec!["speech".into(), "music".into()];
    site.submasters[0].inserts = vec![insert("key")];
    site.submasters[1].inserts = vec![insert("double")];
    let mut state = open(&site);
    state.submasters.get_mut("speech").unwrap().fader_db = -6.0;
    state.submasters.get_mut("music").unwrap().fader_db = -20.0;
    let voice = 0.125 * 2.0 * 10_f64.powf(-0.3);
    let band = 0.125 * 0.1;
    // The key has waited behind the faders as long as what it steers.
    for (ahead, muted) in [(0.0, false), (250.0, false), (0.0, true)] {
        site.faders_ahead_ms = ahead;
        state.submasters.get_mut("music").unwrap().muted = muted;
        let mut rig = try_rig(&site, &state, &[]).unwrap();
        rig.run(80_000, &impulse(20_000));
        // The room's own sound is gone; it gives once more what the others are.
        let sounds = rig.sounds();
        assert_eq!(sounds.len(), 1, "{sounds:?}");
        assert_eq!(sounds[0].0, heard(20_000));
        let key = if muted { voice } else { voice + band };
        assert!(near(sounds[0].1, [2.0 * key; 2]), "{sounds:?}");
    }
}

#[test]
fn our_own_inserts_work_in_their_places() {
    let mut site = site();
    site.submasters[0].inserts = inserts(DUCKING);
    site.strips[1].inserts = inserts(WALL);
    site.strips[2].sources[0].inserts = inserts(BELL);
    let mut state = open(&site);
    // The voice steers the hall and stays out of its side.
    state.strips.get_mut("voice").unwrap().pan = 1.0;
    let mut rig = try_rig(&site, &state, &[]).unwrap();
    let sine = |at: u64| (std::f64::consts::TAU * at as f64 / 96.0).sin();
    let voice = 100_000..130_000;
    let sound = |input: &str, at: u64| match input {
        "Voice" if voice.contains(&at) => 0.2 * sine(at),
        "Hall L" => 0.1 * sine(at),
        "Band R" => 0.9 * sine(at),
        _ => 0.0,
    };
    rig.run(220_000, &sound);
    let level = |from: u64, side: usize| {
        let period = (from..from + 960).map(|at| rig.stream(at)[side]);
        period.fold(0.0, |peak: f64, x| peak.max(x.abs()))
    };
    let db = |gain: f64| 10_f64.powf(gain / 20.0);
    let near = |is: f64, wanted: f64| assert!((is / wanted - 1.0).abs() < 0.002, "{is} {wanted}");
    near(level(heard(95_000), 0), 0.1 * db(6.0));
    near(level(heard(120_000), 0), 0.1 * db(1.0));
    near(level(heard(150_000), 0), 0.1 * db(6.0));
    near(level(heard(95_000), 1), db(-10.0));
    // The delays of all three lines are taken off the waits.
    let waits = rig.control.health().waits;
    assert_eq!(waits[0][0] - waits[1][0], 9_440 + 960);
    assert_eq!(waits[2][0] - waits[0][0], 768 - 144);
}

/// The peak of the stream's side `side` in a period of 1 kHz from `from` on.
fn peak(rig: &common::Rig, from: u64, side: usize) -> f64 {
    let period = (from..from + 960).map(|at| rig.stream(at)[side]);
    period.fold(0.0, |peak: f64, x| peak.max(x.abs()))
}

fn in_db(gain: f64) -> f64 {
    20.0 * gain.log10()
}

#[test]
fn a_device_is_set_while_it_plays_and_stays_so() {
    let mut site = site();
    site.strips[1].inserts = inserts(WALL);
    site.strips[2].sources[0].inserts = vec![insert("double")];
    site.strips[2].sources[0].inserts.extend(inserts(BELL));
    let sound = |input: &str, at: u64| match input {
        "Band L" => 0.9 * (std::f64::consts::TAU * at as f64 / 96.0).sin(),
        _ => 0.0,
    };
    let mut rig = rig(&site, &[]);
    let wall = InsertId {
        at: Place::Strip("band".into()),
        nth: 0,
    };
    let site_file = site.strips[1].inserts[0].device().unwrap();
    let DeviceSettings::Compressor(settings) = site_file.clone() else {
        panic!("the wall is a compressor");
    };
    let lower = DeviceSettings::Compressor(CompressorSettings {
        threshold_db: -20.0,
        ..settings
    });
    let waits = rig.control.health().waits;
    let now = |rig: &mut common::Rig| {
        let end = rig.at + 96_000;
        rig.run(end, &sound);
        in_db(peak(rig, end - 2_000, 0))
    };
    let near = |is: f64, wanted: f64| assert!((is - wanted).abs() < 0.02, "{is} dB, not {wanted}");
    near(now(&mut rig), -10.0);

    rig.control.set_device(&wall, lower.clone(), true).unwrap();
    near(now(&mut rig), -20.0);
    let set = |settings: &DeviceSettings, on| DeviceSet {
        insert: wall.clone(),
        from: site_file.clone(),
        settings: settings.clone(),
        on,
    };
    assert_eq!(rig.control.state().devices, [set(&lower, true)]);
    // A mixer that starts with this state has it from the first sound on.
    let mut again = try_rig(&site, rig.control.state(), &[]).unwrap();
    near(now(&mut again), -20.0);

    rig.control.set_device(&wall, lower.clone(), false).unwrap();
    near(now(&mut rig), in_db(0.9));
    assert_eq!(rig.control.state().devices, [set(&lower, false)]);
    let mut again = try_rig(&site, rig.control.state(), &[]).unwrap();
    near(now(&mut again), in_db(0.9));
    assert_eq!(rig.control.health().waits, waits, "it keeps its place");

    // The other device is another one, though both are the first of theirs.
    let bell = InsertId {
        at: Place::Source {
            strip: "hall".into(),
            source: "hall".into(),
        },
        nth: 1,
    };
    let flat = site.strips[2].sources[0].inserts[1].device().unwrap();
    rig.control.set_device(&bell, flat, false).unwrap();
    assert_eq!(rig.control.state().devices.len(), 2);
    // As the site file has it: nothing is kept.
    rig.control
        .set_device(&wall, site_file.clone(), true)
        .unwrap();
    near(now(&mut rig), -10.0);
    let kept = &rig.control.state().devices;
    assert!(kept.len() == 1 && kept[0].insert == bell);
}

#[test]
fn a_device_is_not_set_to_what_it_cannot_be() {
    let mut site = site();
    site.strips[1].inserts = inserts(WALL);
    site.strips[2].inserts = vec![insert("double")];
    let mut rig = rig(&site, &[]);
    let at = |strip: &str, nth| InsertId {
        at: Place::Strip(strip.into()),
        nth,
    };
    let site_file = site.strips[1].inserts[0].device().unwrap();
    let DeviceSettings::Compressor(settings) = site_file.clone() else {
        panic!("the wall is a compressor");
    };
    let louder = CompressorSettings {
        threshold_db: 7.0,
        ..settings
    };
    let later = CompressorSettings {
        look_ahead_ms: 11.0,
        ..settings
    };
    let before = rig.control.state().clone();
    for (insert, settings, said) in [
        (at("hall", 0), site_file.clone(), "no device"),
        (
            at("band", 1),
            site_file.clone(),
            "the insert 1 of the strip",
        ),
        (at("gone", 0), site_file, "no device"),
        (
            at("band", 0),
            DeviceSettings::Compressor(louder),
            "the strip \"band\": an insert has a threshold (dB) of 7",
        ),
        (
            at("band", 0),
            DeviceSettings::Compressor(later),
            "are set in the site file",
        ),
    ] {
        let error = rig.control.set_device(&insert, settings, false);
        let error = error.unwrap_err().to_string();
        assert!(error.contains(said), "{error:?} does not say {said:?}");
    }
    assert_eq!(rig.control.state(), &before);
}

#[test]
fn a_broken_insert_is_silenced_and_counted() {
    let mut site = site();
    site.strips[1].inserts = vec![insert("broken")];
    let mut rig = rig(&site, &[]);
    rig.run(100_000, &|input, at| match input {
        "Voice" => 0.25,
        "Band L" if at < 60_000 => 0.9,
        "Band L" => 0.125,
        _ => 0.0,
    });
    let broken = rig.control.health().broken;
    assert!(broken > 300, "{broken}");
    assert!(near(rig.stream(70_000), [0.25; 2]));
    assert!(near(rig.stream(99_900), [0.375, 0.25]));
    assert!(rig.heard.iter().flat_map(|h| h.1).all(f64::is_finite));
}

#[test]
fn a_source_changed_back_in_the_middle_of_a_change_does_not_jump() {
    let sound = |input: &str, _: u64| match input {
        "Voice" => 0.25,
        "Radio" => 0.125,
        _ => 0.0,
    };
    let mut rig = rig(&site(), &[]);
    rig.run(70_016, &sound);
    rig.control.choose("voice", "radio").unwrap();
    rig.block(960, &sound);
    rig.control.choose("voice", "cable").unwrap();
    let from = rig.heard.len() - 961;
    rig.run(80_000, &sound);
    let left: Vec<f64> = rig.heard[from..].iter().map(|h| h.1[0]).collect();
    let step = left.windows(2).map(|w| (w[1] - w[0]).abs());
    assert!(step.fold(0.0, f64::max) < 0.125 / 1_900.0);
    let least = left.iter().copied().fold(1.0, f64::min);
    assert!((least - 0.125).abs() < 1e-7, "it gets there: {least}");
    assert_eq!(left.last(), Some(&0.25));
}

#[test]
fn a_source_at_rest_is_passed_on_to_the_last_bit() {
    let mut rig = rig(&site(), &[]);
    let tiny = 1.0e-12_f64;
    let sound = |input: &str, _: u64| match input {
        "Voice" => 0.25,
        "Radio" => tiny,
        _ => 0.0,
    };
    rig.run(70_000, &sound);
    rig.control.choose("voice", "radio").unwrap();
    rig.run(80_000, &sound);
    assert_eq!(rig.stream(79_000)[0], f64::from(tiny as f32));
}

#[test]
fn nothing_clicks() {
    // A change that jumps would bend the sound far more than a sine bends.
    let sound = sine(110.0);
    let mut rig = rig(&site(), &[]);
    rig.run(120_000, &sound);
    rig.control.listen(Listen::Strip("voice".into())).unwrap();
    let from = rig.heard.len();
    type Change = fn(&mut sx_engine::Control) -> Result<(), ChangeError>;
    let changes: [Change; 14] = [
        |c| c.lead("speech", 12.0),
        |c| c.set_strip_fader("voice", -20.0),
        |c| c.set_strip_fader("voice", 6.0),
        |c| c.set_pan("band", -1.0),
        |c| c.set_pan("band", 0.5),
        |c| c.mute_strip("hall", true),
        |c| c.mute_strip("hall", false),
        |c| c.choose("voice", "radio"),
        |c| c.set_trim("band", "band", 6.0),
        |c| c.set_late("voice", "radio", 171.0),
        |c| c.lead("speech", -12.0),
        |c| c.mute_submaster("music", true),
        |c| c.set_submaster_fader("speech", -90.0),
        |c| c.mute_submaster("music", false),
    ];
    for change in changes {
        change(&mut rig.control).unwrap();
        let end = rig.at + 6_000;
        rig.run(end, &sound);
    }
    for side in 0..2 {
        let heard: Vec<f64> = rig.heard[from - 2..].iter().map(|h| h.1[side]).collect();
        for (at, three) in heard.windows(3).enumerate() {
            let bend = (three[2] - 2.0 * three[1] + three[0]).abs();
            assert!(bend < 1e-3, "side {side}, {at} frames in: {bend}");
        }
    }
}

#[test]
fn the_stream_comes_in_softly_and_stays_under_the_ceiling() {
    let mut rig = rig(&site(), &[]);
    rig.run(120_000, &|_, _| 0.9);
    let ceiling = 10_f64.powf(-0.1 / 20.0);
    let left: Vec<f64> = rig.heard.iter().map(|h| h.1[0]).collect();
    let highest = left.iter().copied().fold(0.0, f64::max);
    assert!((highest - ceiling).abs() < 1e-8, "{highest}");
    let steepest = left.windows(2).map(|w| w[1] - w[0]).fold(0.0, f64::max);
    assert!(steepest < 0.001, "{steepest}");
    let peaks = rig.control.take_peaks();
    assert!(
        (peaks.limiter - ceiling / 2.7).abs() < 1e-6,
        "{}",
        peaks.limiter
    );
}

#[test]
fn the_headphones_get_what_they_ask_for() {
    let sound = |input: &str, _: u64| match input {
        "Voice" => 0.25,
        "Band L" => 0.125,
        _ => 0.0,
    };
    let mut rig = rig(&site(), &[]);
    rig.control.mute_strip("band", true).unwrap();
    rig.control.set_submaster_fader("speech", -6.0).unwrap();
    rig.run(60_000, &sound);
    let quiet = 0.25 * 10_f64.powf(-0.3);
    assert!(near(rig.phones(), [quiet; 2]));
    // There and back within the way down: nothing is lost on the way.
    rig.control.listen(Listen::Strip("band".into())).unwrap();
    rig.block(128, &sound);
    rig.control.listen(Listen::Stream).unwrap();
    let end = rig.at + 2_304;
    rig.run(end, &sound);
    assert!(near(rig.phones(), [quiet; 2]));
    for (listen, wanted) in [
        (Listen::Strip("band".into()), [0.125, 0.0]),
        (Listen::Submaster("speech".into()), [0.25; 2]),
        (Listen::Submaster("music".into()), [0.0; 2]),
        (Listen::Stream, [quiet; 2]),
    ] {
        rig.control.listen(listen.clone()).unwrap();
        let from = rig.heard.len();
        let end = rig.at + 2_304;
        rig.run(end, &sound);
        // Down and up again in 10 ms each, without a jump.
        let left: Vec<f64> = rig.heard[from - 1..].iter().map(|h| h.1[2]).collect();
        let step = left
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f64::max);
        assert!(step < 0.25 / 900.0, "{listen:?}: {step}");
        assert!(near(rig.phones(), wanted), "{listen:?}: {:?}", rig.phones());
    }
}

#[test]
fn whoever_listens_on_another_thread_gets_the_same_as_the_headphones() {
    // The sound grows, so every frame is another one.
    let sound = |input: &str, at: u64| match input {
        "Band L" => at as f64 / 1e6,
        _ => 0.0,
    };
    let mut rig = rig(&site(), &[]);
    let mut ears = rig.control.take_ears().unwrap();
    assert!(rig.control.take_ears().is_none(), "there is one pair");
    assert_eq!(ears.rate(), 96_000);
    rig.control.listen(Listen::Strip("band".into())).unwrap();
    rig.run(60_000, &sound);
    let mut nothing = 0;
    ears.take(|piece| nothing += piece.len());
    assert_eq!(nothing, 0, "nobody wanted it");

    ears.open();
    // More than the ring holds in all, so it goes over its end.
    for _ in 0..5 {
        let from = rig.heard.len();
        let end = rig.at + 9_600;
        rig.run(end, &sound);
        let mut taken = Vec::new();
        ears.take(|piece| taken.extend_from_slice(piece));
        let phones = rig.heard[from..].iter();
        let phones: Vec<_> = phones
            .flat_map(|h| [h.1[2] as f32, h.1[3] as f32])
            .collect();
        assert!(taken.iter().any(|x| *x > 0.01), "a sound is there");
        assert_eq!(taken, phones);
    }
    assert_eq!(ears.lost(), 0);

    // Nobody takes it for longer than the ring holds: the headphones go on.
    let (from, end) = (rig.at, rig.at + 40_000);
    rig.run(end, &sound);
    assert!(rig.phones()[0] > 0.1);
    let mut kept = 0;
    ears.take(|piece| kept += piece.len() as u64 / 2);
    assert!((19_000..=19_200).contains(&kept), "{kept}");
    assert_eq!(ears.lost(), rig.at - from - kept);

    // Closed, no more comes; what is still there when it opens again is not
    // heard.
    let mut frames = 0;
    rig.block(128, &sound);
    ears.close();
    rig.block(128, &sound);
    ears.take(|piece| frames += piece.len() / 2);
    assert_eq!(frames, 128);
    ears.open();
    rig.block(128, &sound);
    ears.open();
    rig.block(64, &sound);
    frames = 0;
    ears.take(|piece| frames += piece.len() / 2);
    assert_eq!(frames, 64);
}

/// Everything the pair gives until now: the number of each comparison and its
/// frames.
fn compared(pair: &mut Pair) -> Vec<(u32, Vec<[f32; 2]>)> {
    let mut told: Vec<(u32, Vec<_>)> = Vec::new();
    pair.take(|heard| match heard {
        Heard::Begins(number) => told.push((number, Vec::new())),
        Heard::Frame(frame) => match told.last_mut() {
            Some((_, frames)) => frames.push(frame),
            None => told.push((0, vec![frame])),
        },
    });
    told
}

#[test]
fn two_sources_are_handed_over_as_they_come_in() {
    let mut rig = rig(&site(), &[]);
    let mut pair = rig.control.take_pair().unwrap();
    assert!(rig.control.take_pair().is_none(), "there is one");
    assert_eq!(pair.rate(), RATE);
    let of = |strip: &str, source: &str| SourceId {
        strip: strip.into(),
        source: source.into(),
    };
    let (voice, radio, band) = (
        of("voice", "cable"),
        of("voice", "radio"),
        of("band", "band"),
    );
    // Neither the trim nor the mute nor the delay is in it, and the two sides
    // of a source are one.
    rig.control.set_trim("voice", "radio", 6.0).unwrap();
    rig.control.mute_strip("band", true).unwrap();
    let step = |at: u64| (at % 1_000) as f64 / 4_096.0;
    let sound = |input: &str, at: u64| match input {
        "Radio" => step(at),
        "Band L" => 0.5,
        "Band R" => 0.25,
        "Voice" => 0.125,
        _ => 0.0,
    };
    rig.run(10_000, &sound);
    assert!(compared(&mut pair).is_empty(), "nobody compares");

    let number = rig.control.compare(Some([&radio, &band])).unwrap();
    let from = rig.at;
    // More than the ring holds in all, so it goes over its end.
    let mut frames = Vec::new();
    for round in 0..5 {
        rig.run(rig.at + 48_000, &sound);
        for (nth, (told, more)) in compared(&mut pair).into_iter().enumerate() {
            assert_eq!((told, nth), (if round == 0 { number } else { 0 }, 0));
            frames.extend(more);
        }
    }
    let wanted: Vec<_> = (from..rig.at).map(|at| [step(at) as f32, 0.375]).collect();
    assert!(frames == wanted, "{} and {}", frames.len(), wanted.len());

    // The next one has a number of its own, whatever was still on the way.
    rig.run(rig.at + 1_000, &sound);
    let next = rig.control.compare(Some([&radio, &voice])).unwrap();
    assert_ne!(next, number);
    rig.run(rig.at + 128, &sound);
    let both = compared(&mut pair);
    let ends = both
        .iter()
        .map(|(number, it)| (*number, it.last().unwrap()[1]));
    assert_eq!(ends.collect::<Vec<_>>(), [(0, 0.375), (next, 0.125)]);

    // Nobody takes it for longer than it holds: the same is missing in both, and
    // the stream goes on.
    rig.run(rig.at + 2 * u64::from(RATE) + 9_600, &sound);
    let held = compared(&mut pair);
    assert_eq!(held.len(), 1);
    let (last, _) = *rig.sounds().last().unwrap();
    assert!(last + 1_000 > rig.at, "the stream goes on");
    // So it is when the time jumps.
    for jump in [0, 10 * u64::from(RATE)] {
        rig.at += jump;
        let from = rig.at;
        rig.run(from + 128, &sound);
        let after = (from..rig.at).map(|at| [step(at) as f32, 0.125]).collect();
        assert_eq!(compared(&mut pair), [(0, after)]);
    }
    // One that begins while there is no room is told of once there is.
    rig.run(rig.at + 2 * u64::from(RATE) + 9_600, &sound);
    let last = rig.control.compare(Some([&voice, &radio])).unwrap();
    rig.run(rig.at + 128, &sound);
    assert_eq!(compared(&mut pair).len(), 1);
    let from = rig.at;
    rig.run(from + 128, &sound);
    let after = (from..rig.at).map(|at| [0.125, step(at) as f32]).collect();
    assert_eq!(compared(&mut pair), [(last, after)]);

    rig.control.compare(None).unwrap();
    rig.run(rig.at + 128, &sound);
    assert!(compared(&mut pair).is_empty());
    let unknown = rig.control.compare(Some([&radio, &of("voice", "nothing")]));
    assert!(matches!(unknown, Err(ChangeError::Unknown { .. })));
}

#[test]
fn what_the_network_adds_to_one_of_two_sources_is_known() {
    let mut rig = rig(&site(), &[]);
    let of = |strip: &str, source: &str| SourceId {
        strip: strip.into(),
        source: source.into(),
    };
    let (voice, radio) = (of("voice", "cable"), of("voice", "radio"));
    let longer = |rig: &Rig| rig.control.longer_ms([&voice, &radio]).unwrap();
    assert_eq!(longer(&rig), 0.0);
    let place = |label: &str| INPUTS.iter().position(|it| *it == label).unwrap();
    let mut receive = vec![RECEIVE; INPUTS.len()];
    receive[place("Voice")] = 96;
    receive[place("Radio")] = 288;
    rig.control.set_network(&receive, SEND);
    assert_eq!(longer(&rig), 2.0);
}

#[test]
fn every_place_of_a_path_can_be_heard_and_tells_its_level() {
    let mut site = site();
    let double = || insert("double");
    // The radio is not the chosen one.
    site.strips[0].sources[1].inserts = vec![double()];
    site.strips[0].sources[1].inserts.extend(inserts(WALL));
    site.strips[0].inserts = vec![double(), double()];
    site.submasters[1].inserts = vec![double()];
    let mut rig = rig(&site, &[]);
    rig.control.set_strip_fader("voice", -20.0).unwrap();
    let sound = |input: &str, _: u64| match input {
        "Voice" => 0.0625,
        "Radio" => 0.25,
        _ => 0.0,
    };
    rig.run(60_000, &sound);
    let radio = || Place::Source {
        strip: "voice".into(),
        source: "radio".into(),
    };
    let voice = || Place::Strip("voice".into());
    let speech = || Place::Submaster("speech".into());
    let wall = 10_f64.powf(-10.0 / 20.0);
    let room = Place::Submaster("room".into());
    for (at, behind, wanted) in [
        (radio(), 0, 0.25),
        (radio(), 1, 0.5),
        (radio(), 2, wall),
        (voice(), 0, 0.0625),
        (voice(), 1, 0.125),
        (voice(), 2, 0.25),
        (speech(), 0, 0.025),
        (speech(), 1, 0.05),
        (room, 0, 0.0),
    ] {
        let listen = Listen::Inside { at, behind };
        rig.control.listen(listen.clone()).unwrap();
        let from = rig.heard.len();
        let end = rig.at + 2_304;
        rig.run(end, &sound);
        let heard = rig.phones();
        assert!((heard[0] - wanted).abs() < 1e-5, "{listen:?}: {heard:?}");
        // Down and up again in 10 ms each, without a jump.
        let left = rig.heard[from - 1..].windows(2);
        let step = left.map(|w| (w[1].1[2] - w[0].1[2]).abs());
        assert!(step.fold(0.0, f64::max) < 0.5 / 900.0, "{listen:?}");
    }
    let nowhere = Listen::Inside {
        at: voice(),
        behind: 3,
    };
    let error = rig.control.listen(nowhere).unwrap_err().to_string();
    assert!(error.contains("behind 3 inserts of the strip \"voice\""));

    // Before all of them and behind them, and at the level they are told.
    let hears = |rig: &mut Rig, to: Listen, db: Option<f64>, wanted: f64| {
        rig.control.listen(to.clone()).unwrap();
        if let Some(db) = db {
            rig.control.level_ears(db);
        }
        let end = rig.at + 2_304;
        rig.run(end, &sound);
        let heard = rig.phones();
        assert!((heard[0] - wanted).abs() < 1e-5, "{to:?}: {heard:?}");
    };
    let alike = |behind| Listen::Alike {
        at: voice(),
        behind,
    };
    let half = 20.0 * 0.5_f64.log10();
    hears(&mut rig, alike(false), None, 0.0625);
    hears(&mut rig, alike(true), Some(half), 0.125);
    // It is held until another level is told, and nothing is made louder.
    hears(&mut rig, alike(true), None, 0.125);
    hears(&mut rig, alike(true), Some(half + 0.05), 0.125);
    hears(&mut rig, alike(true), Some(6.0), 0.25);
    hears(&mut rig, alike(true), Some(half), 0.125);
    // Everywhere else it is as loud as it is.
    let inside = Listen::Inside {
        at: voice(),
        behind: 2,
    };
    hears(&mut rig, inside, Some(half), 0.25);
    hears(&mut rig, alike(true), None, 0.25);
    let of_source = Listen::Alike {
        at: radio(),
        behind: false,
    };
    rig.control.listen(of_source).unwrap_err();
    // The devices of its source are a strip's first ones, whichever is chosen.
    rig.control.choose("voice", "radio").unwrap();
    hears(&mut rig, alike(false), None, 0.25);
    rig.control.choose("voice", "cable").unwrap();
    rig.control.listen(Listen::Stream).unwrap();
    let end = rig.at + 9_600;
    rig.run(end, &sound);

    let _ = rig.control.take_peaks();
    let end = rig.at + 9_600;
    rig.run(end, &sound);
    let told = rig.control.take_peaks().inserts;
    let order: Vec<_> = site.inserts().map(|(id, _)| (id.at, id.nth)).collect();
    let wanted = [
        (radio(), 0, 0.25, 0.5, 1.0),
        (radio(), 1, 0.5, wall, wall / 0.5),
        (voice(), 0, 0.0625, 0.125, 1.0),
        (voice(), 1, 0.125, 0.25, 1.0),
        (speech(), 0, 0.025, 0.05, 1.0),
    ];
    assert_eq!((told.len(), order.len()), (wanted.len(), wanted.len()));
    for ((told, order), (at, nth, before, behind, lowest)) in told.iter().zip(&order).zip(wanted) {
        assert_eq!(*order, (at, nth));
        let is = [told.before[0], told.behind[1], told.lowest];
        for (is, wanted) in is.into_iter().zip([before, behind, lowest]) {
            assert!((is - wanted).abs() < 1e-5, "{order:?}: {told:?}");
        }
    }
    let after = rig.control.take_peaks().inserts;
    assert_eq!((after[1].behind, after[1].lowest), ([0.0; 2], 1.0));
}

#[test]
fn levels_and_loudness_are_told() {
    let site = site();
    let mut state = open(&site);
    state.strips.get_mut("voice").unwrap().fader_db = -20.0;
    state.submasters.get_mut("music").unwrap().muted = true;
    let mut rig = try_rig(&site, &state, &[]).unwrap();
    let level = 10_f64.powf(-18.0 / 20.0);
    let sound = |input: &str, at: u64| match input {
        "Voice" => level * (std::f64::consts::TAU * at as f64 / 96.0).sin(),
        "Band L" => 0.5,
        _ => 0.0,
    };
    let mut loud = rig.loudness.update().unwrap();
    assert_eq!(loud.stream.integrated, None);
    for round in 0..50 {
        if round == 10 {
            // The start, half silent, does not count.
            rig.loudness.begin_again();
        }
        let end = rig.at + 9_600;
        rig.run(end, &sound);
        loud = rig.loudness.update().unwrap();
    }
    assert_eq!(rig.loudness.missed(), 0);
    // A sine of 1 kHz at -18 dBFS on both sides is -18 LUFS (EBU Tech 3341).
    let is = |found: Option<f64>, wanted: f64| {
        assert!(
            (found.unwrap() - wanted).abs() < 0.1,
            "{found:?} is not {wanted}"
        );
    };
    is(loud.strips[0].momentary, -18.0);
    is(loud.strips[0].short_term, -18.0);
    is(loud.strips[0].voice, -18.0);
    is(loud.strips[0].words, -18.0);
    is(loud.submasters[1].momentary, -38.0);
    is(loud.stream.now.momentary, -38.0);
    is(loud.stream.now.short_term, -38.0);
    is(loud.stream.integrated, -38.0);
    is(loud.stream.true_peak, -38.0);
    assert_eq!(loud.strips[2].momentary, None);
    assert_eq!((loud.strips.len(), loud.submasters.len()), (3, 3));
    // Anew for the whole programme; the last seconds go on.
    rig.loudness.begin_again();
    let after = rig.loudness.update().unwrap();
    assert_eq!(
        (after.stream.integrated, after.stream.true_peak),
        (None, None)
    );
    assert_eq!(after.stream.now, loud.stream.now);

    let peaks = rig.control.take_peaks();
    let same = |a: f64, b: f64| assert!((a - b).abs() < 1e-6, "{a} is not {b}");
    same(peaks.sources[0][0][0], level);
    same(peaks.sources[0][1][0], 0.0);
    same(peaks.strips[0][1], level / 10.0);
    same(peaks.strips[1][0], 0.5);
    same(peaks.strips[1][1], 0.0);
    same(peaks.strips_before[0][1], level);
    same(peaks.strips_before[1][0], 0.5);
    same(peaks.submasters[1][0], level / 10.0);
    same(peaks.submasters[2][0], 0.0);
    // The muted one's sound is there all the same.
    same(peaks.submasters_before[1][0], level / 10.0);
    same(peaks.submasters_before[2][0], 0.5);
    same(peaks.submasters_before[2][1], 0.0);
    same(peaks.stream[0], level / 10.0);
    same(peaks.limiter, 1.0);
    assert_eq!(rig.control.take_peaks().stream, [0.0; 2]);
}

#[test]
fn a_pause_between_words_does_not_count_as_words() {
    let site = site();
    let mut rig = try_rig(&site, &open(&site), &[]).unwrap();
    let level = 10_f64.powf(-30.0 / 20.0);
    // A second of words, and one without.
    let sound = |input: &str, at: u64| match input {
        "Voice" if (at / 96_000).is_multiple_of(2) => {
            level * (std::f64::consts::TAU * at as f64 / 96.0).sin()
        }
        _ => 0.0,
    };
    let mut loud = rig.loudness.update().unwrap();
    for _ in 0..50 {
        let end = rig.at + 9_600;
        rig.run(end, &sound);
        loud = rig.loudness.update().unwrap();
    }
    for it in [loud.strips[0], loud.strip_inputs[0], loud.stream.now] {
        let (words, all) = (it.words.unwrap(), it.short_term.unwrap());
        assert!(words > all + 1.0, "{it:?}");
    }
}

#[test]
fn hold_makes_a_group_louder_before_its_devices() {
    let mut site = site();
    site.submasters[1].inserts = inserts(WALL);
    let mut state = open(&site);
    // The voice on the right, the band on the left.
    state.strips.get_mut("voice").unwrap().pan = 1.0;
    let mut rig = try_rig(&site, &state, &[]).unwrap();
    let sound = |input: &str, at: u64| {
        let sine = (std::f64::consts::TAU * at as f64 / 96.0).sin();
        match input {
            "Voice" => 0.1 * sine,
            "Band L" => 0.1 * sine,
            _ => 0.0,
        }
    };
    let run = |rig: &mut common::Rig, frames: u64| {
        let end = rig.at + frames;
        let mut input = None;
        rig.heard.clear();
        while rig.at < end {
            // The meter keeps no more than a little sound.
            rig.run(end.min(rig.at + 9_600), &sound);
            input = rig.loudness.update().unwrap().submaster_inputs[1].momentary;
        }
        let sides = [0, 1].map(|side| in_db(peak(rig, end - 2_000, side)));
        (sides.map(|db| (db * 10.0).round() / 10.0), input.unwrap())
    };
    let ([band, voice], before) = run(&mut rig, 200_000);
    rig.control.lead("speech", 6.0).unwrap();
    assert_eq!(rig.control.leads_db(), [0.0, 6.0, 0.0]);
    // It takes a second, so that no step is heard.
    let ([_, half], _) = run(&mut rig, 48_000 + 1_440);
    assert!((half - voice - 3.5).abs() < 0.2, "{voice} {half}");
    assert_eq!(run(&mut rig, 120_000).0, [band, voice + 6.0]);
    // More than the device behind it lets through, which gets all of it.
    rig.control.lead("speech", 12.0).unwrap();
    let (sides, input) = run(&mut rig, 240_000);
    assert_eq!(sides, [band, -10.0]);
    assert!((input - before - 12.0).abs() < 0.1, "{before} {input}");
    rig.control.lead("speech", 0.0).unwrap();
    assert_eq!(run(&mut rig, 240_000).0, [band, voice]);
}

#[test]
fn whether_a_group_is_held_is_kept_and_moves_nothing() {
    let mut rig = rig(&site(), &[]);
    rig.run(200_000, &|_, _| 0.125);
    let before = rig.stream(199_000);
    rig.control.set_hold("speech", false).unwrap();
    let state = rig.control.state();
    let by_hand = ["room", "speech", "music"].map(|id| state.submasters[id].by_hand);
    assert_eq!(by_hand, [false, true, false]);
    rig.run(210_000, &|_, _| 0.125);
    assert_eq!(rig.stream(209_000), before);
    rig.control.set_hold("speech", true).unwrap();
    assert!(!rig.control.state().submasters["speech"].by_hand);
}

#[test]
fn how_loud_a_sound_comes_to_its_inserts_is_told_too() {
    let mut site = site();
    let double = || insert("double");
    site.strips[0].sources[0].inserts = vec![double()];
    site.strips[0].sources[0].trim_db = 2.0;
    site.strips[0].inserts = vec![double()];
    site.submasters[1].inserts = vec![double()];
    let mut rig = rig(&site, &[]);
    rig.control.set_strip_fader("voice", -20.0).unwrap();
    let sine = |db: f64, at: u64| {
        10_f64.powf(db / 20.0) * (std::f64::consts::TAU * at as f64 / 96.0).sin()
    };
    let sound = |input: &str, at: u64| match input {
        "Voice" => sine(-22.0, at),
        "Radio" => sine(-31.0, at),
        _ => 0.0,
    };
    let told = |rig: &mut common::Rig| {
        let mut loud = rig.loudness.update().unwrap();
        for _ in 0..40 {
            let end = rig.at + 9_600;
            rig.run(end, &sound);
            loud = rig.loudness.update().unwrap();
        }
        let loud = [
            loud.strip_inputs[0],
            loud.strips[0],
            loud.submaster_inputs[1],
            loud.submasters[1],
        ];
        loud.map(|loud| loud.short_term.map(f64::round))
    };
    // Behind the trim and before the first of the inserts, of the strip and of
    // the submaster; behind the last of them.
    assert_eq!(told(&mut rig), [-20.0, -8.0, -28.0, -22.0].map(Some));
    // By frequency too, of the submaster that has inserts.
    let spectra: Vec<_> = rig.loudness.spectra().collect();
    let [(1, [before, behind])] = spectra[..] else {
        panic!("those of {} submasters", spectra.len());
    };
    let kilohertz = sx_proto::BAND_1_KHZ as usize;
    let added = behind[kilohertz] - before[kilohertz];
    assert!((added - 6.02).abs() < 0.1, "{added}");
    // A muted strip tells it too, and always of the source that is heard.
    rig.control.mute_strip("voice", true).unwrap();
    rig.control.choose("voice", "radio").unwrap();
    assert_eq!(told(&mut rig), [Some(-31.0), Some(-25.0), None, None]);
}

#[test]
fn what_the_inserts_are_tuned_for_is_kept_and_moves_nothing() {
    let mut rig = rig(&site(), &[]);
    rig.run(200_000, &|_, _| 0.125);
    let before = rig.stream(199_000);
    assert!(before[0] > 0.1, "{before:?}");
    let (voice, room) = (
        Fader::Strip("voice".into()),
        Fader::Submaster("room".into()),
    );
    rig.control.set_point(&voice, Some(-23.5)).unwrap();
    rig.control.set_point(&room, Some(-40.0)).unwrap();
    for (of, lufs, said) in [
        (&voice, Some(0.1), "at the inserts of 0.1"),
        (&room, Some(-40.1), "the submaster \"room\""),
        (&voice, Some(f64::NAN), "the strip \"voice\""),
        (&Fader::Strip("room".into()), None, "there is no strip"),
        (
            &Fader::Submaster("voice".into()),
            Some(-20.0),
            "there is no submaster",
        ),
    ] {
        let error = rig.control.set_point(of, lufs).unwrap_err().to_string();
        assert!(error.contains(said), "{error:?} does not say {said:?}");
    }
    let state = rig.control.state();
    assert_eq!(state.strips["voice"].point_lufs, Some(-23.5));
    assert_eq!(state.submasters["room"].point_lufs, Some(-40.0));
    assert_eq!(state.strips["band"].point_lufs, None);
    rig.run(210_000, &|_, _| 0.125);
    assert_eq!(rig.stream(209_000), before);
    rig.control.set_point(&voice, None).unwrap();
    assert_eq!(rig.control.state().strips["voice"].point_lufs, None);
}

/// Tells AUTO for `seconds` that the voice comes with `voice` LUFS before its
/// gains, and nothing of the others.
fn tell_auto(control: &mut sx_engine::Control, voice: f64, trim: f64, seconds: u32) {
    let strips = control.site().strips.clone();
    for _ in 0..seconds * 10 {
        let added = control.auto_db();
        let inputs = strips.iter().zip(&added).map(|(strip, added)| Loud {
            voice: (strip.id == "voice").then_some(voice + trim + added),
            ..Loud::default()
        });
        control.hold_inputs(&inputs.collect::<Vec<_>>(), 0.1);
    }
}

fn close(is: &[f64], wanted: [f64; 3]) {
    let near = |(a, b): (&f64, &f64)| (a - b).abs() < 1e-6;
    assert!(is.iter().zip(&wanted).all(near), "{is:?}, not {wanted:?}");
}

#[test]
fn auto_holds_a_voice_on_its_point_and_leaves_the_trim_alone() {
    let mut rig = rig(&site(), &[]);
    let point = Fader::Strip("voice".into());
    let trim = |rig: &common::Rig| rig.control.state().strips["voice"].sources.clone();
    // Without a point nobody knows where to go.
    rig.control.set_auto("voice", true).unwrap();
    tell_auto(&mut rig.control, -26.0, 0.0, 60);
    close(&rig.control.auto_db(), [0.0; 3]);
    rig.control.set_point(&point, Some(-23.0)).unwrap();
    rig.run(100_000, &voice);
    let before = rig.stream(99_000);
    for (muted, silenced, wanted) in [(true, false, 0.0), (false, true, 0.0), (false, false, 3.0)] {
        rig.control.mute_strip("voice", muted).unwrap();
        rig.control.silence("voice", silenced).unwrap();
        tell_auto(&mut rig.control, -26.0, 0.0, 60);
        close(&rig.control.auto_db(), [wanted, 0.0, 0.0]);
    }
    assert!(trim(&rig).is_empty(), "nobody set it: {:?}", trim(&rig));
    rig.run(200_000, &voice);
    let gain = 10_f64.powf(3.0 / 20.0);
    assert!(near(rig.stream(199_000), before.map(|side| side * gain)));

    // It rests while nobody hears the group either, and with a closed fader.
    let submaster = rig.control.site().strips[0].submaster.clone();
    rig.control.mute_submaster(&submaster, true).unwrap();
    tell_auto(&mut rig.control, -20.0, 0.0, 60);
    rig.control.mute_submaster(&submaster, false).unwrap();
    rig.control.set_strip_fader("voice", -90.0).unwrap();
    tell_auto(&mut rig.control, -20.0, 0.0, 60);
    rig.control.set_strip_fader("voice", 0.0).unwrap();
    close(&rig.control.auto_db(), [3.0, 0.0, 0.0]);

    // Off, the trim alone counts, and on again what it added is back.
    rig.control.set_auto("voice", false).unwrap();
    close(&rig.control.auto_db(), [0.0; 3]);
    rig.run(300_000, &voice);
    assert!(near(rig.stream(299_000), before));
    rig.control.set_auto("voice", true).unwrap();
    close(&rig.control.auto_db(), [3.0, 0.0, 0.0]);
    // Unless it became a part of the trim before.
    rig.control.keep_auto("voice").unwrap();
    rig.control.set_auto("voice", false).unwrap();
    close(&rig.control.auto_db(), [0.0; 3]);
    assert_eq!(trim(&rig)["cable"].trim_db, Some(3.0));
    rig.run(400_000, &voice);
    assert!(near(rig.stream(399_000), before.map(|side| side * gain)));
    // What it does not hold it does not touch.
    rig.control.keep_auto("voice").unwrap();
    assert_eq!(trim(&rig)["cable"].trim_db, Some(3.0));
    for refused in [
        rig.control.set_auto("room", true),
        rig.control.keep_auto("room"),
    ] {
        let error = refused.unwrap_err().to_string();
        assert!(error.contains("there is no strip"), "{error}");
    }
}

#[test]
fn nobody_takes_back_the_strength_that_the_hall_sets() {
    let led = common::SITE.replacen(
        "name = \"Voice\"",
        "name = \"Voice\"\nled_by_hall = true",
        1,
    );
    let led: sx_engine::Site = toml::from_str(&led).unwrap();
    let mut rig = rig(&led, &[]);
    let point = Fader::Strip("voice".into());
    rig.control.set_point(&point, Some(-23.0)).unwrap();
    let error = rig.control.set_auto("voice", true).unwrap_err().to_string();
    assert!(error.contains("whoever mixes in the hall"), "{error}");
    tell_auto(&mut rig.control, -29.0, 0.0, 60);
    close(&rig.control.auto_db(), [0.0; 3]);
    // Off it can be made, and the others can have it.
    rig.control.set_auto("voice", false).unwrap();
    rig.control.set_auto("band", true).unwrap();

    // Neither does what was saved before the site file said so.
    let mut saved = rig.control.state().clone();
    saved.strips.get_mut("voice").unwrap().auto = true;
    let on = |site: &sx_engine::Site| {
        let state = sx_engine::state_for(site, &saved);
        ["voice", "band"].map(|id| state.strips[id].auto)
    };
    assert_eq!((on(&led), on(&site())), ([false, true], [true, true]));
}

#[test]
fn a_strip_is_silent_until_it_is_known_that_it_need_not_be() {
    let guarded = common::SITE.replacen(
        "name = \"Voice\"",
        "name = \"Voice\"\nsilent_while = { at = \"cam:1\", service = \"talk\", says = \"they talk\" }",
        1,
    );
    let mut rig = rig(&toml::from_str(&guarded).unwrap(), &[]);
    let hall = |input: &str, _: u64| if input == "Hall L" { 0.1 } else { 0.0 };
    // Nobody has said anything yet. It is open all the same, and heard in the
    // headphones.
    rig.control.listen(Listen::Strip("voice".into())).unwrap();
    rig.run(99_968, &voice);
    assert_eq!(rig.stream(99_967), [0.0; 2]);
    assert!(rig.phones()[0].abs() > 0.01, "{:?}", rig.phones());
    assert!(!rig.control.state().strips["voice"].muted);

    rig.control.silence("voice", false).unwrap();
    rig.run(199_968, &voice);
    let open = rig.stream(199_967);
    assert!(open[0] > 0.05, "{open:?}");
    // The mute counts then.
    rig.control.mute_strip("voice", true).unwrap();
    rig.run(299_968, &voice);
    assert_eq!(rig.stream(299_967), [0.0; 2]);
    rig.control.mute_strip("voice", false).unwrap();
    rig.run(399_968, &voice);
    assert!(near(rig.stream(399_967), open), "{open:?}");

    // Silent again, and only this one.
    rig.control.silence("voice", true).unwrap();
    rig.run(499_968, &voice);
    assert_eq!(rig.stream(499_967), [0.0; 2]);
    rig.run(599_968, &hall);
    assert!(rig.stream(599_967)[0].abs() > 0.01);
    let error = rig.control.silence("nobody", true).unwrap_err();
    assert!(error.to_string().contains("there is no strip"), "{error}");
}

#[test]
fn a_microphone_that_speaks_alone_is_brought_back_from_far_away() {
    let mut rig = rig(&site(), &[]);
    let point = Fader::Strip("voice".into());
    rig.control.set_point(&point, Some(-23.0)).unwrap();
    rig.control.set_auto("voice", true).unwrap();
    let of = |source: &str| SourceId {
        strip: "voice".into(),
        source: source.into(),
    };
    // Another source than the one that is heard, and one that is nowhere.
    let others = [of("radio"), of("wire")];
    assert_eq!(rig.control.set_alone(&others), [&others[1]]);
    assert_eq!(rig.control.alone(), [false; 3]);
    tell_auto(&mut rig.control, -38.0, 0.0, 4);
    close(&rig.control.auto_db(), [0.0; 3]);

    let voice = [of("cable")];
    for _ in 0..60 {
        assert_eq!(rig.control.set_alone(&voice), Vec::<&SourceId>::new());
        assert_eq!(rig.control.alone(), [true, false, false]);
        tell_auto(&mut rig.control, -38.0, 0.0, 1);
    }
    close(&rig.control.auto_db(), [15.0, 0.0, 0.0]);
    // Nobody says it any more, or that it is over: it stays where it is.
    tell_auto(&mut rig.control, -38.0, 0.0, 3);
    assert_eq!(rig.control.alone(), [true, false, false]);
    tell_auto(&mut rig.control, -38.0, 0.0, 3);
    assert_eq!(rig.control.alone(), [false; 3]);
    rig.control.set_alone(&voice);
    rig.control.set_alone(&[]);
    assert_eq!(rig.control.alone(), [false; 3]);
    tell_auto(&mut rig.control, -38.0, 0.0, 60);
    close(&rig.control.auto_db(), [15.0, 0.0, 0.0]);
}

#[test]
fn a_sound_that_was_cut_off_is_told_once() {
    let mut rig = rig(&site(), &[]);
    // A trim does not hide it, and does not make it.
    rig.control.set_trim("voice", "cable", -20.0).unwrap();
    rig.control.set_trim("voice", "radio", 20.0).unwrap();
    let cut = |rig: &common::Rig| rig.control.take_peaks().cut;
    // Two samples may just fit, and one in each channel are not three.
    let fits = |input: &str, at: u64| match input {
        "Voice" if at % 64 < 2 => -1.0,
        "Band L" if at.is_multiple_of(3) => 1.0,
        "Band R" if !at.is_multiple_of(3) => 1.0,
        "Hall L" => 0.9998,
        _ => 0.5,
    };
    rig.run(20_000, &fits);
    assert_eq!(cut(&rig), [vec![false, false], vec![false], vec![false]]);
    let over = |input: &str, at: u64| match input {
        "Voice" if at % 64 < 3 => -1.0,
        "Hall R" => 0.9999,
        _ => 0.5,
    };
    rig.run(40_000, &over);
    assert_eq!(cut(&rig), [vec![true, false], vec![false], vec![true]]);
    rig.run(41_000, &fits);
    let _ = cut(&rig);
    rig.run(60_000, &fits);
    assert_eq!(cut(&rig), [vec![false, false], vec![false], vec![false]]);
}

#[test]
fn auto_is_at_once_where_it_belongs_when_a_whole_tuning_changes() {
    let mut rig = rig(&site(), &[]);
    let point = Fader::Strip("voice".into());
    rig.control.set_point(&point, Some(-23.0)).unwrap();
    // It listens also while it is off.
    tell_auto(&mut rig.control, -25.0, 0.0, 10);
    rig.control.set_auto("voice", true).unwrap();
    tell_auto(&mut rig.control, -25.0, 0.0, 4);
    let slow = rig.control.auto_db()[0];
    assert!((0.9..1.1).contains(&slow), "{slow} dB in four seconds");
    let now = rig.control.auto();
    rig.control.set_trim("voice", "cable", 5.0).unwrap();
    rig.control.settle_auto();
    close(&rig.control.auto_db(), [-3.0, 0.0, 0.0]);
    rig.control.set_trim("voice", "cable", 0.0).unwrap();
    rig.control.put_auto(now);
    close(&rig.control.auto_db(), [slow, 0.0, 0.0]);
    rig.run(100_000, &voice);
    let before = rig.stream(99_000);
    rig.control.set_auto("voice", false).unwrap();
    rig.control.settle_auto();
    rig.run(200_000, &voice);
    let gain = 10_f64.powf(slow / 20.0);
    let without = rig.stream(199_000).map(|side| side * gain);
    assert!(near(before, without), "{before:?}, not {without:?}");

    // Another source is another sound.
    rig.control.set_auto("voice", true).unwrap();
    rig.control.choose("voice", "radio").unwrap();
    close(&rig.control.auto_db(), [0.0; 3]);
    rig.control.choose("voice", "cable").unwrap();
    rig.control.set_trim("voice", "cable", 9.0).unwrap();
    rig.control.settle_auto();
    close(&rig.control.auto_db(), [slow, 0.0, 0.0]);
}

/// Makes the sound a quarter as loud.
const QUARTER: f64 = -12.041_199_826_559_248;

#[test]
fn a_whole_tuning_is_in_the_stream_from_one_moment_on() {
    let mut site = site();
    site.faders_ahead_ms = 100.0;
    site.strips[0].sources[0].inserts = vec![insert("a"), insert("turns"), insert("b")];
    site.strips[0].inserts = vec![insert("c"), insert("turns"), insert("d")];
    site.submasters[1].inserts = vec![insert("e"), insert("turns")];
    site.submasters[1].inserts.extend(inserts(LOUDER));
    site.submasters[1].inserts.push(insert("f"));
    let late = [
        ("a", 7),
        ("b", 4_096),
        ("c", 6_144),
        ("d", 700),
        ("e", 50),
        ("f", 301),
    ];
    let mut rig = rig(&site, &late);
    let margin = Duration::from_millis(10);
    assert_eq!(rig.control.begin_turn(margin), (0, Duration::ZERO));
    assert_eq!(rig.control.turn(), 0, "there is no sound");
    rig.run(100_000, &voice);
    let trim = |rig: &mut common::Rig, db| rig.control.set_trim("voice", "cable", db).unwrap();
    let device = InsertId {
        at: Place::Submaster("speech".into()),
        nth: 2,
    };
    let louder = |rig: &mut common::Rig, db| {
        let from = site.submasters[1].inserts[2].device().unwrap();
        let DeviceSettings::Compressor(settings) = from.clone() else {
            panic!("it is a compressor");
        };
        let set = DeviceSettings::Compressor(CompressorSettings {
            gain_db: db,
            ..settings
        });
        rig.control.set_device(&device, set, true).unwrap();
    };
    // From the trim to the stream, with what is held behind the strip's fader.
    let held = 9_600 - SEND as u64 - 144 - (50 + 301);
    let way = 7 + 4_096 + 6_144 + 700 + held + 50 + 301;
    let mut level = 0.1;
    // Eight times by those that double, a quarter by the trim, and the device.
    for (is_double, db, by) in [(true, 6.0, 0.0), (false, -6.0, 3.0), (true, 1.0, -3.0)] {
        let (at, left) = rig.control.begin_turn(margin);
        assert_eq!((at, rig.control.turn()), (rig.at + way + 960, at));
        assert_eq!(left.as_micros() / 100, u128::from((way + 960) * 10 / 96));
        rig.turn.set(is_double, at);
        louder(&mut rig, db);
        // Set in between, a part of it all the same.
        trim(&mut rig, 5.0);
        rig.run(rig.at + 500, &voice);
        trim(&mut rig, by + QUARTER);
        // The last ramps of the engine are not over yet.
        rig.run(at + 1_000, &voice);
        assert_eq!(rig.control.turn(), at);
        rig.run(at + 5_000, &voice);
        let was = level;
        let of = |db: f64| 10_f64.powf(db / 20.0);
        level = 0.1 * if is_double { 8.0 } else { 1.0 } * of(db + by) / 4.0;
        for (time, heard) in rig.heard.iter().filter(|(time, _)| *time + 20_000 > at) {
            let heard = heard[0];
            if *time < at {
                assert!(
                    (heard - was).abs() < 1e-7,
                    "{heard}, not {was}, {time} for {at}"
                );
            } else if *time > at + 128 + 2_000 {
                assert!(
                    (heard - level).abs() < 1e-6,
                    "{heard}, not {level}, {time} for {at}"
                );
            }
        }
        assert_eq!(rig.control.turn(), 0);
    }
    // From then on everything counts at once.
    trim(&mut rig, 0.0);
    let from = rig.at;
    rig.run(from + 30_000, &voice);
    // The limiter looks ahead.
    assert_eq!(changes(&rig, from - 1), Some(from + way + 144));
}

#[test]
fn a_lateness_changes_with_the_tuning_and_for_good() {
    let mut site = site();
    site.strips[0].inserts = vec![insert("a")];
    let mut rig = rig(&site, &[("a", 4_096)]);
    // What is heard says when it came in.
    let sound = |input: &str, at: u64| match input {
        "Voice" => (at % 100_000) as f64 * 1e-6,
        _ => 0.0,
    };
    let behind = |rig: &common::Rig, at: u64| {
        let came = (rig.stream(at)[0] * 1e6).round() as u64;
        (at - came) % 100_000
    };
    let begin = 3_000_000;
    rig.at = begin;
    rig.run(begin + 99_968, &sound);
    let from = rig.at;
    let (at, _) = rig.control.begin_turn(Duration::from_millis(100));
    assert_eq!(at, from + 4_096 + 9_600);
    rig.control.put_late("voice", "cable", 10.0).unwrap();
    // The network takes longer from now on, for the tuning before as well.
    let receive = [RECEIVE + 100; INPUTS.len()];
    rig.control.set_network(&receive, SEND);
    rig.run(at + 20_000, &sound);
    let all = TOTAL - NETWORK as u64;
    assert_eq!(behind(&rig, from), all);
    assert_eq!(behind(&rig, from + 4_096 + 2_500), all - 100);
    assert_eq!(behind(&rig, at), all - 100);
    assert_eq!(behind(&rig, at + 2_500), all - 100 - 960);
    assert_eq!(rig.control.turn(), 0);
    // The clock is set back to long before that moment.
    rig.at = begin - 1_000_000;
    rig.run(begin - 800_000, &sound);
    assert_eq!(behind(&rig, begin - 800_100), all - 100 - 960);
}

#[test]
fn a_meter_that_is_behind_says_so_and_the_sound_goes_on() {
    let mut rig = rig(&site(), &[]);
    rig.run(96_000, &|_, _| 0.1);
    assert!(
        rig.loudness.missed() >= 48_000 - 256,
        "{}",
        rig.loudness.missed()
    );
    assert!(near(rig.stream(95_000), [0.3; 2]));
    rig.loudness.update().unwrap();
    let before = rig.loudness.missed();
    rig.block(128, &|_, _| 0.1);
    assert_eq!(rig.loudness.missed(), before);
}

#[test]
fn a_time_that_goes_back_is_counted() {
    let mut rig = rig(&site(), &[]);
    rig.run(1_280, &|_, _| 0.0);
    rig.at = 640;
    rig.run(1_280, &|_, _| 0.0);
    let health = rig.control.health();
    assert_eq!(
        (health.restarts, health.lost_frames, health.blocks),
        (1, 0, 15)
    );
}

#[test]
fn what_cannot_be_is_refused_and_changes_nothing() {
    let mut site = site();
    site.strips[0].inserts = vec![insert("a")];
    let absent = try_rig(&site, &State::default(), &[]).err().unwrap();
    assert_eq!(
        absent.to_string(),
        "an insert of the strip \"voice\" could not be made"
    );
    assert_eq!(
        std::error::Error::source(&absent).unwrap().to_string(),
        "a is not there"
    );

    let mut rig = common::rig(&common::site(), &[]);
    let before = rig.control.state().clone();
    let control = &mut rig.control;
    for (change, said) in [
        (control.set_strip_fader("x", 0.0), "there is no strip \"x\""),
        (
            control.set_strip_fader("voice", 6.5),
            "the strip \"voice\": a fader (dB) at 6.5",
        ),
        (control.set_pan("voice", 1.5), "a pan of 1.5"),
        (
            control.choose("voice", "band"),
            "there is no source \"band\"",
        ),
        (
            control.set_trim("voice", "cable", 41.0),
            "a trim (dB) of 41",
        ),
        (
            control.set_late("voice", "radio", 5000.5),
            "a lateness (ms) of 5000.5",
        ),
        (
            control.set_submaster_fader("voice", 0.0),
            "there is no submaster \"voice\"",
        ),
        (control.set_submaster_fader("room", f64::NAN), "at NaN"),
        (control.mute_submaster("x", true), "there is no submaster"),
        (control.set_hold("x", false), "there is no submaster \"x\""),
        (
            control.lead("voice", 1.0),
            "there is no submaster \"voice\"",
        ),
        (
            control.lead("room", 12.1),
            "the submaster \"room\": a lead (dB) of 12.1",
        ),
        (control.lead("room", -12.1), "a lead (dB) of -12.1"),
        (
            control.mute_strip("room", true),
            "there is no strip \"room\"",
        ),
        (
            control.listen(Listen::Strip("room".into())),
            "there is no strip",
        ),
        (
            control.listen(Listen::Submaster("voice".into())),
            "there is no submaster",
        ),
    ] {
        let error = change.unwrap_err().to_string();
        assert!(error.contains(said), "{error:?} does not say {said:?}");
    }
    assert_eq!(control.state(), &before);
    assert_eq!(control.leads_db(), [0.0; 3]);
}
