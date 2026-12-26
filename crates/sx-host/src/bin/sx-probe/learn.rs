//! `sx-probe learn`: has a plug-in learn from a sound file through its own
//! switch, no faster than somebody would hear it, and says what came of it.

use std::error::Error;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use astack_core::Insert;
use astack_loudness::LoudnessWindow;
use clap::Args;
use hound::{SampleFormat, WavSpec, WavWriter};
use sx_host::{Chain, Knob, Parameter, SteadyChain};

use crate::live::{Sound, read};

/// Frames handed to the chain at once.
const BLOCK: usize = 960;

#[derive(Args)]
pub struct LearnArgs {
    /// A plug-in's file, or `file=settings` with its saved settings; in the chain's order
    #[arg(required = true)]
    plugins: Vec<String>,
    #[arg(long, default_value_t = 96_000)]
    rate: u32,
    #[arg(long, default_value_t = 1024)]
    quantum: usize,
    /// Which of them learns
    #[arg(long, default_value_t = 0)]
    slot: usize,
    /// A stereo WAV file
    #[arg(long)]
    input: PathBuf,
    /// How long it is played, in a loop
    #[arg(long, default_value_t = 60)]
    seconds: u32,
    /// The second in which it begins to learn; before it and after it the
    /// loudness is measured
    #[arg(long, default_value_t = 20)]
    at: u32,
    /// A gain for the file, in dB
    #[arg(long, default_value_t = 0.0, allow_negative_numbers = true)]
    gain: f64,
    /// What is done to the switch later, as `second=value`
    #[arg(long)]
    turn: Vec<String>,
    /// Other settings before the sound begins, as `id=value`, 0 to 1
    #[arg(long)]
    set: Vec<String>,
    /// Where its settings are written afterwards
    #[arg(long)]
    save: Option<PathBuf>,
    /// Where the sound that comes out is written
    #[arg(long)]
    output: Option<PathBuf>,
}

/// The switch with which a plug-in learns.
fn switch(chain: &mut Chain, slot: usize) -> Result<u64, Box<dyn Error>> {
    let switch = chain.knobs(slot)?.into_iter().find(Knob::learns);
    let switch = switch.ok_or("it has no switch for learning")?;
    println!("  it learns by \"{}\", {}", switch.title, switch.id);
    Ok(switch.id)
}

fn at(chain: &mut Chain, slot: usize, id: u64) -> Result<f64, Box<dyn Error>> {
    let mut knobs = chain.knobs(slot)?.into_iter();
    Ok(knobs.find(|it| it.id == id).ok_or("it is gone")?.at)
}

/// The middle of what was heard.
fn middle(heard: &mut [f64]) -> String {
    heard.sort_by(f64::total_cmp);
    match heard.get(heard.len() / 2) {
        Some(middle) => format!("{middle:.1} LUFS"),
        None => "silence".into(),
    }
}

/// Loudness in and out, by the time before, during and after.
#[derive(Default)]
struct Heard([[Vec<f64>; 3]; 2]);

