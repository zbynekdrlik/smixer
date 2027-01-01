//! What was saved beside what is set now.

use std::path::PathBuf;
use std::time::Duration;

#[cfg(unix)]
use sx_proto::ChainState;
use sx_proto::{Command, Fader};

use crate::client::Client;
use crate::mixer::{Engine, hears, open, voice};
use crate::stage::{PLAYED, Stage};
use crate::{hold, unique, until, write_site};

const HALF: &str = "[[mixer.strip.insert]]\nkind = \"plugins\"\n\
                    [[mixer.strip.insert.plugin]]\nfile = \"astack-testplug.vst3\"\nsettings = \"half\"\n";
pub const NOTHING_SET: &str = "[[mixer.strip.insert]]\nkind = \"plugins\"\n\
                           [[mixer.strip.insert.plugin]]\nfile = \"astack-testplug.vst3\"\n";

/// The plug-in with the settings `limits` lets no more in than this.
pub const LIMIT: f64 = 0.05;

fn settings(gain: f64) -> Vec<u8> {
    astack_testplug::Settings {
        gain,
        delay: 6_144,
        ..astack_testplug::Settings::default()
    }
    .to_state()
}

pub fn trim(db: f64) -> Command {
    Command::Trim {
        strip: "voice".into(),
        source: "cable".into(),
        db,
    }
}

pub fn compare(saved: bool) -> Command {
    Command::Compare { saved }
}

/// The voice alone, open, with inserts of our own choice.
pub struct Set {
    pub folder: tempfile::TempDir,
    site: PathBuf,
    pub stage: Stage,
    engine: Engine,
    pub client: Client,
}

impl Set {
    pub fn start(name: &str, insert: &str) -> Self {
        // So that those that are counted are its own.
        until("those of the test before have ended", || {
            processes().is_empty()
        });
        let folder = tempfile::tempdir().unwrap();
        let (mixer, stage) = (
            unique(&format!("{name}-mixer")),
            unique(&format!("{name}-stage")),
        );
        astack_testplug::install(folder.path()).unwrap();
        std::fs::write(folder.path().join("half"), settings(0.5)).unwrap();
        let (cut, gain) = astack_testplug::LEARNED;
        let learned = astack_testplug::Settings {
            cut,
            gain,
            ..astack_testplug::Settings::default()
        };
        std::fs::write(folder.path().join("learned"), learned.to_state()).unwrap();
        let limits = astack_testplug::Settings {
            most: LIMIT,
            ..astack_testplug::Settings::default()
        };
        std::fs::write(folder.path().join("limits"), limits.to_state()).unwrap();
        let site = write_site(folder.path(), &mixer, &stage, insert);
        let stage = Stage::start(folder.path(), &stage, &mixer);
        let (engine, mut client) = Self::engine(&site, &folder);
        client.ask(open(voice())).unwrap();
        client.ask(open(Fader::Submaster("speech".into()))).unwrap();
        Self {
            folder,
            site,
            stage,
            engine,
            client,
        }
    }

    fn engine(site: &std::path::Path, folder: &tempfile::TempDir) -> (Engine, Client) {
        let engine = Engine::start(site, &folder.path().join("data"));
        let mut client = Client::listening(engine.address);
        client.status(|status| !status.waits_ms.is_empty());
        (engine, client)
    }

    /// What was written last, as it ends.
    pub fn end(self) -> String {
        self.engine.stop();
        self.stage.stop();
        std::fs::read_to_string(self.folder.path().join("data/state.json")).unwrap()
    }

    /// Stops the engine, does `what` with the settings kept of the only plug-in,
    /// and starts it again.
    fn again(self, what: impl FnOnce(PathBuf)) -> Self {
        self.again_with(0.5, what)
    }

    /// The same, when the saved settings have this gain.
    fn again_with(self, gain: f64, what: impl FnOnce(PathBuf)) -> Self {
        self.engine.stop();
        let kept = std::fs::read_dir(self.folder.path().join("data/plugins")).unwrap();
        let kept = kept.map(|file| file.unwrap().path());
        let is_saved = |file: &PathBuf| file.extension().unwrap() == "saved";
        let kept: Vec<_> = kept.filter(is_saved).collect();
        let [saved] = &kept[..] else {
            panic!("they are saved once: {kept:?}");
        };
        assert_eq!(std::fs::read(saved).unwrap(), settings(gain));
        let name = saved.file_name().unwrap().to_str().unwrap();
        let (chain, _) = name.split_once('.').unwrap();
        what(saved.with_file_name(format!("{chain}.state")));
        let (engine, client) = Self::engine(&self.site, &self.folder);
        Self {
            engine,
            client,
            ..self
        }
    }

