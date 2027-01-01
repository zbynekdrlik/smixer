//! Everything that is there while the mixer is switched on.

use std::collections::BTreeSet;
use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use astack_core::Insert;
use astack_host::{QUANTUM, Setting};
use sx_dante::{Device, NetworkTime};
use sx_engine::{
    BuildError, Control, InsertSite, Loudness, PluginsSite, State, Surroundings, build,
};
use sx_proto::{AUTO_DB, Desk, InsertId, SourceId, Status};

use crate::alike::Alike;
use crate::hand::{self, Hand};
use crate::health::Cut;
use crate::lag::{Compares, Found};
use crate::losses::{Loss, Losses};
use crate::phones::{Hearing, Phones};
use crate::site::SiteFile;
use crate::turns::Turns;

/// The longest block the mixer computes at once.
pub(crate) const BLOCK: usize = 1_024;

/// Where the program finds things.
#[derive(Clone, Debug)]
pub struct Places {
    /// The folder with the settings of plug-ins that were changed.
    pub plugins: PathBuf,
    /// The program itself: the plug-ins run in further processes of it.
    pub application: PathBuf,
    /// When the settings of plug-ins to compare with were saved.
    pub saved_at: Option<u64>,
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
    /// What each insert of the site turns down, for the chains.
    pub turns: Vec<Option<(usize, Turns)>>,
    pub alike: Alike,
    pub cut: Cut,
    /// The sources that are known to be the only microphone somebody speaks into.
    alone: Vec<SourceId>,
    /// What AUTO added to each strip as it was last written down.
    added_db: Vec<f64>,
    /// The headphones for whoever listens away from this computer.
    _hearing: Option<Hearing>,
    compares: Option<Compares>,
    network: Option<NetworkTime>,
    losses: Losses,
}

/// How long the sound waits for plug-ins when the mixer starts. Under Wine they
/// took up to 14 s to load (astack#16), on Windows less than 3. One that hangs
/// as it loads does not hold up the others.
const LOADS: Duration = Duration::from_secs(20);

/// The chains of plug-ins, in the order of the site. Those that are there when
/// the sound begins take turns with it.
fn chains_of(site: &SiteFile) -> Vec<(InsertId, &PluginsSite, Setting)> {
    let plugins: Vec<_> = (site.mixer.inserts())
        .filter_map(|(id, insert)| match insert {
            InsertSite::Plugins(plugins) => Some((id, plugins)),
            _ => None,
        })
        .collect();
    let of = plugins.len();
    let chains = plugins.into_iter().enumerate();
    let chains = chains.map(|(place, (id, plugins))| {
        let setting = Setting {
            rate: site.mixer.rate,
            quantum: QUANTUM,
            turn: (place, of),
            room: site.computer.plugins.clone(),
            variables: Vec::new(),
            home: site.computer.home.clone(),
        };
        (id, plugins, setting)
    });
    chains.collect()
}

impl Running {
    pub fn start(
        site: &SiteFile,
        state: &State,
        off: &BTreeSet<InsertId>,
        places: &Places,
        phones: &Phones,
    ) -> Result<Self, StartError> {
        let (mut seats, mut chains) = (Vec::new(), Vec::new());
        for (id, plugins, setting) in chains_of(site) {
            let on = !off.contains(&id);
            let (seat, hand) =
                hand::open(id.clone(), plugins, setting, on, places).map_err(StartError::Thread)?;
            seats.push((id, seat));
            chains.push(hand);
        }
        // They start at the same time: each takes seconds. The sound goes past
        // those that are not there by then, until they are.
        let end = Instant::now() + LOADS;
        for ((_, seat), hand) in seats.iter_mut().zip(&chains) {
            hand.wait(end);
            seat.take();
        }
        let inputs = site.inputs();
        let on = Surroundings {
            inputs: &inputs,
            block: BLOCK,
            // Told by the device as soon as it runs, long before a sound that
            // came in is heard.
            receive: 0,
            send: 0,
        };
        // The engine asks for the inserts in another order than the site's.
        let mut maker = |id: &InsertId, _: &PluginsSite| {
            let place = seats.iter().position(|(chain, _)| chain == id);
            match place {
                Some(place) => Ok(Box::new(seats.swap_remove(place).1) as Box<dyn Insert>),
                None => Err(format!("{id:?} was not started").into()),
            }
        };
        let (engine, mut control, loudness) = build(&site.mixer, state, on, &mut maker)?;
        let device = sx_dante::start(&site.dante, engine)?;
        let hearing = control.take_ears().and_then(|ears| phones.start(ears));
        let compares = control.take_pair().and_then(Compares::start);
        let turns = site.mixer.inserts().map(|(id, _)| {
            let chain = chains.iter().position(|chain| chain.id == id);
            chain.map(|chain| (chain, Turns::default()))
        });
        Ok(Self {
            turns: turns.collect(),
            alike: Alike::default(),
            cut: Cut::default(),
            alone: Vec::new(),
            added_db: Vec::new(),
            control,
            loudness,
            device,
            chains,
            _hearing: hearing,
            compares,
            network: None,
            losses: Losses::default(),
        })
    }

