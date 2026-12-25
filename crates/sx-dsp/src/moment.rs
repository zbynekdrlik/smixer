//! What changes at one moment of the stream, in whatever place it is done: the
//! sound that a trim changes now is in the stream only after the plug-ins behind
//! it, so whoever changes both at once has to change the plug-ins later.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Nothing waits longer, in frames: a moment farther away is one of before the
/// media time was set back.
const LONGEST: u64 = 2_000_000;

/// Whether the moment `at` has come for sound that is in the stream at the media
/// time `heard`. The moment 0 always has.
#[must_use]
pub const fn is_due(at: u64, heard: u64) -> bool {
    match at.checked_sub(heard) {
        Some(left) => left == 0 || left > LONGEST,
        None => true,
    }
}

/// One of two, chosen on one thread, that the sound thread follows from a moment
/// on.
#[derive(Debug, Default)]
pub struct Choice(AtomicU64);

impl Choice {
    /// Has the second one chosen, or the first one, from the moment `at` on.
    pub fn set(&self, second: bool, at: u64) {
        self.0.store((at << 1) + u64::from(second), Relaxed);
    }

    /// What was chosen last, whether or not its moment has come.
    #[must_use]
    pub fn get(&self) -> bool {
        self.0.load(Relaxed) & 1 == 1
    }

    /// The same for sound that is in the stream at `heard`: nothing before its
    /// moment.
    #[must_use]
    pub fn due(&self, heard: u64) -> Option<bool> {
        let chosen = self.0.load(Relaxed);
        is_due(chosen >> 1, heard).then_some(chosen & 1 == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_counts_from_its_moment_on() {
        let choice = Choice::default();
        assert_eq!((choice.get(), choice.due(0)), (false, Some(false)));
        choice.set(true, 0);
        assert_eq!((choice.get(), choice.due(0)), (true, Some(true)));
        choice.set(false, 7_000);
        assert!(!choice.get());
        let due = [0, 6_999, 7_000, 7_001].map(|heard| choice.due(heard));
        assert_eq!(due, [None, None, Some(false), Some(false)]);
    }

    #[test]
    fn a_time_that_was_set_back_holds_nothing_up() {
        let at = 5_000_000;
        assert!(!is_due(at, at - LONGEST));
        assert!(is_due(at, at - LONGEST - 1));
    }
}
