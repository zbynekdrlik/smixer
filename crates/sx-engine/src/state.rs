//! What the operator sets, checked against the site.

use std::collections::BTreeMap;

use sx_proto::{
    DeviceSet, FADER_MAX_DB, FADER_MIN_DB, LATE_MS, Learned, Listen, POINT_LUFS, SourceState,
    State, StripState, SubmasterState, TRIM_DB,
};

use crate::site::{InsertSite, Site, SiteError, SourceSite, StripSite, within};

/// The gain of a fader at `db`.
#[must_use]
pub fn fader(db: f64) -> f64 {
    if db <= FADER_MIN_DB {
        0.0
    } else {
        10_f64.powf(db.min(FADER_MAX_DB) / 20.0)
    }
}

/// `db` as a fader takes it.
pub(crate) fn fader_db(who: impl FnOnce() -> String, db: f64) -> Result<f64, SiteError> {
    let range = (f64::NEG_INFINITY, FADER_MAX_DB);
    Ok(within(who, "a fader (dB) at", db, range)?.max(FADER_MIN_DB))
}

/// The trim (dB) and the lateness (ms) of a source: as they were set, else as
/// the site file has them.
pub(crate) fn as_set(source: &SourceSite, strip: Option<&StripState>) -> (f64, f64) {
    let set = strip.and_then(|strip| strip.sources.get(&source.id));
    let set = set.copied().unwrap_or_default();
    (
        set.trim_db.unwrap_or(source.trim_db),
        set.late_ms.unwrap_or(source.late_ms),
    )
}

/// What [`Control::trim_by`](crate::Control::trim_by) did to the source of a
/// strip.
#[derive(Clone, Debug, PartialEq)]
pub struct Trimmed {
    pub strip: String,
    pub source: String,
    /// The trim before it and after it, as [`SourceState`] has it.
    pub before: Option<f64>,
    pub after: Option<f64>,
}

impl Trimmed {
    /// Takes it back in what is set. False: it has another trim by now.
    pub fn back_in(&self, state: &mut State) -> bool {
        let Some(strip) = state.strips.get_mut(&self.strip) else {
            return false;
        };
        let mut set = strip.sources.get(&self.source).copied().unwrap_or_default();
        if set.trim_db != self.after {
            return false;
        }
        set.trim_db = self.before;
        if set == SourceState::default() {
            strip.sources.remove(&self.source);
        } else {
            strip.sources.insert(self.source.clone(), set);
        }
        true
    }
}

/// A point that was saved, when it is a possible one.
fn point(saved: Option<f64>) -> Option<f64> {
    saved.filter(|lufs| within(String::new, "", *lufs, POINT_LUFS).is_ok())
}

/// What was saved for the sources `strip` has, as far as it is a possible
/// value and another one than the site file's.
fn sources(strip: &StripSite, saved: &StripState) -> BTreeMap<String, SourceState> {
    let sources = strip.sources.iter().filter_map(|source| {
        let saved = saved.sources.get(&source.id)?;
        let new = |value: Option<f64>, site: f64, range| {
            value.filter(|v| *v != site && within(String::new, "", *v, range).is_ok())
        };
        let state = SourceState {
            trim_db: new(saved.trim_db, source.trim_db, TRIM_DB),
            late_ms: new(saved.late_ms, source.late_ms, LATE_MS),
        };
        (state != SourceState::default()).then(|| (source.id.clone(), state))
    });
    sources.collect()
}

/// What was saved for the devices of ours the site has, as far as the site file
/// still says of them what it said then, and they can be set so.
fn devices(site: &Site, saved: &State) -> Vec<DeviceSet> {
    let devices = site.inserts().filter_map(|(id, insert)| {
        let site = insert.device()?;
        let saved = saved.devices.iter().find(|set| set.insert == id)?;
        let fits = saved.from == site
            && site.can_become(&saved.settings)
            && saved.settings.check().is_ok()
            && (saved.settings != site || !saved.on);
        fits.then(|| saved.clone())
    });
    devices.collect()
}

