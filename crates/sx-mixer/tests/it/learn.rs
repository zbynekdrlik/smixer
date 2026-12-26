//! Plug-ins that learn beside the sound.

use std::time::{Duration, Instant};

use sx_proto::{
    Command, Fader, FromEngine, InsertId, LessonState, LessonStatus, Place, PluginId, Status,
    TuningStatus,
};

use crate::client::Client;
use crate::compare::{NOTHING_SET, Set, compare, processes, said_in_turn, trim};
use crate::hold;
use crate::mixer::hears;
use crate::stage::PLAYED;

/// Two of them in one chain, each at a half.
const TWO: &str = "[[mixer.strip.insert]]\nkind = \"plugins\"\n\
                   [[mixer.strip.insert.plugin]]\nfile = \"sx-testplug.vst3\"\nsettings = \"half\"\n\
                   [[mixer.strip.insert.plugin]]\nfile = \"sx-testplug.vst3\"\nsettings = \"half\"\n";
/// What the stream has of an impulse then, and once both have learned: they
/// take away a half, and their gain is as it was.
const HALVES: f64 = PLAYED * 0.25;
const LEARNED: f64 = HALVES * 0.25;
/// The tone they learn from.
const HUM: f64 = 0.1;

fn plugin(nth: usize, plugin: usize) -> PluginId {
    let at = Place::Strip("voice".into());
    PluginId {
        insert: InsertId { at, nth },
        plugin,
    }
}

fn learn(plugins: &[usize]) -> Command {
    Command::Learn {
        plugins: plugins.iter().map(|&nth| plugin(0, nth)).collect(),
    }
}

fn is(lessons: &[LessonStatus], wanted: &[LessonState]) -> bool {
    lessons.iter().map(|it| it.state).eq(wanted.iter().copied())
}

fn until(client: &mut Client, wanted: &[LessonState]) -> Status {
    client.status(|status| is(&status.lessons, wanted))
}

fn tuning(client: &mut Client, wanted: impl Fn(&TuningStatus) -> bool) {
    client.status(|status| wanted(status.tuning.as_ref().unwrap()));
}

/// For two seconds the chain is not said to turn anything down.
fn lowers_nothing(client: &mut Client) {
    let begun = Instant::now();
    client.wait(|message| {
        if let FromEngine::Values(values) = message {
            let lowers = values.inserts[0].lowers_db;
            assert!(lowers > -0.3, "{lowers} dB");
        }
        (begun.elapsed() > Duration::from_secs(2)).then_some(())
    });
}

/// How often the plug-ins of these processes have said their settings.
fn said(processes: &[String]) -> usize {
    let file = std::env::var_os(sx_testplug::SAID).unwrap();
    let said = std::fs::read_to_string(file).unwrap_or_default();
    let said = said
        .lines()
        .filter(|it| processes.iter().any(|of| of == it));
    said.count()
}

/// What the voice's gain is corrected by.
fn trimmed(client: &Client) -> Option<f64> {
    let state = client.state.as_ref().unwrap();
    let source = state.strips["voice"].sources.get("cable");
    source.and_then(|it| it.trim_db)
}

fn loud_at(lufs: f64) -> Command {
    Command::Point {
        of: Fader::Strip("voice".into()),
        lufs: Some(lufs),
    }
}

fn point(client: &Client) -> Option<f64> {
    client.state.as_ref().unwrap().strips["voice"].point_lufs
}

