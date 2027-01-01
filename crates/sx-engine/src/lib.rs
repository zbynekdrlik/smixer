//! The mixer: sources, strips, submasters and the stream.
//!
//! Every path from a source to the stream takes the same time, whatever its
//! plug-ins add and however late the source arrives: what nothing on its path
//! needs, it waits, a part behind the strip's fader
//! ([`Site::faders_ahead_ms`]) and the rest before it. That time is counted
//! from the media time of a sample, so a lost block leaves a hole and moves
//! nothing.
//!
//! [`build`] gives three parts for three threads: the [`Engine`] for the sound
//! thread, the [`Control`] for whoever changes and shows the mixer, and the
//! [`Loudness`] for a thread that measures.

#![cfg_attr(not(test), deny(clippy::indexing_slicing))]

mod auto;
mod control;
mod couple;
mod device;
mod ears;
mod engine;
mod loudness;
mod played;
mod shared;
mod site;
mod state;

use std::sync::Arc;

use astack_core::Insert;
use astack_delay::Delay;
use astack_dynamics::Limiter;
use sx_proto::DeviceSettings;

pub use control::{Auto, ChangeError, Control, Health, InsertPeaks, Peaks};
pub use couple::{Heard, Pair};
pub use ears::Ears;
pub use engine::Engine;
pub use loudness::{Loud, Loudness, Loudnesses, StreamLoud};
pub use site::{
    InsertSite, PluginSite, PluginsSite, Site, SiteError, SourceSite, StripSite, SubmasterSite,
};
pub use state::{Trimmed, fader, state_for};
pub use sx_proto::{
    DeviceSet, FADER_MAX_DB, FADER_MIN_DB, Fader, InsertId, LISTEN_OUTPUTS, Listen, Place,
    STREAM_OUTPUTS, SourceState, State, StripState, SubmasterState,
};

use control::Network;
use couple::Couple;
use engine::{
    Key, Source, Stereo, Strip, Submaster, change_ramp, gain_ramp, latency, lead_ramp, phones_ramp,
};
use played::DeviceHand;
use shared::{InsertShared, Shared, SourceShared, StripShared, SubmasterShared};

/// What the stream never gets over, in dB of full scale.
const CEILING_DB: f64 = -0.1;
/// How far the safety limiter looks ahead.
const LOOK_AHEAD_MS: f64 = 1.5;

/// What the mixer runs on.
#[derive(Clone, Copy, Debug)]
pub struct Surroundings<'a> {
    /// The labels of the input channels, in their order.
    pub inputs: &'a [String],
    /// The longest block it computes at once; a longer one is split.
    pub block: usize,
    /// Frames the network takes from a sample's stamp at its sender to the
    /// block it comes in. [`Control::set_network`] corrects both when they are
    /// known better.
    pub receive: usize,
    /// Frames from the block the stream leaves in to its stamp.
    pub send: usize,
}

