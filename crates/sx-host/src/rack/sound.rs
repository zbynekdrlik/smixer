//! The engine's half of a chain in a rack that the sound runs through.

use std::io::Write;
use std::process::ChildStdin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use super::ring::Ring;
use crate::gather::Single;
use crate::live::AHEAD;
use crate::way::{Answer, Came, Shared};

/// What the sound's half has seen, over all racks.
#[derive(Default)]
pub(crate) struct Counts {
    /// Quanta that were to be handed over.
    pub(crate) quanta: AtomicU64,
    /// Those that did not come back in time.
    pub(crate) missed: AtomicU64,
}

/// The way to one rack.
pub(crate) struct Link {
    ring: Ring,
    /// Its standard input: one byte for each quantum.
    bell: ChildStdin,
    /// The number of the last quantum.
    last: u64,
}

impl Link {
    pub(crate) fn new(ring: Ring, bell: ChildStdin) -> Self {
        Self {
            ring,
            bell,
            last: 0,
        }
    }
}

/// Where the way to a new rack waits for the sound, and the one to the old rack
/// for somebody who may close its files.
#[derive(Default)]
struct Slot {
    new: Option<Box<Link>>,
    old: Option<Box<Link>>,
}

/// The sound's half. It gets the way to another rack when that takes the place
/// of one that ended.
pub(crate) struct Far {
    link: Option<Box<Link>>,
    slot: Arc<Mutex<Slot>>,
    shared: Arc<Shared>,
    counts: Arc<Counts>,
    latency: usize,
}

/// Hands the way to a new rack to the sound's half.
pub(crate) struct Links(Arc<Mutex<Slot>>);

impl Links {
    pub(crate) fn hand_over(&self, link: Link) {
        let link = Some(Box::new(link));
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let before = (slot.old.take(), std::mem::replace(&mut slot.new, link));
        drop(slot);
        // Not under the lock: it closes files.
        drop(before);
    }
}

impl Far {
    pub(crate) fn new(link: Link, shared: Arc<Shared>, counts: Arc<Counts>) -> (Self, Links) {
        let slot = Arc::new(Mutex::new(Slot::default()));
        let latency = shared.latency.load(Ordering::Relaxed);
        let far = Self {
            link: Some(Box::new(link)),
            slot: Arc::clone(&slot),
            shared,
            counts,
            latency,
        };
        (far, Links(slot))
    }

    pub(crate) fn next(&mut self, coming: &Single, played: &mut Single) -> Answer {
        self.counts.quanta.fetch_add(1, Ordering::Relaxed);
        // The sound does not wait for the lock. Who has it holds it for a moment,
        // and the next quantum finds what is there.
        if let Ok(mut slot) = self.slot.try_lock()
            && let Some(link) = slot.new.take()
        {
            slot.old = self.link.replace(link);
        }
        // The way to a new rack comes before this is taken back.
        let there = !self.shared.unsettled.load(Ordering::Acquire);
        let Some(link) = self.link.as_mut().filter(|_| there) else {
            return self.answer(Came::Nothing, false);
        };
        link.last += 1;
        let last = link.last;
        // Without room it is not rung for either, so that there are never more
        // bytes on the way than quanta, and writing one does not wait.
        if link.ring.hand(last, coming) && link.bell.write(&[1]).is_err() {
            return self.answer(Came::Nothing, false);
        }
        let Some(of) = last.checked_sub(AHEAD as u64).filter(|of| *of > 0) else {
            self.latency = self.shared.latency.load(Ordering::Acquire);
            played.iter_mut().for_each(|channel| channel.fill(0.0));
            return self.answer(Came::NotYet, true);
        };
        let Some(answer) = link.ring.take(of, played) else {
            self.counts.missed.fetch_add(1, Ordering::Relaxed);
            return self.answer(Came::Late, true);
        };
        if answer.came == Came::Late {
            self.counts.missed.fetch_add(1, Ordering::Relaxed);
        }
        self.latency = answer.latency;
        answer
    }

    fn answer(&self, came: Came, settled: bool) -> Answer {
        Answer {
            came,
            settled,
            latency: self.latency,
        }
    }
}