#[test]
fn plug_ins_learn_beside_the_sound_and_what_they_learned_is_the_saved_tuning() {
    let _one = hold();
    let mut set = Set::start("learns", TWO);
    let (client, stage) = (&mut set.client, &set.stage);
    let told = client.status(|status| !status.chains[0].plugins.is_empty());
    let plugins = &told.chains[0].plugins;
    assert!(
        plugins.len() == 2
            && plugins
                .iter()
                .all(|it| it.can_learn && it.learned.is_none())
    );
    for nobody in [vec![plugin(0, 2)], vec![plugin(1, 0)], Vec::new()] {
        let refused = Command::Learn { plugins: nobody };
        client.ask(refused).unwrap_err();
    }
    let first = processes();
    let (before, said_before) = (first.len(), said(&first));

    client.ask(learn(&[1, 0])).unwrap();
    until(client, &[LessonState::Waits; 2]);
    assert_eq!(processes().len(), 2 * before);
    for refused in [
        compare(true),
        Command::SaveTuning,
        Command::UseSaved,
        learn(&[0]),
    ] {
        client.ask(refused).unwrap_err();
    }
    // A fader and a trim are moved as ever.
    client.ask(trim(-1.0)).unwrap();
    client.ask(trim(0.0)).unwrap();
    hears(stage, HALVES);
    stage.hum(HUM);
    until(client, &[LessonState::Learns, LessonState::Waits]);
    until(client, &[LessonState::Learned, LessonState::Learns]);
    until(client, &[LessonState::Learned; 2]);
    let told = client.status(|status| status.tuning.as_ref().unwrap().is_learned);
    let tuning_ = told.tuning.unwrap();
    assert!(tuning_.differs && !tuning_.is_saved, "{tuning_:?}");
    // What they learned, but not the gain, which went back.
    for lesson in &told.lessons {
        let changes = lesson.changes.iter();
        let changes: Vec<_> = changes.map(|it| [&*it.title, &*it.from, &*it.to]).collect();
        assert_eq!(changes, [["Cut", "times 0.000", "times 0.500"]]);
    }
    let lufs = told.lessons[0].lufs.unwrap();
    assert!((-24.0..-19.0).contains(&lufs), "{lufs}");
    // Nobody heard anything of it.
    assert!(told.chains[0].plugins.iter().all(|it| it.learned.is_none()));
    assert_eq!(point(client), None);
    // Those that are heard were not asked for settings that are known: that is
    // much work beside the sound.
    assert_eq!(said(&first), said_before);
    let mut second = processes();
    second.retain(|process| !first.contains(process));
    assert!(said(&second) >= 2);
    // They let 12 dB less through than those of now, but none of them turns the
    // sound down more at one moment than at another.
    lowers_nothing(client);
    client.ask(compare(true)).unwrap();
    lowers_nothing(client);
    client.ask(compare(false)).unwrap();
    lowers_nothing(client);
    stage.hum(0.0);
    hears(stage, HALVES);

    // Those that learned are the ones that are heard.
    client.ask(compare(true)).unwrap();
    assert_eq!(processes().len(), 2 * before);
    hears(stage, LEARNED);
    client.ask(Command::UseSaved).unwrap();
    tuning(client, |it| !it.is_saved && !it.is_learned && it.differs);
    let told = client.status(|_| true);
    assert_eq!(told.lessons, []);
    let learned = told.chains[0].plugins.iter().map(|it| it.learned.clone());
    let learned: Vec<_> = learned.map(Option::unwrap).collect();
    assert_eq!(
        [&learned[0].plugin, &learned[1].plugin],
        [&plugin(0, 0), &plugin(0, 1)]
    );
    assert_eq!(learned[0].lufs, Some(lufs));
    assert!((point(client).unwrap() - lufs).abs() < 1.0);
    hears(stage, LEARNED);
    // Also after a new start; and the way back is still there.
    for on in [false, true] {
        client.ask(Command::Power { on }).unwrap();
    }
    client.status(|status| !status.waits_ms.is_empty());
    hears(stage, LEARNED);
    client.ask(compare(true)).unwrap();
    hears(stage, HALVES);
    client.ask(Command::UseSaved).unwrap();
    tuning(client, |it| !it.is_saved && it.is_learned);
    hears(stage, HALVES);
    assert_eq!(point(client), None);
    set.stop();
}

