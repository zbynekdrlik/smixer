//! Computes the stream from a recording (`sx-record`), with the site and the
//! settings of the live mixer.

use std::error::Error;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use sx_mixer::SiteFile;
use sx_mixer::render::{OwnLimiter, Plan, Rendered, render};

#[derive(Parser)]
#[command(
    version,
    about = "Mixes a recording as the mixer would have done it live"
)]
struct Cli {
    /// The site file: the mixer, and the channels it receives
    #[arg(long)]
    site: PathBuf,
    /// The recording's folder; it has every channel the site has a source for
    #[arg(long)]
    recording: PathBuf,
    /// The folder for the settings: what the engine keeps in its own, or a copy
    #[arg(long)]
    data: PathBuf,
    /// What was moved during the recording: a line such as
    /// {"second":12.5,"do":"mute","of":{"strip":"voice"},"muted":true} each,
    /// in the order of time; all else stays as it is in the settings
    #[arg(long)]
    moves: Option<PathBuf>,
    /// astack's limiter in the place of a submaster's last plug-in, to be heard
    /// beside it: <submaster>:<gain in front of it, dB>:<its ceiling, dB>
    #[arg(long = "limiter", allow_hyphen_values = true)]
    limiters: Vec<OwnLimiter>,
    /// The folder the two sides of the stream are written into
    #[arg(long)]
    out: PathBuf,
}

fn main() -> ExitCode {
    // The plug-ins run in further processes of this program.
    if let Some(ended) = sx_host::run_if_helper() {
        return ended;
    }
    match run(Cli::parse()) {
        Ok(rendered) => {
            println!("{}", told(&rendered));
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<Rendered, Box<dyn Error>> {
    sx_log::start("render", None)?;
    let site = SiteFile::read(&cli.site)?;
    std::fs::create_dir_all(&cli.out)?;
    let plan = Plan {
        recording: cli.recording,
        data: cli.data,
        moves: cli.moves,
        limiters: cli.limiters,
        out: cli.out,
        application: std::env::current_exe()?,
    };
    let mut percent = 0;
    let rendered = render(&site, &plan, |done, frames| {
        let now = done * 100 / frames.max(1);
        if now >= percent + 10 {
            percent = now;
            eprintln!("{percent} %");
        }
    })?;
    Ok(rendered)
}

fn told(rendered: &Rendered) -> String {
    let level = |value: Option<f64>| value.map_or("nothing".into(), |v| format!("{v:.1}"));
    let files: String = (rendered.files.iter())
        .map(|file| format!("\n  {}", file.display()))
        .collect();
    let silent = match rendered.silent.as_slice() {
        [] => String::new(),
        inputs => format!("\nsilent, nobody sends them: {}", inputs.join(", ")),
    };
    format!(
        "{} frames, {} LUFS, true peak {} dB{files}{silent}",
        rendered.frames,
        level(rendered.loudness.integrated),
        level(rendered.loudness.true_peak),
    )
}

#[cfg(test)]
mod tests {
    use sx_engine::StreamLoud;

    use super::*;

    #[test]
    fn it_tells_how_loud_the_stream_is() {
        let mut rendered = Rendered {
            frames: 96_000,
            files: vec!["Stream L.wav".into(), "Stream R.wav".into()],
            loudness: StreamLoud {
                integrated: Some(-14.04),
                true_peak: Some(-1.26),
                ..StreamLoud::default()
            },
            silent: Vec::new(),
        };
        let files = "\n  Stream L.wav\n  Stream R.wav";
        let loud = format!("96000 frames, -14.0 LUFS, true peak -1.3 dB{files}");
        assert_eq!(told(&rendered), loud);
        rendered.loudness = StreamLoud::default();
        rendered.silent = vec!["Voice 8".into(), "Voice 9".into()];
        let silent = format!(
            "96000 frames, nothing LUFS, true peak nothing dB{files}\n\
             silent, nobody sends them: Voice 8, Voice 9"
        );
        assert_eq!(told(&rendered), silent);
    }
}