    pub fn stop(self) {
        self.engine.stop();
        self.stage.stop();
    }
}

/// Waits until the tuning is told so: whether the saved one is heard, and
/// whether they differ.
fn tuning(client: &mut Client, saved: bool, differs: bool) {
    client.status(|status| {
        let tuning = status.tuning.clone().unwrap();
        assert!(!tuning.is_coming || !tuning.is_saved);
        (tuning.saved_at.is_some(), tuning.is_saved, tuning.differs) == (true, saved, differs)
    });
}

/// The processes this one has started for plug-ins.
#[cfg(unix)]
pub fn processes() -> Vec<String> {
    let me = std::process::id().to_string();
    let all = std::fs::read_dir("/proc").unwrap().flatten();
    let all = all.filter_map(|process| {
        let process = process.file_name().into_string().ok()?;
        let stat = std::fs::read_to_string(format!("/proc/{process}/stat")).ok()?;
        let mut fields = stat.rsplit(')').next()?.split_whitespace();
        let (state, parent) = (fields.next()?, fields.next()?);
        (parent == me && state != "Z").then_some(process)
    });
    all.collect()
}

#[cfg(windows)]
pub fn processes() -> Vec<String> {
    let processes = crate::mixer::processes_with_plug_ins(std::process::id());
    processes.into_iter().map(|(id, _)| id).collect()
}

#[test]
fn a_saved_tuning_is_heard_beside_the_one_of_now_and_can_take_its_place() {
    let _one = hold();
    let mut set = Set::start("both", HALF);
    let client = &mut set.client;
    client.ask(compare(true)).unwrap_err();
    client.ask(Command::UseSaved).unwrap_err();
    client.ask(trim(-6.0)).unwrap();
    client.ask(Command::SaveTuning).unwrap();
    tuning(client, false, false);
    client.ask(trim(0.0)).unwrap();
    tuning(client, false, true);
    client.ask(trim(-6.0)).unwrap();
    tuning(client, false, false);
    client.ask(trim(-1.0)).unwrap();
    // The plug-in, which nobody touched, does not run twice for that.
    let before = processes();
    assert_eq!(before.len(), 1);
    for saved in [true, false] {
        client.ask(compare(saved)).unwrap();
        assert_eq!(processes(), before);
        tuning(client, saved, true);
    }

    // As if the plug-in had been changed in its window too.
    let mut of_now = PathBuf::new();
    let mut set = set.again(|now| {
        std::fs::write(&now, settings(0.8)).unwrap();
        of_now = now;
    });
    let (client, stage) = (&mut set.client, &set.stage);
    tuning(client, false, true);
    let gain = |db: f64| 10_f64.powf(db / 20.0);
    let (now, saved) = (PLAYED * 0.8 * gain(-1.0), PLAYED * 0.5 * gain(-6.0));
    hears(stage, now);
    client.ask(compare(true)).unwrap();
    assert_eq!(processes().len(), 2);
    tuning(client, true, true);
    hears(stage, saved);
    // Faders are moved while somebody compares, the tuning is not.
    let fader = Command::Fader {
        of: voice(),
        db: -2.0,
    };
    client.ask(fader).unwrap();
    hears(stage, saved * gain(-2.0));
    client.ask(trim(3.0)).unwrap_err();
    client.ask(Command::SaveTuning).unwrap_err();
    for _ in 0..2 {
        client.ask(compare(false)).unwrap();
        tuning(client, false, true);
        hears(stage, now * gain(-2.0));
        client.ask(compare(true)).unwrap();
        hears(stage, saved * gain(-2.0));
    }
    // Whoever starts now would start with what is set now.
    let state = set.folder.path().join("data/state.json");
    until("it is written", || {
        let written = std::fs::read_to_string(&state).unwrap();
        written.contains("\"fader_db\": -2.0") && written.contains("\"trim_db\": -1.0")
    });
    client.ask(Command::UseSaved).unwrap();
    // What was changed before cannot be taken back over that.
    let used = client.status(|status| !status.tuning.as_ref().unwrap().is_saved);
    let used = used.tuning.unwrap();
    assert_eq!((used.used, used.differs), (1, true));
    hears(stage, saved * gain(-2.0));
    // But the whole of it can: it is the saved one now.
    assert_eq!(processes().len(), 2);
    client.ask(compare(true)).unwrap();
    hears(stage, now * gain(-2.0));
    client.ask(Command::UseSaved).unwrap();
    hears(stage, now * gain(-2.0));
    client.ask(compare(true)).unwrap();
    client.ask(Command::UseSaved).unwrap();
    let told = client.status(|status| status.tuning.as_ref().unwrap().used == 3);
    assert!(told.tuning.unwrap().differs);
    // Both outlive a new start.
    let mut set = set.again_with(0.8, |now| {
        assert_eq!(std::fs::read(now).unwrap(), settings(0.5));
    });
    let (client, stage) = (&mut set.client, &set.stage);
    tuning(client, false, true);
    hears(stage, saved * gain(-2.0));
    client.ask(compare(true)).unwrap();
    hears(stage, now * gain(-2.0));
    client.ask(compare(false)).unwrap();
    let mut set = set;
    set.client.ask(Command::SaveTuning).unwrap();
    let (client, stage) = (&mut set.client, &set.stage);
    tuning(client, false, false);
    // The end of the sound is the end of the comparison.
    client.ask(trim(0.0)).unwrap();
    client.ask(compare(true)).unwrap();
    hears(stage, saved * gain(-2.0));
    for on in [false, true] {
        client.ask(Command::Power { on }).unwrap();
        tuning(client, false, true);
    }
    hears(stage, PLAYED * 0.5 * gain(-2.0));
    set.stop();
}