#[test]
fn learning_begins_on_the_point_and_ends_when_somebody_wants() {
    let _one = hold();
    let mut set = Set::start("ends", TWO);
    let (client, stage) = (&mut set.client, &set.stage);
    client.ask(loud_at(-16.0)).unwrap();
    let before = processes();
    stage.hum(HUM);
    client.ask(learn(&[0, 1])).unwrap();
    until(client, &[LessonState::Learned, LessonState::Waits]);
    let trim = trimmed(client).unwrap();
    assert!((3.0..8.0).contains(&trim), "{trim}");
    client.ask(Command::EndLearning { keep: true }).unwrap();
    let told = client.status(|status| status.tuning.as_ref().unwrap().is_learned);
    assert!(is(&told.lessons, &[LessonState::Learned]), "{told:?}");
    let lufs = told.lessons[0].lufs.unwrap();
    assert!((lufs + 16.0).abs() <= 1.0, "{lufs}");
    stage.hum(0.0);
    let gain = 10_f64.powf(trim / 20.0);
    hears(stage, HALVES * gain);
    client.ask(compare(true)).unwrap();
    hears(stage, HALVES * 0.5 * gain);
    client.ask(compare(false)).unwrap();

    // Without a word nothing of it stays, not even the plug-ins.
    client.ask(learn(&[1])).unwrap();
    until(client, &[LessonState::Waits]);
    client.ask(Command::EndLearning { keep: false }).unwrap();
    client.status(|status| status.lessons.is_empty());
    crate::until("they have ended", || processes() == before);
    // The saved tuning is the one from before.
    tuning(client, |it| it.is_learned);
    client.ask(compare(true)).unwrap();
    hears(stage, HALVES * 0.5 * gain);
    set.stop();
}

#[test]
fn an_input_goes_back_when_nobody_wants_what_was_learned() {
    let _one = hold();
    let mut set = Set::start("back", TWO);
    let (client, stage) = (&mut set.client, &set.stage);
    let leave = Command::EndLearning { keep: false };
    client.ask(trim(1.0)).unwrap();
    client.ask(loud_at(-16.0)).unwrap();
    stage.hum(HUM);
    client.ask(learn(&[0, 1])).unwrap();
    until(client, &[LessonState::Learns, LessonState::Waits]);
    assert!(trimmed(client).unwrap() > 3.0);
    client.ask(leave.clone()).unwrap();
    assert_eq!(trimmed(client), Some(1.0));

    // Also after it was heard, but not while it is.
    client.ask(learn(&[0])).unwrap();
    until(client, &[LessonState::Learned]);
    client.status(|status| status.tuning.as_ref().unwrap().is_learned);
    client.ask(compare(true)).unwrap();
    client.ask(leave.clone()).unwrap_err();
    client.ask(compare(false)).unwrap();
    assert!(trimmed(client).unwrap() > 3.0);
    client.ask(leave).unwrap();
    assert_eq!(trimmed(client), Some(1.0));
    client.status(|status| status.lessons.is_empty());

    client.ask(learn(&[1])).unwrap();
    until(client, &[LessonState::Learns]);
    assert!(trimmed(client).unwrap() > 3.0);
    client.ask(Command::Power { on: false }).unwrap();
    client.wait(|message| match message {
        FromEngine::State(state) => {
            (state.strips["voice"].sources["cable"].trim_db == Some(1.0)).then_some(())
        }
        _ => None,
    });
    set.stop();
}

/// Its plug-ins would end while they are heard, and the sound be there without
/// any.
#[test]
fn nobody_learns_before_the_last_change_is_heard() {
    let _one = hold();
    let mut set = Set::start("hurry", TWO);
    let (client, stage) = (&mut set.client, &set.stage);
    stage.hum(HUM);
    client.ask(learn(&[0])).unwrap();
    until(client, &[LessonState::Learned]);
    client.status(|status| status.tuning.as_ref().unwrap().is_learned);
    client.ask(compare(true)).unwrap();
    // The one of before is heard until then.
    std::thread::sleep(Duration::from_secs(2));
    stage.loudest();
    client.ask(compare(false)).unwrap();
    client.ask(learn(&[0])).unwrap();
    until(client, &[LessonState::Learned]);
    let loudest = stage.loudest() / HUM;
    assert!((0.24..0.26).contains(&loudest), "times {loudest}");
    set.stop();
}

