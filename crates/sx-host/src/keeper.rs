//! The half of a live chain that looks after its process.

use std::fmt;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use plughost::{ChainCanceller, ChainSlot, RealtimeStatus, Timeouts};

use crate::SavedState;
use crate::chain::{Chain, HostError, whole};
use crate::live::Shared;
use crate::retries::Retries;

/// How often the process is looked at.
const WATCH: Duration = Duration::from_millis(20);
/// How long a process with sound to work on may finish none of it before it
/// counts as hung.
const HANG: Duration = Duration::from_secs(1);
/// How often the numbers are taken that need a while to mean something, and how
/// often missed quanta are reported at most.
const MEASURE: Duration = Duration::from_secs(1);
/// So many events wait for somebody to ask for them; further ones are lost.
const EVENTS: usize = 1024;

/// How long a plug-in of a live chain may take to answer. Shorter than
/// plughost's own times, because a chain that waits for an answer is not looked
/// after.
pub(crate) fn timeouts() -> Timeouts {
    let mut timeouts = Timeouts::default();
    timeouts.load = Duration::from_secs(60);
    timeouts.control = Duration::from_secs(10);
    timeouts
}

/// What happened to a live chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The process runs and gets the sound.
    Started { process: u32, latency: usize },
    /// The plug-ins were not done in time with so many quanta since the last
    /// report. The dry sound was heard instead.
    Missed { quanta: u64 },
    /// The chain goes on without its plug-ins, and its process is started again
    /// after `again_in`.
    Failed {
        how: Failure,
        /// The plug-in it happened in, when that is known.
        plugin: Option<String>,
        reason: String,
        again_in: Duration,
    },
    /// The process was started again, with the settings saved last. The
    /// plug-ins are heard as soon as their own delays are full.
    Back { process: u32 },
    /// A plug-in announced another delay: the way through the chain takes
    /// `frames` from now on. The plug-ins started from the beginning for it.
    LatencyChanged { frames: usize },
}

/// Why a chain has to do without its plug-ins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The process ended by itself.
    Crashed,
    /// The process does not come back from its work.
    Hung,
    /// A plug-in refused the sound, or gave back what cannot be heard.
    Unusable,
    /// The process did not start again.
    NotStarted,
}

impl fmt::Display for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Started { process, latency } => {
                write!(f, "started, process {process}, {latency} frames of delay")
            }
            Self::Missed { quanta } => write!(f, "missed {quanta} quanta"),
            Self::Failed {
                how,
                plugin,
                reason,
                again_in,
            } => {
                f.write_str(match how {
                    Failure::Crashed => "crashed",
                    Failure::Hung => "hangs",
                    Failure::Unusable => "gives no sound that can be used",
                    Failure::NotStarted => "did not start again",
                })?;
                if let Some(plugin) = plugin {
                    write!(f, " in {plugin}")?;
                }
                write!(f, " ({reason}), starts again ")?;
                match again_in.as_secs() {
                    0 => f.write_str("at once"),
                    seconds => write!(f, "in {seconds} s"),
                }
            }
            Self::Back { process } => write!(f, "back, process {process}"),
            Self::LatencyChanged { frames } => write!(f, "{frames} frames of delay from now on"),
        }
    }
}

/// A live chain in numbers. The counts begin when it was opened and go on when
/// its process is started again.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Status {
    /// The process the plug-ins run in; `None` while there is none.
    pub process: Option<u32>,
    /// The way through the chain, in frames.
    pub latency: usize,
    /// Quanta of sound that came in.
    pub quanta: u64,
    /// Quanta the plug-ins finished.
    pub done: u64,
    /// Quanta they had not finished when they were to be heard.
    pub missed: u64,
    /// Quanta they finished, but later than that.
    pub late: u64,
    /// Quanta heard without the plug-ins, for whatever reason, although they
    /// were not switched off.
    pub dry: u64,
    /// How much of one processor's time the plug-ins took in the last second:
    /// 1 is all of it.
    pub load: f64,
    /// The longest they worked on one quantum.
    pub longest: Duration,
    /// The processor time of the whole process, windows included, and of those
    /// before it.
    pub cpu: Duration,
}

