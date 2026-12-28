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

fn until_gone(process: u32) {
    until("the process is gone", || {
        (!processes().contains_key(&process)).then_some(())
    });
}

fn signal(process: u32, signal: &str) {
    let sent = Command::new("kill")
        .args([signal, &process.to_string()])
        .status();
    assert!(sent.expect("kill runs").success());
}

/// The rack of `run`, and the process with its plug-ins.
fn both_processes(run: &Run) -> (u32, u32) {
    let plugins = run.keeper().status().process.expect("they run");
    (processes()[&plugins], plugins)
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

    let (rack, plugins) = both_processes(&run);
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
    until_gone(rack);
    until_gone(plugins);

    assert_eq!(run.chain.latency(), ADDED + 960);
    assert_eq!(saves(&run), changed);
    run.verdict_as_reported();
    let status = run.keeper().status();
    // The numbers go on.
    assert!(status.done > before.done && status.cpu >= before.cpu);
    assert!(status.quanta >= status.done + status.missed, "{status:?}");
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

#[test]
fn nothing_is_left_of_a_rack_when_its_engine_is_gone() {
    let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    let folder = tempfile::tempdir().expect("a folder");
    let plugins = plugins(folder.path(), &[QUARTER]);
    let mut engine = Command::new(helper())
        .args(["live", "--rack", env!("CARGO_BIN_EXE_sx-rack")])
        .arg(&plugins[0].file)
        .stdout(Stdio::null())
        .spawn()
        .expect("it starts");
    let rack = until("the rack is there", || child_of(engine.id()));
    let plugins = until("its plug-ins are there", || child_of(rack));
    engine.kill().expect("it is killed");
    engine.wait().expect("it is gone");
    until_gone(rack);
    until_gone(plugins);
}

/// A rack that `script` starts; its name is `$0` in it.
fn script(script: &str, arguments: &[&OsStr]) -> Home {
    let mut command: Vec<OsString> = ["bash", "-c", script, env!("CARGO_BIN_EXE_sx-rack")]
        .map(OsString::from)
        .into();
    command.extend(arguments.iter().map(OsString::from));
    Home::Rack(command)
}

/// How bash talks to the engine as descriptor 3.
const KNOCK: &str = "exec 3<>/dev/tcp/127.0.0.1/${SX_RACK% *}; ";

#[test]
fn a_rack_that_does_not_come_says_why() {
    let folder = tempfile::tempdir().expect("a folder");
    let there = plugins(folder.path(), &[QUARTER]);
    let refused = |home: Home, plugins: &[Plugin]| {
        let opened = LiveChain::open(helper(), plugins, &setting(&home));
        opened.err().expect("it does not start")
    };
    let program = |name: &str| Home::Rack(vec![name.into()]);
    let other = format!("{KNOCK} echo ${{SX_RACK#* }} 0.0.1 >&3; sleep 5");
    let leaves = format!(
        "{KNOCK} echo ${{SX_RACK#* }} {} >&3",
        env!("CARGO_PKG_VERSION")
    );
    let reasons = [
        (Home::Rack(Vec::new()), "no program is named"),
        (program("/no/such/rack"), "/no/such/rack: "),
        (program("true"), "its program ended (exit status: 0)"),
        (script(&other, &[]), "it is of smixer 0.0.1, and this is"),
        (script(&leaves, &[]), "it ended while its plug-ins started"),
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
    assert_eq!(refused(rack(), &away), refused(Home::Here, &away));
}

#[test]
fn whoever_else_knocks_is_not_taken_for_the_rack() {
    let strangers = format!(
        "({KNOCK} echo GET / >&3); ({KNOCK} echo x${{SX_RACK#* }} {} >&3); exec \"$0\"",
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
    let once = "[ -e \"$1\" ] && exec sleep 100; touch \"$1\"; exec \"$0\"";
    let mut run = Run::open(&script(once, &[mark.as_os_str()]), &[QUARTER]);
    run.until_plugins();
    let (rack, _) = both_processes(&run);
    signal(rack, "-KILL");
    let me = std::process::id();
    until_gone(rack);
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
    until_gone(sleeps);
}

#[test]
fn started_by_hand_it_says_what_it_is_for() {
    let told = Command::new(env!("CARGO_BIN_EXE_sx-rack")).output();
    let told = told.expect("it runs");
    assert!(!told.status.success());
    let said = String::from_utf8_lossy(&told.stderr);
    assert!(
        said.contains("smixer's engine starts this program"),
        "{said}"
    );
}
