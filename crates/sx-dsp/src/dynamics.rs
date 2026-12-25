//! What the gate and the compressor share: settings in decibels and
//! milliseconds, the look-ahead, and a level that moves in time.

use core::cmp::Ordering;

use crate::ramp::{GAIN_MS, Ramp, samples};

/// A setting that cannot be.
#[derive(Clone, Copy, Debug, PartialEq, thiserror::Error)]
#[error("{what} {value} is not between {from} and {to}")]
pub struct SettingError {
    pub what: &'static str,
    pub value: f64,
    pub from: f64,
    pub to: f64,
}

/// Fails for the first of `settings` (what, value, from, to) out of its range,
/// ends included; not a number always is.
pub(crate) fn check(settings: &[(&'static str, f64, f64, f64)]) -> Result<(), SettingError> {
    for &(what, value, from, to) in settings {
        if !(from..=to).contains(&value) {
            return Err(SettingError {
                what,
                value,
                from,
                to,
            });
        }
    }
    Ok(())
}

/// The gain of `db` decibels.
pub(crate) fn gain(db: f64) -> f64 {
    if db == 0.0 {
        1.0
    } else {
        10_f64.powf(db / 20.0)
    }
}

/// `ms` in frames, to the nearest one.
pub(crate) fn frames(ms: f64, rate: u32) -> usize {
    (ms * f64::from(rate) / 1000.0).round() as usize
}

/// How much of the way is left after one frame when `ms` milliseconds leave
/// about a third of it (one part in e).
pub(crate) fn left_after_a_frame(ms: f64, rate: u32) -> f64 {
    (-1000.0 / (ms * f64::from(rate))).exp()
}

/// A setting that glides to its new value, so that nothing clicks.
pub(crate) fn glide(value: f64, rate: u32) -> Ramp {
    Ramp::new(value, samples(GAIN_MS, f64::from(rate)))
}

/// Whether a device works: switched on or off it glides from one to the other,
/// and remembers the most it lowered the sound.
pub(crate) struct Share {
    on: Ramp,
    lowest: f64,
}

impl Share {
    pub fn new(on: bool, rate: u32) -> Self {
        Self {
            on: glide(f64::from(u8::from(on)), rate),
            lowest: 1.0,
        }
    }

    pub fn set(&mut self, on: bool) {
        self.on.set(f64::from(u8::from(on)));
    }

    /// The gain of this frame when the device lowers the sound by the gain
    /// `lowers` and changes its level by `after` behind that.
    pub fn of(&mut self, lowers: f64, after: f64) -> f64 {
        let on = self.on.tick();
        if on == 0.0 {
            return 1.0;
        }
        if on == 1.0 {
            self.lowest = self.lowest.min(lowers);
            return lowers * after;
        }
        self.lowest = self.lowest.min(1.0 + (lowers - 1.0) * on);
        1.0 + (lowers * after - 1.0) * on
    }

    /// The lowest gain since the last call; one when nothing was lowered.
    pub fn take_lowest(&mut self) -> f64 {
        core::mem::replace(&mut self.lowest, 1.0)
    }
}

/// A change of level in dB, that goes up and down at its own speeds.
pub(crate) struct Level {
    db: f64,
    gain: f64,
    up: f64,
    down: f64,
}

/// The way is done when less than half of this part of a dB is left.
const FINEST: f64 = 1e6;

impl Level {
    pub fn new(up_ms: f64, down_ms: f64, rate: u32, db: f64) -> Self {
        Self {
            db,
            gain: gain(db),
            up: left_after_a_frame(up_ms, rate),
            down: left_after_a_frame(down_ms, rate),
        }
    }

    /// Goes on from where it is at other speeds.
    pub fn set_speeds(&mut self, up_ms: f64, down_ms: f64, rate: u32) {
        self.up = left_after_a_frame(up_ms, rate);
        self.down = left_after_a_frame(down_ms, rate);
    }

    /// Moves for one frame towards `to` dB; gives the gain of this frame. At
    /// rest at 0 dB that is exactly one.
    pub fn towards(&mut self, to: f64) -> f64 {
        let left = match to.partial_cmp(&self.db) {
            Some(Ordering::Greater) => self.up,
            Some(Ordering::Less) => self.down,
            _ => return self.gain,
        };
        let rest = (self.db - to) * left;
        self.db = if (rest * FINEST).round() == 0.0 {
            to
        } else {
            to + rest
        };
        self.gain = gain(self.db);
        self.gain
    }
}

/// Sound that waits a fixed number of frames, so that a level can move before
/// the sound that asks for it is heard.
pub(crate) struct Ahead {
    waiting: Box<[(f64, f64)]>,
    at: usize,
}

impl Ahead {
    pub fn new(frames: usize) -> Self {
        Self {
            waiting: vec![(0.0, 0.0); frames].into(),
            at: 0,
        }
    }

    pub fn frames(&self) -> usize {
        self.waiting.len()
    }

    /// Forgets the sound that waits.
    pub fn clear(&mut self) {
        self.waiting.fill((0.0, 0.0));
    }

    /// Takes a frame and gives the one it lets out.
    pub fn next(&mut self, frame: (f64, f64)) -> (f64, f64) {
        let Some(slot) = self.waiting.get_mut(self.at) else {
            return frame;
        };
        let out = core::mem::replace(slot, frame);
        self.at += 1;
        if self.at == self.waiting.len() {
            self.at = 0;
        }
        out
    }
}

/// The lowest of the last values, however many: each costs the same.
pub(crate) struct Lowest {
    /// Values that may still become the lowest, in rising order, each with the
    /// count of its frame; a ring from `head` on.
    waiting: Box<[(u64, f64)]>,
    head: usize,
    len: usize,
    count: u64,
}

impl Lowest {
    /// Of the last `window` values, at least one.
    pub fn new(window: usize) -> Self {
        Self {
            waiting: vec![(0, 0.0); window.max(1)].into(),
            head: 0,
            len: 0,
            count: 0,
        }
    }

    fn place(&self, nth: usize) -> usize {
        let place = self.head + nth;
        place.checked_sub(self.waiting.len()).unwrap_or(place)
    }

    /// Takes the newest value and gives the lowest of the window.
    pub fn next(&mut self, value: f64) -> f64 {
        let window = self.waiting.len();
        let first = self.waiting.get(self.head);
        if first.is_some_and(|(at, _)| at + window as u64 <= self.count) {
            self.head = self.place(1);
            self.len -= 1;
        }
        while let Some(last) = self.len.checked_sub(1) {
            let last_value = self.waiting.get(self.place(last)).map(|(_, v)| v);
            if last_value.and_then(|v| v.partial_cmp(&value)) == Some(Ordering::Less) {
                break;
            }
            self.len = last;
        }
        let place = self.place(self.len);
        if let Some(slot) = self.waiting.get_mut(place) {
            *slot = (self.count, value);
            self.len += 1;
        }
        self.count += 1;
        self.waiting.get(self.head).map_or(value, |(_, v)| *v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setting_out_of_range_is_named() {
        let all = [
            ("an attack (ms) of", 0.0, 0.0, 1.0),
            ("a hold (ms) of", 2.5, 0.0, 2.0),
        ];
        assert_eq!(check(&all[..1]), Ok(()));
        let error = check(&all).unwrap_err();
        assert_eq!(
            error.to_string(),
            "a hold (ms) of 2.5 is not between 0 and 2"
        );
        assert!(check(&[("x", f64::NAN, 0.0, 1.0)]).is_err());
        assert!(check(&[("x", 1.0, 0.0, 1.0)]).is_ok());
    }

    #[test]
    fn sound_waits_as_long_as_it_should() {
        for wait in [0, 1, 5] {
            let mut ahead = Ahead::new(wait);
            assert_eq!(ahead.frames(), wait);
            for k in 0..20 {
                let due = k as f64 - wait as f64;
                let due = if due < 0.0 { 0.0 } else { due + 1.0 };
                assert_eq!(ahead.next((k as f64 + 1.0, -(k as f64) - 1.0)), (due, -due));
            }
        }
    }

    #[test]
    fn the_lowest_of_the_last_values_is_found() {
        let values: Vec<f64> = (0..3_000_u32)
            .map(|k| f64::from(k * 7_919 % 1_009))
            .collect();
        for window in [1, 2, 7, 145] {
            let mut lowest = Lowest::new(window);
            for (at, value) in values.iter().enumerate() {
                let last = &values[(at + 1).saturating_sub(window)..=at];
                let wanted = last.iter().copied().fold(f64::INFINITY, f64::min);
                assert_eq!(lowest.next(*value), wanted, "window {window} at {at}");
            }
        }
    }

    #[test]
    fn a_level_goes_a_part_in_e_of_the_way_in_its_time_and_arrives() {
        let mut level = Level::new(2.0, 10.0, 96_000, 0.0);
        let mut last = 1.0;
        for _ in 0..960 {
            last = level.towards(-20.0);
        }
        let left = 20.0 * (-1.0_f64).exp();
        assert!((20.0 * last.log10() + 20.0 - left).abs() < 1e-9);
        for _ in 0..20_000 {
            last = level.towards(-20.0);
        }
        assert_eq!(last, 0.1);
        for _ in 0..192 {
            last = level.towards(0.0);
        }
        assert!((20.0 * last.log10() + left).abs() < 1e-9);
        for _ in 0..5_000 {
            last = level.towards(0.0);
        }
        assert_eq!(last, 1.0);
    }

    #[test]
    fn a_share_goes_out_from_all_that_the_device_does() {
        let mut share = Share::new(true, 96_000);
        assert_eq!(share.of(0.5, 4.0), 2.0);
        share.set(false);
        let mut last = 2.0;
        while last != 1.0 {
            let now = share.of(0.5, 4.0);
            assert!((1.0..last).contains(&now), "{now} after {last}");
            last = now;
        }
        assert_eq!(share.take_lowest(), 0.5);
        assert_eq!(share.of(0.5, 4.0), 1.0);
        assert_eq!(share.take_lowest(), 1.0);
    }
}
