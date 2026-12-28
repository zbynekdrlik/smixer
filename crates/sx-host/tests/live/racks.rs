//! What can happen to a rack itself: it ends, hangs, does not come or is of
//! another smixer. On Linux, where racks have plug-ins made for Windows.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::process::{Command, Stdio};

use super::*;

/// Every process, with its parent. One that ended and whose parent has not asked
/// how is none.
fn processes() -> HashMap<u32, u32> {
    let all = std::fs::read_dir("/proc").expect("the processes");
    let process = |entry: std::fs::DirEntry| {
        let id = entry.file_name().to_str()?.parse().ok()?;
        let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
        // The name stands in brackets and may be anything.
        let mut rest = stat.rsplit_once(") ")?.1.split(' ');
        let is_there = rest.next()? != "Z";
        is_there.then_some((id, rest.next()?.parse().ok()?))
    };
    all.filter_map(|entry| process(entry.ok()?)).collect()
}

fn child_of(parent: u32) -> Option<u32> {
    let child = |(id, its): (u32, u32)| (its == parent).then_some(id);
    processes().into_iter().find_map(child)
}

/// The processes with plug-ins, of the one chain that runs. Under Wine they are
/// not the rack's children, and Wine counts processes in its own way.
fn homes() -> Vec<u32> {
    let is_one = |id: &u32| {
        let line = std::fs::read(format!("/proc/{id}/cmdline")).unwrap_or_default();
        let mut line = line.split(|byte| *byte == 0);
        line.nth(1) == Some(b"host")
    };
    processes().into_keys().filter(is_one).collect()
}

