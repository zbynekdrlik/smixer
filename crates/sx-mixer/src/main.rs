//! `smixer-engine`: the mixer on this computer.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use sx_mixer::SiteFile;
use sx_mixer::desk::{Mixer, Options};
use tracing_subscriber::EnvFilter;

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
}

fn main() -> ExitCode {
    // The plug-ins run in further processes of this program.
    if let Some(ended) = sx_host::run_if_helper() {
        return ended;
    }
    let cli = Cli::parse();
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(%error, "smixer cannot run");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "smixer-engine");
    let site = SiteFile::read(&cli.site)?;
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
