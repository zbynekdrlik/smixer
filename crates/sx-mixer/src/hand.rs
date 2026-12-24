//! The hand on one chain of plug-ins: a thread of its own, because a plug-in
//! may take seconds to open its window or to say its settings.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use sx_engine::PluginsSite;
use sx_host::{Event, Failure, Keeper, LiveChain, Plugin, QUANTUM, SavedState};
use sx_proto::{ChainState, ChainStatus, InsertId};

use crate::keep::replace;

/// How often the chain is looked at.
const LOOK: Duration = Duration::from_millis(100);
/// How often the settings are saved while a window may be open.
const SAVE: Duration = Duration::from_secs(30);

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
#[derive(Clone, Default)]
struct Known {
    status: sx_host::Status,
    /// It cannot be started; it is tried again.
    failed: bool,
    problem: Option<String>,
    restarts: u64,
}

pub struct Hand {
    pub id: InsertId,
    rate: u32,
    keeper: Arc<Keeper>,
    known: Arc<Mutex<Known>>,
    asks: Option<Sender<Ask>>,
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

/// Starts the plug-ins of `site` ([`plugins`]).
pub fn open(
    id: InsertId,
    site: &PluginsSite,
    rate: u32,
    folder: &Path,
    application: &Path,
) -> Result<(LiveChain, Hand), String> {
    let (files, plugins): (Vec<_>, Vec<_>) = plugins(&id, site, folder)?.into_iter().unzip();
    let (sound, keeper) =
        LiveChain::open(application, &plugins, rate, QUANTUM).map_err(|e| e.to_string())?;
    let known = Arc::new(Mutex::new(Known {
        status: keeper.status(),
        ..Known::default()
    }));
    let keeper = Arc::new(keeper);
    let (asks, asked) = channel();
    let watch = Watch {
        id: id.clone(),
        keeper: Arc::clone(&keeper),
        files,
        saved: plugins.into_iter().map(|plugin| plugin.state).collect(),
        touched: None,
        known: Arc::clone(&known),
    };
    let thread = std::thread::Builder::new()
        .name("sx-hand".into())
        .spawn(move || watch.run(&asked))
        .map_err(|error| error.to_string())?;
    let hand = Hand {
        id,
        rate,
        keeper,
        known,
        asks: Some(asks),
        thread: Some(thread),
    };
    Ok((sound, hand))
}

impl Hand {
    pub fn set_on(&self, on: bool) {
        self.keeper.set_on(on);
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
        let known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        let state = if !self.keeper.is_on() {
            ChainState::Off
        } else if known.failed {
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
        }
    }
}

impl Drop for Hand {
    fn drop(&mut self) {
        self.asks = None;
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!(chain = ?self.id, "the thread of a chain panicked");
        }
    }
}

struct Watch {
    id: InsertId,
    keeper: Arc<Keeper>,
    files: Vec<PathBuf>,
    saved: Vec<Option<SavedState>>,
    /// Since when a window may have changed something that is not saved.
    touched: Option<Instant>,
    known: Arc<Mutex<Known>>,
}

impl Watch {
    fn run(mut self, asked: &Receiver<Ask>) {
        loop {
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
                // The window may still be open, or was closed by its own cross.
                self.touched = Some(Instant::now());
                self.save();
            }
        }
        if self.touched.is_some() {
            self.save();
        }
    }

    fn window(&mut self, plugin: usize, open: bool) -> Result<(), String> {
        let done = if open {
            self.keeper.open_window(plugin)
        } else {
            self.keeper.close_window(plugin)
        };
        done.map_err(|error| error.to_string())?;
        if open {
            self.touched = Some(Instant::now());
        } else {
            self.save();
        }
        Ok(())
    }

    fn look(&self) {
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        known.status = self.keeper.status();
        for event in self.keeper.events() {
            match &event {
                Event::Started { .. } | Event::LatencyChanged { .. } => {
                    tracing::info!(chain = ?self.id, "{event}");
                }
                Event::Missed { .. } => tracing::warn!(chain = ?self.id, "{event}"),
                Event::Failed { how, .. } => {
                    tracing::error!(chain = ?self.id, "{event}");
                    known.failed = *how == Failure::NotStarted;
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

    /// Writes the settings that are other ones than before.
    fn save(&mut self) {
        let now = match self.keeper.save() {
            Ok(now) => now,
            Err(error) => {
                tracing::warn!(chain = ?self.id, %error, "the settings were not saved");
                return;
            }
        };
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
                }
            }
        }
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
