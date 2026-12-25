//! Our own devices, whichever they are, and what they can be set to while they
//! play.

use serde::{Deserialize, Serialize};

use crate::{
    Compressor, CompressorSettings, Equaliser, EqualiserSettings, Gate, GateSettings, Insert,
    SettingError,
};

/// What a device is, and how it is set.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum DeviceSettings {
    Gate(GateSettings),
    Compressor(CompressorSettings),
    Equaliser(EqualiserSettings),
}

impl DeviceSettings {
    /// # Errors
    ///
    /// Fails for the first setting out of its range.
    pub fn check(&self) -> Result<(), SettingError> {
        match self {
            Self::Gate(settings) => settings.check(),
            Self::Compressor(settings) => settings.check(),
            Self::Equaliser(settings) => settings.check(),
        }
    }

    /// How long the sound waits in it, in milliseconds.
    #[must_use]
    pub fn look_ahead_ms(&self) -> f64 {
        match self {
            Self::Gate(settings) => settings.look_ahead_ms,
            Self::Compressor(settings) => settings.look_ahead_ms,
            Self::Equaliser(_) => 0.0,
        }
    }

    /// Whether a device made with these settings can take `new` while it plays:
    /// what it is, what it goes by and how long the sound waits in it stay.
    #[must_use]
    pub fn can_become(&self, new: &Self) -> bool {
        let same = match (self, new) {
            (Self::Gate(old), Self::Gate(new)) => (old.flip, old.keyed) == (new.flip, new.keyed),
            (Self::Compressor(_), Self::Compressor(_)) => true,
            (Self::Equaliser(old), Self::Equaliser(new)) => {
                let shapes = |of: &EqualiserSettings| -> Vec<_> {
                    of.bands.iter().map(|band| band.shape).collect()
                };
                shapes(old) == shapes(new)
            }
            _ => false,
        };
        same && self.look_ahead_ms() == new.look_ahead_ms()
    }
}

/// A device of ours.
pub enum Device {
    Gate(Gate),
    Compressor(Compressor),
    Equaliser(Box<Equaliser>),
}

impl Device {
    /// A device for sound at `rate`; it works from the first frame.
    ///
    /// # Errors
    ///
    /// Fails when a setting is out of range.
    pub fn new(settings: &DeviceSettings, rate: u32) -> Result<Self, SettingError> {
        Ok(match settings {
            DeviceSettings::Gate(settings) => Self::Gate(Gate::new(settings, rate)?),
            DeviceSettings::Compressor(settings) => {
                Self::Compressor(Compressor::new(settings, rate)?)
            }
            DeviceSettings::Equaliser(settings) => {
                Self::Equaliser(Box::new(Equaliser::new(settings, rate)?))
            }
        })
    }

    /// Works by `settings` from the next frame on, or, when it is not `on`,
    /// lets the sound through as it is, as late as before. What
    /// [`DeviceSettings::can_become`] says must stay is left as it is; settings
    /// of another device change nothing.
    pub fn set(&mut self, settings: &DeviceSettings, on: bool) {
        match (self, settings) {
            (Self::Gate(device), DeviceSettings::Gate(settings)) => device.set(settings, on),
            (Self::Compressor(device), DeviceSettings::Compressor(settings)) => {
                device.set(settings, on);
            }
            (Self::Equaliser(device), DeviceSettings::Equaliser(settings)) => {
                device.set(settings, on);
            }
            _ => {}
        }
    }

    /// The lowest gain it gave to the sound since the last call, without what
    /// it changes the level by behind that; one when it lowered nothing, and
    /// for an equaliser.
    pub fn take_lowest(&mut self) -> f64 {
        match self {
            Self::Gate(device) => device.take_lowest(),
            Self::Compressor(device) => device.take_lowest(),
            Self::Equaliser(_) => 1.0,
        }
    }

    fn insert(&mut self) -> &mut dyn Insert {
        match self {
            Self::Gate(device) => device,
            Self::Compressor(device) => device,
            Self::Equaliser(device) => device.as_mut(),
        }
    }
}

impl Insert for Device {
    fn latency(&self) -> usize {
        match self {
            Self::Gate(device) => device.latency(),
            Self::Compressor(device) => device.latency(),
            Self::Equaliser(device) => device.latency(),
        }
    }

