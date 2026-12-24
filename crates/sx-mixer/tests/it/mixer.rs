use std::net::SocketAddr;
use std::path::Path;
use std::thread::JoinHandle;

use sx_mixer::SiteFile;
use sx_mixer::desk::{End, Mixer, Options};
use sx_proto::{ChainState, Command, DeviceState, Fader, FromEngine, Health, InsertId, Place};

use crate::client::Client;
use crate::stage::{PLAYED, RATE, Stage};
use crate::{hold, unique, write_site};

/// The engine in a thread of the test.
struct Engine {
    address: SocketAddr,
    end: End,
    thread: JoinHandle<()>,
}

impl Engine {
    fn start(site: &Path, data: &Path) -> Self {
        let options = Options {
            data: data.to_path_buf(),
            port: 0,
            application: env!("CARGO_BIN_EXE_smixer-engine").into(),
        };
        let mixer = Mixer::open(SiteFile::read(site).unwrap(), &options).unwrap();
        Self {
            address: mixer.address(),
            end: mixer.end(),
            thread: std::thread::spawn(move || mixer.run()),
        }
    }

    fn stop(self) {
        self.end.end();
        self.thread.join().unwrap();
    }
}

fn voice() -> Fader {
    Fader::Strip("voice".into())
}

fn open(of: Fader) -> Command {
    Command::Mute { of, muted: false }
}

#[test]
fn a_voice_is_heard_in_the_stream_when_and_as_loud_as_it_was_set() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let data = folder.path().join("data");
    let (mixer, stage) = (unique("mixer"), unique("stage"));
    let site = write_site(folder.path(), &mixer, &stage, "");
    let stage = Stage::start(folder.path(), &stage, &mixer);
    let engine = Engine::start(&site, &data);
    let mut client = Client::greeted(engine.address);

    // Who connects is told everything at once.
    let desk = client.wait(|message| match message {
        FromEngine::Desk(desk) => Some(desk),
        _ => None,
    });
    assert_eq!((desk.rate, desk.total_ms), (96_000, 500.0));
    assert_eq!(desk.strips[0].sources[0].channels, ["Voice"]);
    let status = client.status(|status| {
        let dante = status.dante.as_ref();
        dante.is_some_and(|d| d.receive[0].receiving) && !status.waits_ms.is_empty()
    });
    // Nothing is wrong, but that a busy computer may keep the sound waiting.
    let wrong = |problem: &&String| !problem.contains("in the last minute");
    assert_eq!(status.problems.iter().find(wrong), None);
    let dante = status.dante.unwrap();
    assert_eq!((dante.state, dante.name), (DeviceState::Running, mixer));
    assert!(dante.clock);
    // What is left of the 500 ms after the network's part.
    let wait = status.waits_ms[0][0];
    assert!((300.0..460.0).contains(&wait), "{wait} ms");

    assert!(
        stage.silent(),
        "everything is muted until somebody opens it"
    );
    client.ask(open(voice())).unwrap();
    client.ask(open(Fader::Submaster("speech".into()))).unwrap();
    // Exactly half a second after it was played, on both sides as loud as it
    // came: the middle takes nothing off, as in Live.
    let near = |heard: f64, level: f64| (heard / level - 1.0).abs() < 0.001;
    // The faders open within hundredths of a second, before the next impulse.
    stage.next();
    let [left, right] = stage.next();
    assert_eq!((left.1, right.1), (RATE / 2, RATE / 2));
    assert!(near(left.2, PLAYED), "{left:?}");
    assert!(near(right.2, PLAYED), "{right:?}");

    client
        .ask(Command::Fader {
            of: voice(),
            db: -20.0,
        })
        .unwrap();
    stage.next();
    let [left, _] = stage.next();
    assert!(near(left.2, PLAYED / 10.0), "{left:?}");
    assert_eq!(left.1, RATE / 2);
    let peak = client.wait(|message| match message {
        FromEngine::Values(values) => (values.stream.sound.peak[0] > -60.0).then_some(values),
        _ => None,
    });
    let expected = 20.0 * (PLAYED / 10.0).log10();
    assert!((f64::from(peak.stream.sound.peak[0]) - expected).abs() < 0.2);

    // Switched off, and on again: as it was.
    client.ask(Command::Power { on: false }).unwrap();
    let off = client.status(|status| status.dante.is_none());
    assert!(!off.power);
    let refused = client.ask(open(voice())).unwrap_err();
    assert!(refused.contains("switched off"), "{refused}");
    client.ask(Command::Power { on: true }).unwrap();
    client.status(|status| {
        status
            .dante
            .as_ref()
            .is_some_and(|d| d.receive[0].receiving)
    });
    stage.next();
    let [left, _] = stage.next();
    assert!(near(left.2, PLAYED / 10.0), "{left:?}");
    assert_eq!(left.1, RATE / 2);
    engine.stop();

    // A new run has everything that was set.
    let engine = Engine::start(&site, &data);
    let mut client = Client::greeted(engine.address);
    client.wait(|message| matches!(message, FromEngine::State(_)).then_some(()));
    let state = client.state.unwrap();
    let voice = &state.strips["voice"];
    assert_eq!((voice.fader_db, voice.muted), (-20.0, false));
    assert!(!state.submasters["speech"].muted);
    engine.stop();
    stage.stop();
}

#[test]
fn plug_ins_that_do_not_start_are_told_and_the_sound_goes_past_them() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let data = folder.path().join("data");
    let (mixer, stage) = (unique("dry-mixer"), unique("dry-stage"));
    let insert = "[[mixer.strip.insert]]\nkind = \"plugins\"\n\
                  [[mixer.strip.insert.plugin]]\nfile = \"No such.vst3\"";
    let site = write_site(folder.path(), &mixer, &stage, insert);
    let stage = Stage::start(folder.path(), &stage, &mixer);
    let engine = Engine::start(&site, &data);
    let mut client = Client::greeted(engine.address);
    let status = client.status(|status| {
        let dante = status.dante.as_ref();
        dante.is_some_and(|d| d.receive[0].receiving)
    });
    assert_eq!(status.health, Health::Bad);
    let told = "the plug-ins of the strip \"voice\" do not run, the sound goes past them";
    let mut problems = status.problems.iter();
    assert!(problems.any(|p| p.starts_with(told)), "{status:?}");
    assert_eq!(status.chains.len(), 1);
    assert_eq!(status.chains[0].state, ChainState::Failed);
    let insert = |nth| InsertId {
        at: Place::Strip("voice".into()),
        nth,
    };
    let off = |nth| Command::Plugins {
        insert: insert(nth),
        on: false,
    };
    assert!(client.ask(off(0)).unwrap_err().contains("did not start"));
    assert!(client.ask(off(1)).unwrap_err().contains("no plug-ins"));

    client.ask(open(voice())).unwrap();
    client.ask(open(Fader::Submaster("speech".into()))).unwrap();
    stage.next();
    let [left, _] = stage.next();
    assert_eq!(left.1, RATE / 2, "still in its place in time");
    engine.stop();
    stage.stop();
}
