//! What is tuned once and then left alone, apart from what is moved while
//! somebody plays: so that it can be saved, and heard beside what was saved.

use std::collections::{BTreeMap, BTreeSet};

use crate::DeviceSettings;
use serde::{Deserialize, Serialize};

use crate::command::Command;
use crate::desk::{Desk, Fader, InsertId, InsertView};
use crate::state::{DeviceSet, Learned, SourceState, State};

/// The strength and the time of every source, the points, our devices, and
/// which plug-ins are in the sound. Faders, mutes, pans, the chosen sources and
/// the headphones are not part of it. As in [`State`], only what is not as the
/// site file says is told, so that it outlives a change of that.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tuning {
    /// By the strip and the source.
    pub sources: BTreeMap<String, BTreeMap<String, SourceState>>,
    pub strip_points: BTreeMap<String, f64>,
    pub submaster_points: BTreeMap<String, f64>,
    pub devices: Vec<DeviceSet>,
    /// The strips that AUTO holds on their points.
    pub auto: BTreeSet<String>,
    /// The chains of plug-ins that are not in the sound.
    pub off: BTreeSet<InsertId>,
    /// What plug-ins learned. It goes with their settings, which are not here.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub learned: Vec<Learned>,
}

impl Tuning {
    /// That of `state`, with the chains that are `off`.
    #[must_use]
    pub fn of(state: &State, off: &BTreeSet<InsertId>) -> Self {
        let points = |all: &mut dyn Iterator<Item = (&String, Option<f64>)>| {
            all.filter_map(|(id, point)| Some((id.clone(), point?)))
                .collect()
        };
        let strips = state.strips.iter();
        let submasters = state.submasters.iter();
        Self {
            sources: strips
                .clone()
                .filter(|(_, strip)| !strip.sources.is_empty())
                .map(|(id, strip)| (id.clone(), strip.sources.clone()))
                .collect(),
            strip_points: points(&mut strips.clone().map(|(id, strip)| (id, strip.point_lufs))),
            submaster_points: points(&mut submasters.map(|(id, sub)| (id, sub.point_lufs))),
            devices: state.devices.clone(),
            auto: strips
                .filter(|(_, strip)| strip.auto)
                .map(|(id, _)| id.clone())
                .collect(),
            off: off.clone(),
            learned: state.learned.clone(),
        }
    }

    /// Makes it the tuning of `state` and of the chains that are `off`.
    pub fn put(&self, state: &mut State, off: &mut BTreeSet<InsertId>) {
        for (id, strip) in &mut state.strips {
            strip.sources = self.sources.get(id).cloned().unwrap_or_default();
            strip.point_lufs = self.strip_points.get(id).copied();
            strip.auto = self.auto.contains(id);
        }
        for (id, submaster) in &mut state.submasters {
            submaster.point_lufs = self.submaster_points.get(id).copied();
        }
        state.devices.clone_from(&self.devices);
        off.clone_from(&self.off);
        state.learned.clone_from(&self.learned);
    }

    fn source(&self, strip: &str, source: &str) -> SourceState {
        let set = self.sources.get(strip).and_then(|strip| strip.get(source));
        set.copied().unwrap_or_default()
    }

    fn point(&self, of: &Fader) -> Option<f64> {
        let point = match of {
            Fader::Strip(id) => self.strip_points.get(id),
            Fader::Submaster(id) => self.submaster_points.get(id),
        };
        point.copied()
    }

    fn device(&self, id: &InsertId, site: DeviceSettings) -> (DeviceSettings, bool) {
        let set = self.devices.iter().find(|set| set.insert == *id);
        match set.filter(|set| set.from == site) {
            Some(set) => (set.settings.clone(), set.on),
            None => (site, true),
        }
    }

