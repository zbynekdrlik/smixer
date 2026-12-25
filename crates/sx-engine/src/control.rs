//! The side of the mixer that is not the sound thread: it is told what to
//! change, and says how it goes.

use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

use sx_dsp::pan;

use crate::device::DeviceHand;
use crate::ears::Ears;
use crate::engine::{Path, Plan, Settings, SourceSettings, StripSettings, Tap};
use crate::shared::{InsertShared, Shared};
use crate::site::{Site, SiteError, SourceSite, StripSite, within};
use crate::state::{as_set, fader, fader_db};
use crate::{Surroundings, frames, look_ahead};
use sx_dsp::DeviceSettings;
use sx_proto::{
    DeviceSet, Fader, InsertId, LATE_MS, Listen, POINT_LUFS, Place, SourceState, State, StripState,
    SubmasterState, TRIM_DB,
};

/// Why something was not changed.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum ChangeError {
    #[error("there is no {what} {id:?}")]
    Unknown { what: &'static str, id: String },
    #[error("there is nothing to listen to behind {behind} inserts of {at}")]
    NoSuchPlace { at: Place, behind: usize },
    #[error("the insert {nth} of {at} is no device of the mixer's own")]
    NoDevice { at: Place, nth: usize },
    #[error(
        "the insert {nth} of {at}: what it is, its look-ahead, what it goes by and the shapes of its bands are set in the site file"
    )]
    Fixed { at: Place, nth: usize },
    #[error(
        "{who} would need {missing_ms:.1} ms more than the total delay of {total_ms} ms has before the faders"
    )]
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
    /// The same before them, so that a muted strip shows its sound too.
    pub strips_before: Vec<[f64; 2]>,
    /// Every source of every strip after its trim and its inserts, chosen or
    /// not.
    pub sources: Vec<Vec<[f64; 2]>>,
    /// After the fader.
    pub submasters: Vec<[f64; 2]>,
    /// Before it.
    pub submasters_before: Vec<[f64; 2]>,
    /// At every insert, in the order of [`Site::inserts`].
    pub inserts: Vec<InsertPeaks>,
    /// As it is sent.
    pub stream: [f64; 2],
    /// The lowest gain of the safety limiter; one when it did nothing.
    pub limiter: f64,
}

/// The highest levels at an insert.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct InsertPeaks {
    pub before: [f64; 2],
    pub behind: [f64; 2],
    /// The lowest gain of a device of ours, without what it changes the level
    /// by behind that; one for plug-ins.
    pub lowest: f64,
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
    /// What each source of each strip waits before the strip's fader, in
    /// frames. Less than nothing: its way there needs that much more time than
    /// there is, and it is heard late.
    pub waits: Vec<Vec<i64>>,
    /// What the sound of each strip waits behind its fader, in frames.
    pub held: Vec<i64>,
}

/// How long the network takes, in frames.
pub(crate) struct Network {
    /// The input channels of every source of every strip.
    inputs: Vec<Vec<[usize; 2]>>,
    /// From the stamps of its sound to the mixer.
    receive: Vec<Vec<i64>>,
    /// The same for channels nobody told of.
    built: i64,
    /// From the end of the mixer to the stream's stamp.
    send: i64,
}

impl Network {
    pub(crate) fn new(site: &Site, on: Surroundings<'_>) -> Self {
        let strips = site.strips.iter();
        let inputs: Vec<Vec<_>> = strips
            .map(|strip| strip.sources.iter().map(|s| s.inputs(on.inputs)).collect())
            .collect();
        Self {
            receive: inputs
                .iter()
                .map(|sources| vec![on.receive as i64; sources.len()])
                .collect(),
            built: on.receive as i64,
            send: on.send as i64,
            inputs,
        }
    }

    fn receive(&self, strip: usize, source: usize) -> i64 {
        let receive = self.receive.get(strip).and_then(|s| s.get(source));
        receive.copied().unwrap_or(self.built)
    }

