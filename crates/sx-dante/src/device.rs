//! smixer's own Dante device: any [`Process`] runs on it, and it stays up.
//!
//! It is a [`dlink::Kept`], not a bare [`dlink::Link`]. A `Link` fails at once
//! when its interface has no address yet and is gone for good when it ends; a
//! mixer has to come up by itself when the computer starts before its network
//! does, and again when the interface gets another address. `Kept` does both.
//! It asks for the processor anew at every start, so the device lends the one
//! it was given and takes it back when the old device stops: the mixer keeps
//! its state, and hears of the break through [`Process::discontinuity`].

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use dlink::{Block, HostError, Kept, Link, Map, Media, Phase, Process, Stopped, slots};
use serde::{Deserialize, Serialize};

use crate::site::{Place, Section, Source};

/// A source is taken as gone after this part of a second without a frame.
const GONE: u64 = 10;

/// A running device ([`start`]). Dropped, it stops.
pub struct Device {
    kept: Kept,
    section: Section,
    arrivals: Arrivals,
}

/// Why a device cannot be started at all. What passes by itself, such as an
/// interface without an address, is no error but in [`Status::error`].
#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error("the Dante device cannot be made so: {}", .0.join("; "))]
    Refused(Vec<String>),
    #[error("the Dante device: {0}")]
    Thread(String),
}

/// Starts the device of `section` and runs `processor` on it: input `i` of its
/// blocks is the section's `i`-th receive channel, output `i` the `i`-th
/// transmit channel, both from 0. It returns at once; [`Device::status`] tells
/// when the device runs.
///
/// 127.0.0.1 is served in a test run only (`DSTACK_TEST_LOOPBACK=1`, set for
/// everything cargo runs here), on the computer's own clock: there is no Dante
/// clock on it.
pub fn start(section: &Section, processor: impl Process + 'static) -> Result<Device, StartError> {
    start_with(section, |_| processor)
}

/// [`start`] for a processor that needs to know in the sound thread how each
/// receive channel's sound came in.
pub fn start_with<P: Process + 'static>(
    section: &Section,
    processor: impl FnOnce(Arrivals) -> P,
) -> Result<Device, StartError> {
    let config = section.config();
    config.device().map_err(StartError::Refused)?;
    let arrivals = Arrivals::new(section.receive.len());
    let home = Home::new(processor(arrivals.clone()));
    let map = Map {
        rx: (0..section.receive.len()).collect(),
        tx: (0..section.transmit.len()).collect(),
    };
    let (place, clock) = match &section.place {
        Place::Interface(name) => (dlink::Place::Iface(name.clone()), dlink::Clock::Linked),
        Place::Address(ip) if ip.is_loopback() => (dlink::Place::Ip(*ip), dlink::Clock::System),
        Place::Address(ip) => (dlink::Place::Ip(*ip), dlink::Clock::Linked),
    };
    let known = arrivals.clone();
    let kept = Kept::spawn(place, move |place| {
        let media = Arc::new(OnceLock::new());
        let shell = Shell {
            processor: Some(home.take()?),
            home: home.clone(),
            broken: false,
            media: Arc::clone(&media),
            arrivals: known.clone(),
            holes: vec![0; known.0.len()],
        };
        let config = with_free_ports(config.clone(), place);
        let link = Link::start_on(&config, place, map.clone(), shell, clock)?;
        // Set once, just here.
        let _ = media.set(Arc::clone(link.media()));
        Ok(link)
    })
    .map_err(|error| StartError::Thread(error.to_string()))?;
    Ok(Device {
        kept,
        section: section.clone(),
        arrivals,
    })
}

/// `config` with the first control ports free on the device's address: other
/// Dante devices run on the same computer (dstack's slots).
fn with_free_ports(config: dlink::Config, place: &dlink::Place) -> dlink::Config {
    let address = match place {
        dlink::Place::Ip(_) => Some(place.clone()),
        dlink::Place::Iface(_) => dstack::host::interfaces()
            .ok()
            .and_then(|all| dstack::daemon::find_interface(place, &all).ok().flatten())
            .map(|found| dlink::Place::Ip(found.ip)),
    };
    // Without an address the start fails and says why.
    match address.map(|address| slots::pick(&address, None, None)) {
        Some((Some(ports), Some(id))) => config.ports(ports).process_id(id),
        _ => config,
    }
}

