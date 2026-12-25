//! The settings of our own devices as things to turn, and the curves that show
//! what they do.

use sx_proto::{DeviceSettings, Shape};

/// How a slider's way is shared out among the values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scale {
    Even,
    /// The small values get most of the way, as for times and ratios.
    Fine,
    /// Every octave gets the same, as for frequencies.
    Octaves,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unit {
    Db,
    Ms,
    Hz,
    /// "4.0 : 1"; the top of its slider is a wall.
    Ratio,
    Q,
}

/// One setting of a device.
#[derive(Clone, Debug, PartialEq)]
pub struct Knob {
    pub label: String,
    pub value: f64,
    /// The ends of its slider.
    slider: (f64, f64),
    /// What it can be typed to.
    limits: (f64, f64),
    scale: Scale,
    unit: Unit,
}

/// A slider goes from 0 to this.
pub const WAY: f64 = 1000.0;
/// The ratio from which on it is a wall.
const WALL: f64 = 20.0;

impl Knob {
    /// Where on the slider the value stands.
    #[must_use]
    pub fn place(&self) -> f64 {
        let (from, to) = self.slider;
        let value = self.value.clamp(from, to);
        let part = match self.scale {
            Scale::Even => (value - from) / (to - from),
            Scale::Fine => ((value - from) / (to - from)).cbrt(),
            Scale::Octaves => (value / from).ln() / (to / from).ln(),
        };
        part * WAY
    }

    /// The value at `place` of the slider.
    #[must_use]
    pub fn at(&self, place: f64) -> f64 {
        let (from, to) = self.slider;
        let part = place / WAY;
        self.fit(match self.scale {
            Scale::Even => from + part * (to - from),
            Scale::Fine => from + part.powi(3) * (to - from),
            Scale::Octaves => from * (to / from).powf(part),
        })
    }

    /// The next value up or down: a tenth of a dB, or a thirtieth of what it
    /// is.
    #[must_use]
    pub fn step(&self, up: bool) -> f64 {
        // From a wall it goes down from the last ratio that is none.
        let value = if self.value.is_infinite() {
            WALL
        } else {
            self.value.clamp(self.limits.0, self.limits.1)
        };
        let grid = self.grid(value);
        let by = match self.unit {
            Unit::Db => grid,
            _ => (value / 30.0).max(grid),
        };
        self.fit(if up { value + by } else { value - by })
    }

    /// What somebody typed, with or without its unit. "inf" is a wall.
    #[must_use]
    pub fn read(&self, text: &str) -> Option<f64> {
        let text = text.trim().to_lowercase().replace(',', ".");
        if self.unit == Unit::Ratio && text.starts_with("inf") {
            return Some(f64::INFINITY);
        }
        let of_a_number = |c: char| c.is_ascii_digit() || "+-.".contains(c);
        let end = text.find(|c| !of_a_number(c)).unwrap_or(text.len());
        let (number, unit) = text.split_at(end);
        let value: f64 = number.parse().ok()?;
        let kilo = self.unit == Unit::Hz && unit.trim_start().starts_with('k');
        Some(self.fit(if kilo { value * 1_000.0 } else { value }))
    }

    /// What can be told apart around `value`.
    fn grid(&self, value: f64) -> f64 {
        match self.unit {
            Unit::Db => 0.1,
            _ if value < 10.0 => 0.01,
            _ if value < 100.0 => 0.1,
            _ => 1.0,
        }
    }

    /// `value` on the grid and within the limits.
    fn fit(&self, value: f64) -> f64 {
        if self.unit == Unit::Ratio && value >= WALL {
            return f64::INFINITY;
        }
        let steps = (1.0 / self.grid(value)).round();
        let (least, most) = self.limits;
        ((value * steps).round() / steps).clamp(least, most)
    }