    /// What it leaves of the times that end at the stream's stamp.
    fn plan(&self, site: &Site) -> Plan {
        let after = self.send + look_ahead(site.rate);
        Plan {
            total: frames(site.total_ms, site.rate) - after,
            faders_ahead: frames(site.faders_ahead_ms, site.rate) - after,
        }
    }
}

/// Changes the mixer and reads it. What it says is the state, whether or not
/// sound runs.
pub struct Control {
    site: Site,
    state: State,
    network: Network,
    settings: triple_buffer::Input<Settings>,
    devices: Vec<DeviceHand>,
    ears: Option<Ears>,
    shared: Arc<Shared>,
}

/// Where `place` is in the sound thread.
fn path(site: &Site, place: &Place) -> Option<Path> {
    let strip = |id: &String| site.strips.iter().position(|s| s.id == *id);
    match place {
        Place::Source { strip: id, source } => {
            let strip = strip(id)?;
            let mut sources = site.strips.get(strip)?.sources.iter();
            Some(Path::Source(strip, sources.position(|s| s.id == *source)?))
        }
        Place::Strip(id) => strip(id).map(Path::Strip),
        Place::Submaster(id) => {
            let place = site.submasters.iter().position(|s| s.id == *id);
            place.map(Path::Submaster)
        }
    }
}