impl Device {
    /// How the device and its channels are now.
    pub fn status(&self) -> Status {
        let kept = self.kept.state();
        let live = self.kept.with(Live::read);
        let network = self.network();
        let media = |of: fn(&Live) -> &[Received], channel: usize| {
            live.as_ref()
                .and_then(|live| of(live).get(channel).cloned())
                .unwrap_or_default()
        };
        Status {
            name: self.section.name.clone(),
            rate: self.section.rate,
            state: match kept.phase {
                Phase::Waiting => State::Waiting,
                Phase::Running => State::Running,
                Phase::Retrying => State::Retrying,
            },
            starts: kept.starts,
            error: kept.last_error,
            clock: live.as_ref().map(|live| live.clock.clone()),
            receive: (self.section.receive.iter().enumerate())
                .map(|(channel, asked)| {
                    let received = media(|live| &live.received, channel);
                    Receiving {
                        label: asked.label.clone(),
                        source: received.source.or_else(|| asked.source.clone()),
                        receiving: live.is_some()
                            && self.arrivals.quiet(channel) < u64::from(self.section.rate) / GONE,
                        subscription: received.subscription,
                        frames: received.frames,
                        lost: received.lost,
                        late: received.late,
                    }
                })
                .collect(),
            transmit: (self.section.transmit.iter().enumerate())
                .map(|(channel, asked)| Transmitting {
                    label: asked.label.clone(),
                    receivers: live.as_ref().map_or(0, |live| live.receivers(channel)),
                })
                .collect(),
            blocks: live.map(|live| live.blocks).unwrap_or_default(),
            network,
        }
    }

    /// The time the network takes now; `None` while the device does not run.
    /// It changes when Dante Controller sets the device's latency, and for a
    /// channel when its source does.
    pub fn network(&self) -> Option<NetworkTime> {
        let timing = self
            .kept
            .with(|link| link.media().engine_stats().map(|pump| pump.timing()))??;
        Some(NetworkTime {
            receive: timing.block + timing.read_point(),
            later: (0..self.section.receive.len())
                .map(|channel| self.arrivals.later(channel))
                .collect(),
            send: timing.margin,
        })
    }

    /// Stops the device and says its goodbyes on the network.
    pub fn stop(self) -> Result<(), String> {
        match self.kept.stop() {
            None | Some(Stopped::Done) => Ok(()),
            Some(Stopped::Failed(why)) => Err(why),
            Some(Stopped::StillRunning) => Err("the device did not end in time".to_string()),
        }
    }
}

/// What the network takes of the way from a source to a receiver of ours, in
/// frames. Sound is stamped on the network's media clock where it is sent, and
/// a block's [`Block::start`] is on that clock too. For a processor that adds
/// no delay itself:
///
/// - a frame of channel `c` stamped `t` is in the block that starts at
///   `t + later[c]`, and in the processor's hands `receive` after the block's
///   start, at the earliest;
/// - what the processor puts out for it is stamped
///   `t + later[c] + receive + send`.
///
/// So [`NetworkTime::total`] is what a mixer takes off the delay it is to have
/// from stamp to stamp. A receiver of our output adds its own latency, as it
/// would for any sender.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NetworkTime {
    /// From a block's start to the block in the processor's hands.
    pub receive: u64,
    /// Per receive channel, how much later than the others its sound comes in:
    /// whole blocks, for a source whose own latency is above ours, else 0.
    pub later: Vec<u64>,
    /// From the block in the processor's hands to its output's stamp.
    pub send: u64,
}

impl NetworkTime {
    /// From channel `channel`'s stamp to the stamp of the output made from it.
    pub fn total(&self, channel: usize) -> u64 {
        self.later.get(channel).copied().unwrap_or(0) + self.receive + self.send
    }
}

/// How the device and its channels are ([`Device::status`]).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Status {
    pub name: String,
    pub rate: u32,
    pub state: State,
    /// How often the device has been started: above 1, it was gone meanwhile.
    pub starts: u64,
    /// Why the last start failed or the device ended last.
    pub error: Option<String>,
    /// `None` while the device does not run.
    pub clock: Option<Clock>,
    pub receive: Vec<Receiving>,
    pub transmit: Vec<Transmitting>,
    pub blocks: Blocks,
    pub network: Option<NetworkTime>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// The interface or its address is not there yet.
    Waiting,
    Running,
    /// The start failed and is tried again.
    Retrying,
}

/// The network's media clock.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Clock {
    /// Without a clock nothing is received or sent.
    pub ready: bool,
    /// Where it comes from: `internal` (followed by this program), `service`
    /// (dsync on this computer), `none`, or `system` (a test run).
    pub source: String,
    /// It runs on without having heard the network's clock lately.
    pub holdover: bool,
    /// How often it was set anew.
    pub re_anchors: u32,
}

