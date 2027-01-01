//! The loop that owns everything: it takes what is asked, has it done, and
//! tells everyone how things are.

use std::collections::VecDeque;
use std::io;
use std::net::SocketAddr;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sx_dante::device;
use sx_engine::{Auto, Loud, state_for};
use sx_proto::{
    Change, Command, DanteStatus, Desk, DeviceState, Fader, FromEngine, InsertId, InsertValues,
    Learned, LessonState, Listen, Place, PluginId, Receiving, Sending, SoundValues, SourceId,
    SpectrumValues, State, Status, StreamValues, StripValues, Tuning, TuningStatus, Values, level,
};

use crate::hand::{Hand, Wanted};
use crate::health::Judge;
use crate::keep::{Compared, Keep};
use crate::lag::Lag;
use crate::learn::{Act, Input, Learning, Wish};
use crate::moves;
use crate::phones::Phones;
use crate::running::{Places, Running, StartError};
use crate::serve::{self, Peer};
use crate::silence::Guards;
use crate::site::SiteFile;
use crate::view;

/// What was set, in the folder for the settings.
pub(crate) const STATE: &str = "state.json";
/// The settings of plug-ins changed in their windows, in the same folder.
pub(crate) const PLUGINS: &str = "plugins";

/// How often levels and loudness are told.
const VALUES: Duration = Duration::from_millis(66);
/// How often the status is told, in rounds of values.
const STATUS: u32 = 8;
/// How often the spectra are: they say something new a dozen times a second, and
/// are of the last second.
const SPECTRA: u32 = 3;

/// So long after somebody compared the plug-ins with the saved settings stay
/// ready: they take as much of the computer as those that are heard.
const READY: Duration = Duration::from_secs(300);
/// The time to tell everyone of a change that is heard as one.
const MARGIN: Duration = Duration::from_millis(100);
/// A change that is not heard this long after its time is not waited for: there
/// is no sound.
const STANDS: Duration = Duration::from_secs(1);
const NOT_DONE: &str = "the plug-ins are not done yet; try again in a moment";
const LEARNS: &str = "plug-ins learn just now: end that first";

/// What the program is started with.
#[derive(Clone, Debug)]
pub struct Options {
    /// The folder for everything that is written.
    pub data: PathBuf,
    /// The port on the computer itself; 0 takes any free one.
    pub port: u16,
    /// The program itself, for the processes of the plug-ins.
    pub application: PathBuf,
}

/// What the loop waits for.
enum Event {
    Peers(serve::Event),
    /// The answer to something that took its time.
    Done {
        peer: u64,
        id: u64,
        result: Result<(), String>,
    },
    /// A chain has done its part of what was begun in this round.
    Part {
        round: u64,
        result: Result<(), String>,
    },
    /// The second plug-ins of a chain are there.
    Loaded {
        school: u64,
        chain: InsertId,
        result: Result<(), String>,
    },
    /// The one of them that learned has, and has set this anew.
    Learned {
        school: u64,
        chain: InsertId,
        result: Result<Vec<Change>, String>,
    },
    Started(Box<Result<Running, StartError>>),
    Stopped,
    /// The start or the stop broke off.
    Lost,
    End,
}

/// Ends the loop from outside.
#[derive(Clone)]
pub struct End(Sender<Event>);

impl End {
    pub fn end(&self) {
        // Without a loop there is nothing to end.
        let _ = self.0.send(Event::End);
    }
}

enum Phase {
    Off,
    Starting,
    On(Box<Running>),
    Stopping,
    /// It did not start. It stays so until somebody switches it on again: what
    /// is wrong is in the site file, and does not pass by itself.
    Failed(String),
}

/// Something that all chains of plug-ins have to do their part of, or that waits
/// until the last change is heard.
struct Together {
    /// Who asked, and the numbers of the questions.
    askers: Vec<(u64, u64)>,
    what: What,
    /// So many chains were asked to say their settings.
    asked: usize,
    /// So many chains are not done.
    left: usize,
    problem: Option<String>,
}

enum What {
    Save(Compared),
    /// The saved tuning shall be heard.
    Hear,
    /// It was called off; what is loaded is loaded all the same.
    CalledOff,
    /// The tuning of now shall be heard.
    HearNow,
    /// The saved tuning shall take its place: once its plug-ins are there.
    Use,
    /// They are, and this one, which is that of now, is to be the saved one.
    Swap(Compared),
    /// These plug-ins shall learn, once the last change is heard: until then the
    /// second ones may be the ones that are.
    Learn(Vec<PluginId>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Learns,
    /// What was learned becomes the saved tuning.
    Keeps,
    Over,
}

/// Plug-ins that learn, or have.
struct School {
    /// So that a late answer is known.
    number: u64,
    learning: Learning,
    step: Step,
    /// The chains that have no second plug-ins yet.
    left: VecDeque<InsertId>,
}

/// The mixer's program without its command line.
pub struct Mixer {
    site: SiteFile,
    desk: Desk,
    places: Places,
    keep: Keep,
    /// What was wrong with the saved settings at the start.
    unread: Option<String>,
    phase: Phase,
    peers: Vec<Peer>,
    /// The windows that were asked for, and by whom.
    windows: Vec<(u64, InsertId, usize)>,
    phones: Phones,
    together: Option<Together>,
    school: Option<School>,
    lag: Option<Lag>,
    /// Counts what was done together, so that a late answer is known.
    rounds: u64,
    /// What AUTO did for the tuning of now, while the saved one is heard.
    auto: Option<Auto>,
    /// Until when a tuning is on its way into the stream, at the longest.
    turning: Option<Instant>,
    /// How often the saved tuning took the place of the one of now.
    used: u64,
    /// Since when nobody compares any more, while the plug-ins with the saved
    /// settings are still ready.
    ready: Option<Instant>,
    guards: Guards,
    judge: Judge,
    ending: bool,
    begun: Instant,
    address: SocketAddr,
    events: Receiver<Event>,
    tell: Sender<Event>,
}

impl Mixer {
    /// Reads what was set and listens on the port. Nothing sounds yet.
    ///
    /// # Errors
    ///
    /// Fails when the data folder cannot be used and when the port is taken.
    pub fn open(site: SiteFile, options: &Options) -> io::Result<Self> {
        let plugins = options.data.join(PLUGINS);
        std::fs::create_dir_all(&plugins)?;
        let (mut keep, unread) = Keep::open(options.data.join(STATE))?;
        if let Some(problem) = &unread {
            tracing::error!(problem);
        }
        // So that what is told while it is off is what it will start with.
        keep.saved.state = state_for(&site.mixer, &keep.saved.state);
        let (tell, events) = channel();
        let phones = Phones::default();
        let started = SystemTime::now().duration_since(UNIX_EPOCH);
        let run = format!("{:x}", started.unwrap_or_default().as_nanos());
        let address = serve::listen(options.port, &run, &phones, &tell, Event::Peers)?;
        tracing::info!(%address, run, "listening");
        let desk = view::desk(&site.mixer);
        Ok(Self {
            guards: Guards::new(&desk),
            desk,
            site,
            places: Places {
                plugins,
                application: options.application.clone(),
                saved_at: None,
            },
            keep,
            unread,
            phase: Phase::Off,
            peers: Vec::new(),
            windows: Vec::new(),
            phones,
            together: None,
            school: None,
            lag: None,
            rounds: 0,
            auto: None,
            turning: None,
            used: 0,
            ready: None,
            judge: Judge::default(),
            ending: false,
            begun: Instant::now(),
            address,
            events,
            tell,
        })
    }