    /// The value in words.
    #[must_use]
    pub fn words(&self) -> String {
        // No "-0.0".
        let value = self.value + 0.0;
        match self.unit {
            Unit::Db => format!("{value:.1} dB"),
            // "inf" for a wall.
            Unit::Ratio => format!("{value:.1} : 1"),
            Unit::Hz if value >= 1_000.0 => format!("{:.2} kHz", value / 1_000.0),
            Unit::Hz => format!("{value:.0} Hz"),
            Unit::Q => format!("{value:.2}"),
            Unit::Ms if value < 10.0 => format!("{value:.2} ms"),
            Unit::Ms if value < 100.0 => format!("{value:.1} ms"),
            Unit::Ms => format!("{value:.0} ms"),
        }
    }
}

/// Every setting of a device that can be turned while it plays, and where it
/// is kept.
fn settings(device: &mut DeviceSettings) -> Vec<(Knob, &mut f64)> {
    use Scale::{Even, Fine, Octaves};
    use Unit::{Db, Hz, Ms, Q, Ratio};
    /// The slider, then what can be typed.
    type Range = ((f64, f64), (f64, f64));
    const TIME: Range = ((0.01, 500.0), (0.01, 1_000.0));
    const Q_OF_A_BELL: Range = ((0.4, 20.0), (0.4, 20.0));
    const Q_OF_A_SHELF: Range = ((0.4, 0.77), (0.4, 0.77));

    fn row(
        label: impl Into<String>,
        (slider, limits): Range,
        scale: Scale,
        unit: Unit,
        value: &mut f64,
    ) -> (Knob, &mut f64) {
        let knob = Knob {
            label: label.into(),
            value: *value,
            slider,
            limits,
            scale,
            unit,
        };
        (knob, value)
    }

    match device {
        DeviceSettings::Gate(gate) => {
            let threshold = ((-80.0, 0.0), (-100.0, 6.0));
            let back = ((0.0, 24.0), (0.0, 24.0));
            let hold = ((0.0, 500.0), (0.0, 1_000.0));
            let floor = ((-60.0, 0.0), (-120.0, 0.0));
            vec![
                row("Threshold", threshold, Even, Db, &mut gate.threshold_db),
                row("Return", back, Even, Db, &mut gate.return_db),
                row("Attack", TIME, Fine, Ms, &mut gate.attack_ms),
                row("Hold", hold, Fine, Ms, &mut gate.hold_ms),
                row("Release", TIME, Fine, Ms, &mut gate.release_ms),
                row("Floor", floor, Even, Db, &mut gate.floor_db),
            ]
        }
        DeviceSettings::Compressor(device) => {
            let threshold = ((-60.0, 0.0), (-100.0, 6.0));
            let ratio = ((1.0, WALL), (1.0, f64::INFINITY));
            let release = ((0.01, 1_000.0), (0.01, 3_000.0));
            let knee = ((0.0, 24.0), (0.0, 24.0));
            let output = ((-24.0, 24.0), (-36.0, 36.0));
            vec![
                row("Threshold", threshold, Even, Db, &mut device.threshold_db),
                row("Ratio", ratio, Fine, Ratio, &mut device.ratio),
                row("Attack", TIME, Fine, Ms, &mut device.attack_ms),
                row("Release", release, Fine, Ms, &mut device.release_ms),
                row("Knee", knee, Even, Db, &mut device.knee_db),
                row("Output", output, Even, Db, &mut device.gain_db),
            ]
        }
        DeviceSettings::Equaliser(equaliser) => {
            let mut rows = Vec::new();
            for (nth, band) in equaliser.bands.iter_mut().enumerate() {
                let (name, q) = match band.shape {
                    Shape::LowCut => ("low cut", Q_OF_A_BELL),
                    Shape::LowShelf => ("low shelf", Q_OF_A_SHELF),
                    Shape::Bell => ("bell", Q_OF_A_BELL),
                    Shape::HighShelf => ("high shelf", Q_OF_A_SHELF),
                };
                let of = |what: &str| format!("{} {name}{what}", nth + 1);
                let hz = ((20.0, 20_000.0), (20.0, 24_000.0));
                rows.push(row(of(""), hz, Octaves, Hz, &mut band.hz));
                // A cut has no gain.
                if band.shape != Shape::LowCut {
                    let gain = ((-24.0, 12.0), (-24.0, 12.0));
                    rows.push(row(of(", gain"), gain, Even, Db, &mut band.gain_db));
                }
                rows.push(row(of(", Q"), q, Fine, Q, &mut band.q));
            }
            rows
        }
    }
}