    fn process(&mut self, sound: [&mut [f64]; 2], key: [&[f64]; 2]) {
        self.insert().process(sound, key);
    }

    fn restart(&mut self) {
        self.insert().restart();
    }
}

#[cfg(test)]
mod tests {
    use core::f64::consts::TAU;

    use super::*;
    use crate::{BandSettings, Shape};

    const RATE: u32 = 96_000;
    /// Frames in a millisecond.
    const MS: usize = 96;

    fn compressor() -> CompressorSettings {
        CompressorSettings {
            threshold_db: -20.0,
            ratio: 4.0,
            attack_ms: 1.0,
            release_ms: 5.0,
            knee_db: 0.0,
            gain_db: 0.0,
            look_ahead_ms: 2.0,
        }
    }

    fn gate() -> GateSettings {
        GateSettings {
            threshold_db: -40.0,
            return_db: 0.0,
            attack_ms: 1.0,
            hold_ms: 0.0,
            release_ms: 5.0,
            floor_db: -10.0,
            look_ahead_ms: 2.0,
            flip: false,
            keyed: false,
        }
    }

    fn equaliser() -> EqualiserSettings {
        let band = |shape, hz, gain_db| BandSettings {
            shape,
            hz,
            gain_db,
            q: 0.7,
        };
        EqualiserSettings {
            bands: vec![
                band(Shape::LowCut, 80.0, 0.0),
                band(Shape::Bell, 1_000.0, 6.0),
            ],
        }
    }

    fn device(settings: &DeviceSettings) -> Device {
        Device::new(settings, RATE).unwrap()
    }

    /// Sound that stays at `level`, through the device.
    fn steady(device: &mut Device, level: f64, frames: usize) -> Vec<f64> {
        let (mut left, mut right) = (vec![level; frames], vec![level; frames]);
        device.process([&mut left, &mut right], [&[], &[]]);
        assert_eq!(left, right);
        left
    }

    fn db(gain: f64) -> f64 {
        20.0 * gain.log10()
    }

    fn near(is: f64, wanted: f64) {
        assert!((is - wanted).abs() < 1e-3, "{is} dB, not {wanted}");
    }

    #[test]
    fn new_settings_end_where_a_device_made_with_them_does() {
        let louder = CompressorSettings {
            threshold_db: -30.0,
            ratio: 2.0,
            knee_db: 4.0,
            gain_db: 3.0,
            ..compressor()
        };
        let deeper = GateSettings {
            threshold_db: -20.0,
            floor_db: -20.0,
            ..gate()
        };
        let pairs = [
            (
                DeviceSettings::Compressor(compressor()),
                DeviceSettings::Compressor(louder),
                0.5,
            ),
            // Open by the old threshold, closed by the new one.
            (
                DeviceSettings::Gate(gate()),
                DeviceSettings::Gate(deeper),
                0.05,
            ),
        ];
        for (old, new, level) in pairs {
            assert!(old.can_become(&new));
            let (mut changed, mut made) = (device(&old), device(&new));
            let before = steady(&mut changed, level, 100 * MS);
            changed.set(&new, true);
            let after = steady(&mut changed, level, 300 * MS);
            let wanted = steady(&mut made, level, 300 * MS);
            let [before, after, wanted] = [&before, &after, &wanted].map(|s| db(s[s.len() - 1]));
            near(after, wanted);
            assert!((before - after).abs() > 1.0, "nothing changed");
        }
    }