    /// Where it listens.
    #[must_use]
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    #[must_use]
    pub fn end(&self) -> End {
        End(self.tell.clone())
    }

    /// Runs until [`End::end`], or until somebody connected ends it.
    pub fn run(mut self) {
        let mut next = Instant::now();
        let mut round = 0;
        loop {
            self.settle();
            let wait = next.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(wait) {
                Ok(Event::End) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(event) => self.take(event),
                Err(RecvTimeoutError::Timeout) => {}
            }
            if self.ending {
                break;
            }
            let now = Instant::now();
            if now >= next {
                next = now + VALUES;
                self.round(now, round);
                round += 1;
            }
        }
        self.end_comparison();
        if let Err(error) = self.keep.write() {
            tracing::error!(%error, "what was set last is not saved");
        }
        match self.phase {
            Phase::On(running) => running.stop(),
            // The device says its goodbyes, and what was changed in the
            // plug-ins' windows is saved.
            Phase::Stopping => {
                let over = |event: &Event| matches!(event, Event::Stopped | Event::Lost);
                let _ = self.events.iter().find(over);
            }
            Phase::Off | Phase::Starting | Phase::Failed(_) => {}
        }
        tracing::info!("ended");
    }

    /// Goes towards what is asked for: on or off.
    fn settle(&mut self) {
        let phase = match (&self.phase, self.keep.saved.power) {
            (Phase::Off, true) => {
                let (site, places) = (self.site.clone(), self.places.clone());
                let saved = self.keep.saved.clone();
                let places = Places {
                    saved_at: saved.compared.as_ref().map(|compared| compared.at),
                    ..places
                };
                let phones = self.phones.clone();
                self.aside("sx-start", move || {
                    let running = Running::start(&site, &saved.state, &saved.off, &places, &phones);
                    Event::Started(Box::new(running))
                });
                Phase::Starting
            }
            (Phase::Failed(_), false) => Phase::Off,
            (Phase::On(running), power) => {
                let broken = running.device.failed();
                if power && broken.is_none() {
                    return;
                }
                if let Some(why) = broken {
                    tracing::error!(why, "the sound broke off, everything starts anew");
                }
                self.end_comparison();
                if let Phase::On(running) = std::mem::replace(&mut self.phase, Phase::Stopping) {
                    self.aside("sx-stop", move || {
                        running.stop();
                        Event::Stopped
                    });
                }
                Phase::Stopping
            }
            _ => return,
        };
        self.phase = phase;
        self.tell_status(Instant::now());
    }

    /// Does something that takes long on a thread of its own.
    fn aside(&self, name: &str, what: impl FnOnce() -> Event + Send + 'static) {
        let tell = self.tell.clone();
        let thread = std::thread::Builder::new().name(name.into());
        let started = thread.spawn(move || {
            // What it had in hand is gone with it.
            let done = catch_unwind(AssertUnwindSafe(what));
            // Nobody listens any more when the program ends.
            let _ = tell.send(done.unwrap_or(Event::Lost));
        });
        if let Err(error) = started {
            tracing::error!(%error, name, "no thread");
            let _ = self.tell.send(Event::Lost);
        }
    }

    fn take(&mut self, event: Event) {
        match event {
            Event::Peers(serve::Event::Came(peer)) => {
                let greeting = [
                    FromEngine::Desk(self.desk.clone()),
                    FromEngine::State(self.keep.saved.state.clone()),
                    FromEngine::Status(self.status(Instant::now())),
                ];
                let id = peer.id;
                self.peers.push(peer);
                for message in greeting {
                    self.answer(id, &message);
                }
            }
            Event::Peers(serve::Event::Gone(peer)) => {
                self.peers.retain(|p| p.id != peer);
                self.close_windows_of(peer);
            }
            Event::Peers(serve::Event::Unknown { peer, id, why }) => {
                self.done(peer, id, Err(why));
            }
            Event::Peers(serve::Event::Alone(sources)) => {
                if let Phase::On(running) = &mut self.phase {
                    running.hear_alone(sources);
                }
            }
            Event::Peers(serve::Event::Lead { submaster, db }) => {
                if let Phase::On(running) = &mut self.phase
                    && let Err(error) = running.control.lead(&submaster, db)
                {
                    tracing::warn!(%error, "HOLD is not done");
                }
            }
            Event::Peers(serve::Event::Service { strip, runs }) => {
                let now = Instant::now();
                self.guards.hear(now, &strip, runs);
                self.keep_silent(now);
            }
            Event::Peers(serve::Event::Asked {
                peer,
                id,
                by,
                command,
            }) => {
                let glides = command.glides();
                let asked = format!("{command:?}");
                match self.change(peer, id, command) {
                    Ok(true) => {
                        if glides {
                            tracing::debug!(by, asked, "done");
                        } else {
                            tracing::info!(by, asked, "done");
                        }
                        self.tell_state();
                        self.done(peer, id, Ok(()));
                    }
                    // The answer comes later.
                    Ok(false) => tracing::info!(by, asked, "begun"),
                    Err(why) => {
                        tracing::warn!(by, asked, why, "refused");
                        self.done(peer, id, Err(why));
                    }
                }
            }
            Event::Done { peer, id, result } => {
                // It says which window is open now, for whoever hears the answer.
                self.tell_status(Instant::now());
                self.done(peer, id, result);
            }
            Event::Part { round, result } => {
                if round == self.rounds
                    && let Some(together) = &mut self.together
                {
                    together.left -= 1;
                    if let Err(problem) = result {
                        together.problem.get_or_insert(problem);
                    }
                    self.finish();
                }
            }
            Event::Loaded {
                school,
                chain,
                result,
            } => {
                if self.teach(school, &chain, result, Learning::loaded) {
                    self.load_next();
                }
            }
            Event::Learned {
                school,
                chain,
                result,
            } => {
                self.teach(school, &chain, result, Learning::learned);
            }
            Event::Started(running) => {
                self.phase = match *running {
                    Ok(running) => {
                        tracing::info!("the mixer runs");
                        Phase::On(Box::new(running))
                    }
                    Err(error) => {
                        tracing::error!(%error, "the mixer did not start");
                        Phase::Failed(error.to_string())
                    }
                };
                self.tell_state();
                self.tell_status(Instant::now());
            }
            Event::Stopped => {
                tracing::info!("the mixer is off");
                self.phase = Phase::Off;
                self.tell_status(Instant::now());
            }
            Event::Lost => {
                self.phase = match self.phase {
                    Phase::Starting => Phase::Failed("it broke off, the log says why".into()),
                    _ => Phase::Off,
                };
                self.tell_status(Instant::now());
            }
            Event::End => {}
        }
    }

