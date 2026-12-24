//! Tests on a computer with the real plug-ins whether they run outside
//! Ableton Live with the settings they have there (#1). It works on files
//! only: it opens no sound card and no network.

use std::error::Error;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use clap::{Args, Parser, Subcommand};
use sx_host::{Chain, Plugin, SavedState};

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
    /// Loads the chain and prints its delay and whether the settings were taken
    Load(ChainArgs),
    /// Loads the chain and prints every setting of every plug-in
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
}

impl ChainArgs {
    fn plugins(&self) -> Result<Vec<Plugin>, Box<dyn Error>> {
        self.plugins
            .iter()
            .map(|argument| {
                let (file, state) = match argument.split_once('=') {
                    Some((file, state)) => (file, Some(state)),
                    None => (argument.as_str(), None),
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
            })
            .collect()
    }

    fn open(&self) -> Result<(Chain, Vec<Plugin>), Box<dyn Error>> {
        let plugins = self.plugins()?;
        let started = Instant::now();
        let chain = Chain::open(&std::env::current_exe()?, &plugins, self.rate, self.block)?;
        println!(
            "loaded in {:.2} s, process {}, delay {} frames = {:.3} ms",
            started.elapsed().as_secs_f64(),
            chain.process_id(),
            chain.latency(),
            f64::from(chain.latency()) * 1000.0 / f64::from(self.rate)
        );
        for name in chain.names() {
            println!("  {name}");
        }
        Ok((chain, plugins))
    }
}

fn main() -> ExitCode {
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
                let given = plugin.state.as_ref().map(SavedState::as_bytes);
                println!(
                    "  plug-in {slot}: {} bytes given, {} bytes saved back, {}",
                    given.map_or(0, <[u8]>::len),
                    now.len(),
                    match given {
                        Some(given) if given == now => "identical",
                        Some(_) => "different",
                        None => "no settings given",
                    }
                );
            }
        }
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
            let sound = rendered.frames as f64 / f64::from(args.rate);
            println!(
                "rendered {sound:.2} s of sound in {took:.2} s = {:.1} % of real time, delay {} frames",
                took * 100.0 / sound,
                rendered.latency
            );
        }
    }
    Ok(())
}
