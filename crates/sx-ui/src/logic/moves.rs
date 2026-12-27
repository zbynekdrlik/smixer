//! What is asked for only when every value that is being set has arrived.
//!
//! A fader sends a value when the one before it is answered: the last one of a
//! move goes out after the finger is gone. What concerns the whole move, or
//! all that is set, has to come after it, and one such thing after the other.

use std::collections::VecDeque;

/// The values on their way to the engine, and what waits for them.
#[derive(Debug)]
pub struct Moves<T> {
    on_the_way: usize,
    waits: VecDeque<T>,
}

impl<T> Default for Moves<T> {
    fn default() -> Self {
        Self {
            on_the_way: 0,
            waits: VecDeque::new(),
        }
    }
}

impl<T> Moves<T> {
    /// A value goes out.
    pub fn begin(&mut self) {
        self.on_the_way += 1;
    }

    /// One of them was answered, and the next of the same move, if there is one,
    /// has begun.
    pub fn end(&mut self) {
        self.on_the_way = self.on_the_way.saturating_sub(1);
    }

    /// `next` is to be asked.
    pub fn after(&mut self, next: T) {
        self.waits.push_back(next);
    }

    /// What is to be asked now. It may be on the way itself then, and the one
    /// behind it waits for its answer.
    #[must_use]
    pub fn ready(&mut self) -> Option<T> {
        if self.on_the_way > 0 {
            return None;
        }
        self.waits.pop_front()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_concerns_all_of_a_move_comes_after_its_last_value() {
        let mut moves = Moves::default();
        moves.after("save");
        assert_eq!(moves.ready(), Some("save"));
        assert_eq!(moves.ready(), None);
        moves.begin();
        moves.after("undo");
        // The next value of the move, and one of another fader.
        moves.begin();
        moves.begin();
        moves.after("save");
        for _ in 0..3 {
            assert_eq!(moves.ready(), None);
            moves.end();
        }
        assert_eq!(moves.ready(), Some("undo"));
        // That one is on its way now, and the other waits for its answer.
        moves.begin();
        assert_eq!(moves.ready(), None);
        moves.end();
        assert_eq!(moves.ready(), Some("save"));
        assert_eq!(moves.ready(), None);
        // More answers than questions change nothing.
        moves.end();
        moves.begin();
        moves.after("undo");
        assert_eq!(moves.ready(), None);
    }
}
