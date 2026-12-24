//! The side of the mixer that is not the sound thread: it is told what to
//! change, and says how it goes.

use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

use sx_dsp::pan;

use crate::engine::{Settings, SourceSettings, StripSettings, Tap};
use crate::frames;
use crate::shared::{Shared, SourceShared};
use crate::site::{LATE_MS, Site, SiteError, SourceSite, StripSite, TRIM_DB, within};
use crate::state::{Listen, State, StripState, SubmasterState, fader, fader_db};

/// Why something was not changed.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum ChangeError {
    #[error("there is no {what} {id:?}")]
    Unknown { what: &'static str, id: String },
    #[error("{who} would need {missing_ms:.1} ms more than the total delay of {total_ms} ms has")]
    TooLate {
        who: String,
        missing_ms: f64,
        total_ms: f64,
    },
    #[error(transparent)]
    Site(#[from] SiteError),
}

/// The highest levels since they were last read, linear, left and right.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Peaks {
    /// After fader, pan and mute.
    pub strips: Vec<[f64; 2]>,
    /// Every source of every strip after its trim and its inserts, chosen or
    /// not.
    pub sources: Vec<Vec<[f64; 2]>>,
    /// After the fader.
    pub submasters: Vec<[f64; 2]>,
    /// As it is sent.
    pub stream: [f64; 2],
    /// The lowest gain of the safety limiter; one when it did nothing.
    pub limiter: f64,
}

/// How the mixer runs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Health {
    /// Blocks computed.
    pub blocks: u64,
    /// Frames that never came: their place in the stream is silent.
    pub lost_frames: u64,
    /// How often the media time went back.
    pub restarts: u64,
    /// Blocks an insert returned broken and that were silenced.
    pub broken: u64,
    /// What each source of each strip waits, in frames. Less than nothing: its
    /// path needs that much more time than there is, and it is heard late.
    pub waits: Vec<Vec<i64>>,
}

/// Changes the mixer and reads it. What it says is the state, whether or not
/// sound runs.
pub struct Control {
    site: Site,
    state: State,
    settings: triple_buffer::Input<Settings>,
    shared: Arc<Shared>,
}

/// What the sound thread has to know of `state`.
pub(crate) fn settings(site: &Site, state: &State) -> Settings {
    let strips = site.strips.iter().map(|strip| {
        let set = state.strips.get(&strip.id);
        let (left, right) = pan(set.map_or(0.0, |s| s.pan));
        let gain = match set {
            Some(set) if !set.muted => fader(set.fader_db),
            _ => 0.0,
        };
        let chosen = strip
            .sources
            .iter()
            .position(|source| set.is_some_and(|s| s.source == source.id));
        StripSettings {
            sides: [left * gain, right * gain],
            source: chosen.unwrap_or(0),
            sources: strip
                .sources
                .iter()
                .map(|source| SourceSettings {
                    trim: 10_f64.powf(source.trim_db / 20.0),
                    late: frames(source.late_ms, site.rate),
                })
                .collect(),
        }
    });
    let submasters =
        site.submasters
            .iter()
            .map(|submaster| match state.submasters.get(&submaster.id) {
                Some(set) if !set.muted => fader(set.fader_db),
                _ => 0.0,
            });
    let listen = match &state.listen {
        Listen::Stream => None,
        Listen::Strip(id) => site.strips.iter().position(|s| s.id == *id).map(Tap::Strip),
        Listen::Submaster(id) => {
            let place = site.submasters.iter().position(|s| s.id == *id);
            place.map(Tap::Submaster)
        }
    };
    Settings {
        strips: strips.collect(),
        submasters: submasters.collect(),
        listen: listen.unwrap_or_default(),
    }
}

impl Control {
    pub(crate) fn new(
        site: Site,
        state: State,
        settings: triple_buffer::Input<Settings>,
        shared: Arc<Shared>,
    ) -> Self {
        Self {
            site,
            state,
            settings,
            shared,
        }
    }

    /// The site with the trims and latenesses as they are now.
    #[must_use]
    pub fn site(&self) -> &Site {
        &self.site
    }

    /// Everything the operator has set.
    #[must_use]
    pub fn state(&self) -> &State {
        &self.state
    }

    fn tell(&mut self) {
        self.settings.write(settings(&self.site, &self.state));
    }

    fn strip(&mut self, id: &str) -> Result<&mut StripState, ChangeError> {
        self.state
            .strips
            .get_mut(id)
            .ok_or_else(|| unknown("strip", id))
    }

    fn submaster(&mut self, id: &str) -> Result<&mut SubmasterState, ChangeError> {
        self.state
            .submasters
            .get_mut(id)
            .ok_or_else(|| unknown("submaster", id))
    }

    fn strip_site(&mut self, id: &str) -> Result<&mut StripSite, ChangeError> {
        self.site
            .strips
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or_else(|| unknown("strip", id))
    }

    fn source(&mut self, strip: &str, id: &str) -> Result<&mut SourceSite, ChangeError> {
        self.strip_site(strip)?
            .sources
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or_else(|| unknown("source", id))
    }

    /// Frames that are left for the lateness of a source and its wait.
    fn room(&self, strip: &str, source: &str) -> Result<i64, ChangeError> {
        let mut strips = self.site.strips.iter().zip(&self.shared.strips);
        let (site, said) = strips
            .find(|(site, _)| site.id == strip)
            .ok_or_else(|| unknown("strip", strip))?;
        let mut sources = site.sources.iter().zip(&said.sources);
        let (_, said) = sources
            .find(|(site, _)| site.id == source)
            .ok_or_else(|| unknown("source", source))?;
        Ok(said.room.load(Relaxed))
    }

