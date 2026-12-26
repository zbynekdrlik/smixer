//! What a device of ours is, and what it can be set to while it plays.

use astack_core::SettingError;
use astack_dynamics::{CompressorSettings, GateSettings};
use astack_eq::settings::EqualiserSettings;
use serde::{Deserialize, Serialize};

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

    /// Whether a device that the site file sets so can be set to `new` by hand:
    /// what it is, what it goes by, how long the sound waits in it and the
    /// shapes of its bands are the site file's alone.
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

#[cfg(test)]
mod tests {
    use astack_eq::settings::{BandSettings, Shape};

    use super::*;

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

    #[test]
    fn what_changes_the_path_is_the_site_file_s() {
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
        let louder = CompressorSettings {
            gain_db: 3.0,
            ..compressor()
        };
        let compressor = DeviceSettings::Compressor(compressor());
        assert!(!compressor.can_become(&DeviceSettings::Compressor(longer)));
        assert!(compressor.can_become(&DeviceSettings::Compressor(louder)));
        assert!(!compressor.can_become(&old));
        let bands = |change: fn(&mut Vec<BandSettings>)| {
            let mut new = equaliser();
            change(&mut new.bands);
            DeviceSettings::Equaliser(equaliser()).can_become(&DeviceSettings::Equaliser(new))
        };
        assert!(bands(|bands| bands[0].hz = 100.0));
        assert!(!bands(|bands| bands[0].shape = Shape::LowShelf));
        assert!(!bands(|bands| bands.truncate(1)));
    }

    #[test]
    fn a_setting_out_of_range_is_told() {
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
        }
        DeviceSettings::Gate(gate()).check().unwrap();
    }

    #[test]
    fn only_what_looks_ahead_holds_the_sound() {
        assert_eq!(DeviceSettings::Gate(gate()).look_ahead_ms(), 2.0);
        assert_eq!(
            DeviceSettings::Compressor(compressor()).look_ahead_ms(),
            2.0
        );
        assert_eq!(DeviceSettings::Equaliser(equaliser()).look_ahead_ms(), 0.0);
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