    /// What has to be done on `desk` so that `self` becomes `other`; nothing
    /// when both sound the same there.
    #[must_use]
    pub fn steps_to(&self, other: &Self, desk: &Desk) -> Vec<Command> {
        let mut steps = Vec::new();
        for strip in &desk.strips {
            // One that was saved before the hall led it has it still.
            let on = other.auto.contains(&strip.id) && !strip.led_by_hall;
            if self.auto.contains(&strip.id) != on {
                let strip = strip.id.clone();
                steps.push(Command::Auto { strip, on });
            }
            for source in &strip.sources {
                let of = |tuning: &Self| {
                    let set = tuning.source(&strip.id, &source.id);
                    let trim = set.trim_db.unwrap_or(source.trim_db);
                    (trim, set.late_ms.unwrap_or(source.late_ms))
                };
                let (now, (db, ms)) = (of(self), of(other));
                let (strip, source) = (strip.id.clone(), source.id.clone());
                if now.0 != db {
                    let (strip, source) = (strip.clone(), source.clone());
                    steps.push(Command::Trim { strip, source, db });
                }
                if now.1 != ms {
                    steps.push(Command::Late { strip, source, ms });
                }
            }
        }
        let strips = desk.strips.iter().map(|it| Fader::Strip(it.id.clone()));
        let submasters = desk.submasters.iter();
        let submasters = submasters.map(|it| Fader::Submaster(it.id.clone()));
        for of in strips.chain(submasters) {
            let lufs = other.point(&of);
            if self.point(&of) != lufs {
                steps.push(Command::Point { of, lufs });
            }
        }
        for (insert, view) in desk.all_inserts() {
            if let InsertView::Plugins { .. } = view {
                let on = !other.off.contains(&insert);
                if on == self.off.contains(&insert) {
                    steps.push(Command::Plugins { insert, on });
                }
            } else if let Some(site) = view.site() {
                let (settings, on) = other.device(&insert, site.clone());
                if self.device(&insert, site) != (settings.clone(), on) {
                    steps.push(Command::Device {
                        insert,
                        settings,
                        on,
                    });
                }
            }
        }
        steps
    }
}

#[cfg(test)]
mod tests {
    use crate::CompressorSettings;

    use super::*;
    use crate::desk::{Place, SourceView, StripView, SubmasterView};
    use crate::state::{StripState, SubmasterState};

    fn compressor(threshold_db: f64) -> DeviceSettings {
        let text = format!(
            r#"{{"kind":"compressor","threshold_db":{threshold_db:?},"ratio":2.0,"attack_ms":1.0,"release_ms":2.0}}"#
        );
        serde_json::from_str(&text).unwrap()
    }

    fn on_the_strip(nth: usize) -> InsertId {
        InsertId {
            at: Place::Strip("voice".into()),
            nth,
        }
    }

    fn desk() -> Desk {
        let DeviceSettings::Compressor(site) = compressor(-20.0) else {
            unreachable!();
        };
        let site: CompressorSettings = site;
        let source = |id: &str| SourceView {
            id: id.into(),
            trim_db: 1.0,
            late_ms: 5.0,
            ..SourceView::default()
        };
        Desk {
            strips: vec![StripView {
                id: "voice".into(),
                sources: vec![source("cable"), source("radio")],
                inserts: vec![
                    InsertView::Compressor { site: Some(site) },
                    InsertView::Plugins {
                        names: vec!["a".into()],
                    },
                ],
                ..StripView::default()
            }],
            submasters: vec![SubmasterView {
                id: "speech".into(),
                ..SubmasterView::default()
            }],
            ..Desk::default()
        }
    }

    /// As the site file says, with faders somewhere.
    fn state() -> State {
        let voice = StripState {
            auto: false,
            fader_db: -3.0,
            pan: 0.5,
            muted: false,
            source: "radio".into(),
            sources: BTreeMap::new(),
            point_lufs: None,
        };
        let speech = SubmasterState {
            fader_db: -1.0,
            muted: true,
            point_lufs: None,
            by_hand: false,
        };
        State {
            strips: [("voice".to_owned(), voice)].into(),
            submasters: [("speech".to_owned(), speech)].into(),
            ..State::default()
        }
    }

    /// Everything tuned.
    fn tuned() -> (State, BTreeSet<InsertId>) {
        let mut state = state();
        let voice = state.strips.get_mut("voice").unwrap();
        let cable = SourceState {
            trim_db: Some(-4.0),
            late_ms: Some(6.0),
        };
        voice.sources = [("cable".to_owned(), cable)].into();
        voice.point_lufs = Some(-20.0);
        voice.auto = true;
        state.submasters.get_mut("speech").unwrap().point_lufs = Some(-18.0);
        state.devices = vec![DeviceSet {
            insert: on_the_strip(0),
            from: compressor(-20.0),
            settings: compressor(-30.0),
            on: false,
        }];
        (state, [on_the_strip(1)].into())
    }

