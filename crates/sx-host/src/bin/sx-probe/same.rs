//! Whether plug-ins whose settings nobody touched save the same ones again: by
//! that the mixer knows whether something was changed.

use std::error::Error;
use std::path::PathBuf;

use clap::Args;
use sx_host::{Chain, SavedState};

use crate::ChainArgs;

#[derive(Args)]
pub struct SameArgs {
    #[command(flatten)]
    chain: ChainArgs,
    /// A stereo WAV file to run through them in between
    #[arg(long, requires = "output")]
    input: Option<PathBuf>,
    /// Where what comes out of them is written
    #[arg(long, requires = "input")]
    output: Option<PathBuf>,
    /// Open and close the window of each in between
    #[arg(long)]
    window: bool,
}

fn states(chain: &mut Chain, count: usize) -> Result<Vec<Vec<u8>>, Box<dyn Error>> {
    let states = (0..count).map(|slot| Ok(chain.state(slot)?));
    states.collect()
}

/// How `now` differs from `before`, in words.
fn compared(before: &[u8], now: &[u8]) -> String {
    if before == now {
        return "the same".into();
    }
    let other = before.iter().zip(now).filter(|(a, b)| a != b).count();
    let first = before.iter().zip(now).position(|(a, b)| a != b);
    let first = first.unwrap_or(before.len().min(now.len()));
    format!(
        "OTHERS: {} bytes and {}, {other} of them other ones, the first at {first}",
        before.len(),
        now.len()
    )
}

pub fn run(args: &SameArgs) -> Result<(), Box<dyn Error>> {
    let (mut chain, mut plugins) = args.chain.open()?;
    let count = plugins.len();
    let first = states(&mut chain, count)?;
    if let (Some(input), Some(output)) = (&args.input, &args.output) {
        chain.render(input, output)?;
    }
    if args.window {
        for slot in 0..count {
            chain.open_window(slot)?;
            chain.close_window(slot)?;
        }
    }
    let again = states(&mut chain, count)?;
    drop(chain);
    for (plugin, state) in plugins.iter_mut().zip(&first) {
        plugin.state = Some(SavedState::raw(state.clone()));
    }
    let mut other = args.chain.start(&plugins)?;
    let anew = states(&mut other, count)?;
    for (slot, first) in first.iter().enumerate() {
        println!(
            "  plug-in {slot}: saved again {}",
            compared(first, &again[slot])
        );
        println!(
            "  plug-in {slot}: from a new one {}",
            compared(first, &anew[slot])
        );
    }
    Ok(())
}
