//! The hand on one chain of plug-ins: a thread of its own, because a plug-in
//! may take seconds to start, to open its window or to say its settings.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rtrb::Producer;
use sx_engine::PluginsSite;
use sx_host::{Event, Failure, HostError, Keeper, LiveChain, Plugin, SavedState, Setting};
use sx_proto::{ChainState, ChainStatus, InsertId, WindowView};
use sx_window::answers::{self, Answers};

use crate::keep::replace;
use crate::running::Places;
use crate::seat::Seat;

/// How often the chain is looked at.
const LOOK: Duration = Duration::from_millis(100);
/// How often the settings are saved while a window is open.
const SAVE: Duration = Duration::from_secs(30);
/// Plug-ins that did not start are tried again after this long, and then twice
/// as long after every further failure, up to [`LONGEST`].
const AGAIN: Duration = Duration::from_secs(2);
const LONGEST: Duration = Duration::from_secs(60);
/// What a plug-in hears that asks Windows for the pointer while its window is
/// worked from the page.
const ANSWERS: Answers = Answers::Hand;

/// Answers whoever asked.
pub type Answer = Box<dyn FnOnce(Result<(), String>) + Send>;

enum Ask {
    Window {
        plugin: usize,
        open: bool,
        answer: Answer,
    },
}

/// What is known of a chain.
#[derive(Default)]
struct Known {
    /// `None` until the plug-ins have started for the first time.
    keeper: Option<Arc<Keeper>>,
    /// They are wanted.
    on: bool,
    status: sx_host::Status,
    /// The one that is open.
    window: Option<WindowView>,
    /// They cannot be started; it is tried again.
    failed: bool,
    problem: Option<String>,
    restarts: u64,
}

fn lock(known: &Mutex<Known>) -> MutexGuard<'_, Known> {
    known.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct Hand {
    pub id: InsertId,
    rate: u32,
    known: Arc<Mutex<Known>>,
    asks: Option<Sender<Ask>>,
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
        Ok(bytes) => Ok(SavedState::raw(bytes)),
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
    let (way, seat) = Seat::new(rate);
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
        keeper: None,
        files: Vec::new(),
        saved: Vec::new(),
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
        tried,
        thread: Some(thread),
    };
    Ok((seat, hand))
}

impl Hand {
    /// Waits until the plug-ins have started, or have failed to for the first
    /// time.
    pub fn wait(&self) {
        // Nothing is ever sent; the other end goes away.
        let _ = self.tried.recv();
    }

    pub fn set_on(&self, on: bool) {
        let mut known = lock(&self.known);
        known.on = on;
        if let Some(keeper) = &known.keeper {
            keeper.set_on(on);
        }
    }

    /// Opens or closes a plug-in's window. The answer comes from another
    /// thread.
    pub fn window(&self, plugin: usize, open: bool, answer: Answer) {
        let ask = Ask::Window {
            plugin,
            open,
            answer,
        };
        // The thread ends only after this sender.
        if let Some(asks) = &self.asks {
            let _ = asks.send(ask);
        }
    }

    pub fn status(&self) -> ChainStatus {
        let known = lock(&self.known);
        let state = if !known.on {
            ChainState::Off
        } else if known.failed || known.status.resting {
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
            missed: known.status.missed,
            window: known.window,
        }
    }
}

impl Drop for Hand {
    fn drop(&mut self) {
        self.asks = None;
        // Plug-ins that are just being tried have nothing to save, and may take
        // a minute: that thread ends by itself.
        let runs = lock(&self.known).keeper.is_some();
        if let Some(thread) = self.thread.take().filter(|_| runs)
            && thread.join().is_err()
        {
            tracing::error!(chain = ?self.id, "the thread of a chain panicked");
        }
    }
}

struct Watch {
    id: InsertId,
    site: PluginsSite,
    setting: Setting,
    places: Places,
    /// To the chain's place in the sound.
    way: Producer<LiveChain>,
    /// `None` until the plug-ins have started for the first time. After that it
    /// starts them again by itself.
    keeper: Option<Arc<Keeper>>,
    files: Vec<PathBuf>,
    saved: Vec<Option<SavedState>>,
    /// Since when a window may have changed something that is not saved.
    touched: Option<Instant>,
    known: Arc<Mutex<Known>>,
}