    #[test]
    fn the_steps_lead_from_one_tuning_to_the_other_and_back() {
        let site = Tuning::of(&state(), &BTreeSet::new());
        assert_eq!(site, Tuning::default());
        let (state, off) = tuned();
        let tuned = Tuning::of(&state, &off);
        let input = |on, db, ms| {
            let (strip, source) = ("voice".to_owned(), "cable".to_owned());
            [
                Command::Auto {
                    strip: strip.clone(),
                    on,
                },
                Command::Trim {
                    strip: strip.clone(),
                    source: source.clone(),
                    db,
                },
                Command::Late { strip, source, ms },
            ]
        };
        let points = |strip, submaster| {
            [
                Command::Point {
                    of: Fader::Strip("voice".into()),
                    lufs: strip,
                },
                Command::Point {
                    of: Fader::Submaster("speech".into()),
                    lufs: submaster,
                },
            ]
        };
        let inserts = |settings, on| {
            [
                Command::Device {
                    insert: on_the_strip(0),
                    settings,
                    on,
                },
                Command::Plugins {
                    insert: on_the_strip(1),
                    on,
                },
            ]
        };
        let there = [
            &input(true, -4.0, 6.0)[..],
            &points(Some(-20.0), Some(-18.0)),
            &inserts(compressor(-30.0), false),
        ];
        assert_eq!(site.steps_to(&tuned, &desk()), there.concat());
        let back = [
            &input(false, 1.0, 5.0)[..],
            &points(None, None),
            &inserts(compressor(-20.0), true),
        ];
        assert_eq!(tuned.steps_to(&site, &desk()), back.concat());
        assert!(there.concat().iter().all(Command::tunes));
        assert!(!Command::SaveTuning.tunes() && !Command::UseSaved.tunes());
        for same in [&site, &tuned] {
            assert_eq!(same.steps_to(same, &desk()), []);
        }
    }

    #[test]
    fn auto_is_no_part_of_a_tuning_where_the_hall_leads() {
        let (state, off) = tuned();
        let tuned = Tuning::of(&state, &off);
        let mut now = tuned.clone();
        now.auto.clear();
        let mut desk = desk();
        assert_eq!(now.steps_to(&tuned, &desk).len(), 1);
        desk.strips[0].led_by_hall = true;
        assert_eq!(now.steps_to(&tuned, &desk), []);
    }

    #[test]
    fn what_was_set_to_what_the_site_says_is_no_difference() {
        let mut state = state();
        let as_the_site = SourceState {
            trim_db: Some(1.0),
            late_ms: Some(5.0),
        };
        let voice = state.strips.get_mut("voice").unwrap();
        voice.sources = [("radio".to_owned(), as_the_site)].into();
        // Set when the site file said something else.
        state.devices = vec![DeviceSet {
            insert: on_the_strip(0),
            from: compressor(-1.0),
            settings: compressor(-30.0),
            on: false,
        }];
        let set = Tuning::of(&state, &BTreeSet::new());
        assert_eq!(set.steps_to(&Tuning::default(), &desk()), []);
        assert_eq!(Tuning::default().steps_to(&set, &desk()), []);
    }

    #[test]
    fn a_tuning_is_put_back_and_faders_stay() {
        let (tuned, off) = tuned();
        let (mut now, mut now_off) = (state(), BTreeSet::new());
        now.strips.get_mut("voice").unwrap().fader_db = -9.0;
        Tuning::of(&tuned, &off).put(&mut now, &mut now_off);
        let mut expected = tuned;
        expected.strips.get_mut("voice").unwrap().fader_db = -9.0;
        assert_eq!((now, now_off), (expected, off));
        let (mut again, mut again_off) = (state(), [on_the_strip(1)].into());
        Tuning::default().put(&mut again, &mut again_off);
        assert_eq!((again, again_off), (state(), BTreeSet::new()));
    }

    #[test]
    fn it_outlives_a_file() {
        let (state, off) = tuned();
        let tuned = Tuning::of(&state, &off);
        let text = serde_json::to_string(&tuned).unwrap();
        assert_eq!(serde_json::from_str::<Tuning>(&text).unwrap(), tuned);
    }
}