/// Why there is no mixer.
#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    #[error(transparent)]
    Site(#[from] SiteError),
    #[error("an insert of {place} could not be made")]
    Insert {
        place: Place,
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    #[error("loudness cannot be measured")]
    Loudness(#[from] ebur128::Error),
}

/// `ms` in frames, to the nearest one.
pub(crate) fn frames(ms: f64, rate: u32) -> i64 {
    (ms * f64::from(rate) / 1000.0).round() as i64
}

/// Frames the safety limiter looks ahead, and adds.
pub(crate) fn look_ahead(rate: u32) -> i64 {
    frames(LOOK_AHEAD_MS, rate)
}

/// Makes plug-ins into an insert.
type Maker<'m> = dyn FnMut(
        &InsertId,
        &PluginsSite,
    ) -> Result<Box<dyn Insert>, Box<dyn std::error::Error + Send + Sync>>
    + 'm;

/// The inserts of a path, and what each of them will tell.
type Made = (Vec<Box<dyn Insert>>, Vec<InsertShared>);

/// Makes the inserts of the paths.
struct Workshop<'a, 'm> {
    maker: &'a mut Maker<'m>,
    rate: u32,
    state: &'a State,
    /// The hands on the devices made so far.
    devices: Vec<DeviceHand>,
}

impl Workshop<'_, '_> {
    fn make(&mut self, at: Place, inserts: &[InsertSite]) -> Result<Made, BuildError> {
        let mut made = Vec::with_capacity(inserts.len());
        let mut said = Vec::with_capacity(inserts.len());
        for (nth, insert) in inserts.iter().enumerate() {
            let id = InsertId {
                at: at.clone(),
                nth,
            };
            let own = InsertShared::default();
            made.push(self.one(&id, insert, &own).map_err(|source| {
                let place = id.at;
                BuildError::Insert { place, source }
            })?);
            said.push(own);
        }
        Ok((made, said))
    }

    fn one(
        &mut self,
        id: &InsertId,
        insert: &InsertSite,
        said: &InsertShared,
    ) -> Result<Box<dyn Insert>, Box<dyn std::error::Error + Send + Sync>> {
        let site = match insert {
            InsertSite::Plugins(plugins) => return (self.maker)(id, plugins),
            InsertSite::Gate(settings) => DeviceSettings::Gate(*settings),
            InsertSite::Compressor(settings) => DeviceSettings::Compressor(*settings),
            InsertSite::Equaliser(settings) => DeviceSettings::Equaliser(settings.clone()),
        };
        let set = self.state.devices.iter().find(|set| set.insert == *id);
        let set = set.map_or_else(
            || (site.clone(), true),
            |set| (set.settings.clone(), set.on),
        );
        let lowest = Arc::clone(&said.lowest);
        let (played, hand) = played::played(id.clone(), site, set, self.rate, lowest)?;
        self.devices.push(hand);
        Ok(Box::new(played))
    }
}

/// Builds the mixer of `site` in the state `saved` (see [`state_for`]).
/// `maker` makes the inserts that are plug-ins.
///
/// # Errors
///
/// Fails when the site does not fit together and when an insert cannot be
/// made. A path that needs more time than the total delay gives is no reason:
/// a stream with one sound too late is better than none. It does not wait
/// before the strip's fader then, and [`Health::waits`] says what is missing.
pub fn build(
    site: &Site,
    saved: &State,
    on: Surroundings<'_>,
    maker: &mut Maker<'_>,
) -> Result<(Engine, Control, Loudness), BuildError> {
    site.check(on.inputs)?;
    let rate = site.rate;
    let block = on.block.max(1);
    let state = state_for(site, saved);
    let network = Network::new(site, on);
    let settings = control::settings(site, &state, &network, &[], &[], &control::silenced(site));
    let ahead = usize::try_from(look_ahead(rate)).unwrap_or(0);
    let limiter = Limiter::new(rate, 10_f64.powf(CEILING_DB / 20.0), ahead);
    // A source may turn out to be early by as much as it may be set. The lines
    // of the submasters are as long, so that as much sound outlives a step back
    // of the media time in them.
    let longest = frames(site.total_ms - sx_proto::LATE_MS.0, rate);
    let longest = usize::try_from(longest).unwrap_or(0);

    let mut workshop = Workshop {
        maker,
        rate,
        state: &state,
        devices: Vec::new(),
    };
    let mut submasters = Vec::with_capacity(site.submasters.len());
    let mut groups = Vec::with_capacity(site.submasters.len());
    for (submaster, set) in site.submasters.iter().zip(&settings.submasters) {
        let place = Place::Submaster(submaster.id.clone());
        let (inserts, told) = workshop.make(place, &submaster.inserts)?;
        groups.push(SubmasterShared {
            latency: latency(&inserts).into(),
            inserts: told,
            ..SubmasterShared::default()
        });
        submasters.push(Submaster {
            line: Delay::new(rate, longest, block),
            lead: lead_ramp(rate, set.lead),
            inserts,
            gain: gain_ramp(rate, set.gain),
            input: Stereo::new(block),
            sound: Stereo::new(block),
        });
    }

    let mut strips = Vec::with_capacity(site.strips.len());
    let mut said = Vec::with_capacity(site.strips.len());
    for (strip, set) in site.strips.iter().zip(&settings.strips) {
        let submaster = site.submaster(&strip.submaster, String::new)?;
        let (inserts, told) = workshop.make(Place::Strip(strip.id.clone()), &strip.inserts)?;
        let mut sources = Vec::with_capacity(strip.sources.len());
        let mut said_there = Vec::with_capacity(strip.sources.len());
        for (source, set) in strip.sources.iter().zip(&set.sources) {
            let place = Place::Source {
                strip: strip.id.clone(),
                source: source.id.clone(),
            };
            let (inserts, told) = workshop.make(place, &source.inserts)?;
            said_there.push(SourceShared {
                latency: latency(&inserts).into(),
                inserts: told,
                ..SourceShared::default()
            });
            sources.push(Source {
                channels: source.inputs(on.inputs),
                trim: gain_ramp(rate, set.trim),
                before: *set,
                set: *set,
                turn: 0,
                line: Delay::new(rate, longest, block),
                inserts,
                sound: Stereo::new(block),
            });
        }
        said.push(StripShared {
            latency: latency(&inserts).into(),
            inserts: told,
            sources: said_there,
            ..StripShared::default()
        });
        strips.push(Strip {
            sources,
            chosen: set.source,
            asked: set.source,
            before: set.source,
            change: change_ramp(rate),
            inserts,
            sides: set.sides.map(|side| gain_ramp(rate, side)),
            submaster,
            input: Stereo::new(block),
            sound: Stereo::new(block),
        });
    }

    let devices = workshop.devices;
    let shared = Arc::new(Shared {
        strips: said,
        submasters: groups,
        ..Shared::default()
    });
    let sounds = engine::measured(strips.len(), submasters.len());
    let (meters, sound) = loudness::ring(rate, sounds);
    let has_inserts = site.submasters.iter().map(|it| !it.inserts.is_empty());
    let loudness = Loudness::new(
        rate,
        strips.len(),
        &has_inserts.collect::<Vec<_>>(),
        sound,
        Arc::clone(&shared),
    )?;
    let (input, output) = triple_buffer::triple_buffer(&settings);
    let (ears, sound) = ears::ring(rate);
    let listener = Ears::new(rate, sound, Arc::clone(&shared));
    let (couple, pair) = Couple::new(rate, block);
    let keys = site.keys()?.into_iter().map(|of| Key {
        of,
        sound: Stereo::new(block),
    });
    let engine = Engine {
        block,
        plan: settings.plan,
        next: None,
        timed: false,
        strips,
        submasters,
        order: site.order()?,
        keys: keys.collect(),
        limiter,
        stream: Stereo::new(block),
        headphones: Stereo::new(block),
        listen: settings.listen,
        listen_next: settings.listen,
        phones: phones_ramp(rate),
        level: gain_ramp(rate, settings.listen_gain),
        level_next: settings.listen_gain,
        settings: output,
        meters,
        ears,
        couple,
        shared: Arc::clone(&shared),
    };
    Ok((
        engine,
        Control::new(
            site.clone(),
            state,
            network,
            input,
            devices,
            (listener, pair),
            shared,
        ),
        loudness,
    ))
}
