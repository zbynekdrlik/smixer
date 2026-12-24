//! What the stream gets, frame by frame.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::atomic::Ordering::Relaxed;

use common::{
    BELL, DUCKING, Dice, INPUTS, NETWORK, RATE, TOTAL, WALL, insert, inserts, open, rig, site,
    try_rig,
};
use sx_engine::{ChangeError, Listen, State, StripState};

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

#[test]
fn lost_blocks_and_the_size_of_the_blocks_move_nothing() {
    let sound = |input: &str, at: u64| {
        let place = INPUTS.iter().position(|i| *i == input).unwrap() as u64;
        (((at * 7919 + place * 104_729) % 2_003) as f64 / 2_003.0 - 0.5) * 0.2
    };
    let mut whole = rig(&site(), &[]);
    whole.run(200_000, &sound);
    let all: std::collections::BTreeMap<u64, [f64; 4]> = whole.heard.iter().copied().collect();

    let mut rig = rig(&site(), &[]);
    let mut dice = Dice(0x5eed);
    let mut lost: Vec<(u64, u64)> = Vec::new();
    while rig.at < 190_000 {
        if dice.below(40) == 0 && rig.at > 5_000 {
            let frames = 128 * (1 + dice.below(4));
            lost.push((rig.at, rig.at + frames));
            rig.at += frames;
        }
        rig.block(1 + dice.below(300) as usize, &sound);
    }
    assert!(lost.len() > 5);
    let missing: u64 = lost.iter().map(|(from, to)| to - from).sum();
    assert_eq!(rig.control.health().lost_frames, missing);
    let mut same = 0;
    for (at, heard) in &rig.heard {
        // The frames whose sources all came must be the same to the last bit;
        // the limiter's look-ahead carries its own 144 frames over a hole.
        let whole_path = INPUTS.iter().filter(|i| **i != "Radio").all(|input| {
            let time = (*at + NETWORK as u64).checked_sub(TOTAL);
            let time = time.and_then(|t| t.checked_add_signed(late(input)));
            time.is_some_and(|t| t > 0 && lost.iter().all(|(a, b)| t + 1 < *a || t > b + 1))
        });
        let limiter = lost.iter().all(|(_, end)| *at < *end || *at > end + 144);
        if whole_path && limiter {
            assert_eq!(heard, &all[at], "at {at}");
            same += 1;
        }
    }
    assert!(same > 100_000, "{same}");
}