fn db(gain: f64) -> f64 {
    20.0 * gain.log10()
}

#[test]
fn a_press_is_heard_as_one_change() {
    let _one = hold();
    let mut set = Set::start("one", HALF);
    // Both are as loud: 0.8 times 0.5, and 0.5 times 0.8. What comes from the
    // trim of one and the plug-ins of the other is not, nor is the sound past
    // plug-ins that are late, on a busy computer: that is 0.5 or 0.8.
    set.client.ask(trim(db(0.8))).unwrap();
    set.client.ask(Command::SaveTuning).unwrap();
    set.client.ask(trim(db(0.5))).unwrap();
    let mut set = set.again(|now| std::fs::write(now, settings(0.8)).unwrap());
    hears(&set.stage, PLAYED * 0.4);
    set.client.ask(compare(true)).unwrap();
    hears(&set.stage, PLAYED * 0.4);
    let client = &mut set.client;
    let mut others = Vec::new();
    std::thread::scope(|scope| {
        let presses = scope.spawn(move || {
            for nth in 0..60_u64 {
                // Half of them at any moment, half as fast as they are taken.
                if nth < 30 {
                    std::thread::sleep(Duration::from_millis(1_000 + nth * 33));
                }
                client.ask(compare(nth % 2 == 1)).unwrap();
            }
        });
        while !presses.is_finished() {
            let [(_, _, heard), _] = set.stage.next();
            let heard = heard / PLAYED;
            if [0.25, 0.64].iter().any(|mix| (heard - mix).abs() < 0.02) {
                others.push(heard);
            }
        }
        presses.join().unwrap();
    });
    assert_eq!(others, [0.0; 0]);
    set.stop();
}

/// Plug-ins that hold the sound longer leave less room for a late source.
#[test]
fn a_tuning_has_its_lateness_whatever_the_other_one_holds() {
    let _one = hold();
    let mut set = Set::start("late", HALF);
    let late = |ms| Command::Late {
        strip: "voice".into(),
        source: "cable".into(),
        ms,
    };
    let state = |gain, delay| {
        astack_testplug::Settings {
            gain,
            delay,
            ..astack_testplug::Settings::default()
        }
        .to_state()
    };
    // 250 ms are left before the fader: 64 of them in these plug-ins, 160 in
    // those of now.
    set.client.ask(late(100.0)).unwrap();
    set.client.ask(Command::SaveTuning).unwrap();
    set.client.ask(late(0.0)).unwrap();
    let mut set = set.again(|now| std::fs::write(now, state(0.8, 15_360)).unwrap());
    let client = &mut set.client;
    client.ask(late(100.0)).unwrap_err();
    for (saved, wanted) in [(true, Some(100.0)), (false, None), (true, Some(100.0))] {
        client.ask(compare(saved)).unwrap();
        // The mixer's own word, and not what the file has.
        let fader = Command::Fader {
            of: voice(),
            db: if saved { -1.0 } else { -2.0 },
        };
        client.ask(fader).unwrap();
        let heard = client.state.clone().unwrap();
        let source = heard.strips["voice"].sources.get("cable");
        assert_eq!(source.and_then(|it| it.late_ms), wanted);
    }
    set.stop();
}

