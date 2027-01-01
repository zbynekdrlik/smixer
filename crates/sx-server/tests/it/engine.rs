//! The engine as the server sees it. The test says what it answers.

use std::collections::BTreeMap;
use std::io::{BufReader, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use iem_engine_proto::{MediaHeader, read_frame, write_frame, write_media};
use sx_proto::{
    ChainStatus, Command, DanteStatus, Desk, DeviceState, Fader, FromEngine, Health, PROTO,
    Sending, Silenced, SourceId, SourceView, State, Status, StripState, StripView, SubmasterState,
    SubmasterView, ToEngine, Values,
};

pub const TOTAL_MS: f64 = 500.0;

/// One strip with two sources.
fn desk() -> Desk {
    let source = |id: &str| SourceView {
        id: id.into(),
        name: id.into(),
        ..SourceView::default()
    };
    Desk {
        rate: 96_000,
        total_ms: TOTAL_MS,
        strips: vec![StripView {
            id: "voice".into(),
            name: "Voice".into(),
            submaster: "speech".into(),
            sources: vec![source("cable"), source("radio")],
            ..StripView::default()
        }],
        submasters: vec![SubmasterView {
            id: "speech".into(),
            name: "Speech".into(),
            ..SubmasterView::default()
        }],
    }
}

/// Everything open.
fn state(desk: &Desk) -> State {
    let strip = |strip: &StripView| StripState {
        auto: false,
        fader_db: 0.0,
        pan: 0.0,
        muted: false,
        source: strip
            .sources
            .first()
            .map_or_else(String::new, |s| s.id.clone()),
        sources: Default::default(),
        point_lufs: None,
    };
    let submaster = SubmasterState {
        fader_db: 0.0,
        muted: false,
        point_lufs: None,
        by_hand: false,
    };
    State {
        strips: (desk.strips.iter())
            .map(|view| (view.id.clone(), strip(view)))
            .collect(),
        submasters: (desk.submasters.iter())
            .map(|view| (view.id.clone(), submaster.clone()))
            .collect(),
        ..State::default()
    }
}

pub struct Now {
    pub desk: Desk,
    pub state: State,
    /// What it tells 15 times a second.
    pub values: Values,
    pub chains: Vec<ChainStatus>,
    /// The outputs of its device.
    pub sends: Vec<String>,
    /// Whether its device has the network's clock.
    pub clock: bool,
    /// Whether it says nothing by itself, as when it hangs.
    pub silent: bool,
    /// Whether it leaves whoever asks without an answer.
    pub deaf: bool,
    /// What it was asked meanwhile.
    owed: Vec<u64>,
    /// Whether its device is still there when it is switched off already.
    pub ending: bool,
    /// Why it does not play although it is switched on.
    pub problems: Vec<String>,
    /// The version it speaks.
    pub proto: u16,
    pub power: bool,
    /// 0: it is too old to let anybody hear. Else one more than did so far.
    pub hears: usize,
    heard_out: usize,
    /// How often somebody wanted to hear it who could not.
    pub refused: usize,
    asked: Vec<(String, Command)>,
    pub version: String,
    /// Which sources somebody speaks into alone, as it was told each time.
    pub alone: Vec<Vec<SourceId>>,
    /// What it was told to lead, each time.
    pub leads: Vec<(String, f64)>,
    /// Whether what keeps a strip silent runs, as it was told each time.
    pub services: Vec<(String, bool)>,
    /// The strips that it keeps silent.
    pub silenced: BTreeMap<String, Silenced>,
    stream: Option<TcpStream>,
}

impl Now {
    fn tell(&self, message: &FromEngine) {
        self.tell_all(&[message]);
    }

    /// All of them arrive at once, as on a computer that is busy.
    fn tell_all(&self, messages: &[&FromEngine]) {
        let mut frames = Vec::new();
        for message in messages {
            write_frame(&mut frames, message).unwrap();
        }
        if let Some(mut stream) = self.stream.as_ref() {
            // The other side may be gone.
            let _ = stream.write_all(&frames);
        }
    }

    fn status(&self) -> FromEngine {
        let send = |label: &String| Sending {
            label: label.clone(),
            receivers: 0,
        };
        let dante = DanteStatus {
            state: DeviceState::Running,
            clock: self.clock,
            send: self.sends.iter().map(send).collect(),
            ..DanteStatus::default()
        };
        FromEngine::Status(Status {
            power: self.power,
            health: Health::Ok,
            problems: self.problems.clone(),
            dante: (self.power && self.problems.is_empty() || self.ending).then_some(dante),
            chains: self.chains.clone(),
            silenced: self.silenced.clone(),
            ..Status::default()
        })
    }

    fn carry_out(&mut self, command: Command) -> Result<(), String> {
        if !self.power && !matches!(command, Command::Power { .. }) {
            return Err("it is switched off".into());
        }
        let state = &mut self.state;
        match command {
            Command::Choose { strip, source } => {
                state.strips.get_mut(&strip).unwrap().source = source;
            }
            Command::Power { on } => self.power = on,
            Command::MeasureAgain => return Err("not now".into()),
            Command::Fader { of, db } => match of {
                Fader::Strip(id) => state.strips.get_mut(&id).unwrap().fader_db = db,
                Fader::Submaster(id) => state.submasters.get_mut(&id).unwrap().fader_db = db,
            },
            Command::Glide { of, from, db } => {
                let now = match &of {
                    Fader::Strip(id) => state.strips[id].fader_db,
                    Fader::Submaster(id) => state.submasters[id].fader_db,
                };
                if now == from {
                    return self.carry_out(Command::Fader { of, db });
                }
            }
            Command::AtOnce { all } => {
                return all.into_iter().try_for_each(|it| self.carry_out(it));
            }
            Command::Mute { of, muted } => match of {
                Fader::Strip(id) => state.strips.get_mut(&id).unwrap().muted = muted,
                Fader::Submaster(id) => state.submasters.get_mut(&id).unwrap().muted = muted,
            },
            Command::Window { open: true, .. } if self.chains.is_empty() => {
                return Err("it has no window".into());
            }
            Command::Window { plugin, open, .. } => {
                // An older engine says nothing of it.
                let chain = self.chains.first_mut();
                if let Some(window) = chain.and_then(|chain| chain.window.as_mut()) {
                    window.plugin = if open { plugin } else { usize::MAX };
                }
            }
            Command::Hold { submaster, on } => {
                state.submasters.get_mut(&submaster).unwrap().by_hand = !on;
            }
            Command::Pan { strip, pan } => state.strips.get_mut(&strip).unwrap().pan = pan,
            _ => {}
        }
        Ok(())
    }
}

/// An engine that keeps what it is told and plays nothing.
#[derive(Clone)]
pub struct Engine {
    pub port: u16,
    now: Arc<Mutex<Now>>,
}

impl Engine {
    pub fn start(port: u16) -> Self {
        Self::with(port, desk())
    }

    pub fn with(port: u16, desk: Desk) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).unwrap();
        let engine = Self {
            port: listener.local_addr().unwrap().port(),
            now: Arc::new(Mutex::new(Now {
                state: state(&desk),
                desk,
                values: Values::default(),
                chains: Vec::new(),
                sends: vec!["L".into(), "R".into()],
                clock: true,
                silent: false,
                deaf: false,
                owed: Vec::new(),
                ending: false,
                problems: Vec::new(),
                proto: PROTO,
                power: true,
                hears: 1,
                heard_out: 0,
                refused: 0,
                asked: Vec::new(),
                version: "7.7.7".into(),
                alone: Vec::new(),
                leads: Vec::new(),
                services: Vec::new(),
                silenced: BTreeMap::new(),
                stream: None,
            })),
        };
        let served = engine.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                // Whoever hears has a connection beside the first one.
                let (served, stream) = (served.clone(), stream.unwrap());
                std::thread::spawn(move || served.serve(stream));
            }
        });
        let telling = engine.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(66));
                let now = telling.lock();
                if now.power && !now.silent {
                    now.tell(&FromEngine::Values(now.values.clone()));
                }
            }
        });
        engine
    }

    fn lock(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap()
    }

    /// Everything it was asked, and by whom.
    pub fn asked(&self) -> Vec<(String, Command)> {
        self.lock().asked.clone()
    }

    /// Something changes by itself, or by somebody else.
    pub fn change(&self, change: impl FnOnce(&mut Now)) {
        let mut now = self.lock();
        let desk = now.desk.clone();
        change(&mut now);
        if now.desk != desk {
            now.tell(&FromEngine::Desk(now.desk.clone()));
        }
        now.tell(&FromEngine::State(now.state.clone()));
        now.tell(&now.status());
    }

    /// It was deaf, and now answers at last.
    pub fn answer(&self) {
        let mut now = self.lock();
        now.deaf = false;
        for id in std::mem::take(&mut now.owed) {
            now.tell(&FromEngine::Done { id, error: None });
        }
    }

    /// Cuts the connection.
    pub fn cut(&self) {
        if let Some(stream) = self.lock().stream.take() {
            stream.shutdown(std::net::Shutdown::Both).unwrap();
        }
    }

    /// Whoever hears gets a tone while it is switched on, faster than it would
    /// sound.
    fn let_hear(&self, mut stream: TcpStream) {
        let (version, run) = ("7.7.7".into(), "run".into());
        let hello = FromEngine::Hello {
            proto: PROTO,
            version,
            run,
        };
        if self.lock().hears == 0 {
            // An older one does not know what is asked.
            self.lock().refused += 1;
            return;
        }
        write_frame(&mut stream, &hello).unwrap();
        self.lock().hears += 1;
        let engine = self.clone();
        std::thread::spawn(move || {
            let mut sent = Ok(());
            for seq in 0.. {
                if sent.is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
                if !engine.lock().power {
                    // It finds out that nobody is there when it is on again.
                    continue;
                }
                let tone = |n: u64| (n as f32 * std::f32::consts::TAU / 48.0).sin() * 0.5;
                let sound: Vec<_> = (seq * 960..(seq + 1) * 960)
                    .flat_map(|n| [tone(n), tone(n)])
                    .collect();
                let header = MediaHeader {
                    stream: 0,
                    channels: 2,
                    seq,
                    frames: 960,
                };
                sent = write_media(&mut stream, &header, &sound);
            }
            engine.lock().heard_out += 1;
        });
    }

    /// How many connections for the sound began, and how many of them ended.
    pub fn hearing(&self) -> (usize, usize) {
        let now = self.lock();
        (now.hears.saturating_sub(1), now.heard_out)
    }

    fn serve(&self, stream: TcpStream) {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut body = Vec::new();
        read_frame(&mut reader, &mut body).unwrap();
        let hello: ToEngine = serde_json::from_slice(&body).unwrap();
        if matches!(hello, ToEngine::Hear { proto: PROTO, .. }) {
            return self.let_hear(stream);
        }
        assert!(matches!(hello, ToEngine::Hello { proto: PROTO, .. }));
        {
            let mut now = self.lock();
            now.stream = Some(stream);
            for message in [
                FromEngine::Hello {
                    proto: now.proto,
                    version: now.version.clone(),
                    run: "run".into(),
                },
                FromEngine::Desk(now.desk.clone()),
                FromEngine::State(now.state.clone()),
                now.status(),
            ] {
                now.tell(&message);
            }
        }
        while read_frame(&mut reader, &mut body).is_ok() {
            let (id, by, command) = match serde_json::from_slice(&body) {
                Ok(ToEngine::Do { id, by, command }) => (id, by, command),
                Ok(ToEngine::Alone { sources }) => {
                    self.lock().alone.push(sources);
                    continue;
                }
                Ok(ToEngine::Lead { submaster, db }) => {
                    // It says what it does, as a real one.
                    let mut now = self.lock();
                    now.values.leads_db = vec![db as f32];
                    now.leads.push((submaster, db));
                    continue;
                }
                Ok(ToEngine::Service { strip, runs }) => {
                    self.lock().services.push((strip, runs));
                    continue;
                }
                _ => panic!("not a command"),
            };
            let mut now = self.lock();
            now.asked.push((by, command.clone()));
            if now.deaf {
                now.owed.push(id);
                continue;
            }
            let error = now.carry_out(command).err();
            let state = FromEngine::State(now.state.clone());
            now.tell_all(&[&state, &now.status(), &FromEngine::Done { id, error }]);
        }
    }
}
