//! `sx-probe live`: chains in real time, as in the mixer, but without a sound
//! card. The clock hands out the blocks.

use std::error::Error;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use astack_core::Insert;
use clap::Args;
use hound::{SampleFormat, WavReader};
use sx_host::{Home, Keeper, LiveChain, Plugin, QUANTUM, Room, Setting};

/// The mixer's block, in frames.
const BLOCK: usize = 128;
/// How much sound lies between two reports.
const REPORT: Duration = Duration::from_secs(10);
/// How long events wait to be printed at most.
const LOOK: Duration = Duration::from_millis(100);
/// How far the blocks may fall behind the clock and still catch up. After a
/// longer hole they go on from there.
const CATCH_UP: Duration = Duration::from_millis(100);
/// The noise's level, in decibels of full scale.
const NOISE: f64 = -30.0;

#[derive(Args)]
pub struct LiveArgs {
    /// The plug-ins as for the other commands, with a `+` between two chains
    #[arg(required = true)]
    plugins: Vec<String>,
    /// How long the chains run
    #[arg(long, default_value_t = 60, value_parser = clap::value_parser!(u32).range(1..))]
    seconds: u32,
    /// A stereo WAV file to play in a loop, instead of noise at -30 dBFS
    #[arg(long)]
    input: Option<PathBuf>,
    #[arg(long, default_value_t = 96_000)]
    rate: u32,
    /// Frames handed to the plug-ins at once
    #[arg(long, default_value_t = QUANTUM)]
    quantum: usize,
    /// Open the plug-ins' windows on the desktop
    #[arg(long)]
    windows: bool,
    /// Have the plug-ins of each chain in a rack of its own, which this program
    /// starts; given again for each argument of it. On Linux with plug-ins made
    /// for Windows: Wine, and the sx-probe for Windows
    #[arg(long, value_name = "PROGRAM", allow_hyphen_values = true)]
    rack: Vec<OsString>,
}

/// Sound to play in a loop, left and right.
pub type Sound = [Vec<f64>; 2];

