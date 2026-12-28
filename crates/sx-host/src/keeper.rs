//! The half of a live chain that looks after its process.

use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use plughost::{ChainCanceller, ChainSlot, RealtimeStatus};
use sx_window::Window;

use crate::SavedState;
use crate::chain::{Chain, HostError, Knob, whole};
use crate::events::{Event, Failure, Status};
use crate::retries::Retries;
use crate::way::Shared;

/// How often the process is looked at.
pub(crate) const WATCH: Duration = Duration::from_millis(20);
/// How long a process with sound to work on may finish none of it before it
/// counts as hung.
const HANG: Duration = Duration::from_secs(1);
/// How long a plug-in that runs may take for an answer.
pub(crate) const ANSWERS: Duration = Duration::from_secs(10);
/// How often the numbers are taken that need a while to mean something, and how
/// often missed quanta are reported at most.
pub(crate) const MEASURE: Duration = Duration::from_secs(1);
/// So many events wait for somebody to ask for them; further ones are lost.
const EVENTS: usize = 1024;

/// The half of a [`LiveChain`](crate::LiveChain) that looks after its process,
/// on a thread of its own. It starts a process that crashed or hangs again with
/// the settings saved last. After three failures in a minute it waits longer
/// before every further start.
///
/// Dropping it ends the process. The other half goes on with the dry sound.
pub struct Keeper {
    names: Vec<String>,
    pub(crate) shared: Arc<Shared>,
    commands: Sender<Command>,
    /// Behind a lock, so that the keeper can be shared between threads.
    events: Mutex<Receiver<Event>>,
    status: Arc<Mutex<Status>>,
    start: Arc<Mutex<Start>>,
    thread: Option<JoinHandle<()>>,
}

/// What the keeper is asked for.
pub(crate) enum Command {
    Save(Answer<Vec<Option<SavedState>>>),
    Open(usize, Answer<Opened>),
    Close(usize, Answer<()>),
    HasWindow(Answer<bool>),
    Knobs(usize, Answer<Vec<Knob>>),
    Words(usize, u64, f64, Answer<String>),
    Turn(usize, u64, f64, Answer<()>),
    End,
}

/// A window that was opened.
pub(crate) enum Opened {
    Here(Window),
    /// Under Wine, by its number on the display there.
    OnX(u32),
}

pub(crate) type Answer<T> = SyncSender<Result<T, HostError>>;

/// The start of a process, so that the end does not have to wait for it.
#[derive(Default)]
pub(crate) struct Start {
    pub(crate) ending: bool,
    running: Option<ChainCanceller>,
}

/// Where the keeper's thread tells what happens and how it goes.
pub(crate) struct Tells {
    pub(crate) tell: SyncSender<Event>,
    pub(crate) status: Arc<Mutex<Status>>,
}