/// The half of a [`LiveChain`](crate::LiveChain) that looks after its process,
/// on a thread of its own. It starts a process that crashed or hangs again with
/// the settings saved last. After three failures in a minute it waits longer
/// before every further start.
///
/// Dropping it ends the process. The other half goes on with the dry sound.
pub struct Keeper {
    names: Vec<String>,
    shared: Arc<Shared>,
    commands: Sender<Command>,
    /// Behind a lock, so that the keeper can be shared between threads.
    events: Mutex<Receiver<Event>>,
    status: Arc<Mutex<Status>>,
    start: Arc<Mutex<Start>>,
    thread: Option<JoinHandle<()>>,
}

enum Command {
    Save(Answer<Vec<Option<SavedState>>>),
    Window(usize, bool, Answer<()>),
    End,
}

type Answer<T> = SyncSender<Result<T, HostError>>;

/// The start of a process, so that the end does not have to wait for it.
#[derive(Default)]
struct Start {
    ending: bool,
    running: Option<ChainCanceller>,
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    // What these locks guard is replaced as a whole, so it is never half done.
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Keeper {
    pub(crate) fn start(
        chain: Chain,
        snapshot: Vec<ChainSlot>,
        shared: Arc<Shared>,
        longest: usize,
    ) -> Result<Self, HostError> {
        let (commands, orders) = channel();
        let (tell, events) = sync_channel(EVENTS);
        let status = Arc::new(Mutex::new(Status::default()));
        let start = Arc::new(Mutex::new(Start::default()));
        let names = chain.names().to_vec();
        let mut watch = Watch {
            added: chain.sound.block,
            measured: Measured::new(&chain),
            chain,
            snapshot,
            longest,
            shared: Arc::clone(&shared),
            status: Arc::clone(&status),
            start: Arc::clone(&start),
            tell,
            retries: Retries::default(),
            again: None,
            announced: Retries::default(),
            quiet: Instant::now(),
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
        let thread = std::thread::Builder::new()
            .name("sx-keeper".into())
            .spawn(move || watch.run(&orders))
            .map_err(HostError::Thread)?;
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
    pub fn set_on(&self, on: bool) {
        self.shared.on.store(on, Ordering::Relaxed);
    }

    /// Whether the plug-ins are switched on.
    #[must_use]
    pub fn is_on(&self) -> bool {
        self.shared.on.load(Ordering::Relaxed)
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
    /// # Errors
    ///
    /// Fails while the plug-ins do not run, and when one of them cannot save;
    /// the settings saved before then stay the last ones.
    pub fn save(&self) -> Result<Vec<Option<SavedState>>, HostError> {
        self.ask(Command::Save)
    }

    /// Opens the window of the plug-in at `slot` on the desktop, or brings it to
    /// the front, and waits for that. A process started again has its windows
    /// closed. Nobody looks after the process while the plug-in makes its
    /// window: should it fail then, the dry sound is heard for longer.
    ///
    /// # Errors
    ///
    /// Fails while the plug-ins do not run, for a plug-in without a window, and
    /// where there is no desktop.
    pub fn open_window(&self, slot: usize) -> Result<(), HostError> {
        self.ask(|answer| Command::Window(slot, true, answer))
    }

    /// Closes the window of the plug-in at `slot`, if it is open.
    ///
    /// # Errors
    ///
    /// Fails while the plug-ins do not run.
    pub fn close_window(&self, slot: usize) -> Result<(), HostError> {
        self.ask(|answer| Command::Window(slot, false, answer))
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
        // Who asked may be gone by the time of the answer.
        match order {
            Command::Save(answer) => {
                let _ = answer.send(self.running().and_then(Self::save));
            }
            Command::Window(slot, open, answer) => {
                let _ = answer.send(self.running().and_then(|watch| {
                    let chain = &mut watch.chain.inner;
                    if open {
                        chain.open_editor(slot)?;
                    } else {
                        chain.close_editor(slot)?;
                    }
                    Ok(())
                }));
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
            Some(SavedState::raw(state.component().to_vec()))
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
            if announced {
                self.quiet = now + self.announced.failed(now);
                self.announced.started(now);
            }
            self.shared.unsettled.store(true, Ordering::Release);
            match self.chain.inner.resync_realtime() {
                Ok(latency) => self.settle(latency, announced),
                Err(error) => {
                    let plugin = self.plugin(slot(&error));
                    self.fail(Failure::Unusable, plugin, whole(&error));
                }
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