    #[test]
    fn a_change_in_the_middle_of_a_tone_does_not_click() {
        let tone = |k: usize| 0.5 * (TAU * 50.0 * k as f64 / f64::from(RATE)).sin();
        let wall = CompressorSettings {
            ratio: f64::INFINITY,
            attack_ms: 0.01,
            release_ms: 100.0,
            ..compressor()
        };
        let lower = CompressorSettings {
            threshold_db: -40.0,
            gain_db: 12.0,
            ..wall
        };
        let shut = GateSettings {
            attack_ms: 0.01,
            release_ms: 0.01,
            threshold_db: 0.0,
            ..gate()
        };
        let lower_floor = GateSettings {
            floor_db: -60.0,
            ..shut
        };
        let mut other = equaliser();
        other.bands[1].gain_db = -12.0;
        let pairs = [
            (
                DeviceSettings::Compressor(wall),
                DeviceSettings::Compressor(lower),
            ),
            (
                DeviceSettings::Gate(shut),
                DeviceSettings::Gate(lower_floor),
            ),
            (
                DeviceSettings::Equaliser(equaliser()),
                DeviceSettings::Equaliser(other),
            ),
        ];
        // The steepest the tone gets by itself, four times as loud.
        let steepest = 4.0 * 0.5 * TAU * 50.0 / f64::from(RATE);
        for (old, new) in pairs {
            for (settings, on) in [(&new, true), (&old, false)] {
                let mut device = device(&old);
                let run = |device: &mut Device, frames: core::ops::Range<usize>| {
                    let mut left: Vec<f64> = frames.map(tone).collect();
                    let mut right = left.clone();
                    device.process([&mut left, &mut right], [&[], &[]]);
                    left
                };
                // Up to the top of the tone, where a step is the largest.
                let change = 195 * MS;
                let mut heard = run(&mut device, 0..change);
                device.set(settings, on);
                heard.extend(run(&mut device, change..change + 200 * MS));
                let step = heard[100 * MS..].windows(2);
                let step = step.fold(0.0_f64, |most, w| most.max((w[1] - w[0]).abs()));
                assert!(step < steepest, "{settings:?} {on}: a step of {step}");
            }
        }
    }

    #[test]
    fn a_device_that_is_off_only_keeps_the_sound_waiting() {
        let loud = CompressorSettings {
            gain_db: 6.0,
            ..compressor()
        };
        for (settings, level) in [
            (DeviceSettings::Compressor(loud), 0.5),
            (DeviceSettings::Gate(gate()), 0.001),
            (DeviceSettings::Equaliser(equaliser()), 0.5),
        ] {
            let mut device = device(&settings);
            let waits = device.latency();
            assert_eq!(waits as f64, settings.look_ahead_ms() * MS as f64);
            steady(&mut device, level, 100 * MS);
            device.set(&settings, false);
            steady(&mut device, level, 30 * MS);
            device.take_lowest();
            let sound: Vec<f64> = (0..5_000).map(|k| level * f64::from(k).sin()).collect();
            let (mut left, mut right) = (sound.clone(), sound.clone());
            device.process([&mut left, &mut right], [&[], &[]]);
            assert_eq!(left[waits..], sound[..sound.len() - waits]);
            assert_eq!((device.latency(), device.take_lowest()), (waits, 1.0));
            // And back to what it was.
            device.set(&settings, true);
            let again = steady(&mut device, level, 1_000 * MS);
            let fresh = steady(&mut self::device(&settings), level, 1_000 * MS);
            let last = again.len() - 1;
            assert!((again[last] - fresh[last]).abs() < 1e-9);
        }
    }

    #[test]
    fn it_tells_the_most_it_lowered_once() {
        let louder = CompressorSettings {
            gain_db: 9.0,
            ..compressor()
        };
        let mut device = self::device(&DeviceSettings::Compressor(louder));
        assert_eq!(device.take_lowest(), 1.0);
        steady(&mut device, 1.0, 100 * MS);
        steady(&mut device, 0.001, 100 * MS);
        // The gain behind it is not counted.
        near(db(device.take_lowest()), -15.0);
        assert!(device.take_lowest() > 0.999);
        let mut device = self::device(&DeviceSettings::Gate(gate()));
        steady(&mut device, 0.001, 10);
        near(db(device.take_lowest()), -10.0);
        device.set(&DeviceSettings::Gate(gate()), false);
        // Half of the way out: half of the gain, not of the dB.
        steady(&mut device, 0.001, 480);
        device.take_lowest();
        steady(&mut device, 0.001, 1);
        let half = 1.0 - (1.0 - 10_f64.powf(-0.5)) * 479.0 / 960.0;
        assert!((device.take_lowest() - half).abs() < 1e-9);
        let mut device = self::device(&DeviceSettings::Equaliser(equaliser()));
        steady(&mut device, 0.5, 1_000);
        assert_eq!(device.take_lowest(), 1.0);
    }

