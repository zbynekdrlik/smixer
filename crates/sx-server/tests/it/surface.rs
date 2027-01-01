//! A surface of another program works the faders, as the page of the hall's
//! mixer does. It asks with wstack's own half of the language.

use std::time::Duration;

use sx_proto::{
    Command, Fader, Loud, PROTO, SoundValues, StreamValues, StripState, StripValues, Values,
};
use tokio::runtime::Runtime;
use tokio::sync::mpsc::Receiver;
use tokio::time::timeout;
use wstack_mixer::follow::{Live, NotDone, Seen, Surface};
use wstack_mixer::{
    End, Frame, Kind, Level, Loudness, Now, Reason, Rule, State, Value, What, Wishes, Write,
};

use crate::engine::Engine;
use crate::{BOUND, Server, until};

const KEY: &str = "a key has no spaces";
const GOOD: &str = "a-key-that-nobody-guesses";
const VOICE: &str = "strip:voice";
const SPEECH: &str = "submaster:speech";

/// The server with the key, and a surface that has it.
struct Rig {
    engine: Engine,
    server: Server,
    surface: Surface,
    live: Receiver<Live>,
    // At last, as the surface lives in it.
    runtime: Runtime,
}

fn start(engine: Engine, more: &str) -> Server {
    // A line of `[server]` comes before any other section.
    Server::start(engine.port, &format!("surface_key_file = \"key\"\n{more}"))
}

impl Rig {
    fn start(more: &str) -> Self {
        let engine = Engine::start(0);
        let server = start(engine.clone(), more);
        let runtime = Runtime::new().unwrap();
        let (surface, live) = surface(&runtime, &server, GOOD);
        let rig = Self {
            engine,
            server,
            surface,
            live,
            runtime,
        };
        let first = rig.until(|state| state.mixer.ready);
        assert!(!first.strips.is_empty(), "ready, and nothing to work with");
        rig
    }

    fn until(&self, is: impl Fn(&State) -> bool) -> State {
        let seen = self.seen(|seen| {
            let there = seen.state.as_ref().filter(|_| seen.away.is_none());
            there.is_some_and(|state| is(state))
        });
        (*seen.state.unwrap()).clone()
    }

    fn seen(&self, is: impl Fn(&Seen) -> bool) -> Seen {
        let mut seen = self.surface.seen();
        // A copy: what is found locks it, and who looks a second time while
        // something new comes waits for ever.
        let found = async {
            let found = timeout(BOUND, seen.wait_for(is)).await;
            found.map(|found| found.unwrap().clone())
        };
        let found = self.runtime.block_on(found);
        found.unwrap_or_else(|_| {
            let last = self.surface.seen().borrow().clone();
            panic!("waited in vain: {last:?}")
        })
    }

    fn at(&self, strip: &str, is: impl Fn(&Now) -> bool) -> Now {
        let state = self.until(|state| state.at.get(strip).is_some_and(&is));
        state.at[strip].clone()
    }

    fn set(&self, writes: &[(&str, What)]) -> Result<(), NotDone> {
        let list = self.until(|_| true).mixer.set_up.version;
        let write = |(strip, what): &(&str, What)| Write {
            strip: (*strip).into(),
            what: what.clone(),
        };
        let writes = writes.iter().map(write).collect();
        let set = self.surface.set(list, "a finger", Rule::All, writes);
        self.runtime.block_on(set).map(drop)
    }

    fn ramp(&self, to: Level, ms: u32) {
        let list = self.until(|_| true).mixer.set_up.version;
        let ramp = self.surface.ramp(list, "a scene", VOICE, to, ms);
        self.runtime.block_on(ramp).unwrap();
    }

    /// What the engine was asked for by `who`, a fader's levels alone.
    fn moved(&self, who: &str) -> Vec<f64> {
        let asked = self.engine.asked().into_iter();
        let all = asked.filter(|(by, _)| by == who);
        all.flat_map(|(_, command)| each(command))
            .filter_map(|command| match command {
                Command::Fader { db, .. } | Command::Glide { db, .. } => Some(db),
                _ => None,
            })
            .collect()
    }
}

/// What is asked for at once, one by one.
fn each(command: Command) -> Vec<Command> {
    match command {
        Command::AtOnce { all } => all,
        command => vec![command],
    }
}

fn surface(runtime: &Runtime, server: &Server, key: &str) -> (Surface, Receiver<Live>) {
    let _here = runtime.enter();
    Surface::open(&format!("http://{}", server.address), key, "hub").unwrap()
}

