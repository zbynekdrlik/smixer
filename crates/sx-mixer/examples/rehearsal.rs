//! The whole of smixer on this computer alone, to try its page and to test it:
//! a Dante device that plays invented sources over the loopback, the engine
//! with the test plug-in, and the server.
//!
//! ```text
//! cargo build -p sx-mixer -p sx-server
//! cargo run -p sx-mixer --example rehearsal -- 8490
//! ```
//!
//! The ports are, in this order: the page's, the engine's, the one for
//! fohmixer, the one where fohmixer's hub takes loudness, the one of the hall's
//! hub, and the one of another computer that a strip goes by. Without the third
//! and the fourth nothing is there for fohmixer.
//!
//! The hall's hub says what the last one wanted who asked it for `/say/speech`,
//! `/say/music` or `/say/none`: `curl http://127.0.0.1:<port>/say/speech`. The
//! other computer does the same: after `/say/active` the strip is silent in the
//! stream, after `/say/inactive` it is not.
//!
//! A program that was built and is started by itself wants
//! `DSTACK_TEST_LOOPBACK=1`, which `cargo run` sets: the devices of a rehearsal
//! have nothing to do on a real network.
//!
//! With `SMIXER_TEST_WINE`, the program of Wine, and `SMIXER_TEST_WINDOWS`, the
//! folder with what was built for Windows, the plug-ins are those for Windows, at
//! home in racks. Then the page can show their windows too, on the display that
//! `DISPLAY` names.
//!
//! The PIN is 2468, and the key of the programs with faders of their own
//! `a-key-for-the-rehearsal`. Everything it writes is in a folder that goes with it. The
//! engine is started again whenever it ends, as on the real computer.

use std::error::Error;
use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Write as _};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use fohmixer_proto::stream_proof::HAND1_SYNC;
use sx_dante::{Block, Process, Section, start};
use sx_mixer::SiteFile;
use sx_proto::State;

const PIN: &str = "2468";
/// Of the programs that work the faders from a page of their own.
const KEY: &str = "a-key-for-the-rehearsal";