    /// Moves a strip's fader to `db`; everything from -90 dB down is closed.
    ///
    /// # Errors
    ///
    /// Fails when there is no such strip or the value is over 6 dB; nothing is
    /// changed then. The same holds for every change below.
    pub fn set_strip_fader(&mut self, strip: &str, db: f64) -> Result<(), ChangeError> {
        let db = fader_db(|| format!("the strip {strip:?}"), db)?;
        self.strip(strip)?.fader_db = db;
        self.tell();
        Ok(())
    }

    /// Mutes a strip or opens it.
    ///
    /// # Errors
    ///
    /// Fails when there is no such strip.
    pub fn mute_strip(&mut self, strip: &str, muted: bool) -> Result<(), ChangeError> {
        self.strip(strip)?.muted = muted;
        self.tell();
        Ok(())
    }

    /// Places a strip between left (-1) and right (1).
    ///
    /// # Errors
    ///
    /// Fails when there is no such strip or the value is out of range.
    pub fn set_pan(&mut self, strip: &str, pan: f64) -> Result<(), ChangeError> {
        let who = || format!("the strip {strip:?}");
        let pan = within(who, "a pan of", pan, (-1.0, 1.0))?;
        self.strip(strip)?.pan = pan;
        self.tell();
        Ok(())
    }

    /// Chooses the source a strip is heard from.
    ///
    /// # Errors
    ///
    /// Fails when there is no such strip or it has no such source.
    pub fn choose(&mut self, strip: &str, source: &str) -> Result<(), ChangeError> {
        let chosen = self.source(strip, source)?.id.clone();
        self.strip(strip)?.source = chosen;
        self.tell();
        Ok(())
    }

    /// Corrects the level of a source by `db`.
    ///
    /// # Errors
    ///
    /// Fails when there is no such source or the value is out of range.
    pub fn set_trim(&mut self, strip: &str, source: &str, db: f64) -> Result<(), ChangeError> {
        let who = || format!("the source {source:?} of the strip {strip:?}");
        let db = within(who, "a trim (dB) of", db, TRIM_DB)?;
        self.source(strip, source)?.trim_db = db;
        self.tell();
        Ok(())
    }

    /// Says how much later than the others a source arrives.
    ///
    /// # Errors
    ///
    /// Fails when there is no such source, when the value is out of range, and
    /// when the total delay has no room for it.
    pub fn set_late(&mut self, strip: &str, source: &str, ms: f64) -> Result<(), ChangeError> {
        let who = || format!("the source {source:?} of the strip {strip:?}");
        let ms = within(who, "a lateness (ms) of", ms, LATE_MS)?;
        let rate = self.site.rate;
        let missing = frames(ms, rate) - self.room(strip, source)?;
        if missing > 0 {
            return Err(ChangeError::TooLate {
                who: who(),
                missing_ms: missing as f64 * 1000.0 / f64::from(rate),
                total_ms: self.site.total_ms,
            });
        }
        self.source(strip, source)?.late_ms = ms;
        self.tell();
        Ok(())
    }

    /// Moves a submaster's fader to `db`; everything from -90 dB down is
    /// closed.
    ///
    /// # Errors
    ///
    /// Fails when there is no such submaster or the value is over 6 dB.
    pub fn set_submaster_fader(&mut self, submaster: &str, db: f64) -> Result<(), ChangeError> {
        let db = fader_db(|| format!("the submaster {submaster:?}"), db)?;
        self.submaster(submaster)?.fader_db = db;
        self.tell();
        Ok(())
    }

    /// Mutes a submaster or opens it.
    ///
    /// # Errors
    ///
    /// Fails when there is no such submaster.
    pub fn mute_submaster(&mut self, submaster: &str, muted: bool) -> Result<(), ChangeError> {
        self.submaster(submaster)?.muted = muted;
        self.tell();
        Ok(())
    }

    /// Chooses what the operator's headphones get.
    ///
    /// # Errors
    ///
    /// Fails when there is no such strip or submaster.
    pub fn listen(&mut self, to: Listen) -> Result<(), ChangeError> {
        match &to {
            Listen::Stream => {}
            Listen::Strip(id) => {
                self.strip(id)?;
            }
            Listen::Submaster(id) => {
                self.submaster(id)?;
            }
        }
        self.state.listen = to;
        self.tell();
        Ok(())
    }

    /// The highest levels since the last call.
    #[must_use]
    pub fn take_peaks(&self) -> Peaks {
        let strips = &self.shared.strips;
        Peaks {
            strips: strips.iter().map(|s| s.peak.take()).collect(),
            sources: strips
                .iter()
                .map(|s| s.sources.iter().map(|s| s.peak.take()).collect())
                .collect(),
            submasters: self.shared.submasters.iter().map(|s| s.take()).collect(),
            stream: self.shared.stream.take(),
            limiter: self.shared.limiter.take(),
        }
    }

    /// How the mixer runs.
    #[must_use]
    pub fn health(&self) -> Health {
        let shared = &self.shared;
        let wait = |(site, said): (&SourceSite, &SourceShared)| {
            said.room.load(Relaxed) - frames(site.late_ms, self.site.rate)
        };
        let strips = self.site.strips.iter().zip(&shared.strips);
        let waits = strips.map(|(site, said)| {
            let sources = site.sources.iter().zip(&said.sources);
            sources.map(wait).collect()
        });
        Health {
            blocks: shared.blocks.load(Relaxed),
            lost_frames: shared.lost_frames.load(Relaxed),
            restarts: shared.restarts.load(Relaxed),
            broken: shared.broken.load(Relaxed),
            waits: waits.collect(),
        }
    }
}

fn unknown(what: &'static str, id: &str) -> ChangeError {
    ChangeError::Unknown {
        what,
        id: id.to_owned(),
    }
}
