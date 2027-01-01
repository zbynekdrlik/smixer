//! The side of the mixer that is not the sound thread: it is told what to
//! change, and says how it goes.

use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use astack_core::is_due;
use astack_pan::constant_power::gains;

use crate::auto::Hold;
use crate::couple::{Compared, Pair};
use crate::ears::Ears;
use crate::engine::{
    Path, Plan, Settings, SourceSettings, StripSettings, SubmasterSettings, Tap, Turn,
};
use crate::loudness::Loud;
use crate::played::DeviceHand;
use crate::shared::{InsertShared, Shared};
use crate::site::{Site, SiteError, SourceSite, StripSite, within};
use crate::state::{Trimmed, as_set, fader, fader_db};
use crate::{Surroundings, frames, look_ahead};
use sx_proto::DeviceSettings;
use sx_proto::{
    DeviceSet, Fader, InsertId, LATE_MS, LEAD_DB, Learned, Listen, POINT_LUFS, Place, SourceId,
    SourceState, State, StripState, SubmasterState, TRIM_DB,
};

fn lateness(strip: &str, source: &str, ms: f64) -> Result<f64, SiteError> {
    let who = || format!("the source {source:?} of the strip {strip:?}");
    within(who, "a lateness (ms) of", ms, LATE_MS)
}

/// So many frames after its moment a tuning is in the stream everywhere: a chain
/// is switched by the quantum, and everything else by the block.
const FOLLOW: u64 = 4_096;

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
    #[error("how strong {0:?} is, is set by whoever mixes in the hall: AUTO would take it back")]
    LedByHall(String),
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
    /// Which of them came with more than fits, and were cut off.
    pub cut: Vec<Vec<bool>>,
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
    pair: Option<Pair>,
    /// The two sources that are compared, and how many comparisons there were.
    compared: Option<Compared>,
    comparisons: u32,
    /// See [`level_ears`](Self::level_ears).
    ears_db: f64,
    shared: Arc<Shared>,
    /// AUTO for every source of every strip.
    holds: Vec<Vec<Hold>>,
    /// What HOLD adds at each submaster.
    leads_db: Vec<f64>,
    /// The strips that are silent in the stream whatever their mute says.
    silenced: Vec<bool>,
    /// A whole tuning on its way into the stream.
    turn: Option<Turn>,
    /// Several changes are being made, and the sound is told of none yet.
    together: bool,
}

/// What AUTO heard and what it adds, for every source.
#[derive(Clone, Debug)]
pub struct Auto(Vec<Vec<Hold>>);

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

/// The place of the source that is heard.
fn chosen(strip: &StripSite, set: Option<&StripState>) -> usize {
    let mut sources = strip.sources.iter();
    let place = sources.position(|source| set.is_some_and(|set| set.source == source.id));
    place.unwrap_or(0)
}

/// Which strips are silent until somebody says that they need not be.
pub(crate) fn silenced(site: &Site) -> Vec<bool> {
    let strips = site.strips.iter();
    strips.map(|strip| strip.silent_while.is_some()).collect()
}

