//! The picture of a group's sound by frequency, before its devices and behind
//! them.

use sx_proto::{BAND_1_KHZ, BANDS_AN_OCTAVE, SpectrumValues};

use super::input::number;
use super::master::from_above;

/// The levels at the lower and the upper edge of the picture, in dB: each band
/// of a full sound is some 15 to 20 dB softer than all of it.
pub const EDGES: (f64, f64) = (-72.0, -12.0);

/// Where a level lies in the picture, in percent from above.
#[must_use]
pub fn height(db: f64) -> f64 {
    from_above(db, EDGES)
}

/// The middle of a band, in Hz.
fn middle(band: usize) -> f64 {
    1_000.0 * ((band as f64 - BAND_1_KHZ) / BANDS_AN_OCTAVE).exp2()
}

/// Where a frequency lies in a picture of so many bands, in percent from the
/// left.
#[must_use]
pub fn across(hertz: f64, bands: usize) -> f64 {
    let band = (hertz / 1_000.0).log2() * BANDS_AN_OCTAVE + BAND_1_KHZ;
    band / bands.saturating_sub(1).max(1) as f64 * 100.0
}

/// The line through the levels, for a picture of 100 by 100.
#[must_use]
pub fn line(levels: &[f32]) -> String {
    let mut line = String::new();
    for (band, level) in levels.iter().enumerate() {
        let step = if band == 0 { "M" } else { "L" };
        let x = across(middle(band), levels.len());
        line += &format!("{step}{x:.2},{:.2} ", height(f64::from(*level)));
    }
    line
}

/// What the lines say at `at`, from 0 at the left to 1 at the right.
#[must_use]
pub fn says(spectrum: &SpectrumValues, at: f64) -> Option<String> {
    let last = spectrum.before.len().checked_sub(1)?;
    let band = (at.clamp(0.0, 1.0) * last as f64).round() as usize;
    let level = |side: &[f32]| Some(number(f64::from(*side.get(band)?)));
    let (before, behind) = (level(&spectrum.before)?, level(&spectrum.behind)?);
    let hertz = middle(band);
    let hertz = if hertz < 1_000.0 {
        format!("{hertz:.0} Hz")
    } else {
        format!("{:.1} kHz", hertz / 1_000.0)
    };
    Some(format!("{hertz}: pred {before}, po {behind} dB"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spectrum_is_a_line_from_low_to_high() {
        assert_eq!(line(&[]), "");
        assert_eq!(
            line(&[-12.0, -42.0, -120.0]),
            "M0.00,0.00 L50.00,50.00 L100.00,100.00 "
        );
        let places = [31.25, 1_000.0, 16_000.0].map(|hertz| across(hertz, 57));
        assert_eq!(places.map(f64::round), [0.0, 54.0, 96.0]);
        assert!(across(1_000.0, 0).is_finite() && across(1_000.0, 1).is_finite());
    }

    #[test]
    fn it_says_the_levels_where_somebody_points() {
        let mut spectrum = SpectrumValues {
            of: 0,
            before: (0..57_u8).map(|band| -f32::from(band)).collect(),
            behind: (0..57_u8).map(|band| -f32::from(band) - 0.5).collect(),
        };
        let said = |at| says(&spectrum, at).unwrap();
        assert_eq!(said(-1.0), "31 Hz: pred 0.0, po \u{2212}0.5 dB");
        assert_eq!(
            said(24.4 / 56.0),
            "500 Hz: pred \u{2212}24.0, po \u{2212}24.5 dB"
        );
        assert_eq!(
            said(30.0 / 56.0),
            "1.0 kHz: pred \u{2212}30.0, po \u{2212}30.5 dB"
        );
        assert_eq!(said(2.0), "20.2 kHz: pred \u{2212}56.0, po \u{2212}56.5 dB");
        spectrum.behind.pop();
        assert_eq!(says(&spectrum, 1.0), None);
        assert_eq!(says(&SpectrumValues::default(), 0.0), None);
    }
}
