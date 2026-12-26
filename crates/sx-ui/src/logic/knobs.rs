//! The settings of our own devices as things to turn, and the curves that show
//! what they do.

use sx_proto::{DeviceSettings, Shape};
use wstack_look::{Scale, Setting, Unit};

/// One setting of a device.
#[derive(Clone, Debug)]
pub struct Knob {
    pub label: String,
    pub value: f64,
    pub setting: Setting,
}

/// Every setting of a device that can be turned while it plays, and where it
/// is kept.
fn settings(device: &mut DeviceSettings) -> Vec<(Knob, &mut f64)> {
    use Unit::{Bare, Db, Hz, Ms, Ratio};
    const TIME: Setting = Setting::new(Scale::fine(0.01, 500.0), Ms).within(0.01, 1_000.0);
    const Q_OF_A_BELL: Setting = Setting::new(Scale::fine(0.4, 20.0), Bare);
    const Q_OF_A_SHELF: Setting = Setting::new(Scale::fine(0.4, 0.77), Bare);
    let db = |from, to| Setting::new(Scale::even(from, to), Db);

    fn row(label: impl Into<String>, setting: Setting, value: &mut f64) -> (Knob, &mut f64) {
        let knob = Knob {
            label: label.into(),
            value: *value,
            setting,
        };
        (knob, value)
    }

    match device {
        DeviceSettings::Gate(gate) => {
            let threshold = db(-80.0, 0.0).within(-100.0, 6.0);
            let hold = Setting::new(Scale::fine(0.0, 500.0), Ms).within(0.0, 1_000.0);
            let floor = db(-60.0, 0.0).within(-120.0, 0.0);
            vec![
                row("Threshold", threshold, &mut gate.threshold_db),
                row("Return", db(0.0, 24.0), &mut gate.return_db),
                row("Attack", TIME, &mut gate.attack_ms),
                row("Hold", hold, &mut gate.hold_ms),
                row("Release", TIME, &mut gate.release_ms),
                row("Floor", floor, &mut gate.floor_db),
            ]
        }
        DeviceSettings::Compressor(device) => {
            let threshold = db(-60.0, 0.0).within(-100.0, 6.0);
            // The top of its slider is a wall.
            let ratio = Setting::new(Scale::fine(1.0, 20.0), Ratio).within(1.0, f64::INFINITY);
            let release = Setting::new(Scale::fine(0.01, 1_000.0), Ms).within(0.01, 3_000.0);
            let output = db(-24.0, 24.0).within(-36.0, 36.0);
            vec![
                row("Threshold", threshold, &mut device.threshold_db),
                row("Ratio", ratio, &mut device.ratio),
                row("Attack", TIME, &mut device.attack_ms),
                row("Release", release, &mut device.release_ms),
                row("Knee", db(0.0, 24.0), &mut device.knee_db),
                row("Output", output, &mut device.gain_db),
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
                let hz = Setting::new(Scale::octaves(20.0, 20_000.0), Hz).within(20.0, 24_000.0);
                rows.push(row(of(""), hz, &mut band.hz));
                // A cut has no gain.
                if band.shape != Shape::LowCut {
                    rows.push(row(of(", gain"), db(-24.0, 12.0), &mut band.gain_db));
                }
                rows.push(row(of(", Q"), q, &mut band.q));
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
                let ends = [0.0, 1.0].map(|part| knob.setting.at(part));
                let typed = ["-9999", "9999999"].map(|text| knob.setting.read(text).unwrap());
                for value in ends.into_iter().chain(typed) {
                    let turned = turned(&device, nth, value);
                    assert_eq!(turned.check(), Ok(()), "{} {value}", knob.label);
                }
                assert!(ends[0] < ends[1], "{}: {ends:?}", knob.label);
                assert!(typed[0] <= ends[0] && ends[1] <= typed[1], "{}", knob.label);
            }
        }
    }

    #[test]
    fn a_ratio_goes_up_to_a_wall() {
        let ratio = &knobs(&compressor())[1];
        assert_eq!(ratio.setting.at(1.0), f64::INFINITY);
        let turned = turned(&compressor(), 1, f64::INFINITY);
        assert_eq!(ratio.setting.words(knobs(&turned)[1].value), "inf : 1");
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