    /// Makes a change. False: it is under way, and its answer comes later.
    fn change(&mut self, peer: u64, id: u64, command: Command) -> Result<bool, String> {
        if let Command::Power { on } = command {
            if on && matches!(self.phase, Phase::Failed(_)) {
                self.phase = Phase::Off;
            }
            self.keep.saved.power = on;
            return Ok(true);
        }
        if command == Command::End {
            self.ending = true;
            return Ok(true);
        }
        let is_of_now = matches!(
            command,
            Command::SaveTuning | Command::Learn { .. } | Command::EndLearning { .. }
        );
        if self.keep.now.is_some() && (command.tunes() || is_of_now) {
            return Err("the saved tuning is heard: go back to the one of now first".into());
        }
        let is_of_both = matches!(
            command,
            Command::SaveTuning
                | Command::Learn { .. }
                | Command::Compare { .. }
                | Command::UseSaved
        );
        if self.learns() && is_of_both {
            return Err(LEARNS.into());
        }
        let running = match &mut self.phase {
            Phase::On(running) => running,
            Phase::Starting => return Err("it starts just now; try again in a moment".into()),
            _ => return Err("it is switched off".into()),
        };
        if let Some(school) = &mut self.school {
            match &command {
                Command::Trim { .. } | Command::Auto { .. } | Command::Plugins { .. } => {
                    school.learning.begin_again();
                }
                Command::Choose { strip, .. } => school.learning.other(strip),
                _ => {}
            }
        }
        let command = match command {
            Command::SaveTuning => {
                let saved = &self.keep.saved;
                let compared = Compared {
                    at: self.saved_at(),
                    tuning: Tuning::of(&saved.state, &saved.off),
                };
                return self.together(vec![(peer, id)], What::Save(compared));
            }
            Command::Learn { plugins } => {
                return self.together(vec![(peer, id)], What::Learn(plugins));
            }
            Command::EndLearning { keep } => return self.end_learning(peer, id, keep),
            Command::Compare { saved } => return self.compare(peer, id, saved),
            Command::UseSaved => {
                if self.keep.now.is_none() {
                    return Err("the saved tuning is not heard".into());
                }
                return self.together(vec![(peer, id)], What::Use);
            }
            Command::MeasureAgain => {
                running.loudness.begin_again();
                return Ok(true);
            }
            Command::FindLag { of, after } => {
                self.lag = Some(compare(running, of, after)?);
                self.tell_status(Instant::now());
                return Ok(true);
            }
            Command::EndLag => {
                let ended = running.control.compare(None);
                self.lag = None;
                self.tell_status(Instant::now());
                return ended.map(|_| true).map_err(|error| error.to_string());
            }
            Command::Plugins { insert, on } => {
                let at = running.control.turn();
                running.hand(&insert)?.set_on(on, at);
                if on {
                    self.keep.saved.off.remove(&insert);
                } else {
                    self.keep.saved.off.insert(insert);
                }
                return Ok(true);
            }
            Command::Window {
                insert,
                plugin,
                open,
                looks,
            } => {
                let wanted = match (open, looks) {
                    (false, _) => Wanted::Closed,
                    (true, true) => Wanted::Looks,
                    (true, false) => Wanted::Works,
                };
                let tell = self.tell.clone();
                let answer = move |result| {
                    let _ = tell.send(Event::Done { peer, id, result });
                };
                running
                    .hand(&insert)?
                    .window(plugin, wanted, Box::new(answer));
                self.windows
                    .retain(|(_, at, nth)| (at, *nth) != (&insert, plugin));
                if open {
                    self.windows.push((peer, insert, plugin));
                }
                return Ok(false);
            }
            command => command,
        };
        let control = &mut running.control;
        if let Command::Auto { strip, on: false } = &command {
            control
                .keep_auto(strip)
                .map_err(|error| error.to_string())?;
        }
        match moves::change(control, &command) {
            Some(changed) => changed.map_err(|error| error.to_string())?,
            None => return Err("that is no move".into()),
        }
        if self.keep.saved.state != *control.state() {
            self.keep.saved.state = control.state().clone();
        }
        level_ears(running, &self.desk);
        Ok(true)
    }

    /// Lets the saved tuning be heard, or the one of now. Whoever does not want
    /// to wait until it is loaded calls it off.
    fn compare(&mut self, peer: u64, id: u64, saved: bool) -> Result<bool, String> {
        if let Some(together) = &mut self.together {
            match (&together.what, saved) {
                (What::Hear | What::CalledOff, true) => {
                    together.what = What::Hear;
                    together.askers.push((peer, id));
                    self.tell_status(Instant::now());
                    return Ok(false);
                }
                (What::Hear | What::CalledOff, false) => {
                    together.what = What::CalledOff;
                    self.tell_status(Instant::now());
                    return Ok(true);
                }
                (What::HearNow, false) => {
                    together.askers.push((peer, id));
                    return Ok(false);
                }
                _ => return Err(NOT_DONE.into()),
            }
        }
        if saved == self.keep.now.is_some() {
            return Ok(true);
        }
        if !saved {
            return self.together(vec![(peer, id)], What::HearNow);
        }
        if self.keep.saved.compared.is_none() {
            return Err("no tuning was saved yet".into());
        }
        self.together(vec![(peer, id)], What::Hear)
    }

    /// Has all chains do their part of `what`; the answer comes when the last
    /// one has, and when the change before is heard.
    fn together(&mut self, askers: Vec<(u64, u64)>, what: What) -> Result<bool, String> {
        if self.together.is_some() {
            return Err(NOT_DONE.into());
        }
        self.together = Some(Together {
            askers,
            what,
            asked: 0,
            left: 0,
            problem: None,
        });
        self.ready = None;
        self.ask_chains();
        self.finish();
        if self.together.is_some() {
            // It can be called off from now on.
            self.tell_status(Instant::now());
        }
        Ok(false)
    }

    /// Asks every chain for its part of what is done together, but for its
    /// settings one after the other: saying them is much work beside the sound,
    /// and with all at once a chain missed some of it now and then.
    fn ask_chains(&mut self) {
        let (Some(together), Phase::On(running)) = (&mut self.together, &self.phase) else {
            return;
        };
        self.rounds += 1;
        let round = self.rounds;
        let (first, most) = match together.what {
            What::Save(_) | What::Swap(_) => (together.asked, 1),
            _ => (0, running.chains.len()),
        };
        for hand in running.chains.iter().skip(first).take(most) {
            let tell = self.tell.clone();
            let answer = move |result| {
                let _ = tell.send(Event::Part { round, result });
            };
            match &together.what {
                What::Save(compared) | What::Swap(compared) => {
                    hand.save(compared.at, Box::new(answer));
                }
                What::Hear | What::CalledOff | What::Use => hand.prepare(Box::new(answer)),
                What::HearNow | What::Learn(_) => continue,
            }
            together.asked += 1;
            together.left += 1;
        }
    }

    /// Whether the last change of a whole tuning is not heard yet.
    fn turns(&mut self) -> bool {
        let Phase::On(running) = &mut self.phase else {
            return false;
        };
        let is_over = running.control.turn() == 0;
        self.turning = self
            .turning
            .filter(|until| !is_over && Instant::now() < *until);
        self.turning.is_some()
    }

