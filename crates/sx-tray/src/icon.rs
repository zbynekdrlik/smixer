//! The icon and its menu. What it shows is worked out in the library.

use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;
use sx_tray::{Place, SIZE, Status, picture, view};
use wstack_tray::{Ended, Line, Picture, Shown, Tray, ask, copy, end, open, own_address};

/// smixer's icon in the taskbar.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// The site file, for the page's address.
    #[arg(long, required_unless_present = "end")]
    site: Option<PathBuf>,
    /// The folder for the log.
    #[arg(long)]
    log: Option<PathBuf>,
    /// Has the icon that is there end, as an installation does.
    #[arg(long)]
    end: bool,
}

/// Another icon of this name ends the one that is there.
const NAME: &str = "smixer-tray";

pub fn main() -> ExitCode {
    let cli = Cli::parse();
    let version = env!("CARGO_PKG_VERSION");
    let Ok(_log) = wstack_log::start("tray", version, cli.log.as_deref(), "info") else {
        return ExitCode::FAILURE;
    };
    let Some(site) = cli.site.filter(|_| !cli.end) else {
        return match end(NAME) {
            Ok(_) => ExitCode::SUCCESS,
            Err(error) => {
                tracing::error!(%error, "the icon that is there does not end");
                ExitCode::FAILURE
            }
        };
    };
    match run(&site) {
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
    let place = Place::parse(&std::fs::read_to_string(site)?)?;
    let status = place.status();
    let ended = Tray::new(NAME, shown(None)).click(Do::Open).run(
        move || shown(ask(&status).ok().as_ref()),
        move |what| {
            match what {
                Do::Open => open(&place.here()),
                Do::Copy => copy(&place.everywhere(own_address())),
                Do::End => return ControlFlow::Break(()),
            }
            ControlFlow::Continue(())
        },
    )?;
    Ok(ended)
}

/// What a line of the menu does.
#[derive(Clone, PartialEq)]
enum Do {
    Open,
    Copy,
    End,
}

fn shown(status: Option<&Status>) -> Shown<Do> {
    let now = view(status);
    Shown {
        picture: Picture::draw(SIZE, |x, y| picture(now.light, x, y)),
        over: now.line.clone(),
        menu: vec![
            Line::Text(now.line),
            Line::Gap,
            Line::Does("Open smixer".into(), Do::Open),
            Line::Does("Copy its address".into(), Do::Copy),
            Line::Gap,
            Line::Does("Exit (smixer goes on)".into(), Do::End),
        ],
    }
}
