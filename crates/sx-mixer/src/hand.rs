//! The hand on one chain of plug-ins: a thread of its own, because a plug-in
//! may take seconds to start, to open its window or to say its settings.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use astack_host::{Event, Failure, HostError, Keeper, LiveChain, Plugin, SavedState, Setting};
use astack_window::Window;
use astack_window::answers::{self, Answers};
use sx_engine::PluginsSite;
use sx_proto::{ChainState, ChainStatus, Change, InsertId, Learned, PluginStatus, WindowView};
use wstack_keep::{For, replace};

use crate::lesson::{self, LOOKS, Lesson};
use crate::running::{BLOCK, Places};
use crate::seat::{Heard, Seat, Way};

/// How often the chain is looked at.
const LOOK: Duration = Duration::from_millis(100);
/// How often the settings are saved while a window is open.
const SAVE: Duration = Duration::from_secs(30);
/// So long the plug-ins with the saved settings get the sound before they may be
/// heard, besides their own delay: a compressor has to find its place.
const WARM: Duration = Duration::from_secs(1);
/// Plug-ins that did not start are tried again after this long, and then twice
/// as long after every further failure, up to [`LONGEST`].
const AGAIN: Duration = Duration::from_secs(2);
const LONGEST: Duration = Duration::from_secs(60);
/// What a plug-in hears that asks Windows for the pointer while its window is
/// worked from the page.
const ANSWERS: Answers = Answers::Hand;
/// Why nobody hears the saved settings.
const DEAD: &str = "the plug-ins with the saved settings do not run";
const NO_SWITCH: &str = "the plug-in has no switch with which it learns";

/// Of a plug-in that set more than this anew, the first ones are told.
const CHANGES: usize = 24;

/// Answers whoever asked.
pub type Answer<T = ()> = Box<dyn FnOnce(Result<T, String>) + Send>;

/// What becomes of a plug-in's window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wanted {
    /// It is looked at, and nothing in it changes.
    Looks,
    /// Somebody works in it: what they change is kept.
    Works,
    Closed,
}

enum Ask {
    Window(usize, Wanted, Answer),
    /// Keep the settings of now to compare with, as those of this time.
    Save(u64, Answer),
    /// All chains have kept theirs: they count.
    Saved,
    /// Have the plug-ins with the saved settings ready to be heard.
    Prepare(Answer),
    /// They are not needed any more.
    Release,
    /// They, and their settings, take the place of those of now, and those
    /// theirs.
    Swap,
    /// Have second plug-ins with the settings of now beside them, to learn.
    Teach(Answer),
    /// This one of them learns. The answer comes when it has.
    Learn(usize, Answer<Vec<Change>>),
    /// It has heard enough.
    Enough,
    /// It learns no more, and has not learned.
    BreakOff,
}

/// What is known of a chain.
#[derive(Default)]
struct Known {
    /// In the places they have in the sound. Nobody is there until the plug-ins
    /// have started for the first time.
    keepers: [Option<Arc<Keeper>>; 2],
    /// The place of those with the settings of now.
    now: usize,
    /// They are wanted.
    on: bool,
    /// Of those that are heard.
    status: astack_host::Status,
    /// Quanta that were missed, by whomever.
    missed: u64,
    /// Quanta that were heard without the plug-ins, which were wanted.
    dry: u64,
    /// The saved settings are other ones than those of now.
    differs: bool,
    /// The one that is open.
    window: Option<WindowView>,
    /// Those in this place cannot be started; it is tried again.
    failed: [bool; 2],
    problem: Option<String>,
    restarts: u64,
    plugins: Vec<PluginStatus>,
    /// By which the settings of each in the site file are known.
    marks: Vec<String>,
}

fn lock(known: &Mutex<Known>) -> MutexGuard<'_, Known> {
    known.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct Hand {
    pub id: InsertId,
    rate: u32,
    known: Arc<Mutex<Known>>,
    asks: Option<Sender<Ask>>,
    heard: Heard,
    /// Ends when the plug-ins were tried for the first time.
    tried: Receiver<()>,
    thread: Option<JoinHandle<()>>,
}

/// Where the settings of a plug-in are kept, once they were changed in its
/// window. The name goes by the settings in the site file too: when those are
/// replaced, the new ones count.
fn kept(folder: &Path, id: &InsertId, plugin: usize, site: Option<&SavedState>) -> PathBuf {
    let site = site.map_or(&[][..], SavedState::as_bytes);
    // FNV-1a over the place as the messages write it: the same in every
    // version, which neither std's hash nor its debug output promises.
    let place = serde_json::to_string(id).unwrap_or_default();
    let text = format!("{place} {plugin} ");
    let hash = text.bytes().chain(site.iter().copied());
    let hash = hash.fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    folder.join(format!("{hash:016x}.state"))
}

/// The plug-ins of `site` as they were set last, each with the file its
/// settings are kept in. `folder` has the settings changed before.
pub fn plugins(
    id: &InsertId,
    site: &PluginsSite,
    folder: &Path,
) -> Result<Vec<(PathBuf, Plugin)>, String> {
    let read = |file: &PathBuf| match std::fs::read(file) {
        Ok(bytes) => Ok(SavedState::new(bytes)),
        Err(error) => Err(format!("{}: {error}", file.display())),
    };
    let plugins = site.plugins.iter().enumerate().map(|(place, plugin)| {
        let settings = plugin.settings.as_ref().map(read).transpose()?;
        let file = kept(folder, id, place, settings.as_ref());
        let changed = file.exists().then(|| read(&file)).transpose()?;
        let plugin = Plugin {
            file: plugin.file.clone(),
            state: changed.or(settings),
        };
        Ok((file, plugin))
    });
    plugins.collect()
}