    /// Tells the mixer what the network takes, when that has changed. While the
    /// device is away, what it said last still holds.
    pub fn follow_network(&mut self) {
        let Some(now) = self.device.network() else {
            return;
        };
        if self.network.as_ref() != Some(&now) {
            let receive: Vec<_> = now.received().map(|frames| frames as usize).collect();
            tracing::info!(?now, "the network takes");
            self.control.set_network(&receive, now.send as usize);
            self.network = Some(now);
        }
    }

    /// The hall says that somebody speaks into these sources and into no other.
    pub fn hear_alone(&mut self, sources: Vec<SourceId>) {
        let unknown = self.control.set_alone(&sources);
        if sources != self.alone {
            tracing::info!(?sources, "the only microphone somebody speaks into");
            for SourceId { strip, source } in unknown {
                tracing::error!(strip, source, "the mixer has no such microphone");
            }
            self.alone = sources;
        }
    }

    /// What the comparison `number` found; an error when nothing compares here.
    pub fn found(&self, number: u32) -> Result<Found, String> {
        let compares = self.compares.as_ref().filter(|it| it.goes_on());
        let found = compares.map(|it| it.found(number));
        found.ok_or_else(|| "the thread that compares sources does not run".into())
    }

    /// Writes down what was lost since the last `status`, and tells the network.
    pub fn note_losses(&mut self, now: Instant, desk: &Desk, state: &State, status: &Status) {
        for loss in self.losses.count(now, desk, state, status) {
            match loss {
                Loss::Blocks(blocks) => {
                    tracing::warn!(blocks, "sound of the stream was lost: not made in time");
                }
                Loss::Broken(blocks) => {
                    tracing::warn!(blocks, "sound was lost: an insert gave it back broken");
                }
                Loss::Skipped(frames) => {
                    tracing::warn!(frames, "sound was lost: the device's time jumped");
                }
                Loss::Inputs(inputs) => {
                    tracing::warn!(?inputs, "sound did not come from the network, in frames");
                }
            }
        }
        self.device.tell_lost(self.losses.lost());
    }

    /// Writes down what AUTO does, by whole decibels.
    pub fn note_auto(&mut self) {
        let now = self.control.auto_db();
        self.added_db.resize(now.len(), 0.0);
        let strips = self.control.site().strips.iter();
        for ((strip, now), was) in strips.zip(now).zip(&mut self.added_db) {
            if (now - *was).abs() < 1.0 {
                continue;
            }
            let strip = &strip.id;
            if now.abs() > AUTO_DB && was.abs() <= AUTO_DB {
                tracing::warn!(strip, now, "AUTO adds what only a changed microphone needs");
            } else {
                tracing::info!(strip, now, "AUTO adds");
            }
            *was = now;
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
    use astack_host::{Home, Priority, Room};
    use sx_proto::Place;

    use super::*;

    #[test]
    fn every_chain_has_its_turn_and_runs_where_the_site_says() {
        let plugins = "[[INSERT]]\nkind = \"plugins\"\n[[INSERT.plugin]]\nfile = \"a.vst3\"\n";
        // The mixer's own inserts take no turn.
        let own = "[[INSERT]]\nkind = \"equaliser\"\n[[INSERT.band]]\n\
                   shape = \"low-shelf\"\nhz = 40.0\ngain_db = 0.5\n";
        let mut strips = String::new();
        let mut receive = String::new();
        for (id, inserts) in [("a", own.to_owned() + plugins), ("b", own.into())] {
            strips += &format!(
                "[[mixer.strip]]\nid = \"{id}\"\nname = \"{id}\"\nsubmaster = \"all\"\n{}\
                 [[mixer.strip.source]]\nid = \"s\"\nname = \"S\"\nchannels = [\"{id}\"]\n",
                inserts.replace("INSERT", "mixer.strip.insert")
            );
            receive += &format!("[[dante.receive]]\nlabel = \"{id}\"\n");
        }
        let text = format!(
            "[mixer]\nrate = 96000\ntotal_ms = 500.0\n\
             [[mixer.submaster]]\nid = \"all\"\nname = \"All\"\n{}{strips}\
             [dante]\nname = \"mixer\"\nstate = \"mixer.toml\"\naddress = \"127.0.0.1\"\n\
             {receive}[[dante.transmit]]\nlabel = \"L\"\n[[dante.transmit]]\nlabel = \"R\"\n\
             [computer]\nplugins = {{ processors = [0, 5], priority = \"below normal\" }}\n\
             rack = [\"wine\", \"smixer-engine.exe\"]\n",
            plugins.replace("INSERT", "mixer.submaster.insert"),
        );
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("site.toml");
        std::fs::write(&file, text).unwrap();
        let site = SiteFile::read(&file).unwrap();

        let found: Vec<_> = (chains_of(&site).into_iter())
            .map(|(id, _, setting)| (id, setting))
            .collect();
        let chain = |at, nth, place| {
            let setting = Setting {
                rate: 96_000,
                quantum: 1_024,
                turn: (place, 2),
                room: Room::new(Some(&[0, 5]), Some(Priority::BelowNormal)).unwrap(),
                variables: Vec::new(),
                home: Home::Rack(vec!["wine".into(), "smixer-engine.exe".into()]),
            };
            (InsertId { at, nth }, setting)
        };
        let expected = [
            chain(Place::Strip("a".into()), 1, 0),
            chain(Place::Submaster("all".into()), 0, 1),
        ];
        assert_eq!(found, expected);
    }
}
