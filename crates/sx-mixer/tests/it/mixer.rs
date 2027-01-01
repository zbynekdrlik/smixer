use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread::JoinHandle;
use std::time::Duration;

use iem_engine_proto::write_frame;
use sx_mixer::SiteFile;
use sx_mixer::desk::{End, Mixer, Options};
use sx_proto::{
    ChainState, Command, DeviceState, Fader, FromEngine, Health, InsertId, PROTO, Place, Silenced,
    SourceId, StripValues, ToEngine,
};

use crate::client::Client;
use crate::stage::{PLAYED, RATE, Stage};
use crate::{hold, unique, until, write_site};

/// The engine in a thread of the test.
pub struct Engine {
    pub address: SocketAddr,
    end: End,
    thread: Option<JoinHandle<()>>,
}

impl Engine {
    pub fn start(site: &Path, data: &Path) -> Self {
        let options = Options {
            data: data.to_path_buf(),
            port: 0,
            application: env!("CARGO_BIN_EXE_smixer-engine").into(),
        };
        let mixer = Mixer::open(SiteFile::read(site).unwrap(), &options).unwrap();
        Self {
            address: mixer.address(),
            end: mixer.end(),
            thread: Some(std::thread::spawn(move || mixer.run())),
        }
    }

    pub fn stop(mut self) {
        self.end.end();
        self.thread.take().unwrap().join().unwrap();
    }
}

/// The plug-ins of a test that failed would be in the way of those after it.
impl Drop for Engine {
    fn drop(&mut self) {
        self.end.end();
        let thread = self.thread.take();
        thread.map(JoinHandle::join);
    }
}

pub fn voice() -> Fader {
    Fader::Strip("voice".into())
}

pub fn open(of: Fader) -> Command {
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
    let mut client = Client::listening(engine.address);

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
    let wrong = |problem: &&String| {
        !(problem.contains("in the last minute") || problem.contains("within a minute"))
    };
    assert_eq!(status.problems.iter().find(wrong), None);
    let dante = status.dante.unwrap();
    assert_eq!((dante.state, dante.name), (DeviceState::Running, mixer));
    assert!(dante.clock);
    // The device is given 40 ms, and says so.
    assert_eq!(dante.in_hand_us, 40_000);
    // A thread never wakes in the very microsecond.
    assert!(dante.behind_us > 0);
    // The faders stand 250 ms before the stream: the 40 ms, the limiter's 1.5
    // and what is held. The rest waits before them, after the network's part.
    let held = status.held_ms[0];
    assert!((held - 208.5).abs() < 1e-6, "{held} ms");
    let wait = status.waits_ms[0][0];
    assert!((90.0..250.0).contains(&wait), "{wait} ms");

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
    // The levels told come to say the same; those of before are still on their way.
    let expected = 20.0 * (PLAYED / 10.0).log10();
    client.wait(|message| match message {
        FromEngine::Values(values) => {
            let told = f64::from(values.stream.sound.peak[0]);
            ((told - expected).abs() < 0.2).then_some(())
        }
        _ => None,
    });

    // Whoever listens to the headphones over the port hears it too: an impulse
    // every now and then, and nothing in between.
    let mut ear = Client::connect(engine.address);
    let hear = ToEngine::Hear {
        proto: PROTO,
        who: "ear".into(),
    };
    write_frame(&mut ear.stream, &hear).unwrap();
    assert!(matches!(ear.read().unwrap(), FromEngine::Hello { .. }));
    let mut next = 0;
    let mut loud = || {
        let (header, sound) = ear.hear();
        assert_eq!((header.channels, header.frames), (2, 960));
        // None is left out.
        assert!(
            next == 0 || header.seq == next,
            "{} after {next}",
            header.seq
        );
        next = header.seq + 1;
        sound.iter().any(|x| x.abs() > 1e-3)
    };
    until("an impulse", &mut loud);
    until("silence", || !loud());
    until("another impulse", &mut loud);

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
    let mut client = Client::listening(engine.address);
    client.wait(|message| matches!(message, FromEngine::State(_)).then_some(()));
    let state = client.state.unwrap();
    let voice = &state.strips["voice"];
    assert_eq!((voice.fader_db, voice.muted), (-20.0, false));
    assert!(!state.submasters["speech"].muted);
    engine.stop();
    stage.stop();
}

