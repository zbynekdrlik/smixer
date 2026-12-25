//! What the sound thread tells the others: numbers in atomics, so that nobody
//! waits for anybody.

use std::sync::atomic::{AtomicI64, AtomicU32, AtomicU64, Ordering::Relaxed};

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

#[derive(Debug)]
pub(crate) struct SourceShared {
    pub peak: Peak,
    /// Frames of the total delay that nothing else on the source's path needs:
    /// what is left for its lateness and its wait.
    pub room: AtomicI64,
}

impl SourceShared {
    pub fn new(room: i64) -> Self {
        Self {
            peak: Peak::default(),
            room: AtomicI64::new(room),
        }
    }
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
    /// Frames its sound is held behind its fader.
    pub held: AtomicI64,
    pub sources: Vec<SourceShared>,
}

#[derive(Debug, Default)]
pub(crate) struct Shared {
    pub strips: Vec<StripShared>,
    pub submasters: Vec<Levels>,
    pub stream: Peak,
    pub limiter: Lowest,
    pub blocks: AtomicU64,
    pub lost_frames: AtomicU64,
    pub restarts: AtomicU64,
    pub broken: AtomicU64,
    pub unmeasured: AtomicU64,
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
    fn the_lowest_gain_is_kept_until_it_is_read() {
        let lowest = Lowest::default();
        assert_eq!(lowest.take(), 1.0);
        lowest.add(0.5);
        lowest.add(0.75);
        assert_eq!(lowest.take(), 0.5);
        assert_eq!(lowest.take(), 1.0);
    }
}
