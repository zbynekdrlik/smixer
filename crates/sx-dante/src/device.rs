//! smixer's own Dante device: any [`Process`] runs on it, and it stays up.
//!
//! It is a [`dlink::Kept`], not a bare [`dlink::Link`]. A `Link` fails at once
//! when its interface has no address yet and is gone for good when it ends; a
//! mixer has to come up by itself when the computer starts before its network
//! does, and again when the interface gets another address. `Kept` does both.
//! It asks for the processor anew at every start, so the device lends the one
//! it was given and takes it back when the old device stops: the mixer keeps
//! its state, and hears of the break through [`Process::discontinuity`].

mod arrivals;
mod status;

use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use dlink::{Block, HostError, Kept, Link, Map, Media, Phase, Process, Stopped, slots};

pub(crate) use arrivals::Arrivals;
pub use status::{Blocks, Clock, NetworkTime, Receiving, State, Status, Transmitting};
use status::{Live, Received};

use crate::site::{Place, Section};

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
pub(crate) fn start_with<P: Process + 'static>(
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
            holes: vec![0; map.rx.len()],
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
                    // Until it runs, it will subscribe to what the section says.
                    let received = match &live {
                        Some(live) => live.received.get(channel).cloned().unwrap_or_default(),
                        None => Received {
                            source: asked.source.clone(),
                            ..Received::default()
                        },
                    };
                    Receiving {
                        label: asked.label.clone(),
                        source: received.source,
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