/// What the sound thread has to know of `state`.
pub(crate) fn settings(site: &Site, state: &State, network: &Network) -> Settings {
    let strips = site.strips.iter().enumerate().map(|(place, strip)| {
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
            sources: (strip.sources.iter().enumerate())
                .map(|(nth, source)| {
                    let (trim_db, late_ms) = as_set(source, set);
                    SourceSettings {
                        trim: 10_f64.powf(trim_db / 20.0),
                        late: frames(late_ms, site.rate) + network.receive(place, nth),
                    }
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
        Listen::Inside { at, behind } => path(site, at).map(|path| Tap::Inside(path, *behind)),
    };
    Settings {
        strips: strips.collect(),
        submasters: submasters.collect(),
        listen: listen.unwrap_or_default(),
        plan: network.plan(site),
    }
}

impl Control {
    pub(crate) fn new(
        site: Site,
        state: State,
        network: Network,
        settings: triple_buffer::Input<Settings>,
        devices: Vec<DeviceHand>,
        ears: Ears,
        shared: Arc<Shared>,
    ) -> Self {
        Self {
            site,
            state,
            network,
            settings,
            devices,
            ears: Some(ears),
            shared,
        }
    }

    /// The operator's headphones for a thread of their own. There is one pair:
    /// whoever asks first has it.
    pub fn take_ears(&mut self) -> Option<Ears> {
        self.ears.take()
    }

    /// The site, as the mixer was built from it.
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
        let settings = settings(&self.site, &self.state, &self.network);
        self.settings.write(settings);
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

    /// A source of a strip: where they stand, and what the site says of it.
    fn source(&self, strip: &str, id: &str) -> Result<(usize, usize, &SourceSite), ChangeError> {
        let mut strips = self.site.strips.iter().enumerate();
        let (place, strip) = strips
            .find(|(_, s)| s.id == strip)
            .ok_or_else(|| unknown("strip", strip))?;
        let mut sources = strip.sources.iter().enumerate();
        let (nth, source) = sources
            .find(|(_, s)| s.id == id)
            .ok_or_else(|| unknown("source", id))?;
        Ok((place, nth, source))
    }

    /// Changes what was set on a source. What is as the site file has it is
    /// not kept, so that a new site file still counts.
    fn set_source(
        &mut self,
        strip: &str,
        source: &str,
        change: impl FnOnce(&mut SourceState, &SourceSite),
    ) -> Result<(), ChangeError> {
        let (_, _, site) = self.source(strip, source)?;
        let site = site.clone();
        let sources = &mut self.strip(strip)?.sources;
        let mut set = sources.get(source).copied().unwrap_or_default();
        change(&mut set, &site);
        if set == SourceState::default() {
            sources.remove(source);
        } else {
            sources.insert(source.to_owned(), set);
        }
        self.tell();
        Ok(())
    }

    /// Frames the inserts of a strip's submaster add.
    fn behind(&self, strip: &StripSite) -> i64 {
        let submasters = self.site.submasters.iter().zip(&self.shared.submasters);
        let mut submasters = submasters.filter(|(site, _)| site.id == strip.submaster);
        let submaster = submasters.next();
        submaster.map_or(0, |(_, said)| said.latency.load(Relaxed))
    }

    /// Frames that are left before the fader for the lateness of a source and
    /// its wait.
    fn room(&self, place: usize, nth: usize) -> i64 {
        let strip = self.site.strips.get(place);
        let after = strip.map_or(0, |strip| self.behind(strip));
        let before = self.shared.strips.get(place).map_or(0, |strip| {
            let source = strip.sources.get(nth);
            let source = source.map_or(0, |source| source.latency.load(Relaxed));
            source + strip.latency.load(Relaxed)
        });
        let plan = self.network.plan(&self.site);
        plan.room(before, after) - self.network.receive(place, nth)
    }

    /// Says how many frames the network takes: for each input channel from a
    /// sample's stamp at its sender to the block it comes in, and from the
    /// block the stream leaves in to its stamp. The waits take it up, so the
    /// total delay stays what it is, and the strips' faders where they are.
    /// Sound that is behind the faders already went there by what was known
    /// then: after a change of `receive` for all channels it is heard off by
    /// that change, until it is over.
    pub fn set_network(&mut self, receive: &[usize], send: usize) {
        let network = &mut self.network;
        network.send = send as i64;
        let sources = network.inputs.iter().zip(&mut network.receive);
        for (inputs, kept) in sources.flat_map(|(i, k)| i.iter().zip(k)) {
            let takes = inputs.iter().filter_map(|input| receive.get(*input)).max();
            *kept = takes.map_or(network.built, |takes| *takes as i64);
        }
        self.tell();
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
        self.source(strip, source)?;
        self.strip(strip)?.source = source.to_owned();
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
        self.set_source(strip, source, |set, site| {
            set.trim_db = Some(db).filter(|db| *db != site.trim_db);
        })
    }

    /// Keeps `lufs` as what the inserts of a strip or a submaster are tuned for,
    /// or forgets it. It changes nothing of the sound.
    ///
    /// # Errors
    ///
    /// Fails when there is no such strip or submaster or the value is out of
    /// range.
    pub fn set_point(&mut self, of: &Fader, lufs: Option<f64>) -> Result<(), ChangeError> {
        let who = || match of {
            Fader::Strip(id) => format!("the strip {id:?}"),
            Fader::Submaster(id) => format!("the submaster {id:?}"),
        };
        let lufs = lufs
            .map(|lufs| within(who, "a loudness (LUFS) at the inserts of", lufs, POINT_LUFS))
            .transpose()?;
        match of {
            Fader::Strip(id) => self.strip(id)?.point_lufs = lufs,
            Fader::Submaster(id) => self.submaster(id)?.point_lufs = lufs,
        }
        Ok(())
    }

    /// Says how much later than the others a source arrives.
    ///
    /// # Errors
    ///
    /// Fails when there is no such source, when the value is out of range, and
    /// when the total delay has no room for it before the strip's fader.
    pub fn set_late(&mut self, strip: &str, source: &str, ms: f64) -> Result<(), ChangeError> {
        let who = || format!("the source {source:?} of the strip {strip:?}");
        let ms = within(who, "a lateness (ms) of", ms, LATE_MS)?;
        let rate = self.site.rate;
        let (place, nth, _) = self.source(strip, source)?;
        let missing = frames(ms, rate) - self.room(place, nth);
        if missing > 0 {
            return Err(ChangeError::TooLate {
                who: who(),
                missing_ms: missing as f64 * 1000.0 / f64::from(rate),
                total_ms: self.site.total_ms,
            });
        }
        self.set_source(strip, source, |set, site| {
            set.late_ms = Some(ms).filter(|ms| *ms != site.late_ms);
        })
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

    /// Sets a device of ours to `settings`, and takes it out of the sound when
    /// it is not to be `on`. What is as the site file has it is not kept.
    ///
    /// # Errors
    ///
    /// Fails when there is no such device, when a setting is out of range, and
    /// when something would change that cannot while it plays.
    pub fn set_device(
        &mut self,
        insert: &InsertId,
        settings: DeviceSettings,
        on: bool,
    ) -> Result<(), ChangeError> {
        let InsertId { at, nth } = insert.clone();
        let mut hands = self.devices.iter_mut();
        let Some(hand) = hands.find(|hand| hand.insert == *insert) else {
            return Err(ChangeError::NoDevice { at, nth });
        };
        settings.check().map_err(|error| SiteError::Insert {
            who: at.to_string(),
            error,
        })?;
        if !hand.site.can_become(&settings) {
            return Err(ChangeError::Fixed { at, nth });
        }
        let devices = &mut self.state.devices;
        devices.retain(|set| set.insert != *insert);
        if !on || settings != hand.site {
            devices.push(DeviceSet {
                insert: insert.clone(),
                from: hand.site.clone(),
                settings: settings.clone(),
                on,
            });
        }
        hand.set(settings, on);
        Ok(())
    }

    /// Chooses what the operator's headphones get.
    ///
    /// # Errors
    ///
    /// Fails when there is no such strip, submaster or place.
    pub fn listen(&mut self, to: Listen) -> Result<(), ChangeError> {
        if !self.site.has(&to) {
            return Err(match to {
                // The site has it always.
                Listen::Stream => return Ok(()),
                Listen::Strip(id) => unknown("strip", &id),
                Listen::Submaster(id) => unknown("submaster", &id),
                Listen::Inside { at, behind } => ChangeError::NoSuchPlace { at, behind },
            });
        }
        self.state.listen = to;
        self.tell();
        Ok(())
    }

    /// The highest levels since the last call.
    #[must_use]
    pub fn take_peaks(&self) -> Peaks {
        let strips = &self.shared.strips;
        let submasters = &self.shared.submasters;
        let paths = strips.iter().flat_map(|strip| {
            let sources = strip.sources.iter().map(|source| &source.inserts);
            sources.chain([&strip.inserts])
        });
        let paths = paths.chain(submasters.iter().map(|s| &s.inserts));
        Peaks {
            inserts: paths.flatten().map(at).collect(),
            strips: strips.iter().map(|s| s.levels.after.take()).collect(),
            strips_before: strips.iter().map(|s| s.levels.before.take()).collect(),
            sources: strips
                .iter()
                .map(|s| s.sources.iter().map(|s| s.peak.take()).collect())
                .collect(),
            submasters: submasters.iter().map(|s| s.levels.after.take()).collect(),
            submasters_before: submasters.iter().map(|s| s.levels.before.take()).collect(),
            stream: self.shared.stream.take(),
            limiter: self.shared.limiter.take(),
        }
    }

    /// How the mixer runs.
    #[must_use]
    pub fn health(&self) -> Health {
        let shared = &self.shared;
        let waits = self.site.strips.iter().enumerate().map(|(place, strip)| {
            let set = self.state.strips.get(&strip.id);
            let sources = strip.sources.iter().enumerate().map(|(nth, source)| {
                let (_, late_ms) = as_set(source, set);
                self.room(place, nth) - frames(late_ms, self.site.rate)
            });
            sources.collect()
        });
        let plan = self.network.plan(&self.site);
        let held = self.site.strips.iter();
        let held = held.map(|strip| plan.held(self.behind(strip)));
        Health {
            blocks: shared.blocks.load(Relaxed),
            lost_frames: shared.lost_frames.load(Relaxed),
            restarts: shared.restarts.load(Relaxed),
            broken: shared.broken.load(Relaxed),
            waits: waits.collect(),
            held: held.collect(),
        }
    }
}

/// The levels at an insert since the last call.
fn at(insert: &InsertShared) -> InsertPeaks {
    InsertPeaks {
        before: insert.before.take(),
        behind: insert.behind.take(),
        lowest: insert.lowest.take(),
    }
}

fn unknown(what: &'static str, id: &str) -> ChangeError {
    ChangeError::Unknown {
        what,
        id: id.to_owned(),
    }
}
