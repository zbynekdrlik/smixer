//! The sound thread neither takes memory nor gives any back.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::atomic::Ordering::Relaxed;

use assert_no_alloc::{AllocDisabler, assert_no_alloc, violation_count};
use common::{BELL, DUCKING, Dice, INPUTS, WALL, insert, inserts, planar, rig, site};
use dstack_audio_io::{Block, Process};
use sx_engine::{InsertId, Listen, Place};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

#[test]
fn a_block_takes_no_memory_whatever_happens() {
    let mut site = site();
    site.faders_ahead_ms = 30.0;
    site.strips[0].inserts = vec![insert("a"), insert("broken")];
    site.submasters[2].inserts = vec![insert("a")];
    site.submasters[0].inserts = vec![insert("key")];
    site.submasters[0].inserts.extend(inserts(DUCKING));
    site.strips[1].inserts = inserts(WALL);
    site.strips[2].sources[0].inserts = inserts(BELL);
    let mut rig = rig(&site, &[("a", 500)]);
    let wall = InsertId {
        at: Place::Strip("band".into()),
        nth: 0,
    };
    let bell = InsertId {
        at: Place::Source {
            strip: "hall".into(),
            source: "hall".into(),
        },
        nth: 0,
    };
    let [settings, bands] = [
        &site.strips[1].inserts[0],
        &site.strips[2].sources[0].inserts[0],
    ]
    .map(|insert| insert.device().unwrap());
    let (mut input, _) = planar(300);
    for channel in 0..INPUTS.len() {
        input.channel_mut(channel).fill(0.4);
    }
    let samples: Vec<f64> = (0..INPUTS.len())
        .flat_map(|c| input.channel(c).to_vec())
        .collect();
    let mut output = vec![0.0; 4 * 300];
    let mut dice = Dice(77);
    let mut at = 0;
    for round in 0..3_000_u64 {
        let control = &mut rig.control;
        match round % 60 {
            0 => control
                .set_strip_fader("voice", -(round as f64 / 100.0))
                .unwrap(),
            5 => control.choose("voice", "radio").unwrap(),
            10 => control.choose("voice", "cable").unwrap(),
            15 => control
                .set_late("band", "band", round as f64 / 100.0)
                .unwrap(),
            20 => control.listen(Listen::Submaster("room".into())).unwrap(),
            25 => control.listen(Listen::Stream).unwrap(),
            27 => control
                .listen(Listen::Inside {
                    at: wall.at.clone(),
                    behind: 1,
                })
                .unwrap(),
            28 => control
                .set_device(&wall, settings.clone(), round % 120 == 28)
                .unwrap(),
            29 => control
                .set_device(&bell, bands.clone(), round % 120 == 29)
                .unwrap(),
            30 => rig.late["a"].store(dice.below(5_000) as usize, Relaxed),
            35 => at += 128 * dice.below(200),
            37 => at += 128 * dice.below(16),
            40 => at /= 2,
            45 => {
                rig.loudness.update().unwrap();
            }
            _ => {}
        }
        let frames = 1 + dice.below(300) as usize;
        let mut block = Block::new(
            frames,
            &samples[..INPUTS.len() * frames],
            &mut output[..4 * frames],
        )
        .at(at);
        let engine = &mut rig.engine;
        assert_no_alloc(|| {
            engine.process(&mut block);
        });
        at += frames as u64;
    }
    assert_eq!(violation_count(), 0);
    assert!(rig.control.health().blocks == 3_000 && rig.control.health().restarts > 10);

    // The test would notice.
    assert_no_alloc(|| drop(std::hint::black_box(vec![1_u8; 100])));
    assert!(violation_count() > 0);
}