/// A folder stands where the file is written before it takes its place.
#[test]
fn a_tuning_that_cannot_be_written_changes_nothing() {
    let _one = hold();
    let mut set = Set::start("full", HALF);
    set.client.ask(trim(-6.0)).unwrap();
    set.client.ask(Command::SaveTuning).unwrap();
    let saved_at = |client: &mut Client| {
        let told = client.status(|status| status.tuning.as_ref().unwrap().saved_at.is_some());
        told.tuning.unwrap().saved_at
    };
    let first = saved_at(&mut set.client);
    set.client.ask(trim(-1.0)).unwrap();
    let state = set.folder.path().join("data/state.json");
    until("the change is written", || {
        let written = std::fs::read_to_string(&state).unwrap();
        written.contains("\"trim_db\": -1.0")
    });
    // Files are written beside their place first.
    let beside = set.folder.path().join("data/state.json.new");
    until("nothing is being written", || {
        std::fs::create_dir(&beside).is_ok()
    });
    // At another second than the first one.
    std::thread::sleep(Duration::from_millis(1_100));
    let refused = set.client.ask(Command::SaveTuning).unwrap_err();
    assert!(refused.contains("state.json"), "{refused}");
    assert_eq!(saved_at(&mut set.client), first);
    set.client.ask(compare(true)).unwrap();
    hears(&set.stage, PLAYED * 0.5 * 10_f64.powf(-0.3));
    // Nor is the one of now given away.
    set.client.ask(Command::UseSaved).unwrap_err();
    set.client.ask(compare(false)).unwrap();
    hears(&set.stage, PLAYED * 0.5 * 10_f64.powf(-0.05));
    std::fs::remove_dir(&beside).unwrap();
    set.engine.stop();
    let (engine, mut client) = Set::engine(&set.site, &set.folder);
    assert_eq!(saved_at(&mut client), first);
    client.ask(compare(true)).unwrap();
    hears(&set.stage, PLAYED * 0.5 * 10_f64.powf(-0.3));
    engine.stop();
    set.stage.stop();
}

#[test]
fn a_comparison_is_called_off_while_it_is_loaded() {
    let _one = hold();
    let mut set = Set::start("off", HALF);
    set.client.ask(Command::SaveTuning).unwrap();
    let mut set = set.again(|now| std::fs::write(now, settings(0.8)).unwrap());
    let is_coming = |client: &mut Client, is: bool| {
        client.status(|status| status.tuning.as_ref().unwrap().is_coming == is);
    };
    let mut other = Client::listening(set.engine.address);
    let mut meanwhile = |presses: &'static [bool]| {
        std::thread::scope(|scope| {
            let other = scope.spawn(|| {
                is_coming(&mut other, true);
                for saved in presses {
                    other.ask(compare(*saved)).unwrap();
                    is_coming(&mut other, false);
                }
            });
            set.client.ask(compare(true)).unwrap();
            other.join().unwrap();
        });
    };
    meanwhile(&[false]);
    tuning(&mut set.client, false, true);
    hears(&set.stage, PLAYED * 0.8);
    // They are loaded all the same, for the next press.
    assert_eq!(processes().len(), 2);
    set.client.ask(compare(true)).unwrap();
    tuning(&mut set.client, true, true);
    hears(&set.stage, PLAYED * 0.5);
    set.stop();
}