/// What can be turned on a device, in the order in which it is shown.
#[must_use]
pub fn knobs(device: &DeviceSettings) -> Vec<Knob> {
    let mut device = device.clone();
    let settings = settings(&mut device).into_iter();
    settings.map(|(knob, _)| knob).collect()
}

/// The device with its knob `nth` at `value`.
#[must_use]
pub fn turned(device: &DeviceSettings, nth: usize, value: f64) -> DeviceSettings {
    let mut device = device.clone();
    if let Some((_, setting)) = settings(&mut device).into_iter().nth(nth) {
        *setting = value;
    }
    device
}

/// The size of the picture of a curve.
pub const PICTURE: (f64, f64) = (220.0, 92.0);
/// The quietest level in a picture of levels, in dB.
const QUIET: f64 = -72.0;
/// The most a ducking lowers in its picture, in dB.
const DUCKS: f64 = -24.0;
/// The gain at the edges of an equaliser's picture, in dB.
const EQUALISES: f64 = 15.0;

/// What a device does, as two lines in a picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Curve {
    pub line: String,
    /// The same without the device.
    pub rest: String,
}

/// The place of the level `db` in the picture of a device that goes by levels,
/// from the left.
#[must_use]
pub fn across(db: f32) -> f64 {
    (1.0 - f64::from(db) / QUIET).clamp(0.0, 1.0) * PICTURE.0
}

/// The picture of `device` for sound at `rate`: levels in and out, for one
/// that goes by another sound what it does to its own, and for an equaliser
/// the gain of every frequency.
#[must_use]
pub fn curve(device: &DeviceSettings, rate: u32) -> Curve {
    let level = |part: f64| QUIET * (1.0 - part);
    let down = |db: f64, bottom: f64| db / bottom;
    match device {
        DeviceSettings::Gate(gate) => {
            let gain = |db: f64| {
                let open = (db >= gate.threshold_db) != gate.flip;
                if open { 0.0 } else { gate.floor_db }
            };
            if gate.keyed {
                Curve {
                    line: draw(|part| down(gain(level(part)), DUCKS)),
                    rest: draw(|_| 0.0),
                }
            } else {
                Curve {
                    line: draw(|part| down(level(part) + gain(level(part)), QUIET)),
                    rest: draw(|part| down(level(part), QUIET)),
                }
            }
        }
        DeviceSettings::Compressor(compressor) => Curve {
            line: draw(|part| {
                let db = level(part);
                let out = db - compressor.reduction_db(db) + compressor.gain_db;
                down(out, QUIET)
            }),
            rest: draw(|part| down(level(part), QUIET)),
        },
        DeviceSettings::Equaliser(equaliser) => {
            let of = |gain: f64| 0.5 - gain / EQUALISES / 2.0;
            Curve {
                line: draw(|part| of(equaliser.response_db(rate, 20.0 * 1_000_f64.powf(part)))),
                rest: draw(|_| of(0.0)),
            }
        }
    }
}

/// A line through the picture: for every part of its width the part of its
/// height, from the top.
fn draw(height: impl Fn(f64) -> f64) -> String {
    const STEPS: u32 = 110;
    let mut path = String::new();
    for step in 0..=STEPS {
        let part = f64::from(step) / f64::from(STEPS);
        let (x, y) = (part * PICTURE.0, height(part).clamp(0.0, 1.0) * PICTURE.1);
        let letter = if step == 0 { 'M' } else { 'L' };
        path += &format!("{letter}{x:.0} {y:.1}");
    }
    path
}