    /// Ends what was done together, once every chain has done its part.
    fn finish(&mut self) {
        if (self.together.as_ref()).is_none_or(|together| together.left > 0) || self.turns() {
            return;
        }
        let Some(mut together) = self.together.take() else {
            return;
        };
        let goes_on = |running: &Running| match together.what {
            What::Save(_) | What::Swap(_) => together.asked < running.chains.len(),
            // Something has happened to them since they were ready.
            What::Hear | What::Use => running.chains.iter().any(Hand::is_unprepared),
            What::CalledOff | What::HearNow | What::Learn(_) => false,
        };
        if together.problem.is_none()
            && let Phase::On(running) = &self.phase
            && goes_on(running)
        {
            self.together = Some(together);
            self.ask_chains();
            return;
        }
        let result = match (together.problem.take(), together.what) {
            (Some(problem), _) => Err(problem),
            (None, What::Use) => {
                // Without what a lesson did to the inputs: so they come back
                // with the plug-ins that had not learned.
                let now = self.keep.content();
                let tuning = Tuning::of(&now.state, &now.off);
                let compared = Compared {
                    at: self.saved_at(),
                    tuning,
                };
                // Which is done at once without any plug-ins.
                self.together = Some(Together {
                    askers: together.askers,
                    what: What::Swap(compared),
                    asked: 0,
                    left: 0,
                    problem: None,
                });
                self.ask_chains();
                self.finish();
                return;
            }
            (None, What::Save(compared)) => self.saved(compared),
            (None, What::Hear) => self.hear_saved(),
            (None, What::CalledOff) => Ok(()),
            (None, What::HearNow) => self.hear_now(),
            (None, What::Swap(now)) => self.use_saved(now),
            (None, What::Learn(plugins)) => self.learn(&plugins),
        };
        // Those that learn are not there to compare with.
        let is_done = self.keep.now.is_none() && !self.learns();
        self.ready = is_done.then(Instant::now);
        if let Err(why) = &result {
            tracing::warn!(why, "what the plug-ins do together did not work");
        }
        // Nothing else is saved while it is kept.
        if let Some(school) = self.school.as_mut().filter(|it| it.step == Step::Keeps) {
            school.step = Step::Over;
            if let Err(why) = &result {
                // Nor by the next SAVE: that one is of now.
                school.learning.lose(why);
                self.release();
                self.trim_back();
            }
        }
        self.tell_state();
        self.tell_status(Instant::now());
        for (peer, id) in together.askers {
            self.done(peer, id, result.clone());
        }
    }

    /// Every chain has kept its settings: with the rest they are the saved
    /// tuning from now on. The settings saved before go only when the file says
    /// so.
    fn saved(&mut self, compared: Compared) -> Result<(), String> {
        // Somebody saves what is set now, with what a lesson did to the inputs.
        // The lesson itself has not asked yet whether that stays.
        let is_all = (self.school.as_ref()).is_none_or(|school| school.step != Step::Keeps);
        let mut trimmed = Vec::new();
        if is_all {
            trimmed.append(&mut self.keep.trimmed);
        }
        let before = self.keep.saved.compared.replace(compared);
        if let Err(error) = self.keep.write() {
            self.keep.saved.compared = before;
            self.keep.trimmed.append(&mut trimmed);
            return Err(format!("{STATE}: {error}"));
        }
        if is_all {
            self.school = None;
        }
        if let Phase::On(running) = &self.phase {
            running.chains.iter().for_each(Hand::saved);
        }
        Ok(())
    }

    /// Now, in seconds since 1970, and another moment than that of the tuning
    /// saved last: the settings of the plug-ins are known by it.
    fn saved_at(&self) -> u64 {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let last = self.keep.saved.compared.as_ref();
        let next = last.map_or(0, |compared| compared.at + 1);
        now.unwrap_or_default().as_secs().max(next)
    }

    /// Whether plug-ins learn just now.
    fn learns(&self) -> bool {
        self.school
            .as_ref()
            .is_some_and(|it| it.step == Step::Learns)
    }

    /// Tells those who learn what a chain answered them. False: they do not
    /// learn any more.
    fn teach<T>(
        &mut self,
        number: u64,
        chain: &InsertId,
        result: Result<T, String>,
        tell: impl FnOnce(&mut Learning, &InsertId, Result<T, String>),
    ) -> bool {
        let is_it = |it: &&mut School| it.number == number && it.step == Step::Learns;
        let Some(school) = self.school.as_mut().filter(is_it) else {
            return false;
        };
        if let Err(problem) = &result {
            tracing::warn!(?chain, problem, "a plug-in did not learn");
        }
        tell(&mut school.learning, chain, result);
        self.tell_status(Instant::now());
        true
    }

    /// Has the next chain get its second plug-ins: one after the other, because
    /// the sound goes on beside it.
    fn load_next(&mut self) {
        let (Some(school), Phase::On(running)) = (&mut self.school, &self.phase) else {
            return;
        };
        let Some(chain) = school.left.pop_front() else {
            return;
        };
        let (tell, school) = (self.tell.clone(), school.number);
        let of = chain.clone();
        let answer = move |result| {
            let _ = tell.send(Event::Loaded {
                school,
                chain: of,
                result,
            });
        };
        match running.hand(&chain) {
            Ok(hand) => hand.teach(Box::new(answer)),
            Err(why) => answer(Err(why)),
        }
    }

    /// Has these plug-ins learn, in second ones beside them.
    fn learn(&mut self, plugins: &[PluginId]) -> Result<(), String> {
        let Phase::On(running) = &self.phase else {
            return Err("it is switched off".into());
        };
        let mut wishes: Vec<Wish> = Vec::new();
        for PluginId { insert, plugin } in plugins {
            if !running.hand(insert)?.can_learn(*plugin) {
                let at = &insert.at;
                return Err(format!("the plug-in {plugin} at {at} does not learn"));
            }
            if let Some(wish) = wishes.iter_mut().find(|wish| wish.insert == *insert) {
                wish.plugins.push(*plugin);
                continue;
            }
            let (of, strips) = match &insert.at {
                Place::Strip(strip) | Place::Source { strip, .. } => {
                    (Fader::Strip(strip.clone()), vec![strip.clone()])
                }
                Place::Submaster(id) => {
                    let strips = self.desk.strips.iter();
                    let strips = strips.filter(|strip| strip.submaster == *id);
                    let strips = strips.map(|strip| strip.id.clone()).collect();
                    (Fader::Submaster(id.clone()), strips)
                }
            };
            wishes.push(Wish {
                insert: insert.clone(),
                plugins: vec![*plugin],
                of,
                strips,
            });
        }
        if wishes.is_empty() {
            return Err("no plug-in was named".into());
        }
        self.rounds += 1;
        self.school = Some(School {
            number: self.rounds,
            left: wishes.iter().map(|wish| wish.insert.clone()).collect(),
            learning: Learning::new(wishes),
            step: Step::Learns,
        });
        self.load_next();
        Ok(())
    }

    /// Goes on with those that learn, with the levels of this round.
    fn go_on_learning(&mut self, values: &Values) {
        let mut school = self.school.take();
        if let Some(school) = school.as_mut().filter(|it| it.step == Step::Learns)
            && let Phase::On(running) = &mut self.phase
        {
            let state = &self.keep.saved.state;
            let input = |of: &Fader| input(&self.desk, state, values, of);
            let acts = school.learning.hear(VALUES.as_secs_f64(), input);
            let mut is_moved = false;
            for act in acts {
                tracing::info!(?act, "for a plug-in that learns");
                let done = match &act {
                    Act::Trim { strip, by_db } => {
                        is_moved = true;
                        let done = running.control.trim_by(strip, *by_db);
                        let done = done.map(|done| self.keep.trimmed.extend(done));
                        done.map_err(|error| error.to_string())
                    }
                    Act::Begin(PluginId { insert, plugin }) => running.hand(insert).map(|hand| {
                        let (tell, chain) = (self.tell.clone(), insert.clone());
                        let school = school.number;
                        let answer = move |result| {
                            let _ = tell.send(Event::Learned {
                                school,
                                chain,
                                result,
                            });
                        };
                        hand.learn(*plugin, Box::new(answer));
                    }),
                    Act::Enough(chain) => running.hand(chain).map(Hand::enough),
                };
                if let Err(why) = done {
                    tracing::error!(why, ?act, "a plug-in that learns is not helped");
                }
            }
            if is_moved {
                self.keep.saved.state = running.control.state().clone();
                self.tell_state();
            }
        }
        self.school = school;
        let is_over = |school: &School| school.learning.is_over();
        if self.learns() && self.together.is_none() && self.school.as_ref().is_some_and(is_over) {
            self.keep_learned(Vec::new());
        }
    }