#[test]
fn the_group_of_those_who_speak_is_led_and_that_can_be_switched_off() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let (mixer, stage) = (unique("mixer"), unique("stage"));
    let site = write_site(folder.path(), &mixer, &stage, "");
    let stage = Stage::start(folder.path(), &stage, &mixer);
    let data = folder.path().join("data");
    let engine = Engine::start(&site, &data);
    let mut client = Client::listening(engine.address);
    let ready = |client: &mut Client| {
        client.status(|status| {
            let dante = status.dante.as_ref();
            dante.is_some_and(|d| d.receive[0].receiving)
        });
    };
    ready(&mut client);
    stage.hum(0.02);
    client.ask(open(voice())).unwrap();
    client.ask(open(Fader::Submaster("speech".into()))).unwrap();
    // How loud the group comes to its devices, once its lead is so much.
    let input = |client: &mut Client, lead_db: Option<f32>| {
        let mut steady = 0;
        client.wait(|message| match message {
            FromEngine::Values(values) => {
                let loud = values.submasters[0].input.short_term?;
                steady = if values.leads_db.first().copied() == lead_db {
                    steady + 1
                } else {
                    0
                };
                // Four seconds later nothing of before is in it.
                (steady > 60).then_some(loud)
            }
            _ => None,
        })
    };
    let before = input(&mut client, None);
    let lead = |client: &mut Client, submaster: &str, db| {
        let word = ToEngine::Lead {
            submaster: submaster.into(),
            db,
        };
        write_frame(&mut client.stream, &word).unwrap();
    };
    lead(&mut client, "speech", 8.0);
    // What cannot be does no harm.
    lead(&mut client, "speech", 12.5);
    lead(&mut client, "nowhere", 1.0);
    let led = input(&mut client, Some(8.0));
    assert!((led - before - 8.0).abs() < 0.3, "{before} {led}");
    let hold = |on| Command::Hold {
        submaster: "speech".into(),
        on,
    };
    client.ask(hold(false)).unwrap();
    engine.stop();

    // A new run knows that it is off, and nothing of what it was.
    let engine = Engine::start(&site, &data);
    let mut client = Client::listening(engine.address);
    client.wait(|message| matches!(message, FromEngine::State(_)).then_some(()));
    let is_off = |client: &Client| client.state.as_ref().unwrap().submasters["speech"].by_hand;
    assert!(is_off(&client));
    ready(&mut client);
    client.ask(hold(true)).unwrap();
    assert!(!is_off(&client));
    let again = input(&mut client, None);
    assert!((again - before).abs() < 0.3, "{before} {again}");
    engine.stop();
    stage.stop();
}

