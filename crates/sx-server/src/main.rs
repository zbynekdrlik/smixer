//! `smixer-server`: the page and the rig's side of the mixer.

// Installed, it has no console window; what it says goes into its log.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::io::BufRead;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use sx_server::{Server, Site, set_pin, set_token};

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
        /// The folder for the log; without it the log goes to the console.
        #[arg(long)]
        log: Option<PathBuf>,
    },
    /// Reads a new PIN from the standard input. It ends every login.
    Pin {
        /// The folder for the PIN and the logins.
        #[arg(long)]
        data: PathBuf,
    },
    /// Reads the token of Cloudflare from the standard input. By it the
    /// certificate of `[server.https]` is proven and renewed.
    Token {
        /// The folder for the PIN and the logins.
        #[arg(long)]
        data: PathBuf,
    },
}

fn main() -> ExitCode {
    let command = Cli::parse().command;
    let log = match &command {
        Command::Run { log, .. } => log.as_deref(),
        Command::Pin { .. } | Command::Token { .. } => None,
    };
    let version = env!("CARGO_PKG_VERSION");
    let _log = match wstack_log::start("server", version, log, "info") {
        Ok(log) => log,
        Err(error) => {
            eprintln!("the log cannot be written: {error}");
            return ExitCode::FAILURE;
        }
    };
    let done = match command {
        Command::Run { site, data, .. } => run(&site, &data),
        Command::Pin { data } => pin(&data),
        Command::Token { data } => token(&data),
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
    set_pin(data, &line)?;
    Ok(())
}

fn token(data: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    Ok(set_token(data, std::io::stdin().lock())?)
}

fn run(site: &std::path::Path, data: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    let site = Site::read(site)?;
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async {
        let server = Server::open(site, data).await?;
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