/// Has a thread start the plug-ins of `site` ([`plugins`]) and look after them.
/// Those that do not start are tried again until they do. They are heard when
/// they are `on`.
pub fn open(
    id: InsertId,
    site: &PluginsSite,
    setting: Setting,
    on: bool,
    places: &Places,
) -> io::Result<(Seat<LiveChain>, Hand)> {
    let rate = setting.rate;
    let (way, seat) = Seat::new(rate, BLOCK);
    let heard = way.heard();
    let known = Arc::new(Mutex::new(Known {
        on,
        ..Known::default()
    }));
    let (asks, asked) = channel();
    let (trying, tried) = channel();
    let watch = Watch {
        id: id.clone(),
        site: site.clone(),
        setting,
        places: places.clone(),
        way,
        files: Vec::new(),
        compared: Vec::new(),
        compared_at: places.saved_at,
        kept: None,
        now: None,
        saved: None,
        coming: None,
        class: None,
        missed: 0,
        dry: [0; 2],
        works: false,
        rests: Instant::now(),
        touched: None,
        known: Arc::clone(&known),
    };
    let thread = std::thread::Builder::new()
        .name("sx-hand".into())
        .spawn(move || watch.run(&asked, trying))?;
    let hand = Hand {
        id,
        rate,
        known,
        asks: Some(asks),
        heard,
        tried,
        thread: Some(thread),
    };
    Ok((seat, hand))
}

impl Hand {
    /// Waits until the plug-ins have started, or have failed to for the first
    /// time, but not longer than until `end`.
    pub fn wait(&self, end: Instant) {
        // Nothing is ever sent; the other end goes away.
        let left = end.saturating_duration_since(Instant::now());
        let _ = self.tried.recv_timeout(left);
    }

    /// Switches them on or off from the moment `at` of the stream on, 0 for at
    /// once.
    pub fn set_on(&self, on: bool, at: u64) {
        let mut known = lock(&self.known);
        known.on = on;
        for keeper in known.keepers.iter().flatten() {
            keeper.set_on(on, at);
        }
    }

    /// Opens or closes a plug-in's window. The answer comes from another
    /// thread.
    pub fn window(&self, plugin: usize, wanted: Wanted, answer: Answer) {
        self.ask(Ask::Window(plugin, wanted, answer));
    }

    /// Keeps the settings of now to compare with, saved at the time `at`: once
    /// [`Self::saved`] is called. The answer comes from another thread, as the
    /// next one.
    pub fn save(&self, at: u64, answer: Answer) {
        self.ask(Ask::Save(at, answer));
    }

    /// All of the tuning is saved.
    pub fn saved(&self) {
        lock(&self.known).differs = false;
        self.ask(Ask::Saved);
    }

    /// Has the saved settings ready to be heard, if they are other ones: in
    /// plug-ins beside those of now.
    pub fn prepare(&self, answer: Answer) {
        self.ask(Ask::Prepare(answer));
    }

    /// Lets the plug-ins with the saved settings be heard, if there are such, or
    /// those of now, from the moment `at` of the stream on.
    pub fn hear(&self, saved: bool, at: u64) {
        let known = lock(&self.known);
        let other = 1 - known.now;
        let there = saved && known.keepers[other].is_some();
        self.heard.set(if there { other } else { known.now }, at);
    }

    /// Whether the saved settings are not ready, though they are other ones than
    /// those of now. After [`Self::prepare`] that means that somebody worked in a
    /// window meanwhile, or that plug-ins died while others were still loaded.
    pub fn is_unprepared(&self) -> bool {
        let known = lock(&self.known);
        let saved = known.keepers[1 - known.now].as_ref();
        known.differs
            && known.keepers[known.now].is_some()
            && saved.is_none_or(|keeper| !runs(keeper))
    }

    /// The saved settings are not needed soon. Only while they are not heard.
    pub fn release(&self) {
        self.ask(Ask::Release);
    }

    /// The saved settings, which are heard, become those of now, and those of
    /// now, kept by [`Self::save`], the saved ones.
    pub fn swap(&self) {
        self.ask(Ask::Swap);
    }

    /// Has second plug-ins beside those of now, with the same settings, that
    /// hear the same and are to learn. What they learn is what [`Self::save`]
    /// keeps next.
    pub fn teach(&self, answer: Answer) {
        self.ask(Ask::Teach(answer));
    }

    /// Has one of them learn. The answer comes when it has, with what it has set
    /// anew.
    pub fn learn(&self, plugin: usize, answer: Answer<Vec<Change>>) {
        self.ask(Ask::Learn(plugin, answer));
    }

    /// The one that learns has heard enough.
    pub fn enough(&self) {
        self.ask(Ask::Enough);
    }

    /// Whoever learns just now stops, without an answer. Those that have
    /// learned keep it.
    pub fn break_off(&self) {
        self.ask(Ask::BreakOff);
    }

    /// The place of the plug-ins that are heard, and what they do to the sound
    /// now, in dB. Nobody knows that in silence, or when they are off.
    pub fn gain(&self) -> (usize, Option<f64>) {
        let (known, place) = (lock(&self.known), self.heard.get());
        let keeper = known.keepers[place].as_ref().filter(|_| known.on);
        (place, keeper.and_then(|keeper| keeper.gain()))
    }