/// What was saved of the plug-ins the site has.
fn learned(site: &Site, saved: &State) -> Vec<Learned> {
    let is_there = |learned: &&Learned| {
        let of = &learned.plugin;
        let mut inserts = site.inserts();
        inserts.any(|(id, insert)| match insert {
            InsertSite::Plugins(chain) => id == of.insert && of.plugin < chain.plugins.len(),
            _ => false,
        })
    };
    saved.learned.iter().filter(is_there).cloned().collect()
}

/// The state a mixer of `site` starts with: what `saved` says about the
/// strips, submasters and sources the site has, and for the rest faders at
/// 0 dB, everything muted, the first source. Values out of range are taken as
/// if nothing was saved.
#[must_use]
pub fn state_for(site: &Site, saved: &State) -> State {
    let strips = site.strips.iter().map(|strip| {
        let first = strip.sources.first().map(|s| s.id.clone());
        let mut state = StripState {
            fader_db: 0.0,
            pan: 0.0,
            muted: true,
            source: first.unwrap_or_default(),
            sources: BTreeMap::new(),
            point_lufs: None,
            auto: false,
        };
        if let Some(saved) = saved.strips.get(&strip.id) {
            if let Ok(db) = fader_db(String::new, saved.fader_db) {
                state.fader_db = db;
                state.muted = saved.muted;
            }
            if (-1.0..=1.0).contains(&saved.pan) {
                state.pan = saved.pan;
            }
            if strip.sources.iter().any(|s| s.id == saved.source) {
                state.source.clone_from(&saved.source);
            }
            state.sources = sources(strip, saved);
            state.point_lufs = point(saved.point_lufs);
            state.auto = saved.auto && !strip.led_by_hall;
        }
        (strip.id.clone(), state)
    });
    let submasters = site.submasters.iter().map(|submaster| {
        let saved = saved.submasters.get(&submaster.id);
        let state = saved
            .and_then(|saved| {
                Some(SubmasterState {
                    fader_db: fader_db(String::new, saved.fader_db).ok()?,
                    muted: saved.muted,
                    point_lufs: point(saved.point_lufs),
                    by_hand: saved.by_hand,
                })
            })
            .unwrap_or(SubmasterState {
                fader_db: 0.0,
                muted: true,
                point_lufs: None,
                by_hand: false,
            });
        (submaster.id.clone(), state)
    });
    State {
        strips: strips.collect(),
        submasters: submasters.collect(),
        listen: if site.has(&saved.listen) {
            saved.listen.clone()
        } else {
            Listen::Stream
        },
        devices: devices(site, saved),
        learned: learned(site, saved),
    }
}

#[cfg(test)]
mod tests {
    use sx_proto::{CompressorSettings, DeviceSettings};
    use sx_proto::{InsertId, Place, PluginId};

    use super::*;
    use crate::site::{PluginSite, PluginsSite, SubmasterSite};

    fn site() -> Site {
        let source = |id: &str| SourceSite {
            id: id.into(),
            name: id.into(),
            channels: vec!["In".into()],
            trim_db: 0.0,
            late_ms: 0.0,
            inserts: Vec::new(),
        };
        Site {
            rate: 96_000,
            total_ms: 1000.0,
            faders_ahead_ms: 0.0,
            submasters: vec![SubmasterSite {
                id: "speech".into(),
                name: "Speech".into(),
                about: String::new(),
                key: Vec::new(),
                inserts: Vec::new(),
            }],
            strips: vec![StripSite {
                id: "voice".into(),
                name: "Voice".into(),
                submaster: "speech".into(),
                led_by_hall: false,
                silent_while: None,
                inserts: Vec::new(),
                sources: vec![source("cable"), source("radio")],
            }],
        }
    }

    #[test]
    fn a_fader_goes_from_closed_to_six_decibels() {
        assert_eq!(fader(0.0), 1.0);
        assert!((fader(6.0) - 1.995_262_314_968_88).abs() < 1e-12);
        assert_eq!(fader(60.0), fader(6.0));
        assert!((fader(-20.0) - 0.1).abs() < 1e-15);
        assert!(fader(-89.9) > 0.0);
        assert_eq!(fader(-90.0), 0.0);
        assert_eq!(fader(f64::NEG_INFINITY), 0.0);
        assert_eq!(fader_db(String::new, f64::NEG_INFINITY), Ok(-90.0));
        assert!(fader_db(String::new, 6.1).is_err());
        assert!(fader_db(String::new, f64::NAN).is_err());
    }

