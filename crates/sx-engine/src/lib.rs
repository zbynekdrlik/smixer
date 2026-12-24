//! The mixer: sources, strips, submasters and the stream.
//!
//! Every path from a source to the stream takes the same time, whatever its
//! plug-ins add and however late the source arrives: a source waits as long as
//! nothing else on its path needs. That time is counted from the media time of
//! a sample, so a lost block leaves a hole and moves nothing.
//!
//! [`build`] gives three parts for three threads: the [`Engine`] for the sound
//! thread, the [`Control`] for whoever changes and shows the mixer, and the
//! [`Loudness`] for a thread that measures.

#![cfg_attr(not(test), deny(clippy::indexing_slicing))]

mod control;
mod engine;
mod loudness;
mod shared;
mod site;
mod state;

use std::sync::Arc;

use sx_dsp::{Compressor, Delay, Equaliser, Gate, Insert, Limiter};

pub use control::{ChangeError, Control, Health, Peaks};
pub use engine::{Engine, LISTEN_OUTPUTS, STREAM_OUTPUTS};
pub use loudness::{Loud, Loudness, Loudnesses, StreamLoud};
pub use site::{
    InsertSite, PluginSite, PluginsSite, Site, SiteError, SourceSite, StripSite, SubmasterSite,
};
pub use state::{FADER_MAX_DB, FADER_MIN_DB, Listen, State, StripState, SubmasterState, fader};

use engine::{Source, Stereo, Strip, Submaster, change_ramp, gain_ramp, latency, phones_ramp};
use shared::{Shared, SourceShared, StripShared};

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
    /// Frames the network takes, from a sample's stamp at its sender to the
    /// block it comes in, and from the block the stream leaves in to its stamp.
    pub network: usize,
}

/// Where an insert sits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place<'a> {
    Source { strip: &'a str, source: &'a str },
    Strip(&'a str),
    Submaster(&'a str),
}

impl std::fmt::Display for Place<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Source { strip, source } => {
                write!(f, "the source {source:?} of the strip {strip:?}")
            }
            Self::Strip(id) => write!(f, "the strip {id:?}"),
            Self::Submaster(id) => write!(f, "the submaster {id:?}"),
        }
    }
}