pub(crate) fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    // What these locks guard is replaced as a whole, so it is never half done.
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Keeper {
    /// Of a chain in a process of this one's. `added` is the delay that plughost
    /// does not know of, `longest` the longest one the sound half can make up
    /// for, both in frames. `patience` is for the answers of a plug-in that
    /// starts.
    pub(crate) fn start(
        chain: Chain,
        snapshot: Vec<ChainSlot>,
        shared: Arc<Shared>,
        added: usize,
        longest: usize,
        patience: Duration,
    ) -> Result<Self, HostError> {
        let start = Arc::new(Mutex::new(Start::default()));
        let names = chain.names().to_vec();
        let (theirs, starts) = (Arc::clone(&shared), Arc::clone(&start));
        Self::with(names, shared, start, move |Tells { tell, status }| {
            let mut watch = Watch {
                added,
                measured: Measured::new(&chain),
                chain,
                snapshot,
                longest,
                patience,
                shared: theirs,
                status,
                start: starts,
                tell,
                retries: Retries::default(),
                again: None,
                announced: Retries::default(),
                quiet: Instant::now(),
                overruns: Retries::default(),
                overflows: 0,
                resume: Instant::now(),
                looked: Instant::now(),
                stuck: Duration::ZERO,
                done: 0,
                unusable: 0,
                missed: Missed::default(),
            };
            watch.tell(Event::Started {
                process: watch.chain.process_id(),
                latency: watch.shared.latency.load(Ordering::Relaxed),
            });
            watch.look();
            move |orders| watch.run(&orders)
        })
    }

    /// Has what `begin` makes run on a thread of its own until [`Command::End`],
    /// or until nobody is left to give commands.
    pub(crate) fn with<Run: FnOnce(Receiver<Command>) + Send + 'static>(
        names: Vec<String>,
        shared: Arc<Shared>,
        start: Arc<Mutex<Start>>,
        begin: impl FnOnce(Tells) -> Run,
    ) -> Result<Self, HostError> {
        let (commands, orders) = channel();
        let (tell, events) = sync_channel(EVENTS);
        let status = Arc::new(Mutex::new(Status::default()));
        let run = begin(Tells {
            tell,
            status: Arc::clone(&status),
        });
        let thread = std::thread::Builder::new()
            .name("sx-keeper".into())
            .spawn(move || run(orders))
            .map_err(HostError::thread)?;
        Ok(Self {
            names,
            shared,
            commands,
            events: Mutex::new(events),
            status,
            start,
            thread: Some(thread),
        })
    }

    /// The plug-ins' names and versions, in the chain's order.
    #[must_use]
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// Switches the plug-ins on or off. Off, the dry sound is heard from the
    /// same place in time; the plug-ins go on working, so that switching them on
    /// again is heard at once.
    ///
    /// The change is heard from the moment `at` of the stream on, 0 for at once.
    pub fn set_on(&self, on: bool, at: u64) {
        self.shared.on.set(on, at);
    }

    /// Whether the plug-ins are switched on.
    #[must_use]
    pub fn is_on(&self) -> bool {
        self.shared.on.get()
    }

    /// How much stronger the sound comes out of the plug-ins than it went in, in
    /// dB, over the last moments and as the same sound is compared. There is no
    /// number in silence, and while the dry sound is heard.
    #[must_use]
    pub fn gain(&self) -> Option<f64> {
        let gain = f64::from_bits(self.shared.gain.load(Ordering::Relaxed));
        (!gain.is_nan()).then_some(gain)
    }

    /// The chain in numbers, a few hundredths of a second old.
    #[must_use]
    pub fn status(&self) -> Status {
        *lock(&self.status)
    }

    /// What happened since the last call.
    pub fn events(&self) -> impl Iterator<Item = Event> + '_ {
        let events: Vec<_> = lock(&self.events).try_iter().collect();
        events.into_iter()
    }

    /// Saves the settings of every plug-in as they are now, in the chain's
    /// order. A process started again gets these. `None` is a plug-in that saves
    /// none.
    ///
    /// It waits for the keeper, which may be starting a process: that can take
    /// as long as the plug-ins need to load.
    ///
    /// # Errors
    ///
    /// Fails while the plug-ins do not run, and when one of them cannot save;
    /// the settings saved before then stay the last ones. One that takes longer
    /// than ten seconds has its process ended and started again.
    pub fn save(&self) -> Result<Vec<Option<SavedState>>, HostError> {
        self.ask(Command::Save)
    }

    /// Opens the window of the plug-in at `slot` on the desktop, if it is not
    /// open, and waits for that. It does not get the keyboard. Those of the
    /// other plug-ins are closed: the menus a plug-in opens do not say whose
    /// they are. A process started again has its windows closed. Nobody looks
    /// after the process while the plug-in makes its window: should it fail
    /// then, the dry sound is heard for longer.
    ///
    /// # Errors
    ///
    /// Fails while the plug-ins do not run, for a plug-in without a window, and
    /// where there is no desktop.
    pub fn open_window(&self, slot: usize) -> Result<Window, HostError> {
        match self.ask(|answer| Command::Open(slot, answer))? {
            Opened::Here(window) => Ok(window),
            // Not in the thread that looks after the rack: a display that hangs
            // would keep it.
            Opened::OnX(number) => Window::numbered(number).map_err(HostError::rack),
        }
    }

    /// Closes the window of the plug-in at `slot`, if it is open.
    ///
    /// # Errors
    ///
    /// Fails while the plug-ins do not run.
    pub fn close_window(&self, slot: usize) -> Result<(), HostError> {
        self.ask(|answer| Command::Close(slot, answer))
    }

    /// Whether a window of one of the plug-ins is open. Whoever works with it
    /// may have closed it.
    ///
    /// # Errors
    ///
    /// Fails while the plug-ins do not run: then none is.
    pub fn has_window(&self) -> Result<bool, HostError> {
        self.ask(Command::HasWindow)
    }

    /// The settings of the plug-in at `slot` as they are now.
    ///
    /// # Errors
    ///
    /// Fails while the plug-ins do not run.
    pub fn knobs(&self, slot: usize) -> Result<Vec<Knob>, HostError> {
        self.ask(|answer| Command::Knobs(slot, answer))
    }

    /// The plug-in's words for the value that lies at `at` in the range of the
    /// setting `id`, 0 to 1.
    ///
    /// # Errors
    ///
    /// Fails while the plug-ins do not run, and when it has no words for it.
    pub fn words(&self, slot: usize, id: u64, at: f64) -> Result<String, HostError> {
        self.ask(|answer| Command::Words(slot, id, at, answer))
    }

    /// Changes the setting `id` of the plug-in at `slot` to `at`, 0 to 1, as a
    /// hand in its window would. A process started again has the settings saved
    /// last ([`save`](Self::save)), without it.
    ///
    /// # Errors
    ///
    /// Fails while the plug-ins do not run, and when the plug-in has no such
    /// setting or lets nobody change it.
    pub fn turn(&self, slot: usize, id: u64, at: f64) -> Result<(), HostError> {
        self.ask(|answer| Command::Turn(slot, id, at, answer))
    }

    fn ask<T>(&self, command: impl FnOnce(Answer<T>) -> Command) -> Result<T, HostError> {
        let (answer, answered) = sync_channel(1);
        self.commands
            .send(command(answer))
            .map_err(|_| HostError::Down)?;
        answered.recv().map_err(|_| HostError::Down)?
    }
}

