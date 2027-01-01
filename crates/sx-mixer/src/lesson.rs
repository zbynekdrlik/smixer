//! Whether a plug-in has learned, told by its settings alone: the plug-ins say
//! nothing, and those of the stream leave their switch on for ever.

use astack_host::Knob;

/// It is looked at so many times a second.
pub const LOOKS: u32 = 2;
/// Its settings are others and have not moved for so many looks, two seconds: it
/// is done. They all change at once.
const STILL: u32 = 4;

/// One plug-in that learns.
pub struct Lesson {
    switch: u64,
    before: Vec<Knob>,
    last: Vec<f64>,
    /// So many looks were like the one before.
    still: u32,
}

/// The switch with which a plug-in learns.
#[must_use]
pub fn switch(knobs: &[Knob]) -> Option<u64> {
    knobs.iter().find(|knob| knob.learns()).map(|knob| knob.id)
}

/// How loud a plug-in makes what it gives away is not for it to choose: a
/// limiter that has learned gives everything its own loudness.
fn is_gain(knob: &Knob) -> bool {
    knob.title == "Gain"
}

impl Lesson {
    /// For a plug-in with these settings. Nothing: it has no switch.
    pub fn of(before: Vec<Knob>) -> Option<Self> {
        Some(Self {
            switch: switch(&before)?,
            last: Vec::new(),
            before,
            still: 0,
        })
    }

    pub fn switch(&self) -> u64 {
        self.switch
    }

    /// Whether it has learned, its settings being these now.
    pub fn look(&mut self, now: &[Knob]) -> bool {
        let at = |knobs: &[Knob]| -> Vec<f64> {
            let others = knobs.iter().filter(|knob| knob.id != self.switch);
            others.map(|knob| knob.at).collect()
        };
        let (values, before) = (at(now), at(&self.before));
        self.still = if values == self.last {
            self.still + 1
        } else {
            0
        };
        self.last = values;
        let mut switches = now.iter().filter(|knob| knob.id == self.switch);
        // The newer ones turn it off themselves.
        let is_off = !self.last.is_empty() && switches.any(|knob| knob.at < 0.5);
        is_off || (self.last != before && self.still >= STILL)
    }

    /// What it has set anew, its settings being these now: each setting as it
    /// was and as it is. Its switch says nothing.
    pub fn changes<'a>(&self, now: &'a [Knob]) -> Vec<(&'a Knob, f64)> {
        let others = now.iter().filter(|knob| knob.id != self.switch);
        let changed = others.filter_map(|now| {
            let before = self.before.iter().find(|knob| knob.id == now.id)?;
            (before.at != now.at).then_some((now, before.at))
        });
        changed.collect()
    }

    /// What has to be turned once it has learned, and to where: its settings are
    /// these now.
    pub fn after(&self, now: &[Knob]) -> Vec<(u64, f64)> {
        let gains = self.before.iter().filter(|knob| is_gain(knob));
        let gains = gains.filter(|before| {
            let mut now = now.iter().filter(|knob| knob.id == before.id);
            now.any(|now| now.at != before.at)
        });
        let gains = gains.map(|before| (before.id, before.at));
        [(self.switch, 0.0)].into_iter().chain(gains).collect()
    }
}

/// How much a plug-in saves that has learned, in bytes, by its name. New ones
/// save far less: read from those of the stream on 26.12.2026.
const LEARNED: [(&str, usize); 4] = [
    ("smartcomp2", 20_000),
    ("smartlimit", 20_000),
    ("smartdeess", 20_000),
    ("smarteq4", 2_100_000),
];