#[test]
fn a_changed_microphone_is_brought_back_and_somebody_is_told_to_look_at_it() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let (mixer, stage) = (unique("mixer"), unique("stage"));
    let site = write_site(folder.path(), &mixer, &stage, "");
    let stage = Stage::start(folder.path(), &stage, &mixer);
    let engine = Engine::start(&site, &folder.path().join("data"));
    let mut client = Client::listening(engine.address);
    client.status(|status| {
        let dante = status.dante.as_ref();
        dante.is_some_and(|d| d.receive[0].receiving)
    });
    // Some 14 dB softer than its devices want it: too soft to be taken for its
    // own sound.
    stage.hum(0.02);
    for command in [
        open(voice()),
        open(Fader::Submaster("speech".into())),
        Command::Point {
            of: voice(),
            lufs: Some(-20.0),
        },
        Command::Auto {
            strip: "voice".into(),
            on: true,
        },
    ] {
        client.ask(command).unwrap();
    }
    let voice = |client: &mut Client, good: fn(&StripValues) -> bool| {
        client.wait(|message| match message {
            FromEngine::Values(values) => {
                let strip = values.strips.into_iter().next().unwrap();
                good(&strip).then_some(strip)
            }
            _ => None,
        })
    };
    let strip = voice(&mut client, |strip| strip.sound.input.voice.is_some());
    assert_eq!((strip.auto_db, strip.alone), (0.0, false));
    // A source that is nowhere does no harm.
    let source = |id: &str| SourceId {
        strip: "voice".into(),
        source: id.into(),
    };
    let alone = ToEngine::Alone {
        sources: vec![source("cable"), source("wire")],
    };
    let status = until_told(&mut client, &alone, |status| {
        status.problems.iter().any(|it| it.starts_with("AUTO adds"))
    });
    assert_eq!(status.health, Health::Warn);
    assert_eq!(status.cut, [[false]]);
    let strip = voice(&mut client, |strip| strip.alone);
    assert!((6.0..=15.0).contains(&strip.auto_db), "{}", strip.auto_db);
    // Nobody speaks into it alone any more: what it was given stays.
    let nobody = ToEngine::Alone {
        sources: Vec::new(),
    };
    write_frame(&mut client.stream, &nobody).unwrap();
    let strip = voice(&mut client, |strip| !strip.alone);
    assert!(strip.auto_db > 6.0, "{}", strip.auto_db);

    // The sound is cut off at its source.
    stage.hum(2.0);
    let status = client.status(|status| status.cut == [[true]]);
    let said = "Voice (Cable) comes too loud and is cut off";
    assert!(status.problems.iter().any(|it| it.starts_with(said)));
    engine.stop();
    stage.stop();
}

