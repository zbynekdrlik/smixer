use std::net::{Ipv4Addr, UdpSocket};
use std::sync::MutexGuard;
use std::sync::atomic::AtomicU64;
use std::time::Instant;

use assert_no_alloc::{assert_no_alloc, violation_count};
use dlink::{KeptState, Phase};

use super::status::Received;
use super::*;
use crate::record::tap;
use crate::site::Source;

fn section(text: &str) -> Section {
    let head = "[dante]\nname = \"unit-a\"\nstate = \"state.toml\"\naddress = \"127.0.0.1\"\n";
    Section::parse(&format!("{head}{text}"), Path::new("/none")).unwrap()
}

#[test]
fn an_arrival_is_told_per_channel() {
    let arrivals = Arrivals::new(2);
    arrivals.note(1, 128, 0, 128);
    assert_eq!(arrivals.quiet(0), u64::MAX, "nothing ever came");
    assert_eq!(arrivals.quiet(1), u64::MAX);
    arrivals.note(0, 128, 0, 0);
    arrivals.note(1, 128, 0, 0);
    arrivals.note(1, 128, 256, 128);
    arrivals.note(1, 128, 256, 128);
    let told = |channel| {
        (
            arrivals.later(channel),
            arrivals.missing(channel),
            arrivals.quiet(channel),
        )
    };
    assert_eq!(told(0), (0, 0, 0));
    assert_eq!(told(1), (256, 128, 256));
    assert_eq!(told(2), (0, 0, 0), "no such channel");
    // A block of which a part came is sound again.
    arrivals.note(1, 128, 256, 100);
    assert_eq!(told(1), (256, 100, 0));
}

#[test]
fn each_loss_has_its_own_name_on_the_network() {
    let lost = Lost {
        begins: 1,
        missed: 2,
        late: 3,
    };
    let told = AppLosses::from(lost);
    assert_eq!((told.startup_missed, told.missed, told.late), (1, 2, 3));
}

fn live(received: Vec<Received>, flows: Vec<Vec<usize>>) -> Live {
    Live {
        clock: Clock {
            ready: true,
            source: "system".to_string(),
            holdover: false,
            re_anchors: 0,
        },
        received,
        flows,
        blocks: Blocks {
            run: 7,
            ..Blocks::default()
        },
    }
}

#[test]
fn a_flow_is_counted_for_the_channels_in_it() {
    let live = live(vec![], vec![vec![1, 2], vec![2]]);
    let receivers: Vec<usize> = (0..3).map(|channel| live.receivers(channel)).collect();
    assert_eq!(receivers, [1, 2, 0]);
}

#[test]
fn the_network_takes_its_time_and_a_late_source_s_too() {
    let network = NetworkTime {
        receive: 100,
        later: vec![0, 256],
        send: 30,
    };
    let received: Vec<u64> = network.received().collect();
    assert_eq!(received, [100, 356]);
}

fn kept(phase: Phase) -> KeptState {
    KeptState {
        phase,
        starts: 3,
        last_error: Some("setup: no port".to_string()),
        looks: 9,
    }
}

const CHANNELS: &str = "[[dante.receive]]\nlabel = \"In\"\nsource = \"Out 1@box-a\"\n\
     [[dante.receive]]\nlabel = \"Free\"\n[[dante.transmit]]\nlabel = \"Out\"\n";

#[test]
fn a_device_that_does_not_run_tells_what_it_will_receive() {
    let section = section(CHANNELS);
    let arrivals = Arrivals::new(2);
    // Sound came until the device was gone.
    arrivals.note(0, 128, 0, 0);
    for (phase, state) in [
        (Phase::Waiting, State::Waiting),
        (Phase::Retrying, State::Retrying),
    ] {
        let receiving = |label: &str, source| Receiving {
            label: label.to_string(),
            source,
            receiving: false,
            subscription: None,
            frames: 0,
            lost: 0,
            late: 0,
        };
        assert_eq!(
            Status::of(&section, kept(phase), None, &arrivals, None),
            Status {
                name: "unit-a".to_string(),
                rate: 96_000,
                state,
                starts: 3,
                error: Some("setup: no port".to_string()),
                other_ports: false,
                clock: None,
                receive: vec![
                    receiving("In", section.receive[0].source.clone()),
                    receiving("Free", None)
                ],
                transmit: vec![Transmitting {
                    label: "Out".to_string(),
                    receivers: 0,
                }],
                blocks: Blocks::default(),
                network: None,
            }
        );
    }
}