/// A receive channel. The counts are frames since the device's last start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Receiving {
    pub label: String,
    /// What it is subscribed to now; Dante Controller may have changed it.
    pub source: Option<Source>,
    /// Sound has come in within the last tenth of a second. Silence counts, a
    /// flow that stopped does not.
    pub receiving: bool,
    /// The subscription in Dante's words, `None` without one.
    pub subscription: Option<&'static str>,
    pub frames: u64,
    /// Frames of a running flow that were not there when their block was due.
    pub lost: u64,
    /// Of what came, the frames that came too late.
    pub late: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Transmitting {
    pub label: String,
    /// The flows that carry it now.
    pub receivers: usize,
}

/// The blocks since the device's last start.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Blocks {
    pub run: u64,
    /// Skipped, because the sound thread came too late.
    pub lost: u64,
    /// How often the schedule started again.
    pub restarts: u64,
    /// Blocks that took longer than they last.
    pub overruns: u64,
    pub longest_us: u64,
    /// The processor panicked and is not called any more; everything after is
    /// silence.
    pub failed: Option<String>,
}

/// What a running device tells.
struct Live {
    clock: Clock,
    received: Vec<Received>,
    /// Per live flow, the transmit channels in it, from 1.
    flows: Vec<Vec<usize>>,
    blocks: Blocks,
}

#[derive(Clone, Default)]
struct Received {
    source: Option<Source>,
    subscription: Option<&'static str>,
    frames: u64,
    lost: u64,
    late: u64,
}

/// The parts of dstack's status line that have no other way out.
#[derive(Deserialize)]
struct Line {
    clock: LineClock,
    #[serde(default)]
    tx: Vec<LineFlow>,
}

#[derive(Deserialize)]
struct LineClock {
    ready: u8,
    source: String,
    holdover: u8,
    re_anchors: u32,
}

#[derive(Deserialize)]
struct LineFlow {
    live: u8,
    #[serde(default)]
    tx_channels: Vec<Option<usize>>,
}

impl Live {
    fn read(link: &Link) -> Live {
        let media = link.media();
        let line = serde_json::from_str(&link.status()).unwrap_or_else(|error| {
            tracing::error!(%error, "dstack's status line is not what this version expects");
            Line {
                clock: LineClock {
                    ready: u8::from(media.clock.now_ns().is_some()),
                    source: "unknown".to_string(),
                    holdover: 0,
                    re_anchors: 0,
                },
                tx: Vec::new(),
            }
        });
        let pump = media.engine().unwrap_or_default();
        Live {
            clock: Clock {
                ready: line.clock.ready != 0,
                source: line.clock.source,
                holdover: line.clock.holdover != 0,
                re_anchors: line.clock.re_anchors,
            },
            received: (link.rx_channels().into_iter())
                .zip(media.rx.rings().iter())
                .map(|(channel, ring)| {
                    let counts = ring.counters();
                    Received {
                        source: channel.subscription.map(|asked| Source {
                            channel: asked.tx_channel,
                            device: asked.tx_device,
                        }),
                        subscription: channel.status.map(|status| status.label()),
                        frames: counts.written,
                        lost: counts.holes,
                        late: counts.late,
                    }
                })
                .collect(),
            flows: (line.tx.into_iter())
                .filter(|flow| flow.live != 0)
                .map(|flow| flow.tx_channels.into_iter().flatten().collect())
                .collect(),
            blocks: Blocks {
                run: pump.blocks,
                lost: pump.missed,
                restarts: pump.rebootstraps,
                overruns: pump.overruns,
                longest_us: pump.max_process_us,
                failed: media
                    .engine_stats()
                    .and_then(|pump| pump.stream_stats().fault),
            },
        }
    }

    fn receivers(&self, channel: usize) -> usize {
        let carries = |flow: &&Vec<usize>| flow.contains(&(channel + 1));
        self.flows.iter().filter(carries).count()
    }
}

/// How each receive channel's sound came in, for the sound thread: read in
/// [`Process::process`], it is that block's. Cheap to clone; reading neither
/// allocates nor waits.
#[derive(Debug, Clone)]
pub struct Arrivals(Arc<[Arrival]>);

#[derive(Debug)]
struct Arrival {
    later: AtomicU64,
    missing: AtomicU64,
    quiet: AtomicU64,
}