#[test]
fn a_strip_is_heard_only_while_somebody_says_that_it_may_be() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let (mixer, stage) = (unique("mixer"), unique("stage"));
    let guard = "silent_while = { at = \"camera:8893\", service = \"talk\", says = \"they talk\" }";
    let site = write_site(folder.path(), &mixer, &stage, guard);
    let stage = Stage::start(folder.path(), &stage, &mixer);
    let engine = Engine::start(&site, &folder.path().join("data"));
    let mut client = Client::listening(engine.address);
    let desk = client.wait(|message| match message {
        FromEngine::Desk(desk) => Some(desk),
        _ => None,
    });
    let service = desk.strips[0].silent_while.as_ref().unwrap();
    assert_eq!((&*service.at, &*service.service), ("camera:8893", "talk"));
    // While it starts it takes no orders.
    client.status(|status| {
        let dante = status.dante.as_ref();
        dante.is_some_and(|d| d.receive[0].receiving)
    });
    client.ask(open(voice())).unwrap();
    client.ask(open(Fader::Submaster("speech".into()))).unwrap();
    // Nobody has said anything yet, and it says so.
    let why = |status: &sx_proto::Status| status.silenced.get("voice").copied();
    let unknown = "Voice is open and silent: nobody knows whether talk runs at camera:8893";
    client.status(|status| {
        why(status) == Some(Silenced::Unknown)
            && status.problems.iter().any(|problem| problem == unknown)
    });
    assert!(stage.silent(), "nobody knows whether it may be heard");

    // Its word holds only for a while: it is said again and again.
    let mut line = client.stream.try_clone().unwrap();
    let (runs, end) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let (says, ends) = (Arc::clone(&runs), Arc::clone(&end));
    let server = std::thread::spawn(move || {
        while !ends.load(Relaxed) {
            let word = ToEngine::Service {
                strip: "voice".into(),
                runs: says.load(Relaxed),
            };
            write_frame(&mut line, &word).unwrap();
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    client.status(|status| status.silenced.is_empty());
    stage.next();
    runs.store(true, Relaxed);
    client.status(|status| why(status) == Some(Silenced::Runs));
    // What was already behind its fader is still heard.
    std::thread::sleep(Duration::from_secs(1));
    assert!(stage.silent(), "it runs");
    // The mute is as somebody set it.
    let state = client.state.clone().unwrap();
    assert!(!state.strips["voice"].muted);
    runs.store(false, Relaxed);
    client.status(|status| status.silenced.is_empty());
    stage.next();

    // Whoever says so is gone.
    end.store(true, Relaxed);
    server.join().unwrap();
    client.status(|status| why(status) == Some(Silenced::Unknown));
    std::thread::sleep(Duration::from_secs(1));
    assert!(stage.silent(), "nobody knows any more");
    engine.stop();
    stage.stop();
}

/// Says `word` once a second, as the server does, until a status is `good`.
fn until_told(
    client: &mut Client,
    word: &ToEngine,
    good: impl Fn(&sx_proto::Status) -> bool,
) -> sx_proto::Status {
    let started = std::time::Instant::now();
    loop {
        assert!(started.elapsed() < crate::BOUND, "it never came");
        write_frame(&mut client.stream, word).unwrap();
        // The status comes once a second.
        let status = client.status(|_| true);
        if good(&status) {
            return status;
        }
    }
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
    let mut client = Client::listening(engine.address);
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
    let switch = |nth, on| Command::Plugins {
        insert: insert(nth),
        on,
    };
    let refused = client.ask(switch(1, false)).unwrap_err();
    assert!(refused.contains("no plug-ins"), "{refused}");
    // Taken out, they are missed by nobody.
    client.ask(switch(0, false)).unwrap();
    client.status(|status| status.chains[0].state == ChainState::Off);
    client.ask(switch(0, true)).unwrap();
    client.status(|status| status.chains[0].state == ChainState::Failed);
    let window = Command::Window {
        insert: insert(0),
        plugin: 0,
        open: true,
        looks: false,
    };
    let refused = client.ask(window).unwrap_err();
    assert!(refused.contains("do not run"), "{refused}");

    client.ask(open(voice())).unwrap();
    client.ask(open(Fader::Submaster("speech".into()))).unwrap();
    stage.next();
    let [left, _] = stage.next();
    assert_eq!(left.1, RATE / 2, "still in its place in time");
    engine.stop();
    stage.stop();
}

#[test]
fn plug_ins_that_did_not_start_are_tried_again_until_they_do() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let data = folder.path().join("data");
    let (mixer, stage) = (unique("late-mixer"), unique("late-stage"));
    let settings = astack_testplug::Settings {
        gain: 0.5,
        delay: 6_144,
        ..astack_testplug::Settings::default()
    };
    std::fs::write(folder.path().join("half"), settings.to_state()).unwrap();
    let insert = "[[mixer.strip.insert]]\nkind = \"plugins\"\n\
                  [[mixer.strip.insert.plugin]]\nfile = \"astack-testplug.vst3\"\nsettings = \"half\"";
    let site = write_site(folder.path(), &mixer, &stage, insert);
    let stage = Stage::start(folder.path(), &stage, &mixer);
    let engine = Engine::start(&site, &data);
    let mut client = Client::listening(engine.address);
    client.status(|status| {
        let failed = (status.chains.first()).is_some_and(|c| c.state == ChainState::Failed);
        failed && (status.dante.as_ref()).is_some_and(|d| d.receive[0].receiving)
    });
    client.ask(open(voice())).unwrap();
    client.ask(open(Fader::Submaster("speech".into()))).unwrap();
    stage.next();
    let [left, _] = stage.next();
    assert!((left.2 / PLAYED - 1.0).abs() < 0.001, "{left:?}");

    // What was missing at the start comes: nobody has to switch anything.
    astack_testplug::install(folder.path()).unwrap();
    client.status(|status| status.chains[0].state == ChainState::Running);
    crate::until("the plug-ins are heard", || {
        let [left, right] = stage.next();
        // On their way in they take the sound out for a moment, and then every
        // sound is in its place again.
        let heard = (left.2 / (PLAYED * 0.5) - 1.0).abs() < 0.001;
        heard && (left.1, right.1) == (RATE / 2, RATE / 2)
    });
    engine.stop();
    stage.stop();
}

/// The processes that `parent` has started from the engine's program, as Windows
/// itself says it: the number of each, and its processors, one bit each, with its
/// priority.
#[cfg(windows)]
pub fn processes_with_plug_ins(parent: u32) -> Vec<(String, String)> {
    let ask = format!(
        "Get-CimInstance Win32_Process -Filter \"ParentProcessId={parent} AND Name='smixer-engine.exe'\" | \
         ForEach-Object {{ $p = Get-Process -Id $_.ProcessId; \
         \"$($p.Id) $($p.ProcessorAffinity) $($p.PriorityClass)\" }}"
    );
    let told = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-Command", &ask])
        .output()
        .unwrap();
    assert!(told.status.success(), "{told:?}");
    let told = String::from_utf8_lossy(&told.stdout).into_owned();
    let told = told.lines().filter_map(|line| line.trim().split_once(' '));
    let mut told: Vec<_> = told.map(|(id, at)| (id.into(), at.into())).collect();
    told.sort();
    told
}

/// The site of a voice with the test plug-in, and `more` at its end.
fn with_plug_in(folder: &Path, name: &str, more: &str) -> PathBuf {
    astack_testplug::install(folder).unwrap();
    let insert = "[[mixer.strip.insert]]\nkind = \"plugins\"\n\
                  [[mixer.strip.insert.plugin]]\nfile = \"astack-testplug.vst3\"";
    let names = [name, &format!("{name}-stage")].map(unique);
    let site = write_site(folder, &names[0], &names[1], insert);
    let text = std::fs::read_to_string(&site).unwrap();
    std::fs::write(&site, format!("{text}\n{more}\n")).unwrap();
    site
}

/// Under Wine plug-ins take long to load, the first ones most.
#[cfg(target_os = "linux")]
#[test]
fn plug_ins_that_load_for_long_come_in_when_they_are_there() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let script = "until [ -e go ]; do sleep 0.05; done; exec \"$0\"";
    let script = script.replace("go", folder.path().join("go").to_str().unwrap());
    let rack = ["bash", "-c", &script, env!("CARGO_BIN_EXE_smixer-engine")];
    let more = format!("[computer]\nrack = {rack:?}");
    let site = with_plug_in(folder.path(), "rack", &more);
    let engine = Engine::start(&site, &folder.path().join("data"));
    let mut client = Client::listening(engine.address);
    let is = |state| {
        move |status: &sx_proto::Status| status.chains.iter().any(|chain| chain.state == state)
    };
    client.status(is(ChainState::Starting));
    std::fs::write(folder.path().join("go"), "").unwrap();
    client.status(is(ChainState::Running));
    engine.stop();
}

