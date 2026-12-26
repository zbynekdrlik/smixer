//! The icon and its menu. What it shows is worked out in the library.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;

use clap::Parser;
use sx_tray::{Place, SIZE, Status, picture, view};
use wstack_tray::{Ended, Picture, Shown, Tray, ask, copy, open, own_address};

/// smixer's icon in the taskbar.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// The site file, for the page's address.
    #[arg(long)]
    site: PathBuf,
    /// The folder for the log.
    #[arg(long)]
    log: Option<PathBuf>,
}

pub fn main() -> ExitCode {
    let cli = Cli::parse();
    if sx_log::start("tray", cli.log.as_deref()).is_err() {
        return ExitCode::FAILURE;
    }
    match run(&cli.site) {
        Ok(ended) => {
            tracing::info!(?ended, "the icon is gone");
            ExitCode::SUCCESS
        }
        Err(error) => {
            tracing::error!(%error, "the icon cannot go on");
            ExitCode::FAILURE
        }
    }
}

fn run(site: &Path) -> Result<Ended, Box<dyn std::error::Error>> {
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "smixer-tray");
    let place = Rc::new(Place::parse(&std::fs::read_to_string(site)?)?);
    let status = place.status();
    let (clicked, opened) = (Rc::clone(&place), Rc::clone(&place));
    let ended = Tray::new("smixer-tray", shown(None))
        .title("smixer")
        .click(move || open(&clicked.here()))
        .line("Open smixer", move || open(&opened.here()))
        .line("Copy its address", move || {
            copy(&place.everywhere(own_address()));
        })
        .gap()
        .end("Exit (smixer goes on)")
        .run(move || shown(ask(&status).ok().as_ref()))?;
    Ok(ended)
}

fn shown(status: Option<&Status>) -> Shown {
    let now = view(status);
    Shown {
        picture: Picture::draw(SIZE, |x, y| picture(now.light, x, y)),
        line: now.line,
    }
}
