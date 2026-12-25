//! Our own devices in the paths, and the hand on each of them.

use std::sync::Arc;

use sx_dsp::{Device, DeviceSettings, Insert, SettingError};
use sx_proto::InsertId;

use crate::shared::Lowest;

#[derive(Clone)]
struct Set {
    settings: DeviceSettings,
    on: bool,
}

/// A device in the sound thread. It takes the newest of what it was set to
/// before a block, and tells how far it lowers the sound.
pub(crate) struct Played {
    device: Device,
    set: triple_buffer::Output<Set>,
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
    let (input, output) = triple_buffer::triple_buffer(&Set { settings, on });
    let played = Played {
        device,
        set: output,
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
    pub fn set(&mut self, settings: DeviceSettings, on: bool) {
        self.set.write(Set { settings, on });
    }
}

impl Insert for Played {
    fn latency(&self) -> usize {
        self.device.latency()
    }

    fn process(&mut self, sound: [&mut [f64]; 2], key: [&[f64]; 2]) {
        if self.set.update() {
            let set = self.set.output_buffer();
            self.device.set(&set.settings, set.on);
        }
        self.device.process(sound, key);
        self.lowest.add(self.device.take_lowest());
    }

    fn restart(&mut self) {
        self.device.restart();
    }
}
