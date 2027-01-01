//! How long the mixer takes for a block, without plug-ins. Fails when half of
//! the blocks need more than a quarter of the time a block lasts, when a block
//! after a loss takes longer than the network can wait, or when measuring the
//! loudness takes more than a tenth of a CPU.

use std::process::ExitCode;
use std::time::{Duration, Instant};

use dstack_audio_io::{Block, Process};
use sx_engine::{Loudness, Site, SourceSite, State, StripSite, SubmasterSite, Surroundings, build};

const FRAMES: usize = 128;
const RATE: u32 = 96_000;
const BLOCKS: usize = 15_000;
const STRIPS: usize = 24;

fn site() -> Site {
    let submaster = |place: usize| SubmasterSite {
        id: format!("group {place}"),
        name: String::new(),
        about: String::new(),
        key: match place {
            0 => (1..5).map(|other| format!("group {other}")).collect(),
            _ => Vec::new(),
        },
        inserts: Vec::new(),
    };
    let source = |strip: usize, place: usize| SourceSite {
        id: format!("source {place}"),
        name: String::new(),
        channels: vec![format!("{strip} L"), format!("{strip} R")],
        trim_db: 3.0,
        late_ms: 50.0 * place as f64,
        inserts: Vec::new(),
    };
    let strip = |place: usize| StripSite {
        id: format!("strip {place}"),
        name: String::new(),
        submaster: format!("group {}", place % 5),
        led_by_hall: false,
        silent_while: None,
        inserts: Vec::new(),
        sources: vec![source(place, 0), source(place, 1)],
    };
    Site {
        rate: RATE,
        total_ms: 1000.0,
        faders_ahead_ms: 350.0,
        submasters: (0..5).map(submaster).collect(),
        strips: (0..STRIPS).map(strip).collect(),
    }
}

/// Half of the blocks took no longer than the first, 99 of 100 no longer than
/// the second.
fn typical(mut took: Vec<Duration>) -> (Duration, Duration) {
    took.sort_unstable();
    let at = |share: usize| took.get(took.len() * share / 100).copied();
    (at(50).unwrap_or_default(), at(99).unwrap_or_default())
}

fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let site = site();
    let inputs: Vec<String> = (0..STRIPS)
        .flat_map(|strip| [format!("{strip} L"), format!("{strip} R")])
        .collect();
    let on = Surroundings {
        inputs: &inputs,
        block: FRAMES,
        receive: 500,
        send: 500,
    };
    let mut state = sx_engine::state_for(&site, &State::default());
    state.strips.values_mut().for_each(|s| s.muted = false);
    state.submasters.values_mut().for_each(|s| s.muted = false);
    let (mut engine, mut control, mut loudness) = build(&site, &state, on, &mut |place, _| {
        Err(place.at.to_string().into())
    })?;
    let input: Vec<f64> = (0..inputs.len() * FRAMES)
        .map(|k| ((k * 7_919) % 2_003) as f64 / 40_000.0)
        .collect();
    let mut output = vec![0.0; 4 * FRAMES];
    let period = Duration::from_secs_f64(FRAMES as f64 / f64::from(RATE));
    let mut at = 0;
    let mut good = true;
    for (what, busy, lost) in [
        ("at rest", false, 0),
        ("everything moves", true, 0),
        ("after a short loss", false, 2_048),
        ("after a long loss", false, 100_000),
    ] {
        let mut took = Vec::with_capacity(BLOCKS);
        let mut measuring = Duration::ZERO;
        // A loss every 50 blocks; the block after it is the one that counts.
        let blocks = if lost == 0 { BLOCKS } else { BLOCKS / 10 };
        let limit = if lost == 0 { 25.0 } else { 300.0 };
        for round in 0..blocks {
            let hit = lost > 0 && round % 50 == 49;
            at += if hit { lost } else { 0 };
            if busy && round % 7 == 0 {
                // Every fader, trim, wait and choice is on its way all the time.
                let odd = round % 2;
                for place in 0..STRIPS {
                    let strip = format!("strip {place}");
                    control.set_strip_fader(&strip, -(odd as f64) - 1.0)?;
                    control.choose(&strip, &format!("source {odd}"))?;
                    for source in ["source 0", "source 1"] {
                        control.set_late(&strip, source, (odd + place) as f64)?;
                        control.set_trim(&strip, source, odd as f64)?;
                    }
                }
            }
            let begin = Instant::now();
            engine.process(&mut Block::new(FRAMES, &input, &mut output).at(at));
            if lost == 0 || hit {
                took.push(begin.elapsed());
            }
            at += FRAMES as u64;
            if round % 32 == 31 {
                measuring += measure(&mut loudness)?;
            }
        }
        let (half, most) = typical(took);
        let share = |time: Duration| 100.0 * time.as_secs_f64() / period.as_secs_f64();
        let loud = share(measuring) / blocks as f64;
        println!(
            "{what}: half of the blocks within {half:?} ({:.1} % of a block's time), 99 of 100 within {most:?} ({:.1} %); loudness {:.1} % of one CPU",
            share(half),
            share(most),
            loud,
        );
        good &= share(half) <= limit && (lost > 0 || loud <= 10.0);
    }
    if loudness.missed() > 0 {
        println!("{} frames were not measured", loudness.missed());
        good = false;
    }
    Ok(if good {
        ExitCode::SUCCESS
    } else {
        println!("too slow");
        ExitCode::FAILURE
    })
}

fn measure(loudness: &mut Loudness) -> Result<Duration, Box<dyn std::error::Error>> {
    let begin = Instant::now();
    std::hint::black_box(loudness.update()?);
    Ok(begin.elapsed())
}
