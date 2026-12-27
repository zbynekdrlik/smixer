//! What `sx-rack` does: it has one chain at home for an engine that started it.

use std::io::{BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use super::ring::Ring;
use super::words::{Ask, Open, Running, Said, Tell, VARIABLE, greeting, receive, send};
use crate::chain::HostError;
use crate::here::{self, Here, Pace};
use crate::keeper::Keeper;
use crate::live::{AHEAD, Home, Setting};
use crate::room::Room;
use crate::way::{Answer, Came};

/// How often the engine is told how it goes.
const TELL: Duration = Duration::from_millis(20);
/// Between two looks whether a quantum is done.
const LOOK: Duration = Duration::from_micros(200);
/// How long a plug-in may take for an answer. Under Wine one was at its start
/// for 10 s without a word (astack#16).
const PATIENCE: Duration = Duration::from_secs(60);

/// Has the chain at home that the engine asks for, until the engine ends or
/// does not want it any more. The program's `main` does nothing else, but for
/// [`run_if_helper`](crate::run_if_helper) before it.
#[must_use]
pub fn run_rack() -> ExitCode {
    match serve() {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            eprintln!("sx-rack: {problem}");
            ExitCode::FAILURE
        }
    }
}

fn serve() -> Result<(), String> {
    let place = std::env::var(VARIABLE)
        .map_err(|_| "smixer's engine starts this program; by itself it does nothing")?;
    let (port, secret) = place.split_once(' ').ok_or("the engine said no place")?;
    let port: u16 = port.parse().map_err(|_| "the engine said no port")?;
    let whole = |error: std::io::Error| error.to_string();
    let mut engine = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).map_err(whole)?;
    engine.set_nodelay(true).map_err(whole)?;
    let mut asks = BufReader::new(engine.try_clone().map_err(whole)?);
    (engine.write_all(greeting(secret).as_bytes())).map_err(whole)?;
    let Ask::Open(open) = receive(&mut asks).map_err(whole)? else {
        return Err("the engine asked before there was a chain".into());
    };
    let (here, ring, keeper) = match home(&open) {
        Ok(home) => home,
        Err(error) => return send(&mut engine, &Tell::Opened(Err(error))).map_err(whole),
    };
    let running = Running {
        names: keeper.names().to_vec(),
        latency: here.latency(),
    };
    send(&mut engine, &Tell::Opened(Ok(running))).map_err(whole)?;

    let thread = |name: &str| std::thread::Builder::new().name(name.into());
    // It ends with the program: it waits for the engine, which may not come.
    (thread("sx-rack-sound").spawn(move || play(here, &Arc::new(ring)))).map_err(whole)?;
    let (keeper, ends) = (Arc::new(keeper), Arc::new(AtomicBool::new(false)));
    let engine = Arc::new(Mutex::new(engine));
    let teller = {
        let (keeper, engine, ends) = (keeper.clone(), engine.clone(), ends.clone());
        thread("sx-rack-tell").spawn(move || tell(&keeper, &engine, &ends))
    };
    let teller = teller.map_err(whole)?;
    // Until the engine is gone, which is no fault here.
    while let Ok(ask) = receive(&mut asks) {
        let answer = Tell::Answer(obey(&keeper, ask));
        if send(&mut *lock(&engine), &answer).is_err() {
            break;
        }
    }
    ends.store(true, Ordering::Relaxed);
    let _ = teller.join();
    // Which ends the plug-ins' process.
    drop(keeper);
    Ok(())
}

fn lock(engine: &Mutex<TcpStream>) -> MutexGuard<'_, TcpStream> {
    engine.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A place as this system writes it. Wine has everything of the computer in its
/// drive `Z:`.
fn place(said: PathBuf) -> PathBuf {
    match said.to_str() {
        Some(path) if cfg!(windows) && path.starts_with('/') => {
            format!("Z:{}", path.replace('/', "\\")).into()
        }
        _ => said,
    }
}