/// Why there is no mixer.
#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    #[error(transparent)]
    Site(#[from] SiteError),
    #[error("an insert of {place} could not be made")]
    Insert {
        place: String,
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    #[error("loudness cannot be measured")]
    Loudness(#[from] ebur128::Error),
}

/// `ms` in frames, to the nearest one.
pub(crate) fn frames(ms: f64, rate: u32) -> i64 {
    (ms * f64::from(rate) / 1000.0).round() as i64
}

/// Makes plug-ins into an insert.
type Maker<'m> = dyn FnMut(
        Place<'_>,
        &PluginsSite,
    ) -> Result<Box<dyn Insert>, Box<dyn std::error::Error + Send + Sync>>
    + 'm;

fn make(
    maker: &mut Maker<'_>,
    rate: u32,
    place: Place<'_>,
    inserts: &[InsertSite],
) -> Result<Vec<Box<dyn Insert>>, BuildError> {
    let mut made: Vec<Box<dyn Insert>> = Vec::with_capacity(inserts.len());
    for insert in inserts {
        let insert: Result<Box<dyn Insert>, Box<dyn std::error::Error + Send + Sync>> = match insert
        {
            InsertSite::Plugins(plugins) => maker(place, plugins),
            InsertSite::Gate(settings) => boxed(Gate::new(settings, rate)),
            InsertSite::Compressor(settings) => boxed(Compressor::new(settings, rate)),
            InsertSite::Equaliser(settings) => boxed(Equaliser::new(settings, rate)),
        };
        made.push(insert.map_err(|source| BuildError::Insert {
            place: place.to_string(),
            source,
        })?);
    }
    Ok(made)
}

fn boxed(
    insert: Result<impl Insert + 'static, sx_dsp::SettingError>,
) -> Result<Box<dyn Insert>, Box<dyn std::error::Error + Send + Sync>> {
    match insert {
        Ok(insert) => Ok(Box::new(insert)),
        Err(error) => Err(error.into()),
    }
}

/// Builds the mixer of `site` in the state `saved` (see [`State::for_site`]).
/// `maker` makes the inserts that are plug-ins.
///
/// # Errors
///
/// Fails when the site does not fit together and when an insert cannot be
/// made. A path that needs more time than the total delay gives is no reason:
/// a stream with one sound too late is better than none. It is heard as early
/// as it can be, and [`Health::waits`] says what is missing.
pub fn build(
    site: &Site,
    saved: &State,
    on: Surroundings<'_>,
    maker: &mut Maker<'_>,
) -> Result<(Engine, Control, Loudness), BuildError> {
    site.check(on.inputs)?;
    let rate = site.rate;
    let block = on.block.max(1);
    let state = State::for_site(site, saved);
    let settings = control::settings(site, &state);
    let ahead = usize::try_from(frames(LOOK_AHEAD_MS, rate)).unwrap_or(0);
    let limiter = Limiter::new(rate, 10_f64.powf(CEILING_DB / 20.0), ahead);
    let total = frames(site.total_ms, rate);
    let budget = total - on.network as i64 - limiter.latency() as i64;

    let mut submasters = Vec::with_capacity(site.submasters.len());
    for (submaster, gain) in site.submasters.iter().zip(&settings.submasters) {
        let key = match &submaster.key {
            Some(key) => Some(site.submaster(key, String::new)?),
            None => None,
        };
        submasters.push(Submaster {
            key,
            inserts: make(
                maker,
                rate,
                Place::Submaster(&submaster.id),
                &submaster.inserts,
            )?,
            gain: gain_ramp(rate, *gain),
            sound: Stereo::new(block),
        });
    }

    let mut strips = Vec::with_capacity(site.strips.len());
    let mut said = Vec::with_capacity(site.strips.len());
    for (strip, set) in site.strips.iter().zip(&settings.strips) {
        let submaster = site.submaster(&strip.submaster, String::new)?;
        let inserts = make(maker, rate, Place::Strip(&strip.id), &strip.inserts)?;
        let after = latency(&inserts)
            + submasters
                .get(submaster)
                .map_or(0, |submaster| latency(&submaster.inserts));
        let mut sources = Vec::with_capacity(strip.sources.len());
        let mut rooms = Vec::with_capacity(strip.sources.len());
        for (source, set) in strip.sources.iter().zip(&set.sources) {
            let place = Place::Source {
                strip: &strip.id,
                source: &source.id,
            };
            let inserts = make(maker, rate, place, &source.inserts)?;
            let room = budget - after - latency(&inserts);
            rooms.push(room);
            let waited = usize::try_from(room - set.late).unwrap_or(0);
            // A source may turn out to be early by as much as it may be set.
            let longest = budget + frames(-site::LATE_MS.0, rate);
            let channel = |side: usize| {
                let label = source.channels.get(side).or(source.channels.first());
                let place = on.inputs.iter().position(|c| Some(c) == label);
                place.unwrap_or(usize::MAX)
            };
            sources.push(Source {
                channels: [channel(0), channel(1)],
                trim: gain_ramp(rate, set.trim),
                late: set.late,
                line: Delay::new(rate, usize::try_from(longest).unwrap_or(0), block, waited),
                inserts,
                sound: Stereo::new(block),
            });
        }
        said.push(StripShared {
            sources: rooms.into_iter().map(SourceShared::new).collect(),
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
            sound: Stereo::new(block),
        });
    }

    let shared = Arc::new(Shared {
        strips: said,
        submasters: site.submasters.iter().map(|_| Default::default()).collect(),
        ..Shared::default()
    });
    let sounds = engine::measured(strips.len(), submasters.len());
    let (meters, sound) = loudness::ring(rate, sounds);
    let loudness = Loudness::new(
        rate,
        strips.len(),
        submasters.len(),
        sound,
        Arc::clone(&shared),
    )?;
    let (input, output) = triple_buffer::triple_buffer(&settings);
    let engine = Engine {
        block,
        budget,
        next: None,
        timed: false,
        strips,
        submasters,
        order: site.order()?,
        limiter,
        stream: Stereo::new(block),
        headphones: Stereo::new(block),
        listen: settings.listen,
        listen_next: settings.listen,
        phones: phones_ramp(rate),
        settings: output,
        meters,
        shared: Arc::clone(&shared),
    };
    Ok((
        engine,
        Control::new(site.clone(), state, input, shared),
        loudness,
    ))
}