#[cfg(windows)]
#[test]
fn the_plug_ins_run_where_the_site_says() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let more = "[computer]\nplugins = { processors = [0], priority = \"below normal\" }";
    let site = with_plug_in(folder.path(), "room", more);
    let engine = Engine::start(&site, &folder.path().join("data"));
    let mut client = Client::listening(engine.address);
    client.status(|status| (status.chains.iter()).any(|c| c.state == ChainState::Running));
    let processes = processes_with_plug_ins(std::process::id());
    assert!(
        matches!(&processes[..], [(_, at)] if at == "1 BelowNormal"),
        "{processes:?}"
    );
    engine.stop();
}

/// Whoever watches over the devices asks the engine's own what the stream
/// lacked: here the plug-ins, whose process dies.
#[cfg(unix)]
#[test]
fn what_the_stream_lacks_can_be_asked_for_on_the_network() {
    use std::net::Ipv4Addr;

    use dstack::info::client::{loss_figures, unicast_socket};

    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    astack_testplug::install(folder.path()).unwrap();
    let insert = "[[mixer.strip.insert]]\nkind = \"plugins\"\n\
                  [[mixer.strip.insert.plugin]]\nfile = \"astack-testplug.vst3\"";
    let names = (unique("lacks-mixer"), unique("lacks-stage"));
    // The stage stays away: its device would answer too.
    let site = write_site(folder.path(), &names.0, &names.1, insert);
    let engine = Engine::start(&site, &folder.path().join("data"));
    let mut client = Client::listening(engine.address);
    client.status(|status| (status.chains.iter()).any(|c| c.state == ChainState::Running));
    let socket = unicast_socket(Ipv4Addr::LOCALHOST).unwrap();
    let told = || {
        let figures = loss_figures(&socket, Ipv4Addr::LOCALHOST, None, crate::BOUND);
        let app = figures.unwrap().app;
        app.map(|app| app.startup_missed + app.missed + app.late)
    };
    client.ask(open(voice())).unwrap();
    client.ask(open(Fader::Submaster("speech".into()))).unwrap();
    until("it says something", || told().is_some());
    let (before, dry) = (told().unwrap(), client.status(|_| true).chains[0].dry);
    let killed = std::process::Command::new("kill")
        .arg("-9")
        .args(crate::compare::processes())
        .status();
    assert!(killed.unwrap().success());
    let status = client.status(|now| now.chains[0].restarts == 1 && now.chains[0].dry > dry);
    let lacked = status.chains[0].dry - dry;
    until("it is told", || told().unwrap() >= before + lacked);
    engine.stop();
}