#[cfg(test)]
mod tests {
    use sx_proto::{BandSettings, CompressorSettings, EqualiserSettings, GateSettings};

    use super::*;

    fn gate() -> DeviceSettings {
        DeviceSettings::Gate(GateSettings {
            threshold_db: -36.0,
            return_db: 3.0,
            attack_ms: 1.0,
            hold_ms: 50.0,
            release_ms: 20.0,
            floor_db: -18.0,
            look_ahead_ms: 1.5,
            flip: false,
            keyed: false,
        })
    }

    fn compressor() -> DeviceSettings {
        DeviceSettings::Compressor(CompressorSettings {
            threshold_db: -36.0,
            ratio: 4.0,
            attack_ms: 5.0,
            release_ms: 37.0,
            knee_db: 0.0,
            gain_db: 3.0,
            look_ahead_ms: 1.0,
        })
    }

    fn equaliser() -> DeviceSettings {
        let band = |shape, hz, gain_db| BandSettings {
            shape,
            hz,
            gain_db,
            q: 0.7,
        };
        DeviceSettings::Equaliser(EqualiserSettings {
            bands: vec![
                band(Shape::LowCut, 80.0, 0.0),
                band(Shape::LowShelf, 200.0, 2.0),
                band(Shape::Bell, 632.0, -7.5),
                band(Shape::HighShelf, 8_000.0, 1.0),
            ],
        })
    }

    fn knob(of: &DeviceSettings, label: &str) -> Knob {
        let mut knobs = knobs(of).into_iter();
        let found = knobs.find(|knob| knob.label == label);
        found.unwrap_or_else(|| panic!("no {label}"))
    }

    /// The heights of a line at the left, in the middle and at the right.
    fn heights(line: &str) -> [f64; 3] {
        let points: Vec<f64> = line
            .split(['M', 'L'])
            .skip(1)
            .map(|point| point.split_once(' ').unwrap().1.parse().unwrap())
            .collect();
        [points[0], points[55], points[110]]
    }

    #[test]
    fn a_line_goes_once_through_the_whole_picture() {
        let line = draw(|part| part);
        assert!(line.starts_with("M0 0.0L"), "{line}");
        let (width, height) = PICTURE;
        let end = format!(
            "L{:.0} {:.1}L{width:.0} {height:.1}",
            width * 109.0 / 110.0,
            height * 109.0 / 110.0
        );
        assert!(line.ends_with(&end), "{line}");
        assert_eq!(
            (line.matches('M').count(), line.matches('L').count()),
            (1, 110)
        );
    }

    #[test]
    fn a_knob_turns_its_own_setting_and_no_other() {
        for device in [gate(), compressor(), equaliser()] {
            let all = knobs(&device);
            for nth in 0..all.len() {
                let turned = knobs(&turned(&device, nth, 0.5));
                for (place, (now, before)) in turned.iter().zip(&all).enumerate() {
                    let wanted = if place == nth { 0.5 } else { before.value };
                    assert_eq!(now.value, wanted, "{}", now.label);
                }
            }
            assert_eq!(turned(&device, all.len(), 0.5), device);
        }
    }

    #[test]
    fn a_device_shows_what_it_has() {
        let labels = |of| -> Vec<_> { knobs(&of).into_iter().map(|knob| knob.label).collect() };
        assert_eq!(
            labels(gate()),
            ["Threshold", "Return", "Attack", "Hold", "Release", "Floor"]
        );
        assert_eq!(
            labels(compressor()),
            ["Threshold", "Ratio", "Attack", "Release", "Knee", "Output"]
        );
        assert_eq!(
            labels(equaliser()),
            [
                "1 low cut",
                "1 low cut, Q",
                "2 low shelf",
                "2 low shelf, gain",
                "2 low shelf, Q",
                "3 bell",
                "3 bell, gain",
                "3 bell, Q",
                "4 high shelf",
                "4 high shelf, gain",
                "4 high shelf, Q",
            ]
        );
    }