/// Whether a plug-in with this name ever learned, as far as its settings of
/// `bytes` tell; nothing for one that we do not know.
#[must_use]
pub fn has_learned(name: &str, bytes: usize) -> Option<bool> {
    let name = name.to_lowercase();
    let mut known = LEARNED.iter();
    let (_, learned) = known.find(|(plugin, _)| name.starts_with(plugin))?;
    Some(bytes >= *learned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn knob(id: u64, title: &str, at: f64, steps: u32) -> Knob {
        Knob {
            id,
            title: title.into(),
            at,
            steps,
            automatic: true,
        }
    }

    /// The switch, a gain, and what it learns.
    fn knobs(learns: f64, gain: f64, threshold: f64) -> Vec<Knob> {
        vec![
            knob(3, "Gain", gain, 0),
            knob(7, "Learning On/Off", learns, 1),
            knob(9, "Threshold", threshold, 0),
        ]
    }

    #[test]
    fn a_plug_in_with_a_switch_can_learn() {
        assert_eq!(switch(&knobs(0.0, 0.0, 0.0)), Some(7));
        let other = |title, steps| switch(&[knob(1, title, 0.0, steps)]);
        assert_eq!(other("Learn On/Off", 1), Some(1));
        assert_eq!(other("Learn Amount", 0), None);
        assert_eq!(other("Auto Learn", 1), None);
        assert!(Lesson::of(vec![knob(1, "Gain", 0.0, 0)]).is_none());
        assert_eq!(Lesson::of(knobs(0.0, 0.0, 0.0)).unwrap().switch(), 7);
    }

    /// The looks until it is done, with these settings from one look to the
    /// next, the last ones for ever.
    fn looks(settings: &[Vec<Knob>]) -> Option<usize> {
        let mut lesson = Lesson::of(knobs(0.0, 0.2, 0.5)).unwrap();
        let last = settings.last().unwrap();
        let mut all = settings.iter().chain(std::iter::repeat(last));
        (1..100).find(|_| lesson.look(all.next().unwrap()))
    }

    #[test]
    fn it_is_done_when_its_settings_changed_and_stand_still() {
        let begins = knobs(1.0, 0.2, 0.5);
        let learned = knobs(1.0, 0.9, 0.7);
        // Nothing but the switch is another one: it goes on.
        assert_eq!(looks(std::slice::from_ref(&begins)), None);
        let still = STILL as usize;
        assert_eq!(looks(&[begins.clone(), learned.clone()]), Some(2 + still));
        // They move once more.
        let on_the_way = knobs(1.0, 0.9, 0.6);
        let moves = [begins.clone(), on_the_way.clone(), on_the_way, learned];
        assert_eq!(looks(&moves), Some(4 + still));
        // It is off by itself, whatever it has changed.
        assert_eq!(looks(&[begins, knobs(0.0, 0.2, 0.5)]), Some(2));
        // From the middle on a switch is on.
        assert_eq!(looks(&[knobs(0.5, 0.2, 0.5)]), None);
    }

    #[test]
    fn what_it_has_set_anew_is_known() {
        let lesson = Lesson::of(knobs(0.0, 0.2, 0.5)).unwrap();
        let now = knobs(1.0, 0.2, 0.7);
        assert_eq!(lesson.changes(&now), [(&now[2], 0.5)]);
        assert_eq!(lesson.changes(&knobs(1.0, 0.2, 0.5)), []);
    }

    #[test]
    fn its_switch_goes_off_and_its_gain_goes_back() {
        let lesson = Lesson::of(knobs(0.0, 0.2, 0.5)).unwrap();
        let after = lesson.after(&knobs(1.0, 0.9, 0.7));
        assert_eq!(after, [(7, 0.0), (3, 0.2)]);
        assert_eq!(lesson.after(&knobs(1.0, 0.2, 0.7)), [(7, 0.0)]);
    }

    #[test]
    fn the_size_of_its_settings_tells_whether_it_ever_learned() {
        for (name, new, learned) in [
            ("smartComp2 1.0.3", 3_378, 40_750),
            ("smartLimit 1.1.3", 933, 218_131),
            ("smartDeess 1.0.2", 1_078, 82_000),
            ("smartEQ4 1.0.2", 1_960_118, 2_314_628),
        ] {
            assert_eq!(has_learned(name, new), Some(false), "{name}");
            assert_eq!(has_learned(name, learned), Some(true), "{name}");
        }
        assert_eq!(has_learned("astack-testplug 1.0.0", 40), None);
    }
}