/// The plug-ins with the saved settings die and cannot start again.
#[cfg(unix)]
#[test]
fn plug_ins_that_do_not_run_are_not_compared_with() {
    let _one = hold();
    let mut set = Set::start("dead", HALF);
    set.client.ask(Command::SaveTuning).unwrap();
    let mut set = set.again(|now| std::fs::write(now, settings(0.8)).unwrap());
    let (client, stage) = (&mut set.client, &set.stage);
    let before = processes();
    client.ask(compare(true)).unwrap();
    let mut saved = processes();
    saved.retain(|process| !before.contains(process));
    let plugin = set.folder.path().join("astack-testplug.vst3");
    let away = plugin.with_extension("away");
    std::fs::rename(&plugin, &away).unwrap();
    let killed = std::process::Command::new("kill")
        .arg("-9")
        .args(&saved)
        .status();
    assert!(saved.len() == 1 && killed.unwrap().success(), "{saved:?}");
    client.status(|status| status.chains[0].state == ChainState::Failed);
    // They do not take the place of those that run.
    client.ask(Command::UseSaved).unwrap_err();
    client.ask(compare(false)).unwrap();
    // Those of now were never ill.
    client.status(|status| !status.tuning.as_ref().unwrap().is_saved);
    let told = client.status(|_| true);
    assert_eq!(told.chains[0].state, ChainState::Running);
    hears(stage, PLAYED * 0.8);
    client.ask(compare(true)).unwrap_err();
    hears(stage, PLAYED * 0.8);
    std::fs::rename(&away, &plugin).unwrap();
    client.ask(compare(true)).unwrap();
    hears(stage, PLAYED * 0.5);

    // Those that die of what they hear before anybody else does.
    let set = set.again(|now| std::fs::write(now, settings(0.8)).unwrap());
    let (mut client, before) = (set.client, processes());
    let asked = std::thread::spawn(move || (client.ask(compare(true)), client));
    let mut killed = 0;
    while !asked.is_finished() {
        std::thread::sleep(Duration::from_millis(20));
        for process in processes().iter().filter(|it| !before.contains(it)) {
            let maps = std::fs::read_to_string(format!("/proc/{process}/maps"));
            if maps.is_ok_and(|maps| maps.contains("astack-testplug")) {
                // So long it takes to say that it is there.
                std::thread::sleep(Duration::from_millis(200));
                let kill = std::process::Command::new("kill")
                    .args(["-9", process])
                    .status();
                killed += usize::from(kill.unwrap().success());
            }
        }
    }
    let (answer, client) = asked.join().unwrap();
    assert!(killed > 0 && answer.is_err(), "{killed} {answer:?}");
    hears(&set.stage, PLAYED * 0.8);
    Set { client, ..set }.stop();
}

#[test]
fn a_plug_in_without_settings_in_the_site_file_is_saved_too() {
    let _one = hold();
    let mut set = Set::start("bare", NOTHING_SET);
    let client = &mut set.client;
    client.ask(Command::SaveTuning).unwrap();
    tuning(client, false, false);
    let kept = std::fs::read_dir(set.folder.path().join("data/plugins")).unwrap();
    let kept: Vec<_> = kept
        .map(|file| std::fs::read(file.unwrap().path()).unwrap())
        .collect();
    // The saved ones, and the same as those of now: after a new start too.
    assert_eq!(kept.len(), 2);
    assert_eq!(kept[0], kept[1]);
    set.engine.stop();
    let (engine, mut client) = Set::engine(&set.site, &set.folder);
    tuning(&mut client, false, false);
    engine.stop();
    set.stage.stop();
}

/// Beside the sound, saying its settings is much work for a plug-in: done by all
/// at once, one of them missed the sound at every tenth SAVE.
#[test]
fn the_plug_ins_say_their_settings_one_after_the_other() {
    let _one = hold();
    let mut set = Set::start("turns", &NOTHING_SET.repeat(4));
    set.client.ask(Command::SaveTuning).unwrap();
    tuning(&mut set.client, false, false);
    said_in_turn(&set, "saved");
    set.stop();
}

/// The plug-ins of four chains have said their settings, which are in files that
/// end so, one after the other.
pub fn said_in_turn(set: &Set, end: &str) {
    let kept = std::fs::read_dir(set.folder.path().join("data/plugins")).unwrap();
    let kept = kept.map(|file| file.unwrap().path());
    let kept = kept.filter(|file| file.extension().unwrap() == end);
    let mut said: Vec<_> = kept
        .map(|file| {
            // The last of a state are the moments its saying began and ended.
            let state = std::fs::read(file).unwrap();
            let (rest, ended) = state.split_last_chunk().unwrap();
            let (_, began) = rest.split_last_chunk().unwrap();
            (u128::from_le_bytes(*began), u128::from_le_bytes(*ended))
        })
        .collect();
    said.sort_unstable();
    assert_eq!(said.len(), 4);
    for two in said.windows(2) {
        assert!(two[0].1 <= two[1].0, "two at once: {said:?}");
    }
}

