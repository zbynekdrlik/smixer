use std::path::Path;

use super::*;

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