impl Arrival {
    /// Of a channel from which nothing has ever come.
    fn none() -> Arrival {
        Arrival {
            later: AtomicU64::new(0),
            missing: AtomicU64::new(0),
            quiet: AtomicU64::new(u64::MAX),
        }
    }
}

impl Arrivals {
    pub(crate) fn new(channels: usize) -> Arrivals {
        Arrivals((0..channels).map(|_| Arrival::none()).collect())
    }

    fn get(&self, channel: usize, of: fn(&Arrival) -> &AtomicU64) -> u64 {
        self.0
            .get(channel)
            .map_or(0, |arrival| of(arrival).load(Ordering::Relaxed))
    }

    /// The frames by which `channel`'s sound in this block is older than the
    /// block's start ([`NetworkTime::later`]).
    pub fn later(&self, channel: usize) -> u64 {
        self.get(channel, |arrival| &arrival.later)
    }

    /// The frames of this block that did not come and are silence: all of them
    /// without a flow.
    pub fn missing(&self, channel: usize) -> u64 {
        self.get(channel, |arrival| &arrival.missing)
    }

    /// The frames since something last came, up to this block's end; `u64::MAX`
    /// when nothing ever did.
    pub fn quiet(&self, channel: usize) -> u64 {
        self.get(channel, |arrival| &arrival.quiet)
    }

    /// Notes one block of `frames`, of which `missing` did not come. Only the
    /// sound thread does.
    pub(crate) fn note(&self, channel: usize, frames: u64, later: u64, missing: u64) {
        let Some(arrival) = self.0.get(channel) else {
            return;
        };
        arrival.later.store(later, Ordering::Relaxed);
        arrival.missing.store(missing, Ordering::Relaxed);
        let quiet = if missing < frames {
            0
        } else {
            self.quiet(channel).saturating_add(frames)
        };
        arrival.quiet.store(quiet, Ordering::Relaxed);
    }
}

/// Where the processor is while no device has it.
struct Home<P>(Arc<Mutex<Option<P>>>);

impl<P> Clone for Home<P> {
    fn clone(&self) -> Self {
        Home(Arc::clone(&self.0))
    }
}

impl<P> Home<P> {
    fn new(processor: P) -> Self {
        Home(Arc::new(Mutex::new(Some(processor))))
    }

    fn take(&self) -> Result<P, HostError> {
        let mut home = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        home.take().ok_or_else(|| {
            HostError::Run("the processor panicked on the device before and is gone".to_string())
        })
    }

    fn give_back(&self, processor: P) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(processor);
    }
}

/// The processor on one device: it notes how the sound came in, and brings the
/// processor home when the device is gone.
struct Shell<P: Process> {
    /// `None` only once dropped.
    processor: Option<P>,
    home: Home<P>,
    /// The processor is running, or did not come back from its last run.
    broken: bool,
    /// The device's sound side, known just after its start.
    media: Arc<OnceLock<Arc<Media>>>,
    arrivals: Arrivals,
    /// Per receive channel the holes counted so far.
    holes: Vec<u64>,
}

impl<P: Process> Process for Shell<P> {
    fn process(&mut self, block: &mut Block<'_>) {
        // The few blocks before the device knows its own sound side: nothing
        // is subscribed yet, and nothing could be said about what came in.
        let Some(media) = self.media.get() else {
            block.zero_outputs();
            return;
        };
        let frames = block.frames() as u64;
        for ((channel, ring), before) in
            (media.rx.rings().iter().enumerate()).zip(self.holes.iter_mut())
        {
            // The pump has just read this block out of the ring, on this
            // thread; a channel without a flow it does not read.
            let counts = ring.counters();
            let holes = counts.holes + counts.start_holes;
            let missing = if block.start().is_some() && media.rx.routed(channel) {
                // The first look finds the holes of all blocks before it too.
                holes.saturating_sub(*before).min(frames)
            } else {
                frames
            };
            *before = holes;
            self.arrivals
                .note(channel, frames, media.rx.delay(channel), missing);
        }
        if let Some(processor) = &mut self.processor {
            self.broken = true;
            processor.process(block);
            self.broken = false;
        }
    }

    fn discontinuity(&mut self) {
        if let Some(processor) = &mut self.processor {
            processor.discontinuity();
        }
    }
}

impl<P: Process> Drop for Shell<P> {
    fn drop(&mut self) {
        if let Some(processor) = self.processor.take()
            && !self.broken
        {
            self.home.give_back(processor);
        }
    }
}

#[cfg(test)]
mod tests;
