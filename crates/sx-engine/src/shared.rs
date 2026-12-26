//! What the sound thread tells the others: numbers in atomics, so that nobody
//! waits for anybody.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering::Relaxed};

/// The highest level since it was last read, for both sides.
#[derive(Debug, Default)]
pub(crate) struct Peak([AtomicU32; 2]);

impl Peak {
    pub fn add(&self, sides: [f64; 2]) {
        for (kept, new) in self.0.iter().zip(sides) {
            // For numbers that are not negative, the order of the bits is the
            // order of the values.
            kept.fetch_max((new.abs() as f32).to_bits(), Relaxed);
        }
    }

    pub fn take(&self) -> [f64; 2] {
        [&self.0[0], &self.0[1]].map(|kept| f64::from(f32::from_bits(kept.swap(0, Relaxed))))
    }
}

/// A gain that only keeps the lowest one since it was last read.
#[derive(Debug)]
pub(crate) struct Lowest(AtomicU32);

impl Default for Lowest {
    fn default() -> Self {
        Self(AtomicU32::new(1.0_f32.to_bits()))
    }
}

impl Lowest {
    pub fn add(&self, gain: f64) {
        self.0.fetch_min((gain as f32).to_bits(), Relaxed);
    }

    pub fn take(&self) -> f64 {
        f64::from(f32::from_bits(self.0.swap(1.0_f32.to_bits(), Relaxed)))
    }
}

/// A sum that only the sound thread adds to.
#[derive(Debug, Default)]
pub(crate) struct Sum(AtomicU64);

impl Sum {
    pub fn add(&self, more: f64) {
        self.0.store((self.get() + more).to_bits(), Relaxed);
    }

    pub fn get(&self) -> f64 {
        f64::from_bits(self.0.load(Relaxed))
    }
}

/// The sound at an insert.
#[derive(Debug, Default)]
pub(crate) struct InsertShared {
    pub before: Peak,
    pub behind: Peak,
    /// The squares of all samples so far, before it and behind it.
    pub energy: [Sum; 2],
    /// The lowest gain of a device of ours.
    pub lowest: Arc<Lowest>,
}

#[derive(Debug, Default)]
pub(crate) struct SourceShared {
    pub peak: Peak,
    pub inserts: Vec<InsertShared>,
    /// Frames its inserts add.
    pub latency: AtomicI64,
}

/// The levels of a sound before its fader and after it.
#[derive(Debug, Default)]
pub(crate) struct Levels {
    pub before: Peak,
    pub after: Peak,
}

#[derive(Debug, Default)]
pub(crate) struct StripShared {
    pub levels: Levels,
    pub inserts: Vec<InsertShared>,
    /// Frames its own inserts add.
    pub latency: AtomicI64,
    pub sources: Vec<SourceShared>,
}

#[derive(Debug, Default)]
pub(crate) struct SubmasterShared {
    pub levels: Levels,
    pub inserts: Vec<InsertShared>,
    /// Frames its inserts add.
    pub latency: AtomicI64,
}

#[derive(Debug, Default)]
pub(crate) struct Shared {
    pub strips: Vec<StripShared>,
    pub submasters: Vec<SubmasterShared>,
    pub stream: Peak,
    pub limiter: Lowest,
    pub blocks: AtomicU64,
    /// The media time of the next block; 0 before the first one.
    pub time: AtomicU64,
    pub lost_frames: AtomicU64,
    pub restarts: AtomicU64,
    pub broken: AtomicU64,
    pub unmeasured: AtomicU64,
    /// Whether somebody takes the headphones' sound on another thread.
    pub heard: AtomicBool,
    /// Frames that whoever takes it was too slow for.
    pub unheard: AtomicU64,
}

impl Shared {
    pub fn count(counter: &AtomicU64, more: u64) {
        counter.fetch_add(more, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_peak_is_kept_until_it_is_read() {
        let peak = Peak::default();
        peak.add([0.5, -0.25]);
        peak.add([-0.75, 0.125]);
        assert_eq!(peak.take(), [0.75, 0.25]);
        assert_eq!(peak.take(), [0.0, 0.0]);
    }

    #[test]
    fn a_sum_only_grows() {
        let sum = Sum::default();
        sum.add(0.25);
        sum.add(2.0);
        assert_eq!([sum.get(), sum.get()], [2.25; 2]);
    }

    #[test]
    fn the_lowest_gain_is_kept_until_it_is_read() {
        let lowest = Lowest::default();
        assert_eq!(lowest.take(), 1.0);
        lowest.add(0.5);
        lowest.add(0.75);
        assert_eq!(lowest.take(), 0.5);
        assert_eq!(lowest.take(), 1.0);
    }
}