/// What the sound thread has to know of `state`, with what the `holds` of AUTO
/// add to the trims, what HOLD adds at each submaster, and the strips that are
/// `silenced` whatever their mute says.
pub(crate) fn settings(
    site: &Site,
    state: &State,
    network: &Network,
    holds: &[Vec<Hold>],
    leads_db: &[f64],
    silenced: &[bool],
) -> Settings {
    let strips = site.strips.iter().enumerate().map(|(place, strip)| {
        let set = state.strips.get(&strip.id);
        let (left, right) = gains(set.map_or(0.0, |s| s.pan));
        let is_silenced = silenced.get(place).copied().unwrap_or_default();
        let gain = match set {
            Some(set) if !set.muted && !is_silenced => fader(set.fader_db),
            _ => 0.0,
        };
        let holds = holds.get(place).filter(|_| set.is_some_and(|set| set.auto));
        StripSettings {
            sides: [left * gain, right * gain],
            source: chosen(strip, set),
            sources: (strip.sources.iter().enumerate())
                .map(|(nth, source)| {
                    let (trim_db, late_ms) = as_set(source, set);
                    let hold = holds.and_then(|holds| holds.get(nth));
                    let trim_db = trim_db + hold.map_or(0.0, Hold::offset_db);
                    SourceSettings {
                        trim: 10_f64.powf(trim_db / 20.0),
                        late: frames(late_ms, site.rate) + network.receive(place, nth),
                    }
                })
                .collect(),
        }
    });
    let submasters = site
        .submasters
        .iter()
        .enumerate()
        .map(|(place, submaster)| {
            let lead_db = leads_db.get(place).copied().unwrap_or_default();
            SubmasterSettings {
                gain: match state.submasters.get(&submaster.id) {
                    Some(set) if !set.muted => fader(set.fader_db),
                    _ => 0.0,
                },
                lead: 10_f64.powf(lead_db / 20.0),
            }
        });
    let listen = match &state.listen {
        Listen::Stream => None,
        Listen::Strip(id) => site.strips.iter().position(|s| s.id == *id).map(Tap::Strip),
        Listen::Submaster(id) => {
            let place = site.submasters.iter().position(|s| s.id == *id);
            place.map(Tap::Submaster)
        }
        Listen::Inside { at, behind } => path(site, at).map(|path| Tap::Inside(path, *behind)),
        Listen::Alike { at, behind } => path(site, at).map(|path| match path {
            _ if *behind => Tap::Inside(path, site.inserts_at(at).map_or(0, <[_]>::len)),
            // The devices of its source are its first ones.
            Path::Strip(strip) => {
                let set = site.strips.get(strip);
                let source = set.map_or(0, |set| chosen(set, state.strips.get(&set.id)));
                Tap::Inside(Path::Source(strip, source), 0)
            }
            _ => Tap::Inside(path, 0),
        }),
    };
    Settings {
        strips: strips.collect(),
        submasters: submasters.collect(),
        listen: listen.unwrap_or_default(),
        listen_gain: 1.0,
        plan: network.plan(site),
        turn: None,
        compared: None,
    }
}

impl Control {
    pub(crate) fn new(
        site: Site,
        state: State,
        network: Network,
        settings: triple_buffer::Input<Settings>,
        devices: Vec<DeviceHand>,
        (ears, pair): (Ears, Pair),
        shared: Arc<Shared>,
    ) -> Self {
        let holds = site.strips.iter();
        Self {
            holds: holds
                .map(|strip| vec![Hold::default(); strip.sources.len()])
                .collect(),
            leads_db: vec![0.0; site.submasters.len()],
            silenced: silenced(&site),
            site,
            state,
            network,
            settings,
            devices,
            ears: Some(ears),
            pair: Some(pair),
            compared: None,
            comparisons: 0,
            ears_db: 0.0,
            shared,
            turn: None,
            together: false,
        }
    }

    /// The operator's headphones for a thread of their own. There is one pair:
    /// whoever asks first has it.
    pub fn take_ears(&mut self) -> Option<Ears> {
        self.ears.take()
    }

    /// The sound of two sources for a thread of its own that compares them.
    /// There is one here too.
    pub fn take_pair(&mut self) -> Option<Pair> {
        self.pair.take()
    }

    /// Has the sound of these two sources come to whoever has the
    /// [`Pair`], as they come in, or no sound any more. What belongs to this
    /// comparison begins with the number that is told here.
    ///
    /// # Errors
    ///
    /// Fails when there is no such source.
    pub fn compare(&mut self, sources: Option<[&SourceId; 2]>) -> Result<u32, ChangeError> {
        let sources = sources.map(|two| self.places(two)).transpose()?;
        if sources.is_some() {
            self.comparisons += 1;
        }
        self.compared = sources.map(|sources| Compared {
            number: self.comparisons,
            sources,
        });
        self.tell();
        Ok(self.comparisons)
    }

    /// So many milliseconds the second source needs longer through the network
    /// than the first one: it comes in later by that, and is not later where it
    /// comes from.
    ///
    /// # Errors
    ///
    /// Fails when there is no such source.
    pub fn longer_ms(&self, sources: [&SourceId; 2]) -> Result<f64, ChangeError> {
        let receive = |(strip, nth)| self.network.receive(strip, nth);
        let [first, second] = self.places(sources)?.map(receive);
        Ok((second - first) as f64 * 1000.0 / f64::from(self.site.rate))
    }