/// A submaster: its id, its name, what is said about it, and its inserts.
type Group = (&'static str, &'static str, &'static str, &'static str);
/// A source: its id, its name, how late it is, and its inserts.
type Source = (&'static str, &'static str, f64, &'static str);

/// Two plug-ins that together take 100 ms.
const MASTERING: &str = r#"
    [[mixer.submaster.insert]]
    kind = "plugins"
    [[mixer.submaster.insert.plugin]]
    file = "astack-testplug.vst3"
    settings = "fifty"
    [[mixer.submaster.insert.plugin]]
    file = "astack-testplug.vst3"
    settings = "fifty"
"#;
const DUCKING: &str = r#"
    key = ["hands", "band", "ready"]
    [[mixer.submaster.insert]]
    kind = "gate"
    threshold_db = -40.0
    return_db = 6.0
    attack_ms = 100.0
    hold_ms = 200.0
    release_ms = 64.0
    floor_db = -5.0
    flip = true
    keyed = true
"#;
const VOICE: &str = r#"
    [[mixer.strip.source.insert]]
    kind = "plugins"
    [[mixer.strip.source.insert.plugin]]
    file = "astack-testplug.vst3"
    settings = "fifty"
"#;
const TONE: &str = r#"
    [[mixer.strip.source.insert]]
    kind = "equaliser"
    [[mixer.strip.source.insert.band]]
    shape = "bell"
    hz = 1000.0
    gain_db = -3.0
"#;

const GROUPS: [Group; 4] = [
    (
        "hands",
        "HAND MICS",
        "Surové hlasy: každý sa vyčistí sám, potom idú spolu do kompresora a limitera.",
        MASTERING,
    ),
    (
        "room",
        "AMBIENCE",
        "Priestor: sála; keď hrá niečo iné, ustúpi, aby bolo rozumieť.",
        DUCKING,
    ),
    (
        "band",
        "BAND",
        "Zmes z pódia: nástroje a spev už pokope.",
        "",
    ),
    (
        "ready",
        "ALREADY MASTERED",
        "Hotový zvuk: masterovaný inde; tu sa už len zosúladí v čase.",
        "",
    ),
];

const STRIPS: [(&str, &str, &str, &[Source]); 7] = [
    (
        "hand-1",
        "HAND 1",
        "hands",
        &[("cable", "cable", 0.0, VOICE)],
    ),
    (
        "hand-2",
        "HAND 2",
        "hands",
        &[("cable", "cable", 0.0, TONE)],
    ),
    (
        "moderator",
        "MODERATOR",
        "hands",
        &[
            ("cable", "cable", 30.0, TONE),
            ("radio", "wi-fi", 199.0, TONE),
        ],
    ),
    (
        "room-1",
        "AMBIENCE 1",
        "room",
        &[("cable", "cable", 0.0, TONE)],
    ),
    ("band", "BAND", "band", &[("cable", "cable", 0.0, "")]),
    (
        "band-2",
        "BAND 2",
        "ready",
        &[("cable", "cable", 235.0, "")],
    ),
    ("cg", "CG", "ready", &[("cable", "cable", 60.0, "")]),
];

/// The one that comes behind the fader of the hall's desk.
const LED_BY_HALL: &str = "moderator";

/// The one whose cable brings something else while `talk` runs on another
/// computer.
const SILENT_WHILE: &str = "cg";
/// What the page says of it then.
const SAYS: &str = "v jacku kamery je interkom";

/// The faders a service is run with, in the order of the page. AMBIENCE is not
/// among them.
const MIX: [(&str, &str); 7] = [
    ("strip", "hand-1"),
    ("strip", "hand-2"),
    ("strip", "moderator"),
    ("strip", "band"),
    ("strip", "band-2"),
    ("strip", "cg"),
    ("submaster", "hands"),
];

/// What fohmixer knows: a strip or a submaster, the track's name, and its
/// marker.
const TRACKS: [(&str, &str, &str, &str); 7] = [
    (
        "strip",
        "hand-1",
        HAND1_SYNC,
        "\"HAND 1\" +G:MBC:1 +LUFS:-18",
    ),
    (
        "strip",
        "hand-2",
        "Hand 2 st",
        "\"HAND 2\" +G:MBC:2 +LUFS:-18",
    ),
    ("strip", "moderator", "Moderator st", "\"MOD\" +G:MBC:3 +MG"),
    ("strip", "band", "Band st", "\"BAND\" +G:MBC:5 +LUFS"),
    ("strip", "band-2", "Band 2 st", "\"BAND 2\" +G:MBC:6"),
    ("strip", "cg", "CG st", "\"CG\" +G:MBC:4 +HOME:-6"),
    ("submaster", "hands", "Hands grp", "\"ALL HANDS\" +G:MBC:7"),
];

/// The part of the site file for a hub that comes to `port` and takes loudness
/// on `loudness`.
fn fohmixer(port: u16, loudness: u16) -> Result<String, std::fmt::Error> {
    let mut text = format!("[fohmixer]\nport = {port}\nloudness = \"127.0.0.1:{loudness}\"\n");
    for (what, id, name, marker) in TRACKS {
        writeln!(
            text,
            "[[fohmixer.track]]\n{what} = \"{id}\"\nname = '{name}'\nmarker = '{marker}'"
        )?;
    }
    Ok(text)
}

/// The site file for the mixer `name` with the stage `stage`. `camera` is the
/// port of the computer that a strip goes by.
fn site(
    name: &str,
    stage: &str,
    port: u16,
    engine: u16,
    camera: Option<u16>,
) -> Result<String, std::fmt::Error> {
    let mut mixer = "[mixer]\nrate = 96000\ntotal_ms = 500.0\nfaders_ahead_ms = 200.0\n".to_owned();
    let mut dante = format!(
        "[dante]\nname = \"{name}\"\nstate = \"{name}.toml\"\naddress = \"127.0.0.1\"\n\
         work_margin_ns = 40_000_000\n"
    );
    for (id, name, about, inserts) in GROUPS {
        writeln!(
            mixer,
            "[[mixer.submaster]]\nid = \"{id}\"\nname = \"{name}\"\nabout = \"{about}\"{inserts}"
        )?;
    }
    for (id, name, group, sources) in STRIPS {
        writeln!(
            mixer,
            "[[mixer.strip]]\nid = \"{id}\"\nname = \"{name}\"\nsubmaster = \"{group}\"\n\
             led_by_hall = {}",
            id == LED_BY_HALL
        )?;
        if let Some(camera) = camera.filter(|_| id == SILENT_WHILE) {
            writeln!(
                mixer,
                "silent_while = {{ at = \"127.0.0.1:{camera}\", service = \"talk\", says = \"{SAYS}\" }}"
            )?;
        }
        for (source, name, late, inserts) in sources {
            let label = format!("{id} {source}");
            writeln!(
                mixer,
                "[[mixer.strip.source]]\nid = \"{source}\"\nname = \"{name}\"\n\
                 channels = [\"{label}\"]\nlate_ms = {late:?}{inserts}"
            )?;
            writeln!(
                dante,
                "[[dante.receive]]\nlabel = \"{label}\"\nsource = \"{label}@{stage}\""
            )?;
        }
    }
    dante += "[[dante.transmit]]\nlabel = \"Stream L\"\n[[dante.transmit]]\nlabel = \"Stream R\"\n";
    let mix = MIX.map(|(what, id)| format!("{{ {what} = \"{id}\" }}"));
    let mix = mix.join(", ");
    Ok(format!(
        "{mixer}{dante}[server]\nport = {port}\nengine_port = {engine}\nmix = [{mix}]\n\
         surface_key_file = \"key\"\n"
    ))
}

/// The stage's own Dante section: a channel for every source.
fn stage_section(stage: &str) -> Result<String, std::fmt::Error> {
    let mut text =
        format!("[dante]\nname = \"{stage}\"\nstate = \"{stage}.toml\"\naddress = \"127.0.0.1\"\n");
    for (id, _, _, sources) in STRIPS {
        for (source, ..) in sources {
            writeln!(text, "[[dante.transmit]]\nlabel = \"{id} {source}\"")?;
        }
    }
    Ok(text)
}

/// The same person is heard by both microphones of the moderator, on the second
/// one later by what it is set to. Much softer than this, and on a computer so
/// full that sound is lost, the holes that both have at once are taken for it.
const HEARD_TWICE: &str = "moderator";
const HISS: f64 = 0.01;

/// A tone on every channel, each another one, that comes and goes about once a
/// second: over three seconds each is as strong as ever.
struct Tones {
    frame: u64,
    /// For each channel: so many frames after the first one it has the hiss that
    /// it shares with others.
    hiss: Vec<Option<u64>>,
}

impl Tones {
    fn new() -> Self {
        let channels = STRIPS.iter().flat_map(|(id, _, _, sources)| {
            let first = sources.first().map_or(0.0, |(_, _, late, _)| *late);
            sources.iter().map(move |(_, _, late, _)| {
                (*id == HEARD_TWICE).then(|| ((late - first) * 96.0).round() as u64)
            })
        });
        Self {
            // Nothing is asked for from before the beginning.
            frame: 96_000,
            hiss: channels.collect(),
        }
    }
}

/// Noise from -1 to 1, for each frame always the same.
fn noise(frame: u64) -> f64 {
    let mut x = frame.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    f64::from(x as i32) / f64::from(i32::MAX)
}

impl Process for Tones {
    fn process(&mut self, block: &mut Block<'_>) {
        let mut frames = 0;
        for channel in 0..block.outputs() {
            let nth = channel as f64;
            let hiss = self.hiss.get(channel).copied().flatten();
            let output = block.output(channel);
            frames = output.len() as u64;
            for (i, y) in (0..).zip(output) {
                let seconds = (self.frame + i) as f64 / 96_000.0;
                let turn = std::f64::consts::TAU * seconds;
                let loud = 0.55 + 0.45 * (turn * (0.9 + 0.07 * nth)).sin();
                *y = 0.12 * loud * (turn * 180.0 * (nth + 1.0)).sin();
                if let Some(later) = hiss {
                    *y += HISS * noise(self.frame + i - later);
                }
            }
        }
        self.frame += frames;
    }
}

/// The hub of a hall, as far as it is heard here: it says once a second what
/// goes on there.
fn hall(port: u16) -> std::io::Result<()> {
    let hub = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    let kind = Arc::new(Mutex::new("none".to_owned()));
    std::thread::spawn(move || {
        for stream in hub.incoming().flatten() {
            let kind = Arc::clone(&kind);
            // Whoever hangs up ends it.
            std::thread::spawn(move || drop(hear_or_say(&stream, &kind)));
        }
    });
    Ok(())
}

/// Another computer, as far as it is asked here: it says whether `talk` runs
/// there. At first it does not.
fn camera(port: u16) -> std::io::Result<()> {
    let computer = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    let active = Arc::new(Mutex::new("inactive".to_owned()));
    std::thread::spawn(move || {
        for stream in computer.incoming().flatten() {
            let active = Arc::clone(&active);
            // Whoever hangs up ends it.
            std::thread::spawn(move || drop(ask_or_say(&stream, &active)));
        }
    });
    Ok(())
}

fn ask_or_say(mut stream: &TcpStream, active: &Mutex<String>) -> std::io::Result<()> {
    let mut lines = BufReader::new(stream);
    loop {
        let path = path_asked(&mut lines)?;
        let mut active = active.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(wanted) = path.strip_prefix("/say/") {
            wanted.clone_into(&mut active);
        }
        let said = serde_json::json!({ "services": [{ "id": "talk", "active": *active }] });
        drop(active);
        let said = said.to_string();
        let length = said.len();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\ncontent-length: {length}\r\n\r\n{said}"
        )?;
    }
}