    /// Ends the learning early, or takes what came of it off the page, and puts
    /// the inputs back as they were.
    fn end_learning(&mut self, peer: u64, id: u64, keep: bool) -> Result<bool, String> {
        if keep && !self.learns() {
            // It was just over.
            return Ok(true);
        }
        if let Some(together) = &mut self.together {
            // It has not begun.
            if !matches!(together.what, What::Learn(_)) {
                return Err(NOT_DONE.into());
            }
            together.what = What::CalledOff;
        }
        if keep && let Some(school) = &mut self.school {
            school.learning.end();
            if let Phase::On(running) = &self.phase {
                running.chains.iter().for_each(Hand::break_off);
            }
            return Ok(!self.keep_learned(vec![(peer, id)]));
        }
        if self.learns() {
            self.release();
        }
        self.school = None;
        self.trim_back();
        Ok(true)
    }

    /// Puts the inputs back as they were before somebody had plug-ins learn.
    fn trim_back(&mut self) {
        let trimmed = std::mem::take(&mut self.keep.trimmed);
        if let Phase::On(running) = &mut self.phase {
            // The last one first: another one may have been before it.
            for trimmed in trimmed.iter().rev() {
                if let Err(error) = running.control.trim_back(trimmed) {
                    tracing::error!(%error, ?trimmed, "an input is not put back");
                }
            }
            self.keep.saved.state = running.control.state().clone();
        }
    }

    fn release(&self) {
        if let Phase::On(running) = &self.phase {
            running.chains.iter().for_each(Hand::release);
        }
    }

    /// What was learned becomes the saved tuning, beside everything that is set
    /// now. False: nobody has learned anything.
    fn keep_learned(&mut self, askers: Vec<(u64, u64)>) -> bool {
        let at = self.saved_at();
        let (Some(school), Phase::On(running)) = (&mut self.school, &self.phase) else {
            return false;
        };
        school.step = Step::Keeps;
        let saved = &self.keep.saved;
        let mut tuning = Tuning::of(&saved.state, &saved.off);
        let mut is_any = false;
        for lesson in school.learning.lessons() {
            let PluginId { insert, plugin } = &lesson.plugin;
            if lesson.state != LessonState::Learned {
                continue;
            }
            if let Ok(hand) = running.hand(insert) {
                is_any = true;
                tuning.learned.retain(|it| it.plugin != lesson.plugin);
                tuning.learned.push(Learned {
                    from: hand.mark(*plugin),
                    plugin: lesson.plugin,
                    at,
                    lufs: lesson.lufs,
                });
            }
        }
        for (of, lufs) in school.learning.points() {
            // One that somebody set meanwhile counts.
            match of {
                Fader::Strip(id) => tuning.strip_points.entry(id),
                Fader::Submaster(id) => tuning.submaster_points.entry(id),
            }
            .or_insert(lufs);
        }
        if !is_any {
            school.step = Step::Over;
            self.release();
            self.trim_back();
            self.tell_state();
            self.tell_status(Instant::now());
            return false;
        }
        // Nothing else is done together while plug-ins learn.
        self.together(askers, What::Save(Compared { at, tuning }))
            .is_ok()
    }

    fn use_saved(&mut self, now: Compared) -> Result<(), String> {
        // What a lesson did to the inputs is a part of the saved one.
        let trimmed = std::mem::take(&mut self.keep.trimmed);
        let before = (self.keep.now.take(), self.keep.saved.compared.replace(now));
        // Before the chains write theirs: what is started again has one or the
        // other.
        if let Err(error) = self.keep.write() {
            (self.keep.now, self.keep.saved.compared) = before;
            self.keep.trimmed = trimmed;
            return Err(format!("{STATE}: {error}"));
        }
        self.auto = None;
        self.school = None;
        self.used += 1;
        if let Phase::On(running) = &self.phase {
            running.chains.iter().for_each(Hand::swap);
        }
        tracing::info!("the saved tuning is the one of now");
        Ok(())
    }

    fn hear_saved(&mut self) -> Result<(), String> {
        let Some(compared) = self.keep.saved.compared.clone() else {
            return Ok(());
        };
        let now = Tuning::of(&self.keep.saved.state, &self.keep.saved.off);
        self.change_to(&compared.tuning, true)?;
        self.keep.now = Some(now);
        if let Phase::On(running) = &mut self.phase {
            self.auto = Some(running.control.auto());
            running.control.settle_auto();
        }
        tracing::info!("the saved tuning is heard");
        Ok(())
    }

    fn hear_now(&mut self) -> Result<(), String> {
        let Some(now) = self.keep.now.take() else {
            return Ok(());
        };
        self.change_to(&now, false)?;
        // Word for word, with what is as the site file says.
        now.put(&mut self.keep.saved.state, &mut self.keep.saved.off);
        if let (Phase::On(running), Some(auto)) = (&mut self.phase, self.auto.take()) {
            running.control.put_auto(auto);
        }
        tracing::info!("the tuning of now is heard");
        Ok(())
    }

    /// Lets `tuning` be heard, with the plug-ins that have it, all of it from
    /// one moment of the stream on.
    fn change_to(&mut self, tuning: &Tuning, saved: bool) -> Result<(), String> {
        let sounds = Tuning::of(&self.keep.saved.state, &self.keep.saved.off);
        let Phase::On(running) = &mut self.phase else {
            return Err("it is switched off".into());
        };
        let (at, left) = running.control.begin_turn(MARGIN);
        self.turning = Some(Instant::now() + left + STANDS);
        for hand in &running.chains {
            hand.hear(saved, at);
        }
        for step in sounds.steps_to(tuning, &self.desk) {
            let done = match &step {
                Command::Plugins { insert, on } => running.hand(insert).map(|hand| {
                    hand.set_on(*on, at);
                }),
                // The room for it is that of the plug-ins that come with it.
                Command::Late { strip, source, ms } => (running.control)
                    .put_late(strip, source, *ms)
                    .map_err(|error| error.to_string()),
                step => moves::change(&mut running.control, step)
                    .unwrap_or(Ok(()))
                    .map_err(|error| error.to_string()),
            };
            if let Err(why) = done {
                // The rest is heard all the same.
                tracing::error!(why, ?step, "a part of a tuning cannot be set");
            }
        }
        running.control.know_learned(tuning.learned.clone());
        self.keep.saved.off.clone_from(&tuning.off);
        self.keep.saved.state = running.control.state().clone();
        Ok(())
    }