    #[test]
    fn a_mixer_nobody_set_is_muted_at_zero_decibels() {
        let state = state_for(&site(), &State::default());
        assert_eq!(
            state.strips["voice"],
            StripState {
                auto: false,
                fader_db: 0.0,
                pan: 0.0,
                muted: true,
                source: "cable".into(),
                sources: BTreeMap::new(),
                point_lufs: None,
            }
        );
        assert_eq!(
            state.submasters["speech"],
            SubmasterState {
                fader_db: 0.0,
                muted: true,
                point_lufs: None,
                by_hand: false,
            }
        );
        assert_eq!(state.listen, Listen::Stream);
    }

    #[test]
    fn what_was_saved_comes_back_and_what_is_gone_does_not() {
        let mut saved = state_for(&site(), &State::default());
        saved.strips.insert(
            "voice".into(),
            StripState {
                auto: true,
                fader_db: -6.5,
                pan: 0.25,
                muted: false,
                source: "radio".into(),
                sources: BTreeMap::from([(
                    "radio".into(),
                    SourceState {
                        trim_db: Some(1.5),
                        late_ms: Some(-3.0),
                    },
                )]),
                point_lufs: Some(-23.0),
            },
        );
        saved
            .strips
            .insert("gone".into(), saved.strips["voice"].clone());
        saved.submasters.insert(
            "speech".into(),
            SubmasterState {
                fader_db: 1.0,
                muted: false,
                point_lufs: Some(-40.0),
                by_hand: true,
            },
        );
        saved.listen = Listen::Strip("voice".into());
        let text = serde_json::to_string(&saved).unwrap();
        let read: State = serde_json::from_str(&text).unwrap();
        assert_eq!(read, saved);
        let state = state_for(&site(), &read);
        saved.strips.remove("gone");
        assert_eq!(state, saved);

        saved.listen = Listen::Strip("gone".into());
        assert_eq!(state_for(&site(), &saved).listen, Listen::Stream);
        saved.listen = Listen::Submaster("speech".into());
        assert_eq!(state_for(&site(), &saved).listen, saved.listen);
    }

    #[test]
    fn what_was_set_on_a_device_counts_until_the_site_file_says_something_new() {
        let wall = |threshold_db| CompressorSettings {
            threshold_db,
            ratio: f64::INFINITY,
            attack_ms: 0.1,
            release_ms: 100.0,
            knee_db: 0.0,
            gain_db: 0.0,
            look_ahead_ms: 5.0,
        };
        let at = |place: Place, nth| InsertId { at: place, nth };
        let voice = || Place::Strip("voice".into());
        let mut site = site();
        site.strips[0].inserts = vec![InsertSite::Compressor(wall(-9.0))];
        site.submasters[0].inserts = vec![
            InsertSite::Plugins(PluginsSite {
                plugins: Vec::new(),
            }),
            InsertSite::Compressor(wall(-3.0)),
        ];
        let set = |insert, from, to, on| DeviceSet {
            insert,
            from: DeviceSettings::Compressor(wall(from)),
            settings: DeviceSettings::Compressor(wall(to)),
            on,
        };
        let speech = || at(Place::Submaster("speech".into()), 1);
        let good = [
            set(at(voice(), 0), -9.0, -12.0, true),
            set(speech(), -3.0, -3.0, false),
        ];
        let mut saved = State {
            devices: good.to_vec(),
            ..State::default()
        };
        let text = serde_json::to_string(&saved).unwrap();
        assert_eq!(serde_json::from_str::<State>(&text).unwrap(), saved);
        assert_eq!(state_for(&site, &saved).devices, good);

        let mut longer = set(at(voice(), 0), -9.0, -12.0, true);
        longer.settings = DeviceSettings::Compressor(CompressorSettings {
            look_ahead_ms: 6.0,
            ..wall(-12.0)
        });
        saved.devices = vec![
            // Another site file since then.
            set(at(voice(), 0), -8.0, -12.0, true),
            // As the site file has it.
            set(speech(), -3.0, -3.0, true),
            // No device, and no place.
            set(at(Place::Submaster("speech".into()), 0), -3.0, -5.0, true),
            set(at(voice(), 1), -9.0, -5.0, true),
        ];
        assert_eq!(state_for(&site, &saved).devices, []);
        for wrong in [longer, set(at(voice(), 0), -9.0, 7.0, true)] {
            saved.devices = vec![wrong];
            assert_eq!(state_for(&site, &saved).devices, []);
        }
    }