/// Reads what is asked for: its path.
fn path_asked(lines: &mut impl BufRead) -> std::io::Result<String> {
    let mut asked = String::new();
    if lines.read_line(&mut asked)? == 0 {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    let mut head = String::new();
    while lines.read_line(&mut head)? > 2 {
        head.clear();
    }
    Ok(asked.split(' ').nth(1).unwrap_or_default().to_owned())
}

fn hear_or_say(mut stream: &TcpStream, kind: &Mutex<String>) -> std::io::Result<()> {
    let path = path_asked(&mut BufReader::new(stream))?;
    if let Some(wanted) = path.strip_prefix("/say/") {
        wanted.clone_into(&mut kind.lock().unwrap_or_else(PoisonError::into_inner));
        return write!(
            stream,
            "HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n"
        );
    }
    write!(
        stream,
        "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n"
    )?;
    loop {
        let kind = kind.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let said = serde_json::json!({
            "kind": kind, "since_ms": 0, "at_ms": 0, "speech": [], "music": [],
            "band": { "plays": null, "song": null, "beat": null }, "scene": null,
        });
        let word = format!("data: {said}\n\n");
        write!(stream, "{:x}\r\n{word}\r\n", word.len())?;
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// A program that ends with this one.
struct Running(Child);

impl Running {
    /// Tells it to end, and gives it the time: a device that is killed leaves its
    /// name behind on the network.
    fn end(mut self) -> std::io::Result<()> {
        if cfg!(unix) {
            Command::new("kill").arg(self.0.id().to_string()).status()?;
            for _ in 0..100 {
                if self.0.try_wait()?.is_some() {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        Ok(())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // It may have ended already.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn program(name: &str) -> Result<PathBuf, Box<dyn Error>> {
    // This one is in the folder "examples" beside the programs.
    let me = std::env::current_exe()?;
    let folder = me.parent().and_then(Path::parent).ok_or("no folder")?;
    let file = folder.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    if file.exists() {
        Ok(file)
    } else {
        Err(format!("build it first: {}", file.display()).into())
    }
}

/// Puts the test plug-in into `folder`, and says what the site file needs for it.
fn install(folder: &Path) -> Result<String, Box<dyn Error>> {
    let said = |name| std::env::var_os(name).map(PathBuf::from);
    let (Some(wine), Some(windows)) = (said("SMIXER_TEST_WINE"), said("SMIXER_TEST_WINDOWS"))
    else {
        astack_testplug::install(folder)?;
        return Ok(String::new());
    };
    let plugin = windows.join("astack_testplug.dll");
    std::fs::copy(&plugin, folder.join("astack-testplug.vst3"))
        .map_err(|error| format!("{}: {error}", plugin.display()))?;
    let engine = windows.join("smixer-engine.exe");
    Ok(format!("[computer]\nrack = [{wine:?}, {engine:?}]\n"))
}

fn main() -> Result<(), Box<dyn Error>> {
    if std::env::var_os("DSTACK_TEST_LOOPBACK").is_none() {
        return Err("a rehearsal is not for a real network: set DSTACK_TEST_LOOPBACK=1".into());
    }
    let mut ports = std::env::args().skip(1).map(|port| port.parse::<u16>());
    let port = ports.next().unwrap_or(Ok(8490))?;
    let engine_port = ports.next().unwrap_or(Ok(39301))?;
    let fohmixer = match (ports.next().transpose()?, ports.next().transpose()?) {
        (Some(port), Some(loudness)) => fohmixer(port, loudness)?,
        _ => String::new(),
    };
    let folder = tempfile::tempdir()?;
    let at = folder.path();
    let hall = match ports.next().transpose()? {
        Some(port) => {
            hall(port)?;
            std::fs::write(at.join("hall"), "a token")?;
            format!(
                "[hall]\nhub = \"127.0.0.1:{port}\"\ntoken_file = \"hall\"\nspeech = \"hands\"\n"
            )
        }
        None => String::new(),
    };
    let other = ports.next().transpose()?;
    if let Some(port) = other {
        camera(port)?;
    }
    let id = std::process::id();
    let (name, stage) = (format!("rehearsal-{id}"), format!("stage-{id}"));

    let file = at.join("site.toml");
    let site = site(&name, &stage, port, engine_port, other)?;
    std::fs::write(&file, site + &fohmixer + &hall + &install(at)?)?;
    let fifty = astack_testplug::Settings {
        gain: 0.9,
        delay: 4_800,
        ..astack_testplug::Settings::default()
    };
    std::fs::write(at.join("fifty"), fifty.to_state())?;
    std::fs::write(at.join("key"), KEY)?;
    let data = at.join("data");
    std::fs::create_dir_all(&data)?;
    let mut state = sx_engine::state_for(&SiteFile::read(&file)?.mixer, &State::default());
    for strip in state.strips.values_mut() {
        strip.muted = false;
    }
    for submaster in state.submasters.values_mut() {
        submaster.muted = false;
    }
    std::fs::write(
        data.join("state.json"),
        serde_json::json!({ "state": state }).to_string(),
    )?;

    let server = program("smixer-server")?;
    let mut pin = Command::new(&server)
        .args(["pin", "--data"])
        .arg(&data)
        .stdin(Stdio::piped())
        .spawn()?;
    writeln!(pin.stdin.take().ok_or("no input")?, "{PIN}")?;
    if !pin.wait()?.success() {
        return Err("the PIN was not taken".into());
    }

    let section = Section::parse(&stage_section(&stage)?, at)?;
    let _stage = start(&section, Tones::new())?;
    let engine = program("smixer-engine")?;
    let run_engine = || {
        let mut engine = Command::new(&engine);
        engine.arg("--site").arg(&file).arg("--data").arg(&data);
        engine.args(["--port", &engine_port.to_string()]);
        engine.stdin(Stdio::null()).spawn().map(Running)
    };
    let mut running = run_engine()?;
    let mut serving = Command::new(server);
    serving.arg("run").arg("--site").arg(&file);
    let mut serving = Running(serving.arg("--data").arg(&data).spawn()?);
    println!("http://127.0.0.1:{port} with the PIN {PIN}");
    let (end, ended) = std::sync::mpsc::channel();
    ctrlc::set_handler(move || {
        // It may be ending already.
        let _ = end.send(());
    })?;
    while ended.recv_timeout(Duration::from_millis(200)).is_err() {
        if let Some(ended) = serving.0.try_wait()? {
            return Err(format!("the server ended: {ended}").into());
        }
        if running.0.try_wait()?.is_some() {
            running = run_engine()?;
        }
    }
    drop(serving);
    running.end()?;
    Ok(())
}