    /// The mixer stops: it starts again with the tuning of now.
    fn end_comparison(&mut self) {
        self.ready = None;
        self.auto = None;
        self.turning = None;
        self.school = None;
        self.keep.go_back();
        self.tell_state();
        if let Some(together) = self.together.take() {
            for (peer, id) in together.askers {
                let why = "the mixer was switched off meanwhile".to_owned();
                self.done(peer, id, Err(why));
            }
        }
    }

    fn tuning(&self) -> TuningStatus {
        let saved = &self.keep.saved;
        let hear = |together: &Together| matches!(together.what, What::Hear);
        TuningStatus {
            saved_at: saved.compared.as_ref().map(|compared| compared.at),
            differs: saved.compared.as_ref().is_some_and(|compared| {
                let sounds;
                let now = match &self.keep.now {
                    Some(now) => now,
                    None => {
                        sounds = Tuning::of(&saved.state, &saved.off);
                        &sounds
                    }
                };
                let plugins = match &self.phase {
                    Phase::On(running) => running.chains.iter().any(Hand::differs),
                    _ => false,
                };
                plugins || !now.steps_to(&compared.tuning, &self.desk).is_empty()
            }),
            is_saved: self.keep.now.is_some(),
            is_coming: self.together.as_ref().is_some_and(hear),
            is_learned: saved.compared.as_ref().is_some_and(|compared| {
                let now = self.keep.now.as_ref();
                let now = now.map_or(&saved.state.learned, |now| &now.learned);
                let is_new = |learned: &Learned| {
                    let mut now = now.iter().filter(|it| it.plugin == learned.plugin);
                    now.all(|it| it.at < learned.at)
                };
                compared.tuning.learned.iter().any(is_new)
            }),
            used: self.used,
        }
    }

    /// Nobody sees the windows any more that `peer` had opened.
    fn close_windows_of(&mut self, peer: u64) {
        let theirs: Vec<_> = self
            .windows
            .extract_if(.., |(of, ..)| *of == peer)
            .collect();
        let Phase::On(running) = &self.phase else {
            return;
        };
        for (_, insert, plugin) in theirs {
            if let Ok(hand) = running.hand(&insert) {
                hand.window(plugin, Wanted::Closed, Box::new(|_| {}));
            }
        }
    }

    /// Has the strips silent in the stream that are to be so now.
    fn keep_silent(&mut self, now: Instant) {
        let changed = self.guards.settle(now);
        if let Phase::On(running) = &mut self.phase {
            for (strip, is_silent) in self.guards.each() {
                if let Err(error) = running.control.silence(strip, is_silent) {
                    tracing::error!(%error, "a strip is not kept silent");
                }
            }
        }
        if changed {
            self.tell_status(now);
        }
    }

    fn round(&mut self, now: Instant, round: u32) {
        self.keep_silent(now);
        if let Phase::On(running) = &mut self.phase {
            running.follow_network();
            if self.ready.is_some_and(|since| now >= since + READY) {
                self.ready = None;
                running.chains.iter().for_each(Hand::release);
            }
            // AUTO rests while the saved tuning is heard: it is a comparison.
            let mut values = values(running, now, self.keep.now.is_none());
            if round.is_multiple_of(SPECTRA) {
                values.spectra = spectra(running);
            }
            level_ears(running, &self.desk);
            self.go_on_learning(&values);
            self.send(&FromEngine::Values(values));
        }
        self.finish();
        self.go_on_comparing(now);
        if round.is_multiple_of(STATUS) {
            self.tell_status(now);
        }
        if let Err(error) = self.keep.tick(now) {
            tracing::error!(%error, "what was set is not saved, tried again");
        }
    }

    /// Takes what is known of the two sources that are compared, and ends that
    /// after its time.
    fn go_on_comparing(&mut self, now: Instant) {
        let Phase::On(running) = &mut self.phase else {
            self.lag = None;
            return;
        };
        let Some(lag) = self.lag.as_mut().filter(|lag| !lag.told.is_over) else {
            return;
        };
        let (of, after) = (&lag.told.of, &lag.told.after);
        let longer = running.control.longer_ms([after, of]);
        if longer.is_ok_and(|ms| ms.total_cmp(&lag.longer_ms).is_ne()) {
            // Half of what was heard came the one way and half the other.
            match compare(running, of.clone(), after.clone()) {
                Ok(again) => *lag = again,
                Err(error) => tracing::error!(error, "the comparison does not begin anew"),
            }
            return;
        }
        match running.found(lag.number) {
            Ok(found) => lag.hear(found, now),
            Err(error) => {
                tracing::error!(error, "two sources cannot be compared any more");
                self.lag = None;
                return;
            }
        }
        if lag.told.is_over
            && let Err(error) = running.control.compare(None)
        {
            tracing::error!(%error, "the comparison does not end");
        }
    }

    fn status(&mut self, now: Instant) -> Status {
        let mut status = Status {
            power: self.keep.saved.power,
            uptime_s: self.begun.elapsed().as_secs(),
            tuning: Some(self.tuning()),
            lag: self.lag.as_ref().map(|lag| Box::new(lag.told.clone())),
            silenced: self.guards.silenced(),
            ..Status::default()
        };
        let mut added_db = Vec::new();
        if let Phase::On(running) = &self.phase {
            let health = running.control.health();
            let ms = 1_000.0 / f64::from(self.site.mixer.rate);
            status.lost_frames = health.lost_frames;
            status.restarts = health.restarts;
            status.broken = health.broken;
            if running.knows_network() {
                let strips = health.waits.into_iter();
                let in_ms = |waits: Vec<i64>| waits.into_iter().map(|w| w as f64 * ms).collect();
                status.waits_ms = strips.map(in_ms).collect();
                status.held_ms = in_ms(health.held);
            }
            status.dante = Some(dante(running.device.status()));
            status.cut = running.cut.lately(now);
            added_db = running.control.auto_db();
            let learned = &self.keep.saved.state.learned;
            let chains = running.chains.iter().map(|hand| hand.status(learned));
            status.chains = chains.collect();
        }
        let school = self.school.iter();
        status.lessons = (school.flat_map(|it| it.learning.lessons())).collect();
        let state: &State = &self.keep.saved.state;
        (self.judge).judge(now, &self.desk, state, &added_db, &mut status);
        let phase = match &self.phase {
            Phase::Starting => Some("it starts: the plug-ins are loaded".to_owned()),
            Phase::Failed(why) => Some(format!("it did not start: {why}")),
            _ => None,
        };
        if let Some(phase) = phase {
            status.health = sx_proto::Health::Bad;
            status.problems.insert(0, phase);
        }
        if let Some(unread) = &self.unread {
            status.health = status.health.max(sx_proto::Health::Warn);
            status.problems.push(unread.clone());
        }
        status
    }

    fn tell_status(&mut self, now: Instant) {
        let status = self.status(now);
        if let Phase::On(running) = &mut self.phase {
            running.note_losses(now, &self.desk, &self.keep.saved.state, &status);
        }
        self.send(&FromEngine::Status(status));
    }

    fn tell_state(&mut self) {
        let state = self.keep.saved.state.clone();
        self.send(&FromEngine::State(state));
    }

    fn done(&mut self, peer: u64, id: u64, result: Result<(), String>) {
        let error = result.err();
        self.answer(peer, &FromEngine::Done { id, error });
    }