fn home(open: &Open) -> Result<(Here, Ring, Keeper), HostError> {
    let application = std::env::current_exe().map_err(HostError::rack)?;
    let ring = std::fs::File::options()
        .read(true)
        .write(true)
        .open(place(open.ring.clone().into()))
        .and_then(|file| Ring::new(&file, open.quantum))
        .map_err(HostError::rack)?;
    let mut plugins = open.plugins.clone();
    for plugin in &mut plugins {
        plugin.file = place(std::mem::take(&mut plugin.file));
    }
    let setting = Setting {
        rate: open.rate,
        quantum: open.quantum,
        // The engine's half gathers the quanta.
        turn: (0, 1),
        room: Room::from_variable(&open.room).map_err(HostError::rack)?,
        variables: (open.variables.iter())
            .map(|(name, value)| (name.into(), value.into()))
            .collect(),
        home: Home::Here,
    };
    let (here, keeper) = here::open(&application, &plugins, &setting, Pace::InStep, PATIENCE)?;
    Ok((here, ring, keeper))
}

/// Hands on what the engine sends, and gives back what comes of it.
fn play(mut here: Here, ring: &Arc<Ring>) {
    let quantum = ring.quantum();
    let silence = || [vec![0.0; quantum], vec![0.0; quantum]];
    let (mut coming, mut played) = (silence(), silence());
    let at = Arc::new(AtomicU64::new(0));
    let (theirs, of) = (Arc::clone(ring), Arc::clone(&at));
    here.wait_while(move || {
        // The engine looks for a quantum when it hands over the one so far after
        // it. What comes later nobody hears.
        let is_wanted = theirs.newest() < of.load(Ordering::Relaxed) + AHEAD as u64;
        if is_wanted {
            std::thread::sleep(LOOK);
        }
        is_wanted
    });
    let mut bell = std::io::stdin().lock();
    let mut rings = [0; 64];
    // Nothing comes any more when the engine is gone.
    while matches!(bell.read(&mut rings), Ok(1..)) {
        while at.load(Ordering::Relaxed) < ring.newest() {
            let number = at.fetch_add(1, Ordering::Relaxed) + 1;
            let answer = if ring.coming(number, &mut coming) {
                here.next(&coming, &mut played)
            } else {
                here.skip();
                Answer {
                    came: Came::Nothing,
                    settled: false,
                    latency: here.latency(),
                }
            };
            ring.give(number, answer, &played);
        }
    }
}

/// Tells what happens and how it goes, until it ends or the engine is gone.
fn tell(keeper: &Keeper, engine: &Mutex<TcpStream>, ends: &AtomicBool) {
    while !ends.load(Ordering::Relaxed) {
        let events = keeper.events().map(Tell::Event);
        for told in events.chain([Tell::Status(keeper.status())]) {
            if send(&mut *lock(engine), &told).is_err() {
                return;
            }
        }
        std::thread::sleep(TELL);
    }
}

fn obey(keeper: &Keeper, ask: Ask) -> Result<Said, HostError> {
    Ok(match ask {
        Ask::Open(_) => return Err(HostError::rack("it has its chain")),
        Ask::Save => Said::Saved(keeper.save()?),
        Ask::OpenWindow(slot) => {
            let window = keeper.open_window(slot)?;
            Said::Window(window.handle, window.process)
        }
        Ask::CloseWindow(slot) => {
            keeper.close_window(slot)?;
            Said::Done
        }
        Ask::HasWindow => Said::HasWindow(keeper.has_window()?),
        Ask::Knobs(slot) => Said::Knobs(keeper.knobs(slot)?),
        Ask::Words(slot, id, at) => Said::Words(keeper.words(slot, id, at)?),
        Ask::Turn(slot, id, at) => {
            keeper.turn(slot, id, at)?;
            Said::Done
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_of_linux_is_found_under_wine() {
        let linux = PathBuf::from("/dev/shm/smixer-1");
        let windows = PathBuf::from("C:\\Program Files\\Common Files\\VST3\\some.vst3");
        let is = if cfg!(windows) {
            PathBuf::from("Z:\\dev\\shm\\smixer-1")
        } else {
            linux.clone()
        };
        assert_eq!(place(linux), is);
        assert_eq!(place(windows.clone()), windows);
    }
}
