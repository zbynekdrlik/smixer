//! `smixer-engine`: the mixer on this computer.

// Installed, it has no console window; what it says goes into its log.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use sx_mixer::desk::{Mixer, Options};
use sx_mixer::{Computer, SiteFile};

/// The stream mixer: mixes the sources of a Dante network into the stream.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// The site file: the mixer, the Dante device.
    #[arg(long)]
    site: PathBuf,
    /// The folder for the settings.
    #[arg(long)]
    data: PathBuf,
    /// The port on this computer where the server connects.
    #[arg(long, default_value_t = 39301)]
    port: u16,
    /// The folder for the log; without it the log goes to the console.
    #[arg(long)]
    log: Option<PathBuf>,
}

fn main() -> ExitCode {
    // The plug-ins run in further processes of this program. There, on the
    // thread of their windows and before there is one: without the answers a
    // plug-in still runs.
    if let Err(error) = astack_window::answers::serve() {
        eprintln!("the plug-ins' windows can only be worked in part: {error}");
    }
    #[cfg(windows)]
    if let Err(error) = astack_window::wine::mend() {
        eprintln!("the plug-ins' windows may stay open: {error}");
    }
    if let Some(ended) = astack_host::run_if_helper() {
        return ended;
    }
    let cli = Cli::parse();
    let version = env!("CARGO_PKG_VERSION");
    let _log = match wstack_log::start("engine", version, cli.log.as_deref(), "info") {
        Ok(log) => log,
        Err(error) => {
            eprintln!("the log cannot be written: {error}");
            return ExitCode::FAILURE;
        }
    };
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(%error, "smixer cannot run");
            ExitCode::FAILURE
        }
    }
}

/// Has this process run where the site says. In the wrong place it still mixes.
fn place(computer: &Computer) {
    let (mixer, plugins) = (&computer.mixer, &computer.plugins);
    for (who, room, done) in [
        ("mixer", mixer, mixer.enter()),
        // Their processes do it themselves, and cannot say so here.
        ("plug-ins", plugins, plugins.check()),
    ] {
        match done {
            Ok(()) => tracing::info!(who, %room, "where it runs"),
            Err(problem) => tracing::error!(who, %room, %problem, "it runs where it was started"),
        }
    }
}

fn run(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    let site = SiteFile::read(&cli.site)?;
    place(&site.computer);
    let options = Options {
        data: cli.data,
        port: cli.port,
        application: std::env::current_exe()?,
    };
    let mixer = Mixer::open(site, &options)?;
    let end = mixer.end();
    ctrlc::set_handler(move || end.end())?;
    mixer.run();
    Ok(())
}