    #[test]
    fn whatever_a_knob_can_be_turned_or_typed_to_the_device_takes() {
        for device in [gate(), compressor(), equaliser()] {
            for (nth, knob) in knobs(&device).iter().enumerate() {
                let ends = [knob.at(0.0), knob.at(WAY)];
                let typed = ["-9999", "9999999"].map(|text| knob.read(text).unwrap());
                for value in ends.into_iter().chain(typed) {
                    let turned = turned(&device, nth, value);
                    assert_eq!(turned.check(), Ok(()), "{} {value}", knob.label);
                }
                assert!(typed[0] <= ends[0] && ends[1] <= typed[1], "{}", knob.label);
            }
        }
    }

    #[test]
    fn a_slider_stands_where_its_value_is() {
        let threshold = knob(&gate(), "Threshold");
        assert_eq!((threshold.place(), threshold.at(550.0)), (550.0, -36.0));
        // An eighth of the time is in the middle.
        let mut hold = knob(&gate(), "Hold");
        assert_eq!(hold.at(500.0), 62.5);
        hold.value = 62.5;
        assert!((hold.place() - 500.0).abs() < 1e-9);
        // The middle of ten octaves.
        let bell = knob(&equaliser(), "3 bell");
        assert_eq!(bell.at(500.0), 632.0);
        assert!((bell.place() - 500.0).abs() < 0.2);
        // Every one of them, everywhere.
        for device in [gate(), compressor(), equaliser()] {
            for mut knob in knobs(&device) {
                for place in [0.0, 300.0, 600.0, 900.0, 1_000.0] {
                    knob.value = knob.at(place);
                    let off = (knob.place() - place).abs();
                    assert!(off < 12.0, "{} at {place}: {off}", knob.label);
                }
            }
        }
        // Beyond the end of the slider it stands at its end.
        let mut release = knob(&gate(), "Release");
        release.value = 900.0;
        assert_eq!(release.place(), WAY);
    }

    #[test]
    fn a_step_always_moves() {
        let of = |device: &DeviceSettings, label: &str, value: f64| {
            let mut knob = knob(device, label);
            knob.value = value;
            [knob.step(false), knob.step(true)]
        };
        let (gate, compressor, equaliser) = (gate(), compressor(), equaliser());
        assert_eq!(of(&gate, "Threshold", -36.0), [-36.1, -35.9]);
        assert_eq!(of(&compressor, "Output", 9.0), [8.9, 9.1]);
        assert_eq!(of(&gate, "Attack", 0.02), [0.01, 0.03]);
        assert_eq!(of(&gate, "Attack", 0.01), [0.01, 0.02]);
        assert_eq!(of(&gate, "Attack", 3.0), [2.9, 3.1]);
        assert_eq!(of(&gate, "Hold", 1_000.0), [967.0, 1_000.0]);
        assert_eq!(of(&equaliser, "3 bell", 60.0), [58.0, 62.0]);
        assert_eq!(of(&compressor, "Ratio", 19.8), [19.1, f64::INFINITY]);
        assert_eq!(of(&compressor, "Ratio", f64::INFINITY)[1], f64::INFINITY);
    }

    #[test]
    fn a_wall_can_be_left_again() {
        let mut ratio = knob(&compressor(), "Ratio");
        ratio.value = f64::INFINITY;
        assert_eq!(ratio.place(), WAY);
        assert!(ratio.at(990.0) < 20.0);
        assert_eq!(ratio.step(false), 19.3);
        assert_eq!(ratio.step(true), f64::INFINITY);
    }