pub fn run(args: &LiveArgs) -> Result<(), Box<dyn Error>> {
    let sound = match &args.input {
        Some(file) => read(file, args.rate, args.seconds)?,
        None => noise(args.rate),
    };
    // All of them are read before the first plug-in is loaded.
    let given: Vec<Vec<Plugin>> = args
        .plugins
        .split(|argument| argument == "+")
        .map(|chain| chain.iter().map(|argument| crate::plugin(argument)))
        .map(Iterator::collect::<Result<_, _>>)
        .collect::<Result<_, _>>()?;
    if given.iter().any(Vec::is_empty) {
        return Err("there is a chain without plug-ins".into());
    }
    let application = std::env::current_exe()?;
    let home = match &args.rack[..] {
        [] => Home::Here,
        command => Home::Rack(command.to_vec()),
    };
    let mut chains = Vec::new();
    let mut keepers = Vec::new();
    for (place, plugins) in given.iter().enumerate() {
        let setting = Setting {
            rate: args.rate,
            quantum: args.quantum,
            turn: (place, given.len()),
            room: Room::default(),
            variables: Vec::new(),
            home: home.clone(),
        };
        let (chain, keeper) = LiveChain::open(&application, plugins, &setting)?;
        println!("chain {}: {}", place + 1, keeper.names().join(", "));
        chains.push(chain);
        keepers.push(keeper);
    }
    if args.windows {
        open_windows(&keepers);
    }

    let start = Instant::now();
    let before: Vec<Duration> = keepers.iter().map(|keeper| keeper.status().cpu).collect();
    let (tell, reports) = channel();
    let blocks = u64::from(args.seconds) * u64::from(args.rate) / BLOCK as u64;
    std::thread::scope(|scope| {
        scope.spawn(|| play(chains, &sound, args.rate, blocks, start, tell));
        loop {
            let report = reports.recv_timeout(LOOK);
            for (number, keeper) in (1..).zip(&keepers) {
                for event in keeper.events() {
                    let at = start.elapsed().as_secs_f64();
                    println!("{at:9.3} s  chain {number}: {event}");
                }
            }
            match report {
                Ok(played) => print(&played, &keepers, &before),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    });
    Ok(())
}

fn open_windows(keepers: &[Keeper]) {
    for (number, keeper) in (1..).zip(keepers) {
        for (slot, name) in keeper.names().iter().enumerate() {
            match keeper.open_window(slot) {
                Ok(_) => println!("chain {number}: the window of {name} is open"),
                Err(error) => println!("chain {number}: no window of {name}: {error}"),
            }
        }
    }
}

/// How the blocks went since the start, and what was heard since the last
/// report.
#[derive(Clone)]
struct Played {
    elapsed: Duration,
    /// The most that a block came after its time.
    behind: Duration,
    /// Sound that was left out because the blocks fell too far behind.
    skipped: Duration,
    /// The longest that all chains together took for one block: what they cost
    /// the sound thread.
    longest: Duration,
    /// The level of every chain, in decibels of full scale.
    levels: Vec<f64>,
}

/// Runs `blocks` blocks of `sound` through every chain when their time comes.
fn play(
    mut chains: Vec<LiveChain>,
    sound: &Sound,
    rate: u32,
    blocks: u64,
    start: Instant,
    tell: Sender<Played>,
) {
    let length = Duration::from_secs_f64(BLOCK as f64 / f64::from(rate));
    let per_report = (REPORT.as_secs_f64() / length.as_secs_f64()).round() as u64;
    let mut frames = (0..sound[0].len()).cycle();
    let mut due = start;
    let mut energy = vec![0.0; chains.len()];
    let mut played = Played {
        elapsed: Duration::ZERO,
        behind: Duration::ZERO,
        skipped: Duration::ZERO,
        longest: Duration::ZERO,
        levels: Vec::new(),
    };
    let mut since = 0;
    for block in 1..=blocks {
        let mut coming = [[0.0; BLOCK]; 2];
        for (frame, at) in (0..BLOCK).zip(&mut frames) {
            coming[0][frame] = sound[0][at];
            coming[1][frame] = sound[1][at];
        }
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
        let began = Instant::now();
        let behind = began.duration_since(due);
        played.behind = played.behind.max(behind);
        if behind > CATCH_UP {
            played.skipped += behind;
            due = began;
        }
        for (chain, energy) in chains.iter_mut().zip(&mut energy) {
            let [mut left, mut right] = coming;
            chain.process([&mut left, &mut right], [&[], &[]]);
            *energy += left.iter().chain(&right).map(|s| s * s).sum::<f64>();
        }
        played.longest = played.longest.max(began.elapsed());
        due += length;
        since += 1;
        if since == per_report || block == blocks {
            let samples = (since * 2 * BLOCK as u64) as f64;
            played.levels = energy
                .iter()
                .map(|energy| 10.0 * (energy / samples).log10())
                .collect();
            played.elapsed = start.elapsed();
            energy.fill(0.0);
            since = 0;
            // Nobody listens when the printing failed; the end comes soon.
            let _ = tell.send(played.clone());
        }
    }
}

/// Prints the numbers since the start. `before` is the processor time each chain
/// had taken by then, for loading the plug-ins.
fn print(played: &Played, keepers: &[Keeper], before: &[Duration]) {
    let elapsed = played.elapsed.as_secs_f64();
    println!("{elapsed:9.3} s in all:");
    println!(
        "  chain    missed      late       dry  of quanta   longest       CPU  of one     level"
    );
    let line = |name: &str, counts: [u64; 4], longest: Duration, cpu: Duration, level: &str| {
        let [missed, late, dry, quanta] = counts;
        println!(
            "  {name:>5}  {missed:>8}  {late:>8}  {dry:>8}  {quanta:>9}  {:>5.2} ms  {:>6.2} s  {:>4.1} %  {level}",
            longest.as_secs_f64() * 1000.0,
            cpu.as_secs_f64(),
            100.0 * cpu.as_secs_f64() / elapsed
        );
    };
    let mut total = ([0; 4], Duration::ZERO, Duration::ZERO);
    for (index, keeper) in keepers.iter().enumerate() {
        let status = keeper.status();
        let counts = [status.missed, status.late, status.dry, status.quanta];
        let cpu = status.cpu.saturating_sub(before[index]);
        let level = format!("{:>5.1} dBFS", played.levels[index]);
        line(
            &(index + 1).to_string(),
            counts,
            status.longest,
            cpu,
            &level,
        );
        for (total, count) in total.0.iter_mut().zip(counts) {
            *total += count;
        }
        total.1 = total.1.max(status.longest);
        total.2 += cpu;
    }
    line("all", total.0, total.1, total.2, "");
    println!(
        "  the clock: a block came {:.2} ms late at most, {:.2} s were left out; \
         all chains took {:.3} ms of the sound thread for one block at most",
        played.behind.as_secs_f64() * 1000.0,
        played.skipped.as_secs_f64(),
        played.longest.as_secs_f64() * 1000.0
    );
}

/// The first `seconds` of a stereo WAV file.
pub fn read(file: &Path, rate: u32, seconds: u32) -> Result<Sound, Box<dyn Error>> {
    let named = |error: &dyn std::fmt::Display| format!("{}: {error}", file.display());
    let mut reader = WavReader::open(file).map_err(|error| named(&error))?;
    let format = reader.spec();
    if (format.channels, format.sample_rate) != (2, rate) {
        let found = format!(
            "it has {} channels at {} Hz, not 2 at {rate}",
            format.channels, format.sample_rate
        );
        return Err(named(&found).into());
    }
    let samples = 2 * rate as usize * seconds as usize;
    let samples: Vec<f64> = match format.sample_format {
        SampleFormat::Float => reader
            .samples::<f32>()
            .take(samples)
            .map(|sample| sample.map(f64::from))
            .collect::<Result<_, _>>(),
        SampleFormat::Int => {
            let full = 2.0_f64.powi(i32::from(format.bits_per_sample) - 1);
            reader
                .samples::<i32>()
                .take(samples)
                .map(|sample| sample.map(|sample| f64::from(sample) / full))
                .collect::<Result<_, _>>()
        }
    }
    .map_err(|error| named(&error))?;
    if samples.is_empty() {
        return Err(named(&"there is no sound in it").into());
    }
    let channel = |channel| samples.iter().skip(channel).step_by(2).copied().collect();
    Ok([channel(0), channel(1)])
}

/// Ten seconds of noise, the same every time.
fn noise(rate: u32) -> Sound {
    // Samples spread evenly up to a peak have that peak's level less 4.8 dB.
    let peak = 10.0_f64.powf(NOISE / 20.0) * 3.0_f64.sqrt();
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut channel = || {
        let mut sample = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            peak * ((state >> 11) as f64 / (1_u64 << 52) as f64 - 1.0)
        };
        (0..10 * rate).map(|_| sample()).collect()
    };
    [channel(), channel()]
}
