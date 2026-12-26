//! Our own devices in the paths, and the hand on each of them.

use std::sync::Arc;

use astack_core::{Insert, SettingError, is_due};
use sx_proto::{DeviceSettings, InsertId};

use crate::device::Device;
use crate::shared::Lowest;

#[derive(Clone)]
struct Set {
    settings: DeviceSettings,
    on: bool,
    /// From this moment of the stream on.
    at: u64,
}

/// A device in the sound thread. It takes the newest of what it was set to
/// before a block, and tells how far it lowers the sound.
pub(crate) struct Played {
    device: Device,
    set: triple_buffer::Output<Set>,
    /// What it was set to waits for its moment.
    waits: bool,
    /// When the next block is in the stream.
    heard: u64,
    lowest: Arc<Lowest>,
}

/// Sets a device from another thread.
pub(crate) struct DeviceHand {
    pub insert: InsertId,
    /// What the site file says.
    pub site: DeviceSettings,
    set: triple_buffer::Input<Set>,
}

/// A device for sound at `rate`, set to `settings`, and the hand on it.
pub(crate) fn played(
    insert: InsertId,
    site: DeviceSettings,
    (settings, on): (DeviceSettings, bool),
    rate: u32,
    lowest: Arc<Lowest>,
) -> Result<(Played, DeviceHand), SettingError> {
    let mut device = Device::new(&settings, rate)?;
    device.set(&settings, on);
    let (input, output) = triple_buffer::triple_buffer(&Set {
        settings,
        on,
        at: 0,
    });
    let played = Played {
        device,
        set: output,
        waits: false,
        heard: 0,
        lowest,
    };
    let hand = DeviceHand {
        insert,
        site,
        set: input,
    };
    Ok((played, hand))
}

impl DeviceHand {
    /// Sets it from the moment `at` of the stream on, 0 for at once.
    pub fn set(&mut self, settings: DeviceSettings, on: bool, at: u64) {
        self.set.write(Set { settings, on, at });
    }
}

impl Insert for Played {
    fn latency(&self) -> usize {
        self.device.latency()
    }

    fn process(&mut self, sound: [&mut [f64]; 2], key: [&[f64]; 2]) {
        self.waits |= self.set.update();
        let set = self.set.output_buffer();
        if self.waits && is_due(set.at, self.heard) {
            self.device.set(&set.settings, set.on);
            self.waits = false;
        }
        self.device.process(sound, key);
        self.lowest.add(self.device.take_lowest());
    }

    fn heard_at(&mut self, time: u64) {
        self.heard = time;
    }

    fn restart(&mut self) {
        self.device.restart();
    }
}

#[cfg(test)]
mod tests {
    use sx_proto::{CompressorSettings, Place};

    use super::*;

    #[test]
    fn begun_anew_it_holds_no_sound() {
        let settings = DeviceSettings::Compressor(CompressorSettings {
            threshold_db: -30.0,
            ratio: 4.0,
            attack_ms: 1.0,
            release_ms: 1_000.0,
            knee_db: 0.0,
            gain_db: 0.0,
            look_ahead_ms: 1.0,
        });
        let insert = InsertId {
            at: Place::Strip("voice".into()),
            nth: 0,
        };
        let set = (settings.clone(), true);
        let lowest = Arc::new(Lowest::default());
        let (mut played, _) = played(insert, settings, set, 48_000, lowest).unwrap();
        let first = |played: &mut Played| {
            let (mut left, mut right) = ([0.001; 480], [0.001; 480]);
            played.process([&mut left, &mut right], [&[], &[]]);
            assert_eq!(left[479], 0.001);
            left[0]
        };
        // The sound waits for a millisecond in it.
        assert_eq!(first(&mut played), 0.0);
        assert_eq!(first(&mut played), 0.001);
        played.restart();
        assert_eq!(first(&mut played), 0.0);
    }
}