fn db(db: f64) -> What {
    What::Fader(Level::Db(db))
}

fn voice(change: impl FnOnce(&mut StripState)) -> impl FnOnce(&mut crate::engine::Now) {
    |now| change(now.state.strips.get_mut("voice").unwrap())
}

#[test]
fn a_surface_sees_the_mixer() {
    let track = "[fohmixer]\nport = 0\n[[fohmixer.track]]\nstrip = \"voice\"\nname = \"Hand\"\n";
    let rig = Rig::start(track);
    let state = rig.until(|_| true);
    assert_eq!(state.mixer.name, "smixer");
    assert_eq!(state.mixer.version, env!("CARGO_PKG_VERSION"));
    let strips: Vec<_> = (state.strips.iter())
        .map(|it| (it.id.as_str(), it.kind, it.name.as_str()))
        .collect();
    let all = [
        (VOICE, Kind::Input, "Voice"),
        (SPEECH, Kind::Bus, "Speech"),
        ("stream", Kind::Output, "STREAM"),
    ];
    assert_eq!(strips, all);
    assert_eq!(state.strips[0].into, [SPEECH]);
    assert_eq!(state.strips[1].into, ["stream"]);
    // So fohmixer's pages find what they had: the bus is the first track.
    assert_eq!(state.strips[0].replaces, ["tracks 2", "tracks[name=Hand]"]);
    assert_eq!(
        state.strips[1].replaces,
        ["tracks 1", "tracks[name=Speech]"]
    );
    let open = &state.at[VOICE];
    assert_eq!(open.fader, Some(Value::is(Level::Db(0.0))));
    assert_eq!(open.mute, Some(Value::is(false)));
    assert_eq!(open.pan, Some(Value::is(0.0)));
    assert_eq!(state.at[SPEECH].pan, None);
    assert_eq!(state.at["stream"], Now::default());
}

#[test]
fn a_fader_goes_there_and_back() {
    let rig = Rig::start("");
    let muted = (SPEECH, What::Mute(true));
    rig.set(&[(VOICE, db(-6.5)), muted, (VOICE, What::Pan(-0.5))])
        .unwrap();
    let asked = rig.engine.asked();
    let of = Fader::Strip("voice".into());
    let all = vec![
        Command::Fader { of, db: -6.5 },
        Command::Mute {
            of: Fader::Submaster("speech".into()),
            muted: true,
        },
        Command::Pan {
            strip: "voice".into(),
            pan: -0.5,
        },
    ];
    assert_eq!(
        asked,
        [("a finger".to_owned(), Command::AtOnce { all })],
        "one change for the sound"
    );
    // It stands there with the name of who did it, also once the engine says it.
    let by = |level| Some(Value::by(level, "a finger"));
    rig.engine.change(|_| {});
    let there = rig.at(VOICE, |now| now.fader == by(Level::Db(-6.5)));
    assert_eq!(there.pan, Some(Value::by(-0.5, "a finger")));
    // Somebody moves it here.
    rig.engine.change(voice(|voice| voice.fader_db = -90.0));
    let here = Some(Value::by(Level::Down, "smixer"));
    rig.at(VOICE, |now| now.fader == here);
    // All the way down is one place, however it is said.
    rig.set(&[(VOICE, db(-90.0))]).unwrap();
    rig.at(VOICE, |now| now.fader == by(Level::Down));
    rig.set(&[(VOICE, What::Fader(Level::Down))]).unwrap();
    assert_eq!(rig.moved("a finger"), [-6.5, -90.0, -90.0]);
}

