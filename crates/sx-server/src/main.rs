//! `smixer-server`: the page and the rig's side of the mixer.

use std::io::BufRead;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use sx_server::{Section, Server, set_pin};
use tracing_subscriber::EnvFilter;

/// smixer's page, and what the rig asks of the mixer.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Serves the page.
    Run {
        /// The site file.
        #[arg(long)]
        site: PathBuf,
        /// The folder for the PIN and the logins.
        #[arg(long)]
        data: PathBuf,
    },
    /// Reads a new PIN from the standard input. It ends every login.
    Pin {
        /// The folder for the PIN and the logins.
        #[arg(long)]
        data: PathBuf,
    },
}

fn main() -> ExitCode {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
    let done = match Cli::parse().command {
        Command::Run { site, data } => run(&site, &data),
        Command::Pin { data } => pin(&data),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(%error, "smixer-server cannot go on");
            ExitCode::FAILURE
        }
    }
}

fn pin(data: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    set_pin(data, line.trim())?;
    Ok(())
}

fn run(site: &std::path::Path, data: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "smixer-server");
    let section = Section::read(site)?;
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async {
        let server = Server::open(section, data).await?;
        server.run(ended()).await?;
        Ok(())
    })
}

/// Done when somebody ends the program.
async fn ended() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = terminate.recv() => return,
                _ = tokio::signal::ctrl_c() => return,
            }
        }
    }
    if let Err(error) = tokio::signal::ctrl_c().await {
        tracing::error!(%error, "it cannot be ended by a signal");
        std::future::pending::<()>().await;
    }
}
