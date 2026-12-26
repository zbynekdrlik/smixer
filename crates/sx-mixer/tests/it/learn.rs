//! Plug-ins that learn beside the sound.

use sx_proto::{
    Command, Fader, FromEngine, InsertId, LessonState, LessonStatus, Place, PluginId, Status,
    TuningStatus,
};

use crate::client::Client;
use crate::compare::{Set, compare, processes, trim};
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

/// Waits until the chain is told to turn down by so much.
fn lowers(client: &mut Client, wanted: f32) {
    client.wait(|message| match message {
        FromEngine::Values(values) => {
            ((values.inserts[0].lowers_db - wanted).abs() < 0.3).then_some(())
        }
        _ => None,
    });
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
    let before = processes().len();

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
    // They take 12 dB more away than those of now, and that is told.
    lowers(client, 0.0);
    client.ask(compare(true)).unwrap();
    lowers(client, -12.0);
    client.ask(compare(false)).unwrap();
    lowers(client, 0.0);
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
    let on = |lufs| Command::Point {
        of: Fader::Strip("voice".into()),
        lufs: Some(lufs),
    };
    let trimmed = |client: &Client| {
        let state = client.state.as_ref().unwrap();
        let source = state.strips["voice"].sources.get("cable");
        source.and_then(|it| it.trim_db)
    };
    client.ask(on(-16.0)).unwrap();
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
