//! Everything that is there while the mixer is switched on.

use std::collections::BTreeSet;
use std::io;
use std::path::PathBuf;

use sx_dante::{Device, NetworkTime};
use sx_dsp::Insert;
use sx_engine::{
    BuildError, Control, InsertSite, Loudness, PluginsSite, Site, State, Surroundings, build,
};
use sx_host::Room;
use sx_proto::InsertId;

use crate::hand::{self, Hand, Set};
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
    /// Where those processes run.
    pub room: Room,
}

/// Why the mixer does not run.
#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error(transparent)]
    Build(#[from] BuildError),
    #[error(transparent)]
    Device(#[from] sx_dante::StartError),
    #[error("a thread does not start: {0}")]
    Thread(io::Error),
}

pub struct Running {
    pub control: Control,
    pub loudness: Loudness,
    pub device: Device,
    /// The chains in the order of the site.
    pub chains: Vec<Hand>,
    network: Option<NetworkTime>,
}

/// The chains of plug-ins, in the order of the site. Each has a turn of its own.
fn wanted<'a>(site: &'a Site, off: &BTreeSet<InsertId>) -> Vec<(InsertId, &'a PluginsSite, Set)> {
    let mut wanted: Vec<_> = (site.inserts())
        .filter_map(|(id, insert)| match insert {
            InsertSite::Plugins(plugins) => Some((id, plugins)),
            _ => None,
        })
        .enumerate()
        .map(|(place, (id, plugins))| {
            let set = Set {
                on: !off.contains(&id),
                rate: site.rate,
                turn: (place, 0),
            };
            (id, plugins, set)
        })
        .collect();
    let of = wanted.len();
    wanted.iter_mut().for_each(|(_, _, set)| set.turn.1 = of);
    wanted
}

impl Running {
    pub fn start(
        site: &SiteFile,
        state: &State,
        off: &BTreeSet<InsertId>,
        places: &Places,
    ) -> Result<Self, StartError> {
        let (mut seats, mut chains) = (Vec::new(), Vec::new());
        for (id, plugins, set) in wanted(&site.mixer, off) {
            let (seat, hand) =
                hand::open(id.clone(), plugins, set, places).map_err(StartError::Thread)?;
            seats.push((id, seat));
            chains.push(hand);
        }
        // They start at the same time: each takes seconds.
        for ((_, seat), hand) in seats.iter_mut().zip(&chains) {
            hand.wait();
            seat.take();
        }
        let inputs = site.inputs();
        let on = Surroundings {
            inputs: &inputs,
            block: BLOCK,
            // Told by the device as soon as it runs, long before a sound that
            // came in is heard.
            network: 0,
        };
        // The engine asks for the inserts in another order than the site's.
        let mut maker = |id: &InsertId, _: &PluginsSite| {
            let place = seats.iter().position(|(chain, _)| chain == id);
            match place {
                Some(place) => Ok(Box::new(seats.swap_remove(place).1) as Box<dyn Insert>),
                None => Err(format!("{id:?} was not started").into()),
            }
        };
        let (engine, control, loudness) = build(&site.mixer, state, on, &mut maker)?;
        let device = sx_dante::start(&site.dante, engine)?;
        Ok(Self {
            control,
            loudness,
            device,
            chains,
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
        let chain = self.chains.iter().find(|chain| chain.id == *id);
        chain.ok_or_else(|| format!("there are no plug-ins at {} ({})", id.at, id.nth))
    }

    pub fn stop(self) {
        if let Err(error) = self.device.stop() {
            tracing::error!(error, "the Dante device did not end well");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_chain_has_a_turn_of_its_own() {
        let plugins = "[[INSERT]]\nkind = \"plugins\"\n[[INSERT.plugin]]\nfile = \"a.vst3\"\n";
        let strip = |id: &str, inserts: &str| {
            format!(
                "[[strip]]\nid = \"{id}\"\nname = \"{id}\"\nsubmaster = \"all\"\n{inserts}\
                 [[strip.source]]\nid = \"s\"\nname = \"S\"\nchannels = [\"{id}\"]\n"
            )
        };
        let own = plugins.replace("INSERT", "strip.insert");
        let site: Site = toml::from_str(&format!(
            "rate = 96000\ntotal_ms = 500.0\n\
             [[submaster]]\nid = \"all\"\nname = \"All\"\n{}{}{}{}",
            plugins.replace("INSERT", "submaster.insert"),
            strip("a", &own),
            strip("b", ""),
            strip("c", &own),
        ))
        .unwrap();
        let all: Vec<_> = wanted(&site, &BTreeSet::new())
            .into_iter()
            .map(|(id, _, set)| (id, set))
            .collect();
        let turns: Vec<_> = all.iter().map(|(_, set)| set.turn).collect();
        assert_eq!(turns, [(0, 3), (1, 3), (2, 3)]);
        assert!(all.iter().all(|(_, set)| set.on && set.rate == 96_000));
        // One that is off keeps its turn, so that the others keep theirs.
        let off = BTreeSet::from([all[1].0.clone()]);
        let set = wanted(&site, &off).into_iter().map(|(_, _, set)| set);
        let set: Vec<_> = set.map(|set| (set.on, set.turn)).collect();
        assert_eq!(set, [(true, (0, 3)), (false, (1, 3)), (true, (2, 3))]);
    }
}
