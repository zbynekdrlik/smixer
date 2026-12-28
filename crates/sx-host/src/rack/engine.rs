//! The engine's half of a chain in a rack that looks after it.

use std::ffi::OsString;
use std::io::{self, BufReader, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command as Program, Stdio};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sx_window::Window;

use super::ring::{Ring, bytes};
use super::sound::{Counts, Far, Link, Links};
use super::words::{Ask, Open, Running, Said, Tell, VARIABLE, greeting, receive, send};
use crate::chain::{HostError, Plugin};
use crate::events::{Event, Failure, Status};
use crate::keeper::{Command, Keeper, MEASURE, Opened, Start, Tells, WATCH, lock};
use crate::live::Setting;
use crate::retries::Retries;
use crate::state::SavedState;
use crate::way::Shared;

/// How long a rack may take until it says who it is. The first program that Wine
/// starts takes some seconds, and longer when Wine makes itself at home first.
const COMES: Duration = Duration::from_secs(120);
/// How long somebody who came may take to say so.
const GREETS: Duration = Duration::from_secs(5);
/// A rack tells how it goes fifty times a second. One that has not for so long
/// hangs.
const SILENT: Duration = Duration::from_secs(5);
/// One that gives no sound back for so long has nobody any more who would.
const DEAF: Duration = Duration::from_secs(10);
/// How long it has to end by itself.
const ENDS: Duration = Duration::from_secs(3);
const LOOK: Duration = Duration::from_millis(5);

/// Starts a rack by `command` and has the plug-ins at home there.
pub(crate) fn open(
    command: &[OsString],
    plugins: &[Plugin],
    setting: &Setting,
) -> Result<(Far, Keeper), HostError> {
    let text = |value: &OsString| value.to_string_lossy().into_owned();
    let mut wanted = Open {
        ring: String::new(),
        plugins: plugins.to_vec(),
        rate: setting.rate,
        quantum: setting.quantum,
        room: setting.room.to_variable(),
        variables: (setting.variables.iter())
            .map(|(name, value)| (text(name), text(value)))
            .collect(),
    };
    let start = Arc::new(Mutex::new(Start::default()));
    let (rack, link, running) = Rack::start(command, &mut wanted, &start)?;
    let shared = Arc::new(Shared::new(running.latency));
    let counts = Arc::new(Counts::default());
    let (far, links) = Far::new(link, Arc::clone(&shared), Arc::clone(&counts));
    let (theirs, starts) = (Arc::clone(&shared), Arc::clone(&start));
    let keeper = Keeper::with(
        running.names,
        shared,
        start,
        move |Tells { tell, status }| {
            let mut watch = Watch {
                command: command.to_vec(),
                wanted,
                rack: Some(rack),
                links,
                shared: theirs,
                start: starts,
                status,
                news: News {
                    tell,
                    is_back: false,
                    is_told: false,
                    last: Status::default(),
                },
                retries: Retries::default(),
                again: None,
                before: Status::default(),
                counts,
                missed: Missed::default(),
            };
            // Who asks at once is told what there is.
            while !watch.news.is_told && watch.rack.is_some() {
                std::thread::sleep(LOOK);
                watch.look();
            }
            move |orders| watch.run(&orders)
        },
    )?;
    Ok((far, keeper))
}

/// The program of a rack. Dropped, it ends.
struct Process {
    child: Child,
    /// How long it may take to do so by itself.
    patience: Duration,
}

