//! How long the mixer takes for a block, without plug-ins. Fails when half of
//! the blocks need more than a quarter of the time a block lasts.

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
        key: (place == 0).then(|| "group 1".to_owned()),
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
        inserts: Vec::new(),
        sources: vec![source(place, 0), source(place, 1)],
    };
    Site {
        rate: RATE,
        total_ms: 1000.0,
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
        network: 1_000,
    };
    let mut state = State::for_site(&site, &State::default());
    state.strips.values_mut().for_each(|s| s.muted = false);
    state.submasters.values_mut().for_each(|s| s.muted = false);
    let (mut engine, mut control, mut loudness) = build(&site, &state, on, &mut |place, _| {
        Err(place.to_string().into())
    })?;
    let input: Vec<f64> = (0..inputs.len() * FRAMES)
        .map(|k| ((k * 7_919) % 2_003) as f64 / 40_000.0)
        .collect();
    let mut output = vec![0.0; 4 * FRAMES];
    let period = Duration::from_secs_f64(FRAMES as f64 / f64::from(RATE));
    let mut at = 0;
    let mut good = true;
    for busy in [false, true] {
        let mut took = Vec::with_capacity(BLOCKS);
        let mut measuring = Duration::ZERO;
        for round in 0..BLOCKS {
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
            took.push(begin.elapsed());
            at += FRAMES as u64;
            if round % 32 == 31 {
                measuring += measure(&mut loudness)?;
            }
        }
        let (half, most) = typical(took);
        let share = |time: Duration| 100.0 * time.as_secs_f64() / period.as_secs_f64();
        println!(
            "{}: half of the blocks within {half:?} ({:.1} % of a block's time), 99 of 100 within {most:?} ({:.1} %); loudness {:.1} % of one CPU",
            if busy { "everything moves" } else { "at rest" },
            share(half),
            share(most),
            share(measuring) / BLOCKS as f64,
        );
        good &= share(half) <= 25.0;
    }
    if loudness.missed() > 0 {
        println!("{} frames were not measured", loudness.missed());
        good = false;
    }
    Ok(if good {
        ExitCode::SUCCESS
    } else {
        println!("too slow: the limit is 25 %");
        ExitCode::FAILURE
    })
}

fn measure(loudness: &mut Loudness) -> Result<Duration, Box<dyn std::error::Error>> {
    let begin = Instant::now();
    std::hint::black_box(loudness.update()?);
    Ok(begin.elapsed())
}