/// The page shows the windows small, all day.
#[cfg(windows)]
#[test]
fn a_window_that_is_only_looked_at_changes_nothing() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    astack_testplug::install(folder.path()).unwrap();
    std::fs::write(folder.path().join("half"), settings(0.5)).unwrap();
    let site = write_site(folder.path(), &unique("looks"), "nobody", HALF);
    let port = crate::free_port::free_port();
    let engine = crate::program::start(&site, &folder.path().join("data"), port);
    let mut client = crate::program::listening(port);
    let window = |open, looks| Command::Window {
        insert: sx_proto::InsertId {
            at: sx_proto::Place::Strip("voice".into()),
            nth: 0,
        },
        plugin: 0,
        open,
        looks,
    };
    client.status(|status| {
        let mut chains = status.chains.iter();
        chains.any(|chain| chain.state == sx_proto::ChainState::Running)
    });
    client.ask(Command::SaveTuning).unwrap();
    client.ask(window(true, true)).unwrap();
    let handle = |client: &mut Client| {
        let told = client.status(|status| status.chains[0].window.is_some());
        assert!(!told.tuning.unwrap().differs);
        told.chains[0].window.unwrap().handle
    };
    let opened = handle(&mut client);
    // Whoever works in it may change it at any moment, until they only look.
    client.ask(window(true, false)).unwrap();
    tuning(&mut client, false, true);
    client.ask(window(true, true)).unwrap();
    // What they have changed is known now, and saved it is no difference.
    client.ask(Command::SaveTuning).unwrap();
    tuning(&mut client, false, false);
    assert_eq!(handle(&mut client), opened, "it stays open");
    client.ask(window(false, false)).unwrap();
    client.status(|status| status.chains[0].window.is_none());
    client.ask(Command::End).unwrap();
    assert!(engine.wait_with_output().unwrap().status.success());
}

/// Loading takes its time, in which somebody opens the window of another chain.
#[cfg(windows)]
#[test]
fn what_is_changed_meanwhile_is_compared_too() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    astack_testplug::install(folder.path()).unwrap();
    std::fs::write(folder.path().join("half"), settings(0.5)).unwrap();
    let inserts = format!("{HALF}{HALF}");
    let site = write_site(folder.path(), &unique("meanwhile"), "nobody", &inserts);
    let port = crate::free_port::free_port();
    let engine = crate::program::start(&site, &folder.path().join("data"), port);
    let processes = || crate::mixer::processes_with_plug_ins(engine.id()).len();
    let window = |nth, open| Command::Window {
        insert: sx_proto::InsertId {
            at: sx_proto::Place::Strip("voice".into()),
            nth,
        },
        plugin: 0,
        open,
        looks: false,
    };
    let mut client = crate::program::listening(port);
    client.status(|status| {
        let runs = |chain: &sx_proto::ChainStatus| chain.state == sx_proto::ChainState::Running;
        status.chains.len() == 2 && status.chains.iter().all(runs)
    });
    client.ask(Command::SaveTuning).unwrap();
    let mut other = crate::program::listening(port);
    // Whatever is open may be changed at any moment.
    other.ask(window(0, true)).unwrap();
    tuning(&mut client, false, true);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            other.status(|status| status.tuning.as_ref().unwrap().is_coming);
            other.ask(window(1, true)).unwrap();
        });
        client.ask(compare(true)).unwrap();
    });
    // Whether the second window came before the sound or after it.
    client.ask(Command::UseSaved).unwrap();
    // Nobody works in the windows of those that are not of now any more.
    client.status(|status| status.chains.iter().all(|chain| chain.window.is_none()));
    tuning(&mut client, false, true);
    let _ = other.ask(window(1, false));
    client.ask(Command::SaveTuning).unwrap();
    until("those of before have ended", || processes() == 2);
    for _ in 0..3 {
        let told = client.status(|_| true);
        assert!(!told.tuning.unwrap().differs);
        assert!(told.chains.iter().all(|chain| chain.window.is_none()));
    }
    client.ask(Command::End).unwrap();
    assert!(engine.wait_with_output().unwrap().status.success());
}
