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
                    [[mixer.strip.insert.plugin]]\nfile = \"sx-testplug.vst3\"\nsettings = \"half\"\n";
const NOTHING_SET: &str = "[[mixer.strip.insert]]\nkind = \"plugins\"\n\
                           [[mixer.strip.insert.plugin]]\nfile = \"sx-testplug.vst3\"\n";

fn settings(gain: f64) -> Vec<u8> {
    sx_testplug::Settings { gain, delay: 6_144 }.to_state()
}

fn trim(db: f64) -> Command {
    Command::Trim {
        strip: "voice".into(),
        source: "cable".into(),
        db,
    }
}

fn compare(saved: bool) -> Command {
    Command::Compare { saved }
}

/// The voice alone, open, with inserts of our own choice.
struct Set {
    folder: tempfile::TempDir,
    site: PathBuf,
    stage: Stage,
    engine: Engine,
    client: Client,
}

impl Set {
    fn start(name: &str, insert: &str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let (mixer, stage) = (
            unique(&format!("{name}-mixer")),
            unique(&format!("{name}-stage")),
        );
        sx_testplug::install(folder.path()).unwrap();
        std::fs::write(folder.path().join("half"), settings(0.5)).unwrap();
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

    /// Stops the engine, does `what` with the settings kept of the only plug-in,
    /// and starts it again.
    fn again(self, what: impl FnOnce(PathBuf)) -> Self {
        self.engine.stop();
        let kept = std::fs::read_dir(self.folder.path().join("data/plugins")).unwrap();
        let kept = kept.map(|file| file.unwrap().path());
        let is_saved = |file: &PathBuf| file.extension().unwrap() == "saved";
        let kept: Vec<_> = kept.filter(is_saved).collect();
        let [saved] = &kept[..] else {
            panic!("they are saved once: {kept:?}");
        };
        assert_eq!(std::fs::read(saved).unwrap(), settings(0.5));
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

    fn stop(self) {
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
fn processes() -> Vec<String> {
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
fn processes() -> Vec<String> {
    crate::mixer::processes_with_plug_ins(std::process::id())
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
    let db = |db: f64| 10_f64.powf(db / 20.0);
    let (now, saved) = (PLAYED * 0.8 * db(-1.0), PLAYED * 0.5 * db(-6.0));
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
    hears(stage, saved * db(-2.0));
    client.ask(trim(3.0)).unwrap_err();
    client.ask(Command::SaveTuning).unwrap_err();
    for _ in 0..2 {
        client.ask(compare(false)).unwrap();
        tuning(client, false, true);
        hears(stage, now * db(-2.0));
        client.ask(compare(true)).unwrap();
        hears(stage, saved * db(-2.0));
    }
    // Whoever starts now would start with what is set now.
    let state = set.folder.path().join("data/state.json");
    until("it is written", || {
        let written = std::fs::read_to_string(&state).unwrap();
        written.contains("\"fader_db\": -2.0") && written.contains("\"trim_db\": -1.0")
    });
    client.ask(Command::UseSaved).unwrap();
    // What was changed before cannot be taken back over that.
    let first = client.status(|status| !status.tuning.as_ref().unwrap().is_saved);
    let first = first.tuning.unwrap();
    assert_eq!((first.used, first.differs), (1, false));
    hears(stage, saved * db(-2.0));
    let mut set = set.again(|now| assert_eq!(std::fs::read(now).unwrap(), settings(0.5)));
    let (client, stage) = (&mut set.client, &set.stage);
    tuning(client, false, false);
    hears(stage, saved * db(-2.0));
    // The end of the sound is the end of the comparison.
    client.ask(trim(0.0)).unwrap();
    client.ask(compare(true)).unwrap();
    hears(stage, saved * db(-2.0));
    for on in [false, true] {
        client.ask(Command::Power { on }).unwrap();
        tuning(client, false, true);
    }
    hears(stage, PLAYED * 0.5 * db(-2.0));
    set.stop();
}

#[test]
fn a_press_is_heard_as_one_change() {
    let _one = hold();
    let mut set = Set::start("one", HALF);
    let half = 20.0 * 0.5_f64.log10();
    set.client.ask(trim(0.0)).unwrap();
    set.client.ask(Command::SaveTuning).unwrap();
    // As loud: what comes to the plug-in is half as strong, and it makes twice
    // as much of it.
    set.client.ask(trim(half)).unwrap();
    let mut set = set.again(|now| std::fs::write(now, settings(1.0)).unwrap());
    let level = PLAYED * 0.5;
    hears(&set.stage, level);
    set.client.ask(compare(true)).unwrap();
    hears(&set.stage, level);
    let mut others = Vec::new();
    for nth in 0..30_u64 {
        set.stage.next();
        std::thread::sleep(Duration::from_millis(nth * 33 % 1_000));
        set.client.ask(compare(nth % 2 == 1)).unwrap();
        let [(_, _, heard), _] = set.stage.next();
        // The plug-ins of one with the trim of the other are a quarter or all of
        // what was played. All of it is also the sound past plug-ins that are
        // late, on a busy computer.
        if (heard / PLAYED - 0.25).abs() < 0.02 {
            others.push(nth);
        }
    }
    assert_eq!(others, [0; 0]);
    set.stop();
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
    let plugin = set.folder.path().join("sx-testplug.vst3");
    let away = plugin.with_extension("away");
    std::fs::rename(&plugin, &away).unwrap();
    let killed = std::process::Command::new("kill")
        .arg("-9")
        .args(&saved)
        .status();
    assert!(saved.len() == 1 && killed.unwrap().success(), "{saved:?}");
    client.status(|status| status.chains[0].state == ChainState::Failed);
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
    set.stop();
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

/// Loading takes its time, in which somebody opens the window of another chain.
#[cfg(windows)]
#[test]
fn what_is_changed_meanwhile_is_compared_too() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    sx_testplug::install(folder.path()).unwrap();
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
    assert_eq!(processes(), 4);
    client.ask(Command::UseSaved).unwrap();
    tuning(&mut client, false, false);
    until("those of before have ended", || processes() == 2);
    // The windows went with them, and whoever closes one now changes nothing.
    let _ = other.ask(window(1, false));
    for _ in 0..3 {
        let told = client.status(|_| true);
        assert!(!told.tuning.unwrap().differs);
        assert!(told.chains.iter().all(|chain| chain.window.is_none()));
    }
    client.ask(Command::End).unwrap();
    assert!(engine.wait_with_output().unwrap().status.success());
}