#[test]
fn a_running_device_tells_what_it_receives_now() {
    let section = section(CHANNELS);
    // Another source than the section's: Dante Controller subscribed it.
    let source = Some(Source::try_from("Out 2@box-b".to_string()).unwrap());
    let received = Received {
        source: source.clone(),
        subscription: Some("Unicast"),
        frames: 1000,
        lost: 20,
        late: 3,
    };
    let network = NetworkTime {
        receive: 1,
        later: vec![0, 0],
        send: 2,
    };
    let arrivals = Arrivals::new(2);
    let status = || {
        let live = live(vec![received.clone()], vec![vec![1]]);
        let kept = kept(Phase::Running);
        Status::of(&section, kept, Some(live), &arrivals, Some(network.clone()))
    };
    // A tenth of a second but for one frame since sound came.
    arrivals.note(0, 128, 0, 0);
    arrivals.note(0, 9599, 0, 9599);
    let now = status();
    assert_eq!((now.state, now.blocks.run), (State::Running, 7));
    assert_eq!(now.clock.map(|clock| clock.ready), Some(true));
    assert_eq!(now.network.as_ref(), Some(&network));
    assert_eq!(now.transmit[0].receivers, 1);
    assert_eq!(
        now.receive[0],
        Receiving {
            label: "In".to_string(),
            source,
            receiving: true,
            subscription: Some("Unicast"),
            frames: 1000,
            lost: 20,
            late: 3,
        }
    );
    assert!(!now.receive[1].receiving, "nothing ever came");
    arrivals.note(0, 1, 0, 1);
    assert!(!status().receive[0].receiving, "the source is gone");
}

struct Silence;

impl Process for Silence {
    fn process(&mut self, block: &mut Block<'_>) {
        block.zero_outputs();
    }
}

fn shell(home: &Home<Silence>) -> Result<Shell<Silence>, HostError> {
    Ok(Shell {
        processor: Some(home.take()?),
        home: home.clone(),
        broken: false,
        media: Arc::default(),
        arrivals: Arrivals::new(0),
        holes: vec![],
    })
}

#[test]
fn the_processor_comes_home_for_the_next_start_unless_it_panicked() {
    let home = Home::new(Silence);
    let first = shell(&home).unwrap();
    assert!(shell(&home).is_err(), "it is on a device");
    drop(first);
    let mut second = shell(&home).unwrap();
    second.broken = true;
    drop(second);
    let gone = shell(&home).map(|_| ()).unwrap_err();
    assert!(gone.to_string().contains("panicked"), "{gone}");
}

#[test]
fn a_device_dlink_refuses_does_not_start() {
    let mut section = section("[[dante.transmit]]\nlabel = \"Out\"\n");
    section.rate = 12_345;
    let refused = start(&section, Silence).map(|_| ()).unwrap_err();
    assert!(matches!(refused, StartError::Refused(_)), "{refused}");
}

/// A device that says it wants the control ports of slot 7, once it runs.
fn in_slot_7(name: &str, folder: &Path) -> Device {
    let mut section = section("slot = 7\n[[dante.transmit]]\nlabel = \"Out\"\n");
    section.name = name.to_string();
    section.state = folder.join(name);
    let device = start(&section, Silence).unwrap();
    let started = Instant::now();
    while device.status().state != State::Running {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "{:?}",
            device.status().error
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    device
}

/// The devices of these tests meet on one address: one test at a time.
fn hold() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// After a start of Windows the mixer was there before the headphones'
/// program, whose ports are fixed, and took them (#7). Those that are fixed
/// are low ones, so whoever has to move goes to the top.
#[test]
fn a_device_has_the_ports_of_its_slot_and_runs_on_the_highest_when_they_are_taken() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let ports = slots::slot(7).0;
    let highest = slots::slot(slots::SLOTS - 1).0;
    for ports in [&ports, &highest] {
        let free = slots::binds(Ipv4Addr::LOCALHOST, ports);
        assert!(free, "a test needs {ports:?}");
    }
    let first = in_slot_7("unit-a", folder.path());
    assert!(!slots::binds(Ipv4Addr::LOCALHOST, &ports));
    let second = in_slot_7("unit-b", folder.path());
    assert!(!slots::binds(Ipv4Addr::LOCALHOST, &highest));
    let told = [&first, &second].map(|device| {
        let status = device.status();
        (status.starts, status.other_ports)
    });
    assert_eq!(told, [(1, false), (1, true)]);
}

