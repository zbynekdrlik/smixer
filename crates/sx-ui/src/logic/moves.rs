//! What is asked for only when every value that is being set has arrived.
//!
//! A fader sends a value when the one before it is answered: the last one of a
//! move goes out after the finger is gone. What concerns the whole move, or
//! all that is set, has to come after it.

/// The values on their way to the engine, and what waits for them.
#[derive(Debug)]
pub struct Moves<T> {
    on_the_way: usize,
    waits: Vec<T>,
}

impl<T> Default for Moves<T> {
    fn default() -> Self {
        Self {
            on_the_way: 0,
            waits: Vec::new(),
        }
    }
}

impl<T> Moves<T> {
    /// A value goes out.
    pub fn begin(&mut self) {
        self.on_the_way += 1;
    }

    /// One of them was answered, and the next of the same move, if there is one,
    /// has begun: what is to be asked now, in its order.
    #[must_use]
    pub fn end(&mut self) -> Vec<T> {
        self.on_the_way = self.on_the_way.saturating_sub(1);
        self.ready()
    }

    /// `next` is to be asked: what is to be asked now.
    #[must_use]
    pub fn after(&mut self, next: T) -> Vec<T> {
        self.waits.push(next);
        self.ready()
    }

    fn ready(&mut self) -> Vec<T> {
        if self.on_the_way > 0 {
            return Vec::new();
        }
        std::mem::take(&mut self.waits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_concerns_all_of_a_move_comes_after_its_last_value() {
        let mut moves = Moves::default();
        assert_eq!(moves.after("save"), ["save"]);
        moves.begin();
        assert!(moves.after("undo").is_empty());
        // The next value of the move, and one of another fader.
        moves.begin();
        moves.begin();
        assert!(moves.end().is_empty() && moves.end().is_empty());
        assert!(moves.after("save").is_empty());
        assert_eq!(moves.end(), ["undo", "save"]);
        assert!(moves.end().is_empty());
        assert_eq!(moves.after("undo"), ["undo"]);
    }
}
