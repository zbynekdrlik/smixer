//! The loop that owns everything: it takes what is asked, has it done, and
//! tells everyone how things are.

use std::io;
use std::net::SocketAddr;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sx_dante::device;
use sx_engine::{Auto, Loud, state_for};
use sx_proto::{
    Command, DanteStatus, Desk, DeviceState, FromEngine, InsertId, InsertValues, Receiving,
    Sending, SoundValues, State, Status, StreamValues, StripValues, Tuning, TuningStatus, Values,
    level,
};

use crate::hand::Hand;
use crate::health::Judge;
use crate::keep::{Compared, Keep};
use crate::moves;
use crate::phones::Phones;
use crate::running::{Places, Running, StartError};
use crate::serve::{self, Peer};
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

/// So long after somebody compared the plug-ins with the saved settings stay
/// ready: they take as much of the computer as those that are heard.
const READY: Duration = Duration::from_secs(300);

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

/// Something that all chains of plug-ins have to do their part of.
struct Together {
    /// Who asked, and the number of the question.
    peer: u64,
    id: u64,
    what: What,
    /// So many chains are not done.
    left: usize,
    problem: Option<String>,
}

enum What {
    Save(Compared),
    /// The saved tuning shall be heard.
    Hear,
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
    /// Counts what was done together, so that a late answer is known.
    rounds: u64,
    /// What AUTO did for the tuning of now, while the saved one is heard.
    auto: Option<Auto>,
    /// Since when nobody compares any more, while the plug-ins with the saved
    /// settings are still ready.
    ready: Option<Instant>,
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
        Ok(Self {
            desk: view::desk(&site.mixer),
            site,
            places: Places {
                plugins,
                application: options.application.clone(),
            },
            keep,
            unread,
            phase: Phase::Off,
            peers: Vec::new(),
            windows: Vec::new(),
            phones,
            together: None,
            rounds: 0,
            auto: None,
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
                self.round(now, round % STATUS == 0);
                round += 1;
            }
        }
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
            Event::Peers(serve::Event::Asked {
                peer,
                id,
                by,
                command,
            }) => {
                let asked = format!("{command:?}");
                match self.change(peer, id, command) {
                    Ok(true) => {
                        tracing::info!(by, asked, "done");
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
        if self.keep.now.is_some() && (command.tunes() || command == Command::SaveTuning) {
            return Err("the saved tuning is heard: go back to the one of now first".into());
        }
        let running = match &mut self.phase {
            Phase::On(running) => running,
            Phase::Starting => return Err("it starts just now; try again in a moment".into()),
            _ => return Err("it is switched off".into()),
        };
        let command = match command {
            Command::SaveTuning => {
                let saved = &self.keep.saved;
                let at = SystemTime::now().duration_since(UNIX_EPOCH);
                let compared = Compared {
                    at: at.unwrap_or_default().as_secs(),
                    tuning: Tuning::of(&saved.state, &saved.off),
                };
                return self.together(peer, id, What::Save(compared), Hand::save);
            }
            Command::Compare { saved: true } => {
                if self.keep.now.is_some() {
                    return Ok(true);
                }
                if self.keep.saved.compared.is_none() {
                    return Err("no tuning was saved yet".into());
                }
                return self.together(peer, id, What::Hear, Hand::prepare);
            }
            Command::Compare { saved: false } => {
                return self.hear_now().map(|()| true);
            }
            Command::UseSaved => {
                if self.keep.now.take().is_none() {
                    return Err("the saved tuning is not heard".into());
                }
                self.auto = None;
                running.chains.iter().for_each(Hand::adopt);
                return Ok(true);
            }
            Command::MeasureAgain => {
                running.loudness.begin_again();
                return Ok(true);
            }
            Command::Plugins { insert, on } => {
                running.hand(&insert)?.set_on(on);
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
            } => {
                let tell = self.tell.clone();
                let answer = move |result| {
                    let _ = tell.send(Event::Done { peer, id, result });
                };
                running
                    .hand(&insert)?
                    .window(plugin, open, Box::new(answer));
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
            None => return Ok(true),
        }
        if self.keep.saved.state != *control.state() {
            self.keep.saved.state = control.state().clone();
        }
        Ok(true)
    }

    /// Has all chains do their part of `what`; the answer comes when the last
    /// one has.
    fn together(
        &mut self,
        peer: u64,
        id: u64,
        what: What,
        part: impl Fn(&Hand, crate::hand::Answer),
    ) -> Result<bool, String> {
        if self.together.is_some() {
            return Err("the plug-ins are not done yet; try again in a moment".into());
        }
        let Phase::On(running) = &self.phase else {
            return Err("it is switched off".into());
        };
        self.rounds += 1;
        self.ready = None;
        let round = self.rounds;
        for hand in &running.chains {
            let tell = self.tell.clone();
            let answer = move |result| {
                let _ = tell.send(Event::Part { round, result });
            };
            part(hand, Box::new(answer));
        }
        self.together = Some(Together {
            peer,
            id,
            what,
            left: running.chains.len(),
            problem: None,
        });
        self.finish();
        Ok(false)
    }

    /// Ends what was done together, once every chain has done its part.
    fn finish(&mut self) {
        let Some(together) = self.together.take_if(|together| together.left == 0) else {
            return;
        };
        let result = match (together.problem, together.what) {
            (None, What::Save(compared)) => {
                self.keep.saved.compared = Some(compared);
                Ok(())
            }
            (None, What::Hear) => self.hear_saved(),
            (Some(problem), what) => {
                if let What::Hear = what {
                    self.ready = Some(Instant::now());
                }
                Err(problem)
            }
        };
        if let Err(why) = &result {
            tracing::warn!(why, "saving or comparing did not work");
        }
        self.tell_state();
        self.tell_status(Instant::now());
        self.done(together.peer, together.id, result);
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
        self.ready = Some(Instant::now());
        self.change_to(&now, false)?;
        // Word for word, with what is as the site file says.
        now.put(&mut self.keep.saved.state, &mut self.keep.saved.off);
        if let (Phase::On(running), Some(auto)) = (&mut self.phase, self.auto.take()) {
            running.control.put_auto(auto);
        }
        tracing::info!("the tuning of now is heard");
        Ok(())
    }

    /// Lets `tuning` be heard, with the plug-ins that have it.
    fn change_to(&mut self, tuning: &Tuning, saved: bool) -> Result<(), String> {
        let sounds = Tuning::of(&self.keep.saved.state, &self.keep.saved.off);
        let Phase::On(running) = &mut self.phase else {
            return Err("it is switched off".into());
        };
        for hand in &running.chains {
            hand.hear(saved);
        }
        for step in sounds.steps_to(tuning, &self.desk) {
            let done = match &step {
                Command::Plugins { insert, on } => running.hand(insert).map(|hand| {
                    hand.set_on(*on);
                }),
                step => moves::change(&mut running.control, step)
                    .unwrap_or(Ok(()))
                    .map_err(|error| error.to_string()),
            };
            if let Err(why) = done {
                // The rest is heard all the same.
                tracing::error!(why, ?step, "a part of a tuning cannot be set");
            }
        }
        self.keep.saved.off.clone_from(&tuning.off);
        self.keep.saved.state = running.control.state().clone();
        Ok(())
    }

    /// The mixer stops: it starts again with the tuning of now.
    fn end_comparison(&mut self) {
        self.ready = None;
        self.auto = None;
        if let Some(now) = self.keep.now.take() {
            now.put(&mut self.keep.saved.state, &mut self.keep.saved.off);
            self.tell_state();
        }
        if let Some(together) = self.together.take() {
            let why = "the mixer was switched off meanwhile".to_owned();
            self.done(together.peer, together.id, Err(why));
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
            used: 0,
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
                hand.window(plugin, false, Box::new(|_| {}));
            }
        }
    }

    fn round(&mut self, now: Instant, status: bool) {
        if let Phase::On(running) = &mut self.phase {
            running.follow_network();
            if self.ready.is_some_and(|since| now >= since + READY) {
                self.ready = None;
                running.chains.iter().for_each(Hand::release);
            }
            // AUTO rests while the saved tuning is heard: it is a comparison.
            let values = values(running, self.keep.now.is_none());
            self.send(&FromEngine::Values(values));
        }
        if status {
            self.tell_status(now);
        }
        if let Err(error) = self.keep.tick(now) {
            tracing::error!(%error, "what was set is not saved, tried again");
        }
    }

    fn status(&mut self, now: Instant) -> Status {
        let mut status = Status {
            power: self.keep.saved.power,
            uptime_s: self.begun.elapsed().as_secs(),
            tuning: Some(self.tuning()),
            ..Status::default()
        };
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
            status.chains = running.chains.iter().map(Hand::status).collect();
        }
        let state: &State = &self.keep.saved.state;
        self.judge.judge(now, &self.desk, state, &mut status);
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

/// To a tenth.
fn tenth(value: Option<f64>) -> Option<f32> {
    value.map(|value| ((value * 10.0).round() / 10.0) as f32)
}

fn told(loud: Loud) -> sx_proto::Loud {
    sx_proto::Loud {
        momentary: tenth(loud.momentary),
        short_term: tenth(loud.short_term),
        voice: tenth(loud.voice),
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

fn values(running: &mut Running, holds: bool) -> Values {
    let peaks = running.control.take_peaks();
    let loud = running.loudness.update().unwrap_or_else(|error| {
        tracing::error!(%error, "loudness is not measured");
        sx_engine::Loudnesses::default()
    });
    if holds {
        let control = &mut running.control;
        control.hold_inputs(&loud.strip_inputs, VALUES.as_secs_f64());
    }
    let mut added = running.control.auto_db().into_iter();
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
        inserts: (peaks.inserts.into_iter())
            .map(|insert| InsertValues {
                before: insert.before.map(level),
                behind: insert.behind.map(level),
                lowers_db: level(insert.lowest).min(0.0),
            })
            .collect(),
    }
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
                self.round(Instant::now(), true);
                self.settle();
            }
        }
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