    #[test]
    fn typed_values_are_read_with_their_units() {
        let (gate, compressor, equaliser) = (gate(), compressor(), equaliser());
        let threshold = knob(&gate, "Threshold");
        let read = ["-42", " -41,55 dB", "+3", "20", "soon", "", "-"].map(|t| threshold.read(t));
        let wanted = [
            Some(-42.0),
            Some(-41.6),
            Some(3.0),
            Some(6.0),
            None,
            None,
            None,
        ];
        assert_eq!(read, wanted);
        assert_eq!(knob(&gate, "Hold").read("1 k"), Some(1.0));
        let ratio = knob(&compressor, "Ratio");
        assert_eq!(
            ["4,5 : 1", "INF : 1", "20", "0"].map(|text| ratio.read(text)),
            [
                Some(4.5),
                Some(f64::INFINITY),
                Some(f64::INFINITY),
                Some(1.0)
            ]
        );
        assert_eq!(threshold.read("inf"), None);
        let bell = knob(&equaliser, "3 bell");
        assert_eq!(
            ["2.5 kHz", "3k", "440 Hz", "5"].map(|text| bell.read(text)),
            [Some(2_500.0), Some(3_000.0), Some(440.0), Some(20.0)]
        );
    }

    #[test]
    fn values_are_written_with_their_units() {
        let words = |device: &DeviceSettings, label: &str, value: f64| {
            let mut knob = knob(device, label);
            knob.value = value;
            knob.words()
        };
        let (gate, compressor, equaliser) = (gate(), compressor(), equaliser());
        assert_eq!(words(&gate, "Threshold", -41.55), "-41.5 dB");
        assert_eq!(words(&gate, "Floor", -0.0), "0.0 dB");
        for (ms, wanted) in [(0.5, "0.50 ms"), (10.0, "10.0 ms"), (100.0, "100 ms")] {
            assert_eq!(words(&gate, "Hold", ms), wanted);
        }
        assert_eq!(words(&compressor, "Ratio", 4.0), "4.0 : 1");
        assert_eq!(words(&compressor, "Ratio", f64::INFINITY), "inf : 1");
        assert_eq!(words(&equaliser, "3 bell", 999.0), "999 Hz");
        assert_eq!(words(&equaliser, "3 bell", 1_000.0), "1.00 kHz");
        assert_eq!(words(&equaliser, "3 bell, Q", 0.6543), "0.65");
    }

    #[test]
    fn a_picture_shows_what_a_device_does() {
        // Half as high as the picture is 36 dB down.
        let of = |device: &DeviceSettings| {
            let Curve { line, rest } = curve(device, 96_000);
            (heights(&line), heights(&rest))
        };
        // Closed at the left, open from its threshold in the middle on.
        let DeviceSettings::Gate(mut gate) = gate() else {
            panic!("a gate");
        };
        gate.floor_db = -18.0;
        let diagonal = [92.0, 46.0, 0.0];
        assert_eq!(of(&DeviceSettings::Gate(gate)), (diagonal, diagonal));
        gate.threshold_db = -30.0;
        assert_eq!(of(&DeviceSettings::Gate(gate)).0, [92.0, 69.0, 0.0]);
        // Turned round, and by another sound: what it does to its own.
        (gate.flip, gate.keyed) = (true, true);
        assert_eq!(
            of(&DeviceSettings::Gate(gate)),
            ([0.0, 0.0, 69.0], [0.0; 3])
        );
        // 36 dB over the threshold are 9 at a ratio of 4; 3 dB more come out.
        let (line, rest) = of(&compressor());
        assert_eq!((line, rest), ([88.2, 42.2, 30.7], diagonal));
        // The bell lowers the middle by 7.5 dB, half of what is shown.
        let bell = turned(&equaliser(), 3, 0.0);
        let bell = turned(&bell, 9, 0.0);
        let (line, rest) = of(&bell);
        assert_eq!((line[0], rest), (92.0, [46.0; 3]));
        assert!(
            (line[1] - 69.0).abs() < 1.0 && (line[2] - 46.0).abs() < 0.5,
            "{line:?}"
        );
    }

    #[test]
    fn a_level_has_its_place_in_the_picture() {
        assert_eq!(
            [-120.0, -72.0, -36.0, 0.0, 6.0].map(across),
            [0.0, 0.0, 110.0, 220.0, 220.0]
        );
    }
}