    fn places(&self, [first, second]: [&SourceId; 2]) -> Result<[(usize, usize); 2], ChangeError> {
        let place = |of: &SourceId| {
            let found = self.source(&of.strip, &of.source);
            found.map(|(strip, nth, _)| (strip, nth))
        };
        Ok([place(first)?, place(second)?])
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

    fn settings(&self) -> Settings {
        Settings {
            listen_gain: 10_f64.powf(self.ears_db / 20.0),
            compared: self.compared,
            ..settings(
                &self.site,
                &self.state,
                &self.network,
                &self.holds,
                &self.leads_db,
                &self.silenced,
            )
        }
    }

    /// Makes several changes of faders, mutes and pans one change for the sound:
    /// no block has only some of them.
    ///
    /// # Errors
    ///
    /// Fails when one of them does, and then none is made.
    pub fn at_once(
        &mut self,
        changes: impl FnOnce(&mut Self) -> Result<(), ChangeError>,
    ) -> Result<(), ChangeError> {
        let before = self.state.clone();
        self.together = true;
        let changed = changes(self);
        self.together = false;
        if changed.is_err() {
            self.state = before;
        }
        self.tell();
        changed
    }

    fn tell(&mut self) {
        if self.together {
            return;
        }
        self.end_turn();
        let mut settings = self.settings();
        settings.turn.clone_from(&self.turn);
        self.settings.write(settings);
    }

    /// Has a whole tuning in the stream from one moment on, which is `margin`
    /// after the time the sound needs from its first change to the stream:
    /// everything that is set until then, trims, lateness and devices, counts
    /// from that moment. It is told, for the plug-ins, which are changed by
    /// whoever has them, and how long it takes. Without sound it is over at once.
    pub fn begin_turn(&mut self, margin: Duration) -> (u64, Duration) {
        let time = self.shared.time.load(Relaxed);
        if time == 0 {
            return (0, Duration::ZERO);
        }
        let plan = self.network.plan(&self.site);
        let strips = self.site.strips.iter().zip(&self.shared.strips);
        let longest = strips.map(|(site, strip)| {
            let sources = strip.sources.iter();
            let source = sources.map(|source| source.latency.load(Relaxed)).max();
            let after = self.behind(site);
            source.unwrap_or(0) + strip.latency.load(Relaxed) + after + plan.held(after)
        });
        let longest = longest.max();
        let rate = f64::from(self.site.rate);
        let margin = (margin.as_secs_f64() * rate) as u64;
        let left = longest.and_then(|it| u64::try_from(it).ok()).unwrap_or(0) + margin;
        let at = time + left;
        let before = self.settings().strips.into_iter();
        self.turn = Some(Turn {
            at,
            before: before.map(|strip| strip.sources).collect(),
        });
        (at, Duration::from_secs_f64(left as f64 / rate))
    }

    /// The moment of a tuning that is not in the stream everywhere yet; 0 when
    /// there is none.
    #[must_use]
    pub fn turn(&mut self) -> u64 {
        self.end_turn();
        self.turn.as_ref().map_or(0, |turn| turn.at)
    }

    /// Forgets a tuning that is in the stream.
    fn end_turn(&mut self) {
        let time = self.shared.time.load(Relaxed);
        self.turn = (self.turn.take()).filter(|turn| !is_due(turn.at + FOLLOW, time));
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
        let before = network.receive.clone();
        network.send = send as i64;
        let sources = network.inputs.iter().zip(&mut network.receive);
        for (inputs, kept) in sources.flat_map(|(i, k)| i.iter().zip(k)) {
            let takes = inputs.iter().filter_map(|input| receive.get(*input)).max();
            *kept = takes.map_or(network.built, |takes| *takes as i64);
        }
        if let Some(turn) = &mut self.turn {
            // It counts for the tuning that is on its way out, too.
            let more = before
                .iter()
                .flatten()
                .zip(network.receive.iter().flatten());
            for (source, (before, now)) in turn.before.iter_mut().flatten().zip(more) {
                source.late += now - before;
            }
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

    /// Has a strip silent in the stream whatever its mute says, or lets the mute
    /// count again. One that the site file has
    /// [silent while something runs](StripSite::silent_while) begins silent.
    ///
    /// # Errors
    ///
    /// Fails when there is no such strip.
    pub fn silence(&mut self, strip: &str, is_silent: bool) -> Result<(), ChangeError> {
        let place = self.site.strips.iter().position(|it| it.id == strip);
        let silenced = place.and_then(|place| self.silenced.get_mut(place));
        let silenced = silenced.ok_or_else(|| unknown("strip", strip))?;
        if *silenced != is_silent {
            *silenced = is_silent;
            self.tell();
        }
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
        let (place, nth, _) = self.source(strip, source)?;
        self.strip(strip)?.source = source.to_owned();
        self.hold(place, nth, Hold::begin);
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
        let (place, nth, _) = self.source(strip, source)?;
        self.hold(place, nth, Hold::changed);
        self.set_source(strip, source, |set, site| {
            set.trim_db = Some(db).filter(|db| *db != site.trim_db);
        })
    }

    /// Makes what comes to the first insert of a strip louder by `by_db`, at the
    /// source that is chosen, as far as a trim goes, and says what it did; see
    /// [`trim_back`](Self::trim_back). AUTO does that itself.
    ///
    /// # Errors
    ///
    /// Fails when there is no such strip.
    pub fn trim_by(&mut self, strip: &str, by_db: f64) -> Result<Option<Trimmed>, ChangeError> {
        let set = self.strip(strip)?.clone();
        if set.auto {
            return Ok(None);
        }
        let (_, _, source) = self.source(strip, &set.source)?;
        let trim = ((as_set(source, Some(&set)).0 + by_db) * 10.0).round() / 10.0;
        self.set_trim(strip, &set.source, trim.clamp(TRIM_DB.0, TRIM_DB.1))?;
        let trim_db = |set: &StripState| set.sources.get(&set.source)?.trim_db;
        let trimmed = Trimmed {
            before: trim_db(&set),
            after: trim_db(self.strip(strip)?),
            strip: strip.into(),
            source: set.source,
        };
        Ok(Some(trimmed).filter(|it| it.before != it.after))
    }

    /// Takes that back, unless somebody has set another trim since.
    ///
    /// # Errors
    ///
    /// Fails when there is no such source.
    pub fn trim_back(&mut self, trimmed: &Trimmed) -> Result<(), ChangeError> {
        let (place, nth, _) = self.source(&trimmed.strip, &trimmed.source)?;
        if trimmed.back_in(&mut self.state) {
            self.hold(place, nth, Hold::changed);
            self.tell();
        }
        Ok(())
    }

    /// Keeps what plug-ins learned. It changes nothing of the sound.
    pub fn know_learned(&mut self, learned: Vec<Learned>) {
        self.state.learned = learned;
    }

    fn hold(&mut self, place: usize, nth: usize, what: fn(&mut Hold)) {
        let hold = self.holds.get_mut(place).and_then(|it| it.get_mut(nth));
        hold.into_iter().for_each(what);
    }

    /// AUTO: has the mixer hold a strip's sound on its point, within
    /// [`AUTO_DB`](sx_proto::AUTO_DB) of the trim, or not any more. Then the trim
    /// alone counts again; see also [`keep_auto`](Self::keep_auto).
    ///
    /// # Errors
    ///
    /// Fails when there is no such strip, and when the hall leads it.
    pub fn set_auto(&mut self, strip: &str, on: bool) -> Result<(), ChangeError> {
        let mut led = self.site.strips.iter().filter(|site| site.led_by_hall);
        if on && led.any(|site| site.id == strip) {
            return Err(ChangeError::LedByHall(strip.to_owned()));
        }
        self.strip(strip)?.auto = on;
        self.tell();
        Ok(())
    }

    /// Makes what AUTO adds on a strip a part of the trims, so that nothing
    /// jumps when it is switched off.
    ///
    /// # Errors
    ///
    /// Fails when there is no such strip.
    pub fn keep_auto(&mut self, strip: &str) -> Result<(), ChangeError> {
        if !self.strip(strip)?.auto {
            return Ok(());
        }
        let strips = self.site.strips.iter().zip(&mut self.holds);
        let mut trims = Vec::new();
        for (site, holds) in strips.filter(|(site, _)| site.id == strip) {
            let set = self.state.strips.get(strip);
            for (source, hold) in site.sources.iter().zip(holds) {
                let added = hold.take();
                if added != 0.0 {
                    let trim = ((as_set(source, set).0 + added) * 10.0).round() / 10.0;
                    trims.push((source.id.clone(), trim.clamp(TRIM_DB.0, TRIM_DB.1)));
                }
            }
        }
        for (source, trim) in trims {
            self.set_trim(strip, &source, trim)?;
        }
        Ok(())
    }

    /// The state of AUTO, to come back to with [`put_auto`](Self::put_auto).
    #[must_use]
    pub fn auto(&self) -> Auto {
        Auto(self.holds.clone())
    }

    /// AUTO goes on as it was when `auto` was taken.
    pub fn put_auto(&mut self, auto: Auto) {
        let holds = self.holds.iter_mut().flatten();
        for (hold, then) in holds.zip(auto.0.into_iter().flatten()) {
            hold.go_back(then);
        }
        self.tell();
    }

    /// Has AUTO be at once where it would go slowly: after a whole tuning was
    /// changed, so that this one is heard as it is when it is used.
    pub fn settle_auto(&mut self) {
        for (site, holds) in self.site.strips.iter().zip(&mut self.holds) {
            let set = self.state.strips.get(&site.id);
            if let Some(set) = set.filter(|set| set.auto)
                && let Some(point) = set.point_lufs
            {
                for (source, hold) in site.sources.iter().zip(holds) {
                    hold.settle(as_set(source, Some(set)).0, point);
                }
            }
        }
        self.tell();
    }

    /// Somebody speaks into these sources, which are one microphone, and into no
    /// other: AUTO may go as far as [`ALONE_DB`](sx_proto::ALONE_DB) there. It
    /// holds for five seconds. The ones that are not here come back.
    pub fn set_alone<'a>(&mut self, sources: &'a [SourceId]) -> Vec<&'a SourceId> {
        for (site, holds) in self.site.strips.iter().zip(&mut self.holds) {
            for (source, hold) in site.sources.iter().zip(holds) {
                let is = |it: &SourceId| it.strip == site.id && it.source == source.id;
                hold.say_alone(sources.iter().any(is));
            }
        }
        let is_here = |it: &&SourceId| {
            let mut strips = self.site.strips.iter().filter(|strip| strip.id == it.strip);
            strips.any(|strip| strip.sources.iter().any(|source| source.id == it.source))
        };
        sources.iter().filter(|it| !is_here(it)).collect()
    }

    /// What was heard at the inputs of the strips, `seconds` after the last
    /// call: AUTO goes by that. It rests where a strip has no point, and where
    /// nobody hears it, because it is muted or closed or kept silent.
    pub fn hold_inputs(&mut self, inputs: &[Loud], seconds: f64) {
        let mut is_other = false;
        for hold in self.holds.iter_mut().flatten() {
            hold.pass(seconds);
        }
        let strips = self.site.strips.iter().zip(&mut self.holds);
        for (((site, holds), is_silenced), input) in strips.zip(&self.silenced).zip(inputs) {
            let set = self.state.strips.get(&site.id);
            let Some(set) = set.filter(|_| !is_silenced) else {
                continue;
            };
            let group = self.state.submasters.get(&site.submaster);
            let is_heard = |muted: bool, db: f64| !muted && fader(db) > 0.0;
            if !is_heard(set.muted, set.fader_db)
                || !group.is_some_and(|group| is_heard(group.muted, group.fader_db))
            {
                continue;
            }
            let nth = chosen(site, Some(set));
            if let (Some(point), Some(source), Some(hold)) =
                (set.point_lufs, site.sources.get(nth), holds.get_mut(nth))
            {
                let trim_db = as_set(source, Some(set)).0;
                let added = if set.auto { hold.offset_db() } else { 0.0 };
                // Also without AUTO, so that it knows where to go at once.
                let is_there = hold.hear(seconds, input.voice, [trim_db, added], point);
                is_other |= is_there && set.auto && hold.go(seconds, trim_db, point);
            }
        }
        if is_other {
            self.tell();
        }
    }

    /// Of which strips the chosen source is known to be the only microphone
    /// somebody speaks into.
    #[must_use]
    pub fn alone(&self) -> Vec<bool> {
        let strips = self.site.strips.iter().zip(&self.holds);
        let alone = strips.map(|(site, holds)| {
            let set = self.state.strips.get(&site.id);
            holds.get(chosen(site, set)).is_some_and(Hold::is_alone)
        });
        alone.collect()
    }

    /// What AUTO adds to the chosen source of each strip now, in dB.
    #[must_use]
    pub fn auto_db(&self) -> Vec<f64> {
        let strips = self.site.strips.iter().zip(&self.holds);
        let added = strips.map(|(site, holds)| {
            let set = self.state.strips.get(&site.id).filter(|set| set.auto)?;
            Some(holds.get(chosen(site, Some(set)))?.offset_db())
        });
        added.map(Option::unwrap_or_default).collect()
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
        let ms = lateness(strip, source, ms)?;
        let rate = self.site.rate;
        let (place, nth, _) = self.source(strip, source)?;
        let missing = frames(ms, rate) - self.room(place, nth);
        if missing > 0 {
            return Err(ChangeError::TooLate {
                who: format!("the source {source:?} of the strip {strip:?}"),
                missing_ms: missing as f64 * 1000.0 / f64::from(rate),
                total_ms: self.site.total_ms,
            });
        }
        self.put_late(strip, source, ms)
    }

    /// The same as a part of a whole tuning: its plug-ins may take less time
    /// than those that are heard now, so there may be room that is not there
    /// yet. Where there is none, the source is heard as early as it can be.
    ///
    /// # Errors
    ///
    /// Fails when there is no such source and when the value is out of range.
    pub fn put_late(&mut self, strip: &str, source: &str, ms: f64) -> Result<(), ChangeError> {
        let ms = lateness(strip, source, ms)?;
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

    /// Has the sound of a submaster come to its inserts louder by `db`, a second
    /// from now on. It is how HOLD keeps what is behind them where it belongs, so
    /// it is not saved: whoever leads it says it again.
    ///
    /// # Errors
    ///
    /// Fails when there is no such submaster or the value is out of range.
    pub fn lead(&mut self, submaster: &str, db: f64) -> Result<(), ChangeError> {
        let who = || format!("the submaster {submaster:?}");
        let db = within(who, "a lead (dB) of", db, (-LEAD_DB, LEAD_DB))?;
        let mut leads = self.site.submasters.iter().zip(&mut self.leads_db);
        let lead = leads.find(|(site, _)| site.id == submaster);
        let (_, lead) = lead.ok_or_else(|| unknown("submaster", submaster))?;
        if *lead != db {
            *lead = db;
            self.tell();
        }
        Ok(())
    }

    /// What HOLD adds at each submaster, in dB.
    #[must_use]
    pub fn leads_db(&self) -> &[f64] {
        &self.leads_db
    }

    /// HOLD: says whether the loudness of a submaster is held, or led by hand
    /// alone. Whoever [leads](Self::lead) it goes by that.
    ///
    /// # Errors
    ///
    /// Fails when there is no such submaster.
    pub fn set_hold(&mut self, submaster: &str, on: bool) -> Result<(), ChangeError> {
        self.submaster(submaster)?.by_hand = !on;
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
        let turn = self.turn();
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
        hand.set(settings, on, turn);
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
                Listen::Alike { at, .. } => ChangeError::NoSuchPlace { at, behind: 0 },
            });
        }
        if !matches!(to, Listen::Alike { .. }) {
            self.ears_db = 0.0;
        }
        self.state.listen = to;
        self.tell();
        Ok(())
    }

    /// Changes the level of the operator's headphones by `db`, 0 or less, while
    /// they compare ([`Listen::Alike`]).
    pub fn level_ears(&mut self, db: f64) {
        let is_other = (db - self.ears_db).abs() >= 0.1;
        // What nobody hears is not worth a word to the sound thread.
        if is_other && matches!(self.state.listen, Listen::Alike { .. }) {
            self.ears_db = db.min(0.0);
            self.tell();
        }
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
            cut: strips
                .iter()
                .map(|s| s.sources.iter().map(|s| s.cut.swap(false, Relaxed)))
                .map(Iterator::collect)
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