/// Waits until the stream has the impulse at this level, always in its place in
/// time. On a busy computer the plug-ins may be late, and the dry sound is heard
/// instead for a moment.
pub fn hears(stage: &Stage, level: f64) {
    until("the level is heard", || {
        let [left, right] = stage.next();
        assert_eq!((left.1, right.1), (RATE / 2, RATE / 2));
        (left.2 / level - 1.0).abs() < 0.001
    });
}

#[test]
fn plug_ins_are_heard_at_the_same_moment_and_can_be_taken_out() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let data = folder.path().join("data");
    let (mixer, stage) = (unique("wet-mixer"), unique("wet-stage"));
    astack_testplug::install(folder.path()).unwrap();
    let settings = astack_testplug::Settings {
        gain: 0.5,
        delay: 6_144,
        ..astack_testplug::Settings::default()
    };
    std::fs::write(folder.path().join("half"), settings.to_state()).unwrap();
    // Its files are beside the site file.
    let insert = "[[mixer.strip.insert]]\nkind = \"plugins\"\n\
                  [[mixer.strip.insert.plugin]]\nfile = \"astack-testplug.vst3\"\nsettings = \"half\"";
    let site = write_site(folder.path(), &mixer, &stage, insert);
    let stage = Stage::start(folder.path(), &stage, &mixer);
    let engine = Engine::start(&site, &data);
    let mut client = Client::listening(engine.address);
    let status = client.status(|status| {
        let dante = status.dante.as_ref();
        dante.is_some_and(|d| d.receive[0].receiving) && !status.waits_ms.is_empty()
    });
    let chain = &status.chains[0];
    assert_eq!((chain.state, &chain.problem), (ChainState::Running, &None));
    // Four quanta of 1024 frames and its own delay.
    let ms = (4 * 1_024 + 6_144) as f64 / 96.0;
    assert!((chain.latency_ms - ms).abs() < 1e-9, "{chain:?}");

    client.ask(open(voice())).unwrap();
    client.ask(open(Fader::Submaster("speech".into()))).unwrap();
    let heard = |level| hears(&stage, level);
    heard(PLAYED * 0.5);
    let switch = |on| Command::Plugins {
        insert: InsertId {
            at: Place::Strip("voice".into()),
            nth: 0,
        },
        on,
    };
    client.ask(switch(false)).unwrap();
    heard(PLAYED);
    let status = client.status(|status| status.chains[0].state == ChainState::Off);
    let off = "the plug-ins of the strip \"voice\" are switched off";
    assert!(status.problems.iter().any(|p| p == off), "{status:?}");
    engine.stop();

    // They stay out over a restart, and come back when they are asked to.
    let engine = Engine::start(&site, &data);
    let mut client = Client::listening(engine.address);
    client.status(|status| (status.chains.first()).is_some_and(|c| c.state == ChainState::Off));
    heard(PLAYED);
    client.ask(switch(true)).unwrap();
    heard(PLAYED * 0.5);
    // A plug-in without a window says so, and nothing else stops for it.
    let window = |plugin| Command::Window {
        insert: InsertId {
            at: Place::Strip("voice".into()),
            nth: 0,
        },
        plugin,
        open: true,
        looks: false,
    };
    client.ask(window(0)).unwrap_err();
    client.ask(window(7)).unwrap_err();
    engine.stop();
    stage.stop();
}