impl Drop for Process {
    fn drop(&mut self) {
        let begun = Instant::now();
        while begun.elapsed() < self.patience {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(LOOK);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// For how long nothing was heard. Only the time in which somebody listened
/// counts: a computer that stood still did so for both sides.
struct Silence {
    looked: Instant,
    long: Duration,
}

impl Silence {
    fn new(now: Instant) -> Self {
        Self {
            looked: now,
            long: Duration::ZERO,
        }
    }

    /// Somebody listened up to now, and heard something or not.
    fn look(&mut self, now: Instant, is_heard: bool) {
        let passed = now.duration_since(self.looked);
        self.looked = now;
        self.long = if is_heard {
            Duration::ZERO
        } else {
            self.long + passed.min(2 * WATCH)
        };
    }
}

/// A rack that runs. Dropped, it ends, with the plug-ins' process.
struct Rack {
    engine: TcpStream,
    /// What it tells. Closed when it is gone.
    told: Receiver<Tell>,
    silence: Silence,
    process: Process,
}

impl Drop for Rack {
    fn drop(&mut self) {
        // By this it knows that nobody wants it any more.
        let _ = self.engine.shutdown(Shutdown::Both);
    }
}

impl Rack {
    /// Starts one, and waits until its plug-ins run or `start` says that nobody
    /// wants it any more. `wanted` gets the place of the sound.
    fn start(
        command: &[OsString],
        wanted: &mut Open,
        start: &Mutex<Start>,
    ) -> Result<(Self, Link, Running), HostError> {
        let (program, arguments) = command
            .split_first()
            .ok_or_else(|| HostError::rack("no program is named"))?;
        let file = file(wanted.quantum).map_err(HostError::rack)?;
        let ring = Ring::new(file.as_file(), wanted.quantum).map_err(HostError::rack)?;
        wanted.ring = file.path().to_string_lossy().into_owned();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(HostError::rack)?;
        listener.set_nonblocking(true).map_err(HostError::rack)?;
        let port = listener.local_addr().map_err(HostError::rack)?.port();
        let secret = secret().map_err(HostError::rack)?;

        let mut child = Program::new(program)
            .args(arguments)
            // Not among its arguments, which everyone on the computer can read.
            .env(VARIABLE, format!("{port} {secret}"))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .map_err(|error| {
                HostError::rack(format!("{}: {error}", Path::new(program).display()))
            })?;
        let bell = child.stdin.take().ok_or(HostError::Down)?;
        let mut process = Process {
            child,
            patience: Duration::ZERO,
        };
        let mut engine = come(&mut process.child, &listener, &secret, start)?;
        // One that hangs does not take what it is told either.
        engine
            .set_write_timeout(Some(SILENT))
            .map_err(HostError::rack)?;
        process.patience = ENDS;
        let mut from = BufReader::new(engine.try_clone().map_err(HostError::rack)?);
        let (tell, told) = channel();
        std::thread::Builder::new()
            .name("sx-rack-told".into())
            .spawn(move || while receive(&mut from).is_ok_and(|told| tell.send(told).is_ok()) {})
            .map_err(HostError::rack)?;
        send(&mut engine, &Ask::Open(wanted.clone())).map_err(HostError::rack)?;
        let mut rack = Self {
            engine,
            told,
            silence: Silence::new(Instant::now()),
            process,
        };
        let mut file = Some(file);
        let running = loop {
            if lock(start).ending {
                return Err(HostError::Down);
            }
            match rack.listen(WATCH) {
                Ok(Some(Tell::Opened(running))) => break running?,
                // It has the file open. So that needs no name any more, and
                // nothing is left of it, however this ends. Windows keeps a file
                // that is in use, for the next one who tidies up there.
                Ok(Some(_)) => drop(file.take()),
                // The plug-ins have as long as they need.
                Ok(None) => {}
                Err((_, reason)) => {
                    let reason = format!("it {reason} while its plug-ins started");
                    return Err(HostError::rack(reason));
                }
            }
        };
        Ok((rack, Link::new(ring, bell), running))
    }

    /// What it tells within this time, if anything, or what is wrong with it.
    fn listen(&mut self, within: Duration) -> Result<Option<Tell>, (Failure, String)> {
        let told = self.told.recv_timeout(within);
        self.silence.look(Instant::now(), told.is_ok());
        match told {
            Ok(told) => Ok(Some(told)),
            Err(RecvTimeoutError::Timeout) if self.silence.long < SILENT => Ok(None),
            Err(RecvTimeoutError::Timeout) => {
                self.hangs();
                let reason = format!("was silent for {} s", SILENT.as_secs());
                Err((Failure::Hung, reason))
            }
            Err(RecvTimeoutError::Disconnected) => {
                Err((Failure::Crashed, format!("ended{}", self.last_words())))
            }
        }
    }

    /// It will not end by itself.
    fn hangs(&mut self) {
        self.process.patience = Duration::ZERO;
    }

    /// How its program ended.
    fn last_words(&mut self) -> String {
        // The connection is closed a moment before.
        let begun = Instant::now();
        while begun.elapsed() < Duration::from_secs(1) {
            if let Ok(Some(status)) = self.process.child.try_wait() {
                return format!(" ({status})");
            }
            std::thread::sleep(LOOK);
        }
        String::new()
    }
}

/// Makes the file for the sound: in the memory, where there is such a place. It
/// is written as a whole: one that has no room would only be found out by the
/// sound, which such a file would end the program of.
fn file(quantum: usize) -> io::Result<tempfile::NamedTempFile> {
    let folder = Path::new("/dev/shm");
    let mut names = tempfile::Builder::new();
    names.prefix("smixer-");
    let mut file = if folder.is_dir() {
        names.tempfile_in(folder)?
    } else {
        names.tempfile()?
    };
    let size = usize::try_from(bytes(quantum)).map_err(io::Error::other)?;
    file.write_all(&vec![0; size])?;
    Ok(file)
}

/// By which a rack is known. Everybody on the computer may knock.
fn secret() -> io::Result<String> {
    let mut secret = [0_u8; 16];
    getrandom::fill(&mut secret).map_err(io::Error::other)?;
    Ok(secret.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Waits for the rack that was started.
fn come(
    child: &mut Child,
    listener: &TcpListener,
    secret: &str,
    start: &Mutex<Start>,
) -> Result<TcpStream, HostError> {
    let begun = Instant::now();
    loop {
        match listener.accept() {
            Ok((mut stream, _)) => {
                let said = said(&mut stream).unwrap_or_default();
                if said == greeting(secret) {
                    stream.set_read_timeout(None).map_err(HostError::rack)?;
                    stream.set_nodelay(true).map_err(HostError::rack)?;
                    return Ok(stream);
                }
                if let Some(other) = said.strip_prefix(secret) {
                    return Err(HostError::rack(format!(
                        "it is of smixer{}, and this is {}",
                        other.trim_end(),
                        env!("CARGO_PKG_VERSION")
                    )));
                }
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            Err(error) => return Err(HostError::rack(error)),
        }
        if lock(start).ending {
            return Err(HostError::Down);
        }
        if let Ok(Some(status)) = child.try_wait() {
            return Err(HostError::rack(format!("its program ended ({status})")));
        }
        if begun.elapsed() >= COMES {
            return Err(HostError::rack("its program does not come"));
        }
        std::thread::sleep(LOOK);
    }
}

/// The first line of whoever came, and not a byte more.
fn said(stream: &mut TcpStream) -> io::Result<String> {
    let end = Instant::now() + GREETS;
    stream.set_nonblocking(false)?;
    let mut line = Vec::new();
    while line.last() != Some(&b'\n') && line.len() < 100 {
        let left = end.saturating_duration_since(Instant::now());
        // None at all is refused, and that is right.
        stream.set_read_timeout(Some(left))?;
        let mut byte = [0];
        stream.read_exact(&mut byte)?;
        line.extend(byte);
    }
    String::from_utf8(line).map_err(io::Error::other)
}

/// How much sound was handed over since something came back.
fn unanswered(counts: &Counts, wanted: &Open) -> Duration {
    let quanta = counts.unanswered.load(Ordering::Relaxed);
    let frames = quanta as f64 * wanted.quantum as f64;
    Duration::from_secs_f64(frames / f64::from(wanted.rate))
}

/// The missed quanta that were reported.
#[derive(Default)]
struct Missed {
    quanta: u64,
    at: Option<Instant>,
}

/// What a rack tells, on its way to whoever asks the [`Keeper`].
struct News {
    tell: SyncSender<Event>,
    /// This rack took the place of another one, and has not said yet that its
    /// plug-ins run.
    is_back: bool,
    /// It said how it goes.
    is_told: bool,
    /// The numbers it told last.
    last: Status,
}

impl News {
    fn tell(&self, event: Event) {
        // Full when nobody asks for the events; then nobody misses this one.
        let _ = self.tell.try_send(event);
    }

    fn hear(&mut self, told: Tell) {
        match told {
            Tell::Status(status) => {
                self.is_told = true;
                self.last = status;
            }
            Tell::Event(Event::Started { process, .. }) if std::mem::take(&mut self.is_back) => {
                self.tell(Event::Back { process });
            }
            // Those are counted here, with the ones that were too late on the
            // way.
            Tell::Event(Event::Missed { .. })
            | Tell::Loading
            | Tell::Opened(_)
            | Tell::Answer(_) => {}
            Tell::Event(event) => self.tell(event),
        }
    }
}

/// The keeper's thread.
struct Watch {
    command: Vec<OsString>,
    /// With the settings saved last.
    wanted: Open,
    /// `None` while it is to be started again.
    rack: Option<Rack>,
    links: Links,
    shared: Arc<Shared>,
    start: Arc<Mutex<Start>>,
    status: Arc<Mutex<Status>>,
    news: News,
    retries: Retries,
    again: Option<Instant>,
    /// What the racks before this one had done.
    before: Status,
    counts: Arc<Counts>,
    missed: Missed,
}

impl Watch {
    fn run(mut self, orders: &Receiver<Command>) {
        loop {
            match orders.recv_timeout(WATCH) {
                Ok(Command::End) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(order) => self.obey(order),
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.look();
        }
        self.shared.unsettled.store(true, Ordering::Release);
    }

    fn obey(&mut self, order: Command) {
        let done = |said| matches!(said, Said::Done).then_some(());
        // Who asked may be gone by the time of the answer.
        match order {
            Command::Save(answer) => {
                let _ = answer.send(self.save());
            }
            Command::Open(slot, answer) => {
                let window = |said| match said {
                    Said::Window(handle, process, None) => {
                        Some(Opened::Here(Window { handle, process }))
                    }
                    Said::Window(_, _, Some(number)) => Some(Opened::OnX(number)),
                    _ => None,
                };
                let _ = answer.send(self.ask(&Ask::OpenWindow(slot), window));
            }
            Command::Close(slot, answer) => {
                let _ = answer.send(self.ask(&Ask::CloseWindow(slot), done));
            }
            Command::HasWindow(answer) => {
                let is_open = |said| match said {
                    Said::HasWindow(is_open) => Some(is_open),
                    _ => None,
                };
                let _ = answer.send(self.ask(&Ask::HasWindow, is_open));
            }
            Command::Knobs(slot, answer) => {
                let knobs = |said| match said {
                    Said::Knobs(knobs) => Some(knobs),
                    _ => None,
                };
                let _ = answer.send(self.ask(&Ask::Knobs(slot), knobs));
            }
            Command::Words(slot, id, at, answer) => {
                let words = |said| match said {
                    Said::Words(words) => Some(words),
                    _ => None,
                };
                let _ = answer.send(self.ask(&Ask::Words(slot, id, at), words));
            }
            Command::Turn(slot, id, at, answer) => {
                let _ = answer.send(self.ask(&Ask::Turn(slot, id, at), done));
            }
            Command::End => {}
        }
    }

    fn save(&mut self) -> Result<Vec<Option<SavedState>>, HostError> {
        let saved = self.ask(&Ask::Save, |said| match said {
            Said::Saved(states) => Some(states),
            _ => None,
        })?;
        for (plugin, state) in self.wanted.plugins.iter_mut().zip(&saved) {
            plugin.state.clone_from(state);
        }
        Ok(saved)
    }

    /// Asks the rack and waits for its answer, which `wanted` takes out.
    fn ask<T>(
        &mut self,
        ask: &Ask,
        wanted: impl FnOnce(Said) -> Option<T>,
    ) -> Result<T, HostError> {
        let rack = self.rack.as_mut().ok_or(HostError::Down)?;
        // When it is gone, that shows when it is listened to.
        let _ = send(&mut rack.engine, ask);
        while let Some(rack) = &mut self.rack {
            if lock(&self.start).ending {
                break;
            }
            match rack.listen(WATCH) {
                Ok(Some(Tell::Answer(answer))) => {
                    return wanted(answer?).ok_or_else(|| HostError::rack("it answers amiss"));
                }
                Ok(Some(told)) => {
                    self.news.hear(told);
                    self.report(Instant::now());
                }
                Ok(None) => {}
                Err((how, reason)) => self.fail(how, format!("its rack {reason}")),
            }
        }
        Err(HostError::Down)
    }

    fn look(&mut self) {
        let now = Instant::now();
        match self.again {
            Some(at) if now >= at => self.start_again(),
            Some(_) => {}
            None => self.check(),
        }
        self.report(now);
    }

    /// Hears everything the rack told, and whether it still does.
    fn check(&mut self) {
        while let Some(rack) = &mut self.rack {
            let unanswered = unanswered(&self.counts, &self.wanted);
            match rack.listen(Duration::ZERO) {
                Ok(Some(told)) => self.news.hear(told),
                Ok(None) if unanswered < DEAF => return,
                Ok(None) => {
                    rack.hangs();
                    let reason = format!("its rack gave no sound back for {} s", DEAF.as_secs());
                    self.fail(Failure::Hung, reason);
                }
                Err((how, reason)) => self.fail(how, format!("its rack {reason}")),
            }
        }
    }

    /// The chain does without its rack until another one is started.
    fn fail(&mut self, how: Failure, reason: String) {
        self.shared.unsettled.store(true, Ordering::Release);
        self.rack = None;
        self.before = self.all();
        self.news.last = Status::default();
        let now = Instant::now();
        let again_in = self.retries.failed(now);
        self.again = Some(now + again_in);
        self.news.tell(Event::Failed {
            how,
            plugin: None,
            reason,
            again_in,
        });
        // Until another one runs, nobody else says that there is none.
        self.report(now);
    }

    fn start_again(&mut self) {
        match Rack::start(&self.command, &mut self.wanted, &self.start) {
            Ok((rack, link, running)) => {
                self.rack = Some(rack);
                self.again = None;
                self.news.is_back = true;
                self.retries.started(Instant::now());
                let before = self.shared.latency.swap(running.latency, Ordering::Release);
                self.counts.unanswered.store(0, Ordering::Relaxed);
                // In this order: nobody goes the new way with the old delay.
                self.links.hand_over(link);
                self.shared.unsettled.store(false, Ordering::Release);
                if running.latency != before {
                    self.news.tell(Event::LatencyChanged {
                        frames: running.latency,
                    });
                }
            }
            Err(_) if lock(&self.start).ending => {}
            Err(error) => self.fail(Failure::NotStarted, error.to_string()),
        }
    }

    /// The numbers of this rack and of those before it.
    fn all(&self) -> Status {
        let (last, before) = (&self.news.last, &self.before);
        Status {
            done: before.done + last.done,
            late: before.late + last.late,
            longest: before.longest.max(last.longest),
            cpu: before.cpu + last.cpu,
            ..*last
        }
    }

    fn report(&mut self, now: Instant) {
        let missed = self.counts.missed.load(Ordering::Relaxed);
        let passed = |at: Instant| now.duration_since(at) >= MEASURE;
        if missed > self.missed.quanta && self.missed.at.is_none_or(passed) {
            self.news.tell(Event::Missed {
                quanta: missed - self.missed.quanta,
            });
            self.missed = Missed {
                quanta: missed,
                at: Some(now),
            };
        }
        // A plug-in changed it. The next rack may have the same one.
        if self.news.last.latency > 0 {
            let latency = self.news.last.latency;
            self.shared.latency.store(latency, Ordering::Release);
        }
        // What came, was missed and was heard is known here, not there.
        *lock(&self.status) = Status {
            latency: self.shared.latency.load(Ordering::Relaxed),
            quanta: self.counts.quanta.load(Ordering::Relaxed),
            missed,
            dry: self.shared.dry.load(Ordering::Relaxed),
            ..self.all()
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::Home;
    use crate::room::Room;

    const LONG: Duration = Duration::from_secs(60);

    /// A chain in a rack that is a process of these tests and does what `rack`
    /// says, for `test`. Both are called from the test `name`, which this
    /// process runs once more as the rack.
    fn with_rack(name: &str, rack: fn(TcpStream, Open), test: impl FnOnce(&Path, &[OsString])) {
        if let Ok(place) = std::env::var(VARIABLE) {
            let (port, secret) = place.split_once(' ').unwrap();
            let port: u16 = port.parse().unwrap();
            let mut engine = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            engine.write_all(greeting(secret).as_bytes()).unwrap();
            let Ask::Open(open) = receive(&mut engine).unwrap() else {
                unreachable!("it is asked for that first")
            };
            rack(engine, open);
            std::process::exit(0);
        }
        let folder = tempfile::tempdir().unwrap();
        let program = std::env::current_exe().unwrap().into_os_string();
        let test_there = format!("{}::{name}", module_path!().split_once("::").unwrap().1);
        let command = [
            program,
            test_there.into(),
            "--exact".into(),
            "--nocapture".into(),
        ];
        test(folder.path(), &command);
    }

    /// Opens it, with a plug-in's file that nobody loads.
    fn open_with(folder: &Path, command: &[OsString]) -> (Far, Keeper) {
        let plugin = Plugin {
            file: folder.join("mark"),
            state: None,
        };
        let setting = Setting {
            rate: 96_000,
            quantum: 1024,
            turn: (0, 1),
            room: Room::default(),
            variables: Vec::new(),
            home: Home::Here,
        };
        open(command, &[plugin], &setting).unwrap()
    }

    fn opened(engine: &mut TcpStream) {
        let running = Running {
            names: vec!["one".into()],
            latency: 5000,
        };
        send(engine, &Tell::Opened(Ok(running))).unwrap();
    }

    /// Says how it goes for as long as the engine is there.
    fn tells(mut engine: TcpStream, process: Option<u32>) {
        let status = Status {
            process,
            latency: 5000,
            ..Status::default()
        };
        while send(&mut engine, &Tell::Status(status)).is_ok() {
            std::thread::sleep(WATCH);
        }
    }

    fn until<T>(mut found: impl FnMut() -> Option<T>) -> T {
        let begun = Instant::now();
        loop {
            if let Some(found) = found() {
                return found;
            }
            assert!(begun.elapsed() < LONG, "it never came");
            std::thread::sleep(LOOK);
        }
    }

    #[test]
    fn whoever_opens_a_chain_does_not_wait_for_plug_ins_that_end_again_and_again() {
        fn rack(mut engine: TcpStream, _: Open) {
            opened(&mut engine);
            tells(engine, None);
        }
        let name = "whoever_opens_a_chain_does_not_wait_for_plug_ins_that_end_again_and_again";
        with_rack(name, rack, |folder, command| {
            let (_far, keeper) = open_with(folder, command);
            assert_eq!(keeper.names(), ["one"]);
            assert_eq!(keeper.status().process, None);
            assert_eq!(keeper.status().latency, 5000);
        });
    }

    #[test]
    fn a_rack_that_tells_how_it_goes_but_gives_no_sound_back_is_replaced() {
        fn rack(mut engine: TcpStream, _: Open) {
            opened(&mut engine);
            tells(engine, Some(7));
        }
        let name = "a_rack_that_tells_how_it_goes_but_gives_no_sound_back_is_replaced";
        with_rack(name, rack, |folder, command| {
            let (mut far, keeper) = open_with(folder, command);
            assert_eq!(keeper.status().process, Some(7));
            let coming = [vec![0.0; 1024], vec![0.0; 1024]];
            let mut played = coming.clone();
            // It is the sound that counts, and not how long it takes.
            let most = DEAF.as_secs() as usize * 96_000 / 1024 + 1;
            for _ in 0..crate::live::AHEAD + most {
                far.next(&coming, &mut played);
            }
            let (how, reason) = until(|| {
                keeper.events().find_map(|event| match event {
                    Event::Failed { how, reason, .. } => Some((how, reason)),
                    _ => None,
                })
            });
            assert_eq!(how, Failure::Hung);
            assert_eq!(reason, "its rack gave no sound back for 10 s");
            assert_eq!(until(|| keeper.status().process), 7);
        });
    }

    #[test]
    fn as_long_as_there_is_no_rack_no_process_is_told() {
        /// The first one goes when it is asked. The next one loads for ever.
        fn rack(mut engine: TcpStream, open: Open) {
            let mark = open.plugins[0].file.clone();
            if mark.exists() {
                std::fs::write(mark.with_extension("loads"), "").unwrap();
                while send(&mut engine, &Tell::Loading).is_ok() {
                    std::thread::sleep(WATCH);
                }
                return;
            }
            std::fs::write(mark, "").unwrap();
            opened(&mut engine);
            let mut asks = engine.try_clone().unwrap();
            std::thread::spawn(move || tells(engine, Some(7)));
            let _: Ask = receive(&mut asks).unwrap();
        }
        let name = "as_long_as_there_is_no_rack_no_process_is_told";
        with_rack(name, rack, |folder, command| {
            let (_far, keeper) = open_with(folder, command);
            assert_eq!(keeper.status().process, Some(7));
            assert_eq!(keeper.save(), Err(HostError::Down));
            assert_eq!(keeper.status().process, None);
            let loads = folder.join("mark.loads");
            until(|| loads.exists().then_some(()));
            let begun = Instant::now();
            drop(keeper);
            assert!(begun.elapsed() < ENDS, "{:?}", begun.elapsed());
        });
    }

    #[test]
    fn only_the_time_in_which_somebody_listened_is_silence() {
        let begin = Instant::now();
        let ms = Duration::from_millis;
        let mut silence = Silence::new(begin);
        silence.look(begin + ms(20), false);
        silence.look(begin + ms(50), false);
        assert_eq!(silence.long, ms(50));
        // This thread did not run.
        silence.look(begin + ms(9_000), false);
        assert_eq!(silence.long, ms(50) + 2 * WATCH);
        silence.look(begin + ms(9_020), true);
        assert_eq!(silence.long, Duration::ZERO);
        silence.look(begin + ms(9_030), false);
        assert_eq!(silence.long, ms(10));
    }
}