    /// To everyone. Values only to those who keep up.
    fn send(&mut self, message: &FromEngine) {
        let frame = match serve::frame(message) {
            Ok(frame) => frame,
            Err(error) => {
                tracing::error!(%error, "a message could not be made");
                return;
            }
        };
        let values = matches!(message, FromEngine::Values(_));
        self.peers
            .retain(|peer| (values && peer.is_behind()) || peer.send(&frame));
    }

    fn answer(&mut self, to: u64, message: &FromEngine) {
        match serve::frame(message) {
            Ok(frame) => self.peers.retain(|peer| peer.id != to || peer.send(&frame)),
            Err(error) => tracing::error!(%error, "an answer could not be made"),
        }
    }
}

/// How the sound comes to the inserts of a strip or a submaster.
fn input(desk: &Desk, state: &State, values: &Values, of: &Fader) -> Input {
    let (point, sound) = match of {
        Fader::Strip(id) => {
            let nth = desk.strips.iter().position(|strip| strip.id == *id);
            let sound = nth.and_then(|nth| values.strips.get(nth));
            let point = state.strips.get(id).and_then(|it| it.point_lufs);
            (point, sound.map(|strip| strip.sound))
        }
        Fader::Submaster(id) => {
            let nth = desk.submasters.iter().position(|it| it.id == *id);
            let point = state.submasters.get(id).and_then(|it| it.point_lufs);
            (
                point,
                nth.and_then(|nth| values.submasters.get(nth)).copied(),
            )
        }
    };
    Input {
        voice: sound.and_then(|sound| sound.input.voice).map(f64::from),
        point: point.filter(|_| !desk.is_led_by_hall(of)),
    }
}

/// To a tenth.
fn tenth(value: Option<f64>) -> Option<f32> {
    value.map(|value| ((value * 10.0).round() / 10.0) as f32)
}

fn told(loud: Loud) -> sx_proto::Loud {
    sx_proto::Loud {
        momentary: tenth(loud.momentary),
        short_term: tenth(loud.short_term),
        voice: tenth(loud.voice),
        words: tenth(loud.words),
    }
}

fn sound(peak: [f64; 2], before: Option<[f64; 2]>, loud: Loud, input: Loud) -> SoundValues {
    SoundValues {
        peak: peak.map(level),
        before: before.map(|peak| peak.map(level)),
        loud: told(loud),
        input: told(input),
    }
}

/// Has the headphones hear a sound before its devices and behind them equally
/// loud, if that is what they listen to.
fn level_ears(running: &mut Running, desk: &Desk) {
    let Listen::Alike { at, behind } = &running.control.state().listen else {
        return;
    };
    if let Some(nth) = sound_at(desk, at) {
        let db = running.alike.level_db(nth, *behind);
        running.control.level_ears(db);
    }
}

/// The place of a strip or a submaster among all of them, the strips first.
fn sound_at(desk: &Desk, at: &Place) -> Option<usize> {
    match at {
        Place::Strip(id) => desk.strips.iter().position(|it| it.id == *id),
        Place::Submaster(id) => {
            let nth = desk.submasters.iter().position(|it| it.id == *id);
            nth.map(|nth| desk.strips.len() + nth)
        }
        Place::Source { .. } => None,
    }
}

fn values(running: &mut Running, now: Instant, holds: bool) -> Values {
    let peaks = running.control.take_peaks();
    let loud = running.loudness.update().unwrap_or_else(|error| {
        tracing::error!(%error, "loudness is not measured");
        sx_engine::Loudnesses::default()
    });
    if holds {
        let control = &mut running.control;
        control.hold_inputs(&loud.strip_inputs, VALUES.as_secs_f64());
        running.note_auto();
    }
    let strips = loud.strip_inputs.iter().zip(&loud.strips);
    let submasters = loud.submaster_inputs.iter().zip(&loud.submasters);
    let sounds = strips.chain(submasters);
    (running.alike).look(sounds.map(|(before, behind)| [*before, *behind]));
    running.cut.look(now, &peaks.cut);
    let mut added = running.control.auto_db().into_iter();
    let mut alone = running.control.alone().into_iter();
    let chains = &running.chains;
    let turns = running.turns.iter_mut().map(|turns| {
        let (chain, turns) = turns.as_mut()?;
        Some((turns, chains.get(*chain)?))
    });
    let mut strips = loud.strips.into_iter().zip(loud.strip_inputs);
    let mut submasters = loud.submasters.into_iter().zip(loud.submaster_inputs);
    Values {
        strips: (peaks.strips.into_iter().zip(peaks.strips_before))
            .zip(peaks.sources)
            .map(|((peak, before), sources)| {
                let (loud, input) = strips.next().unwrap_or_default();
                StripValues {
                    sound: sound(peak, Some(before), loud, input),
                    sources: sources.into_iter().map(|peak| peak.map(level)).collect(),
                    auto_db: tenth(added.next()).unwrap_or_default(),
                    alone: alone.next().unwrap_or_default(),
                }
            })
            .collect(),
        submasters: (peaks.submasters.into_iter().zip(peaks.submasters_before))
            .map(|(peak, before)| {
                let (loud, input) = submasters.next().unwrap_or_default();
                sound(peak, Some(before), loud, input)
            })
            .collect(),
        stream: StreamValues {
            sound: sound(peaks.stream, None, loud.stream.now, Loud::default()),
            integrated: tenth(loud.stream.integrated),
            true_peak: tenth(loud.stream.true_peak),
            limiter_db: level(peaks.limiter).min(0.0),
        },
        inserts: (peaks.inserts.into_iter().zip(turns))
            .map(|(insert, turns)| InsertValues {
                before: insert.before.map(level),
                behind: insert.behind.map(level),
                lowers_db: match turns {
                    None => level(insert.lowest).min(0.0),
                    Some((turns, chain)) => {
                        let (place, gain) = chain.gain();
                        tenth(Some(turns.look(now, place, gain))).unwrap_or_default()
                    }
                },
            })
            .collect(),
        leads_db: if running.control.leads_db().iter().any(|db| *db != 0.0) {
            let leads = running.control.leads_db().iter();
            leads
                .map(|db| tenth(Some(*db)).unwrap_or_default())
                .collect()
        } else {
            Vec::new()
        },
        spectra: Vec::new(),
    }
}

fn spectra(running: &Running) -> Vec<SpectrumValues> {
    let spectra = running.loudness.spectra();
    let spectra = spectra.map(|(of, sides)| {
        let [before, behind] = sides.map(|bands| {
            let bands = bands.iter().map(|db| tenth(Some(*db)));
            bands.map(Option::unwrap_or_default).collect()
        });
        SpectrumValues { of, before, behind }
    });
    spectra.collect()
}

/// Begins to compare two sources.
fn compare(running: &mut Running, of: SourceId, after: SourceId) -> Result<Lag, String> {
    let sources = [&after, &of];
    let number = running.control.compare(Some(sources));
    let number = number.map_err(|error| error.to_string())?;
    let longer_ms = running.control.longer_ms(sources);
    let longer_ms = longer_ms.map_err(|error| error.to_string())?;
    // Without a thread that compares nobody has to wait for it.
    running.found(number)?;
    Ok(Lag::new(number, of, after, longer_ms, Instant::now()))
}

fn dante(status: device::Status) -> DanteStatus {
    let clock = status.clock.is_some_and(|clock| clock.ready);
    DanteStatus {
        name: status.name,
        state: match status.state {
            device::State::Waiting => DeviceState::Waiting,
            device::State::Running => DeviceState::Running,
            device::State::Retrying => DeviceState::Retrying,
        },
        starts: status.starts,
        error: status.blocks.failed.or(status.error),
        other_ports: status.other_ports,
        clock,
        receive: (status.receive.into_iter())
            .map(|channel| Receiving {
                label: channel.label,
                source: channel.source.map(|source| source.to_string()),
                receiving: channel.receiving,
                lost: channel.lost,
                late: channel.late,
            })
            .collect(),
        send: (status.transmit.into_iter())
            .map(|channel| Sending {
                label: channel.label,
                receivers: channel.receivers,
            })
            .collect(),
        lost_blocks: status.blocks.lost,
        overruns: status.blocks.overruns,
        longest_us: status.blocks.longest_us,
        behind_us: status.blocks.behind_us,
        in_hand_us: status.network.map_or(0, |network| {
            network.send * 1_000_000 / u64::from(status.rate.max(1))
        }),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use sx_dante::{Block, Process};

    use super::*;

    /// A mixer with nothing in it, on a device called `name`.
    fn mixer(name: &str, power: bool) -> (tempfile::TempDir, Mixer) {
        let folder = tempfile::tempdir().unwrap();
        let name = format!("{name}-{}", std::process::id());
        let text = format!(
            r#"
            [mixer]
            rate = 96000
            total_ms = 500.0
            [[mixer.submaster]]
            id = "speech"
            name = "Speech"
            [[mixer.strip]]
            id = "voice"
            name = "Voice"
            submaster = "speech"
            [[mixer.strip.source]]
            id = "cable"
            name = "Cable"
            channels = ["Voice"]
            [dante]
            name = "{name}"
            state = "{name}.toml"
            address = "127.0.0.1"
            [[dante.receive]]
            label = "Voice"
            [[dante.transmit]]
            label = "Stream L"
            [[dante.transmit]]
            label = "Stream R"
            "#
        );
        let file = folder.path().join("site.toml");
        std::fs::write(&file, text).unwrap();
        let options = Options {
            data: folder.path().join("data"),
            port: 0,
            application: "none".into(),
        };
        let mut mixer = Mixer::open(SiteFile::read(&file).unwrap(), &options).unwrap();
        mixer.keep.saved.power = power;
        (folder, mixer)
    }

    impl Mixer {
        /// Goes on as [`Mixer::run`] does, until `done`.
        fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
            while !done(self) {
                assert!(
                    self.begun.elapsed().as_secs() < 30,
                    "waited in vain: {what}"
                );
                if let Ok(event) = self.events.recv_timeout(VALUES) {
                    self.take(event);
                }
                self.round(Instant::now(), 0);
                self.settle();
            }
        }
    }

    #[test]
    fn the_strips_come_before_the_submasters() {
        let strip = |id: &str| sx_proto::StripView {
            id: id.into(),
            ..Default::default()
        };
        let submaster = |id: &str| sx_proto::SubmasterView {
            id: id.into(),
            ..Default::default()
        };
        let desk = Desk {
            strips: ["voice", "piano"].map(strip).into(),
            submasters: ["speech", "music"].map(submaster).into(),
            ..Desk::default()
        };
        let places = ["speech", "voice", "piano", "music"];
        let strips = places.map(|id| sound_at(&desk, &Place::Strip(id.into())));
        assert_eq!(strips, [None, Some(0), Some(1), None]);
        let submasters = places.map(|id| sound_at(&desk, &Place::Submaster(id.into())));
        assert_eq!(submasters, [Some(2), None, None, Some(3)]);
        let source = Place::Source {
            strip: "voice".into(),
            source: "cable".into(),
        };
        assert_eq!(sound_at(&desk, &source), None);
    }

    struct Broken;

    impl Process for Broken {
        fn process(&mut self, _: &mut Block<'_>) {
            panic!("broken on purpose");
        }
    }

    #[test]
    fn a_mixer_whose_sound_broke_off_is_started_again() {
        let (_folder, mut mixer) = mixer("breaks", true);
        let runs = |mixer: &Mixer| matches!(mixer.phase, Phase::On(_));
        mixer.until("it runs", runs);
        let mut section = mixer.site.dante.clone();
        section.name.push_str("-off");
        let Phase::On(running) = &mut mixer.phase else {
            panic!("it does not run");
        };
        let broken = sx_dante::start(&section, Broken).unwrap();
        std::mem::replace(&mut running.device, broken)
            .stop()
            .unwrap();
        mixer.until("it is noticed", |mixer| !runs(mixer));
        mixer.until("it runs again", runs);
        mixer.keep.saved.power = false;
        mixer.until("it is off", |mixer| matches!(mixer.phase, Phase::Off));
    }

    #[test]
    fn the_end_waits_until_the_mixer_has_stopped() {
        let (_folder, mut mixer) = mixer("ends", false);
        let stopped = Arc::new(AtomicBool::new(false));
        mixer.phase = Phase::Stopping;
        mixer.aside("sx-stop", {
            let stopped = Arc::clone(&stopped);
            move || {
                std::thread::sleep(Duration::from_millis(300));
                stopped.store(true, Ordering::SeqCst);
                Event::Stopped
            }
        });
        mixer.end().end();
        mixer.run();
        assert!(stopped.load(Ordering::SeqCst));
    }

    #[test]
    fn each_loudness_is_told_as_what_it_is() {
        let loud = told(Loud {
            momentary: Some(-17.04),
            short_term: Some(-20.96),
            voice: None,
            words: Some(-18.5),
        });
        assert_eq!(
            loud,
            sx_proto::Loud {
                momentary: Some(-17.0),
                short_term: Some(-21.0),
                voice: None,
                words: Some(-18.5),
            }
        );
    }

    #[test]
    fn a_start_or_a_stop_that_breaks_off_is_over_all_the_same() {
        let (_folder, mut mixer) = mixer("panics", false);
        mixer.phase = Phase::Starting;
        mixer.aside("sx-start", || panic!("broken on purpose"));
        mixer.until("the start failed", |mixer| {
            matches!(mixer.phase, Phase::Failed(_) | Phase::Off)
        });
        mixer.phase = Phase::Stopping;
        mixer.aside("sx-stop", || panic!("broken on purpose"));
        mixer.until("it is off", |mixer| matches!(mixer.phase, Phase::Off));
    }

    #[test]
    fn what_was_lost_and_how_far_behind_it_was_comes_from_the_device() {
        let mut status = device::Status {
            name: "mixer".into(),
            rate: 96_000,
            state: device::State::Running,
            starts: 1,
            error: None,
            other_ports: true,
            clock: None,
            receive: Vec::new(),
            transmit: Vec::new(),
            blocks: device::Blocks {
                lost: 1,
                overruns: 2,
                longest_us: 3,
                behind_us: 4,
                ..device::Blocks::default()
            },
            network: None,
        };
        let told = dante(status.clone());
        assert!(told.other_ports);
        assert_eq!((told.lost_blocks, told.overruns), (1, 2));
        assert_eq!((told.longest_us, told.behind_us), (3, 4));
        assert_eq!(told.in_hand_us, 0, "not known yet");
        status.network = Some(device::NetworkTime {
            receive: 1,
            later: Vec::new(),
            send: 3_840,
        });
        assert_eq!(dante(status).in_hand_us, 40_000);
    }
}
