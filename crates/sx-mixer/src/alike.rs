//! The headphones hear a sound before its devices and behind them equally loud:
//! what is louder always seems better, also when it is not.

use std::collections::VecDeque;

use sx_engine::Loud;

/// The difference is the middle of what was heard in so many looks: ten
/// seconds.
const LOOKS: usize = 150;

/// By how many LU the devices make each sound louder: of all strips, and then
/// of all submasters.
#[derive(Default)]
pub struct Alike(Vec<VecDeque<f64>>);

impl Alike {
    /// The loudness of all sounds before their devices and behind them.
    pub fn look(&mut self, sounds: impl Iterator<Item = [Loud; 2]>) {
        for (nth, [before, behind]) in sounds.enumerate() {
            if self.0.len() == nth {
                self.0.push(VecDeque::with_capacity(LOOKS));
            }
            // In a pause it stays as it was.
            if let (Some(before), Some(behind)) = (before.voice, behind.voice) {
                let lately = &mut self.0[nth];
                if lately.len() == LOOKS {
                    lately.pop_front();
                }
                lately.push_back(behind - before);
            }
        }
    }

    /// What the headphones need, in dB: the louder one of the two comes down.
    pub fn level_db(&self, nth: usize, is_behind: bool) -> f64 {
        let mut lately: Vec<f64> = self.0.get(nth).into_iter().flatten().copied().collect();
        lately.sort_by(f64::total_cmp);
        let louder = lately.get(lately.len() / 2).copied().unwrap_or_default();
        (if is_behind { -louder } else { louder }).min(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loud(voice: f64) -> Loud {
        Loud {
            voice: Some(voice),
            ..Loud::default()
        }
    }

    #[test]
    fn the_louder_one_comes_down_to_the_other() {
        let mut alike = Alike::default();
        assert_eq!(alike.level_db(1, true), 0.0);
        let sounds = [
            [loud(-20.0), loud(-23.0)],
            [loud(-30.0), loud(-21.0)],
            [loud(-20.0), Loud::default()],
        ];
        for _ in 0..3 {
            alike.look(sounds.into_iter());
        }
        let level = |nth| [false, true].map(|behind| alike.level_db(nth, behind));
        assert_eq!(level(0), [-3.0, 0.0]);
        assert_eq!(level(1), [0.0, -9.0]);
        assert_eq!(level(2), [0.0, 0.0]);
    }

    #[test]
    fn it_goes_by_the_last_ten_seconds() {
        let mut alike = Alike::default();
        let mut look = |louder: f64, times: usize| {
            for _ in 0..times {
                alike.look([[loud(-20.0), loud(-20.0 + louder)]].into_iter());
            }
            -alike.level_db(0, true)
        };
        assert_eq!(look(2.0, 150), 2.0);
        // A moment does not move it, nor does a pause.
        assert_eq!(look(8.0, 74), 2.0);
        assert_eq!(look(8.0, 1), 8.0);
        assert_eq!(look(4.0, 74), 8.0);
        assert_eq!(look(4.0, 2), 4.0);
    }
}
