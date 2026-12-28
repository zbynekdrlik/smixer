//! Tests on a computer with the real plug-ins whether they run outside
//! Ableton Live with the settings they have there (#1), whether they keep up in
//! real time (#4), and whether their windows can be worked from elsewhere (#7).
//! It opens no sound card and no network.

mod learn;
mod live;
mod same;
mod steps;
mod window;

use std::error::Error;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use clap::{Args, Parser, Subcommand};
use sx_host::{Chain, Plugin, SavedState, Sound};

#[derive(Parser)]
#[command(
    version,
    about = "Loads audio plug-ins with saved settings and runs sound files through them"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Loads the chain and prints its delay and the size of the settings it saves back
    Load(ChainArgs),
    /// Tells whether plug-ins whose settings nobody touched save the same ones
    /// again, and whether new ones that are given them do
    Same(same::SameArgs),
    /// Loads the chain and prints the settings of every plug-in
    Settings(ChainArgs),
    /// Runs a stereo WAV file through the chain and prints how long it took
    Render {
        #[command(flatten)]
        chain: ChainArgs,
        #[arg(long)]
        input: PathBuf,
        #[arg(long)]
        output: PathBuf,
    },
    /// Runs chains in real time, each in a process of its own, and prints every
    /// ten seconds whether they keep up
    Live(live::LiveArgs),
    /// Has a plug-in learn from a stereo WAV file by its own switch, and prints
    /// when it was done and which of its settings are others since
    Learn(learn::LearnArgs),
    /// Opens the window of a plug-in behind the others, works it as somebody who
    /// sits elsewhere would, and writes pictures of it
    Window(window::WindowArgs),
}

#[derive(Args)]
struct ChainArgs {
    /// A plug-in's file, or `file=settings` with its saved settings; in the chain's order
    #[arg(required = true)]
    plugins: Vec<String>,
    #[arg(long, default_value_t = 96_000)]
    rate: u32,
    #[arg(long, default_value_t = 1024)]
    block: usize,
    /// Tell the plug-ins that a file is rendered, not that they play live
    #[arg(long)]
    offline: bool,
}

/// A plug-in as it is given on the command line.
fn plugin(argument: &str) -> Result<Plugin, Box<dyn Error>> {
    let (file, state) = match argument.split_once('=') {
        Some((file, state)) => (file, Some(state)),
        None => (argument, None),
    };
    let state = match state {
        Some(path) => {
            let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
            Some(SavedState::new(bytes).map_err(|e| format!("{path}: {e}"))?)
        }
        None => None,
    };
    Ok(Plugin {
        file: PathBuf::from(file),
        state,
    })
}

impl ChainArgs {
    fn open(&self) -> Result<(Chain, Vec<Plugin>), Box<dyn Error>> {
        let plugins = self
            .plugins
            .iter()
            .map(|argument| plugin(argument))
            .collect::<Result<Vec<_>, _>>()?;
        Ok((self.start(&plugins)?, plugins))
    }

    fn start(&self, plugins: &[Plugin]) -> Result<Chain, Box<dyn Error>> {
        let started = Instant::now();
        let sound = Sound {
            rate: self.rate,
            block: self.block,
            live: !self.offline,
        };
        let chain = Chain::open(&std::env::current_exe()?, plugins, sound)?;
        println!(
            "looked up and loaded in {:.2} s, process {}, delay {} frames = {:.3} ms",
            started.elapsed().as_secs_f64(),
            chain.process_id(),
            chain.latency(),
            f64::from(chain.latency()) * 1000.0 / f64::from(self.rate)
        );
        for name in chain.names() {
            println!("  {name}");
        }
        Ok(chain)
    }
}

fn main() -> ExitCode {
    // In the process of the plug-in, on the thread of its window, before there
    // is one. Without the answers the plug-in still runs.
    if let Err(error) = sx_window::answers::serve() {
        eprintln!("the plug-in is not answered: {error}");
    }
    #[cfg(windows)]
    if let Err(error) = sx_window::wine::mend() {
        eprintln!("the plug-in's window may stay open: {error}");
    }
    if let Some(code) = sx_host::run_if_helper() {
        return code;
    }
    match run(&Cli::parse().command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: &Command) -> Result<(), Box<dyn Error>> {
    match command {
        Command::Load(args) => {
            let (mut chain, plugins) = args.open()?;
            for (slot, plugin) in plugins.iter().enumerate() {
                let now = chain.state(slot)?;
                println!(
                    "  plug-in {slot}: {} bytes of settings given, {} saved back",
                    plugin.state.as_ref().map_or(0, |s| s.as_bytes().len()),
                    now.len()
                );
            }
        }
        Command::Same(args) => same::run(args)?,
        Command::Settings(args) => {
            let (mut chain, plugins) = args.open()?;
            for slot in 0..plugins.len() {
                for parameter in chain.parameters(slot)? {
                    println!(
                        "{slot}\t{}\t{}\t{}",
                        parameter.id, parameter.title, parameter.value
                    );
                }
            }
        }
        Command::Render {
            chain: args,
            input,
            output,
        } => {
            let (mut chain, _) = args.open()?;
            let started = Instant::now();
            let rendered = chain.render(input, output)?;
            let took = started.elapsed().as_secs_f64();
            let sound = rendered.frames as f64 / f64::from(rendered.rate);
            println!(
                "rendered {sound:.2} s of sound in {took:.2} s = {:.1} % of real time, delay {} frames",
                took * 100.0 / sound,
                rendered.latency
            );
        }
        Command::Live(args) => live::run(args)?,
        Command::Learn(args) => learn::run(args)?,
        Command::Window(args) => window::run(args)?,
    }
    Ok(())
}