    /// Whether this plug-in is there and has a switch with which it learns.
    pub fn can_learn(&self, plugin: usize) -> bool {
        let known = lock(&self.known);
        known.plugins.get(plugin).is_some_and(|it| it.can_learn)
    }

    /// By what the settings of a plug-in in the site file are known.
    pub fn mark(&self, plugin: usize) -> String {
        let known = lock(&self.known);
        known.marks.get(plugin).cloned().unwrap_or_default()
    }

    /// Whether the saved settings are other ones than those of now.
    pub fn differs(&self) -> bool {
        lock(&self.known).differs
    }

    fn ask(&self, ask: Ask) {
        // The thread ends only after this sender.
        if let Some(asks) = &self.asks {
            let _ = asks.send(ask);
        }
    }

    /// How it goes with the chain. `learned` is what all plug-ins learned here.
    pub fn status(&self, learned: &[Learned]) -> ChainStatus {
        let known = lock(&self.known);
        let state = if !known.on {
            ChainState::Off
        } else if known.failed[self.heard.get()] || known.status.resting {
            ChainState::Failed
        } else if known.status.process.is_none() {
            ChainState::Starting
        } else {
            ChainState::Running
        };
        ChainStatus {
            insert: self.id.clone(),
            state,
            latency_ms: known.status.latency as f64 * 1000.0 / f64::from(self.rate),
            problem: known.problem.clone(),
            restarts: known.restarts,
            missed: known.missed,
            dry: known.dry,
            window: known.window,
            plugins: (known.plugins.iter().zip(&known.marks).enumerate())
                .map(|(nth, (plugin, mark))| {
                    let is_its = |learned: &&Learned| {
                        let of = &learned.plugin;
                        of.insert == self.id && of.plugin == nth && learned.from == *mark
                    };
                    PluginStatus {
                        learned: learned.iter().find(is_its).cloned(),
                        ..plugin.clone()
                    }
                })
                .collect(),
        }
    }
}

impl Drop for Hand {
    fn drop(&mut self) {
        self.asks = None;
        // Plug-ins that are just being tried have nothing to save, and may take
        // a minute: that thread ends by itself.
        let runs = lock(&self.known).keepers.iter().any(Option::is_some);
        if let Some(thread) = self.thread.take().filter(|_| runs)
            && thread.join().is_err()
        {
            tracing::error!(chain = ?self.id, "the thread of a chain panicked");
        }
    }
}

/// The plug-ins in a process of their own.
struct Side {
    /// Where they are in the sound.
    place: usize,
    /// It starts them again by itself.
    keeper: Arc<Keeper>,
    /// The process they began in.
    process: Option<u32>,
    settings: Vec<Option<SavedState>>,
}

/// Whether the sound goes through the plug-ins.
fn runs(keeper: &Keeper) -> bool {
    let status = keeper.status();
    status.process.is_some() && !status.resting
}

/// What a plug-in that learns is at.
enum Stage {
    /// Its switch was on already, and is off for a moment.
    Rests,
    Learns,
    /// The switch is off again, and what had to go back is on its way.
    Settles,
}

/// A plug-in that learns.
struct Pupil {
    plugin: usize,
    lesson: Lesson,
    stage: Stage,
    /// When it is looked at next.
    next: Instant,
    answer: Answer<Vec<Change>>,
}

/// Second plug-ins that are there to learn.
struct Class {
    /// The settings of those that have.
    taught: Vec<Option<SavedState>>,
    /// Nobody tried in vain: they are as these settings and those of now say.
    is_whole: bool,
    pupil: Option<Pupil>,
}

impl Class {
    /// Whether they have the settings that were `kept`: what they learned, and
    /// for the rest those they were `loaded` with. Somebody may have changed
    /// these meanwhile in the plug-ins of now.
    fn has(&self, loaded: &[Option<SavedState>], kept: &[Option<SavedState>]) -> bool {
        let mut all = self.taught.iter().zip(loaded).zip(kept);
        self.is_whole
            && self.pupil.is_none()
            && self.taught.iter().any(Option::is_some)
            && all.all(|((taught, loaded), kept)| taught.is_some() || loaded == kept)
    }
}

struct Watch {
    id: InsertId,
    site: PluginsSite,
    setting: Setting,
    places: Places,
    /// To the chain's place in the sound.
    way: Way<LiveChain>,
    /// Where the settings of now are kept.
    files: Vec<PathBuf>,
    /// The settings to compare with, of the plug-ins that have such.
    compared: Vec<Option<SavedState>>,
    /// When they were saved, by which their files are known.
    compared_at: Option<u64>,
    /// New ones, which count as soon as all chains have theirs.
    kept: Option<(u64, Vec<Option<SavedState>>)>,
    /// With the settings of now. `None` until the plug-ins have started for the
    /// first time.
    now: Option<Side>,
    /// With the saved ones, while somebody compares, or those that learn.
    saved: Option<Side>,
    /// When the saved ones may be heard, and who waits for it.
    coming: Option<(Instant, Answer)>,
    class: Option<Class>,
    /// What those missed that are gone.
    missed: u64,
    /// How often each place was heard without its plug-ins, as far as looked at.
    dry: [u64; 2],
    /// Somebody works in the window that is open.
    works: bool,
    /// What was changed in it at the computer itself before that is saved.
    rests: Instant,
    /// Since when a window may have changed something that is not saved.
    touched: Option<Instant>,
    known: Arc<Mutex<Known>>,
}

