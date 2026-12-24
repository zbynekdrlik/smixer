//! What the sound thread knows of each receive channel.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(doc)]
use dlink::Process;

/// How each receive channel's sound came in. Read in the processor's
/// [`Process::process`], it is that block's; only a delay that changed in the
/// microseconds between the block's read and this note is told one block early.
/// Cheap to clone; reading neither allocates nor waits.
#[derive(Debug, Clone)]
pub(crate) struct Arrivals(Arc<[Arrival]>);

#[derive(Debug)]
struct Arrival {
    later: AtomicU64,
    missing: AtomicU64,
    quiet: AtomicU64,
}

impl Arrival {
    /// Of a channel from which nothing has ever come.
    fn none() -> Arrival {
        Arrival {
            later: AtomicU64::new(0),
            missing: AtomicU64::new(0),
            quiet: AtomicU64::new(u64::MAX),
        }
    }
}

impl Arrivals {
    pub(crate) fn new(channels: usize) -> Arrivals {
        Arrivals((0..channels).map(|_| Arrival::none()).collect())
    }

    fn get(&self, channel: usize, of: fn(&Arrival) -> &AtomicU64) -> u64 {
        self.0
            .get(channel)
            .map_or(0, |arrival| of(arrival).load(Ordering::Relaxed))
    }

    /// The frames by which `channel`'s sound in this block is older than the
    /// block's start ([`NetworkTime::later`](super::NetworkTime::later)).
    pub(crate) fn later(&self, channel: usize) -> u64 {
        self.get(channel, |arrival| &arrival.later)
    }

    /// The frames of this block that did not come and are silence: all of them
    /// without a flow.
    pub(crate) fn missing(&self, channel: usize) -> u64 {
        self.get(channel, |arrival| &arrival.missing)
    }

    /// The frames since something last came, up to this block's end; `u64::MAX`
    /// when nothing ever did.
    pub(crate) fn quiet(&self, channel: usize) -> u64 {
        self.get(channel, |arrival| &arrival.quiet)
    }

    /// Notes one block of `frames`, of which `missing` did not come. Only the
    /// sound thread does.
    pub(crate) fn note(&self, channel: usize, frames: u64, later: u64, missing: u64) {
        let Some(arrival) = self.0.get(channel) else {
            return;
        };
        arrival.later.store(later, Ordering::Relaxed);
        arrival.missing.store(missing, Ordering::Relaxed);
        let quiet = if missing < frames {
            0
        } else {
            self.quiet(channel).saturating_add(frames)
        };
        arrival.quiet.store(quiet, Ordering::Relaxed);
    }
}
