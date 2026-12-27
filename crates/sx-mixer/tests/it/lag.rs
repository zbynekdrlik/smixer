//! One source hears what another one does, only later: by how much is found out
//! while the sound goes on.

use sx_dante::{Block, Process, Section, start};
use sx_proto::{Command, LagStatus, SourceId};

use crate::client::Client;
use crate::mixer::Engine;
use crate::{hold, unique};

/// The hall's microphone hears it so many frames after the voice's.
const LATER: u64 = 518;

/// Somebody speaks, and two microphones hear them.
struct Room {
    frame: u64,
}

fn noise(at: u64) -> f64 {
    let mut x = at.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    f64::from(x as i32) / f64::from(i32::MAX)
}

impl Process for Room {
    fn process(&mut self, block: &mut Block<'_>) {
        let mut frames = 0;
        for (channel, later, level) in [(0, 0, 0.2), (1, LATER, 0.03)] {
            let output = block.output(channel);
            frames = output.len() as u64;
            for (i, y) in (0..).zip(output) {
                *y = level * noise(self.frame + i - later);
            }
        }
        self.frame += frames;
    }
}

fn section(text: &str, folder: &std::path::Path, name: &str) -> Section {
    let head = format!(
        "[dante]\nname = \"{name}\"\nstate = \"{name}.toml\"\naddress = \"127.0.0.1\"\n\
         work_margin_ns = 40_000_000\n"
    );
    Section::parse(&(head + text), folder).unwrap()
}

fn source(strip: &str) -> SourceId {
    SourceId {
        strip: strip.into(),
        source: "cable".into(),
    }
}

fn find(of: &str, after: &str) -> Command {
    Command::FindLag {
        of: source(of),
        after: source(after),
    }
}

#[test]
fn how_much_later_a_source_hears_another_one_is_found_out() {
    let _hold = hold();
    let folder = tempfile::tempdir().unwrap();
    let (mixer, stage) = (unique("lag"), unique("lag-stage"));
    let mut text = "[mixer]\nrate = 96000\ntotal_ms = 500.0\nfaders_ahead_ms = 250.0\n\
                    [[mixer.submaster]]\nid = \"all\"\nname = \"All\"\n"
        .to_owned();
    let mut dante = format!(
        "[dante]\nname = \"{mixer}\"\nstate = \"{mixer}.toml\"\naddress = \"127.0.0.1\"\n\
         work_margin_ns = 40_000_000\n"
    );
    for id in ["voice", "hall"] {
        text += &format!(
            "[[mixer.strip]]\nid = \"{id}\"\nname = \"{id}\"\nsubmaster = \"all\"\n\
             [[mixer.strip.source]]\nid = \"cable\"\nname = \"Cable\"\nchannels = [\"{id}\"]\n"
        );
        dante += &format!("[[dante.receive]]\nlabel = \"{id}\"\nsource = \"{id}@{stage}\"\n");
    }
    dante += "[[dante.transmit]]\nlabel = \"Stream L\"\n[[dante.transmit]]\nlabel = \"Stream R\"\n";
    let site = folder.path().join("site.toml");
    std::fs::write(&site, text + &dante).unwrap();
    let plays = "[[dante.transmit]]\nlabel = \"voice\"\n[[dante.transmit]]\nlabel = \"hall\"\n";
    let room = section(plays, folder.path(), &stage);
    let room = start(&room, Room { frame: 1 << 32 }).unwrap();
    let engine = Engine::start(&site, &folder.path().join("data"));
    let mut client = Client::greeted(engine.address);

    client.ask(Command::Power { on: true }).unwrap();

    // Nothing is compared until somebody asks, and only what there is.
    assert_eq!(client.status(|status| status.dante.is_some()).lag, None);
    assert!(client.ask(find("hall", "nobody")).is_err());
    assert_eq!(client.status(|_| true).lag, None);

    client.ask(find("hall", "voice")).unwrap();
    let mut found = |good: fn(&LagStatus) -> bool| {
        let status = client.status(|status| status.lag.as_deref().is_some_and(good));
        *status.lag.unwrap()
    };
    let begun = found(|_| true);
    assert_eq!(
        (&begun.of, &begun.after),
        (&source("hall"), &source("voice"))
    );
    assert_eq!((begun.later_ms, begun.is_over), (None, false));
    let known = found(|lag| lag.later_ms.is_some());
    assert!(known.seconds >= 15, "{known:?}");
    let later = known.later_ms.unwrap();
    assert!((later - LATER as f64 / 96.0).abs() < 0.1, "{later}");

    // The other way round it is earlier, and that begins anew.
    client.ask(find("voice", "hall")).unwrap();
    let mut found = |good: fn(&LagStatus) -> bool| {
        let status = client.status(|status| status.lag.as_deref().is_some_and(good));
        *status.lag.unwrap()
    };
    let begun = found(|lag| lag.of.strip == "voice");
    assert_eq!(begun.later_ms, None);
    let earlier = found(|lag| lag.later_ms.is_some()).later_ms.unwrap();
    assert!((later + earlier).abs() < 0.1, "{later} and {earlier}");

    client.ask(Command::EndLag).unwrap();
    client.status(|status| status.lag.is_none());
    engine.stop();
    room.stop().unwrap();
}