pub fn run(args: &LearnArgs) -> Result<(), Box<dyn Error>> {
    let sound: Sound = read(&args.input, args.rate, args.seconds)?;
    let gain = 10.0_f64.powf(args.gain / 20.0);
    let plugins = args.plugins.iter().map(|argument| crate::plugin(argument));
    let plugins = plugins.collect::<Result<Vec<_>, _>>()?;
    let application = std::env::current_exe()?;
    let mut chain = SteadyChain::open(&application, &plugins, args.rate, args.quantum)?;
    for name in chain.chain().names() {
        println!("  {name}");
    }
    for set in &args.set {
        let (id, value) = set.split_once('=').ok_or("--set takes id=value")?;
        chain.chain().set(args.slot, id.parse()?, value.parse()?)?;
    }
    let slot = args.slot;
    let switch = switch(chain.chain(), slot)?;
    let before = chain.chain().parameters(slot)?;
    let bytes = chain.chain().state(slot)?.len();
    let mut last = before.clone();

    let spec = WavSpec {
        channels: 2,
        sample_rate: args.rate,
        bits_per_sample: 32,
        sample_format: SampleFormat::Float,
    };
    let mut output = match &args.output {
        Some(file) => Some(WavWriter::create(file, spec)?),
        None => None,
    };
    let mut windows = [0; 2].map(|_| LoudnessWindow::new(args.rate));
    let mut heard = Heard::default();
    let (begins, mut ended) = (args.at as usize * args.rate as usize, None);
    let mut turns = Vec::new();
    for turn in &args.turn {
        let (second, value) = turn.split_once('=').ok_or("--turn takes second=value")?;
        turns.push((
            second.parse::<usize>()? * args.rate as usize,
            value.parse::<f64>()?,
        ));
    }
    let started = Instant::now();
    let tick = args.rate as usize / 10 / BLOCK;
    let end = args.seconds as usize * args.rate as usize;
    for (nth, first) in (0..end).step_by(BLOCK).enumerate() {
        let seconds = |frame: usize| frame as f64 / f64::from(args.rate);
        std::thread::sleep(
            Duration::from_secs_f64(seconds(first)).saturating_sub(started.elapsed()),
        );
        if (begins..begins + BLOCK).contains(&first) {
            chain.chain().set(slot, switch, 1.0)?;
        }
        for (second, value) in &turns {
            if (*second..*second + BLOCK).contains(&first) {
                chain.chain().set(slot, switch, *value)?;
            }
        }
        let side = |side: usize| -> Vec<f64> {
            let part = sound[side].iter().cycle();
            let part = part.skip(first % sound[side].len()).take(BLOCK);
            part.map(|sample| sample * gain).collect()
        };
        let [mut left, mut right] = [side(0), side(1)];
        windows[0].feed(&left, &right);
        chain.process([&mut left, &mut right], [&[], &[]]);
        chain.check()?;
        windows[1].feed(&left, &right);
        if let Some(output) = &mut output {
            for (left, right) in left.iter().zip(&right) {
                output.write_sample(*left as f32)?;
                output.write_sample(*right as f32)?;
            }
        }
        if nth % tick != 0 {
            continue;
        }
        if nth % (10 * tick) == 0 {
            let now = chain.chain().parameters(slot)?;
            if changed(&last, &now) {
                println!("  that was in second {:.0}", seconds(first));
            }
            last = now;
        }
        if first > begins && ended.is_none() && at(chain.chain(), slot, switch)? < 0.5 {
            ended = Some(first);
            println!(
                "  it was done after {:.1} s",
                seconds(first) - f64::from(args.at)
            );
        }
        // Three seconds are measured, and it may need a moment to settle.
        let settled = |ended: usize| first > ended + 4 * args.rate as usize;
        let when = match ended {
            _ if first < begins => 0,
            None => 1,
            Some(ended) if settled(ended) => 2,
            Some(_) => continue,
        };
        for (heard, window) in heard.0.iter_mut().zip(&windows) {
            heard[when].extend(window.voice());
        }
    }
    if ended.is_none() {
        println!("  it still learns after all of the sound");
    }
    for (name, heard) in ["in", "out"].iter().zip(&mut heard.0) {
        let [before, during, after] = heard.each_mut().map(|heard| middle(heard));
        println!("  {name:>3}: {before} before, {during} while it learned, {after} after");
    }
    let state = chain.chain().state(slot)?;
    println!(
        "  settings: {bytes} bytes before, {} bytes after",
        state.len()
    );
    if let Some(file) = &args.save {
        std::fs::write(file, state)?;
    }
    println!("  in all:");
    let after = chain.chain().parameters(slot)?;
    changed(&before, &after);
    if let Some(output) = output {
        output.finalize()?;
    }
    Ok(())
}

fn changed(before: &[Parameter], after: &[Parameter]) -> bool {
    let mut any = false;
    for (before, after) in before.iter().zip(after) {
        if before.at != after.at {
            any = true;
            println!(
                "  {}\t{}\t{} -> {}\t{:.4} -> {:.4}",
                after.id, after.title, before.value, after.value, before.at, after.at
            );
        }
    }
    any
}
