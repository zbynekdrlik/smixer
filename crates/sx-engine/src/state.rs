//! What the operator sets, checked against the site.

use std::collections::BTreeMap;

use sx_proto::{
    FADER_MAX_DB, FADER_MIN_DB, LATE_MS, Listen, SourceState, State, StripState, SubmasterState,
    TRIM_DB,
};

use crate::site::{Site, SiteError, SourceSite, StripSite, within};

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
                })
            })
            .unwrap_or(SubmasterState {
                fader_db: 0.0,
                muted: true,
            });
        (submaster.id.clone(), state)
    });
    let strips: BTreeMap<_, _> = strips.collect();
    let submasters: BTreeMap<_, _> = submasters.collect();
    let known = match &saved.listen {
        Listen::Stream => true,
        Listen::Strip(id) => strips.contains_key(id),
        Listen::Submaster(id) => submasters.contains_key(id),
    };
    State {
        strips,
        submasters,
        listen: if known {
            saved.listen.clone()
        } else {
            Listen::Stream
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::site::SubmasterSite;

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
                key: None,
                inserts: Vec::new(),
            }],
            strips: vec![StripSite {
                id: "voice".into(),
                name: "Voice".into(),
                submaster: "speech".into(),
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
                fader_db: 0.0,
                pan: 0.0,
                muted: true,
                source: "cable".into(),
                sources: BTreeMap::new(),
            }
        );
        assert_eq!(
            state.submasters["speech"],
            SubmasterState {
                fader_db: 0.0,
                muted: true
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
    fn a_broken_value_is_taken_as_not_saved() {
        let mut saved = state_for(&site(), &State::default());
        let voice = saved.strips.get_mut("voice").unwrap();
        *voice = StripState {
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
        };
        let speech = saved.submasters.get_mut("speech").unwrap();
        *speech = SubmasterState {
            fader_db: f64::NAN,
            muted: false,
        };
        assert_eq!(
            state_for(&site(), &saved),
            state_for(&site(), &State::default())
        );
    }
}