fn until<T>(what: &str, found: impl Fn() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(found) = found() {
            return found;
        }
        assert!(start.elapsed() < LONGEST_WAIT, "not in a minute: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn until_gone(gone: &[u32]) {
    until("the processes are gone", || {
        let there = processes();
        (!gone.iter().any(|id| there.contains_key(id))).then_some(())
    });
}

fn signal(process: u32, signal: &str) {
    let sent = Command::new("kill")
        .args([signal, &process.to_string()])
        .status();
    assert!(sent.expect("kill runs").success());
}

/// The rack of the chain that runs.
fn my_rack() -> u32 {
    child_of(std::process::id()).expect("the rack is there")
}

/// The rack gets `signal`, and that is reported as `how` with `reason`.
fn another_rack(signal_to_it: &str, how: Failure, reason: &str) {
    let mut run = Run::open(&rack(), &[QUARTER]);
    run.until_plugins();
    // Something that the next rack has to be told.
    run.provoke(LONGER, "the delay is another", |run| {
        run.chain.latency() == ADDED + 960
    });
    let changed = saves(&run);
    assert_eq!(changed.delay, 960);
    run.until_plugins();
    let before = run.status(|status| status.latency == ADDED + 960);

    let rack = my_rack();
    let homes = homes();
    assert!(!homes.is_empty(), "the plug-ins have a process");
    signal(rack, signal_to_it);
    run.until("the failure is reported", |run| !run.failures().is_empty());
    run.until_back(1);
    let reported = run.failures();
    let [
        Event::Failed {
            how: told,
            plugin: None,
            reason: why,
            again_in: Duration::ZERO,
        },
    ] = &reported[..]
    else {
        panic!("{reported:?}")
    };
    assert_eq!(*told, how, "{why}");
    assert!(why.contains(reason), "{why}");
    until_gone(&[rack]);
    until_gone(&homes);

    assert_eq!(run.chain.latency(), ADDED + 960);
    assert_eq!(saves(&run), changed);
    run.verdict_as_reported();
    let status = run.keeper().status();
    // The numbers go on.
    assert!(status.done > before.done && status.cpu >= before.cpu);
    assert!(status.quanta > before.quanta, "{status:?}");
    assert_ne!(status.process, before.process);
    let changes = |event: &&Event| matches!(event, Event::LatencyChanged { .. });
    assert_eq!(run.events.iter().filter(changes).count(), 1);
}

#[test]
fn a_rack_that_ends_leaves_the_dry_sound_until_another_is_there() {
    another_rack("-KILL", Failure::Crashed, "signal: 9");
}

#[test]
fn a_rack_that_says_nothing_is_replaced() {
    another_rack("-STOP", Failure::Hung, "silent for 5 s");
}

/// It finds quanta missing, because there is no room for all that came meanwhile.
/// What the plug-ins still have from before them would be heard in the wrong
/// place.
#[test]
fn a_rack_that_stood_still_for_a_moment_plays_on() {
    let settings = Settings {
        delay: 6144,
        ..QUARTER
    };
    let mut run = Run::open(&rack(), &[settings]);
    run.until_plugins();
    let process = run.keeper().status().process;
    let rack = my_rack();
    signal(rack, "-STOP");
    let from = run.latencies.len();
    (0..30).for_each(|_| run.send(None));
    signal(rack, "-CONT");
    run.until_plugins();
    let heard = run.verdict_as_reported();
    let gone = &heard[from + 4..from + 30];
    let is_dry = |heard: &Heard| matches!(heard, Heard::Fall | Heard::Dry);
    assert!(gone.iter().all(is_dry), "{gone:?}");
    assert!(run.failures().is_empty(), "{:?}", run.events);
    assert_eq!(run.keeper().status().process, process);
}

/// Nobody looks after the plug-ins while one of them is waited for, so a rack
/// under Wine has patience only as long as they start.
#[test]
fn a_plug_in_that_does_not_answer_is_not_waited_for_as_long_as_one_that_starts() {
    let folder = tempfile::tempdir().expect("a folder");
    let silent = folder.path().join("silent");
    let setting = Setting {
        variables: vec![(sx_testplug::SILENT.into(), (&silent).into())],
        ..setting(&rack())
    };
    let run = Run::open_as(&setting, &[QUARTER]);
    let before = run.status(|status| status.process.is_some()).process;
    std::fs::write(&silent, "").expect("it is a file");
    let start = Instant::now();
    assert!(run.keeper().save().is_err());
    let took = start.elapsed();
    assert!(took < Duration::from_secs(30), "{took:?}");
    std::fs::remove_file(&silent).expect("it is there");
    run.status(|status| status.process.is_some() && status.process != before);
}

/// A process that its rack was just starting would wait for that one for ever
/// under Wine, if the rack were killed.
#[test]
fn a_rack_that_loads_ends_by_itself_and_takes_its_plug_ins_along() {
    let folder = tempfile::tempdir().expect("a folder");
    let silent = folder.path().join("silent");
    let setting = Setting {
        variables: vec![(sx_testplug::SILENT.into(), (&silent).into())],
        ..setting(&rack())
    };
    let mut run = Run::open_as(&setting, &[QUARTER]);
    run.until_plugins();
    let first = (my_rack(), homes());
    // The next one never comes to the end of its start: it asks the plug-in for
    // its settings then.
    std::fs::write(&silent, "").expect("it is a file");
    signal(first.0, "-KILL");
    until_gone(&[first.0]);
    until_gone(&first.1);
    let second = until("another rack is there", || child_of(std::process::id()));
    let homes = until("its plug-ins are there", || {
        Some(homes()).filter(|homes| !homes.is_empty())
    });
    let start = Instant::now();
    drop(run.keeper.take());
    let took = start.elapsed();
    assert!(
        took < Duration::from_secs(2),
        "it was killed after {took:?}"
    );
    until_gone(&[second]);
    until_gone(&homes);
}

/// The files with the sound, of whomever.
fn sounds() -> Vec<OsString> {
    let all = std::fs::read_dir("/dev/shm").expect("Linux has it");
    let names = all.filter_map(|entry| Some(entry.ok()?.file_name()));
    names
        .filter(|name| name.to_string_lossy().starts_with("smixer-"))
        .collect()
}

#[test]
fn nothing_is_left_of_a_rack_when_its_engine_is_gone() {
    let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    let folder = tempfile::tempdir().expect("a folder");
    let plugins = plugins(&rack(), folder.path(), &[QUARTER]);
    let before = sounds();
    let mut engine = Command::new(helper())
        .arg("live")
        .args(
            command()
                .iter()
                .flat_map(|part| ["--rack".as_ref(), &**part]),
        )
        .arg(&plugins[0].file)
        .stdout(Stdio::null())
        .spawn()
        .expect("it starts");
    let rack = until("the rack is there", || child_of(engine.id()));
    let homes = until("its plug-ins are there", || {
        Some(homes()).filter(|homes| !homes.is_empty())
    });
    engine.kill().expect("it is killed");
    engine.wait().expect("it is gone");
    until_gone(&[rack]);
    until_gone(&homes);
    until("its sound is gone", || {
        let is_new = |name: &OsString| !before.contains(name);
        (!sounds().iter().any(is_new)).then_some(())
    });
}

/// The command of a rack.
fn command() -> Vec<OsString> {
    let Home::Rack(command) = rack() else {
        panic!("it is one")
    };
    command
}

/// A rack that `script` starts, with `arguments` and then the command of a real
/// one.
fn script(script: &str, arguments: &[&OsStr]) -> Home {
    let mut all: Vec<OsString> = ["bash", "-c", script, "bash"].map(OsString::from).into();
    all.extend(arguments.iter().map(OsString::from));
    all.extend(command());
    Home::Rack(all)
}

/// How bash talks to the engine as descriptor 3.
const KNOCK: &str = "exec 3<>/dev/tcp/127.0.0.1/${SMIXER_RACK% *}; ";

#[test]
fn a_rack_that_does_not_come_says_why() {
    let folder = tempfile::tempdir().expect("a folder");
    let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    let there = plugins(&Home::Here, folder.path(), &[QUARTER]);
    let refused = |home: Home, plugins: &[Plugin]| {
        let opened = LiveChain::open(helper(), plugins, &setting(&home));
        opened.err().expect("it does not start")
    };
    let program = |name: &str| Home::Rack(vec![name.into()]);
    let other = format!("{KNOCK} echo ${{SMIXER_RACK#* }} 0.0.1 >&3; sleep 5");
    let leaves = format!(
        "{KNOCK} echo ${{SMIXER_RACK#* }} {} >&3",
        env!("CARGO_PKG_VERSION")
    );
    let hangs = format!("{leaves}; exec sleep 100");
    let reasons = [
        (Home::Rack(Vec::new()), "no program is named"),
        (program("/no/such/rack"), "/no/such/rack: "),
        (program("true"), "its program ended (exit status: 0)"),
        (script(&other, &[]), "it is of smixer 0.0.1, and this is"),
        (script(&leaves, &[]), "it ended"),
        (
            script(&hangs, &[]),
            "it was silent for 5 s while its plug-ins started",
        ),
    ];
    for (home, expected) in reasons {
        match refused(home, &there) {
            HostError::Rack(reason) => assert!(reason.contains(expected), "{reason}"),
            other => panic!("{other:?} for {expected}"),
        }
    }
    // What is the matter with a plug-in is said as at home.
    let away = [Plugin {
        file: folder.path().join("away.vst3"),
        state: None,
    }];
    let reason = |home| match refused(home, &away) {
        HostError::NoPlugin { reason, .. } => reason,
        other => panic!("{other:?}"),
    };
    assert_eq!(reason(rack()), reason(Home::Here));
}

#[test]
fn whoever_else_knocks_is_not_taken_for_the_rack() {
    let strangers = format!(
        "({KNOCK} echo GET / >&3); ({KNOCK} echo x${{SMIXER_RACK#* }} {} >&3); exec \"$@\"",
        env!("CARGO_PKG_VERSION")
    );
    let mut run = Run::open(&script(&strangers, &[]), &[QUARTER]);
    run.until_plugins();
}

#[test]
fn nobody_waits_for_a_rack_that_is_not_wanted_any_more() {
    let folder = tempfile::tempdir().expect("a folder");
    let mark = folder.path().join("came");
    // The second one never says a word.
    let once = "[ -e \"$1\" ] && exec sleep 100; touch \"$1\"; shift; exec \"$@\"";
    let mut run = Run::open(&script(once, &[mark.as_os_str()]), &[QUARTER]);
    run.until_plugins();
    let rack = my_rack();
    signal(rack, "-KILL");
    let me = std::process::id();
    until_gone(&[rack]);
    let sleeps = until("the next one is there", || {
        let name = |id: u32| std::fs::read_to_string(format!("/proc/{id}/comm"));
        let is_it = |id: &u32| name(*id).is_ok_and(|name| name.trim() == "sleep");
        let mine = processes().into_iter().filter(|(_, parent)| *parent == me);
        mine.map(|(id, _)| id).find(is_it)
    });
    let start = Instant::now();
    drop(run.keeper.take());
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
    until_gone(&[sleeps]);
}
