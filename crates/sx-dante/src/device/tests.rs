use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use assert_no_alloc::{assert_no_alloc, violation_count};

use super::*;
use crate::record::tap;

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
fn a_flow_is_counted_for_the_channels_in_it() {
    let live = Live {
        clock: Clock {
            ready: true,
            source: "system".into(),
            holdover: false,
            re_anchors: 0,
        },
        received: vec![],
        flows: vec![vec![1, 2], vec![2]],
        blocks: Blocks::default(),
    };
    let receivers: Vec<usize> = (0..3).map(|channel| live.receivers(channel)).collect();
    assert_eq!(receivers, [1, 2, 0]);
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
    let config = with_free_ports(section.config(), &place);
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
