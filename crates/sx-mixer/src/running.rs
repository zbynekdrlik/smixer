//! Everything that is there while the mixer is switched on.

use std::collections::BTreeSet;
use std::path::PathBuf;

use sx_dante::{Device, NetworkTime};
use sx_dsp::Insert;
use sx_engine::{
    BuildError, Control, InsertSite, Loudness, PluginsSite, State, Surroundings, build,
};
use sx_proto::{ChainState, ChainStatus, InsertId};

use crate::hand::{self, Hand};
use crate::site::SiteFile;

/// The longest block the mixer computes at once.
const BLOCK: usize = 1_024;

/// Where the program finds things.
#[derive(Clone, Debug)]
pub struct Places {
    /// The folder with the settings of plug-ins that were changed.
    pub plugins: PathBuf,
    /// The program itself: the plug-ins run in further processes of it.
    pub application: PathBuf,
}

/// Why the mixer does not run.
#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error(transparent)]
    Build(#[from] BuildError),
    #[error(transparent)]
    Device(#[from] sx_dante::StartError),
}

pub struct Running {
    pub control: Control,
    pub loudness: Loudness,
    pub device: Device,
    /// The chains in the order of the site, and what became of those that did
    /// not start.
    pub chains: Vec<Result<Hand, ChainStatus>>,
    network: Option<NetworkTime>,
}

/// In the place of plug-ins that did not start: the sound goes through as it
/// is. A stream with one sound untreated is better than none.
pub struct Untreated;

impl Insert for Untreated {
    fn latency(&self) -> usize {
        0
    }

    fn process(&mut self, _: [&mut [f64]; 2], _: [&[f64]; 2]) {}

    fn restart(&mut self) {}
}

/// Starts all chains at the same time: each takes seconds.
fn chains(site: &SiteFile, places: &Places) -> Vec<(Box<dyn Insert>, Result<Hand, ChainStatus>)> {
    let rate = site.mixer.rate;
    let chains: Vec<(InsertId, &PluginsSite)> = site
        .mixer
        .inserts()
        .filter_map(|(id, insert)| match insert {
            InsertSite::Plugins(plugins) => Some((id, plugins)),
            _ => None,
        })
        .collect();
    std::thread::scope(|scope| {
        let starts: Vec<_> = chains
            .into_iter()
            .map(|(id, plugins)| {
                let start = scope.spawn({
                    let id = id.clone();
                    move || hand::open(id, plugins, rate, &places.plugins, &places.application)
                });
                (id, start)
            })
            .collect();
        let started = starts.into_iter().map(|(id, start)| {
            let opened = start.join().unwrap_or_else(|_| Err("it panicked".into()));
            match opened {
                Ok((sound, hand)) => (Box::new(sound) as Box<dyn Insert>, Ok(hand)),
                Err(problem) => {
                    tracing::error!(chain = ?id, problem, "plug-ins did not start");
                    let status = ChainStatus {
                        insert: id,
                        state: ChainState::Failed,
                        latency_ms: 0.0,
                        problem: Some(problem),
                        restarts: 0,
                        missed: 0,
                    };
                    (Box::new(Untreated) as Box<dyn Insert>, Err(status))
                }
            }
        });
        started.collect()
    })
}

impl Running {
    pub fn start(
        site: &SiteFile,
        state: &State,
        off: &BTreeSet<InsertId>,
        places: &Places,
    ) -> Result<Self, StartError> {
        let (sounds, hands): (Vec<_>, Vec<_>) = chains(site, places).into_iter().unzip();
        for hand in hands.iter().flatten() {
            hand.set_on(!off.contains(&hand.id));
        }
        // The engine asks for the inserts in another order than the site's.
        let mut sounds: Vec<_> = hands.iter().map(id).cloned().zip(sounds).collect();
        let inputs = site.inputs();
        let on = Surroundings {
            inputs: &inputs,
            block: BLOCK,
            // Told by the device as soon as it runs, long before a sound that
            // came in is heard.
            network: 0,
        };
        let mut maker = |id: &InsertId, _: &PluginsSite| {
            let place = sounds.iter().position(|(chain, _)| chain == id);
            match place {
                Some(place) => Ok(sounds.swap_remove(place).1),
                None => Err(format!("{id:?} was not started").into()),
            }
        };
        let (engine, control, loudness) = build(&site.mixer, state, on, &mut maker)?;
        let device = sx_dante::start(&site.dante, engine)?;
        Ok(Self {
            control,
            loudness,
            device,
            chains: hands,
            network: None,
        })
    }

    /// Tells the mixer what the network takes, when that has changed. While the
    /// device is away, what it said last still holds.
    pub fn follow_network(&mut self) {
        let Some(now) = self.device.network() else {
            return;
        };
        if self.network.as_ref() != Some(&now) {
            let takes: Vec<usize> = (0..now.later.len())
                .map(|channel| usize::try_from(now.total(channel)).unwrap_or(usize::MAX))
                .collect();
            tracing::info!(?now, "the network takes");
            self.control.set_network(&takes);
            self.network = Some(now);
        }
    }

    /// Whether the waits stand for what they are.
    pub fn knows_network(&self) -> bool {
        self.network.is_some()
    }

    pub fn hand(&self, id: &InsertId) -> Result<&Hand, String> {
        let chain = self.chains.iter().find(|chain| self::id(chain) == id);
        match chain {
            Some(Ok(hand)) => Ok(hand),
            Some(Err(_)) => Err("these plug-ins did not start".into()),
            None => Err(format!("there are no plug-ins at {} ({})", id.at, id.nth)),
        }
    }

    pub fn stop(self) {
        if let Err(error) = self.device.stop() {
            tracing::error!(error, "the Dante device did not end well");
        }
    }
}

fn id(chain: &Result<Hand, ChainStatus>) -> &InsertId {
    match chain {
        Ok(hand) => &hand.id,
        Err(status) => &status.insert,
    }
}
