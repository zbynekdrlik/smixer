//! An equaliser: iemmixer's (`iem_dsp::eq`), set by frequency, gain and Q.

use core::f64::consts::LN_2;

use iem_dsp::eq::{BANDS, Band, BandKind, EqParams, Equalizer, FREQ_MAX, FREQ_MIN, response_db};
use serde::{Deserialize, Serialize};

use crate::Insert;
use crate::dynamics::{SettingError, check, gain};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EqualiserSettings {
    #[serde(rename = "band")]
    pub bands: Vec<BandSettings>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BandSettings {
    pub shape: Shape,
    pub hz: f64,
    #[serde(default)]
    pub gain_db: f64,
    /// 0.7071 when nothing else is said: the steepest shelf and cut without a
    /// bump.
    #[serde(default = "flat_q")]
    pub q: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Shape {
    LowCut,
    LowShelf,
    Bell,
    HighShelf,
}

/// The steepest shelf: `iem_dsp` goes no further than a slope of 1.2, whatever
/// it is asked for, and that is a little above this Q.
const SHELF_Q_MAX: f64 = 0.77;

fn flat_q() -> f64 {
    core::f64::consts::FRAC_1_SQRT_2
}

impl BandSettings {
    /// The band as `iem_dsp` takes it: its width in octaves, not its Q.
    fn band(&self) -> Band {
        let width = match self.shape {
            Shape::LowCut | Shape::Bell => 2.0 / LN_2 * (0.5 / self.q).asinh(),
            Shape::LowShelf | Shape::HighShelf => {
                // One by the slope S that gives this Q; `iem_dsp` takes the
                // root of it as the width.
                let a = gain(self.gain_db).sqrt();
                ((1.0 / (self.q * self.q) - 2.0) / (a + 1.0 / a) + 1.0).sqrt()
            }
        };
        Band {
            kind: match self.shape {
                Shape::LowCut => BandKind::HighPass,
                Shape::LowShelf => BandKind::LowShelf,
                Shape::Bell => BandKind::Peak,
                Shape::HighShelf => BandKind::HighShelf,
            },
            enabled: true,
            freq_hz: self.hz,
            gain_lin: gain(self.gain_db),
            bw_oct: width,
        }
    }
}

impl EqualiserSettings {
    /// # Errors
    ///
    /// Fails for the first setting out of its range.
    pub fn check(&self) -> Result<(), SettingError> {
        check(&[(
            "a number of bands of",
            self.bands.len() as f64,
            0.0,
            BANDS as f64,
        )])?;
        for band in &self.bands {
            let steepest = match band.shape {
                Shape::LowCut | Shape::Bell => 20.0,
                Shape::LowShelf | Shape::HighShelf => SHELF_Q_MAX,
            };
            check(&[
                ("a frequency (Hz) of", band.hz, FREQ_MIN, FREQ_MAX),
                ("a gain (dB) of", band.gain_db, -24.0, 12.0),
                ("a Q of", band.q, 0.4, steepest),
            ])?;
        }
        Ok(())
    }

    fn params(&self) -> EqParams {
        let mut params = EqParams::standard_flat();
        for (slot, band) in params.bands.iter_mut().zip(&self.bands) {
            *slot = band.band();
        }
        params
    }

    /// What it does to the frequency `hz` of sound at `rate`, in dB.
    #[must_use]
    pub fn response_db(&self, rate: u32, hz: f64) -> f64 {
        response_db(&self.params(), f64::from(rate), hz)
    }
}

pub struct Equaliser(Equalizer<2>);

impl Equaliser {
    /// An equaliser for sound at `rate`.
    ///
    /// # Errors
    ///
    /// Fails when a setting is out of range.
    pub fn new(settings: &EqualiserSettings, rate: u32) -> Result<Self, SettingError> {
        settings.check()?;
        Ok(Self(Equalizer::new(&settings.params(), f64::from(rate))))
    }

    /// Works by `settings` from now on, or not at all. The shapes of the bands
    /// stay what they were: a filter of another kind begins from nothing, and
    /// that is heard.
    pub(crate) fn set(&mut self, settings: &EqualiserSettings, on: bool) {
        let mut params = settings.params();
        for band in &mut params.bands {
            band.enabled = band.enabled && on;
        }
        self.0.set(&params);
    }
}

impl Insert for Equaliser {
    fn latency(&self) -> usize {
        0
    }

    fn process(&mut self, sound: [&mut [f64]; 2], _key: [&[f64]; 2]) {
        self.0.process(sound);
    }

    fn restart(&mut self) {
        self.0.reset();
    }
}

#[cfg(test)]
mod tests {
    use core::f64::consts::TAU;

    use super::*;

    const RATE: u32 = 96_000;

    fn band(shape: Shape, hz: f64, gain_db: f64, q: f64) -> BandSettings {
        BandSettings {
            shape,
            hz,
            gain_db,
            q,
        }
    }

    /// What the equaliser does to a sine of `hz`, in dB, measured.
    fn measured(bands: Vec<BandSettings>, hz: f64) -> f64 {
        let mut equaliser = Equaliser::new(&EqualiserSettings { bands }, RATE).unwrap();
        assert_eq!(equaliser.latency(), 0);
        let sine = |k: u32| (TAU * hz * f64::from(k) / f64::from(RATE)).sin();
        let mut left: Vec<f64> = (0..96_000).map(sine).collect();
        let mut right = left.clone();
        equaliser.process([&mut left, &mut right], [&[], &[]]);
        assert_eq!(left, right);
        let power = |sound: &[f64]| sound.iter().map(|x| x * x).sum::<f64>();
        let was: Vec<f64> = (48_000..96_000).map(sine).collect();
        10.0 * (power(&left[48_000..]) / power(&was)).log10()
    }

    #[test]
    fn the_curve_that_is_shown_is_the_one_that_is_heard() {
        let bands = vec![
            band(Shape::LowCut, 90.0, 0.0, 0.7),
            band(Shape::Bell, 1_000.0, -6.0, 1.5),
            band(Shape::HighShelf, 6_000.0, 4.0, 0.7),
        ];
        let settings = EqualiserSettings {
            bands: bands.clone(),
        };
        for hz in [60.0, 400.0, 1_000.0, 9_000.0] {
            near(
                settings.response_db(RATE, hz),
                measured(bands.clone(), hz),
                0.01,
            );
        }
    }

    fn near(is: f64, wanted: f64, by: f64) {
        assert!((is - wanted).abs() < by, "{is} dB, not {wanted}");
    }

    /// The gain in dB of the textbook bell (RBJ) of `band` at `hz`.
    fn bell(band: &BandSettings, hz: f64) -> f64 {
        let a = 10_f64.powf(band.gain_db / 40.0);
        let w = hz / band.hz;
        let real = 1.0 - w * w;
        let (up, down) = (w * a / band.q, w / a / band.q);
        10.0 * ((real * real + up * up) / (real * real + down * down)).log10()
    }

    /// The gain in dB of the textbook low shelf (RBJ) of `band` at `hz`.
    fn low_shelf(band: &BandSettings, hz: f64) -> f64 {
        let a = 10_f64.powf(band.gain_db / 40.0);
        let w = hz / band.hz;
        let side = w * a.sqrt() / band.q;
        let (up, down) = (a - w * w, 1.0 - a * w * w);
        let power = (up * up + side * side) / (down * down + side * side);
        10.0 * (a * a * power).log10()
    }

    #[test]
    fn a_shelf_has_the_slope_of_its_q() {
        for (gain_db, q) in [(6.0, 0.5), (6.0, 0.77), (-9.0, 0.5), (-9.0, 0.77)] {
            let shelf = band(Shape::LowShelf, 1_000.0, gain_db, q);
            for hz in [250.0, 500.0, 1_000.0, 2_000.0, 4_000.0] {
                near(measured(vec![shelf], hz), low_shelf(&shelf, hz), 0.05);
            }
        }
    }

    #[test]
    fn a_bell_has_its_gain_at_its_frequency_and_its_width() {
        let wide = band(Shape::Bell, 1_000.0, 6.0, flat_q());
        for hz in [250.0, 500.0, 1_000.0, 2_000.0] {
            near(measured(vec![wide], hz), bell(&wide, hz), 0.02);
        }
        let narrow = band(Shape::Bell, 1_000.0, -12.0, 5.0);
        for hz in [900.0, 1_000.0, 1_200.0] {
            near(measured(vec![narrow], hz), bell(&narrow, hz), 0.05);
        }
    }

    #[test]
    fn shelves_and_cuts_lie_where_they_are_set() {
        let q = flat_q();
        let low = vec![band(Shape::LowShelf, 200.0, 6.0, q)];
        near(measured(low.clone(), 20.0), 6.0, 0.02);
        near(measured(low.clone(), 200.0), 3.0, 0.02);
        near(measured(low, 5_000.0), 0.0, 0.02);
        let high = vec![band(Shape::HighShelf, 4_000.0, -4.0, q)];
        near(measured(high.clone(), 4_000.0), -2.0, 0.02);
        near(measured(high, 30_000.0), -4.0, 0.02);
        let cut = vec![band(Shape::LowCut, 100.0, 0.0, q)];
        near(measured(cut.clone(), 100.0), -3.01, 0.02);
        near(measured(cut.clone(), 50.0), -12.3, 0.05);
        near(measured(cut, 2_000.0), 0.0, 0.02);
        // A lower Q makes a shelf that begins earlier.
        let soft = vec![band(Shape::LowShelf, 200.0, 6.0, 0.5)];
        near(measured(soft.clone(), 200.0), 3.0, 0.02);
        assert!(measured(soft, 400.0) > 1.1);
    }

    #[test]
    fn bands_add_up_and_none_changes_nothing() {
        assert_eq!(measured(Vec::new(), 1_000.0), 0.0);
        let one = band(Shape::Bell, 1_000.0, 3.0, 1.0);
        near(measured(vec![one, one, one], 1_000.0), 9.0, 0.02);
    }

    #[test]
    fn it_forgets_what_it_heard() {
        let bands = vec![band(Shape::Bell, 1_000.0, 12.0, 5.0)];
        let mut equaliser = Equaliser::new(&EqualiserSettings { bands }, RATE).unwrap();
        let (mut left, mut right) = ([1.0; 64], [1.0; 64]);
        equaliser.process([&mut left, &mut right], [&[], &[]]);
        equaliser.restart();
        let (mut left, mut right) = ([0.0; 64], [0.0; 64]);
        equaliser.process([&mut left, &mut right], [&[], &[]]);
        assert_eq!((left, right), ([0.0; 64], [0.0; 64]));
    }

    #[test]
    fn settings_are_read_by_name_and_checked() {
        let text = r#"{"band":[{"shape":"low-shelf","hz":40.0,"gain_db":1.5},{"shape":"bell","hz":300.0,"q":2.0}]}"#;
        let settings: EqualiserSettings = serde_json::from_str(text).unwrap();
        assert_eq!(
            settings.bands,
            [
                band(Shape::LowShelf, 40.0, 1.5, flat_q()),
                band(Shape::Bell, 300.0, 0.0, 2.0)
            ]
        );
        let refused = |bands: Vec<BandSettings>| {
            let settings = EqualiserSettings { bands };
            Equaliser::new(&settings, RATE).err().unwrap().to_string()
        };
        let good = band(Shape::Bell, 1_000.0, 0.0, 1.0);
        assert!(refused(vec![good; 6]).starts_with("a number of bands of 6"));
        for (change, said) in [
            (BandSettings { hz: 19.0, ..good }, "a frequency (Hz) of 19"),
            (
                BandSettings {
                    gain_db: 12.5,
                    ..good
                },
                "a gain (dB) of 12.5",
            ),
            (BandSettings { q: 0.3, ..good }, "a Q of 0.3"),
            (band(Shape::HighShelf, 1_000.0, 0.0, 0.78), "a Q of 0.78"),
        ] {
            assert!(refused(vec![good, change]).starts_with(said));
        }
    }
}