    #[test]
    fn what_a_plug_in_learned_is_known_while_it_is_there() {
        let plugin = PluginSite {
            file: "a.vst3".into(),
            settings: None,
        };
        let mut site = site();
        site.strips[0].inserts = vec![InsertSite::Plugins(PluginsSite {
            plugins: vec![plugin.clone(), plugin],
        })];
        let learned = |strip: &str, nth, plugin| Learned {
            plugin: PluginId {
                insert: InsertId {
                    at: Place::Strip(strip.into()),
                    nth,
                },
                plugin,
            },
            from: "00ff".into(),
            at: 1_798_000_000,
            lufs: (plugin == 1).then_some(-23.4),
        };
        let there = [learned("voice", 0, 0), learned("voice", 0, 1)];
        let gone = [
            learned("voice", 0, 2),
            learned("voice", 1, 0),
            learned("gone", 0, 0),
        ];
        let saved = State {
            learned: [&there[..], &gone[..]].concat(),
            ..State::default()
        };
        let text = serde_json::to_string(&saved).unwrap();
        let read = serde_json::from_str(&text).unwrap();
        assert_eq!(saved, read);
        assert_eq!(state_for(&site, &read).learned, there);
        site.strips[0].inserts = Vec::new();
        assert_eq!(state_for(&site, &read).learned, []);
    }

    #[test]
    fn a_place_inside_a_path_is_listened_to_while_it_is_there() {
        let mut site = site();
        site.strips[0].sources[1].inserts = vec![InsertSite::Plugins(PluginsSite {
            plugins: Vec::new(),
        })];
        let radio = |strip: &str, source: &str| Place::Source {
            strip: strip.into(),
            source: source.into(),
        };
        for (at, behind, there) in [
            (radio("voice", "radio"), 0, true),
            (radio("voice", "radio"), 1, true),
            (radio("voice", "radio"), 2, false),
            (radio("voice", "cable"), 0, true),
            (radio("voice", "cable"), 1, false),
            (radio("voice", "gone"), 0, false),
            (radio("gone", "radio"), 0, false),
            (Place::Strip("voice".into()), 0, true),
            (Place::Strip("gone".into()), 0, false),
            (Place::Submaster("speech".into()), 0, true),
            (Place::Submaster("voice".into()), 0, false),
        ] {
            let listen = Listen::Inside { at, behind };
            let saved = State {
                listen: listen.clone(),
                ..State::default()
            };
            let wanted = if there { listen } else { Listen::Stream };
            assert_eq!(state_for(&site, &saved).listen, wanted);
        }
    }

    #[test]
    fn a_broken_value_is_taken_as_not_saved() {
        let mut saved = state_for(&site(), &State::default());
        let voice = saved.strips.get_mut("voice").unwrap();
        *voice = StripState {
            auto: false,
            fader_db: 40.0,
            pan: f64::NAN,
            muted: false,
            source: "gone".into(),
            sources: BTreeMap::from([
                (
                    "cable".into(),
                    SourceState {
                        trim_db: Some(41.0),
                        late_ms: Some(f64::NAN),
                    },
                ),
                (
                    "radio".into(),
                    SourceState {
                        trim_db: Some(0.0),
                        late_ms: Some(0.0),
                    },
                ),
                (
                    "gone".into(),
                    SourceState {
                        trim_db: Some(1.0),
                        late_ms: None,
                    },
                ),
            ]),
            point_lufs: Some(0.1),
        };
        let speech = saved.submasters.get_mut("speech").unwrap();
        *speech = SubmasterState {
            fader_db: f64::NAN,
            muted: false,
            point_lufs: Some(-20.0),
            by_hand: true,
        };
        assert_eq!(
            state_for(&site(), &saved),
            state_for(&site(), &State::default())
        );
    }
}