#[test]
fn what_cannot_be_is_refused() {
    let rig = Rig::start("");
    let code = |writes: &[(&str, What)]| match rig.set(writes) {
        Err(NotDone::Refused(why)) => why.code,
        other => panic!("{other:?}"),
    };
    assert_eq!(code(&[(VOICE, db(6.5))]), Reason::OutOfRange);
    assert_eq!(code(&[("stream", db(0.0))]), Reason::Cannot);
    assert_eq!(code(&[(SPEECH, What::Pan(0.0))]), Reason::Cannot);
    assert_eq!(code(&[("strip:gone", db(0.0))]), Reason::NoSuchStrip);
    assert!(rig.engine.asked().is_empty());
    // The engine says why it does not do it.
    rig.engine.change(|now| now.power = false);
    let off = rig.until(|state| !state.mixer.ready);
    assert_eq!(off.mixer.because.unwrap(), "the mixer is switched off");
    assert_eq!(code(&[(VOICE, db(-3.0))]), Reason::Failed);
    rig.engine.change(|now| {
        now.power = true;
        now.problems = vec!["the device does not open".into()];
    });
    let broken = |state: &State| state.mixer.because.as_deref() == Some("the device does not open");
    assert!(!rig.until(broken).mixer.ready);
    let list = rig.until(|_| true).mixer.set_up.version;
    let ramp = rig.surface.ramp(list, "a scene", VOICE, Level::Down, 100);
    rig.runtime.block_on(ramp).unwrap_err();
    // One from before would hang up at what it does not know.
    rig.engine.change(|now| now.version = "0.30.9".into());
    rig.engine.cut();
    let old = |why: &str| why.contains("older than the page");
    rig.until(|state| state.mixer.because.as_deref().is_some_and(old));
    // Without the key nobody gets in.
    let (other, _live) = surface(&rig.runtime, &rig.server, "a-key-that-was-guessed");
    let mut seen = other.seen();
    let refused = rig.runtime.block_on(async {
        let is = |seen: &Seen| {
            seen.away
                .as_ref()
                .is_some_and(|why| why.contains("does not know the key"))
        };
        timeout(BOUND, seen.wait_for(is)).await.is_ok()
    });
    assert!(refused && other.seen().borrow().state.is_none());
}

#[test]
fn a_fader_goes_to_a_level_in_its_time() {
    let rig = Rig::start("");
    rig.ramp(Level::Db(-12.0), 300);
    let end = |end| move |now: &Now| now.ramp.as_ref().is_some_and(|ramp| ramp.end == end);
    let there = rig.at(VOICE, end(Some(End::Reached)));
    assert_eq!(there.fader, Some(Value::by(Level::Db(-12.0), "a scene")));
    let moved = rig.moved("ramps");
    assert!(moved.len() > 2, "{moved:?}");
    assert!(moved.is_sorted_by(|a, b| a > b), "{moved:?}");
    assert_eq!(moved.last(), Some(&-12.0));
    // Whoever takes the fader meanwhile has it: on a surface, and here.
    rig.ramp(Level::Down, 60_000);
    rig.at(VOICE, end(None));
    rig.set(&[(VOICE, db(-1.0))]).unwrap();
    let taken = rig.at(VOICE, end(Some(End::Ended("a finger".into()))));
    assert_eq!(taken.fader, Some(Value::by(Level::Db(-1.0), "a finger")));
    // One move is enough, also when a step of the ramp is on its way just then.
    for nth in 0..10 {
        rig.ramp(Level::Down, 60_000);
        rig.at(VOICE, end(None));
        std::thread::sleep(Duration::from_millis(40 + 4 * nth));
        rig.engine.change(voice(|voice| voice.fader_db = 3.0));
        rig.at(VOICE, end(Some(End::Ended("smixer".into()))));
        let here = Some(Value::by(Level::Db(3.0), "smixer"));
        rig.at(VOICE, |now| now.fader == here);
        rig.set(&[(VOICE, db(-1.0))]).unwrap();
    }
}

/// A mute that is undone long after it was asked for opens a microphone that
/// nobody expects.
#[test]
fn what_nobody_waits_for_is_not_done() {
    let rig = Rig::start("");
    rig.engine.change(|now| now.deaf = true);
    let none = |muted| {
        until("it is asked for in vain", || {
            match rig.set(&[(VOICE, What::Mute(muted))]) {
                Err(NotDone::NobodyKnows) => Some(()),
                // It was never sent: the connection is made anew.
                Err(NotDone::Away(_)) => None,
                other => panic!("{other:?}"),
            }
        });
    };
    // The engine got the first and says nothing. The second waits behind it.
    none(true);
    none(false);
    rig.engine.answer();
    until("something else is done", || {
        rig.set(&[(VOICE, db(-1.0))]).ok()
    });
    let asked = rig.engine.asked().into_iter();
    let all = asked.flat_map(|(_, command)| each(command));
    let mutes = all.filter(|command| matches!(command, Command::Mute { .. }));
    assert_eq!(mutes.count(), 1);
}