/// Four chains whose plug-ins began as they are made: each has to say how that
/// is.
#[test]
fn the_chains_that_learn_are_loaded_one_after_the_other() {
    let _one = hold();
    let mut set = Set::start("row", &NOTHING_SET.repeat(4));
    let plugins = (0..4).map(|nth| plugin(nth, 0)).collect();
    set.client.ask(Command::Learn { plugins }).unwrap();
    until(&mut set.client, &[LessonState::Waits; 4]);
    said_in_turn(&set, "state");
    set.stop();
}

/// A folder stands where the file is written before it takes its place.
#[test]
fn what_could_not_be_kept_is_not_kept_by_the_next_save() {
    let _one = hold();
    let mut set = Set::start("lost", TWO);
    let (client, stage) = (&mut set.client, &set.stage);
    client.ask(learn(&[0])).unwrap();
    until(client, &[LessonState::Waits]);
    let beside = set.folder.path().join("data/state.json.new");
    crate::until("nothing is being written", || {
        std::fs::create_dir(&beside).is_ok()
    });
    stage.hum(HUM);
    let told = until(client, &[LessonState::Failed]);
    let problem = told.lessons[0].problem.as_deref().unwrap();
    assert!(problem.contains("state.json"), "{problem}");
    assert_eq!(told.tuning.unwrap().saved_at, None);
    std::fs::remove_dir(&beside).unwrap();
    client.ask(Command::SaveTuning).unwrap();
    tuning(client, |it| !it.differs && !it.is_learned);
    stage.hum(0.0);
    client.ask(compare(true)).unwrap();
    hears(stage, HALVES);
    set.stop();
}

/// It has learned the same before: nothing tells that it is done.
#[test]
fn a_plug_in_that_changes_nothing_has_heard_enough_some_time() {
    let _one = hold();
    let one = TWO.split_inclusive("settings = \"half\"\n").next().unwrap();
    let mut set = Set::start("enough", &one.replace("half", "learned"));
    let (client, stage) = (&mut set.client, &set.stage);
    stage.hum(HUM);
    client.ask(learn(&[0])).unwrap();
    until(client, &[LessonState::Learned]);
    tuning(client, |it| it.is_learned);
    set.stop();
}

/// The process of those that learn dies.
#[cfg(unix)]
#[test]
fn a_plug_in_that_dies_while_it_learns_takes_nothing_with_it() {
    let _one = hold();
    let mut set = Set::start("dies", TWO);
    let (client, stage) = (&mut set.client, &set.stage);
    let before = processes();
    client.ask(learn(&[0, 1])).unwrap();
    until(client, &[LessonState::Waits; 2]);
    stage.hum(HUM);
    until(client, &[LessonState::Learns, LessonState::Waits]);
    let mut second = processes();
    second.retain(|process| !before.contains(process));
    let killed = std::process::Command::new("kill")
        .arg("-9")
        .args(&second)
        .status();
    assert!(second.len() == 1 && killed.unwrap().success(), "{second:?}");
    let told = until(client, &[LessonState::Failed; 2]);
    assert!(told.lessons.iter().all(|it| it.problem.is_some()));
    tuning(client, |it| it.saved_at.is_none() && !it.is_learned);
    stage.hum(0.0);
    hears(stage, HALVES);
    crate::until("they have ended", || processes() == before);
    client.ask(Command::EndLearning { keep: false }).unwrap();
    client.status(|status| status.lessons.is_empty());
    set.stop();
}