impl Drop for Keeper {
    fn drop(&mut self) {
        let mut start = lock(&self.start);
        start.ending = true;
        if let Some(running) = start.running.take() {
            running.cancel();
        }
        drop(start);
        // Neither can fail while the thread lives, and when it does not, it has
        // ended already.
        let _ = self.commands.send(Command::End);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The keeper's thread.
struct Watch {
    chain: Chain,
    /// The plug-ins with the settings saved last.
    snapshot: Vec<ChainSlot>,
    /// Frames that gathering a quantum adds to the delay plughost knows.
    added: usize,
    /// The longest delay the sound half can make up for.
    longest: usize,
    /// For the answers of a plug-in that starts, also from the beginning.
    patience: Duration,
    shared: Arc<Shared>,
    status: Arc<Mutex<Status>>,
    start: Arc<Mutex<Start>>,
    tell: SyncSender<Event>,
    retries: Retries,
    /// When the process is started again; `None` while it runs.
    again: Option<Instant>,
    /// How often the plug-ins announced another delay. It takes a start from
    /// the beginning to know it, and some announce one with every start.
    announced: Retries,
    /// Until then no announcement is followed.
    quiet: Instant,
    /// How often the plug-ins were so slow that they have to start from the
    /// beginning, and how many quanta were given up by then.
    overruns: Retries,
    overflows: u64,
    /// Until then they are left out: heard for a moment only, dropped and heard
    /// again, they do more harm than good.
    resume: Instant,
    /// When the process was looked at last.
    looked: Instant,
    /// How long it has had work without finishing any.
    stuck: Duration,
    /// Quanta finished when it was looked at last.
    done: u64,
    /// Quanta refused or not usable that were seen.
    unusable: u64,
    missed: Missed,
    measured: Measured,
}

/// The missed quanta that were reported.
#[derive(Default)]
struct Missed {
    quanta: u64,
    at: Option<Instant>,
}

/// The numbers when they were taken last.
struct Measured {
    at: Instant,
    processing: Duration,
    load: f64,
    /// The processor time of this process, and of all before it.
    cpu: Duration,
    before: Duration,
}

impl Measured {
    fn new(chain: &Chain) -> Self {
        Self {
            at: Instant::now(),
            processing: Duration::ZERO,
            load: 0.0,
            // What the start took.
            cpu: chain.inner.helper_monitor().cpu_time().unwrap_or_default(),
            before: Duration::ZERO,
        }
    }
}

impl Watch {
    fn run(mut self, orders: &Receiver<Command>) {
        loop {
            match orders.recv_timeout(WATCH) {
                Ok(Command::End) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(order) => self.obey(order),
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.look();
        }
    }

    fn tell(&self, event: Event) {
        // Full when nobody asks for the events; then nobody misses this one.
        let _ = self.tell.try_send(event);
    }

    fn obey(&mut self, order: Command) {
        // Nobody looks after the process meanwhile.
        self.chain.inner.set_control_timeout(ANSWERS);
        self.answer(order);
        self.chain.inner.set_control_timeout(self.patience);
    }

    fn answer(&mut self, order: Command) {
        // Who asked may be gone by the time of the answer.
        match order {
            Command::Save(answer) => {
                let _ = answer.send(self.running().and_then(Self::save));
            }
            Command::Open(slot, answer) => {
                let _ = answer.send(self.running().and_then(|watch| {
                    let chain = &mut watch.chain;
                    for other in (0..chain.names().len()).filter(|other| *other != slot) {
                        chain.close_window(other)?;
                    }
                    Ok(Opened::Here(Window {
                        handle: chain.open_window(slot)?,
                        process: chain.process_id(),
                    }))
                }));
            }
            Command::Close(slot, answer) => {
                let closed = |watch: &mut Self| watch.chain.close_window(slot);
                let _ = answer.send(self.running().and_then(closed));
            }
            Command::HasWindow(answer) => {
                let _ = answer.send(self.running().and_then(|watch| {
                    for slot in 0..watch.chain.names().len() {
                        if watch.chain.inner.editor_open(slot)? {
                            return Ok(true);
                        }
                    }
                    Ok(false)
                }));
            }
            Command::Knobs(slot, answer) => {
                let knobs = |watch: &mut Self| watch.chain.knobs(slot);
                let _ = answer.send(self.running().and_then(knobs));
            }
            Command::Words(slot, id, at, answer) => {
                let words = |watch: &mut Self| watch.chain.words(slot, id, at);
                let _ = answer.send(self.running().and_then(words));
            }
            Command::Turn(slot, id, at, answer) => {
                let turn = |watch: &mut Self| watch.chain.set(slot, id, at);
                let _ = answer.send(self.running().and_then(turn));
            }
            Command::End => {}
        }
    }

    fn running(&mut self) -> Result<&mut Self, HostError> {
        match self.again {
            Some(_) => Err(HostError::Down),
            None => Ok(self),
        }
    }

    fn save(&mut self) -> Result<Vec<Option<SavedState>>, HostError> {
        self.snapshot = self.chain.inner.snapshot()?.slots;
        let state = |slot: &ChainSlot| {
            let state = slot.state.as_ref()?;
            Some(SavedState::new(state.component().to_vec()))
        };
        Ok(self.snapshot.iter().map(state).collect())
    }

    /// Looks at the process, and does what is needed.
    fn look(&mut self) {
        let now = Instant::now();
        let passed = now.duration_since(self.looked);
        self.looked = now;
        match self.again {
            Some(at) if now >= at => self.start_again(),
            Some(_) => {}
            None => self.check(now, passed),
        }
        self.report(now);
    }

    fn check(&mut self, now: Instant, passed: Duration) {
        let Some(status) = self.chain.inner.realtime_status() else {
            return;
        };
        // plughost's `stalled` also counts the time before the sound came, or
        // came again. Only what is seen here makes a hang, and not the time in
        // which this thread did not run.
        let waiting = !status.stalled.is_zero();
        if waiting && status.completions == self.done {
            self.stuck += passed.min(2 * WATCH);
        } else {
            self.stuck = Duration::ZERO;
        }
        self.done = status.completions;
        let unusable = unusable(&status);
        let announced = status.latency_changed && now >= self.quiet;

        if self.chain.inner.helper_monitor().exit_status().is_some() {
            let (plugin, reason) = self.last_words();
            self.fail(Failure::Crashed, plugin, reason);
        } else if self.stuck >= HANG {
            // It would keep a processor busy for ever.
            self.chain.inner.canceller().cancel();
            let (plugin, _) = self.last_words();
            let reason = format!("no answer for {} s", HANG.as_secs());
            self.fail(Failure::Hung, plugin, reason);
        } else if unusable > self.unusable {
            self.unusable = unusable;
            let (plugin, reason) = self.refusal(&status);
            self.fail(Failure::Unusable, plugin, reason);
        } else if (status.resync || announced) && !waiting {
            if status.overflows > self.overflows {
                self.overflows = status.overflows;
                self.overrun(now);
            }
            if now >= self.resume {
                if announced {
                    self.quiet = self.announced.answered(now);
                }
                self.resynchronise(announced);
            }
        }
    }

    /// The plug-ins did not keep up: from when on they get the sound again.
    fn overrun(&mut self, now: Instant) {
        let again_in = self.overruns.failed(now);
        self.resume = now + again_in;
        if !again_in.is_zero() {
            self.tell(Event::Failed {
                how: Failure::TooSlow,
                plugin: None,
                reason: "it was too late again and again".into(),
                again_in,
            });
        }
    }

    /// Lets the plug-ins start from the beginning, in the same process.
    fn resynchronise(&mut self, announced: bool) {
        self.shared.unsettled.store(true, Ordering::Release);
        match self.chain.inner.resync_realtime() {
            Ok(latency) => {
                self.overruns.started(Instant::now());
                self.settle(latency, announced);
            }
            Err(error) => {
                let plugin = self.plugin(slot(&error));
                self.fail(kind(&error), plugin, whole(&error));
            }
        }
    }

    /// The plug-ins start from the beginning, `latency` frames behind what they
    /// are handed: from now on what comes from them can be heard. `announced`
    /// tells that a plug-in asked for this, which is worth a report even if the
    /// delay is the same in the end.
    fn settle(&mut self, latency: u32, announced: bool) {
        let latency = latency as usize + self.added;
        if latency > self.longest {
            let reason = HostError::TooLong { frames: latency }.to_string();
            return self.fail(Failure::Unusable, None, reason);
        }
        let before = self.shared.latency.swap(latency, Ordering::Release);
        self.shared.unsettled.store(false, Ordering::Release);
        if announced || latency != before {
            self.tell(Event::LatencyChanged { frames: latency });
        }
    }

    /// The chain does without its process until it is started again.
    fn fail(&mut self, how: Failure, plugin: Option<String>, reason: String) {
        self.shared.unsettled.store(true, Ordering::Release);
        self.chain.inner.canceller().cancel();
        let now = Instant::now();
        let again_in = self.retries.failed(now);
        self.again = Some(now + again_in);
        self.tell(Event::Failed {
            how,
            plugin,
            reason,
            again_in,
        });
    }

    fn start_again(&mut self) {
        let canceller = ChainCanceller::new();
        {
            let mut start = lock(&self.start);
            if start.ending {
                return;
            }
            start.running = Some(canceller.clone());
        }
        let chain = &mut self.chain.inner;
        let started = chain.recover_realtime_with_canceller(&self.snapshot, &canceller);
        lock(&self.start).running = None;
        match started {
            Ok(chain) => {
                // The old one ends its process on another thread.
                self.chain.inner = chain;
                self.again = None;
                self.stuck = Duration::ZERO;
                self.measured.before += std::mem::take(&mut self.measured.cpu);
                self.retries.started(Instant::now());
                self.tell(Event::Back {
                    process: self.chain.process_id(),
                });
                if let Some(status) = self.chain.inner.realtime_status() {
                    // Sound of the old process may have come in until now.
                    self.unusable = unusable(&status);
                    self.overflows = status.overflows;
                    self.settle(status.latency, false);
                }
            }
            Err(error) => {
                let plugin = self.plugin(slot(&error));
                self.fail(Failure::NotStarted, plugin, whole(&error));
            }
        }
    }

    /// How the process ended and the plug-in it was in, which it left written
    /// down for whoever asks it next.
    fn last_words(&mut self) -> (Option<String>, String) {
        match self.chain.inner.take_diagnostics() {
            Ok(_) => (None, "its process ended".into()),
            Err(error) => (self.plugin(slot(&error)), whole(&error)),
        }
    }

    fn refusal(&self, status: &RealtimeStatus) -> (Option<String>, String) {
        match status.last_failure {
            Some(failure) if status.resync => (
                self.plugin(failure.slot),
                format!("it refused the sound: {:?}", failure.kind),
            ),
            _ => (None, "a sample that is no number".into()),
        }
    }

    fn plugin(&self, slot: Option<usize>) -> Option<String> {
        self.chain.names().get(slot?).cloned()
    }

    fn report(&mut self, now: Instant) {
        let Some(status) = self.chain.inner.realtime_status() else {
            return;
        };
        let missed = status.missed + status.overflows;
        let passed = |at: Instant| now.duration_since(at) >= MEASURE;
        if missed > self.missed.quanta && self.missed.at.is_none_or(passed) {
            self.tell(Event::Missed {
                quanta: missed - self.missed.quanta,
            });
            self.missed = Missed {
                quanta: missed,
                at: Some(now),
            };
        }
        let took = now.duration_since(self.measured.at);
        if took >= MEASURE {
            let processing = status.processing_time;
            let worked = processing.saturating_sub(self.measured.processing);
            self.measured.load = worked.as_secs_f64() / took.as_secs_f64();
            self.measured.processing = processing;
            self.measured.at = now;
            if let Some(cpu) = self.chain.inner.helper_monitor().cpu_time() {
                self.measured.cpu = cpu;
            }
        }
        *lock(&self.status) = Status {
            process: self.again.is_none().then(|| self.chain.process_id()),
            resting: now < self.resume,
            latency: self.shared.latency.load(Ordering::Relaxed),
            quanta: status.callbacks,
            done: status.completions,
            missed,
            late: status.late,
            dry: self.shared.dry.load(Ordering::Relaxed),
            load: self.measured.load,
            longest: status.longest_processing,
            cpu: self.measured.before + self.measured.cpu,
        };
    }
}

/// Quanta that were refused, or came back as something that cannot be heard.
fn unusable(status: &RealtimeStatus) -> u64 {
    status.failures + status.non_finite_outputs
}

/// What an error in a running process means for its chain.
fn kind(error: &plughost::Error) -> Failure {
    match error {
        plughost::Error::Crashed { .. } => Failure::Crashed,
        plughost::Error::TimedOut { .. } => Failure::Hung,
        _ => Failure::Unusable,
    }
}

/// The plug-in an error happened in.
fn slot(error: &plughost::Error) -> Option<usize> {
    match error {
        plughost::Error::Crashed { slot, .. }
        | plughost::Error::TimedOut { slot }
        | plughost::Error::Cancelled { slot }
        | plughost::Error::Operation { slot, .. } => *slot,
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_is_called_what_it_is() {
        let crashed = plughost::Error::Crashed {
            slot: Some(0),
            status: None,
        };
        assert_eq!(kind(&crashed), Failure::Crashed);
        let hung = plughost::Error::TimedOut { slot: Some(0) };
        assert_eq!(kind(&hung), Failure::Hung);
        assert_eq!(kind(&plughost::Error::Protocol), Failure::Unusable);
    }
}