/// Where the settings to compare with are kept, beside those of now. Those of
/// one time belong together, in all chains.
fn to_compare(file: &Path, at: u64) -> PathBuf {
    file.with_extension(format!("{at}.saved"))
}

/// Removes the settings to compare with of every other time than `at`.
fn forget_others(file: &Path, at: u64) -> io::Result<()> {
    let (Some(folder), Some(name)) = (file.parent(), file.file_stem()) else {
        return Ok(());
    };
    let keep = to_compare(file, at);
    for other in std::fs::read_dir(folder)? {
        let other = other?.path();
        let of_time = other.with_extension("");
        let is_saved = other.extension().is_some_and(|it| it == "saved");
        if is_saved && of_time.file_stem() == Some(name) && other != keep {
            std::fs::remove_file(other)?;
        }
    }
    Ok(())
}

impl Watch {
    fn run(mut self, asked: &Receiver<Ask>, trying: Sender<()>) {
        let mut trying = Some(trying);
        let (mut next, mut again) = (Instant::now(), AGAIN);
        loop {
            if self.now.is_none() && Instant::now() >= next {
                if let Err(problem) = self.start() {
                    self.failed(problem);
                    next = Instant::now() + again;
                    again = (again * 2).min(LONGEST);
                }
                trying = None;
            }
            match asked.recv_timeout(LOOK) {
                Ok(ask) => self.obey(ask),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            self.look();
            self.look_at_window();
            self.way.clear();
            if let Some((_, answer)) = self.coming.take_if(|(at, _)| Instant::now() >= *at) {
                answer(self.is_ready());
            }
            self.watch_pupil();
            if self.touched.is_some_and(|since| since.elapsed() >= SAVE) {
                self.keep();
            }
        }
        drop(trying);
        if self.touched.is_some() {
            self.save(true);
        }
    }

    fn obey(&mut self, ask: Ask) {
        match ask {
            Ask::Window(plugin, wanted, answer) => answer(self.window(plugin, wanted)),
            Ask::Save(at, answer) => answer(self.save_to_compare(at)),
            Ask::Saved => self.saved(),
            Ask::Prepare(answer) => match self.prepare() {
                Ok(Some(at)) => self.coming = Some((at, answer)),
                Ok(None) => answer(Ok(())),
                Err(problem) => answer(Err(problem)),
            },
            Ask::Release => {
                self.class = None;
                if let Some(saved) = self.saved.take() {
                    self.retire(saved);
                }
            }
            Ask::Swap => self.swap(),
            Ask::Teach(answer) => match self.teach() {
                Ok(at) => self.coming = Some((at, answer)),
                Err(problem) => answer(Err(problem)),
            },
            Ask::Learn(plugin, answer) => match self.begin(plugin) {
                Ok((lesson, stage)) => self.goes_on(Pupil {
                    plugin,
                    lesson,
                    stage,
                    next: Instant::now(),
                    answer,
                }),
                Err(problem) => answer(Err(problem)),
            },
            Ask::BreakOff => self.break_off(),
            Ask::Enough => {
                let pupil = self.class.as_mut().and_then(|class| {
                    let is_open = |it: &mut Pupil| !matches!(it.stage, Stage::Settles);
                    class.pupil.take_if(is_open)
                });
                if let Some(pupil) = pupil {
                    self.end_lesson(pupil);
                }
            }
        }
    }

    fn start(&mut self) -> Result<(), String> {
        let plugins = plugins(&self.id, &self.site, &self.places.plugins)?;
        let (files, plugins): (Vec<_>, Vec<_>) = plugins.into_iter().unzip();
        let read = |file: &PathBuf| {
            let file = to_compare(file, self.compared_at?);
            match std::fs::read(&file) {
                Ok(state) => Some(SavedState::new(state)),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => {
                    // Those of now are heard all the same.
                    tracing::error!(%error, file = %file.display(), "saved settings are not read");
                    None
                }
            }
        };
        self.compared = files.iter().map(read).collect();
        let mark = |file: &PathBuf| file.file_stem().map(|it| it.to_string_lossy().into());
        lock(&self.known).marks = (files.iter())
            .map(|file| mark(file).unwrap_or_default())
            .collect();
        self.files = files;
        let settings = plugins.into_iter().map(|plugin| plugin.state).collect();
        // Nobody else is there.
        let place = lock(&self.known).now;
        let now = self.load(place, settings)?;
        let can_learn = |plugin| match now.keeper.knobs(plugin) {
            Ok(knobs) => lesson::switch(&knobs).is_some(),
            Err(error) => {
                tracing::warn!(chain = ?self.id, plugin, %error, "nobody knows whether it learns");
                false
            }
        };
        let plugins = (0..now.settings.len()).map(|plugin| PluginStatus {
            can_learn: can_learn(plugin),
            ..PluginStatus::default()
        });
        lock(&self.known).plugins = plugins.collect();
        self.now = Some(now);
        self.tell_difference();
        Ok(())
    }

    /// Starts the plug-ins with `settings` and gives them their place in the
    /// sound.
    fn load(&mut self, place: usize, settings: Vec<Option<SavedState>>) -> Result<Side, String> {
        let files = self.site.plugins.iter().map(|plugin| plugin.file.clone());
        let plugins: Vec<_> = (files.zip(settings.iter().cloned()))
            .map(|(file, state)| Plugin { file, state })
            .collect();
        let answers = ANSWERS.variable(plugins.iter().map(|plugin| &*plugin.file));
        let mut setting = self.setting.clone();
        setting.variables = vec![(answers::VARIABLE.into(), answers)];
        let (sound, keeper) = LiveChain::open(&self.places.application, &plugins, &setting)
            .map_err(|error| error.to_string())?;
        let keeper = Arc::new(keeper);
        if !self.way.put(place, sound) {
            return Err("there is no sound that they could be put into".into());
        }
        let mut known = lock(&self.known);
        keeper.set_on(known.on, 0);
        known.failed[place] = false;
        if place == known.now {
            known.status = keeper.status();
        }
        known.keepers[place] = Some(Arc::clone(&keeper));
        drop(known);
        Ok(Side {
            place,
            process: keeper.status().process,
            keeper,
            settings,
        })
    }

    fn failed(&self, problem: String) {
        let mut known = lock(&self.known);
        // Tried for hours, the same is said once.
        if known.problem.as_ref() == Some(&problem) {
            tracing::debug!(chain = ?self.id, problem, "plug-ins did not start again");
        } else {
            tracing::error!(chain = ?self.id, problem, "plug-ins did not start");
        }
        let now = known.now;
        known.failed[now] = true;
        known.problem = Some(problem);
    }

    fn window(&mut self, plugin: usize, wanted: Wanted) -> Result<(), String> {
        let error = |error: HostError| error.to_string();
        let now = self.now.as_ref().ok_or_else(|| error(HostError::Down))?;
        if wanted == Wanted::Works && self.way.heard().get() != now.place {
            return Err("the saved tuning is heard: what is changed now would not be".into());
        }
        if wanted == Wanted::Closed {
            now.keeper.close_window(plugin).map_err(error)?;
            let is_its = |window: &mut WindowView| window.plugin == plugin;
            if lock(&self.known).window.take_if(is_its).is_some() {
                self.works = false;
            }
            // One that went with its plug-in changes nothing any more.
            if self.touched.is_some() {
                self.keep();
            }
            return Ok(());
        }
        let is_its = |window: &WindowView| window.plugin == plugin;
        let is_known = lock(&self.known).window.as_ref().is_some_and(is_its);
        if !is_known || !now.keeper.has_window().unwrap_or(false) {
            let window = now.keeper.open_window(plugin).map_err(error)?;
            // Whoever sits at the computer is not disturbed.
            if let Err(error) = window.to_the_back() {
                tracing::warn!(chain = ?self.id, %error, "a plug-in's window stays in front");
            }
            self.rests = Instant::now();
            lock(&self.known).window = Some(WindowView {
                plugin,
                handle: window.handle,
                process: window.process,
            });
        }
        self.works = wanted == Wanted::Works;
        if self.works {
            self.touched = Some(Instant::now());
            self.tell_difference();
        } else if self.touched.is_some() {
            self.keep();
        }
        Ok(())
    }

    /// Whoever sits at the computer can find the window behind the others, and
    /// work in it without the page.
    fn look_at_window(&mut self) {
        let window = lock(&self.known).window;
        let Some(window) = window.filter(|_| self.touched.is_none()) else {
            return;
        };
        let window = Window {
            handle: window.handle,
            process: window.process,
        };
        // One that is gone is seen when it is asked for again.
        if let Ok(Some(ago)) = window.worked_here()
            && ago < self.rests.elapsed()
        {
            tracing::info!(chain = ?self.id, "somebody works in a window at the computer itself");
            self.touched = Some(Instant::now());
            self.tell_difference();
        }
    }

    /// Saves what was changed, and once more later if somebody still works in a
    /// window or this did not work.
    fn keep(&mut self) {
        // Asked first: what is changed after the save is changed in a window
        // that was open then. One that is gone was closed by its own cross, or
        // went with its process.
        let now = self.now.as_ref();
        if !now.is_some_and(|now| now.keeper.has_window().unwrap_or(false)) {
            lock(&self.known).window = None;
            self.works = false;
        }
        self.rests = Instant::now();
        let saved = self.save(true);
        self.touched = (self.works || !saved).then(Instant::now);
        self.tell_difference();
    }

    fn look(&mut self) {
        let heard = self.way.heard().get();
        let mut known = lock(&self.known);
        known.missed = self.missed;
        for side in [&self.now, &self.saved].into_iter().flatten() {
            let status = side.keeper.status();
            known.missed += status.missed;
            let dry = &mut self.dry[side.place];
            if side.place == heard {
                known.dry += status.dry.saturating_sub(*dry);
                known.status = status;
            }
            *dry = status.dry;
            for event in side.keeper.events() {
                match &event {
                    Event::Started { .. } | Event::LatencyChanged { .. } => {
                        tracing::info!(chain = ?self.id, place = side.place, "{event}");
                    }
                    Event::Missed { .. } | Event::NotSet { .. } => {
                        tracing::warn!(chain = ?self.id, place = side.place, "{event}");
                    }
                    Event::Failed { how, .. } => {
                        tracing::error!(chain = ?self.id, place = side.place, "{event}");
                        known.failed[side.place] = *how == Failure::NotStarted;
                        if side.place == known.now {
                            known.window = None;
                        }
                        known.problem = Some(event.to_string());
                    }
                    Event::Back { .. } => {
                        tracing::info!(chain = ?self.id, place = side.place, "{event}");
                        known.failed[side.place] = false;
                        known.restarts += 1;
                    }
                }
            }
        }
    }

    /// Writes the settings that are other ones than before, of `all` plug-ins or
    /// of those that nobody knows any of. False: something is not saved.
    fn save(&mut self, all: bool) -> bool {
        let Some(side) = &mut self.now else {
            return true;
        };
        if !all && side.settings.iter().all(Option::is_some) {
            // Saying them is much work beside the sound.
            return true;
        }
        let now = match side.keeper.save() {
            Ok(now) => now,
            Err(error) => {
                tracing::warn!(chain = ?self.id, %error, "the settings were not saved");
                return false;
            }
        };
        let mut done = true;
        for ((now, saved), file) in now.into_iter().zip(&mut side.settings).zip(&self.files) {
            let is_wanted = now != *saved && (all || saved.is_none());
            let Some(state) = now.as_ref().filter(|_| is_wanted) else {
                continue;
            };
            match replace(file, state.as_bytes(), For::Everybody) {
                Ok(()) => {
                    tracing::info!(chain = ?self.id, file = %file.display(), "changed settings saved");
                    *saved = now;
                }
                Err(error) => {
                    tracing::error!(chain = ?self.id, %error, "changed settings were not saved");
                    done = false;
                }
            }
        }
        done
    }

    /// The settings do not tell whether something was changed: real plug-ins
    /// save other bytes each time, also when nobody touched them. So they are
    /// read only when somebody worked in a window, and whoever does may change
    /// them at any moment.
    fn tell_difference(&self) {
        let differs = self.differs();
        let mut known = lock(&self.known);
        known.differs = differs;
        if let Some(now) = &self.now {
            let now = now.keeper.names().iter().zip(&now.settings);
            for (plugin, (name, settings)) in known.plugins.iter_mut().zip(now) {
                let bytes = settings.as_ref().map_or(0, |it| it.as_bytes().len());
                plugin.has_learned = lesson::has_learned(name, bytes);
            }
        }
    }

    fn differs(&self) -> bool {
        let open = self.touched.is_some() && self.compared.iter().any(Option::is_some);
        open || self.now.as_ref().is_some_and(|now| {
            let both = self.compared.iter().zip(&now.settings);
            both.into_iter()
                .any(|(saved, now)| saved.is_some() && saved != now)
        })
    }

    /// Keeps the settings of now to compare with, for [`Self::saved`], and of
    /// plug-ins that learned what they learned. Those that do not run just now
    /// have the settings they had last.
    fn save_to_compare(&mut self, at: u64) -> Result<(), String> {
        if self.touched.is_some() {
            self.keep();
        }
        // Those that began as they are made: the plug-in itself says how that is.
        self.save(false);
        let settings: Vec<_> = match &self.now {
            Some(now) => {
                let taught = self
                    .class
                    .iter()
                    .flat_map(|class| class.taught.iter().cloned());
                let taught = taught.chain(std::iter::repeat(None));
                let both = taught.zip(now.settings.iter().cloned());
                both.map(|(taught, now)| taught.or(now)).collect()
            }
            None => {
                let plugins = plugins(&self.id, &self.site, &self.places.plugins)?;
                let (files, plugins): (Vec<_>, Vec<_>) = plugins.into_iter().unzip();
                self.files = files;
                plugins.into_iter().map(|plugin| plugin.state).collect()
            }
        };
        for (state, file) in settings.iter().zip(&self.files) {
            let Some(state) = state else { continue };
            let file = to_compare(file, at);
            replace(&file, state.as_bytes(), For::Everybody)
                .map_err(|error| format!("{}: {error}", file.display()))?;
        }
        self.kept = Some((at, settings));
        Ok(())
    }

    /// What was kept is what is compared with from now on.
    fn saved(&mut self) {
        let Some((at, settings)) = self.kept.take() else {
            return;
        };
        // They have the settings that were saved before, unless it is they who
        // learned, all of it.
        let is_theirs = match (self.class.take(), &self.saved) {
            (Some(class), Some(pupils)) => class.has(&pupils.settings, &settings),
            _ => false,
        };
        self.compare_with(at, settings);
        if let Some(saved) = self.saved.take_if(|it| !is_theirs || !runs(&it.keeper)) {
            self.retire(saved);
        }
    }

    /// These settings, which are in their files, are the ones to compare with.
    fn compare_with(&mut self, at: u64, settings: Vec<Option<SavedState>>) {
        self.compared = settings;
        self.compared_at = Some(at);
        self.tell_difference();
        for file in &self.files {
            if let Err(error) = forget_others(file, at) {
                tracing::warn!(chain = ?self.id, %error, "old settings are still there");
            }
        }
    }

    /// Has plug-ins with the saved settings beside those of now, if these are
    /// other ones, and says from when on they can be heard.
    fn prepare(&mut self) -> Result<Option<Instant>, String> {
        if self.touched.is_some() {
            self.keep();
        }
        if let Some(saved) = self.saved.take_if(|saved| !runs(&saved.keeper)) {
            if self.way.heard().get() == saved.place {
                // Others can take their place only when they are not heard.
                self.saved = Some(saved);
                return Err(DEAD.into());
            }
            self.retire(saved);
        }
        let Some(now) = &self.now else {
            // The sound goes through as it is, with whatever settings.
            return Ok(None);
        };
        if self.saved.is_some() || !self.differs() {
            return Ok(None);
        }
        let saved = self.load(1 - now.place, self.saved_settings())?;
        let delay = saved.keeper.status().latency as f64 / f64::from(self.setting.rate);
        self.saved = Some(saved);
        Ok(Some(Instant::now() + Duration::from_secs_f64(delay) + WARM))
    }

    /// The settings to compare with, and those of now of plug-ins without such.
    fn saved_settings(&self) -> Vec<Option<SavedState>> {
        let now = self.now.iter().flat_map(|now| now.settings.iter().cloned());
        let now = now.chain(std::iter::repeat(None));
        let both = self.compared.iter().cloned().zip(now);
        both.map(|(saved, now)| saved.or(now)).collect()
    }

    /// Whether the plug-ins that were loaded can be heard. They had the time to
    /// die of the sound; those that were started again since would die again, or
    /// do not have it in them yet.
    fn is_ready(&mut self) -> Result<(), String> {
        let died = |saved: &mut Side| {
            !runs(&saved.keeper) || saved.keeper.status().process != saved.process
        };
        match self.saved.take_if(died) {
            Some(dead) => {
                self.retire(dead);
                Err(DEAD.into())
            }
            None => Ok(()),
        }
    }

    /// Ends plug-ins that are not heard any more, or will not be in a moment.
    fn retire(&mut self, side: Side) {
        self.missed += side.keeper.status().missed;
        self.way.take(side.place);
        lock(&self.known).keepers[side.place] = None;
    }

    /// The plug-ins with the saved settings, ready after [`Self::prepare`],
    /// become those of now, and those of now, kept by [`Self::save_to_compare`],
    /// the ones to compare with.
    fn swap(&mut self) {
        let mut settings = self.saved_settings();
        let kept = self.kept.take();
        if self.saved.is_none() && self.now.is_some() {
            // Nothing differs, or only since a moment ago: that is a change after
            // it.
            if let Some((at, before)) = kept {
                self.compare_with(at, before);
            }
            return;
        }
        // Nobody works in the plug-ins to compare with.
        self.works = false;
        self.touched = None;
        let window = lock(&self.known).window.take();
        if let (Some(window), Some(now)) = (window, &self.now)
            && let Err(error) = now.keeper.close_window(window.plugin)
        {
            tracing::warn!(chain = ?self.id, %error, "a plug-in's window stays open");
        }
        for (settings, file) in settings.iter_mut().zip(&self.files) {
            if let Some(state) = settings
                && let Err(error) = replace(file, state.as_bytes(), For::Everybody)
            {
                tracing::error!(chain = ?self.id, %error, "the settings were not saved");
                // Unknown, so that the next save writes them.
                *settings = None;
                self.touched = Some(Instant::now());
            }
        }
        // Without any plug-ins until now they are there at the next start.
        if let Some(mut saved) = self.saved.take() {
            saved.settings = settings;
            lock(&self.known).now = saved.place;
            self.way.heard().set(saved.place, 0);
            // They are ready for whoever wants them back.
            self.saved = self.now.replace(saved);
        }
        match kept {
            Some((at, before)) => self.compare_with(at, before),
            None => self.tell_difference(),
        }
    }

    /// Has second plug-ins with the settings of now, and says from when on they
    /// hear the sound.
    fn teach(&mut self) -> Result<Instant, String> {
        if self.touched.is_some() {
            self.keep();
        }
        // Those that began as they are made.
        self.save(false);
        self.class = None;
        if let Some(saved) = self.saved.take() {
            self.retire(saved);
        }
        let now = self.now.as_ref();
        let now = now.ok_or_else(|| HostError::Down.to_string())?;
        let (place, settings) = (1 - now.place, now.settings.clone());
        let taught = vec![None; settings.len()];
        let pupils = self.load(place, settings)?;
        let delay = pupils.keeper.status().latency as f64 / f64::from(self.setting.rate);
        self.saved = Some(pupils);
        self.class = Some(Class {
            taught,
            is_whole: true,
            pupil: None,
        });
        Ok(Instant::now() + Duration::from_secs_f64(delay) + WARM)
    }

    fn pupils(&self) -> Result<&Keeper, String> {
        let pupils = self.saved.as_ref().filter(|_| self.class.is_some());
        let pupils = pupils.ok_or("nobody is there to learn")?;
        Ok(&pupils.keeper)
    }

    /// Has one of the second plug-ins learn.
    fn begin(&mut self, plugin: usize) -> Result<(Lesson, Stage), String> {
        let pupils = self.pupils()?;
        let knobs = pupils.knobs(plugin).map_err(|error| error.to_string())?;
        let is_on = |switch: u64| knobs.iter().any(|it| it.id == switch && it.at >= 0.5);
        let is_on = lesson::switch(&knobs).is_some_and(is_on);
        let lesson = Lesson::of(knobs).ok_or(NO_SWITCH)?;
        let (stage, at) = if is_on {
            (Stage::Rests, 0.0)
        } else {
            (Stage::Learns, 1.0)
        };
        let turned = pupils.turn(plugin, lesson.switch(), at);
        turned.map_err(|error| error.to_string())?;
        Ok((lesson, stage))
    }

    /// It is looked at again in a moment.
    fn goes_on(&mut self, mut pupil: Pupil) {
        pupil.next = Instant::now() + Duration::from_secs(1) / LOOKS;
        if let Some(class) = &mut self.class {
            class.pupil = Some(pupil);
        }
    }

    /// Whoever learns just now has not, and nobody waits for it.
    fn break_off(&mut self) {
        if let Some(class) = &mut self.class
            && class.pupil.take().is_some()
        {
            class.is_whole = false;
        }
    }

    fn gives_up(&mut self, pupil: Pupil, problem: String) {
        if let Some(class) = &mut self.class {
            class.is_whole = false;
        }
        (pupil.answer)(Err(problem));
    }

    /// Goes on with the plug-in that learns, if it is time.
    fn watch_pupil(&mut self) {
        let is_due = |it: &mut Pupil| Instant::now() >= it.next;
        let pupil = self.class.as_mut();
        let Some(mut pupil) = pupil.and_then(|class| class.pupil.take_if(is_due)) else {
            return;
        };
        match self.go_on(&mut pupil) {
            Ok(false) => self.goes_on(pupil),
            Ok(true) if matches!(pupil.stage, Stage::Learns) => self.end_lesson(pupil),
            Ok(true) => {
                let changes = self.changes(&pupil);
                (pupil.answer)(Ok(changes));
            }
            Err(problem) => self.gives_up(pupil, problem),
        }
    }

    /// What a plug-in that has learned has set anew, in its words.
    fn changes(&self, pupil: &Pupil) -> Vec<Change> {
        let changes = self.pupils().and_then(|pupils| {
            let plugin = pupil.plugin;
            let error = |error: HostError| error.to_string();
            let knobs = pupils.knobs(plugin).map_err(error)?;
            let changes = pupil.lesson.changes(&knobs).into_iter().take(CHANGES);
            let changes = changes.map(|(knob, from)| {
                let words = |at| pupils.words(plugin, knob.id, at).map_err(error);
                Ok(Change {
                    title: knob.title.clone(),
                    from: words(from)?,
                    to: words(knob.at)?,
                })
            });
            changes.collect()
        });
        changes.unwrap_or_else(|why: String| {
            // It has learned all the same.
            tracing::warn!(chain = ?self.id, why, "nobody knows what a plug-in has set anew");
            Vec::new()
        })
    }

    /// Whether it is through with what it was at.
    fn go_on(&mut self, pupil: &mut Pupil) -> Result<bool, String> {
        let plugin = pupil.plugin;
        // One that was started again has learned nothing.
        self.is_ready()?;
        let pupils = self.pupils()?;
        match pupil.stage {
            Stage::Rests => {
                let turned = pupils.turn(plugin, pupil.lesson.switch(), 1.0);
                turned.map_err(|error| error.to_string())?;
                pupil.stage = Stage::Learns;
                Ok(false)
            }
            Stage::Learns => {
                let knobs = pupils.knobs(plugin).map_err(|error| error.to_string())?;
                Ok(pupil.lesson.look(&knobs))
            }
            Stage::Settles => {
                let settings = pupils.save().map_err(|error| error.to_string())?;
                let name = pupils.names().get(plugin).cloned().unwrap_or_default();
                let settings = settings.into_iter().nth(plugin).flatten();
                let bytes = settings.as_ref().map_or(0, |it| it.as_bytes().len());
                if lesson::has_learned(&name, bytes) == Some(false) {
                    return Err(format!("{name} heard the sound and learned nothing"));
                }
                let class = self.class.as_mut();
                if let Some(taught) = class.and_then(|it| it.taught.get_mut(plugin)) {
                    *taught = settings;
                }
                Ok(true)
            }
        }
    }

    /// Turns the switch off and back what is not the plug-in's to choose.
    fn end_lesson(&mut self, mut pupil: Pupil) {
        let turned = self.pupils().and_then(|pupils| {
            let error = |error: HostError| error.to_string();
            let knobs = pupils.knobs(pupil.plugin).map_err(error)?;
            for (id, at) in pupil.lesson.after(&knobs) {
                pupils.turn(pupil.plugin, id, at).map_err(error)?;
            }
            Ok(())
        });
        match turned {
            Ok(()) => {
                pupil.stage = Stage::Settles;
                self.goes_on(pupil);
            }
            Err(problem) => self.gives_up(pupil, problem),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sx_proto::Place;

    #[test]
    fn those_that_learned_are_compared_with_only_as_what_was_kept() {
        let state = |text: &str| Some(SavedState::new(text.as_bytes().to_vec()));
        let class = |taught: &[Option<SavedState>], is_whole| Class {
            taught: taught.to_vec(),
            is_whole,
            pupil: None,
        };
        let loaded = [state("a"), state("b")];
        let one = class(&[state("new"), None], true);
        assert!(one.has(&loaded, &[state("new"), state("b")]));
        // Somebody worked in the window of the other one while it learned.
        assert!(!one.has(&loaded, &[state("new"), state("c")]));
        let both = class(&[state("new"), state("newer")], true);
        assert!(both.has(&loaded, &[state("new"), state("newer")]));
        assert!(!class(&[None, None], true).has(&loaded, &loaded));
        // One of them tried in vain, and is as nobody knows.
        assert!(!class(&[state("new"), None], false).has(&loaded, &[state("new"), state("b")]));
    }

    #[test]
    fn changed_settings_belong_to_one_plug_in_and_to_the_settings_they_come_from() {
        let id = |strip: &str, nth| InsertId {
            at: Place::Strip(strip.into()),
            nth,
        };
        let state = |text: &str| SavedState::new(text.as_bytes().to_vec());
        let folder = Path::new("kept");
        let one = kept(folder, &id("voice", 0), 0, Some(&state("a")));
        assert_eq!(one, Path::new("kept/83248ea2e69a1ee5.state"));
        let others = [
            kept(folder, &id("voice", 0), 0, Some(&state("b"))),
            kept(folder, &id("voice", 0), 0, None),
            kept(folder, &id("voice", 0), 1, Some(&state("a"))),
            kept(folder, &id("voice", 1), 0, Some(&state("a"))),
            kept(folder, &id("choir", 0), 0, Some(&state("a"))),
        ];
        assert!(others.iter().all(|other| *other != one));
    }
}
