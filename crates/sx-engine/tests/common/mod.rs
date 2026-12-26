//! A mixer driven without a device: every input is a function of media time,
//! and what comes out is kept with the time it stands for.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use astack_core::{Choice, Insert};
use dstack_audio_io::{Block, Planar, Process};
use sx_engine::{
    BuildError, Control, Engine, InsertId, InsertSite, Loudness, PluginSite, PluginsSite, Site,
    State, Surroundings, build,
};

pub const RATE: u32 = 96_000;
/// What the network takes in these tests before and behind the mixer, in
/// frames.
pub const RECEIVE: usize = 1_100;
pub const SEND: usize = 400;
pub const NETWORK: usize = RECEIVE + SEND;
/// The total delay of the site below, in frames.
pub const TOTAL: u64 = 48_000;

/// Two submasters, `room` steered by `speech`; strips with one side, with two
/// sides and with two sources that arrive at different times.
pub const SITE: &str = r#"
    rate = 96000
    total_ms = 500.0

    [[submaster]]
    id = "room"
    name = "Room"
    key = ["speech"]
    [[submaster]]
    id = "speech"
    name = "Speech"
    [[submaster]]
    id = "music"
    name = "Music"

    [[strip]]
    id = "voice"
    name = "Voice"
    submaster = "speech"
    [[strip.source]]
    id = "cable"
    name = "Cable"
    channels = ["Voice"]
    [[strip.source]]
    id = "radio"
    name = "Radio"
    channels = ["Radio"]
    late_ms = 169.0

    [[strip]]
    id = "band"
    name = "Band"
    submaster = "music"
    [[strip.source]]
    id = "band"
    name = "Band"
    channels = ["Band L", "Band R"]
    late_ms = 98.33

    [[strip]]
    id = "hall"
    name = "Hall"
    submaster = "room"
    [[strip.source]]
    id = "hall"
    name = "Hall"
    channels = ["Hall L", "Hall R"]
    late_ms = -8.0
"#;

pub const INPUTS: [&str; 6] = ["Voice", "Radio", "Band L", "Band R", "Hall L", "Hall R"];

pub fn site() -> Site {
    toml::from_str(SITE).unwrap()
}

/// An insert that the tests make by the name of its "file".
pub fn insert(name: &str) -> InsertSite {
    InsertSite::Plugins(PluginsSite {
        plugins: vec![PluginSite {
            file: name.into(),
            settings: None,
        }],
    })
}

/// Our own inserts, as a site file has them.
pub fn inserts(text: &str) -> Vec<InsertSite> {
    #[derive(serde::Deserialize)]
    struct Inserts {
        insert: Vec<InsertSite>,
    }
    toml::from_str::<Inserts>(text).unwrap().insert
}

/// Lowers the sound by 5 dB while the key is over -20 dB.
pub const DUCKING: &str = r#"
    [[insert]]
    kind = "gate"
    threshold_db = -20.0
    return_db = 6.0
    attack_ms = 10.0
    hold_ms = 20.0
    release_ms = 5.0
    floor_db = -5.0
    look_ahead_ms = 1.5
    flip = true
    keyed = true
"#;

/// Lets nothing over -10 dB.
pub const WALL: &str = r#"
    [[insert]]
    kind = "compressor"
    threshold_db = -10.0
    ratio = inf
    attack_ms = 0.016
    release_ms = 100.0
    look_ahead_ms = 10.0
"#;

/// Makes only louder what it gets.
pub const LOUDER: &str = r#"
    [[insert]]
    kind = "compressor"
    threshold_db = 0.0
    ratio = 1.0
    attack_ms = 1.0
    release_ms = 100.0
"#;

/// 6 dB more in the middle.
pub const BELL: &str = r#"
    [[insert]]
    kind = "equaliser"
    [[insert.band]]
    shape = "bell"
    hz = 1000.0
    gain_db = 6.0
"#;

/// Everything open at 0 dB.
pub fn open(site: &Site) -> State {
    let mut state = sx_engine::state_for(site, &State::default());
    for strip in state.strips.values_mut() {
        strip.muted = false;
    }
    for submaster in state.submasters.values_mut() {
        submaster.muted = false;
    }
    state
}

/// Adds a delay it reports; the delay can be changed from outside.
pub struct Late {
    frames: Arc<AtomicUsize>,
    past: [Vec<f64>; 2],
}

impl Late {
    pub fn new(frames: Arc<AtomicUsize>) -> Self {
        Self {
            frames,
            past: [vec![0.0; 1 << 16], vec![0.0; 1 << 16]],
        }
    }
}

impl Insert for Late {
    fn latency(&self) -> usize {
        self.frames.load(Relaxed)
    }

    fn process(&mut self, sound: [&mut [f64]; 2], _key: [&[f64]; 2]) {
        let late = self.latency();
        for (side, past) in sound.into_iter().zip(&mut self.past) {
            let count = side.len();
            let from = past.len() - count;
            past.copy_within(count.., 0);
            past[from..].copy_from_slice(side);
            let from = from - late;
            side.copy_from_slice(&past[from..from + count]);
        }
    }

    fn restart(&mut self) {
        self.past.iter_mut().for_each(|past| past.fill(0.0));
    }
}

/// Gives the key instead of its own sound.
pub struct Key;

impl Insert for Key {
    fn latency(&self) -> usize {
        0
    }

    fn process(&mut self, sound: [&mut [f64]; 2], key: [&[f64]; 2]) {
        for (side, key) in sound.into_iter().zip(key) {
            side.copy_from_slice(key);
        }
    }

    fn restart(&mut self) {}
}

/// Doubles the sound.
pub struct Double;

impl Insert for Double {
    fn latency(&self) -> usize {
        0
    }

