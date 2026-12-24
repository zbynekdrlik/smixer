//! Where a block's sound goes in the files. One frame number means the same
//! moment in every file of a recording; what is missing is silence there.

use serde::{Deserialize, Serialize};

/// A gap in the media time longer than this is not filled with silence: the
/// clock got another time base, or was away for long. The time line then goes
/// on in a new [`Stretch`], so a clock that jumps by days does not fill the
/// disk. In seconds.
pub const LONGEST_HOLE: u64 = 10;

/// A part of the recording in which media time and frame number run together:
/// the frame `frame + n` has the media time `media + n`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stretch {
    pub frame: u64,
    /// In frames at the recording's rate since the media clock's zero.
    pub media: u64,
}

/// The media times of the blocks so far.
#[derive(Debug)]
pub struct TimeLine {
    longest_hole: u64,
    stretches: Vec<Stretch>,
    /// The media time the next block has when nothing is missing.
    next: u64,
}

/// How a block follows the one before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Follows {
    /// At once.
    Directly,
    /// Blocks are missing in front of it.
    AfterHole,
    /// It is the first, or its media time went back or far ahead: a new
    /// stretch starts with it.
    Anew,
}

impl TimeLine {
    pub fn new(rate: u32) -> TimeLine {
        TimeLine {
            longest_hole: LONGEST_HOLE * u64::from(rate),
            stretches: Vec::new(),
            next: 0,
        }
    }

    /// Takes the block of `frames` that starts at the media time `start`;
    /// `written` is where the longest file ends, and a new stretch begins.
    pub fn take(&mut self, start: u64, frames: u64, written: u64) -> Follows {
        let follows = if self.stretches.is_empty()
            || start < self.next
            || start - self.next > self.longest_hole
        {
            self.stretches.push(Stretch {
                frame: written,
                media: start,
            });
            Follows::Anew
        } else if start > self.next {
            Follows::AfterHole
        } else {
            Follows::Directly
        };
        self.next = start.saturating_add(frames);
        follows
    }

    /// The frame number of the media time `media`, in the stretch of the block
    /// taken last. Before the recording's first frame it is negative.
    pub fn frame(&self, media: u64) -> i64 {
        let Some(stretch) = self.stretches.last() else {
            return 0;
        };
        stretch
            .frame
            .cast_signed()
            .wrapping_add(media.cast_signed())
            .wrapping_sub(stretch.media.cast_signed())
    }

    pub fn stretches(&self) -> &[Stretch] {
        &self.stretches
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 1000;

    #[test]
    fn blocks_in_a_row_are_one_stretch() {
        let mut line = TimeLine::new(RATE);
        assert_eq!(line.take(5000, 100, 0), Follows::Anew);
        assert_eq!(line.take(5100, 100, 100), Follows::Directly);
        assert_eq!(line.frame(5100), 100);
        assert_eq!(line.frame(4990), -10);
        assert_eq!(
            line.stretches(),
            [Stretch {
                frame: 0,
                media: 5000
            }]
        );
    }

    #[test]
    fn a_hole_moves_what_comes_after_it() {
        let mut line = TimeLine::new(RATE);
        line.take(5000, 100, 0);
        assert_eq!(line.take(15_100, 100, 100), Follows::AfterHole);
        assert_eq!(line.frame(15_100), 10_100);
        assert_eq!(line.stretches().len(), 1);
    }

    #[test]
    fn a_step_back_and_one_far_ahead_start_anew_at_the_files_end() {
        let mut line = TimeLine::new(RATE);
        line.take(5000, 100, 0);
        assert_eq!(line.take(5099, 100, 100), Follows::Anew);
        assert_eq!(line.frame(5099), 100);
        assert_eq!(line.take(15_200, 100, 200), Follows::Anew);
        assert_eq!(line.frame(15_200), 200);
        let days = 4_000_000_000_000;
        assert_eq!(line.take(days, 100, 300), Follows::Anew);
        assert_eq!(line.frame(days + 5), 305);
        assert_eq!(line.stretches().len(), 4);
    }
}
