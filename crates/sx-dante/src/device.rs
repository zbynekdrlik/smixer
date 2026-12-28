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

use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use dlink::{Block, HostError, Kept, Link, Map, Media, Ports, Process, Stopped, slots};
use dstack::info::AppLosses;

pub(crate) use arrivals::Arrivals;
use status::Live;
pub use status::{Blocks, Clock, NetworkTime, Receiving, State, Status, Transmitting};

use crate::site::{Place, Section};

/// A running device ([`start`]). Dropped, it stops.
pub struct Device {
    kept: Kept,
    section: Section,
    arrivals: Arrivals,
    /// See [`Status::other_ports`].
    other_ports: Arc<AtomicBool>,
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
    let slot = section.slot;
    let state = section.state.clone();
    let other_ports = Arc::new(AtomicBool::new(false));
    let moved = Arc::clone(&other_ports);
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
        let (ports, id) = free_slot(place, slot, &state)?;
        moved.store(slot.is_some_and(|own| own != id), Ordering::Relaxed);
        let config = config.clone().ports(ports).process_id(id);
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
        other_ports,
    })
}

/// How often, and how long each time, the device waits for its own control ports
/// while they are taken, as dstack does for those of last time: the run before
/// may still be closing them.
const WAITS: usize = 15;
const WAIT: Duration = Duration::from_millis(200);

/// Control ports that are free on the device's address, where other Dante
/// devices run too (dstack's slots): those of its own slot, or else the highest
/// ones, since programs whose ports are fixed have low ones and would find them
/// taken (#7). Without a slot of its own a device has those of last time, which
/// dstack keeps beside `state`.
fn free_slot(
    place: &dlink::Place,
    own: Option<u16>,
    state: &Path,
) -> Result<(Ports, u16), HostError> {
    let gone = || HostError::Run("the interface has no address".into());
    let ip = address(place).ok_or_else(gone)?;
    let Some(own) = own else {
        let (ports, id) = slots::pick(&dlink::Place::Ip(ip), state, None, None);
        return ports.zip(id).ok_or_else(none_free);
    };
    let is_free = |(ports, _): &(Ports, u16)| slots::binds(ip, ports);
    let own = slots::slot(own);
    let mut waits = std::iter::repeat_n(WAIT, WAITS);
    while !is_free(&own) {
        let Some(wait) = waits.next() else {
            return other(own.1, is_free);
        };
        std::thread::sleep(wait);
    }
    Ok(own)
}

/// The highest control ports that are free, for a device whose own ones are not.
fn other(own: u16, is_free: impl Fn(&(Ports, u16)) -> bool) -> Result<(Ports, u16), HostError> {
    // Sound on other ports is better than none: receivers find a device by its
    // name.
    let other = (0..slots::SLOTS).rev().map(slots::slot).find(is_free);
    let instead = other.as_ref().map(|(_, id)| id);
    tracing::warn!(
        own,
        instead,
        "another program has the device's own control ports"
    );
    other.ok_or_else(none_free)
}

fn none_free() -> HostError {
    HostError::Run("other Dante programs have all control ports of this address".into())
}

fn address(place: &dlink::Place) -> Option<Ipv4Addr> {
    match place {
        dlink::Place::Ip(ip) => Some(*ip),
        dlink::Place::Iface(_) => {
            let all = dstack::host::interfaces().ok()?;
            let found = dstack::daemon::find_interface(place, &all).ok()??;
            Some(found.ip)
        }
    }
}

impl Device {
    /// How the device and its channels are now.
    pub fn status(&self) -> Status {
        let kept = self.kept.state();
        let live = self.kept.with(Live::read);
        Status {
            other_ports: self.other_ports.load(Ordering::Relaxed),
            ..Status::of(&self.section, kept, live, &self.arrivals, self.network())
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

    /// Why the processor is not called any more, once it has panicked: what is
    /// sent since is silence, and stays so on this device.
    pub fn failed(&self) -> Option<String> {
        self.kept
            .with(|link| link.media().engine_stats()?.stream_stats().fault)?
    }

    /// Has the network hear what the program lost itself, beside what the device
    /// counts: whoever watches over the devices asks for both.
    pub fn tell_lost(&self, lost: Lost) {
        // One that starts just now hears it the next time.
        let _ = (self.kept).with(|link| link.media().loss_figures().set_app(lost.into()));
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

/// What the program lost since the device's start, in its own blocks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Lost {
    /// Before it had settled, which is no fault.
    pub begins: u64,
    /// Never made, or never sent.
    pub missed: u64,
    /// Made without something that was not done in time.
    pub late: u64,
}

impl From<Lost> for AppLosses {
    fn from(lost: Lost) -> Self {
        Self {
            missed: lost.missed,
            late: lost.late,
            startup_missed: lost.begins,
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