/// The run before was still closing them, and a move would last until the next
/// start.
#[test]
fn a_device_waits_a_moment_for_the_ports_of_its_slot() {
    let _one = hold();
    let ip = Ipv4Addr::LOCALHOST;
    let before = UdpSocket::bind((ip, slots::slot(7).0.cmc)).unwrap();
    let gone = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(700));
        drop(before);
    });
    let state = Path::new("/none/state.toml");
    let got = free_slot(&dlink::Place::Ip(ip), Some(7), state).unwrap();
    assert_eq!(got.1, 7);
    gone.join().unwrap();
}

#[test]
fn a_device_without_a_slot_has_the_ports_it_had_last_time() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let state = folder.path().join("state.toml");
    let place = dlink::Place::Ip(Ipv4Addr::LOCALHOST);
    let first = free_slot(&place, None, &state).unwrap().1;
    // Lower ones are free by now.
    let last = slots::SLOTS - 2;
    assert_ne!(first, last);
    std::fs::write(slots::kept_file(&state), last.to_string()).unwrap();
    assert_eq!(free_slot(&place, None, &state).unwrap().1, last);
}

#[test]
fn without_an_address_a_device_does_not_start_on_the_ports_of_others() {
    let place = dlink::Place::Iface("no-such-interface".into());
    for own in [None, Some(7)] {
        let refused = free_slot(&place, own, Path::new("/none/state.toml"));
        assert!(refused.unwrap_err().to_string().contains("no address"));
    }
}

/// Runs the processor of a device and counts what it allocates.
struct Counted<P> {
    inner: P,
    blocks: Arc<AtomicU64>,
    violations: Arc<AtomicU64>,
}

impl<P: Process> Process for Counted<P> {
    fn process(&mut self, block: &mut Block<'_>) {
        assert_no_alloc(|| self.inner.process(block));
        self.violations
            .store(u64::from(violation_count()), Ordering::Relaxed);
        self.blocks.fetch_add(1, Ordering::Relaxed);
    }
}

/// The sound thread's whole part of a recorder, on a device on loopback: no
/// block allocates or frees, with a ring that has room and with a full one.
#[test]
fn the_sound_thread_of_a_recorder_allocates_nothing() {
    let _one = hold();
    let folder = tempfile::tempdir().unwrap();
    let mut section = section(
        "[[dante.receive]]\nlabel = \"In 1\"\n[[dante.receive]]\nlabel = \"In 2\"\n\
         [[dante.transmit]]\nlabel = \"Out\"\n",
    );
    section.state = folder.path().join("state.toml");
    let arrivals = Arrivals::new(2);
    let (tap, mut taps) = tap::ring(2, section.rate, 128, arrivals.clone());
    let media = Arc::new(OnceLock::new());
    let shell = Shell {
        processor: Some(tap),
        home: Home(Arc::default()),
        broken: false,
        media: Arc::clone(&media),
        arrivals,
        holes: vec![0; 2],
    };
    let (blocks, violations) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
    let counted = Counted {
        inner: shell,
        blocks: Arc::clone(&blocks),
        violations: Arc::clone(&violations),
    };
    let place = dlink::Place::Ip(Ipv4Addr::LOCALHOST);
    let map = Map {
        rx: vec![0, 1],
        tx: vec![0],
    };
    let (ports, id) = free_slot(&place, None, &section.state).unwrap();
    let config = section.config().ports(ports).process_id(id);
    let link = Link::start_on(&config, &place, map, counted, dlink::Clock::System).unwrap();
    assert!(media.set(Arc::clone(link.media())).is_ok());
    let started = Instant::now();
    let overfull = AtomicBool::new(false);
    // The ring holds four seconds: first it is emptied, then left alone.
    while !overfull.load(Ordering::Relaxed) {
        assert!(started.elapsed() < Duration::from_secs(60), "no blocks");
        std::thread::sleep(Duration::from_millis(20));
        if blocks.load(Ordering::Relaxed) < 1000 {
            while let Some(head) = taps.next() {
                assert_eq!(head.refused, 0);
                for _ in 0..2 {
                    assert_eq!(taps.part(&head).unwrap().0.missing, 128, "no source");
                }
            }
        } else if blocks.load(Ordering::Relaxed) > 6000 {
            overfull.store(true, Ordering::Relaxed);
        }
    }
    link.stop();
    assert_eq!(violations.load(Ordering::Relaxed), 0);
    let mut heads = 0;
    while let Some(head) = taps.next() {
        heads += 1;
        for _ in 0..2 {
            taps.part(&head).unwrap();
        }
    }
    assert_eq!(heads, 3000, "the ring was full");
}