#[test]
fn faders_pans_and_trims_do_what_they_say() {
    let mut site = site();
    site.strips[0].sources[0].trim_db = 6.0;
    let mut state = open(&site);
    state.strips.insert(
        "voice".into(),
        StripState {
            fader_db: -6.0,
            pan: 1.0,
            muted: false,
            source: "cable".into(),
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
    control.set_pan("voice", 0.0).unwrap();
    control.set_strip_fader("voice", 0.0).unwrap();
    control.set_submaster_fader("speech", 0.0).unwrap();
    control.mute_submaster("room", false).unwrap();
    control.set_strip_fader("hall", -400.0).unwrap();
    rig.run(160_000, &impulse(100_000));
    assert!(near(rig.stream(heard(100_000)), [0.125; 2]));
    assert_eq!(rig.control.state().strips["hall"].fader_db, -90.0);
    assert_eq!(rig.control.site().strips[0].sources[0].trim_db, 0.0);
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
    assert_eq!(rig.control.site().strips[0].sources[0].late_ms, -8.0);

    // More than there is: heard as early as possible, and said.
    rig.control.set_late("voice", "cable", 700.0).unwrap();
    rig.run(100_000, &|_, _| 0.0);
    let missing = rig.control.health().waits[0][0];
    assert_eq!(missing, 46_500 - 144 - 67_200);
}

#[test]
fn a_submaster_is_steered_by_the_other_before_its_fader() {
    let mut site = site();
    site.submasters[0].inserts = vec![insert("key")];
    site.submasters[1].inserts = vec![insert("double")];
    let mut state = open(&site);
    state.submasters.get_mut("speech").unwrap().fader_db = -90.0;
    state.submasters.get_mut("music").unwrap().muted = true;
    let mut rig = try_rig(&site, &state, &[]).unwrap();
    rig.run(80_000, &impulse(20_000));
    // The room's own sound is gone; it gives the doubled voice.
    let sounds = rig.sounds();
    assert_eq!(sounds.len(), 1, "{sounds:?}");
    assert!(near(sounds[0].1, [0.25; 2]), "{sounds:?}");
}

#[test]
fn our_own_inserts_work_in_their_places() {
    let mut site = site();
    site.submasters[0].inserts = inserts(DUCKING);
    site.strips[1].inserts = inserts(WALL);
    site.strips[2].sources[0].inserts = inserts(BELL);
    let mut state = open(&site);
    // The key is the voice's group before its fader.
    state.submasters.get_mut("speech").unwrap().muted = true;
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
    near(level(heard(120_000), 1), db(-10.0));
    // The delays of all three lines are taken off the waits.
    let waits = rig.control.health().waits;
    assert_eq!(waits[0][0] - waits[1][0], 9_440 + 960);
    assert_eq!(waits[2][0] - waits[0][0], 768 - 144);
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
fn nothing_clicks() {
    // A change that jumps would bend the sound far more than a sine bends.
    let sound = sine(110.0);
    let mut rig = rig(&site(), &[]);
    rig.run(120_000, &sound);
    rig.control.listen(Listen::Strip("voice".into())).unwrap();
    let from = rig.heard.len();
    type Change = fn(&mut sx_engine::Control) -> Result<(), ChangeError>;
    let changes: [Change; 12] = [
        |c| c.set_strip_fader("voice", -20.0),
        |c| c.set_strip_fader("voice", 6.0),
        |c| c.set_pan("band", -1.0),
        |c| c.set_pan("band", 0.5),
        |c| c.mute_strip("hall", true),
        |c| c.mute_strip("hall", false),
        |c| c.choose("voice", "radio"),
        |c| c.set_trim("band", "band", 6.0),
        |c| c.set_late("voice", "radio", 171.0),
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
    rig.run(100_000, &|_, _| 0.9);
    let ceiling = 10_f64.powf(-0.1 / 20.0);
    let highest = rig
        .heard
        .iter()
        .flat_map(|h| [h.1[0], h.1[1]])
        .fold(0.0, f64::max);
    assert!((highest - ceiling).abs() < 1e-9, "{highest}");
    let peaks = rig.control.take_peaks();
    assert!(
        (peaks.limiter - ceiling / 2.7).abs() < 1e-6,
        "{}",
        peaks.limiter
    );

    // A device that starts again begins with silence.
    dstack_audio_io::Process::discontinuity(&mut rig.engine);
    let at = rig.at;
    rig.block(128, &|_, _| 0.9);
    assert!(rig.stream(at)[0] < 0.001);
    assert!(rig.stream(at + 127)[0] < 0.03);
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
    let phones = |rig: &common::Rig| {
        let heard = rig.heard.last().unwrap().1;
        [heard[2], heard[3]]
    };
    let quiet = 0.25 * 10_f64.powf(-0.3);
    assert!(near(phones(&rig), [quiet; 2]));
    for (listen, wanted) in [
        (Listen::Strip("band".into()), [0.125, 0.0]),
        (Listen::Submaster("speech".into()), [0.25; 2]),
        (Listen::Submaster("music".into()), [0.0; 2]),
        (Listen::Stream, [quiet; 2]),
    ] {
        rig.control.listen(listen.clone()).unwrap();
        rig.block(128, &sound);
        assert!(near(phones(&rig), wanted), "{listen:?}: {:?}", phones(&rig));
    }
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
    is(loud.submasters[1].momentary, -38.0);
    is(loud.stream.now.momentary, -38.0);
    is(loud.stream.now.short_term, -38.0);
    is(loud.stream.integrated, -38.0);
    is(loud.stream.true_peak, -38.0);
    assert_eq!(loud.strips[2].momentary, None);
    assert_eq!((loud.strips.len(), loud.submasters.len()), (3, 3));
    rig.loudness.begin_again();
    assert_eq!(rig.loudness.update().unwrap().stream.integrated, None);

    let peaks = rig.control.take_peaks();
    let same = |a: f64, b: f64| assert!((a - b).abs() < 1e-6, "{a} is not {b}");
    same(peaks.sources[0][0][0], level);
    same(peaks.sources[0][1][0], 0.0);
    same(peaks.strips[0][1], level / 10.0);
    same(peaks.strips[1][0], 0.5);
    same(peaks.strips[1][1], 0.0);
    same(peaks.submasters[1][0], level / 10.0);
    same(peaks.submasters[2][0], 0.0);
    same(peaks.stream[0], level / 10.0);
    same(peaks.limiter, 1.0);
    assert_eq!(rig.control.take_peaks().stream, [0.0; 2]);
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
    let missing = |late: usize| try_rig(&site, &State::default(), &[("a", late)]).err();
    assert!(missing(30_132).is_none());
    assert_eq!(
        missing(30_132 + 96).unwrap().to_string(),
        "the source \"radio\" of the strip \"voice\" needs 1.0 ms more than the total delay of 500 ms has"
    );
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
    let before = (rig.control.site().clone(), rig.control.state().clone());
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
    assert_eq!((control.site().clone(), control.state().clone()), before);
}
