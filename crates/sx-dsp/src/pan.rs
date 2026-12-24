//! The pan law.

use core::f64::consts::{FRAC_PI_4, SQRT_2};

/// The gains of the left and the right side for `pan` from -1 (left) to 1
/// (right). As in Ableton Live: constant power, nothing changed in the
/// middle, 3 dB more on a side that has it all.
#[must_use]
pub fn pan(pan: f64) -> (f64, f64) {
    if pan == 0.0 || pan.is_nan() {
        return (1.0, 1.0);
    }
    let angle = (pan.clamp(-1.0, 1.0) + 1.0) * FRAC_PI_4;
    (SQRT_2 * angle.cos(), SQRT_2 * angle.sin())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_middle_changes_nothing() {
        assert_eq!(pan(0.0), (1.0, 1.0));
        assert_eq!(pan(-0.0), (1.0, 1.0));
        assert_eq!(pan(f64::NAN), (1.0, 1.0));
    }

    #[test]
    fn a_side_gets_three_decibels_more_and_the_other_nothing() {
        for (at, full, empty) in [
            (-1.0, pan(-1.0).0, pan(-1.0).1),
            (1.0, pan(1.0).1, pan(1.0).0),
        ] {
            assert!((full - SQRT_2).abs() < 1e-12, "{at}: {full}");
            assert!(empty.abs() < 1e-12, "{at}: {empty}");
        }
        assert_eq!(pan(-7.0), pan(-1.0));
        assert_eq!(pan(7.0), pan(1.0));
    }

    #[test]
    fn the_power_stays_and_the_sides_mirror() {
        for step in 1..20 {
            let at = f64::from(step) / 20.0;
            let (left, right) = pan(at);
            assert!((left * left + right * right - 2.0).abs() < 1e-12, "{at}");
            assert!(left < 1.0 && right > 1.0, "{at}");
            let mirrored = pan(-at);
            assert!((mirrored.0 - right).abs() < 1e-12 && (mirrored.1 - left).abs() < 1e-12);
        }
    }
}