#[test]
fn a_surface_sees_the_levels() {
    let mut rig = Rig::start("");
    let sound = |peak, before, short_term| SoundValues {
        peak,
        before,
        loud: Loud {
            short_term,
            ..Loud::default()
        },
        ..SoundValues::default()
    };
    let values = Values {
        strips: vec![StripValues {
            sound: sound([-120.0; 2], Some([-20.0, -10.0]), Some(-21.5)),
            ..StripValues::default()
        }],
        submasters: vec![sound([-6.0, -120.0], None, None)],
        stream: StreamValues {
            sound: sound([-3.0, -4.0], None, Some(-14.0)),
            ..StreamValues::default()
        },
        ..Values::default()
    };
    rig.engine.change(|now| {
        now.values = values;
        let voice = now.state.strips.get_mut("voice").unwrap();
        (voice.fader_db, voice.muted) = (-2.0, true);
    });
    rig.surface.wish(Wishes {
        peaks: true,
        loudness: true,
        ..Wishes::default()
    });
    let silent = f32::NEG_INFINITY;
    let loud = |short| Loudness {
        short,
        voice: silent,
    };
    // What a mute holds back is seen.
    let peaks_are = [-22.0, -12.0, -6.0, silent, -3.0, -4.0];
    let loud_is = [loud(-21.5), loud(silent), loud(-14.0)];
    let list = rig.until(|_| true).mixer.set_up.version;
    let (mut peaks_came, mut loud_came) = (false, false);
    rig.runtime.block_on(async {
        while !(peaks_came && loud_came) {
            let live = timeout(Duration::from_secs(20), rig.live.recv()).await;
            match live.expect("waited in vain").unwrap() {
                Live::Frame(Frame::Peaks { set_up, peaks }) => {
                    assert_eq!(set_up, list);
                    peaks_came |= peaks == peaks_are;
                }
                Live::Frame(Frame::Loudness { places, .. }) => loud_came |= places == loud_is,
                _ => {}
            }
        }
    });
}

#[test]
fn without_an_engine_it_says_so() {
    let rig = Rig::start("");
    let list = rig.until(|_| true).mixer.set_up.version;
    rig.ramp(Level::Down, 60_000);
    // One that nobody here understands is none.
    rig.engine.change(|now| now.proto = PROTO + 1);
    rig.engine.cut();
    let gone = rig.until(|state| !state.mixer.ready);
    let why = "the engine does not run";
    assert_eq!(gone.mixer.because.unwrap(), why);
    assert_eq!(gone.mixer.set_up.version, list);
    // What was on its way does not go on when it is back.
    let failed = |end: &Option<End>| matches!(end, Some(End::Failed(_)));
    rig.at(VOICE, |now| {
        now.ramp.as_ref().is_some_and(|ramp| failed(&ramp.end))
    });
    rig.engine.change(|now| now.proto = PROTO);
    rig.until(|state| state.mixer.ready);
    // Another strip makes it another one.
    rig.engine.change(|now| {
        let mut other = now.desk.strips[0].clone();
        other.id = "other".into();
        let state = now.state.strips["voice"].clone();
        now.state.strips.insert("other".into(), state);
        now.desk.strips.push(other);
    });
    let more = rig.until(|state| state.strips.len() == 4);
    assert!(more.mixer.set_up.version > list);
    rig.at("strip:other", |now| now.fader.is_some());
}

#[test]
fn without_a_good_key_there_is_nothing() {
    let engine = Engine::start(0);
    let server = Server::start(engine.port, "");
    let runtime = Runtime::new().unwrap();
    let (surface, _live) = surface(&runtime, &server, GOOD);
    let mut seen = surface.seen();
    runtime.block_on(async {
        let is = |seen: &Seen| seen.away.as_ref().is_some_and(|why| why.contains("404"));
        timeout(BOUND, seen.wait_for(is)).await.unwrap().unwrap();
    });
    // One that could be guessed is none, and the server says so at its start.
    let folder = server.folder.path();
    std::fs::write(folder.join("key"), KEY).unwrap();
    let site = std::fs::read_to_string(folder.join("site.toml")).unwrap();
    std::fs::write(
        folder.join("other.toml"),
        site + "surface_key_file = \"key\"\n",
    )
    .unwrap();
    let started = crate::program()
        .args(["run", "--site"])
        .arg(folder.join("other.toml"))
        .arg("--data")
        .arg(folder.join("data"))
        .output()
        .unwrap();
    assert!(!started.status.success());
    let said = String::from_utf8_lossy(&started.stderr).into_owned()
        + &String::from_utf8_lossy(&started.stdout);
    assert!(
        said.contains("the key of the surfaces: a key has"),
        "{said}"
    );
}