    #[test]
    fn times_and_the_hold_count_from_the_change_on() {
        let slow = GateSettings {
            hold_ms: 500.0,
            release_ms: 100.0,
            ..gate()
        };
        let mut device = self::device(&DeviceSettings::Gate(slow));
        steady(&mut device, 0.5, 50 * MS);
        steady(&mut device, 0.001, 10 * MS);
        // The rest of the long hold does not count any more.
        device.set(&DeviceSettings::Gate(gate()), true);
        let closes = steady(&mut device, 0.001, 50 * MS);
        near(db(closes[closes.len() - 1] / 0.001), -10.0);
        let part = (-1.0_f64).exp();
        near(db(closes[5 * MS - 1] / 0.001), -10.0 * (1.0 - part));

        let fast = CompressorSettings {
            attack_ms: 2.0,
            ..compressor()
        };
        let slow = CompressorSettings {
            attack_ms: 500.0,
            ..compressor()
        };
        let mut device = self::device(&DeviceSettings::Compressor(slow));
        device.set(&DeviceSettings::Compressor(fast), true);
        // Two milliseconds of look-ahead, then the sound.
        let down = steady(&mut device, 1.0, 10 * MS);
        near(db(down[2 * MS]), -15.0 * (1.0 - (-193.0_f64 / 192.0).exp()));
    }

    #[test]
    fn what_changes_the_path_stays_as_it_was_made() {
        type Change = fn(&mut GateSettings);
        let changes: [(Change, bool); 5] = [
            (|s| s.flip = true, false),
            (|s| s.keyed = true, false),
            (|s| s.look_ahead_ms = 3.0, false),
            (|s| s.threshold_db = 0.0, true),
            (|s| s.hold_ms = 9.0, true),
        ];
        let old = DeviceSettings::Gate(gate());
        for (change, can) in changes {
            let mut new = gate();
            change(&mut new);
            assert_eq!(old.can_become(&DeviceSettings::Gate(new)), can, "{new:?}");
        }
        let longer = CompressorSettings {
            look_ahead_ms: 0.0,
            ..compressor()
        };
        let compressor = DeviceSettings::Compressor(compressor());
        assert!(!compressor.can_become(&DeviceSettings::Compressor(longer)));
        assert!(!compressor.can_become(&old));
        let bands = |change: fn(&mut Vec<BandSettings>)| {
            let mut new = equaliser();
            change(&mut new.bands);
            DeviceSettings::Equaliser(equaliser()).can_become(&DeviceSettings::Equaliser(new))
        };
        assert!(bands(|bands| bands[0].hz = 100.0));
        assert!(!bands(|bands| bands[0].shape = Shape::LowShelf));
        assert!(!bands(|bands| bands.truncate(1)));
        // Settings of another device are nothing to it.
        let mut device = self::device(&compressor);
        device.set(&old, false);
        let out = steady(&mut device, 1.0, 100 * MS);
        near(db(out[out.len() - 1]), -15.0);
    }

    #[test]
    fn a_device_forgets_its_sound() {
        let mut device = self::device(&DeviceSettings::Compressor(compressor()));
        steady(&mut device, 0.01, 1_000);
        device.restart();
        assert!(steady(&mut device, 0.01, 192).iter().all(|x| *x == 0.0));
    }

    #[test]
    fn settings_out_of_range_make_no_device() {
        let wrong = [
            DeviceSettings::Gate(GateSettings {
                floor_db: 1.0,
                ..gate()
            }),
            DeviceSettings::Compressor(CompressorSettings {
                ratio: 0.5,
                ..compressor()
            }),
            DeviceSettings::Equaliser(EqualiserSettings {
                bands: vec![BandSettings {
                    shape: Shape::Bell,
                    hz: 1.0,
                    gain_db: 0.0,
                    q: 1.0,
                }],
            }),
        ];
        for settings in wrong {
            settings.check().unwrap_err();
            assert!(Device::new(&settings, RATE).is_err());
        }
        DeviceSettings::Gate(gate()).check().unwrap();
    }

    #[test]
    fn a_wall_goes_through_json_and_back() {
        let wall = DeviceSettings::Compressor(CompressorSettings {
            ratio: f64::INFINITY,
            ..compressor()
        });
        let text = serde_json::to_string(&wall).unwrap();
        assert!(text.starts_with(r#"{"kind":"compressor","threshold_db":-20.0,"ratio":null,"#));
        assert_eq!(serde_json::from_str::<DeviceSettings>(&text).unwrap(), wall);
        let text = text.replace("\"ratio\":null,", "");
        let error = serde_json::from_str::<DeviceSettings>(&text).unwrap_err();
        assert!(error.to_string().contains("ratio"), "{error}");
    }
}
