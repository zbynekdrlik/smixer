//! What the operator's headphones get, for a thread away from the sound: for
//! whoever listens somewhere else.

use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

use rtrb::{Consumer, Producer, RingBuffer};

use crate::shared::Shared;

/// How much sound fits between the two threads.
const RING_MS: usize = 200;

pub(crate) fn ring(rate: u32) -> (Producer<f32>, Consumer<f32>) {
    RingBuffer::new(rate as usize * RING_MS / 1000 * 2)
}

/// The side that listens. It belongs to a thread of its own, which takes the
/// sound many times a second while it is open.
pub struct Ears {
    rate: u32,
    sound: Consumer<f32>,
    shared: Arc<Shared>,
}

impl Ears {
    pub(crate) fn new(rate: u32, sound: Consumer<f32>, shared: Arc<Shared>) -> Self {
        Self {
            rate,
            sound,
            shared,
        }
    }

    #[must_use]
    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Has the sound come, from now on. Until then the mixer does nothing for
    /// it.
    pub fn open(&mut self) {
        // Of the time before.
        self.empty(|_| {});
        self.shared.heard.store(true, Relaxed);
    }

    pub fn close(&mut self) {
        self.shared.heard.store(false, Relaxed);
    }

    /// Gives what came since the last call to `each`, left and right in turn, in
    /// one piece or in two.
    pub fn take(&mut self, each: impl FnMut(&[f32])) {
        self.empty(each);
    }

    /// Frames that were lost because nobody took them in time.
    #[must_use]
    pub fn lost(&self) -> u64 {
        self.shared.unheard.load(Relaxed)
    }

    fn empty(&mut self, each: impl FnMut(&[f32])) {
        let there = self.sound.slots();
        if let Ok(sound) = self.sound.read_chunk(there) {
            let (first, second) = sound.as_slices();
            [first, second]
                .into_iter()
                .filter(|it| !it.is_empty())
                .for_each(each);
            sound.commit_all();
        }
    }
}

impl Drop for Ears {
    fn drop(&mut self) {
        self.close();
    }
}