    fn process(&mut self, sound: [&mut [f64]; 2], _key: [&[f64]; 2]) {
        sound.into_iter().flatten().for_each(|x| *x *= 2.0);
    }

    fn restart(&mut self) {}
}

/// Doubles the sound from a moment of the stream on.
struct Turns {
    turn: Arc<Choice>,
    heard: u64,
    doubles: bool,
}

impl Insert for Turns {
    fn latency(&self) -> usize {
        0
    }

    fn process(&mut self, sound: [&mut [f64]; 2], _key: [&[f64]; 2]) {
        self.doubles = self.turn.due(self.heard).unwrap_or(self.doubles);
        let gain = if self.doubles { 2.0 } else { 1.0 };
        sound.into_iter().flatten().for_each(|x| *x *= gain);
    }

    fn heard_at(&mut self, time: u64) {
        self.heard = time;
    }

    fn restart(&mut self) {}
}

/// Breaks the sound that is over a half.
pub struct Broken;

impl Insert for Broken {
    fn latency(&self) -> usize {
        0
    }

    fn process(&mut self, sound: [&mut [f64]; 2], _key: [&[f64]; 2]) {
        let loud = sound.into_iter().flatten().filter(|x| x.abs() > 0.5);
        loud.for_each(|x| *x = f64::NAN);
    }

    fn restart(&mut self) {}
}

pub struct Rig {
    pub engine: Engine,
    pub control: Control,
    pub loudness: Loudness,
    /// The delays of the inserts called `late-<name>`.
    pub late: BTreeMap<String, Arc<AtomicUsize>>,
    /// What inserts called `turns` follow.
    pub turn: Arc<Choice>,
    /// The media time of the next block, and whether the block says it.
    pub at: u64,
    pub timed: bool,
    /// The inputs the device has, of those in [`INPUTS`].
    pub inputs: usize,
    /// Stream left and right, headphones left and right, by media time.
    pub heard: Vec<(u64, [f64; 4])>,
    outputs: usize,
}

pub fn try_rig(site: &Site, state: &State, late: &[(&str, usize)]) -> Result<Rig, BuildError> {
    let inputs = INPUTS.map(String::from);
    let on = Surroundings {
        inputs: &inputs,
        block: 128,
        receive: RECEIVE,
        send: SEND,
    };
    let late: BTreeMap<String, Arc<AtomicUsize>> = late
        .iter()
        .map(|(name, frames)| ((*name).to_owned(), Arc::new(AtomicUsize::new(*frames))))
        .collect();
    let turn = Arc::new(Choice::default());
    let mut maker = |_: &InsertId, chain: &PluginsSite| -> Result<Box<dyn Insert>, _> {
        let name = chain.plugins[0].file.to_str().unwrap();
        Ok(match name {
            "key" => Box::new(Key),
            "double" => Box::new(Double),
            "broken" => Box::new(Broken),
            "turns" => Box::new(Turns {
                turn: Arc::clone(&turn),
                heard: 0,
                doubles: false,
            }),
            _ => match late.get(name) {
                Some(frames) => Box::new(Late::new(Arc::clone(frames))),
                None => return Err(format!("{name} is not there").into()),
            },
        })
    };
    let (engine, control, loudness) = build(site, state, on, &mut maker)?;
    Ok(Rig {
        engine,
        control,
        loudness,
        late,
        turn,
        at: 0,
        timed: true,
        inputs: INPUTS.len(),
        heard: Vec::new(),
        outputs: 4,
    })
}

pub fn rig(site: &Site, late: &[(&str, usize)]) -> Rig {
    try_rig(site, &open(site), late).unwrap()
}

impl Rig {
    /// Computes one block of `frames` frames. `sound` gives the sample of an
    /// input at a media time.
    pub fn block(&mut self, frames: usize, sound: &dyn Fn(&str, u64) -> f64) {
        let mut input = Vec::with_capacity(INPUTS.len() * frames);
        for name in &INPUTS[..self.inputs] {
            input.extend((0..frames as u64).map(|k| sound(name, self.at + k)));
        }
        let mut output = vec![9.0; self.outputs * frames];
        let mut block = Block::new(frames, &input, &mut output);
        if self.timed {
            block = block.at(self.at);
        }
        self.engine.process(&mut block);
        for k in 0..frames {
            let heard = [0, 1, 2, 3].map(|side| output[side * frames + k]);
            self.heard.push((self.at + k as u64, heard));
        }
        self.at += frames as u64;
    }

    /// Computes blocks of 128 frames up to the media time `end`.
    pub fn run(&mut self, end: u64, sound: &dyn Fn(&str, u64) -> f64) {
        while self.at < end {
            self.block(128, sound);
        }
    }

    /// What the stream was at the media time `at`.
    pub fn stream(&self, at: u64) -> [f64; 2] {
        let (_, heard) = self.heard.iter().find(|(t, _)| *t == at).unwrap();
        [heard[0], heard[1]]
    }

    /// What the headphones got last.
    pub fn phones(&self) -> [f64; 2] {
        let heard = self.heard.last().unwrap().1;
        [heard[2], heard[3]]
    }

    /// Every frame of the stream that is not silent.
    pub fn sounds(&self) -> Vec<(u64, [f64; 2])> {
        let heard = self.heard.iter().map(|(t, h)| (*t, [h[0], h[1]]));
        heard
            .filter(|(_, h)| h.iter().any(|x| x.abs() > 1e-9))
            .collect()
    }
}

/// A buffer for tests that call the engine themselves.
pub fn planar(frames: usize) -> (Planar, Planar) {
    (Planar::new(INPUTS.len(), frames), Planar::new(4, frames))
}

/// Numbers that look random and are the same every time.
pub struct Dice(pub u64);

impl Dice {
    pub fn below(&mut self, end: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % end
    }
}