impl Watch {
    fn run(mut self, asked: &Receiver<Ask>, trying: Sender<()>) {
        let mut trying = Some(trying);
        let (mut next, mut again) = (Instant::now(), AGAIN);
        loop {
            if self.keeper.is_none() && Instant::now() >= next {
                if let Err(problem) = self.start() {
                    self.failed(problem);
                    next = Instant::now() + again;
                    again = (again * 2).min(LONGEST);
                }
                trying = None;
            }
            match asked.recv_timeout(LOOK) {
                Ok(Ask::Window {
                    plugin,
                    open,
                    answer,
                }) => answer(self.window(plugin, open)),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            self.look();
            if self.touched.is_some_and(|since| since.elapsed() >= SAVE) {
                self.keep();
            }
        }
        drop(trying);
        if self.touched.is_some() {
            self.save();
        }
    }

    fn start(&mut self) -> Result<(), String> {
        let plugins = plugins(&self.id, &self.site, &self.places.plugins)?;
        let (files, plugins): (Vec<_>, Vec<_>) = plugins.into_iter().unzip();
        let answers = ANSWERS.variable(plugins.iter().map(|plugin| &*plugin.file));
        let mut setting = self.setting.clone();
        setting.variables = vec![(answers::VARIABLE.into(), answers)];
        let (sound, keeper) = LiveChain::open(&self.places.application, &plugins, &setting)
            .map_err(|error| error.to_string())?;
        let keeper = Arc::new(keeper);
        self.files = files;
        self.saved = plugins.into_iter().map(|plugin| plugin.state).collect();
        self.keeper = Some(Arc::clone(&keeper));
        let mut known = lock(&self.known);
        keeper.set_on(known.on);
        known.status = keeper.status();
        known.failed = false;
        known.keeper = Some(keeper);
        drop(known);
        // Nothing came before it, so there is room.
        let _ = self.way.push(sound);
        Ok(())
    }

    fn failed(&self, problem: String) {
        let mut known = lock(&self.known);
        // Tried for hours, the same is said once.
        if known.problem.as_ref() == Some(&problem) {
            tracing::debug!(chain = ?self.id, problem, "plug-ins did not start again");
        } else {
            tracing::error!(chain = ?self.id, problem, "plug-ins did not start");
        }
        known.failed = true;
        known.problem = Some(problem);
    }

    fn window(&mut self, plugin: usize, open: bool) -> Result<(), String> {
        let keeper = self.keeper.as_ref().ok_or(HostError::Down);
        let done = keeper.and_then(|keeper| match open {
            true => keeper.open_window(plugin).map(Some),
            false => keeper.close_window(plugin).map(|()| None),
        });
        match done.map_err(|error| error.to_string())? {
            Some(window) => {
                // Whoever sits at the computer is not disturbed.
                if let Err(error) = window.to_the_back() {
                    tracing::warn!(chain = ?self.id, %error, "a plug-in's window stays in front");
                }
                lock(&self.known).window = Some(WindowView {
                    plugin,
                    handle: window.handle,
                    process: window.process,
                });
                self.touched = Some(Instant::now());
            }
            None => self.keep(),
        }
        Ok(())
    }

    /// Saves what was changed, and once more later if a window is still open or
    /// this did not work.
    fn keep(&mut self) {
        // Asked first: what is changed after the save is changed in a window
        // that was open then. One that is gone was closed by its own cross, or
        // went with its process.
        let keeper = self.keeper.as_ref();
        let open = keeper.is_some_and(|keeper| keeper.has_window().unwrap_or(false));
        if !open {
            lock(&self.known).window = None;
        }
        let saved = self.save();
        self.touched = (open || !saved).then(Instant::now);
    }

    fn look(&self) {
        let Some(keeper) = &self.keeper else {
            return;
        };
        let mut known = lock(&self.known);
        known.status = keeper.status();
        for event in keeper.events() {
            match &event {
                Event::Started { .. } | Event::LatencyChanged { .. } => {
                    tracing::info!(chain = ?self.id, "{event}");
                }
                Event::Missed { .. } => tracing::warn!(chain = ?self.id, "{event}"),
                Event::Failed { how, .. } => {
                    tracing::error!(chain = ?self.id, "{event}");
                    known.failed = *how == Failure::NotStarted;
                    known.window = None;
                    known.problem = Some(event.to_string());
                }
                Event::Back { .. } => {
                    tracing::info!(chain = ?self.id, "{event}");
                    known.failed = false;
                    known.restarts += 1;
                }
            }
        }
    }

    /// Writes the settings that are other ones than before. False: something is
    /// not saved.
    fn save(&mut self) -> bool {
        let Some(keeper) = &self.keeper else {
            return true;
        };
        let now = match keeper.save() {
            Ok(now) => now,
            Err(error) => {
                tracing::warn!(chain = ?self.id, %error, "the settings were not saved");
                return false;
            }
        };
        let mut all = true;
        for ((now, saved), file) in now.into_iter().zip(&mut self.saved).zip(&self.files) {
            let Some(state) = now.as_ref().filter(|_| now != *saved) else {
                continue;
            };
            match replace(file, state.as_bytes()) {
                Ok(()) => {
                    tracing::info!(chain = ?self.id, file = %file.display(), "changed settings saved");
                    *saved = now;
                }
                Err(error) => {
                    tracing::error!(chain = ?self.id, %error, "changed settings were not saved");
                    all = false;
                }
            }
        }
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sx_proto::Place;

    #[test]
    fn changed_settings_belong_to_one_plug_in_and_to_the_settings_they_come_from() {
        let id = |strip: &str, nth| InsertId {
            at: Place::Strip(strip.into()),
            nth,
        };
        let state = |text: &str| SavedState::raw(text.as_bytes().to_vec());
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
